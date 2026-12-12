//! The Rust port of `plugins/src/main/java/com/tonic/seams/TotpSeam.java`
//! (covering `TOTP.java` and `org.jboss.aerogear:aerogear-otp-java:1.0.0`).

#![forbid(unsafe_code)]

const EMPTY_KEY_ERR: &str = "IllegalArgumentException: Empty key";
const DECODE_ERR: &str = "ArrayIndexOutOfBoundsException: Index -1 out of bounds for length 0";

/// Port of `codeAt` (`plugins/src/main/java/com/tonic/seams/TotpSeam.java:12`).
pub fn code_at(secret: String, now_millis: i64) -> Result<String, String> {
    let key = decode_base32(&secret)?;
    if key.is_empty() {
        return Err(EMPTY_KEY_ERR.to_string());
    }
    let interval = (now_millis / 1000) / 30;
    let digest = hmac_sha1(&key, &interval.to_be_bytes());
    let otp = truncate_digits(&digest);
    Ok(format!("{otp:06}"))
}

/// Java `String.trim()` removes leading/trailing characters with code point `<= 0x20`.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c as u32) <= 0x20)
}

fn jdk11_upper_for_base32(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            'a'..='z' => out.push(c.to_ascii_uppercase()),
            '\u{00DF}' => out.push_str("SS"),
            '\u{0131}' => out.push('I'),
            '\u{017F}' => out.push('S'),
            '\u{FB00}' => out.push_str("FF"),
            '\u{FB01}' => out.push_str("FI"),
            '\u{FB02}' => out.push_str("FL"),
            '\u{FB03}' => out.push_str("FFI"),
            '\u{FB04}' => out.push_str("FFL"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("ST"),
            _ => out.push(c),
        }
    }
    out
}

fn decode_base32(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = java_trim(input);
    let mut cleaned = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        if c != '-' && c != ' ' {
            cleaned.push(c);
        }
    }
    let stripped = cleaned.trim_end_matches('=');
    let upper = jdk11_upper_for_base32(stripped);
    if upper.is_empty() {
        return Ok(Vec::new());
    }

    let out_len = (upper.chars().count() * 5) / 8;
    let mut out = Vec::with_capacity(out_len);
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;

    for c in upper.chars() {
        let val: u32 = match c {
            'A'..='Z' => (c as u32) - ('A' as u32),
            '2'..='7' => (c as u32) - ('2' as u32) + 26,
            _ => return Err(DECODE_ERR.to_string()),
        };
        buffer = (buffer << 5) | (val & 0x1f);
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }

    Ok(out)
}

fn truncate_digits(hash: &[u8; 20]) -> u32 {
    let offset = (hash[19] & 0x0f) as usize;
    let binary = (((hash[offset] & 0x7f) as u32) << 24)
        | ((hash[offset + 1] as u32) << 16)
        | ((hash[offset + 2] as u32) << 8)
        | (hash[offset + 3] as u32);
    binary % 1_000_000
}

fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1(key);
        key_block[..20].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = key_block[i] ^ 0x36;
        opad[i] = key_block[i] ^ 0x5c;
    }

    let mut inner_data = Vec::with_capacity(64 + msg.len());
    inner_data.extend_from_slice(&ipad);
    inner_data.extend_from_slice(msg);
    let inner_hash = sha1(&inner_data);

    let mut outer_data = [0u8; 84];
    outer_data[..64].copy_from_slice(&opad);
    outer_data[64..84].copy_from_slice(&inner_hash);
    sha1(&outer_data)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let base = i * 4;
            *slot = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vectors() {
        let sec = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(code_at(sec.to_string(), 59 * 1000).as_deref(), Ok("287082"));
        assert_eq!(
            code_at(sec.to_string(), 1_111_111_109 * 1000).as_deref(),
            Ok("081804")
        );
        assert_eq!(
            code_at(sec.to_string(), 1_111_111_111 * 1000).as_deref(),
            Ok("050471")
        );
        assert_eq!(
            code_at(sec.to_string(), 1_234_567_890 * 1000).as_deref(),
            Ok("005924")
        );
        assert_eq!(
            code_at(sec.to_string(), 2_000_000_000 * 1000).as_deref(),
            Ok("279037")
        );
        assert_eq!(
            code_at(sec.to_string(), 20_000_000_000 * 1000).as_deref(),
            Ok("353130")
        );
    }
}
