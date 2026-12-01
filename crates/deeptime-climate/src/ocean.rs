// SPDX-License-Identifier: MPL-2.0
//! Ocean: per-basin Stommel gyres, Walin-bounded overturning, deep reservoir (spec 05 2.4 with
//! the Astra P1-8 fixes).
//!
//! **Gyres.** The depth-integrated Stommel balance `R_s lap(chi) + J(chi, f) = curl(tau)/rho_0`
//! (`U = k x grad chi`, `chi` in m^3/s) is solved for `chi` on primal *vertices*, so the edge
//! transports are Engine 2 oriented fluxes `Q = psi[v1] - psi[v0]` with `psi = -chi` (kernel
//! convention) and every cell's outward transport telescopes to zero. A vertex is an unknown
//! only when every cell around it is wet; every coastal vertex has `chi = 0`, so every coast is
//! impermeable and disconnected basins are automatically closed. The planetary vorticity term
//! is written in flux form `J(chi, f) = -div(chi k x grad f)`: on the dual cell of a vertex the
//! "velocity" `k x grad f` has dual-edge fluxes `f(c0) - f(c1)` (telescoping), and the centred
//! face value makes the discrete operator exactly skew-symmetric. The boundary-layer drag is
//! mesh-resolved, `R_s = 1.5 beta_45 dx` (spec 05 2.4.1, documented resolution artefact), which
//! gives the western intensification (Gulf Stream, Kuroshio). The operator is nonsymmetric and
//! is solved by a deterministic Jacobi-preconditioned BiCGStab (the SPD `LinearSolver` is used
//! only for symmetric problems; no automatic switching).
//!
//! **Overturning.** Sinking `Phi_i = eta_s max(0, Q_loss) A_wet / (rho c dT)`, bounded by
//! `w_max A_wet` (Walin 1982), is compensated by upwelling *inside the same connected wet
//! basin* (never across a dry divide; a global-only balance leaves each basin's Neumann
//! problem incompatible). The surface limb is the per-basin Neumann potential flow (the
//! kernel `solve_basin_neumann` problem, one gauge per basin), solved by `BasinNeumann` with
//! its operator and multigrid hierarchy built once per shoreline, and heat moves upwind with
//! the deep reservoir receiving exactly what sinks and paying exactly what upwells.

use crate::multigrid::{DofMap, Hierarchy, Pcg};
use crate::{CP_SEAWATER, PlanetClimate, RHO_SEAWATER, check_field};
use deeptime_kernel::mesh::{CubedSphere, cross3, dot3, lat_lon, norm3, scale3, sub3};
use deeptime_kernel::solver::{
    CsrMatrix, NO_BASIN, SpdMatrix, WetBasins, cell_net_outflow, connected_wet_basins,
    edge_metric_weights,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::collections::VecDeque;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Deep-ocean enthalpy reservoir (J) with fixed heat capacity (J/K).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DeepOcean {
    pub enthalpy_j: f64,
    pub heat_capacity_j_k: f64,
}

impl DeepOcean {
    pub fn new(temperature_k: f64, heat_capacity_j_k: f64) -> DeepTimeResult<Self> {
        if !(heat_capacity_j_k.is_finite() && heat_capacity_j_k > 0.0 && temperature_k > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "deep ocean needs positive capacity and temperature (C={heat_capacity_j_k}, \
                 T={temperature_k})"
            )));
        }
        Ok(Self {
            enthalpy_j: temperature_k * heat_capacity_j_k,
            heat_capacity_j_k,
        })
    }

    #[inline]
    pub fn temperature_k(&self) -> f64 {
        self.enthalpy_j / self.heat_capacity_j_k
    }
}

/// Wet mask and connected basins of the accepted water state.
#[derive(Clone, Debug, PartialEq)]
pub struct OceanBasins {
    /// Ocean-dynamics wet mask (sea fraction >= `wet_threshold`).
    pub wet: Vec<bool>,
    pub basins: WetBasins,
}

impl OceanBasins {
    /// Labels connected basins of cells whose sea fraction is at least `wet_threshold`.
    pub fn from_sea_fraction(
        mesh: &CubedSphere,
        sea_frac: &[f64],
        wet_threshold: f64,
    ) -> DeepTimeResult<Self> {
        check_field("sea_frac", sea_frac, mesh.cell_count())?;
        if !(wet_threshold > 0.0 && wet_threshold <= 1.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "wet threshold must lie in (0, 1], got {wet_threshold}"
            )));
        }
        let wet: Vec<bool> = sea_frac.iter().map(|&s| s >= wet_threshold).collect();
        let basins = connected_wet_basins(mesh, &wet)?;
        Ok(Self { wet, basins })
    }

    pub fn count(&self) -> usize {
        self.basins.count()
    }
}

/// Large and Pond (1981) neutral drag coefficient.
#[inline]
pub fn drag_coefficient(speed_m_s: f64) -> f64 {
    if speed_m_s < 11.0 {
        1.2e-3
    } else {
        (0.49 + 0.065 * speed_m_s.min(25.0)) * 1e-3
    }
}

/// Surface wind stress (Pa) as 3D tangent vectors, `tau = rho_a C_D sqrt(|u|^2 + u_g^2) u`.
pub fn wind_stress(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    winds_en: &[[f64; 2]],
    air_temperature_k: f64,
    gustiness_m_s: f64,
) -> DeepTimeResult<Vec<[f64; 3]>> {
    if winds_en.len() != mesh.cell_count() {
        return Err(DeepTimeError::invalid_config(format!(
            "wind_stress: {} winds for {} cells",
            winds_en.len(),
            mesh.cell_count()
        )));
    }
    let rho = planet.surface_pressure_pa / (crate::R_DRY * air_temperature_k);
    Ok((0..mesh.cell_count())
        .map(|c| {
            let [u, v] = winds_en[c];
            let speed = (u * u + v * v).sqrt();
            let k = rho * drag_coefficient(speed) * (speed * speed + gustiness_m_s.powi(2)).sqrt();
            mesh.tangent_to_3d(c, [k * u, k * v])
        })
        .collect())
}

/// Gyre solver parameters.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GyreParams {
    /// Reference density `rho_0` (kg m^-3).
    pub rho_0: f64,
    /// Boundary-layer drag factor: `R_s = factor * beta(45 deg) * dx` (spec: 1.5).
    pub drag_factor: f64,
    pub rel_tol: f64,
    pub max_iters: usize,
}

impl GyreParams {
    pub fn earthlike() -> Self {
        Self {
            rho_0: RHO_SEAWATER,
            drag_factor: 1.5,
            rel_tol: 1e-10,
            max_iters: 5_000,
        }
    }
}

/// Barotropic gyre circulation.
#[derive(Clone, Debug, PartialEq)]
pub struct GyreField {
    /// Kernel-convention vertex streamfunction `psi = -chi` (m^3/s).
    pub psi_vertex_m3_s: Vec<f64>,
    /// Oriented edge volume transports (m^3/s), zero through every coast.
    pub edge_flux_m3_s: Vec<f64>,
    /// Number of interior (unknown) vertices.
    pub interior_vertices: usize,
    pub iterations: usize,
    pub rel_residual: f64,
}

/// Solves the per-basin Stommel gyres for wind stress `tau` (3D tangent vectors, Pa).
pub fn stommel_gyres(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    ocean: &OceanBasins,
    tau: &[[f64; 3]],
    params: &GyreParams,
) -> DeepTimeResult<GyreField> {
    let nv = mesh.vertices.len();
    if tau.len() != mesh.cell_count() || ocean.wet.len() != mesh.cell_count() {
        return Err(DeepTimeError::invalid_config(
            "stommel_gyres: tau/wet length does not match the mesh",
        ));
    }
    let r = mesh.radius_m();
    // Interior vertices: every surrounding cell is wet.
    let mut dof = vec![u32::MAX; nv];
    let mut verts = Vec::new();
    for (v, d) in mesh.dual.iter().enumerate() {
        if d.cells().iter().all(|&c| ocean.wet[c as usize]) {
            dof[v] = verts.len() as u32;
            verts.push(v);
        }
    }
    let n = verts.len();
    if n == 0 {
        return Ok(GyreField {
            psi_vertex_m3_s: vec![0.0; nv],
            edge_flux_m3_s: vec![0.0; mesh.edges.len()],
            interior_vertices: 0,
            iterations: 0,
            rel_residual: 0.0,
        });
    }
    let dx = (4.0 * std::f64::consts::PI * r * r / mesh.cell_count() as f64).sqrt();
    let beta45 = 2.0 * planet.omega_rad_s * std::f64::consts::FRAC_PI_4.cos() / r;
    let drag = params.drag_factor * beta45 * dx;
    let fcell: Vec<f64> = mesh.pos.iter().map(|p| planet.coriolis(*p)).collect();
    // Operator rows (negated Stommel balance so the diagonal is positive). Off-diagonal entries
    // keep edge order within each row, so `apply` sums in the same order as a row-list build.
    let mut diag = vec![0.0; n];
    let mut row_len = vec![0usize; n];
    for e in &mesh.edges {
        let (d0, d1) = (dof[e.verts[0] as usize], dof[e.verts[1] as usize]);
        if d0 != u32::MAX && d1 != u32::MAX {
            row_len[d0 as usize] += 1;
            row_len[d1 as usize] += 1;
        }
    }
    let mut row_ptr = Vec::with_capacity(n + 1);
    row_ptr.push(0usize);
    for len in &row_len {
        row_ptr.push(row_ptr[row_ptr.len() - 1] + len);
    }
    let mut next = row_ptr[..n].to_vec();
    let mut col_idx = vec![0u32; row_ptr[n]];
    let mut vals = vec![0.0; row_ptr[n]];
    for e in &mesh.edges {
        let (v0, v1) = (e.verts[0] as usize, e.verts[1] as usize);
        let w = drag * e.center_dist_m / e.length_m;
        // Outward flux of k x grad f from v1's dual cell (into v0's).
        let q = fcell[e.cells[0] as usize] - fcell[e.cells[1] as usize];
        let (d0, d1) = (dof[v0], dof[v1]);
        if d0 != u32::MAX {
            diag[d0 as usize] += w;
        }
        if d1 != u32::MAX {
            diag[d1 as usize] += w;
        }
        if d0 != u32::MAX && d1 != u32::MAX {
            // -[R_s (chi_w - chi_v)] - J_v with J_v1 = -q chi_v0 / 2, J_v0 = +q chi_v1 / 2.
            for (row, col, v) in [(d1, d0, -w + 0.5 * q), (d0, d1, -w - 0.5 * q)] {
                let k = next[row as usize];
                col_idx[k] = col;
                vals[k] = v;
                next[row as usize] += 1;
            }
        }
    }
    // Right-hand side: -int curl(tau) / rho_0 over the dual cell (Stokes circulation).
    let mut rhs = vec![0.0; n];
    for (k, &v) in verts.iter().enumerate() {
        let cells = mesh.dual[v].cells();
        let m = cells.len();
        let mut circ = 0.0;
        for a in 0..m {
            let (ca, cb) = (cells[a] as usize, cells[(a + 1) % m] as usize);
            let mid = scale3(
                [
                    tau[ca][0] + tau[cb][0],
                    tau[ca][1] + tau[cb][1],
                    tau[ca][2] + tau[cb][2],
                ],
                0.5,
            );
            let dl = scale3(sub3(mesh.pos[cb], mesh.pos[ca]), r);
            circ += mid[0] * dl[0] + mid[1] * dl[1] + mid[2] * dl[2];
        }
        rhs[k] = -circ / params.rho_0;
    }
    let op = SparseOp {
        diag,
        row_ptr,
        col_idx,
        vals,
    };
    let (chi, iterations, rel_residual) = bicgstab(
        &op,
        &rhs,
        params.rel_tol,
        params.max_iters,
        "climate.ocean.gyre",
    )?;
    let mut psi_vertex_m3_s = vec![0.0; nv];
    for (k, &v) in verts.iter().enumerate() {
        psi_vertex_m3_s[v] = -chi[k];
    }
    let edge_flux_m3_s =
        deeptime_kernel::solver::edge_fluxes_from_streamfunction(mesh, &psi_vertex_m3_s)?;
    Ok(GyreField {
        psi_vertex_m3_s,
        edge_flux_m3_s,
        interior_vertices: n,
        iterations,
        rel_residual,
    })
}

/// Nonsymmetric sparse operator: a diagonal plus flat CSR off-diagonal entries
/// (`row_ptr`, `col_idx`, `vals`), kept contiguous for cache locality in [`bicgstab`].
pub(crate) struct SparseOp {
    pub diag: Vec<f64>,
    pub row_ptr: Vec<usize>,
    pub col_idx: Vec<u32>,
    pub vals: Vec<f64>,
}

impl SparseOp {
    fn apply(&self, x: &[f64], y: &mut [f64]) {
        for i in 0..self.diag.len() {
            let mut s = self.diag[i] * x[i];
            let (a, b) = (self.row_ptr[i], self.row_ptr[i + 1]);
            for (&j, &v) in self.col_idx[a..b].iter().zip(&self.vals[a..b]) {
                s += v * x[j as usize];
            }
            y[i] = s;
        }
    }
}

fn dotv(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Deterministic Jacobi-preconditioned BiCGStab. Breakdown or exhausting `max_iters` is an
/// explicit `NumericalDivergence` error.
pub(crate) fn bicgstab(
    a: &SparseOp,
    b: &[f64],
    rel_tol: f64,
    max_iters: usize,
    stage: &str,
) -> DeepTimeResult<(Vec<f64>, usize, f64)> {
    let n = b.len();
    let bnorm = dotv(b, b).sqrt();
    if bnorm == 0.0 {
        return Ok((vec![0.0; n], 0, 0.0));
    }
    if let Some(i) = a.diag.iter().position(|d| !(*d > 0.0 && d.is_finite())) {
        return Err(DeepTimeError::numerical_divergence(
            stage,
            0,
            format!("BiCGStab: non-positive diagonal {} at row {i}", a.diag[i]),
        ));
    }
    let minv: Vec<f64> = a.diag.iter().map(|d| 1.0 / d).collect();
    let mut x = vec![0.0; n];
    let mut r = b.to_vec();
    let r0 = r.clone();
    let (mut rho, mut alpha, mut omega) = (1.0, 1.0, 1.0);
    let mut v = vec![0.0; n];
    let mut p = vec![0.0; n];
    let mut y = vec![0.0; n];
    let mut s = vec![0.0; n];
    let mut z = vec![0.0; n];
    let mut t = vec![0.0; n];
    for it in 1..=max_iters {
        let rho_new = dotv(&r0, &r);
        if rho_new == 0.0 || !rho_new.is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                0,
                format!("BiCGStab breakdown (rho = {rho_new}) at iteration {it}"),
            ));
        }
        let beta = (rho_new / rho) * (alpha / omega);
        for i in 0..n {
            p[i] = r[i] + beta * (p[i] - omega * v[i]);
            y[i] = minv[i] * p[i];
        }
        a.apply(&y, &mut v);
        let r0v = dotv(&r0, &v);
        if r0v == 0.0 || !r0v.is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                0,
                format!("BiCGStab breakdown (r0.v = {r0v}) at iteration {it}"),
            ));
        }
        alpha = rho_new / r0v;
        for i in 0..n {
            s[i] = r[i] - alpha * v[i];
            z[i] = minv[i] * s[i];
        }
        a.apply(&z, &mut t);
        let tt = dotv(&t, &t);
        omega = if tt > 0.0 { dotv(&t, &s) / tt } else { 0.0 };
        for i in 0..n {
            x[i] += alpha * y[i] + omega * z[i];
            r[i] = s[i] - omega * t[i];
        }
        rho = rho_new;
        let rn = dotv(&r, &r).sqrt() / bnorm;
        if !rn.is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                0,
                "BiCGStab residual became non-finite",
            ));
        }
        if rn <= rel_tol {
            // True residual check.
            let mut ax = vec![0.0; n];
            a.apply(&x, &mut ax);
            let tr = ax
                .iter()
                .zip(b)
                .map(|(p, q)| (q - p) * (q - p))
                .sum::<f64>()
                .sqrt()
                / bnorm;
            if tr <= 10.0 * rel_tol {
                return Ok((x, it, tr));
            }
        }
        if omega == 0.0 {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                0,
                format!("BiCGStab stagnation (omega = 0) at iteration {it}"),
            ));
        }
    }
    Err(DeepTimeError::numerical_divergence(
        stage,
        0,
        format!("BiCGStab did not reach rel_tol {rel_tol:e} in {max_iters} iterations"),
    ))
}

/// Walin overturning parameters (spec 05 2.4.5).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WalinParams {
    /// Sinking efficiency `eta_s`.
    pub efficiency: f64,
    /// Maximum sinking velocity (m/s).
    pub w_max_m_s: f64,
    /// Minimum surface-deep temperature contrast (K).
    pub min_delta_t_k: f64,
    /// Latitude below which compensating upwelling has full weight (rad).
    pub upwelling_lat_rad: f64,
    /// E-folding width of the upwelling weight poleward of `upwelling_lat_rad` (rad).
    pub upwelling_taper_rad: f64,
}

impl WalinParams {
    pub fn earthlike() -> Self {
        Self {
            // needs-calibration: spec 05 leaves eta_s free; 0.5 gave ~300 Sv on an N = 8
            // aquaplanet, 0.03 brings it toward the 17 Sv Earth target.
            efficiency: 0.03,
            w_max_m_s: 8e-6,
            min_delta_t_k: 2.0,
            upwelling_lat_rad: 50_f64.to_radians(),
            upwelling_taper_rad: 10_f64.to_radians(),
        }
    }
}

/// Overturning field of one month.
#[derive(Clone, Debug, PartialEq)]
pub struct OverturningField {
    /// Sinking volume flux per cell (m^3/s, >= 0).
    pub sink_m3_s: Vec<f64>,
    /// Compensating upwelling per cell (m^3/s, >= 0), closed inside each basin.
    pub upwell_m3_s: Vec<f64>,
    /// Oriented surface-limb edge transports (m^3/s).
    pub edge_flux_m3_s: Vec<f64>,
    /// Overturning strength per basin (m^3/s).
    pub basin_overturning_m3_s: Vec<f64>,
}

impl OverturningField {
    pub fn zero(mesh: &CubedSphere, basins: usize) -> Self {
        Self {
            sink_m3_s: vec![0.0; mesh.cell_count()],
            upwell_m3_s: vec![0.0; mesh.cell_count()],
            edge_flux_m3_s: vec![0.0; mesh.edges.len()],
            basin_overturning_m3_s: vec![0.0; basins],
        }
    }
}

/// Inputs of the Walin overturning diagnosis.
pub struct WalinInputs<'a> {
    pub sea_frac: &'a [f64],
    /// Ocean heat loss to the air (W m^-2 of sea tile; positive = cooling).
    pub heat_loss_w_m2: &'a [f64],
    /// Sea-ice cover `a_i` in `[0, 1]`.
    pub ice_cover: &'a [f64],
    pub t_slab_k: &'a [f64],
    pub t_deep_k: f64,
}

/// Diagnoses sinking, closes it per connected basin and solves the per-basin surface limb.
pub fn walin_overturning(
    mesh: &CubedSphere,
    ocean: &OceanBasins,
    inputs: &WalinInputs<'_>,
    params: &WalinParams,
) -> DeepTimeResult<OverturningField> {
    let neumann = BasinNeumann::new(mesh, ocean)?;
    walin_overturning_with(
        mesh,
        ocean,
        inputs,
        params,
        &neumann,
        &mut NeumannWarmStart::default(),
    )
}

/// [`walin_overturning`] with a prebuilt surface-limb solver for `ocean` and a warm start that
/// carries the previous potential between calls (the EBM keeps both for a whole year).
pub(crate) fn walin_overturning_with(
    mesh: &CubedSphere,
    ocean: &OceanBasins,
    inputs: &WalinInputs<'_>,
    params: &WalinParams,
    neumann: &BasinNeumann,
    warm: &mut NeumannWarmStart,
) -> DeepTimeResult<OverturningField> {
    let n = mesh.cell_count();
    check_field("heat_loss_w_m2", inputs.heat_loss_w_m2, n)?;
    check_field("ice_cover", inputs.ice_cover, n)?;
    check_field("t_slab_k", inputs.t_slab_k, n)?;
    let mut out = OverturningField::zero(mesh, ocean.count());
    for c in 0..n {
        if !ocean.wet[c] {
            continue;
        }
        let a_wet = mesh.area_m2[c] * inputs.sea_frac[c];
        let loss = inputs.heat_loss_w_m2[c].max(0.0) * (1.0 - inputs.ice_cover[c]);
        let dt = (inputs.t_slab_k[c] - inputs.t_deep_k).max(params.min_delta_t_k);
        let phi = params.efficiency * loss * a_wet / (RHO_SEAWATER * CP_SEAWATER * dt);
        out.sink_m3_s[c] = phi.min(params.w_max_m_s * a_wet);
    }
    let mut source = vec![0.0; n];
    for (b, members) in ocean.basins.cells.iter().enumerate() {
        let psi: f64 = members.iter().map(|&c| out.sink_m3_s[c as usize]).sum();
        out.basin_overturning_m3_s[b] = psi;
        if psi == 0.0 {
            continue;
        }
        let weight = |c: usize| -> f64 {
            let lat = lat_lon(mesh.pos[c]).0.abs();
            let taper = if lat <= params.upwelling_lat_rad {
                1.0
            } else {
                (-((lat - params.upwelling_lat_rad) / params.upwelling_taper_rad).powi(2)).exp()
            };
            mesh.area_m2[c] * inputs.sea_frac[c] * taper
        };
        let wsum: f64 = members.iter().map(|&c| weight(c as usize)).sum();
        for &c in members {
            let c = c as usize;
            out.upwell_m3_s[c] = psi * weight(c) / wsum;
            source[c] = out.upwell_m3_s[c] - out.sink_m3_s[c];
        }
        // The basin's upwelling returns exactly its sinking: the last member takes the rounding
        // residual of the others (summed in the order the Neumann compatibility check sums
        // them), so a basin whose cells nearly balance one by one does not fail the check on
        // round-off of the much larger gross fluxes.
        if let Some((&last, rest)) = members.split_last() {
            let partial: f64 = rest.iter().map(|&c| source[c as usize]).sum();
            let last = last as usize;
            source[last] = -partial;
            out.upwell_m3_s[last] = source[last] + out.sink_m3_s[last];
        }
    }
    if source.iter().all(|&s| s == 0.0) {
        return Ok(out);
    }
    out.edge_flux_m3_s = neumann.solve(mesh, ocean, &source, warm)?;
    Ok(out)
}

/// Relative tolerance of the surface-limb potential solve.
const NEUMANN_REL_TOL: f64 = 1e-12;
/// Iteration budget of the surface-limb potential solve (exceeding it is an explicit error).
const NEUMANN_MAX_ITERS: usize = 20_000;

/// Per-basin Neumann solver `sum_out w (phi_c - phi_o) = source_c` of the overturning surface
/// limb for one wet mask (unit conductance on wet-wet edges, the first member of each basin as
/// its gauge). It solves the same problem with the same checks as the kernel
/// `solve_basin_neumann`, but the operator and its multigrid hierarchy are built once per
/// shoreline instead of on every monthly call, and each solve may start from the previous
/// potential.
#[derive(Clone, Debug)]
pub(crate) struct BasinNeumann {
    cell_of_dof: Vec<u32>,
    edge_w: Vec<f64>,
    /// Operator and hierarchy; `None` when no basin has more than its gauge cell.
    system: Option<(CsrMatrix, Hierarchy)>,
}

/// Warm start of [`BasinNeumann::solve`]: the last potential per dof and the PCG work space.
#[derive(Clone, Debug, Default)]
pub(crate) struct NeumannWarmStart {
    phi: Vec<f64>,
    pcg: Option<Pcg>,
}

impl BasinNeumann {
    pub(crate) fn new(mesh: &CubedSphere, ocean: &OceanBasins) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        if ocean.wet.len() != n || ocean.basins.basin_of.len() != n {
            return Err(DeepTimeError::invalid_config(
                "basin Neumann: wet mask does not match the mesh",
            ));
        }
        let conductance: Vec<f64> = ocean
            .wet
            .iter()
            .map(|&w| if w { 1.0 } else { 0.0 })
            .collect();
        let edge_w = edge_metric_weights(mesh, &conductance)?;
        let basins = &ocean.basins;
        let mut dof_of = vec![u32::MAX; n];
        let mut cell_of_dof = Vec::new();
        for members in &basins.cells {
            for &c in &members[1..] {
                dof_of[c as usize] = cell_of_dof.len() as u32;
                cell_of_dof.push(c);
            }
        }
        let ndof = cell_of_dof.len();
        if ndof == 0 {
            return Ok(Self {
                cell_of_dof,
                edge_w,
                system: None,
            });
        }
        let mut rows: Vec<Vec<u32>> = vec![Vec::new(); ndof];
        for (d, &c) in cell_of_dof.iter().enumerate() {
            rows[d].push(d as u32);
            for &e in &mesh.cell_edges[c as usize] {
                for &o in &mesh.edges[e as usize].cells {
                    let od = dof_of[o as usize];
                    if o != c && od != u32::MAX {
                        rows[d].push(od);
                    }
                }
            }
        }
        let mut a = CsrMatrix::from_pattern(ndof, ndof, rows);
        for (e, edge) in mesh.edges.iter().enumerate() {
            let (ca, cb) = (edge.cells[0] as usize, edge.cells[1] as usize);
            if basins.basin_of[ca] == NO_BASIN || basins.basin_of[cb] == NO_BASIN {
                continue;
            }
            let (da, db) = (dof_of[ca], dof_of[cb]);
            if da != u32::MAX {
                a.add(da as usize, da, edge_w[e])?;
            }
            if db != u32::MAX {
                a.add(db as usize, db, edge_w[e])?;
            }
            if da != u32::MAX && db != u32::MAX {
                a.add(da as usize, db, -edge_w[e])?;
                a.add(db as usize, da, -edge_w[e])?;
            }
        }
        // Validated once per shoreline (finite, exactly symmetric, non-negative diagonal).
        let a = SpdMatrix::new(a, None)?.csr().clone();
        let map = DofMap {
            face_res: mesh.face_res(),
            comps: 1,
            cell: cell_of_dof.clone(),
            comp: vec![0; ndof],
        };
        let mg = Hierarchy::build(&a, None, &map, "climate.ocean.overturning")?;
        Ok(Self {
            cell_of_dof,
            edge_w,
            system: Some((a, mg)),
        })
    }

    /// Solves for the oriented surface-limb edge fluxes of `source` (m^3/s per cell). Every
    /// basin must satisfy `|sum source| <= 1e-12 sum |source|` and every dry cell must have zero
    /// source (explicit `ConservationViolation` otherwise); the flux divergence must reproduce
    /// the source to `1e-6` of its largest magnitude.
    pub(crate) fn solve(
        &self,
        mesh: &CubedSphere,
        ocean: &OceanBasins,
        source_m3_s: &[f64],
        warm: &mut NeumannWarmStart,
    ) -> DeepTimeResult<Vec<f64>> {
        const STAGE: &str = "climate.ocean.overturning";
        let n = mesh.cell_count();
        check_field("source_m3_s", source_m3_s, n)?;
        let basins = &ocean.basins;
        for (c, &b) in basins.basin_of.iter().enumerate() {
            if b == NO_BASIN && source_m3_s[c] != 0.0 {
                return Err(DeepTimeError::conservation_violation(
                    STAGE,
                    0,
                    format!("non-zero source {} at dry cell {c}", source_m3_s[c]),
                ));
            }
        }
        for (b, members) in basins.cells.iter().enumerate() {
            let total: f64 = members.iter().map(|&c| source_m3_s[c as usize]).sum();
            let scale: f64 = members.iter().map(|&c| source_m3_s[c as usize].abs()).sum();
            if total.abs() > 1e-12 * scale {
                return Err(DeepTimeError::conservation_violation(
                    STAGE,
                    0,
                    format!(
                        "basin {b} ({} cells) has incompatible net source {total:e} m^3/s \
                         (|sources| = {scale:e}); a Neumann problem needs zero net source per \
                         basin",
                        members.len()
                    ),
                ));
            }
        }
        let mut potential = vec![0.0; n];
        if let Some((a, mg)) = &self.system {
            let ndof = self.cell_of_dof.len();
            let rhs: Vec<f64> = self
                .cell_of_dof
                .iter()
                .map(|&c| source_m3_s[c as usize])
                .collect();
            if warm.phi.len() != ndof {
                warm.phi = vec![0.0; ndof];
            }
            let pcg = match &mut warm.pcg {
                Some(p) => p,
                None => warm.pcg.insert(Pcg::new(mg)),
            };
            pcg.solve(
                a,
                mg,
                &rhs,
                &mut warm.phi,
                NEUMANN_REL_TOL,
                NEUMANN_MAX_ITERS,
                STAGE,
            )?;
            for (d, &c) in self.cell_of_dof.iter().enumerate() {
                potential[c as usize] = warm.phi[d];
            }
        }
        let mut edge_flux = vec![0.0; mesh.edges.len()];
        for (e, edge) in mesh.edges.iter().enumerate() {
            let (ca, cb) = (edge.cells[0] as usize, edge.cells[1] as usize);
            if basins.basin_of[ca] != NO_BASIN && basins.basin_of[cb] != NO_BASIN {
                edge_flux[e] = self.edge_w[e] * (potential[ca] - potential[cb]);
            }
        }
        let net = cell_net_outflow(mesh, &edge_flux)?;
        let smax = source_m3_s.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let max_rel_residual = if smax > 0.0 {
            net.iter()
                .zip(source_m3_s)
                .map(|(a, b)| (a - b).abs() / smax)
                .fold(0.0, f64::max)
        } else {
            0.0
        };
        if max_rel_residual > 1e-6 {
            return Err(DeepTimeError::conservation_violation(
                STAGE,
                0,
                format!("Neumann flux residual {max_rel_residual:e} exceeds 1e-6"),
            ));
        }
        Ok(edge_flux)
    }
}

/// Number of explicit sub-steps that keeps `courant <= 0.9` (stability bound of the upwind
/// sweep, deterministic from the fluxes; not a solver switch).
pub(crate) fn substeps_for(courant: f64) -> usize {
    ((courant / 0.9).ceil() as usize).max(1)
}

/// Upwind overturning heat transport of the slab over `dt_s`, with exact deep-reservoir
/// exchange: sinking cells send `rho c Phi T_m`, upwelling cells receive `rho c w T_deep`.
#[allow(clippy::too_many_arguments)]
pub fn apply_overturning_heat(
    mesh: &CubedSphere,
    field: &OverturningField,
    sea_frac: &[f64],
    mixed_layer_m: f64,
    t_slab_k: &mut [f64],
    deep: &mut DeepOcean,
    dt_s: f64,
) -> DeepTimeResult<usize> {
    let n = mesh.cell_count();
    let rc = RHO_SEAWATER * CP_SEAWATER;
    let mut out_rate = field.sink_m3_s.clone();
    for (e, edge) in mesh.edges.iter().enumerate() {
        let q = field.edge_flux_m3_s[e];
        if q > 0.0 {
            out_rate[edge.cells[0] as usize] += q;
        } else {
            out_rate[edge.cells[1] as usize] -= q;
        }
    }
    let mut courant = 0.0f64;
    for c in 0..n {
        if out_rate[c] > 0.0 {
            let vol = mesh.area_m2[c] * sea_frac[c] * mixed_layer_m;
            if vol <= 0.0 {
                return Err(DeepTimeError::conservation_violation(
                    "climate.ocean.overturning",
                    0,
                    format!("overturning flux through cell {c} with no sea volume"),
                ));
            }
            courant = courant.max(dt_s * out_rate[c] / vol);
        }
    }
    let k = substeps_for(courant);
    let h = dt_s / k as f64;
    let mut heat: Vec<f64> = (0..n)
        .map(|c| rc * mesh.area_m2[c] * sea_frac[c] * mixed_layer_m * t_slab_k[c])
        .collect();
    for _ in 0..k {
        let td = deep.temperature_k();
        let mut delta = vec![0.0; n];
        let mut deep_delta = 0.0;
        for (e, edge) in mesh.edges.iter().enumerate() {
            let q = field.edge_flux_m3_s[e];
            if q == 0.0 {
                continue;
            }
            let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
            let up = if q > 0.0 { t_slab_k[a] } else { t_slab_k[b] };
            let f = h * rc * q * up;
            delta[a] -= f;
            delta[b] += f;
        }
        for c in 0..n {
            let sink = h * rc * field.sink_m3_s[c] * t_slab_k[c];
            let up = h * rc * field.upwell_m3_s[c] * td;
            delta[c] += up - sink;
            deep_delta += sink - up;
        }
        for c in 0..n {
            if delta[c] != 0.0 {
                heat[c] += delta[c];
                t_slab_k[c] = heat[c] / (rc * mesh.area_m2[c] * sea_frac[c] * mixed_layer_m);
            }
        }
        deep.enthalpy_j += deep_delta;
    }
    Ok(k)
}

/// Upwind gyre heat transport of slab enthalpy `amount_j` (J per cell) over `dt_s` with the
/// Engine 2 sweep; `areal_flux_m2_s` is the thermally active volume transport divided by the
/// mixed-layer depth. Returns the number of stability sub-steps used.
pub fn advect_slab_heat(
    mesh: &CubedSphere,
    amount_j: &mut [f64],
    areal_flux_m2_s: &[f64],
    dt_s: f64,
) -> DeepTimeResult<usize> {
    let sweep = UpwindSweep::new(mesh, areal_flux_m2_s, dt_s)?;
    sweep.apply(
        amount_j,
        &mesh.area_m2,
        &mut SweepScratch::new(mesh.cell_count()),
    )?;
    Ok(sweep.substeps)
}

/// Plan of the conservative upwind sweep of a fixed edge-flux field (m^2/s) over a fixed
/// interval: the edges that carry flux (in mesh edge order) and the CFL sub-step count, built
/// once so that repeated intervals (every EBM sub-step) only run the sweep itself. Each sweep
/// moves `h q rho_upwind` per edge with `rho = amount / area`, exactly the kernel
/// `advect_diffuse_step` update without diffusion (same order of additions per cell).
#[derive(Clone, Debug)]
pub(crate) struct UpwindSweep {
    /// `(from cell, to cell, flux)` of every edge with nonzero flux.
    edges: Vec<(u32, u32, f64)>,
    pub substeps: usize,
    h: f64,
}

/// Work vectors of [`UpwindSweep::apply`].
#[derive(Clone, Debug)]
pub(crate) struct SweepScratch {
    density: Vec<f64>,
    delta: Vec<f64>,
}

impl SweepScratch {
    pub(crate) fn new(n: usize) -> Self {
        Self {
            density: vec![0.0; n],
            delta: vec![0.0; n],
        }
    }
}

impl UpwindSweep {
    pub(crate) fn new(mesh: &CubedSphere, flux_m2_s: &[f64], dt_s: f64) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        if flux_m2_s.len() != mesh.edges.len() {
            return Err(DeepTimeError::invalid_config(format!(
                "upwind sweep: {} fluxes for {} edges",
                flux_m2_s.len(),
                mesh.edges.len()
            )));
        }
        if !(dt_s.is_finite() && dt_s >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "transport dt must be finite >= 0, got {dt_s}"
            )));
        }
        if let Some(i) = flux_m2_s.iter().position(|v| !v.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "non-finite edge flux at edge {i}"
            )));
        }
        let mut out_rate = vec![0.0f64; n];
        let mut edges = Vec::new();
        for (e, edge) in mesh.edges.iter().enumerate() {
            let q = flux_m2_s[e];
            if q > 0.0 {
                out_rate[edge.cells[0] as usize] += q;
            } else {
                out_rate[edge.cells[1] as usize] -= q;
            }
            if q != 0.0 {
                edges.push((edge.cells[0], edge.cells[1], q));
            }
        }
        let courant = (0..n)
            .map(|c| dt_s * out_rate[c] / mesh.area_m2[c])
            .fold(0.0f64, f64::max);
        let substeps = if courant == 0.0 {
            0
        } else {
            substeps_for(courant)
        };
        Ok(Self {
            edges,
            substeps,
            h: if substeps > 0 {
                dt_s / substeps as f64
            } else {
                0.0
            },
        })
    }

    /// Runs the planned sub-steps on `amount` (per cell); a non-finite result is an explicit
    /// `NumericalDivergence`.
    pub(crate) fn apply(
        &self,
        amount: &mut [f64],
        area_m2: &[f64],
        ws: &mut SweepScratch,
    ) -> DeepTimeResult<()> {
        for _ in 0..self.substeps {
            for (d, (m, a)) in ws.density.iter_mut().zip(amount.iter().zip(area_m2)) {
                *d = m / a;
            }
            ws.delta.iter_mut().for_each(|d| *d = 0.0);
            for &(a, b, q) in &self.edges {
                let (a, b) = (a as usize, b as usize);
                let upwind = if q > 0.0 {
                    ws.density[a]
                } else {
                    ws.density[b]
                };
                let f = self.h * (q * upwind);
                ws.delta[a] -= f;
                ws.delta[b] += f;
            }
            for (m, d) in amount.iter_mut().zip(&ws.delta) {
                *m += d;
            }
        }
        if self.substeps > 0 && !amount.iter().sum::<f64>().is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                "transport.sweep",
                0,
                "tracer amount became non-finite",
            ));
        }
        Ok(())
    }
}

/// Net volume transport (m^3/s) from the cells flagged `from` to all other cells.
pub fn transport_between(mesh: &CubedSphere, edge_flux: &[f64], from: &[bool]) -> f64 {
    let mut s = 0.0;
    for (e, edge) in mesh.edges.iter().enumerate() {
        let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
        if from[a] && !from[b] {
            s += edge_flux[e];
        } else if from[b] && !from[a] {
            s -= edge_flux[e];
        }
    }
    s
}

/// Basin id per cell (`NO_BASIN` for dry cells), re-exported for callers.
pub fn basin_of(ocean: &OceanBasins, cell: usize) -> Option<u32> {
    let b = ocean.basins.basin_of[cell];
    (b != NO_BASIN).then_some(b)
}

// ---------------------------------------------------------------- Ekman coastal upwelling

/// Parameters for wind-driven coastal Ekman upwelling (spec 05 2.4.3).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EkmanUpwellingParams {
    /// Reference seawater density `rho_0` (kg m^-3).
    pub rho_0: f64,
    /// Equatorial Coriolis guard latitude (rad, default 5 deg): for `|lat| >= guard` uses exact
    /// `1 / f`, and tapers smoothly through zero at the equator.
    pub min_coriolis_lat_rad: f64,
    /// Subsurface upwelling source depth `z_u` (m, spec 05 2.4.3 default 100 m).
    pub upwelling_depth_m: f64,
    /// Thermocline e-folding depth `z_th` (m, spec 05 2.4.3 default 500 m).
    pub thermocline_depth_m: f64,
}

impl EkmanUpwellingParams {
    pub fn earthlike() -> Self {
        Self {
            rho_0: RHO_SEAWATER,
            min_coriolis_lat_rad: 5.0_f64.to_radians(),
            upwelling_depth_m: 100.0,
            thermocline_depth_m: 500.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        for (name, v) in [
            ("rho_0", self.rho_0),
            ("min_coriolis_lat_rad", self.min_coriolis_lat_rad),
            ("upwelling_depth_m", self.upwelling_depth_m),
            ("thermocline_depth_m", self.thermocline_depth_m),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "EkmanUpwellingParams.{name} must be finite and > 0, got {v}"
                )));
            }
        }
        if self.min_coriolis_lat_rad >= FRAC_PI_2 {
            return Err(DeepTimeError::invalid_config(
                "EkmanUpwellingParams.min_coriolis_lat_rad must be < pi/2",
            ));
        }
        Ok(())
    }
}

/// Coastal Ekman upwelling diagnostic per cell (spec 05 2.4.3 & 3.6).
#[derive(Clone, Debug, PartialEq)]
pub struct EkmanUpwellingField {
    /// Signed coastal vertical Ekman velocity `w_ekman` (m/s): positive for offshore-Ekman
    /// upwelling (e.g. equatorward winds on eastern ocean boundaries), negative for downwelling,
    /// zero for open-ocean and land cells.
    pub w_ekman_m_s: Vec<f64>,
    /// Positive coastal upwelling volume flux `W_up = max(0, sum M_E l_c)` (m^3/s).
    pub upwelling_flux_m3_s: Vec<f64>,
    /// Length-weighted offshore Ekman transport per unit coastline `M_E` (m^2/s).
    pub upwelling_index_m2_s: Vec<f64>,
    /// True for wet cells sharing at least one edge with a dry cell.
    pub is_coastal: Vec<bool>,
    /// True for coastal wet cells whose coast lies to the east (ocean lies west of land:
    /// eastern boundary upwelling regions like Peru, California, Canary, Benguela).
    pub is_eastern_boundary: Vec<bool>,
}

/// Diagnoses coastal wind-driven Ekman upwelling along every wet/dry coastline edge.
///
/// For a coastal edge of length `l_c` between dry cell `d` and wet cell `w`, the offshore unit
/// tangent vector `n_off` points from `d` into `w`, and the alongshore unit tangent vector is
/// `t_coast = k_hat x n_off`. Because Ekman transport is `M_E = (tau x k_hat) / (rho_0 f)`, its
/// offshore component is identically `M_E . n_off = (tau . t_coast) / (rho_0 f)`, giving positive
/// upwelling for equatorward winds along eastern ocean boundaries in both hemispheres (and for
/// poleward winds along western boundaries).
pub fn coastal_ekman_upwelling(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    ocean: &OceanBasins,
    tau: &[[f64; 3]],
    params: &EkmanUpwellingParams,
) -> DeepTimeResult<EkmanUpwellingField> {
    planet.validate()?;
    params.validate()?;
    let n = mesh.cell_count();
    if tau.len() != n || ocean.wet.len() != n {
        return Err(DeepTimeError::invalid_config(
            "coastal_ekman_upwelling: tau/wet length does not match the mesh",
        ));
    }
    if let Some(i) = tau.iter().position(|v| v.iter().any(|x| !x.is_finite())) {
        return Err(DeepTimeError::invalid_config(format!(
            "coastal_ekman_upwelling: non-finite wind stress at cell {i}"
        )));
    }
    let f_min = 2.0 * planet.omega_rad_s * params.min_coriolis_lat_rad.sin();
    let mut q_sum = vec![0.0; n];
    let mut coast_len = vec![0.0; n];
    let mut east_offshore = vec![0.0; n];
    let mut is_coastal = vec![false; n];

    for edge in &mesh.edges {
        let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
        if ocean.wet[a] == ocean.wet[b] {
            continue;
        }
        let (w, d) = if ocean.wet[a] { (a, b) } else { (b, a) };
        let diff = sub3(mesh.pos[w], mesh.pos[d]);
        let rad = dot3(diff, mesh.pos[w]);
        let off = sub3(diff, scale3(mesh.pos[w], rad));
        let off_n = norm3(off);
        if off_n <= 0.0 {
            continue;
        }
        let n_offshore = scale3(off, 1.0 / off_n);
        let t_coast = cross3(mesh.pos[w], n_offshore);
        let f = planet.coriolis(mesh.pos[w]);
        let inv_f = if f.abs() >= f_min {
            1.0 / f
        } else {
            f / (f_min * f_min)
        };
        let m_offshore = dot3(tau[w], t_coast) * inv_f / params.rho_0;
        q_sum[w] += m_offshore * edge.length_m;
        coast_len[w] += edge.length_m;
        east_offshore[w] += dot3(n_offshore, mesh.east[w]) * edge.length_m;
        is_coastal[w] = true;
    }

    let mut w_ekman_m_s = vec![0.0; n];
    let mut upwelling_flux_m3_s = vec![0.0; n];
    let mut upwelling_index_m2_s = vec![0.0; n];
    let mut is_eastern_boundary = vec![false; n];
    for c in 0..n {
        if is_coastal[c] && coast_len[c] > 0.0 {
            w_ekman_m_s[c] = q_sum[c] / mesh.area_m2[c];
            upwelling_flux_m3_s[c] = q_sum[c].max(0.0);
            upwelling_index_m2_s[c] = q_sum[c] / coast_len[c];
            is_eastern_boundary[c] = east_offshore[c] < 0.0;
        }
    }
    Ok(EkmanUpwellingField {
        w_ekman_m_s,
        upwelling_flux_m3_s,
        upwelling_index_m2_s,
        is_coastal,
        is_eastern_boundary,
    })
}

/// Slab heat sink `U_up = -rho_w c_w (W_up / A_i) (T_m - T_sub)` (W m^-2, <= 0) due to coastal
/// Ekman upwelling of cool thermocline water `T_sub = T_deep + (T_m - T_deep) exp(-z_u / z_th)`
/// (spec 05 2.4.3).
pub fn ekman_upwelling_cooling_w_m2(
    mesh: &CubedSphere,
    field: &EkmanUpwellingField,
    t_slab_k: &[f64],
    t_deep_k: f64,
    params: &EkmanUpwellingParams,
) -> DeepTimeResult<Vec<f64>> {
    params.validate()?;
    let n = mesh.cell_count();
    check_field("t_slab_k", t_slab_k, n)?;
    if !t_deep_k.is_finite() || field.upwelling_flux_m3_s.len() != n {
        return Err(DeepTimeError::invalid_config(
            "ekman_upwelling_cooling_w_m2: invalid t_deep_k or mismatched field length",
        ));
    }
    let att = (-params.upwelling_depth_m / params.thermocline_depth_m).exp();
    let rc = params.rho_0 * CP_SEAWATER;
    Ok((0..n)
        .map(|c| {
            let w_up = field.upwelling_flux_m3_s[c];
            if w_up <= 0.0 {
                return 0.0;
            }
            let t_sub = t_deep_k + (t_slab_k[c] - t_deep_k) * att;
            let dt = (t_slab_k[c] - t_sub).max(0.0);
            -rc * (w_up / mesh.area_m2[c]) * dt
        })
        .collect())
}

// ---------------------------------------------------------------- Circumpolar ACC & Island Rule

/// Parameters for circumpolar channel (ACC) and Godfrey's Island Rule diagnostics (spec 05 2.4.1).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CircumpolarParams {
    /// Reference seawater density `rho_0` (kg m^-3).
    pub rho_0: f64,
    /// Effective bottom/topographic form-drag inverse timescale `r_acc` (s^-1).
    /// Calibrated so Earth Southern Ocean westerlies across an open Drake Passage produce
    /// ~100 to 150 Sv (spec 05 2.4.1).
    pub form_drag_s_inv: f64,
    /// Latitude above which polar cells are excluded from zonal passage loops (rad).
    pub polar_exclusion_lat_rad: f64,
}

impl CircumpolarParams {
    pub fn earthlike() -> Self {
        Self {
            rho_0: RHO_SEAWATER,
            form_drag_s_inv: 8.0e-7,
            polar_exclusion_lat_rad: 82.0_f64.to_radians(),
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.rho_0.is_finite()
            && self.rho_0 > 0.0
            && self.form_drag_s_inv.is_finite()
            && self.form_drag_s_inv > 0.0
            && self.polar_exclusion_lat_rad.is_finite()
            && self.polar_exclusion_lat_rad > 0.0
            && self.polar_exclusion_lat_rad < FRAC_PI_2)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "invalid CircumpolarParams {self:?}"
            )));
        }
        Ok(())
    }
}

/// One detected unobstructed zonal circumpolar ocean passage (e.g. open Drake Passage / ACC).
#[derive(Clone, Debug, PartialEq)]
pub struct CircumpolarPassage {
    pub lat_min_rad: f64,
    pub lat_max_rad: f64,
    pub mean_lat_rad: f64,
    /// Meridional channel width `R * (lat_max - lat_min)` (m).
    pub channel_width_m: f64,
    /// Area-weighted mean eastward wind stress in the passage (Pa).
    pub mean_zonal_wind_stress_pa: f64,
    /// Signed zonal volume transport (m^3/s; positive eastward, e.g. ACC).
    pub transport_m3_s: f64,
    /// Wet cells belonging to the unobstructed passage band.
    pub cells: Vec<u32>,
}

/// All unobstructed circumpolar ocean passages and their combined transport.
#[derive(Clone, Debug, PartialEq)]
pub struct CircumpolarTransport {
    pub passages: Vec<CircumpolarPassage>,
    pub total_transport_m3_s: f64,
}

/// Godfrey's (1989) Island Rule circulation diagnostic for one connected dry landmass.
#[derive(Clone, Debug, PartialEq)]
pub struct IslandCirculation {
    pub island_id: u32,
    pub cell_count: usize,
    pub area_m2: f64,
    pub lat_min_rad: f64,
    pub lat_max_rad: f64,
    /// True if the landmass touches a polar cap (`|lat| >= polar_exclusion_lat_rad`).
    pub is_polar_cap: bool,
    /// True if an unobstructed circumpolar ocean passage separates this landmass from other
    /// continents, or if it is an isolated island bounded by open ocean.
    pub is_isolated: bool,
    /// Godfrey streamfunction constant `Psi_island` (m^3/s).
    pub psi_m3_s: f64,
}

/// Builds a wet-cell face adjacency list from `mesh.edges`.
fn wet_adjacency(mesh: &CubedSphere, wet: &[bool]) -> Vec<Vec<usize>> {
    let n = mesh.cell_count();
    let mut adj = vec![Vec::new(); n];
    for e in &mesh.edges {
        let (a, b) = (e.cells[0] as usize, e.cells[1] as usize);
        if wet[a] && wet[b] {
            adj[a].push(b);
            adj[b].push(a);
        }
    }
    adj
}

/// Returns true iff the masked cell subgraph contains a face-connected cycle with nonzero
/// longitude winding (`|sum dlon| = 2 pi`) encircling the rotation axis.
fn has_zonal_wrapping_loop(adj: &[Vec<usize>], lon: &[f64], mask: &[bool]) -> bool {
    let n = mask.len();
    let mut visited = vec![false; n];
    let mut unwrapped = vec![0.0f64; n];
    let mut queue = VecDeque::new();
    for start in 0..n {
        if !mask[start] || visited[start] {
            continue;
        }
        visited[start] = true;
        unwrapped[start] = lon[start];
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            for &v in &adj[u] {
                if !mask[v] {
                    continue;
                }
                let dlon = (lon[v] - lon[u] + PI).rem_euclid(TAU) - PI;
                let next_u = unwrapped[u] + dlon;
                if !visited[v] {
                    visited[v] = true;
                    unwrapped[v] = next_u;
                    queue.push_back(v);
                } else if (unwrapped[v] - next_u).abs() > PI {
                    return true;
                }
            }
        }
    }
    false
}

/// Detects all unobstructed circumpolar zonal ocean passages and computes their wind-driven
/// barotropic channel transport (`Psi_ACC = (<tau_east> / (rho_0 r_acc)) * L_y`).
///
/// Uses an unwrapped-longitude fundamental-group BFS across latitude strips, so it is
/// mesh-agnostic on the cubed sphere and detects open vs closed gateways (such as Drake Passage)
/// directly from `ocean.wet`.
pub fn circumpolar_channel_transport(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    ocean: &OceanBasins,
    tau: &[[f64; 3]],
    params: &CircumpolarParams,
) -> DeepTimeResult<CircumpolarTransport> {
    planet.validate()?;
    params.validate()?;
    let n = mesh.cell_count();
    if tau.len() != n || ocean.wet.len() != n {
        return Err(DeepTimeError::invalid_config(
            "circumpolar_channel_transport: tau/wet length does not match the mesh",
        ));
    }
    if let Some(i) = tau.iter().position(|v| v.iter().any(|x| !x.is_finite())) {
        return Err(DeepTimeError::invalid_config(format!(
            "circumpolar_channel_transport: non-finite wind stress at cell {i}"
        )));
    }
    let adj = wet_adjacency(mesh, &ocean.wet);
    let mut lat = Vec::with_capacity(n);
    let mut lon = Vec::with_capacity(n);
    for p in &mesh.pos {
        let (la, lo) = lat_lon(*p);
        lat.push(la);
        lon.push(lo);
    }
    let r = mesh.radius_m();
    let dx_ang = (4.0 * PI / n as f64).sqrt();
    let strip_w = (1.35 * dx_ang).max(6.0_f64.to_radians());
    let step = 0.5 * strip_w;
    let lim = params.polar_exclusion_lat_rad;
    let n_strips = (((2.0 * lim - strip_w) / step).floor() as usize).max(1) + 1;

    let mut open_strips: Vec<(f64, f64)> = Vec::new();
    let mut mask = vec![false; n];
    for s in 0..n_strips {
        let lo = (-lim + s as f64 * step).min(lim - strip_w);
        let hi = lo + strip_w;
        for c in 0..n {
            mask[c] = ocean.wet[c] && lat[c] >= lo && lat[c] <= hi;
        }
        if has_zonal_wrapping_loop(&adj, &lon, &mask) {
            if let Some(last) = open_strips.last_mut()
                && lo <= last.1 + 1e-12
            {
                last.1 = last.1.max(hi);
            } else {
                open_strips.push((lo, hi));
            }
        }
    }

    let mut passages = Vec::with_capacity(open_strips.len());
    let mut total = 0.0;
    for (lo, hi) in open_strips {
        let mut cells = Vec::new();
        let (mut w_area, mut tau_e_sum, mut lat_sum) = (0.0, 0.0, 0.0);
        let (mut c_lo, mut c_hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for c in 0..n {
            if ocean.wet[c] && lat[c] >= lo && lat[c] <= hi {
                cells.push(c as u32);
                let a = mesh.area_m2[c];
                w_area += a;
                tau_e_sum += a * dot3(tau[c], mesh.east[c]);
                lat_sum += a * lat[c];
                c_lo = c_lo.min(lat[c]);
                c_hi = c_hi.max(lat[c]);
            }
        }
        if cells.is_empty() || w_area <= 0.0 {
            continue;
        }
        let lat_min_rad = c_lo.max(lo);
        let lat_max_rad = c_hi.min(hi);
        let mean_lat_rad = lat_sum / w_area;
        let mean_tau_e = tau_e_sum / w_area;
        // Effective meridional channel width: at least one cell spacing for a single-row strait.
        let channel_width_m = r * (lat_max_rad - lat_min_rad).max(dx_ang);
        let transport_m3_s = mean_tau_e * channel_width_m / (params.rho_0 * params.form_drag_s_inv);
        total += transport_m3_s;
        passages.push(CircumpolarPassage {
            lat_min_rad,
            lat_max_rad,
            mean_lat_rad,
            channel_width_m,
            mean_zonal_wind_stress_pa: mean_tau_e,
            transport_m3_s,
            cells,
        });
    }
    Ok(CircumpolarTransport {
        passages,
        total_transport_m3_s: total,
    })
}

/// Connected components of dry (`!ocean.wet`) cells: returns `(component_of_cell, components)`.
fn dry_components(mesh: &CubedSphere, wet: &[bool]) -> (Vec<u32>, Vec<Vec<usize>>) {
    let n = mesh.cell_count();
    let mut adj = vec![Vec::new(); n];
    for e in &mesh.edges {
        let (a, b) = (e.cells[0] as usize, e.cells[1] as usize);
        if !wet[a] && !wet[b] {
            adj[a].push(b);
            adj[b].push(a);
        }
    }
    let mut comp_of = vec![NO_BASIN; n];
    let mut comps = Vec::new();
    let mut q = VecDeque::new();
    for seed in 0..n {
        if wet[seed] || comp_of[seed] != NO_BASIN {
            continue;
        }
        let id = comps.len() as u32;
        comp_of[seed] = id;
        let mut members = vec![seed];
        q.push_back(seed);
        while let Some(u) = q.pop_front() {
            for &v in &adj[u] {
                if comp_of[v] == NO_BASIN {
                    comp_of[v] = id;
                    members.push(v);
                    q.push_back(v);
                }
            }
        }
        comps.push(members);
    }
    (comp_of, comps)
}

/// Evaluates Godfrey's (1989) Island Rule streamfunction `Psi_k` for each connected dry landmass.
///
/// - For a polar cap landmass separated from other continents by an unobstructed circumpolar
///   ocean passage (e.g. Antarctica when Drake Passage is open), `Psi_k` equals the circumpolar
///   passage transport.
/// - For a non-polar isolated island spanning `[lat_S, lat_N]`, integrates the zonal wind stress
///   along the northern latitude circle `lat_N` eastward and southern latitude circle `lat_S`
///   westward around the open ocean eastward of the island, yielding
///   `Psi_I = (1 / (rho_0 (f_N - f_S))) * oint tau . dl`.
pub fn godfrey_island_rule(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    ocean: &OceanBasins,
    tau: &[[f64; 3]],
    params: &CircumpolarParams,
) -> DeepTimeResult<Vec<IslandCirculation>> {
    let circ = circumpolar_channel_transport(mesh, planet, ocean, tau, params)?;
    let n = mesh.cell_count();
    let r = mesh.radius_m();
    let dx_ang = (4.0 * PI / n as f64).sqrt();
    let lat: Vec<f64> = mesh.pos.iter().map(|p| lat_lon(*p).0).collect();
    let lon: Vec<f64> = mesh.pos.iter().map(|p| lat_lon(*p).1).collect();
    let (_, comps) = dry_components(mesh, &ocean.wet);

    // Helper: zonal integral of tau_east * R * cos(lat) dlon over wet cells in a thin latitude
    // strip around `target_lat`, eastward from `start_lon` until hitting a dry barrier (or full
    // 2*pi if unobstructed).
    let zonal_tau_integral = |target_lat: f64, start_lon: f64| -> f64 {
        let half_w = 0.75 * dx_ang;
        let n_bins = (4 * mesh.face_res() as usize).max(16);
        let dlon = TAU / n_bins as f64;
        let mut wet_sum = vec![0.0; n_bins];
        let mut wet_w = vec![0.0; n_bins];
        let mut dry_hit = vec![false; n_bins];
        for c in 0..n {
            if (lat[c] - target_lat).abs() <= half_w {
                let rel = (lon[c] - start_lon).rem_euclid(TAU);
                let b = ((rel / dlon) as usize).min(n_bins - 1);
                if ocean.wet[c] {
                    wet_sum[b] += mesh.area_m2[c] * dot3(tau[c], mesh.east[c]);
                    wet_w[b] += mesh.area_m2[c];
                } else {
                    dry_hit[b] = true;
                }
            }
        }
        // Start just east of the island's western coast (skip bin 0 if it touches the island).
        let mut integral = 0.0;
        let mut started_wet = false;
        let ds = r * target_lat.cos().abs() * dlon;
        for b in 0..n_bins {
            if dry_hit[b] {
                if started_wet {
                    break;
                }
                continue;
            }
            if wet_w[b] > 0.0 {
                started_wet = true;
                integral += (wet_sum[b] / wet_w[b]) * ds;
            }
        }
        integral
    };

    let mut out = Vec::with_capacity(comps.len());
    for (idx, members) in comps.iter().enumerate() {
        let mut area = 0.0;
        let (mut la_min, mut la_max) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut lon_w = f64::INFINITY;
        for &c in members {
            area += mesh.area_m2[c];
            la_min = la_min.min(lat[c]);
            la_max = la_max.max(lat[c]);
            lon_w = lon_w.min(lon[c]);
        }
        let is_polar_cap =
            la_min <= -params.polar_exclusion_lat_rad || la_max >= params.polar_exclusion_lat_rad;
        if is_polar_cap {
            // Check whether an open circumpolar passage borders this polar cap.
            let matching = circ.passages.iter().find(|p| {
                if la_min <= -params.polar_exclusion_lat_rad {
                    p.mean_lat_rad < 0.0 && p.lat_min_rad >= la_max - 2.5 * dx_ang
                } else {
                    p.mean_lat_rad > 0.0 && p.lat_max_rad <= la_min + 2.5 * dx_ang
                }
            });
            let (is_isolated, psi_m3_s) = match matching {
                Some(p) => (true, p.transport_m3_s),
                None => (false, 0.0),
            };
            out.push(IslandCirculation {
                island_id: idx as u32,
                cell_count: members.len(),
                area_m2: area,
                lat_min_rad: la_min,
                lat_max_rad: la_max,
                is_polar_cap: true,
                is_isolated,
                psi_m3_s,
            });
        } else {
            let f_n = 2.0 * planet.omega_rad_s * la_max.sin();
            let f_s = 2.0 * planet.omega_rad_s * la_min.sin();
            let df = f_n - f_s;
            let (is_isolated, psi_m3_s) = if df.abs() > 1e-6 {
                let int_n = zonal_tau_integral(la_max, lon_w);
                let int_s = zonal_tau_integral(la_min, lon_w);
                // Godfrey contour: eastward along lat_N, westward along lat_S.
                let contour = int_n - int_s;
                (true, contour / (params.rho_0 * df))
            } else {
                (true, 0.0)
            };
            out.push(IslandCirculation {
                island_id: idx as u32,
                cell_count: members.len(),
                area_m2: area,
                lat_min_rad: la_min,
                lat_max_rad: la_max,
                is_polar_cap: false,
                is_isolated,
                psi_m3_s,
            });
        }
    }
    Ok(out)
}

/// Solves per-basin Stommel gyres and superimposes the exact non-divergent circumpolar streamfunction
/// across every detected unobstructed zonal passage (e.g. ACC through an open Drake Passage).
///
/// Every coastline remains impermeable (`Q = 0` across every wet/dry edge) and every cell's net
/// transport telescopes identically to zero.
pub fn stommel_gyres_with_acc(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    ocean: &OceanBasins,
    tau: &[[f64; 3]],
    gyre_params: &GyreParams,
    circ_params: &CircumpolarParams,
) -> DeepTimeResult<(GyreField, CircumpolarTransport)> {
    let mut gyre = stommel_gyres(mesh, planet, ocean, tau, gyre_params)?;
    let circ = circumpolar_channel_transport(mesh, planet, ocean, tau, circ_params)?;
    if circ.passages.is_empty() {
        return Ok((gyre, circ));
    }
    let (dry_of, comps) = dry_components(mesh, &ocean.wet);
    let comp_mean_lat: Vec<f64> = comps
        .iter()
        .map(|members| {
            let (mut s, mut a) = (0.0, 0.0);
            for &c in members {
                s += mesh.area_m2[c] * lat_lon(mesh.pos[c]).0;
                a += mesh.area_m2[c];
            }
            s / a.max(1.0)
        })
        .collect();

    for passage in &circ.passages {
        if passage.transport_m3_s == 0.0 {
            continue;
        }
        let span = (passage.lat_max_rad - passage.lat_min_rad).max(1e-6);
        for (v, dual) in mesh.dual.iter().enumerate() {
            // If the vertex touches any dry cell, pin it to that landmass's side of the passage
            // so every coastal edge remains strictly impermeable.
            let dry_comp = dual
                .cells()
                .iter()
                .map(|&c| dry_of[c as usize])
                .find(|&id| id != NO_BASIN);
            let add_psi = if let Some(id) = dry_comp {
                if comp_mean_lat[id as usize] >= passage.mean_lat_rad {
                    passage.transport_m3_s
                } else {
                    0.0
                }
            } else {
                let vlat = lat_lon(mesh.vertices[v]).0;
                let frac = ((vlat - passage.lat_min_rad) / span).clamp(0.0, 1.0);
                passage.transport_m3_s * frac
            };
            gyre.psi_vertex_m3_s[v] += add_psi;
        }
    }
    gyre.edge_flux_m3_s =
        deeptime_kernel::solver::edge_fluxes_from_streamfunction(mesh, &gyre.psi_vertex_m3_s)?;
    Ok((gyre, circ))
}
