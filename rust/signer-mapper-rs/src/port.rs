//! The Rust port of `src/main/java/com/tonic/seams/SignerMapperSeam.java`, i.e. of
//! `SignerMapper.scanClassBytes` over a jar read with `ZipInputStream`.
//!
//! `SignerMapper` builds an ASM 9.2 `ClassNode` (`ClassNodeUtil.toNode`, `EXPAND_FRAMES`) and looks,
//! in every method's `InsnList`, for an `INVOKEVIRTUAL java/lang/Class.getSigners` whose node two
//! places back is a `FieldInsnNode`. The `InsnList` also holds the pseudo nodes ASM's
//! `ClassReader.readCode` emits: a `LabelNode` for every branch, handler, line-number, local-variable
//! and stack-map offset, then one `LineNumberNode` per line entry, then a `FrameNode`. Only the last
//! two nodes before `getSigners` matter, so the reader below walks the class the way `ClassReader`
//! does (same reads, same order, same exceptions) and keeps just those two.
//!
//! Exceptions are reported as `"<java class>: <message>"`, as the Java caller would see them.
//! Not replayed, because they only matter for corrupt files that ASM rejects deeper than the
//! structures walked here: type annotations, the `Module`, `Record`, `Exceptions`, `EnclosingMethod`,
//! `Nest*`, `PermittedSubclasses`, `BootstrapMethods`, `MethodParameters` and parameter annotation
//! attributes, the arrays a stack map frame fills, and the second part of a `LocalVariableTable`.

#![forbid(unsafe_code)]

use base64::{Engine, alphabet, engine};
use flate2::{Crc, Decompress, FlushDecompress, Status};
use std::rc::Rc;

type R<T> = Result<T, String>;
type Name = Option<Rc<str>>;
/// `Label[]` of one method: `Some(n)` is a label whose offset has `n` `LineNumberNode`s.
type Labels = [Option<u32>];

const IAE: &str = "java.lang.IllegalArgumentException";
const NPE: &str = "java.lang.NullPointerException";
const SIOOBE: &str = "java.lang.StringIndexOutOfBoundsException";
const NASE: &str = "java.lang.NegativeArraySizeException";
const AIOOBE: &str = "java.lang.ArrayIndexOutOfBoundsException";
const ASSERT: &str = "java.lang.AssertionError";

const CALLBACKS: &str = "net.runelite.api.hooks.Callbacks";
const HOOKS: &str = "net.runelite.client.callback.Hooks";

/// The attributes `ClassReader` knows in a class, field, method or `Code`; any other is copied.
const KNOWN: &str = "SourceFile InnerClasses EnclosingMethod NestHost NestMembers PermittedSubclasses Signature RuntimeVisibleAnnotations RuntimeVisibleTypeAnnotations Deprecated Synthetic SourceDebugExtension RuntimeInvisibleAnnotations RuntimeInvisibleTypeAnnotations Record Module ModuleMainClass ModulePackages BootstrapMethods ConstantValue Code Exceptions AnnotationDefault RuntimeVisibleParameterAnnotations RuntimeInvisibleParameterAnnotations MethodParameters LocalVariableTable LocalVariableTypeTable LineNumberTable StackMapTable StackMap";

fn aioobe(index: i64, len: usize) -> String {
    format!("{AIOOBE}: Index {index} out of bounds for length {len}")
}

// ---------------------------------------------------------------------------------------------
// Production entry points
// ---------------------------------------------------------------------------------------------

/// `SignerMapper.scanClassBytes`: the class names behind every `<field>.getClass().getSigners()`
/// pattern, sorted and deduplicated; `Err` carries the exception ASM or the scan would throw.
pub fn scan_class_bytes(class_bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut class = Cls {
        b: class_bytes,
        ..Cls::default()
    };
    class.accept()?;
    match class.err {
        Some(e) => Err(e),
        None => Ok(sorted(class.found)),
    }
}

/// `SignerMapper.map`: the two built-in names plus every class found in the three buckets.
pub fn signer_blacklist<'a>(
    runelite: impl Iterator<Item = &'a [u8]>,
    gamepack: impl Iterator<Item = &'a [u8]>,
    other: impl Iterator<Item = &'a [u8]>,
) -> Result<Vec<String>, String> {
    let mut all = vec![CALLBACKS.to_string(), HOOKS.to_string()];
    for class in runelite.chain(gamepack).chain(other) {
        all.extend(scan_class_bytes(class)?);
    }
    Ok(sorted(all))
}

/// Port of `scan` (`src/main/java/com/tonic/seams/SignerMapperSeam.java:20`).
pub fn scan(jar_base64: String) -> Result<String, String> {
    // `Base64.getDecoder()`: padding optional, trailing bits ignored, `=` requires 4-char quantum.
    let config = engine::GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent);
    let pad_bad = jar_base64.contains('=') && !jar_base64.len().is_multiple_of(4);
    let Ok(jar) = (!pad_bad)
        .then(|| engine::GeneralPurpose::new(&alphabet::STANDARD, config).decode(&jar_base64))
        .and_then(Result::ok)
        .ok_or(())
    else {
        return Ok("{\"invalidInput\":\"base64\"}".to_string());
    };
    let mut found = vec![CALLBACKS.to_string(), HOOKS.to_string()];
    let walked = zip_classes(&jar, |class| {
        found.extend(scan_class_bytes(class)?);
        Ok(())
    });
    let json =
        |list: String, class: String| format!("{{\"blacklist\":{list},\"errorClass\":{class}}}");
    Ok(match walked {
        Err(e) => json(
            "null".into(),
            escape(e.split(':').next().unwrap_or_default()),
        ),
        Ok(()) => {
            let names: Vec<String> = sorted(found).iter().map(|s| escape(s)).collect();
            json(format!("[{}]", names.join(",")), "null".into())
        }
    })
}

/// `Collections.sort` order (UTF-16 code units), without duplicates.
fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    v.dedup();
    v
}

/// `SeamJson.escapeString`: quotes, backslashes and every UTF-16 unit outside 0x20..0x7E.
fn escape(s: &str) -> String {
    let mut out = String::from("\"");
    for u in s.encode_utf16() {
        match u {
            0x22 | 0x5C => out.extend(['\\', char::from(u as u8)]),
            0x20..=0x7E => out.push(char::from(u as u8)),
            _ => out += &format!("\\u{u:04x}"),
        }
    }
    out + "\""
}

// ---------------------------------------------------------------------------------------------
// ZipInputStream
// ---------------------------------------------------------------------------------------------

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| a << 8 | u64::from(x))
}

fn zip_err(msg: &str) -> String {
    format!("java.util.zip.ZipException: {msg}")
}

fn eof(msg: &str) -> String {
    format!("java.io.EOFException: {msg}")
}

/// The seam's loop over `ZipInputStream`: every entry is read to its end (which checks it, as
/// `closeEntry` does), and the bytes of the `.class` entries go to `f`.
fn zip_classes(z: &[u8], mut f: impl FnMut(&[u8]) -> R<()>) -> R<()> {
    let crc = |d: &[u8]| {
        let mut c = Crc::new();
        c.update(d);
        u64::from(c.sum())
    };
    let mut p = 0;
    while let Some(h) = z.get(p..p + 30).filter(|h| h.starts_with(b"PK\x03\x04")) {
        let field = |from: usize, to: usize| le(&h[from..to]);
        let (flag, method, hcrc, hcsize, hsize) = (
            field(6, 8),
            field(8, 10),
            field(14, 18),
            field(18, 22),
            field(22, 26),
        );
        let (nlen, elen) = (field(26, 28) as usize, field(28, 30) as usize);
        let name = z.get(p + 30..p + 30 + nlen).ok_or_else(|| eof(""))?;
        let name = std::str::from_utf8(name).map_err(|_| format!("{IAE}: MALFORMED"))?;
        if flag & 1 == 1 {
            return Err(zip_err("encrypted ZIP entry not supported"));
        }
        if flag & 8 == 8 && method != 8 {
            return Err(zip_err("only DEFLATED entries can have EXT descriptor"));
        }
        let start = p + 30 + nlen + elen;
        z.get(p + 30 + nlen..start).ok_or_else(|| eof(""))?;
        let (data, next) = match method {
            0 => {
                let end = start.saturating_add(usize::try_from(hsize).unwrap_or(usize::MAX));
                let d = z.get(start..end).ok_or_else(|| zip_err("unexpected EOF"))?;
                if !d.is_empty() && crc(d) != hcrc {
                    return Err(zip_err("invalid entry CRC"));
                }
                (d.to_vec(), end)
            }
            8 => {
                let (mut inf, mut out) = (Decompress::new(false), Vec::new());
                loop {
                    let (tin, tout) = (inf.total_in(), inf.total_out());
                    out.reserve(16384);
                    let input = z.get(start + tin as usize..).unwrap_or_default();
                    match inf.decompress_vec(input, &mut out, FlushDecompress::None) {
                        Ok(Status::StreamEnd) => break,
                        Ok(_) if (inf.total_in(), inf.total_out()) == (tin, tout) => {
                            return Err(eof("Unexpected end of ZLIB input stream"));
                        }
                        Ok(_) => {}
                        Err(e) => return Err(zip_err(&e.to_string())),
                    }
                }
                let mut end = start + inf.total_in() as usize;
                let (ecrc, ecsize, esize) = if flag & 8 == 8 {
                    let t = z.get(end..end + 16).ok_or_else(|| eof(""))?;
                    let at = if le(&t[..4]) == 0x0807_4b50 { 4 } else { 0 };
                    end += 12 + at;
                    let word = |k: usize| le(&t[at + 4 * k..at + 4 * k + 4]);
                    (word(0), word(1), word(2))
                } else {
                    (hcrc, hcsize, hsize)
                };
                if esize != inf.total_out() || ecsize != inf.total_in() || ecrc != crc(&out) {
                    return Err(zip_err("invalid entry size, compressed size or CRC"));
                }
                (out, end)
            }
            _ => return Err(zip_err("invalid compression method")),
        };
        if name.ends_with(".class") {
            f(&data)?;
        }
        p = next;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The scan over the ASM instruction list
// ---------------------------------------------------------------------------------------------

/// A node of `MethodNode.instructions` as far as the scan can tell: a field instruction (with its
/// descriptor) or anything else (instructions, labels, line numbers, frames).
enum Node {
    Plain,
    Field(Name),
}

/// The two nodes before the one being added: `getPrevious()` and `getPrevious().getPrevious()`.
#[derive(Default)]
struct Hist(Option<Node>, Option<Node>);

impl Hist {
    fn push(&mut self, n: Node) {
        self.1 = self.0.replace(n);
    }
}

/// `Type.getType(desc).getClassName()`, including what it throws for descriptors it cannot take.
fn class_name(desc: Option<&str>) -> R<String> {
    let d: Vec<char> = desc.ok_or(NPE)?.chars().collect();
    let dims = d.iter().take_while(|&&c| c == '[').count();
    let elem = *d.get(dims).ok_or(SIOOBE)?;
    let name = match "VZCBSIFJD".find(elem) {
        Some(i) => [
            "void", "boolean", "char", "byte", "short", "int", "float", "long", "double",
        ][i]
            .to_string(),
        None if elem == 'L' => {
            let s = d.get(dims + 1..d.len() - 1).ok_or(SIOOBE)?;
            s.iter().collect::<String>().replace('/', ".")
        }
        None if elem == '(' => return Err(ASSERT.to_string()),
        None => return Err(IAE.to_string()),
    };
    Ok(name + &"[]".repeat(dims))
}

// ---------------------------------------------------------------------------------------------
// ClassReader
// ---------------------------------------------------------------------------------------------

fn mk(lb: &mut Labels, i: i64) -> R<()> {
    let n = lb.len();
    lb.get_mut(i as usize)
        .ok_or_else(|| aioobe(i, n))?
        .get_or_insert(0);
    Ok(())
}

#[derive(Default)]
struct Cls<'a> {
    b: &'a [u8],
    cp: Vec<i64>,
    utf: Vec<Name>,
    max: i64,
    found: Vec<String>,
    err: Option<String>,
}

impl Cls<'_> {
    /// `n` bytes at `o`, big endian.
    fn be(&self, o: i64, n: i64) -> R<i64> {
        let byte = |acc: i64, i: i64| self.b.get(i as usize).map(|&v| acc << 8 | i64::from(v));
        (o..o + n).try_fold(0, |acc, i| {
            byte(acc, i).ok_or_else(|| aioobe(i, self.b.len()))
        })
    }

    fn u8(&self, o: i64) -> R<i64> {
        self.be(o, 1)
    }

    fn u16(&self, o: i64) -> R<i64> {
        self.be(o, 2)
    }

    fn i32(&self, o: i64) -> R<i64> {
        self.be(o, 4).map(|v| i64::from(v as i32))
    }

    /// `cpInfoOffsets[i]`.
    fn cpo(&self, i: i64) -> R<i64> {
        self.cp
            .get(i as usize)
            .copied()
            .ok_or_else(|| aioobe(i, self.cp.len()))
    }

    /// `readUtf(index)`: the modified UTF-8 decoder, with its `char[maxStringLength]` buffer.
    fn utf(&mut self, i: i64) -> R<Rc<str>> {
        let o = self.cpo(i)?;
        if let Some(s) = &self.utf[i as usize] {
            return Ok(Rc::clone(s));
        }
        let (mut p, end, mut units) = (o + 2, o + 2 + self.u16(o)?, Vec::<u16>::new());
        while p < end {
            let c = self.u8(p)?;
            p += 1;
            let unit = if c & 0x80 == 0 {
                c
            } else if c & 0xE0 == 0xC0 {
                p += 1;
                (c & 0x1F) << 6 | self.u8(p - 1)? & 0x3F
            } else {
                p += 2;
                (c & 0xF) << 12 | (self.u8(p - 2)? & 0x3F) << 6 | self.u8(p - 1)? & 0x3F
            };
            if units.len() as i64 >= self.max {
                return Err(aioobe(self.max, self.max as usize));
            }
            units.push(unit as u16);
        }
        Ok(Rc::clone(
            self.utf[i as usize].insert(Rc::from(String::from_utf16_lossy(&units))),
        ))
    }

    /// `readUTF8(offset)`: null for offset 0 or a zero index.
    fn utf8_at(&mut self, o: i64) -> R<Name> {
        let i = self.u16(o)?;
        if o == 0 || i == 0 {
            Ok(None)
        } else {
            self.utf(i).map(Some)
        }
    }

    /// `readClass(offset)`.
    fn class_at(&mut self, o: i64) -> R<Name> {
        let at = self.cpo(self.u16(o)?)?;
        self.utf8_at(at)
    }

    /// Owner, name and descriptor of the member ref at `r`; `isInterface` reads the tag before it.
    fn member(&mut self, r: i64, invoke: bool) -> R<(Name, Name, Name)> {
        let nt = self.cpo(self.u16(r + 2)?)?;
        let owner = self.class_at(r)?;
        let (name, desc) = (self.utf8_at(nt)?, self.utf8_at(nt + 2)?);
        if invoke {
            self.u8(r - 1)?;
        }
        Ok((owner, name, desc))
    }

    /// `readConst(index)`: what it throws for a bad index, tag or class name.
    fn konst(&mut self, i: i64) -> R<()> {
        let o = self.cpo(i)?;
        match self.u8(o - 1)? {
            3..=6 | 15 | 17 => {}
            7 if self.utf8_at(o)?.ok_or(NPE)?.is_empty() => return Err(SIOOBE.to_string()),
            7 | 8 | 16 => drop(self.utf8_at(o)?),
            _ => return Err(IAE.to_string()),
        }
        Ok(())
    }

    /// One attribute table: `f` sees each attribute in `KNOWN`, any other is copied by
    /// `Attribute.read`, which fails for a length the file cannot hold.
    fn attrs(
        &mut self,
        mut o: i64,
        n: i64,
        mut f: impl FnMut(&mut Self, &str, i64, i64) -> R<()>,
    ) -> R<i64> {
        for _ in 0..n {
            let name = self.utf8_at(o)?;
            let len = self.i32(o + 2)?;
            o += 6;
            match name.as_deref() {
                Some(s) if KNOWN.split(' ').any(|k| k == s) => f(self, s, o, len)?,
                _ if len < 0 => return Err(NASE.to_string()),
                _ if o + len > self.b.len() as i64 => return Err(aioobe(o + len, self.b.len())),
                _ => {}
            }
            o += len;
        }
        Ok(o)
    }

    /// What `ClassReader` reads of an attribute of a class, field or method as it walks them.
    fn visit(&mut self, name: &str, p: i64) -> R<()> {
        match name {
            "SourceFile" | "Signature" => drop(self.utf8_at(p)?),
            "ConstantValue" if self.u16(p)? != 0 => self.konst(self.u16(p)?)?,
            "InnerClasses" => {
                for i in 0..self.u16(p)? {
                    let e = p + 2 + 8 * i;
                    self.class_at(e)?;
                    self.class_at(e + 2)?;
                    self.utf8_at(e + 4)?;
                    self.u16(e + 6)?;
                }
            }
            "RuntimeVisibleAnnotations" | "RuntimeInvisibleAnnotations" => {
                let mut q = p + 2;
                for _ in 0..self.u16(p)? {
                    q = self.annot(q)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// An `annotation` structure at `p`: the offset after it.
    fn annot(&mut self, p: i64) -> R<i64> {
        self.utf8_at(p)?;
        self.elems(p + 2, true)
    }

    /// `readElementValues`: the offset after the values at `o` (`named`: with their names).
    fn elems(&mut self, o: i64, named: bool) -> R<i64> {
        let mut p = o + 2;
        for _ in 0..self.u16(o)? {
            if named {
                self.utf8_at(p)?;
                p += 2;
            }
            p = self.elem(p)?;
        }
        Ok(p)
    }

    /// `readElementValue` with a visitor: the offset after the value at `o`.
    fn elem(&mut self, o: i64) -> R<i64> {
        let p = o + 1;
        match self.u8(o)? as u8 {
            b'B' | b'C' | b'S' | b'Z' => self.cpo(self.u16(p)?).map(drop)?,
            b'D' | b'F' | b'I' | b'J' => self.konst(self.u16(p)?)?,
            b's' => drop(self.utf8_at(p)?),
            b'e' => {
                self.utf8_at(p)?;
                self.utf8_at(p + 2)?;
                return Ok(p + 4);
            }
            b'c' => {
                let desc = self.utf8_at(p)?.ok_or(NPE)?;
                if !"VZCBSIFJD[L(".contains(desc.chars().next().ok_or(SIOOBE)?) {
                    return Err(IAE.to_string());
                }
            }
            b'@' => return self.annot(p),
            b'[' => return self.elems(p, false),
            _ => return Err(IAE.to_string()),
        }
        Ok(p + 2)
    }

    /// `new ClassReader(bytes)` and `accept(classNode, EXPAND_FRAMES)`.
    fn accept(&mut self) -> R<()> {
        let major = self.u16(6)? as i16;
        if major > 62 {
            return Err(format!(
                "{IAE}: Unsupported class file major version {major}"
            ));
        }
        let n = self.u16(8)? as usize;
        (self.cp, self.utf) = (vec![0; n], vec![None; n]);
        let (mut i, mut h) = (1, 10);
        while i < n {
            self.cp[i] = h + 1;
            i += 1;
            h += match self.u8(h)? {
                9..=12 | 3 | 4 | 17 | 18 => 5,
                5 | 6 => {
                    i += 1;
                    9
                }
                1 => {
                    let size = 3 + self.u16(h + 1)?;
                    self.max = self.max.max(size);
                    size
                }
                15 => 4,
                7 | 8 | 16 | 19 | 20 => 3,
                _ => return Err(IAE.to_string()),
            };
        }
        self.u16(h)?;
        self.class_at(h + 2)?;
        self.class_at(h + 4)?;
        let interfaces = self.u16(h + 6)?;
        for i in 0..interfaces {
            self.class_at(h + 8 + 2 * i)?;
        }
        let first = h + 8 + 2 * interfaces;
        let mut o = first;
        for _ in 0..2 {
            let n = self.u16(o)?;
            o += 2;
            for _ in 0..n {
                let attrs = self.u16(o + 6)?;
                o += 8;
                for _ in 0..attrs {
                    o += 6 + self.i32(o + 2)?;
                }
            }
        }
        let n = self.u16(o)?;
        self.attrs(o + 2, n, |s, name, p, _| s.visit(name, p))?;
        self.cpo(1)?;
        o = first;
        for methods in [false, true] {
            let n = self.u16(o)?;
            o += 2;
            for _ in 0..n {
                self.utf8_at(o + 2)?;
                self.utf8_at(o + 4)?;
                let (n, mut code) = (self.u16(o + 6)?, None);
                o = self.attrs(o + 8, n, |s, name, p, _| {
                    if methods && name == "Code" {
                        code = Some(p);
                    }
                    s.visit(name, p)
                })?;
                if let Some(c) = code {
                    self.code(c)?;
                }
            }
        }
        Ok(())
    }

    /// `readCode`'s length of the instruction at `p` (offset `off`); with `lb`, the labels it
    /// refers to are created (the first pass).
    fn step(&self, p: i64, off: i64, mut lb: Option<&mut Labels>) -> R<i64> {
        let first_pass = lb.is_some();
        let mut jump = |target: i64, len: i64| -> R<i64> {
            if let Some(lb) = lb.as_deref_mut() {
                mk(lb, off + target)?;
            }
            Ok(p + len)
        };
        let op = self.u8(p)?;
        match op {
            0..=15 | 26..=53 | 59..=131 | 133..=152 | 172..=177 | 190 | 191 | 194 | 195 => {
                Ok(p + 1)
            }
            16 | 18 | 21..=25 | 54..=58 | 169 | 188 => Ok(p + 2),
            17 | 19 | 20 | 132 | 178..=184 | 187 | 189 | 192 | 193 => Ok(p + 3),
            185 | 186 => Ok(p + 5),
            197 => Ok(p + 4),
            153..=168 | 198 | 199 => jump(i64::from(self.u16(p + 1)? as i16), 3),
            202..=219 => jump(self.u16(p + 1)?, 3),
            200 | 201 | 220 => jump(self.i32(p + 1)?, 5),
            196 => match self.u8(p + 1)? {
                21..=25 | 54..=58 | 169 => Ok(p + 4),
                132 => Ok(p + 6),
                _ => Err(IAE.to_string()),
            },
            170 | 171 => {
                let mut q = p + 4 - (off & 3);
                jump(self.i32(q)?, 0)?;
                let (n, width) = if op == 170 {
                    q += 12;
                    let (lo, hi) = (self.i32(q - 8)? as i32, self.i32(q - 4)? as i32);
                    (i64::from(hi.wrapping_sub(lo).wrapping_add(1)), 4)
                } else {
                    q += 8;
                    (self.i32(q - 4)?, 8)
                };
                if n < 0 && !first_pass {
                    return Err(NASE.to_string());
                }
                for _ in 0..n {
                    jump(self.i32(q + width - 4)?, 0)?;
                    q += width;
                }
                Ok(q)
            }
            _ => Err(IAE.to_string()),
        }
    }

    /// `readVerificationTypeInfo`: the offset after it.
    fn vti(&mut self, p: i64, lb: &mut Labels) -> R<i64> {
        match self.u8(p)? {
            0..=6 => Ok(p + 1),
            7 => self.class_at(p + 1).map(|_| p + 3),
            8 => mk(lb, self.u16(p + 1)?).map(|()| p + 3),
            _ => Err(IAE.to_string()),
        }
    }

    /// `readStackMapFrame`: the offset after the frame at `o` and the bytecode offset it applies to.
    fn frame(&mut self, o: i64, compressed: bool, at: i64, lb: &mut Labels) -> R<(i64, i64)> {
        let ft = if compressed { self.u8(o)? } else { 255 };
        let mut p = o + i64::from(compressed);
        let (delta, singles, lists) = match ft {
            0..=63 => (ft, 0, 0),
            64..=127 => (ft - 64, 1, 0),
            247..=255 => {
                p += 2;
                (
                    self.u16(p - 2)?,
                    [1, 0, 0, 0, 0, ft - 251, ft - 251, ft - 251, 0][ft as usize - 247],
                    i64::from(ft == 255) * 2,
                )
            }
            _ => return Err(IAE.to_string()),
        };
        for _ in 0..singles {
            p = self.vti(p, lb)?;
        }
        for _ in 0..lists {
            let n = self.u16(p)?;
            p += 2;
            for _ in 0..n {
                p = self.vti(p, lb)?;
            }
        }
        let at = if compressed { at } else { -1 } + delta + 1;
        mk(lb, at)?;
        Ok((p, at))
    }

    /// `SignerMapper.scan` for one `INVOKEVIRTUAL`: owner and name are the `MethodInsnNode`'s
    /// (null when the constant pool index is 0, which makes `equals` throw).
    fn invoke(&mut self, owner: Option<&str>, name: Option<&str>, h: &Hist) {
        let hit = || -> R<Option<String>> {
            if owner.ok_or(NPE)? != "java/lang/Class" || name.ok_or(NPE)? != "getSigners" {
                return Ok(None);
            }
            match (&h.0, &h.1) {
                (None, _) => Err(NPE.to_string()),
                (_, Some(Node::Field(d))) => class_name(d.as_deref()).map(Some),
                _ => Ok(None),
            }
        };
        match hit() {
            Ok(found) => self.found.extend(found),
            Err(e) => drop(self.err.get_or_insert(e)),
        }
    }

    /// `readCode`: walks the `Code` attribute at `o` and feeds the nodes of its method to the scan.
    fn code(&mut self, o: i64) -> R<()> {
        let n = self.i32(o + 4)?;
        let (start, end) = (o + 8, o + 8 + n);
        if n > self.b.len() as i64 - start {
            return Err(IAE.to_string());
        }
        let mut lb: Vec<Option<u32>> =
            vec![None; usize::try_from(n + 1).map_err(|_| NASE.to_string())?];
        let mut p = start;
        while p < end {
            p = self.step(p, p - start, Some(&mut lb))?;
        }
        let tries = self.u16(p)?;
        p += 2;
        for _ in 0..tries {
            for k in 0..3 {
                mk(&mut lb, self.u16(p + 2 * k)?)?;
            }
            let catch = self.cpo(self.u16(p + 6)?)?;
            self.utf8_at(catch)?;
            p += 8;
        }
        let (mut smf, mut smt_end, mut compressed) = (0, 0, true);
        let attrs = self.u16(p)?;
        self.attrs(p + 2, attrs, |s, name, q, len| {
            match name {
                "LocalVariableTable" => {
                    for k in 0..s.u16(q)? {
                        let e = q + 2 + 10 * k;
                        let (a, l) = (s.u16(e)?, s.u16(e + 2)?);
                        mk(&mut lb, a)?;
                        mk(&mut lb, a + l)?;
                        s.utf8_at(e + 4)?;
                        s.utf8_at(e + 6)?;
                    }
                }
                "LineNumberTable" => {
                    for k in 0..s.u16(q)? {
                        let (a, line) = (s.u16(q + 2 + 4 * k)?, s.u16(q + 4 + 4 * k)?);
                        mk(&mut lb, a)?;
                        if let Some(Some(l)) = lb.get_mut(a as usize) {
                            *l += u32::from(*l > 0 || line != 0);
                        }
                    }
                }
                "StackMapTable" | "StackMap" => {
                    (smf, smt_end, compressed) = (q + 2, q + len, name == "StackMapTable")
                }
                "RuntimeVisibleTypeAnnotations" | "RuntimeInvisibleTypeAnnotations" => {
                    let mut t = q + 2;
                    for _ in 0..s.u16(q)? {
                        t = match s.u8(t)? {
                            0x40 | 0x41 => {
                                let (cnt, mut e) = (s.u16(t + 1)?, t + 3);
                                for _ in 0..cnt {
                                    let (a, l) = (s.u16(e)?, s.u16(e + 2)?);
                                    mk(&mut lb, a)?;
                                    mk(&mut lb, a + l)?;
                                    e += 6;
                                }
                                e
                            }
                            0x47..=0x4B => t + 4,
                            0x10..=0x12 | 0x17 | 0x42..=0x46 => t + 3,
                            _ => return Err(IAE.to_string()),
                        };
                        t = s.annot(t + 1 + 2 * s.u8(t)?)?;
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        for q in if smf != 0 { smf..smt_end - 2 } else { 0..0 } {
            if self.u8(q)? == 8 {
                let pc = self.u16(q + 1)?;
                if pc < n && self.u8(start + pc)? == 0xBB {
                    mk(&mut lb, pc)?;
                }
            }
        }
        let (mut fo, mut hist, mut insert) = (-1, Hist::default(), false);
        p = start;
        while p < end {
            let off = p - start;
            if let Some(Some(lines)) = lb.get(off as usize) {
                for _ in 0..=(*lines).min(2) {
                    hist.push(Node::Plain);
                }
            }
            while smf != 0 && (fo == off || fo == -1) {
                if fo != -1 {
                    hist.push(Node::Plain);
                    insert = false;
                }
                (smf, fo) = if smf < smt_end {
                    self.frame(smf, compressed, fo, &mut lb)?
                } else {
                    (0, fo)
                };
            }
            if insert {
                return Err(IAE.to_string());
            }
            let op = self.u8(p)?;
            let next = self.step(p, off, None)?;
            let mut node = Node::Plain;
            match op {
                178..=185 => {
                    let r = self.cpo(self.u16(p + 1)?)?;
                    let (owner, name, desc) = self.member(r, op > 181)?;
                    if op < 182 {
                        node = Node::Field(desc);
                    } else if op == 182 {
                        self.invoke(owner.as_deref(), name.as_deref(), &hist);
                    }
                }
                18 => self.konst(self.u8(p + 1)?)?,
                19 | 20 => self.konst(self.u16(p + 1)?)?,
                187 | 189 | 192 | 193 | 197 => drop(self.class_at(p + 1)?),
                202..=215 | 218 | 219 => {
                    mk(&mut lb, off + 3)?;
                    hist.push(Node::Plain);
                    insert = true;
                }
                220 => insert = true,
                _ => {}
            }
            hist.push(node);
            p = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_class_names_match_asm() {
        assert_eq!(class_name(Some("Lcom/foo/Bar;")).unwrap(), "com.foo.Bar");
        assert_eq!(class_name(Some("[Lcom/foo/Bar;")).unwrap(), "com.foo.Bar[]");
        assert_eq!(class_name(Some("[[I")).unwrap(), "int[][]");
        assert_eq!(class_name(Some("Z")).unwrap(), "boolean");
        assert_eq!(class_name(Some("D")).unwrap(), "double");
    }

    #[test]
    fn blacklist_includes_defaults_and_rejects_bad_class() {
        let bl =
            signer_blacklist(std::iter::empty(), std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(bl, vec![CALLBACKS.to_string(), HOOKS.to_string()]);
        assert!(scan_class_bytes(&[0, 0, 0, 0, 0, 0, 0, 52]).is_err());
        assert!(
            scan("not!b64".to_string())
                .unwrap()
                .contains("invalidInput")
        );
    }
}
