# Handoff — VitaLite → Rust Port

## Current Status

- Branch: `rust-port` on `vitalite-rust` (`https://github.com/abilliontokens/vitalite-rust`, off `main` at `8776ddc`; `origin` `Tonic-Box/VitaLite` returned HTTP 403 for `abilliontokens`)
- VitaLauncher branch: `rust-exe-entry` on `fork` (`https://github.com/abilliontokens/VitaLauncher`, commit `95d696e95b`); it already extracts the four executables and launches `vitalite[.exe]` with `-J<jvm arg> -safeLaunch <args> --launcherCom <port>`, so it needs no change for Phase 1 — it receives `Done` from the Rust host (process model step 12).
- Current phase: **Phase 8 (cut-over), additive steps** — step 1 is done: each of the 36 unit crates replays its recording in `cargo test` (98,620 cases) with the verdict `rust-anything diff` gives ("Phase 8 step 1" below); step 2 is done: the 17 units with a live façade replay their recordings through the seam and the switch as JUnit tests, 56,871 cases with the natives bound and skipped without them ("Phase 8 step 2" below). The steps that delete (Java originals, the `vitalite.unit.<id>=java` fallbacks, `VITALITE_STARTUP=java`) wait for the user's live tests, the three lists at the end. Phases 1–7 unit work is complete: every unit gated, reviewed (port and, where JNI-wired, ADR-023 wiring), and wired or on the Java path per ADR-007 with idle-machine benches run; the checkpoint reports follow.

## Phase 1 Summary

All eight Phase 1 units are gated (`rust-anything gate` → `Gate passed.`), independently reviewed, and wired. Seven are called from the Rust host without JNI; `cache-client` is the one JNI-wired unit.

| Unit | Crate | Gate | Size (ADR-017) | Review |
|---|---|---|---|---|
| `versioning` | `rust/versioning-rs` | 2922/2922 exact, 6 tests | 1442 lines, 5.7x (row 5.6) | 5 production findings fixed (TLS error class, proxy plumbing, initial `URI.create` check, HTTPS-only client redirects, `forced.runelite.version` plumbing) |
| `options-parser` | `rust/options-parser-rs` | 864/864 exact, 11 tests | 582 lines, 4.7x (row 6.3) | NO FINDINGS |
| `log-tee` | `rust/log-tee-rs` | 1404/1404 exact, 12 tests | 331 lines, 19.5x (row 43.6) | NO FINDINGS |
| `bootstrap-updater` | `rust/bootstrap-updater-rs` | 1648/1648 exact, 7 tests | 1075 lines, 5.5x (row 5.7) | NO FINDINGS |
| `artifact-loader` | `rust/artifact-loader-rs` | 695/695 exact | 1417 lines, 7.7x (row 7.5, within +50) | Deep 10-area JDK 11 review: 10 divergences fixed & recorded (leading `/` & `./` cert lookup, `SHA256`/`SHA384`/`SHA512`/`SHA-224` aliases, signer cert `KeyUsage` & critical extensions, RSA `DigestInfo` mismatch `SecurityException`, missing `signedAttrs` downgrade, 20-hop redirect limit, eager CEN validation & `ZipFile ` LOC prefix, strict DER length/arity/dup-attr checks) |
| `signer-mapper` | `rust/signer-mapper-rs` | 293/293 exact, 2 tests | 710 lines, 12.0x (row 11.9) | P1 fixed (Code-level `RuntimeVisible/InvisibleTypeAnnotations` `0x40`/`0x41` `LabelNode`s) and recorded |
| `patch-applier` | `rust/patch-applier-rs` | 2520/2520 exact, 4 tests | 792 lines, 5.9x (row 6.6) | NO FINDINGS |
| `cache-client` | `rust/cache-client-rs` | 584/584 exact, 6 tests | 387 lines, 1.9x | NO FINDINGS (port and ADR-023 binding) |

Corpus parity (L3) on real data, Rust against Java:

- `signer-mapper`: 9,525/9,525 real `repository2` classes, 0 mismatches.
- `patch-applier`: 2,770/2,770 real `patches.zip` diffs (756 gamepack + 2,014 runelite), SHA-256 identical. Rust 272.6 ms against Java 683 ms. (`patches.zip` holds 2,770 diffs; the plan's "1981" is stale.)
- `artifact-loader`: 25 real `repository2` jars (6,727 classes, 756 gamepack, 1,737 signed), 0 mismatches. Rust 211 ms against Java 605 ms. A tampered signed `client-1.13.10.jar` throws the identical `SecurityException`.
- `bootstrap-updater`: live `bootstrap.json`, 31/31 artifacts with equal SHA-256 and the Java `HashMap` download order.

Benchmarks (ADR-007):

- `totp` (Phase 0): native 17.48% faster.
- `cache-client`: a real loopback fetch is 8.47x faster in Rust (Java 1.44 ms/call, native 0.17 ms/call), so it stays wired.

No unit is on the Java path.

### Known deviations (documented in each crate's `port.rs` header)

- `versioning`: 30 s timeouts where the JDK clients had none; UTF-8 response decoding; `url::Url` folds `.`/`..`.
- `cache-client`: end of stream returns at once where Netty waits for the deadline; the severe record carries the Rust error text.
- `artifact-loader`: DSA (≥1024-bit), BER PKCS#7, pre-2019 timestamped SHA-1, JDK 1.1 `oldStyle` blocks, canonical `X500Name` matching across differing DER string encodings, malformed Base64 digest `IllegalArgumentException`, multi-`SignerInfo` `signerCache` duplicates, duplicate-name signed entries, and invalid MD2/MD5 signature `SecurityException` are not replayed (legacy/crafted jars only; RSASSA-PSS, non-NIST EC curves, and SHA-3 also load as unsigned in JDK 11.0.32). No real RuneLite jar or gamepack triggers them.
- `patch-applier`: a lone surrogate becomes U+FFFD; a gzip diff cut inside its trailer after the last needed byte.
- `bootstrap-updater`: `reqwest` error texts; `url` crate URI handling; `HashMap` treeification (9+ collisions) not simulated.

### Process changes learned in Phase 1 (binding for Phases 2–7)

1. **No path dependencies between unit crates.** `rust-anything gate`'s `size` check counts every generated file (`lib.rs`, `wire.rs`) of a path dependency, so a path dep can never fit its row. `apply-diff-rs` was retired and its `apply_diff` inlined into `patch-applier-rs`. The Phase 2–5 rows that name path dependencies (`collision-map`/`object-map` → `shared-map-file`, `pathfinder` → `collision-map`, `sea-planner` → three sailing crates, `profiles-store` → `device-id`) must inline instead, or the plan must be amended to let the `rust/host` crates compose them.
2. **Seam exports must be primitive/`String`-only at every call depth.** `rust-anything bridge` refuses an export whose transitive callees take or return project types (`LocalDate`, `Path`, `Libs`), so each seam ends with a private string-primitive adapter in the original class (`formatLogFileNameAt`, `readRepoAndGamepackFlat`, `runFor`, `applyPatchesScenario`).
3. **Static state blocks bridging.** An export whose callee reads a static field (`RLUpdater.properties`, `httpClient`) or an environment read (`System.getProperty`) stays in Java; the refactor moves the state into locals and parameters.
4. **`SeamHttpServer` is lenient, not strict.** Gson 2.8.9's `JsonParser.parseReader` switches to lenient mode. Ports that read a seam's JSON must use a lenient parser (`versioning-rs` carries one) or `SeamJson.isStrictJson` must gate the input first.
5. **`FacadeReplay bench` needs a real-call probe.** Its aggregate over all recorded cases is skewed by failure-path cases (for `cache-client`, by Windows loopback-refuse SYN retries). Decide ADR-007 on a probe that measures the call production makes.
6. **`FacadeReplay shadow` is unimplemented.** The harness has the `shadow` mode but its runner is not written; Phase 2 units that require a shadow run need it first.
7. **Windows PATH.** `rust-anything` needs `PATH` to start with `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1\bin;` (backslashes, `;`), or JDK 21's `javac` crashes Lombok.

## Checkpoint 1 verification

- **All-platform CI:** https://github.com/abilliontokens/vitalite-rust/actions/runs/49075826151 (`workflow_dispatch`). `jar` (incl. `check-jni-rules`), all four `build` jobs (`cargo test --workspace`, `help`, `badint`), `smoke-linux` (`client`), and all four `smoke-all` jobs (`client` + `badport`) are green.
- **Local Windows:** `help`, `badint`, `badport` (Rust startup and `VITALITE_STARTUP=java`), `client` (Rust startup and `VITALITE_STARTUP=java`) pass. The log-tee integration proof passed: one log file holds timestamped Rust lines (`[PatchApplier] …`) and Java lines (`NumberFormatException` stack from `HostedMain.prepare`).
- **Negative controls:** `badport` on a jar without `HostedMain` and `client --expect-log` on a never-matching regex both fail cleanly; `cache-client` L2 with one planted byte drops to 378/584.
- **`cache-client` L3 (live JS5):** both the native path and `-J-Dvitalite.unit.cache-client=java` logged the same two lines 10 s after login, `WARNING: Failed to fetch master index from server` and `WARNING: No fetched index available to cache`, and neither wrote `cache_master_index.dat`. This is the contingency the plan names: the JS5 server answered `oldschool1.runescape.com:43594` with a non-zero status for revision 233 on both paths, identically. The SHA-256 file comparison is therefore **not proven**; the log-line comparison is the verdict.
- **`cargo test --workspace` in `rust/host`:** 22 passed (18 `vitalite`, 4 `vitalite-jni`). `check-jni-rules.py`: OK (2 descriptors).

## Development Environment (Windows)

- **JDK 11 (Gradle + javac)**: `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1`
  - Run Gradle via `cmd.exe /c "gradlew.bat <tasks> --no-daemon"` with `JAVA_HOME=C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1` and `TMP`/`TEMP=C:\Users\james\AppData\Local\Temp`.
- **Classpath for `rust-anything`**:
  - `PATH` must start with `C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1\bin;` (Windows `;` separator, Lombok 1.18.24 requires JDK 11 `javac`).
  - `CLASSPATH` = output of `cmd.exe /c "gradlew.bat -q -I rust\tools\print-classpath.gradle printAllDepCp --no-daemon"`.
  - Since `5ac1b89d` that `CLASSPATH` must also end with `;D:\VitaLite\rust\bytecode\target\selective-classes`: `rust-anything` hands `rust/tools/bytecode-diff/BytecodeDiff.java` to `javac` with the tree, and without the emitted classes every `record`, `diff` and `gate` stops there (`package bytecode_spike does not exist`).
  - A default build empties that folder (`packageRelease` runs `cargoJvmPackage`, which cleans it before skipping the emission), and the next `record`, `diff` or `gate` stops there again. Refill it with `gradlew.bat -Pvitalite.bytecode=true bytecodeSelectiveClasses --no-daemon` under this environment: `CARGO_JVM_EXE=C:\Users\james\AppData\Local\Temp\bytecode-spike\rustc_codegen_jvm\cargo-jvm\target\release\cargo-jvm.exe` (built after the canonicalize patch), `CARGO_JVM_BACKEND_PATH` = that checkout, and `RUSTUP_HOME=C:\Users\james\AppData\Local\Temp\bytecode-spike\rustup-home` (holds `nightly-2026-10-23`; `cargo-jvm doctor` installs it when missing). Keep `CARGO_HOME` at its default: with the spike's `cargo-home` the standard-library build fails (`failed to find cfg-if v1.0.4 in path source`). Without `CARGO_JVM_EXE` the build succeeds having emitted nothing.
  - `rust-anything record rust/jagex-auth-rs --again` needs `RUST_ANYTHING_CASE_TIMEOUT=30`: two scripted routes delay 10.5 s, and at the default limit of 10 s the recording loses a case and still exits 0.
- **Host build**: `cargo build --release --manifest-path rust/host/Cargo.toml` → `rust/host/target/release/vitalite.exe` and `vitalite_jni.dll`.
- **Run from tree**: `cmd.exe /c "gradlew.bat runHosted --args=-help --no-daemon"`.
- **Fetch CI binaries & package**: `python rust/tools/fetch-dist.py` (defaults to `abilliontokens/vitalite-rust`) then `cmd.exe /c "gradlew.bat packageRelease --no-daemon"`.
- **Smoke tests**: `python rust/tools/smoke.py help|badint|badport|client --exe rust/host/target/release/vitalite.exe --jar build/libs/VitaLite-1.13.10_4-shaded.jar [--app-args "..."] [--expect-log <regex>]`.

## Phase 2 Summary

All five Phase 2 units are gated (`rust-anything gate` → `Gate passed.`). `shared-map-file` and `collision-map` were reviewed; `object-map`, `pathfinder` and `scene-reach` are wired and benched.

| Unit | Crate | Status | Gate | Bench (ADR-007) |
|---|---|---|---|---|
| `shared-map-file` | `rust/shared-map-file-rs` | done (composed by `rust/host/jni`) | 1996/1996 exact | n/a |
| `collision-map` | `rust/collision-map-rs` | gated, **on the Java path** (every call site slower natively) | 622/622 exact | all 26→100 ns, walkable 18→85 ns, nearest 32→206 ns |
| `object-map` | `rust/object-map-rs` | done (JNI-wired) | 1142/1142 exact | load() 0.87x and 0.89x (wired) |
| `pathfinder` | `rust/pathfinder-rs` | done (JNI-wired) | 2663/2663 exact | find 5 real routes 0.77x and 0.95x (wired) |
| `scene-reach` | `rust/scene-reach-rs` | wired | 9389/9389 exact | flood 1.86x, walkDistances 1.43x, strategicPath 17.38x faster |

`pathfinder` L2/shadow: control/java/native 2663/2663; 10,000/10,000 generated searches and 3,000/3,000 `boundedReach` scenarios equal.

Process changes learned in Phase 2 (binding for Phases 3–7):

1. **`FacadeReplay shadow` is implemented** (item 6 of Phase 1 is stale): it takes a JSONL path from a generator script, tallies per kind, times both sides and accepts `-Dvitalite.shadow.results=<tsv>`.
2. **A bench needs a real-call probe**: `rust/tools/facade-replay/PathfinderBench.java` measures `Pathfinder.find` over real routes and `BoundedReach.anyReachable`, natives off against on.
3. **JNI handles need a sign bit for two registries**: table handles carry `jlong::MIN` so map handles (positive) and table handles (negative) can never collide.
4. **A shared map view should open lazily and be closed by a `Cleaner`** (`GlobalCollisionMap.nativeView`, double-checked locking on a `volatile long`).
5. **A written-once array can be flattened once**: `LiveLayer.Flat` and `InstanceMap.flattened()` cache their arrays because nothing writes them after `of(...)`.


## Phase 3 / Phase 4 Summary (units)

| Unit | Status | Bench (ADR-007) |
|---|---|---|
| `sea-map` | done (JNI-wired) | load 0.59x, render-block 0.51x — wired |
| `rapids` | done (JNI-wired) | load-rapids 0.69x/0.60x — wired |
| `sea-graph` | wired + reviewed | neighbours/edgeMask/path pass; nearest + stats slower |
| `sea-planner` | wired + reviewed | hull 1.15x; clearOf pass on re-run; plan faster in every rep |
| `packet-map` | wired + reviewed | analyze/prettify/createBuffer slower → switches reverted (Java path) |
| `mouse-packet` | wired + reviewed | encodeFrames/decodeMouse/testMouse slower → switches reverted (Java path) |
| `trajectory` | wired + reviewed | generateSeries pass; findSimilar/dtwWarp/dtwBlend slower → switches reverted (database stays native) |

## Phase 5 Summary

All four Phase 5 units are gated (`rust-anything gate` → `Gate passed.`), independently reviewed (port and ADR-023 wiring), and decided per call site by the ADR-007 bench (idle machine, five interleaved reps; mixed sites re-run to a majority). Every declaration and binding is kept; reverted sites run their original Java bodies.

| Unit | Status | Gate | Bench (ADR-007) |
|---|---|---|---|
| `device-id` | gated, on the Java path | 1192/1192 | java 787 vs native 847 ns/call (+7.7%; re-run +8.6%) — reverted |
| `profiles-store` | gated, on the Java path | 168/168 | +19.6% (re-run +21.8%) — reverted |
| `jagex-auth` | gated, on the Java path except loginPoll | 1775/1775 | createSession +17.8%, listCharacters +12.0% — reverted; loginPoll parity — kept |
| `hub` | gated, on the Java path except its state mirror | 2680/2680 | fetch +77.7%, download +514.7%, verify +688%, versions +7.3%/+13.6%, repo +39.9% — reverted; state kept (mixed runs) |

Deviations (full text in `rust/MAP.md`):

- `jagex-auth`: a Java interrupt does not abort a native call; the TLS stack fingerprint and rustls error texts differ from JSSE; no `cacerts`/`trustStore` support; proxy authentication (407) not mirrored; proxy properties captured at client construction.
- `hub`: TLS failure texts, plus thirteen documented P3 edge divergences (fragment-with-`?` split, empty-authority `Location`, exotic `file:` authorities and directory/file download targets, malformed status-line texts, no retry after a reset following a partial response, `installed`/`sequences` as JSON arrays, UTF-8 replacement grouping, the IPv6-tail byte text, the cleartext h2c/keep-alive wire shape, sub-second timeouts, reconstructed-exception fields, the unserialized internal state save, one transient-text case) — none producible by the real hub manifest flow.
- `device-id`: the Windows powershell fallback cannot run in the port (documented). The wiring commit's `try/catch` refactor of `vanillaWith` was reverted with the switches (`f5a50ec0`): the port propagates the originals' `StringIndexOutOfBoundsException`, and 18 `probe(2, …)` cases were re-recorded.
- `profiles-store`: none beyond the bench; its L3 corpus harness reports SKIPPED (no real `profiles.db` on this machine).

## Checkpoint 5 verification

- Host `cargo test --workspace`: 170 passed (18 `vitalite`, 152 `vitalite-jni`), 0 failed. Unit crates: device-id 5, profiles-store 6, jagex-auth 16 (1 ignored), hub 2 — all pass.
- Local Windows smokes: `help` passes (run with every wiring and revert round); `check-jni-rules.py` OK (119 descriptors at the last revert round).
- All-platform CI: https://github.com/abilliontokens/vitalite-rust/actions/runs/49506972134 (`workflow_dispatch` at `18ab3fc9`), green in full: `jar` (incl. `check-jni-rules`), all four `build` jobs (`cargo test --workspace`, release build, `help`, `badint`) on windows-x64, linux-x64, macos-x64 and macos-arm64, `smoke-linux` (`client`), and all four `smoke-all` jobs (`client` + `badport`). (An earlier dispatch, 49501432471 at `b5fab91f`, was cancelled by the branch concurrency group when later pushes landed; it contained no failure.)

## Phase 6 Summary

All six Phase 6 units are L1 gated and wired behind `NativeProfiler`, independently reviewed (port, fix verification and ADR-023 wiring), and decided per call site by ADR-007 (idle machine; mixed sites re-run to a majority; `gc-pause-stats` read per size against its 500-pause production capacity).

| Unit | Status | Gate | Bench (ADR-007) |
|---|---|---|---|
| `stack-analyzer` | gated, on the Java path | 41/41 | +270% (many-distinct-methods case dominates) — reverted |
| `heap-diff` | gated, on the Java path | 101/101 | parse +31.5%, diff +98.0%, readable +661% — reverted |
| `gc-pause-stats` | wired | 419/419 | aggregate +63.9% (small arrays); per-size parity at 200, −21% at 500 — kept |
| `profiler-json` | gated, on the Java path | 46/46 | aggregate majority slower over five runs — reverted |
| `frame-stats` | wired | 365/365 | −69.5% (3.27×) — kept |
| `dcmd-parsers` | wired per call site (codeList) | 75/75 | codeList −9.8% kept; codeCache +84.9%, vmFlags +91.2% reverted |

Deviations (full text in `rust/MAP.md`):

- `stack-analyzer`: a treeifying bin iterates in list order in the port's own JSON (unreachable with production-shaped keys; the shipped rebuild replays through a real `HashMap`, so it matches there); keys are hashed twice (a 1M-allocation-event probe 2.4–3.7× slower than Java; recorded scale 0.20× with the small case, slower end to end on the many-distinct shape).
- `profiler-json`: `Double.toString` diverges only at 16 or more significant digits (unreachable: raw ≥8.8e12 ms totals, ≥9.7e9 ms averages, wrapped-total percents ≥7e13); duplicate keys would mis-associate (production keys are unique).
- `heap-diff`: lone surrogates become U+FFFD through the JNI string fallback and a null `name`/`module` element throws NPE where Java printed `null` (unreachable, accepted transport limits).
- `dcmd-parsers`: lone surrogates become U+FFFD (unreachable).
- `gc-pause-stats`, `frame-stats`: none beyond the bench readings in `rust/MAP.md`.

## Checkpoint 6 verification

- Host `cargo test --workspace`: 170 passed (18 `vitalite`, 152 `vitalite-jni`), 0 failed. Unit crates: stack-analyzer 2, heap-diff 1, gc-pause-stats 1, profiler-json 1, frame-stats 1, dcmd-parsers 1 — all pass.
- Local Windows smokes: `help` passes (run with every wiring and revert round); `check-jni-rules.py` OK (119 descriptors).
- All-platform CI: https://github.com/abilliontokens/vitalite-rust/actions/runs/49506972134 (`workflow_dispatch` at `18ab3fc9`), green in full: `jar` (incl. `check-jni-rules`), all four `build` jobs (`cargo test --workspace`, release build, `help`, `badint`) on windows-x64, linux-x64, macos-x64 and macos-arm64, `smoke-linux` (`client`), and all four `smoke-all` jobs (`client` + `badport`). (An earlier dispatch, 49501432471 at `b5fab91f`, was cancelled by the branch concurrency group when later pushes landed; it contained no failure.)

## Phase 7 Summary (helpers as bytecode)

Spike: **GO** for plain-int helpers. `IntegralPilot/rustc_codegen_jvm` at `67e89c1` with `nightly-2026-10-23` passes all six plan criteria (class version 52; generated classes reference only the allowed runtime classes; a selective jar loads on Temurin 11; 100,000 inputs equal including `Integer.MIN_VALUE`/`MAX_VALUE`; Gradle can emit into `shadowJar`; the nightly pin sits in `rust/bytecode/rust-toolchain.toml` and nowhere else in the repo). `rust/bytecode/BACKEND.md` is the authority for reproducing the backend: cargo-jvm takes its toolchain from the backend checkout's own pin, not from the repo's file, so the commit and the Windows patch recorded there are what make the artifact reproducible. **NO-GO for the atan2 callers**: `f64::atan2` differs from `Math.atan2` on 6,740 of 100,000 finite inputs, so `Heading.getOptimalHeading` and `Compass.bearing` stay Java. Three backend traps were designed around: no struct wrappers, no `wrapping_abs`/`wrapping_neg`, no `f64::sqrt`/`abs` method calls.

Five helper groups were ported to JVM bytecode and gated. **None runs in production**: a direct real-call probe showed every route slower than the pre-wiring original, because a `MethodHandle` call costs about 3 ns — more than these helpers themselves. The reflection-driven `FacadeReplay bench` had read them all faster; by the project's own rule (Phase 1 process change 5) the real-call probe decides.

| Unit | Crate | Gate | Real-call probe, original vs bytecode route | Review |
|---|---|---|---|---|
| `distance` | `rust/distance-rs` | 5341/5341 | euclidean 2.38 vs 4.07–4.91 ns; manhattan 1.94–2.04 vs 3.68–4.35 | 323 billion inputs, 0 mismatches |
| `world-point-util` | `rust/world-point-util-rs` | 4263/4263 | `compress` 0.49 vs 3.13–4.30 ns | 206 billion inputs, 0 mismatches |
| `compass` | `rust/compass-rs` | 2181/2181 | `bearingOf` 0.24 vs 3.10–3.92 ns | 8.7 billion inputs, 0 mismatches |
| `varint` | `rust/varint-rs` | 1395/1395 | `varIntSize` 3.46 vs 6.08–6.83 ns | 421 billion inputs, 0 mismatches |
| `text-util` | `rust/text-util-rs` | 1410/1410 | `decodeUtf8` 19–20 vs 149–200 ns | ~17.6 billion inputs, 0 mismatches |

How the latent ports are kept honest:

- **One source.** Each group's module file lives in its gate crate and is mounted by path into `rust/bytecode/src/lib.rs`; only `sqrtf64` differs by target (`core::intrinsics::sqrtf64` for the JVM target, `f64::sqrt` natively).
- **The classes themselves are checked** by `rust/tools/bytecode-diff/BytecodeDiff.java` against the Java originals: 43,995,476,335 comparisons, 0 mismatches.
- **Recordings are reproducible**: every generator writes exactly the recorded inputs to `rust/inputs/<unit>.jsonl`.
- **The emission is opt-in** (`-Pvitalite.bytecode=true` or `VITALITE_BYTECODE=true`). Default builds and CI never look for `cargo-jvm`; an opt-in build skips loudly on any tool failure and fails on a non-zero class scan (`rust/tools/bytecode-refs.py`, strict to what ships, self-tested by `rust/tools/bytecode-refs-selftest.py`).
- **The backend pin**, the build commands and the Windows cargo-jvm patch are recorded in `rust/bytecode/BACKEND.md` and `rust/bytecode/backend/`.

Re-enabling any of these in production needs a direct `invokestatic` (Java compiled against the generated classes), not a `MethodHandle`; that is a possible follow-up, not done.

## Checkpoint 7 verification

- Host `cargo test --workspace`: 170 passed (18 `vitalite`, 152 `vitalite-jni`), 0 failed, in 8 of 8 repeated runs after one test was made race-free (`jagex::tests::refused_connect_is_unreachable_not_silent` bound an ephemeral port, dropped it and connected; with tests in parallel another listener could take the port, which failed the first Linux CI run — it now retries with a fresh port and only a genuine refusal counts). `cargo fmt --check` and `clippy --all-targets` are clean for the host workspace. The five gate crates build and test clean (they carry no unit tests; their proof is the gate and `BytecodeDiff`).
- `check-jni-rules.py`: OK (119 descriptors). `bytecode-refs-selftest.py`: `SELFTEST PASS`.
- Build, emission off (the default): compile ×3 + `shadowJar` succeed even with `CARGO_JVM_EXE` pointing at a nonexistent binary; the jar holds 0 `bytecode_spike` and 0 `org/rustlang` entries; `help` smoke passes.
- Build, emission on: the in-build scan passes, the jar holds exactly the five `bytecode_spike/*.class` and the three `Intrinsics` classes, and `BytecodeDiff` passes against them.
- All-platform CI: https://github.com/abilliontokens/vitalite-rust/actions/runs/49554866175 (`workflow_dispatch` at `c8dafb4b`, the last code commit), green in full: `jar` (incl. `check-jni-rules`), all four `build` jobs (`cargo test --workspace`, release build, `help`, `badint`) on windows-x64, linux-x64, macos-x64 and macos-arm64, `smoke-linux` (`client`), and all four `smoke-all` jobs (`client` + `badport`). The default build emitted no bytecode classes, as designed. (An earlier run, 49549946733 at `e7f5919b`, failed the Linux host tests on the race described above.) Commits after `c8dafb4b` are documentation only.

## Phase 8 step 1 — the recording as each crate's `cargo test`

Each unit crate has `tests/replay.rs`, which includes `rust/tools/replay/cases.rs` by path and replays its `cases.jsonl` through the crate's generated `call_json`: in the crate's own process, without the Java original or a JDK. The replayer repeats the comparison `rust-anything diff` (5.3.1) makes, read from its generated driver and harness: the settings of the crate's `rust-anything.json` (`messages`, `ignore_key_order`, `float_tolerance`); a result compared as canonical JSON, so object key order counts and an integer is never a float; a thrown error compared on its class and message, with the `"Type: message"` mapping of the generated `RustAnythingError`; and the relative float tolerance, key order aside. The replay runs in an empty temporary folder, as the driver does.

| Check (2026-12-15) | Result |
|---|---|
| `cargo test` in all 36 crates | pass; every recorded case replayed: 98,620 |
| `rust-anything build` then `diff`, all 36 crates | `98,620/98,620 cases match`: every crate `exact` but `trajectory` (float tolerance `1e-12` on, no case within it) and `profiles-store` (key order ignored) |
| `cargo clippy --all-targets -- -D warnings`, all 36 crates (the gate's command) | clean |
| Host `cargo test --workspace` | 170 passed, 0 failed |
| `rust-anything gate`, run again for the two crates this step changed (`jagex-auth-rs` after the fix below, `sea-planner-rs` after its profile) | `Gate passed.` for both: 1775/1775 and 3537/3537; `PORT_MAP.md` regenerated, 36 of 36 ports gated |
| CI on push at `6a468ce4` | https://github.com/abilliontokens/vitalite-rust/actions/runs/49672879574 green on its second attempt: `jar`, the four builds and the Linux `client` smoke pass. The first attempt's macOS-arm64 build got no hosted runner (GitHub's capacity notice) and was cancelled at 15 minutes; a rerun of the failed jobs got one. `smoke-all` runs on `workflow_dispatch` only.

Planted ports, each on a throwaway copy of the crate with the replay and `diff` on the same file (`cargo test` exits 101 on a mismatch, `diff` exits 1):

| Crate | Port | `cargo test` | `diff` |
|---|---|---|---|
| `dcmd-parsers-rs` | `codeSize` off by one | fails, 20 of 75 | 55/75 |
| | error text without its colon | fails, 8 of 75 | 67/75 |
| | class misspelt (`NumberFormatExcepton`) | fails, 8 of 75 | 67/75 |
| | bare `ZipException`, which the bridge cannot build | fails, 8 of 75 | 67/75 |
| | `java.util.NumberFormatException`, the wrong package | fails, 8 of 75 | 67/75 |
| | `java.lang.NumberFormatException`, rightly qualified | passes | 75/75 |
| | a panic where the original throws | fails, 8 of 75 | 67/75 |
| | the port as committed | passes | 75/75 |
| `trajectory-rs` | every score 1e-6 off, beyond the tolerance | fails, 768 of 2834 | 2066/2834 |
| | every score 1e-15 off, within it | passes | 2834/2834, 768 within the tolerance |
| | `-0.0` where `0.0` was recorded | fails, 406 of 2834 | 2428/2834 |
| | the port as committed | passes | 2834/2834 |
| `profiles-store-rs` | two keys of the result swapped | fails, 168 of 168 | 0/168 |
| | the port as committed | passes | 168/168 |

The matrix earned its keep twice. The first replayer resolved a qualified class name whenever the JDK knew its simple name, so it passed the wrong-package row that `diff` failed; the table in `cases.rs` now maps each of the nine packages to the classes the JDK builds from a message alone, measured through the generated `RustAnythingError` on Temurin 11.0.32.1. And the rerun of all 36 crates under load failed one `jagex-auth` case, `loginScenario` line 1229.

**`jagex-auth` fix.** The seam's scripted browser records a request when its connect succeeds, and the sign-in accepts at most twelve connections. After the twelfth there is an instant in which one more connect still succeeds before the listener closes: under a 16-way CPU load, `requestsServed` came out 13 instead of the recorded 12 in 2 of 60 runs with 2.5 s between them, and in 3 of 150 back to back. On this machine a plain `TcpStream::connect` to a closed loopback port reports the refusal only after 2.0 s, so a browser thread caught in one outlived its scenario's 2 s drain and took a slot of the next scenario's budget on the same port 39101: 11, once in those 150. By its code the Java seam has the same two windows; the port mirrors it. `LoginAttempt` now counts the connections it accepted and `login_scenario` cuts `requestsServed` to that count, since what the sign-in accepted is what it served; and the scripted browser bounds each connect attempt at 50 ms, so no browser thread outlives its scenario. After the fix: 360 back-to-back loaded runs of the six 13-request cases, all 12; replay 1775/1775; `diff` `1775/1775 cases match`; the gate; and an independent review of the diff with no blocker (it had `accepted()` made private). The recordings are unchanged.

What the replay leaves to other checks:

- The typed JNI bridge `diff` calls through; the replay calls `call_json`. Step 2's Java tests cover that bridge.
- `known-failures.txt` and `known-diffs.jsonl` are not read: every recorded case has to match (neither file holds an entry).
- Whether the recording is still true of the original.
- The few JDK exceptions that keep their class but rewrite the message (formatter, regex and path exceptions): the replayer throws them as the bridge throws an abstract one, which is stricter.

Running it: `cargo test --manifest-path rust/<unit-id>-rs/Cargo.toml`, no JDK needed. `sea-planner-rs` tests with `opt-level = 3` (`[profile.dev]` in its `Cargo.toml`): its 1,930 route plans over the real sea take 1,251 s unoptimized and 52 s so. `jagex-auth-rs` takes about 4 minutes either way, in recorded loopback waits. A crate whose `Cargo.toml` changes has to be gated again: `rust-anything` counts the manifest as the port, and `map` lists the unit as ungated until then.

## Phase 8 step 2 — the recording through each live façade, as JUnit tests

Each of the 17 units whose live code has a `NativeBridge.use` switch — in production code, or in the seam for `collision-map` and `profiler-json` — has one test in its module's test source set: `<module>/src/test/java/com/tonic/seams/<Unit>ReplayTest.java`. It replays the unit's `cases.jsonl` through the seam and the switch with the natives bound, so the façade, the typed JNI binding and the port have to agree — the bridge step 1's replay does not cross. The comparison is `FacadeReplay`'s: that harness now sits in `com.tonic.seams` and answers through `replayNative` where its `main` exits, so its hand-run `control`, `java`, `native`, `bench` and `shadow` modes run as before. `NativeReplayTest` skips with a message unless the test JVM was given `-Dvitalite.native.lib=<library>`; a library that is named but does not bind fails the test. Gradle's result files record the skip without the message.

Running it: `gradlew.bat -Dvitalite.native.lib=rust\host\target\release\vitalite_jni.dll :base-api:test :api:test :plugins:test`. Without the property the 17 are skipped and the build stays green. `hub`'s test runs on Windows only and `jagex-auth`'s leaves out what only Windows gives (below); a failure message counts what was left out.

| Check (2026-12-16) | Result |
|---|---|
| No `-Dvitalite.native.lib` | 17 tests, 17 skipped, 0 failed; each prints its reason, which the result file keeps under its output |
| Release `vitalite_jni.dll`, all three test tasks forced to execute | 17/17 pass; 56,871 recorded cases matched. Slowest: `jagex-auth` 233 s, `sea-planner` 87 s |
| Launcher modes, `rust/gc-pause-stats-rs` | `control`, `java` and `native` each 419/419 matched |
| Planted port (debug `vitalite_jni.dll` from a checkout whose `gc-pause-stats` port returns one count too many) | `GcPauseStatsReplayTest` fails: 417 of 419 mismatch, first line `expected [3, 517, ...], got [4, 517, ...]` |
| `rust-anything gate`, `jagex-auth-rs` after the changes below | `Gate passed.`, 1775/1775; `PORT_MAP.md` regenerated, 36 of 36 ports gated |
| CI `java-tests`, first run (49787017827) | all four legs red, for three reasons: macOS on `sed -i` (BSD `sed` takes the next argument as a suffix), Linux on `cache-client` (3 of 584), Windows on `hub` (10 of 2,680) |
| CI `java-tests` on `linux-x64`, recording JDK (49795832253) | 15 of 17 pass; `hub` differs in 152 of 2,680 and `jagex-auth` in 88 of 1,775, both recordings of answers that only Windows gives |
| CI `java-tests` on `linux-x64`, Windows-only answers handled (49804313411) | 16 pass and `hub` is skipped with its message; `jagex-auth` differs in 1 of the 1,668 it compared (107 left out): the one answer in the JDK's Windows wording |
| CI `java-tests` on `linux-x64`, the rules for a port the process cannot bind and for the JDK's Windows wording (49811422183) | 16 pass and `hub` is skipped with its message; `jagex-auth` 1,679 of 1,679 (96 left out: 95 sign-ins on ports below 1024, one answer in that wording) |
| CI on all four platforms by `workflow_dispatch` (49817999221) | Every build and every `smoke-all` green. `java-tests`: Linux as on the push; Windows fails `hub` in 2 of 2,680; macOS-x64 and macOS-arm64 pass 15, skip `hub` and fail `jagex-auth` in 2 of 1,679 (96 left out) |
| CI on a push, one leg per platform (49858990720) | All four legs green: `linux-x64` builds, passes `help`, `badint` and `client` and replays its 17 tests (16 pass, `hub` skipped) in 14.5 minutes; the others build and pass `help` and `badint` |
| CI on all four platforms by `workflow_dispatch` (49865572335) | Every leg passes `client` and `badport`. Windows and Linux pass all their tests, `hub` with its two port-80 cases left out on the Windows runner; macOS-x64 fails `jagex-auth` in 2 of 1,679; macOS-arm64 fails `jagex-auth` in 2 of 1,679 and `cache-client` in 3 of 584 |
| `cache-client` after both scripted servers end a script that read nothing with a FIN | Re-recorded: `cases.jsonl` byte-identical (584 cases); `Gate passed.`, 584/584 |
| CI on all four platforms by `workflow_dispatch` (49880472583) | Every leg passes `client` and `badport`. Windows and Linux pass all their tests; `cache-client` passes on both macOS runners; `jagex-auth` still fails on both in 2 of 1,679 with a second rule that probed JDK listeners |
| CI on all four platforms by `workflow_dispatch` (49892030609) | Every leg passes `help`, `badint`, `client`, `badport` and its replay tests: 17 tests on each platform, none failed, `hub` skipped off Windows. On both macOS runners the original was measured answering `LOOPBACK_TIMEOUT` beside the held port, as the port does, so `jagex-auth` passes there with its two held-port cases left out; on Windows and Linux both answer `PORT_IN_USE` and the cases are replayed |

**`jagex-auth` seam and sign-in fixes.** The first run with the natives failed 1 of 1,775 at line 1229: 13 requests served where 12 were recorded. That is the window open item 4 predicted, and step 2 needed it closed because the test replays the seam itself. Three changes, none of which changes the recording:

- The scripted browser counts a request as the sign-in serves it — on the first byte of its reply, or for an `empty` request when the sign-in closes its connection, since a connection left in a listener's backlog is reset when the listener closes rather than closed — and bounds each connect at 50 ms.
- The browser is stopped before it is joined, so it ends after at most one attempt and no attempt is still in flight when the scenario returns. A follow-up run then failed line 1554 with `STATE_MISMATCH` and nothing served: the previous scenario's browser had delivered its stale capture request to this scenario's sign-in. A probe of the mechanism (a thread retrying bounded connects, stopped as a listener binds the same port) saw the in-flight attempt land 6 times in 400 rounds.
- In production `JagexLogin.await`'s Java route, `setSoTimeout` moved inside the `try` that maps `SocketException` to `CANCELLED` when cancelled. A re-record caught line 1583 — a cancel-first script — answering `SocketException: Socket is closed` instead of the recorded `CANCELLED` when the browser's cancel landed between the flag check and that call; the port already answers `CANCELLED` on every schedule. Measured on the Java route: 39 of 6,000 cancel-first runs gave `SocketException` before, 0 of 6,000 after.

Measured with old and new seam side by side under a 12-way CPU load: the 13-request script mismatched 30 of 150 runs before and 0 of 150 after; a fixed back-to-back sequence of ten scripts mismatched 10 times in 140 scripts before and none in 1,300 after. Re-recorded at `RUST_ANYTHING_CASE_TIMEOUT=30`, `cases.jsonl` is byte-identical to the committed recording (1,775 cases) and the gate passes on it unchanged.

**In CI, on other systems.** Each platform's CI leg (ADR-020) runs these tests with the JNI library it just built: `linux-x64` on every push, all four platforms on `workflow_dispatch`, on Temurin 11.0.32.1+1, the JDK the recordings were made on. Its runs found these.

- **macOS had run no test at all.** `sed -i 's/\r$//' gradlew` fails on BSD `sed`, which takes the next argument as a suffix; the job uses `sed -i.bak`.
- **`cache-client`, 3 of 584 on Linux.** Three of `rust-anything`'s generated variants of the "server slower than the deadline" seeds (`rust/tools/inputs/cache-client.py`) read only part of the handshake, slept past the client's deadline and then wrote to the closed client. Windows answers such a write with a reset that takes the bytes not yet read with it; Linux does not. So `received` was 4 bytes in the recording and 25 on Linux, for the same client. The seeds no longer write after such a sleep. Re-recorded, six cases changed (the seeds and their variants, whose `received` is now the 25 bytes the client sent) of 584, and the gate passes 584/584.
- **`hub`, 152 of 2,680 on Linux.** Its requests and state files run on Java, so its recording is the JDK's on Windows: path separators (`{TMP}\remote\plugins.json`), `Connection refused` without Windows' `: no further information`, and `IllegalArgumentException` where Windows raised `InvalidPathException` for a path with an authority. `HubReplayTest` is Windows-only.
- **`jagex-auth`, 88 of 1,775 on Linux.** Windows lets any user bind the low ports its recorded sign-ins use (1, 2, 7, 42, 100, 255); elsewhere only root may bind below 1024, so those sign-ins answered `PORT_IN_USE` where the recording waited out the timeout. One more answer holds the JDK's Windows wording of a refused connection (`Connection refused: no further information`), on the Java path. `JagexAuthReplayTest` now leaves out every sign-in whose port this process cannot bind and, off Windows, every answer in that wording; its failure message says how many, and nothing left out is ever counted as matched. The real sign-in listens on port 80, so on Linux and macOS it needs that privilege, as the Java original did.
- **A port someone else holds.** On GitHub's Windows runner `hub` differs in 2 of 2,680; on both macOS runners `jagex-auth` differs in 2 of the 1,679 it compares. `hub`'s two (lines 1519 and 1973) record a refused connection to a repository at `http://127.0.0.1:/x`, whose port is 80 by default: nothing listened there when this was recorded, and the runner answers `HTTP 404`. `HubReplayTest` now leaves out a recorded refusal to a loopback port that has a listener on the system it runs on: measured here with one on port 80, it leaves out those two lines and matches the other 2,678, and the Windows leg of 49865572335 passes. `jagex-auth`'s two (lines 1222 and 1518) record `PORT_IN_USE` from the scenario's `{"occupyPort":true}`, and macOS gave `LOOPBACK_TIMEOUT` instead in three dispatches on both macOS runners: the port's sign-in binds beside the held port there. Whether that is the system's answer or the port's difference from the original is measured, not assumed: `JagexAuthReplayTest` runs the scenario on the system it is on, through the port on a fresh held port, through the original's own Java route (`vitalite.unit.jagex-auth=java`) on another, and through the port again right after a sign-in used the port. It leaves the two cases out only where the original binds beside the held port too, replays them where both refuse, and fails with the three answers where the port and the original differ or the answer changes after a sign-in. On Windows and Linux all three are `PORT_IN_USE`; on both macOS runners the original answers `LOOPBACK_TIMEOUT` beside the held port as the port does, so there the two cases are the system's answer and are left out (49892030609). The original's holder is `new ServerSocket(port)`, on every interface, and the port's binds the loopback address; both reach the same answer on each of the four. Two earlier rules probed JDK listeners, which macOS refuses, and so replayed the cases there (49865572335, 49880472583).
- **`cache-client`, 3 of 584 on macOS-arm64: a script that reads nothing.** Eight recorded scripts end with the scripted server closing the connection before it has read anything (`{"steps":[]}`, `{"refuse":false}`, a `read` that is not a number), and all eight recorded the client's clean answer: no index, nothing logged. Which answer a client gets then depends on whether its connect lands before that close. macOS-arm64 gave lines 467, 468 and 535 a failed connect (`severe:true`) and passed line 384, whose script makes the server do the same, in the same run; macOS-x64, Linux and Windows gave the recorded answer. Both scripted servers, the seam's and its mirror in the port, now end a script that read nothing as one whose close came first: the FIN goes out and what the client sends is then read and dropped, so the connect and the request always land on an open socket. Re-recorded, `cases.jsonl` is byte-identical (584 cases) and the gate passes 584/584. In 49880472583 the leg that showed it passes.
- **A leg that waits for no other.** Three runs that day stayed red, or open for an hour, on one cancelled job: GitHub had no hosted macOS-arm64 runner at times, and a build is cancelled after 15 minutes in the queue. The `client` smoke and the replay tests of every platform needed the whole build matrix, so they waited for that build too (49811422183 passed on a rerun; 49817999221 on its fifth attempt). The workflow now has one matrix job with a leg per platform that builds, uploads, smokes and tests on its own runner. On a push the Linux leg was green in 14.5 minutes (49858990720) while macOS-x64 was still building; on a dispatch each platform reports alone.
- **Windows wording in two recordings without a façade.** `bootstrap-updater` (5 cases) and `artifact-loader` (2) recorded `Connection refused: no further information`, the JDK's text on Windows. Their ports answer that way on every system, so on Linux and macOS a refused connection is worded as Windows words it; the outcome is the same either way.

**The recording JDK is not the embedded JDK.** Every recording was made on Temurin 11.0.32.1+1, the build JDK. The shipped client runs Temurin 11.0.19+7 (ADR-014), and the JDK's HttpClient and signed-jar verification changed in between. Measured on this machine with the same natives and only the JDK changed:

| Unit | Recorded cases | Differ on 11.0.19+7 | Differ on 11.0.33+10 | What differs |
|---|---|---|---|---|
| `hub` | 2,680 | 8 | 8 | 11.0.19+7: `HTTP 100` and `103` answered as errors, one EOF text. 11.0.33: chunk extensions accepted, an LF-ended chunk header |
| `jagex-auth` | 1,775 | 23 | not measured | `sessionScenario` around `300`, `302` and `305` responses |
| `versioning` | 2,922 | 6 | not measured | 11.0.19+7 follows `300` and `305` redirects; 11.0.32.1 fails the request |
| `bootstrap-updater` | 1,648 | 2 | not measured | a `300` on the bootstrap JSON |
| `artifact-loader` | 695 | 5 | not measured | 11.0.19+7 accepts a tampered signed jar that 11.0.32.1 rejects; digest-alias cases |
| the other 12 units with a façade | — | 0 | not measured | |

`hub` and `jagex-auth` run these paths on Java in production, so for them it changes tests only. `versioning`, `bootstrap-updater` and `artifact-loader` run as Rust in production and match 11.0.32.1: on the edge cases above they differ from what the original did on the shipped JDK. Which JDK is the oracle is an open item below.

## What stays Java and why

**By design** (ADR-001, 010, 011, 021, 022):

- Mixins, the RuneLite and gamepack class loaders (`RLClassLoader`, `ProxyClassBuilder`, `ProxyClassProvider`) and every `Plugin` subclass: JVM bytecode is what the port runs, not what it replaces.
- Swing, including the `SelfUpdate` dialogs: Rust decides, Java shows (ADR-011).
- The dev-only ASM injector (`com.tonic.injector`, `PatchGenerator`, `BytecodePatcher.createDiff`): nothing in Rust computes StackMapTable frames (ADR-010).
- `ConfigManager`, `ConfigFactory`, `ConfigProxyHandler`, `RandomDat`: each read is one key lookup, cheaper than a crossing (ADR-022).
- `SharedMapFile`'s resource lookup and key: they read jar-entry metadata from the class loader (ADR-021).
- Pathfinding's per-tick side: `WalkerPath`, `IPathfinder`, `IStep`, `Step`, `LiveLayer`, `InstanceMap`, transport and teleport execution, `WalkDistances.from` and `to`, `Reachability`, `ReachRule`, `SceneCollision`, `LiveCollision`, `StrategicPathing`'s wrappers and `execute` and `stepAlong`, `LocalCollisionMap`'s predicates, `MovementFlag`, `SparseBitSet`, `VcolCodec`, `VarInt`, `WorldPointUtil`, `Distance`: ring scans, array reads and lookups a crossing cannot beat, or public API.
- Sailing's per-tick side: `Heading`, `Compass`, `BoatKinematics`, `BoatPose.advanced`, `SeaPilot`'s retry ladder, `SeaHazards`, `CloudStrikes`, `FetidPools`, `FetidWaters`, `SeaRapids.inView`, `SailDrive`, `BoatHull.of`, `ClientSeaWorld`, `SeaRoute` construction, `Ports`.
- The per-event side of packets, mouse and trajectories: `ClickManager`, `ClickStrategy`, `ClickPacket`, `MouseMovementBuffer`, `MouseRecorderAPI`, `MovementVisualization`, `TrajectoryService`'s timers, `TrajectoryPacketCapture`, `TrajectoryMetadata`, `NoiseGenerator`, `TrajectoryAnalyzer`, `AdaptiveMovementProfile`, the mixins, `TextUtil`, `PacketBuffer`, `ByteBufferPool`.
- Accounts and hub: `JagexAccounts`' merge logic, `ProfilesSession.login`, `HubService`, `HubLoader`, `HubIcons`; `HubState` stays the UI's mirror.
- The profiler's JVM side: everything that touches `jdk.jfr`, the MXBeans, `Unsafe`, `HttpServer` and Swing, `FrameProfiler`'s per-frame path, `snapshot()`, `sections` and `stacks`, `Directives`, `JitTab.summarizeDirectives` and `JitTab.summary`, `ResourceMetricsCollector`.
- Startup's JVM-side helpers: `JvmParams`, `OS`, `HardwareAccelerationMode`, `Static`, the `LogFileManager` trio, `AutoLogin`, `WorldSetter`, `CatFacts`, `Install`, `ProxyManager`, `SocksProxyUtil`; and `CacheClient`'s cache file, static fields and log lines (ADR-013).

**By ADR-007** (ported and gated; Java is kept where the native route was slower as production calls it):

| Unit | On the Java path | Native |
|---|---|---|
| `collision-map` | every call site | nothing |
| `packet-map` | `analyze`, `prettify`, `createBuffer` | nothing |
| `mouse-packet` | `encodeFrames`, `decodeMouse`, `testMouse` | nothing |
| `trajectory` | `findSimilar`, `dtwWarp`, `dtwBlend` | the database |
| `device-id` | all of it | nothing |
| `profiles-store` | all of it | nothing |
| `jagex-auth` | `createSession`, `listCharacters` | the sign-in's `loginPoll` |
| `hub` | `fetch`, `download`, `verify`, `versions`, `repo` | the state mirror |
| `stack-analyzer` | all of it | nothing |
| `heap-diff` | all of it | nothing |
| `profiler-json` | all of it | nothing |
| `dcmd-parsers` | `codeCache`, `vmFlags` | `codeList` |
| `distance`, `world-point-util`, `compass`, `varint`, `text-util` (Phase 7) | all of it: a `MethodHandle` call costs about as much as the helper | nothing |

`Heading.getOptimalHeading` and `Compass.bearing` stay Java as well: `f64::atan2` is not bit-equal to `Math.atan2`.

**Until cut-over** (ADR-025: they wait for the live tests): every wired unit's Java original behind `NativeBridge.use("<unit-id>")` and `-Dvitalite.unit.<id>=java`; `Main.legacy` with `LauncherCom` and `VITALITE_STARTUP=java`; and the seams, which `rust-anything` still records and gates.

## Open items for the user

1. **The destructive cut-over steps wait on the live tests** (the three lists at the end): until they pass, no Java original is deleted and no `java` fallback is removed. The two decisions that were open here are taken on the user's *you decide* (ADR-025): the ADR-008 known-diff is not written — the one difference in 10,000 can only surface through `findSimilar`, `dtwWarp` and `dtwBlend`, which ADR-007 keeps on the Java path, and it is proposed again only if one of them is switched back on — and the Phase 7 helpers stay latent.
2. **Idle-bench noise**: several exports were near the 2% line (Phase 6 `hub.state` and `profiler-json` split across runs); the mixed ones got extra runs before their verdicts.
3. **Checkpoint 5/6 CI**: run 49506972134 at `18ab3fc9` is green on all four platforms (see the verification sections above).
4. **Resolved by step 2**: the Java `jagex-auth` seam no longer keeps the windows the port closes (see "Phase 8 step 2" below).
5. **Which JDK is the oracle for the recordings?** They were made on Temurin 11.0.32.1+1 and the shipped client runs Temurin 11.0.19+7; 44 recorded cases in five units differ between the two ("The recording JDK is not the embedded JDK" above). The choices: keep 11.0.32.1+1, so the ports keep the newer JDK's stricter answers (a tampered signed jar is rejected, `300` and `305` are not followed) and CI already replays on it; re-record those five units on 11.0.19+7 and make their ports match it, which for `artifact-loader` means accepting what 11.0.32.1 rejects; or move the embedded JDK to 11.0.32.1+1 (ADR-014: four new checksums), so the shipped client runs the JDK the recordings describe. Until it is taken the ports follow the first.
6. **The Jagex sign-in needs a privileged port off Windows.** It listens on port 80 (`JagexLogin.LOOPBACK_PORT`), which only root may bind on Linux and macOS; there the sign-in ends in `PORT_IN_USE`. The Java original behaves the same; the port did not change it. On macOS both the original and the port also bind beside a listener that holds the sign-in's port as the scenario holds it (49892030609), so there a program on that port does not always end the sign-in in `PORT_IN_USE`.
7. **Login-screen memory is 365 MB private (321 MB private working set) where ADR-026 left it at 702 MB; the 300 MB floor is not reached (ADR-027, ADR-028).** The stop rule fired: no heap cap was added. What ADR-026 found left: the JVM's class metadata and GC structures (~160 MB under G1), the GPU/driver and native DLL commit outside the JVM (~200 MB, plugin dependent), and the heap, 229 MB used then and 124 MB now. A decision for the user: a heap cap, `-noPlugins`-style lazy plugin loading, or a lower `MinHeapFreeRatio`.
8. **Phase 2's two commits are pushed (ADR-027); their live test is still the user's.** Shenandoah in compact mode (540 MB against 668 at the login screen; play about ten minutes in a world and check FPS and for GC stutter) and Java2D without its D3D pipeline on Windows (477 MB with both; confirm the canvas and the overlays look right in play) went up with ADR-028's commits on the user's decision, because the in-world figure needs Shenandoah. CI run 50156697863 (`workflow_dispatch` on `0e432056`) is green on all four platforms, and every `client` smoke started the JVM with these flags, so Shenandoah is in every Temurin 11.0.19+7 build.
9. **Logged-in memory fell from about 1 GB to about 500 MB (ADR-028), pushed at `0e432056`; the live test is the user's.** The ground overlay's per-frame graphics wrappers leaked (finalizable, never disposed), the same pipeline was most of the allocation, and the one startup collection only helped when it landed after a world load. What to check live: ground overlays (paths, tile markers, boat shapes) draw as before, a teleport or a hop is followed 20 s later by no visible hitch, and after ten minutes in a world Task Manager's "Memory" column stays near 450–500 MB instead of climbing. Shenandoah is worth about 150 MB of that in world over the G1 configuration it replaced.

## Next Phase

**Phase 8 — Cut-over**, continuing. Steps 1 (the `cargo test` replays) and 2 (the JUnit façade replays) are done, and the Gradle replay tests run in CI (ADR-020). Next, once the user's live tests below pass, are steps 3–6: deleting the Java originals of the ported units (a unit on the Java path by ADR-007 keeps its original, its switch and its gate), the startup cleanup, the release dry run, and the final counts in `rust/DECISIONS.md`.

## What the user must test live (Checkpoint 1)

1. Start the release-style exe normally (version gate, updater, artifacts, patches all in Rust).
2. Start it once with the repository folder emptied (download path).
3. Start it once through the VitaLauncher `rust-exe-entry` build; the launcher must show the client as started (it receives `Done` from the host).

## What the user must test live (Checkpoint 5)

1. Jagex sign-in through Rust (the native `loginPoll` path), and once with `-J-Dvitalite.unit.jagex-auth=java`.
2. The saved profiles list intact (profiles load under both routes: default and `-J-Dvitalite.unit.profiles-store=java`).
3. One hub plugin installed and updated through Rust (state mirror native; fetch/download/verify on Java), and once with `-J-Dvitalite.unit.hub=java`.

## What the user must test live (Checkpoint 6)

1. Open the profiler panels (Resource, JIT, JFR/flamegraph, heap) once with natives bound and once with the unit switched to `java`; the `/profiler/frames`, `/jfr`, `/hotspots`, `/method`, `/allocations`, `/locks` and `/exact` answers should be identical.
