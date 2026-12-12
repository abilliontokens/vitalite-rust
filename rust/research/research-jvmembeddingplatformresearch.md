# VitaLite → Rust host: primary-source research

Note on sources: the task's macOS/unix paths don't exist at `jdk-11.0.19+7` — actual files are `src/java.base/macosx/native/libjli/java_md_macosx.c` and `src/java.base/unix/native/libjli/java_md_solinux.c` (directory listings: https://github.com/openjdk/jdk11u/tree/jdk-11.0.19%2B7/src/java.base/macosx/native/libjli , https://github.com/openjdk/jdk11u/tree/jdk-11.0.19%2B7/src/java.base/unix/native/libjli). All line numbers below are at tag `jdk-11.0.19+7` unless stated.

## 1. macOS: AppKit main-thread handling (`java_md_macosx.c`)

- Default path (no `-XstartOnFirstThread`): `CreateExecutionEnvironment` calls `MacOSXStartup(argc, argv)` (java_md_macosx.c:413 in blob view; raw: https://raw.githubusercontent.com/openjdk/jdk11u/jdk-11.0.19%2B7/src/java.base/macosx/native/libjli/java_md_macosx.c). `MacOSXStartup` (lines 333–363): `pthread_create(&main_thr, NULL, &apple_main, &args)`, `pthread_detach`, then `ParkEventLoop()` on the primordial thread. Comment at lines 334–335: "Mac OS X mandates that the GUI event loop run on very first thread… we re-call Java's main() on a new [thread]".
- `apple_main` (299–316): looks up real `main` via `dlsym(RTLD_DEFAULT, "main")`, runs it, `exit(main_fptr(...))`.
- `ParkEventLoop` (320–331): creates a `CFRunLoopTimer` firing at `1.0e20` s in the future (run loop needs ≥1 source), adds it to current run loop, loops `CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1.0e20, false)` until `kCFRunLoopRunFinished`.
- `-XstartOnFirstThread` is consumed by `ProcessPlatformOption` (961–967) → `SetXStartOnFirstThreadArg` (892–910): sets `sameThread = JNI_TRUE` and `setenv("JAVA_STARTED_ON_FIRST_THREAD_<pid>", "1", 1)` ("used by the AWT during startup. See LWCToolkit.m"). Hack: no-op if `HACK_IGNORE_START_ON_FIRST_THREAD` is set (900–903).
- With `sameThread`, `JVMInit` (914–943) instead dispatches `JavaMain` onto the main thread: `NSAutoreleasePool` + `NSBlockOperation` + `[op performSelectorOnMainThread:@selector(start) withObject:nil waitUntilDone:YES]` (comment: main NSRunLoop must keep running for SWT/dispatch queue). Without it: `ContinueInNewThread(...)` (944–946) — i.e. in the default path the JVM is created on a *second* new thread, not the `apple_main` thread either.
- `PostJVMInit` (954–959) → `SetMainClassForAWT`: sets env `JAVA_MAIN_CLASS_<pid>` to the main class's canonical name (for the macOS menu-bar app name; lines ~866–890). Similarly `-Xdock:name=`/`-Xdock:icon=` become `APP_NAME_<pid>`/`APP_ICON_<pid>` (lines ~800–845).
- **Embedder replication (default pattern):** Rust `main` thread (= primordial, never call `JNI_CreateJavaVM` there) spawns a detached worker thread that does all startup + `JNI_CreateJavaVM`; primordial thread parks in `CFRunLoopRunInMode` with a dummy far-future timer source. Optionally set `JAVA_STARTED_ON_FIRST_THREAD_<pid>=1` only in the `-XstartOnFirstThread` pattern, where instead `JavaMain` must be dispatched onto the main thread via `performSelectorOnMainThread` and the main thread must pump its run loop. Also set `JAVA_MAIN_CLASS_<pid>` after loading the main class. No explicit `NSApp`/Cocoa init appears in the launcher — parking in CFRunLoop is all it does pre-JVM.

## 2. Linux/Unix: JVM in a new thread (`java.c`, `java_md_solinux.c`)

- Rationale (java.c:205–208): "Running Java code in primordial thread caused many problems. We will create a new thread to invoke JVM. See 6316197."
- `JVMInit` (java_md_solinux.c:809–816) → `ContinueInNewThread`; `CallJavaMainInNewThread` (752–794): `pthread_attr_setguardsize(&attr, 0)`, `pthread_attr_setstacksize` only if `stack_size > 0`, `pthread_create(ThreadJavaMain)` + `pthread_join`; on failure falls back to running `JavaMain` in the current thread.
- Stack size source (java.c): `-Xss` parsed in `AddOption` (940–952) with floor `STACK_SIZE_MINIMUM` = `64 * KB` (216–218). If user didn't specify, `ContinueInNewThread` (2325–2338) calls `GetDefaultJavaVMInitArgs` with `JNI_VERSION_1_1` and uses returned `javaStackSize` if > 0.
- Library loading: `LoadJavaVM` (java_md_solinux.c:556–562) `dlopen(jvmpath, RTLD_NOW + RTLD_GLOBAL)`; `GetJVMPath` (490–512) builds `<jre>/lib/<type>/libjvm.so`; `$RPATH/$ORIGIN` baked into JDK libs handles deps, no `LD_LIBRARY_PATH` manipulation in the normal case (file header lines 83–88).
- **Embedder:** create the JVM on a dedicated non-primordial thread with an explicit stack (Rust: `std::thread::Builder::stack_size(...)`); size it from `-Xss` if passed, else from `JNI_GetDefaultJavaVMInitArgs(JNI_VERSION_1_1).javaStackSize`, floor 64 KiB. Join it like the launcher does.

## 3. Windows: locating/loading `jvm.dll` (`windows/native/libjli/java_md.c`)

- `GetJVMPath` (354–366): `<jrepath>\bin\<jvmtype>\jvm.dll` (or `<type>\jvm.dll` if type contains a path separator). `GetJREPath` (301–348): JRE co-located with exe (`<apphome>\bin\java.dll`), or `<apphome>\jre\bin\java.dll`, or derived from `java.dll` (JLI.DLL) module path, or registry public JRE.
- `LoadJavaVM` (375–410): calls `LoadMSVCRT()` first, then plain `LoadLibrary(jvmpath)` with the full path, then `GetProcAddress("JNI_CreateJavaVM")` / `("JNI_GetDefaultJavaVMInitArgs")`. **No `SetDllDirectoryW`/`AddDllDirectory` anywhere in the launcher** (grep-verified absence in this file).
- `LoadMSVCRT` (226–295): explicitly `LoadLibrary`s, from `<jrepath>\bin\`, in order: `MSVCR_DLL_NAME`, `VCRUNTIME_1_DLL_NAME`, `MSVCP_DLL_NAME` (macro values are build-defined; only loaded if the file exists). Same preload is done before loading `verify.dll`/`java.dll`/`awt.dll` for AWT preload (882–928).
- **Embedder:** mirror it — full-path `LoadLibraryW(<jdk>\bin\server\jvm.dll)` after explicitly pre-loading the CRT DLLs found in `<jdk>\bin\` (`vcruntime140.dll`, `msvcp140.dll`, `ucrtbase`/api-set names vary — enumerate the dir rather than hardcode; exact Temurin 11.0.19 file list unverified). Adding `AddDllDirectory(<jdk>\bin)` before load is a reasonable belt-and-braces equivalent but is *not* what the launcher does — `unverified` as a requirement.
- `java.home` derivation is done by HotSpot, not the launcher: `os::init_system_properties_values` (os_windows.cpp, https://raw.githubusercontent.com/openjdk/jdk11u/jdk-11.0.19%2B7/src/hotspot/os/windows/os_windows.cpp:165–215) takes `os::jvm_path()` (actual loaded module path), strips `\jvm.dll`, `\<type>`, `\bin` → `Arguments::set_java_home`; `sun.boot.library.path` = that + `\bin`. Linux equivalent (os_linux.cpp:404–486): strip `libjvm.so`, `/<type>`, `/lib` (with `/jre/lib/` JDK-layout fixup). macOS: `unverified` (same pattern expected). **Consequence: an embedder that dlopens/LoadLibrary's the real `<jdk>/…/libjvm` gets correct `java.home`/`sun.boot.library.path` for free; do not pass `-Djava.home`.**

## 4. JavaVMInitArgs the embedder must supply

- Launcher's own construction (java.c `InitializeJVM`, 1507–1534): `args.version = JNI_VERSION_1_2` (1513), `args.nOptions = numOptions`, `args.options = options`, `args.ignoreUnrecognized = JNI_FALSE` (1516). Note: launcher does **not** use `JNI_VERSION_10`; use `JNI_VERSION_1_8` or `1_2` (`_10` support on JDK 11 `unverified`).
- `-Djava.class.path=…`: `SetClassPath` (971–995) formats `"-Djava.class.path=%s"`; default `"."` if none given (1473–1475); `-jar` overrides with the jar path (332–334). HotSpot treats `java.class.path` as a real system property (arguments.cpp:409, `_java_class_path` initialised to `""`).
- `-Dsun.java.launcher=SUN_STANDARD`: `SetJavaLauncherProp` (1868–1871). HotSpot: if absent, defaults to `"generic"` (arguments.cpp:69 `DEFAULT_JAVA_LAUNCHER "generic"`, and `process_sun_java_launcher_properties` 360–384 only overrides when the `-D` is present). RuneLite/AWT code may check this — pass it explicitly to look like a standard launch.
- `-Dsun.java.command=<mainClass> <args…>`: `SetJavaCommandLineProp` (1819–1866, added at 336–337; format `"-Dsun.java.command="` at 1825). HotSpot stores it separately (arguments.cpp:1449–1454) and excludes it from `java.vm.args` PerfData (2387–2396). Pass it so `sun.java.command` and thread/app naming behave normally.
- Main-class handling is entirely embedder-side: launcher `LoadMainClass`, then `GetStaticMethodID(main, "([Ljava/lang/String;)V")`, `CallStaticVoidMethod` (java.c `JavaMain`, ~500–545). For VitaLite: create VM, then define/load `com.tonic.VitaLite` via your classloader and call its `main(String[])` yourself (or replicate `LoadMainClass` if you want manifest/`-jar` semantics — you don't).
- `exit`/`abort`/`vfprintf` hooks: standard JNI option strings taking `extraInfo` function pointers (Invocation API spec, https://docs.oracle.com/javase/8/docs/technotes/guides/jni/spec/invocation.html — standard-options table). HotSpot registers them at arguments.cpp:2871–2876 (`vfprintf`/`exit`/`abort` → `_vfprintf_hook`/`_exit_hook`/`_abort_hook`). The launcher passes none (they're NULL by default, arguments.cpp:109–111).
- `System.exit`: `JVM_Halt` → `before_exit()` + `vm_exit(code)` (jvm.cpp:446–449, https://raw.githubusercontent.com/openjdk/jdk11u/jdk-11.0.19%2B7/src/hotspot/share/prims/jvm.cpp). With no exit hook registered, the process exits there — the launcher never regains control (its `LEAVE()`/`DestroyJavaVM` path at java.c:361–371 only runs when `main` *returns*). Practical consequence: if RuneLite calls `System.exit`, the Rust host dies with that code unless you register an `exit` hook (hook must not return; typical use: record code, flush, `::exit(code)`/`std::process::exit`). Exact default-hook behaviour `unverified` beyond registration + `JVM_Halt` above.
- `DestroyJavaVM`: launcher does `DetachCurrentThread` then `(*vm)->DestroyJavaVM(vm)` in `LEAVE()` (java.c:361–371), noting this creates a trivial waiter thread named "DestroyJavaVM" so `mainThread.join()/isAlive()` look right. Spec (invocation.html): VM waits until current thread is the only non-daemon user thread; multiple VMs per process unsupported. Embedder: call `DestroyJavaVM` only after detaching, and expect it to block until non-daemon Java threads end.
- Signal chaining (Unix): `libjsig` interposes `signal()`/`sigset()`/`sigaction()` (jsig.c:26–31, https://raw.githubusercontent.com/openjdk/jdk11u/jdk-11.0.19%2B7/src/java.base/unix/native/libjsig/jsig.c) so host-installed handlers for JVM signals are saved and chained behind HotSpot's. Oracle doc (https://docs.oracle.com/javase/8/docs/technotes/guides/vm/signal-chaining.html): pre-installed handlers are chained automatically at VM creation; `libjsig.so` is "not needed if (B) is not required" (B = handlers installed *after* VM creation). **Embedder:** if the Rust host installs no handlers for JVM signals (SIGSEGV/SIGBUS/SIGILL/etc.), no libjsig needed — just don't `LD_PRELOAD` it. Caveat: Rust's runtime ignores SIGPIPE by default; whether that interacts with the JVM is `unverified` — consider resetting SIGPIPE to `SIG_DFL` before `JNI_CreateJavaVM` if weird pipe behaviour appears.

## 5. Adoptium API — Temurin 11.0.19+7 downloads

- Swagger UI lists: `GET /v3/binary/version/{release_name}/{os}/{arch}/{image_type}/{jvm_impl}/{heap_size}/{vendor}` (redirects to binary), `GET /v3/assets/version/{version}`, `GET /v3/checksum/version/…` (https://api.adoptium.net/q/swagger-ui/).
- VitaLite's format is correct (scripts/run-linux.sh:24, run-mac.sh:24, run-windows.bat:15):
  - Windows x64 zip: `https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/windows/x64/jdk/hotspot/normal/eclipse`
  - Linux x64 tar.gz: `…/linux/x64/jdk/hotspot/normal/eclipse`
  - macOS x64: `…/mac/x64/jdk/hotspot/normal/eclipse`; macOS arm64: `…/mac/aarch64/jdk/hotspot/normal/eclipse`
  (Note run-windows.bat uses a raw `+` instead of `%2B` — works in their script, but prefer `%2B`.)
- Checksum endpoint exists two ways (https://api.adoptium.net/v3/assets/version/jdk-11.0.19%2B7, opened): each asset carries `package.checksum` (SHA-256), `package.checksum_link`, `package.link`, `package.name`; plus dedicated `GET /v3/checksum/version/{release_name}/{os}/{arch}/{image_type}/{jvm_impl}/{heap_size}/{vendor}` per swagger. Verified values from that JSON: windows x64 zip `4cf9a6eab52c405f470c887a2f9277a93f9d0ae681abb3dea8e26fff2051c4b4`; linux x64 tar.gz `5f19fb28aea3e28fcc402b73ce72f62b602992d48769502effe81c52ca39a581`; mac x64 tar.gz `fc34c4f0e590071dcd65a0f93540913466ccac3aa8caa984826713b67afb696d`; mac aarch64 tar.gz `f3b416ecccf51f45cc8c986975eb7bd35e7e1ad953656ab0a807125963fcf73b` (all under `https://github.com/adoptium/temurin11-binaries/releases/download/jdk-11.0.19%2B7/OpenJDK11U-jdk_<arch>_<os>_hotspot_11.0.19_7.<zip|tar.gz>`).
- Archive layout (from VitaLite's own working scripts): linux/macOS extract with `tar -xzf … --strip-components=1` into `~/.runelite/vitalite/jdk` (run-linux.sh:32, run-mac.sh:32); macOS JDK root then has `Contents/Home/bin/java` (run-mac.sh:11, 55) — i.e. archive top-level folder contains `Contents/Home/…`; Windows zip has a single nested folder whose contents are moved up (run-windows.bat:24–29), giving `<jdk>\bin\java.exe`. Exact top-folder *name* inside the archives: `unverified` (stripping/moving one level is all the scripts prove).

## 6. Crates (versions verified on crates.io API, opened per-crate)

### rfd 0.18.0 — MIT, rustc 1.92 (2026-11-07) — https://crates.io/api/v1/crates/rfd/0.18.0 , https://docs.rs/rfd/latest/rfd/
- Blocking `MessageDialog::new().set_level(...).set_title(...).set_description(...).set_buttons(...).show()` → `MessageDialogResult` (https://docs.rs/rfd/latest/rfd/struct.MessageDialog.html). `MessageLevel`: `Info|Warning|Error`; `MessageButtons`: `Ok|OkCancel|YesNo|YesNoCancel|OkCustom|OkCancelCustom|YesNoCancelCustom` (https://docs.rs/rfd/latest/rfd/enum.MessageButtons.html , …/enum.MessageLevel.html).
- Backends: Windows native; macOS native (dialogs must be shown from main thread in non-windowed apps — async falls back to sync); Linux default `xdg-portal` (needs libdbus + a portal backend at runtime; zenity fallback, and **zenity is required for message dialogs**), or `gtk3`/`gtk4` features (need system GTK dev libs at build time) (crate docs, "Linux & BSD backends").
- Custom button text on Windows requires feature `common-controls-v6` + an app manifest for ComCtl32 v6.
- Verdict: **USE for blocking error/info dialogs** (no JCEF/Swing dependency, works pre-JVM). Pin ≥1.92 rustc or an older rfd if MSRV matters.

### open 5.4.5 — MIT, rustc 1.62 (2026-10-22) — https://crates.io/api/v1/crates/open/5.4.5 , https://docs.rs/open/latest/open/
- `open::that(url)?` non-blocking, `open::with(url, app)`, `open::commands(url)`/`with_command(...)` to spawn without blocking on weird launchers, `that_detached[_with_timeout]`. Unix: tries `xdg-open` then a sequence of openers; ignores `$BROWSER`. New security note: don't enable the `insecure` feature (legacy `cmd /c start`) with attacker-controlled input.
- Verdict: **USE for opening arbitrary paths/URLs** (also covers folders/files, which webbrowser doesn't guarantee).

### webbrowser 1.2.8 — MIT OR Apache-2.0, rustc 1.85 (2026-11-29) — https://crates.io/api/v1/crates/webbrowser/1.2.8 , https://docs.rs/webbrowser/latest/webbrowser/
- `webbrowser::open(url)` guarantees a *browser* (even for local files), respects `$BROWSER` on Linux; `hardened` feature disables non-http(s) URLs.
- Verdict: **USE instead of `open` only if you specifically need "always browser" semantics** (e.g. local HTML help pages); otherwise `open` is the more general tool. Pick one, not both.

### zip 9.9.0 — MIT, rustc 1.89 (2026-11-28) — https://crates.io/api/v1/crates/zip/9.9.0 , https://docs.rs/zip/latest/zip/
- `ZipArchive::new(reader /*Read+Seek*/)`, `by_index(i)`/`by_name(name)`, `extract(dir)`/`par_extract(dir)`, `ZipWriter::new(writer)` (https://docs.rs/zip/latest/zip/read/struct.ZipArchive.html). Default features pull `aes-crypto,bzip2,deflate,deflate64,lzma,ppmd,time,xz,zstd` (several C-backed codecs — bzip2/zstd/xz).
- Verdict: **USE for the Windows JDK zip and RuneLite jar handling, with `default-features=false, features=["deflate"]`** (or `deflate-flate2` if you want flate2's backend) to avoid C codec deps in a launcher binary. MSRV 1.89 is a real constraint — `unverified` whether an older 2.x/4.x zip is preferable if you need older rustc.

### flate2 1.1.11 — MIT OR Apache-2.0, rustc 1.67 (2026-11-06) — https://crates.io/api/v1/crates/flate2/1.1.11 , https://docs.rs/flate2/latest/flate2/
- `flate2::read::GzDecoder`, `bufread::GzDecoder`/`MultiGzDecoder`, `write::GzDecoder` etc. Default backend `rust_backend` = pure-Rust `miniz_oxide`, no C compiler needed; optional `zlib-rs` (fastest).
- Verdict: **USE (default features) as the gzip layer under `tar` for linux/macOS JDK tar.gz.** Use `bufread::MultiGzDecoder` if inputs may be multi-member (`read::GzDecoder` reads only the first member).

### tar 0.4.46 — MIT OR Apache-2.0, rustc 1.63 (2026-05-18) — https://crates.io/api/v1/crates/tar/0.4.46 , https://docs.rs/tar/latest/tar/
- `tar::Archive::new(reader)`, streaming entries, `unpack`/`Entry::unpack_in`; does **not** do compression itself (docs: "does not currently handle compression"). Security: best-effort `..`/symlink escape rejection, but concurrent-mutation TOCTOU is explicitly out of threat model (use `cap-std` for untrusted archives in adversarial settings).
- Verdict: **USE paired with flate2's GzDecoder for JDK tar.gz extraction** (strip the single top-level component yourself, mirroring `--strip-components=1`). The TOCTOU caveat is acceptable for downloading from Adoptium over HTTPS + checksum verification into a user-owned dir.

### reqwest 0.13.5 — MIT OR Apache-2.0, rustc 1.85 (2026-09-08) — https://crates.io/api/v1/crates/reqwest/0.13.5 , https://docs.rs/reqwest/latest/reqwest/blocking/
- Blocking: `reqwest::blocking::get(url)?.text()?`, or reusable `blocking::Client` (must not be called inside a tokio runtime). Features (crates.io API feature map): `blocking`, `rustls` (= `__rustls` + `__rustls-aws-lc-rs` + `rustls-platform-verifier`), `rustls-no-provider`, `native-tls*`; in 0.13.5 `default-tls` → `rustls` and `default = [default-tls, charset, http2, system-proxy]` — so there is **no OpenSSL unless you ask for native-tls**.
- Verdict: **USE with `default-features=false, features=["blocking","rustls", …]`** for all downloads (JDK via binary URL, RuneLite jars). Note `rustls` pulls aws-lc-rs (C/asm build step) per the feature map; `ring` provider choice `unverified` from docs opened. Follow redirects (default, max 10) — Adoptium binary endpoint redirects to GitHub releases.

### sha2 0.11.3 — MIT OR Apache-2.0, rustc 1.88 (2026-11-30) — https://crates.io/api/v1/crates/sha2/0.11.3 , https://docs.rs/sha2/latest/sha2/
- `Sha256::digest(bytes)`, incremental `Sha256::new()` + `update()` + `finalize()` (Digest trait). Runtime-detected SHA-NI/`aarch64-sha2` acceleration by default.
- Verdict: **USE for verifying Adoptium `package.checksum` / `.sha256.txt` before extraction.** Stream files through `update()`; don't load 190 MB archives into RAM just to hash.

## 7. GitHub Actions (https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

- Current labels (public-repo table, opened): Windows x64 = `windows-latest`, `windows-2025`, `windows-2022`; Ubuntu x64 = `ubuntu-latest`, `ubuntu-24.04`, `ubuntu-22.04`; macOS Intel = `macos-15-intel`, `macos-26-intel`; macOS arm64 = `macos-latest`, `macos-15`, `macos-26`. (Older Intel label `macos-13` is not in the current table — do not use.)
- `actions/setup-java@v6` with `distribution: temurin`, `java-version: '11'` — v6 is the current major ("versions v1 through v4 are deprecated… Upgrade to actions/setup-java@v6"; usage block shows exactly `distribution: temurin` + `java-version:`) (https://github.com/actions/setup-java). Exact acceptance of `'11'` (vs `'11.0.19+7'`) `unverified` from the section read — the distribution/version input pattern itself is verified.
- `dtolnay/rust-toolchain@stable` (or `@<version>` like `@1.89.0` to pin; `@master` + `with: {toolchain, targets, components}` for explicit control) (https://github.com/dtolnay/rust-toolchain).
- `actions/upload-artifact@v7` with `name`/`path` (+ optional `if-no-files-found`, `retention-days`, `compression-level: 0` for already-compressed JDK archives) (https://github.com/actions/upload-artifact usage block).

## Verdict table

| Item | Verdict |
|---|---|
| JNI invocation, hand-rolled (`JNI_CreateJavaVM` via LoadLibrary/dlopen) | USE — pattern proven by libjli; no crate needed (none evaluated) |
| macOS parked-primordial CFRunLoop + detached worker thread | USE — exact launcher replication (java_md_macosx.c:320–363) |
| `-XstartOnFirstThread` mode | DO NOT USE as default: only if AWT later demands main-thread JVM creation; requires run-loop pumping + `JAVA_STARTED_ON_FIRST_THREAD_<pid>` |
| libjsig (`LD_PRELOAD`) | DO NOT USE if host installs no signal handlers (Oracle: "not needed if (B) is not required") |
| Adoptium `/v3/binary/version/…` + `/v3/assets/version/…` checksum | USE — verified format + SHA-256 values above |
| `rfd` 0.18 | USE for blocking MessageDialog (mind zenity on Linux, MSRV 1.92) |
| `open` 5.4.5 | USE for arbitrary URLs/paths |
| `webbrowser` 1.2.8 | USE only if "guaranteed browser" semantics needed; else redundant with `open` |
| `zip` 9.9.0 | USE with `default-features=false, features=["deflate"]` |
| `flate2` 1.1.11 (default rust_backend) | USE under `tar` |
| `tar` 0.4.46 | USE with flate2 GzDecoder; strip top component manually |
| `reqwest` 0.13.5 blocking+rustls | USE, `default-features=false` (no OpenSSL) |
| `sha2` 0.11.3 | USE for download verification |
| GH runners `windows-latest`/`ubuntu-latest`/`macos-15-intel`/`macos-15` | USE current labels; don't use retired `macos-13` |
| `setup-java@v6` temurin / `dtolnay/rust-toolchain@stable` / `upload-artifact@v7` | USE |

### Critical Files for Implementation

- `scripts/run-windows.bat` — current Windows JDK provisioning (Adoptium URL, zip layout, `%USERPROFILE%\.runelite\vitalite\jdk`); the Rust host replaces the `java.exe -jar` launch at line 46.
- `scripts/run-linux.sh` — Linux provisioning (`--strip-components=1`, `bin/java` check); template for the Rust tar.gz extraction.
- `scripts/run-mac.sh` — macOS provisioning incl. `Contents/Home/bin/java` layout and arch mapping (`arm64`→`aarch64` Adoptium arch).
- `README.md` — VitaLite feature/CLI surface that must keep working (`com.tonic.VitaLite` main, JDK 11 requirement, CLI options table) and defines what the Java shell still owns.