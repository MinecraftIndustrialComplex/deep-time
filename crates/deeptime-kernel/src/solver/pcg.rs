// SPDX-License-Identifier: MPL-2.0
//! Deterministic preconditioned conjugate gradients with Jacobi, SSOR, and smoothed-aggregation
//! Galerkin coarse-grid (multilevel V-cycle) preconditioners.
//!
//! D-04: there is no automatic preconditioner switching and no silent acceptance of a failed
//! solve. NaN, a non-positive curvature direction (operator not SPD), an indefinite
//! preconditioner, or exhausting `max_iters` all return `ErrorCode::NumericalDivergence`.
//! Cancellation (D-10) is checked at every PCG iteration, every V-cycle level, every hierarchy
//! level built, and inside every executor task; it returns `ErrorCode::Cancelled` with no
//! partial result.
//!
//! D-07: every kernel runs on the caller's `Executor` with fixed, thread-count-independent
//! chunking (see `par`), so `SerialExecutor` and any `RayonExecutor` give bit-identical
//! solutions. Gauss-Seidel and SSOR sweeps are inherently ordered and run serially.
//!
//! The PCG loop and the preconditioner application perform no heap allocation of their own:
//! all work vectors (including per-level V-cycle scratch) are allocated once per solve.
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::dense::DenseCholesky;
use super::par::{self, CurrentRayonExecutor, partial_count};
use super::sparse::{CsrMatrix, DofKind, REDUCE_CHUNK, SpdMatrix};
use crate::mesh::{cell_center_dir, dot3, tangent_basis};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::{CancelToken, Executor};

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

/// Work vectors of one V-cycle level, allocated once per solve.
struct LevelScratch {
    /// Fine-level residual after pre-smoothing.
    res: Vec<f64>,
    /// Restricted residual (coarse).
    rc: Vec<f64>,
    /// Coarse correction.
    zc: Vec<f64>,
}

/// Preconditioner work space, allocated once per solve so that applying the preconditioner
/// inside the PCG loop never touches the heap.
struct PcScratch {
    /// SSOR forward-sweep vector (empty for other preconditioners).
    ssor_y: Vec<f64>,
    /// One entry per coarse level (empty for one-level preconditioners).
    levels: Vec<LevelScratch>,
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
    /// Builds the preconditioner on the caller's current Rayon pool (never cancelled).
    pub fn build(kind: PreconditionerKind, a: &SpdMatrix) -> DeepTimeResult<Self> {
        Self::build_on_executor(kind, a, &CurrentRayonExecutor, &CancelToken::default())
    }

    /// Builds the preconditioner, running the Galerkin products on `exec` and checking `cancel`
    /// at every hierarchy level. The result is bit-identical for every executor.
    pub fn build_on_executor<E: Executor>(
        kind: PreconditionerKind,
        a: &SpdMatrix,
        exec: &E,
        cancel: &CancelToken,
    ) -> DeepTimeResult<Self> {
        cancel.check()?;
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
            PreconditionerKind::CoarseGridGalerkin => Ok(Self::CoarseGrid(Box::new(
                MgHierarchy::build(a, exec, cancel)?,
            ))),
        }
    }

    /// Number of coarse levels (0 for one-level preconditioners).
    pub fn coarse_levels(&self) -> usize {
        match self {
            Self::CoarseGrid(h) => h.levels.len(),
            _ => 0,
        }
    }

    /// Number of unknowns the preconditioner was built for.
    fn dim(&self) -> usize {
        match self {
            Self::Jacobi { inv_diag } => inv_diag.len(),
            Self::Ssor { diag, .. } => diag.len(),
            Self::CoarseGrid(h) => h.levels.first().map_or(h.bottom.dim(), |l| l.p.nrows),
        }
    }

    fn scratch(&self) -> PcScratch {
        match self {
            Self::Jacobi { .. } => PcScratch {
                ssor_y: Vec::new(),
                levels: Vec::new(),
            },
            Self::Ssor { diag, .. } => PcScratch {
                ssor_y: vec![0.0; diag.len()],
                levels: Vec::new(),
            },
            Self::CoarseGrid(h) => PcScratch {
                ssor_y: Vec::new(),
                levels: h
                    .levels
                    .iter()
                    .map(|l| LevelScratch {
                        res: vec![0.0; l.p.nrows],
                        rc: vec![0.0; l.p.ncols],
                        zc: vec![0.0; l.p.ncols],
                    })
                    .collect(),
            },
        }
    }

    /// `z = M^-1 r`; allocation-free given the scratch from `scratch()`.
    fn apply<E: Executor>(
        &self,
        exec: &E,
        cancel: &CancelToken,
        a: &CsrMatrix,
        r: &[f64],
        z: &mut [f64],
        scratch: &mut PcScratch,
    ) -> DeepTimeResult<()> {
        match self {
            Self::Jacobi { inv_diag } => {
                par::for_each_chunk_mut(exec, cancel, z, REDUCE_CHUNK, &|c, zc| {
                    let base = c * REDUCE_CHUNK;
                    for (k, zi) in zc.iter_mut().enumerate() {
                        *zi = r[base + k] * inv_diag[base + k];
                    }
                })
            }
            Self::Ssor { omega, diag } => {
                cancel.check()?;
                ssor_apply(a, diag, *omega, r, z, &mut scratch.ssor_y);
                Ok(())
            }
            Self::CoarseGrid(h) => h.vcycle(exec, cancel, 0, a, r, z, &mut scratch.levels),
        }
    }
}

fn ssor_apply(a: &CsrMatrix, diag: &[f64], omega: f64, r: &[f64], z: &mut [f64], y: &mut [f64]) {
    let n = a.nrows;
    let scale = omega * (2.0 - omega);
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
    let mut row_ptr = Vec::with_capacity(fine_cells * dpc + 1);
    row_ptr.push(0);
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

/// Smoothed prolongation `P = (I - w D^-1 A) P0` written straight into flat CSR buffers by a
/// two-pointer merge of each row of `P0` with the matching row of `A P0` (both column-sorted).
/// A column present in both rows gets `p0 + (-w * ap0 / d)`, the `P0` term first.
fn smooth_prolongation(p0: &CsrMatrix, ap0: &CsrMatrix, diag: &[f64], w: f64) -> CsrMatrix {
    let mut row_ptr = Vec::with_capacity(p0.nrows + 1);
    row_ptr.push(0);
    let cap = p0.nnz() + ap0.nnz();
    let mut col_idx = Vec::with_capacity(cap);
    let mut vals = Vec::with_capacity(cap);
    for i in 0..p0.nrows {
        let (c0, v0) = p0.row(i);
        let (c1, v1) = ap0.row(i);
        let scaled = |k: usize| -w * v1[k] / diag[i];
        let (mut a, mut b) = (0, 0);
        while a < c0.len() || b < c1.len() {
            let take_a = b == c1.len() || (a < c0.len() && c0[a] <= c1[b]);
            let take_b = a == c0.len() || (b < c1.len() && c1[b] <= c0[a]);
            if take_a && take_b {
                col_idx.push(c0[a]);
                vals.push(v0[a] + scaled(b));
                a += 1;
                b += 1;
            } else if take_a {
                col_idx.push(c0[a]);
                vals.push(v0[a]);
                a += 1;
            } else {
                col_idx.push(c1[b]);
                vals.push(scaled(b));
                b += 1;
            }
        }
        row_ptr.push(col_idx.len());
    }
    CsrMatrix {
        nrows: p0.nrows,
        ncols: p0.ncols,
        row_ptr,
        col_idx,
        vals,
    }
}

impl MgHierarchy {
    fn build<E: Executor>(a: &SpdMatrix, exec: &E, cancel: &CancelToken) -> DeepTimeResult<Self> {
        let layout = a.layout().ok_or_else(|| {
            DeepTimeError::invalid_config(
                "CoarseGridGalerkin preconditioner needs a mesh DofLayout on the operator",
            )
        })?;
        let mut levels: Vec<MgLevel> = Vec::new();
        let mut n = layout.face_res;
        while n % 2 == 0 {
            let current = levels.last().map_or(a.csr(), |l| &l.a_coarse);
            if current.nrows <= COARSE_DIRECT_MAX {
                break;
            }
            cancel.check()?;
            let diag = positive_diag(current, "CoarseGridGalerkin")?;
            let p0 = tentative_prolongation(n, layout.kind)?;
            // Smoothed aggregation: P = (I - w D^-1 A) P0, w = 4 / (3 rho), rho <= Gershgorin bound.
            let rho = (0..current.nrows)
                .map(|i| current.row(i).1.iter().map(|v| v.abs()).sum::<f64>() / diag[i])
                .fold(0.0, f64::max);
            let w = 4.0 / (3.0 * rho);
            let ap0 = current.matmul_on(&p0, exec, cancel)?;
            let p = smooth_prolongation(&p0, &ap0, &diag, w);
            drop((p0, ap0));
            let pt = p.transpose();
            let ap = current.matmul_on(&p, exec, cancel)?;
            let mut ac = pt.matmul_on(&ap, exec, cancel)?;
            ac.symmetrize_exact()?;
            levels.push(MgLevel {
                a_coarse: ac,
                p,
                pt,
            });
            n /= 2;
        }
        cancel.check()?;
        let bottom = DenseCholesky::factor(levels.last().map_or(a.csr(), |l| &l.a_coarse), 1e-14)?;
        Ok(Self { levels, bottom })
    }

    fn level_op<'a>(&'a self, level: usize, fine: &'a CsrMatrix) -> &'a CsrMatrix {
        if level == 0 {
            fine
        } else {
            &self.levels[level - 1].a_coarse
        }
    }

    /// Symmetric Gauss-Seidel V(1,1) cycle `z = M^-1 r` from `level` down; `scratch` holds the
    /// work vectors of `level` and every coarser level.
    #[allow(clippy::too_many_arguments)] // Executor, token, and scratch are the explicit context.
    fn vcycle<E: Executor>(
        &self,
        exec: &E,
        cancel: &CancelToken,
        level: usize,
        fine: &CsrMatrix,
        r: &[f64],
        z: &mut [f64],
        scratch: &mut [LevelScratch],
    ) -> DeepTimeResult<()> {
        cancel.check()?;
        if level == self.levels.len() {
            z.copy_from_slice(r);
            self.bottom.solve_in_place(z);
            return Ok(());
        }
        let a = self.level_op(level, fine);
        let lv = &self.levels[level];
        let (s, rest) = scratch.split_first_mut().ok_or_else(|| {
            DeepTimeError::invalid_config("V-cycle scratch has fewer levels than the hierarchy")
        })?;
        z.iter_mut().for_each(|v| *v = 0.0);
        gauss_seidel(a, r, z, true);
        par::residual(exec, cancel, a, z, r, &mut s.res)?;
        par::matvec(exec, cancel, &lv.pt, &s.res, &mut s.rc)?;
        self.vcycle(exec, cancel, level + 1, fine, &s.rc, &mut s.zc, rest)?;
        par::matvec_add(exec, cancel, &lv.p, &s.zc, z)?;
        gauss_seidel(a, r, z, false);
        Ok(())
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

    /// Builds the configured preconditioner and solves `A x = b` on the caller's current Rayon
    /// pool (never cancelled). Bit-identical to `solve_on_executor` with any executor.
    pub fn solve(
        &self,
        a: &SpdMatrix,
        b: &[f64],
        x0: Option<&[f64]>,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        self.solve_on_executor(a, b, x0, &CurrentRayonExecutor, &CancelToken::default())
    }

    /// Builds the configured preconditioner on `exec` and solves `A x = b`, honoring `cancel`
    /// throughout (build and iterations).
    pub fn solve_on_executor<E: Executor>(
        &self,
        a: &SpdMatrix,
        b: &[f64],
        x0: Option<&[f64]>,
        exec: &E,
        cancel: &CancelToken,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let pc = Preconditioner::build_on_executor(self.config.preconditioner, a, exec, cancel)
            .map_err(|e| e.with_context(self.config.stage.clone(), 0))?;
        self.solve_with_executor(a, &pc, b, x0, exec, cancel)
    }

    fn fail(&self, detail: String) -> DeepTimeError {
        DeepTimeError::numerical_divergence(self.config.stage.clone(), 0, detail)
    }

    /// Attaches the solver stage to executor, cancellation, and budget errors that carry none.
    fn ctx(&self, e: DeepTimeError) -> DeepTimeError {
        if e.stage.is_some() {
            e
        } else {
            e.with_context(self.config.stage.clone(), 0)
        }
    }

    /// Solves `A x = b` with a prebuilt preconditioner (reusable across Picard iterations) on
    /// the caller's current Rayon pool (never cancelled).
    pub fn solve_with(
        &self,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: Option<&[f64]>,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        self.solve_with_executor(a, pc, b, x0, &CurrentRayonExecutor, &CancelToken::default())
    }

    /// Solves `A x = b` with a prebuilt preconditioner on `exec`.
    ///
    /// `cancel` is checked before every PCG iteration and inside every executor task; a
    /// cancelled or budget-exhausted token returns its error (`ErrorCode::Cancelled` /
    /// `ResourceBudgetExceeded`) with no partial solution. All work vectors are allocated
    /// before the loop; the iterations themselves allocate nothing beyond what `exec` does
    /// internally to schedule tasks.
    pub fn solve_with_executor<E: Executor>(
        &self,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: Option<&[f64]>,
        exec: &E,
        cancel: &CancelToken,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        self.pcg(a, pc, b, x0, exec, cancel)
            .map_err(|e| self.ctx(e))
    }

    fn pcg<E: Executor>(
        &self,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: Option<&[f64]>,
        exec: &E,
        cancel: &CancelToken,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let n = a.dim();
        if b.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "solve: rhs has {} entries for a {n}-dof operator",
                b.len()
            )));
        }
        if pc.dim() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "solve: preconditioner built for {} dofs, operator has {n}",
                pc.dim()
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
        cancel.check()?;
        let csr = a.csr();
        let mut partials = vec![0.0; partial_count(n)];
        let bnorm = par::dot(exec, cancel, b, b, &mut partials)?.sqrt();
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
        let mut scratch = pc.scratch();
        let mut r = vec![0.0; n];
        let mut z = vec![0.0; n];
        let mut p = vec![0.0; n];
        let mut q = vec![0.0; n];
        par::residual(exec, cancel, csr, &x, b, &mut r)?;
        pc.apply(exec, cancel, csr, &r, &mut z, &mut scratch)?;
        p.copy_from_slice(&z);
        let mut rz = par::dot(exec, cancel, &r, &z, &mut partials)?;
        let tol = self.config.rel_tol;
        let mut rel = par::dot(exec, cancel, &r, &r, &mut partials)?.sqrt() / bnorm;
        let mut iters = 0;
        while rel > tol {
            cancel.check()?;
            if iters >= self.config.max_iters {
                return Err(self.fail(format!(
                    "PCG did not converge: {iters} iterations, relative residual {rel:e} > {tol:e}"
                )));
            }
            iters += 1;
            par::matvec(exec, cancel, csr, &p, &mut q)?;
            let pq = par::dot(exec, cancel, &p, &q, &mut partials)?;
            if !(pq > 0.0 && pq.is_finite()) {
                return Err(self.fail(format!(
                    "PCG non-positive curvature p^T A p = {pq:e} at iteration {iters} \
                     (operator not SPD on this subspace)"
                )));
            }
            let alpha = rz / pq;
            par::zip_update(exec, cancel, &mut x, &p, |xi, pi| xi + alpha * pi)?;
            par::zip_update(exec, cancel, &mut r, &q, |ri, qi| ri + -alpha * qi)?;
            rel = par::dot(exec, cancel, &r, &r, &mut partials)?.sqrt() / bnorm;
            if !rel.is_finite() {
                return Err(self.fail(format!("PCG residual became non-finite at {iters}")));
            }
            if rel <= tol {
                break;
            }
            pc.apply(exec, cancel, csr, &r, &mut z, &mut scratch)?;
            let rz_new = par::dot(exec, cancel, &r, &z, &mut partials)?;
            if !(rz_new > 0.0 && rz_new.is_finite()) {
                return Err(self.fail(format!(
                    "preconditioner not SPD: r^T M^-1 r = {rz_new:e} at iteration {iters}"
                )));
            }
            let beta = rz_new / rz;
            rz = rz_new;
            par::zip_update(exec, cancel, &mut p, &z, |pi, zi| zi + beta * pi)?;
        }
        // True residual, reusing `q` as the work vector.
        par::residual(exec, cancel, csr, &x, b, &mut q)?;
        let true_rel = par::dot(exec, cancel, &q, &q, &mut partials)?.sqrt() / bnorm;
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
