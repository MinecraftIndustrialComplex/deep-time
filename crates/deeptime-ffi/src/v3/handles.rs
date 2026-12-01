// SPDX-License-Identifier: MPL-2.0
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

// Tokens are unique across all handle types and are never dereferenced or recycled,
// so a stale, double-freed, forged or wrong-type handle fails the table lookup with
// INVALID_CONFIG instead of touching memory. Zero is never issued, so NULL is invalid.
static NEXT: AtomicUsize = AtomicUsize::new(1);

/// Process-wide table from opaque C handle tokens to shared values. An in-flight
/// call holds its own `Arc`, so a concurrent free cannot drop data under it.
pub(super) struct Handles<T>(LazyLock<RwLock<HashMap<usize, Arc<T>>>>);

impl<T> Handles<T> {
    pub const fn new() -> Self {
        Self(LazyLock::new(|| RwLock::new(HashMap::new())))
    }

    pub fn insert(&self, value: Arc<T>) -> DeepTimeResult<*mut T> {
        let token = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| DeepTimeError::budget_exceeded("handle space exhausted"))?;
        self.0
            .write()
            .map_err(|_| DeepTimeError::executor_failure("handle table poisoned"))?
            .insert(token, value);
        Ok(std::ptr::without_provenance_mut(token))
    }

    pub fn get(&self, token: *const T) -> DeepTimeResult<Arc<T>> {
        self.0
            .read()
            .map_err(|_| DeepTimeError::executor_failure("handle table poisoned"))?
            .get(&token.addr())
            .cloned()
            .ok_or_else(|| DeepTimeError::invalid_config("invalid or released handle"))
    }

    pub fn remove(&self, token: *mut T) -> DeepTimeResult<()> {
        // The write guard is a temporary of this statement, so the value (possibly
        // the last reference to a large engine) is dropped after the lock is released.
        let value = self
            .0
            .write()
            .map_err(|_| DeepTimeError::executor_failure("handle table poisoned"))?
            .remove(&token.addr());
        value
            .map(drop)
            .ok_or_else(|| DeepTimeError::invalid_config("invalid or released handle"))
    }
}
