//! `artifact-loader-corpus <repo-dir> <expected.txt> <gamepack-jar> [--show N]`: loads `<repo-dir>` with
//! `load_artifact_maps` (the gamepack is `<gamepack-jar>`, served by a local listener) and compares what it
//! returns, as the lines `ArtifactReader.readRepoAndGamepackFlat` returns, with the file `ArtifactCorpus.java`
//! wrote from the real thing: `JAR:`, `RL:`, `OTHER:`, `GP:` and `CERT:` lines (class names with the SHA-256 of
//! their bytes, certificates as the SHA-256 of each DER), then `STDERR:` lines, or `EXC:class|message` when
//! the load ended with an exception. Lines starting with `#` are notes. Prints counts and the first mismatches.

use artifact_loader_rs::port::load_artifact_maps;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use std::{env, fs, thread};

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A loopback server answering every request with `jar`; returns its base URL.
fn serve(jar: Vec<u8>) -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let base = format!("http://{}", listener.local_addr().map_err(|e| e.to_string())?);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0u8; 4096]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", jar.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&jar));
        }
    });
    Ok(base)
}

fn run(args: &[String]) -> Result<bool, String> {
    let [repo, expected, gamepack, ..] = args else { return Err("usage: artifact-loader-corpus <repo-dir> <expected.txt> <gamepack-jar> [--show N]".into()) };
    let show: usize = args.iter().position(|a| a == "--show").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()).unwrap_or(20);
    let expected = fs::read_to_string(expected).map_err(|e| format!("{expected}: {e}"))?;
    let want: Vec<&str> = expected.lines().filter(|l| !l.starts_with('#')).collect();
    let jar = fs::read(gamepack).map_err(|e| format!("{gamepack}: {e}"))?;
    let name = Path::new(gamepack).file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let version = name.strip_prefix("injected-client-").and_then(|n| n.strip_suffix(".jar")).ok_or("the gamepack must be injected-client-<version>.jar")?;
    let base = serve(jar)?;
    let started = Instant::now();
    let loaded = load_artifact_maps(Path::new(repo), Some(version), "http://127.0.0.1:9/bootstrap.json", &base, None);
    let elapsed = started.elapsed();
    let mut got = Vec::new();
    let stderr = match &loaded {
        Ok(libs) => {
            got.extend(libs.jar_urls.iter().map(|u| format!("JAR:{}", u.rsplit('/').next().unwrap_or_default())));
            for (tag, classes) in [("RL", &libs.runelite), ("OTHER", &libs.other), ("GP", &libs.gamepack)] {
                got.extend(classes.iter().map(|(class, bytes)| format!("{tag}:{class}={}", sha(bytes))));
            }
            for (class, url, ders) in &libs.certs {
                got.push(format!("CERT:{class}|{url}|{}", ders.iter().map(|d| sha(d)).collect::<Vec<_>>().join(",")));
            }
            &libs.stderr
        }
        Err(e) => {
            got.push(format!("EXC:{}|{}", e.class, e.message.as_deref().unwrap_or("null")));
            &e.stderr
        }
    };
    got.extend(stderr.iter().map(|l| format!("STDERR:{l}")));
    let mismatches: Vec<usize> = (0..want.len().max(got.len())).filter(|&i| want.get(i).copied() != got.get(i).map(String::as_str)).collect();
    for &i in mismatches.iter().take(show) {
        println!("MISMATCH line {i}\n  java: {}\n  rust: {}", want.get(i).copied().unwrap_or("<none>"), got.get(i).map_or("<none>", String::as_str));
    }
    let count = |tag: &str| got.iter().filter(|l| l.starts_with(tag)).count();
    println!(
        "jars={} classes={} gamepack={} signed={} stderr={} exception={} lines={} mismatches={} rust={}ms",
        count("JAR:"),
        count("RL:") + count("OTHER:"),
        count("GP:"),
        count("CERT:"),
        count("STDERR:"),
        count("EXC:"),
        got.len(),
        mismatches.len(),
        elapsed.as_millis()
    );
    Ok(mismatches.is_empty())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}
