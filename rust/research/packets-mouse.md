# VitaLite packets / text / mouse / trajectory — Rust contract specs

## Summary — verdicts

| Unit | Verdict | Reason (batching rule) |
|---|---|---|
| `text-codec` | **STAYS JAVA — no crate** | Per-call codec over ≤80-char strings; one JNI crossing + UTF-16 marshaling ≥ the loop it replaces. Codec logic is duplicated *inside* `packet-map` Rust only where a whole packet is already being built in Rust. |
| `packet-buffer` | **STAYS JAVA — no crate** | Per-field Netty cursor ops move 1–8 bytes per call. Its read/write semantics are transliterated *inside* `packet-map` Rust (whole-packet `analyze`/`createBuffer`), not crossed per field. `encryptRsa`/`decryptRsa`/`xteaDecrypt` have **zero callers** (grep: definitions only, `PacketBuffer.java:65,78,102`) — dead code stays Java. |
| `packet-map` | **GO** — `rust/units/packet-map-rs` | `packets.json`→store load is one-time; `analyze`/`prettify`-raw/`createBuffer` are whole-packet dispatches already looped in Java over `reads`/`writes` lists. One JNI call per packet. |
| `mouse-packet` | **GO** — `rust/units/mouse-packet-rs` | `encode` loops ≤~63 samples/call; `decode`/`test` consume a whole packet. Persistent encoder statics become a Rust handle. |
| `trajectory` | **GO** — `rust/units/trajectory-rs` | `generate` does similarity scan over the whole DB + warp/blend/noise/downsample over all points per click. One JNI call per movement. Includes exact `java.util.Random` port. |
| `ClickManager`, `ClickStrategy`, `ClickPacket/**`, `MouseMovementBuffer`, `MouseRecorderAPI`, recording/visualization/capture, all façade shells | **STAYS JAVA** | AWT/client-thread/Timer/Swing/config-proxyCoupled; see §6. |

Global rules applied below: bridge classes in `base-api/src/main/java/com/tonic/nativebridge/` (`NativePackets`, `NativeMouse`, `NativeTrajectory`), `public static native`, static-init `NativeBridge.ensureLoaded()`; only allowed types; `Object[]` multi-returns; Rust-owned state = `long` handles freed in `close()`; errors as `status` elements in `Object[]` (façade rethrows the original exception class — needed so the façade can also restore the Java cursor, see traps) except where noted.

---

## 1. `text-codec` — STAYS JAVA (no crate, no seam)

Sources: `base-api/src/main/java/com/tonic/util/TextUtil.java:1-190` (whole file).

**Codec call sites (all stay Java):**
- `base-api/src/main/java/com/tonic/packets/PacketBuffer.java:380` `decodeUtf8` (in `readCESU8`), `:412,:419` `decodeStringCp1252` (string reads), `:617` `encodeUtf8` (`writeCESU8`), `:628,:642` `encodeStringCp1252` (string writes).
- `src/main/java/com/tonic/mixins/TBufferMixin.java:141,155` `encodeStringCp1252` — bytecode injected into the *game's* `Buffer`; called by game code per chat/string packet. Cannot cross JNI per call.

**Other `TextUtil` callers (stay Java, unchanged):** `sanitize` — `api/.../widgets/InventoryAPI.java:294`, `data/locatables/sailing/CargoHoldAPI.java:68`, `NoticeBoardPosting.java:70`, `data/wrappers/ActorEx.java:64,ItemEx.java:61,PlayerEx.java:97,TileObjectEx.java:59`, `queries/NpcQuery.java:109,WorldQuery.java:67,78`, `abstractions/AbstractActorQuery.java:25,35`, `CharacterShip.java:96,MagicCarpets.java:174,MenuOptions.java:46,Quetzals.java:101`; `containsIgnoreCase/containsIgnoreCaseInverse` — `TileItemQuery.java:68,TileObjectQuery.java:85,105,120,290,EntityQuery.java:134,154,163`; `indent` — `DialogueNode.java:234`. `plugins/**`: **no callers** of any unit in this scope (grep: no matches).

**Quirks (why a naive port breaks; preserve by staying Java):**
- `decodeUtf8` (`TextUtil.java:101-156`): 4-byte lead branch (`b1<248`, lines ~136-146) consumes 3 continuations but **always** yields one `U+FFFD` — both arms of the `65536..1114111` check assign 65533. Lossy by construction. 2-byte form with value `<128` → FFFD (byte still consumed); 3-byte `<2048` → FFFD; stray continuation `128<=b1<192` → FFFD, 1 byte.
- `encodeUtf8` (158-181): per UTF-16 code unit; everything `>0x7FF` → 3 bytes (CESU-8/WTF-8, surrogates encoded individually, no 4-byte forms).
- `decodeStringCp1252` (7-28): byte `0` is **dropped** (not emitted); `128..159` via extension table, table zeros → `'?'`; `160..255` identity.
- `encodeStringCp1252` (30-99): exactly 1 byte/char; `0`, `128..159`, and unlisted chars → `63 '?'`; listed specials map to bytes `0x80..0x9F` subset (note gaps: byte `0x99` from `381→-114` is listed, `0x81,0x8D,0x8F,0x90,0x9D` have no char).

**Into Rust (internal only):** `packet-map` crate gets private `encode_cp1252(units:&[u16], out:&mut Cursor)` and `encode_utf8_units(units:&[u16], …)` transliterated from `encodeStringCp1252`/`encodeUtf8`, operating on UTF-16 code units obtained via JNI `GetStringChars`-equivalent (jni crate `get_string_utf16`) — **never** modified-UTF-8. No Java-side `TextUtil` change.

---

## 2. `packet-buffer` — STAYS JAVA (no crate)

Sources: `packets/PacketBuffer.java:1-660`, `packets/ByteBufferPool.java:1-27` (Netty `UnpooledByteBufAllocator(false)`, default 200).

**Kept Java because:** every method is a 1–8-byte cursor op; callers are (a) `PacketMapReader.doRead/doWrite` (replaced by whole-packet Rust, §3), (b) `MousePacketEncoder/Decoder` (replaced by whole-packet Rust, §4 — façades then rebuild a `PacketBuffer` for transport), (c) external SDK users doing field-at-a-time IO. The class remains the transport shell: `PacketSent.getBuffer/getFreshBuffer` (`base-api/.../events/PacketSent.java:49-66`), `PacketReceived.getBuffer` (`PacketReceived.java:43-50`), `TPacketWriterMixin` `createBuffer(...).toPacketBufferNode(client)`, `MouseMovementBuffer.sendPacket` (`MouseMovementBuffer.java:331-340`).

**Quirks preserved by staying Java (also the spec for the Rust transliteration in §3):**
- Two length counters diverge: `offset` (cursor) vs `trueLength` (only incremented by writes). Ctor `PacketBuffer(int,byte[])` leaves `trueLength=0` (line 25-30) — `toPacketBufferNode` (32-43) copies `trueLength` bytes and passes it as packet length; façade in §4 must therefore `setTrueLength(bytes.length)` explicitly.
- Offset mutation order differs per method: post-increment byte-at-a-time (`readInt:236-241`, `readUnsignedShortAdd`) vs compute-then-`offset+=2` (`readShort:165-169`) vs `offset+=3` *before* peeking (`readMedium:207-213`). On OOB the resulting cursor differs per method — Rust cursor must transliterate statement order per method.
- `readLengthByte` (136-142) **peeks** `offset-1`, does not advance; `readLengthShort/Int` (186-193, 340-349) return `-1` without advancing when `offset<2/<4`, else rewind `offset-=len+2/+4` (may go negative → next read faults).
- `writeLengthByte` (459-467): `trueLength++` **before** range check (out-of-range still counts). `writeLengthShort` (492-501) `+=2` before check; `writeLengthInt` (573-583) `+=4`, checks only `<0`.
- `writeCESU8` (599-620): `trueLength += 4` fixed → `trueLength` ends **3 more** than bytes actually advanced (1 leading zero byte is uncounted). No `packets.json` entry uses `writeCESU8` (grep), but transliterate anyway.
- `writeSmartByteShort` (450-457) double-counts (`trueLength++` then nested `writeByte/writeShort` count again). Unused by `doWrite` dispatch.
- `readCESU8` (371-383): non-zero length-prefix byte → `null` without consuming; `encodedLength+offset>capacity → null`.
- `encryptRsa` (65-76) signs `new BigInteger(payload)` (negative if high bit set) and never resets `trueLength`; `decryptRsa` resets only partly. Dead code — do not port.

---

## 3. `packet-map` — GO (`rust/units/packet-map-rs`, PURE + one-time store)

**Java sources covered:** `packets/PacketMapReader.java:1-394` (`get`, `getId`, `get(int)`, `analyze:138-162`, `prettify:72-132`, `createBuffer:222-256`, `doRead:164-220`, `doWrite/doWriteLong/doWriteStr:258-353`), `packets/types/MapEntry.java:1-50`, `PacketEntry.java:1-19`, `PacketDefinition.java:1-17`, resource `packets.json` (1161 lines; versioned duplicates e.g. `OP_EXAMINE_OBJECT` max241/id41 vs min242/id34 at lines 140-159 — `get(name)` filters by `appliesTo(clientVersion)`, `get(id)`/`analyze`/`idToEntryMap` take **first by id ignoring version**).

**Class:** PURE functions over a load-once definition store. Store lives in Rust registry slot 0 (singleton, no handle).

### Call sites that switch implementation (façade signatures unchanged — zero caller edits)

- `src/main/java/com/tonic/mixins/TPacketWriterMixin.java` — ~20 methods, each `PacketMapReader.get("<NAME>")` + `HashMap` args + `PacketMapReader.createBuffer(entry,args).toPacketBufferNode(client)` + `addNodeSwitch(...)`: `clickPacket:116-121`, `widgetActionPacket:128-134`, `widgetActionSubOpPacket:139-148`, `widgetDragPacket:155-163`, `resumeCountDialoguePacket:170-173`, `resumeCountDialogueLongPacket:~178`, `resumePauseWidgetPacket`, `resumeObjectDialoguePacket`, `walkPacket:~210`, `setHeadingPacket`, `widgetTargetOnGameObjectPacket`, `widgetTargetOnNpcPacket`, `widgetTargetOnPlayerPacket`, `resumeStringDialoguePacket` (passes `length=text.length()+1`, `var7=text`), `objectActionPacket:310-314`, `groundItemActionPacket:~330`, `playerActionPacket`, `npcActionPacket`, `widgetOnWidgetPacket`, `widgetOnGroundItemPacket`. **This mixin stays Java** (injected into game `PacketWriter`; also owns injected RSA `key/modulus` fields :26-27 and `addNodeHook`).
- `api/.../pathfinder/recorder/TransportRecorder.java:146` `PacketMapReader.analyze(event.getFreshBuffer())` (guarded: only when recording+session active+id matches, :141-160), `:431` `getId(RESUME_PACKET)`.
- `base-api/.../events/PacketSent.java:73` `get("OP_MOUSE_CLICK")` (cached in static `MOUSE_CLICK`), `:103` `prettify` via `toString()`; `PacketReceived.java:71` `prettify` via `toString()` (then `dispose()`).
- `services/mouserecorder/MousePacketEncoder.java:42` `getId("OP_MOUSE_MOVEMENT")` → id 19 (`packets.json:1094-1101`, reads/writes empty).

**Deleted after cutover (in `PacketMapReader` only):** `doRead`, `doWrite`, `doWriteLong`, `doWriteStr`, `isParsableAsNumber`, the stream-filter in `analyze`. **Kept Java:** `fillMaps()` Gson parse + `defs`/`idToEntryMap` + `System.out.println("Loaded N packet definitions.")` + IOException→`System.err.println(...); System.exit(0)` (lines 369-393, incl. the unreachable `defs=new ArrayList<>()` after `exit`); `get(String)` version filter, `get(int)`, `getId(String)` over the Java cache (no JNI — lookups are already O(1)-ish after caching and `TPacketWriterMixin` calls `get` per action); `prettify` **formatting** (widget/item/object name resolution needs `StaticIntFinder` + `Static.getVitaConfig().shouldLogNames()`, default `true`, `ClientConfig.java:79-82`); `MapEntry/PacketEntry/PacketDefinition` classes verbatim.

### Bridge (`com.tonic.nativebridge.NativePackets`) + Rust (`port.rs`)

Façade `fillMaps()` parses JSON in Java exactly as today, then flattens once and calls `load`. Flattening (index = `defs` order):
`names[i], packetFields[i], packetIds[i], packetLengths[i], minVersions[i]` (`Integer.MIN_VALUE` if null — equivalent under `appliesTo`), `maxVersions[i]` (`MAX_VALUE` if null), `argsFlat/readsFlat/writesFlat` with `int[]` offset arrays of length `n+1`.

```java
public static native void load(String[] names, String[] packetFields, int[] packetIds, int[] packetLengths,
    int[] minVersions, int[] maxVersions,
    String[] argsFlat, int[] argOffsets, String[] readsFlat, int[] readOffsets, String[] writesFlat, int[] writeOffsets);
// Object[] = {Integer found(0/1), String entryName, String[] argNames, long[] values, Integer errorKind, Integer errorCursor}
//   errorKind: 0=none, 1=cursor out-of-bounds. values aligned with ALL reads (incl. literal-number args).
public static native Object[] analyzeRaw(int packetId, byte[] payload, int startOffset);
// Object[] = {Integer packetId, byte[] payloadBytes, Integer trueLength, Integer errorKind, String errorArg}
//   errorKind: 0=ok, 1=capacity out-of-bounds, 2=NumberFormatException (literal overflow), entryIndex<0 handled façade-side
public static native Object[] createBuffer(int entryIndex, byte[] argKinds, int[] intValues, long[] longValues, String[] stringValues);
```
`argKinds` aligned with `entry.getWrites()` order (façade loops `i<writes.size()`, `name=entry.getArgs().get(i)` — `IndexOutOfBoundsException` from a short `args` list reproduces in Java before JNI): `0`=absent (`args.get==null`), `1`=`Integer`, `2`=`Long`, `3`=`String`, `4`=other non-null type (e.g. `Boolean` → **writes nothing**, and suppresses the literal fallback — the original `instanceof` chain, `PacketMapReader.java:227-255`).

```rust
pub struct Entry { pub name:String, pub field:String, pub id:i32, pub length:i32,
    pub min_version:i32, pub max_version:i32, pub args:Vec<String>, pub reads:Vec<String>, pub writes:Vec<String> }
pub struct PacketStore { pub entries:Vec<Entry>, pub first_by_id:HashMap<i32,usize> } // insert-if-absent (first wins, = idToEntryMap merge (e1,e2)->e1)
pub fn load(store:&mut PacketStore, names:&[String], fields:&[String], ids:&[i32], lengths:&[i32],
    mins:&[i32], maxs:&[i32], args_flat:&[String], arg_off:&[i32],
    reads_flat:&[String], read_off:&[i32], writes_flat:&[String], write_off:&[i32]);
pub enum AnalyzeOutcome { NotFound, Ok{ name:String, args:Vec<String>, values:Vec<i64> },
    OutOfBounds{ cursor:i32, values:Vec<i64> } } // values = reads completed before fault
pub fn analyze(store:&PacketStore, packet_id:i32, payload:&[u8], start_offset:i32) -> AnalyzeOutcome;
pub enum CreateOutcome { Ok{ packet_id:i32, bytes:Vec<u8>, true_length:i32 },
    OutOfBounds{ index:i32 }, BadLiteral{ arg:String } }
pub fn create_buffer(store:&PacketStore, entry_index:usize, kinds:&[u8], ints:&[i32], longs:&[i64], strs:&[String]) -> CreateOutcome;
```
JNI layer: `load` rebuilds store (idempotent; called once per `fillMaps`; `fillMaps` is only called when `defs==null` in `get()` paths — façade additionally must call it if `defs` was set by seam/other path: spec — façade calls `NativePackets.load` at end of *every* successful `fillMaps`, and `analyzeRaw/createBuffer` façades call `fillMaps()` first exactly where originals do (`get()==null` checks)). Store mutated only by `load`; reads via `RwLock` read-lock (or `Mutex` — actions are client-thread + packet-thread; use `RwLock<PacketStore>` in registry).

**Data layouts / payload extraction (façade):**
- `analyze(buffer)`: copy `capacity` bytes (`payload.getBytes(0,new byte[capacity])`), `startOffset=buffer.getOffset()`. On `Ok`: build `PacketDefinition(name,buffer)`, put only non-parsable args into map (in read order; `HashMap` — order unobservable), `buffer.setOffset(0)`. On `NotFound`: return `null` (offset untouched). On `OutOfBounds`: `buffer.setOffset(errorCursor)` then throw `IndexOutOfBoundsException` — preserves the original partial-advance cursor (original propagates Netty's exception mid-loop without reset).
- `prettify(buffer)`: façade keeps ALL original formatting. It calls `analyzeRaw`; `found==0` **or** name `OP_MOUSE_MOVEMENT` → `"[UNKNOWN("+id+")] "+buffer` with **no offset reset** (original :78-84). Else format per original loop: parsable args read-and-discarded (façade discards by name check, values already consumed in Rust); `num==65535 → -1` (**prettify only, not analyze**); if `shouldLogNames()` (re-read per arg, as original :104): arg-lowercase contains `widgetid` → `StaticIntFinder.find(InterfaceID.class,(int)num)`, `itemid` → `ItemID`, name starts `OP_GAME_OBJECT_ACTION_` && arg `equals("identifier")` → `ObjectID`; append `"<arg>=<nameOrNum>, "` (null name appends literal `null`). Success path ends `buffer.setOffset(0)`. Note `buffer.toString()` hex uses `trueLength` — for received/sent buffers built from `byte[]` that is `0`, so UNKNOWN suffix is empty (preserve by not touching `PacketBuffer`).
- `createBuffer(entry,args)`: resolve `entryIndex` via façade `IdentityHashMap<MapEntry,Integer>` built in `fillMaps`; fallback (externally constructed entry): first index equal by Lombok `equals` on name+packet+args/reads/writes, else `IllegalArgumentException("Unknown MapEntry: "+entry.getName())` (documented deviation; no repo caller does this). Build parallel arrays looping `writes` order. On `Ok`: construct transport buffer as `new PacketBuffer(packetId, payloadBytes)` then `setTrueLength(trueLength)`, `setOffset(payloadBytes.length)` (original offset = bytes written; `trueLength` may differ per §2 quirks — e.g. `writeCESU8` +3, `writeLength*` pre-counts). This yields identical `toPacketBufferNode` behaviour. On `OutOfBounds` → throw `IndexOutOfBoundsException`; on `BadLiteral` → `new NumberFormatException("For input string: \"<arg>\"")` (original `Integer.parseInt` at :249).

**Rust read/write transliteration spec (the core):** internal `Cursor{buf:&[u8], offset:i32}` with `get_byte(idx:i32)->Result<u8,Oob>` checking `0<=idx<buf.len()`; each `read_*` mirrors the Java method statement-for-statement including where `offset` mutates (§2). `doRead` dispatch by exact method-name match (`PacketMapReader.java:164-220`), including: `readShort→readUnsignedShort`, `readShortAdd→readUnsignedShortAdd`, `readShortLE→readUnsignedShortLE`, `readShortAddLE→readUnsignedShortAddLE`; `readFloat→(int)Float.intBitsToFloat(readInt())` with Java float→int semantics (trunc, saturate, NaN→0 — Rust `as i32` on f32 matches since 1.45 saturation, but NaN→0 must be explicit); `readBoolean*→1/0`; **string reads and unknown names → `-1`, cursor does not advance** (default arm). `doWrite` dispatch (282-353) likewise; `doWriteLong`: `writeLong`→64-bit BE (two `writeInt`), else truncate `(int)value`; `writeFloat(int)` = Java int→float widening then `Float.floatToIntBits` — **canonicalize NaN to `0x7FC00000`** (Rust `to_bits` preserves payload; int→float never NaN but keep the rule). Capacity for writes = `entry.length==-1 ? 200 : entry.length`; every byte write checks `index<capacity` (deviation: original string encoders write into `payload.array()` slack and may only fault at the terminator `setByte` — same exception class, same call).

**Errors/literals:** absent-arg fallback in Rust: `isParsableAsNumber(args[i])` (optional `-`, then ASCII digits only, non-empty; `-` alone false — :355-367) → `parseInt` (overflow → `BadLiteral`); else `"true"→1`, `"false"→0`; else write nothing (buffer shorter than fixed length — allowed, no padding).

**Threading:** `createBuffer` — client thread (`TPacketWriterMixin` via `Static.invoke`); `analyze/prettify` — packet-writer thread (`addNodeHook→Static.post`, `TransportRecorder` subscriber) and EDT (panel logging). Store is read-only after load ⇒ `RwLock` read path only.

### Seam: `com.tonic.seams.PacketMapSeam` (base-api)
```java
public static String createBuffer(String packetName, int clientVersion, String[] argNames, String[] argKinds, int[] intValues, long[] longValues, String[] stringValues);
public static String analyze(int packetId, byte[] payload);
public static String prettify(int packetId, byte[] payload);
```
`argKinds` ∈ `int|long|string|boolean|absent`. Internally: `PacketMapReader.get()` (triggers `fillMaps`), resolve entry by `name+appliesTo(clientVersion)` (3-line replica of `get(String)` using the seam's version — `get(String)` itself reads live client revision, unavailable headless), build `HashMap<String,Object>` (`boolean→Boolean.TRUE`, `absent→`no put), call original `PacketMapReader.createBuffer(entry,args)`. JSON out (Gson, sorted keys where map-derived): create→`{packetId,trueLength,hex:buffer.toString(),offset,error}`; analyze→`{name,fields:{sorted},offsetAfter,error}`; prettify→`{text,offsetAfter,error}`; error→`{class,message}` (caught `Throwable`, offset captured after catch). Buffer for analyze/prettify built fresh in seam (`new PacketBuffer(id,payload)`, offset set 0).
**Inputs:** Python generator over `base-api/src/main/resources/com/tonic/packets/packets.json`: per entry one create-case (kind by write method: `writeLong→long`, `writeStringCp1252*/writeCESU8→string`, else int; int values cycle `[0,1,-1,127,128,255,32767,65535,2147483647]` indexed by arg position; strings from `["", "hello", "€uro", "Über", "a\u0000b"(absent-case only via boolean/absent), 200-char string]`), one analyze-case (payload = deterministic byte pattern `0x10,0x20,…` truncated/extended to sum of read widths, width table per method, string/unknown reads width 0). Hand cases: `OP_MOUSE_CLICK` exactly as mixin builds it; `OP_WALK` literal `"5"`; `OP_RESUME_STRINGDIALOG` (id 11) string create + analyze (string read → `-1`, no advance); `OP_RESUME_COUNTDIALOG_LONG` `writeLong`; unknown id `9999`; `OP_MOUSE_MOVEMENT` id 19 prettify; truncated payload (each entry cut at 1 byte); oversized string into fixed-length entry; `boolean` kind on a numeric arg; absent middle arg; literal-overflow arg name is impossible from JSON (args are fixed names) — skip `BadLiteral` recording, façade unit-tested only.

---

## 4. `mouse-packet` — GO (`rust/units/mouse-packet-rs`, JVM-DATA handle)

**Sources:** `services/mouserecorder/MousePacketEncoder.java:1-205`, `MousePacketDecoder.java:1-360`, `EncodedMousePacket.java`, `DecodedMousePacket.java` (façades kept).

### Call sites
- Encode: `MouseMovementBuffer.flush()` (`MouseMovementBuffer.java:~285-322`, under its `lock`, on Timer thread or click thread via `forceFlush`) and `MouseRecorderAPI.buildPacket()` (`MouseRecorderAPI.java:178-201`, any caller thread).
- Decode: `base-api/.../model/ui/VitaLiteOptionsPanel.java:896` `MousePacketDecoder.decode(event.getFreshBuffer())` — only when mouse-packet logging/training toggles on; result → `TrajectoryService.getPacketCapture().submitDecodedPacket` (:906).
- Test: `base-api/.../events/PacketSent.java:80` `MousePacketDecoder.test(getBuffer())` inside `isMouse()` — called for **every** sent packet from `TPacketWriterMixin.addNodeHook` (`TPacketWriterMixin.java:69-91` → `onPacketSent`).

**Deleted:** bodies of `MousePacketEncoder.encode/encodeSample/reset` (statics `persistentLastX/Y/Time`, `mousePacket` cache move — cache resolution stays in façade, see below), `MousePacketDecoder.test/decode/decodeSmallDelta/decodeMediumDelta/decodeLargeDelta/decodeXLargeDelta`. **Kept Java:** façade classes + signatures, `EncodedMousePacket`/`DecodedMousePacket`/`DecodedSample` types, `MousePacketEncoder.reset()` semantics (clears last x/y/time only, **not** the cached packet id — original :159-164).

### Bridge (`com.tonic.nativebridge.NativeMouse`) + Rust
```java
public static native long createEncoder();          // state (-1,-1,-1)
public static native void closeEncoder(long handle);
public static native void encoderReset(long handle);
// Object[] = {byte[] payloadOrNull, Integer packetId, Integer consumed, int[] stats{small,medium,large,xlarge}}
public static native Object[] encoderEncode(long handle, int packetId, int[] xs, int[] ys, long[] ts);
// Object[] = {int[] xs, int[] ys, long[] ts, int[] dxs, int[] dys, int[] dticks, String[] types,
 //             Integer avgMillisDelta, Integer remainderMillisDelta, int[] stats4, Integer endOffset}
public static native Object[] decoderDecode(byte[] payload, int startOffset); // throws IndexOutOfBoundsException (throw_new) on OOB
public static native boolean decoderTest(byte[] payload, int startOffset);
```
```rust
pub struct EncoderState { pub last_x:i32, pub last_y:i32, pub last_time:i64 }
pub struct Stats { pub small:i32, pub medium:i32, pub large:i32, pub xlarge:i32 }
pub enum EncodeOutcome { NoPacket, Packet{ payload:Vec<u8>, consumed:i32, stats:Stats } }
pub fn encode(state:&mut EncoderState, xs:&[i32], ys:&[i32], ts:&[i64]) -> EncodeOutcome;
pub struct DecodedSample { pub x:i32, pub y:i32, pub timestamp:i64, pub dx:i32, pub dy:i32, pub dticks:i32, pub kind:&'static str }
pub struct Decoded { pub samples:Vec<DecodedSample>, pub stats:Stats, pub avg:i32, pub remainder:i32, pub end_offset:i32 }
pub fn decode(payload:&[u8], start_offset:i32) -> Result<Decoded, i32>; // Err = faulting cursor index
pub fn test(payload:&[u8], start_offset:i32) -> bool;                    // payload = bytes[0..writerIndex]
```
**Encode contract (transliterate `MousePacketEncoder.encode:33-168`):** façade checks empty → `IllegalArgumentException("Cannot encode empty sequence")` (original :37-40; unreachable via `MouseMovementSequence` ctor which also throws on empty — keep both). Façade resolves/caches `mousePacket` id exactly as original (`PacketMapReader.getId("OP_MOUSE_MOVEMENT")` when cached `-1`; still `-1` → `Logger.error("MousePacketEncoder: Failed to get mouse movement packet ID")`, return `null`). Per point: clamp x,y to `[-1,65534]`; **size check before processing** (`written-3 >= 246` → break, point unconsumed); duplicate (`x==lastX&&y==lastY`, last seeded from state incl. initial `-1,-1`) → consume, don't encode, don't update time; first-ever (`last_time==-1`): `delta=(x,y)`, `deltaTicks=i32::MAX`; else `deltaTicks=((t-last_time)/20) as i32` (Java truncating `/`), `total_millis_delta = wrapping_add(total, ((t-last_time)%20) as i32)` (Java `%` sign-of-dividend). Schemes in order: small `dt<8 && dx,dy∈[-32,31]` → `short(dt<<12 | (dx+32)<<6 | (dy+32))`; medium `dt<32 && dx,dy∈[-128,127]` → `byte(dt+128), short((dy+128) | (dx+128)<<8)`; large `dt<32` → `byte(dt+192), int(absX|(absY<<16))` or `Integer.MIN_VALUE` if either abs `==-1`; xlarge → `short((dt&8191)+57344), int(abs…)` same sentinel. `encodeSample` never fails in original (all paths return `true`) — no failure outcome. Header patched after: byte0=`(2+data_len) as u8`, byte1=`(total_millis_delta/consumed_encoded) as u8`, byte2=`(total%encoded) as u8`. `encoded==0` → `NoPacket` (façade returns Java `null` — preserves `MouseMovementBuffer.flush` drop-all `index=0` branch AND `MouseRecorderAPI.buildPacket` NPE-on-null quirk). Success updates state `(lastX,lastY,lastTime)`. `consumed` counts duplicates+encoded. Façade builds `PacketBuffer(packetId, payload)` + `setTrueLength(payload.length)` (see §2) + `EncodedMousePacket(buffer, consumed, stats)`.
**Decode contract (transliterate `MousePacketDecoder.java:174-360`):** header 3 bytes unsigned; loop while `bytes_read<data_len=total-2` dispatch on first byte `<128/<192/<224/else`; small: `dt=(v>>12)&7, dx=((v>>6)&63)-32, dy=(v&63)-32`, cumulative x/y/time from `(0,0,0)`; medium: `dt=b-128`, dx/dy from next short `∓128`; large/xlarge: **dx=dy=0 always**, abs from packed int unless `==i32::MIN` → `(-1,-1)`; xlarge `dt=((v-57344)&8191)`. Times truncated to tick grid (`last+dt*20`, starts 0 — not wall clock). No length validation in `decode` (OOB → `IndexOutOfBoundsException` via bridge; façade offset stays at entry offset on throw — deviation from original partial advance, unobservable: sole caller uses `getFreshBuffer()` and discards on exception). Façade sets buffer offset to `endOffset` on success (original reads through). Payload slice = `capacity` bytes (Netty `getByte` faults at capacity, not writerIndex).
**Test contract (transliterate :24-168):** pure; `remaining=writerIndex-offset<5→false`; `total∉[2,248]→false`; `avg∉[1,100]||remainder>20→false` (rejects `REFLECTION_CHECK_REPLY`); `remaining<data_len→false`; first-sample size ≤ `data_len`; exact tiling by size class; `1<=samples<=63`. Façade preserves offset by construction (never moves Java cursor) — original restores in `finally`.
**Threading:** encode called under `MouseMovementBuffer.lock` (flush) or unsynchronized (`buildPacket`) — original statics were unsynchronized; JNI layer locks the handle `Mutex` per call. `test/decode` pure functions, no lock.

### Seam: `com.tonic.seams.MousePacketSeam`
```java
public static String encodeFrames(int[] xs, int[] ys, long[] ts, int[] frameStarts);
public static String decode(byte[] payload, int startOffset);
public static String testMouse(byte[] payload, int startOffset);
```
`encodeFrames`: `MousePacketEncoder.reset()` first; per frame slice → `new MouseMovementSequence(points)` → `encode`; JSON `{frames:[{packetId,hex(buffer.toString()),size:buffer.getTrueLength(),consumed:packet.getSamplesEncoded(),stats:[s,m,l,xl]} | {null:true}] ,error}`. `decode`: fresh `PacketBuffer(19,payload)` offset preset; JSON `{samples:[[x,y,t,dx,dy,dt,type]…],avg,remainder,stats,offsetAfter,error}`. `testMouse`: `{result,offsetAfter,error}`.
**Inputs (Python generator):** encode cases — priming frame + target frame (persistent-state reset/duplicate across frames), single point, all-duplicates, first point `(-1,-1)`, out-of-range coords (`-5,70000`), time deltas `0,19,20,21,1000,-40` ms, 200-point ramp (246-byte break, unconsumed tail), large jump (xlarge), sentinel abs `(-1, 500)`; decode/test cases — hand-packed valid packets per scheme (Python packs the 4 schemes), truncated packet, byte-swapped total length, `avg=0`, `remainder=21`, tiling overshoot by 1, 64 samples, empty payload, `startOffset=2` mid-payload.

---

## 5. `trajectory` — GO (`rust/units/trajectory-rs`, JVM-DATA handles)

**Sources:** `trajectory/TrajectoryGenerator.java:1-489`, `DynamicTimeWarping.java:1-137`, `NoiseGenerator.java:1-65`, `TrajectoryMetadata.java:1-129`, `TrajectoryAnalyzer.java:1-92`, `AdaptiveMovementProfile.java:1-137`, `TrajectoryDatabase.java:1-137`, `TrajectoryService.java:1-176`, `TrajectoryPacketCapture.java:1-115`, `TrajectoryGeneratorConfig.java:1-119`, `Trajectory.java:1-42`; `mouserecorder/{MouseMovementBuffer,MouseRecorderAPI,MouseMovementSequence,MouseDataPoint,MovementVisualization,IMouseMovementGenerator}.java` (shells).

**Class:** JVM-DATA. Rust owns: database (records+metadata+`lastUpdateTime`), generator state (RNG, adaptive profile, `lastProfileUpdate`, `lastMovementTimestamp`), persistence bytes. Java shells keep every public signature binary-compatible.

### Call sites (all stay Java, unchanged signatures)
- `ClickManager.java:164` `TrajectoryService.createGenerator()` (refresh every 30s, `getAPI():156-170`), `:129ff` `shouldUseRealisticMovement()` = `TrajectoryService.getDatabase().getTrajectoryCount()>=50`, `generateMovement():180-220` gate chain (`timeSinceLastClick<150` skip, `dist<15` skip, count<50 skip) → `api.getGenerator().generate(...)` → `MovementVisualization.recordMovement` + `movementBuffer.playPath(samples)`. Called on client thread (`click()` wraps `Static.invoke`).
- `VitaLiteOptionsPanel.java:528,532,677` `ClickManager.start/stopMovementSampling()`; `:545,547` `TrajectoryService.start/stopRecording()`; `:896,906` decode+`submitDecodedPacket`.
- `trajectory/ui/TrajectoryTrainerMonitor.java:248,263` `saveToFile()`, `:264` `clearData()`, `:271-272` `getDatabase().getStatistics()`, `:287` `getUnsavedCount()`, `:307` `database.getAllTrajectories()` → visualization (Swing/AWT, stays).
- `trajectory/ui/TrajectorySettingsPanel.java:92` `ConfigFactory.create(TrajectoryGeneratorConfig.class)` + setters (stays; generator reads config **live** per generate — façade snapshots per call, §below).

**Deleted bodies:** `TrajectoryGenerator` generation helpers (`updateAdaptiveProfile, generateBlendWeights, generateInstantJump, calculateTargetSampleCount, downsampleTrajectory/downsampleSpatially, retimeTrajectory, generateNaturalFallback, calculateRapidModeAdjustments, applyNoise`); `DynamicTimeWarping.warp/blend/resample` bodies → façade delegates to native; `TrajectoryDatabase` storage body → façade over Rust handle (`findSimilar` façade computes over snapshot — off production path); `TrajectoryService.saveToFile/loadFromFile` ObjectStream bodies → native save/load + legacy migrator (below).
**Kept Java verbatim (compat shims, not on production path):** `TrajectoryMetadata` (façade `Trajectory` ctor still computes from it), `NoiseGenerator` (its contract is sharing the caller's `java.util.Random` instance identity), `TrajectoryAnalyzer` + `AdaptiveMovementProfile` (operate on façade snapshot; only production caller was the generator, now Rust-internal), `TrajectoryPacketCapture` (counters/flags; `submitDecodedPacket` increments counters even when `addTrajectory` drops `<2` points — :59-95), `MouseMovementBuffer` (Timer sampler thread, 50ms, path playback by wall-clock elapsed, `flush` under `lock` — timing/threading stays Java; only its `MousePacketEncoder.encode` call becomes the §4 façade), `MouseRecorderAPI` (pending-sample queue + visualization classification incl. `Math.sqrt(Math.pow…)` at :119), `MovementVisualization`, `MouseMovementSequence`, `MouseDataPoint` (**`Serializable`, `serialVersionUID=1L` — required by the migrator**), `TrajectoryGeneratorConfig`, `IMouseMovementGenerator`.

### Bridge (`com.tonic.nativebridge.NativeTrajectory`) + Rust
```java
public static native long createDatabase(long nowMillis);
public static native void closeDatabase(long handle);
public static native int databaseCount(long handle);
public static native long databaseLastUpdate(long handle);
public static native void databaseAdd(long handle, int[] xs, int[] ys, long[] ts, long nowMillis); // len<2 → no-op (no lastUpdate change)
public static native void databaseClear(long handle, long nowMillis);
// {Integer total, Double avgDistance, Double avgDuration, Double avgPoints}
public static native Object[] databaseStatistics(long handle);
// {int[] counts, int[] xsFlat, int[] ysFlat, long[] tsFlat, long[] recordedTimes}
public static native Object[] databaseSnapshot(long handle);
// {Integer status(0 ok,1 error), String error, Integer headerCount}
public static native Object[] databaseLoad(long handle, String path, long nowMillis);
// {Integer status(0 ok,1 error), String error, Integer writtenCount}
public static native Object[] databaseSave(long handle, String path);
// {int[] xs, int[] ys, long[] ts}
public static native Object[] dtwWarp(int[] xs, int[] ys, long[] ts, int startX, int startY, int endX, int endY, long startTime);
// {int[] xs, int[] ys, long[] ts}
public static native Object[] dtwBlend(int[] counts, int[] xsFlat, int[] ysFlat, long[] tsFlat, double[] weights);
public static native long createGenerator(long dbHandle, long seed48, boolean hasGaussian, double cachedGaussian, boolean useAdaptiveProfiling);
public static native void closeGenerator(long handle);
public static native void generatorSetSeed(long handle, long seed);
public static native boolean generatorHasAdaptiveData(long handle);
// {int[] xs, int[] ys, long[] ts, String[] logLines}
public static native Object[] generatorGenerate(long handle, int startX, int startY, int endX, int endY, long startTimeMs,
    int[] configInts, double[] configDoubles, String noiseType);
```
Façade reads config **per generate** from the live proxy into fixed arrays (indices are the contract):
`configInts`: `[0]retrievalCount [1]variationAnalysisCount [2]maxSamplesPerMovement [3]movementDurationMs [4]minDistanceForTrajectory [5]maxDistanceForInstantJump [6]rapidModeThresholdMs [7]rapidModeShortDistanceThreshold [8]rapidModeMediumDistanceThreshold [9]useAdaptiveProfiling [10]rapidModeEnabled`;
`configDoubles`: `[0]whiteNoiseSigma [1]correlatedNoiseSigma [2]correlatedNoiseCorrelation [3]blendRandomness [4]instantJumpChance [5]rapidModeSampleReduction [6]rapidModeRandomChance`. Defaults (`TrajectoryGeneratorConfig.java`): `3,5,-,1.5,2.0,0.7,0.3,-,5,250,50,120,0.15,true,true,1800,100,200,0.6,0.0`, `noiseType="NONE"`. **Unused by generator:** `minSimilarity` (filter is hardcoded `0.3` — preserve), `visualizationHistoryCount` (UI only) — not passed.

```rust
pub struct Point { pub x:i32, pub y:i32, pub t:i64 }
pub struct Metadata { pub distance:f64, pub angle:f64, pub duration:i64, pub avg_velocity:f64,
    pub curvature:f64, pub start_x:i32, pub start_y:i32, pub end_x:i32, pub end_y:i32 }
pub fn metadata_from_points(points:&[Point]) -> Metadata;
pub fn compute_similarity(a:&Metadata, b:&Metadata) -> f64;
pub struct Record { pub points:Vec<Point>, pub metadata:Metadata, pub recorded_time:i64 }
pub struct Database { pub records:Vec<Record>, pub last_update_time:i64 }
pub struct Bucket { pub min:f64, pub max:f64, pub avg_samples:i32, pub avg_duration_ms:i32 }
pub struct AdaptiveProfile { pub buckets:Vec<Bucket>, pub analyzed:i32, pub last_analysis_time:i64 }
pub struct Config { pub retrieval_count:i32, pub variation_analysis_count:i32, pub max_samples:i32,
    pub movement_duration_ms:i32, pub min_distance:i32, pub max_instant_jump_dist:i32, pub rapid_threshold_ms:i32,
    pub rapid_short:i32, pub rapid_medium:i32, pub use_adaptive:bool, pub rapid_enabled:bool,
    pub white_sigma:f64, pub correlated_sigma:f64, pub correlated_corr:f64, pub blend_randomness:f64,
    pub instant_jump_chance:f64, pub rapid_reduction:f64, pub rapid_random_chance:f64, pub noise_type:String }
impl Config { pub fn from_arrays(ints:&[i32], doubles:&[f64], noise:&str) -> Config; }
pub struct GeneratorState { pub rng:JavaRandom, pub profile:AdaptiveProfile,
    pub last_profile_update:i64, pub last_movement_timestamp:i64, pub db:Arc<Mutex<Database>> }
pub fn analyze_database(db:&Database, now:i64) -> AdaptiveProfile;
pub fn characteristic(profile:&AdaptiveProfile, cfg:&Config, distance:f64) -> (i32,i32);
pub fn warp(source:&[Point], sx:i32, sy:i32, ex:i32, ey:i32, start:i64) -> Vec<Point>;
pub fn blend(trajs:&[Vec<Point>], weights:&[f64]) -> Vec<Point>;
pub struct GenOutcome { pub points:Vec<Point>, pub log_lines:Vec<String> }
pub fn generate(db:&Database, st:&mut GeneratorState, cfg:&Config,
    sx:i32, sy:i32, ex:i32, ey:i32, start_ms:i64) -> GenOutcome;
pub fn save_vt2(db:&Database) -> Vec<u8>;
pub fn load_vt2(bytes:&[u8], now_ms:i64) -> LoadOutcome; // {records appended in order, header_count:Option<u32>, error:Option<String>}
```
Generator handle owns `Arc<Mutex<Database>>` cloned from the DB handle at `createGenerator`. JNI `generate` locks DB for the whole call (original COW-list concurrent-add semantics differ only for adds *during* a generate — in-repo all DB mutation and generation are client-thread or packet-thread serialized in practice; note as accepted). `createGenerator` performs the original constructor-time `updateAdaptiveProfile()` (analyze iff `useAdaptive && db.last_update_time > 0`).

**`java.util.Random` exact port (in `port.rs`):**
```rust
pub struct JavaRandom { seed48:u64, has_gaussian:bool, cached_gaussian:f64 }
impl JavaRandom {
  pub fn new(seed:i64) -> Self;                       // set_seed
  pub fn from_state(seed48:u64, has:bool, cached:f64) -> Self;
  pub fn set_seed(&mut self, seed:i64);               // (seed ^ 0x5DEECE66D) & (2^48-1); has=false
  fn next(&mut self, bits:i32) -> i32;                // seed=(seed*0x5DEECE66D+0xB)&mask; (seed>>(48-bits)) as i32
  pub fn next_int(&mut self) -> i32;                  // next(32)
  pub fn next_int_bound(&mut self, bound:i32) -> i32; // bound<=0 → panic-free: caller only passes 3; port must still mirror: power-of-two path ((bound as i64 * next(31) as i64)>>31); else loop { bits=next(31); v=bits%bound; if bits-v+(bound-1)>=0 break } with wrapping i32 arithmetic
  pub fn next_double(&mut self) -> f64;               // (((next(26) as i64)<<27)+next(27) as i64) as f64 * (1.0/9007199254740992.0)
  pub fn next_gaussian(&mut self) -> f64;             // cached path; else polar: u1,u2∈next_double()*2-1, s=u1²+u2² loop while s>=1||s==0; m=sqrt(-2*ln(s)/s); cache=u2*m; return u1*m
}
```
Façade seeding: 1-arg ctor `TrajectoryGenerator(db)` (sole production path, via `TrajectoryService.createGenerator`) passes `seed48 = (System.nanoTime() ^ 0x5DEECE66DL) & ((1L<<48)-1)`, `has=false` — original `new Random()` is nondeterministic (seedUniquifier), so any high-entropy seed is behaviorally equivalent; recording always seeds explicitly. 3-arg ctor `(db, Random, cfg)` (binary-compat): reflectively read `Random.seed` (`AtomicLong.get()` = current 48-bit state), `haveNextNextGaussian`, `nextNextGaussian` at construction (JDK 11 classpath: works, may warn) and transfer ownership to Rust; later external draws on that instance are invisible (no repo caller relies on sharing). `setSeed(long)` façade → `generatorSetSeed`. **Draw order inside `generate` is contractual:** (1) rapid-mode `nextDouble` only if enabled && `lastMovementTimestamp!=0` && not rapid-by-time && `rapidRandomChance>0`; (2) instant-jump `nextDouble` only if `distance<=maxInstantJumpDist`; (3) instant-jump path `nextDouble<0.7`; (4) blend weights `count`×`nextDouble` (skipped entirely when count==1); (5) noise per point: white = `gaussX,gaussY`; correlated = `gaussX` then `gaussY` (expression order, `NoiseGenerator.java:54-55`); (6) `calculateTargetSampleCount`: `nextInt(3)-1`, plus second `nextInt(3)-1` iff rapid-adjusted; (7) fallback `nextInt(3)`.

**Generation transliteration (from `TrajectoryGenerator.java`):** `updateAdaptiveProfile` first; `distance=sqrt(dx²+dy²)` with **wrapping i32** `dx*dx+dy*dy` then widen (Java int overflow semantics — matters only for absurd coords, seam edge); print-log line 1 always: `RAPID MODE: distance=%.1f, timeDelta=%dms, adjustedMaxSamples=%d, adjustedJumpChance=%.2f` (**returned in `log_lines`, façade `System.out.println`s each** — Rust must not print directly, seam stdout capture depends on it); set `lastMovementTimestamp=startMs` *after* computing adjustments (adjustments read the *previous* value); instant paths in order (`distance<minDistance` → instant, no draw; jump-chance draw → instant); empty DB / no-similar → `generateNaturalFallback` (linear points `t=0` timestamps then retime); else query metadata with `expectedDuration = adjustedMax>0 ? (int)(avgDuration*rapidReduction) : avgDuration`, `findSimilar(query, variationAnalysisCount)` (**filter `score>0.3` hardcoded, stable descending sort by `-score`, limit** — NaN scores drop out at filter; ties keep insertion order: Rust `sort_by` stable, compare `b.score.partial_cmp(a)` with NaN-filtered input), blend first `retrievalCount` (negative `retrievalCount` with non-empty similar → `IndexOutOfBoundsException` façade-side), warp each, weights, blend, noise (`WHITE`/`CORRELATED` via ASCII case-insensitive compare — Java `equalsIgnoreCase` Unicode edge noted, values come from a fixed dropdown), target-count (low-complexity subset `curvature<0.3 && density<0.05` recomputes base as `min(configuredMax, observedAvg)` integer division), downsampleSpatially (arc-length, closest-index search **excludes first and last points**, strict `<` keeps first on tie; zero-length fallback uses `Math.round`), retime (`(long)(progress*targetDuration)` truncating). Log lines, in order: RAPID MODE (always); `FALLBACK: Empty database - no trajectories available` / `FALLBACK: No similar trajectories found for distance=%.1f, from (%d,%d) to (%d,%d)`; `  → Final samples=%d` / `  → Instant jump samples=%d` / `  → Fallback samples=%d`. Formatting `%.1f/%.2f` must be produced in **Java façade** (`String.format` default locale) — Rust returns structured log events? Zero-decision simplification: Rust returns the fully formatted strings using Rust formatting **only** for the integer parts and computes `distance=%.1f` via `format!("{:.1}", distance)` — rounding mode both round-half-up on the exact binary value? Java `Formatter` uses `HALF_UP` on decimal representation; Rust `{:.1}` rounds-half-to-even on exact value. Boundary differs. Safer: `log_lines` carry raw values as separate `String[]` built by façade from a `double[] logDoubles` + `long[] logLongs` + `int[] logKinds`… — over-engineering. **Decision:** Rust returns formatted lines; façade prints verbatim. Seam gate compares lines; any `%.1f` half-boundary mismatch surfaces there and is fixed by mimicking HALF_UP (add `0.05` trick is wrong — use decimal string via `format!("{:.15}",…)`) — flagged as the one known-risk formatting divergence.

**Analyzer/profile transliteration:** buckets `{0,50,100,150,200,300,500,MAX}` (7); skip `samples<1 || duration<10`; `addSample(sampleCount,(int)duration)` (i64→i32 wrap); bucket qualifies at `count>=3`; `avgSamples=round(avg)` clamp `[1,10]`, `avgDuration=round` clamp `[50,800]`; `trajectoriesAnalyzed=total` even if no bucket qualifies; `<20` trajectories → empty profile. `characteristic`: first bucket containing distance (disjoint ⇒ order-free, unlike original `HashMap` iteration), else fallback `(cfg.max_samples, cfg.movement_duration_ms)` read from *current* config snapshot.

**Similarity/metadata transliteration:** `fromPoints`: `<2` points → all-zero metadata (zeros incl. start/end 0,0); `angle=atan2(dy,dx)`, `avgVel=duration>0?dist/duration:0`; curvature = mean `|normalizeAngle(a2-a1)|` over interior points (`atan2` per segment; `normalizeAngle` while-loops vs `±π`). Query metadata curvature `0`. `computeSimilarity`: `distanceRatio<0.5→0.0` (NaN ratio propagates — both distances 0 ⇒ NaN ⇒ filtered by `>0.3`); `angleScore=1-|normDiff|/π`; `curvatureScore=max(0,1-|Δ|)`; velocity default `0.5` unless both `>0`; weights `0.4/0.35/0.15/0.1`.

**DTW transliteration:** `warp`: `<2` source → `[(targetStart,t0),(targetEnd,t0+100)]`; scale/rotation via `sqrt`/`atan2`, `timeScale` is literally `1.0` both branches (dead ternary, :43); per point `rotated = R·rel`, `(int)Math.round(rotated*scale)`; last point replaced with exact `(targetEndX,targetEndY,warpedTime)`. `blend`: empty→`[]`, single→copy; resample each to `maxLength` (index-linear, `(int)Math.round` xy, `(long)` time — `(long)(t1*(1-f)+t2*f)` truncates); weighted sums in `double` (time accumulated as `double`, final `(long)` trunc). `Math.round(double)` helper (shared): `NaN→0`, else `(long)floor(x+0.5)` saturated, then `as i32` wrapping for the `(int)` casts.

**Persistence — migration + new format (Rust owns):**
- Paths (façade resolves from `Static.VITA_DIR` = `user.home/.runelite/vitalite`, `Static.java:22-23`): legacy `…/data/trajectories.dat`, new `…/data/trajectories.vt2`.
- Façade `TrajectoryService.loadFromFile()` (static init, unchanged triggers): if `.vt2` exists → `databaseLoad`; success ⇒ `lastSavedCount=headerCount`; error ⇒ `Logger.error("Failed to load trajectories: "+error)`, DB keeps whatever `load_vt2` appended before the fault (mirrors original clear-then-partial). Else if `.dat` exists → **legacy migrator (Java, retained)**: `databaseClear(now)`, then existing loop verbatim (`readInt` count; per record `(List<MouseDataPoint>)readObject()`; flatten → `databaseAdd(xs,ys,ts,now)` per record) with catch `IOException|ClassNotFoundException` → same error log (partial records stay; `ClassCastException` still propagates as original). On full success: `lastSavedCount=count`, then best-effort `databaseSave(vt2)` (failure logs `Failed to save trajectories: …`, in-memory DB unaffected, `.dat` left untouched for rollback; `.vt2` is authoritative thereafter when present). Neither exists → `Logger.info("No trajectory data file found")`.
- `saveToFile()` façade unchanged shape: submit to existing single-thread executor; inside, snapshot count via `databaseSave` return (Rust writes current DB under lock and returns written count; façade sets `lastSavedCount` only on success — original set it after the write loop). AutoSave `Timer` (30s, only if count>0) and `clearData()` (clears memory + `lastSavedCount=0`, **no file write** — cleared DB never overwrites file on timer; quirk preserved) stay Java.
- **`.vt2` layout (all little-endian):** magic `56 54 32 00` (`"VT2\0"`), `u32 version=1`, `u32 count`; per record: `u32 npoints`, then `npoints × {i32 x, i32 y, i64 timestampMillis}` (16 B/pt). Metadata/`recordedTime` not stored (recomputed on load; `recordedTime := nowMillis` param, as original `addTrajectory` stamps load time). Trailing bytes ignored; truncated record → error after appending complete prior records; bad magic/version → error, nothing appended (original analog: stream failure before count). Save = write `path+".tmp"` (create parent dirs in Rust), `sync_all`, rename-replace over `path` (atomicity is new-format only; normal-path bytes exact).

### Seam: `com.tonic.seams.TrajectorySeam`
```java
public static String generateSeries(int[] dbCounts,int[] dbXs,int[] dbYs,long[] dbTs,
  int[] callStartX,int[] callStartY,int[] callEndX,int[] callEndY,long[] callStartTimes,
  int[] addCountsPerCall,int[] addXs,int[] addYs,long[] addTs,
  long seed,int[] configInts,double[] configDoubles,String noiseType);
public static String findSimilar(int[] dbCounts,int[] dbXs,int[] dbYs,long[] dbTs,
  int qStartX,int qStartY,int qEndX,int qEndY,long qDuration,int limit);
public static String analyzeProfile(int[] dbCounts,int[] dbXs,int[] dbYs,long[] dbTs,
  int[] configInts,double[] configDoubles,String noiseType,double[] probeDistances);
public static String dtwWarp(int[] xs,int[] ys,long[] ts,int sx,int sy,int ex,int ey,long t0);
public static String dtwBlend(int[] counts,int[] xs,int[] ys,long[] ts,double[] weights);
public static String generateFromLegacyFile(String datPath,int sx,int sy,int ex,int ey,long startMs,
  long seed,int[] configInts,double[] configDoubles,String noiseType);
```
`generateSeries` internal: build `TrajectoryDatabase` via `addTrajectory` per record; config via manual `java.lang.reflect.Proxy` over `TrajectoryGeneratorConfig` backed by an in-memory map seeded from the arrays (**not** `ConfigFactory` — that persists to `~/.runelite/vitalite/TrajectoryGenerator` via `ConfigManager`); `new TrajectoryGenerator(db,new Random(seed),cfg)`; per call capture `System.out` (swap `PrintStream`(UTF-8 `ByteArrayOutputStream`), restore in `finally`); apply between-call adds (`addCountsPerCall[k]` records from the flat add-arrays, consumed in order). JSON: `{calls:[{points:[[x,y,t]…],stdout:[lines]}],error}`. `findSimilar`: JSON `{indices (via getAllTrajectories().indexOf — identity, `Trajectory` has no `equals`), scores}`. `analyzeProfile`: `{hasData,analyzed,probes:[[avgSamples,avgDurationMs]…]}`. `generateFromLegacyFile`: `ObjectInputStream` walk (seam-local replica of migrator), error JSON if file absent.
**Inputs (Python generator):** synthetic DB (~80 records: straight lines across distance buckets 10–600px, quadratic-curve paths, jittered paths; durations 50–900ms; point counts 2–60; timestamps monotonic + some equal-timestamp records), calls: distance `0, 49, 50, 119, 120, 121, 400`; same-ms successive calls (rapid mode + negative/zero delta); call 5s later; start==end. Config cases: defaults; `WHITE σ=1.5`; `CORRELATED σ=2,ρ=0.7`; `noiseType="BOGUS"`; `σ=0`; `blendRandomness=0` and `=1`; `instantJumpChance=0` and `=1`; `rapidRandomChance=0.5`; `maxSamples=2`; `<20`-record DBs (analyzer fallback); 1-record DB; record with 1 point (dropped by `addTrajectory`); `variationAnalysisCount=1`. Real-data walk: run `generateFromLegacyFile` against `~/.runelite/vitalite/data/trajectories.dat` where present (recording-machine dependent; synthetic cases are the gate baseline).

---

## 6. What stays Java in scope (one line each)

- `util/TextUtil.java` (all) — per-string codec + SDK string helpers; JNI crossing not amortized (§1).
- `packets/PacketBuffer.java`, `ByteBufferPool.java` — per-field Netty cursor + transport shell (§2).
- `packets/PacketMapReader.java` façade (`fillMaps/get/getId/prettify` formatting) — Gson parse/failure behavior (`System.exit(0)`) + `StaticIntFinder` name resolution are Java-bound.
- `events/PacketSent.java`, `PacketReceived.java` — singleton-reuse events, lazy buffer lifecycle, `isMouse` id caching.
- `mixins/TPacketWriterMixin.java`, `TBufferMixin.java`, `TPacketBuffer{,Node}Mixin`, `TClientMixin` — bytecode injected into game classes; direct `array/offset` access.
- `services/ClickManager.java` — AWT `Point/Shape/Rectangle`, `Static.invoke` client-thread dispatch, config proxy, `MouseMovementBuffer` playback; its own `Random`/`Math.random` (`:103,112,117,119,121,124,294,295,387,388`) only picks ephemeral click/entry points (unrecorded, stays Java).
- `services/ClickStrategy.java`, `ClickPacket/ClickPacket.java` (`ZonedDateTime.now(systemDefault)`; `toString` substring quirk), `ClickPacket/ClickType.java` — trivial enums/value type with AWT `Color`.
- `mouserecorder/MouseMovementBuffer.java` — 50ms `Timer` sampling thread, wall-clock path playback, flush thresholds.
- `mouserecorder/MouseRecorderAPI.java`, `IMouseMovementGenerator.java`, `MouseMovementSequence.java`, `MouseDataPoint.java`, `MovementVisualization.java` — queues/AWT overlay/Serializable façade types.
- `trajectory/TrajectoryPacketCapture.java` — atomic counters + recording flag over decoded packets.
- `trajectory/TrajectoryService.java` façade — static-init load order, 30s autosave `Timer`, single-thread save executor, logging (persistence *bytes* move to Rust).
- `trajectory/{Trajectory,TrajectoryMetadata,NoiseGenerator,TrajectoryAnalyzer,AdaptiveMovementProfile}.java` — retained Java bodies for SDK compat (production generator path no longer calls them; `NoiseGenerator`'s caller-`Random` identity is the contract).
- `trajectory/ui/**`, `model/ui/VitaLiteOptionsPanel.java` (packet/trajectory sections), `api/.../ClickVisualizationOverlay.java`, `api/.../pathfinder/recorder/TransportRecorder.java` — Swing/AWT/EventBus shells; call façades unchanged.
- All `api/**` `ClickManager.click(...)` callers (`NpcAPI:71,PlayerAPI:64,TileItemAPI:189,TileObjectAPI:43,63,90,119,GameAPI:157,175,MovementAPI:123,DialogueAPI:217,EquipmentAPI:204,GrandExchangeAPI:128,WidgetAPI:76,92,163,183,229,247,291,336`, `ClickManagerUtil`/`BankBuilder`/`WalkerPath` `queueClickBox/clearClickBox`) — façade signature unchanged, zero edits.

## 7. Math / Random inventory in trajectory code (exact)

No `Math.exp/log/pow` anywhere under `trajectory/**` (grep: no matches).
- `TrajectoryGenerator.java`: `Math.sqrt:74` (distance), `:296` (segment length); `Math.round:309`; `random.nextDouble:92` (jump chance, short-circuited), `:175` (blend weights), `:194` (instant 70%), `:450` (rapid random chance); `random.nextInt(3):246,253,396`.
- `DynamicTimeWarping.java`: `Math.sqrt:33,34`; `Math.atan2:38,39`; `Math.cos:52`, `Math.sin:52,53`; `Math.round:55,56,105(x,y),128,129`.
- `NoiseGenerator.java`: `random.nextGaussian:30,31,54,55`; `Math.round:33,34,60,61`; `Math.sqrt:54,55` (`sqrt(1-ρ²)`).
- `TrajectoryMetadata.java`: `Math.sqrt:52,72`; `Math.atan2:53,73,113,114`.
- `TrajectoryAnalyzer.java`: `Math.round:54,55`.
- `AdaptiveMovementProfile.java`, `TrajectoryDatabase.java`, `TrajectoryService.java`, `TrajectoryPacketCapture.java`, `Trajectory.java`, `TrajectoryGeneratorConfig.java`: none.
- Adjacent (stays Java): `MouseRecorderAPI.java:119` `Math.sqrt(Math.pow(…,2)+Math.pow(…,2))`; `ClickManager.java:103` sqrt, `nextInt:112,117,119,121,124`, `Math.random:294,295,387,388`. The only `log` in the ported path is inside JDK `Random.nextGaussian` (see §5).

**Principal faithfulness traps:** wrapping-i32 `dx*dx+dy*dy` before widening; `Math.round` = `floor(x+0.5)` with NaN→0 + saturation (≠ Rust `round()` which is half-away-from-zero but identical for `floor(x+0.5)` except huge/NaN — implement helper); `(int)` narrowing wraps; Java `/` and `%` truncate toward zero; `HashMap` iteration (packet-def map, args maps, adaptive profile) is unobservable *only* because lookups are by key and profile buckets are disjoint — do not infer order elsewhere; `sin/cos/atan2` and `Math.log` (in `nextGaussian`) are **not guaranteed bit-identical** between HotSpot intrinsics and Rust/libm (≤1 ulp; observable only if a `round()` lands exactly on `.5`) — `sqrt` is IEEE-exact; gate will catch occurrences, fix would be fdlibm ports of `sin/cos/atan2/log` (not preemptively specified); `String.toLowerCase()` default-locale in prettify stays Java-side; UTF-16 code-unit semantics for all string writes; Java-serialized legacy file readable only from Java (migrator retained).

---

### Critical Files for Implementation
- `base-api/src/main/java/com/tonic/packets/PacketMapReader.java` — façade to rewrite (native-backed `analyze/createBuffer`, kept `fillMaps/get/prettify` formatting); `doRead/doWrite` tables are the Rust transliteration spec.
- `base-api/src/main/java/com/tonic/services/mouserecorder/trajectory/TrajectoryGenerator.java` — generation/RNG/rapid-mode logic to port verbatim into `trajectory-rs`, incl. stdout lines and draw order.
- `base-api/src/main/java/com/tonic/services/mouserecorder/trajectory/TrajectoryService.java` — persistence façade: `.dat`→`.vt2` migration, autosave/lastSavedCount quirks, static-init order.
- `base-api/src/main/resources/com/tonic/packets/packets.json` — definition store source for `packet-map` load flattening and the recording-input generator.
- `base-api/src/main/java/com/tonic/packets/PacketBuffer.java` — cursor/`trueLength` semantics transliterated in Rust and preserved by the Java transport shell.