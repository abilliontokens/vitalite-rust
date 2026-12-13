# Handoff — VitaLite → Rust Port

## Current Status

- Branch: `vitalite-rust/rust-port` (`https://github.com/abilliontokens/vitalite-rust`, off `main` at `8776ddc`; `origin` `Tonic-Box/VitaLite` returned HTTP 403 for `abilliontokens`)
- VitaLauncher branch: `rust-exe-entry` on `fork` (`https://github.com/abilliontokens/VitaLauncher`, commit `95d696e95b`)
- Current phase: **Phase 1 — Startup in Rust** — **IN PROGRESS** (Phase 0 complete; Amendment A applied).

## Phase 0 Summary

- Embedded-JVM native host (`rust/host/app` → `vitalite[.exe]`) and JNI bridge (`rust/host/jni` → `vitalite-jni`) built and tested (`cargo test --workspace`: 9 passed).
- Temurin `11.0.19+7` archives verified across all 4 platforms (`rust/research/jdk-release-arch.md`).
- Unit `totp` (`rust/totp-rs`) ported end-to-end: L1 `Gate passed.` (721/721 exact, `--messages`, ADR-017 `max = 35.0`, actual `11.4x`), L2 `FacadeReplay` 721/721 (`control`, `java`, `native`, planted-bug negative control 186/721 caught), ADR-007 bench 1.21x faster (-17.48%, kept wired).
- CI `.github/workflows/rust-port.yml` green on all 4 platforms (`windows-x64`, `linux-x64`, `macos-x64`, `macos-arm64`) including `smoke-all` client boot (`https://github.com/abilliontokens/VitaLite/actions/runs/49034426480`), without committed `*/java/` folders.
- Release zip `VitaLite-1.13.10_4.zip` verified (8 exact entries, Unix `0o755` modes, extracted Windows `help` & `badint` smoke pass).
- VitaLauncher `rust-exe-entry` built and verified against the release zip (`UpdateProcessor.extractReleaseZip`, `JVMLauncher.buildLaunchCommand`, `JDKManager.getDownloadURL`).

## Development Environment (Windows)

- **JDK 11 (Gradle + javac)**: `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1`
  - Run Gradle via `cmd.exe /c "gradlew.bat <tasks> --no-daemon"` with `JAVA_HOME=C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1` and `TMP`/`TEMP=C:\Users\james\AppData\Local\Temp`.
- **Classpath for `rust-anything`**:
  - `PATH` must start with `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1\bin;` (Windows `;` separator, Lombok 1.18.24 requires JDK 11 `javac`).
  - `CLASSPATH` = output of `cmd.exe /c "gradlew.bat -q -I rust\tools\print-classpath.gradle printAllDepCp --no-daemon"`.
- **Host build**: `cargo build --release --manifest-path rust/host/Cargo.toml` → `rust/host/target/release/vitalite.exe` and `vitalite_jni.dll`.
- **Run from tree**: `cmd.exe /c "gradlew.bat runHosted --args=-help --no-daemon"`.
- **Fetch CI binaries & package**: `python rust/tools/fetch-dist.py` then `cmd.exe /c "gradlew.bat packageRelease --no-daemon"`.
- **Smoke tests**: `python rust/tools/smoke.py help|badint|client --exe rust/host/target/release/vitalite.exe --jar build/libs/VitaLite-1.13.10_4-shaded.jar`.

## Next Phase

**Phase 1 — Startup in Rust**: `HostedMain.begin`/`prepare`/`start`, host `ready_signal`, `VITALITE_STARTUP=java`, and units `versioning`, `options-parser`, `log-tee`, `bootstrap-updater`, `artifact-loader`, `signer-mapper`, `patch-applier`, `cache-client` (JNI-wired).
