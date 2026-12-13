mod jdk;
mod jvm;
mod log;
mod log_tee;
mod startup;
use std::path::PathBuf;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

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

    let exe = std::env::current_exe()
        .map_err(|e| format!("Failed to locate executable path: {e}"))?;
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

    let jvm_options = jvm::build_jvm_options(
        &jar_path,
        &split.app_args,
        split.direct,
        &split.jvm_opts,
        startup_java,
        false,
    );

    let code = jvm::run_embedded(
        &jdk_dir,
        platform,
        jvm_options,
        split.app_args,
        &split.jvm_opts,
    );
    std::process::exit(code);
}
