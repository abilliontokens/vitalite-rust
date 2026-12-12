# VitaLite Sailing → Rust: Contract Specs

## Cross-cutting decisions (apply to all units)

- **Rust owns static data once**: `SeaMap`, `SeaGraph`, rapids TSV patches live in Rust behind process-lifetime handles loaded once (`sea`, `graph`, `rapids` singletons). `SeaPlanner` per-call state (profile, rule, bounds, lane, fetid, gust, obstacles…) is passed per call — no Rust planner instance per Java `SeaPlanner` except the shared `KeptLine` cache (see sea-planner).
- **Java façades stay binary-compatible**: `SeaMap`, `SeaGraph`, `SeaPlanner`, `SeaRoute`, `BoatPose`, `BoatHull`, `BoatProfile`, `HullRule`, `WaterFamily`, `Compass`, `BoatKinematics`, `FetidWaters`, `Rapids`, `RapidsBoost`, `Heading` keep every public signature. Internals delete; bodies delegate to natives.
- **Resource bytes handoff (one-time)**: Java reads classpath resource → `byte[]` → `NativeSea.load*(byte[])`. Never per-tick. Resource *selection* (revision probing) stays Java (classpath probing, see sea-map).
- **No per-item JNI**: single-tile/single-cell natives exist only for compat/low-frequency callers. All loops (render blocks, hull fits, graph iteration, planner) use batched natives defined per unit.
- **Errors**: Rust `Err(String)`/`Err((class,msg))` → JNI `env.throw_new(class, msg)` with the original's exact class+message (cited per site). Null checks (`requireNonNull(x,"name")` → `NullPointerException("name")`) stay in Java façades.
- **Handles**: `long` from Rust registry (`RwLock<HashMap<i64, Arc<T>>>`, ids >0, never reused). `sea`/`graph` handles: static, never freed. Planner-state handles (per derived `SeaPlanner` façade): freed via `java.lang.ref.Cleaner` on the façade (no `close()` exists today; `SeaPilot.java:619` derives a planner per plan). Concurrent `plan()` calls must be safe (see threading).
- **Float policy (global)**: **Zero `float` anywhere** in `sea/*`, `sailing/*`, `Heading.java` (`\bfloat\b` grep: no matches). All floating point is `f64`. Policy: **embed Java-generated trig tables** (see heading-math) — do not trust Rust libm `sin/cos/atan2` to match Java's fdlibm intrinsics bit-for-bit. `Math.round(double)` ≡ `floor(a+0.5)` (negatives included: `Math.round(-1.5)=-1`); Rust: `(x+0.5).floor() as i64`, then `as i32` truncation matches Java `(int)` cast of the long.
- **`Math.hypot`**: used at `BoatHull.java:111` (clearanceToFit), `SeaPlanner.java:576` (pivotReach), `SeaPlanner.java:1886-1887` (Corridor.distance), `Sailing.java:742` (stays Java). Rust: start with `f64::hypot`; seam boundary cases must include corridor-distance/pivot-reach boundaries. If any flip appears, port fdlibm `hypot` (Java spec ≤1ulp) — that is the specified fallback, not a redesign.

---

## Unit `sea-map` — crate `rust/units/sea-map-rs`, class JVM-DATA

**Java sources**: `sea/SeaMap.java` (public façade + `Dock`), `sea/SeaCodec.java` (VSEA v1 read; `write` at `SeaCodec.java:34` has **no callers in repo** — only definition exists; dev tooling is external/absent → **write is NOT ported, deleted Java-side**), `sea/SeaGrid.java` (search-internal view — moves into `sea-planner` Rust, see there), `sea/WaterFamily.java`, `sea/FetidWaters.java` (Java-kept, see below), `sea/SeaView.java` (interface stays Java; Rust implements equivalent queries internally), docks (`SeaMap.Dock`, `SeaMap.java:226-309`).

**Resource selection (stays Java)**: `SeaMap.available(revision)` (`SeaMap.java:66-76`) probes `candidate = revision … revision-19` (`OLDEST_FALLBACK=20`, strict `> revision-20`) for `/com/tonic/services/pathfinder/sea-<rev>.dat`; returns first hit or `-1`. Only `sea-242.dat` is bundled (`api/src/main/resources/com/tonic/services/pathfinder/sea-242.dat`). `Sailing.sea()` (`Sailing.java:303-326`, `synchronized(LOADING)`) calls it, throws `IllegalStateException("no sea map is bundled for revision …")` on `-1`, notes fallback, then `SeaMap.load(revision)` → `IOException("<resource> not found on classpath")` if stream null (`SeaMap.java:82-93`). Rust receives the chosen revision's bytes; Java performs probing exactly as today.

**VSEA v1 layout** (`SeaCodec.java:75-115`, read-only port; GZIP over big-endian):
```
int32 MAGIC 0x56534541 ("VSEA") | u8 version==1
int32 regionCount
per region (sorted by writer; reader accepts any order):
  int32 regionId | 4096 bytes tile info (index=(x&63)*64+(y&63), SeaMap.java:214-217)
  int32 partialCount; per partial: int16 tileIndex, int16 cellMask
int32 dockCount
per dock: u8 dockId | int32 locId | tile(land) | tile(approach)
tile: int16 x (-1=null) | int16 y | u8 plane
```
Tile info byte: bits0-3 family (mask `0xF`), bit4 walkBlocked (`0x10`), clearance = `(byte&0xFF)>>>5` (0..7, `MOST_CLEARANCE`) (`SeaMap.java:110-133`). Cells: 4×4 sub-cells/tile, bit `row*4+col`, `ALL_CELLS=0xFFFF`; non-water or missing region → 0; water without partial entry → `ALL_CELLS` (`SeaMap.java:136-148`). `region(x,y)=(x>>6)<<8|(y>>6)` (`SeaMap.java:209-212`, arithmetic shifts — negative coords replicate).

**Calls to switch / delete / keep**:
- `Sailing.java:309,320` (`available`+`load`) → Java keeps probing, reads bytes, calls `loadSeaMap`; `SeaCodec.read` deleted.
- `Ports.java:80,108` (`sea.docks()`), `Sailing.java:381` (`Ports.load/placedOnly(sea())`) → `docks()` native (batched, below).
- `SailingRenderUtil.java:224-239` (`sea.isWater/cells/walkBlocked` per tile in render loop) → batched `queryBlock` (below); per-tile loop in Java deleted.
- `SailingRenderUtil.java:81` (`hull.offendingCells(sailing.sea(),…)`) → batched hull native in sea-planner unit.
- Keep in Java: `SeaMap.available/load(int)` signatures, `Dock` value class, probing loop, `WaterFamily` enum + `avoided(IntUnaryOperator)` (`WaterFamily.java:57-83`, needs `VarbitID` + client varbit reads — `Sailing.java:445`, `SeaPilot.java:627`). `FetidWaters` Java-kept: `holds/isEmpty/sameAs` used per-tick (`SeaPilot.java:461`, `SeaPilot.java:566-578`); Rust planner receives its tiles as snapshot (sea-planner). Its static `AHEAD_X/Y` table (`FetidWaters.java:23-31`) stays Java — no Rust copy needed.

**Bridge** — `NativeSea` (`com.tonic.nativebridge`):
```java
public static native long loadSeaMap(byte[] vseaGzip);              // throws IOException (exact msgs below)
public static native int  seaRegionCount(long sea);
public static native Object[] seaDocks(long sea);                   // {int[] dockIds, int[] locIds, int[] landXYZ, int[] approachXYZ} len=count, count*3; null tile = (-1,-1,0)
public static native int  seaInfo(long sea, int x, int y);          // info byte &0xFF, 0 if no region
public static native int  seaCells(long sea, int x, int y);         // &0xFFFF (compat/low-freq only)
public static native Object[] seaQueryBlock(long sea, int minX, int minY, int maxX, int maxY);
  // {int[] infoPacked, int[] cellsPacked}, index=(y-minY)*w+(x-minX), w=maxX-minX+1
```
Derived `family/isWater/walkBlocked/clearance/fullWater/waterAt` computed Java-side from `seaInfo/seaCells` bit ops (exact expressions `SeaMap.java:110-162`) — no extra natives. `family` may throw `IndexOutOfBoundsException("number="+n)` (`WaterFamily.java:48-55`) — Java-side, preserved.

**Rust** (`port.rs`):
```rust
pub struct SeaMap { /* densified at load: HashMap<i32, Box<[u8;4096]>>, HashMap<i32, Box<[u16;4096]>> cells, Vec<Dock> */ }
impl SeaMap {
  pub fn load_bytes(bytes: &[u8]) -> Result<SeaMap, String>;   // Err = exact IOException message
  pub fn info(&self, x: i32, y: i32) -> u8;
  pub fn cells(&self, x: i32, y: i32) -> u16;
  pub fn docks(&self) -> &[Dock]; pub fn region_count(&self) -> i32;
}
```
Densify cells at load (replicating `SeaMap.java:190-201`: non-water→0, water→partial&0xFFFF else 0xFFFF) — eliminates Java's lazy `AtomicReferenceArray` densify race (`SeaMap.java:167-188`); immutable after load ⇒ thread-safe. Errors: bad magic → `"not a sea map (bad magic 0x"+hex+")"` (`Integer.toHexString`, lowercase, no leading zeros — `SeaCodec.java:82`); bad version → `"unsupported sea map version "+v`; GZIP/truncation failures → propagate `IOException` with Java's message where capturable, else Rust error string of the corresponding `java.util.zip` failure (seam records actual class+message; see seam).

**Seam** — `com.tonic.seams.SeaMapSeam` (api module):
```java
public static String probe(int revision);        // {available, regionCount, dockCount, error}
public static String tile(int x, int y);          // {info, family, isWater, walkBlocked, clearance, cells, fullWater, error}
public static String block(int minX,int minY,int maxX,int maxY); // flattened info[]/cells[] as JSON arrays
public static String docks();                     // [{dockId,locId,land:[x,y,p]|null,approach:[...]}...]
public static String loadErrors(String hexGzip);  // crafted bytes -> {exception, message}
```
Inputs: generated from real `sea-242.dat` — (1) every dock land/approach tile ±1; (2) boundary tiles x∈{-65,-64,-1,0,63,64,65}×y likewise at real region edges; (3) full scan samples: every tile of 3 real regions + tiles with `cells!=0xFFFF` (partial-mask tiles, found by scanning loaded map); (4) hand cases: empty-gzip, bad magic, version=2, truncated mid-region, partialCount=0 region, dock with null land (x=-1).

**Traps**: signed `byte`→`&0xFF` before shifts; `short` cell masks sign-extend then `&0xFFFF`; `region()` arithmetic shift on negatives; `WaterFamily.of` throws for number≥14 (byte bits0-3 max 15 — a corrupt/ future map value 14/15 throws `IndexOutOfBoundsException`, replicate, don't clamp); GZIP must be fully consumed/validated as Java `GZIPInputStream+readFully` does (trailing garbage tolerated by Java reader after docks — replicate: stop after docks).

**Stays Java**: `WaterFamily.avoided` (varbit reads), `FetidWaters.holds` (per-tick), revision probing, `Dock`/`Ports` logic (`Ports.java:79-113`).

---

## Unit `sea-graph` — crate `rust/units/sea-graph-rs`, class JVM-DATA

**Java sources**: `sea/SeaGraph.java` (385 lines), `collision/SparseBitSet.java` **only as used here** (deserialization of node blob, `get`, `cardinality`, `nextSetBit` iteration). `SparseBitSet` itself stays (used by `GlobalCollisionMap`/`VcolCodec`, out of scope).

**Confirmed**: nothing else reads `graph.dat`. Grep for `graph.dat|SeaGraph.load` repo-wide: only `SeaGraph.RESOURCE` (`SeaGraph.java:25`), `SeaGraph.load()` (`:52-64`), and sole caller `Sailing.graph()` (`Sailing.java:335-351`). Binary match inside `graph.dat` itself only.

**GWEB v1 layout** (`SeaGraph.java:70-132`): `byte[4] "GWEB"` | `u8 version==1` | `int32 BE nodeBytesLen` + Java-serialized `SparseBitSet` blob (`ObjectInputStream`, `:105-114`) | LEB128-varint edgeCount (`:117-132`, throws `"varint too long"` at shift≥64) | per edge `int32 from, int32 to, int16 mask` (BE), **file order**.

**One-time converter** (deliverable, run once, then deleted with the seam at cutover): Java program `GraphV2Converter` (dev tool, e.g. `tools/` or a `main` in the test tree — not shipped) that:
1. Opens v1 `graph.dat`, parses sequentially exactly as `SeaGraph.load(InputStream)` does (magic/version/nodeBytes via `ObjectInputStream`→`SparseBitSet`, varint, edges) — **must preserve file edge order** (per-node neighbour order = file order, `SeaGraph.java:98-99`; do NOT iterate via `forEachEdge`, whose `Long2ShortOpenHashMap` key order would scramble adjacency and change `path()` tie-breaking).
2. Nodes via `nextSetBit(0)` ascending (same as `forEachNode`, `:190-196`).
3. Writes `graph.dat` v2 (below), validates: every node ≥0 (assert; plane≥8 would pack negative — `pack()` at `:140-143` `(plane&0xF)<<28` overflows sign; real file is plane 0), nodeCount == `cardinality()`.

**GWEB v2 layout** (all big-endian, no compression — delta from v1 is only the node blob + fixed edge count):
```
byte[4] "GWEB" | u8 version=2
int32 nodeCount
nodeCount × int32 packed node keys, strictly ascending
int32 edgeCount
per edge (original v1 file order): int32 from | int32 to | int16 mask
```
Rust `load_v2(&[u8])`: validate magic (`"not a sea graph (bad magic)"`), version (`"unsupported sea graph version "+v`); nodes → sorted `Vec<i32>` (binary search `hasNode`); adjacency `HashMap<i32,Vec<i32>>` built in file order (`add(target)` to source list, `add(source)` to target list — v1 `:98-99` verbatim); edge masks `HashMap<i64,i16>`, key `(min as u32 as i64)<<32|(max as u32)` (`edgeKey`, `:380-383`).

**Calls to switch / delete / keep**:
- `Sailing.java:343` `SeaGraph.load()` → Java reads v2 bytes, `NativeSeaGraph.loadSeaGraph(byte[])`; v1 parser + `readNodes/readVarInt` deleted.
- `SailingRenderUtil.java:257-282` (`graph()`, `forEachEdge/forEachNode`, `SeaGraph.x/y/plane`) → batched `graphNodes/graphEdges` natives; render loop stays Java over returned `int[]`.
- `SeaPlanner.webLine` (`SeaPlanner.java:1193-1211`: `nearestNode`×2 + `path`) → internal Rust (sea-planner); Java `SeaGraph.path/nearestNode` façade delegates to natives below.
- Keep Java: `pack/x/y/plane` static bit ops (`SeaGraph.java:140-166`, integer, used by render + external), `crossable` façade logic over `edgeMask` native (mask bit = `family.number()-1`, `:220-233`).

**Bridge** — `NativeSeaGraph`:
```java
public static native long loadSeaGraph(byte[] gwebV2);
public static native int  graphNodeCount(long g); public static native int graphEdgeCount(long g);
public static native int  graphHasNode(long g, int packed);        // 0/1 (compat)
public static native int[] graphNeighbours(long g, int packed);    // file-order adjacency, empty if none/not a node
public static native int[] graphNodes(long g);                     // ascending packed keys (render batch)
public static native int[] graphEdges(long g);                     // flattened [from,to]*, from<to (edgeKey order); ORDER DIFFERS from Java forEachEdge hash order — render-only consumer, accepted & documented
public static native int  graphEdgeMask(long g, int from, int to); // full-word order-insensitive; &0xFFFF
public static native int  graphNearestNode(long g, int x, int y, int plane, int maxRadius); // -1 none
public static native int[] graphPath(long g, int from, int to, int avoidedMask); // packed nodes in order; empty = none; from==to -> [from]
```
`avoidedMask`: bit `(familyNumber-1)` for number≥1 (matches edge-mask bits and `crossable`, `:227-230`); families outside 1..16 ignored by original check (`family.number()>=1 && <=Short.SIZE`) — Rust replicates.

**Rust** (`port.rs`):
```rust
pub struct SeaGraph { nodes: Vec<i32>, neighbours: HashMap<i32, Vec<i32>>, edge_masks: HashMap<i64, i16> }
impl SeaGraph {
  pub fn load_v2(bytes: &[u8]) -> Result<SeaGraph, String>;
  pub fn pack(x:i32,y:i32,plane:i32)->i32; pub fn x(p:i32)->i32; pub fn y(p:i32)->i32; pub fn plane(p:i32)->i32;
  pub fn has_node(&self, packed:i32)->bool; pub fn neighbours(&self, packed:i32)->&[i32];
  pub fn edge_mask(&self, from:i32,to:i32)->i32; pub fn crossable(&self,from:i32,to:i32,avoided_mask:u32)->bool;
  pub fn nearest_node(&self,x:i32,y:i32,plane:i32,max_radius:i32)->i32;
  pub fn path(&self,from:i32,to:i32,avoided_mask:u32)->Vec<i32>; // A*, Chebyshev, cap 100_000 polls (MOST_ITERATIONS :35,:302)
}
```
`nearestNode` (`:251-274`): exact centre first, then Chebyshev rings `r=1..maxRadius`, `dx=-r..r`, `dy=-r..r`, ring-only (`|dx|==r||dy==r`), first hit in that scan order — replicate order exactly (not distance-sort). `path` (`:283-323`): A* with `PriorityQueue<long[]>` ordered **only** by `f=tentative+distance` (`Comparator.comparingLong(a->a[0])`, `:312`) — Java heap tie order is heap-shape-dependent. **Trap**: Rust must replicate `java.util.PriorityQueue` array-heap sift-up/sift-down (strict `<` comparisons, same growth) over `(f,node)` entries `[f,node]` poll `[1]`, or seam diffs on equal-f routes will fail. Costs `defaultReturnValue(MAX_VALUE)`, parents default `-1`, closed-on-poll, `tentative<known` strict (`:318`) — all replicated verbatim.

**Seam** — `com.tonic.seams.SeaGraphSeam`:
```java
public static String stats();                                  // {nodes, edges}
public static String pack(int x,int y,int plane);              // {packed,x,y,plane} roundtrip
public static String nearest(int x,int y,int plane,int radius);
public static String neighbours(int packed);                   // [ints in order]
public static String edgeMask(int from,int to);
public static String path(int from,int to,int avoidedMask);    // {tiles:[[x,y,p]...], error}
public static String loadErrors(String hexV);                  // crafted v1 bytes (pre-cutover recording) -> {exception,message}
```
Inputs from real `graph.dat` via `SeaGraph.load()`: node samples (first/middle/last + every 997th ascending), `nearest` probes at every dock tile (from sea-map docks) and at (0,0),(8191,32767) corners with radii {0,1,3,100}; `path` pairs: dock-approach nearest-nodes pairwise (subset), same-node, unreachable pair (isolated node if exists else nearest(-1) case handled at façade), avoidedMask ∈ {0, all-bits, single-family bits}; loadErrors hand cases: bad magic, version 2-in-v1-framing, truncated node blob, edgeCount varint 10×`0x80`+`0x01`. **Note**: varint-too-long case has no v2 equivalent (fixed int32) — drop from Rust diff set, divergence deliberate/documented. Rust recording runs against converted v2; abstract inputs (packed keys) hide format shift.

**Traps**: `pack` int overflow (wrapping `<<28`); `distance` Chebyshev on unpacked coords (`:372-375`); `edgeKey` signed compare `a<=b` then unsigned-or; `neighbours` returns live `IntList` in Java (callers must not mutate — Rust returns slice copy via `int[]`); `forEachEdge` order change (above).

---

## Unit `rapids` — crate `rust/units/rapids-rs`, class JVM-DATA (decoder) + PURE (lookup)

**Java sources**: `sea/Rapids.java` (tile map + `Patch`), `sea/RapidsBoost.java` (pure state machine), `sailing/SeaRapids.java` (TSV decoder `read()` `:178-206` + live-loc merge `inView()` `:115-140`). Resources: `rapids-242.tsv` (98 lines: 2 comment lines + 96 patches `x<TAB>y<TAB>sizeX<TAB>sizeY<TAB>tier`, tiers 1-4).

**Decision**: Rust owns (a) TSV **decoder** and (b) tile-map **lookup + boost arithmetic** used inside the planner. Java keeps `SeaRapids.inView` live merging (needs `SeaWorld` locs/object IDs — client-thread data) and keeps pure-Java `Rapids`/`RapidsBoost` copies for per-tick SeaPilot state (`rapidsHere/entered/boost` tracking, `SeaPilot.java:85-88,627-630`) — duplication is tiny, deterministic, and seam-verified; planner receives a patches snapshot per call (sea-planner unit). `RapidsBoost.next` pure-int logic duplicated in Rust (below).

**TSV parse semantics to replicate exactly** (`SeaRapids.java:188-206`): UTF-8; skip `line.isBlank()` (Java 11 `String.isBlank`, Unicode whitespace) or `line.startsWith("#")` (only at col 0 — leading-space `#` is data → `NumberFormatException`); `line.split("\t")` (**trailing empty fields removed** by `String.split`); `parseInt(fields[0..4])` (extra fields ignored; <5 fields → `ArrayIndexOutOfBoundsException`); file order preserved; `List.copyOf`. Missing resource → empty list (not error); `IOException` → `UncheckedIOException(resource+" could not be read")`. Revision selection reuses `SeaMap.available(revision)` (`SeaRapids.java:172`) — Java-side probing, Rust decodes supplied bytes.

**Rapids map semantics** (`Rapids.java:108-121`): `packed = ((index+1)<<2)|stacks` (index = patch list order, later patches overwrite earlier tiles); `at` default 0; `patchOf=packed>>>2`, `stacksOf=packed&3`, `entered(here,before)= here!=0 && patchOf differs ? stacksOf(here):0` (`:144-166`). Key `(x as i64)<<32|(y as u32 as i64)`.

**RapidsBoost** (`RapidsBoost.java:54-72`): `next(stacks,clock,entered)`: entered>0 → `pack(min(15, stacks+(stacks==0?entered:1)),0)`; stacks==0→0; clock+1<15 → `(stacks,clock+1)`; else decay by 2, clock reset to `15-4=11`, 0→0. Pack `stacks<<8|clock`.

**Bridge** — `NativeRapids` (one-time + planner-internal; no per-tick native `at` — Java copy serves SeaPilot):
```java
public static native Object[] loadRapidsTsv(byte[] tsvUtf8); // {int[] flatPatches [x,y,sx,sy,tier]*, String errorOrNull} — decoder only, for SeaRapids.mapped()
```
Planner-internal rapids map built in Rust per plan call from flat boosting patches (sea-planner snapshot) — no handle.

**Rust** (`port.rs`):
```rust
pub struct Patch { pub x:i32, pub y:i32, pub size_x:i32, pub size_y:i32, pub stacks:i32 }
pub struct Placed { pub x:i32, pub y:i32, pub size_x:i32, pub size_y:i32, pub tier:i32 }
pub fn parse_tsv(content:&str) -> Result<Vec<Placed>, String>; // Err = Java exception message (see seam)
pub struct Rapids { /* HashMap<i64,i32> */ }
impl Rapids {
  pub fn from_patches(patches:&[Patch]) -> Result<Rapids,String>; // size/stacks validation msgs from Rapids.java:47-50
  pub fn at(&self,x:i32,y:i32)->i32; pub fn is_empty(&self)->bool;
}
pub fn patch_of(packed:i32)->i32; pub fn stacks_of(packed:i32)->i32; pub fn entered(here:i32,before:i32)->i32;
pub fn boost_next(stacks:i32,clock:i32,entered:i32)->i32; // packed; validates? Java RapidsBoost ctor validates ranges (msg :22-25) — Rust mirrors in from_* entry points used by planner input checks
```

**Seam** — `com.tonic.seams.RapidsSeam`:
```java
public static String parseTsv(String content);      // {patches:[[x,y,sx,sy,tier]...], error:{class,message}|null}
public static String lookup(int[] flatPatches, int[] queryXY); // flat=[x,y,sx,sy,stacks]* -> per query {packed,patch,stacks}
public static String entered(int[] flatPatches, int[] queryPairsXY); // pairs (here,before) tiles -> entered stacks
public static String boostNext(int stacks,int clock,int entered);      // {packed,stacks,clock,error}
```
Inputs: (1) real `rapids-242.tsv` content verbatim; (2) **exhaustive boost domain**: stacks 0..15 × clock 0..14 × entered 0..4 (1200 cases, generator loops seam); (3) hand TSV cases: blank/whitespace-only lines, `#` comment, indented `#`, CRLF line-endings, trailing-tab line (4 fields+tab → AIOOBE), 6-field line (extra ignored), non-numeric field, negative coords, zero-size patch (`Rapids.Patch` ctor throws `IllegalArgumentException "sizes must be positive and stacks 1 to 3, were …"` — note TSV tier 4 deadly never reaches `Patch` in `inView` split (tier<4 check) but decoder-side seam records it), overlapping patches (later wins), patch count 0. (4) lookup queries: every tile of 5 real patches + corners/edges/outside.

**Traps**: `String.split` trailing-empty removal; `parseInt` accepts `+`/`-`, rejects spaces/empty (`NumberFormatException: For input string: "…"` — replicate message); `isBlank` Unicode (e.g. U+00A0 is NOT blank in Java — `Character.isWhitespace(0xA0)==false`); patch overwrite order; `entered` compares patch *numbers* not stacks.

---

## Unit `sea-planner` — crate `rust/units/sea-planner-rs`, class JVM-DATA

**Java sources**: `sea/SeaPlanner.java` (2858 lines: public overloads `:150-714`, `Objective` `:405-633`, `planThroughAll` `:653`, `planAhead`×2 `:680,703`, `clearOf` `:842`, `Gust` `:870-963`, `Obstacles` `:969-1035`, private unified `plan` `:1047-1159`, `Search`/`SeaLine`/`Passage`/`Corridor`/`Barriers`/`Heap` (`:1695-1790`, fastutil-style sift) /`Nodes`/`Way`/`KeptLine`), `sea/SeaRoute.java` (result value + `Stats` + `Leg.legsOf`), `sea/BoatKinematics.java` (reimplemented internally; Java class stays as façade — see stays-Java), `sea/BoatProfile.java` (validation stays Java; speeds-table algorithm reimplemented in Rust), `sea/BoatHull.java`+`HullRule.java` (geometry reimplemented in Rust; Java façade delegates batched), `sea/BoatPose.java` (value class stays Java), `sea/Compass.java` (integer parts reimplemented in Rust; class stays Java), `sea/SeaGrid.java` (internal — deleted Java-side, Rust struct inside planner; **bounds quirk**: `REGIONS_X=256, REGIONS_Y=1024` (`SeaGrid.java:23-24`) ⇒ tiles with `x≥16384` or `y≥65536` or negative-region return no-region (info 0) — replicate), `sea/FetidWaters.java` (snapshot input only).

**Production call sites (only two)**:
- `SeaPilot.plan()` (`SeaPilot.java:616-670`): snapshot on tick thread, `CompletableFuture.supplyAsync(…, planning)` on single-thread executor `"sea-planner"` (`Sailing.java:34-39`). Calls `planner.planAhead(...)` `:638,642,646,649,653,657` (retry ladder is SeaPilot Java logic — stays). Planner derived `:619`: `sailing.planner().forProfile(profile)` → optional `.forTrial(bounds).withLane(lane)` → `.withFetid(pools)`.
- `Sailing.plan(...)` (`Sailing.java:434`): `planner().forProfile(now.profile).plan(start, goal, hull, now.avoided, avoid)` — **synchronous on caller thread** (`BoatPathing.findFullPath`, `BoatPathing.java:91`, documented "on the calling thread" `:77`). May run concurrently with the sea-planner thread ⇒ Rust `plan` must be thread-safe (immutable sea/graph; per-call `SeaGrid`/search state; `keptLine` behind `Mutex` touched only at get (`SeaPlanner.java:1075`) / set (`:1096`); `seaLinesSearched` `AtomicI32`).
- `planThrough/planWithin/planThroughAll` (`SeaPlanner.java:326-400,653`): **no production callers** (grep: definitions only) — kept as façade signatures funneling to the same native (`stop=false/true`, `obstacles=NONE`, `anytime=false`), arity/reach validation preserved.
- `SeaPlanner.clearOf` (`SeaPlanner.java:842`): `SeaPilot.java:552,785` (tick thread, per-tick with 2-pose list + held route). → batched native (below), one call per check.
- Hull natives consumers: `SeaPilot.java:785` `hull.fits(sea,next,CALIBRATED)`; `SailingRenderUtil.java:81` `offendingCells`; `SeaHazards.java:60-73` `hull.tiles(pose)` per vessel per tick (tick thread); `ClientSeaWorld.java:334-366` builds hull (Java, see stays-Java).

**Per-call snapshot (exact)** — one native entry for all Java overloads. Java façade state = {profile(4 ints), rule(walkBlockedBlocks, subCells, wholeRectangle, inset), racing+ bounds(minX,minY,maxX,maxY)|none, laneKeys, fetidKeys} stored in Rust `PlannerState` handle (created by `createPlanner`, derived copies share `Arc<Mutex<Option<KeptLine>>>` + `Arc<AtomicI32>` exactly like Java sharing `keptLine/seaLinesSearched` AtomicReferences across `forProfile/forTrial/withLane/withFetid` derivations, `SeaPlanner.java:189-227`). Per plan call:

```java
// NativeSeaPlanner
public static native Object[] planAhead(long plannerState, long nowNanosUnused0,
  int startFineX, int startFineY, int startAngle, int speed, int mode, int holdTicks,
  int gustFrom, int gustMoves, int gustImmune,
  int[] rapidsPatches,        // flattened [x,y,sizeX,sizeY,stacks]* boosting patches, Java order (SeaRapids.inView result)
  int rapidsStacks, int rapidsClock, int rapidsEntering,
  int foulingMoves, int foulingContact,   // contact 0/1
  int[] objectives,           // flattened [tileX,tileY,reach,byHull,swept]*, 1..4 entries
  int stop,                   // 0/1
  int hullHalfAcross, int hullHalfAlong,
  int avoidedMask,            // bit (number-1), number>=1; Rust derives hazards = mask minus NONE(0)/INLAND(13) bits (SeaPlanner.java:1193-1211 hazards())
  int[] avoidedTiles,         // flattened [x,y]* (pivot-cost tiles; SeaPilot:488-489 harmful+avoided, Sailing:396,411-412)
  int[] obstacleAlways,       // flattened [x,y]*
  int[] obstacleByTick,       // [count0, tiles0..., count1, tiles1...] from Obstacles.byTick (SeaHazards.now() shape, horizon 16)
  int anytime);               // 1 for planAhead, 0 otherwise
// returns Object[] { int[] poseTriples [fineX,fineY,angle]*, int[] throttles, int[] speeds,
//                    long statsMillis(=0 placeholder), int[] statsRest [polls,expansions,hullFits,pushes,peakOpen,tiles,cost,heuristic] }
// empty route: poseTriples length 0 (goal-water early exit: statsRest all 0 — SeaPlanner.java:1064-1070)
```
Java measures elapsed around the native call and substitutes `Stats.millis` (`(System.nanoTime()-started)/1_000_000`, `SeaPlanner.java:1157-1160`) — Rust returns 0; seam zeroes `millis`. Java then constructs `SeaRoute(poses,throttles,speeds,goal=lastObjective.tile,stats)` (legs derived Java-side `SeaRoute.java:148-163`).

**Validation site**: Rust (single site; Java keeps only null-checks). Exact messages: reach `IllegalArgumentException("reach must be at least 1, was "+reach)` (`:369,395` + `Objective` ctor `:412-420` incl `"a swept objective is reckoned from the pivot"`); objectives count `"there must be one to 4 objectives, were "+n` (`:656-659,709-712`, `SeaGrid.MOST_OBJECTIVES=4`); `"holdTicks and entering cannot be negative, were "+h+" and "+e` (`:1058-1061`); `"speed "+s+" is not one the boat moves at"` (`:1161-1170`, needs Rust speeds table); `"mode "+m+" is not a throttle mode"` (`:1172-1180`, modes order `[REVERSE=3,STOPPED=0,SLOW=1,FULL=2,READY=4]` internal indices — throttle values in result are raw mode ints via `MODES[stateMode]` `:2752`); profile ctor messages (`BoatProfile.java:28-44`) stay Java (profile constructed Java-side before native). Rust speeds table replicates `BoatProfile.speeds()` BFS (`BoatProfile.java:118-142`: TreeSet targets `{-slow,0,slow,full} ∪ {min(cap,full+64*stacks)+gust}`, queue from 0, ramp-step successors, loop while `size<=16` — replicate including the >16 exit quirk; Java ctor/`of()` already rejects/falls-back >16 before Rust sees it).

**Hull batched natives** (in `NativeSeaPlanner`, sea+graph handles passed):
```java
public static native int hullFits(long sea, int halfAcross,int halfAlong, int ruleFlags, int ruleInset, int fineX,int fineY,int angle); // ruleFlags bits:1 walkBlocked,2 subCells,4 wholeRect
public static native int[] hullOffending(long sea, int halfAcross,int halfAlong, int ruleFlags,int ruleInset, int fineX,int fineY,int angle); // [cellX,cellY]* stern-first (BoatHull.java offenders order: cellY outer asc, cellX inner asc)
public static native int[] hullTiles(int halfAcross,int halfAlong, int fineX,int fineY,int angle); // [tileX,tileY]* LinkedHashSet order (cellY asc, cellX asc, dedup) BoatHull.java:336-360
public static native int hullSweptFits(long sea, int halfAcross,int halfAlong,int ruleFlags,int ruleInset, int fromX,int fromY,int fromAngle,int toX,int toY,int toAngle);
public static native int hullClearanceToFit(int halfAcross,int halfAlong);
public static native int clearOf(long sea, int halfAcross,int halfAlong, int[] poseTriples, int from, int[] obstacleAlways, int[] obstacleByTick); // SeaPlanner.java:842-865 semantics
```
`BoatHull.of(sizeX,sizeY,pivotX,pivotY,Deck)` stays Java (deck-blocked callback over client deck tiles, `BoatHull.java:64-90`, `ClientSeaWorld.java:334-366` incl its own `Math.sin/cos/round` pivot rotation `:361-366` — client-thread, stays Java).

**Rust** (`port.rs`):
```rust
pub struct PlanInput { pub start:(i32,i32,i32), pub speed:i32, pub mode:i32, pub hold_ticks:i32,
  pub gust:Gust, pub rapids:Vec<Patch>, pub rapids_boost:(i32,i32), pub entering:i32, pub fouling:Fouling,
  pub objectives:Vec<Objective>, pub stop:bool, pub hull:(i32,i32), pub avoided_mask:u32,
  pub avoided_tiles:Vec<(i32,i32)>, pub obstacles:Obstacles }
pub struct PlanOutput { pub poses:Vec<(i32,i32,i32)>, pub throttles:Vec<i32>, pub speeds:Vec<i32>, pub stats:StatsRest }
pub fn plan_ahead(state:&PlannerState, input:&PlanInput) -> Result<PlanOutput,String>;
pub fn clear_of(sea:&SeaMap, hull:(i32,i32), poses:&[(i32,i32,i32)], from:usize, obstacles:&Obstacles) -> Result<bool,String>;
pub fn hull_fits(sea:&SeaMap, hull:(i32,i32), rule:HullRule, fine_x:i32,fine_y:i32,angle:i32)->bool;
// + hull_offending, hull_tiles, hull_swept_fits, clearance_to_fit
```
Internal Rust must replicate, verbatim-structured: `Search` (stateKey packing shifts `:90-111,:1318-1330`, `entry(f,node)=f<<32|node` `:2405-2408`, `Heap` fastutil sift `:1695-1790` — **do not use std BinaryHeap**), heuristic `(long)(tentative + weight*heuristic)` cast (`:2491`, weight `1.25` / `1.0` if fetid non-empty `:2046`), iteration caps (`MOST_ITERATIONS=2_000_000`, ahead `200_000` when speed≠0 `:2190`), fallback chain keptLine→webLine→SeaLine→wider-slack / anytime-partial (`:1075-1145`), `advances()` tables from `BoatKinematics.advanceX/Y` at 16 bearings (`:1235-1247`), `slacks()` (`:1255-1265`), `stepHeadings` 5×5 table (`:1218-1227`, values from `Compass.bearing` — embed Java-generated constants, see heading-math), `Corridor.distance` point-segment f64 (`:1879-1888`), `Barriers` sin/cos via embedded tables (`:1941-1989`), `Objective.passedBy/crosses/pivotReach` (`:494-576`: f64 slab test with ±∞, `Math.ceil(Math.hypot(...))`), `Passage` clearance/fits caches (`:1448-1540`), `SeaLine` cost field (`:1554-1692`), fetid pool field/contact costs (`:2145`, constants `:70-75`), `tileKey` 16-bit mask (`:1213-1216` — lane/avoided keys wrap at 65536, replicate).

PlannerState handle lifecycle: `createPlanner(sea,graph,profile4,ruleFlags,inset)` → long; `derivePlanner(long parent, profile4changedFlag…, racing,bounds,laneKeys,fetidKeys)` sharing keptLine/seaLines arcs; `freePlanner(long)` via Cleaner. `seaLinesSearched()` getter native int.

**Seam** — `com.tonic.seams.SeaPlannerSeam` (api module; loads real `SeaMap`/`SeaGraph` once):
```java
public static String plan(String scenarioJson);
  // scenario: {op:"plan"|"planThrough"|"planWithin"|"planThroughAll"|"planAhead", profile:[full,slow,ramp,cap]|null(RAFT),
  //   rule:{walk,sub,whole,inset}|null(CALIBRATED), bounds:[x1,y1,x2,y2]|null, lane:[[x,y]...], fetid:[[x,y]...],
  //   start:[fineX,fineY,angle], speed, mode, holdTicks, gust:[from,moves,immune]|boostMoves,
  //   rapidsPatches:[[x,y,sx,sy,stacks]...], rapidsBoost:[stacks,clock], entering, fouling:[moves,contact],
  //   objectives:[[x,y,reach,byHull,swept]...], stop, hull:[halfAcross,halfAlong],
  //   avoidedMask, avoidedTiles:[[x,y]...], obstacles:{always:[[x,y]...], byTick:[[[x,y]...],...]}}
  // out: {poses:[[fx,fy,ang]...], throttles:[...], speeds:[...], goal:[x,y]|null, empty, stats:{polls,expansions,hullFits,pushes,peakOpen,tiles,cost,heuristic}, error:{class,message}|null}  // millis omitted
public static String clearOf(String scenarioJson); // {poses, from, hull, obstacles, seaTiles...} -> {clear:bool,error}
public static String hull(String scenarioJson);    // {op:"fits"|"offending"|"tiles"|"sweptFits"|"clearanceToFit", hull, rule, pose(s)} -> result
```
Input generation (Java generator walking real data, JSONL scenarios):
1. **Dock-to-dock**: all ordered pairs (subset: every dock land tile → every other dock approach, heading = `Compass` bearing via `BoatPose.atTile(land, headingToward)`), RAFT + one upgraded profile `(256,64,64,384)` (valid: multiples of ramp, ≤16 speeds), hulls: generator reads real boat hull dims via `ClientSeaWorld` path if available else synthetic grid `{(128,256),(192,384),(256,512),(64,64),(320,640)}`.
2. **Open-water hops**: start tiles found by scanning real map for `family==WATER && fullWater && clearance>=3`, spaced grid; goals at ±{5,20,100,500} tiles in 8 compass dirs, headings {0,4,8,12}, speeds {0,slow,full} (mode matching), holdTicks {0,1,3}.
3. **Edge/failure**: goal on land (early-empty zero stats); goal family ∈ avoidedMask (early-empty); enclosed-water/unreachable (anytime=false → empty with stats; anytime=true via planAhead → partial route — critical case); goal = start tile; objective reach {1,2,5}; byHull/swept variants; 4 objectives (max) and 5 (validation error); speed not in profile speeds (error); mode 5/-1 (error); holdTicks -1 (error).
4. **Dynamics**: rapids patches (real TSV subset) crossing the hop path + boost (stacks,clock) ∈ {(0,0),(5,0),(15,14),(3,14)} + entering {0,1,3}; gust {from,moves,immune} ∈ {(0,0,0),(0,5,0),(1,5,10),(3,40,50)} (mirrors SeaPilot trim-delay pattern `:638`); fetid tiles at start pose + ahead, fouling moves ∈ {0,1,6}×contact {0,1} (withFetid on/off — note weight switch 1.25→1.0); obstacles: always-tile on straight path, byTick[0..16] squares (SeaHazards shapes: boats/strikes/sharks squares), empty-obstacles retry-equivalent inputs.
5. **Trial**: bounds box clipping hop + lane tiles along straight line (withLane overload path `:619`).
6. **Hull seam inputs**: poses at partial-mask boundary tiles (cells≠0xFFFF, from map scan) × all 2048 angles for 2 hulls (exhaustive angle sweep at 3 boundary poses), aligned (offset 0) vs unaligned (offset 1,17,31) pivots, STRICT vs CALIBRATED rules; sweptFits from→to across a coast corner.

**Traps**: `System.nanoTime` only in stats.millis (excluded); `PriorityQueue`/`Heap` tie-order (above); `HashMap` iteration — search uses membership-only maps (`fitsByHeading`, `avoidedKeys`, lane set) except `SeaGraph.neighbours` order (preserved in v2) and `Obstacles.byTick` list order (Java `List<Set>` — Rust consumes flattened arrays in list order; set iteration during flattening is order-irrelevant as Rust rebuilds sets); `Math.floorMod` turn cost (`:2606`); int overflow in `stateKey`/`poseKey` shifts (i64 wrapping); `SeaGrid` 256×1024 region bound; `speedIndex/modeIndex` linear-search validation; `legsOf` (Java-side, unchanged).

**Stays Java**: `SeaPilot` retry/trim decision logic, `SeaHazards`/`CloudStrikes`/`FetidPools`/`SeaRapids.inView` live reads, `SailDrive` execution, `BoatKinematics` runtime stepping (see heading-math), `SeaRoute` construction/legs, all `SeaPlanner` public signatures + `Objective/Gust/Obstacles` value classes (binary compat), `forProfile/forTrial/withLane/withFetid` derivation semantics (façade creates Rust derived state).

---

## Unit `heading-math` — **decision: STAYS JAVA, no Rust crate**

**Java sources**: `api/game/sailing/Heading.java` (`getOptimalHeading` `:51-92`), `sea/Compass.java` (all), `sea/BoatKinematics.java` (runtime stepping), `sea/BoatPose.advanced` (`BoatPose.java:76-80`).

**Rationale (exact)**: every runtime use is tiny-per-call with no batching opportunity, and all are public/external or per-tick Java paths: `Heading.getOptimalHeading` ← `SailingAPI.directHeading` (`SailingAPI.java:100`, one call per user action); `Compass.shortestArc/name/bearingOf` ← `SeaPilot.java:471-474` (per tick), `ClientSeaWorld.java:331` (per pose read), `BoatOverlay.java:62` (per frame); `BoatKinematics.step` ← `SailingRenderUtil.java:206` (render loop, ≤ ticks ahead), `SeaPilot.java:784` (per planning-failure tick); `BoatPose.advanced` ← render/prediction only. A JNI crossing (~100ns) buys nothing over ~10ns of Java double math, and `Heading`/`Compass` are binary-compat surface (`com.tonic.api.game.sailing.Heading` enum used by external plugins via `SailingAPI`).

**BoatKinematics trig answer**: **doubles, no integer trig tables**. `advanceX/Y` compute `Math.sin/cos(angle*(2*Math.PI/2048))` per call (`BoatKinematics.java:266,277`), then `(int)Math.round(delta/32)*32` (`:280-283`). (`SeaPlanner.advances()` precomputes a 16-heading subset table from these — Rust planner does the same internally.)

**What Rust needs from this unit (embedded constants, generated once from Java)**:
1. `SIN512`/`COS512` — no: full **2048-entry** `f64` tables `sin(angle*(2π/2048))`, `cos(…)` for angle 0..2047, generated by a one-time Java program printing `Double.doubleToRawLongBits(Math.sin(...))` (same expression as `BoatHull.java:36-37`, `FetidWaters.java:27-29`, `BoatKinematics.java:266,277`, `BoatPose.java:78-79`, `SeaPlanner.java:557,1944`). Embed as `u64` bit patterns in `sea-planner-rs` (`sin_table.rs`). This covers hull geometry, fetid-ahead (planner-internal), barriers, objective passedBy, and planner advances — bit-exact regardless of Rust libm.
2. `STEP_HEADINGS[5][5]` (`SeaPlanner.java:1218-1227`): `Compass.of(Compass.bearing(0,0,dx,dy))` for dx,dy∈[-2,2] — generate with the same Java program, embed 25 constants. (`bearing` itself — `Math.atan2` at `Compass.java:30` — stays Java; only these 25 outputs cross into Rust.)
3. `Heading.getOptimalHeading` arithmetic if ever needed: `atan2(deltaY,deltaX)` → `toDegrees` (×`180/π`) → `(270-deg)` normalized by ±360 loops → `(int)((deg+11.25)/22.5)%16` (`Heading.java:58-81`). Not ported; recorded here so the decision is auditable. Note truncating `(int)` cast incl. negative intermediate (before normalization deg∈[270-180,270+180] → after loops [0,360)).

**Float/double inventory for the plan** (sea/* + runtime sailing + Heading; `tan/exp/log/pow/floor`: **none** — only `Math.floorMod` int at `SeaPlanner.java:2606`):
| Site | Ops |
|---|---|
| `BoatKinematics.java:266,277,282` | sin, cos, round(÷32) |
| `BoatPose.java:78-79` | sin, cos, round (no grid) |
| `BoatHull.java:36-37` (static SIN/COS[2048]); uses `:111` ceil(hypot), `:188-210` ceil(abs*sin*along+…), cell rotate doubles; `offenders` ~`:265-290`; `tiles` ~`:343-355`; `sweptFits` int-only | sin/cos tables, ceil, hypot |
| `FetidWaters.java:27-29` | sin, cos, round ×2048 static |
| `Compass.java:13,30` | atan2, round (UNITS const) |
| `SeaPlanner.java:45,49,2046,2491` | double weight 1.25/1.0, `(long)(tentative+weight*h)` |
| `SeaPlanner.java:502-541` | double slab enter/leave (`entered/left`), ±∞ |
| `SeaPlanner.java:557-562,576` | sin/cos (passedBy byHull), ceil(hypot) (pivotReach) |
| `SeaPlanner.java:1879-1887` | hypot point-segment distance (Corridor) |
| `SeaPlanner.java:1944-1946,1977-1985` | sin/cos + double rotate (Barriers) |
| `ClientSeaWorld.java:361-366` | sin, cos, round (Java-stays) |
| `Sailing.java:742` | round(hypot/ramp) (Java-stays) |
| `Heading.java:58,61,69-81` | atan2, toDegrees (Java-stays) |

**Seam**: none (stays Java). Verification: existing Java unit tests + generator comparison for the two embedded tables (diff Java-generated constants vs Rust tables in CI gate: all 2048×2 sin/cos bits + 25 step-headings must match exactly).

**Traps if revisited**: Java `Math.round` on negatives/`NaN`; `(int)` truncation vs rounding in `Heading:81`; `Compass.of` integer division after `+STEP/2` (`Compass.java:41-44`); `shortestArc` range asymmetric [-1023,1024] (`:59-68`).

**Stays Java**: everything in this unit.

---

## Call-site / thread summary

| Caller (file:line) | Calls | Thread |
|---|---|---|
| `Sailing.java:309,320,343,364` | `SeaMap.available/load`, `SeaGraph.load`, `new SeaPlanner` | any (guarded `synchronized(LOADING)` `:305,337,360`) |
| `Sailing.java:381` via `Ports.java:80,108` | `sea().docks()` | caller (init/client) |
| `Sailing.java:434` | `planner().forProfile(p).plan(…)` | **caller thread, synchronous** (`BoatPathing.java:91`) |
| `SeaPilot.java:636-657` | `planner.planAhead(…)` ×6 (retry ladder) | `"sea-planner"` single-thread executor (`Sailing.java:34-39`) |
| `SeaPilot.java:552,785` | `SeaPlanner.clearOf`, `hull.fits` | client tick thread |
| `SeaHazards.java:46-57` | builds `Obstacles` (uses `BoatHull.tiles`) | client tick thread |
| `SailingRenderUtil.java:81,206,224,257` | `offendingCells`, `BoatKinematics.step`, `sea.*` loop, `graph().forEach*` | overlay/render thread |
| `ClientSeaWorld.java:331,334-366` | `BoatPose` ctor, `BoatHull.of` | client thread (`world.invoke`) |
| `SailingAPI.java:100` | `Heading.getOptimalHeading` | client/main thread |

**Java classes calling the ported units**: `Sailing` (loaders + sync plan), `SeaPilot` (planAhead/clearOf/fits), `BoatPathing` (sync plan), `Ports` (docks), `SailingRenderUtil` (sea/graph/kinematics), `SeaHazards` (hull tiles), `ClientSeaWorld` (hull construction), `SailDrive` (`SeaPlanner.Objective` ctor only, `:506`), `BoatOverlay` (`Compass.name`), `SailingAPI` (`Heading`). No other callers; `planThrough*`/`planWithin`/`SeaCodec.write` unused in production.

### Critical Files for Implementation

- `api/src/main/java/com/tonic/services/pathfinder/sailing/sea/SeaPlanner.java` — 2858-line search to port verbatim-structurally (Heap `:1695`, entry packing `:2405`, fallback chain `:1075-1145`); snapshot/validation/stats contracts all derive from here.
- `api/src/main/java/com/tonic/services/pathfinder/sailing/sea/SeaGraph.java` — GWEB v1 parser + `path`/`nearestNode` exact tie-order; converter source of truth for v2.
- `api/src/main/java/com/tonic/services/pathfinder/sailing/sea/SeaMap.java` + `SeaCodec.java` — VSEA v1 layout, revision probing, densify/cells semantics.
- `api/src/main/java/com/tonic/services/pathfinder/sailing/SeaPilot.java` — planAhead snapshot fields, trim/retry ladder boundaries (what stays Java), fetid/gust/rapids/fouling provenance (`:616-657`).
- `api/src/main/java/com/tonic/services/pathfinder/sailing/sea/BoatKinematics.java` + `BoatHull.java` + `Compass.java` — double-trig advance/hull geometry that the embedded-table float policy must match bit-exactly.