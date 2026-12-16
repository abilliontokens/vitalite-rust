# Port map: VitaLite

36 of 95 units have a Rust port; no original changed since it was recorded.

| Stage | Done | Progress |
| --- | ---: | --- |
| Ported | 36 of 95 units | `████████░░░░░░░░░░░░` 38% |
| Recorded | 36 of 36 ports | `████████████████████` 100% |
| Matching the original | 36 of 36 ports | `████████████████████` 100% |
| Gate passed | 36 of 36 ports | `████████████████████` 100% |

**Next:** `api/src/main/java/com/tonic/seams/CollisionMapSeam.java` (gate passed): measure the speedup with `rust-anything report rust/collision-map-rs`. 35 more ports have a next step in the table below.

## Ports

| Unit | Crate | Status | Cases | Last diff | Last gate | Next step |
| --- | --- | --- | ---: | ---: | --- | --- |
| [`api/src/main/java/com/tonic/seams/CollisionMapSeam.java`](../api/src/main/java/com/tonic/seams/CollisionMapSeam.java) | [`rust/collision-map-rs`](../rust/collision-map-rs) | gate passed | 622 | 622/622 | passed | measure the speedup with `rust-anything report rust/collision-map-rs` |
| [`api/src/main/java/com/tonic/seams/CompassSeam.java`](../api/src/main/java/com/tonic/seams/CompassSeam.java) | [`rust/compass-rs`](../rust/compass-rs) | gate passed | 2181 | 2181/2181 | passed | measure the speedup with `rust-anything report rust/compass-rs` |
| [`api/src/main/java/com/tonic/seams/DistanceSeam.java`](../api/src/main/java/com/tonic/seams/DistanceSeam.java) | [`rust/distance-rs`](../rust/distance-rs) | gate passed | 5341 | 5341/5341 | passed | measure the speedup with `rust-anything report rust/distance-rs` |
| [`api/src/main/java/com/tonic/seams/HubSeam.java`](../api/src/main/java/com/tonic/seams/HubSeam.java) | [`rust/hub-rs`](../rust/hub-rs) | gate passed | 2680 | 2680/2680 | passed | measure the speedup with `rust-anything report rust/hub-rs` |
| [`api/src/main/java/com/tonic/seams/ObjectMapSeam.java`](../api/src/main/java/com/tonic/seams/ObjectMapSeam.java) | [`rust/object-map-rs`](../rust/object-map-rs) | gate passed | 1142 | 1142/1142 | passed | measure the speedup with `rust-anything report rust/object-map-rs` |
| [`api/src/main/java/com/tonic/seams/PathfinderSeam.java`](../api/src/main/java/com/tonic/seams/PathfinderSeam.java) | [`rust/pathfinder-rs`](../rust/pathfinder-rs) | gate passed | 2663 | 2663/2663 | passed | measure the speedup with `rust-anything report rust/pathfinder-rs` |
| [`api/src/main/java/com/tonic/seams/RapidsSeam.java`](../api/src/main/java/com/tonic/seams/RapidsSeam.java) | [`rust/rapids-rs`](../rust/rapids-rs) | gate passed | 10164 | 10164/10164 | passed | measure the speedup with `rust-anything report rust/rapids-rs` |
| [`api/src/main/java/com/tonic/seams/SceneReachSeam.java`](../api/src/main/java/com/tonic/seams/SceneReachSeam.java) | [`rust/scene-reach-rs`](../rust/scene-reach-rs) | gate passed | 9389 | 9389/9389 | passed | measure the speedup with `rust-anything report rust/scene-reach-rs` |
| [`api/src/main/java/com/tonic/seams/SeaGraphSeam.java`](../api/src/main/java/com/tonic/seams/SeaGraphSeam.java) | [`rust/sea-graph-rs`](../rust/sea-graph-rs) | gate passed | 17367 | 17367/17367 | passed | measure the speedup with `rust-anything report rust/sea-graph-rs` |
| [`api/src/main/java/com/tonic/seams/SeaMapSeam.java`](../api/src/main/java/com/tonic/seams/SeaMapSeam.java) | [`rust/sea-map-rs`](../rust/sea-map-rs) | gate passed | 2488 | 2488/2488 | passed | measure the speedup with `rust-anything report rust/sea-map-rs` |
| [`api/src/main/java/com/tonic/seams/SeaPlannerSeam.java`](../api/src/main/java/com/tonic/seams/SeaPlannerSeam.java) | [`rust/sea-planner-rs`](../rust/sea-planner-rs) | gate passed | 3537 | 3537/3537 | passed | measure the speedup with `rust-anything report rust/sea-planner-rs` |
| [`api/src/main/java/com/tonic/seams/SharedMapFileSeam.java`](../api/src/main/java/com/tonic/seams/SharedMapFileSeam.java) | [`rust/shared-map-file-rs`](../rust/shared-map-file-rs) | gate passed | 1996 | 1996/1996 | passed | measure the speedup with `rust-anything report rust/shared-map-file-rs` |
| [`api/src/main/java/com/tonic/seams/VarIntSeam.java`](../api/src/main/java/com/tonic/seams/VarIntSeam.java) | [`rust/varint-rs`](../rust/varint-rs) | gate passed | 1395 | 1395/1395 | passed | measure the speedup with `rust-anything report rust/varint-rs` |
| [`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java`](../api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java) | [`rust/world-point-util-rs`](../rust/world-point-util-rs) | gate passed | 4263 | 4263/4263 | passed | measure the speedup with `rust-anything report rust/world-point-util-rs` |
| [`base-api/src/main/java/com/tonic/seams/CacheClientSeam.java`](../base-api/src/main/java/com/tonic/seams/CacheClientSeam.java) | [`rust/cache-client-rs`](../rust/cache-client-rs) | gate passed | 584 | 584/584 | passed | measure the speedup with `rust-anything report rust/cache-client-rs` |
| [`base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java`](../base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java) | [`rust/dcmd-parsers-rs`](../rust/dcmd-parsers-rs) | gate passed | 75 | 75/75 | passed | measure the speedup with `rust-anything report rust/dcmd-parsers-rs` |
| [`base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java`](../base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java) | [`rust/device-id-rs`](../rust/device-id-rs) | gate passed | 1192 | 1192/1192 | passed | measure the speedup with `rust-anything report rust/device-id-rs` |
| [`base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java`](../base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java) | [`rust/frame-stats-rs`](../rust/frame-stats-rs) | gate passed | 365 | 365/365 | passed | measure the speedup with `rust-anything report rust/frame-stats-rs` |
| [`base-api/src/main/java/com/tonic/seams/GcStatsSeam.java`](../base-api/src/main/java/com/tonic/seams/GcStatsSeam.java) | [`rust/gc-pause-stats-rs`](../rust/gc-pause-stats-rs) | gate passed | 419 | 419/419 | passed | measure the speedup with `rust-anything report rust/gc-pause-stats-rs` |
| [`base-api/src/main/java/com/tonic/seams/HeapSeam.java`](../base-api/src/main/java/com/tonic/seams/HeapSeam.java) | [`rust/heap-diff-rs`](../rust/heap-diff-rs) | gate passed | 101 | 101/101 | passed | measure the speedup with `rust-anything report rust/heap-diff-rs` |
| [`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java`](../base-api/src/main/java/com/tonic/seams/LogTeeSeam.java) | [`rust/log-tee-rs`](../rust/log-tee-rs) | gate passed | 1404 | 1404/1404 | passed | measure the speedup with `rust-anything report rust/log-tee-rs` |
| [`base-api/src/main/java/com/tonic/seams/MousePacketSeam.java`](../base-api/src/main/java/com/tonic/seams/MousePacketSeam.java) | [`rust/mouse-packet-rs`](../rust/mouse-packet-rs) | gate passed | 3531 | 3531/3531 | passed | measure the speedup with `rust-anything report rust/mouse-packet-rs` |
| [`base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java`](../base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java) | [`rust/options-parser-rs`](../rust/options-parser-rs) | gate passed | 864 | 864/864 | passed | measure the speedup with `rust-anything report rust/options-parser-rs` |
| [`base-api/src/main/java/com/tonic/seams/PacketMapSeam.java`](../base-api/src/main/java/com/tonic/seams/PacketMapSeam.java) | [`rust/packet-map-rs`](../rust/packet-map-rs) | gate passed | 9784 | 9784/9784 | passed | measure the speedup with `rust-anything report rust/packet-map-rs` |
| [`base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java`](../base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java) | [`rust/profiler-json-rs`](../rust/profiler-json-rs) | gate passed | 46 | 46/46 | passed | measure the speedup with `rust-anything report rust/profiler-json-rs` |
| [`base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java`](../base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java) | [`rust/stack-analyzer-rs`](../rust/stack-analyzer-rs) | gate passed | 41 | 41/41 | passed | measure the speedup with `rust-anything report rust/stack-analyzer-rs` |
| [`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java`](../base-api/src/main/java/com/tonic/seams/TextUtilSeam.java) | [`rust/text-util-rs`](../rust/text-util-rs) | gate passed | 1410 | 1410/1410 | passed | measure the speedup with `rust-anything report rust/text-util-rs` |
| [`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java`](../base-api/src/main/java/com/tonic/seams/TrajectorySeam.java) | [`rust/trajectory-rs`](../rust/trajectory-rs) | gate passed | 2834 | 2834/2834 | passed | measure the speedup with `rust-anything report rust/trajectory-rs` |
| [`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java`](../plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java) | [`rust/jagex-auth-rs`](../rust/jagex-auth-rs) | gate passed | 1775 | 1775/1775 | passed | measure the speedup with `rust-anything report rust/jagex-auth-rs` |
| [`plugins/src/main/java/com/tonic/seams/ProfilesSeam.java`](../plugins/src/main/java/com/tonic/seams/ProfilesSeam.java) | [`rust/profiles-store-rs`](../rust/profiles-store-rs) | gate passed | 168 | 168/168 | passed | measure the speedup with `rust-anything report rust/profiles-store-rs` |
| [`plugins/src/main/java/com/tonic/seams/TotpSeam.java`](../plugins/src/main/java/com/tonic/seams/TotpSeam.java) | [`rust/totp-rs`](../rust/totp-rs) | gate passed | 721 | 721/721 | passed | measure the speedup with `rust-anything report rust/totp-rs` |
| [`src/main/java/com/tonic/seams/ArtifactLoaderSeam.java`](../src/main/java/com/tonic/seams/ArtifactLoaderSeam.java) | [`rust/artifact-loader-rs`](../rust/artifact-loader-rs) | gate passed | 695 | 695/695 | passed | measure the speedup with `rust-anything report rust/artifact-loader-rs` |
| [`src/main/java/com/tonic/seams/PatchApplierSeam.java`](../src/main/java/com/tonic/seams/PatchApplierSeam.java) | [`rust/patch-applier-rs`](../rust/patch-applier-rs) | gate passed | 2520 | 2520/2520 | passed | measure the speedup with `rust-anything report rust/patch-applier-rs` |
| [`src/main/java/com/tonic/seams/RLUpdaterSeam.java`](../src/main/java/com/tonic/seams/RLUpdaterSeam.java) | [`rust/bootstrap-updater-rs`](../rust/bootstrap-updater-rs) | gate passed | 1648 | 1648/1648 | passed | measure the speedup with `rust-anything report rust/bootstrap-updater-rs` |
| [`src/main/java/com/tonic/seams/SignerMapperSeam.java`](../src/main/java/com/tonic/seams/SignerMapperSeam.java) | [`rust/signer-mapper-rs`](../rust/signer-mapper-rs) | gate passed | 293 | 293/293 | passed | measure the speedup with `rust-anything report rust/signer-mapper-rs` |
| [`src/main/java/com/tonic/seams/VersioningSeam.java`](../src/main/java/com/tonic/seams/VersioningSeam.java) | [`rust/versioning-rs`](../rust/versioning-rs) | gate passed | 2922 | 2922/2922 | passed | measure the speedup with `rust-anything report rust/versioning-rs` |

## Not ported yet

In the order `analyze` suggests.

| Unit | Status | Lines | Exports | Readiness |
| --- | --- | ---: | ---: | ---: |
| [`plugins/src/main/java/com/tonic/plugins/profiles/data/`](../plugins/src/main/java/com/tonic/plugins/profiles/data/) | ready | 122 | 3 | 88 |
| [`rust/tools/corpus/device-id/`](../rust/tools/corpus/device-id/) | ready | 36 | 1 | 100 |
| [`base-api/src/main/java/com/tonic/nativebridge/`](../base-api/src/main/java/com/tonic/nativebridge/) | ready | 309 | 121 | 72 |
| [`base-api/src/main/java/com/tonic/logging/`](../base-api/src/main/java/com/tonic/logging/) | ready | 230 | 7 | 59 |
| [`rust/tools/corpus/collision-map/`](../rust/tools/corpus/collision-map/) | ready | 369 | 1 | 51 |
| [`rust/tools/corpus/artifact-loader/`](../rust/tools/corpus/artifact-loader/) | caution | 86 | 1 | 91 |
| [`src/main/java/com/tonic/bootstrap/beans/`](../src/main/java/com/tonic/bootstrap/beans/) | ready | 74 | 0 | 100 |
| [`src/main/java/com/tonic/util/dto/`](../src/main/java/com/tonic/util/dto/) | ready | 77 | 0 | 99 |
| [`base-api/src/main/java/com/tonic/data/`](../base-api/src/main/java/com/tonic/data/) | ready | 120 | 0 | 90 |
| [`src/main/java/com/tonic/runelite/jvm/`](../src/main/java/com/tonic/runelite/jvm/) | caution | 138 | 2 | 94 |
| [`api/src/main/java/com/tonic/services/gpu/`](../api/src/main/java/com/tonic/services/gpu/) | caution | 68 | 3 | 87 |
| [`rust/tools/bytecode-diff/`](../rust/tools/bytecode-diff/) | caution | 438 | 1 | 56 |
| [`base-api/src/main/java/com/tonic/api/`](../base-api/src/main/java/com/tonic/api/) | ready | 176 | 0 | 92 |
| [`rust/tools/corpus/patch-applier/`](../rust/tools/corpus/patch-applier/) | caution | 144 | 1 | 66 |
| [`rust/tools/corpus/trajectory/`](../rust/tools/corpus/trajectory/) | caution | 331 | 1 | 69 |
| [`src/main/java/com/tonic/injector/annotations/`](../src/main/java/com/tonic/injector/annotations/) | ready | 225 | 0 | 94 |
| [`api/src/main/java/com/tonic/services/breakhandler/settings/`](../api/src/main/java/com/tonic/services/breakhandler/settings/) | ready | 48 | 0 | 100 |
| [`rust/tools/corpus/signer-mapper/`](../rust/tools/corpus/signer-mapper/) | caution | 206 | 1 | 61 |
| [`rust/tools/inputs/`](../rust/tools/inputs/) | caution | 78 | 1 | 77 |
| [`api/src/main/java/com/tonic/api/loadouts/item/restock/`](../api/src/main/java/com/tonic/api/loadouts/item/restock/) | ready | 36 | 0 | 100 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/util/`](../plugins/src/main/java/com/tonic/plugins/profiles/util/) | caution | 50 | 1 | 94 |
| [`base-api/src/main/java/com/tonic/services/hotswapper/`](../base-api/src/main/java/com/tonic/services/hotswapper/) | ready | 155 | 0 | 73 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/annotations/`](../base-api/src/main/java/com/tonic/util/optionsparser/annotations/) | ready | 11 | 0 | 100 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/`](../plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/) | ready | 13 | 0 | 100 |
| [`base-api/src/main/java/com/tonic/services/ClickPacket/`](../base-api/src/main/java/com/tonic/services/ClickPacket/) | ready | 39 | 0 | 92 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/`](../plugins/src/main/java/com/tonic/plugins/profiles/) | ready | 44 | 0 | 91 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/`](../base-api/src/main/java/com/tonic/util/optionsparser/) | caution | 145 | 1 | 67 |
| [`base-api/src/main/java/com/tonic/services/profiler/gc/`](../base-api/src/main/java/com/tonic/services/profiler/gc/) | caution | 245 | 2 | 62 |
| [`plugins/src/main/java/com/tonic/plugins/authgen/`](../plugins/src/main/java/com/tonic/plugins/authgen/) | caution | 120 | 2 | 78 |
| [`base-api/src/main/java/com/tonic/services/proxy/`](../base-api/src/main/java/com/tonic/services/proxy/) | caution | 158 | 8 | 72 |
| [`api/src/main/java/com/tonic/services/breakhandler/`](../api/src/main/java/com/tonic/services/breakhandler/) | ready | 288 | 0 | 65 |
| [`rust/tools/`](../rust/tools/) | caution | 330 | 2 | 40 |
| [`api/src/main/java/com/tonic/data/runecrafting/`](../api/src/main/java/com/tonic/data/runecrafting/) | caution | 371 | 10 | 62 |
| [`rust/tools/corpus/object-map/`](../rust/tools/corpus/object-map/) | caution | 288 | 1 | 49 |
| [`api/src/main/java/com/tonic/services/mouse/`](../api/src/main/java/com/tonic/services/mouse/) | caution | 184 | 4 | 53 |
| [`base-api/src/main/java/com/tonic/services/ipc/`](../base-api/src/main/java/com/tonic/services/ipc/) | ready | 432 | 0 | 55 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/session/`](../plugins/src/main/java/com/tonic/plugins/profiles/session/) | caution | 599 | 1 | 48 |
| [`api/src/main/java/com/tonic/api/game/reach/`](../api/src/main/java/com/tonic/api/game/reach/) | caution | 561 | 10 | 49 |
| [`src/main/java/com/tonic/injector/util/expreditor/`](../src/main/java/com/tonic/injector/util/expreditor/) | ready | 653 | 0 | 58 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/jagex/`](../plugins/src/main/java/com/tonic/plugins/profiles/jagex/) | caution | 502 | 6 | 40 |
| [`api/src/main/java/com/tonic/services/hotswapper/`](../api/src/main/java/com/tonic/services/hotswapper/) | caution | 364 | 9 | 31 |
| [`base-api/src/main/java/com/tonic/services/profiler/visualization/`](../base-api/src/main/java/com/tonic/services/profiler/visualization/) | caution | 411 | 0 | 34 |
| [`src/main/java/com/tonic/rlmixins/`](../src/main/java/com/tonic/rlmixins/) | caution | 1381 | 51 | 38 |
| [`base-api/src/main/java/com/tonic/services/profiler/frames/`](../base-api/src/main/java/com/tonic/services/profiler/frames/) | caution | 586 | 14 | 4 |
| [`api/src/main/java/com/tonic/util/handler/script/`](../api/src/main/java/com/tonic/util/handler/script/) | caution | 837 | 9 | 19 |
| [`plugins/src/main/java/com/tonic/plugins/breakhandler/`](../plugins/src/main/java/com/tonic/plugins/breakhandler/) | caution | 1008 | 0 | 21 |
| [`rust/tools/facade-replay/`](../rust/tools/facade-replay/) | caution | 1188 | 5 | 0 |
| [`api/src/main/java/com/tonic/services/hub/`](../api/src/main/java/com/tonic/services/hub/) | caution | 1260 | 17 | 0 |
| [`api/src/main/java/com/tonic/ui/`](../api/src/main/java/com/tonic/ui/) | caution | 669 | 16 | 9 |
| [`api/src/main/java/com/tonic/data/settings/`](../api/src/main/java/com/tonic/data/settings/) | caution | 1486 | 1 | 12 |
| [`plugins/src/main/java/com/tonic/plugins/codeeval/`](../plugins/src/main/java/com/tonic/plugins/codeeval/) | caution | 1877 | 2 | 0 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/panel/`](../plugins/src/main/java/com/tonic/plugins/profiles/panel/) | caution | 1004 | 1 | 9 |
| [`src/main/java/com/tonic/`](../src/main/java/com/tonic/) | caution | 8503 | 197 | 0 |
| [`api/src/main/java/com/tonic/api/entities/`](../api/src/main/java/com/tonic/api/entities/) | caution | 49635 | 933 | 0 |
| [`api/src/main/java/com/tonic/services/ground/`](../api/src/main/java/com/tonic/services/ground/) | caution | 10566 | 57 | 0 |
| [`api/src/main/java/com/tonic/ui/sdn/`](../api/src/main/java/com/tonic/ui/sdn/) | caution | 1182 | 2 | 0 |
| [`api/src/main/java/com/tonic/services/worldselect/`](../api/src/main/java/com/tonic/services/worldselect/) | caution | 2152 | 5 | 0 |
| [`base-api/src/main/java/com/tonic/`](../base-api/src/main/java/com/tonic/) | caution | 18288 | 311 | 0 |
| [`src/main/java/com/tonic/mixins/`](../src/main/java/com/tonic/mixins/) | caution | 2266 | 36 | 0 |

## Port details

### `api/src/main/java/com/tonic/seams/CollisionMapSeam.java` in `rust/collision-map-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/collision-map-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/CollisionMapSeam.java`](../api/src/main/java/com/tonic/seams/CollisionMapSeam.java)
- **Crate:** [`rust/collision-map-rs`](../rust/collision-map-rs), Java (`ffi`): [`src/port.rs`](../rust/collision-map-rs/src/port.rs), [`cases.jsonl`](../rust/collision-map-rs/cases.jsonl), [`rust-anything.json`](../rust/collision-map-rs/rust-anything.json)
- **Recording:** 622 cases, 4.8 MB
- **Original:** unchanged
- **Last diff:** 622/622 cases match, 2026-12-15
- **Last gate:** passed, 622/622 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `probeFile`, `probeBytes`, `nearest`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/CompassSeam.java` in `rust/compass-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/compass-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/CompassSeam.java`](../api/src/main/java/com/tonic/seams/CompassSeam.java)
- **Crate:** [`rust/compass-rs`](../rust/compass-rs), Java (`ffi`): [`src/port.rs`](../rust/compass-rs/src/port.rs), [`cases.jsonl`](../rust/compass-rs/cases.jsonl), [`rust-anything.json`](../rust/compass-rs/rust-anything.json)
- **Recording:** 2181 cases, 282.8 KB
- **Original:** unchanged
- **Last diff:** 2181/2181 cases match, 2026-12-15
- **Last gate:** passed, 2181/2181 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `of`, `bearingOf`, `shortestArc`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/DistanceSeam.java` in `rust/distance-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/distance-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/DistanceSeam.java`](../api/src/main/java/com/tonic/seams/DistanceSeam.java)
- **Crate:** [`rust/distance-rs`](../rust/distance-rs), Java (`ffi`): [`src/port.rs`](../rust/distance-rs/src/port.rs), [`cases.jsonl`](../rust/distance-rs/cases.jsonl), [`rust-anything.json`](../rust/distance-rs/rust-anything.json)
- **Recording:** 5341 cases, 780.0 KB
- **Original:** unchanged
- **Last diff:** 5341/5341 cases match, 2026-12-15
- **Last gate:** passed, 5341/5341 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `euclidean`, `manhattan`, `chebyshev`, `diagonal`, `euclideanSquared`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/HubSeam.java` in `rust/hub-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/hub-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/HubSeam.java`](../api/src/main/java/com/tonic/seams/HubSeam.java)
- **Crate:** [`rust/hub-rs`](../rust/hub-rs), Java (`ffi`): [`src/port.rs`](../rust/hub-rs/src/port.rs), [`cases.jsonl`](../rust/hub-rs/cases.jsonl), [`rust-anything.json`](../rust/hub-rs/rust-anything.json)
- **Recording:** 2680 cases, 1002.7 KB
- **Original:** unchanged
- **Last diff:** 2680/2680 cases match, 2026-12-15
- **Last gate:** passed, 2680/2680 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `manifestScenario`, `stateScenario`, `downloadScenario`, `verifyScenario`, `versionsScenario`, `repoScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/ObjectMapSeam.java` in `rust/object-map-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/object-map-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/ObjectMapSeam.java`](../api/src/main/java/com/tonic/seams/ObjectMapSeam.java)
- **Crate:** [`rust/object-map-rs`](../rust/object-map-rs), Java (`ffi`): [`src/port.rs`](../rust/object-map-rs/src/port.rs), [`cases.jsonl`](../rust/object-map-rs/cases.jsonl), [`rust-anything.json`](../rust/object-map-rs/rust-anything.json)
- **Recording:** 1142 cases, 7.5 MB
- **Original:** unchanged
- **Last diff:** 1142/1142 cases match, 2026-12-15
- **Last gate:** passed, 1142/1142 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `probeFile`, `probeBytes`, `openPayload`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/PathfinderSeam.java` in `rust/pathfinder-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/pathfinder-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/PathfinderSeam.java`](../api/src/main/java/com/tonic/seams/PathfinderSeam.java)
- **Crate:** [`rust/pathfinder-rs`](../rust/pathfinder-rs), Java (`ffi`): [`src/port.rs`](../rust/pathfinder-rs/src/port.rs), [`cases.jsonl`](../rust/pathfinder-rs/cases.jsonl), [`rust-anything.json`](../rust/pathfinder-rs/rust-anything.json)
- **Recording:** 2663 cases, 7.9 MB
- **Original:** unchanged
- **Last diff:** 2663/2663 cases match, 2026-12-15
- **Last gate:** passed, 2663/2663 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `find`, `boundedReach`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/RapidsSeam.java` in `rust/rapids-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/rapids-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/RapidsSeam.java`](../api/src/main/java/com/tonic/seams/RapidsSeam.java)
- **Crate:** [`rust/rapids-rs`](../rust/rapids-rs), Java (`ffi`): [`src/port.rs`](../rust/rapids-rs/src/port.rs), [`cases.jsonl`](../rust/rapids-rs/cases.jsonl), [`rust-anything.json`](../rust/rapids-rs/rust-anything.json)
- **Recording:** 10164 cases, 7.6 MB
- **Original:** unchanged
- **Last diff:** 10164/10164 cases match, 2026-12-15
- **Last gate:** passed, 10164/10164 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `parseTsv`, `parseTsvUtf8`, `lookup`, `entered`, `enteredPacked`, `boostNext`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/SceneReachSeam.java` in `rust/scene-reach-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/scene-reach-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/SceneReachSeam.java`](../api/src/main/java/com/tonic/seams/SceneReachSeam.java)
- **Crate:** [`rust/scene-reach-rs`](../rust/scene-reach-rs), Java (`ffi`): [`src/port.rs`](../rust/scene-reach-rs/src/port.rs), [`cases.jsonl`](../rust/scene-reach-rs/cases.jsonl), [`rust-anything.json`](../rust/scene-reach-rs/rust-anything.json)
- **Recording:** 9389 cases, 6.4 MB
- **Original:** unchanged
- **Last diff:** 9389/9389 cases match, 2026-12-15
- **Last gate:** passed, 9389/9389 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `flood`, `walkDistances`, `strategicPath`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/SeaGraphSeam.java` in `rust/sea-graph-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/sea-graph-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/SeaGraphSeam.java`](../api/src/main/java/com/tonic/seams/SeaGraphSeam.java)
- **Crate:** [`rust/sea-graph-rs`](../rust/sea-graph-rs), Java (`ffi`): [`src/port.rs`](../rust/sea-graph-rs/src/port.rs), [`cases.jsonl`](../rust/sea-graph-rs/cases.jsonl), [`rust-anything.json`](../rust/sea-graph-rs/rust-anything.json)
- **Recording:** 17367 cases, 5.6 MB
- **Original:** unchanged
- **Last diff:** 17367/17367 cases match, 2026-12-15
- **Last gate:** passed, 17367/17367 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `stats`, `pack`, `nearest`, `neighbours`, `edgeMask`, `path`, `loadErrors`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/SeaMapSeam.java` in `rust/sea-map-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/sea-map-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/SeaMapSeam.java`](../api/src/main/java/com/tonic/seams/SeaMapSeam.java)
- **Crate:** [`rust/sea-map-rs`](../rust/sea-map-rs), Java (`ffi`): [`src/port.rs`](../rust/sea-map-rs/src/port.rs), [`cases.jsonl`](../rust/sea-map-rs/cases.jsonl), [`rust-anything.json`](../rust/sea-map-rs/rust-anything.json)
- **Recording:** 2488 cases, 9.1 MB
- **Original:** unchanged
- **Last diff:** 2488/2488 cases match, 2026-12-15
- **Last gate:** passed, 2488/2488 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `probe`, `loadErrors`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/SeaPlannerSeam.java` in `rust/sea-planner-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/sea-planner-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/SeaPlannerSeam.java`](../api/src/main/java/com/tonic/seams/SeaPlannerSeam.java)
- **Crate:** [`rust/sea-planner-rs`](../rust/sea-planner-rs), Java (`ffi`): [`src/port.rs`](../rust/sea-planner-rs/src/port.rs), [`cases.jsonl`](../rust/sea-planner-rs/cases.jsonl), [`rust-anything.json`](../rust/sea-planner-rs/rust-anything.json)
- **Recording:** 3537 cases, 8.7 MB
- **Original:** unchanged
- **Last diff:** 3537/3537 cases match, 2026-12-15
- **Last gate:** passed, 3537/3537 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `plan`, `clearOf`, `hull`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/SharedMapFileSeam.java` in `rust/shared-map-file-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/shared-map-file-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/SharedMapFileSeam.java`](../api/src/main/java/com/tonic/seams/SharedMapFileSeam.java)
- **Crate:** [`rust/shared-map-file-rs`](../rust/shared-map-file-rs), Java (`ffi`): [`src/port.rs`](../rust/shared-map-file-rs/src/port.rs), [`cases.jsonl`](../rust/shared-map-file-rs/cases.jsonl), [`rust-anything.json`](../rust/shared-map-file-rs/rust-anything.json)
- **Recording:** 1996 cases, 1.8 MB
- **Original:** unchanged
- **Last diff:** 1996/1996 cases match, 2026-12-15
- **Last gate:** passed, 1996/1996 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `keyFromBytes`, `openInfo`, `sweep`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/VarIntSeam.java` in `rust/varint-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/varint-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/VarIntSeam.java`](../api/src/main/java/com/tonic/seams/VarIntSeam.java)
- **Crate:** [`rust/varint-rs`](../rust/varint-rs), Java (`ffi`): [`src/port.rs`](../rust/varint-rs/src/port.rs), [`cases.jsonl`](../rust/varint-rs/cases.jsonl), [`rust-anything.json`](../rust/varint-rs/rust-anything.json)
- **Recording:** 1395 cases, 198.2 KB
- **Original:** unchanged
- **Last diff:** 1395/1395 cases match, 2026-12-15
- **Last gate:** passed, 1395/1395 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `varIntSize`, `varLongSize`, `encodeByte`, `encodeNext`, `decodeStep`
- **Kept in the original:** `encodeInt`, `encodeLong`, `decodeInt`, `decodeLong`
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java` in `rust/world-point-util-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/world-point-util-rs`
- **Source:** [`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java`](../api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java)
- **Crate:** [`rust/world-point-util-rs`](../rust/world-point-util-rs), Java (`ffi`): [`src/port.rs`](../rust/world-point-util-rs/src/port.rs), [`cases.jsonl`](../rust/world-point-util-rs/cases.jsonl), [`rust-anything.json`](../rust/world-point-util-rs/rust-anything.json)
- **Recording:** 4263 cases, 622.0 KB
- **Original:** unchanged
- **Last diff:** 4263/4263 cases match, 2026-12-15
- **Last gate:** passed, 4263/4263 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `compress`, `compressedX`, `compressedY`, `compressedPlane`, `dx`, `dy`, `dxy`, `jagexX`, `jagexY`, `jagexPlane`
- **Kept in the original:** `fromCompressed`, `fromJagexCoord`
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/CacheClientSeam.java` in `rust/cache-client-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/cache-client-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/CacheClientSeam.java`](../base-api/src/main/java/com/tonic/seams/CacheClientSeam.java)
- **Crate:** [`rust/cache-client-rs`](../rust/cache-client-rs), Java (`ffi`): [`src/port.rs`](../rust/cache-client-rs/src/port.rs), [`cases.jsonl`](../rust/cache-client-rs/cases.jsonl), [`rust-anything.json`](../rust/cache-client-rs/rust-anything.json)
- **Recording:** 584 cases, 3.7 MB
- **Original:** unchanged
- **Last diff:** 584/584 cases match, 2026-12-15
- **Last gate:** passed, 584/584 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `fetch`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java` in `rust/dcmd-parsers-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/dcmd-parsers-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java`](../base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java)
- **Crate:** [`rust/dcmd-parsers-rs`](../rust/dcmd-parsers-rs), Java (`ffi`): [`src/port.rs`](../rust/dcmd-parsers-rs/src/port.rs), [`cases.jsonl`](../rust/dcmd-parsers-rs/cases.jsonl), [`rust-anything.json`](../rust/dcmd-parsers-rs/rust-anything.json)
- **Recording:** 75 cases, 485.2 KB
- **Original:** unchanged
- **Last diff:** 75/75 cases match, 2026-12-15
- **Last gate:** passed, 75/75 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `codeList`, `codeCache`, `vmFlags`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java` in `rust/device-id-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/device-id-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java`](../base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java)
- **Crate:** [`rust/device-id-rs`](../rust/device-id-rs), Java (`ffi`): [`src/port.rs`](../rust/device-id-rs/src/port.rs), [`cases.jsonl`](../rust/device-id-rs/cases.jsonl), [`rust-anything.json`](../rust/device-id-rs/rust-anything.json)
- **Recording:** 1192 cases, 178.3 KB
- **Original:** unchanged
- **Last diff:** 1192/1192 cases match, 2026-12-15
- **Last gate:** passed, 1192/1192 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `parseWindows`, `parseMac`, `parseLinux`, `probe`, `words`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java` in `rust/frame-stats-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/frame-stats-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java`](../base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java)
- **Crate:** [`rust/frame-stats-rs`](../rust/frame-stats-rs), Java (`ffi`): [`src/port.rs`](../rust/frame-stats-rs/src/port.rs), [`cases.jsonl`](../rust/frame-stats-rs/cases.jsonl), [`rust-anything.json`](../rust/frame-stats-rs/rust-anything.json)
- **Recording:** 365 cases, 2.0 MB
- **Original:** unchanged
- **Last diff:** 365/365 cases match, 2026-12-15
- **Last gate:** passed, 365/365 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `frameTimes`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/GcStatsSeam.java` in `rust/gc-pause-stats-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/gc-pause-stats-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/GcStatsSeam.java`](../base-api/src/main/java/com/tonic/seams/GcStatsSeam.java)
- **Crate:** [`rust/gc-pause-stats-rs`](../rust/gc-pause-stats-rs), Java (`ffi`): [`src/port.rs`](../rust/gc-pause-stats-rs/src/port.rs), [`cases.jsonl`](../rust/gc-pause-stats-rs/cases.jsonl), [`rust-anything.json`](../rust/gc-pause-stats-rs/rust-anything.json)
- **Recording:** 419 cases, 141.9 KB
- **Original:** unchanged
- **Last diff:** 419/419 cases match, 2026-12-15
- **Last gate:** passed, 419/419 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `statsScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/HeapSeam.java` in `rust/heap-diff-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/heap-diff-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/HeapSeam.java`](../base-api/src/main/java/com/tonic/seams/HeapSeam.java)
- **Crate:** [`rust/heap-diff-rs`](../rust/heap-diff-rs), Java (`ffi`): [`src/port.rs`](../rust/heap-diff-rs/src/port.rs), [`cases.jsonl`](../rust/heap-diff-rs/cases.jsonl), [`rust-anything.json`](../rust/heap-diff-rs/rust-anything.json)
- **Recording:** 101 cases, 565.6 KB
- **Original:** unchanged
- **Last diff:** 101/101 cases match, 2026-12-15
- **Last gate:** passed, 101/101 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `parseScenario`, `diffScenario`, `readableClassName`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/LogTeeSeam.java` in `rust/log-tee-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/log-tee-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java`](../base-api/src/main/java/com/tonic/seams/LogTeeSeam.java)
- **Crate:** [`rust/log-tee-rs`](../rust/log-tee-rs), Java (`ffi`): [`src/port.rs`](../rust/log-tee-rs/src/port.rs), [`cases.jsonl`](../rust/log-tee-rs/cases.jsonl), [`rust-anything.json`](../rust/log-tee-rs/rust-anything.json)
- **Recording:** 1404 cases, 206.9 KB
- **Original:** unchanged
- **Last diff:** 1404/1404 cases match, 2026-12-15
- **Last gate:** passed, 1404/1404 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `fileName`, `timestamp`, `rotateNeeded`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/MousePacketSeam.java` in `rust/mouse-packet-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/mouse-packet-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/MousePacketSeam.java`](../base-api/src/main/java/com/tonic/seams/MousePacketSeam.java)
- **Crate:** [`rust/mouse-packet-rs`](../rust/mouse-packet-rs), Java (`ffi`): [`src/port.rs`](../rust/mouse-packet-rs/src/port.rs), [`cases.jsonl`](../rust/mouse-packet-rs/cases.jsonl), [`rust-anything.json`](../rust/mouse-packet-rs/rust-anything.json)
- **Recording:** 3531 cases, 2.5 MB
- **Original:** unchanged
- **Last diff:** 3531/3531 cases match, 2026-12-15
- **Last gate:** passed, 3531/3531 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `encodeFrames`, `decodeMouse`, `testMouse`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java` in `rust/options-parser-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/options-parser-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java`](../base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java)
- **Crate:** [`rust/options-parser-rs`](../rust/options-parser-rs), Java (`ffi`): [`src/port.rs`](../rust/options-parser-rs/src/port.rs), [`cases.jsonl`](../rust/options-parser-rs/cases.jsonl), [`rust-anything.json`](../rust/options-parser-rs/rust-anything.json)
- **Recording:** 864 cases, 383.5 KB
- **Original:** unchanged
- **Last diff:** 864/864 cases match, 2026-12-15
- **Last gate:** passed, 864/864 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `parse`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/PacketMapSeam.java` in `rust/packet-map-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/packet-map-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/PacketMapSeam.java`](../base-api/src/main/java/com/tonic/seams/PacketMapSeam.java)
- **Crate:** [`rust/packet-map-rs`](../rust/packet-map-rs), Java (`ffi`): [`src/port.rs`](../rust/packet-map-rs/src/port.rs), [`cases.jsonl`](../rust/packet-map-rs/cases.jsonl), [`rust-anything.json`](../rust/packet-map-rs/rust-anything.json)
- **Recording:** 9784 cases, 3.8 MB
- **Original:** unchanged
- **Last diff:** 9784/9784 cases match, 2026-12-15
- **Last gate:** passed, 9784/9784 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `createBuffer`, `analyze`, `prettify`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java` in `rust/profiler-json-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/profiler-json-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java`](../base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java)
- **Crate:** [`rust/profiler-json-rs`](../rust/profiler-json-rs), Java (`ffi`): [`src/port.rs`](../rust/profiler-json-rs/src/port.rs), [`cases.jsonl`](../rust/profiler-json-rs/cases.jsonl), [`rust-anything.json`](../rust/profiler-json-rs/rust-anything.json)
- **Recording:** 46 cases, 39.1 KB
- **Original:** unchanged
- **Last diff:** 46/46 cases match, 2026-12-15
- **Last gate:** passed, 46/46 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `renderScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java` in `rust/stack-analyzer-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/stack-analyzer-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java`](../base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java)
- **Crate:** [`rust/stack-analyzer-rs`](../rust/stack-analyzer-rs), Java (`ffi`): [`src/port.rs`](../rust/stack-analyzer-rs/src/port.rs), [`cases.jsonl`](../rust/stack-analyzer-rs/cases.jsonl), [`rust-anything.json`](../rust/stack-analyzer-rs/rust-anything.json)
- **Recording:** 41 cases, 4.9 MB
- **Original:** unchanged
- **Last diff:** 41/41 cases match, 2026-12-15
- **Last gate:** passed, 41/41 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `scenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/TextUtilSeam.java` in `rust/text-util-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/text-util-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java`](../base-api/src/main/java/com/tonic/seams/TextUtilSeam.java)
- **Crate:** [`rust/text-util-rs`](../rust/text-util-rs), Java (`ffi`): [`src/port.rs`](../rust/text-util-rs/src/port.rs), [`cases.jsonl`](../rust/text-util-rs/cases.jsonl), [`rust-anything.json`](../rust/text-util-rs/rust-anything.json)
- **Recording:** 1410 cases, 417.5 KB
- **Original:** unchanged
- **Last diff:** 1410/1410 cases match, 2026-12-15
- **Last gate:** passed, 1410/1410 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `decodeCp1252`, `decodeUtf8`, `encodeCp1252`, `encodeUtf8`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `base-api/src/main/java/com/tonic/seams/TrajectorySeam.java` in `rust/trajectory-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/trajectory-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java`](../base-api/src/main/java/com/tonic/seams/TrajectorySeam.java)
- **Crate:** [`rust/trajectory-rs`](../rust/trajectory-rs), Java (`ffi`): [`src/port.rs`](../rust/trajectory-rs/src/port.rs), [`cases.jsonl`](../rust/trajectory-rs/cases.jsonl), [`rust-anything.json`](../rust/trajectory-rs/rust-anything.json)
- **Recording:** 2834 cases, 5.9 MB
- **Original:** unchanged
- **Last diff:** 2834/2834 cases match, 2026-12-15
- **Last gate:** passed, 2834/2834 cases match, 2026-12-14
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `generateSeries`, `findSimilar`, `analyzeProfile`, `dtwWarp`, `dtwBlend`
- **Kept in the original:** `generateFromLegacyFile`
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java` in `rust/jagex-auth-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/jagex-auth-rs`
- **Source:** [`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java`](../plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java)
- **Crate:** [`rust/jagex-auth-rs`](../rust/jagex-auth-rs), Java (`ffi`): [`src/port.rs`](../rust/jagex-auth-rs/src/port.rs), [`cases.jsonl`](../rust/jagex-auth-rs/cases.jsonl), [`rust-anything.json`](../rust/jagex-auth-rs/rust-anything.json)
- **Recording:** 1775 cases, 1.2 MB
- **Original:** unchanged
- **Last diff:** 1775/1775 cases match, 2026-12-16
- **Last gate:** passed, 1775/1775 cases match, 2026-12-16
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `sessionScenario`, `charactersScenario`, `challengeScenario`, `loginScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `plugins/src/main/java/com/tonic/seams/ProfilesSeam.java` in `rust/profiles-store-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/profiles-store-rs`
- **Source:** [`plugins/src/main/java/com/tonic/seams/ProfilesSeam.java`](../plugins/src/main/java/com/tonic/seams/ProfilesSeam.java)
- **Crate:** [`rust/profiles-store-rs`](../rust/profiles-store-rs), Java (`ffi`): [`src/port.rs`](../rust/profiles-store-rs/src/port.rs), [`cases.jsonl`](../rust/profiles-store-rs/cases.jsonl), [`rust-anything.json`](../rust/profiles-store-rs/rust-anything.json)
- **Recording:** 168 cases, 248.4 KB
- **Original:** unchanged
- **Last diff:** 168/168 cases match, 2026-12-15
- **Last gate:** passed, 168/168 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `scenario`
- **Kept in the original:** `encryptWithKey`
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `plugins/src/main/java/com/tonic/seams/TotpSeam.java` in `rust/totp-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/totp-rs`
- **Source:** [`plugins/src/main/java/com/tonic/seams/TotpSeam.java`](../plugins/src/main/java/com/tonic/seams/TotpSeam.java)
- **Crate:** [`rust/totp-rs`](../rust/totp-rs), Java (`ffi`): [`src/port.rs`](../rust/totp-rs/src/port.rs), [`cases.jsonl`](../rust/totp-rs/cases.jsonl), [`rust-anything.json`](../rust/totp-rs/rust-anything.json)
- **Recording:** 721 cases, 110.4 KB
- **Original:** unchanged
- **Last diff:** 721/721 cases match, 2026-12-15
- **Last gate:** passed, 721/721 cases match, 2026-12-12
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `codeAt`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `src/main/java/com/tonic/seams/ArtifactLoaderSeam.java` in `rust/artifact-loader-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/artifact-loader-rs`
- **Source:** [`src/main/java/com/tonic/seams/ArtifactLoaderSeam.java`](../src/main/java/com/tonic/seams/ArtifactLoaderSeam.java)
- **Crate:** [`rust/artifact-loader-rs`](../rust/artifact-loader-rs), Java (`ffi`): [`src/port.rs`](../rust/artifact-loader-rs/src/port.rs), [`cases.jsonl`](../rust/artifact-loader-rs/cases.jsonl), [`rust-anything.json`](../rust/artifact-loader-rs/rust-anything.json)
- **Recording:** 695 cases, 4.5 MB
- **Original:** unchanged
- **Last diff:** 695/695 cases match, 2026-12-15
- **Last gate:** passed, 695/695 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `loadScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `src/main/java/com/tonic/seams/PatchApplierSeam.java` in `rust/patch-applier-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/patch-applier-rs`
- **Source:** [`src/main/java/com/tonic/seams/PatchApplierSeam.java`](../src/main/java/com/tonic/seams/PatchApplierSeam.java)
- **Crate:** [`rust/patch-applier-rs`](../rust/patch-applier-rs), Java (`ffi`): [`src/port.rs`](../rust/patch-applier-rs/src/port.rs), [`cases.jsonl`](../rust/patch-applier-rs/cases.jsonl), [`rust-anything.json`](../rust/patch-applier-rs/rust-anything.json)
- **Recording:** 2520 cases, 6.1 MB
- **Original:** unchanged
- **Last diff:** 2520/2520 cases match, 2026-12-15
- **Last gate:** passed, 2520/2520 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `applyScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `src/main/java/com/tonic/seams/RLUpdaterSeam.java` in `rust/bootstrap-updater-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/bootstrap-updater-rs`
- **Source:** [`src/main/java/com/tonic/seams/RLUpdaterSeam.java`](../src/main/java/com/tonic/seams/RLUpdaterSeam.java)
- **Crate:** [`rust/bootstrap-updater-rs`](../rust/bootstrap-updater-rs), Java (`ffi`): [`src/port.rs`](../rust/bootstrap-updater-rs/src/port.rs), [`cases.jsonl`](../rust/bootstrap-updater-rs/cases.jsonl), [`rust-anything.json`](../rust/bootstrap-updater-rs/rust-anything.json)
- **Recording:** 1648 cases, 396.9 KB
- **Original:** unchanged
- **Last diff:** 1648/1648 cases match, 2026-12-15
- **Last gate:** passed, 1648/1648 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `platformMatches`, `retarget`, `runScenario`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `src/main/java/com/tonic/seams/SignerMapperSeam.java` in `rust/signer-mapper-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/signer-mapper-rs`
- **Source:** [`src/main/java/com/tonic/seams/SignerMapperSeam.java`](../src/main/java/com/tonic/seams/SignerMapperSeam.java)
- **Crate:** [`rust/signer-mapper-rs`](../rust/signer-mapper-rs), Java (`ffi`): [`src/port.rs`](../rust/signer-mapper-rs/src/port.rs), [`cases.jsonl`](../rust/signer-mapper-rs/cases.jsonl), [`rust-anything.json`](../rust/signer-mapper-rs/rust-anything.json)
- **Recording:** 293 cases, 86.3 KB
- **Original:** unchanged
- **Last diff:** 293/293 cases match, 2026-12-15
- **Last gate:** passed, 293/293 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `scan`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `src/main/java/com/tonic/seams/VersioningSeam.java` in `rust/versioning-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/versioning-rs`
- **Source:** [`src/main/java/com/tonic/seams/VersioningSeam.java`](../src/main/java/com/tonic/seams/VersioningSeam.java)
- **Crate:** [`rust/versioning-rs`](../rust/versioning-rs), Java (`ffi`): [`src/port.rs`](../rust/versioning-rs/src/port.rs), [`cases.jsonl`](../rust/versioning-rs/cases.jsonl), [`rust-anything.json`](../rust/versioning-rs/rust-anything.json)
- **Recording:** 2922 cases, 1005.2 KB
- **Original:** unchanged
- **Last diff:** 2922/2922 cases match, 2026-12-15
- **Last gate:** passed, 2922/2922 cases match, 2026-12-15
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `manifestVersion`, `liveVersion`, `latestTag`, `releaseExists`, `launcherVersion`, `isShadedJar`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

Regenerate with `rust-anything map --write`. Commit this file: when the original changes upstream, the next map marks every port whose recording it outdated.
