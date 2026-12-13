//! The Rust port of `src/main/java/com/tonic/patch/BytecodePatcher.java`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

use std::io::Read;

use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;

const HEADER_MAGIC: &[u8; 8] = b"BSDIFF40";
const HEADER_SIZE: usize = 32;
const HOTSPOT_MAX_ARRAY_LEN: usize = (i32::MAX - 2) as usize;
const APPLY_ERR: &str = "RuntimeException: Failed to apply diff";
const OOM_ERR: &str = "OutOfMemoryError: Requested array size exceeds VM limit";

enum PatchError {
    Apply,
    OutOfMemory,
}

impl PatchError {
    fn into_message(self) -> String {
        match self {
            Self::Apply => APPLY_ERR.to_string(),
            Self::OutOfMemory => OOM_ERR.to_string(),
        }
    }
}

enum Decoder<'a> {
    Bzip2(BzDecoder<&'a [u8]>),
    Gzip(GzDecoder<&'a [u8]>),
}

impl Read for Decoder<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Bzip2(d) => d.read(buf),
            Self::Gzip(d) => d.read(buf),
        }
    }
}

struct Stream<'a> {
    inner: Decoder<'a>,
    peek: Option<u8>,
}

impl<'a> Stream<'a> {
    fn open(slice: &'a [u8]) -> Result<Self, PatchError> {
        let mut inner =
            if slice.len() >= 4 && &slice[..3] == b"BZh" && (b'1'..=b'9').contains(&slice[3]) {
                Decoder::Bzip2(BzDecoder::new(slice))
            } else if slice.len() >= 2 && slice[0] == 0x1f && slice[1] == 0x8b {
                let gz = GzDecoder::new(slice);
                if gz.header().is_none() {
                    return Err(PatchError::Apply);
                }
                Decoder::Gzip(gz)
            } else {
                return Err(PatchError::Apply);
            };

        let mut first = [0u8; 1];
        let peek = match inner.read(&mut first) {
            Ok(0) => None,
            Ok(_) => Some(first[0]),
            Err(_) => return Err(PatchError::Apply),
        };
        Ok(Self { inner, peek })
    }

    fn read_exact_bytes(&mut self, mut dst: &mut [u8]) -> Result<(), PatchError> {
        if dst.is_empty() {
            return Ok(());
        }
        if let Some(b) = self.peek.take() {
            dst[0] = b;
            dst = &mut dst[1..];
            if dst.is_empty() {
                return Ok(());
            }
        }
        self.inner.read_exact(dst).map_err(|_| PatchError::Apply)
    }
}

fn read_offset(buf: &[u8; 8]) -> Result<i32, PatchError> {
    let mut y = i32::from(buf[7] & 0x7f);
    for &b in buf[..7].iter().rev() {
        y = y.wrapping_mul(256).wrapping_add(i32::from(b));
    }
    if y < 0 {
        return Err(PatchError::Apply);
    }
    if (buf[7] & 0x80) != 0 {
        y = y.wrapping_neg();
    }
    Ok(y)
}

fn slice_after_skip(bytes: &[u8], skip: i32) -> &[u8] {
    if skip <= 0 {
        return bytes;
    }
    let pos = usize::try_from(skip)
        .unwrap_or(bytes.len())
        .min(bytes.len());
    &bytes[pos..]
}

fn apply_diff_bytes(original: &[u8], diff: &[u8]) -> Result<Vec<u8>, PatchError> {
    if diff.len() < HEADER_SIZE || &diff[..8] != HEADER_MAGIC {
        return Err(PatchError::Apply);
    }
    let control_len = read_offset(diff[8..16].try_into().map_err(|_| PatchError::Apply)?)?;
    let diff_len = read_offset(diff[16..24].try_into().map_err(|_| PatchError::Apply)?)?;
    let out_len = read_offset(diff[24..32].try_into().map_err(|_| PatchError::Apply)?)?;
    if control_len < 0 || diff_len < 0 || out_len < 0 {
        return Err(PatchError::Apply);
    }

    let header_i32 = i32::try_from(HEADER_SIZE).map_err(|_| PatchError::Apply)?;
    let diff_skip = header_i32.wrapping_add(control_len);
    let extra_skip = diff_skip.wrapping_add(diff_len);

    let mut ctrl_in = Stream::open(slice_after_skip(diff, header_i32))?;
    let mut diff_in = Stream::open(slice_after_skip(diff, diff_skip))?;
    let mut extra_in = Stream::open(slice_after_skip(diff, extra_skip))?;

    let out_usize = usize::try_from(out_len).map_err(|_| PatchError::Apply)?;
    if out_usize > HOTSPOT_MAX_ARRAY_LEN {
        return Err(PatchError::OutOfMemory);
    }
    let mut new_buf = Vec::new();
    new_buf
        .try_reserve_exact(out_usize)
        .map_err(|_| PatchError::OutOfMemory)?;
    new_buf.resize(out_usize, 0);

    let mut new_pos: usize = 0;
    let mut old_pos: i32 = 0;
    let orig_len_i32 = i32::try_from(original.len()).unwrap_or(i32::MAX);

    while new_pos < out_usize {
        let mut ctrl_bytes = [0u8; 24];
        ctrl_in.read_exact_bytes(&mut ctrl_bytes)?;
        let ctrl_diff = read_offset(ctrl_bytes[0..8].try_into().map_err(|_| PatchError::Apply)?)?;
        let ctrl_extra = read_offset(
            ctrl_bytes[8..16]
                .try_into()
                .map_err(|_| PatchError::Apply)?,
        )?;
        let ctrl_seek = read_offset(
            ctrl_bytes[16..24]
                .try_into()
                .map_err(|_| PatchError::Apply)?,
        )?;

        if ctrl_diff < 0 || ctrl_extra < 0 {
            return Err(PatchError::Apply);
        }
        let diff_n = usize::try_from(ctrl_diff).map_err(|_| PatchError::Apply)?;
        let extra_n = usize::try_from(ctrl_extra).map_err(|_| PatchError::Apply)?;

        let diff_end = new_pos.checked_add(diff_n).ok_or(PatchError::Apply)?;
        if diff_end > out_usize {
            return Err(PatchError::Apply);
        }
        if diff_n > 0 {
            diff_in.read_exact_bytes(&mut new_buf[new_pos..diff_end])?;
            if let Ok(start) = usize::try_from(old_pos)
                && let Some(end) = start.checked_add(diff_n)
                && end <= original.len()
            {
                for (dst, &src) in new_buf[new_pos..diff_end]
                    .iter_mut()
                    .zip(&original[start..end])
                {
                    *dst = dst.wrapping_add(src);
                }
            } else {
                for i in 0..ctrl_diff {
                    let idx = old_pos.wrapping_add(i);
                    if idx >= 0 && idx < orig_len_i32 {
                        let dst = new_pos + usize::try_from(i).map_err(|_| PatchError::Apply)?;
                        let src = usize::try_from(idx).map_err(|_| PatchError::Apply)?;
                        new_buf[dst] = new_buf[dst].wrapping_add(original[src]);
                    }
                }
            }
        }
        new_pos = diff_end;
        old_pos = old_pos.wrapping_add(ctrl_diff);

        let extra_end = new_pos.checked_add(extra_n).ok_or(PatchError::Apply)?;
        if extra_end > out_usize {
            return Err(PatchError::Apply);
        }
        if extra_n > 0 {
            extra_in.read_exact_bytes(&mut new_buf[new_pos..extra_end])?;
        }
        new_pos = extra_end;
        old_pos = old_pos.wrapping_add(ctrl_seek);
    }

    Ok(new_buf)
}

/// Typed byte-slice entry point for Rust callers (`patch-applier-rs`).
pub fn apply_diff_raw(original: &[u8], diff: &[u8]) -> Result<Vec<u8>, String> {
    apply_diff_bytes(original, diff).map_err(PatchError::into_message)
}

/// Port of `applyDiff` (`src/main/java/com/tonic/patch/BytecodePatcher.java:45`).
pub fn apply_diff(original: Vec<i64>, diff: Vec<i64>) -> Result<Vec<i64>, String> {
    let orig_bytes: Vec<u8> = original.into_iter().map(|b| b as i8 as u8).collect();
    let diff_bytes: Vec<u8> = diff.into_iter().map(|b| b as i8 as u8).collect();
    let out = apply_diff_raw(&orig_bytes, &diff_bytes)?;
    Ok(out.into_iter().map(|b| i64::from(b as i8)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bzip2::Compression as BzLevel;
    use bzip2::write::BzEncoder;
    use flate2::Compression as GzLevel;
    use flate2::write::GzEncoder;
    use std::io::Write;

    fn write_offset(value: i32) -> [u8; 8] {
        let mut buf = [0u8; 8];
        let neg = value < 0;
        let mut y = if neg { value.wrapping_neg() } else { value };
        for slot in &mut buf {
            *slot = (y % 256) as u8;
            y = (y - i32::from(*slot)) / 256;
        }
        if neg {
            buf[7] |= 0x80;
        }
        buf
    }

    fn bz(data: &[u8]) -> Vec<u8> {
        let mut enc = BzEncoder::new(Vec::new(), BzLevel::best());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), GzLevel::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn pack_patch(ctrl: &[u8], diff: &[u8], extra: &[u8], out_len: i32) -> Vec<u8> {
        let mut patch = Vec::new();
        patch.extend_from_slice(HEADER_MAGIC);
        patch.extend_from_slice(&write_offset(ctrl.len() as i32));
        patch.extend_from_slice(&write_offset(diff.len() as i32));
        patch.extend_from_slice(&write_offset(out_len));
        patch.extend_from_slice(ctrl);
        patch.extend_from_slice(diff);
        patch.extend_from_slice(extra);
        patch
    }

    fn ctrl_bytes(blocks: &[(i32, i32, i32)]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(blocks.len() * 24);
        for &(d, e, s) in blocks {
            raw.extend_from_slice(&write_offset(d));
            raw.extend_from_slice(&write_offset(e));
            raw.extend_from_slice(&write_offset(s));
        }
        raw
    }

    fn to_i64(bytes: &[u8]) -> Vec<i64> {
        bytes.iter().map(|&b| i64::from(b as i8)).collect()
    }

    #[test]
    fn offset_roundtrip_and_overflow() {
        for v in [0, 1, -1, 127, -128, 65_535, -65_535, i32::MAX, -i32::MAX] {
            assert!(matches!(read_offset(&write_offset(v)), Ok(x) if x == v));
        }
        assert!(read_offset(&[0, 0, 0, 0x80, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn applies_bzip2_and_gzip_with_negative_seek_and_wrapping() {
        let orig = [10u8, 200, 255, 128, 42];
        let c = ctrl_bytes(&[(2, 2, -2), (2, 0, 0)]);
        let d = [10u8, 100, 1, 2];
        let e = [9u8, 8];
        let expected = to_i64(&[20, 44, 9, 8, 11, 202]);
        let bz_patch = pack_patch(&bz(&c), &bz(&d), &bz(&e), 6);
        let gz_patch = pack_patch(&gz(&c), &gz(&d), &gz(&e), 6);
        assert_eq!(
            apply_diff(to_i64(&orig), to_i64(&bz_patch)).unwrap(),
            expected
        );
        assert_eq!(
            apply_diff(to_i64(&orig), to_i64(&gz_patch)).unwrap(),
            expected
        );
    }

    #[test]
    fn validates_unused_streams_and_empty_output() {
        let empty_patch = pack_patch(&bz(&[]), &bz(&[]), &bz(&[]), 0);
        assert_eq!(
            apply_diff(vec![], to_i64(&empty_patch)).unwrap(),
            Vec::<i64>::new()
        );
        let bad_extra = pack_patch(&bz(&ctrl_bytes(&[(1, 0, 0)])), &bz(&[1]), b"BZh9badhdr", 1);
        assert_eq!(
            apply_diff(vec![0], to_i64(&bad_extra)),
            Err(APPLY_ERR.to_string())
        );
        let bad_diff = pack_patch(&bz(&ctrl_bytes(&[(0, 1, 0)])), b"BZh9badhdr", &bz(&[9]), 1);
        assert_eq!(
            apply_diff(vec![0], to_i64(&bad_diff)),
            Err(APPLY_ERR.to_string())
        );
    }

    #[test]
    fn rejects_invalid_header_and_huge_output_length() {
        let valid = pack_patch(&bz(&ctrl_bytes(&[(1, 0, 0)])), &bz(&[1]), &bz(&[]), 1);
        let mut bad_magic = valid.clone();
        bad_magic[7] = b'1';
        assert_eq!(
            apply_diff(vec![0], to_i64(&bad_magic)),
            Err(APPLY_ERR.to_string())
        );
        let mut neg_out = valid;
        neg_out[31] |= 0x80;
        assert_eq!(
            apply_diff(vec![0], to_i64(&neg_out)),
            Err(APPLY_ERR.to_string())
        );
        let huge = pack_patch(&bz(&[]), &bz(&[]), &bz(&[]), i32::MAX);
        assert_eq!(apply_diff(vec![], to_i64(&huge)), Err(OOM_ERR.to_string()));
    }

    #[test]
    fn out_of_bounds_old_pos_skips_original_addition() {
        let patch = pack_patch(
            &bz(&ctrl_bytes(&[(0, 0, -2), (4, 0, 0)])),
            &bz(&[1, 2, 3, 4]),
            &bz(&[]),
            4,
        );
        assert_eq!(
            apply_diff(to_i64(&[100, 200]), to_i64(&patch)).unwrap(),
            to_i64(&[1, 2, 103, 204])
        );
    }
}
