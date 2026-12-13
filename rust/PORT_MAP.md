# Port map: VitaLite

9 of 61 units have a Rust port; no original changed since it was recorded.

| Stage | Done | Progress |
| --- | ---: | --- |
| Ported | 9 of 61 units | `███░░░░░░░░░░░░░░░░░` 15% |
| Recorded | 9 of 9 ports | `████████████████████` 100% |
| Matching the original | 9 of 9 ports | `████████████████████` 100% |
| Gate passed | 9 of 9 ports | `████████████████████` 100% |

**Next:** `base-api/src/main/java/com/tonic/seams/CacheClientSeam.java` (gate passed): measure the speedup with `rust-anything report rust/cache-client-rs`. 8 more ports have a next step in the table below.

## Ports

| Unit | Crate | Status | Cases | Last diff | Last gate | Next step |
| --- | --- | --- | ---: | ---: | --- | --- |
| [`base-api/src/main/java/com/tonic/seams/CacheClientSeam.java`](../base-api/src/main/java/com/tonic/seams/CacheClientSeam.java) | [`rust/cache-client-rs`](../rust/cache-client-rs) | gate passed | 584 | 584/584 | passed | measure the speedup with `rust-anything report rust/cache-client-rs` |
| [`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java`](../base-api/src/main/java/com/tonic/seams/LogTeeSeam.java) | [`rust/log-tee-rs`](../rust/log-tee-rs) | gate passed | 1404 | 1404/1404 | passed | measure the speedup with `rust-anything report rust/log-tee-rs` |
| [`base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java`](../base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java) | [`rust/options-parser-rs`](../rust/options-parser-rs) | gate passed | 864 | 864/864 | passed | measure the speedup with `rust-anything report rust/options-parser-rs` |
| [`plugins/src/main/java/com/tonic/seams/TotpSeam.java`](../plugins/src/main/java/com/tonic/seams/TotpSeam.java) | [`rust/totp-rs`](../rust/totp-rs) | gate passed | 721 | 721/721 | passed | measure the speedup with `rust-anything report rust/totp-rs` |
| [`src/main/java/com/tonic/seams/ArtifactLoaderSeam.java`](../src/main/java/com/tonic/seams/ArtifactLoaderSeam.java) | [`rust/artifact-loader-rs`](../rust/artifact-loader-rs) | gate passed | 682 | 682/682 | passed | measure the speedup with `rust-anything report rust/artifact-loader-rs` |
| [`src/main/java/com/tonic/seams/PatchApplierSeam.java`](../src/main/java/com/tonic/seams/PatchApplierSeam.java) | [`rust/patch-applier-rs`](../rust/patch-applier-rs) | gate passed | 2520 | 2520/2520 | passed | measure the speedup with `rust-anything report rust/patch-applier-rs` |
| [`src/main/java/com/tonic/seams/RLUpdaterSeam.java`](../src/main/java/com/tonic/seams/RLUpdaterSeam.java) | [`rust/bootstrap-updater-rs`](../rust/bootstrap-updater-rs) | gate passed | 1648 | 1648/1648 | passed | measure the speedup with `rust-anything report rust/bootstrap-updater-rs` |
| [`src/main/java/com/tonic/seams/SignerMapperSeam.java`](../src/main/java/com/tonic/seams/SignerMapperSeam.java) | [`rust/signer-mapper-rs`](../rust/signer-mapper-rs) | gate passed | 293 | 293/293 | passed | measure the speedup with `rust-anything report rust/signer-mapper-rs` |
| [`src/main/java/com/tonic/seams/VersioningSeam.java`](../src/main/java/com/tonic/seams/VersioningSeam.java) | [`rust/versioning-rs`](../rust/versioning-rs) | gate passed | 2922 | 2922/2922 | passed | measure the speedup with `rust-anything report rust/versioning-rs` |

## Not ported yet

In the order `analyze` suggests.

| Unit | Status | Lines | Exports | Readiness |
| --- | --- | ---: | ---: | ---: |
| [`plugins/src/main/java/com/tonic/plugins/profiles/data/`](../plugins/src/main/java/com/tonic/plugins/profiles/data/) | ready | 122 | 3 | 86 |
| [`base-api/src/main/java/com/tonic/nativebridge/`](../base-api/src/main/java/com/tonic/nativebridge/) | ready | 42 | 4 | 85 |
| [`api/src/main/java/com/tonic/api/game/reach/`](../api/src/main/java/com/tonic/api/game/reach/) | ready | 509 | 9 | 55 |
| [`base-api/src/main/java/com/tonic/logging/`](../base-api/src/main/java/com/tonic/logging/) | ready | 230 | 7 | 55 |
| [`rust/tools/corpus/artifact-loader/`](../rust/tools/corpus/artifact-loader/) | caution | 86 | 1 | 87 |
| [`src/main/java/com/tonic/bootstrap/beans/`](../src/main/java/com/tonic/bootstrap/beans/) | ready | 74 | 0 | 97 |
| [`base-api/src/main/java/com/tonic/data/`](../base-api/src/main/java/com/tonic/data/) | ready | 120 | 0 | 86 |
| [`src/main/java/com/tonic/util/dto/`](../src/main/java/com/tonic/util/dto/) | ready | 77 | 0 | 95 |
| [`api/src/main/java/com/tonic/services/gpu/`](../api/src/main/java/com/tonic/services/gpu/) | caution | 68 | 3 | 83 |
| [`src/main/java/com/tonic/runelite/jvm/`](../src/main/java/com/tonic/runelite/jvm/) | caution | 138 | 2 | 90 |
| [`rust/tools/corpus/patch-applier/`](../rust/tools/corpus/patch-applier/) | caution | 144 | 1 | 62 |
| [`src/main/java/com/tonic/injector/annotations/`](../src/main/java/com/tonic/injector/annotations/) | ready | 225 | 0 | 90 |
| [`api/src/main/java/com/tonic/services/breakhandler/settings/`](../api/src/main/java/com/tonic/services/breakhandler/settings/) | ready | 48 | 0 | 96 |
| [`base-api/src/main/java/com/tonic/api/`](../base-api/src/main/java/com/tonic/api/) | ready | 176 | 0 | 88 |
| [`api/src/main/java/com/tonic/api/loadouts/item/restock/`](../api/src/main/java/com/tonic/api/loadouts/item/restock/) | ready | 36 | 0 | 98 |
| [`rust/tools/corpus/signer-mapper/`](../rust/tools/corpus/signer-mapper/) | caution | 206 | 1 | 57 |
| [`base-api/src/main/java/com/tonic/services/hotswapper/`](../base-api/src/main/java/com/tonic/services/hotswapper/) | ready | 155 | 0 | 69 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/`](../plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/) | ready | 13 | 0 | 98 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/util/`](../plugins/src/main/java/com/tonic/plugins/profiles/util/) | caution | 50 | 1 | 90 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/annotations/`](../base-api/src/main/java/com/tonic/util/optionsparser/annotations/) | ready | 11 | 0 | 97 |
| [`base-api/src/main/java/com/tonic/services/ClickPacket/`](../base-api/src/main/java/com/tonic/services/ClickPacket/) | ready | 39 | 0 | 88 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/`](../plugins/src/main/java/com/tonic/plugins/profiles/) | ready | 44 | 0 | 87 |
| [`base-api/src/main/java/com/tonic/services/profiler/gc/`](../base-api/src/main/java/com/tonic/services/profiler/gc/) | caution | 234 | 1 | 60 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/`](../base-api/src/main/java/com/tonic/util/optionsparser/) | caution | 145 | 1 | 63 |
| [`plugins/src/main/java/com/tonic/plugins/authgen/`](../plugins/src/main/java/com/tonic/plugins/authgen/) | caution | 120 | 2 | 74 |
| [`base-api/src/main/java/com/tonic/services/proxy/`](../base-api/src/main/java/com/tonic/services/proxy/) | caution | 158 | 8 | 68 |
| [`api/src/main/java/com/tonic/data/runecrafting/`](../api/src/main/java/com/tonic/data/runecrafting/) | caution | 371 | 10 | 58 |
| [`api/src/main/java/com/tonic/services/breakhandler/`](../api/src/main/java/com/tonic/services/breakhandler/) | ready | 288 | 0 | 61 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/session/`](../plugins/src/main/java/com/tonic/plugins/profiles/session/) | caution | 599 | 1 | 45 |
| [`api/src/main/java/com/tonic/services/mouse/`](../api/src/main/java/com/tonic/services/mouse/) | caution | 184 | 4 | 49 |
| [`base-api/src/main/java/com/tonic/services/ipc/`](../base-api/src/main/java/com/tonic/services/ipc/) | ready | 432 | 0 | 51 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/jagex/`](../plugins/src/main/java/com/tonic/plugins/profiles/jagex/) | caution | 466 | 3 | 40 |
| [`src/main/java/com/tonic/injector/util/expreditor/`](../src/main/java/com/tonic/injector/util/expreditor/) | ready | 653 | 0 | 54 |
| [`rust/tools/facade-replay/`](../rust/tools/facade-replay/) | caution | 506 | 1 | 24 |
| [`api/src/main/java/com/tonic/services/hotswapper/`](../api/src/main/java/com/tonic/services/hotswapper/) | caution | 364 | 9 | 27 |
| [`base-api/src/main/java/com/tonic/services/profiler/visualization/`](../base-api/src/main/java/com/tonic/services/profiler/visualization/) | caution | 411 | 0 | 30 |
| [`src/main/java/com/tonic/rlmixins/`](../src/main/java/com/tonic/rlmixins/) | caution | 1381 | 51 | 34 |
| [`base-api/src/main/java/com/tonic/services/profiler/frames/`](../base-api/src/main/java/com/tonic/services/profiler/frames/) | caution | 562 | 12 | 2 |
| [`api/src/main/java/com/tonic/util/handler/script/`](../api/src/main/java/com/tonic/util/handler/script/) | caution | 837 | 9 | 15 |
| [`plugins/src/main/java/com/tonic/plugins/breakhandler/`](../plugins/src/main/java/com/tonic/plugins/breakhandler/) | caution | 1008 | 0 | 17 |
| [`api/src/main/java/com/tonic/services/hub/`](../api/src/main/java/com/tonic/services/hub/) | caution | 1037 | 12 | 0 |
| [`api/src/main/java/com/tonic/data/settings/`](../api/src/main/java/com/tonic/data/settings/) | caution | 1486 | 1 | 8 |
| [`api/src/main/java/com/tonic/ui/`](../api/src/main/java/com/tonic/ui/) | caution | 669 | 16 | 5 |
| [`plugins/src/main/java/com/tonic/plugins/codeeval/`](../plugins/src/main/java/com/tonic/plugins/codeeval/) | caution | 1877 | 2 | 0 |
| [`src/main/java/com/tonic/`](../src/main/java/com/tonic/) | caution | 8503 | 197 | 0 |
| [`api/src/main/java/com/tonic/services/ground/`](../api/src/main/java/com/tonic/services/ground/) | caution | 10566 | 57 | 0 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/panel/`](../plugins/src/main/java/com/tonic/plugins/profiles/panel/) | caution | 1004 | 1 | 5 |
| [`api/src/main/java/com/tonic/api/entities/`](../api/src/main/java/com/tonic/api/entities/) | caution | 48088 | 923 | 0 |
| [`api/src/main/java/com/tonic/services/worldselect/`](../api/src/main/java/com/tonic/services/worldselect/) | caution | 2152 | 5 | 0 |
| [`api/src/main/java/com/tonic/ui/sdn/`](../api/src/main/java/com/tonic/ui/sdn/) | caution | 1182 | 2 | 0 |
| [`base-api/src/main/java/com/tonic/`](../base-api/src/main/java/com/tonic/) | caution | 17819 | 310 | 0 |
| [`src/main/java/com/tonic/mixins/`](../src/main/java/com/tonic/mixins/) | caution | 2266 | 36 | 0 |

## Port details

### `base-api/src/main/java/com/tonic/seams/CacheClientSeam.java` in `rust/cache-client-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/cache-client-rs`
- **Source:** [`base-api/src/main/java/com/tonic/seams/CacheClientSeam.java`](../base-api/src/main/java/com/tonic/seams/CacheClientSeam.java)
- **Crate:** [`rust/cache-client-rs`](../rust/cache-client-rs), Java (`ffi`): [`src/port.rs`](../rust/cache-client-rs/src/port.rs), [`cases.jsonl`](../rust/cache-client-rs/cases.jsonl), [`rust-anything.json`](../rust/cache-client-rs/rust-anything.json)
- **Recording:** 584 cases, 3.7 MB
- **Original:** unchanged
- **Last diff:** 584/584 cases match, 2026-12-13
- **Last gate:** passed, 584/584 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `fetch`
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
- **Last diff:** 1404/1404 cases match, 2026-12-13
- **Last gate:** passed, 1404/1404 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `fileName`, `timestamp`, `rotateNeeded`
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
- **Last diff:** 864/864 cases match, 2026-12-13
- **Last gate:** passed, 864/864 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `parse`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

### `plugins/src/main/java/com/tonic/seams/TotpSeam.java` in `rust/totp-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/totp-rs`
- **Source:** [`plugins/src/main/java/com/tonic/seams/TotpSeam.java`](../plugins/src/main/java/com/tonic/seams/TotpSeam.java)
- **Crate:** [`rust/totp-rs`](../rust/totp-rs), Java (`ffi`): [`src/port.rs`](../rust/totp-rs/src/port.rs), [`cases.jsonl`](../rust/totp-rs/cases.jsonl), [`rust-anything.json`](../rust/totp-rs/rust-anything.json)
- **Recording:** 721 cases, 110.4 KB
- **Original:** unchanged
- **Last diff:** 721/721 cases match, 2026-12-12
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
- **Recording:** 682 cases, 4.4 MB
- **Original:** unchanged
- **Last diff:** 682/682 cases match, 2026-12-13
- **Last gate:** passed, 682/682 cases match, 2026-12-13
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
- **Last diff:** 2520/2520 cases match, 2026-12-13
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
- **Last diff:** 1648/1648 cases match, 2026-12-13
- **Last gate:** passed, 1648/1648 cases match, 2026-12-13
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
- **Last diff:** 293/293 cases match, 2026-12-13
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
- **Last diff:** 2922/2922 cases match, 2026-12-13
- **Last gate:** passed, 2922/2922 cases match, 2026-12-13
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `manifestVersion`, `liveVersion`, `latestTag`, `releaseExists`, `launcherVersion`, `isShadedJar`
- **Kept in the original:** -
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

Regenerate with `rust-anything map --write`. Commit this file: when the original changes upstream, the next map marks every port whose recording it outdated.
