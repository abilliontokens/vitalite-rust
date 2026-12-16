mod jdk;
mod jvm;
mod log;
mod log_tee;
mod startup;

use jvm::HostRunMode;
use startup::version_gate::{GateAction, run_version_gate};
use std::path::PathBuf;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

unsafe extern "C" {
    /// `mimalloc.h`: `void mi_collect(bool force)`.
    fn mi_collect(force: bool);
}

/// Returns free allocator segments to the OS. Called once the startup class buffers are gone, so
/// their peak does not stay in the process's private bytes.
pub(crate) fn purge_allocator() {
    // SAFETY: `mi_collect` takes no pointers and may be called from any thread.
    unsafe { mi_collect(true) }
}

fn resolve_jar_path() -> Result<PathBuf, String> {
    if let Ok(env_jar) = std::env::var("VITALITE_JAR")
        && !env_jar.is_empty()
    {
        let p = PathBuf::from(&env_jar);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("VitaLite.jar not found at {}", p.display()));
    }

    let exe =
        std::env::current_exe().map_err(|e| format!("Failed to locate executable path: {e}"))?;
    let Some(dir) = exe.parent() else {
        return Err(format!("VitaLite.jar not found next to {}", exe.display()));
    };
    let jar = dir.join("VitaLite.jar");
    if jar.is_file() {
        Ok(jar)
    } else {
        Err(format!("VitaLite.jar not found next to {}", exe.display()))
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let split = jvm::split_argv(raw_args);

    let jar_path = match resolve_jar_path() {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(1);
        }
    };

    let Some(platform) = jdk::Platform::current() else {
        eprintln!("Unsupported platform for VitaLite native host");
        std::process::exit(1);
    };

    let vita_dir = match jdk::vita_dir() {
        Ok(d) => d,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(1);
        }
    };

    let jdk_dir = match jdk::ensure_jdk(&vita_dir, platform) {
        Ok(d) => d,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(1);
        }
    };

    let startup_java = std::env::var("VITALITE_STARTUP")
        .map(|v| v == "java")
        .unwrap_or(false);

    // Step 6: Pre-JVM version gate (unlogged; skipped in direct `-safeLaunch` or `VITALITE_STARTUP=java`).
    if !startup_java && !split.direct {
        match run_version_gate(&jar_path, &split.jvm_opts, &split.app_args) {
            GateAction::Proceed => {}
            GateAction::Exit(code) => std::process::exit(code),
            GateAction::ShowDialogAndExit0 {
                dialog,
                after_stderr,
            } => {
                let dialog_opts = jvm::build_jvm_options(
                    &jar_path,
                    &split.app_args,
                    &split.jvm_opts,
                    false,
                    false,
                );
                let _ = jvm::run_embedded(
                    &jdk_dir,
                    platform,
                    dialog_opts,
                    HostRunMode::Dialog {
                        dialog,
                        after_stderr,
                    },
                    &split.jvm_opts,
                );
                std::process::exit(0);
            }
        }
    }

    // Step 5: Install fd-level stdout/stderr tee before JVM creation unless `VITALITE_STARTUP=java`.
    let log_tee_rust = if startup_java {
        false
    } else {
        log_tee::install(&vita_dir)
    };

    let hosted_args = if split.direct {
        split.app_args.clone()
    } else {
        let mut v = Vec::with_capacity(split.app_args.len() + 1);
        v.push("-safeLaunch".to_string());
        v.extend(split.app_args.iter().cloned());
        v
    };

    let jvm_options = jvm::build_jvm_options(
        &jar_path,
        &hosted_args,
        &split.jvm_opts,
        startup_java,
        log_tee_rust,
    );

    let code = jvm::run_embedded(
        &jdk_dir,
        platform,
        jvm_options,
        HostRunMode::Startup {
            jar_path,
            vita_dir,
            hosted_args,
        },
        &split.jvm_opts,
    );
    log_tee::flush();
    std::process::exit(code);
}
