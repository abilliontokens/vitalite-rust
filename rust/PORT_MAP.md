# Port map: VitaLite

2 of 51 units have a Rust port; no original changed since it was recorded.

| Stage | Done | Progress |
| --- | ---: | --- |
| Ported | 2 of 51 units | `█░░░░░░░░░░░░░░░░░░░` 4% |
| Recorded | 2 of 2 ports | `████████████████████` 100% |
| Matching the original | 2 of 2 ports | `████████████████████` 100% |
| Gate passed | 2 of 2 ports | `████████████████████` 100% |

**Next:** `plugins/src/main/java/com/tonic/seams/TotpSeam.java` (gate passed): measure the speedup with `rust-anything report rust/totp-rs`. 1 more port has a next step in the table below.

## Ports

| Unit | Crate | Status | Cases | Last diff | Last gate | Next step |
| --- | --- | --- | ---: | ---: | --- | --- |
| [`plugins/src/main/java/com/tonic/seams/TotpSeam.java`](../plugins/src/main/java/com/tonic/seams/TotpSeam.java) | [`rust/totp-rs`](../rust/totp-rs) | gate passed | 721 | 721/721 | passed | measure the speedup with `rust-anything report rust/totp-rs` |
| [`src/main/java/com/tonic/patch/BytecodePatcher.java`](../src/main/java/com/tonic/patch/BytecodePatcher.java) | [`rust/apply-diff-rs`](../rust/apply-diff-rs) | gate passed | 112 | 112/112 | passed | measure the speedup with `rust-anything report rust/apply-diff-rs` |

## Not ported yet

In the order `analyze` suggests.

| Unit | Status | Lines | Exports | Readiness |
| --- | --- | ---: | ---: | ---: |
| [`base-api/src/main/java/com/tonic/seams/`](../base-api/src/main/java/com/tonic/seams/) | ready | 107 | 3 | 73 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/data/`](../plugins/src/main/java/com/tonic/plugins/profiles/data/) | ready | 122 | 3 | 86 |
| [`base-api/src/main/java/com/tonic/nativebridge/`](../base-api/src/main/java/com/tonic/nativebridge/) | ready | 31 | 3 | 87 |
| [`api/src/main/java/com/tonic/api/game/reach/`](../api/src/main/java/com/tonic/api/game/reach/) | ready | 509 | 9 | 55 |
| [`src/main/java/com/tonic/bootstrap/beans/`](../src/main/java/com/tonic/bootstrap/beans/) | ready | 74 | 0 | 97 |
| [`base-api/src/main/java/com/tonic/data/`](../base-api/src/main/java/com/tonic/data/) | ready | 120 | 0 | 86 |
| [`src/main/java/com/tonic/util/dto/`](../src/main/java/com/tonic/util/dto/) | ready | 77 | 0 | 95 |
| [`api/src/main/java/com/tonic/services/gpu/`](../api/src/main/java/com/tonic/services/gpu/) | caution | 68 | 3 | 83 |
| [`src/main/java/com/tonic/runelite/jvm/`](../src/main/java/com/tonic/runelite/jvm/) | caution | 138 | 2 | 90 |
| [`src/main/java/com/tonic/injector/annotations/`](../src/main/java/com/tonic/injector/annotations/) | ready | 225 | 0 | 90 |
| [`api/src/main/java/com/tonic/services/breakhandler/settings/`](../api/src/main/java/com/tonic/services/breakhandler/settings/) | ready | 48 | 0 | 96 |
| [`base-api/src/main/java/com/tonic/api/`](../base-api/src/main/java/com/tonic/api/) | ready | 176 | 0 | 88 |
| [`api/src/main/java/com/tonic/api/loadouts/item/restock/`](../api/src/main/java/com/tonic/api/loadouts/item/restock/) | ready | 36 | 0 | 98 |
| [`base-api/src/main/java/com/tonic/services/hotswapper/`](../base-api/src/main/java/com/tonic/services/hotswapper/) | ready | 155 | 0 | 69 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/`](../plugins/src/main/java/com/tonic/plugins/profiles/jagex/model/) | ready | 13 | 0 | 98 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/util/`](../plugins/src/main/java/com/tonic/plugins/profiles/util/) | caution | 50 | 1 | 90 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/`](../base-api/src/main/java/com/tonic/util/optionsparser/) | ready | 124 | 0 | 67 |
| [`base-api/src/main/java/com/tonic/util/optionsparser/annotations/`](../base-api/src/main/java/com/tonic/util/optionsparser/annotations/) | ready | 11 | 0 | 97 |
| [`base-api/src/main/java/com/tonic/services/ClickPacket/`](../base-api/src/main/java/com/tonic/services/ClickPacket/) | ready | 39 | 0 | 88 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/`](../plugins/src/main/java/com/tonic/plugins/profiles/) | ready | 44 | 0 | 87 |
| [`base-api/src/main/java/com/tonic/services/profiler/gc/`](../base-api/src/main/java/com/tonic/services/profiler/gc/) | caution | 234 | 1 | 60 |
| [`plugins/src/main/java/com/tonic/plugins/authgen/`](../plugins/src/main/java/com/tonic/plugins/authgen/) | caution | 120 | 2 | 74 |
| [`base-api/src/main/java/com/tonic/services/proxy/`](../base-api/src/main/java/com/tonic/services/proxy/) | caution | 158 | 8 | 68 |
| [`api/src/main/java/com/tonic/data/runecrafting/`](../api/src/main/java/com/tonic/data/runecrafting/) | caution | 371 | 10 | 58 |
| [`api/src/main/java/com/tonic/services/breakhandler/`](../api/src/main/java/com/tonic/services/breakhandler/) | ready | 288 | 0 | 61 |
| [`base-api/src/main/java/com/tonic/logging/`](../base-api/src/main/java/com/tonic/logging/) | caution | 209 | 4 | 58 |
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
| [`api/src/main/java/com/tonic/services/ground/`](../api/src/main/java/com/tonic/services/ground/) | caution | 10566 | 57 | 0 |
| [`plugins/src/main/java/com/tonic/plugins/profiles/panel/`](../plugins/src/main/java/com/tonic/plugins/profiles/panel/) | caution | 1004 | 1 | 5 |
| [`api/src/main/java/com/tonic/api/entities/`](../api/src/main/java/com/tonic/api/entities/) | caution | 48088 | 923 | 0 |
| [`api/src/main/java/com/tonic/services/worldselect/`](../api/src/main/java/com/tonic/services/worldselect/) | caution | 2152 | 5 | 0 |
| [`api/src/main/java/com/tonic/ui/sdn/`](../api/src/main/java/com/tonic/ui/sdn/) | caution | 1182 | 2 | 0 |
| [`base-api/src/main/java/com/tonic/`](../base-api/src/main/java/com/tonic/) | caution | 17782 | 304 | 0 |
| [`src/main/java/com/tonic/mixins/`](../src/main/java/com/tonic/mixins/) | caution | 2266 | 36 | 0 |

## Port details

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

### `src/main/java/com/tonic/patch/BytecodePatcher.java` in `rust/apply-diff-rs`

- **Status:** gate passed
- **Next step:** measure the speedup with `rust-anything report rust/apply-diff-rs`
- **Source:** [`src/main/java/com/tonic/patch/BytecodePatcher.java`](../src/main/java/com/tonic/patch/BytecodePatcher.java)
- **Crate:** [`rust/apply-diff-rs`](../rust/apply-diff-rs), Java (`ffi`): [`src/port.rs`](../rust/apply-diff-rs/src/port.rs), [`cases.jsonl`](../rust/apply-diff-rs/cases.jsonl), [`rust-anything.json`](../rust/apply-diff-rs/rust-anything.json)
- **Recording:** 112 cases, 719.7 KB
- **Original:** unchanged
- **Last diff:** 112/112 cases match, 2026-12-12
- **Last gate:** passed, 112/112 cases match, 2026-12-12
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `applyDiff`
- **Kept in the original:** `createDiff`, `createFullPatch`, `applyFullPatch`, `computeHash`, `validateDiff`, `validateFullPatch`, `computeCombinedHash`, `estimateCompressionRatio`, `isIdentical`
- **Switched on:** `enable` does not switch a Java `ffi` crate
- **Last change:** none

Regenerate with `rust-anything map --write`. Commit this file: when the original changes upstream, the next map marks every port whose recording it outdated.
