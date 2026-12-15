# Pinned JVM bytecode backend (Phase 7)

The five helper groups in `src/lib.rs` (`distance`, `worldpoint`,
`compass`, `varint`, `textutil` — classes `bytecode_spike.*`) are
compiled to JVM bytecode by `cargo-jvm` from the `rustc_codegen_jvm`
backend. Everything below is pinned in the repo so the emission is
reproducible; nothing about the backend lives only under `%TEMP%`.

## Pin

- Backend repository: `IntegralPilot/rustc_codegen_jvm`
- Backend commit: `67e89c1b1e6ace5837da7d0a818ecde0c0660638`
- Toolchain (also in `rust-toolchain.toml` in this directory, and
  nowhere else in the repo): `nightly-2026-10-23` with components
  `rustc-dev`, `rust-src`, `llvm-tools-preview`, `rustfmt`
- Target: `jvm-unknown-jvm` (custom target spec in the backend
  checkout, `jvm-unknown-jvm.json`); class-file major version 52.

## The one local patch

`backend/cargo-jvm-windows-canonicalize.patch` is the only change to
cargo-jvm. On Windows, `Path::canonicalize` yields a verbatim `\\?\`
path that JDK 11's javac rejects; the patch strips the `\\?\` prefix
in `canonicalize_existing` (`cargo-jvm/src/lib.rs`). Apply it to a
fresh checkout at the pinned commit with:

```
git apply cargo-jvm-windows-canonicalize.patch
```

(One hunk; it touches nothing else. Rebuilding cargo-jvm after
applying it is required.)

## Setup commands

```
git clone https://github.com/IntegralPilot/rustc_codegen_jvm <clone>
git -C <clone> checkout 67e89c1b1e6ace5837da7d0a818ecde0c0660638
git -C <clone> apply <repo>/rust/bytecode/backend/cargo-jvm-windows-canonicalize.patch
cargo install --path <clone>/cargo-jvm
cargo jvm setup --path <clone>
```

`cargo jvm setup` installs the pinned nightly toolchain (via rustup,
into `RUSTUP_HOME`) and builds the backend
(`python3 build.py all` in the checkout, which also prepares the
javac/java-linker helpers); the standard-library overlay is then
prepared per package build by the backend's overlay script (needs
Python 3 and the `rust-src` component).

## Environment the Gradle emission honors

The opt-in Gradle tasks (`-Pvitalite.bytecode=true`, see
`build.gradle.kts`) run `cargo-jvm package --release --lib` against
`rust/bytecode/Cargo.toml` and honor the upstream cargo-jvm
environment first, then the repo's own:

- `CARGO_JVM_EXE` — explicit path to the `cargo-jvm` binary.
  Otherwise `$CARGO_HOME/bin/cargo-jvm[.exe]`, otherwise the first
  `cargo-jvm` on `PATH`.
- `CARGO_JVM_BACKEND_PATH=<clone>` — use this backend checkout
  without reading the saved `%APPDATA%\cargo-jvm\config.toml`; with
  it set there is no daily `git fetch` update check.
- `CARGO_JVM_CONFIG`, `CARGO_JVM_HOME`, `CARGO_JVM_CARGO`,
  `CARGO_JVM_PYTHON`, `CARGO_JVM_STACK` — upstream cargo-jvm
  overrides (binary, config location, cargo/python selection).
- `RUSTUP_HOME` / `RUSTUP` — where the pinned nightly lives; the
  package step sets `RUSTUP_TOOLCHAIN=nightly-2026-10-23`.
- `JAVA` — set by the Gradle task to the build JVM's `java`
  executable (JDK 11); also prepends that JDK's `bin` to `PATH` for
  the child process.

## What the CI `jar` job would need for the opt-in emission

The default CI build never consults cargo-jvm. To run the emission
there (reviewer's six points, as they now stand):

1. rustup, git and python3 on the runner (all present on the
   standard GitHub images; python3 is required by the backend's
   standard-library overlay script).
2. A clone of the backend at the pinned commit with
   `backend/cargo-jvm-windows-canonicalize.patch` applied, built
   once (`cargo install --path cargo-jvm`, `cargo jvm setup --path
   <clone>`), with the rustup toolchain and cargo caches restored
   between runs.
3. The Gradle invocation with `-Pvitalite.bytecode=true` and
   `CARGO_JVM_BACKEND_PATH=<clone>` in the environment (which also
   skips the saved config's daily `git fetch`).
4. A scan step after packaging that fails the job on a non-zero
   exit: `python3 rust/tools/bytecode-refs.py
   rust/bytecode/target/selective-classes` (the opt-in Gradle path
   already runs this and fails the build on a non-zero scan).
5. A jar-content check: the shaded jar must contain exactly the
   five `bytecode_spike/*.class` and the three
   `org/rustlang/runtime/Intrinsics*.class` — and no other
   `org/rustlang/**` class.

Until a CI job does the above, the emission stays a local, opt-in
proof (`-Pvitalite.bytecode=true`); the shipped jar is built without
the helper classes and every Phase 7 facade runs its Java original.
