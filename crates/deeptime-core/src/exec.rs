// SPDX-License-Identifier: MPL-2.0
//! Pluggable parallel execution abstraction.
//!
//! Tier 1 (`deeptime-core`) defaults to `RayonExecutor`, while Tier 3 (`deeptime-mc-plugin`)
//! adapts `mic-native`'s Foreground and Background pools to `Executor` so the simulation owns zero
//! private thread pools inside Minecraft.

use rayon::prelude::*;

pub trait Executor: Sync + Send {
    fn num_threads(&self) -> usize;

    /// Executes `f(start, end)` over disjoint sub-ranges covering `0..len`.
    fn par_range(&self, len: usize, min_chunk: usize, f: &(dyn Fn(usize, usize) + Sync));
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RayonExecutor;

impl Executor for RayonExecutor {
    fn num_threads(&self) -> usize {
        rayon::current_num_threads().max(1)
    }

    fn par_range(&self, len: usize, min_chunk: usize, f: &(dyn Fn(usize, usize) + Sync)) {
        if len == 0 {
            return;
        }
        let chunk = min_chunk.max(1);
        let num_chunks = len.div_ceil(chunk);
        if num_chunks <= 1 {
            f(0, len);
            return;
        }
        (0..num_chunks).into_par_iter().for_each(|c| {
            let start = c * chunk;
            let end = (start + chunk).min(len);
            f(start, end);
        });
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SerialExecutor;

impl Executor for SerialExecutor {
    fn num_threads(&self) -> usize {
        1
    }

    fn par_range(&self, len: usize, _min_chunk: usize, f: &(dyn Fn(usize, usize) + Sync)) {
        if len > 0 {
            f(0, len);
        }
    }
}
