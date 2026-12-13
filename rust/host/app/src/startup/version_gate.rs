//! Pre-JVM version gate (process model step 6; mirrors `VitaLite.isOutOfDate` and
//! the HTTP decision logic of `SelfUpdate.checkAndUpdate`).

use std::fs::File;
use std::io::Read;
use std::path::Path;
use versioning_rs::port::{
    BOOTSTRAP_URL, LATEST_RELEASE_URL, RELEASES_BASE_URL, is_running_from_shaded_jar,
    latest_vitalite_tag, live_runelite_version, release_exists_for_rl, vita_version_from_manifest,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDialog {
    UpdateAvailable {
        current: String,
        target: String,
        vita: bool,
    },
    WaitForUpdate {
        rl_version: String,
    },
    OutOfDate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAction {
    Proceed,
    Exit(i32),
    ShowDialogAndExit0 {
        dialog: UpdateDialog,
        after_stderr: Option<String>,
    },
}

/// Reads `META-INF/MANIFEST.MF` bytes from `jar_path` if present.
pub fn read_jar_manifest(jar_path: &Path) -> Option<Vec<u8>> {
    let file = File::open(jar_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut entry = archive.by_name("META-INF/MANIFEST.MF").ok()?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Extracts `-Dforced.runelite.version=<val>` from `-J` JVM options if present (last wins).
pub fn forced_version_from_jvm_opts(jvm_opts: &[String]) -> Option<&str> {
    let mut found = None;
    for opt in jvm_opts {
        if let Some(val) = opt.strip_prefix("-Dforced.runelite.version=") {
            found = Some(val);
        }
    }
    found
}

/// Runs the pre-JVM unlogged version gate against live endpoints.
pub fn run_version_gate(jar_path: &Path, jvm_opts: &[String], app_args: &[String]) -> GateAction {
    let manifest_bytes = read_jar_manifest(jar_path);
    let forced = forced_version_from_jvm_opts(jvm_opts);
    let jar_str = jar_path.to_string_lossy();
    let classpath = jar_str.as_ref();

    evaluate_version_gate(
        manifest_bytes.as_deref(),
        &jar_str,
        classpath,
        forced,
        app_args,
        BOOTSTRAP_URL,
        LATEST_RELEASE_URL,
        RELEASES_BASE_URL,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_version_gate(
    manifest_bytes: Option<&[u8]>,
    jar_path: &str,
    classpath: &str,
    forced: Option<&str>,
    app_args: &[String],
    bootstrap_url: &str,
    latest_release_url: &str,
    releases_base_url: &str,
) -> GateAction {
    let current = match vita_version_from_manifest(
        Some(manifest_bytes.unwrap_or(&[])),
        forced,
        bootstrap_url,
        None,
    ) {
        Ok(outcome) => {
            for line in &outcome.diag.stdout {
                println!("{line}");
            }
            for line in &outcome.diag.stderr {
                eprintln!("{line}");
            }
            outcome.value
        }
        Err(e) => {
            eprintln!("{e}");
            return GateAction::Exit(0);
        }
    };

    if !is_running_from_shaded_jar(jar_path, classpath) {
        return GateAction::Proceed;
    }

    let live_outcome = live_runelite_version(forced, bootstrap_url, None);
    for line in &live_outcome.diag.stderr {
        eprintln!("{line}");
    }
    if live_outcome.value == "unknown" {
        eprintln!(
            "Warning: Could not check for updates (java.io.IOException: the live RuneLite version could not be read). Starting VitaLite version {current} anyway."
        );
        return GateAction::Proceed;
    }
    let live_rl = live_outcome.value;

    let latest_vita = match latest_vitalite_tag(latest_release_url, None) {
        Ok(tag) => tag,
        Err(e) => {
            eprintln!(
                "Warning: Could not check for updates ({e}). Starting VitaLite version {current} anyway."
            );
            return GateAction::Proceed;
        }
    };

    if !current.starts_with(&live_rl) {
        println!("VitaLite version {current} is out of date. Latest version is {live_rl}.");
        if let Some(code) = run_options_side_effects(app_args) {
            return GateAction::Exit(code);
        }

        // Mirror `SelfUpdate.checkAndUpdate()` HTTP decision.
        let check_live = live_runelite_version(forced, bootstrap_url, None).value;
        println!("Live RuneLite version: {check_live}");
        println!("Current VitaLite version: {current}");
        if current == check_live {
            println!("VitaLite is already up to date for RuneLite v{check_live}");
            eprintln!(
                "Warning: You are running VitaLite version {current} but the latest version is {live_rl}. Please update to the latest version."
            );
            return GateAction::Exit(0);
        }

        return match release_exists_for_rl(releases_base_url, &check_live, None) {
            Ok(true) => GateAction::ShowDialogAndExit0 {
                dialog: UpdateDialog::UpdateAvailable {
                    current: current.clone(),
                    target: check_live,
                    vita: false,
                },
                after_stderr: Some(format!(
                    "Warning: You are running VitaLite version {current} but the latest version is {live_rl}. Please update to the latest version."
                )),
            },
            Ok(false) => GateAction::ShowDialogAndExit0 {
                dialog: UpdateDialog::WaitForUpdate {
                    rl_version: check_live,
                },
                after_stderr: Some(format!(
                    "Warning: You are running VitaLite version {current} but the latest version is {live_rl}. Please update to the latest version."
                )),
            },
            Err(e) => GateAction::ShowDialogAndExit0 {
                dialog: UpdateDialog::OutOfDate,
                after_stderr: Some(format!(
                    "java.io.IOException: Update check failed: {}",
                    e.message.as_deref().unwrap_or(e.class)
                )),
            },
        };
    }

    if current != latest_vita {
        println!("VitaLite version {current} is out of date. Latest version is {latest_vita}.");
        if let Some(code) = run_options_side_effects(app_args) {
            return GateAction::Exit(code);
        }
        return GateAction::ShowDialogAndExit0 {
            dialog: UpdateDialog::UpdateAvailable {
                current: current.clone(),
                target: latest_vita.clone(),
                vita: true,
            },
            after_stderr: Some(format!(
                "Warning: You are running VitaLite version {current} but the latest version is {latest_vita}. Please update to the latest version."
            )),
        };
    }

    println!("VitaLite version {current} is up to date.");
    GateAction::Proceed
}

fn run_options_side_effects(app_args: &[String]) -> Option<i32> {
    let parsed = options_parser_rs::port::parse_options(app_args);
    for line in &parsed.stdout {
        println!("{line}");
    }
    for line in &parsed.stderr {
        eprintln!("{line}");
    }
    parsed.exit_code
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    fn start_mock_http(responses: Vec<(String, u16, String)>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let count = responses.len();
        let handle = thread::spawn(move || {
            for _ in 0..count {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body) = responses
                    .iter()
                    .find(|(p, _, _)| p == path)
                    .map(|(_, s, b)| (*s, b.as_str()))
                    .unwrap_or((404, "not found"));
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn up_to_date_shaded_jar_proceeds() {
        let (base, h) = start_mock_http(vec![
            (
                "/bootstrap.json".into(),
                200,
                r#"{"version":"1.13.10"}"#.into(),
            ),
            ("/latest".into(), 200, r#"{"tag_name":"1.13.10_4"}"#.into()),
        ]);
        let manifest = b"Manifest-Version: 1.0\r\nImplementation-Version: 1.13.10_4\r\n\r\n";
        let action = evaluate_version_gate(
            Some(manifest),
            "C:/VitaLite.jar",
            "C:/VitaLite.jar",
            None,
            &[],
            &format!("{base}/bootstrap.json"),
            &format!("{base}/latest"),
            &format!("{base}/tags"),
        );
        assert_eq!(action, GateAction::Proceed);
        let _ = h.join();
    }

    #[test]
    fn outdated_vitalite_tag_with_help_exits_0_without_dialog() {
        let (base, h) = start_mock_http(vec![
            (
                "/bootstrap.json".into(),
                200,
                r#"{"version":"1.13.10"}"#.into(),
            ),
            ("/latest".into(), 200, r#"{"tag_name":"1.13.10_5"}"#.into()),
        ]);
        let manifest = b"Manifest-Version: 1.0\r\nImplementation-Version: 1.13.10_4\r\n\r\n";
        let action = evaluate_version_gate(
            Some(manifest),
            "C:/VitaLite.jar",
            "C:/VitaLite.jar",
            None,
            &["-help".to_string()],
            &format!("{base}/bootstrap.json"),
            &format!("{base}/latest"),
            &format!("{base}/tags"),
        );
        assert_eq!(action, GateAction::Exit(0));
        let _ = h.join();
    }

    #[test]
    fn outdated_vitalite_tag_shows_vita_update_dialog() {
        let (base, h) = start_mock_http(vec![
            (
                "/bootstrap.json".into(),
                200,
                r#"{"version":"1.13.10"}"#.into(),
            ),
            ("/latest".into(), 200, r#"{"tag_name":"1.13.10_5"}"#.into()),
        ]);
        let manifest = b"Manifest-Version: 1.0\r\nImplementation-Version: 1.13.10_4\r\n\r\n";
        let action = evaluate_version_gate(
            Some(manifest),
            "C:/VitaLite.jar",
            "C:/VitaLite.jar",
            None,
            &[],
            &format!("{base}/bootstrap.json"),
            &format!("{base}/latest"),
            &format!("{base}/tags"),
        );
        assert!(matches!(
            action,
            GateAction::ShowDialogAndExit0 {
                dialog: UpdateDialog::UpdateAvailable {
                    ref current,
                    ref target,
                    vita: true
                },
                ..
            } if current == "1.13.10_4" && target == "1.13.10_5"
        ));
        let _ = h.join();
    }

    #[test]
    fn outdated_runelite_version_missing_release_shows_wait_dialog() {
        let (base, h) = start_mock_http(vec![
            (
                "/bootstrap.json".into(),
                200,
                r#"{"version":"1.14.0"}"#.into(),
            ),
            ("/latest".into(), 200, r#"{"tag_name":"1.13.10_4"}"#.into()),
            (
                "/bootstrap.json".into(),
                200,
                r#"{"version":"1.14.0"}"#.into(),
            ),
            ("/tags/1.14.0".into(), 404, "{}".into()),
        ]);
        let manifest = b"Manifest-Version: 1.0\r\nImplementation-Version: 1.13.10_4\r\n\r\n";
        let action = evaluate_version_gate(
            Some(manifest),
            "C:/VitaLite.jar",
            "C:/VitaLite.jar",
            None,
            &[],
            &format!("{base}/bootstrap.json"),
            &format!("{base}/latest"),
            &format!("{base}/tags"),
        );
        assert!(matches!(
            action,
            GateAction::ShowDialogAndExit0 {
                dialog: UpdateDialog::WaitForUpdate { ref rl_version },
                ..
            } if rl_version == "1.14.0"
        ));
        let _ = h.join();
    }
}
