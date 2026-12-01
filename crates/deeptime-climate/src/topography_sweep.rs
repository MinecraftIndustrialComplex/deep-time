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
//!   fluxes (first-order upwind of the divergent low-level wind plus two-point eddy diffusion).
//!   The discrete system is a nonsingular M-matrix problem solved by Newton-Krylov (GMRES
//!   preconditioned by a geometric multilevel V-cycle over the coarser cubed spheres with
//!   upwind block Gauss-Seidel smoothing) behind a nonlinear Gauss-Seidel sweep that solves
//!   every cell exactly, to a max-norm residual tolerance with nearly resolution-independent
//!   work; `Q >= 0` by construction and `sum A E = sum A P` to that tolerance (the private
//!   `moisture` module documents the system and solver; [`MoistureSolveReport`] reports each
//!   month).
//! - **Evaporation / runoff.** Priestley-Taylor ocean evaporation and land PET; land
//!   evaporation is the Budyko-Fu share of local rain returned to the air (recycling 1, solved
//!   implicitly in the same steady state), and runoff is `R = P - E_land <= P`. Climate only
//!   supplies fluxes (rain, snow, runoff); freshwater storage belongs to `deeptime-hydrology`.
//! - **ELA** from the Ohmura et al. (1992) summer-temperature/precipitation relation, and the
//!   Koppen-Geiger class from the twelve lapsed months.
//! - **Seasonal outputs.** Monthly sea-level-equivalent and surface temperature, the effective
//!   column lapse rate, precipitation, rain and snow per cell ([`TopographySweep::cell_monthly`])
//!   and their compact mean plus annual and semiannual harmonics
//!   ([`TopographySweep::seasonal_climate`]) for exporters.

use crate::koppen::{KoppenClass, classify, summer_months};
pub use crate::moisture::MoistureSolveReport;
use crate::moisture::{LocalParams, MoistCell, MoistureSystem, Transport, budyko_fu_d};
use crate::{
    CP_AIR, KELVIN, LATENT_VAPORIZATION, PlanetClimate, R_DRY, R_VAPOUR, check_field,
    check_fraction, saturation_specific_humidity, saturation_vapour_pressure,
    saturation_vapour_slope, tangent_gradient,
};
use deeptime_kernel::mesh::{CubedSphere, dot3, lat_lon, scale3, sub3, try_normalize3};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::f64::consts::TAU;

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
    /// Moisture convergence: `max_c (|R_v| + |R_c|) <= rel_tol * E_mean`, the steady budget
    /// residual relative to the area-mean evaporation (it bounds the water-budget error).
    pub rel_tol: f64,
    /// Most solver passes per month (nonlinear Gauss-Seidel sweeps plus Krylov iterations,
    /// each one multilevel V-cycle); exceeding it is an explicit error.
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
    /// Solver passes per month ([`MoistureSolveReport::sweeps`]).
    pub sweeps_per_month: [usize; 12],
    /// Moisture solver statistics per month.
    pub moisture: [MoistureSolveReport; 12],
    /// Sea-level-equivalent air temperature per month (the sweep input, 12 x cells, K).
    pub monthly_t_sea_level_k: Vec<Vec<f64>>,
    /// Effective lapse rate per month (12 x cells, K/m): `(T_sl - T_surf) / z` above sea level
    /// (the column mean of the moist adiabat, so `T_surf = T_sl - rate z` exactly), and the
    /// moist-adiabatic rate at sea level where `z <= 0`.
    pub monthly_lapse_rate_k_m: Vec<Vec<f64>>,
}

/// Mean plus annual and semiannual harmonics of a 12-month series, months centred at year
/// fractions `t_m = (m + 1/2) / 12`: `v(t) = mean + c1 cos(2 pi t) + s1 sin(2 pi t) + c2 cos(4 pi
/// t) + s2 sin(4 pi t)`. The coefficients are the discrete Fourier coefficients, i.e. the least
/// squares fit to the twelve values (exact for a series with no higher harmonics).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SeasonalHarmonics {
    pub mean: f64,
    pub annual_cos: f64,
    pub annual_sin: f64,
    pub semiannual_cos: f64,
    pub semiannual_sin: f64,
}

impl SeasonalHarmonics {
    /// Fits twelve monthly values.
    pub fn fit(months: &[f64; 12]) -> Self {
        let mut h = Self::default();
        for (m, &v) in months.iter().enumerate() {
            let t = (m as f64 + 0.5) / 12.0;
            let (s1, c1) = (TAU * t).sin_cos();
            let (s2, c2) = (2.0 * TAU * t).sin_cos();
            h.mean += v / 12.0;
            h.annual_cos += v * c1 / 6.0;
            h.annual_sin += v * s1 / 6.0;
            h.semiannual_cos += v * c2 / 6.0;
            h.semiannual_sin += v * s2 / 6.0;
        }
        h
    }

    /// Value at year fraction `t` (0 is the start of the first month).
    pub fn at(&self, t: f64) -> f64 {
        let (s1, c1) = (TAU * t).sin_cos();
        let (s2, c2) = (2.0 * TAU * t).sin_cos();
        self.mean
            + self.annual_cos * c1
            + self.annual_sin * s1
            + self.semiannual_cos * c2
            + self.semiannual_sin * s2
    }

    /// Amplitude of the annual harmonic.
    pub fn annual_amplitude(&self) -> f64 {
        self.annual_cos.hypot(self.annual_sin)
    }

    /// Year fraction in `[0, 1)` at which the annual harmonic peaks.
    pub fn annual_peak(&self) -> f64 {
        (self.annual_sin.atan2(self.annual_cos) / TAU).rem_euclid(1.0)
    }
}

/// The twelve months of one cell.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CellMonthlyClimate {
    /// Sea-level-equivalent air temperature (K).
    pub t_sea_level_k: [f64; 12],
    /// Surface air temperature at the cell elevation (K).
    pub t_surface_k: [f64; 12],
    /// Effective lapse rate (K/m, see [`TopographySweep::monthly_lapse_rate_k_m`]).
    pub lapse_rate_k_m: [f64; 12],
    /// Precipitation, rain and snow (kg m^-2 s^-1).
    pub precip_kg_m2_s: [f64; 12],
    pub rain_kg_m2_s: [f64; 12],
    pub snow_kg_m2_s: [f64; 12],
}

/// Compact seasonal climate of one sweep, per cell.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SeasonalClimate {
    pub t_sea_level_k: Vec<SeasonalHarmonics>,
    pub t_surface_k: Vec<SeasonalHarmonics>,
    /// Precipitation harmonics (kg m^-2 s^-1). A two-harmonic fit of a peaked rain season can
    /// dip below zero between seasons; exporters that need the exact months use
    /// [`TopographySweep::cell_monthly`].
    pub precip_kg_m2_s: Vec<SeasonalHarmonics>,
    /// Annual-mean effective lapse rate (K/m).
    pub lapse_rate_k_m: Vec<f64>,
}

impl TopographySweep {
    /// Monthly table of cell `c`.
    pub fn cell_monthly(&self, c: usize) -> CellMonthlyClimate {
        let col = |v: &[Vec<f64>]| -> [f64; 12] { std::array::from_fn(|m| v[m][c]) };
        CellMonthlyClimate {
            t_sea_level_k: col(&self.monthly_t_sea_level_k),
            t_surface_k: col(&self.monthly_t_surf_k),
            lapse_rate_k_m: col(&self.monthly_lapse_rate_k_m),
            precip_kg_m2_s: col(&self.monthly_precip_kg_m2_s),
            rain_kg_m2_s: col(&self.hydrology.monthly_rain_kg_m2_s),
            snow_kg_m2_s: col(&self.hydrology.monthly_snow_kg_m2_s),
        }
    }

    /// Mean plus annual and semiannual harmonics of every cell's temperatures and precipitation.
    pub fn seasonal_climate(&self) -> SeasonalClimate {
        let n = self.annual_precip_mm.len();
        let mut out = SeasonalClimate {
            t_sea_level_k: Vec::with_capacity(n),
            t_surface_k: Vec::with_capacity(n),
            precip_kg_m2_s: Vec::with_capacity(n),
            lapse_rate_k_m: Vec::with_capacity(n),
        };
        for c in 0..n {
            let m = self.cell_monthly(c);
            out.t_sea_level_k
                .push(SeasonalHarmonics::fit(&m.t_sea_level_k));
            out.t_surface_k.push(SeasonalHarmonics::fit(&m.t_surface_k));
            out.precip_kg_m2_s
                .push(SeasonalHarmonics::fit(&m.precip_kg_m2_s));
            out.lapse_rate_k_m
                .push(m.lapse_rate_k_m.iter().sum::<f64>() / 12.0);
        }
        out
    }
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
        moisture: [MoistureSolveReport::default(); 12],
        monthly_t_sea_level_k: inputs.monthly_t_air_k.to_vec(),
        monthly_lapse_rate_k_m: Vec::with_capacity(12),
    };
    let lp = LocalParams::new(params);
    // Warm start: each month starts from the previous month's steady state.
    let mut q_v = vec![0.0; n];
    let mut q_c = vec![0.0; n];
    let mut land_evap_mm = vec![0.0; n];
    let sea_w: Vec<f64> = inputs.land_frac.iter().map(|f| 1.0 - f).collect();
    for m in 0..12 {
        let t_air = &inputs.monthly_t_air_k[m];
        let sst = &inputs.monthly_sst_k[m];
        let wind = &inputs.monthly_wind_m_s[m];
        // Surface state per cell.
        let mut t_surf = vec![0.0; n];
        let mut lapse = vec![0.0; n];
        let mut cells = Vec::with_capacity(n);
        let mut v3 = Vec::with_capacity(n);
        let sst_zonal = crate::circulation::zonal_mean_per_cell(mesh, sst, Some(&sea_w));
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
            lapse[c] = if zpos[c] > 0.0 {
                (t_air[c] - ts) / zpos[c]
            } else {
                moist_adiabatic_lapse_rate(t_air[c], planet.surface_pressure_pa, g)?
            };
            let f = inputs.land_frac[c];
            let q_in = inputs.monthly_insolation_w_m2[m][c];
            let gamma_psy = CP_AIR * ps / (crate::EPS_WATER * LATENT_VAPORIZATION);
            let pt = |t: f64| -> f64 {
                let rn = (1.0 - inputs.surface_albedo[c]) * q_in * params.transmissivity
                    - (params.lw_net_288_w_m2 - params.lw_net_slope_w_m2_k * (t - 288.0));
                let d = saturation_vapour_slope(t);
                (params.priestley_taylor * d / (d + gamma_psy) * rn / LATENT_VAPORIZATION).max(0.0)
            };
            pet[c] = pt(ts);
            let qsat = ps / g * saturation_specific_humidity(ts, ps)? * params.q_sat_factor;
            let rho_s = saturation_vapour_pressure(ts) / (R_VAPOUR * ts);
            let gam_m = moist_adiabatic_lapse_rate(ts, ps, g)?;
            let speed = (wind[c][0].powi(2) + wind[c][1].powi(2)).sqrt();
            let upslope = wind[c][0] * zgrad[c][0]
                + wind[c][1] * zgrad[c][1]
                + params.subgrid_coeff * inputs.subgrid_relief_m[c] / mesh.cell_spacing_m(c)
                    * speed;
            let eta_sea = (-(sst_zonal[c] - sst[c]).max(0.0) / params.sst_suppression_k).exp();
            v3.push(mesh.tangent_to_3d(c, wind[c]));
            cells.push(MoistCell {
                qsat,
                c_oro: rho_s * gam_m / params.env_lapse_k_m * upslope.max(0.0),
                eta: f + (1.0 - f) * eta_sea,
                e_sea: (1.0 - f) * pt(sst[c]),
                land_frac: f,
                pet: pet[c],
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
                        v3[a][0] + v3[b][0],
                        v3[a][1] + v3[b][1],
                        v3[a][2] + v3[b][2],
                    ],
                    0.5,
                );
                edge.length_m * dot3(vm, edge_normal[e])
            })
            .collect();
        let transport = Transport::new(mesh, &flux, &wdiff)?;
        let system = MoistureSystem {
            cells: &cells,
            transport: &transport,
            lp,
        };
        let report = system
            .solve(&mut q_v, &mut q_c, params.rel_tol, params.max_sweeps)
            .map_err(|mut e| {
                e.message = format!("{} (month {m})", e.message);
                e
            })?;
        out.moisture[m] = report;
        out.sweeps_per_month[m] = report.sweeps();
        let mut precip = vec![0.0; n];
        let mut oro = vec![0.0; n];
        let mut evap = vec![0.0; n];
        let (mut e_tot, mut p_tot) = (0.0, 0.0);
        for c in 0..n {
            let cell = &cells[c];
            oro[c] = lp.s_oro(cell, q_v[c]);
            precip[c] = lp.precip(cell, q_v[c], q_c[c]);
            let (land_e, _) = lp.land_evap_d(cell, precip[c]);
            land_evap_mm[c] += land_e * month_s;
            evap[c] = cell.e_sea + land_e;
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
        out.monthly_lapse_rate_k_m.push(lapse);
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

/// Budyko-Fu actual evaporation for precipitation `p` and PET `e0` (same units, e.g. mm or
/// kg m^-2 s^-1), `0 <= E <= min(p, e0)`: `E = p + e0 - (p^w + e0^w)^(1/w)`, evaluated without
/// overflow or cancellation.
pub fn budyko_fu(p: f64, e0: f64, omega: f64) -> f64 {
    budyko_fu_d(p, e0, omega).0
}
