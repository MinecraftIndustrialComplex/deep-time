// SPDX-License-Identifier: MPL-2.0
//! Steady monthly moisture budget of the topography sweep (spec 05 2.5): the discrete LFPM
//! system, its exact cell-local solve and the Newton-Krylov driver that solves it to a residual
//! tolerance at any resolution.
//!
//! **System.** Per cell `c` (area `A_c`) the unknowns are the vapour and cloud-water columns
//! `x = Q_v` and `y = Q_c` (kg m^-2). Engine 2 transport (first-order upwind of the divergent
//! low-level wind plus two-point eddy diffusion) gives the outflow rate `a_c = (sum_out F +
//! sum W) / A_c` and inflow weights `w_co = (F_in + W) / A_c` (1/s). The steady budgets are
//! (kg m^-2 s^-1)
//!
//! ```text
//! R_v = (a + 1/tau_c) x - sum_o w_co x_o - alpha/tau_c y + S(x) + P_conv(x) - E_sea - E_land(P)
//! R_c = (a + alpha/tau_c + 1/tau_f) y - sum_o w_co y_o - x/tau_c - S(x)
//! ```
//!
//! with the precipitation `P = y / tau_f + P_conv(x)` and the Budyko-Fu land recycling
//! `E_land = f_land Fu(P, PET)`. Every edge moves mass from one cell to its neighbour, so the
//! transport has zero area-weighted column sums and `sum A (R_v + R_c) = sum A (P - E)`: the
//! residual bounds the water-budget error directly.
//!
//! **Structure.** The Jacobian is a nonsingular M-matrix: its off-diagonal entries (`-w_co`,
//! `-alpha/tau_c - E_land'/tau_f`, `-1/tau_c - S'`) are non-positive, its diagonal is positive,
//! and its area-weighted column sums are `A P_conv' (1 - E_land')` and `A (1 - E_land') /
//! tau_f`, both non-negative because `0 <= E_land' < 1`, with strict dominance from `a > 0`
//! inside every 2 x 2 cell block. So the steady state exists, is unique and is non-negative.
//!
//! **Why point Gauss-Seidel was not enough.** Its error contracts per sweep by about
//! `1 - s / (a + s)`, with `s` the weakest moisture sink (about `1 / (tau_c (1 + alpha))`,
//! 13 hours) and `a ~ 4 K / dx^2 + 4 U / dx` growing like `N^2`, so the sweep count grows like
//! `N^2` (measured on seed 2026, epoch 1: 200 to 260 sweeps per month at `N = 32`, 520 to 1000
//! at `N = 64`). Separately, its cell solve bracketed the root with `max(guess, 1e-3 kg m^-2)`:
//! above a cold peak `Q_sat` falls to `1e-12 kg m^-2` (the 19 km ice-capped summit of seed
//! 2026 at `N = 32`, epoch 43, near 90 K), bisection stopped at the `exp` overflow edge
//! (`Q / Q_sat ~ 62`) and Newton on `exp(11.4 Q / Q_sat)` then crept down by `Q_sat / 11.4` per
//! step, so the 200-iteration loop ended on a non-root (`f ~ 1e84`) that it returned silently.
//! The creeping cell moved by ~1e-11 kg m^-2 per sweep, below the global stopping test
//! `1e-10 max Q`, so the sweep stopped there and the cell rained ~1e146 times the planet's
//! evaporation (or, in other trajectories, kept the sweep from settling).
//!
//! **Cell-local solve.** Given the inflows, the cell's two equations reduce exactly to one
//! strictly increasing scalar equation `f(x) = 0` (the cloud budget gives `y(x)` explicitly,
//! and land recycling is solved implicitly, not lagged). `f(0) <= 0`, and since
//! `E_land <= f_land PET` and `S >= 0`, `f(x) >= c1 x + P_conv(x) - c0` with `c1 > 0`, so the
//! root lies in `[0, min(c0 / c1, P_conv^-1(c0))]`. The second bound (a closed form, see
//! [`LocalParams::p_conv_bound`]) keeps every evaluation finite. A bisection-safeguarded Newton
//! iteration (Newton only while it at least halves the step, as in `rtsafe`) converges in at
//! most about twice the bisection count, and the root is accepted only after an a-posteriori
//! residual check: a cell that cannot be solved is an explicit error, never a silent value.
//!
//! **Global solve.** One outer iteration is (1) a nonlinear Gauss-Seidel sweep in upwind order
//! (strongly connected components of the advective flow graph in topological order), which
//! leaves every cell exactly balanced against its neighbours and `Q >= 0` by construction,
//! (2) the convergence test on the true residual, `max_c (|R_v| + |R_c|) <= rel_tol * E_mean`
//! with `E_mean` the area-mean evaporation, and (3) an inexact Newton step `J d = -R` with the
//! exact Jacobian, solved by restarted GMRES and followed by Armijo backtracking on `||R||_2`.
//! The sweep handles the stiff, local physics (cold peaks, convective rain) exactly and Newton
//! removes the smooth, transport-scale error that made point Gauss-Seidel slow.
//!
//! **Preconditioner.** GMRES is right-preconditioned by one geometric multilevel V(1,1) cycle
//! ([`Multilevel`]): the coarse levels are the cubed spheres of half the face resolution (down
//! to [`MIN_COARSE_FACE_RES`]), built by conservative aggregation of the edge fluxes, and every
//! level is smoothed by block Gauss-Seidel in its own upwind order with exact 2 x 2 cell blocks
//! (exact for acyclic advection). Moisture anomalies decay over `sqrt(K / s)` to `U / s`, a few
//! hundred km, so the slow modes of the single-level iteration are exactly the ones a coarse grid
//! represents; GMRES then needs about 5 to 7 iterations per Newton step at every resolution
//! instead of a count growing like `N`. Everything is serial in a fixed order with fixed-order
//! reductions, so results are bit-identical run to run.

use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult};

const STAGE: &str = "climate.sweep.moisture";
/// GMRES restart length (Krylov vectors are allocated only as far as a solve needs them).
const GMRES_RESTART: usize = 30;
/// Relative linear tolerance of every inexact Newton step.
const NEWTON_FORCING: f64 = 1e-4;
/// Armijo sufficient-decrease constant and the largest number of step halvings.
const ARMIJO_C: f64 = 1e-4;
const MAX_HALVINGS: usize = 60;
/// Iteration limit of one cell's scalar solve (bisection alone needs at most about 60 plus the
/// binary orders of magnitude between the bracket and the root).
const LOCAL_MAX_ITER: usize = 400;
/// Residual, relative to the magnitude of its terms, that a cell root must meet.
const LOCAL_REL_TOL: f64 = 1e-10;

/// Per-cell physics of one month.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MoistCell {
    /// Saturation column `Q_sat` (kg m^-2).
    pub qsat: f64,
    /// `rho_S (Gamma_m / gamma_env) max(0, V . grad z)` (kg m^-2 s^-1 at saturation).
    pub c_oro: f64,
    /// Cold-SST suppression factor of convective rain.
    pub eta: f64,
    /// Open-water evaporation supplied to the air (kg m^-2 s^-1).
    pub e_sea: f64,
    pub land_frac: f64,
    /// Potential evapotranspiration of the land part (kg m^-2 s^-1).
    pub pet: f64,
}

/// Rate constants of the column physics.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LocalParams {
    tc: f64,
    tf: f64,
    alpha: f64,
    tau_min: f64,
    conv_a: f64,
    conv_tau: f64,
    rh_ref: f64,
    omega: f64,
}

impl LocalParams {
    pub(crate) fn new(p: &crate::topography_sweep::SweepParams) -> Self {
        Self {
            tc: p.tau_condense_s,
            tf: p.tau_fallout_s,
            alpha: p.reevaporation,
            tau_min: p.tau_min_s,
            conv_a: p.conv_a,
            conv_tau: p.conv_tau_s,
            rh_ref: p.conv_rh_ref,
            omega: p.budyko_omega,
        }
    }

    /// Orographic condensation `S = min(c_oro min(1, x / Q_sat), x / tau_min)` and its slope.
    fn s_oro_d(&self, c: &MoistCell, x: f64) -> (f64, f64) {
        let (sat, dsat) = if x < c.qsat {
            (c.c_oro * x / c.qsat, c.c_oro / c.qsat)
        } else {
            (c.c_oro, 0.0)
        };
        let cap = x / self.tau_min;
        if sat <= cap {
            (sat, dsat)
        } else {
            (cap, 1.0 / self.tau_min)
        }
    }

    pub(crate) fn s_oro(&self, c: &MoistCell, x: f64) -> f64 {
        self.s_oro_d(c, x).0
    }

    /// Relative-humidity convective rain `eta x / tau exp(a (x / Q_sat - RH_ref))` and its slope.
    fn p_conv_d(&self, c: &MoistCell, x: f64) -> (f64, f64) {
        let ex = (self.conv_a * (x / c.qsat - self.rh_ref)).exp();
        let p = c.eta * x / self.conv_tau * ex;
        (
            p,
            c.eta / self.conv_tau * ex * (1.0 + self.conv_a * x / c.qsat),
        )
    }

    pub(crate) fn p_conv(&self, c: &MoistCell, x: f64) -> f64 {
        self.p_conv_d(c, x).0
    }

    /// Precipitation rate of a column state.
    pub(crate) fn precip(&self, c: &MoistCell, x: f64, y: f64) -> f64 {
        y / self.tf + self.p_conv(c, x)
    }

    /// Land recycling `f_land Fu(P, PET)` and its slope in `P`.
    pub(crate) fn land_evap_d(&self, c: &MoistCell, p: f64) -> (f64, f64) {
        if c.land_frac == 0.0 {
            return (0.0, 0.0);
        }
        let (e, de) = budyko_fu_d(p, c.pet, self.omega);
        (c.land_frac * e, c.land_frac * de)
    }

    /// Largest `x` with `P_conv(x) <= cap` can hold: for `r = x / Q_sat >= r_b = max(RH_ref, 1)`,
    /// `P_conv >= eta Q_sat r_b / tau exp(a (r - RH_ref))`, so `P_conv <= cap` forces
    /// `r <= RH_ref + ln(cap tau / (eta Q_sat r_b)) / a`; otherwise `r < r_b`.
    fn p_conv_bound(&self, c: &MoistCell, cap: f64) -> f64 {
        if !(c.eta > 0.0 && c.qsat > 0.0 && self.conv_a > 0.0) {
            return f64::INFINITY;
        }
        let rb = self.rh_ref.max(1.0);
        let arg = cap * self.conv_tau / (c.eta * c.qsat * rb);
        let r = (self.rh_ref + arg.ln().max(0.0) / self.conv_a).max(rb);
        c.qsat * r
    }

    /// Solves cell `cell`'s local system exactly for `(x, y)` given its outflow rate `a` (1/s)
    /// and the vapour and cloud inflows `in_v`, `in_c` (kg m^-2 s^-1).
    pub(crate) fn solve_local(
        &self,
        cell: usize,
        c: &MoistCell,
        a: f64,
        in_v: f64,
        in_c: f64,
        guess: f64,
    ) -> DeepTimeResult<(f64, f64)> {
        let den = a + self.alpha / self.tc + 1.0 / self.tf;
        let k = a + 1.0 / self.tc;
        // (f, f', y, magnitude of the terms of f)
        let eval = |x: f64| -> (f64, f64, f64, f64) {
            let (s, ds) = self.s_oro_d(c, x);
            let (pc, dpc) = self.p_conv_d(c, x);
            let y = (in_c + x / self.tc + s) / den;
            let dy = (1.0 / self.tc + ds) / den;
            let (le, dle) = self.land_evap_d(c, y / self.tf + pc);
            let f = k * x - in_v - self.alpha / self.tc * y + s + pc - c.e_sea - le;
            let d = k - self.alpha / self.tc * dy + ds + dpc - dle * (dy / self.tf + dpc);
            let mag = k * x.abs() + in_v + self.alpha / self.tc * y + s + pc + c.e_sea + le;
            (f, d, y, mag)
        };
        let accept = |x: f64| -> DeepTimeResult<(f64, f64)> {
            let (f, _, y, mag) = eval(x);
            if f.abs() <= LOCAL_REL_TOL * mag {
                Ok((x, y))
            } else {
                Err(DeepTimeError::numerical_divergence(
                    STAGE,
                    0,
                    format!(
                        "cell {cell}: local moisture root not resolved: x = {x:e} kg m^-2, \
                         f = {f:e} (terms {mag:e}), Q_sat = {:e}, a = {a:e}, in_v = {in_v:e}, \
                         in_c = {in_c:e}",
                        c.qsat
                    ),
                ))
            }
        };
        // f(0) = -(in_v + e_sea + alpha/tau_c y(0) + E_land(P(0))) <= 0, zero only when nothing
        // at all is supplied.
        if in_v <= 0.0 && in_c <= 0.0 && c.e_sea <= 0.0 {
            return Ok((0.0, in_c.max(0.0) / den));
        }
        let c1 = k - self.alpha / (self.tc * self.tc * den);
        let c0 = in_v + c.e_sea + c.land_frac * c.pet + self.alpha * in_c / (self.tc * den);
        // f(lo) < 0 <= f(hi) holds exactly (module docs), so the bracket needs no evaluation; if
        // rounding makes f(hi) slightly negative the iteration collapses onto hi, the root.
        let mut hi = (c0 / c1).min(self.p_conv_bound(c, c0));
        let mut lo = 0.0;
        let mut x = if guess > lo && guess < hi {
            guess
        } else {
            0.5 * hi
        };
        let mut dx_old = hi - lo;
        let mut dx = dx_old;
        for _ in 0..LOCAL_MAX_ITER {
            let (f, d, y, _) = eval(x);
            if f == 0.0 {
                return Ok((x, y));
            }
            if f < 0.0 {
                lo = x;
            } else {
                hi = x;
            }
            let step = f / d;
            let nx = x - step;
            let newton = d.is_finite()
                && d > 0.0
                && nx > lo
                && nx < hi
                && (2.0 * f).abs() <= (dx_old * d).abs();
            dx_old = dx;
            if newton {
                dx = step;
                x = nx;
            } else {
                dx = 0.5 * (hi - lo);
                x = lo + dx;
            }
            if dx.abs() <= 2.0 * f64::EPSILON * x.abs() || hi - lo <= 4.0 * f64::EPSILON * hi {
                return accept(x);
            }
        }
        Err(DeepTimeError::numerical_divergence(
            STAGE,
            0,
            format!(
                "cell {cell}: local moisture solve did not converge in {LOCAL_MAX_ITER} \
                 iterations (bracket [{lo:e}, {hi:e}] kg m^-2, Q_sat = {:e})",
                c.qsat
            ),
        ))
    }
}

/// Budyko-Fu evaporation `E = P + E0 - (P^w + E0^w)^(1/w)` (Fu 1981; identical to
/// `P (1 + phi - (1 + phi^w)^(1/w))` with `phi = E0 / P`) and `dE/dP = 1 - (P / s)^(w - 1)`,
/// `s = (P^w + E0^w)^(1/w)`. Evaluated without overflow or cancellation as
/// `E = min(P, E0) - max(P, E0) ((1 + t)^(1/w) - 1)` with `t = (min / max)^w`. Zero (with zero
/// slope) when `P <= 0` or `E0 <= 0`.
pub(crate) fn budyko_fu_d(p: f64, e0: f64, omega: f64) -> (f64, f64) {
    if p <= 0.0 || e0 <= 0.0 {
        return (0.0, 0.0);
    }
    let (big, small) = if p >= e0 { (p, e0) } else { (e0, p) };
    let t = (small / big).powf(omega);
    let excess = big * (t.ln_1p() / omega).exp_m1();
    let s = big + excess;
    (small - excess, 1.0 - (p / s).powf(omega - 1.0))
}

/// Solver statistics of one month.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MoistureSolveReport {
    /// Nonlinear Gauss-Seidel sweeps (one per outer iteration).
    pub nonlinear_sweeps: usize,
    /// Accepted Newton steps.
    pub newton_steps: usize,
    /// GMRES iterations (one multilevel V-cycle each) over all Newton steps.
    pub krylov_iterations: usize,
    /// Final `max_c (|R_v| + |R_c|) / E_mean`.
    pub rel_residual: f64,
    /// Smallest and largest vapour and cloud columns of the solution (kg m^-2).
    pub min_vapour_kg_m2: f64,
    pub max_vapour_kg_m2: f64,
    pub min_cloud_kg_m2: f64,
}

impl MoistureSolveReport {
    /// Solver passes: nonlinear sweeps plus Krylov iterations.
    pub fn sweeps(&self) -> usize {
        self.nonlinear_sweeps + self.krylov_iterations
    }
}

/// One level of the transport hierarchy. Level 0 is the mesh; level `l + 1` is the cubed sphere
/// of half the face resolution, whose cell `(face, i / 2, j / 2)` aggregates four level-`l`
/// cells.
struct Level {
    face_res: u32,
    area_m2: Vec<f64>,
    /// Outflow rate `a_c` (1/s), the transport part of the diagonal.
    a: Vec<f64>,
    /// The four edge neighbours of each cell and their inflow weights `w_co` (1/s).
    nbr: Vec<[u32; 4]>,
    w: Vec<[f64; 4]>,
    /// Advective inflow and outflow and diffusive conductance through each neighbour (m^2/s).
    adv_in: Vec<[f64; 4]>,
    adv_out: Vec<[f64; 4]>,
    diff: Vec<[f64; 4]>,
    /// Cells upwind-to-downwind.
    order: Vec<u32>,
    /// Cell of the next coarser level containing each cell (empty on the coarsest level).
    parent: Vec<u32>,
}

impl Level {
    fn n(&self) -> usize {
        self.area_m2.len()
    }

    #[inline]
    fn inflow(&self, c: usize, v: &[f64]) -> f64 {
        let (nb, w) = (&self.nbr[c], &self.w[c]);
        w[0] * v[nb[0] as usize]
            + w[1] * v[nb[1] as usize]
            + w[2] * v[nb[2] as usize]
            + w[3] * v[nb[3] as usize]
    }

    /// Fills `a`, `w` and `order` from the edge parts.
    fn finish(&mut self) {
        let n = self.n();
        self.a = (0..n)
            .map(|c| {
                (0..4)
                    .map(|k| self.adv_out[c][k] + self.diff[c][k])
                    .sum::<f64>()
                    / self.area_m2[c]
            })
            .collect();
        self.w = (0..n)
            .map(|c| {
                std::array::from_fn(|k| (self.adv_in[c][k] + self.diff[c][k]) / self.area_m2[c])
            })
            .collect();
        let adj: Vec<Vec<u32>> = (0..n)
            .map(|c| {
                (0..4)
                    .filter(|&k| self.adv_out[c][k] > self.adv_in[c][k])
                    .map(|k| self.nbr[c][k])
                    .collect()
            })
            .collect();
        self.order = upwind_order(&adj);
    }

    /// The aggregated level of half the face resolution, or `None` when this level cannot be
    /// halved above [`MIN_COARSE_FACE_RES`].
    ///
    /// Aggregation is conservative: a coarse edge carries the summed advective inflow and outflow
    /// of the fine edges it contains (the Galerkin coarsening of first-order upwind), and fine
    /// edges inside an aggregate cancel. Its diffusive conductance `K L / d` is half the summed
    /// fine conductances, because the boundary length sums while the centre distance doubles;
    /// the plain Galerkin sum would double the coarse diffusion at every level.
    fn coarsen(&mut self) -> DeepTimeResult<Option<Level>> {
        if !self.face_res.is_multiple_of(2) || self.face_res / 2 < MIN_COARSE_FACE_RES {
            return Ok(None);
        }
        let (nf, nc) = (self.face_res as usize, self.face_res as usize / 2);
        let cells = 6 * nc * nc;
        self.parent = (0..self.n())
            .map(|c| {
                let (face, rem) = (c / (nf * nf), c % (nf * nf));
                let (j, i) = (rem / nf, rem % nf);
                (face * nc * nc + (j / 2) * nc + i / 2) as u32
            })
            .collect();
        let mut area_m2 = vec![0.0; cells];
        let mut nbr = vec![[u32::MAX; 4]; cells];
        let mut adv_in = vec![[0.0f64; 4]; cells];
        let mut adv_out = vec![[0.0f64; 4]; cells];
        let mut diff = vec![[0.0f64; 4]; cells];
        for c in 0..self.n() {
            let ci = self.parent[c] as usize;
            area_m2[ci] += self.area_m2[c];
            for k in 0..4 {
                let cj = self.parent[self.nbr[c][k] as usize];
                if cj as usize == ci {
                    continue;
                }
                let Some(slot) = nbr[ci].iter().position(|&o| o == cj || o == u32::MAX) else {
                    return Err(DeepTimeError::invalid_config(format!(
                        "moisture coarse level N = {nc}: cell {ci} has more than four edge \
                         neighbours"
                    )));
                };
                nbr[ci][slot] = cj;
                adv_in[ci][slot] += self.adv_in[c][k];
                adv_out[ci][slot] += self.adv_out[c][k];
                diff[ci][slot] += 0.5 * self.diff[c][k];
            }
        }
        let mut coarse = Level {
            face_res: nc as u32,
            area_m2,
            a: Vec::new(),
            nbr,
            w: Vec::new(),
            adv_in,
            adv_out,
            diff,
            order: Vec::new(),
            parent: Vec::new(),
        };
        coarse.finish();
        Ok(Some(coarse))
    }
}

/// Smallest face resolution of a coarse level.
const MIN_COARSE_FACE_RES: u32 = 4;
/// Symmetric Gauss-Seidel sweeps on the coarsest level (cells there are thousands of km wide,
/// far beyond the few hundred km over which moisture anomalies decay, so it is nearly diagonal).
const COARSEST_SWEEPS: usize = 4;

/// Discrete transport of one month and its coarse hierarchy.
pub(crate) struct Transport {
    levels: Vec<Level>,
}

impl Transport {
    /// Builds the operator from oriented edge fluxes `flux` (m^2/s, positive `cells[0] ->
    /// cells[1]`) and edge diffusion conductances `wdiff` (m^2/s).
    pub(crate) fn new(mesh: &CubedSphere, flux: &[f64], wdiff: &[f64]) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        let mut fine = Level {
            face_res: mesh.face_res(),
            area_m2: mesh.area_m2.clone(),
            a: Vec::new(),
            nbr: vec![[0u32; 4]; n],
            w: Vec::new(),
            adv_in: vec![[0.0f64; 4]; n],
            adv_out: vec![[0.0f64; 4]; n],
            diff: vec![[0.0f64; 4]; n],
            order: Vec::new(),
            parent: Vec::new(),
        };
        for c in 0..n {
            for (k, &e) in mesh.cell_edges[c].iter().enumerate() {
                let e = e as usize;
                let edge = &mesh.edges[e];
                let (other, outflow, inflow) = if edge.cells[0] as usize == c {
                    (edge.cells[1], flux[e].max(0.0), (-flux[e]).max(0.0))
                } else {
                    (edge.cells[0], (-flux[e]).max(0.0), flux[e].max(0.0))
                };
                fine.nbr[c][k] = other;
                fine.adv_in[c][k] = inflow;
                fine.adv_out[c][k] = outflow;
                fine.diff[c][k] = wdiff[e];
            }
        }
        fine.finish();
        let mut levels = vec![fine];
        while let Some(coarse) = levels.last_mut().map_or(Ok(None), Level::coarsen)? {
            levels.push(coarse);
        }
        Ok(Self { levels })
    }

    fn fine(&self) -> &Level {
        &self.levels[0]
    }
}

/// Scratch vectors of one coarse level.
#[derive(Default)]
struct LevelWork {
    r: Vec<f64>,
    z: Vec<f64>,
    res: Vec<f64>,
}

/// Multilevel V(1,1) preconditioner of the Newton Jacobian: on every level a forward block
/// Gauss-Seidel sweep in upwind order, the restricted residual corrected on the next level (area
/// weighted restriction, piecewise-constant prolongation), and a backward sweep, with exact 2 x 2
/// cell blocks; coarse cell blocks are the area-weighted mean of their children's column physics
/// plus the coarse transport. A fixed linear operator, so plain right-preconditioned GMRES applies.
struct Multilevel<'t> {
    transport: &'t Transport,
    /// Diagonal blocks `[j11, j12, j21, j22]` and their inverses per level.
    diag: Vec<Vec<[f64; 4]>>,
    inv: Vec<Vec<[f64; 4]>>,
    work: Vec<LevelWork>,
}

impl<'t> Multilevel<'t> {
    /// Builds the hierarchy for fine Jacobian cell blocks `fine` (transport diagonal included).
    fn new(transport: &'t Transport, fine: Vec<[f64; 4]>) -> Self {
        let levels = &transport.levels;
        let mut diag = vec![fine];
        for l in 0..levels.len() - 1 {
            let (lev, next) = (&levels[l], &levels[l + 1]);
            let mut local = vec![[0.0f64; 4]; next.n()];
            for c in 0..lev.n() {
                let b = diag[l][c];
                let wa = lev.area_m2[c];
                let p = lev.parent[c] as usize;
                local[p][0] += wa * (b[0] - lev.a[c]);
                local[p][1] += wa * b[1];
                local[p][2] += wa * b[2];
                local[p][3] += wa * (b[3] - lev.a[c]);
            }
            let coarse = (0..next.n())
                .map(|i| {
                    let (m, ar) = (local[i], next.area_m2[i]);
                    [
                        m[0] / ar + next.a[i],
                        m[1] / ar,
                        m[2] / ar,
                        m[3] / ar + next.a[i],
                    ]
                })
                .collect();
            diag.push(coarse);
        }
        let inv = diag
            .iter()
            .map(|d| {
                d.iter()
                    .map(|b| {
                        let det = b[0] * b[3] - b[1] * b[2];
                        [b[3] / det, -b[1] / det, -b[2] / det, b[0] / det]
                    })
                    .collect()
            })
            .collect();
        let work = levels
            .iter()
            .map(|lev| LevelWork {
                r: vec![0.0; 2 * lev.n()],
                z: vec![0.0; 2 * lev.n()],
                res: vec![0.0; 2 * lev.n()],
            })
            .collect();
        Self {
            transport,
            diag,
            inv,
            work,
        }
    }

    /// `z = M^-1 r`.
    fn apply(&mut self, r: &[f64], z: &mut [f64]) {
        self.vcycle(0, r, z);
    }

    fn vcycle(&mut self, l: usize, r: &[f64], z: &mut [f64]) {
        let levels = &self.transport.levels;
        let lev = &levels[l];
        z.iter_mut().for_each(|v| *v = 0.0);
        if l + 1 == levels.len() {
            for _ in 0..COARSEST_SWEEPS {
                gs_sweep(lev, &self.inv[l], r, z, true);
                gs_sweep(lev, &self.inv[l], r, z, false);
            }
            return;
        }
        gs_sweep(lev, &self.inv[l], r, z, true);
        let mut res = std::mem::take(&mut self.work[l].res);
        level_residual(lev, &self.diag[l], r, z, &mut res);
        let next = &levels[l + 1];
        let mut rc = std::mem::take(&mut self.work[l + 1].r);
        let mut zc = std::mem::take(&mut self.work[l + 1].z);
        let (n, nc) = (lev.n(), next.n());
        rc.iter_mut().for_each(|v| *v = 0.0);
        for c in 0..n {
            let p = lev.parent[c] as usize;
            rc[p] += lev.area_m2[c] * res[c];
            rc[nc + p] += lev.area_m2[c] * res[n + c];
        }
        for i in 0..nc {
            rc[i] /= next.area_m2[i];
            rc[nc + i] /= next.area_m2[i];
        }
        self.vcycle(l + 1, &rc, &mut zc);
        for c in 0..n {
            let p = lev.parent[c] as usize;
            z[c] += zc[p];
            z[n + c] += zc[nc + p];
        }
        self.work[l].res = res;
        self.work[l + 1].r = rc;
        self.work[l + 1].z = zc;
        gs_sweep(lev, &self.inv[l], r, z, false);
    }
}

/// In-place block Gauss-Seidel sweep on `level` for `D z - W z = r` (forward or backward through
/// the upwind order), `inv` the inverted cell blocks; vectors are `[x; y]`.
fn gs_sweep(level: &Level, inv: &[[f64; 4]], r: &[f64], z: &mut [f64], forward: bool) {
    let n = level.n();
    let (rx, ry) = r.split_at(n);
    let (zx, zy) = z.split_at_mut(n);
    let mut visit = |c: usize| {
        let bx = rx[c] + level.inflow(c, zx);
        let by = ry[c] + level.inflow(c, zy);
        let m = &inv[c];
        zx[c] = m[0] * bx + m[1] * by;
        zy[c] = m[2] * bx + m[3] * by;
    };
    if forward {
        level.order.iter().for_each(|&c| visit(c as usize));
    } else {
        level.order.iter().rev().for_each(|&c| visit(c as usize));
    }
}

/// `res = r - (D z - W z)` on `level` with cell blocks `diag`.
fn level_residual(level: &Level, diag: &[[f64; 4]], r: &[f64], z: &[f64], res: &mut [f64]) {
    level_apply(level, diag, z, res);
    for (o, ri) in res.iter_mut().zip(r) {
        *o = ri - *o;
    }
}

/// The moisture system of one month.
pub(crate) struct MoistureSystem<'a> {
    pub cells: &'a [MoistCell],
    pub transport: &'a Transport,
    pub lp: LocalParams,
}

impl MoistureSystem<'_> {
    fn n(&self) -> usize {
        self.cells.len()
    }

    /// One nonlinear Gauss-Seidel sweep in upwind order (every cell solved exactly).
    fn sweep(&self, x: &mut [f64], y: &mut [f64]) -> DeepTimeResult<()> {
        let fine = self.transport.fine();
        for &c in &fine.order {
            let c = c as usize;
            let (in_v, in_c) = (fine.inflow(c, x), fine.inflow(c, y));
            let (xc, yc) = self
                .lp
                .solve_local(c, &self.cells[c], fine.a[c], in_v, in_c, x[c])?;
            x[c] = xc;
            y[c] = yc;
        }
        Ok(())
    }

    /// Residual `r = [R_v; R_c]`; returns `(||r||_2, max_c (|R_v| + |R_c|), E_mean)`.
    fn residual(&self, x: &[f64], y: &[f64], r: &mut [f64]) -> (f64, f64, f64) {
        let n = self.n();
        let (lp, fine) = (&self.lp, self.transport.fine());
        let (mut sq, mut mx, mut e_area, mut area) = (0.0, 0.0f64, 0.0, 0.0);
        for c in 0..n {
            let cell = &self.cells[c];
            let a = fine.a[c];
            let (xc, yc) = (x[c], y[c]);
            let s = lp.s_oro(cell, xc);
            let pc = lp.p_conv(cell, xc);
            let (le, _) = lp.land_evap_d(cell, yc / lp.tf + pc);
            let rv = (a + 1.0 / lp.tc) * xc - fine.inflow(c, x) - lp.alpha / lp.tc * yc + s + pc
                - cell.e_sea
                - le;
            let rq = (a + lp.alpha / lp.tc + 1.0 / lp.tf) * yc - fine.inflow(c, y) - xc / lp.tc - s;
            r[c] = rv;
            r[n + c] = rq;
            sq += rv * rv + rq * rq;
            mx = mx.max(rv.abs() + rq.abs());
            e_area += fine.area_m2[c] * (cell.e_sea + le);
            area += fine.area_m2[c];
        }
        (sq.sqrt(), mx, e_area / area)
    }

    /// Exact 2 x 2 cell Jacobian blocks `[j11, j12, j21, j22]` at `(x, y)`.
    fn jacobian_blocks(&self, x: &[f64], y: &[f64]) -> Vec<[f64; 4]> {
        let (lp, fine) = (&self.lp, self.transport.fine());
        (0..self.n())
            .map(|c| {
                let cell = &self.cells[c];
                let a = fine.a[c];
                let (_, ds) = lp.s_oro_d(cell, x[c]);
                let (pc, dpc) = lp.p_conv_d(cell, x[c]);
                let (_, dle) = lp.land_evap_d(cell, y[c] / lp.tf + pc);
                [
                    a + 1.0 / lp.tc + ds + dpc * (1.0 - dle),
                    -lp.alpha / lp.tc - dle / lp.tf,
                    -1.0 / lp.tc - ds,
                    a + lp.alpha / lp.tc + 1.0 / lp.tf,
                ]
            })
            .collect()
    }

    /// Solves the month to `max_c (|R_v| + |R_c|) <= rel_tol * E_mean`, warm-started from and
    /// overwriting `(x, y)`. `max_sweeps` bounds the solver passes (nonlinear sweeps plus Krylov
    /// iterations).
    pub(crate) fn solve(
        &self,
        x: &mut [f64],
        y: &mut [f64],
        rel_tol: f64,
        max_sweeps: usize,
    ) -> DeepTimeResult<MoistureSolveReport> {
        let n = self.n();
        let fine = self.transport.fine();
        let mut rep = MoistureSolveReport::default();
        let mut r = vec![0.0; 2 * n];
        let mut r_trial = vec![0.0; 2 * n];
        let mut d = vec![0.0; 2 * n];
        let mut gm = Gmres::new(2 * n);
        let (mut xt, mut yt) = (vec![0.0; n], vec![0.0; n]);
        for v in x.iter_mut() {
            *v = v.max(0.0);
        }
        for v in y.iter_mut() {
            *v = v.max(0.0);
        }
        loop {
            if rep.sweeps() >= max_sweeps {
                return Err(DeepTimeError::numerical_divergence(
                    STAGE,
                    0,
                    format!(
                        "moisture Newton-Krylov did not converge in {max_sweeps} sweeps \
                         ({} Newton steps, {} Krylov iterations, residual {:e} of the mean \
                         evaporation)",
                        rep.newton_steps, rep.krylov_iterations, rep.rel_residual
                    ),
                ));
            }
            self.sweep(x, y)?;
            rep.nonlinear_sweeps += 1;
            let (norm, max_r, e_mean) = self.residual(x, y, &mut r);
            rep.rel_residual = if max_r == 0.0 {
                0.0
            } else {
                max_r / e_mean.max(f64::MIN_POSITIVE)
            };
            if rep.rel_residual <= rel_tol {
                break;
            }
            // Inexact Newton step J d = -r.
            let jb = self.jacobian_blocks(x, y);
            r.iter_mut().for_each(|v| *v = -*v);
            let budget = max_sweeps.saturating_sub(rep.sweeps());
            let mut pre = Multilevel::new(self.transport, jb);
            let diag0 = pre.diag[0].clone();
            let its = gm.solve(
                &mut d,
                &r,
                NEWTON_FORCING,
                budget,
                |v, out| level_apply(fine, &diag0, v, out),
                |v, out| pre.apply(v, out),
            )?;
            rep.krylov_iterations += its;
            // Armijo backtracking on ||R||_2.
            let mut lam = 1.0;
            let mut halvings = 0;
            loop {
                for c in 0..n {
                    xt[c] = (x[c] + lam * d[c]).max(0.0);
                    yt[c] = (y[c] + lam * d[n + c]).max(0.0);
                }
                let (nt, ..) = self.residual(&xt, &yt, &mut r_trial);
                if nt <= (1.0 - ARMIJO_C * lam) * norm {
                    break;
                }
                halvings += 1;
                if halvings > MAX_HALVINGS {
                    return Err(DeepTimeError::numerical_divergence(
                        STAGE,
                        0,
                        format!(
                            "moisture Newton step gives no descent after {MAX_HALVINGS} halvings \
                             (residual {:e} of the mean evaporation)",
                            rep.rel_residual
                        ),
                    ));
                }
                lam *= 0.5;
            }
            x.copy_from_slice(&xt);
            y.copy_from_slice(&yt);
            rep.newton_steps += 1;
        }
        rep.min_vapour_kg_m2 = x.iter().copied().fold(f64::INFINITY, f64::min);
        rep.max_vapour_kg_m2 = x.iter().copied().fold(0.0, f64::max);
        rep.min_cloud_kg_m2 = y.iter().copied().fold(f64::INFINITY, f64::min);
        Ok(rep)
    }
}

/// `out = D z - W z` on `level` with cell blocks `diag` (the Jacobian when `level` is the mesh).
fn level_apply(level: &Level, diag: &[[f64; 4]], z: &[f64], out: &mut [f64]) {
    let n = level.n();
    let (zx, zy) = z.split_at(n);
    let (ox, oy) = out.split_at_mut(n);
    for c in 0..n {
        let b = &diag[c];
        ox[c] = b[0] * zx[c] + b[1] * zy[c] - level.inflow(c, zx);
        oy[c] = b[2] * zx[c] + b[3] * zy[c] - level.inflow(c, zy);
    }
}

/// Restarted GMRES with right preconditioning (modified Gram-Schmidt, Givens rotations). The
/// Krylov basis grows only as far as a solve needs and is reused between solves.
struct Gmres {
    dim: usize,
    basis: Vec<Vec<f64>>,
    w: Vec<f64>,
    z: Vec<f64>,
}

impl Gmres {
    fn new(dim: usize) -> Self {
        Self {
            dim,
            basis: Vec::new(),
            w: vec![0.0; dim],
            z: vec![0.0; dim],
        }
    }

    fn vec_at(&mut self, j: usize) -> &mut Vec<f64> {
        while self.basis.len() <= j {
            self.basis.push(vec![0.0; self.dim]);
        }
        &mut self.basis[j]
    }

    /// Solves `A x = b` from `x = 0` to `||b - A x|| <= rtol ||b||` within `max_iter`
    /// iterations; returns the iteration count.
    fn solve(
        &mut self,
        x: &mut [f64],
        b: &[f64],
        rtol: f64,
        max_iter: usize,
        apply_a: impl Fn(&[f64], &mut [f64]),
        mut apply_m: impl FnMut(&[f64], &mut [f64]),
    ) -> DeepTimeResult<usize> {
        let m = GMRES_RESTART;
        x.iter_mut().for_each(|v| *v = 0.0);
        let b_norm = norm2(b);
        if b_norm == 0.0 {
            return Ok(0);
        }
        let target = rtol * b_norm;
        let mut its = 0;
        let mut h = vec![[0.0f64; GMRES_RESTART + 1]; GMRES_RESTART];
        let mut cs = [0.0f64; GMRES_RESTART];
        let mut sn = [0.0f64; GMRES_RESTART];
        let mut g = [0.0f64; GMRES_RESTART + 1];
        let mut r = vec![0.0; self.dim];
        loop {
            // r = b - A x
            apply_a(x, &mut r);
            for (ri, bi) in r.iter_mut().zip(b) {
                *ri = bi - *ri;
            }
            let beta = norm2(&r);
            if beta <= target {
                return Ok(its);
            }
            if its >= max_iter {
                return Err(DeepTimeError::numerical_divergence(
                    STAGE,
                    0,
                    format!(
                        "moisture GMRES did not reach relative residual {rtol:e} in {max_iter} \
                         iterations (at {:e})",
                        beta / b_norm
                    ),
                ));
            }
            {
                let v0 = self.vec_at(0);
                for (vi, ri) in v0.iter_mut().zip(&r) {
                    *vi = ri / beta;
                }
            }
            g.iter_mut().for_each(|v| *v = 0.0);
            g[0] = beta;
            let mut k = 0;
            while k < m && its < max_iter {
                // w = A M^-1 v_k
                apply_m(&self.basis[k], &mut self.z);
                apply_a(&self.z, &mut self.w);
                for i in 0..=k {
                    let hik = dot(&self.w, &self.basis[i]);
                    h[k][i] = hik;
                    for (wj, vj) in self.w.iter_mut().zip(&self.basis[i]) {
                        *wj -= hik * vj;
                    }
                }
                let hn = norm2(&self.w);
                h[k][k + 1] = hn;
                {
                    let w = std::mem::take(&mut self.w);
                    let v = self.vec_at(k + 1);
                    if hn > 0.0 {
                        for (vi, wi) in v.iter_mut().zip(&w) {
                            *vi = wi / hn;
                        }
                    }
                    self.w = w;
                }
                for i in 0..k {
                    let t = cs[i] * h[k][i] + sn[i] * h[k][i + 1];
                    h[k][i + 1] = -sn[i] * h[k][i] + cs[i] * h[k][i + 1];
                    h[k][i] = t;
                }
                let den = h[k][k].hypot(h[k][k + 1]);
                cs[k] = h[k][k] / den;
                sn[k] = h[k][k + 1] / den;
                h[k][k] = den;
                h[k][k + 1] = 0.0;
                g[k + 1] = -sn[k] * g[k];
                g[k] *= cs[k];
                its += 1;
                k += 1;
                if g[k].abs() <= target || hn == 0.0 {
                    break;
                }
            }
            // y = H^-1 g (upper triangular), x += M^-1 (V y)
            let mut yk = [0.0f64; GMRES_RESTART];
            for i in (0..k).rev() {
                let mut s = g[i];
                for j in i + 1..k {
                    s -= h[j][i] * yk[j];
                }
                yk[i] = s / h[i][i];
            }
            self.w.iter_mut().for_each(|v| *v = 0.0);
            for (j, &yj) in yk.iter().enumerate().take(k) {
                for (wi, vi) in self.w.iter_mut().zip(&self.basis[j]) {
                    *wi += yj * vi;
                }
            }
            apply_m(&self.w, &mut self.z);
            for (xi, zi) in x.iter_mut().zip(&self.z) {
                *xi += zi;
            }
        }
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn norm2(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// Cells ordered upwind-to-downwind: strongly connected components of the advective flow
/// graph `adj` (cell to the neighbours it sends net flow to) in topological order (Tarjan),
/// cells ascending inside each component.
fn upwind_order(adj: &[Vec<u32>]) -> Vec<u32> {
    let n = adj.len();
    // Iterative Tarjan.
    let mut index = vec![u32::MAX; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut sccs: Vec<Vec<u32>> = Vec::new();
    let mut next = 0u32;
    let mut call: Vec<(u32, usize)> = Vec::new();
    for root in 0..n as u32 {
        if index[root as usize] != u32::MAX {
            continue;
        }
        call.push((root, 0));
        index[root as usize] = next;
        low[root as usize] = next;
        next += 1;
        stack.push(root);
        on_stack[root as usize] = true;
        while let Some(&mut (v, ref mut k)) = call.last_mut() {
            let vu = v as usize;
            if *k < adj[vu].len() {
                let w = adj[vu][*k];
                *k += 1;
                let wu = w as usize;
                if index[wu] == u32::MAX {
                    index[wu] = next;
                    low[wu] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[wu] = true;
                    call.push((w, 0));
                } else if on_stack[wu] {
                    low[vu] = low[vu].min(index[wu]);
                }
            } else {
                call.pop();
                if let Some(&(parent, _)) = call.last() {
                    let pu = parent as usize;
                    low[pu] = low[pu].min(low[vu]);
                }
                if low[vu] == index[vu] {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        on_stack[w as usize] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    sccs.push(comp);
                }
            }
        }
    }
    // Tarjan emits components in reverse topological order.
    sccs.into_iter().rev().flatten().collect()
}
