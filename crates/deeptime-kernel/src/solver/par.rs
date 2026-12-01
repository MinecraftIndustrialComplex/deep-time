// SPDX-License-Identifier: MPL-2.0
//! Executor-driven, allocation-free vector kernels for the PCG loop and the multigrid V-cycle.
//!
//! Determinism contract (D-07): every kernel splits its output into fixed-size chunks that do
//! not depend on the executor or its thread count. Each chunk is computed serially; reductions
//! store one partial per chunk and add the partials serially in chunk order. `SerialExecutor`,
//! `RayonExecutor::new(1)` and `RayonExecutor::new(4)` therefore produce bit-identical results,
//! and the arithmetic matches the free functions in `sparse` (`dot`, `axpy`, `CsrMatrix::matvec`)
//! exactly.
//!
//! Allocation contract: kernels write into caller-owned buffers. Chunks are handed to the
//! executor's workers through a stack-held `Mutex` over a `ChunksMut` iterator, so the only heap
//! traffic per call is whatever the executor itself does (none for `SerialExecutor`).

use super::sparse::{CsrMatrix, REDUCE_CHUNK, ROW_CHUNK};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::{CancelToken, Executor};
use rayon::prelude::*;
use std::sync::{Mutex, PoisonError};

/// Executor over the caller's current Rayon pool (the global pool, or the pool installed with
/// `ThreadPool::install`). Backs the executor-free `LinearSolver::solve` / `solve_with` and
/// `CsrMatrix::matmul` entry points so they keep their pre-executor threading behavior without
/// spawning a private pool per call.
pub(crate) struct CurrentRayonExecutor;

impl Executor for CurrentRayonExecutor {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>> {
        cancel.check()?;
        if min_chunk == 0 {
            return Err(DeepTimeError::invalid_config("min_chunk must be positive"));
        }
        // Indexed collect: one result buffer per call, no per-split lists.
        let mut results = Vec::with_capacity(len);
        (0..len)
            .into_par_iter()
            .with_min_len(min_chunk)
            .map(|i| {
                cancel.check()?;
                f(i)
            })
            .collect_into_vec(&mut results);
        let out = results.into_iter().collect::<DeepTimeResult<Vec<T>>>()?;
        cancel.check()?;
        Ok(out)
    }
}

/// Runs `f(chunk_index, chunk)` over `out.chunks_mut(chunk)` on the executor. A single chunk
/// runs inline on the calling thread (same arithmetic, no executor round trip).
pub(crate) fn for_each_chunk_mut<E: Executor>(
    exec: &E,
    cancel: &CancelToken,
    out: &mut [f64],
    chunk: usize,
    f: &(dyn Fn(usize, &mut [f64]) + Sync),
) -> DeepTimeResult<()> {
    let chunks = out.len().div_ceil(chunk);
    if chunks <= 1 {
        cancel.check()?;
        if !out.is_empty() {
            f(0, out);
        }
        return Ok(());
    }
    // Whichever worker runs a task takes the next chunk; the chunk index (not the task index)
    // fixes what is computed, so the result is independent of scheduling.
    let work = Mutex::new(out.chunks_mut(chunk).enumerate());
    exec.par_map(chunks, 1, cancel, &|_| {
        let next = work.lock().unwrap_or_else(PoisonError::into_inner).next();
        if let Some((c, part)) = next {
            f(c, part);
        }
        Ok(())
    })?;
    let left = work
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .next()
        .is_some();
    if left {
        return Err(DeepTimeError::executor_failure(
            "executor ran fewer tasks than requested; solver kernel chunks were left unwritten",
        ));
    }
    Ok(())
}

/// Number of reduction partials needed for vectors of length `n`.
#[inline]
pub(crate) fn partial_count(n: usize) -> usize {
    n.div_ceil(REDUCE_CHUNK)
}

/// Deterministic dot product into the caller's partial buffer (`partial_count(a.len())` long);
/// bit-identical to `sparse::dot`.
pub(crate) fn dot<E: Executor>(
    exec: &E,
    cancel: &CancelToken,
    a: &[f64],
    b: &[f64],
    partials: &mut [f64],
) -> DeepTimeResult<f64> {
    debug_assert_eq!(a.len(), b.len());
    let parts = &mut partials[..partial_count(a.len())];
    for_each_chunk_mut(exec, cancel, parts, 1, &|c, slot| {
        let s = c * REDUCE_CHUNK;
        let e = (s + REDUCE_CHUNK).min(a.len());
        slot[0] = a[s..e]
            .iter()
            .zip(&b[s..e])
            .map(|(p, q)| p * q)
            .sum::<f64>();
    })?;
    Ok(parts.iter().sum())
}

/// `y = A x`, bit-identical to `CsrMatrix::matvec`.
pub(crate) fn matvec<E: Executor>(
    exec: &E,
    cancel: &CancelToken,
    a: &CsrMatrix,
    x: &[f64],
    y: &mut [f64],
) -> DeepTimeResult<()> {
    debug_assert_eq!(x.len(), a.ncols);
    debug_assert_eq!(y.len(), a.nrows);
    for_each_chunk_mut(exec, cancel, y, ROW_CHUNK, &|c, yc| {
        let base = c * ROW_CHUNK;
        for (k, yi) in yc.iter_mut().enumerate() {
            *yi = row_dot(a, base + k, x);
        }
    })
}

/// `y = b - A x` (the residual), bit-identical to a `matvec` followed by `b - y`.
pub(crate) fn residual<E: Executor>(
    exec: &E,
    cancel: &CancelToken,
    a: &CsrMatrix,
    x: &[f64],
    b: &[f64],
    y: &mut [f64],
) -> DeepTimeResult<()> {
    for_each_chunk_mut(exec, cancel, y, ROW_CHUNK, &|c, yc| {
        let base = c * ROW_CHUNK;
        for (k, yi) in yc.iter_mut().enumerate() {
            *yi = b[base + k] - row_dot(a, base + k, x);
        }
    })
}

/// `y += A x`, bit-identical to a `matvec` into a temporary followed by `axpy(1.0, tmp, y)`
/// (`1.0 * t` is exactly `t`).
pub(crate) fn matvec_add<E: Executor>(
    exec: &E,
    cancel: &CancelToken,
    a: &CsrMatrix,
    x: &[f64],
    y: &mut [f64],
) -> DeepTimeResult<()> {
    for_each_chunk_mut(exec, cancel, y, ROW_CHUNK, &|c, yc| {
        let base = c * ROW_CHUNK;
        for (k, yi) in yc.iter_mut().enumerate() {
            *yi += row_dot(a, base + k, x);
        }
    })
}

#[inline]
fn row_dot(a: &CsrMatrix, i: usize, x: &[f64]) -> f64 {
    let (cols, vals) = a.row(i);
    let mut s = 0.0;
    for (c, v) in cols.iter().zip(vals) {
        s += v * x[*c as usize];
    }
    s
}

/// Elementwise `y[i] = f(y[i], x[i])`.
pub(crate) fn zip_update<E: Executor, F: Fn(f64, f64) -> f64 + Sync>(
    exec: &E,
    cancel: &CancelToken,
    y: &mut [f64],
    x: &[f64],
    f: F,
) -> DeepTimeResult<()> {
    debug_assert_eq!(x.len(), y.len());
    for_each_chunk_mut(exec, cancel, y, REDUCE_CHUNK, &|c, yc| {
        let base = c * REDUCE_CHUNK;
        let xc = &x[base..base + yc.len()];
        for (yi, xi) in yc.iter_mut().zip(xc) {
            *yi = f(*yi, *xi);
        }
    })
}
