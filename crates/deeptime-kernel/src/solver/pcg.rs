// SPDX-License-Identifier: MPL-2.0
//! Deterministic preconditioned conjugate gradients with Jacobi, SSOR, and smoothed-aggregation
//! Galerkin coarse-grid (multilevel V-cycle) preconditioners.
//!
//! D-04: there is no automatic preconditioner switching and no silent acceptance of a failed
//! solve. NaN, a non-positive curvature direction (operator not SPD), an indefinite
//! preconditioner, or exhausting `max_iters` all return `ErrorCode::NumericalDivergence`.
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::dense::DenseCholesky;
use super::sparse::{CsrMatrix, DofKind, SpdMatrix, axpy, dot, norm2};
use crate::mesh::{cell_center_dir, dot3, tangent_basis};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use rayon::prelude::*;

/// Largest level (in unknowns) factored directly at the bottom of the multigrid hierarchy.
const COARSE_DIRECT_MAX: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreconditionerKind {
    /// Inverse diagonal.
    Jacobi,
    /// Symmetric successive over-relaxation with relaxation `omega` in `(0, 2)`.
    Ssor { omega: f64 },
    /// Smoothed-aggregation Galerkin coarse-grid hierarchy (`A_c = P^T A P`) on the cubed-sphere
    /// 2x2 cell aggregates, symmetric Gauss-Seidel V(1,1) cycle, dense Cholesky at the bottom.
    CoarseGridGalerkin,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SolverConfig {
    pub rel_tol: f64,
    pub max_iters: usize,
    pub preconditioner: PreconditionerKind,
    /// Stage name attached to any `NumericalDivergence` error.
    pub stage: String,
}

impl SolverConfig {
    pub fn new(stage: impl Into<String>, preconditioner: PreconditionerKind) -> Self {
        Self {
            rel_tol: 1e-10,
            max_iters: 2_000,
            preconditioner,
            stage: stage.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolveReport {
    pub iters: usize,
    /// True relative residual `|b - A x| / |b|` recomputed at exit.
    pub rel_residual: f64,
    pub converged: bool,
}

struct MgLevel {
    /// Operator of the next-coarser level.
    a_coarse: CsrMatrix,
    /// Prolongation from the next-coarser level to this level.
    p: CsrMatrix,
    pt: CsrMatrix,
}

pub struct MgHierarchy {
    levels: Vec<MgLevel>,
    bottom: DenseCholesky,
}

pub enum Preconditioner {
    Jacobi { inv_diag: Vec<f64> },
    Ssor { omega: f64, diag: Vec<f64> },
    CoarseGrid(Box<MgHierarchy>),
}

fn positive_diag(a: &CsrMatrix, what: &str) -> DeepTimeResult<Vec<f64>> {
    let d = a.diagonal();
    if let Some(i) = d.iter().position(|&x| !(x > 0.0 && x.is_finite())) {
        return Err(DeepTimeError::invalid_config(format!(
            "{what} preconditioner needs a positive diagonal; row {i} has {}",
            d[i]
        )));
    }
    Ok(d)
}

impl Preconditioner {
    pub fn build(kind: PreconditionerKind, a: &SpdMatrix) -> DeepTimeResult<Self> {
        match kind {
            PreconditionerKind::Jacobi => {
                let d = positive_diag(a.csr(), "Jacobi")?;
                Ok(Self::Jacobi {
                    inv_diag: d.iter().map(|x| 1.0 / x).collect(),
                })
            }
            PreconditionerKind::Ssor { omega } => {
                if !(omega > 0.0 && omega < 2.0) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "SSOR omega must be in (0, 2), got {omega}"
                    )));
                }
                Ok(Self::Ssor {
                    omega,
                    diag: positive_diag(a.csr(), "SSOR")?,
                })
            }
            PreconditionerKind::CoarseGridGalerkin => {
                Ok(Self::CoarseGrid(Box::new(MgHierarchy::build(a)?)))
            }
        }
    }

    /// Number of coarse levels (0 for one-level preconditioners).
    pub fn coarse_levels(&self) -> usize {
        match self {
            Self::CoarseGrid(h) => h.levels.len(),
            _ => 0,
        }
    }

    fn apply(&self, a: &CsrMatrix, r: &[f64], z: &mut [f64]) {
        match self {
            Self::Jacobi { inv_diag } => {
                z.par_iter_mut()
                    .zip(r.par_iter().zip(inv_diag.par_iter()))
                    .for_each(|(zi, (ri, di))| *zi = ri * di);
            }
            Self::Ssor { omega, diag } => ssor_apply(a, diag, *omega, r, z),
            Self::CoarseGrid(h) => h.vcycle(0, a, r, z),
        }
    }
}

fn ssor_apply(a: &CsrMatrix, diag: &[f64], omega: f64, r: &[f64], z: &mut [f64]) {
    let n = a.nrows;
    let scale = omega * (2.0 - omega);
    let mut y = vec![0.0; n];
    for i in 0..n {
        let (cols, vals) = a.row(i);
        let mut s = scale * r[i];
        for (j, v) in cols.iter().zip(vals) {
            let j = *j as usize;
            if j < i {
                s -= omega * v * y[j];
            }
        }
        y[i] = s / diag[i];
    }
    for i in (0..n).rev() {
        let (cols, vals) = a.row(i);
        let mut s = diag[i] * y[i];
        for (j, v) in cols.iter().zip(vals) {
            let j = *j as usize;
            if j > i {
                s -= omega * v * z[j];
            }
        }
        z[i] = s / diag[i];
    }
}

fn gauss_seidel(a: &CsrMatrix, r: &[f64], z: &mut [f64], forward: bool) {
    let n = a.nrows;
    let mut step = |i: usize| {
        let (cols, vals) = a.row(i);
        let mut s = r[i];
        let mut d = 0.0;
        for (j, v) in cols.iter().zip(vals) {
            let j = *j as usize;
            if j == i {
                d = *v;
            }
            s -= v * z[j];
        }
        z[i] += s / d;
    };
    if forward {
        (0..n).for_each(&mut step);
    } else {
        (0..n).rev().for_each(&mut step);
    }
}

/// Tentative (unsmoothed) aggregation prolongation from resolution `n / 2` to `n`.
fn tentative_prolongation(n: u32, kind: DofKind) -> DeepTimeResult<CsrMatrix> {
    let nc = n / 2;
    let fine_cells = 6 * (n as usize) * (n as usize);
    let coarse_cells = 6 * (nc as usize) * (nc as usize);
    let dpc = match kind {
        DofKind::Scalar => 1,
        DofKind::Tangent2 => 2,
    };
    let mut row_ptr = vec![0usize];
    let mut col_idx = Vec::with_capacity(fine_cells * dpc * dpc);
    let mut vals = Vec::with_capacity(fine_cells * dpc * dpc);
    for f in 0..6u32 {
        for j in 0..n {
            for i in 0..n {
                let cc = (f * nc * nc + (j / 2) * nc + i / 2) as usize;
                match kind {
                    DofKind::Scalar => {
                        col_idx.push(cc as u32);
                        vals.push(1.0);
                        row_ptr.push(col_idx.len());
                    }
                    DofKind::Tangent2 => {
                        let (fe, fnn) = tangent_basis(cell_center_dir(n, f, i, j))?;
                        let (ce, cn) = tangent_basis(cell_center_dir(nc, f, i / 2, j / 2))?;
                        for fb in [fe, fnn] {
                            col_idx.push(2 * cc as u32);
                            vals.push(dot3(fb, ce));
                            col_idx.push(2 * cc as u32 + 1);
                            vals.push(dot3(fb, cn));
                            row_ptr.push(col_idx.len());
                        }
                    }
                }
            }
        }
    }
    Ok(CsrMatrix {
        nrows: fine_cells * dpc,
        ncols: coarse_cells * dpc,
        row_ptr,
        col_idx,
        vals,
    })
}

impl MgHierarchy {
    fn build(a: &SpdMatrix) -> DeepTimeResult<Self> {
        let layout = a.layout().ok_or_else(|| {
            DeepTimeError::invalid_config(
                "CoarseGridGalerkin preconditioner needs a mesh DofLayout on the operator",
            )
        })?;
        let mut levels: Vec<MgLevel> = Vec::new();
        let mut n = layout.face_res;
        let mut current = a.csr().clone();
        while n % 2 == 0 && current.nrows > COARSE_DIRECT_MAX {
            let diag = positive_diag(&current, "CoarseGridGalerkin")?;
            let p0 = tentative_prolongation(n, layout.kind)?;
            // Smoothed aggregation: P = (I - w D^-1 A) P0, w = 4 / (3 rho), rho <= Gershgorin bound.
            let rho = (0..current.nrows)
                .map(|i| current.row(i).1.iter().map(|v| v.abs()).sum::<f64>() / diag[i])
                .fold(0.0, f64::max);
            let w = 4.0 / (3.0 * rho);
            let ap0 = current.matmul(&p0);
            let mut p = p0.clone();
            let mut smoothed_rows = Vec::with_capacity(p.nrows);
            for i in 0..p.nrows {
                let mut row: Vec<(u32, f64)> = Vec::new();
                let (c0, v0) = p0.row(i);
                let (c1, v1) = ap0.row(i);
                row.extend(c0.iter().copied().zip(v0.iter().copied()));
                row.extend(c1.iter().copied().zip(v1.iter().map(|v| -w * v / diag[i])));
                row.sort_by_key(|e| e.0);
                smoothed_rows.push(row);
            }
            p.row_ptr = vec![0];
            p.col_idx.clear();
            p.vals.clear();
            for row in smoothed_rows {
                for (c, v) in row {
                    if p.col_idx.len() > *p.row_ptr.last().expect("row_ptr non-empty")
                        && *p.col_idx.last().expect("non-empty") == c
                    {
                        *p.vals.last_mut().expect("non-empty") += v;
                    } else {
                        p.col_idx.push(c);
                        p.vals.push(v);
                    }
                }
                p.row_ptr.push(p.col_idx.len());
            }
            let pt = p.transpose();
            let ap = current.matmul(&p);
            let mut ac = pt.matmul(&ap);
            ac.symmetrize_exact()?;
            levels.push(MgLevel {
                a_coarse: ac.clone(),
                p,
                pt,
            });
            current = ac;
            n /= 2;
        }
        let bottom = DenseCholesky::factor(&current, 1e-14)?;
        Ok(Self { levels, bottom })
    }

    fn level_op<'a>(&'a self, level: usize, fine: &'a CsrMatrix) -> &'a CsrMatrix {
        if level == 0 {
            fine
        } else {
            &self.levels[level - 1].a_coarse
        }
    }

    fn vcycle(&self, level: usize, fine: &CsrMatrix, r: &[f64], z: &mut [f64]) {
        if level == self.levels.len() {
            z.copy_from_slice(r);
            self.bottom.solve_in_place(z);
            return;
        }
        let a = self.level_op(level, fine);
        let lv = &self.levels[level];
        z.iter_mut().for_each(|v| *v = 0.0);
        gauss_seidel(a, r, z, true);
        let mut res = vec![0.0; a.nrows];
        a.matvec(z, &mut res);
        res.iter_mut().zip(r).for_each(|(x, ri)| *x = ri - *x);
        let mut rc = vec![0.0; lv.pt.nrows];
        lv.pt.matvec(&res, &mut rc);
        let mut zc = vec![0.0; rc.len()];
        self.vcycle(level + 1, fine, &rc, &mut zc);
        let mut corr = vec![0.0; a.nrows];
        lv.p.matvec(&zc, &mut corr);
        axpy(1.0, &corr, z);
        gauss_seidel(a, r, z, false);
    }
}

/// Deterministic PCG driver.
#[derive(Clone, Debug)]
pub struct LinearSolver {
    pub config: SolverConfig,
}

impl LinearSolver {
    pub fn new(config: SolverConfig) -> Self {
        Self { config }
    }

    /// Builds the configured preconditioner and solves `A x = b`.
    pub fn solve(
        &self,
        a: &SpdMatrix,
        b: &[f64],
        x0: Option<&[f64]>,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let pc = Preconditioner::build(self.config.preconditioner, a)
            .map_err(|e| e.with_context(self.config.stage.clone(), 0))?;
        self.solve_with(a, &pc, b, x0)
    }

    fn fail(&self, detail: String) -> DeepTimeError {
        DeepTimeError::numerical_divergence(self.config.stage.clone(), 0, detail)
    }

    /// Solves `A x = b` with a prebuilt preconditioner (reusable across Picard iterations).
    pub fn solve_with(
        &self,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: Option<&[f64]>,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let n = a.dim();
        if b.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "solve: rhs has {} entries for a {n}-dof operator",
                b.len()
            )));
        }
        if let Some(i) = b.iter().position(|v| !v.is_finite()) {
            return Err(self.fail(format!("non-finite right-hand side at {i}")));
        }
        let mut x = match x0 {
            Some(g) if g.len() == n => g.to_vec(),
            Some(g) => {
                return Err(DeepTimeError::invalid_config(format!(
                    "solve: initial guess has {} entries for {n} dofs",
                    g.len()
                )));
            }
            None => vec![0.0; n],
        };
        let bnorm = norm2(b);
        if bnorm == 0.0 {
            return Ok((
                vec![0.0; n],
                SolveReport {
                    iters: 0,
                    rel_residual: 0.0,
                    converged: true,
                },
            ));
        }
        let mut r = a.apply(&x);
        r.iter_mut().zip(b).for_each(|(ri, bi)| *ri = bi - *ri);
        let mut z = vec![0.0; n];
        pc.apply(a.csr(), &r, &mut z);
        let mut p = z.clone();
        let mut rz = dot(&r, &z);
        let mut q = vec![0.0; n];
        let tol = self.config.rel_tol;
        let mut rel = norm2(&r) / bnorm;
        let mut iters = 0;
        while rel > tol {
            if iters >= self.config.max_iters {
                return Err(self.fail(format!(
                    "PCG did not converge: {iters} iterations, relative residual {rel:e} > {tol:e}"
                )));
            }
            iters += 1;
            a.matvec(&p, &mut q);
            let pq = dot(&p, &q);
            if !(pq > 0.0 && pq.is_finite()) {
                return Err(self.fail(format!(
                    "PCG non-positive curvature p^T A p = {pq:e} at iteration {iters} \
                     (operator not SPD on this subspace)"
                )));
            }
            let alpha = rz / pq;
            axpy(alpha, &p, &mut x);
            axpy(-alpha, &q, &mut r);
            rel = norm2(&r) / bnorm;
            if !rel.is_finite() {
                return Err(self.fail(format!("PCG residual became non-finite at {iters}")));
            }
            if rel <= tol {
                break;
            }
            pc.apply(a.csr(), &r, &mut z);
            let rz_new = dot(&r, &z);
            if !(rz_new > 0.0 && rz_new.is_finite()) {
                return Err(self.fail(format!(
                    "preconditioner not SPD: r^T M^-1 r = {rz_new:e} at iteration {iters}"
                )));
            }
            let beta = rz_new / rz;
            rz = rz_new;
            p.par_iter_mut()
                .zip(z.par_iter())
                .for_each(|(pi, zi)| *pi = zi + beta * *pi);
        }
        let mut true_r = a.apply(&x);
        true_r.iter_mut().zip(b).for_each(|(ri, bi)| *ri = bi - *ri);
        let true_rel = norm2(&true_r) / bnorm;
        if !true_rel.is_finite() || true_rel > 100.0 * tol.max(1e-14) {
            return Err(self.fail(format!(
                "PCG recurrence residual {rel:e} but true residual {true_rel:e}"
            )));
        }
        Ok((
            x,
            SolveReport {
                iters,
                rel_residual: true_rel,
                converged: true,
            },
        ))
    }
}
