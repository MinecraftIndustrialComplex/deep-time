// SPDX-License-Identifier: MPL-2.0
//! Ordered, fallible work patterns. Worker closures write private trial outputs.
use crate::{DeepTimeError, DeepTimeResult};
use rayon::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

/// Message of the error raised when a `YieldBudget` slice runs out. The driver
/// recognises it to turn a stage's budget error into a cooperative yield.
const SLICE_EXHAUSTED: &str = "execution slice exhausted";

/// Cooperative cancellation shared by every clone, plus an optional per-slice
/// wall-clock budget. Work checks it between items; nothing is interrupted.
#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    slice: Option<YieldBudget>,
}

impl CancelToken {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn with_budget(&self, budget: YieldBudget) -> Self {
        Self {
            cancelled: self.cancelled.clone(),
            slice: Some(budget),
        }
    }
    /// Whether `error` is this token's own slice-budget yield signal.
    pub(crate) fn slice_error(&self, error: &DeepTimeError) -> bool {
        self.slice.is_some()
            && error.code == deeptime_model::ErrorCode::ResourceBudgetExceeded
            && error.message == SLICE_EXHAUSTED
    }
    pub fn check(&self) -> DeepTimeResult<()> {
        if self.is_cancelled() {
            return Err(DeepTimeError::cancelled("run cancelled"));
        }
        if self.slice.as_ref().is_some_and(YieldBudget::exhausted) {
            return Err(DeepTimeError::budget_exceeded(SLICE_EXHAUSTED));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct YieldBudget {
    pub max_wall_ms: u64,
    start: Instant,
    over_budget: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl YieldBudget {
    pub fn new(max_wall_ms: u64, over_budget: Option<Arc<dyn Fn() -> bool + Send + Sync>>) -> Self {
        Self {
            max_wall_ms,
            start: Instant::now(),
            over_budget,
        }
    }
    pub fn exhausted(&self) -> bool {
        self.start.elapsed() >= Duration::from_millis(self.max_wall_ms)
            || self.over_budget.as_ref().is_some_and(|poll| poll())
    }
}

pub trait Executor: Send + Sync {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>>;

    fn par_reduce_ordered<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        map: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
        reduce_in_order: &dyn Fn(T, T) -> DeepTimeResult<T>,
    ) -> DeepTimeResult<T> {
        let mut values = self.par_map(len, min_chunk, cancel, map)?.into_iter();
        let first = values
            .next()
            .ok_or_else(|| DeepTimeError::invalid_config("reduction needs at least one element"))?;
        let result = values.try_fold(first, |a, b| {
            cancel.check()?;
            reduce_in_order(a, b)
        })?;
        cancel.check()?;
        Ok(result)
    }

    fn par_level_sweep(
        &self,
        levels: &[Vec<usize>],
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<()> + Sync),
    ) -> DeepTimeResult<()> {
        cancel.check()?;
        for level in levels {
            self.par_map(level.len(), 1, cancel, &|i| f(level[i]))?;
        }
        Ok(())
    }

    fn par_scatter_merge<A: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        init: &(dyn Fn() -> DeepTimeResult<A> + Sync),
        scatter: &(dyn Fn(&mut A, usize) -> DeepTimeResult<()> + Sync),
        merge_in_order: &dyn Fn(&mut A, A) -> DeepTimeResult<()>,
    ) -> DeepTimeResult<A> {
        check_chunk(min_chunk, cancel)?;
        let chunks = self.par_map(len.div_ceil(min_chunk), 1, cancel, &|chunk| {
            let start = chunk * min_chunk;
            let mut acc = init()?;
            for i in start..start.saturating_add(min_chunk).min(len) {
                cancel.check()?;
                scatter(&mut acc, i)?;
            }
            Ok(acc)
        })?;
        let mut total = init()?;
        for chunk in chunks {
            cancel.check()?;
            merge_in_order(&mut total, chunk)?;
        }
        cancel.check()?;
        Ok(total)
    }
}

fn check_chunk(size: usize, cancel: &CancelToken) -> DeepTimeResult<()> {
    cancel.check()?;
    if size == 0 {
        return Err(DeepTimeError::invalid_config("min_chunk must be positive"));
    }
    Ok(())
}

fn map_range<T>(
    range: std::ops::Range<usize>,
    cancel: &CancelToken,
    f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
) -> DeepTimeResult<Vec<T>> {
    map_range_until(range, cancel, f, || false)
}

/// Maps `range` in order. `superseded` lets a parallel caller abandon a range
/// whose result can no longer matter; the returned value is then discarded.
fn map_range_until<T>(
    range: std::ops::Range<usize>,
    cancel: &CancelToken,
    f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    superseded: impl Fn() -> bool,
) -> DeepTimeResult<Vec<T>> {
    let mut values = Vec::with_capacity(range.len());
    for i in range {
        cancel.check()?;
        if superseded() {
            return Err(DeepTimeError::executor_failure("superseded range"));
        }
        values.push(f(i)?);
    }
    cancel.check()?;
    Ok(values)
}

#[derive(Default)]
pub struct SerialExecutor;

impl Executor for SerialExecutor {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>> {
        check_chunk(min_chunk, cancel)?;
        map_range(0..len, cancel, f)
    }
}

/// Tier 1 owns its worker pool. Construction failures propagate to the caller.
pub struct RayonExecutor(rayon::ThreadPool);
impl RayonExecutor {
    pub fn new(threads: usize) -> DeepTimeResult<Self> {
        if threads == 0 {
            return Err(DeepTimeError::invalid_config(
                "thread count must be positive",
            ));
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map(Self)
            .map_err(|e| DeepTimeError::executor_failure(e.to_string()))
    }
    pub fn tier_one() -> DeepTimeResult<Self> {
        Self::new(std::thread::available_parallelism()?.get())
    }
}

impl Executor for RayonExecutor {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>> {
        check_chunk(min_chunk, cancel)?;
        // Keep a single Result per range. A Result per item retains error-sized
        // storage for every scalar even when every job succeeds. The range
        // size depends on the thread count, but results are concatenated in
        // index order, so the output never does.
        let chunk = min_chunk.max(len.div_ceil(4 * self.0.current_num_threads()));
        // The reported error is always the one from the lowest failing range,
        // exactly as in a serial run. Ranges above a known failure cannot
        // change that outcome, so they stop early instead of finishing.
        let first_failed = AtomicUsize::new(usize::MAX);
        let ranges: Vec<_> = self.0.install(|| {
            (0..len.div_ceil(chunk))
                .into_par_iter()
                .map(|part| {
                    let start = part * chunk;
                    let range = start..start.saturating_add(chunk).min(len);
                    let result = map_range_until(range, cancel, f, || {
                        first_failed.load(Ordering::Relaxed) < part
                    });
                    if result.is_err() {
                        first_failed.fetch_min(part, Ordering::Relaxed);
                    }
                    result
                })
                .collect()
        });
        let mut result = Vec::with_capacity(len);
        for range in ranges {
            result.extend(range?);
        }
        cancel.check()?;
        Ok(result)
    }
}
