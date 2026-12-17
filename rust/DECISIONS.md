# Architecture Decision Records — VitaLite → Rust Port

## ADR-001 — End state

Maximum Rust behind a Java shell. RuneLite, the OSRS gamepack, VitaLite's mixins, and plugins are JVM bytecode; replacing HotSpot with a Rust JVM is rejected (`rust/research/research-rustjvmruntimeresearch.md`). The native `vitalite` executable embeds HotSpot (Temurin 11.0.19+7) and owns startup and every subsystem whose logic does not require JVM bytecode. Java remains a shell: mixins, class loaders, RuneLite `Plugin` subclasses, Swing UI, and binary-compatible `com.tonic.*` SDK façades whose logic delegates to Rust.

## ADR-002 — Entry point

`vitalite[.exe]` embeds the JVM in a single process. VitaLauncher and `scripts/run-*` launch `vitalite[.exe]` instead of spawning two JVMs via `java -jar VitaLite.jar`.

## ADR-003 — Bridge

Hand-written typed JNI using `jni = { version = "0.22.4", features = ["invocation"] }`, with native methods bound at startup via `RegisterNatives`. `rust-anything` unit crates prove each port (`port.rs`) on recorded cases; production calls `port.rs` directly through the typed JNI layer. JSON is used only for the one-time startup handoff. Rejected alternatives: `j4rs` (reflection and JSON arguments), `duchess`, `robusta`, `jnix` (stale or require JDK 17 at build time), `uniffi-bindgen-java` (requires Java 22).

## ADR-004 — Platforms

Supported platforms are `windows-x64`, `linux-x64`, `macos-x64`, and `macos-arm64`, built and tested in GitHub Actions. Windows is also verified locally.

## ADR-005 — Checkpoints

Work runs in phases (Phases 0–8). Execution stops after every phase with a checkpoint report and waits for the user's go-ahead before starting the next phase.

## ADR-006 — Tiny helpers

Per-call integer and double helpers are written in Rust and compiled to JVM bytecode with `rustc_codegen_jvm` (pinned nightly) only if the Phase 7 spike passes all acceptance criteria; if the spike fails, they remain Java.

## ADR-007 — Wiring rule

A gated unit is switched on in production only if it is not slower as its callers invoke it (native median must not exceed Java median by more than 2% twice in interleaved benchmarks on an idle machine). Otherwise its Java path stays active, its Rust port and gate stay, and the checkpoint report records it.

Measured 2026-12-13: a JNI crossing per scalar tile lookup loses to Java's in-memory lookup (`collision-map`: `all` 2.6× slower, `walkable` 4.3×, `nearestWalkableEuclidean` 5×, the Java pathfinder over it 1.6×), so that unit stays on the Java path with its declaration and binding kept, and a native search reaches the shared collision file through a mapping of its own.

## ADR-008 — Float bar

Results must match Java bit-for-bit everywhere. `trajectory` is the sole unit whose original calls transcendental functions (`Math.sin/cos/tan/atan2/exp/log/pow`), recorded with `--float-tolerance 1e-12`. Any integer result that flips due to float last-bit differences is proposed to the user as a `known-diffs.jsonl` entry and is never written without approval. `Math.hypot` in the sailing units is pure Java (`StrictMath.hypot`) and must match exactly. Phase 7's `Heading.getOptimalHeading` and `Compass.bearing` call `Math.atan2`: they move only if the bytecode spike shows `f64::atan2` equal to `Math.atan2` bit for bit (no tolerance).

## ADR-009 — Publishing

Amended 2026-12-12: push branch `rust-port` to remote `vitalite-rust` (`https://github.com/abilliontokens/vitalite-rust`); CI and every checkpoint run there (`gh workflow run rust-port.yml -R abilliontokens/vitalite-rust --ref rust-port`), and `rust/tools/fetch-dist.py` downloads from there by default. VitaLauncher's branch `rust-exe-entry` stays on `abilliontokens/VitaLauncher`. Nothing more goes to `abilliontokens/VitaLite` or `Tonic-Box/*` (`origin` answered 403). No pull requests, no releases, and no tags are created by this port workflow.

## ADR-010 — Build system and dev injector

Gradle remains the Java build system (`jrs` rejected: experimental, requires JDK 17 host, lacks shadow-jar excludes). The dev-only ASM injector (`src/main/java/com/tonic/injector/**`, `PatchGenerator`, `BytecodePatcher.createDiff`) stays Java because no Rust crate computes `StackMapTable` frames.

## ADR-011 — UI

Swing stays, including `SelfUpdate` dialogs; Rust decides and Java shows. No native dialog crate is introduced.

## ADR-012 — CLI

`vitalite` accepts every existing option with `OptionsParser` semantics. New `-J<jvm option>` tokens are stripped and passed to HotSpot in order. `-D...` tokens remain application arguments passed through to VitaLite/RuneLite. Help text is unchanged except the first line `Usage: vitalite [options]` and one additional line `  -J<option>: Pass <option> to the Java virtual machine`. Environment variables: `VITALITE_JAR` (jar path override for dev/CI) and `VITALITE_STARTUP=java` (pre-JVM fallback switch, ADR-016).

## ADR-013 — Data formats

User data formats stay byte-compatible (logs, `profiles.db`, config property files, `CachedRandomDat`, `CachedUUID`, `cache_master_index.dat`, `hub/*`, `pathfinder/*.bin`). Repository resource `graph.dat` moves to GWEB v2 (removing Java serialization). `data/trajectories.dat` is migrated once into Rust-owned `data/trajectories.vt2`, leaving the legacy file in place with its Java reader.

## ADR-014 — JDK provisioning

JDK provisioning moves into the `vitalite` executable: Temurin `11.0.19+7` downloaded from the Adoptium API URLs used by the legacy scripts, verified against pinned SHA-256 checksums before extraction.

## ADR-015 — Release zip

`VitaLite-<tag>.zip` ships one cross-platform archive containing: `VitaLite.jar`, `vitalite-windows-x64.exe`, `vitalite-linux-x64`, `vitalite-macos-x64`, `vitalite-macos-arm64`, `run-windows.bat`, `run-linux.sh`, and `run-mac.sh`.

## ADR-016 — Kill switch and retirement

Every wired call site retains its Java original behind `NativeBridge.use("<unit-id>")` until Phase 8; `-Dvitalite.unit.<unit-id>=java` forces the original. The pre-JVM startup block has `VITALITE_STARTUP=java`, causing the executable to skip Rust startup orchestration and let Java run the legacy sequence. Phase 8 converts every unit's recorded cases into tests and deletes the originals, seams, and switches of wired units; units kept on the Java path under ADR-007 keep their originals and switches.

## ADR-017 — Size allowances

`rust-anything gate` permits `3 * lines(bridged_file) + 50` lines of Rust. Units bridged through a thin seam file (~40–80 lines) receive a `[[size]]` row in `rust/obligations-decisions.toml` with `max` rounded up to `0.1` from `(3 * original_code_lines + 50) / seam_code_lines` (non-blank, non-comment code lines) whenever that ratio exceeds `3.0`. Every row is quoted in `rust/MAP.md` and in the phase checkpoint report.

Amendment — library-surface units (user decision 2026-12-14). A unit whose originals are thin wrappers over library behavior that the port has to replicate before the recordings can match (the JDK 11 `HttpClient`, `URI` and `Base64`; Gson's reader and accessors), and whose seam carries the harness that drives them (a scripted server, a scripted loopback sign-in), gets no room from the formula above, because the originals' code lines do not count the library. For such a unit the row's `max` is the measured ratio of the port's lines to the seam's code lines, rounded up to `0.1`, and its `reason` names the library surfaces and the seam's harness. Nothing else loosens: the gate's other checks bind as before, and a later change that grows such a port past its row re-measures the ratio and raises the row in the same commit, named in the checkpoint report.

Approved seam units:
- `plugins/src/main/java/com/tonic/seams/TotpSeam.java` (max `35.0`: `TOTP.java` + `aerogear-otp-java` `Totp`, `Clock`, `Base32`, `Hmac`, plus HMAC-SHA1).
- `base-api/src/main/java/com/tonic/seams/LogTeeSeam.java` (max `43.6`: `LogFileManager.java`, `TimestampedOutputStream.java`, `TeeOutputStream.java`).
- `src/main/java/com/tonic/seams/VersioningSeam.java` (max `5.6`: `Versioning.java`, `SelfUpdate.java`, `RuneliteConfigUtil.java`, `LauncherVersionUtil.java`).
- `base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java` (max `6.3`: `OptionsParser.java`, `VitaLiteOptions.java`).
- `src/main/java/com/tonic/seams/SignerMapperSeam.java` (max `11.9`: `SignerMapper.java`, `ClassNodeUtil.java`).
- `base-api/src/main/java/com/tonic/seams/CacheClientSeam.java` (max `3.7`: `CacheClient.java`).
- `src/main/java/com/tonic/seams/PatchApplierSeam.java` (max `6.6`: `PatchApplier.java`, `BytecodePatcher.java`).
- `src/main/java/com/tonic/seams/RLUpdaterSeam.java` (max `5.7`: `RLUpdater.java`, `bootstrap/beans/*`, `HashUtil.java`).
- `src/main/java/com/tonic/seams/ArtifactLoaderSeam.java` (max `7.5`: `ArtifactReader.java`, `Main.java`, `Libs.java`, `Artifact.java`).
- `api/src/main/java/com/tonic/seams/SharedMapFileSeam.java` (max `4.2`: `SharedMapFile.java`).
- `api/src/main/java/com/tonic/seams/SceneReachSeam.java` (max `56.6`: `SceneFlood.java`, `WalkDistances.java`, `LiveCollision.java`, `StrategicPathing.java`, `LocalCollisionMap.java`, `MovementFlag.java`).
- `api/src/main/java/com/tonic/seams/CollisionMapSeam.java` (max `6.4`: `GlobalCollisionMap.java`, `VcolCodec.java`, `CollisionMap.java`, `Flags.java`).
- `api/src/main/java/com/tonic/seams/PathfinderSeam.java` (max `5.9`: `Pathfinder.java`, `BFSCache.java`, `HybridIntQueue.java`, `TileBitSet.java`, `SearchWorkspace.java`, `SearchWorkspaces.java`, `BoundedReach.java`).
- `api/src/main/java/com/tonic/seams/SeaMapSeam.java` (max `5.6`: `SeaMap.java`, `SeaCodec.java`, `WaterFamily.java`, `SeaView.java`).
- `api/src/main/java/com/tonic/seams/RapidsSeam.java` (max `5.6`: `Rapids.java`, `RapidsBoost.java`, `SeaRapids.java`).
- `api/src/main/java/com/tonic/seams/SeaPlannerSeam.java` (max `15.4`: `SeaPlanner.java`, `SeaGrid.java`, `SeaRoute.java`, `BoatHull.java`, `HullRule.java`, `BoatProfile.java`, `BoatKinematics.java`, `BoatPose.java`, `Compass.java`, `SeaArea.java`, `FetidWaters.java`, `WaterFamily.java`, `Rapids.java`, `RapidsBoost.java`).
- `base-api/src/main/java/com/tonic/seams/TrajectorySeam.java` (max `9.9`: `TrajectoryGenerator.java`, `DynamicTimeWarping.java`, `NoiseGenerator.java`, `TrajectoryMetadata.java`, `TrajectoryAnalyzer.java`, `AdaptiveMovementProfile.java`, `TrajectoryDatabase.java`, `Trajectory.java`).
- `base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java` (max `8.7`: `DeviceID.java`).
- `plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java` (max `7.7`, library-surface amendment: `JagexLogin.java`, `JagexAuthClient.java`, `JagexLoginException.java`, `JagexAuthException.java`, `JagCharacter.java`, plus the JDK 11 `HttpClient`, `URI` and `Base64` and the Gson 2.8.9 reader and accessors they call, and the seam's scripted server and loopback sign-in).
- `plugins/src/main/java/com/tonic/seams/ProfilesSeam.java` (max `6.1`: `ProfilesSession.java`, `Profile.java`, `JagexAccount.java`, `JagexAccountCharacter.java`, `ProfileRef.java`, `OS.java`, `GsonUtil.java`).
- `base-api/src/main/java/com/tonic/seams/GcStatsSeam.java` (max `13.3`: `GCPauseAnalyzer.java`'s `getStatistics` and its private `percentile`, 23 code lines; `getStatistics` now delegates to the new `statisticsOf`, `percentile` did not move and is ported as its own function).
- `base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java` (max `10.7`: `FrameProfiler.java`'s frame-time kernel — `lastSecond`, `frameTimes`, `percentile`, `round`, 33 code lines — moved to `FrameStats.java`).
- `api/src/main/java/com/tonic/seams/HubSeam.java` (max `9.2`, library-surface amendment: `HubFetcher.java`, `HubSignature.java`, `HubState.java`, `HubRepo.java`, `HubVersions.java`, `HubManifest.java`, `HubPlugin.java`, plus the JDK 11 `HttpClient`, `URI`, `Paths` and `Base64` behavior they call, Gson 2.8.9's lenient reader and reflective binder, SunEC's ECDSA and DER rules, and the seam's scripted HTTP and raw servers; raised from `8.0` after the verification round added JDK `URI` character classes and authority parsing, SunEC DER strictness, and `HttpClient` header-parser and chunked-body error texts).
- `base-api/src/main/java/com/tonic/seams/TextUtilSeam.java` (max `9.5`: `TextUtil.java`'s codecs, 151 code lines; `(3×151+50)/53`).

## ADR-018 — Seam contract

Every gated unit seam (`com.tonic.seams.<Name>Seam`) follows the nine seam rules: primitive/String/1D-array JNI-bridgeable types only; compact ASCII insertion-order JSON via `SeamJson` with raw `double` bit keys (`*Bits`) and `error` objects; captured `stdout`/`stderr` returned in JSON; deterministic time/seeds/loopback HTTP servers passed as arguments; binary inputs as Base64 strings in batched cases; original invoked only through production entry points and constructors; no `~/.runelite` user data committed; `port.rs` exposes production typed entry points exercised by the seam exports; inter-unit crate dependencies only as declared in the plan with `default-features = false`.
A message the JDK does not give deterministically (JDK 11: `IntBuffer.get`'s out-of-range `IndexOutOfBoundsException` carries the bare index in C1-compiled code and none in the interpreter and C2) is recorded as `null`, the port returns none, and the unit's `rust/MAP.md` row says so.

## ADR-019 — Three verification layers per unit

Each unit passes L1 (`rust-anything record`, `diff`, `gate`), L2 (`FacadeReplay.java` replaying `cases.jsonl` through the wired Java façade and typed JNI binding, plus control and planted-bug checks), and L3 (corpus parity on real data where specified). At Phase 8 cut-over, L1 becomes `cargo test` (`tests/replay.rs`), L2 becomes JUnit tests in the module's test source set (or Rust replayer + smoke for executable-only units), and L3 remains.
A seam that reaches the original only by reflection gets a native route behind `NativeBridge.use("<unit-id>")`: opened through the production native in a per-run temporary folder, answered through the handle-backed façade, the built file's digest read back. Without it the `native` replay runs the same Java code as `java` and proves nothing. Because `rust-anything` fingerprints only the seam file of such a seam, step 12's `record` is run by hand after any edit to an original.
Step 2 (2026-12-15): the JUnit form of L2 exists for the 17 units with a live façade (a `NativeBridge.use` switch in production code or in the seam): one test class each in its module's test source set, replaying `cases.jsonl` through the seam and the switch with the comparison of `FacadeReplay`, which stays the harness of its hand-run modes. A test JVM given no `-Dvitalite.native.lib` skips them with a message; a library that is named but does not bind fails them. The other 19 units have no switch in live code, so there is no façade to replay through; their proof is the `cargo test` replay of step 1. CI runs them in each platform's leg (ADR-020).
Every recording was made on Windows, so a replay whose path still runs Java can be compared only with what Windows gives. `hub`'s test runs on Windows alone (152 of its answers differ on Linux) and leaves out a recorded refusal to connect to a loopback port that has a listener on the system it runs on. `jagex-auth`'s leaves out the sign-ins whose port the process cannot bind, the answers in the JDK's Windows wording of an error, and the two that recorded `PORT_IN_USE` on a port the scenario holds, but only where the original binds beside that port on the same system, which the test measures through the original's own Java route before it decides: it does on macOS, and does not on Windows and Linux. Where the port and the original differ, the test fails. Every failure message counts what was left out: a case is never passed by being left out. The other 15 units' recordings hold on all four platforms. The recordings were also made on Temurin `11.0.32.1+1`, the build JDK, while the embedded JDK is `11.0.19+7` (ADR-014); 44 recorded cases in five units differ between the two, and which of them is the oracle is the user's decision (`rust/HANDOFF.md`, open item 5).

## ADR-020 — CI posture

Linux `client` launch smoke under `xvfb` runs on every push to `rust-port`. All four platforms (`windows-x64`, `linux-x64`, `macos-x64`, `macos-arm64`) run `client` smoke on `workflow_dispatch` and at each phase checkpoint. Local Windows client smoke runs at checkpoints only and is announced beforehand.
The same posture covers the Gradle replay tests (from Phase 8 step 2): `:base-api:test :api:test :plugins:test` run with the JNI library the platform just built, as `linux-x64` on every push and on all four platforms on `workflow_dispatch`, always on Temurin `11.0.32.1+1`: the JDK the recordings were made on. The JDK's own HttpClient changes between 11 updates (11.0.33 accepts chunk extensions that 11.0.32.1 rejects; 11.0.19+7, the embedded runtime, answers `HTTP 100` and `103` and words an EOF differently), and every replay that still runs Java on the HTTP path holds that JDK's answers. Each platform is one CI leg that builds, smokes and tests on its own runner and waits for no other leg, so a platform that GitHub has no hosted runner for (its macOS-arm64 pool, at times) is late alone.

## ADR-021 — Map resource lookup stays Java

`SharedMapFile`'s classpath resource lookup and key computation stay Java because they inspect jar-entry metadata from the class loader holding `api.jarData`. Building, opening, sweeping, and querying the shared files happen in Rust at first touch.
A native open of a shared file takes the folder and the clock from Java (a seam may not read the clock or write under `~/.runelite`, and a native may not call Java for `user.home`); a complete file is mapped without reading a resource byte, and Java locates the resource only when the file must be built.

## ADR-022 — Config stays Java

`ConfigManager` and `RandomDat` are not ported because each read is a single key lookup where a JNI crossing costs more than the work (ADR-007). `DeviceID`'s hardware probe is ported only because `profiles-store` needs it to derive its encryption key.

## ADR-023 — JNI transfer rules

Every native method follows six transfer rules (Amendment A, informed by Apache Comet, Gluten, DuckDB-Java, RocksDB-Java, and HotSpot `GCLocker`):
1. **Batch**: one crossing per load, user action, HTTP request, game tick, or search; never one per tile, row, item, or frame. Per-frame paths stay Java.
2. **No critical regions**: nothing calls `GetPrimitiveArrayCritical`, `GetStringCritical`, or any `jni` `*_critical` helper. Arrays cross via `Get<Type>ArrayRegion` into Rust memory; results are allocated with `New<Type>Array` and filled by one `Set<Type>ArrayRegion`.
3. **Reuse**: per-tick natives copy into, and work in, thread-local scratch buffers from `rust/host/jni/src/transfer.rs` that retain capacity between calls; the returned Java array is their only per-call allocation.
4. **No callbacks, no foreign threads**: a native's success path calls no Java method and reads no Java field; `rust/host/jni` spawns no thread and attaches none (`JNI_OnLoad` runs on the loading Java thread); the host attaches only `java-main`, so `DestroyJavaVM` never waits on Rust.
5. **Text**: per-tick natives take and return no `String`; text crosses only at load, per user action, and per request.
6. **Errors**: failures the Java caller handles as values return in-band (`null`, or a status element of an `Object[]`); a native throws only where its original throws.

`rust/tools/check-jni-rules.py` enforces the mechanical rules in CI and in the unit procedure, and the unit's reviewer checks the rest.

## ADR-024 — Platform stays Temurin 11 and JNI

The embedded and build JDK stay Temurin `11.0.19+7` (ADR-014) and the bridge stays JNI (ADR-003). Rejected for this port: Temurin 21 or 25, Panama FFM (final in JDK 22), and the Netty `5.0.0.Alpha2` to 4.1 migration a newer JDK would require. Moving the JDK is a separate decision after Phase 8.

## ADR-025 — Phase 8 decisions under the user's delegation (2026-12-15)

The user delegated the open Phase 8 decisions ("you decide whats best"). Decided:

1. **Cut over additively first.** Steps that only add run now: the `cargo test` replay of every unit, then JUnit tests over the recorded cases. Steps that delete — Java originals, the `vitalite.unit.<id>=java` fallbacks, `Main.legacy` and `VITALITE_STARTUP=java` — wait for the user's live tests of Checkpoints 1, 5 and 6, which only the user can run (a Jagex account and a real game session).
2. **The ADR-008 known-diff is not written.** The one difference in the 10,000-movement shadow run can only surface through `findSimilar`, `dtwWarp` and `dtwBlend`, and ADR-007 keeps all three on the Java path. It is proposed again only if one of them is switched back on.
3. **The Phase 7 helpers stay latent.** No direct-call follow-up is attempted.
4. **The replay test is the gate's comparison** (ADR-019). `rust/tools/replay/cases.rs` repeats what `rust-anything diff` (5.3.1) does: the settings of `rust-anything.json`, the driver's canonical-JSON result comparison, its class-and-message error comparison with the bridge's `"Type: message"` mapping, and the relative float tolerance. So `cargo test` and `diff` pass and fail together while the gate runs. The replay does not read `known-failures.txt` or `known-diffs.jsonl`, and it does not cross the typed JNI bridge. Measured on 2026-12-15: 36 crates, 98,620 cases, `diff` 98,620/98,620; nine planted ports fail both with equal mismatch counts, and two ports changed within the rules and the three ports as committed pass both (`rust/HANDOFF.md`, "Phase 8 step 1").
5. **A compute-bound replay tests optimized.** A crate whose replay is compute-bound sets `[profile.dev] opt-level = 3` in its `Cargo.toml` (`sea-planner-rs`: 1,251 s unoptimized, 52 s so); the release profile `diff` builds is untouched. The crate is gated again after that change (`Gate passed.`, 3537/3537).
6. **A seam's timing race is closed in the port, not in the recording.** Where the original harness is nondeterministic, the port is made to give the recorded outcome on every schedule, and the change is gated and reviewed like any other port change. `jagex-auth`'s `loginScenario` cuts `requestsServed` to the connections the sign-in accepted and bounds the scripted browser's connects.
   Amendment (2026-12-15, step 2). The L2 test replays through the Java seam itself, so a seam's own harness gets the same treatment when its race is what the test replays. `JagexAuthSeam`'s scripted browser counts a request as the sign-in serves it — on the first byte of its reply or, for an `empty` request, when the sign-in closes its connection, since a connection left in a listener's backlog is reset when the listener closes — bounds each connect at 50 ms, and is stopped before it is joined, so it ends after at most one attempt and none is still in flight when the scenario returns. The port keeps its cut to the accepted connections and already cancels its browser before it drains; the answers are the same. The recording is unchanged.
   Amendment (2026-12-16, step 2). The same for a race between a seam's scripted server and the client the test replays. Eight of `cache-client`'s scripts end with the scripted server closing before it has read anything, and the client's answer then depended on whether its connect landed first: macOS-arm64 gave three a failed connect where the recording has a clean connect and a closed stream, and passed another that makes the server do the same, in the same run. `CacheClientSeam.runScript` and its mirror in the port now end a script that read nothing with a FIN and then read and drop what the client sends, so that the connect and the request always land on an open socket. Re-recorded, `cases.jsonl` is byte-identical and the gate passes 584/584.

## ADR-026 — Login-screen memory: heap trim, G1, measured flags (2026-12-16)

**Gate.** Private bytes (`PagefileUsage` on Windows) of the client process at the login screen, idle: the median of the samples in the last 20 s of a 60 s window that starts at `Client initialization took`. Working set and peak private bytes are reported beside it. `python rust/tools/smoke.py mem --exe … --jar … [--jvm <opt>]…` takes the measurement (Windows: `GetProcessMemoryInfo`; Linux: `smaps_rollup`; macOS unsupported) and prints `MEMSUMMARY`.

**Measured on Windows (RTX 5060 Ti, Temurin 11.0.19+7):** the launcher-style start (`-safeLaunch`, no flags) held 992 MB. The JVM held 464 MB of that (heap 229, class metadata 89, GC structures 69, code 38, symbols 15, direct buffers 9, stacks 4; native memory tracking); about 200 MB lies outside the JVM (GPU driver, native DLLs, the Rust allocator). HotSpot sizes the initial heap from machine RAM (about 500 MB here) and the commit charge counts it unused: startup leaves about 125 MB live.

**Decided.**
1. **One full collection after startup** (`HeapTrim`, 15 s after `launch` returns, on a daemon thread; `HostedMain.start` and `Main.legacy`). With `MinHeapFreeRatio=20` and `MaxHeapFreeRatio=40` it returns the unused heap: private bytes fell from 905 MB to 666 MB in the matrix. No heap size is set: shipped defaults carry no `-Xmx`, `-Xms`, `-XX:InitialHeapSize`, `-XX:MaxHeapSize` or `-XX:MaxRAMPercentage`, and a user `-J-Xmx…` still follows the defaults and wins.
2. **G1 stays, `-XX:+UseSerialGC` is dropped.** With the trim, Serial held 867 MB to G1's 666 MB: its old generation is not given back.
3. **The defaults are now pushed on every launch path**, `-safeLaunch` included (it was the only path the launcher uses, and it ran with none of them). `build_jvm_options` lost its `direct` parameter. The list: `DisableAttachMechanism`, `blacklistedDlls`, `CompileThreshold=1500`, `UseStringDeduplication`, `MinHeapFreeRatio=20`, `MaxHeapFreeRatio=40`. `JVMLauncher` mirrors it.
4. **Measured and not adopted** (each within run-to-run noise of about ±20 MB, or a loss): `MaxMetaspaceSize` 256/192/128m (878/907/912 MB against 878 without), `ReservedCodeCacheSize` 64/48/32m (879/877/879), `-Xss256k` (−7 MB, with a stack-depth risk for no gain), `CICompilerCount=1` (HotSpot rejects it while tiered compilation is on), `-XX:-TieredCompilation` (init 7.1 s against 3.9 s), ratios 10/30 (623 MB; more frequent collections in game are unmeasured).
5. **Rust.** The JNI scratch pools keep 2 buffers of at most 1 MiB (was 8 of 16 MiB), and `mi_collect(true)` runs once after the startup class buffers are dropped.
6. **Not done:** streaming jar reads (the whole-jar reads total 22.7 MB, against a peak dominated by the initial heap commit); AppCDS (RuneLite and gamepack classes come from VitaLite's own loader).

**Result (final build, no `--jvm` flags, 3 runs):** `steady_private` 702, 694, 704 MB (median 702; 992 MB before, 29% lower), `peak_private` about 1075 MB, `init_ms` 3.6–4.1 s (3.7 s before). Above the 300 MB acceptance floor: the remaining ~700 MB is the JVM's 464 MB (heap 229 after trim), the 200 MB outside it, and the plugin set (`-noPlugins` removes about 130 MB). In-game memory is not measured.

## ADR-027 — Login-screen memory, phase 2: the class blob, measured flags (2026-12-16)

**Gate.** ADR-026's, and beside it the private working set (`PrivateWorkingSetSize`, Task Manager's "Memory" column) as `steady_private_ws`: `smoke.py mem` now reports `private_ws` per sample and `steady_private_ws` after `steady_ws` (`PROCESS_MEMORY_COUNTERS_EX2`, the `_EX` layout where that call is rejected; the private `smaps_rollup` figure on Linux). Figures are compared within one session on one machine: the control's six runs below span 693.8–698.1 MB of commit and 451.6–528.1 MB of private working set.

**Measured (phase-1 build, Windows, RTX 5060 Ti, Temurin 11.0.19+7, control of 6 runs):** `steady_private` median 694.7 MB, `steady_private_ws` 462.3 MB, `init_ms` 3858. Histogram at login idle: `[I` 33.9 MB in 185,780 arrays, `[B` 30.3 MB in 171,786, metaspace 82.7 MB used, heap 135.8 MB used after the trim.

**Decided.**
1. **Classes through a memory-mapped file: built, measured, not adopted.** The premise was that `Main.LIBS` holds every not-yet-defined class as a `byte[]` and owns the heap's 34 MB of `byte[]`. Built as planned: the host writes the patched gamepack and RuneLite classes, minus the signed-jar names, once to `<vita_dir>/class-cache/classes-<pid>.bin` (`VLCB`, version 1, little-endian: magic, version, entry count, gamepack count, then per entry a `u16` name length, the UTF-8 name, a `u64` offset and a `u32` length, then the bytes) and Java maps it `DELETE_ON_CLOSE` and defines classes through `defineClass(String, ByteBuffer, ProtectionDomain)`; `CTX_CLASSLOADER` was created only for `-runInjector`. It worked: one `client` and six `mem` runs reached the login screen with the same single `Loaded signed class:` line as before, the 17.2 MB blob was gone after every exit (a force-killed one included), `cargo test` 23/23, clippy and `check-jni-rules` clean. It saved nothing measurable: `steady_private` median 688.1 MB over six runs (717.0, 679.9, 681.1, 690.1, 699.5, 686.2) against 694.1 MB (three), under the 15 MB rule. The histogram says why: `[B` fell from 30.32 to 28.40 MB and metaspace stayed at 82.7 MB. The class maps hold about 2 MB at login idle, because every class is released as it is defined; the remaining 28 MB of `byte[]` and the 34 MB of `int[]` are elsewhere. The code is kept in a local stash (`class blob experiment`), not committed.
2. **The experiment matrix** (extra options on the phase-1 build, three runs each, medians; CPU is process time over the 60 s window):

   | Variant | Options | `steady_private` | Against control | `steady_private_ws` | `init_ms` | CPU | Verdict |
   |---|---|---|---|---|---|---|---|
   | control | — | 695.2 | — | 458.5 | 3876 | 8.70 s | |
   | `G1T` | `ParallelGCThreads=3`, `ConcGCThreads=1`, `G1ConcRefinementThreads=1` | 663.5 | −31.7 | 506.0 | 3789 | 6.94 s | adopted |
   | `SH` | `+UnlockExperimentalVMOptions`, `+UseShenandoahGC`, `ShenandoahGCHeuristics=compact`, `ShenandoahUncommitDelay=1000` | 551.2 | −144.1 | 411.3 | 3556 | 8.84 s | adopted |
   | `SHG` | `SH` on the `G1T` flags | 538.3 | −156.9 | 406.0 | 4344 | 10.08 s | not adopted |
   | `J2D1` | `sun.java2d.d3d=false` | 630.9 | −64.3 | 500.0 | 3767 | 6.64 s | adopted |
   | `J2D2` | `sun.java2d.noddraw=true`, `sun.java2d.d3d=false` | 632.4 | −62.9 | 469.2 | 3932 | 7.20 s | `J2D1` before it |
   | `MI1` | `MIMALLOC_PURGE_DELAY=0` in the environment | 695.8 | +0.6 | 517.0 | 4132 | 6.89 s | not adopted |
   | `CDS` | `-Xshare:auto`, a base archive dumped by hand | 688.7 | −6.5 | 456.9 | 3940 | 7.11 s | not adopted |

3. **Adopted: three GC threads.** `ParallelGCThreads=3`, `ConcGCThreads=1` and `G1ConcRefinementThreads=1` join `DEFAULT_CHILD_JVM_FLAGS` and `JVMLauncher`: less G1 structure after the trim (heap committed 218 against 230 MB), a start within noise of the control, and a fifth less CPU at idle. Built, three runs: 660.3, 675.5, 667.6 MB.
4. **Adopted: Shenandoah.** `SH` replaces every G1 flag in `DEFAULT_CHILD_JVM_FLAGS` and `JVMLauncher`; `HeapTrim` stays and now starts a concurrent cycle (`ExplicitGCInvokesConcurrent` is set by the `compact` heuristics, with `ShenandoahAlwaysClearSoftRefs` and a guaranteed cycle every 30 s). Worst pause 25–26 ms against the control's 50 ms (`HeapTrim`'s full collection), no full or degenerated pause in any run, CPU 1.6 % above the control, heap committed after the trim 134 MB against 230. Built, three runs: 546.5, 538.0, 540.0 MB. Stacked on the `G1T` flags it held 538.3 MB but started in 4344 ms (+12.1 %, past the +10 % rule) on 15.9 % more CPU — Shenandoah honours `ParallelGCThreads` and `ConcGCThreads` — so the commit carries the `SH` list alone. Every Temurin 11.0.19+7 build carries it: CI run 50156697863 started the client with these flags on Windows, Linux and both macOS runners. In a world it is worth about 150 MB against the G1 flags at the same cycle threshold (ADR-028). Left to the user: hours of play under it.
5. **Adopted: Java2D without its D3D pipeline on Windows.** `J2D1` over `J2D2`: the same saving, the smaller change and the faster start. The Windows default of `HardwareAccelerationMode` becomes `OFF` (`sun.java2d.d3d=false`, `sun.java2d.opengl=false`), which is what `DIRECTDRAW` turns into with D3D off, so that constant is gone. The same scene in world was captured on the G1 jar that was pushed before it and on a build with this change and looked the same (ADR-028); how it holds up in play is the user's check.
6. **Measured and not adopted.** `MI1` moved nothing: mimalloc already returns the startup buffers at the one `mi_collect` after the class transfer. `CDS` worked — the archive is 11.3 MB and 1,140 classes loaded `source: shared objects file` — and is worth 6.5 MB.
7. **Core patches: both histogram triggers met, neither implemented.** `com.sun.jna.*` and `net.runelite.discord.*` classes are present (36 with live instances, 34 KB) and `ItemStats` (14,098) with `ItemPrice` (4,701) is far over 5,000, but those objects are 0.68 MB of heap. `DiscordService`'s library is also the receiver through which VitaLite's `StreamerPresence` receives the application id, the callbacks and every presence, so nulling it in the constructor needs that service redesigned; `ItemManager`'s login hook reloads prices only, so lazy stats would be a new path in a core service. A few MB at most against a ±20 MB noise.
8. **What is left.** The login heap's largest arrays are `int[]` (33.9 MB) and `byte[]` (28.4 MB), and neither is the class maps; a heap dump naming their owners is the next lever on the 135 MB live set. The rest is as ADR-026 left it.

**Result (Windows, three runs each).** Build with the three GC threads (pushed until `0e432056`): `steady_private` 667.6 MB (660.3, 675.5, 667.6), `steady_private_ws` 499.9 MB (inside the control's spread), `init_ms` 3973. With Shenandoah: 540.0 MB (546.5, 538.0, 540.0), private working set 406.5 MB, `init_ms` 3975. With the Java2D change as well: 477.4 MB (477.4, 485.1, 474.0), 377.2 MB, `init_ms` 4402 (the control's six runs span 3839–4731). From 992 MB before phase 1: 668 with the three GC threads, 477 with Shenandoah and the Java2D change. Both commits went up with ADR-028's on the user's decision, because the in-world figure needs Shenandoah. In-game memory is ADR-028.

## ADR-028 — Logged-in memory: the ground overlay's leak and churn, a trim per world entry (2026-12-17)

**Gate.** Logged in automatically (the `yooo` profile, world 301: the account is free-to-play and its saved world 320 refuses it), the character standing idle in the world; samples every minute from one to four minutes after the world loaded, private bytes first and the private working set beside it. `smoke.py mem --after-login` takes one window (it waits for the login marker `Loaded <n> packet definitions`, then `--settle` seconds), `--jcmd CMD` captures diagnostics before the client is stopped, and a session script under `%TEMP%` takes the longer ones. The client stops on "Click here to play" after an automatic login: the harness presses it by posting the mouse message to the `SunAwtCanvas` child window (the top-level window ignores it; a real click is out of the question while another window is in front).

**Measured before (pushed jar on the Shenandoah host, same machine as ADR-026/027):** in world 833, 939, 1020 MB within two minutes with the heap's used figure climbing 418 → 561 MB; idle on the welcome screen for ten minutes 835–965 MB; the owner's own session 1045 MB (912 MB private working set) after seven minutes. A JFR allocation profile (40 s) sampled 245 MB, 57% of it in `com.tonic.services.ground`: `GroundDrape.<init>` 65 MB of `double[]`, `GroundTriangles.<init>` 44 MB of `float[]`, the `GroundCapture` wrappers and their transforms 21 MB. With that churn the heap swung 266 → 764 MB between Shenandoah's 30-second cycles. After a forced collection 802,161 `GroundCapture` objects were alive with one `AffineTransform` and one `Finalizer` each: 110 MB after 13.5 minutes, about 1,000 a second.

**Found.**
1. **A leak in core, not in a plugin.** Every frame the ground overlay wraps the overlay `Graphics2D` for each layer in a `GroundCapture` (a `Graphics2D` subclass), three or more a frame plus a copy per `create()`. `java.awt.Graphics` declares `finalize()`, so each wrapper is finalizable, and nothing disposed them: finalization was the only reclamation path, and the Finalizer thread sat idle while the objects stayed reachable until a reference-processing phase ran. They accumulated for the whole session.
2. **The same pipeline was most of the allocation.** Per-frame `Views`, surfaces, triangle buffers and point arrays were built and dropped ~100 times a second; at idle in world that is garbage the collector only reclaims at its next cycle, and the commit follows the swing.
3. **The startup trim is a matter of timing.** `HeapTrim` ran once, 15 s after launch. With a login that comes later it collects the login screen and nothing ever collects the world load; with an automatic login it happens to land after the load. The same client measured 494 MB or 900 MB in world depending on which happened.

**Decided.**
1. **`GroundCapture` no longer depends on finalization**: an empty `finalize()`, the wrapper disposed where `GroundHooks.finish` releases it, the deferred graphics released on every exit path, and its canvas transform held as six doubles computed inline instead of an `AffineTransform` per wrapper and per shape.
2. **The ground overlay reuses what it rebuilt every frame**: `Views` cached per layer (bounded, weak-keyed), `GroundSurface.of` cached by world view, triangle buffers retained across frames, triangulation and point scratch owned by the long-lived objects. An independent review found no behaviour-changing difference: same vertex order, same clipping, same epsilon tests; it flagged a draw-order flip for translucent shapes of two views in one layer and dead objects pinned by the caches, both fixed before measuring.
3. **One more collection after every world entry.** `HeapTrim` moved to `com.tonic.services` in `base-api` (the root module sees only that module) and gained `worldEntered(BooleanSupplier inWorld)`, called from `GameManager` whenever the game state becomes `LOGGED_IN`: 20 s later, if the client is still in a world, one `System.gc()`. The first entry of an automatic login is left to the startup trim (within 45 s of it); entries close together produce one collection.
4. **`ShenandoahAllocationThreshold=5`** in the Shenandoah flag list (`compact` sets 10). A cycle that starts at 5% allocated starts on a smaller heap and returns more: 15 cycles against 14 in four minutes, the same ~155 ms of total pause, worst pause 16–20 ms, no degenerated or full pause.
5. **The harness stays**: `smoke.py mem --after-login`, `--settle`, `--login-timeout`, `--jcmd`.

**Measured and not done.** Native memory tracking in the embedded host: HotSpot reads `NMT_LEVEL_<pid>` from the process environment at startup and then deletes it; exporting it from the host before `JNI_CreateJavaVM` (through `SetEnvironmentVariable` and through `_putenv`) still left `jcmd VM.native_memory` reporting "not enabled", so the host change was reverted and the non-heap breakdown below comes from a `VirtualQueryEx` walk matched against `Compiler.codecache` bounds and `GC.heap_info`. The five ~16 MB committed groups are metaspace's chunks (80 MB, the committed figure of `GC.heap_info`), the one 59 MB group is the code cache (36 MB used), the 10.9 MB group the compressed class space. The heap's live set after a collection is 156–160 MB and belongs to the gamepack (`int[]` 36 MB, `byte[]` 35 MB, definition tables); nothing in core holds more than a few MB of it.

**Result (in world, three runs each unless noted).** The fixes on the default threshold: 463–589 MB, median 547 MB, private working set 416–536 MB, median 494; heap 175–240 MB used where it was 441–563; allocation 67 MB per 40 s where it was 245; zero `GroundCapture` objects alive after six minutes. With the threshold: 451–522 MB, median 499 MB, private working set 402–473 MB, median 456; heap committed 194–220 MB. The same fixes under the G1 configuration these commits replaced (emulated with the G1 flags and the three GC threads): 689–700 MB, 554–565 MB private working set. Outside the heap about 315 MB is fixed cost: code cache 59 MB committed, metaspace 80, class space 11, thread stacks and small allocations the rest. From 1045 MB in the owner's session to about 500 MB, all of it from ending the leak, the churn and the heap's swing: the live set after a collection is the same 156–160 MB of gamepack data as before the leaks began to accumulate.

**Final build, measured as it ships (threshold in the defaults, `cargo test` 18/18, `help`, `badport`, `check-jni-rules` green):** login screen 365 MB private, 321 MB private working set, heap 124 MB used (one run; ADR-027 measured 540 for the Shenandoah build before the churn fix); in world 480–516 MB, 435–475 MB private working set, heap 179–189 MB used.
