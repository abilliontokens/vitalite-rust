pub mod ready_signal;
pub mod version_gate;

use crate::log;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// JSON handoff returned by `com.tonic.vitalite.HostedMain.begin(String[])`.
#[derive(Debug, Clone, Deserialize)]
pub struct Handoff {
    pub passthru: Vec<String>,
    #[serde(rename = "launcherPort")]
    pub launcher_port: Option<String>,
    #[serde(rename = "runInjector")]
    pub run_injector: bool,
    #[serde(rename = "rlVersion")]
    pub rl_version: Option<String>,
    pub proxy: Option<String>,
    #[serde(rename = "targetBootstrap")]
    pub target_bootstrap: Option<String>,
    #[serde(rename = "launcherVersion")]
    pub launcher_version: Option<String>,
}

/// Artifacts and metadata prepared in Rust to hand into `HostedMain.prepare(...)`.
pub struct PreparedStartup {
    pub jar_urls: Vec<String>,
    pub runelite: Vec<(String, Vec<u8>)>,
    pub gamepack: Vec<(String, Vec<u8>)>,
    pub certs: Vec<(String, String, Vec<Vec<u8>>)>,
    pub signer_blacklist: Vec<String>,
    pub run_injector: bool,
    pub launcher_port: Option<String>,
    pub passthru: Vec<String>,
}

/// Converts VitaLite's `-proxy` spelling (`host:port` or `host:port:user:pass`) into a
/// `socks5h://[user:pass@]host:port` URL for `reqwest`.
pub fn parse_socks_proxy(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        return Some(trimmed.to_string());
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.as_slice() {
        [host, port] if !host.is_empty() && !port.is_empty() => {
            Some(format!("socks5h://{host}:{port}"))
        }
        [host, port, user, pass] if !host.is_empty() && !port.is_empty() => Some(format!(
            "socks5h://{}:{}@{host}:{port}",
            percent_encode_userinfo(user),
            percent_encode_userinfo(pass)
        )),
        _ => None,
    }
}

fn percent_encode_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reads `com/tonic/patches.zip` from the VitaLite jar at run time.
pub fn read_patches_zip(jar_path: &Path) -> Option<Vec<u8>> {
    let file = File::open(jar_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut entry = archive.by_name("com/tonic/patches.zip").ok()?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn host_os_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows"
    }
    #[cfg(target_os = "macos")]
    {
        "Mac OS X"
    }
    #[cfg(target_os = "linux")]
    {
        "Linux"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "Unknown"
    }
}

fn host_os_arch() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "amd64"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "aarch64"
    }
    #[cfg(target_arch = "x86")]
    {
        "x86"
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86"
    )))]
    {
        "unknown"
    }
}

/// Runs the middle startup pipeline in Rust (between `HostedMain.begin` and `HostedMain.prepare`):
/// `create_dir_all(repository2)` -> `bootstrap-updater` -> `artifact-loader` -> `signer-mapper`
/// -> (unless `runInjector`) `patch-applier`.
///
/// Mirrors Scope A exit codes:
/// - `bootstrap-updater` error -> stderr uncaught format, exit 1
/// - `artifact-loader` error -> stderr error, exit 0 (`Main.loadArtifacts` catch-all)
/// - `signer-mapper` error -> stderr uncaught format, exit 1
/// - `patch-applier` error -> stderr uncaught format, exit 1
pub fn run_middle(
    vita_dir: &Path,
    jar_path: &Path,
    handoff: Handoff,
) -> Result<PreparedStartup, i32> {
    let repo_dir = vita_dir.join("repository2");
    if let Err(e) = std::fs::create_dir_all(&repo_dir) {
        log::err_line(&format!(
            "Exception in thread \"main\" java.io.IOException: {e}"
        ));
        return Err(1);
    }

    let proxy = handoff.proxy.as_deref().and_then(parse_socks_proxy);
    let os_name = host_os_name();
    let os_arch = host_os_arch();

    let launcher_version = match handoff.launcher_version.filter(|s| !s.is_empty()) {
        Some(v) => v,
        None => {
            let local_appdata = std::env::var("LOCALAPPDATA").ok();
            let appdata = std::env::var("APPDATA").ok();
            let out = versioning_rs::port::launcher_version_for(
                os_name,
                local_appdata.as_deref(),
                appdata.as_deref(),
                handoff.rl_version.as_deref(),
                versioning_rs::port::BOOTSTRAP_URL,
                versioning_rs::port::HOMEPAGE_URL,
                None,
                proxy.as_deref(),
            );
            for line in &out.diag.stderr {
                log::err_line(line);
            }
            out.value
        }
    };

    // 1. bootstrap-updater
    match bootstrap_updater_rs::port::run_updater(
        &repo_dir,
        &launcher_version,
        handoff.target_bootstrap.as_deref(),
        os_name,
        os_arch,
        versioning_rs::port::BOOTSTRAP_URL,
        proxy.as_deref(),
    ) {
        Ok(outcome) => {
            for line in &outcome.stdout {
                log::out_line(line);
            }
            for line in &outcome.stderr {
                log::err_line(line);
            }
        }
        Err((err, stdout, stderr)) => {
            for line in &stdout {
                log::out_line(line);
            }
            for line in &stderr {
                log::err_line(line);
            }
            log::err_line(&format!("Exception in thread \"main\" {err}"));
            return Err(1);
        }
    }

    // 2. artifact-loader
    let mut libs = match artifact_loader_rs::port::load_artifact_maps(
        &repo_dir,
        handoff.rl_version.as_deref(),
        artifact_loader_rs::port::BOOTSTRAP_URL,
        artifact_loader_rs::port::GAMEPACK_REPO_BASE,
        proxy.as_deref(),
    ) {
        Ok(loaded) => {
            for line in &loaded.stderr {
                log::err_line(line);
            }
            loaded
        }
        Err(err) => {
            for line in &err.stderr {
                log::err_line(line);
            }
            match &err.message {
                Some(m) => log::err_line(&format!("{}: {m}", err.class)),
                None => log::err_line(&err.class),
            }
            return Err(0);
        }
    };

    // 3. signer-mapper (scans runelite, gamepack, other; then drops `other` before transfer)
    let signer_blacklist = match signer_mapper_rs::port::signer_blacklist(
        libs.runelite.iter().map(|(_, b)| b.as_slice()),
        libs.gamepack.iter().map(|(_, b)| b.as_slice()),
        libs.other.iter().map(|(_, b)| b.as_slice()),
    ) {
        Ok(bl) => bl,
        Err(err) => {
            log::err_line(&format!("Exception in thread \"main\" {err}"));
            return Err(1);
        }
    };
    libs.other.clear();
    libs.other.shrink_to_fit();

    // 4. patch-applier (skipped in dev `-runInjector` mode)
    let (runelite, gamepack) = if handoff.run_injector {
        (libs.runelite, libs.gamepack)
    } else {
        let mut gp_map: HashMap<String, Vec<u8>> = libs.gamepack.into_iter().collect();
        let mut rl_map: HashMap<String, Vec<u8>> = libs.runelite.into_iter().collect();
        let patches_zip = read_patches_zip(jar_path);
        match patch_applier_rs::port::apply_patches_in_place(
            patches_zip.as_deref(),
            &repo_dir,
            &mut gp_map,
            &mut rl_map,
        ) {
            Ok(outcome) => {
                for line in &outcome.stdout {
                    log::out_line(line);
                }
                for line in &outcome.stderr {
                    log::err_line(line);
                }
            }
            Err((err, stdout, stderr)) => {
                for line in &stdout {
                    log::out_line(line);
                }
                for line in &stderr {
                    log::err_line(line);
                }
                match &err.message {
                    Some(m) => {
                        log::err_line(&format!("Exception in thread \"main\" {}: {m}", err.class))
                    }
                    None => log::err_line(&format!("Exception in thread \"main\" {}", err.class)),
                }
                return Err(1);
            }
        }
        (rl_map.into_iter().collect(), gp_map.into_iter().collect())
    };

    Ok(PreparedStartup {
        jar_urls: libs.jar_urls,
        runelite,
        gamepack,
        certs: libs.certs,
        signer_blacklist,
        run_injector: handoff.run_injector,
        launcher_port: handoff.launcher_port,
        passthru: handoff.passthru,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proxy_specs() {
        assert_eq!(parse_socks_proxy(""), None);
        assert_eq!(
            parse_socks_proxy("127.0.0.1:1080"),
            Some("socks5h://127.0.0.1:1080".to_string())
        );
        assert_eq!(
            parse_socks_proxy("1.2.3.4:1080:user@a:p:w"),
            None
        );
        assert_eq!(
            parse_socks_proxy("1.2.3.4:1080:alice@x:s3cr#t"),
            Some("socks5h://alice%40x:s3cr%23t@1.2.3.4:1080".to_string())
        );
    }
}
