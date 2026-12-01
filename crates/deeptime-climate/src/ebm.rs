// SPDX-License-Identifier: MPL-2.0
//! Two-dimensional seasonal energy balance model (spec 05 2.2) with exact tile enthalpy.
//!
//! **Tiles.** Each cell has a land tile (air column plus soil skin, `C_l`), and a sea tile made
//! of an air column (`C_a`) over an ocean mixed-layer slab (`C_m = rho_w c_w H_m`) with sea-ice
//! thickness `h` (latent deficit `rho_i L_f h`). Every capacity is weighted by its tile area,
//! *including the slab* (the Astra P1-8 heat leak came from giving the slab its full-cell
//! capacity), so the cell enthalpy is
//! `E_i = A_i [f C_l T_l + (1 - f)(C_a T_o + C_m T_m - rho_i L_f h)]`.
//!
//! **Moving shorelines.** [`EbmState::shift_shoreline`] transfers the enthalpy of the converted
//! area exactly: an emerging strip keeps its air at the sea-air temperature with land capacity
//! and returns the rest of its water column (including any ice deficit) to the deep-ocean
//! reservoir; a flooded strip hands its land column to the sea air and draws its mixed-layer
//! water from the deep reservoir at the deep temperature. Tiles plus deep reservoir conserve
//! enthalpy to rounding.
//!
//! **Step.** Each sub-step (`P / (12 * steps_per_month)`) solves one implicit linear system for
//! `{greenhouse OLR linearisation, atmospheric diffusion, land-sea exchange, ocean-air
//! coupling g(h), ocean eddy diffusion}`. It is symmetric positive definite by construction
//! (diffusion enters as `P^T K P` with the kernel P1 Laplacian `K` and the tile-to-cell-mean
//! weights `P`). Everything except the tile capacities, the OLR slopes and `g(h)` is fixed for
//! a shoreline, so [`EbmOperators::build`] assembles that part once, on a pattern holding only
//! the structurally nonzero couplings, and records the CSR slots the sub-step writes: a
//! sub-step copies the base values and adds per-cell terms, with every off-diagonal pair
//! receiving one value in both mirror slots (exactly symmetric, no search, no symmetrization).
//! The system is solved by PCG preconditioned with a three-tile smoothed-aggregation multigrid
//! built once per year (`crate::multigrid`). The result is then finalized in flux
//! form (`E_new = E_old + dt (sources - L x)`), so all internal transport telescopes and the
//! identity `dE/dt = sum A (ASR - OLR)` holds to rounding regardless of solver tolerance.
//! Albedo (ice-albedo feedback) is lagged by one sub-step. The nonsymmetric parts run as
//! explicit conservative Engine 2 sweeps with CFL-derived sub-steps: Rossby-scaled zonal
//! atmospheric heat advection, gyre heat advection and the Walin overturning with its exact
//! deep-reservoir exchange. Freezing and melting move enthalpy between slab and ice exactly.

use crate::circulation::{CirculationParams, ZonalWindProfile, hadley_extent};
use crate::multigrid::{DofMap, Hierarchy, NO_CELL, Pcg};
use crate::ocean::{
    BasinNeumann, DeepOcean, GyreField, GyreParams, NeumannWarmStart, OceanBasins,
    OverturningField, SweepScratch, UpwindSweep, WalinInputs, WalinParams, apply_overturning_heat,
    stommel_gyres, substeps_for, walin_overturning_with, wind_stress,
};
use crate::olr::{KopparapuOlrTable, OlrModel};
use crate::orbit::{InsolationCalendar, daily_mean_insolation_sc};
use crate::{
    CP_SEAWATER, KELVIN, LATENT_FUSION, PlanetClimate, RHO_ICE, RHO_SEAWATER, check_field,
    check_fraction,
};
use deeptime_kernel::mesh::{CubedSphere, lat_lon};
use deeptime_kernel::solver::{
    CsrMatrix, assemble_scalar_laplacian, edge_fluxes_from_streamfunction,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Earth-calibrated greenhouse OLR closure `OLR = A0 + B (T - 273.15) - F(pCO2)` with the
/// logarithmic CO2 forcing `F = k ln(p / p_ref)` (Myhre 5.35 W m^-2 per e-fold), which is the
/// shape the Kopparapu et al. (2013) radiative-convective table takes over the EBM range. The
/// slope `B >= 1 W m^-2 K^-1` keeps the EBM Jacobian well posed; above `olr_max_w_m2` (the
/// Simpson-Nakajima limit) the planet is classified `RunawaySteam` instead of being solved.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OlrClosure {
    pub a0_w_m2: f64,
    pub b_w_m2_k: f64,
    pub co2_forcing_w_m2_per_ln: f64,
    pub pco2_ref_ppm: f64,
    pub olr_max_w_m2: f64,
}

impl OlrClosure {
    pub fn earthlike() -> Self {
        Self {
            a0_w_m2: 203.3,
            b_w_m2_k: 2.09,
            co2_forcing_w_m2_per_ln: 5.35,
            pco2_ref_ppm: 280.0,
            olr_max_w_m2: 282.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.b_w_m2_k.is_finite() && self.b_w_m2_k >= 1.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "OLR slope B must be >= 1 W m^-2 K^-1, got {}",
                self.b_w_m2_k
            )));
        }
        if !(self.pco2_ref_ppm > 0.0 && self.a0_w_m2.is_finite()) {
            return Err(DeepTimeError::invalid_config("invalid OLR closure"));
        }
        Ok(())
    }

    /// CO2 radiative forcing relative to the reference (W m^-2).
    pub fn co2_forcing(&self, pco2_ppm: f64) -> f64 {
        self.co2_forcing_w_m2_per_ln * (pco2_ppm / self.pco2_ref_ppm).ln()
    }

    pub fn olr(&self, t_k: f64, pco2_ppm: f64) -> f64 {
        self.a0_w_m2 + self.b_w_m2_k * (t_k - KELVIN) - self.co2_forcing(pco2_ppm)
    }
}

/// Habitable-zone boundaries of Kopparapu et al. (2013), Table 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HzBoundary {
    RecentVenus,
    RunawayGreenhouse,
    MoistGreenhouse,
    MaximumGreenhouse,
    EarlyMars,
}

/// Effective stellar flux `S_eff` of a habitable-zone boundary for stellar `T_eff` (K).
pub fn kopparapu_seff(boundary: HzBoundary, t_eff_k: f64) -> f64 {
    let c: [f64; 5] = match boundary {
        HzBoundary::RecentVenus => [1.7753, 1.4316e-4, 2.9875e-9, -7.5702e-12, -1.1635e-15],
        HzBoundary::RunawayGreenhouse => [1.0512, 1.3242e-4, 1.5418e-8, -7.9895e-12, -1.8328e-15],
        HzBoundary::MoistGreenhouse => [1.0140, 8.1774e-5, 1.7063e-9, -4.3241e-12, -6.6462e-16],
        HzBoundary::MaximumGreenhouse => [0.3438, 5.8942e-5, 1.6558e-9, -3.0045e-12, -5.2983e-16],
        HzBoundary::EarlyMars => [0.3179, 5.4513e-5, 1.5313e-9, -2.7786e-12, -4.8997e-16],
    };
    let t = t_eff_k - 5780.0;
    c[0] + t * (c[1] + t * (c[2] + t * (c[3] + t * c[4])))
}

/// Planetary climate phase (report-only state machine, spec 05 2.6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlanetPhase {
    Frozen,
    Temperate,
    Greenhouse,
    RunawaySteam,
}

/// Classifies the phase from `S_eff` (relative to 1361 W m^-2), stellar `T_eff`, the global
/// mean temperature, global ice fraction and the largest absorbed flux.
pub fn classify_phase(
    s_eff: f64,
    t_eff_k: f64,
    global_mean_t_k: f64,
    ice_fraction: f64,
    max_asr_w_m2: f64,
    olr: &OlrClosure,
) -> PlanetPhase {
    if s_eff > kopparapu_seff(HzBoundary::RunawayGreenhouse, t_eff_k)
        || max_asr_w_m2 > olr.olr_max_w_m2
    {
        PlanetPhase::RunawaySteam
    } else if s_eff > kopparapu_seff(HzBoundary::MoistGreenhouse, t_eff_k)
        || global_mean_t_k > 320.0
    {
        PlanetPhase::Greenhouse
    } else if global_mean_t_k < 250.0 && ice_fraction > 0.9 {
        PlanetPhase::Frozen
    } else {
        PlanetPhase::Temperate
    }
}

/// Classifies the phase from `S_eff`, stellar `T_eff`, global mean temperature, ice fraction,
/// largest absorbed flux, and an explicit [`OlrModel`] (supporting Kopparapu 2013/2014 limits).
#[allow(clippy::too_many_arguments)]
pub fn classify_phase_with_olr_model(
    s_eff: f64,
    t_eff_k: f64,
    global_mean_t_k: f64,
    ice_fraction: f64,
    max_asr_w_m2: f64,
    pco2_ppm: f64,
    olr: &OlrClosure,
    olr_model: &OlrModel,
    table: Option<&KopparapuOlrTable>,
) -> DeepTimeResult<PlanetPhase> {
    let olr_max = olr_model.runaway_olr_max_w_m2(olr, table, pco2_ppm)?;
    let mut eff_olr = *olr;
    eff_olr.olr_max_w_m2 = olr_max;
    Ok(classify_phase(
        s_eff,
        t_eff_k,
        global_mean_t_k,
        ice_fraction,
        max_asr_w_m2,
        &eff_olr,
    ))
}

/// Albedo parameters (spec 05 2.2.7).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AlbedoParams {
    /// Atmospheric reflectivity `alpha_a`.
    pub atmosphere: f64,
    /// One-way atmospheric transmissivity `tau_a`.
    pub transmissivity: f64,
    pub open_ocean: f64,
    pub sea_ice: f64,
    pub snow: f64,
    pub land_ice: f64,
    /// Snow-cover midpoint temperature of the surface (K).
    pub snow_center_k: f64,
    /// Snow-cover tanh width (K, >= 2 for a continuous Jacobian).
    pub snow_width_k: f64,
}

impl AlbedoParams {
    pub fn earthlike() -> Self {
        Self {
            atmosphere: 0.25,
            transmissivity: 0.60,
            open_ocean: 0.06,
            sea_ice: 0.65,
            snow: 0.70,
            land_ice: 0.70,
            snow_center_k: KELVIN - 1.0,
            snow_width_k: 2.5,
        }
    }

    /// TOA albedo of a single-slab atmosphere over surface albedo `alpha_s`.
    #[inline]
    pub fn toa(&self, alpha_s: f64) -> f64 {
        self.atmosphere
            + self.transmissivity * self.transmissivity * alpha_s
                / (1.0 - self.atmosphere * alpha_s)
    }

    /// Smooth snow-cover fraction of a land surface at `t_surf_k`.
    #[inline]
    pub fn snow_fraction(&self, t_surf_k: f64) -> f64 {
        0.5 * (1.0 - ((t_surf_k - self.snow_center_k) / self.snow_width_k).tanh())
    }
}

/// EBM parameters.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EbmParams {
    pub olr: OlrClosure,
    /// Selectable OLR closure model (defaults to `OlrModel::LinearLog` for backward compatibility).
    #[serde(default)]
    pub olr_model: OlrModel,
    pub albedo: AlbedoParams,
    /// Land tile capacity: air column plus soil skin (J m^-2 K^-1).
    pub c_land_j_m2_k: f64,
    /// Sea-tile air column capacity (J m^-2 K^-1).
    pub c_air_j_m2_k: f64,
    /// Effective mixed-layer depth (m).
    pub mixed_layer_m: f64,
    /// Land-sea exchange `x_ex` (W m^-2 K^-1).
    pub land_sea_exchange_w_m2_k: f64,
    /// Open-water ocean-air coupling `g_w` (W m^-2 K^-1).
    pub ocean_air_coupling_w_m2_k: f64,
    /// Ice conductivity `k_i` (W m^-1 K^-1).
    pub ice_conductivity_w_m_k: f64,
    /// Ice cover scale `h_0` in `a_i = tanh(h / h_0)` (m).
    pub ice_cover_scale_m: f64,
    /// Sea-water freezing point (K).
    pub freezing_k: f64,
    /// Atmospheric diffusion `D` at the equator / pole over sea and land (W m^-2 K^-1).
    pub d_sea_eq: f64,
    pub d_sea_pole: f64,
    pub d_land_eq: f64,
    pub d_land_pole: f64,
    /// Global diffusion scale.
    pub d_scale: f64,
    /// Ocean eddy diffusion (W m^-2 K^-1 equivalent, wet-to-wet only).
    pub ocean_eddy_w_m2_k: f64,
    /// Share of the low-level wind's heat transport not cancelled aloft (`beta_T`).
    pub advection_beta_t: f64,
    /// Thermally active share of the barotropic gyre transport (`gamma_o`).
    pub gyre_thermal_fraction: f64,
    /// Environmental lapse rate for the surface temperature of land (K/m).
    pub lapse_rate_k_m: f64,
    /// Extra cloud greenhouse over frozen surfaces (W m^-2).
    pub snowball_cloud_w_m2: f64,
    /// Sea fraction at which a cell joins the ocean-dynamics wet mask.
    pub wet_threshold: f64,
    /// Implicit sub-steps per month.
    pub steps_per_month: usize,
    pub circulation: CirculationParams,
    pub gyre: GyreParams,
    pub walin: WalinParams,
    /// Gustiness for the gyre wind stress (m/s).
    pub gustiness_m_s: f64,
}

impl EbmParams {
    pub fn earthlike() -> Self {
        Self {
            olr: OlrClosure::earthlike(),
            olr_model: OlrModel::LinearLog,
            albedo: AlbedoParams::earthlike(),
            c_land_j_m2_k: 1.1e7,
            c_air_j_m2_k: 1.0e7,
            mixed_layer_m: 60.0,
            land_sea_exchange_w_m2_k: 4.0,
            ocean_air_coupling_w_m2_k: 30.0,
            ice_conductivity_w_m_k: 2.03,
            ice_cover_scale_m: 0.5,
            freezing_k: KELVIN - 1.8,
            d_sea_eq: 0.65,
            d_sea_pole: 0.40,
            d_land_eq: 0.65,
            d_land_pole: 0.24,
            d_scale: 1.3,
            ocean_eddy_w_m2_k: 0.3,
            advection_beta_t: 0.2,
            gyre_thermal_fraction: 0.6,
            lapse_rate_k_m: 6.5e-3,
            snowball_cloud_w_m2: 0.0,
            wet_threshold: 0.5,
            steps_per_month: 4,
            circulation: CirculationParams::earthlike(),
            gyre: GyreParams::earthlike(),
            walin: WalinParams::earthlike(),
            gustiness_m_s: 3.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        self.olr.validate()?;
        self.olr_model.validate(&self.olr)?;
        for (name, v) in [
            ("c_land_j_m2_k", self.c_land_j_m2_k),
            ("c_air_j_m2_k", self.c_air_j_m2_k),
            ("mixed_layer_m", self.mixed_layer_m),
            ("ice_cover_scale_m", self.ice_cover_scale_m),
            ("ice_conductivity_w_m_k", self.ice_conductivity_w_m_k),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "EBM {name} must be finite and > 0, got {v}"
                )));
            }
        }
        if self.steps_per_month == 0 {
            return Err(DeepTimeError::invalid_config(
                "steps_per_month must be >= 1",
            ));
        }
        Ok(())
    }

    /// Mixed-layer capacity `rho_w c_w H_m` (J m^-2 K^-1).
    #[inline]
    pub fn c_slab_j_m2_k(&self) -> f64 {
        RHO_SEAWATER * CP_SEAWATER * self.mixed_layer_m
    }

    /// Atmospheric diffusion coefficient `D` (W m^-2 K^-1) for land fraction `f` at `lat`.
    pub fn diffusion(&self, lat: f64, f: f64) -> f64 {
        let c5 = lat.cos().powi(5);
        let ds = self.d_sea_pole + (self.d_sea_eq - self.d_sea_pole) * c5;
        let dl = self.d_land_pole + (self.d_land_eq - self.d_land_pole) * c5;
        self.d_scale * ((1.0 - f) * ds + f * dl)
    }

    /// Ocean-air coupling `g(h)` (W m^-2 K^-1).
    #[inline]
    pub fn ocean_air_coupling(&self, ice_m: f64) -> f64 {
        if ice_m <= 0.0 {
            return self.ocean_air_coupling_w_m2_k;
        }
        let ai = (ice_m / self.ice_cover_scale_m).tanh();
        (1.0 - ai) * self.ocean_air_coupling_w_m2_k + ai * self.ice_conductivity_w_m_k / ice_m
    }

    /// Sea-ice cover `a_i`.
    #[inline]
    pub fn ice_cover(&self, ice_m: f64) -> f64 {
        (ice_m / self.ice_cover_scale_m).tanh()
    }
}

/// Fixed surface description of one epoch (from tectonics, hydrology and the land cover).
#[derive(Clone, Debug, PartialEq)]
pub struct EbmSurface {
    /// Mean elevation of the land part (m, >= 0 matters) for the land surface temperature.
    pub land_elevation_m: Vec<f64>,
    /// Land-ice cover of the land tile (from hydrology).
    pub glacier_frac: Vec<f64>,
    /// Snow-free broadband land surface albedo (from [`crate::satellite`]).
    pub land_albedo: Vec<f64>,
}

impl EbmSurface {
    /// Bare uniform surface (sea-level land, no ice, constant land albedo).
    pub fn uniform(mesh: &CubedSphere, land_albedo: f64) -> Self {
        let n = mesh.cell_count();
        Self {
            land_elevation_m: vec![0.0; n],
            glacier_frac: vec![0.0; n],
            land_albedo: vec![land_albedo; n],
        }
    }

    fn validate(&self, n: usize) -> DeepTimeResult<()> {
        check_field("land_elevation_m", &self.land_elevation_m, n)?;
        check_fraction("glacier_frac", &self.glacier_frac, n)?;
        check_fraction("land_albedo", &self.land_albedo, n)
    }
}

/// Prognostic EBM state.
#[derive(Clone, Debug, PartialEq)]
pub struct EbmState {
    pub land_frac: Vec<f64>,
    pub t_land_k: Vec<f64>,
    pub t_ocean_air_k: Vec<f64>,
    pub t_slab_k: Vec<f64>,
    pub sea_ice_m: Vec<f64>,
    pub deep: DeepOcean,
}

/// Result of a shoreline move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShorelineReport {
    pub enthalpy_before_j: f64,
    pub enthalpy_after_j: f64,
    /// Net enthalpy moved into the deep reservoir (J).
    pub to_deep_j: f64,
    pub cells_changed: usize,
}

impl EbmState {
    /// Uniform start state at `t_k` everywhere.
    pub fn uniform(
        mesh: &CubedSphere,
        land_frac: Vec<f64>,
        t_k: f64,
        deep: DeepOcean,
    ) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        check_fraction("land_frac", &land_frac, n)?;
        Ok(Self {
            land_frac,
            t_land_k: vec![t_k; n],
            t_ocean_air_k: vec![t_k; n],
            t_slab_k: vec![t_k; n],
            sea_ice_m: vec![0.0; n],
            deep,
        })
    }

    /// Enthalpy of the surface tiles (J), excluding the deep reservoir.
    pub fn tile_enthalpy(&self, mesh: &CubedSphere, p: &EbmParams) -> f64 {
        let cm = p.c_slab_j_m2_k();
        let mut s = 0.0;
        for c in 0..mesh.cell_count() {
            let f = self.land_frac[c];
            s += mesh.area_m2[c]
                * (f * p.c_land_j_m2_k * self.t_land_k[c]
                    + (1.0 - f)
                        * (p.c_air_j_m2_k * self.t_ocean_air_k[c] + cm * self.t_slab_k[c]
                            - RHO_ICE * LATENT_FUSION * self.sea_ice_m[c]));
        }
        s
    }

    /// Tiles plus deep reservoir (J).
    pub fn total_enthalpy(&self, mesh: &CubedSphere, p: &EbmParams) -> f64 {
        self.tile_enthalpy(mesh, p) + self.deep.enthalpy_j
    }

    /// Sea-level-equivalent cell-mean air temperature `f T_l + (1 - f) T_o`.
    pub fn cell_mean_air(&self) -> Vec<f64> {
        (0..self.land_frac.len())
            .map(|c| {
                let f = self.land_frac[c];
                f * self.t_land_k[c] + (1.0 - f) * self.t_ocean_air_k[c]
            })
            .collect()
    }

    /// Moves the shoreline to `new_land_frac`, transferring the converted area's tile enthalpy
    /// exactly (see module docs). Callers rebuild [`EbmOperators`] afterwards.
    pub fn shift_shoreline(
        &mut self,
        mesh: &CubedSphere,
        p: &EbmParams,
        new_land_frac: &[f64],
    ) -> DeepTimeResult<ShorelineReport> {
        let n = mesh.cell_count();
        check_fraction("new_land_frac", new_land_frac, n)?;
        let before = self.total_enthalpy(mesh, p);
        let (cl, ca, cm) = (p.c_land_j_m2_k, p.c_air_j_m2_k, p.c_slab_j_m2_k());
        let lat_ice = RHO_ICE * LATENT_FUSION;
        let mut to_deep = 0.0;
        let mut changed = 0;
        for c in 0..n {
            let (f0, f1) = (self.land_frac[c], new_land_frac[c]);
            if f0 == f1 {
                continue;
            }
            changed += 1;
            let a = mesh.area_m2[c];
            let td = self.deep.temperature_k();
            if f1 > f0 {
                // Emerging strip of fraction d: sea tile area shrinks, land gains.
                let d = f1 - f0;
                let strip = ca * self.t_ocean_air_k[c] + cm * self.t_slab_k[c]
                    - lat_ice * self.sea_ice_m[c];
                let to_land = cl * self.t_ocean_air_k[c];
                self.t_land_k[c] = (f0 * cl * self.t_land_k[c] + d * to_land) / (f1 * cl);
                let dq = a * d * (strip - to_land);
                self.deep.enthalpy_j += dq;
                to_deep += dq;
                if f1 == 1.0 {
                    // Sea tile vanished; its intensive state is now immaterial.
                    self.t_ocean_air_k[c] = self.t_land_k[c];
                    self.t_slab_k[c] = self.t_land_k[c];
                    self.sea_ice_m[c] = 0.0;
                }
            } else {
                // Flooded strip of fraction d: land tile shrinks, sea gains.
                let d = f0 - f1;
                let (s0, s1) = (1.0 - f0, 1.0 - f1);
                self.t_ocean_air_k[c] =
                    (s0 * ca * self.t_ocean_air_k[c] + d * ca * self.t_land_k[c]) / (s1 * ca);
                self.t_slab_k[c] = (s0 * cm * self.t_slab_k[c] + d * cm * td) / (s1 * cm);
                self.sea_ice_m[c] = s0 * self.sea_ice_m[c] / s1;
                // Land column leaves (cl T_l), air takes ca T_l, slab water arrives from deep.
                let dq = a * d * ((cl - ca) * self.t_land_k[c] - cm * td);
                self.deep.enthalpy_j += dq;
                to_deep += dq;
                if f1 == 0.0 {
                    self.t_land_k[c] = self.t_ocean_air_k[c];
                }
            }
            self.land_frac[c] = f1;
        }
        let after = self.total_enthalpy(mesh, p);
        let rel = (after - before).abs() / before.abs();
        if rel > 1e-12 {
            return Err(DeepTimeError::conservation_violation(
                "climate.ebm.shoreline",
                0,
                format!("shoreline move changed total enthalpy by relative {rel:e}"),
            ));
        }
        Ok(ShorelineReport {
            enthalpy_before_j: before,
            enthalpy_after_j: after,
            to_deep_j: to_deep,
            cells_changed: changed,
        })
    }
}

/// Relative tolerance of the implicit-step PCG. The flux-form finalize makes the energy
/// identity exact for any tolerance, so this only sets how closely the temperatures solve the
/// implicit step: against `1e-12`, two N = 32 / N = 64 years differ by at most `1e-6` K, for
/// about a fifth fewer multigrid iterations (`1e-9` reaches `3e-5` K).
const EBM_REL_TOL: f64 = 1e-10;
/// PCG iteration budget of one implicit step (exceeding it is an explicit error).
const EBM_MAX_ITERS: usize = 2_000;
/// Slot marker of a coupling that does not exist (no sea tile).
const NO_SLOT: usize = usize::MAX;

/// Implicit-step system of one shoreline (see module docs): the constant base matrix and the
/// CSR slots each sub-step fills.
#[derive(Clone, Debug)]
pub(crate) struct EbmSystem {
    /// Structurally nonzero pattern over the `3 n` tile unknowns `[land, sea air, slab]` per
    /// cell, valued with the shoreline-constant part: `P^T K P`, ocean eddy diffusion, land-sea
    /// exchange, and a unit diagonal for every absent tile (a decoupled row).
    base: CsrMatrix,
    /// `vals` slot of the diagonal of each tile.
    diag: Vec<[usize; 3]>,
    /// `vals` slots of the sea-air/slab coupling `[(air, slab), (slab, air)]`, or `NO_SLOT`.
    sea_pair: Vec<[usize; 2]>,
    /// Multigrid change of unknowns `x = T y` per cell: `y = (T_mean, T_land - T_sea, T_slab)`
    /// with `T_land = T_mean + (1 - f) d` and `T_sea = T_mean - f d`, so atmospheric diffusion
    /// acts on `T_mean` alone (an absent tile keeps its own decoupled unknown).
    transform: CsrMatrix,
    /// Cell and component of every `y` unknown (absent tiles are not aggregated).
    dofs: DofMap,
}

impl EbmSystem {
    fn build(
        mesh: &CubedSphere,
        p: &EbmParams,
        land_frac: &[f64],
        laplacian: &CsrMatrix,
        eddy_weight: &[f64],
    ) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        let share = |c: usize| [land_frac[c], 1.0 - land_frac[c]];
        let exchange =
            |c: usize| mesh.area_m2[c] * p.land_sea_exchange_w_m2_k * land_frac[c] * share(c)[1];
        // Pattern: diagonals, the in-cell couplings that exist, P^T K P where both weights are
        // nonzero, and the eddy edges. Every rule is symmetric in (row, column).
        let mut rows: Vec<Vec<u32>> = (0..3 * n as u32).map(|i| vec![i]).collect();
        for c in 0..n {
            let c3 = 3 * c as u32;
            if exchange(c) != 0.0 {
                rows[3 * c].push(c3 + 1);
                rows[3 * c + 1].push(c3);
            }
            if land_frac[c] < 1.0 {
                rows[3 * c + 1].push(c3 + 2);
                rows[3 * c + 2].push(c3 + 1);
            }
        }
        let diffusion = |i: usize, f: &mut dyn FnMut(usize, u32, f64)| {
            let pi = share(i);
            let (cols, vals) = laplacian.row(i);
            for (&j, &kij) in cols.iter().zip(vals) {
                if kij == 0.0 {
                    continue;
                }
                let pj = share(j as usize);
                for ta in 0..2 {
                    for tb in 0..2 {
                        let w = pi[ta] * pj[tb];
                        if w != 0.0 {
                            f(3 * i + ta, 3 * j + tb as u32, kij * w);
                        }
                    }
                }
            }
        };
        for i in 0..n {
            diffusion(i, &mut |r, col, _| rows[r].push(col));
        }
        for (e, edge) in mesh.edges.iter().enumerate() {
            if eddy_weight[e] != 0.0 {
                let (ia, ib) = (3 * edge.cells[0] + 2, 3 * edge.cells[1] + 2);
                rows[ia as usize].push(ib);
                rows[ib as usize].push(ia);
            }
        }
        let mut base = CsrMatrix::from_pattern(3 * n, 3 * n, rows);
        // Values (once per shoreline; slot lookups by binary search are fine here).
        for c in 0..n {
            let (i3, f, ex) = (3 * c, land_frac[c], exchange(c));
            base.add(i3, i3 as u32, if f > 0.0 { ex } else { 1.0 })?;
            if f < 1.0 {
                base.add(i3 + 1, i3 as u32 + 1, ex)?;
            } else {
                base.add(i3 + 1, i3 as u32 + 1, 1.0)?;
                base.add(i3 + 2, i3 as u32 + 2, 1.0)?;
            }
            if ex != 0.0 {
                base.add(i3, i3 as u32 + 1, -ex)?;
                base.add(i3 + 1, i3 as u32, -ex)?;
            }
        }
        let mut status = Ok(());
        for i in 0..n {
            diffusion(i, &mut |r, col, v| {
                if status.is_ok() {
                    status = base.add(r, col, v);
                }
            });
        }
        status?;
        for (e, edge) in mesh.edges.iter().enumerate() {
            let w = eddy_weight[e];
            if w == 0.0 {
                continue;
            }
            let (ia, ib) = (
                3 * edge.cells[0] as usize + 2,
                3 * edge.cells[1] as usize + 2,
            );
            base.add(ia, ia as u32, w)?;
            base.add(ib, ib as u32, w)?;
            base.add(ia, ib as u32, -w)?;
            base.add(ib, ia as u32, -w)?;
        }
        // Symmetric by construction (mirror entries are the same products of the exactly
        // symmetric K and the same weights, added in the same order); verified once here.
        for i in 0..3 * n {
            for k in base.row_ptr[i]..base.row_ptr[i + 1] {
                let j = base.col_idx[k] as usize;
                let mirror = base.find(j, i as u32).map(|m| base.vals[m]);
                if mirror != Some(base.vals[k]) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "EBM base operator is not exactly symmetric at ({i}, {j})"
                    )));
                }
            }
        }
        let slot = |i: usize, j: usize| -> DeepTimeResult<usize> {
            base.find(i, j as u32).ok_or_else(|| {
                DeepTimeError::invalid_config(format!("EBM pattern misses entry ({i}, {j})"))
            })
        };
        let mut diag = Vec::with_capacity(n);
        let mut sea_pair = Vec::with_capacity(n);
        let mut dofs = DofMap {
            face_res: mesh.face_res(),
            comps: 3,
            cell: vec![NO_CELL; 3 * n],
            comp: (0..3 * n as u32).map(|i| i % 3).collect(),
        };
        let mut t_rows: Vec<Vec<(u32, f64)>> = Vec::with_capacity(3 * n);
        for c in 0..n {
            let (i3, f) = (3 * c, land_frac[c]);
            let c3 = i3 as u32;
            diag.push([slot(i3, i3)?, slot(i3 + 1, i3 + 1)?, slot(i3 + 2, i3 + 2)?]);
            dofs.cell[i3] = c as u32;
            if f < 1.0 {
                sea_pair.push([slot(i3 + 1, i3 + 2)?, slot(i3 + 2, i3 + 1)?]);
                dofs.cell[i3 + 2] = c as u32;
            } else {
                sea_pair.push([NO_SLOT; 2]);
            }
            if f > 0.0 && f < 1.0 {
                dofs.cell[i3 + 1] = c as u32;
                t_rows.push(vec![(c3, 1.0), (c3 + 1, 1.0 - f)]);
                t_rows.push(vec![(c3, 1.0), (c3 + 1, -f)]);
            } else if f == 0.0 {
                // Absent land tile keeps the contrast slot; the sea air is the cell mean.
                t_rows.push(vec![(c3 + 1, 1.0)]);
                t_rows.push(vec![(c3, 1.0)]);
            } else {
                t_rows.push(vec![(c3, 1.0)]);
                t_rows.push(vec![(c3 + 1, 1.0)]);
            }
            t_rows.push(vec![(c3 + 2, 1.0)]);
        }
        let mut transform = CsrMatrix::from_pattern(
            3 * n,
            3 * n,
            t_rows
                .iter()
                .map(|r| r.iter().map(|e| e.0).collect())
                .collect(),
        );
        for (i, r) in t_rows.iter().enumerate() {
            for &(j, v) in r {
                transform.add(i, j, v)?;
            }
        }
        Ok(Self {
            base,
            diag,
            sea_pair,
            transform,
            dofs,
        })
    }

    /// Multigrid hierarchy of the filled matrix `a`, in the mean/contrast/slab coordinates.
    pub(crate) fn hierarchy(&self, a: &CsrMatrix) -> DeepTimeResult<Hierarchy> {
        Hierarchy::build(a, Some(self.transform.clone()), &self.dofs, "climate.ebm")
    }

    /// A matrix with the system pattern (values are overwritten by [`Self::fill`]).
    pub(crate) fn template(&self) -> CsrMatrix {
        self.base.clone()
    }

    /// Writes the sub-step matrix into `a` (from [`Self::template`]): the base values plus
    /// `cap / dt + rad` on the tile diagonals and the area-weighted sea-air/slab coupling
    /// `gc[c]` on the sea block. O(nnz) copy plus O(cells) direct slot writes.
    pub(crate) fn fill(
        &self,
        a: &mut CsrMatrix,
        cap: &[f64],
        rad: &[f64],
        gc: &[f64],
        dt: f64,
    ) -> DeepTimeResult<()> {
        a.vals.copy_from_slice(&self.base.vals);
        for (c, (d, sp)) in self.diag.iter().zip(&self.sea_pair).enumerate() {
            let i3 = 3 * c;
            if cap[i3] > 0.0 {
                a.vals[d[0]] += cap[i3] / dt + rad[i3];
            }
            if sp[0] != NO_SLOT {
                let g = gc[c];
                a.vals[d[1]] += cap[i3 + 1] / dt + rad[i3 + 1] + g;
                a.vals[d[2]] += cap[i3 + 2] / dt + g;
                a.vals[sp[0]] = -g;
                a.vals[sp[1]] = -g;
                if !(a.vals[d[1]].is_finite() && a.vals[d[2]].is_finite() && g.is_finite()) {
                    return Err(DeepTimeError::numerical_divergence(
                        "climate.ebm",
                        0,
                        format!("non-finite implicit-step coefficient at sea tile of cell {c}"),
                    ));
                }
            }
            if !a.vals[d[0]].is_finite() {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.ebm",
                    0,
                    format!("non-finite implicit-step coefficient at land tile of cell {c}"),
                ));
            }
        }
        Ok(())
    }
}

/// Per-epoch operators (rebuilt whenever the shoreline or the surface changes).
#[derive(Clone, Debug)]
pub struct EbmOperators {
    land_frac: Vec<f64>,
    system: EbmSystem,
    pub ocean: OceanBasins,
    /// Overturning surface-limb solver of `ocean`.
    neumann: BasinNeumann,
    pub gyre: GyreField,
    /// Thermally active gyre transport over mixed-layer depth (m^2/s).
    gyre_areal_flux: Vec<f64>,
    /// Atmospheric advection `(cells[0], cells[1], beta_T Q)` (m^2/s) of every edge with
    /// nonzero flux, in mesh edge order.
    wind_edges: Vec<(u32, u32, f64)>,
    /// Upwind outflow rate of the atmospheric advection per cell (m^2/s).
    wind_out_rate: Vec<f64>,
    pub profile: ZonalWindProfile,
}

impl EbmOperators {
    /// Builds the operators for the current shoreline of `state`.
    pub fn build(
        mesh: &CubedSphere,
        planet: &PlanetClimate,
        p: &EbmParams,
        state: &EbmState,
    ) -> DeepTimeResult<Self> {
        planet.validate()?;
        p.validate()?;
        let n = mesh.cell_count();
        check_fraction("land_frac", &state.land_frac, n)?;
        let r2 = mesh.radius_m() * mesh.radius_m();
        let kdiff: Vec<f64> = (0..n)
            .map(|c| r2 * p.diffusion(lat_lon(mesh.pos[c]).0, state.land_frac[c]))
            .collect();
        let laplacian = assemble_scalar_laplacian(mesh, &kdiff)?;
        let sea: Vec<f64> = state.land_frac.iter().map(|f| 1.0 - f).collect();
        let ocean = OceanBasins::from_sea_fraction(mesh, &sea, p.wet_threshold)?;
        let eddy_weight: Vec<f64> = mesh
            .edges
            .iter()
            .map(|e| {
                let (a, b) = (e.cells[0] as usize, e.cells[1] as usize);
                if ocean.wet[a] && ocean.wet[b] {
                    let (sa, sb) = (sea[a], sea[b]);
                    p.ocean_eddy_w_m2_k * r2 * (2.0 * sa * sb / (sa + sb)) * e.length_m
                        / e.center_dist_m
                } else {
                    0.0
                }
            })
            .collect();
        let system = EbmSystem::build(mesh, p, &state.land_frac, laplacian.csr(), &eddy_weight)?;
        let neumann = BasinNeumann::new(mesh, &ocean)?;
        let mean_t = {
            let tb = state.cell_mean_air();
            let a: f64 = mesh.area_m2.iter().sum();
            tb.iter()
                .zip(&mesh.area_m2)
                .map(|(t, w)| t * w)
                .sum::<f64>()
                / a
        };
        let phi_h = hadley_extent(planet, mesh.radius_m(), mean_t, p.circulation.delta_h);
        let profile = ZonalWindProfile::new(phi_h, &p.circulation)?;
        let winds = profile.cell_winds(mesh);
        let tau = wind_stress(mesh, planet, &winds, mean_t, p.gustiness_m_s)?;
        let gyre = stommel_gyres(mesh, planet, &ocean, &tau, &p.gyre)?;
        let gyre_areal_flux = gyre
            .edge_flux_m3_s
            .iter()
            .map(|q| p.gyre_thermal_fraction * q / p.mixed_layer_m)
            .collect();
        let psi = profile.vertex_streamfunction(mesh);
        let wind_flux: Vec<f64> = edge_fluxes_from_streamfunction(mesh, &psi)?
            .into_iter()
            .map(|q| p.advection_beta_t * q)
            .collect();
        let mut wind_out_rate = vec![0.0f64; n];
        let mut wind_edges = Vec::new();
        for (e, edge) in mesh.edges.iter().enumerate() {
            let q = wind_flux[e];
            if q > 0.0 {
                wind_out_rate[edge.cells[0] as usize] += q;
            } else {
                wind_out_rate[edge.cells[1] as usize] -= q;
            }
            if q != 0.0 {
                wind_edges.push((edge.cells[0], edge.cells[1], q));
            }
        }
        Ok(Self {
            land_frac: state.land_frac.clone(),
            system,
            ocean,
            neumann,
            gyre,
            gyre_areal_flux,
            wind_edges,
            wind_out_rate,
            profile,
        })
    }

    /// Implicit-step system of this shoreline.
    pub(crate) fn system(&self) -> &EbmSystem {
        &self.system
    }
}

/// Energy ledger of one integration interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnergyLedger {
    pub enthalpy_start_j: f64,
    pub enthalpy_end_j: f64,
    /// Time integral of `sum A (ASR - OLR)` (J).
    pub forcing_j: f64,
    /// `|end - start - forcing| / |start|`.
    pub rel_error: f64,
}

/// Monthly climatology of one model year.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnualClimate {
    /// Sea-level-equivalent cell-mean air temperature per month (12 x cells, K).
    pub monthly_t_air_k: Vec<Vec<f64>>,
    /// Land tile temperature per month (sea-level equivalent, K).
    pub monthly_t_land_k: Vec<Vec<f64>>,
    /// Mixed-layer (sea surface) temperature per month (K).
    pub monthly_sst_k: Vec<Vec<f64>>,
    /// Sea-ice cover per month.
    pub monthly_ice_cover: Vec<Vec<f64>>,
    /// Mean TOA insolation per month (W m^-2).
    pub monthly_insolation_w_m2: Vec<Vec<f64>>,
    pub annual_t_air_k: Vec<f64>,
    /// Global means (W m^-2).
    pub global_asr_w_m2: f64,
    pub global_olr_w_m2: f64,
    pub global_mean_t_k: f64,
    /// Area fraction of the planet under snow, land ice or sea ice (annual mean).
    pub ice_fraction: f64,
    pub max_asr_w_m2: f64,
    pub ledger: EnergyLedger,
    /// Annual-mean overturning per basin (m^3/s).
    pub basin_overturning_m3_s: Vec<f64>,
}

/// Forcing of one model year.
#[derive(Clone, Copy, Debug)]
pub struct EbmForcing<'a> {
    pub calendar: &'a InsolationCalendar,
    pub pco2_ppm: f64,
    /// Orbital period (s).
    pub year_s: f64,
}

/// Integrates one year of the seasonal EBM (12 months x `steps_per_month` sub-steps).
pub fn run_year(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    p: &EbmParams,
    surface: &EbmSurface,
    ops: &EbmOperators,
    state: &mut EbmState,
    forcing: &EbmForcing<'_>,
) -> DeepTimeResult<AnnualClimate> {
    run_year_with_olr_table(mesh, planet, p, surface, ops, state, forcing, None)
}

/// Integrates one year of the seasonal EBM with an optional caller-provided Kopparapu OLR table
/// (when `None` and `p.olr_model` is [`OlrModel::Kopparapu`], uses the cached Earth-like table).
#[allow(clippy::too_many_arguments)]
pub fn run_year_with_olr_table(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    p: &EbmParams,
    surface: &EbmSurface,
    ops: &EbmOperators,
    state: &mut EbmState,
    forcing: &EbmForcing<'_>,
    olr_table: Option<&KopparapuOlrTable>,
) -> DeepTimeResult<AnnualClimate> {
    let n = mesh.cell_count();
    planet.validate()?;
    p.validate()?;
    surface.validate(n)?;
    if ops.land_frac != state.land_frac {
        return Err(DeepTimeError::invalid_config(
            "EBM operators were built for a different shoreline; rebuild after shift_shoreline",
        ));
    }
    let steps = 12 * p.steps_per_month;
    if forcing.calendar.steps() != steps {
        return Err(DeepTimeError::invalid_config(format!(
            "insolation calendar has {} steps, EBM needs {steps}",
            forcing.calendar.steps()
        )));
    }
    if !(forcing.pco2_ppm.is_finite()
        && forcing.pco2_ppm > 0.0
        && forcing.year_s.is_finite()
        && forcing.year_s > 0.0)
    {
        return Err(DeepTimeError::invalid_config(
            "EBM forcing needs finite pCO2 > 0 and year > 0",
        ));
    }
    let kopparapu_tbl: Option<&KopparapuOlrTable> = match p.olr_model {
        OlrModel::LinearLog => None,
        OlrModel::Kopparapu(_) => Some(match olr_table {
            Some(t) => t,
            None => KopparapuOlrTable::cached_earthlike()?,
        }),
    };
    let dt = forcing.year_s / steps as f64;
    let sea: Vec<f64> = state.land_frac.iter().map(|f| 1.0 - f).collect();
    let lat: Vec<f64> = mesh.pos.iter().map(|q| lat_lon(*q).0).collect();
    let enthalpy_start = state.total_enthalpy(mesh, p);
    let mut forcing_j = 0.0;
    let mut acc = MonthAccumulator::new(n);
    let mut out_months = MonthlyOut::default();
    let mut moc = OverturningField::zero(mesh, ops.ocean.count());
    let mut moc_sum = vec![0.0; ops.ocean.count()];
    let (mut asr_sum, mut olr_sum, mut max_asr, mut ice_area_sum) = (0.0, 0.0, 0.0f64, 0.0);
    let area_total: f64 = mesh.area_m2.iter().sum();
    let fco2 = p.olr.co2_forcing(forcing.pco2_ppm);
    let olr0 = p.olr.a0_w_m2 - p.olr.b_w_m2_k * KELVIN;
    let b_linear = p.olr.b_w_m2_k;
    let (cl, ca, cm) = (p.c_land_j_m2_k, p.c_air_j_m2_k, p.c_slab_j_m2_k());
    let nd = 3 * n;
    // Work space reused by every sub-step.
    let sys = ops.system();
    let mut a = sys.template();
    let (mut cap, mut src, mut rad, mut c0v) =
        (vec![0.0; nd], vec![0.0; nd], vec![0.0; nd], vec![0.0; nd]);
    let (mut x_old, mut rhs, mut x, mut ax) =
        (vec![0.0; nd], vec![0.0; nd], vec![0.0; nd], vec![0.0; nd]);
    let mut gcv = vec![0.0; n];
    let mut x_prev_old = vec![0.0; nd];
    let mut insol = vec![0.0; n];
    let mut mg: Option<(Hierarchy, Pcg)> = None;
    let mut walin_warm = NeumannWarmStart::default();
    let mut atm = AtmosphereAdvection::new(mesh, p, ops, &state.land_frac, dt);
    let mut slab_heat = vec![0.0; n];
    let gyre_sweep = UpwindSweep::new(mesh, &ops.gyre_areal_flux, dt)?;
    let mut sweep_ws = SweepScratch::new(n);
    let lat_sc: Vec<(f64, f64)> = lat.iter().map(|l| l.sin_cos()).collect();
    for s in 0..steps {
        if s % p.steps_per_month == 0 && ops.ocean.count() > 0 {
            let loss: Vec<f64> = (0..n)
                .map(|c| {
                    p.ocean_air_coupling(state.sea_ice_m[c])
                        * (state.t_slab_k[c] - state.t_ocean_air_k[c])
                })
                .collect();
            let cover: Vec<f64> = state.sea_ice_m.iter().map(|h| p.ice_cover(*h)).collect();
            moc = walin_overturning_with(
                mesh,
                &ops.ocean,
                &WalinInputs {
                    sea_frac: &sea,
                    heat_loss_w_m2: &loss,
                    ice_cover: &cover,
                    t_slab_k: &state.t_slab_k,
                    t_deep_k: state.deep.temperature_k(),
                },
                &p.walin,
                &ops.neumann,
                &mut walin_warm,
            )?;
        }
        // Sources, capacities, couplings.
        for v in [&mut cap, &mut src, &mut rad, &mut c0v] {
            v.iter_mut().for_each(|e| *e = 0.0);
        }
        let mut step_asr = 0.0;
        // `calendar.insolation(s, lat)` with the trigonometry hoisted (bit-identical).
        let flux_s = forcing.calendar.flux_w_m2[s];
        let (sd, cd) = forcing.calendar.declination_rad[s].sin_cos();
        for c in 0..n {
            let f = state.land_frac[c];
            let ar = mesh.area_m2[c];
            let q = daily_mean_insolation_sc(flux_s, lat_sc[c].0, lat_sc[c].1, sd, cd);
            insol[c] = q;
            let t_surf =
                state.t_land_k[c] - p.lapse_rate_k_m * surface.land_elevation_m[c].max(0.0);
            let snow = p.albedo.snow_fraction(t_surf);
            let g = surface.glacier_frac[c];
            let alb_land_s = (1.0 - g)
                * ((1.0 - snow) * surface.land_albedo[c] + snow * p.albedo.snow)
                + g * p.albedo.land_ice;
            let ai = p.ice_cover(state.sea_ice_m[c]);
            let alb_sea_s = (1.0 - ai) * p.albedo.open_ocean + ai * p.albedo.sea_ice;
            let land_frozen = g + (1.0 - g) * snow;
            let asr_l = (1.0 - p.albedo.toa(alb_land_s)) * q;
            let asr_o = (1.0 - p.albedo.toa(alb_sea_s)) * q;
            max_asr = max_asr.max(if f > 0.0 { asr_l } else { 0.0 });
            max_asr = max_asr.max(if f < 1.0 { asr_o } else { 0.0 });
            let (c0_l, b_l) = if f > 0.0 {
                match p.olr_model {
                    OlrModel::LinearLog => {
                        (olr0 - fco2 - p.snowball_cloud_w_m2 * land_frozen, b_linear)
                    }
                    OlrModel::Kopparapu(kcfg) => {
                        let (o_val, slope) = kcfg.evaluate(
                            kopparapu_tbl.expect("kopparapu table validated"),
                            state.t_land_k[c],
                            forcing.pco2_ppm,
                        )?;
                        if !(slope.is_finite() && slope > 0.0) {
                            return Err(DeepTimeError::numerical_divergence(
                                "climate.ebm",
                                s as u64,
                                format!(
                                    "Kopparapu OLR reached non-positive slope {slope:.4} W m^-2 K^-1 \
                                     at land cell {c} (T = {:.2} K, runaway greenhouse plateau)",
                                    state.t_land_k[c]
                                ),
                            ));
                        }
                        (
                            o_val - slope * state.t_land_k[c] - p.snowball_cloud_w_m2 * land_frozen,
                            slope,
                        )
                    }
                }
            } else {
                (0.0, b_linear)
            };
            let (c0_o, b_o) = if f < 1.0 {
                match p.olr_model {
                    OlrModel::LinearLog => (olr0 - fco2 - p.snowball_cloud_w_m2 * ai, b_linear),
                    OlrModel::Kopparapu(kcfg) => {
                        let (o_val, slope) = kcfg.evaluate(
                            kopparapu_tbl.expect("kopparapu table validated"),
                            state.t_ocean_air_k[c],
                            forcing.pco2_ppm,
                        )?;
                        if !(slope.is_finite() && slope > 0.0) {
                            return Err(DeepTimeError::numerical_divergence(
                                "climate.ebm",
                                s as u64,
                                format!(
                                    "Kopparapu OLR reached non-positive slope {slope:.4} W m^-2 K^-1 \
                                     at sea cell {c} (T = {:.2} K, runaway greenhouse plateau)",
                                    state.t_ocean_air_k[c]
                                ),
                            ));
                        }
                        (
                            o_val - slope * state.t_ocean_air_k[c] - p.snowball_cloud_w_m2 * ai,
                            slope,
                        )
                    }
                }
            } else {
                (0.0, b_linear)
            };
            let i3 = 3 * c;
            step_asr += ar * (f * asr_l + (1.0 - f) * asr_o);
            ice_area_sum += ar * (f * land_frozen + (1.0 - f) * ai);
            c0v[i3] = ar * f * c0_l;
            c0v[i3 + 1] = ar * (1.0 - f) * c0_o;
            if f > 0.0 {
                cap[i3] = ar * f * cl;
                rad[i3] = ar * f * b_l;
                src[i3] = ar * f * (asr_l - c0_l);
            }
            if f < 1.0 {
                let s1 = 1.0 - f;
                cap[i3 + 1] = ar * s1 * ca;
                rad[i3 + 1] = ar * s1 * b_o;
                src[i3 + 1] = ar * s1 * (asr_o - c0_o);
                cap[i3 + 2] = ar * s1 * cm;
                gcv[c] = ar * s1 * p.ocean_air_coupling(state.sea_ice_m[c]);
            } else {
                gcv[c] = 0.0;
            }
        }
        // Direct-fill assembly (symmetric by construction, see `EbmSystem::fill`).
        sys.fill(&mut a, &cap, &rad, &gcv, dt)?;
        for c in 0..n {
            x_old[3 * c] = state.t_land_k[c];
            x_old[3 * c + 1] = state.t_ocean_air_k[c];
            x_old[3 * c + 2] = state.t_slab_k[c];
        }
        for i in 0..nd {
            rhs[i] = if cap[i] > 0.0 {
                cap[i] / dt * x_old[i] + src[i]
            } else {
                x_old[i]
            };
        }
        // The hierarchy of the year's first operator preconditions every sub-step (only the
        // diagonal sea-ice and OLR-slope terms move); convergence is always checked against
        // the current operator.
        if mg.is_none() {
            let h = sys.hierarchy(&a)?;
            let pcg = Pcg::new(&h);
            mg = Some((h, pcg));
        }
        let (h, pcg) = mg.as_mut().expect("hierarchy built above");
        // Initial guess: the start state plus the previous sub-step's implicit increment
        // (`x` still holds that solve); saves roughly a tenth of the iterations.
        if s == 0 {
            x.copy_from_slice(&x_old);
        } else {
            for i in 0..nd {
                x[i] = x_old[i] + (x[i] - x_prev_old[i]);
            }
        }
        x_prev_old.copy_from_slice(&x_old);
        pcg.solve(
            &a,
            h,
            &rhs,
            &mut x,
            EBM_REL_TOL,
            EBM_MAX_ITERS,
            "climate.ebm",
        )?;
        // Flux-form finalize.
        a.matvec(&x, &mut ax);
        let mut step_forcing = 0.0;
        for i in 0..nd {
            if cap[i] > 0.0 {
                let e_new = cap[i] * x_old[i] + dt * src[i] - dt * ax[i] + cap[i] * x[i];
                step_forcing += dt * (src[i] - rad[i] * x[i]);
                let t = e_new / cap[i];
                match i % 3 {
                    0 => state.t_land_k[i / 3] = t,
                    1 => state.t_ocean_air_k[i / 3] = t,
                    _ => state.t_slab_k[i / 3] = t,
                }
            }
        }
        forcing_j += step_forcing;
        asr_sum += step_asr;
        olr_sum += (0..nd)
            .filter(|i| cap[*i] > 0.0 && i % 3 != 2)
            .map(|i| rad[i] * x[i] + c0v[i])
            .sum::<f64>();
        // Explicit Rossby-scaled atmospheric heat advection (conservative sweep).
        atm.apply(mesh, p, ops, state);
        // Gyre heat advection of the slab enthalpy.
        if ops.gyre.interior_vertices > 0 {
            for c in 0..n {
                slab_heat[c] = mesh.area_m2[c] * sea[c] * cm * state.t_slab_k[c];
            }
            gyre_sweep.apply(&mut slab_heat, &mesh.area_m2, &mut sweep_ws)?;
            for c in 0..n {
                if sea[c] > 0.0 {
                    state.t_slab_k[c] = slab_heat[c] / (mesh.area_m2[c] * sea[c] * cm);
                }
            }
        }
        // Overturning with exact deep exchange.
        if moc.basin_overturning_m3_s.iter().any(|&x| x > 0.0) {
            apply_overturning_heat(
                mesh,
                &moc,
                &sea,
                p.mixed_layer_m,
                &mut state.t_slab_k,
                &mut state.deep,
                dt,
            )?;
        }
        for (acc_b, v) in moc_sum.iter_mut().zip(&moc.basin_overturning_m3_s) {
            *acc_b += v / steps as f64;
        }
        // Freeze / melt (enthalpy exact).
        let lf = RHO_ICE * LATENT_FUSION;
        for c in 0..n {
            if sea[c] <= 0.0 {
                continue;
            }
            if state.t_slab_k[c] < p.freezing_k {
                state.sea_ice_m[c] += cm * (p.freezing_k - state.t_slab_k[c]) / lf;
                state.t_slab_k[c] = p.freezing_k;
            } else if state.sea_ice_m[c] > 0.0 && state.t_slab_k[c] > p.freezing_k {
                let melt = (cm * (state.t_slab_k[c] - p.freezing_k) / lf).min(state.sea_ice_m[c]);
                state.sea_ice_m[c] -= melt;
                state.t_slab_k[c] -= melt * lf / cm;
            }
        }
        acc.add(state, p, &insol);
        if (s + 1) % p.steps_per_month == 0 {
            out_months.push(acc.take(p.steps_per_month));
        }
    }
    let enthalpy_end = state.total_enthalpy(mesh, p);
    let rel_error = (enthalpy_end - enthalpy_start - forcing_j).abs() / enthalpy_start.abs();
    if rel_error > 1e-9 {
        return Err(DeepTimeError::conservation_violation(
            "climate.ebm",
            0,
            format!("annual energy identity broken: relative error {rel_error:e}"),
        ));
    }
    let annual_t_air_k: Vec<f64> = (0..n)
        .map(|c| out_months.t_air.iter().map(|m| m[c]).sum::<f64>() / 12.0)
        .collect();
    let global_mean_t_k = annual_t_air_k
        .iter()
        .zip(&mesh.area_m2)
        .map(|(t, a)| t * a)
        .sum::<f64>()
        / area_total;
    let norm = steps as f64 * area_total;
    Ok(AnnualClimate {
        monthly_t_air_k: out_months.t_air,
        monthly_t_land_k: out_months.t_land,
        monthly_sst_k: out_months.sst,
        monthly_ice_cover: out_months.ice,
        monthly_insolation_w_m2: out_months.insol,
        annual_t_air_k,
        global_asr_w_m2: asr_sum / norm,
        global_olr_w_m2: olr_sum / norm,
        global_mean_t_k,
        ice_fraction: ice_area_sum / norm,
        max_asr_w_m2: max_asr,
        ledger: EnergyLedger {
            enthalpy_start_j: enthalpy_start,
            enthalpy_end_j: enthalpy_end,
            forcing_j,
            rel_error,
        },
        basin_overturning_m3_s: moc_sum,
    })
}

/// Conservative upwind sweep of `beta_T c_a Q T_bar` (W) on the wind streamfunction fluxes;
/// each cell's net heat change is split between its air tiles in proportion to their areas.
/// The CFL sub-step count depends only on the shoreline, the winds and `dt`, so it is fixed
/// once per year together with the work vectors.
struct AtmosphereAdvection {
    substeps: usize,
    h: f64,
    tb: Vec<f64>,
    delta: Vec<f64>,
}

impl AtmosphereAdvection {
    fn new(mesh: &CubedSphere, p: &EbmParams, ops: &EbmOperators, land: &[f64], dt: f64) -> Self {
        let n = mesh.cell_count();
        let ca = p.c_air_j_m2_k;
        let mut courant = 0.0f64;
        for c in 0..n {
            let f = land[c];
            let inv = f / p.c_land_j_m2_k + (1.0 - f) / ca;
            courant = courant.max(dt * ca * ops.wind_out_rate[c] * inv / mesh.area_m2[c]);
        }
        let substeps = if courant == 0.0 {
            0
        } else {
            substeps_for(courant)
        };
        Self {
            substeps,
            h: if substeps > 0 {
                dt / substeps as f64
            } else {
                0.0
            },
            tb: vec![0.0; n],
            delta: vec![0.0; n],
        }
    }

    fn apply(
        &mut self,
        mesh: &CubedSphere,
        p: &EbmParams,
        ops: &EbmOperators,
        state: &mut EbmState,
    ) {
        let n = mesh.cell_count();
        let ca = p.c_air_j_m2_k;
        let h = self.h;
        for _ in 0..self.substeps {
            for c in 0..n {
                let f = state.land_frac[c];
                self.tb[c] = f * state.t_land_k[c] + (1.0 - f) * state.t_ocean_air_k[c];
            }
            self.delta.iter_mut().for_each(|d| *d = 0.0);
            for &(a, b, q) in &ops.wind_edges {
                let (a, b) = (a as usize, b as usize);
                let up = if q > 0.0 { self.tb[a] } else { self.tb[b] };
                let fl = h * ca * q * up;
                self.delta[a] -= fl;
                self.delta[b] += fl;
            }
            for c in 0..n {
                let f = state.land_frac[c];
                let ar = mesh.area_m2[c];
                if f > 0.0 {
                    state.t_land_k[c] += f * self.delta[c] / (ar * f * p.c_land_j_m2_k);
                }
                if f < 1.0 {
                    state.t_ocean_air_k[c] += (1.0 - f) * self.delta[c] / (ar * (1.0 - f) * ca);
                }
            }
        }
    }
}

#[derive(Default)]
struct MonthlyOut {
    t_air: Vec<Vec<f64>>,
    t_land: Vec<Vec<f64>>,
    sst: Vec<Vec<f64>>,
    ice: Vec<Vec<f64>>,
    insol: Vec<Vec<f64>>,
}

impl MonthlyOut {
    fn push(&mut self, m: [Vec<f64>; 5]) {
        let [a, b, c, d, e] = m;
        self.t_air.push(a);
        self.t_land.push(b);
        self.sst.push(c);
        self.ice.push(d);
        self.insol.push(e);
    }
}

struct MonthAccumulator {
    sums: [Vec<f64>; 5],
}

impl MonthAccumulator {
    fn new(n: usize) -> Self {
        Self {
            sums: std::array::from_fn(|_| vec![0.0; n]),
        }
    }

    fn add(&mut self, st: &EbmState, p: &EbmParams, insol: &[f64]) {
        for c in 0..st.land_frac.len() {
            let f = st.land_frac[c];
            self.sums[0][c] += f * st.t_land_k[c] + (1.0 - f) * st.t_ocean_air_k[c];
            self.sums[1][c] += st.t_land_k[c];
            self.sums[2][c] += st.t_slab_k[c];
            self.sums[3][c] += p.ice_cover(st.sea_ice_m[c]);
            self.sums[4][c] += insol[c];
        }
    }

    fn take(&mut self, k: usize) -> [Vec<f64>; 5] {
        let n = self.sums[0].len();
        std::array::from_fn(|i| {
            let v: Vec<f64> = self.sums[i].iter().map(|s| s / k as f64).collect();
            self.sums[i] = vec![0.0; n];
            v
        })
    }
}

/// Outcome of [`equilibrate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EquilibrationReport {
    pub years: usize,
    /// Largest change of the annual-mean air temperature in the last year (K).
    pub max_annual_change_k: f64,
    /// Global TOA imbalance of the last year (W m^-2).
    pub toa_imbalance_w_m2: f64,
    /// Whether both criteria were met (reported, never silently repaired).
    pub converged: bool,
}

/// Repeats annual cycles until the annual-mean temperature changes by less than `tol_k`
/// everywhere, or `max_years` is reached; the outcome is reported in the returned report.
#[allow(clippy::too_many_arguments)]
pub fn equilibrate(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    p: &EbmParams,
    surface: &EbmSurface,
    ops: &EbmOperators,
    state: &mut EbmState,
    forcing: &EbmForcing<'_>,
    max_years: usize,
    tol_k: f64,
) -> DeepTimeResult<(AnnualClimate, EquilibrationReport)> {
    if max_years == 0 {
        return Err(DeepTimeError::invalid_config(
            "equilibrate needs max_years >= 1",
        ));
    }
    let mut prev: Option<Vec<f64>> = None;
    let mut last = None;
    let mut report = EquilibrationReport {
        years: 0,
        max_annual_change_k: f64::INFINITY,
        toa_imbalance_w_m2: f64::INFINITY,
        converged: false,
    };
    for y in 1..=max_years {
        let clim = run_year(mesh, planet, p, surface, ops, state, forcing)?;
        let change = prev.as_ref().map_or(f64::INFINITY, |pv| {
            pv.iter()
                .zip(&clim.annual_t_air_k)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max)
        });
        report = EquilibrationReport {
            years: y,
            max_annual_change_k: change,
            toa_imbalance_w_m2: clim.global_asr_w_m2 - clim.global_olr_w_m2,
            converged: change < tol_k,
        };
        prev = Some(clim.annual_t_air_k.clone());
        last = Some(clim);
        if report.converged {
            break;
        }
    }
    match last {
        Some(c) => Ok((c, report)),
        None => Err(DeepTimeError::invalid_config("equilibrate ran no years")),
    }
}
