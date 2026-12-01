// SPDX-License-Identifier: MPL-2.0
//! Compact CSR storage, the exactly-symmetric `SpdMatrix`, and thread-count-independent
//! deterministic vector kernels.
//!
//! Determinism contract: every reduction splits its input into fixed `REDUCE_CHUNK`-sized chunks
//! (independent of the Rayon pool size), sums each chunk serially, and adds the chunk partials
//! serially in chunk order. Matrix-vector products compute each row serially. Results are
//! therefore bit-identical on 1 thread and on N threads.

use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::{CancelToken, Executor};
use rayon::prelude::*;
use std::sync::{Mutex, PoisonError};

/// Fixed reduction chunk length (elements). Never derived from the thread count.
pub const REDUCE_CHUNK: usize = 4096;
/// Rows per parallel matvec task.
pub(crate) const ROW_CHUNK: usize = 1024;
/// Rows per sparse-product task (parallel granularity only; results do not depend on it).
const MATMUL_BLOCK_ROWS: usize = 2048;
/// Empty-slot marker of the sparse accumulator.
const SPA_EMPTY: u32 = u32::MAX;

/// Deterministic dot product (identical result for any Rayon pool size).
pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let partials: Vec<f64> = a
        .par_chunks(REDUCE_CHUNK)
        .zip(b.par_chunks(REDUCE_CHUNK))
        .map(|(x, y)| x.iter().zip(y).map(|(p, q)| p * q).sum::<f64>())
        .collect();
    partials.iter().sum()
}

/// Deterministic Euclidean norm.
pub fn norm2(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// `y += alpha * x` (elementwise; order-independent).
pub fn axpy(alpha: f64, x: &[f64], y: &mut [f64]) {
    y.par_chunks_mut(REDUCE_CHUNK)
        .zip(x.par_chunks(REDUCE_CHUNK))
        .for_each(|(yc, xc)| {
            for (yi, xi) in yc.iter_mut().zip(xc) {
                *yi += alpha * xi;
            }
        });
}

/// General compressed-sparse-row matrix with sorted, unique column indices per row.
#[derive(Clone, Debug, PartialEq)]
pub struct CsrMatrix {
    pub nrows: usize,
    pub ncols: usize,
    pub row_ptr: Vec<usize>,
    pub col_idx: Vec<u32>,
    pub vals: Vec<f64>,
}

impl CsrMatrix {
    /// Zero-valued matrix with the given per-row column pattern (sorted and deduplicated here).
    pub fn from_pattern(nrows: usize, ncols: usize, mut rows: Vec<Vec<u32>>) -> Self {
        let mut row_ptr = Vec::with_capacity(nrows + 1);
        row_ptr.push(0);
        let mut col_idx = Vec::new();
        for r in rows.iter_mut() {
            r.sort_unstable();
            r.dedup();
            col_idx.extend_from_slice(r);
            row_ptr.push(col_idx.len());
        }
        let nnz = col_idx.len();
        Self {
            nrows,
            ncols,
            row_ptr,
            col_idx,
            vals: vec![0.0; nnz],
        }
    }

    #[inline]
    pub fn nnz(&self) -> usize {
        self.col_idx.len()
    }

    #[inline]
    pub fn row(&self, i: usize) -> (&[u32], &[f64]) {
        let (s, e) = (self.row_ptr[i], self.row_ptr[i + 1]);
        (&self.col_idx[s..e], &self.vals[s..e])
    }

    /// Position of entry `(i, j)` in `vals`, if it is in the pattern.
    #[inline]
    pub fn find(&self, i: usize, j: u32) -> Option<usize> {
        let (s, e) = (self.row_ptr[i], self.row_ptr[i + 1]);
        self.col_idx[s..e].binary_search(&j).ok().map(|k| s + k)
    }

    /// Adds `v` to entry `(i, j)`. The entry must be in the pattern; a missing entry is an
    /// assembly bug, reported as an explicit error.
    #[inline]
    pub fn add(&mut self, i: usize, j: u32, v: f64) -> DeepTimeResult<()> {
        match self.find(i, j) {
            Some(k) => {
                self.vals[k] += v;
                Ok(())
            }
            None => Err(DeepTimeError::invalid_config(format!(
                "sparse assembly: entry ({i}, {j}) is outside the declared pattern"
            ))),
        }
    }

    /// `y = A x`, rows computed independently (deterministic for any pool size).
    pub fn matvec(&self, x: &[f64], y: &mut [f64]) {
        debug_assert_eq!(x.len(), self.ncols);
        debug_assert_eq!(y.len(), self.nrows);
        y.par_chunks_mut(ROW_CHUNK)
            .enumerate()
            .for_each(|(chunk, yc)| {
                let base = chunk * ROW_CHUNK;
                for (k, yi) in yc.iter_mut().enumerate() {
                    let (cols, vals) = self.row(base + k);
                    let mut s = 0.0;
                    for (c, v) in cols.iter().zip(vals) {
                        s += v * x[*c as usize];
                    }
                    *yi = s;
                }
            });
    }

    pub fn transpose(&self) -> CsrMatrix {
        let mut counts = vec![0usize; self.ncols + 1];
        for &c in &self.col_idx {
            counts[c as usize + 1] += 1;
        }
        for k in 0..self.ncols {
            counts[k + 1] += counts[k];
        }
        let row_ptr = counts.clone();
        let mut next = counts;
        let mut col_idx = vec![0u32; self.nnz()];
        let mut vals = vec![0.0; self.nnz()];
        for i in 0..self.nrows {
            let (cols, vs) = self.row(i);
            for (c, v) in cols.iter().zip(vs) {
                let slot = next[*c as usize];
                col_idx[slot] = i as u32;
                vals[slot] = *v;
                next[*c as usize] += 1;
            }
        }
        CsrMatrix {
            nrows: self.ncols,
            ncols: self.nrows,
            row_ptr,
            col_idx,
            vals,
        }
    }

    /// Sparse product `self * other` on the caller's current Rayon pool. See `matmul_on`.
    pub fn matmul(&self, other: &CsrMatrix) -> CsrMatrix {
        debug_assert_eq!(self.ncols, other.nrows);
        let pool = SpaPool::new(other.ncols);
        let blocks: Vec<RowBlock> = (0..self.nrows.div_ceil(MATMUL_BLOCK_ROWS))
            .into_par_iter()
            .map(|blk| self.matmul_block(other, blk, &pool))
            .collect();
        RowBlock::assemble(self.nrows, other.ncols, blocks)
    }

    /// Sparse product `self * other` on `exec`, cooperatively cancellable.
    ///
    /// Gustavson row-by-row product with a sparse accumulator (SPA): a dense column-to-slot map,
    /// a compact value list and an active-column list, reused across all rows of a block and
    /// pooled across blocks, so scratch allocations are O(worker count), not O(rows). Each
    /// output entry sums its contributions serially in generation order (row `k` of `self`
    /// ascending, then row of `other` ascending), and each row is emitted in ascending column
    /// order, so the result is canonical CSR and bit-identical for any executor and thread
    /// count.
    pub fn matmul_on<E: Executor>(
        &self,
        other: &CsrMatrix,
        exec: &E,
        cancel: &CancelToken,
    ) -> DeepTimeResult<CsrMatrix> {
        if self.ncols != other.nrows {
            return Err(DeepTimeError::invalid_config(format!(
                "matmul: {}x{} times {}x{}",
                self.nrows, self.ncols, other.nrows, other.ncols
            )));
        }
        let pool = SpaPool::new(other.ncols);
        let blocks = exec.par_map(self.nrows.div_ceil(MATMUL_BLOCK_ROWS), 1, cancel, &|blk| {
            Ok(self.matmul_block(other, blk, &pool))
        })?;
        Ok(RowBlock::assemble(self.nrows, other.ncols, blocks))
    }

    fn matmul_block(&self, other: &CsrMatrix, blk: usize, pool: &SpaPool) -> RowBlock {
        let rows = blk * MATMUL_BLOCK_ROWS..((blk + 1) * MATMUL_BLOCK_ROWS).min(self.nrows);
        let mut spa = pool.take();
        let mut out = RowBlock {
            row_len: Vec::with_capacity(rows.len()),
            col_idx: Vec::new(),
            vals: Vec::new(),
        };
        for i in rows {
            let (ca, va) = self.row(i);
            for (k, a) in ca.iter().zip(va) {
                let (cb, vb) = other.row(*k as usize);
                for (j, b) in cb.iter().zip(vb) {
                    spa.add(*j, a * b);
                }
            }
            let before = out.col_idx.len();
            spa.drain_sorted_into(&mut out.col_idx, &mut out.vals);
            out.row_len.push(out.col_idx.len() - before);
        }
        pool.give(spa);
        out
    }

    pub fn diagonal(&self) -> Vec<f64> {
        (0..self.nrows)
            .map(|i| self.find(i, i as u32).map_or(0.0, |k| self.vals[k]))
            .collect()
    }

    /// Infinity norm (max absolute row sum).
    pub fn norm_inf(&self) -> f64 {
        (0..self.nrows)
            .map(|i| self.row(i).1.iter().map(|v| v.abs()).sum::<f64>())
            .fold(0.0, f64::max)
    }

    /// Replaces the matrix by `(A + A^T) / 2`, making it bitwise symmetric. The pattern must
    /// already be structurally symmetric.
    pub fn symmetrize_exact(&mut self) -> DeepTimeResult<()> {
        let t = self.transpose();
        if t.row_ptr != self.row_ptr || t.col_idx != self.col_idx {
            return Err(DeepTimeError::invalid_config(
                "symmetrize_exact: pattern is not structurally symmetric",
            ));
        }
        for i in 0..self.nrows {
            for k in self.row_ptr[i]..self.row_ptr[i + 1] {
                let j = self.col_idx[k] as usize;
                if j > i {
                    let kt = self.find(j, i as u32).expect("structurally symmetric");
                    let m = 0.5 * (self.vals[k] + self.vals[kt]);
                    self.vals[k] = m;
                    self.vals[kt] = m;
                }
            }
        }
        Ok(())
    }
}

/// Gustavson sparse accumulator for one output row at a time.
struct Spa {
    /// Column -> slot in `cols` / `vals`, or `SPA_EMPTY`.
    slot: Vec<u32>,
    /// Active columns in first-touch order.
    cols: Vec<u32>,
    vals: Vec<f64>,
}

impl Spa {
    fn new(ncols: usize) -> Self {
        Self {
            slot: vec![SPA_EMPTY; ncols],
            cols: Vec::new(),
            vals: Vec::new(),
        }
    }

    /// Accumulates `v` into column `j`. The first contribution is stored as is (never
    /// `0.0 + v`), matching a plain serial sum that starts from the first term.
    #[inline]
    fn add(&mut self, j: u32, v: f64) {
        let s = &mut self.slot[j as usize];
        if *s == SPA_EMPTY {
            *s = self.cols.len() as u32;
            self.cols.push(j);
            self.vals.push(v);
        } else {
            self.vals[*s as usize] += v;
        }
    }

    /// Appends the row in ascending column order and resets the accumulator.
    fn drain_sorted_into(&mut self, col_idx: &mut Vec<u32>, vals: &mut Vec<f64>) {
        self.cols.sort_unstable();
        for &j in &self.cols {
            let s = &mut self.slot[j as usize];
            col_idx.push(j);
            vals.push(self.vals[*s as usize]);
            *s = SPA_EMPTY;
        }
        self.cols.clear();
        self.vals.clear();
    }
}

/// Accumulators shared by the blocks of one product (at most one per concurrently running
/// worker is ever created).
struct SpaPool {
    ncols: usize,
    free: Mutex<Vec<Spa>>,
}

impl SpaPool {
    fn new(ncols: usize) -> Self {
        Self {
            ncols,
            free: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Spa {
        let spare = self
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        spare.unwrap_or_else(|| Spa::new(self.ncols))
    }

    fn give(&self, spa: Spa) {
        self.free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(spa);
    }
}

/// Output rows of one sparse-product block.
struct RowBlock {
    row_len: Vec<usize>,
    col_idx: Vec<u32>,
    vals: Vec<f64>,
}

impl RowBlock {
    fn assemble(nrows: usize, ncols: usize, blocks: Vec<RowBlock>) -> CsrMatrix {
        let nnz = blocks.iter().map(|b| b.col_idx.len()).sum();
        let mut row_ptr = Vec::with_capacity(nrows + 1);
        row_ptr.push(0);
        let mut col_idx = Vec::with_capacity(nnz);
        let mut vals = Vec::with_capacity(nnz);
        for b in blocks {
            for len in b.row_len {
                row_ptr.push(row_ptr[row_ptr.len() - 1] + len);
            }
            col_idx.extend_from_slice(&b.col_idx);
            vals.extend_from_slice(&b.vals);
        }
        CsrMatrix {
            nrows,
            ncols,
            row_ptr,
            col_idx,
            vals,
        }
    }
}

/// How the unknowns of an operator map onto mesh cells (used by the coarse-grid preconditioner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DofKind {
    /// One scalar unknown per cell.
    Scalar,
    /// Two unknowns per cell: local `(east, north)` tangent components.
    Tangent2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DofLayout {
    pub face_res: u32,
    pub kind: DofKind,
}

impl DofLayout {
    #[inline]
    pub fn dofs_per_cell(&self) -> usize {
        match self.kind {
            DofKind::Scalar => 1,
            DofKind::Tangent2 => 2,
        }
    }
}

/// Symmetric positive (semi)definite sparse operator, verified bitwise symmetric and finite at
/// construction. Semidefinite operators (zero-drag sheet, pure Laplacian) are representable;
/// `LinearSolver` reports a non-positive curvature direction as an explicit error.
#[derive(Clone, Debug)]
pub struct SpdMatrix {
    csr: CsrMatrix,
    layout: Option<DofLayout>,
}

impl SpdMatrix {
    pub fn new(csr: CsrMatrix, layout: Option<DofLayout>) -> DeepTimeResult<Self> {
        if csr.nrows != csr.ncols {
            return Err(DeepTimeError::invalid_config(format!(
                "SpdMatrix must be square, got {}x{}",
                csr.nrows, csr.ncols
            )));
        }
        if let Some(l) = layout {
            let expect = 6 * (l.face_res as usize).pow(2) * l.dofs_per_cell();
            if expect != csr.nrows {
                return Err(DeepTimeError::invalid_config(format!(
                    "SpdMatrix layout expects {expect} dofs, matrix has {}",
                    csr.nrows
                )));
            }
        }
        if let Some(k) = csr.vals.iter().position(|v| !v.is_finite()) {
            return Err(DeepTimeError::numerical_divergence(
                "solver.assemble",
                0,
                format!("non-finite matrix entry at nnz index {k}"),
            ));
        }
        let m = Self { csr, layout };
        let defect = m.symmetry_defect();
        if defect != 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "SpdMatrix is not exactly symmetric (max |a_ij - a_ji| = {defect:e})"
            )));
        }
        let diag = m.csr.diagonal();
        if let Some(i) = diag.iter().position(|&d| d < 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "SpdMatrix has negative diagonal {} at row {i}",
                diag[i]
            )));
        }
        Ok(m)
    }

    /// Maximum `|a_ij - a_ji|` over the pattern (missing mirror entries count fully).
    pub fn symmetry_defect(&self) -> f64 {
        let a = &self.csr;
        let mut worst = 0.0f64;
        for i in 0..a.nrows {
            let (cols, vals) = a.row(i);
            for (j, v) in cols.iter().zip(vals) {
                let mirror = a.find(*j as usize, i as u32).map_or(0.0, |k| a.vals[k]);
                worst = worst.max((v - mirror).abs());
            }
        }
        worst
    }

    #[inline]
    pub fn dim(&self) -> usize {
        self.csr.nrows
    }

    #[inline]
    pub fn csr(&self) -> &CsrMatrix {
        &self.csr
    }

    #[inline]
    pub fn layout(&self) -> Option<DofLayout> {
        self.layout
    }

    #[inline]
    pub fn matvec(&self, x: &[f64], y: &mut [f64]) {
        self.csr.matvec(x, y);
    }

    pub fn apply(&self, x: &[f64]) -> Vec<f64> {
        let mut y = vec![0.0; self.dim()];
        self.matvec(x, &mut y);
        y
    }

    /// Energy `x^T A x`.
    pub fn energy(&self, x: &[f64]) -> f64 {
        dot(x, &self.apply(x))
    }

    pub fn norm_inf(&self) -> f64 {
        self.csr.norm_inf()
    }

    pub fn diagonal(&self) -> Vec<f64> {
        self.csr.diagonal()
    }
}
