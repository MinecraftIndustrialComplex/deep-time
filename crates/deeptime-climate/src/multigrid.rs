// SPDX-License-Identifier: MPL-2.0
//! Cell-block smoothed-aggregation multigrid and the PCG driver for the climate's SPD systems
//! (the EBM implicit step and the per-basin Neumann overturning limb).
//!
//! **Why a climate-local hierarchy.** The kernel `CoarseGridGalerkin` preconditioner knows only
//! full-mesh `Scalar` and `Tangent2` layouts. The EBM couples three tiles per cell (land air,
//! sea air, slab) and the Neumann limb lives on the wet cells minus one gauge per basin, so
//! neither fits. Plain Jacobi PCG needs ~125 (N = 32) to ~270 (N = 64) iterations per EBM
//! sub-step because atmospheric diffusion dominates the tile heat capacities; a coarse grid
//! removes that growth with resolution.
//!
//! **Hierarchy.** Every aggregated unknown carries a mesh cell and a component (tile). The
//! tentative prolongation `P0` maps it to the same component of the parent cell
//! `(face, i / AGG_WIDTH, j / AGG_WIDTH)` one level up (resolutions that are not a multiple get
//! narrower edge aggregates), so components never mix. `P = (I - w D^-1 A) P0` with `w = 4 / (3 rho)`, `rho` the
//! Gershgorin bound of `D^-1 A`, and `A_c = P^T A P` (kernel sparse products, then
//! `symmetrize_exact` once per build). Unknowns without a cell (decoupled identity rows, e.g.
//! the sea tile of an all-land cell) are left to the smoother. The bottom level (at most
//! `COARSE_DIRECT_MAX` unknowns) is factored densely.
//!
//! **Cycle.** Symmetric V(1,1) cycle with a degree-`CHEB_DEGREE` Chebyshev smoother on
//! `D^-1 A` over `[rho / CHEB_RATIO, rho]` (the same polynomial before and after the coarse
//! correction, so the cycle is a fixed SPD operator and plain PCG theory applies). Chebyshev
//! needs only matrix-vector products, which run row-parallel.
//!
//! **Coordinates.** A hierarchy may be built for `T^T A T` with a caller-supplied change of
//! unknowns `x = T y` (a congruence, so the operator stays SPD) and then preconditions `A` as
//! `M^-1 = T V T^T`. The EBM uses it to split each cell's two air tiles into the cell mean,
//! which carries all atmospheric diffusion, and the land-sea contrast, which diffusion never
//! sees; in tile coordinates that contrast is a local mode whose point-Jacobi eigenvalue falls
//! like `1 / N^2`, so neither the smoother nor a component-wise coarse grid can reach it.
//!
//! **Reuse.** The hierarchy owns the operator it was built from, so it preconditions any nearby
//! SPD matrix (the EBM builds it once per year; sea-ice and OLR-slope changes only move
//! diagonals). PCG always iterates on, and checks convergence against, the current operator;
//! a stale hierarchy can only cost iterations.
//!
//! **Determinism.** Large matrix-vector products use the kernel row-parallel
//! `CsrMatrix::matvec` and long reductions the kernel fixed-chunk `dot`; below a size threshold
//! (where Rayon fork-join latency dominates) the same row sums and the same chunked reduction
//! run serially. The choice depends only on the problem size and both paths add in the same
//! order, so results are bit-identical for any Rayon pool size.

use deeptime_kernel::solver::{CsrMatrix, DenseCholesky, REDUCE_CHUNK, dot};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Largest level (in unknowns) factored directly at the bottom of the hierarchy.
const COARSE_DIRECT_MAX: usize = 512;
/// Cells per aggregate side: a coarse cell is `AGG_WIDTH x AGG_WIDTH` cells of one face. Wide
/// aggregates keep the smoothed-aggregation operator complexity near 1.1 (2 x 2 aggregates
/// reach ~2.9 with up to 200 entries per coarse row) at a cost of one or two extra iterations.
const AGG_WIDTH: u32 = 4;
/// Chebyshev smoother degree (matrix-vector products per smoothing pass).
const CHEB_DEGREE: usize = 2;
/// Ratio of the upper to the lower end of the Chebyshev smoothing interval.
const CHEB_RATIO: f64 = 20.0;
/// Unknown without a cell: smoothed but never aggregated.
pub(crate) const NO_CELL: u32 = u32::MAX;
/// Matrices with fewer stored entries are multiplied serially.
const PAR_MIN_NNZ: usize = 1 << 17;
/// Shorter vectors are reduced serially.
const PAR_MIN_LEN: usize = 1 << 17;

/// `y = A x`; every row is summed serially in column order on either path.
fn spmv(a: &CsrMatrix, x: &[f64], y: &mut [f64]) {
    if a.nnz() >= PAR_MIN_NNZ {
        a.matvec(x, y);
        return;
    }
    for (i, yi) in y.iter_mut().enumerate() {
        let (cols, vals) = a.row(i);
        let mut s = 0.0;
        for (c, v) in cols.iter().zip(vals) {
            s += v * x[*c as usize];
        }
        *yi = s;
    }
}

/// Dot product with the kernel's fixed-chunk reduction order on either path.
fn dotp(a: &[f64], b: &[f64]) -> f64 {
    if a.len() >= PAR_MIN_LEN {
        return dot(a, b);
    }
    a.chunks(REDUCE_CHUNK)
        .zip(b.chunks(REDUCE_CHUNK))
        .map(|(x, y)| x.iter().zip(y).map(|(p, q)| p * q).sum::<f64>())
        .sum()
}

/// Placement of the unknowns of a fine operator on the cubed sphere.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DofMap {
    /// Cubed-sphere face resolution of the cell indices.
    pub face_res: u32,
    /// Components per cell (tiles).
    pub comps: u32,
    /// Cell (`face * N^2 + j * N + i`) of each unknown, or [`NO_CELL`].
    pub cell: Vec<u32>,
    /// Component of each unknown, `< comps`.
    pub comp: Vec<u32>,
}

/// Inverse diagonal and spectral bound of one level's Chebyshev smoother.
#[derive(Clone, Debug)]
struct Smoother {
    inv_diag: Vec<f64>,
    /// Gershgorin upper bound of the spectrum of `D^-1 A`.
    lmax: f64,
}

impl Smoother {
    fn new(a: &CsrMatrix, stage: &str) -> DeepTimeResult<Self> {
        let mut inv_diag = Vec::with_capacity(a.nrows);
        let mut lmax = 0.0f64;
        for i in 0..a.nrows {
            let (cols, vals) = a.row(i);
            let mut d = 0.0;
            let mut abs_sum = 0.0;
            for (j, v) in cols.iter().zip(vals) {
                if *j as usize == i {
                    d = *v;
                }
                abs_sum += v.abs();
            }
            if !(d > 0.0 && d.is_finite()) {
                return Err(DeepTimeError::numerical_divergence(
                    stage,
                    0,
                    format!("multigrid smoother needs a positive diagonal; row {i} has {d}"),
                ));
            }
            inv_diag.push(1.0 / d);
            lmax = lmax.max(abs_sum / d);
        }
        Ok(Self { inv_diag, lmax })
    }

    /// Chebyshev smoothing of `A x = b` starting from `x` (or from zero when `from_zero`).
    fn smooth(
        &self,
        a: &CsrMatrix,
        b: &[f64],
        x: &mut [f64],
        from_zero: bool,
        ws: &mut ChebScratch,
    ) {
        let lmin = self.lmax / CHEB_RATIO;
        let theta = 0.5 * (self.lmax + lmin);
        let delta = 0.5 * (self.lmax - lmin);
        let (r, d, t) = (&mut ws.r, &mut ws.d, &mut ws.t);
        // First step, fused with the initial residual (`b` itself when starting from zero).
        if from_zero {
            for i in 0..r.len() {
                r[i] = b[i];
                d[i] = self.inv_diag[i] * r[i] / theta;
                x[i] = d[i];
            }
        } else {
            spmv(a, x, t);
            for i in 0..r.len() {
                r[i] = b[i] - t[i];
                d[i] = self.inv_diag[i] * r[i] / theta;
                x[i] += d[i];
            }
        }
        let sigma = theta / delta;
        let mut rho_old = 1.0 / sigma;
        for _ in 1..CHEB_DEGREE {
            spmv(a, d, t);
            let rho = 1.0 / (2.0 * sigma - rho_old);
            let (c1, c2) = (rho * rho_old, 2.0 * rho / delta);
            for i in 0..r.len() {
                r[i] -= t[i];
                d[i] = c1 * d[i] + c2 * self.inv_diag[i] * r[i];
                x[i] += d[i];
            }
            rho_old = rho;
        }
    }
}

#[derive(Clone, Debug)]
struct ChebScratch {
    r: Vec<f64>,
    d: Vec<f64>,
    t: Vec<f64>,
}

impl ChebScratch {
    fn new(n: usize) -> Self {
        Self {
            r: vec![0.0; n],
            d: vec![0.0; n],
            t: vec![0.0; n],
        }
    }
}

/// Smoothed-aggregation hierarchy (see module docs).
#[derive(Clone, Debug)]
pub(crate) struct Hierarchy {
    /// Operator of every level, finest first (the fine one in hierarchy coordinates).
    ops: Vec<CsrMatrix>,
    /// Smoother of every level but the bottom.
    smoothers: Vec<Smoother>,
    /// Prolongation from level `l + 1` to `l` and its transpose.
    p: Vec<CsrMatrix>,
    pt: Vec<CsrMatrix>,
    bottom: DenseCholesky,
    /// Change of unknowns `x = T y` and `T^T`, when the hierarchy is built for `T^T A T`.
    transform: Option<(CsrMatrix, CsrMatrix)>,
}

/// Work vectors of one V-cycle level.
#[derive(Clone, Debug)]
struct LevelScratch {
    res: Vec<f64>,
    rc: Vec<f64>,
    zc: Vec<f64>,
    cheb: ChebScratch,
}

/// Work vectors of [`Pcg::solve`], reusable across solves with the same hierarchy.
#[derive(Clone, Debug)]
pub(crate) struct Pcg {
    r: Vec<f64>,
    z: Vec<f64>,
    p: Vec<f64>,
    q: Vec<f64>,
    /// Residual and correction in hierarchy coordinates (used with a transform).
    ty: Vec<f64>,
    tz: Vec<f64>,
    levels: Vec<LevelScratch>,
}

/// Outcome of one PCG solve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PcgReport {
    pub iters: usize,
    /// True relative residual `|b - A x| / |b|` recomputed at exit.
    pub rel_residual: f64,
}

/// Prolongation `P`, its transpose and the Galerkin operator `P^T A P` of one coarsening step.
type CoarseStep = (CsrMatrix, CsrMatrix, CsrMatrix);

fn coarsen(
    a: &CsrMatrix,
    sm: &Smoother,
    map: &DofMap,
) -> DeepTimeResult<Option<(CoarseStep, DofMap)>> {
    let n = map.face_res;
    let nc = n.div_ceil(AGG_WIDTH);
    let comps = map.comps;
    let coarse_slots = 6 * (nc as usize) * (nc as usize) * comps as usize;
    let mut slot_dof = vec![NO_CELL; coarse_slots];
    let parent = |k: usize| -> Option<usize> {
        let c = map.cell[k];
        if c == NO_CELL {
            return None;
        }
        let (f, rem) = (c / (n * n), c % (n * n));
        let (j, i) = (rem / n, rem % n);
        let cc = f * nc * nc + (j / AGG_WIDTH) * nc + i / AGG_WIDTH;
        Some((cc * comps + map.comp[k]) as usize)
    };
    for k in 0..a.nrows {
        if let Some(s) = parent(k) {
            slot_dof[s] = 0;
        }
    }
    let mut coarse_map = DofMap {
        face_res: nc,
        comps,
        cell: Vec::new(),
        comp: Vec::new(),
    };
    for (s, d) in slot_dof.iter_mut().enumerate() {
        if *d != NO_CELL {
            *d = coarse_map.cell.len() as u32;
            coarse_map.cell.push(s as u32 / comps);
            coarse_map.comp.push(s as u32 % comps);
        }
    }
    let ncoarse = coarse_map.cell.len();
    if ncoarse == 0 || ncoarse >= a.nrows {
        return Ok(None);
    }
    let mut row_ptr = Vec::with_capacity(a.nrows + 1);
    row_ptr.push(0);
    let mut col_idx = Vec::with_capacity(a.nrows);
    for k in 0..a.nrows {
        if let Some(s) = parent(k) {
            col_idx.push(slot_dof[s]);
        }
        row_ptr.push(col_idx.len());
    }
    let p0 = CsrMatrix {
        nrows: a.nrows,
        ncols: ncoarse,
        vals: vec![1.0; col_idx.len()],
        row_ptr,
        col_idx,
    };
    let w = 4.0 / (3.0 * sm.lmax);
    let ap0 = a.matmul(&p0);
    // P = P0 - w D^-1 A P0, row-wise merge of two column-sorted rows; exact zeros dropped.
    let mut row_ptr = Vec::with_capacity(a.nrows + 1);
    row_ptr.push(0);
    let mut col_idx = Vec::with_capacity(ap0.nnz());
    let mut vals = Vec::with_capacity(ap0.nnz());
    for i in 0..a.nrows {
        let (c0, v0) = p0.row(i);
        let (c1, v1) = ap0.row(i);
        let scale = -w * sm.inv_diag[i];
        let (mut x, mut y) = (0, 0);
        while x < c0.len() || y < c1.len() {
            let (col, v) = if y == c1.len() || (x < c0.len() && c0[x] < c1[y]) {
                x += 1;
                (c0[x - 1], v0[x - 1])
            } else if x == c0.len() || c1[y] < c0[x] {
                y += 1;
                (c1[y - 1], scale * v1[y - 1])
            } else {
                x += 1;
                y += 1;
                (c0[x - 1], v0[x - 1] + scale * v1[y - 1])
            };
            if v != 0.0 {
                col_idx.push(col);
                vals.push(v);
            }
        }
        row_ptr.push(col_idx.len());
    }
    let p = CsrMatrix {
        nrows: a.nrows,
        ncols: ncoarse,
        row_ptr,
        col_idx,
        vals,
    };
    let pt = p.transpose();
    let mut ac = pt.matmul(&a.matmul(&p));
    ac.symmetrize_exact()?;
    Ok(Some(((p, pt, ac), coarse_map)))
}

impl Hierarchy {
    /// Builds the hierarchy of the SPD matrix `a`, or of `T^T a T` when `transform` holds `T`;
    /// `map` places the unknowns of the hierarchy's fine level (`y` when transformed).
    pub(crate) fn build(
        a: &CsrMatrix,
        transform: Option<CsrMatrix>,
        map: &DofMap,
        stage: &str,
    ) -> DeepTimeResult<Self> {
        let ctx = |e: DeepTimeError| e.with_context(stage.to_string(), 0);
        if map.cell.len() != a.nrows || map.comp.len() != a.nrows || a.nrows != a.ncols {
            return Err(DeepTimeError::invalid_config(format!(
                "{stage}: multigrid dof map has {} entries for a {}x{} operator",
                map.cell.len(),
                a.nrows,
                a.ncols
            )));
        }
        let (fine, transform) = match transform {
            Some(t) => {
                if t.nrows != a.nrows || t.ncols != a.nrows {
                    return Err(DeepTimeError::invalid_config(format!(
                        "{stage}: multigrid transform is {}x{} for a {}-dof operator",
                        t.nrows, t.ncols, a.nrows
                    )));
                }
                let tt = t.transpose();
                let mut m = tt.matmul(&a.matmul(&t));
                m.symmetrize_exact().map_err(ctx)?;
                (m, Some((t, tt)))
            }
            None => (a.clone(), None),
        };
        let mut ops = vec![fine];
        let mut smoothers = Vec::new();
        let (mut p, mut pt) = (Vec::new(), Vec::new());
        let mut map = map.clone();
        loop {
            let current = ops.last().expect("fine level");
            if current.nrows <= COARSE_DIRECT_MAX || map.face_res <= 1 {
                break;
            }
            let sm = Smoother::new(current, stage)?;
            match coarsen(current, &sm, &map).map_err(ctx)? {
                Some(((pl, ptl, ac), m)) => {
                    smoothers.push(sm);
                    p.push(pl);
                    pt.push(ptl);
                    ops.push(ac);
                    map = m;
                }
                None => break,
            }
        }
        let bottom = DenseCholesky::factor(ops.last().expect("fine level"), 1e-14).map_err(ctx)?;
        Ok(Self {
            ops,
            smoothers,
            p,
            pt,
            bottom,
            transform,
        })
    }

    /// Number of unknowns of the fine level.
    fn dim(&self) -> usize {
        self.ops[0].nrows
    }

    /// Number of coarse levels below the fine one.
    #[cfg(test)]
    pub(crate) fn coarse_levels(&self) -> usize {
        self.ops.len() - 1
    }

    /// `z = V r` from `level` down.
    fn vcycle(&self, level: usize, r: &[f64], z: &mut [f64], scratch: &mut [LevelScratch]) {
        if level + 1 == self.ops.len() {
            z.copy_from_slice(r);
            self.bottom.solve_in_place(z);
            return;
        }
        let (a, sm) = (&self.ops[level], &self.smoothers[level]);
        let (s, rest) = scratch.split_first_mut().expect("one scratch per level");
        sm.smooth(a, r, z, true, &mut s.cheb);
        spmv(a, z, &mut s.res);
        for i in 0..r.len() {
            s.res[i] = r[i] - s.res[i];
        }
        spmv(&self.pt[level], &s.res, &mut s.rc);
        self.vcycle(level + 1, &s.rc, &mut s.zc, rest);
        spmv(&self.p[level], &s.zc, &mut s.res);
        for i in 0..z.len() {
            z[i] += s.res[i];
        }
        sm.smooth(a, r, z, false, &mut s.cheb);
    }

    /// `z = M^-1 r`, with `M^-1 = T V T^T` when the hierarchy has a transform.
    fn apply(
        &self,
        r: &[f64],
        z: &mut [f64],
        ty: &mut [f64],
        tz: &mut [f64],
        s: &mut [LevelScratch],
    ) {
        match &self.transform {
            Some((t, tt)) => {
                spmv(tt, r, ty);
                self.vcycle(0, ty, tz, s);
                spmv(t, tz, z);
            }
            None => self.vcycle(0, r, z, s),
        }
    }
}

impl Pcg {
    /// Work space for solves with `h`.
    pub(crate) fn new(h: &Hierarchy) -> Self {
        let n = h.dim();
        let levels = (0..h.ops.len() - 1)
            .map(|l| LevelScratch {
                res: vec![0.0; h.ops[l].nrows],
                rc: vec![0.0; h.ops[l + 1].nrows],
                zc: vec![0.0; h.ops[l + 1].nrows],
                cheb: ChebScratch::new(h.ops[l].nrows),
            })
            .collect();
        let tn = if h.transform.is_some() { n } else { 0 };
        Self {
            r: vec![0.0; n],
            z: vec![0.0; n],
            p: vec![0.0; n],
            q: vec![0.0; n],
            ty: vec![0.0; tn],
            tz: vec![0.0; tn],
            levels,
        }
    }

    /// Solves `a x = b` to `|b - a x| <= rel_tol |b|` with the V-cycle of `h` as preconditioner,
    /// starting from the content of `x`. Non-convergence within `max_iters`, loss of positive
    /// curvature and a true residual far above the recurrence one are explicit
    /// `NumericalDivergence` errors of `stage`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn solve(
        &mut self,
        a: &CsrMatrix,
        h: &Hierarchy,
        b: &[f64],
        x: &mut [f64],
        rel_tol: f64,
        max_iters: usize,
        stage: &str,
    ) -> DeepTimeResult<PcgReport> {
        let n = h.dim();
        let fail = |detail: String| DeepTimeError::numerical_divergence(stage, 0, detail);
        if a.nrows != n || a.ncols != n || b.len() != n || x.len() != n || self.r.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "{stage}: PCG dimension mismatch (hierarchy {n}, operator {}x{}, rhs {}, x {})",
                a.nrows,
                a.ncols,
                b.len(),
                x.len()
            )));
        }
        if let Some(i) = b.iter().position(|v| !v.is_finite()) {
            return Err(fail(format!("non-finite right-hand side at {i}")));
        }
        let bnorm = dotp(b, b).sqrt();
        if bnorm == 0.0 {
            x.iter_mut().for_each(|v| *v = 0.0);
            return Ok(PcgReport {
                iters: 0,
                rel_residual: 0.0,
            });
        }
        let Self {
            r,
            z,
            p,
            q,
            ty,
            tz,
            levels,
        } = self;
        spmv(a, x, q);
        for i in 0..n {
            r[i] = b[i] - q[i];
        }
        let mut rel = dotp(r, r).sqrt() / bnorm;
        let mut iters = 0;
        if rel > rel_tol {
            h.apply(r, z, ty, tz, levels);
            p.copy_from_slice(z);
            let mut rz = dotp(r, z);
            loop {
                if iters >= max_iters {
                    return Err(fail(format!(
                        "PCG did not converge: {iters} iterations, relative residual {rel:e} > \
                         {rel_tol:e}"
                    )));
                }
                iters += 1;
                spmv(a, p, q);
                let pq = dotp(p, q);
                if !(pq > 0.0 && pq.is_finite()) {
                    return Err(fail(format!(
                        "PCG non-positive curvature p^T A p = {pq:e} at iteration {iters}"
                    )));
                }
                let alpha = rz / pq;
                for i in 0..n {
                    x[i] += alpha * p[i];
                    r[i] -= alpha * q[i];
                }
                rel = dotp(r, r).sqrt() / bnorm;
                if !rel.is_finite() {
                    return Err(fail(format!("PCG residual became non-finite at {iters}")));
                }
                if rel <= rel_tol {
                    break;
                }
                h.apply(r, z, ty, tz, levels);
                let rz_new = dotp(r, z);
                if !(rz_new > 0.0 && rz_new.is_finite()) {
                    return Err(fail(format!(
                        "multigrid preconditioner not SPD: r^T M^-1 r = {rz_new:e} at \
                         iteration {iters}"
                    )));
                }
                let beta = rz_new / rz;
                rz = rz_new;
                for i in 0..n {
                    p[i] = z[i] + beta * p[i];
                }
            }
        }
        spmv(a, x, q);
        for i in 0..n {
            q[i] = b[i] - q[i];
        }
        let true_rel = dotp(q, q).sqrt() / bnorm;
        if !true_rel.is_finite() || true_rel > 100.0 * rel_tol.max(1e-14) {
            return Err(fail(format!(
                "PCG recurrence residual {rel:e} but true residual {true_rel:e}"
            )));
        }
        Ok(PcgReport {
            iters,
            rel_residual: true_rel,
        })
    }
}
