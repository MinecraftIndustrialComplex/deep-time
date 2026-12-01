// SPDX-License-Identifier: MPL-2.0
//! Compact CSR storage, the exactly-symmetric `SpdMatrix`, and thread-count-independent
//! deterministic vector kernels.
//!
//! Determinism contract: every reduction splits its input into fixed `REDUCE_CHUNK`-sized chunks
//! (independent of the Rayon pool size), sums each chunk serially, and adds the chunk partials
//! serially in chunk order. Matrix-vector products compute each row serially. Results are
//! therefore bit-identical on 1 thread and on N threads.

use deeptime_model::{DeepTimeError, DeepTimeResult};
use rayon::prelude::*;

/// Fixed reduction chunk length (elements). Never derived from the thread count.
pub const REDUCE_CHUNK: usize = 4096;
/// Rows per parallel matvec task.
const ROW_CHUNK: usize = 1024;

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

    /// Sparse product `self * other` with deterministic (column-sorted, row-serial) accumulation.
    pub fn matmul(&self, other: &CsrMatrix) -> CsrMatrix {
        debug_assert_eq!(self.ncols, other.nrows);
        let rows: Vec<(Vec<u32>, Vec<f64>)> = (0..self.nrows)
            .into_par_iter()
            .with_min_len(256)
            .map(|i| {
                let mut acc: Vec<(u32, f64)> = Vec::new();
                let (ca, va) = self.row(i);
                for (k, a) in ca.iter().zip(va) {
                    let (cb, vb) = other.row(*k as usize);
                    for (j, b) in cb.iter().zip(vb) {
                        acc.push((*j, a * b));
                    }
                }
                // Stable sort keeps the generation order for equal columns, so the summation
                // order is fixed.
                acc.sort_by_key(|e| e.0);
                let mut cols = Vec::new();
                let mut vals = Vec::new();
                for (j, v) in acc {
                    if cols.last() == Some(&j) {
                        *vals.last_mut().expect("non-empty") += v;
                    } else {
                        cols.push(j);
                        vals.push(v);
                    }
                }
                (cols, vals)
            })
            .collect();
        let mut row_ptr = Vec::with_capacity(self.nrows + 1);
        row_ptr.push(0);
        let mut col_idx = Vec::new();
        let mut vals = Vec::new();
        for (c, v) in rows {
            col_idx.extend(c);
            vals.extend(v);
            row_ptr.push(col_idx.len());
        }
        CsrMatrix {
            nrows: self.nrows,
            ncols: other.ncols,
            row_ptr,
            col_idx,
            vals,
        }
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
