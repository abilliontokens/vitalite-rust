use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub const JDK_VERSION_SHORT: &str = "11.0.19";
pub const JDK_VERSION_FULL: &str = "11.0.19+7";
const USER_AGENT: &str = "VitaLite-JDK-Downloader/1.0";

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    WindowsX64,
    LinuxX64,
    MacosX64,
    MacosArm64,
}

impl Platform {
    pub const fn current() -> Option<Self> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Some(Self::WindowsX64)
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            Some(Self::LinuxX64)
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Some(Self::MacosX64)
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Some(Self::MacosArm64)
        }
        #[cfg(not(any(
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
        )))]
        {
            None
        }
    }

    pub const fn download_url(self) -> &'static str {
        match self {
            Self::WindowsX64 => {
                "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/windows/x64/jdk/hotspot/normal/eclipse"
            }
            Self::LinuxX64 => {
                "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/linux/x64/jdk/hotspot/normal/eclipse"
            }
            Self::MacosX64 => {
                "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/mac/x64/jdk/hotspot/normal/eclipse"
            }
            Self::MacosArm64 => {
                "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/mac/aarch64/jdk/hotspot/normal/eclipse"
            }
        }
    }

    pub const fn pinned_sha256(self) -> &'static str {
        match self {
            Self::WindowsX64 => "4cf9a6eab52c405f470c887a2f9277a93f9d0ae681abb3dea8e26fff2051c4b4",
            Self::LinuxX64 => "5f19fb28aea3e28fcc402b73ce72f62b602992d48769502effe81c52ca39a581",
            Self::MacosX64 => "fc34c4f0e590071dcd65a0f93540913466ccac3aa8caa984826713b67afb696d",
            Self::MacosArm64 => "f3b416ecccf51f45cc8c986975eb7bd35e7e1ad953656ab0a807125963fcf73b",
        }
    }

    /// Expected `OS_ARCH` value in the JDK `release` file (verified in `rust/research/jdk-release-arch.md`).
    pub const fn expected_os_arch(self) -> &'static str {
        match self {
            Self::WindowsX64 | Self::LinuxX64 | Self::MacosX64 => "x86_64",
            Self::MacosArm64 => "aarch64",
        }
    }

    pub const fn libjvm_rel_path(self) -> &'static str {
        match self {
            Self::WindowsX64 => "bin/server/jvm.dll",
            Self::LinuxX64 => "lib/server/libjvm.so",
            Self::MacosX64 | Self::MacosArm64 => "Contents/Home/lib/server/libjvm.dylib",
        }
    }

    pub const fn release_rel_path(self) -> &'static str {
        match self {
            Self::WindowsX64 | Self::LinuxX64 => "release",
            Self::MacosX64 | Self::MacosArm64 => "Contents/Home/release",
        }
    }

    pub const fn is_zip(self) -> bool {
        matches!(self, Self::WindowsX64)
    }
}

pub fn user_home_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            return Ok(PathBuf::from(profile));
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home));
        }
    }
    Err("Could not determine user home directory".to_string())
}

pub fn vita_dir() -> Result<PathBuf, String> {
    Ok(user_home_dir()?.join(".runelite").join("vitalite"))
}

pub fn parse_release_file(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim().to_string();
            let val = val.trim();
            let unquoted = if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                &val[1..val.len() - 1]
            } else {
                val
            };
            map.insert(key, unquoted.to_string());
        }
    }
    map
}

pub fn is_release_usable(content: &str, platform: Platform) -> bool {
    let props = parse_release_file(content);
    let version_ok = props
        .get("JAVA_VERSION")
        .is_some_and(|v| v == JDK_VERSION_SHORT);
    let arch_ok = props
        .get("OS_ARCH")
        .is_some_and(|a| a == platform.expected_os_arch());
    version_ok && arch_ok
}

pub fn is_jdk_usable(jdk_dir: &Path, platform: Platform) -> bool {
    let libjvm = jdk_dir.join(platform.libjvm_rel_path());
    if !libjvm.is_file() {
        return false;
    }
    let release_path = jdk_dir.join(platform.release_rel_path());
    let Ok(content) = fs::read_to_string(release_path) else {
        return false;
    };
    is_release_usable(&content, platform)
}

pub fn libjvm_path(jdk_dir: &Path, platform: Platform) -> PathBuf {
    jdk_dir.join(platform.libjvm_rel_path())
}

pub fn ensure_jdk(vita_dir: &Path, platform: Platform) -> Result<PathBuf, String> {
    let jdk_dir = vita_dir.join("jdk");
    if is_jdk_usable(&jdk_dir, platform) {
        println!("JDK found at {}", jdk_dir.display());
        return Ok(jdk_dir);
    }

    fs::create_dir_all(vita_dir)
        .map_err(|e| format!("Failed to create {}: {e}", vita_dir.display()))?;

    println!("JDK not found. Downloading JDK {JDK_VERSION_FULL}...");

    let download_tmp = vita_dir.join("jdk-download.tmp");
    let actual_sha = download_with_sha256(platform.download_url(), &download_tmp)?;
    let pinned_sha = platform.pinned_sha256();
    if actual_sha != pinned_sha {
        let _ = fs::remove_file(&download_tmp);
        return Err(format!(
            "JDK download failed the checksum: expected {pinned_sha}, got {actual_sha}"
        ));
    }

    let pid = std::process::id();
    let staging_dir = vita_dir.join(format!("jdk.staging-{pid}"));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir).map_err(|e| {
        format!(
            "Failed to create staging dir {}: {e}",
            staging_dir.display()
        )
    })?;

    let extract_res = if platform.is_zip() {
        extract_zip_strip_one(&download_tmp, &staging_dir)
    } else {
        extract_targz_strip_one(&download_tmp, &staging_dir)
    };
    let _ = fs::remove_file(&download_tmp);

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/xattr")
            .args(["-r", "-d", "com.apple.quarantine"])
            .arg(&staging_dir)
            .status();
    }

    if !is_jdk_usable(&staging_dir, platform) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "Extracted JDK in {} failed usability check",
            staging_dir.display()
        ));
    }

    let old_dir = vita_dir.join(format!("jdk.old-{pid}"));
    if jdk_dir.exists() {
        if old_dir.exists() {
            let _ = fs::remove_dir_all(&old_dir);
        }
        fs::rename(&jdk_dir, &old_dir).map_err(|e| format!("Failed to move old JDK aside: {e}"))?;
        let _ = fs::remove_dir_all(&old_dir);
    }

    fs::rename(&staging_dir, &jdk_dir).map_err(|e| {
        format!(
            "Failed to move staged JDK {} into {}: {e}",
            staging_dir.display(),
            jdk_dir.display()
        )
    })?;

    println!("JDK installed successfully!");
    Ok(jdk_dir)
}

fn download_with_sha256(url: &str, dest: &Path) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        .timeout(None)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    let mut resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Failed to download JDK from {url}: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "JDK download returned HTTP {} from {url}",
            resp.status()
        ));
    }

    let mut file =
        File::create(dest).map_err(|e| format!("Failed to create {}: {e}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("Failed while reading JDK download: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("Failed while writing {}: {e}", dest.display()))?;
    }
    file.flush()
        .map_err(|e| format!("Failed to flush {}: {e}", dest.display()))?;

    let digest = hasher.finalize();
    Ok(hex_lower(&digest))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn strip_first_component(rel: &Path) -> Result<Option<PathBuf>, String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Unsafe path component in archive entry: {}",
                    rel.display()
                ));
            }
        }
    }
    if parts.len() <= 1 {
        return Ok(None);
    }
    let mut out = PathBuf::new();
    for seg in &parts[1..] {
        out.push(seg);
    }
    Ok(Some(out))
}

pub fn extract_zip_strip_one(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path)
        .map_err(|e| format!("Failed to open zip {}: {e}", archive_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("Failed to read zip {}: {e}", archive_path.display()))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("Failed to read zip entry {idx}: {e}"))?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(format!("Unsafe zip entry path: {:?}", entry.name()));
        };
        let Some(stripped) = strip_first_component(&enclosed)? else {
            continue;
        };
        let target = dest_dir.join(stripped);
        if entry.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("Failed to create dir {}: {e}", target.display()))?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
            }
            let mut out = File::create(&target)
                .map_err(|e| format!("Failed to create file {}: {e}", target.display()))?;
            io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Failed to extract {}: {e}", target.display()))?;
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

pub fn extract_targz_strip_one(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path)
        .map_err(|e| format!("Failed to open tar.gz {}: {e}", archive_path.display()))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    archive.set_preserve_permissions(true);

    let entries = archive
        .entries()
        .map_err(|e| format!("Failed to iterate tar entries: {e}"))?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| format!("Failed to read tar entry: {e}"))?;
        let entry_path = entry
            .path()
            .map_err(|e| format!("Invalid tar entry path: {e}"))?
            .into_owned();
        let Some(stripped) = strip_first_component(&entry_path)? else {
            continue;
        };
        let target = dest_dir.join(&stripped);
        let entry_type = entry.header().entry_type();

        if entry_type.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("Failed to create dir {}: {e}", target.display()))?;
        } else if entry_type.is_symlink() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
            }
            if let Some(link_name) = entry
                .link_name()
                .map_err(|e| format!("Invalid symlink target: {e}"))?
            {
                let link_target = link_name.into_owned();
                if target.exists() || target.symlink_metadata().is_ok() {
                    let _ = fs::remove_file(&target);
                }
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&link_target, &target).map_err(|e| {
                        format!(
                            "Failed to create symlink {} -> {}: {e}",
                            target.display(),
                            link_target.display()
                        )
                    })?;
                }
                #[cfg(not(unix))]
                {
                    let _ = link_target;
                }
            }
        } else if entry_type.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
            }
            let mut out = File::create(&target)
                .map_err(|e| format!("Failed to create file {}: {e}", target.display()))?;
            io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Failed to extract {}: {e}", target.display()))?;
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_table_is_valid_sha256() {
        let platforms = [
            Platform::WindowsX64,
            Platform::LinuxX64,
            Platform::MacosX64,
            Platform::MacosArm64,
        ];
        for p in platforms {
            let sha = p.pinned_sha256();
            assert_eq!(sha.len(), 64, "bad sha length for {p:?}");
            assert!(
                sha.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "non-lowercase-hex sha for {p:?}"
            );
            assert!(p.download_url().contains("jdk-11.0.19%2B7"));
        }
    }

    #[test]
    fn library_paths_per_platform() {
        let base = Path::new("/opt/jdk");
        assert_eq!(
            libjvm_path(base, Platform::WindowsX64),
            base.join("bin/server/jvm.dll")
        );
        assert_eq!(
            libjvm_path(base, Platform::LinuxX64),
            base.join("lib/server/libjvm.so")
        );
        assert_eq!(
            libjvm_path(base, Platform::MacosX64),
            base.join("Contents/Home/lib/server/libjvm.dylib")
        );
        assert_eq!(
            libjvm_path(base, Platform::MacosArm64),
            base.join("Contents/Home/lib/server/libjvm.dylib")
        );
    }

    #[test]
    fn release_file_parsing_and_validation() {
        let sample = r#"
IMPLEMENTOR="Eclipse Adoptium"
JAVA_VERSION="11.0.19"
OS_ARCH="x86_64"
OS_NAME="Linux"
"#;
        let parsed = parse_release_file(sample);
        assert_eq!(
            parsed.get("JAVA_VERSION").map(String::as_str),
            Some("11.0.19")
        );
        assert_eq!(parsed.get("OS_ARCH").map(String::as_str), Some("x86_64"));
        assert!(is_release_usable(sample, Platform::LinuxX64));
        assert!(!is_release_usable(sample, Platform::MacosArm64));

        let wrong_ver = "JAVA_VERSION=\"11.0.20\"\nOS_ARCH=\"x86_64\"\n";
        assert!(!is_release_usable(wrong_ver, Platform::LinuxX64));

        let arm_mac = "JAVA_VERSION=\"11.0.19\"\nOS_ARCH=\"aarch64\"\n";
        assert!(is_release_usable(arm_mac, Platform::MacosArm64));
        assert!(!is_release_usable(arm_mac, Platform::MacosX64));
    }

    #[test]
    fn strip_first_component_rules() {
        assert_eq!(
            strip_first_component(Path::new("jdk-11.0.19+7/bin/java")).ok(),
            Some(Some(PathBuf::from("bin/java")))
        );
        assert_eq!(
            strip_first_component(Path::new("jdk-11.0.19+7")).ok(),
            Some(None)
        );
        assert!(strip_first_component(Path::new("jdk-11.0.19+7/../evil")).is_err());
    }
}
