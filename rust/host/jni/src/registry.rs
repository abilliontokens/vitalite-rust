use slab::Slab;
use std::sync::{Arc, Mutex};

/// Thread-safe handle registry mapping 1-based `i64` JNI handles to `Arc<T>`.
/// Handle `0` and negative values are always invalid.
pub struct HandleRegistry<T> {
    inner: Mutex<Slab<Arc<T>>>,
}

impl<T> HandleRegistry<T> {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(Slab::new()),
        }
    }

    pub fn insert(&self, value: T) -> i64 {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let key = guard.insert(Arc::new(value));
        (key as i64) + 1
    }

    pub fn get(&self, handle: i64) -> Option<Arc<T>> {
        let key = usize::try_from(handle.checked_sub(1)?).ok()?;
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.get(key).cloned()
    }

    pub fn remove(&self, handle: i64) -> Option<Arc<T>> {
        let key = usize::try_from(handle.checked_sub(1)?).ok()?;
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.try_remove(key)
    }
}

impl<T> Default for HandleRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::HandleRegistry;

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
}
