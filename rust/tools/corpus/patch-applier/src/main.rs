//! `patch-applier-corpus <dir> <patches.zip> <repository2>`: reads the originals `PatchCorpus.java` wrote
//! to `<dir>/corpus.bin`, runs `apply_patches_in_place` over `<patches.zip>` (the real resource; its SHA-256
//! must be the one `meta.txt` says Java read) with `<repository2>` as the repository for the version check,
//! and compares with what the production `PatchApplier.applyPatches()` did: the lines it printed, and the
//! SHA-256 of every class of both buckets before and after (`expected.txt`).

use patch_applier_rs::port::apply_patches_in_place;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, env, fs, path::Path, process::ExitCode, time::Instant};

type Classes = HashMap<String, Vec<u8>>;

fn hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// `corpus.bin`: per class a bucket byte (0 gamepack, 1 runelite), a modified-UTF name, an int length and the bytes.
fn read_corpus(bin: &[u8]) -> [Classes; 2] {
    let (mut at, mut buckets) = (0, [Classes::new(), Classes::new()]);
    while at < bin.len() {
        let bucket = usize::from(bin[at]);
        let name_len = usize::from(u16::from_be_bytes([bin[at + 1], bin[at + 2]]));
        let name = String::from_utf8(bin[at + 3..at + 3 + name_len].to_vec()).expect("class names are ASCII");
        at += 3 + name_len;
        let len = u32::from_be_bytes([bin[at], bin[at + 1], bin[at + 2], bin[at + 3]]) as usize;
        buckets[bucket].insert(name, bin[at + 4..at + 4 + len].to_vec());
        at += 4 + len;
    }
    buckets
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, dir, zip_path, repo] = &args[..] else {
        eprintln!("usage: patch-applier-corpus <dir> <patches.zip> <repository2>");
        return ExitCode::from(2);
    };
    let read = |name: &str| fs::read(format!("{dir}/{name}")).unwrap_or_else(|e| panic!("{dir}/{name}: {e}"));
    let text = |name: &str| String::from_utf8(read(name)).expect("UTF-8");
    let mut libs = read_corpus(&read("corpus.bin"));
    let zip = fs::read(zip_path).unwrap_or_else(|e| panic!("{zip_path}: {e}"));
    let meta = text("meta.txt");
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failures.push(what);
        }
    };
    check(
        meta.lines().next() == Some(&format!("patches.zip sha256 {}", hex(&zip))),
        "the patches.zip Java read is not the file given".into(),
    );
    let java_millis = meta.lines().find_map(|l| l.strip_prefix("applyPatches millis ")).unwrap_or("?");

    // what Java did, per class
    let mut expected: HashMap<(usize, String), (String, String)> = HashMap::new();
    for line in text("expected.txt").lines() {
        let f: Vec<&str> = line.split('\t').collect();
        expected.insert((f[0].parse().expect("bucket"), f[1].to_string()), (f[2].to_string(), f[3].to_string()));
    }
    let before: Vec<(usize, String, String)> = (0..2)
        .flat_map(|b| libs[b].iter().map(move |(n, d)| (b, n.clone(), hex(d))))
        .collect();
    for (b, name, sha) in &before {
        check(expected.get(&(*b, name.clone())).map(|e| &e.0) == Some(sha), format!("original of {b}/{name} differs from Java's"));
    }
    check(before.len() == expected.len(), format!("{} classes here, {} in Java's run", before.len(), expected.len()));

    let [gamepack, runelite] = &mut libs;
    let start = Instant::now();
    let result = apply_patches_in_place(Some(&zip), Path::new(repo), gamepack, runelite);
    let rust_micros = start.elapsed().as_micros();
    let (applied, stdout, stderr) = match result {
        Ok(o) => ((o.gamepack_applied, o.runelite_applied), o.stdout, o.stderr),
        Err((e, ..)) => {
            println!("apply_patches_in_place failed: {}: {:?}", e.class, e.message);
            return ExitCode::FAILURE;
        }
    };
    check(stdout == lines(&text("stdout.txt")), format!("stdout differs: {stdout:?}"));
    let java_err = lines(&text("stderr.txt"));
    check(stderr == java_err, format!("stderr differs: {} lines here, {} in Java's run", stderr.len(), java_err.len()));

    let mut changed = 0;
    for (b, name, _) in &before {
        let after = hex(&libs[*b][name]);
        let java = expected.get(&(*b, name.clone())).map(|e| e.1.as_str());
        changed += usize::from(Some(&after) != expected.get(&(*b, name.clone())).map(|e| &e.0));
        check(java == Some(after.as_str()), format!("patched {b}/{name}: Java {java:?}, Rust {after}"));
    }
    println!("{}", stdout.join("\n"));
    println!(
        "classes={} changed={changed} gamepack_applied={} runelite_applied={} warnings={} java={java_millis}ms rust={:.1}ms",
        before.len(),
        applied.0,
        applied.1,
        stderr.len(),
        rust_micros as f64 / 1000.0
    );
    for f in failures.iter().take(20) {
        println!("MISMATCH {f}");
    }
    println!("{} mismatches", failures.len());
    if failures.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
