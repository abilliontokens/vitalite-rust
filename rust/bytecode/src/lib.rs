//! Phase 7 helpers compiled to JVM bytecode by `rustc_codegen_jvm`
//! (pinned nightly-2026-10-23, backend commit 67e89c1b; see
//! `BACKEND.md` in this directory).
//!
//! Every group is a `pub mod` so it lowers to its own class
//! (`bytecode_spike::<group>`).
//!
//! One source, two builds: each group's functions live in the gate
//! crate that measures them (`rust/<unit>-rs/src/<group>.rs`), this
//! crate mounts them by path for the JVM classes, and the gate
//! crate's `port.rs` includes the same file for the native gate.
//! (Hosting the files in the gate crates is what lets them pass the
//! gate's runtime check, which forbids a port from taking a module
//! from outside its own crate.) The only backend-specific piece is
//! inside `distance.rs`: `sqrtf64` comes from
//! `core::intrinsics::sqrtf64` on the JVM target and from
//! `f64::sqrt` on a native build, cfg'd on `target_os = "jvm"`. The
//! `#![feature(core_intrinsics)]` below is the only such attribute
//! and lives only in this crate root, so the shared files (and the
//! gate crates) still build on stable.
//!
//! Backend traps designed around (each forced by an observed scan
//! failure in the spike; see the group files):
//! - free functions only, no `pub struct` wrappers (a wrapper emits a
//!   dead `Pointer.copyManagedValue` reference into `org/rustlang/core`);
//! - no `wrapping_abs`/`wrapping_neg` (they call `org/rustlang/core/num`):
//!   hand-written via `wrapping_sub` from zero, identical to Java
//!   `Math.abs`/`-x` including `MIN_VALUE`;
//! - no `f64::sqrt`/`f64::abs` method calls on the JVM target (they
//!   call `org/rustlang/std/f64` wrappers);
//! - scalars only: slice/array parameters, fixed-size array values and
//!   static-table indexing pull `Pointer`/`SliceView`/`Utf8View`
//!   into the generated class (probed 2026-12-15), so array-shaped
//!   originals are ported as scalar step functions.
//!
//! Java `int`/`long` arithmetic wraps; every operation that can
//! overflow uses `wrapping_*` so results match in both profiles.

#![feature(core_intrinsics)]

/// `Distance` int overloads (shared source:
/// `rust/distance-rs/src/distance.rs`).
#[path = "../../distance-rs/src/distance.rs"]
pub mod distance;

/// `WorldPointUtil` packing helpers (shared source:
/// `rust/world-point-util-rs/src/worldpoint.rs`).
#[path = "../../world-point-util-rs/src/worldpoint.rs"]
pub mod worldpoint;

/// `Compass` int helpers (shared source:
/// `rust/compass-rs/src/compass.rs`).
#[path = "../../compass-rs/src/compass.rs"]
pub mod compass;

/// `VarInt` scalar steps (shared source: `rust/varint-rs/src/varint.rs`).
#[path = "../../varint-rs/src/varint.rs"]
pub mod varint;

/// `TextUtil` codec steps (shared source:
/// `rust/text-util-rs/src/textutil.rs`).
#[path = "../../text-util-rs/src/textutil.rs"]
pub mod textutil;
