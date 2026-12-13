//! `signer-mapper-corpus <dir> [--show N]`: runs `scan_class_bytes` over `<dir>/corpus.bin` and
//! compares each answer with the line `SignerCorpus.java` wrote to `<dir>/expected.txt`
//! (label TAB OK and escaped names, or label TAB ERR, the Java exception class and where ASM threw).
//! Prints the first N mismatches and, per (Java throw site, Java answer, Rust answer), how many.

use signer_mapper_rs::port::scan_class_bytes;
use std::{collections::BTreeMap, env, fs, process::ExitCode};

/// `SeamJson.escapeString`.
fn escape(s: &str) -> String {
    let mut out = String::from("\"");
    for u in s.encode_utf16() {
        match u8::try_from(u) {
            Ok(b'"') => out.push_str("\\\""),
            Ok(b'\\') => out.push_str("\\\\"),
            Ok(b @ 0x20..=0x7E) => out.push(char::from(b)),
            _ => out.push_str(&format!("\\u{u:04x}")),
        }
    }
    out.push('"');
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let Some(dir) = args.get(1) else {
        eprintln!("usage: signer-mapper-corpus <dir> [--show N]");
        return ExitCode::from(2);
    };
    let show: usize = args.iter().position(|a| a == "--show").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()).unwrap_or(20);
    let (Ok(bin), Ok(expected)) = (fs::read(format!("{dir}/corpus.bin")), fs::read_to_string(format!("{dir}/expected.txt"))) else {
        eprintln!("cannot read {dir}/corpus.bin and expected.txt");
        return ExitCode::from(2);
    };
    let (mut at, mut total, mut mismatches, mut java_errors) = (0usize, 0usize, 0usize, 0usize);
    let mut by_cause: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for line in expected.lines() {
        let Some(len) = bin.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize) else {
            eprintln!("corpus.bin ends before line {total}");
            return ExitCode::from(2);
        };
        let class = &bin[at + 4..at + 4 + len];
        at += 4 + len;
        total += 1;
        let (label, answer) = line.split_once('\t').unwrap_or((line, ""));
        let (want, site) = match answer.starts_with("ERR\t") {
            true => answer.rsplit_once('\t').map_or((answer, ""), |(a, s)| (a, s)),
            false => (answer, ""),
        };
        java_errors += usize::from(want.starts_with("ERR"));
        let got = match scan_class_bytes(class) {
            Ok(names) => names.iter().fold(String::from("OK"), |acc, n| format!("{acc}\t{}", escape(n))),
            Err(e) => format!("ERR\t{}", e.split(':').next().unwrap_or_default()),
        };
        if got != want {
            mismatches += 1;
            let short = |s: &str| s.rsplit('.').next().unwrap_or(s).split('\t').next_back().unwrap_or(s).to_string();
            let rust = if got.starts_with("ERR") { short(&got) } else { "OK".to_string() };
            *by_cause.entry((site.to_string(), short(want), rust)).or_default() += 1;
            if mismatches <= show {
                println!("MISMATCH {label}\n  java: {answer}\n  rust: {got}");
            }
        }
    }
    let mut causes: Vec<_> = by_cause.into_iter().collect();
    causes.sort_by_key(|c| std::cmp::Reverse(c.1));
    for ((site, java, rust), n) in causes.iter().take(40) {
        println!("{n:7}  java {java:36} at {site:28} rust {rust}");
    }
    println!("classes={total} javaErrors={java_errors} mismatches={mismatches}");
    if mismatches == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
