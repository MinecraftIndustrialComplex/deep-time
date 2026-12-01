// SPDX-License-Identifier: MPL-2.0
//! Small dense Cholesky factorization (coarsest multigrid level and verification fixtures).
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::sparse::CsrMatrix;
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Lower-triangular Cholesky factor `L` with `A = L L^T`, row-major `n x n`.
#[derive(Clone, Debug)]
pub struct DenseCholesky {
    n: usize,
    l: Vec<f64>,
    /// Smallest pivot `L_ii^2` relative to the largest diagonal entry of `A`.
    pub min_rel_pivot: f64,
}

impl DenseCholesky {
    /// Factors the symmetric matrix `a`; fails explicitly if a pivot is not positive or falls
    /// below `rel_pivot_floor * max(diag)`.
    pub fn factor(a: &CsrMatrix, rel_pivot_floor: f64) -> DeepTimeResult<Self> {
        let n = a.nrows;
        let mut l = vec![0.0; n * n];
        for i in 0..n {
            let (cols, vals) = a.row(i);
            for (j, v) in cols.iter().zip(vals) {
                l[i * n + *j as usize] = *v;
            }
        }
        Self::factor_dense(n, l, rel_pivot_floor)
    }

    /// Factors a dense row-major symmetric matrix (only the lower triangle is read).
    pub fn factor_dense(n: usize, mut l: Vec<f64>, rel_pivot_floor: f64) -> DeepTimeResult<Self> {
        let max_diag = (0..n).map(|i| l[i * n + i].abs()).fold(0.0, f64::max);
        if !(max_diag.is_finite() && max_diag > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                "solver.cholesky",
                0,
                "dense Cholesky: zero or non-finite diagonal",
            ));
        }
        let mut min_rel = f64::INFINITY;
        for j in 0..n {
            let mut d = l[j * n + j];
            for k in 0..j {
                d -= l[j * n + k] * l[j * n + k];
            }
            let rel = d / max_diag;
            if !(rel.is_finite() && rel > rel_pivot_floor) {
                return Err(DeepTimeError::numerical_divergence(
                    "solver.cholesky",
                    0,
                    format!("dense Cholesky: pivot {j} relative value {rel:e} is not positive"),
                ));
            }
            min_rel = min_rel.min(rel);
            let djj = d.sqrt();
            l[j * n + j] = djj;
            for i in (j + 1)..n {
                let mut s = l[i * n + j];
                for k in 0..j {
                    s -= l[i * n + k] * l[j * n + k];
                }
                l[i * n + j] = s / djj;
            }
            for i in 0..j {
                l[i * n + j] = 0.0;
            }
        }
        Ok(Self {
            n,
            l,
            min_rel_pivot: min_rel,
        })
    }

    #[inline]
    pub fn dim(&self) -> usize {
        self.n
    }

    /// Solves `A x = b` in place.
    pub fn solve_in_place(&self, b: &mut [f64]) {
        let n = self.n;
        for i in 0..n {
            let mut s = b[i];
            for k in 0..i {
                s -= self.l[i * n + k] * b[k];
            }
            b[i] = s / self.l[i * n + i];
        }
        for i in (0..n).rev() {
            let mut s = b[i];
            for k in (i + 1)..n {
                s -= self.l[k * n + i] * b[k];
            }
            b[i] = s / self.l[i * n + i];
        }
    }
}
