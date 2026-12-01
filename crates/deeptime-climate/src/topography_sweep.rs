// SPDX-License-Identifier: MPL-2.0
//! Tier 2 per-step topography sweep (spec 05 2.2.5, 2.5, 2.7.1): runs every macro step against
//! the *current* relief so rain shadows, snowlines and glaciers never lag moving mountains.
//!
//! - **Lapse.** Surface temperature from the sea-level-equivalent air temperature by
//!   integrating the moist-adiabatic lapse rate `Gamma_m(T, p) <= g / c_p` through layers.
//! - **Moisture (LFPM + Smith-Barstad).** Steady monthly two-component column budget of
//!   vapour `Q_v` and cloud water `Q_c` (Hergarten and Robl 2022) with the real-space
//!   Smith-Barstad upslope condensation `S_oro = min(C_w max(0, V.grad z), Q_v / tau_min)`,
//!   `C_w = rho_S (Gamma_m / gamma_env) min(1, Q_v / Q_sat)`, relative-humidity convective rain
//!   (Bretherton et al. 2004) and cold-SST suppression. Transport uses Engine 2 oriented edge
//!   fluxes (first-order upwind of the divergent low-level wind plus two-point eddy diffusion)
//!   and is solved by Gauss-Seidel sweeps ordered upwind-to-downwind through the strongly
//!   connected components of the flow graph (closed circulations become one component). Each
//!   cell's 2x2 local system is reduced exactly to one monotone scalar equation, so `Q >= 0`
//!   by construction. Water is conserved: at convergence `sum A E = sum A P`; the residual is
//!   reported.
//! - **Evaporation / runoff.** Priestley-Taylor ocean evaporation and land PET; land
//!   evaporation is the Budyko-Fu share of local rain returned to the air (recycling 1, solved
//!   inside the same Gauss-Seidel fixed point), and runoff is `R = P - E_land <= P`. Climate only supplies fluxes (rain, snow,
//!   runoff); freshwater storage belongs to `deeptime-hydrology`.
//! - **ELA** from the Ohmura et al. (1992) summer-temperature/precipitation relation, and the
//!   Koppen-Geiger class from the twelve lapsed months.

use crate::koppen::{KoppenClass, classify, summer_months};
use crate::{
    CP_AIR, KELVIN, LATENT_VAPORIZATION, PlanetClimate, R_DRY, R_VAPOUR, check_field,
    check_fraction, saturation_specific_humidity, saturation_vapour_pressure,
    saturation_vapour_slope, tangent_gradient,
};
use deeptime_kernel::mesh::{CubedSphere, dot3, lat_lon, scale3, sub3, try_normalize3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Moist-adiabatic lapse rate (K/m), bounded above by the dry rate `g / c_p`.
pub fn moist_adiabatic_lapse_rate(t_k: f64, p_pa: f64, g: f64) -> DeepTimeResult<f64> {
    let q = saturation_specific_humidity(t_k, p_pa)?;
    let num = 1.0 + LATENT_VAPORIZATION * q / (R_DRY * t_k);
    let den = 1.0
        + LATENT_VAPORIZATION * LATENT_VAPORIZATION * q * crate::EPS_WATER
            / (CP_AIR * R_DRY * t_k * t_k);
    Ok((g / CP_AIR * num / den).min(g / CP_AIR))
}

/// Surface temperature and pressure at elevation `z_m` (>= 0) reached from sea level by
/// integrating the moist adiabat in layers of at most `layer_m`.
pub fn lapse_to_surface(
    t_sl_k: f64,
    z_m: f64,
    p_s_pa: f64,
    g: f64,
    layer_m: f64,
) -> DeepTimeResult<(f64, f64)> {
    let z = z_m.max(0.0);
    if z == 0.0 {
        return Ok((t_sl_k, p_s_pa));
    }
    let layers = ((z / layer_m).ceil() as usize).max(1);
    let dz = z / layers as f64;
    let (mut t, mut p) = (t_sl_k, p_s_pa);
    for _ in 0..layers {
        let gamma = moist_adiabatic_lapse_rate(t, p, g)?;
        let t_mid = t - 0.5 * gamma * dz;
        p *= (-g * dz / (R_DRY * t_mid)).exp();
        t -= gamma * dz;
    }
    Ok((t, p))
}

/// Sweep parameters (Earth defaults from spec 05 2.5 and V1 calibration).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SweepParams {
    pub lapse_layer_m: f64,
    /// Environmental lapse rate `gamma_env` (K/m).
    pub env_lapse_k_m: f64,
    pub tau_condense_s: f64,
    pub tau_fallout_s: f64,
    /// LFPM re-evaporation ratio `alpha` (Q_v / Q_c balance).
    pub reevaporation: f64,
    pub eddy_diffusivity_m2_s: f64,
    pub q_sat_factor: f64,
    pub conv_a: f64,
    pub conv_tau_s: f64,
    pub conv_rh_ref: f64,
    pub tau_min_s: f64,
    pub subgrid_coeff: f64,
    pub priestley_taylor: f64,
    pub lw_net_288_w_m2: f64,
    pub lw_net_slope_w_m2_k: f64,
    pub transmissivity: f64,
    pub budyko_omega: f64,
    /// Rain/snow partition midpoint and width (K).
    pub snow_mid_k: f64,
    pub snow_width_k: f64,
    /// Cold-SST suppression scale (K).
    pub sst_suppression_k: f64,
    pub rel_tol: f64,
    pub max_sweeps: usize,
    /// Orbital year (s) for monthly totals.
    pub year_s: f64,
}

impl SweepParams {
    pub fn earthlike() -> Self {
        Self {
            lapse_layer_m: 500.0,
            env_lapse_k_m: 6.5e-3,
            tau_condense_s: 2500.0,
            tau_fallout_s: 2500.0,
            reevaporation: 18.05,
            eddy_diffusivity_m2_s: 1.5e6,
            q_sat_factor: 0.7,
            conv_a: 11.4,
            conv_tau_s: 6.6 * 86_400.0,
            conv_rh_ref: 0.7,
            tau_min_s: 1800.0,
            subgrid_coeff: 0.1,
            priestley_taylor: 1.26,
            lw_net_288_w_m2: 55.0,
            lw_net_slope_w_m2_k: 1.0,
            transmissivity: 0.6,
            budyko_omega: 2.6,
            snow_mid_k: KELVIN + 1.0,
            snow_width_k: 1.5,
            sst_suppression_k: 3.3,
            rel_tol: 1e-10,
            max_sweeps: 5_000,
            year_s: crate::SECONDS_PER_YEAR,
        }
    }
}

/// Inputs of one sweep (current relief plus the epoch's monthly climatology).
pub struct SweepInputs<'a> {
    /// Surface elevation incl. ice (m; negative is sea floor).
    pub elevation_m: &'a [f64],
    pub land_frac: &'a [f64],
    /// Sub-grid relief standard deviation (m).
    pub subgrid_relief_m: &'a [f64],
    /// Sea-level-equivalent cell-mean air temperature (12 x cells, K).
    pub monthly_t_air_k: &'a [Vec<f64>],
    pub monthly_sst_k: &'a [Vec<f64>],
    pub monthly_insolation_w_m2: &'a [Vec<f64>],
    /// Low-level divergent wind `(east, north)` (12 x cells, m/s).
    pub monthly_wind_m_s: &'a [Vec<[f64; 2]>],
    /// Surface broadband albedo per cell (land cover / ocean).
    pub surface_albedo: &'a [f64],
}

/// Fluxes handed to `deeptime-hydrology` (climate owns no freshwater storage).
#[derive(Clone, Debug, PartialEq)]
pub struct HydrologyForcing {
    /// Monthly rainfall and snowfall (kg m^-2 s^-1, 12 x cells).
    pub monthly_rain_kg_m2_s: Vec<Vec<f64>>,
    pub monthly_snow_kg_m2_s: Vec<Vec<f64>>,
    /// Monthly potential evapotranspiration (kg m^-2 s^-1).
    pub monthly_pet_kg_m2_s: Vec<Vec<f64>>,
    /// Annual Budyko-Fu surface runoff of the land part (m/yr).
    pub annual_runoff_m_yr: Vec<f64>,
}

/// Result of one topography sweep.
#[derive(Clone, Debug, PartialEq)]
pub struct TopographySweep {
    pub monthly_t_surf_k: Vec<Vec<f64>>,
    pub monthly_precip_kg_m2_s: Vec<Vec<f64>>,
    pub monthly_orographic_kg_m2_s: Vec<Vec<f64>>,
    pub monthly_evaporation_kg_m2_s: Vec<Vec<f64>>,
    pub annual_precip_mm: Vec<f64>,
    pub annual_pet_mm: Vec<f64>,
    pub annual_runoff_mm: Vec<f64>,
    /// `P / PET` (infinite where PET is 0).
    pub aridity: Vec<f64>,
    /// Equilibrium line altitude (m; negative means glaciers reach sea level).
    pub ela_m: Vec<f64>,
    pub glaciated: Vec<bool>,
    pub koppen: Vec<KoppenClass>,
    /// Annual-mean snow-cover fraction of the land surface.
    pub snow_cover: Vec<f64>,
    pub hydrology: HydrologyForcing,
    /// Largest monthly `|sum A E - sum A P| / sum A E`.
    pub water_budget_rel_residual: f64,
    pub sweeps_per_month: [usize; 12],
}

/// Runs the per-step topography sweep.
pub fn run_topography_sweep(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    inputs: &SweepInputs<'_>,
    params: &SweepParams,
) -> DeepTimeResult<TopographySweep> {
    let n = mesh.cell_count();
    planet.validate()?;
    check_field("elevation_m", inputs.elevation_m, n)?;
    check_fraction("land_frac", inputs.land_frac, n)?;
    check_field("subgrid_relief_m", inputs.subgrid_relief_m, n)?;
    check_fraction("surface_albedo", inputs.surface_albedo, n)?;
    for (name, m) in [
        ("monthly_t_air_k", inputs.monthly_t_air_k),
        ("monthly_sst_k", inputs.monthly_sst_k),
        ("monthly_insolation_w_m2", inputs.monthly_insolation_w_m2),
    ] {
        if m.len() != 12 {
            return Err(DeepTimeError::invalid_config(format!(
                "{name}: {} months, expected 12",
                m.len()
            )));
        }
        for v in m {
            check_field(name, v, n)?;
        }
    }
    if inputs.monthly_wind_m_s.len() != 12 || inputs.monthly_wind_m_s.iter().any(|w| w.len() != n) {
        return Err(DeepTimeError::invalid_config(
            "monthly_wind_m_s must be 12 x cells",
        ));
    }
    let g = planet.gravity_m_s2;
    let month_s = params.year_s / 12.0;
    let zpos: Vec<f64> = inputs.elevation_m.iter().map(|z| z.max(0.0)).collect();
    let zgrad = tangent_gradient(mesh, &zpos);
    let lat: Vec<f64> = mesh.pos.iter().map(|p| lat_lon(*p).0).collect();
    let edge_normal: Vec<[f64; 3]> = mesh
        .edges
        .iter()
        .map(|e| {
            let (a, b) = (mesh.pos[e.cells[0] as usize], mesh.pos[e.cells[1] as usize]);
            let mid = try_normalize3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]).unwrap_or(a);
            let d = sub3(b, a);
            let t = sub3(d, scale3(mid, dot3(d, mid)));
            try_normalize3(t).unwrap_or(d)
        })
        .collect();
    let wdiff: Vec<f64> = mesh
        .edges
        .iter()
        .map(|e| params.eddy_diffusivity_m2_s * e.length_m / e.center_dist_m)
        .collect();
    let mut out = TopographySweep {
        monthly_t_surf_k: Vec::with_capacity(12),
        monthly_precip_kg_m2_s: Vec::with_capacity(12),
        monthly_orographic_kg_m2_s: Vec::with_capacity(12),
        monthly_evaporation_kg_m2_s: Vec::with_capacity(12),
        annual_precip_mm: vec![0.0; n],
        annual_pet_mm: vec![0.0; n],
        annual_runoff_mm: vec![0.0; n],
        aridity: vec![0.0; n],
        ela_m: vec![0.0; n],
        glaciated: vec![false; n],
        koppen: vec![KoppenClass::Ocean; n],
        snow_cover: vec![0.0; n],
        hydrology: HydrologyForcing {
            monthly_rain_kg_m2_s: Vec::with_capacity(12),
            monthly_snow_kg_m2_s: Vec::with_capacity(12),
            monthly_pet_kg_m2_s: Vec::with_capacity(12),
            annual_runoff_m_yr: vec![0.0; n],
        },
        water_budget_rel_residual: 0.0,
        sweeps_per_month: [0; 12],
    };
    let mut q_v = vec![0.0; n];
    let mut q_c = vec![0.0; n];
    // Precipitation rate of the current iterate (drives land recycling), warm-started.
    let mut p_rate = vec![0.0; n];
    let mut land_evap_mm = vec![0.0; n];
    let omega = params.budyko_omega;
    for m in 0..12 {
        let t_air = &inputs.monthly_t_air_k[m];
        let sst = &inputs.monthly_sst_k[m];
        let wind = &inputs.monthly_wind_m_s[m];
        // Surface state per cell.
        let mut t_surf = vec![0.0; n];
        let mut cell = Vec::with_capacity(n);
        let sea_w: Vec<f64> = inputs.land_frac.iter().map(|f| 1.0 - f).collect();
        let sst_zonal = crate::circulation::zonal_mean_per_cell(mesh, sst, Some(&sea_w));
        let mut evap = vec![0.0; n];
        let mut pet = vec![0.0; n];
        for c in 0..n {
            let (ts, ps) = lapse_to_surface(
                t_air[c],
                zpos[c],
                planet.surface_pressure_pa,
                g,
                params.lapse_layer_m,
            )?;
            t_surf[c] = ts;
            let f = inputs.land_frac[c];
            let q_in = inputs.monthly_insolation_w_m2[m][c];
            let gamma_psy = CP_AIR * ps / (crate::EPS_WATER * LATENT_VAPORIZATION);
            let pt = |t: f64| -> f64 {
                let rn = (1.0 - inputs.surface_albedo[c]) * q_in * params.transmissivity
                    - (params.lw_net_288_w_m2 - params.lw_net_slope_w_m2_k * (t - 288.0));
                let d = saturation_vapour_slope(t);
                (params.priestley_taylor * d / (d + gamma_psy) * rn / LATENT_VAPORIZATION).max(0.0)
            };
            evap[c] = (1.0 - f) * pt(sst[c]);
            pet[c] = pt(ts);
            let qsat = ps / g * saturation_specific_humidity(ts, ps)? * params.q_sat_factor;
            let rho_s = saturation_vapour_pressure(ts) / (R_VAPOUR * ts);
            let gam_m = moist_adiabatic_lapse_rate(ts, ps, g)?;
            let v3 = mesh.tangent_to_3d(c, wind[c]);
            let speed = (wind[c][0].powi(2) + wind[c][1].powi(2)).sqrt();
            let upslope = wind[c][0] * zgrad[c][0]
                + wind[c][1] * zgrad[c][1]
                + params.subgrid_coeff * inputs.subgrid_relief_m[c] / mesh.cell_spacing_m(c)
                    * speed;
            let eta_sea = (-(sst_zonal[c] - sst[c]).max(0.0) / params.sst_suppression_k).exp();
            cell.push(CellMoist {
                qsat,
                c_oro: rho_s * gam_m / params.env_lapse_k_m * upslope.max(0.0),
                eta: f + (1.0 - f) * eta_sea,
                v3,
            });
        }
        // Edge fluxes of the divergent wind (m^2/s, positive cells[0] -> cells[1]).
        let flux: Vec<f64> = mesh
            .edges
            .iter()
            .enumerate()
            .map(|(e, edge)| {
                let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
                let vm = scale3(
                    [
                        cell[a].v3[0] + cell[b].v3[0],
                        cell[a].v3[1] + cell[b].v3[1],
                        cell[a].v3[2] + cell[b].v3[2],
                    ],
                    0.5,
                );
                edge.length_m * dot3(vm, edge_normal[e])
            })
            .collect();
        let order = upwind_order(mesh, &flux);
        let mut out_coef = vec![0.0; n];
        for (e, edge) in mesh.edges.iter().enumerate() {
            let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
            if flux[e] > 0.0 {
                out_coef[a] += flux[e];
            } else {
                out_coef[b] -= flux[e];
            }
            out_coef[a] += wdiff[e];
            out_coef[b] += wdiff[e];
        }
        let lp = LocalParams::new(params);
        let mut sweeps = 0;
        loop {
            sweeps += 1;
            if sweeps > params.max_sweeps {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.sweep.moisture",
                    0,
                    format!(
                        "moisture Gauss-Seidel did not converge in {} sweeps (month {m})",
                        params.max_sweeps
                    ),
                ));
            }
            let mut max_change = 0.0f64;
            let mut max_q = 0.0f64;
            for &c in &order {
                let c = c as usize;
                let (mut in_v, mut in_c) = (0.0, 0.0);
                for &e in &mesh.cell_edges[c] {
                    let e = e as usize;
                    let edge = mesh.edges[e];
                    let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
                    let (o, inflow) = if a == c {
                        (b, (-flux[e]).max(0.0))
                    } else {
                        (a, flux[e].max(0.0))
                    };
                    let w = inflow + wdiff[e];
                    in_v += w * q_v[o];
                    in_c += w * q_c[o];
                }
                let area = mesh.area_m2[c];
                // Land evaporation returns Budyko-limited recycling of local rain to the air.
                let land_e = inputs.land_frac[c] * budyko_fu(p_rate[c], pet[c], omega);
                let (x, y) = lp.solve(
                    &cell[c],
                    out_coef[c] / area,
                    in_v / area + evap[c] + land_e,
                    in_c / area,
                    q_v[c],
                )?;
                max_change = max_change.max((x - q_v[c]).abs()).max((y - q_c[c]).abs());
                max_q = max_q.max(x).max(y);
                q_v[c] = x;
                q_c[c] = y;
                p_rate[c] = y / params.tau_fallout_s + lp.p_conv(&cell[c], x);
            }
            if max_change <= params.rel_tol * max_q.max(f64::MIN_POSITIVE) {
                break;
            }
        }
        out.sweeps_per_month[m] = sweeps;
        let mut precip = vec![0.0; n];
        let mut oro = vec![0.0; n];
        let (mut e_tot, mut p_tot) = (0.0, 0.0);
        for c in 0..n {
            oro[c] = lp.s_oro(&cell[c], q_v[c]);
            precip[c] = q_c[c] / params.tau_fallout_s + lp.p_conv(&cell[c], q_v[c]);
            let land_e = inputs.land_frac[c] * budyko_fu(precip[c], pet[c], omega);
            land_evap_mm[c] += land_e * month_s;
            evap[c] += land_e;
            e_tot += mesh.area_m2[c] * evap[c];
            p_tot += mesh.area_m2[c] * precip[c];
        }
        if e_tot > 0.0 {
            out.water_budget_rel_residual = out
                .water_budget_rel_residual
                .max((e_tot - p_tot).abs() / e_tot);
        }
        let mut rain = vec![0.0; n];
        let mut snow = vec![0.0; n];
        for c in 0..n {
            let fs = 0.5 * (1.0 - ((t_surf[c] - params.snow_mid_k) / params.snow_width_k).tanh());
            snow[c] = fs * precip[c];
            rain[c] = precip[c] - snow[c];
            out.annual_precip_mm[c] += precip[c] * month_s;
            out.annual_pet_mm[c] += pet[c] * month_s;
            let cover = 0.5 * (1.0 - ((t_surf[c] - (KELVIN - 1.0)) / 2.5).tanh());
            out.snow_cover[c] += cover / 12.0;
        }
        out.monthly_t_surf_k.push(t_surf);
        out.monthly_precip_kg_m2_s.push(precip);
        out.monthly_orographic_kg_m2_s.push(oro);
        out.monthly_evaporation_kg_m2_s.push(evap);
        out.hydrology.monthly_rain_kg_m2_s.push(rain);
        out.hydrology.monthly_snow_kg_m2_s.push(snow);
        out.hydrology.monthly_pet_kg_m2_s.push(pet);
    }
    // Annual diagnostics: runoff, aridity, ELA, glaciers, Koppen.
    for c in 0..n {
        let p = out.annual_precip_mm[c];
        let e0 = out.annual_pet_mm[c];
        out.aridity[c] = if e0 > 0.0 { p / e0 } else { f64::INFINITY };
        // Runoff of the land part: rain minus the recycled (Budyko-limited) evaporation.
        let f = inputs.land_frac[c];
        let runoff = if f > 0.0 {
            (p - land_evap_mm[c] / f).max(0.0)
        } else {
            0.0
        };
        out.annual_runoff_mm[c] = runoff;
        out.hydrology.annual_runoff_m_yr[c] = f * runoff * 1e-3;
        let mut months: Vec<f64> = (0..12).map(|m| inputs.monthly_t_air_k[m][c]).collect();
        months.sort_by(|a, b| b.total_cmp(a));
        let t_summer_c = (months[0] + months[1] + months[2]) / 3.0 - KELVIN;
        let t_ela = (-296.0 + (296.0f64.powi(2) - 36.0 * (645.0 - p)).sqrt()) / 18.0;
        out.ela_m[c] = (t_summer_c - t_ela) / params.env_lapse_k_m;
        out.glaciated[c] = inputs.land_frac[c] >= 0.5 && inputs.elevation_m[c] > out.ela_m[c];
        if inputs.land_frac[c] >= 0.5 {
            let t: [f64; 12] = std::array::from_fn(|m| out.monthly_t_surf_k[m][c] - KELVIN);
            let pm: [f64; 12] = std::array::from_fn(|m| out.monthly_precip_kg_m2_s[m][c] * month_s);
            out.koppen[c] = classify(&t, &pm, &summer_months(lat[c]));
        }
    }
    Ok(out)
}

/// Budyko-Fu actual evaporation (mm) for precipitation `p` and PET `e0` (mm), `<= min(p, e0)`.
pub fn budyko_fu(p: f64, e0: f64, omega: f64) -> f64 {
    if p <= 0.0 || e0 <= 0.0 {
        return 0.0;
    }
    let phi = e0 / p;
    p * (1.0 + phi - (1.0 + phi.powf(omega)).powf(1.0 / omega))
}

struct CellMoist {
    qsat: f64,
    /// `rho_S (Gamma_m / gamma_env) max(0, V . grad z)` (kg m^-2 s^-1 at saturation).
    c_oro: f64,
    eta: f64,
    v3: [f64; 3],
}

struct LocalParams {
    tc: f64,
    tf: f64,
    alpha: f64,
    tau_min: f64,
    conv_a: f64,
    conv_tau: f64,
    rh_ref: f64,
}

impl LocalParams {
    fn new(p: &SweepParams) -> Self {
        Self {
            tc: p.tau_condense_s,
            tf: p.tau_fallout_s,
            alpha: p.reevaporation,
            tau_min: p.tau_min_s,
            conv_a: p.conv_a,
            conv_tau: p.conv_tau_s,
            rh_ref: p.conv_rh_ref,
        }
    }

    /// Orographic condensation and its slope in `x = Q_v`.
    fn s_oro_d(&self, c: &CellMoist, x: f64) -> (f64, f64) {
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

    fn s_oro(&self, c: &CellMoist, x: f64) -> f64 {
        self.s_oro_d(c, x).0
    }

    fn p_conv_d(&self, c: &CellMoist, x: f64) -> (f64, f64) {
        let ex = (self.conv_a * (x / c.qsat - self.rh_ref)).exp();
        let p = c.eta * x / self.conv_tau * ex;
        (
            p,
            c.eta / self.conv_tau * ex * (1.0 + self.conv_a * x / c.qsat),
        )
    }

    fn p_conv(&self, c: &CellMoist, x: f64) -> f64 {
        self.p_conv_d(c, x).0
    }

    /// Solves the local steady budget for `(Q_v, Q_c)` given the outflow rate `a` (1/s), the
    /// vapour supply `sv` and cloud supply `sc` (kg m^-2 s^-1).
    fn solve(
        &self,
        c: &CellMoist,
        a: f64,
        sv: f64,
        sc: f64,
        guess: f64,
    ) -> DeepTimeResult<(f64, f64)> {
        let den = a + self.alpha / self.tc + 1.0 / self.tf;
        let y_of = |x: f64, s: f64| (sc + x / self.tc + s) / den;
        let f = |x: f64| -> (f64, f64) {
            let (s, ds) = self.s_oro_d(c, x);
            let (pc, dpc) = self.p_conv_d(c, x);
            let y = y_of(x, s);
            let val = (a + 1.0 / self.tc) * x - self.alpha / self.tc * y + s + pc - sv;
            let dy = (1.0 / self.tc + ds) / den;
            let d = (a + 1.0 / self.tc) - self.alpha / self.tc * dy + ds + dpc;
            (val, d)
        };
        let f0 = f(0.0).0;
        if f0 >= 0.0 {
            return Ok((0.0, y_of(0.0, 0.0)));
        }
        let mut lo = 0.0;
        let mut hi = guess.max(1e-3);
        let mut k = 0;
        while f(hi).0 <= 0.0 {
            lo = hi;
            hi *= 2.0;
            k += 1;
            if k > 200 {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.sweep.moisture",
                    0,
                    "local moisture budget has no bounded root",
                ));
            }
        }
        let mut x = if guess > lo && guess < hi {
            guess
        } else {
            0.5 * (lo + hi)
        };
        for _ in 0..200 {
            let (v, d) = f(x);
            if v > 0.0 {
                hi = x;
            } else {
                lo = x;
            }
            let nx = x - v / d;
            let nx = if nx > lo && nx < hi {
                nx
            } else {
                0.5 * (lo + hi)
            };
            if (nx - x).abs() <= 1e-15 * nx.abs() || hi - lo <= 1e-15 * hi {
                x = nx;
                break;
            }
            x = nx;
        }
        let s = self.s_oro(c, x);
        Ok((x, y_of(x, s)))
    }
}

/// Cells ordered upwind-to-downwind: strongly connected components of the advective flow
/// graph in topological order (Tarjan), cells ascending inside each component.
fn upwind_order(mesh: &CubedSphere, flux: &[f64]) -> Vec<u32> {
    let n = mesh.cell_count();
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (e, edge) in mesh.edges.iter().enumerate() {
        let (a, b) = (edge.cells[0], edge.cells[1]);
        if flux[e] > 0.0 {
            adj[a as usize].push(b);
        } else if flux[e] < 0.0 {
            adj[b as usize].push(a);
        }
    }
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
