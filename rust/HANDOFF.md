# Handoff — VitaLite → Rust Port

## Current Status

- Branch: `rust-port` (off `main` at `8776ddc`)
- Current phase: **Phase 0 — Host, bridge, CI, packaging** (in progress)
- VitaLauncher branch: `rust-exe-entry` (pending Phase 0 step 8)

## Development Environment (Windows)

- **JDK 11 (Gradle + javac)**: `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1`
  - Run Gradle via `cmd.exe /c "gradlew.bat <tasks> --no-daemon"` with `JAVA_HOME=C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1` and `TMP=C:\Users\james\AppData\Local\Temp` / `TEMP=C:\Users\james\AppData\Local\Temp`.
- **Classpath for `rust-anything`**:
  - `PATH` must start with `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1\bin` (Lombok 1.18.24 requires JDK 11 `javac`).
  - `CLASSPATH` = output of `cmd.exe /c "gradlew.bat -q -I rust\tools\print-classpath.gradle printAllDepCp"`.
- **Host build**: `cargo build --release --manifest-path rust/host/Cargo.toml` → `rust/host/target/release/vitalite.exe` and `vitalite_jni.dll`.
- **Shaded jar**: `cmd.exe /c "gradlew.bat shadowJar --no-daemon"` → `build/libs/VitaLite-<version>-shaded.jar`.
- **Smoke tests**: `python rust/tools/smoke.py help|badint|client --exe rust/host/target/release/vitalite.exe --jar build/libs/VitaLite-1.13.10_4-shaded.jar`.

## Next Steps

Complete Phase 0 steps 1–9, verify all four platforms in CI, and stop for Checkpoint 0 approval before beginning Phase 1.
