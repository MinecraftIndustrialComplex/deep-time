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
//! problem incompatible). The surface limb is the per-basin Neumann potential flow of the
//! kernel (`solve_basin_neumann`, one gauge per basin), and heat moves upwind with the deep
//! reservoir receiving exactly what sinks and paying exactly what upwells.

use crate::{CP_SEAWATER, PlanetClimate, RHO_SEAWATER, check_field};
use deeptime_kernel::mesh::{CubedSphere, lat_lon, scale3, sub3};
use deeptime_kernel::solver::{
    NO_BASIN, PreconditionerKind, SolverConfig, WetBasins, advect_diffuse_step,
    connected_wet_basins, solve_basin_neumann,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};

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
    // Operator rows (negated Stommel balance so the diagonal is positive).
    let mut rows: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n];
    let mut diag = vec![0.0; n];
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
            rows[d1 as usize].push((d0, -w + 0.5 * q));
            rows[d0 as usize].push((d1, -w - 0.5 * q));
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
    let op = SparseOp { diag, rows };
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

/// Row-wise nonsymmetric sparse operator (diagonal plus off-diagonal entries).
pub(crate) struct SparseOp {
    pub diag: Vec<f64>,
    pub rows: Vec<Vec<(u32, f64)>>,
}

impl SparseOp {
    fn apply(&self, x: &[f64], y: &mut [f64]) {
        for i in 0..self.diag.len() {
            let mut s = self.diag[i] * x[i];
            for &(j, a) in &self.rows[i] {
                s += a * x[j as usize];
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
    }
    if source.iter().all(|&s| s == 0.0) {
        return Ok(out);
    }
    let conductance: Vec<f64> = ocean
        .wet
        .iter()
        .map(|&w| if w { 1.0 } else { 0.0 })
        .collect();
    let mut cfg = SolverConfig::new("climate.ocean.overturning", PreconditionerKind::Jacobi);
    cfg.rel_tol = 1e-12;
    cfg.max_iters = 20_000;
    let sol = solve_basin_neumann(mesh, &ocean.basins, &source, &conductance, &cfg)?;
    out.edge_flux_m3_s = sol.edge_flux;
    Ok(out)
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
    let n = mesh.cell_count();
    let mut out_rate = vec![0.0f64; n];
    for (e, edge) in mesh.edges.iter().enumerate() {
        let q = areal_flux_m2_s[e];
        if q > 0.0 {
            out_rate[edge.cells[0] as usize] += q;
        } else {
            out_rate[edge.cells[1] as usize] -= q;
        }
    }
    let courant = (0..n)
        .map(|c| dt_s * out_rate[c] / mesh.area_m2[c])
        .fold(0.0f64, f64::max);
    if courant == 0.0 {
        return Ok(0);
    }
    let k = substeps_for(courant);
    let zero = vec![0.0; n];
    for _ in 0..k {
        advect_diffuse_step(mesh, amount_j, areal_flux_m2_s, &zero, dt_s / k as f64)?;
    }
    Ok(k)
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
