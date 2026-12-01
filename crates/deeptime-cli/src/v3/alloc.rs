// SPDX-License-Identifier: MPL-2.0
//! Counting global allocator. `bench` reads it per stage to report measured allocation, not an
//! estimate. Counters are relaxed atomics, so the overhead on every other subcommand is a few
//! nanoseconds per allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Cumulative bytes ever requested (never decreases).
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// Bytes currently live.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// High-water mark of `LIVE` since the last [`reset_peak`].
static PEAK: AtomicUsize = AtomicUsize::new(0);

pub struct CountingAlloc;

fn note_grow(bytes: usize) {
    TOTAL.fetch_add(bytes as u64, Relaxed);
    let live = LIVE.fetch_add(bytes, Relaxed) + bytes;
    PEAK.fetch_max(live, Relaxed);
}

fn note_shrink(bytes: usize) {
    LIVE.fetch_sub(bytes, Relaxed);
}

// SAFETY: every method forwards to `System` with the caller's arguments unchanged and only
// updates atomic counters, so the `GlobalAlloc` contract is exactly `System`'s.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            note_grow(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            note_grow(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        note_shrink(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            if new_size >= layout.size() {
                note_grow(new_size - layout.size());
            } else {
                note_shrink(layout.size() - new_size);
            }
        }
        p
    }
}

/// Point-in-time allocator counters.
#[derive(Clone, Copy, Debug)]
pub struct AllocSnapshot {
    pub total_bytes: u64,
    pub live_bytes: u64,
    pub peak_bytes: u64,
}

pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot {
        total_bytes: TOTAL.load(Relaxed),
        live_bytes: LIVE.load(Relaxed) as u64,
        peak_bytes: PEAK.load(Relaxed) as u64,
    }
}

/// Restarts the peak at the current live size so a stage reports its own high-water mark.
pub fn reset_peak() {
    PEAK.store(LIVE.load(Relaxed), Relaxed);
}
