# VitaLite → Rust Port Map

Tracks every unit across Phases 0–7, its status, files, size allowances (`ADR-017`), verification results (L1 gate, L2 façade replay, L3 corpus), and `ADR-007` bench verdict.

| Phase | Unit ID | Crate | Status | Seam / Originals | Size Allowance (ADR-017) | L1 Gate | L2 Replay | L3 Corpus / Shadow | ADR-007 Bench |
|---|---|---|---|---|---|---|---|---|---|
| Pre | `apply-diff` | `rust/apply-diff-rs` | gated (library for `patch-applier`; not JNI-wired) | `src/main/java/com/tonic/patch/BytecodePatcher.java` | none | 112/112 passed (`--messages`) | n/a | 1981/1981 real patches byte-identical | n/a (used directly in Rust by `patch-applier`) |
| 0 | `totp` | `rust/totp-rs` | done | `TotpSeam` / `TOTP.java` + `aerogear-otp-java` | `ADR-017` `max = 35.0` (actual `11.4x`, 193 Rust / 17 seam lines) | `Gate passed.` (721/721 exact, `--messages`) | control 721/721, java 721/721, native 721/721 (planted-bug 186/721 caught) | n/a | java 3159.4 ns vs native 2607.2 ns (-17.48%, 1.21x — wired) |
| 1 | `versioning` | `rust/versioning-rs` | pending | `VersioningSeam` / `Versioning.java`, `SelfUpdate.java` (HTTP), `RuneliteConfigUtil.java`, `LauncherVersionUtil.java` | — | — | — | — | — |
| 1 | `options-parser` | `rust/options-parser-rs` | pending | `OptionsParserSeam` / `OptionsParser.java` | — | — | — | — | — |
| 1 | `log-tee` | `rust/log-tee-rs` | pending | `LogTeeSeam` / `LogFileManager.java` | — | — | — | — | — |
| 1 | `bootstrap-updater` | `rust/bootstrap-updater-rs` | pending | `RLUpdaterSeam` / `RLUpdater.java`, `bootstrap/beans/*`, `HashUtil.java` | — | — | — | — | — |
| 1 | `artifact-loader` | `rust/artifact-loader-rs` | pending | `ArtifactLoaderSeam` / `ArtifactReader.java`, `Main.loadArtifacts` | — | — | — | — | — |
| 1 | `signer-mapper` | `rust/signer-mapper-rs` | pending | `SignerMapperSeam` / `SignerMapper.java` | — | — | — | — | — |
| 1 | `patch-applier` | `rust/patch-applier-rs` | pending | `PatchApplierSeam` / `PatchApplier.java`, `BytecodePatcher.java` (apply) | — | — | — | — | — |
| 1 | `cache-client` | `rust/cache-client-rs` | planned | `CacheClientSeam` / `CacheClient.fetchMasterIndex`, `UpdateCheckHandler`, `JS5Decoder` (JNI-wired) | — | — | — | — | — |
| 2 | `shared-map-file` | `rust/shared-map-file-rs` | pending | `SharedMapFileSeam` / `SharedMapFile.java` | — | — | — | — | — |
| 2 | `collision-map` | `rust/collision-map-rs` | pending | `CollisionMapSeam` / `VcolCodec.java`, `GlobalCollisionMap.java`, `SparseBitSet.java` | — | — | — | — | — |
| 2 | `object-map` | `rust/object-map-rs` | pending | `ObjectMapSeam` / `ObjectMap.java` | — | — | — | — | — |
| 2 | `pathfinder` | `rust/pathfinder-rs` | pending | `PathfinderSeam` / `Pathfinder.java`, `BFSCache`, `HybridIntQueue`, `TileBitSet`, `SearchWorkspace(s)`, `BoundedReach` | — | — | — | — | — |
| 2 | `scene-reach` | `rust/scene-reach-rs` | planned | `SceneReachSeam` / `SceneFlood.flood`, `WalkDistances.search`, `StrategicPathing.pathToGoalSet`, `LocalCollisionMap` | — | — | — | — | — |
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

- Phase 1 — Startup in Rust (in progress).
