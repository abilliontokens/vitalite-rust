# VitaLite → Rust contract specs: pathfinder scope

Base paths (shortened below): `P=api/src/main/java/com/tonic/services/pathfinder/`, `U=api/src/main/java/com/tonic/util/`, `R=api/src/main/java/com/tonic/api/game/reach/`, `RES=api/src/main/resources/com/tonic/services/pathfinder/`. All citations are `path:line` in the current tree.

## Global facts

### When/where maps load today

- `Walker.<clinit>` loads **both** maps sequentially on the first-touch thread: `collisionMap = GlobalCollisionMap.load(); objectMap = ObjectMap.load();` inside `catch (Exception)` that logs `[Pathfinder] Failed to load collision map: ` + prints stack trace, leaving both fields null forever on failure — `P/Walker.java:29-37`. Class-init lock serializes first touch; any thread touching `Walker.getCollisionMap()/getObjectMap()/walkTo/...` can be that thread.
- Intentional preload: a `ThreadPool.submit` worker waits for `LOGIN_SCREEN` then calls `Walker.getObjectMap()` (triggering the whole clinit) — `api/src/main/java/com/tonic/services/GameManager.java:443-451`. Nothing else forces eager load.
- Transports load synchronously in the `GameManager` constructor: `TransportLoader.init()` — `GameManager.java:436`; it reads `transports.json` via `Walker.class.getResourceAsStream` and `CodeTransports.load(...)`, then swaps the volatile graph whole — `P/transports/TransportLoader.java:40-63`.
- Build work (gzip transcode / varint decode) happens on the clinit thread inside `SharedMapFile.open(...)` only when the shared file is incomplete — `P/SharedMapFile.java:62-115`.

### Every Java consumer outside this scope (rewire list)

`GlobalCollisionMap` / `Walker.getCollisionMap()`:

| Consumer | Site | After cutover |
|---|---|---|
| `GameManager` headless accessor lambda `(x,y,plane) -> collisionMap.all(...)` installed every satisfied `GameTick` | `GameManager.java:585,594-597` | Keep lambda; it now hits the scalar native façade. Optional batch rewire below. |
| `GameManager` preload touch | `GameManager.java:450` | Keep (forces façade `load()`), or drop once Rust pre-JVM build is guaranteed. |
| `Location.getSurroundingPoints` (both overloads) | `U/Location.java:96,107,127,139` | Switch to `walkableBatch` (unit `collision-map` §3). |
| `ActorPathing.cantStep` scalar `map.all` | `U/ActorPathing.java:290-296` | Keep scalar façade call (few calls per dumb-path). |
| `RecordingSession.isWalkable` (recorder, read-only scope) | `P/recorder/RecordingSession.java:258-259` | Keep façade; null-map ⇒ walkable=true quirk preserved by façade returning null map. |
| `HeadlessMapPanel.redrawMap` per-tile `collisionAccessor.getFlags` (base-api) | `base-api/.../headless/HeadlessMapPanel.java:502` (accessor type :106-108; setter :308-312) | Unchanged interface; fed by `GameManager.java:597` lambda. Scalar native per repainted tile. |
| `LocalCollisionMap.all` global branch (`x<6000`) | `P/local/LocalCollisionMap.java:46-49` | Keep façade call (stays-Java unit, below). |

`ObjectMap`: **no query consumers anywhere** — `getObjects/hasObjects` have zero call sites in `api/`, `src/`, `plugins/`, `base-api/` (grep `\.getObjects\(|\.hasObjects\(` = no matches). Only the load touch at `GameManager.java:450` and the `Walker` field/getter `P/Walker.java:42`. Port exists for public-API completeness only.

`Pathfinder` / `WalkerPath`: direct `new Pathfinder(...)` only at `P/model/WalkerPath.java:247`. `IPathfinder` implementers: only `Pathfinder` (`P/impl/Pathfinder.java:27`). `WalkerPath.get/...` consumers keep working unchanged because `WalkerPath` stays Java: `data/locatables/BankLocations.java:107,153`, `queries/ShopQuery.java:442`, `GameManager.java:741,766`, `services/HeadlessMapInteraction.java:105`, `util/handler/HandlerBuilder.java:235,267,294,327`, sailing `P/sailing/ClientSeaWorld.java:284` (out of scope, unchanged).

Threading today: planning runs off the client thread (`WalkerPath.plan` called from plugin/`ThreadPool` threads; replans from the client thread are offloaded via `ThreadPool.submit` — `WalkerPath.java:247-249` construction, repath offload in `WalkerPath.java:838-855` region), while `LiveLayer.of(Client)` and `TransportAvailability.of/evaluate` hop to the client thread via `Static.invoke` (`WalkerPath.java:241-265`, `P/transports/TransportAvailability.java:33-55`), and `LiveLayer.of` javadoc mandates client thread (`P/impl/LiveLayer.java:66-70`).

---

## Unit: `shared-map-file` (own crate, PRE-JVM; no JNI domain of its own)

Decision: **separate Rust crate** `rust/units/shared-map-file-rs`, depended on by `collision-map-rs` and `object-map-rs`. It has no production Java bridge class; the two map natives own their `open` calls. A recording seam (below) pins its semantics.

### 1. Sources covered

`P/SharedMapFile.java` whole: `open/buildAndMap/build/slice/isComplete/removeStale/resourceKey/Output`.

### 2. Call sites / Java deletion

- Only callers today: `GlobalCollisionMap.load` (`P/collision/GlobalCollisionMap.java:83`) and `ObjectMap.load` (`P/objects/ObjectMap.java:122`). Both move into Rust.
- Delete `SharedMapFile.java` at cutover. Nothing else references it (grep: only those two files + itself).

### 3. Contract (Rust internal API in `port.rs`)

```rust
pub fn resource_key(resource_bytes: &[u8]) -> i64;                 // (crc32_ieee(bytes) << 32) ^ len as i64 wrapping
pub fn file_key(resource_bytes: &[u8], format: i32) -> String;     // Long.toHexString(resource_key*31 + format) wrapping, lowercase, no leading zeros
pub fn shared_path(dir: &Path, name: &str, resource_bytes: &[u8], format: i32) -> PathBuf; // dir/<name>-<key>.bin
pub fn open_shared(dir: &Path, name: &str, resource_bytes: &[u8], format: i32,
                   now_millis: i64, build: &dyn Fn(&mut LEWriter) -> Result<(), String>)
                   -> Result<Vec<u8>, String>;                     // returns payload AFTER 8-byte header; production mmaps instead (see below)
pub fn is_complete(bytes_prefix: &[u8], len: u64) -> bool;         // len>=8 && first4 == MAGIC.to_le_bytes()
```

Exact semantics to replicate:
- Directory: `Static.VITA_DIR.resolve("pathfinder")` where `VITA_DIR = ~/.runelite/vitalite` (`base-api/src/main/java/com/tonic/Static.java:22-23`, `P/SharedMapFile.java:33`). Rust pre-JVM receives `~/.runelite/vitalite` from the launcher contract; test builds pass a temp dir.
- Key: `Long.toHexString(resourceKey(resource) * 31 + format)` — Java `long` wrapping multiply, then unsigned lowercase hex (`P/SharedMapFile.java:63-65`). `resourceKey`: jar-entry path returns `(entryCrc << 32) ^ entrySize` when CRC != -1, else CRC32-of-stream `(crc.getValue() << 32) ^ size` (`P/SharedMapFile.java:189-215`). **Decision:** Rust always computes CRC32-IEEE of the *uncompressed* resource bytes + byte length. Jar entry CRC is defined as that same CRC32, so the key is byte-identical on both paths — the jar-branching is not reproduced.
- Filename `<name>-<key>.bin`, temp `<name>-<key>.<pid>.tmp` in the same directory (`P/SharedMapFile.java:65,86`).
- File layout written: `int MAGIC=0x56504D46` then `int format`, both little-endian, then writer payload (`P/SharedMapFile.java:88-95`, `Output` LE at :220-262). Header is 8 bytes (`HEADER`, :31).
- `isComplete`: regular file && size >= 8 && first 4 bytes == MAGIC-LE. **Format int is NOT checked** — quirk preserved (`P/SharedMapFile.java:140-155`).
- Build: create dirs → write temp (`CREATE, TRUNCATE_EXISTING, WRITE`) → `force(true)` (fsync data+metadata) → `ATOMIC_MOVE` → on move `IOException`: delete temp, swallow error iff target `isComplete`, else rethrow (`P/SharedMapFile.java:84-106`). Then memory-map READ_ONLY whole file and slice off the 8-byte header (`P/SharedMapFile.java:108-114`, `slice` :130-135 LE).
- `open` retries the whole build+map **once** iff the first attempt throws `NoSuchFileException`, then always runs the stale sweep (`P/SharedMapFile.java:66-79`).
- Sweep `removeStale(prefix, current)`: list `prefix*`; delete every other `.bin` with that prefix **regardless of age**, and `.tmp` files with `now - mtime > 3_600_000` ms; per-file and whole-list errors swallowed (`P/SharedMapFile.java:157-185`). Clock is injected (`now_millis`) so recordings are deterministic; production passes real millis.
- `Output`: 1 MiB LE buffered writer, `writeInt/writeLong` (`P/SharedMapFile.java:222-262`) — buffering not observable in output bytes.
- Rust production mapping: `memmap2` read-only map of the finished file; payload slices handed to the map crates. The `open_shared` returning `Vec<u8>` above is the seam/test form; production signature returns the mmap handle type — same bytes either way.

Error mapping: build failures surface as the exact `IOException` messages from the map writers (§collision/object); `open` JNI wrappers `env.throw_new("java/io/IOException", msg)`. Missing resource (Rust pre-JVM cannot find `collision.dat`/`objects.dat` next to the executable or in the app jar — see trap in collision-map §5): message `"Missing walker resource " + resource` exactly as `P/SharedMapFile.java:209` / `GlobalCollisionMap.java:88`.

### 4. Seam

`com.tonic.seams.SharedMapFileSeam` (api module, deleted at cutover):
```java
public static String openInfo(String name, String resource, int format); // {keyHex,fileName,fileSize,payloadSha256,error}
public static String plantStale(String name, long ageMillis);            // creates <name>-deadbeef.bin + aged .tmp, returns listing JSON
public static String listMaps(String prefix);                            // {files:[{name,size,mtimeAgeMillis}]} sorted by name
```
Java record side uses the real `SharedMapFile.open` (prefix `"seamtest"` so sweep cannot delete real `collision-*`/`objects-*`; cleanup in `finally`). Rust side resolves `resource` under `RES/`, `dir` = real `~/.runelite/vitalite/pathfinder` (same), `now_millis` = real clock except tmp-age assertions are only checked as present/absent. Hand-made cases: pre-planted garbage `.bin` with valid magic but short body (quirk: accepted as complete), file with bad magic (rebuilt), stale other-key `.bin` (swept), fresh vs aged `.tmp` (age 3_599_999 vs 3_600_001 ms with planted mtimes), missing resource name.

### 5. Faithfulness traps

- `Long.toHexString` of a negative wrapped product yields 16 lowercase hex digits, no padding; positive yields minimal digits — Rust: `format!("{:x}", v as u64)`.
- Key uses the *resource's* CRC+size, so a rebuilt jar with identical entry bytes reuses the file; any byte change renames it (then sweep deletes the old `.bin`).
- `isComplete` accepting a truncated-but-magic file propagates downstream as `IndexOutOfBoundsException`-style failures in Java; Rust `open` must instead treat short payload per map-crate rules (§collision: header ints read via bounds-checked LE reads → `IOException` with Java's `BufferUnderflowException`/`IndexOutOfBoundsException` message is *not* reproducible cleanly — spec: garbage-but-complete files are in seam cases; Rust throws `IOException("...")` using the same message Java's `ByteBuffer.getInt` would produce is impossible, so Rust uses `"BufferUnderflowException"` — flagged, acceptable only for corrupt-cache cases).

### 6. Stays Java

Nothing of `SharedMapFile` stays; `Static.VITA_DIR` stays (Launcher/Rust reads the same path).

---

## Unit: `collision-map` (PRE-JVM build + JVM-DATA queries)

### 1. Sources covered

`P/collision/VcolCodec.java`, `P/collision/GlobalCollisionMap.java` (load/transcode/queries), `P/collision/SparseBitSet.java` (decode intermediate surface only: `bits`, `set`, `get`, `nextSetBit`), constants of `P/collision/Flags.java`, `CollisionMap` query semantics. `Exclusion` is **not** ported (stays Java, §6) — the dumped bits already encode it.

### 2. Call sites that switch; Java deleted vs kept

Switch to native (via kept Java façades, so callers mostly unchanged):
- `Walker.<clinit>` load (`P/Walker.java:31`) → façade `GlobalCollisionMap.load()` delegates to `NativeCollision.openCollision()`; Rust pre-JVM has already built `collision-<key>.bin`; the JVM call only mmaps + registers (rebuilds via shared-map-file if the file vanished, throwing the stored build error string otherwise — see shared-map-file §3).
- `P/impl/Pathfinder.java:336` per-node `all(...)` and `P/impl/LiveLayer.java:435` `walkable(packed)` — disappear as Java call sites: `pathfinder` unit consumes the Rust `CollisionMap` directly.
- `U/Location.java:107,139` per-tile `walkable` → one `walkableBatch` call each (§3).
- `P/local/LocalCollisionMap.java:48`, `U/ActorPathing.java:290-296`, `GameManager.java:597`, `P/recorder/RecordingSession.java:259` keep calling the Java façade `CollisionMap` (scalar natives underneath).

Deleted at cutover: `VcolCodec.readStream` body (class kept, §6), `GlobalCollisionMap.write/decodeSquares/decodeSquare/edge/uniform/Key/open/table/decoded` and its `IntBuffer/LongBuffer/ByteBuffer` fields. Kept Java: `GlobalCollisionMap` class + `load()` façade + constants `W_FLAG/MAX_X/MAX_PLANE` (`GlobalCollisionMap.java:24-32`) + public `computedAll` (verbatim, implemented over façade `n/e/s/w`) + fields replaced by `private final long handle`. `SparseBitSet.java` and `VcolCodec.java` files kept untouched for binary compat (public classes) with zero internal callers.

### 3. Bridge + Rust signatures

Java bridge class `com.tonic.nativebridge.NativeCollision` (`public final`, private ctor, static-init `NativeBridge.ensureLoaded()`):
```java
public static native long openCollision();                                   // throws IOException (exact §5 messages)
public static native byte all(long handle, short x, short y, byte z);
public static native boolean walkableXyz(long handle, short x, short y, byte z);
public static native boolean walkablePacked(long handle, int packed);        // WorldPointUtil packing in
public static native byte n(long handle, short x, short y, byte z);
public static native byte e(long handle, short x, short y, byte z);
public static native byte[] allBatch(long handle, int[] packed);             // WorldPointUtil-packed tiles in, Flags byte per tile out
public static native boolean[] walkableBatch(long handle, int[] packed);
public static native void closeCollision(long handle);
```
Façade mapping: `CollisionMap.s/w/ne/nw/se/sw` remain Java interface defaults over `n/e` (`P/collision/CollisionMap.java:10-35`) — only `n`, `e`, `all`, `walkable` are natives. `all()` native internally replicates: table present → decoded byte; else `computedAll` (`GlobalCollisionMap.java:104-122` vs table path :98-102). `nearestWalkableEuclidean` stays the Java default method (`CollisionMap.java:42-76`) over façade `walkable` — callers use radius 5 (`P/Walker.java:162`, `WalkerPath.java:296`), ≤121 scalar calls, acceptable; Rust twin below is for seam parity only.

Rust `port.rs`:
```rust
pub struct CollisionMap { /* mmap slices: index:i32[], blocks:u64[], squares:i32[], tables:u8[] */ }
pub fn build_shared(res_bytes:&[u8], vita_dir:&Path, now_millis:i64) -> Result<PathBuf,String>; // gzip->format2 via shared-map-file
pub fn build_payload(gzip_bytes:&[u8]) -> Result<Vec<u8>,String>;                                 // format-2 payload (after 8B header)
pub fn open_mmap(path:&Path) -> Result<CollisionMap,String>;
impl CollisionMap {
  pub fn all(&self,x:i16,y:i16,z:i8)->i8; pub fn computed_all(&self,x:i16,y:i16,z:i8)->i8;
  pub fn walkable_xyz(&self,x:i16,y:i16,z:i8)->bool; pub fn walkable_packed(&self,packed:i32)->bool;
  pub fn n(&self,x:i16,y:i16,z:i8)->i8; pub fn e(&self,x:i16,y:i16,z:i8)->i8;
  pub fn s(&self,x:i16,y:i16,z:i8)->i8; pub fn w(&self,x:i16,y:i16,z:i8)->i8; // via n/e neighbours
  pub fn ne/nw/se/sw(...)->i8;  // interface-default formulas
  pub fn all_batch(&self,packed:&[i32])->Vec<i8>; pub fn walkable_batch(&self,packed:&[i32])->Vec<bool>;
  pub fn nearest_walkable_euclidean(&self,x:i32,y:i32,z:i8,radius:i32)->Option<(i16,i16,i8)>;
}
```

**Format-2 payload layout** (LE, after the 8-byte shared header; `GlobalCollisionMap.java:60-73,195-260`):
`[slots:i32][blockCount:i32][tableCount:i32][0:i32][index: slots×i32][pad i32 =0 iff slots odd][blocks: blockCount×32×u64][squares: SQUARE_COUNT×i32][tables: tableCount×4096 bytes]`, where `SQUARE_COUNT = 4 * ((8192>>6)<<9) = 262144` (`:37-47`). Index/block/square offsets exactly as ctor lines 64-72.

**Write algorithm (byte-identical requirement):** scan SparseBitSet `bits[level1][at]` ascending; skip null/all-zero blocks; `slot = level1*32+at`; dedup 32-word blocks by content in first-encounter order, ids 1-based in `slotBlocks` (`:202-226`). Then `decodeSquares`: iterate set bits ascending via `nextSetBit`; `x=i&8191, y=(i>>13)&0x7FFF, z=(i>>28)&3`; skip squares already assigned; decode the 64×64 square (GRID=66 halo, `decodeSquare` :312-345); uniform `0xFF`→`TABLE_OPEN=1`, uniform `0`→`TABLE_SHUT=2`, else dedup 4096-byte tables first-encounter, ids from `TABLE_FIRST=3` (`:268-310`). Tables written as raw LE bytes (Java re-reads each 4096-byte table as LE longs and rewrites — byte-identical copy, `:248-258`). Rust must iterate in these orders with `HashMap` used only for content→id lookup, never iteration.

**Query semantics:**
- `outside(x,y,z) = x<0 || x>8191 || y<0 || z<0 || z>3` — **no upper bound on y** (`:180-183`).
- Edge bit (collision packing, *not* WorldPointUtil packing): `bit = x | (y<<13) | (z<<28)`, east adds `W_FLAG=1<<30` (`:24,142-150`). `open(bit)`: `slot=bit>>>11`; `slot>=slots → 1 (open)`; `block=index[slot]`; blocked iff `block!=0 && blocks[(block-1)*32 + ((bit>>>6)&31)] & (1L<<bit) != 0` — Java `1L<<bit` shifts mod 64, so effective bit is `bit&63` (`:152-160`).
- `n/e` return 0 outside, else `open(...)` as 0/1 byte; `s(x,y,z)=n(x,y-1,z)`, `w(x,y,z)=e(x-1,y,z)` (interface defaults, `CollisionMap.java:12-18`).
- `square(x,y,z) = z*65536 + ((x>>6)<<9 | (y>>6))` (`:185-188`); table index `dx*64+dy` with `dx=x&63, dy=y&63` (`:170-178`).
- `walkable(x,y,z)`: table present → `decoded != 0`; else `(n|e|s|w) == 1` — bitwise OR of 0/1 values, i.e. “any cardinal open” (`:125-133`). `walkable(packed)` extracts via WorldPointUtil masks then delegates (`:136-139`).
- `computedAll`: 0 if `(n|e|s|w)==0`, else packs diagonals with the exact neighbour formulas (`:108-122`); result bits are `Flags` (`NW=1,N=2,NE=4,W=8,E=16,SW=32,S=64,SE=128`, `Flags.java:4-12`).

**Batch layouts:** input `int[] packed` uses WorldPointUtil packing (`x | y<<14 | z<<29`, §helpers); Rust extracts `x=packed&0x3FFF, y=(packed>>>14)&0x7FFF, z=(packed>>>29)&7` then applies xyz semantics; outputs aligned by index. `Location.getSurroundingPoints(point,w,h)` builds the ring tiles in its existing loop order (dx outer −w..w, dy inner −h..h, perimeter only — `U/Location.java:101-110`) and filters by `walkableBatch` results; the 3×3 overload likewise(:132-141). Null-map behaviour (`List.of()` when `Walker.getCollisionMap()==null`, :96/:127) stays in Java façade checks before calling natives.

**Handle/threading/errors:** `openCollision` returns a nonzero registry id wrapping `Arc<CollisionMap>`; `closeCollision` removes it (Java façade never calls it — singleton for process life, mirroring today). The mmap is read-only and queries are pure reads over absolute-index slices → `Sync`, lock-free per query; registry lookup via `RwLock<HashMap<i64,Arc<_>>>` read-lock only. Called from: client thread (headless lambda via `GameTick`, overlay paths through `LocalCollisionMap`), plugin threads (`ActorPathing`, `Location`), ThreadPool (`WalkerPath` plans indirect). Errors: gzip/decode failures throw `java.io.IOException` with exact messages — bad magic: `"Not a collision map (bad magic: 0x"+Integer.toHexString(magic)+")"`; version: `"Unsupported collision map version: "+version` (`VcolCodec.java:36-44`); missing resource: `"Missing walker resource collision.dat"` (`GlobalCollisionMap.java:88`, also `SharedMapFile.java:209`).

**Vcol decode spec** (`VcolCodec.java:15-57`): GZIP stream → BE `readInt` magic `0x56434F4C`, BE unsigned-byte version must be 1, BE `readInt pageCount`; per page BE `readInt pageIndex`, `pageBase = pageIndex << 15` (Java int wrap), then 512 BE `readLong` words; set bit `pageBase + (w<<6) + trailingZeros` for each set bit (clear-lowest-bit loop). Rust: `flate2::read::GzDecoder` + manual BE reads; set bits into a `BTreeSet<u32>`/`Vec<u32>` sorted ascending (ascending order is required by both dedup scans).

### 4. Seam

`com.tonic.seams.CollisionMapSeam`:
```java
public static String probeFile(String resourceName, int[] xyzFlat);        // xyzFlat = triples (x,y,z) as ints, cast (short),(short),(byte) seam-side
public static String probeBytes(String gzipBase64, int[] xyzFlat);         // crafted/failure inputs
public static String nearest(String resourceName, int x, int y, int z, int radius); // {packed:-1|..}
```
Output JSON: `{"error":null|"java.io.IOException: <msg>","slots":N,"blockCount":N,"tableCount":N,"payloadSha256":"<hex>","payloadSize":N,"results":[{"x":..,"y":..,"z":..,"all":..,"walkable":true,"n":..,"e":..,"s":..,"w":..,"ne":..,"nw":..,"se":..,"sw":..,"computedAll":..}]}` — `payloadSha256` over the format-2 payload built via `SharedMapFile.build(...)` invoking private `GlobalCollisionMap.write` reflectively (seam-only), constructor also reflective. Real inputs: `RES/collision.dat` via classpath name `"collision.dat"`; generator walks: full-grid samples (every 37th tile) across planes 0–3 in inhabited boxes (Lumbridge 3222,3222; Varrock; Draynor doors from `Exclusion` tiles), map corners `(0,0),(8191,0),(0,32767)` xyz-int triples, outside cases `(-1,100,0),(8192,100,0),(100,-1,0),(100,100,4),(100,100,-1),(40000,100,0)` (short-cast wrap). Crafted gzip cases (generator builds with `GZIPOutputStream`): bad magic, version 2, pageCount 0, all-zero page, duplicate page index with disjoint words, negative page index (`0xFFFFFFFF`), truncated stream mid-page.

### 5. Faithfulness traps

- Two packings coexist: collision edge bits use `y<<13, z<<28` (`GlobalCollisionMap.java:145`) vs WorldPointUtil `y<<14, z<<29` (§helpers). Mixing them corrupts everything.
- `walkable` NONE-table branch is `(n|e|s|w)==1` on 0/1 bytes (:132) — port literally, do not “fix” to `!=0` on sums.
- `open()` when `slot>=slots` returns open=1 even for nonsense bits (:154) — e.g. east edge of `x=8191` has `W_FLAG` setting bit 30 → huge slot → open. Keep.
- Block dedup scans the SparseBitSet’s 3-level array order, table dedup scans set-bit ascending order; `HashMap` iteration anywhere in the writer breaks byte-identity.
- `SparseBitSet.get` on unset → false; Java `1L<<bit` mod-64 shift (:158).
- GZIP CRC/trailer: Java `GZIPInputStream` only validates when read to EOF; `VcolCodec` never reads past the last long, so a corrupt trailer may go unnoticed. Rust `read_to_end` is stricter — documented divergence, corrupt-file-only.
- Pre-JVM resource location: Rust must find `collision.dat` (exe dir, then app-jar entries) to compute the identical CRC key and transcode input; if absent, build error `"Missing walker resource collision.dat"` is stored and `openCollision` throws it (Walker clinit then leaves maps null, as today).

### 6. Stays Java

`CollisionMap` interface + defaults incl. `nearestWalkableEuclidean` (`CollisionMap.java:5-76`); `Flags` constants; `Exclusion` whole file (used by `LiveLayer` snapshot building and `WalkerPath.handlePassThroughObjects` — `P/impl/LiveLayer.java:223,234,260,307`, `WalkerPath.java:565`); `SparseBitSet`/`VcolCodec` classes (§2); `GlobalCollisionMap.computedAll` public method (binary compat).

---

## Unit: `object-map` (PRE-JVM build + JVM-DATA queries)

### 1. Sources covered

`P/objects/ObjectMap.java`, `P/objects/VarInt.java` (read side + size fns).

### 2. Call sites / Java deletion

No query call sites exist (see Global facts). `Walker` field/getter and `GameManager.java:450` touch stay. Delete `ObjectMap.write/binarySearch/packCoordinate/IntList` and buffer fields; keep class façade: `load()`, `getObjects(int,int,int): List<Integer>`, `hasObjects`, `size()`, `getVersion()` (Lombok `@Getter`, `ObjectMap.java:26-28`) — same signatures/descriptors. `VarInt` class kept Java (public, binary compat) but unused internally after cutover.

### 3. Bridge + Rust signatures

`com.tonic.nativebridge.NativeObjects`:
```java
public static native long openObjects();                       // throws IOException
public static native int[] getObjects(long handle, int x, int y, int z);   // empty array when none
public static native boolean hasObjects(long handle, int x, int y, int z);
public static native int size(long handle);
public static native int version(long handle);
public static native void closeObjects(long handle);
```
Rust `port.rs`:
```rust
pub fn build_payload(objects_dat:&[u8]) -> Result<Vec<u8>,String>;  // format-1 payload
pub struct ObjectMap { version:i32, coords:&[i32], first:&[i32], extra_tiles:&[i32], extra_offsets:&[i32], extra_ids:&[i32] }
impl ObjectMap { pub fn get_objects(&self,x:i32,y:i32,z:i32)->Vec<i32>; pub fn has_objects(&self,x:i32,y:i32,z:i32)->bool;
                 pub fn size(&self)->i32; pub fn version(&self)->i32; }
```

**Format-1 payload** (LE after 8-byte shared header): `[version:i32][tiles:i32][extras:i32][extraIdCount:i32]` then `coordinates[tiles]`, `firstIds[tiles]`, `extraTiles[extras]`, `extraOffsets[extras]`, `extraIds[extraIdCount]` (`ObjectMap.java:30-45,185-191`). Shared format constant = 1 (`:19`); source `objects.dat` version must be 2 (`:136-139`).

**Decode** (`ObjectMap.write`, :127-183): BE `readInt version`; `VarInt.readVarInt` entryCount (reject `<0 || >10_000_000` → `"Invalid entry count: "+n`); per entry cumulative `currentCoord += readVarLong` (reject outside `[0, Integer.MAX_VALUE]` → `"Invalid coordinate at entry "+i+": "+v`); `objectCount=readVarInt` (reject `<0 || >1000` → `"Invalid object count at entry "+i+": "+n`); count 0 → `firstId=-1`; else first id + overflow ids into `extraTiles/extraOffsets/extraIds` when count>1. VarLong (`VarInt.java:44-58`): LEB128 unsigned, 7 bits/byte, shift checked `>=64` after a continuation byte → `IOException("VarLong too long")` (max 10 bytes). Rust decode is bounds-checked; EOF mid-varint → `IOException` (Java would throw `EOFException`, loud divergence only on truncated files).

**Queries:** `packCoordinate(x,y,z) = (x&8191) | ((y&32767)<<13) | ((z&15)<<28)` on `(short)x,(short)y,(byte)z` casts (`ObjectMap.java:53-54,91-93`). Binary search over signed `coordinates` with the exact Java loop (`:95-109`, insertion-point encoding unused by callers). `getObjects`: tile missing **or** `firstId==-1` → empty (even though `hasObjects` true); no overflow row → `[firstId]`; else `[firstId] ++ extraIds[start..end]` where `start=extraOffsets[extra]`, `end=next offset or extraIds.len` (`:53-75`). `hasObjects` = binary search ≥ 0 regardless of `NO_OBJECT` (`:82-84`). `size()` = `coordinates.limit()` (`:86-89`).

Threading/errors: same registry/handle model as collision-map; queries pure reads. `load()` façade keeps the stdout line `"Mapped object map: "+size+" coordinates in "+ms+"ms"` measured around the native open (`ObjectMap.java:120-124`) — wording identical, ms naturally differs. Missing resource → `"Missing walker resource objects.dat"` (`:130`); bad version → `"Unsupported compressed format version: "+v` (`:138`).

### 4. Seam

`com.tonic.seams.ObjectMapSeam`:
```java
public static String probeFile(String resourceName, int[] xyzFlat);
public static String probeBytes(String datBase64, int[] xyzFlat);
```
Output: `{"error":null|"...","version":2,"size":N,"payloadSha256":"..","results":[{"x":..,"y":..,"z":..,"has":bool,"ids":[...]}]}` via reflective ctor + `SharedMapFile.build(ObjectMap::write)` reflection. Real inputs: `RES/objects.dat`; generator enumerates every tile in 64×64 squares containing multi-object tiles (found by scanning the decoded map in the generator) plus `(0,0,0)`, plane 3, outside-cast cases `(8192,100,0)`, `(-1,0,0)`. Crafted: version 1/3, entryCount −1 and 10_000_001, objectCount 1001, 10-byte all-continuation varlong, count-0 entry, delta-0 duplicate coordinates (binary search picks one — record which), coordinate delta pushing cumulative past `Integer.MAX_VALUE`.

### 5. Faithfulness traps

- Coordinates are cumulative-delta decoded into `long` then range-checked per entry (`ObjectMap.java:150-154`) — a delta that overflows `i32` but stays within `i64` is rejected with the long value in the message.
- `readVarInt` truncates `readVarLong` to `int` (`VarInt.java:24-26`): 5-byte varints >2³¹ wrap negative and then hit the count checks — replicate cast, don’t range-check as u64.
- `getObjects` NO_OBJECT short-circuit vs `hasObjects` divergence (:55 vs :83) — intentional, keep.
- Extra-id ranges are `[extraOffsets[e], extraOffsets[e+1])` with last-row end = limit (:66-67).
- Duplicate coordinates in source: binary search returns whichever mid hits first — deterministic given identical array, keep Java search loop shape.

### 6. Stays Java

`VarInt` public class (compat); façade `ObjectMap` shell.

---

## Unit: `pathfinder` (+ `bounded-reach` folded in) (JVM-DATA)

### 1. Sources covered

`P/impl/Pathfinder.java`, `P/collections/{BFSCache,HybridIntQueue,TileBitSet}.java`, `P/impl/{SearchWorkspace,SearchWorkspaces}.java`, `P/impl/Step.java` (shape only), `P/impl/BoundedReach.java`, the Java-snapshot halves of `P/impl/LiveLayer.java` + `P/impl/InstanceMap.java` (snapshot flattening spec; the classes stay Java), `P/abstractions/{IPathfinder,IStep}.java` (unchanged). Constants: `TELEPORT_PENALTY=25`, `TRANSPORT_STEPS_PER_TICK=2`, `MOST_TILES=10_000_000` (`Pathfinder.java:32-40`).

### 2. Call sites; deleted vs kept

- Only engine construction: `WalkerPath.plan` — `P/model/WalkerPath.java:247-249`. `WalkerPath` stays Java entirely (execution, replanning, door opening, `WalkDistances` checks per tick); only the `Pathfinder` class internals change: same public constructor descriptor `(Int2ObjectOpenHashMap, TransportAvailability, List, int, LiveLayer)`, `limitedTo/find×3/getTeleport/tilesReached/transportSteps` signatures and constants (`Pathfinder.java:62-100`) delegating to natives.
- `IPathfinder.find(WorldPoint,WorldPoint|WorldArea...)` contract unchanged (`P/abstractions/IPathfinder.java:12-33`); external implementers/callers unaffected.
- Deleted Java: BFS bodies of `Pathfinder` (`buildPath/stepOffABlockedStart/seedTeleports/findGoal/arrive/addNeighbors/checkTransports/markTransportTiles/addNeighbor/heldBy`, `Pathfinder.java:207-471`), `BFSCache`, `HybridIntQueue`, `TileBitSet`, `SearchWorkspace(s)`, `BoundedReach` body, `LiveLayer` query methods used only by search (`covers/all/walkable/templateKey/liveKeys` stay Java for `WalkerPath`/`Step` — they are also the snapshot source).
- `Step` stays Java (`P/impl/Step.java:13-46`): Rust returns packed tiles + transport indices; Java wraps into `Step(packed, transportOrNull, live)` exactly as `BFSCache.path` did (`BFSCache.java:147-160`).

Snapshot handed over **per search** (built in `Pathfinder` façade from the `LiveLayer` it was constructed with):
```
// from LiveLayer.of(Client) fields: baseX,baseY,sizeX,sizeY,margins{west,south,east,north},flags[4][sizeX*sizeY],solid[4][sizeX*sizeY],InstanceMap{baseX,baseY,chunks}, origin NOT needed by search
liveBaseX,liveBaseY,liveSizeX,liveSizeY (ints; all 0 for LiveLayer.NONE)
marginW,marginS,marginE,marginN (ints; margins measured on plane 0 only, LiveLayer.java:82-88; forced NONE when instanced, :108)
liveFlags: byte[4*sizeX*sizeY], plane-major, index plane*sizeX*sizeY + x*sizeY + y  (directions() :355-370; doorways straightened :96-106/:330-352; BLOCKED_TILES shut :304-328) — empty array for NONE
liveSolid: byte[same layout] 0/1 (solid() :372-386)
instanced: boolean; instBaseX,instBaseY: ints
chunkDims: int[planes*2] = per-plane (dimX, dimY); chunkFlat: int[] plane-major x-major (cx*dimY+cy), padded -1 for ragged rows (Java clone of view chunks, InstanceMap.of :44-58)
```
`covers(x,y,plane)`: `0<=plane<4 && marginW <= x-baseX < sizeX-marginE && marginS <= y-baseY < sizeY-marginN` (`LiveLayer.java:390-400` region). `walkable(packed)` in Rust: covered → `!solid && flags!=0`; else global `CollisionMap.walkable` (`LiveLayer.java:431-441`). `templateKey/liveKeys` implemented in Rust from `chunkFlat` with the exact chunk decode (`InstanceMap.java:75-95` toTemplate, `:100-135` toLive with scan order plane→x→y; `nearestLive` tie semantics not needed by search — only `LiveLayer.live()` Java-side uses origin).

Transport edges “registered once by index”: Java façade keeps a static synchronized cache keyed by **identity** of `TransportLoader.getTransports()` map object (graph is replaced whole on every change — `TransportLoader.java:19-20,52-63,130-160`). On identity change: flatten deterministically — packed-from keys sorted ascending, within-tile list order preserved — into `Transport[] byIndex`, call `registerTransports(fromPacked[], destPacked[], durationTicks[])`, free the old handle (Rust `Arc` keeps in-flight synchronous calls safe). Per search, façade builds `boolean[] availabilityMask[i] = availability.allows(byIndex[i])` (`TransportAvailability.java:76-79`; evaluation itself stays Java on the client thread, :33-55). Teleports per search: `int[] teleportDestsPacked` = `WorldPointUtil.compress(t.getDestination())` in list order (`Pathfinder.java:258`); Java keeps the `Teleport` objects/`Runnable`s (`P/teleports/Teleport.java:51-95`) and recomputes `teleportStarting(...)` verbatim after the call (`Pathfinder.java:190-205`).

Goals: façade keeps original `goalsAt/anyWalkable` warning behaviour for the single-target overload — expand via Java `live.liveKeys(target)` + target, if none walkable log `"[Pathfinder] Cannot plan a route to a blocked tile "+target` and pass empty goals (`Pathfinder.java:102-135`). Rust receives **raw** (unexpanded) goal packed tiles and expands with its own `liveKeys` (covers-filtered copies, falling back to the template key itself — `LiveLayer.java:458-475` region) so search has one expansion implementation; both must agree (seam covers instance cases).

### 3. Bridge + Rust signatures

`com.tonic.nativebridge.NativePathfinder`:
```java
public static native long registerTransports(int[] fromPacked, int[] destPacked, int[] durationTicks);
public static native void freeTransports(long handle);
public static native Object[] findPath(long collisionHandleUnused0, long transportsHandle,
    int startPacked, int[] goalsPacked, boolean[] availabilityMask, int[] teleportDestsPacked,
    int teleportPenalty, int mostTiles,
    int liveBaseX,int liveBaseY,int liveSizeX,int liveSizeY,int marginW,int marginS,int marginE,int marginN,
    byte[] liveFlags, byte[] liveSolid, boolean instanced, int instBaseX,int instBaseY,int[] chunkDims,int[] chunkFlat);
public static native boolean boundedReach(long transportsHandle, boolean[] availabilityMask,
    int westX,int southY,int size,int startPacked,int[] goalsPacked);
```
Collision access: Rust keeps the `Arc<CollisionMap>` most recently opened by `NativeCollision.openCollision` in a process-wide slot; `findPath` uses it (the `0` param is dropped in final code — listed to show no handle is threaded per call). If no collision is open, Java façade already returned empty per original null check (`Pathfinder.java:153-157`), so Rust may assume present. Result `Object[]` = `{ int[] packedPath, int[] transportIndexPerStep, int[] meta }`, `meta[0]=tilesReached`. `transportIndexPerStep[i]` = index of transport taken **from** step i (successor arrival), −1 when none; final step always −1 — mirrors `BFSCache.path` attribution (`BFSCache.java:152-158`). Empty path ⇒ both arrays length 0, `meta[0]` still set.

Rust `port.rs`:
```rust
pub struct TransportGraph { edges: Vec<Edge> }           // Edge{from:i32,to:i32,steps:i32}
pub fn register_transports(from:&[i32],to:&[i32],duration:&[i32]) -> Result<TransportGraph,String>; // steps=max(1,duration.wrapping_mul(2))
pub struct LiveSnapshot { base_x:i32, base_y:i32, size_x:i32, size_y:i32, margins:[i32;4], flags:Vec<u8>, solid:Vec<u8>,
                          instanced:bool, inst_base_x:i32, inst_base_y:i32, chunk_dims:Vec<(i32,i32)>, chunks:Vec<i32> }
pub struct FoundPath { packed:Vec<i32>, transport_idx:Vec<i32>, tiles_reached:i32 }
pub fn find_path(collision:&CollisionMap, graph:&TransportGraph, start:i32, goals:&[i32], availability:&[bool],
                 teleport_dests:&[i32], teleport_penalty:i32, most_tiles:i32, live:&LiveSnapshot) -> FoundPath;
pub fn bounded_reach(collision:&CollisionMap, graph:&TransportGraph, availability:&[bool],
                     west_x:i32,south_y:i32,size:i32,start:i32,goals:&[i32])->bool;
```

**Algorithm contract (observable order — must match exactly):**
1. `buildPath` order: mark transport-from tiles → `visited.put(start,-1)`, enqueue → `stepOffABlockedStart` → `seedTeleports` → if goals empty return empty (`Pathfinder.java:207-222`). `tilesReached = visited.size()` in all exits incl. empty-goals and limit-abort (`Pathfinder.java:175-185`).
2. `stepOffABlockedStart`: only if `!live.walkable(start)`; dx=−1..1 outer, dy=−1..1 inner, skip (0,0); enqueue beside tiles that are walkable and newly put with parent=start (`Pathfinder.java:232-248`).
3. `seedTeleports`: list order; skip unwalkable dests; `put(dest,-1)` as ROOT; `enqueueAtLevel(dest, teleportPenalty)` (`Pathfinder.java:254-267`).
4. `findGoal`: while queue non-empty: if `visited.size() > mostTiles` return empty (checked per iteration, strict `>`); dequeue; `arrive()`; goal test; expand (`Pathfinder.java:269-285`).
5. `arrive(tile)`: if tile in pendingTiles: remove pending arrival; if none → return false (stale duplicate, skip expansion); else `visited.put(tile, from, transport)` and return **true even if put reports already-visited** (`Pathfinder.java:295-310`).
6. Neighbour order (both ALL fast-path and flag-gated path): W,E,S,N,SW,SE,NW,NE (`Pathfinder.java:331-395`); flags from live layer if `covers` else global `all` (:336). `addNeighbor`: skip if `heldBy(neighbor, level+1)`; `heldBy` = pendingTiles contains && held.level <= level (:455-471).
7. `checkTransports`: key = `live.covers(node) ? templateKey(node) : node`; skip if −1/not a transport tile; arrival level = `queue.level() + steps(transport)`; per `liveKeys(dest)`: skip visited; skip if existing held level ≤ arrival; else replace held, mark pendingTiles, `enqueueAtLevel` (`Pathfinder.java:398-445`). `transportSteps = max(1, duration*2)` wrapping i32 (`:446-449`).
8. Queue = `HybridIntQueue` semantics (`P/collections/HybridIntQueue.java:28-205`): ring FIFO + held heap keyed `(level, seq)`; `dequeue` advances level only when the previous level segment is exhausted, jumps level to the minimum held level when the ring is empty, releases held tiles with level ≤ current level at segment start. Port this state machine faithfully (data structure may differ iff observable dequeue order identical).
9. Route tree = `BFSCache` semantics (`P/collections/BFSCache.java:24-204`): per-tile state byte (unreached/root/direction 1..8/far), parent reconstructed from direction delta (canonical `compress(parentX,parentY,parentPlane)==parent` and plane-equal and |dx|,|dy|≤1 required, else FAR side-map), `path()` walks parents to −1 and reverses, attributing transport of successor tile to each step. Planes indexed `&7`; squares 64×64 with `SQUARES_Y=512` formula (:196-204). Rust may use hashmap parent storage iff first-put-wins and path attribution identical.
10. `boundedReach`: static-map BFS inside `[westX,westX+size)×[southY,southY+size)` on every plane (inside() ignores plane), goals/start outside ⇒ false, transports only when both ends visited-inside via `visit` gate, availability mask honoured (`P/impl/BoundedReach.java:22-108`). Caller: `WalkerPath.routableWithinScene` (non-instance only) — `WalkerPath.java:271-281`. Folded here because it would otherwise issue ~10⁴ scalar `all()` JNI calls per `nearby()` check.

Threading: `findPath` is synchronous, called from `WalkerPath.plan` threads (initial caller thread or `ThreadPool` replan — `WalkerPath.java:247,838-855`). Rust per-call workspace (no shared mutable search state; original `SearchWorkspaces` pool with retain caps 2M tiles / 1M queue / 2 idle — `SearchWorkspaces.java:13-50` — is a memory-retention policy, not observable; Rust allocates per call or thread-local pool). Transport graph `Arc` read-only after registration; collision mmap read-only. Errors: façade keeps original structure — null collision/start checks and logging strings verbatim (`Pathfinder.java:150-185`), `limitedTo` validation in Java (`IllegalArgumentException("tiles cannot be less than 1")`, :81-90; `teleportPenalty` clamped `max(0,…)` in ctor :62-70). Rust length-mismatch on registration throws `IllegalArgumentException` (new-message, documented). `IPathfinder` callers (`WalkerPath`, external SDK) see identical `List<? extends IStep>` + `getTeleport()` semantics.

### 4. Seam

`com.tonic.seams.PathfinderSeam` (single-String JSON in/out to fit bridge types):
```java
public static String find(String inputJson);
public static String boundedReach(String inputJson);
```
Input JSON: `{start,goals:[packed],transports:{from:[],to:[],duration:[]},availability:[bool],teleportDests:[packed],teleportPenalty,mostTiles,live:{baseX,baseY,sizeX,sizeY,margins:[w,s,e,n],flagsB64,solidB64,instanced,instBaseX,instBaseY,chunkDims:[[dx,dy]..],chunksB64}|null}` (packed = WorldPointUtil ints; null live = `LiveLayer.NONE`). Output: `{"path":[packed..],"transportIdx":[..],"tilesReached":N,"teleportIndex":-1|i}` where `teleportIndex` seam-computed via original `teleportStarting` logic for recording parity. Java record side constructs real `Transport` objects (public ctor, `Transport.java:63-75`), availability via `TransportAvailability.ALL.without(blocked)` (:62-72), `LiveLayer`/`InstanceMap` via reflective private ctors, real `Walker.getCollisionMap()`. Rust side loads the real shared collision file built by `collision-map-rs`.
Generator inputs (walks real data): `RES/transports.json` edges as transport graph; pairs: Lumbridge→Varrock, start-on-door tiles (Exclusion `BLOCKED_TILES`), Draynor Manor doors, fairy-ring network trip with availability all-false for teleport-like edges, teleport-seeded long haul vs short walk (penalty boundaries 24/25/26 steps), blocked-goal (goals cleared path), `limitedTo=1`, start==goal, sealed-room unreachable with small `mostTiles`. Hand-built live layers: 104×104 flag/solid rasters with single-tile doorway (straighten effect), blocked start at climb foot, instance snapshot with chunk rotations 1/2/3 mapping a transport’s from-tile onto its template, multi-copy goal tiles. `boundedReach` cases: route only via transport whose dest is outside the square (false), dest inside (true), start outside (false).

### 5. Faithfulness traps

- Packed-tile arithmetic is Java `int`: `compress = x | y<<14 | z<<29`, `dx=+n`, `dy=+(n<<14)`, `dxy` plain wrapping adds (`U/WorldPointUtil.java:168-245`) — instance scene coords >16383 wrap through the `&0x3FFF` masks in getters; `BFSCache.step` FAR rule exists precisely for non-canonical parents (`BFSCache.java:162-177`). Rust: i32 wrapping ops everywhere, never i64/u64 tile math.
- `HybridIntQueue.level()` is “level of last dequeued tile”, and transport arrival levels are computed from it — off-by-one level advancement changes which routes win ties (`HybridIntQueue.java:138-160`, `Pathfinder.java:413`).
- Held-transport tie: existing held level ≤ new arrival keeps the **first** transport (`Pathfinder.java:425-430`); walk-vs-held tie resolved by `heldBy` at `level+1` (:455-465).
- `arrive` returning true on already-visited put (:307-309) causes duplicate expansions whose only observable effect is pending-map mutation — replicate, don’t “optimize”.
- `tilesReached` counts seeds even when goals empty/aborted (`Pathfinder.java:175-185`) — seam asserts it.
- Transport identity for availability is by object identity in Java (`IdentityHashMap`, `TransportAvailability.java:47,62-72`); the mask-by-index contract preserves it only if `byIndex` order is stable for the registration’s lifetime (§2 sorting).
- `LiveLayer.of` margins are measured from plane-0 flags only and dropped entirely for instances (`LiveLayer.java:82-88,108`); `solid` tiles keep their steps-off flags but are not standable (`LiveLayer.java:372-386` + `walkable` :431-441) — snapshot includes both arrays post-doorway-straightening/shutBlockedTiles, Rust must not recompute them.

### 6. Stays Java

`WalkerPath` whole execution engine; `IPathfinder`/`IStep`/`Step`; `LiveLayer.of` construction (scene reading, `Exclusion` application, margins, doorway straightening); `InstanceMap.of` capture; `Transport`/`CodeTransport` execution + `TransportAvailability` evaluation; `Teleport`/`TeleportLoader` (dests extracted in façade only). `PlayerMotion`/sailing untouched.

---

## Stays-Java units (decided: not worth porting)

| Unit (would-be id) | Files | Why it stays Java |
|---|---|---|
| `walk-distances` | `P/impl/WalkDistances.java`, `P/impl/LiveCollision.java:1-…` | Per-tick `WalkerPath.handleWalking` calls `WalkDistances.from(here)` every `step()` (`WalkerPath.java:436`), BFS over one 104×104 plane with `LiveCollision.canMove`. Java already holds `int[][]` scene flags (copied in `WalkDistances.from:56-80`); a JNI call would copy ~43 KiB in + ~43 KiB out per tick to save a ~10⁴-tile BFS Java already does inline. |
| `scene-flood` (incl. `Reachability`,`SceneCollision`) | `R/Reachability.java`, `R/SceneCollision.java`, `R/SceneFlood.java` | `Reachability` caches one flood per tick+view+plane (`Reachability.java:56-81`); consumers read `boolean[][]` directly in Java loops (`api/game/SceneAPI.java:42-51,65-74`). `SceneCollision` is a thin inset/index wrapper over the client’s own `int[][]` (`SceneCollision.java:58-104`) — it *is* the snapshot source for `LiveLayer`/`WalkDistances`. |
| `scene-flood` rule half (`ReachRule`) | `R/ReachRule.java` | Per-object interaction-tile enumeration over footprint+ring (small loops, `ReachRule.java:108-185`), called from `TileObjectEx.interactableFrom/reachedFrom` (`data/wrappers/TileObjectEx.java:317-345`) and `ActorEx` (`data/wrappers/ActorEx.java:235-241`) on demand. No bulk work to amortize JNI. |
| `strategic-pathing` (+ `LocalCollisionMap`) | `P/StrategicPathing.java`, `P/local/LocalCollisionMap.java`, `P/local/MovementFlag.java` | Scene-local 24-direction BFS on the client thread (`StrategicPathing.java:196-395` inside `Static.invoke`), inputs are `HashSet<WorldPoint>` danger/impassible sets and a `LocalCollisionMap` object API (`n/e/s/w/ne/...`, `LocalCollisionMap.java:45-120`); only caller is `services/stratpath/StratPathOverlay.java:70` + public SDK. Flattening sets+flags per call costs ≈ the BFS. `LocalCollisionMap.all`’s `x<6000` branch already delegates to the collision façade (§collision-map). Both stay Java verbatim; `CollisionOverlay` (`services/CollisionOverlay.java:58-65`) paints via `LocalCollisionMap` per repaint (gated by `dependsOn` deep-hash change, :26-39) — scalar façade calls acceptable, no batch native (its semantics are local-map, not global). |

`GameManager` reachability/collision use (`GameManager.java:155-180` delegating to `Reachability`, :585-597 headless feed) stays Java as above.

---

## Pure helpers (Rust twins inside Rust units; Java unchanged)

- `WorldPointUtil` packing (`U/WorldPointUtil.java:165-265`): Java stays (called pervasively in Java hot loops; a JNI call ~100 ns exceeds the work). Rust twins used by `collision-map`/`pathfinder` crates:
```rust
pub fn compress(x:i32,y:i32,z:i32)->i32;          // x | y<<14 | z<<29 (wrapping)
pub fn cx(p:i32)->i16; pub fn cy(p:i32)->i16; pub fn cz(p:i32)->i8; // &0x3FFF, >>>14 &0x7FFF, >>>29 &7
pub fn dx(p:i32,n:i32)->i32; pub fn dy(p:i32,n:i32)->i32; pub fn dxy(p:i32,nx:i32,ny:i32)->i32; // wrapping adds
pub fn from_compressed(p:i32)->(i32,i32,i32);
```
Note `fromJagexCoord` (different packing: `(c>>>14)&0x3FFF, c&0x3FFF, (c>>>28)&3`, :305-308) is **not** a twin — unused by these units.
- `Distance` int overloads (`U/Distance.java:44-151`): Java stays. Rust twins (only where a Rust unit needs them — currently only seam-side `nearest_walkable` comparisons): `euclidean` with wrapping `dx*dx+dy*dy` i32 then `(int)Math.sqrt(...)` double-truncation (:44-50); `manhattan`/`chebyshev` with `Math.abs` i32 semantics incl. `Integer.MIN_VALUE` quirk (`Math.abs` of MIN stays negative in Java — replicate via `wrapping_abs`, :70-100); `diagonal` double formula `(int)(1.0*(dx+dy)+(sqrt2-2)*min)` (:122-130); `euclideanSquared` wrapping i32 (:146-151). WorldPoint/Tile overloads (plane checks, `SceneAPI.pathTo` in `pathDistanceTo` :21-38) stay Java-only.

---

### Critical Files for Implementation

- `api/src/main/java/com/tonic/services/pathfinder/collision/GlobalCollisionMap.java` — format-2 writer byte-identity (dedup scan orders), query semantics incl. `open/outside/square` quirks, façade surface to preserve.
- `api/src/main/java/com/tonic/services/pathfinder/SharedMapFile.java` — key computation, atomic build, incomplete-check quirk, stale sweep; shared by both map crates.
- `api/src/main/java/com/tonic/services/pathfinder/impl/Pathfinder.java` — BFS step order, held-transport/teleport seeding, `arrive/heldBy` tie rules, façade/logging behaviour to preserve.
- `api/src/main/java/com/tonic/services/pathfinder/impl/LiveLayer.java` — snapshot fields/layout (`flags/solid/margins/instance`) handed to Rust per search; `InstanceMap.java` chunk decode for `templateKey/liveKeys`.
- `api/src/main/java/com/tonic/services/pathfinder/model/WalkerPath.java` — sole `Pathfinder` construction/`plan()` threading, teleport/transport execution kept Java-side that consumes Rust results as `Step`s.