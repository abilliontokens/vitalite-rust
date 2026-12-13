# VitaLite → Rust Port Map

Tracks every unit across Phases 0–7, its status, files, size allowances (`ADR-017`), verification results (L1 gate, L2 façade replay, L3 corpus), and `ADR-007` bench verdict.

| Phase | Unit ID | Crate | Status | Seam / Originals | Size Allowance (ADR-017) | L1 Gate | L2 Replay | L3 Corpus / Shadow | ADR-007 Bench |
|---|---|---|---|---|---|---|---|---|---|
| Pre | `apply-diff` | `rust/apply-diff-rs` | retired (inlined into `patch-applier-rs` per plan contingency; gate `size` counts path-dep generated files) | `src/main/java/com/tonic/patch/BytecodePatcher.java` | none | 112/112 passed (`--messages`) | n/a | 1981/1981 (superseded by 2770/2770 in `patch-applier`) | n/a |
| 0 | `totp` | `rust/totp-rs` | done | `TotpSeam` / `TOTP.java` + `aerogear-otp-java` | `ADR-017` `max = 35.0` (actual `11.4x`, 193 Rust / 17 seam lines) | `Gate passed.` (721/721 exact, `--messages`) | control 721/721, java 721/721, native 721/721 (planted-bug 186/721 caught) | n/a | java 3159.4 ns vs native 2607.2 ns (-17.48%, 1.21x — wired) |
| 1 | `versioning` | `rust/versioning-rs` | gated (reviewed; 5 prod findings fixed) | `VersioningSeam` / `Versioning.java`, `SelfUpdate.java` (HTTP), `RuneliteConfigUtil.java`, `LauncherVersionUtil.java` | `ADR-017` `max = 5.6` (actual `5.7x` / 1442 Rust / 251 seam lines, within `5.6x+50`) | `Gate passed.` (2922/2922 exact, `--messages`, 6 tests; 5 reviewer findings fixed) | host smoke `help` + version gate (Phase 1) | n/a | n/a (called from Rust host) |
| 1 | `options-parser` | `rust/options-parser-rs` | gated (reviewed: NO FINDINGS) | `OptionsParserSeam` / `OptionsParser.java`, `VitaLiteOptions.java` | `ADR-017` `max = 6.3` (actual `4.7x`, 582 Rust / 123 seam lines) | `Gate passed.` (864/864 exact, `--messages`, 11 tests; reviewer: NO FINDINGS) | smoke `help` & `badint` (Phase 1) | n/a | n/a (called from Rust host) |
| 1 | `log-tee` | `rust/log-tee-rs` | gated (host fd tee in Integration) | `LogTeeSeam` / `LogFileManager.java`, `TimestampedOutputStream.java`, `TeeOutputStream.java` | `ADR-017` `max = 43.6` (actual `19.5x`, 331 Rust / 17 seam lines) | `Gate passed.` (1404/1404 exact, `--messages`, 12 tests; reviewer: NO FINDINGS) | host integration test (Phase 1) | n/a | n/a (called from Rust host) |
| 1 | `bootstrap-updater` | `rust/bootstrap-updater-rs` | gated (reviewed: NO FINDINGS) | `RLUpdaterSeam` / `RLUpdater.java`, `bootstrap/beans/*`, `HashUtil.java` | `ADR-017` `max = 5.7` (actual `5.5x`, 1075 Rust / 196 seam lines) | `Gate passed.` (1648/1648 exact, `--messages`, 7 tests; reviewer: NO FINDINGS) | host startup (Phase 1) | Live `bootstrap.json` 31/31 SHA-256 & HashMap download order equal | n/a (called from Rust host) |
| 1 | `artifact-loader` | `rust/artifact-loader-rs` | gated (deep 10-area JDK 11 review; 10 divergences fixed & recorded) | `ArtifactLoaderSeam` / `ArtifactReader.java`, `Main.loadArtifacts` | `ADR-017` `max = 7.5` (actual `7.7x` / 1417 Rust / 183 seam lines, within `7.5x+50`) | `Gate passed.` (695/695 exact, `--messages`; 2-part JDK 11 review fixed & recorded) | host startup (Phase 1) | 25/25 `repository2` jars (6727 classes, 756 gp, 1737 signed) 0 mismatches + tamper & live net verified | n/a (called from Rust host) |
| 1 | `signer-mapper` | `rust/signer-mapper-rs` | gated (reviewed; TypeAnnotation 0x40/0x41 fix verified) | `SignerMapperSeam` / `SignerMapper.java`, `ClassNodeUtil.java` | `ADR-017` `max = 11.9` (actual `12.0x` / 710 Rust / 59 seam lines, within `11.9x+50`) | `Gate passed.` (293/293 exact, `--messages`, 2 tests; reviewer P1 fixed & recorded) | host startup (Phase 1) | 9,525/9,525 real `repository2` classes exact (0 mismatches) | n/a (called from Rust host) |
| 1 | `patch-applier` | `rust/patch-applier-rs` | gated (reviewed: NO FINDINGS) | `PatchApplierSeam` / `PatchApplier.java`, `BytecodePatcher.java` (apply) | `ADR-017` `max = 6.6` (actual `5.9x`, 792 Rust / 134 seam lines; inlined apply_diff per contingency) | `Gate passed.` (2520/2520 exact, `--messages`, 4 tests; reviewer: NO FINDINGS) | host startup (Phase 1) | 2770/2770 real `patches.zip` diffs (756 gp + 2014 rl) SHA-256 identical (Java 683ms vs Rust 272.6ms, 2.5x) | n/a (called from Rust host) |
| 1 | `cache-client` | `rust/cache-client-rs` | done (JNI-wired; pending Checkpoint 1 live JS5 L3) | `CacheClientSeam` / `CacheClient.fetchMasterIndex`, `UpdateCheckHandler`, `JS5Decoder` (JNI-wired) | `ADR-017` `max = 3.7` (actual `1.9x`, 387 Rust / 208 seam lines; below 3.0x) | `Gate passed.` (584/584 exact, `--messages`, 6 tests; reviewer: NO FINDINGS on port + ADR-023 binding) | control 584/584, java 584/584, native 584/584 (planted-bug 378/584 caught) | pending Checkpoint 1 live JS5 L3 | Real fetch: java 1.44 ms/call vs native 0.17 ms/call (-88.2%, 8.47x — wired; 584-case seam aggregate skew +35% solely from 4 Windows loopback refuse SYN-retry + 2 OOM cases) |
| 2 | `shared-map-file` | `rust/shared-map-file-rs` | pending | `SharedMapFileSeam` / `SharedMapFile.java` | — | — | — | — | — |
| 2 | `collision-map` | `rust/collision-map-rs` | pending | `CollisionMapSeam` / `VcolCodec.java`, `GlobalCollisionMap.java`, `SparseBitSet.java` | — | — | — | — | — |
| 2 | `object-map` | `rust/object-map-rs` | pending | `ObjectMapSeam` / `ObjectMap.java` | — | — | — | — | — |
| 2 | `pathfinder` | `rust/pathfinder-rs` | pending | `PathfinderSeam` / `Pathfinder.java`, `BFSCache`, `HybridIntQueue`, `TileBitSet`, `SearchWorkspace(s)`, `BoundedReach` | — | — | — | — | — |
| 2 | `scene-reach` | `rust/scene-reach-rs` | gated + wired (reviewed; 3 heap-threshold residuals) | `SceneReachSeam` / `SceneFlood.flood`, `WalkDistances.search`, `StrategicPathing.pathToGoalSet`, `LocalCollisionMap` | `ADR-017` `max = 56.6` (actual `20.6x`, 1277 Rust / 61 seam lines) | `Gate passed.` (9389/9389 exact, `--messages`, 12 tests / 51 assertions) | control/java/native 9389/9389; planted bug caught (9320/9389) | shadow 30,000/30,000 104x104 scenes equal | flood 1.86x, walkDistances 1.43x, strategicPath 17.38x faster (all wired) |
| 3 | `sea-map` | `rust/sea-map-rs` | pending | `SeaMapSeam` / `SeaMap.java`, `SeaCodec.java`, `Sailing.sea()` | — | — | — | — | — |
| 3 | `sea-graph` | `rust/sea-graph-rs` | pending | `SeaGraphSeam` / `SeaGraph.java` (GWEB v2) | — | — | — | — | — |
| 3 | `rapids` | `rust/rapids-rs` | pending | `RapidsSeam` / `SeaRapids.java`, `Rapids.java`, `RapidsBoost.java` | — | — | — | — | — |
| 3 | `sea-planner` | `rust/sea-planner-rs` | pending | `SeaPlannerSeam` / `SeaPlanner.java`, `BoatHull.java`, `Obstacles.java` | — | — | — | — | — |
| 4 | `packet-map` | `rust/packet-map-rs` | pending | `PacketMapSeam` / `PacketMapReader.java` | — | — | — | — | — |
| 4 | `mouse-packet` | `rust/mouse-packet-rs` | pending | `MousePacketSeam` / `MousePacketEncoder.java`, `MousePacketDecoder.java` | — | — | — | — | — |
| 4 | `trajectory` | `rust/trajectory-rs` | pending | `TrajectorySeam` / `TrajectoryService` core + `trajectories.vt2` | — | — | — | — | — |
| 5 | `jagex-auth` | `rust/jagex-auth-rs` | pending | `JagexAuthSeam` / `JagexAuth` HTTP client | — | — | — | — | — |
| 5 | `profiles-store` | `rust/profiles-store-rs` | pending | `ProfilesSeam` / `ProfilesSession` store | — | — | — | — | — |
| 5 | `device-id` | `rust/device-id-rs` | pending | `DeviceIdSeam` / `DeviceID.java` | — | — | — | — | — |
| 5 | `hub` | `rust/hub-rs` | pending | `HubSeam` / `HubService`, `HubLoader`, `HubIcons` | — | — | — | — | — |
| 6 | `stack-analyzer` | `rust/stack-analyzer-rs` | pending | `StackAnalyzerSeam` / profiler stack analysis | — | — | — | — | — |
| 6 | `heap-diff` | `rust/heap-diff-rs` | pending | `HeapSeam` / profiler heap parser & diff | — | — | — | — | — |
| 6 | `gc-pause-stats` | `rust/gc-pause-stats-rs` | pending | `GcStatsSeam` / profiler GC pause stats | — | — | — | — | — |
| 6 | `profiler-json` | `rust/profiler-json-rs` | pending | `ProfilerJsonSeam` / profiler JSON renderers | — | — | — | — | — |
| 6 | `frame-stats` | `rust/frame-stats-rs` | planned | `FrameStatsSeam` / `FrameProfiler` frame-time kernel (`FrameStats`) | — | — | — | — | — |
| 6 | `dcmd-parsers` | `rust/dcmd-parsers-rs` | planned | `DcmdParsersSeam` / `CodeList.parse`, `CodeCache.parse`, `VmFlags.parse` | — | — | — | — | — |
| 7 | `bytecode` (spike) | `rust/bytecode/` | pending | `Distance` int overloads (`rustc_codegen_jvm` spike) | — | — | — | — | — |

## Active Claims

- Phase 1 integration complete; running Checkpoint 1 verification (all-platform CI + local Windows smokes).
