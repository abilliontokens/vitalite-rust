//! ADR-023 JNI transfer helpers: region copies into thread-local scratch buffers
//! and single-shot result-array builders. No critical-region JNI calls are used.

use jni::Env;
use jni::errors::Result as JniResult;
use jni::objects::{
    JBooleanArray, JByteArray, JDoubleArray, JIntArray, JLongArray, JObject, JObjectArray,
    JPrimitiveArray, TypeArray,
};
use jni::strings::JNIStr;
use jni::sys::jbyte;
use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::thread::LocalKey;

const MAX_POOLED_BUFFERS: usize = 8;
const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;

thread_local! {
    static SCRATCH_BOOL: RefCell<Vec<Vec<bool>>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_U8: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_I8: RefCell<Vec<Vec<i8>>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_I32: RefCell<Vec<Vec<i32>>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_I64: RefCell<Vec<Vec<i64>>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_F64: RefCell<Vec<Vec<f64>>> = const { RefCell::new(Vec::new()) };
}

/// RAII handle to a thread-local `Vec<T>` scratch buffer that retains capacity across calls.
pub struct ScratchVec<T: 'static> {
    buf: Vec<T>,
    pool: &'static LocalKey<RefCell<Vec<Vec<T>>>>,
}

impl<T: 'static> ScratchVec<T> {
    fn acquire(pool: &'static LocalKey<RefCell<Vec<Vec<T>>>>, min_cap: usize) -> Self {
        let mut buf = pool
            .try_with(|cell| cell.borrow_mut().pop())
            .ok()
            .flatten()
            .unwrap_or_default();
        buf.clear();
        if buf.capacity() < min_cap {
            buf.reserve(min_cap - buf.len());
        }
        Self { buf, pool }
    }

    pub fn as_mut_vec(&mut self) -> &mut Vec<T> {
        &mut self.buf
    }

    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }
}

impl<T: 'static> Deref for ScratchVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.buf
    }
}

impl<T: 'static> DerefMut for ScratchVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buf
    }
}

impl<T: 'static> Drop for ScratchVec<T> {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.buf);
        let retained_bytes = buf.capacity().saturating_mul(std::mem::size_of::<T>());
        if retained_bytes == 0 || retained_bytes > MAX_RETAINED_BYTES {
            return;
        }
        buf.clear();
        let _ = self.pool.try_with(|cell| {
            let mut stack = cell.borrow_mut();
            if stack.len() < MAX_POOLED_BUFFERS {
                stack.push(buf);
            }
        });
    }
}

pub fn scratch_bool(min_cap: usize) -> ScratchVec<bool> {
    ScratchVec::acquire(&SCRATCH_BOOL, min_cap)
}

pub fn scratch_u8(min_cap: usize) -> ScratchVec<u8> {
    ScratchVec::acquire(&SCRATCH_U8, min_cap)
}
pub fn scratch_i8(min_cap: usize) -> ScratchVec<i8> {
    ScratchVec::acquire(&SCRATCH_I8, min_cap)
}

pub fn scratch_i32(min_cap: usize) -> ScratchVec<i32> {
    ScratchVec::acquire(&SCRATCH_I32, min_cap)
}

pub fn scratch_i64(min_cap: usize) -> ScratchVec<i64> {
    ScratchVec::acquire(&SCRATCH_I64, min_cap)
}

pub fn scratch_f64(min_cap: usize) -> ScratchVec<f64> {
    ScratchVec::acquire(&SCRATCH_F64, min_cap)
}

/// Copies a Java primitive array into `out` via `Get<Type>ArrayRegion`.
pub fn copy_primitive_array<T: TypeArray + Default + Copy>(
    env: &Env<'_>,
    array: &JPrimitiveArray<'_, T>,
    out: &mut Vec<T>,
) -> JniResult<()> {
    let len = array.len(env)?;
    out.clear();
    out.resize(len, T::default());
    if len > 0 {
        array.get_region(env, 0, out.as_mut_slice())?;
    }
    Ok(())
}

/// Copies a `int[]` into a reusable thread-local `ScratchVec<i32>`.
pub fn read_int_array(env: &Env<'_>, array: &JIntArray<'_>) -> JniResult<ScratchVec<i32>> {
    let len = array.len(env)?;
    let mut out = scratch_i32(len);
    out.as_mut_vec().resize(len, 0);
    if len > 0 {
        array.get_region(env, 0, &mut out)?;
    }
    Ok(out)
}

/// Copies a `long[]` into a reusable thread-local `ScratchVec<i64>`.
pub fn read_long_array(env: &Env<'_>, array: &JLongArray<'_>) -> JniResult<ScratchVec<i64>> {
    let len = array.len(env)?;
    let mut out = scratch_i64(len);
    out.as_mut_vec().resize(len, 0);
    if len > 0 {
        array.get_region(env, 0, &mut out)?;
    }
    Ok(out)
}

/// Copies a `double[]` into a reusable thread-local `ScratchVec<f64>`.
pub fn read_double_array(env: &Env<'_>, array: &JDoubleArray<'_>) -> JniResult<ScratchVec<f64>> {
    let len = array.len(env)?;
    let mut out = scratch_f64(len);
    out.as_mut_vec().resize(len, 0.0);
    if len > 0 {
        array.get_region(env, 0, &mut out)?;
    }
    Ok(out)
}

/// Copies a `byte[]` into a reusable thread-local `ScratchVec<u8>`.
pub fn read_byte_array(env: &Env<'_>, array: &JByteArray<'_>) -> JniResult<ScratchVec<u8>> {
    let len = array.len(env)?;
    let mut raw = scratch_i8(len);
    raw.as_mut_vec().resize(len, 0);
    if len > 0 {
        array.get_region(env, 0, &mut raw)?;
    }
    let mut out = scratch_u8(len);
    out.as_mut_vec().extend(raw.iter().map(|&b| b as u8));
    Ok(out)
}

/// Copies a `boolean[]` into a reusable thread-local `ScratchVec<bool>`.
pub fn read_boolean_array(env: &Env<'_>, array: &JBooleanArray<'_>) -> JniResult<ScratchVec<bool>> {
    let len = array.len(env)?;
    let mut out = scratch_bool(len);
    out.as_mut_vec().resize(len, false);
    if len > 0 {
        array.get_region(env, 0, &mut out)?;
    }
    Ok(out)
}

/// Allocates a Java primitive array and fills it with a single `Set<Type>ArrayRegion`.
pub fn new_primitive_array<'local, T: TypeArray>(
    env: &mut Env<'local>,
    data: &[T],
) -> JniResult<JPrimitiveArray<'local, T>> {
    let arr = JPrimitiveArray::new(env, data.len())?;
    if !data.is_empty() {
        arr.set_region(env, 0, data)?;
    }
    Ok(arr)
}

/// Allocates a `byte[]` and fills it from `data` via `SetByteArrayRegion`.
pub fn new_byte_array<'local>(env: &mut Env<'local>, data: &[u8]) -> JniResult<JByteArray<'local>> {
    let arr = JByteArray::new(env, data.len())?;
    if !data.is_empty() {
        let mut raw = scratch_i8(data.len());
        raw.as_mut_vec().extend(data.iter().map(|&b| b as jbyte));
        arr.set_region(env, 0, &raw)?;
    }
    Ok(arr)
}

/// Allocates a `boolean[]` and fills it from `data` via `SetBooleanArrayRegion`.
pub fn new_boolean_array<'local>(
    env: &mut Env<'local>,
    data: &[bool],
) -> JniResult<JBooleanArray<'local>> {
    new_primitive_array(env, data)
}

/// Allocates an `int[]` and fills it via `SetIntArrayRegion`.
pub fn new_int_array<'local>(env: &mut Env<'local>, data: &[i32]) -> JniResult<JIntArray<'local>> {
    new_primitive_array(env, data)
}

/// Allocates a `long[]` and fills it via `SetLongArrayRegion`.
pub fn new_long_array<'local>(
    env: &mut Env<'local>,
    data: &[i64],
) -> JniResult<JLongArray<'local>> {
    new_primitive_array(env, data)
}

/// Allocates a `double[]` and fills it via `SetDoubleArrayRegion`.
pub fn new_double_array<'local>(
    env: &mut Env<'local>,
    data: &[f64],
) -> JniResult<JDoubleArray<'local>> {
    new_primitive_array(env, data)
}

/// Allocates an `Object[]` (or `String[]` etc.) with null initial elements.
pub fn new_object_array<'local>(
    env: &mut Env<'local>,
    element_class: &JNIStr,
    length: usize,
) -> JniResult<JObjectArray<'local>> {
    let cls = env.find_class(element_class)?;
    let null_obj = JObject::null();
    env.new_object_array(length as jni::sys::jsize, cls, null_obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_reuses_capacity_across_calls() {
        let cap = {
            let mut s = scratch_i32(1024);
            s.as_mut_vec().extend(0..1024);
            assert_eq!(s.len(), 1024);
            s.capacity()
        };
        assert!(cap >= 1024);

        let s2 = scratch_i32(64);
        assert!(s2.is_empty());
        assert_eq!(s2.capacity(), cap);
    }

    #[test]
    fn scratch_supports_multiple_concurrent_borrows() {
        let mut a = scratch_i64(16);
        let mut b = scratch_i64(32);
        a.as_mut_vec().extend([1, 2, 3]);
        b.as_mut_vec().extend([10, 20, 30, 40]);
        assert_eq!(&*a, &[1, 2, 3]);
        assert_eq!(&*b, &[10, 20, 30, 40]);
    }

    #[test]
    fn scratch_drops_oversized_buffers_instead_of_hoarding() {
        let huge_elems = (MAX_RETAINED_BYTES / std::mem::size_of::<u8>()) + 1024;
        {
            let mut huge = scratch_u8(huge_elems);
            huge.as_mut_vec().push(1);
            assert!(huge.capacity() >= huge_elems);
        }
        let next = scratch_u8(16);
        assert!(next.capacity() < huge_elems);
    }
}
