use slab::Slab;
use std::sync::{Arc, Mutex, MutexGuard};

/// The largest generation a handle carries: it stays below bit 63, so a handle is never negative.
const GENERATION_MAX: u32 = 0x7FFF_FFFF;
/// The bits of a handle that hold the slab index plus one.
const SLOT_MASK: i64 = 0xFFFF_FFFF;

/// A registered value and the generation of the insert that made it.
struct Entry<T> {
    generation: u32,
    value: Arc<T>,
}

struct Inner<T> {
    entries: Slab<Entry<T>>,
    /// The generation the last insert took, 0 before the first.
    generation: u32,
}

/// Thread-safe handle registry mapping `i64` JNI handles to `Arc<T>`.
///
/// A handle is the generation of its insert in bits 32..63 and the slab index plus one in bits 0..32. The slab
/// reuses the slots of removed values, so the generation is what tells a stale handle from the live one that took
/// its slot: a handle that has been removed never resolves again. Handle `0`, negative values and any handle no
/// insert made are always invalid.
pub struct HandleRegistry<T> {
    inner: Mutex<Inner<T>>,
}

impl<T> HandleRegistry<T> {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: Slab::new(),
                generation: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<T>> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The slab index and the generation a handle names, or `None` for a handle no insert can have made.
    fn split(handle: i64) -> Option<(usize, u32)> {
        if handle <= 0 {
            return None;
        }
        let slot = u32::try_from(handle & SLOT_MASK).ok()?;
        let index = usize::try_from(slot.checked_sub(1)?).ok()?;
        let generation = u32::try_from(handle >> 32).ok()?;
        Some((index, generation))
    }

    pub fn insert(&self, value: T) -> i64 {
        let mut guard = self.lock();
        let generation = if guard.generation >= GENERATION_MAX {
            1
        } else {
            guard.generation + 1
        };
        guard.generation = generation;
        let index = guard.entries.insert(Entry {
            generation,
            value: Arc::new(value),
        });
        // A registry never holds 2^32 values; if it did, the slot would saturate to one that nothing resolves.
        let slot = u32::try_from(index + 1).unwrap_or(u32::MAX);
        (i64::from(generation) << 32) | i64::from(slot)
    }

    pub fn get(&self, handle: i64) -> Option<Arc<T>> {
        let (index, generation) = Self::split(handle)?;
        let guard = self.lock();
        let entry = guard.entries.get(index)?;
        (entry.generation == generation).then(|| Arc::clone(&entry.value))
    }

    pub fn remove(&self, handle: i64) -> Option<Arc<T>> {
        let (index, generation) = Self::split(handle)?;
        let mut guard = self.lock();
        if guard.entries.get(index)?.generation != generation {
            return None;
        }
        guard.entries.try_remove(index).map(|entry| entry.value)
    }
}

impl<T> Default for HandleRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{GENERATION_MAX, HandleRegistry, SLOT_MASK};

    #[test]
    fn insert_get_remove_lifecycle() {
        let reg = HandleRegistry::new();
        assert!(reg.get(0).is_none());
        assert!(reg.get(-1).is_none());
        assert!(reg.remove(0).is_none());

        let h1 = reg.insert(String::from("alpha"));
        let h2 = reg.insert(String::from("beta"));
        assert!(h1 > 0);
        assert!(h2 > 0);
        assert_ne!(h1, h2);

        assert_eq!(reg.get(h1).as_deref().map(String::as_str), Some("alpha"));
        assert_eq!(reg.get(h2).as_deref().map(String::as_str), Some("beta"));

        let removed = reg.remove(h1);
        assert_eq!(removed.as_deref().map(String::as_str), Some("alpha"));
        assert!(reg.get(h1).is_none());
        assert!(reg.remove(h1).is_none());
        assert_eq!(reg.get(h2).as_deref().map(String::as_str), Some("beta"));
    }

    #[test]
    fn a_removed_handle_never_resolves_again_even_when_its_slot_is_reused() {
        let reg = HandleRegistry::new();
        let old = reg.insert(String::from("old"));
        assert!(reg.remove(old).is_some());

        let new = reg.insert(String::from("new"));
        // the slab gave the freed slot to the new value, so only the generation tells the two handles apart
        assert_eq!(old & SLOT_MASK, new & SLOT_MASK);
        assert_ne!(old, new);
        assert!(reg.get(old).is_none());
        assert!(reg.remove(old).is_none());
        // the stale remove did not touch the value that took the slot
        assert_eq!(reg.get(new).as_deref().map(String::as_str), Some("new"));
        assert_eq!(reg.remove(new).as_deref().map(String::as_str), Some("new"));
    }

    #[test]
    fn handles_no_insert_made_are_invalid() {
        let reg = HandleRegistry::new();
        let live = reg.insert(String::from("live"));
        // zero, negatives, slot zero, generation zero, and a generation no insert has reached
        for invalid in [0, -1, i64::MIN, 1 << 32, live & SLOT_MASK, live + (1 << 32)] {
            assert!(reg.get(invalid).is_none(), "{invalid}");
            assert!(reg.remove(invalid).is_none(), "{invalid}");
        }
        assert_eq!(reg.get(live).as_deref().map(String::as_str), Some("live"));
    }

    #[test]
    fn generations_wrap_without_ever_making_a_handle_negative() {
        let reg = HandleRegistry::new();
        reg.lock().generation = GENERATION_MAX - 1;
        let handles = [reg.insert(1), reg.insert(2), reg.insert(3)];
        assert!(handles.iter().all(|&handle| handle > 0));
        assert_eq!(
            handles.map(|handle| handle >> 32),
            [i64::from(GENERATION_MAX), 1, 2]
        );
        assert_eq!(reg.get(handles[1]).as_deref(), Some(&2));
    }
}
