//! `trajectory-corpus <out>`: replays what `LegacyCorpus.java walk` wrote into `<out>` through the port and compares each
//! scenario's answer with the Java generator's, text for text (a path is integers, so there is no tolerance to apply).
//! Prints counts and the numbers of the scenarios that differ, never a record or a path: the records may be a real
//! user's, so the caller deletes `<out>` when done. Exit code 0 when every scenario is equal, 1 when one differs, 2 when
//! the corpus cannot be read.

use std::process::ExitCode;
use trajectory_rs::port::generate_series;

struct Reader {
    buf: Vec<u8>,
    pos: usize,
}

impl Reader {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        let end = end.ok_or_else(|| format!("corpus.bin ends early at byte {}", self.pos))?;
        let bytes = &self.buf[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(i64::from_be_bytes(a))
    }

    fn bool(&mut self) -> Result<bool, String> {
        Ok(self.take(1)?[0] != 0)
    }

    /// `DataOutputStream.writeUTF`: a 16-bit length and the (here always ASCII) bytes.
    fn utf(&mut self) -> Result<String, String> {
        let b = self.take(2)?;
        let n = usize::from(u16::from_be_bytes([b[0], b[1]]));
        String::from_utf8(self.take(n)?.to_vec()).map_err(|e| e.to_string())
    }

    fn count(&mut self) -> Result<usize, String> {
        usize::try_from(self.i32()?).map_err(|_| "negative count".to_string())
    }
}

fn run(dir: &str) -> Result<bool, String> {
    let buf = std::fs::read(format!("{dir}/corpus.bin")).map_err(|e| format!("corpus.bin: {e}"))?;
    let expected = std::fs::read_to_string(format!("{dir}/expected.txt"))
        .map_err(|e| format!("expected.txt: {e}"))?;
    let expected: Vec<&str> = expected.lines().collect();
    let mut r = Reader { buf, pos: 0 };
    if r.i32()? != 0x5452_4A43 {
        return Err("corpus.bin is not a LegacyCorpus corpus".to_string());
    }
    let records = r.count()?;
    let mut db_counts = Vec::with_capacity(records);
    for _ in 0..records {
        db_counts.push(i64::from(r.i32()?));
    }
    let points = r.count()?;
    let (mut db_xs, mut db_ys, mut db_ts) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..points {
        db_xs.push(i64::from(r.i32()?));
        db_ys.push(i64::from(r.i32()?));
        db_ts.push(r.i64()?);
    }
    let scenarios = r.count()?;
    if expected.len() != scenarios {
        return Err(format!(
            "{} expected answers for {scenarios} scenarios",
            expected.len()
        ));
    }
    let mut differing = Vec::new();
    let mut errors = 0usize;
    for (i, want) in expected.iter().enumerate() {
        let seed = r.i64()?;
        let mut ints = Vec::new();
        for _ in 0..11 {
            ints.push(i64::from(r.i32()?));
        }
        let mut doubles = Vec::new();
        for _ in 0..7 {
            doubles.push(f64::from_bits(r.i64()? as u64));
        }
        let noise = r.utf()?;
        let calls = r.count()?;
        let (mut sx, mut sy, mut ex, mut ey, mut at) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for _ in 0..calls {
            sx.push(i64::from(r.i32()?));
            sy.push(i64::from(r.i32()?));
            ex.push(i64::from(r.i32()?));
            ey.push(i64::from(r.i32()?));
            at.push(r.i64()?);
        }
        let (mut add_counts, mut add_xs, mut add_ys, mut add_ts) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        if r.bool()? {
            for _ in 0..calls {
                add_counts.push(i64::from(r.i32()?));
            }
            for _ in 0..r.count()? {
                add_xs.push(i64::from(r.i32()?));
                add_ys.push(i64::from(r.i32()?));
                add_ts.push(r.i64()?);
            }
        }
        let got = generate_series(
            db_counts.clone(),
            db_xs.clone(),
            db_ys.clone(),
            db_ts.clone(),
            sx,
            sy,
            ex,
            ey,
            at,
            add_counts,
            add_xs,
            add_ys,
            add_ts,
            seed,
            ints,
            doubles,
            noise,
        );
        match got {
            Ok(text) if text == *want => {}
            Ok(_) => differing.push(i),
            Err(_) => {
                errors += 1;
                differing.push(i);
            }
        }
    }
    println!(
        "records={records} points={points} scenarios={scenarios} equal={} differing={} portErrors={errors}",
        scenarios - differing.len(),
        differing.len()
    );
    if !differing.is_empty() {
        let shown: Vec<String> = differing.iter().take(20).map(usize::to_string).collect();
        println!("differing scenarios (0-based): {}", shown.join(", "));
    }
    Ok(differing.is_empty())
}

fn main() -> ExitCode {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("usage: trajectory-corpus <out dir written by LegacyCorpus.java walk>");
        return ExitCode::from(2);
    };
    match run(&dir) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("trajectory-corpus: {e}");
            ExitCode::from(2)
        }
    }
}
