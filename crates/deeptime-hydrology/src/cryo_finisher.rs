// SPDX-License-Identifier: MPL-2.0
//! Glaciers, fjords, ice-dammed outburst megafloods and the Recent-Epoch kyr Finisher clock.
//!
//! # Glaciers (Spec 04 F.1, F.3, F.5)
//! Positive-degree-day surface mass balance (Calov and Greve 2005 PDD integral, monthly
//! sinusoidal cycle, lapse rate, snow ramp, sublimation capped at accumulation) with a
//! nucleation threshold for ice-free cells; shallow-ice flow `q = -Gamma H^5 |grad s|^2 grad s`
//! on primal edges (explicit, sub-cycled at its stability bound, positivity-limited); sliding
//! `u_s = f_s u` and abrasion/plucking erosion `E = K_g u_s^l` on grounded ice only. There is NO
//! elevation cap of any kind (Decision D-04): summits are lowered only by the erosion law, and a
//! trough deepens below sea level only while its ice stays grounded (ice that floats is calved,
//! so the grounding limit `d <= rho_i / rho_w H` emerges). Fjords are cells that were land,
//! were glacially eroded, and are now open sea and ice-free.
//!
//! # Megafloods (Spec 03 2.8)
//! A lake whose sill cell is ice-covered is ice-dammed; it fails by flotation when
//! `rho_w (z_L - b_dam) > rho_i H_dam`. The drained volume follows from the lake hypsometry,
//! the peak from the instantaneous-breach bound `Q_p = eta (8/27) sqrt(g) H_d^1.5 W_b`, the
//! duration from a triangular hydrograph `T = 2 V / Q_p`, and incision along the flood path from
//! the excess-shear plucking law `E = k_p (tau_b - tau_c)_+^a T`. Strongly scoured reaches
//! become scabland and spawn joint-controlled cataract knickpoints.
//!
//! # Finisher clock
//! `FinisherClock` advances the last 2 to 3 Myr at 5 to 20 kyr steps under a `FinisherForcing`
//! (prescribed Milankovitch curve now, the M3 climate later). Each step: glaciers, ice booked
//! into the single freshwater inventory, pure sea-level solve against the frozen unloaded bed,
//! calving of floating ice, routing with lakes/playas, megaflood checks, evaporites, FastScape,
//! knickpoints, escarpments and lowstand exposure integrals.

use crate::fluvial::{FluvialInputs, FluvialSolver, HydraulicGeometry, StreamPowerParams};
use crate::grid::{HydroGrid, NO_CELL, kahan_sum};
use crate::knickpoints::{
    EscarpmentFront, KnickpointCause, KnickpointEnv, KnickpointStore, ReachNetwork, RetreatLaw,
};
use crate::routing::{Drainage, LakeKind, RoutingInputs, RoutingParams, route};
use crate::water_budget::{
    FreshwaterInventory, Reservoir, SeaLevelBaseline, SeaLevelState, solve_sea_level,
};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode, StableId};
use serde::{Deserialize, Serialize};

const DAYS_PER_MONTH: f64 = 365.25 / 12.0;
const SECONDS_PER_YEAR: f64 = 365.25 * 86_400.0;

/// Calibrated cold-temperate / sub-polar effective Glen rate factor `A` at approximately -5 C
/// (`9.3e-25 Pa^-3 s^-1`, Cuffey and Paterson 2010 Table 3.4), expressed in `Pa^-3 yr^-1`.
/// Using colder effective ice instead of isothermal 0 C ice (`2.4e-24 Pa^-3 s^-1`) prevents
/// high coastal mountain ranges from being eroded below sea level within ~1.2 Myr while preserving
/// physically grounded fjord incision over the full 2.6 Myr Pleistocene Finisher (Decision D-04).
pub const DEFAULT_GLEN_RATE_FACTOR_PA3_YR: f64 = 9.3e-25 * SECONDS_PER_YEAR;
/// Calibrated alpine/sub-polar basal sliding share `f_s` of depth-averaged SIA velocity
/// (lower end of Spec 04 F.3's 0.3 to 0.9 temperate range).
pub const DEFAULT_SLIDING_FRACTION: f64 = 0.30;
/// Default net mass balance required to nucleate ice on an ice-free cell (`A_nuc`, m w.e./yr).
pub const DEFAULT_NUCLEATION_M_YR: f64 = 0.15;
/// Default net mass balance required for an established ice cover to persist (`A_min`, m w.e./yr).
/// Spec 04 F.2 hysteresis: Dry Valleys (~3 to 50 mm w.e./yr) stay ice-free below `A_nuc`, while
/// Dome Fuji (~27 mm w.e./yr) persists above `A_min`.
pub const DEFAULT_PERSISTENCE_M_YR: f64 = 0.025;
/// Default minimum ice thickness (m) considered an established ice cover for `A_min` hysteresis,
/// preventing microscopic outflow fringes from flipping an ice-free arid cell into persistence.
pub const DEFAULT_PERSISTENCE_MIN_THICKNESS_M: f64 = 1.0;
/// Default minimum ice-dam height and impounded head `H_d` (m) required for a discrete outburst
/// megaflood event (filters out sub-meter numerical ice-rim ripples).
pub const DEFAULT_MIN_OUTBURST_DAM_M: f64 = 20.0;
/// Default minimum drained lake volume (m^3) required for a discrete outburst megaflood (0.1 km^3).
pub const DEFAULT_MIN_OUTBURST_VOLUME_M3: f64 = 1.0e8;
/// Default ice-dam breach efficiency `eta <= 1` (partial mechanical / tunnel-enlargement breach
/// below the instantaneous Ritter dam-disappearance upper bound).
pub const DEFAULT_BREACH_EFFICIENCY: f64 = 0.45;
/// Default ice-dam breach width `W_b` (m), calibrated to Lake Missoula (~1.2 km).
pub const DEFAULT_BREACH_WIDTH_M: f64 = 1_200.0;

fn default_persistence_m_yr() -> f64 {
    DEFAULT_PERSISTENCE_M_YR
}

fn default_persistence_min_thickness_m() -> f64 {
    DEFAULT_PERSISTENCE_MIN_THICKNESS_M
}

fn default_min_outburst_dam_m() -> f64 {
    DEFAULT_MIN_OUTBURST_DAM_M
}

fn default_min_outburst_volume_m3() -> f64 {
    DEFAULT_MIN_OUTBURST_VOLUME_M3
}

/// Complementary error function (Numerical Recipes `erfcc`, fractional error < 1.2e-7).
pub fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let ans = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0.0 { ans } else { 2.0 - ans }
}

/// Expected positive degrees per day for mean `t_c` and daily spread `sigma` (Calov and Greve
/// 2005).
pub fn positive_degree_days(t_c: f64, sigma_k: f64) -> f64 {
    sigma_k / (2.0 * std::f64::consts::PI).sqrt() * (-t_c * t_c / (2.0 * sigma_k * sigma_k)).exp()
        + 0.5 * t_c * erfc(-t_c / (std::f64::consts::SQRT_2 * sigma_k))
}

/// Glacier physics parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlacierParams {
    /// Atmospheric lapse rate (K/m).
    pub lapse_rate_k_m: f64,
    /// Daily temperature spread for the PDD integral (K).
    pub pdd_sigma_k: f64,
    /// Ice degree-day factor (m water equivalent per K per day).
    pub degree_day_factor_m_k_day: f64,
    /// Rain/snow ramp: all snow below 0 C, all rain above this (C).
    pub rain_threshold_c: f64,
    /// Sublimation and wind scour ceiling (m w.e./yr), capped at accumulation.
    pub sublimation_m_yr: f64,
    /// Net balance needed to nucleate ice on an ice-free cell (`A_nuc`, m w.e./yr).
    pub nucleation_m_yr: f64,
    /// Net balance needed for an established ice cover to persist (`A_min`, m w.e./yr).
    /// Must satisfy `0 <= persistence_m_yr <= nucleation_m_yr` (Spec 04 F.2 hysteresis).
    #[serde(default = "default_persistence_m_yr")]
    pub persistence_m_yr: f64,
    /// Minimum ice thickness (m) considered an established ice cover for `A_min` persistence.
    #[serde(default = "default_persistence_min_thickness_m")]
    pub persistence_min_thickness_m: f64,
    /// Glen rate factor `A` (Pa^-3 yr^-1), exponent 3.
    pub glen_rate_factor: f64,
    /// Sliding share of the depth-averaged velocity `f_s`.
    pub sliding_fraction: f64,
    /// Erosion law `E = K_g u_s^l` (one published pair, never mixed).
    pub erosion_k: f64,
    pub erosion_exponent: f64,
    pub ice_density_kg_m3: f64,
    pub water_density_kg_m3: f64,
    pub gravity_m_s2: f64,
    /// Interval at which the mass balance is re-evaluated against the evolving surface (yr).
    pub mass_balance_interval_yr: f64,
    /// Numerical substep bound per call; reaching it is an explicit error.
    pub max_substeps: u32,
}

impl Default for GlacierParams {
    fn default() -> Self {
        Self {
            lapse_rate_k_m: 0.0065,
            pdd_sigma_k: 4.5,
            degree_day_factor_m_k_day: 0.008,
            rain_threshold_c: 2.0,
            sublimation_m_yr: 0.02,
            nucleation_m_yr: DEFAULT_NUCLEATION_M_YR,
            persistence_m_yr: DEFAULT_PERSISTENCE_M_YR,
            persistence_min_thickness_m: DEFAULT_PERSISTENCE_MIN_THICKNESS_M,
            glen_rate_factor: DEFAULT_GLEN_RATE_FACTOR_PA3_YR,
            sliding_fraction: DEFAULT_SLIDING_FRACTION,
            erosion_k: 2.7e-7,
            erosion_exponent: 2.02,
            ice_density_kg_m3: 917.0,
            water_density_kg_m3: 1028.0,
            gravity_m_s2: 9.81,
            mass_balance_interval_yr: 500.0,
            max_substeps: 400_000,
        }
    }
}

impl GlacierParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.lapse_rate_k_m.is_finite() && self.lapse_rate_k_m >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier lapse_rate_k_m must be finite and >= 0",
            ));
        }
        if !(self.pdd_sigma_k.is_finite() && self.pdd_sigma_k > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier pdd_sigma_k must be finite and > 0",
            ));
        }
        if !(self.degree_day_factor_m_k_day.is_finite() && self.degree_day_factor_m_k_day >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier degree_day_factor_m_k_day must be finite and >= 0",
            ));
        }
        if !(self.rain_threshold_c.is_finite() && self.rain_threshold_c > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier rain_threshold_c must be finite and > 0",
            ));
        }
        if !(self.sublimation_m_yr.is_finite() && self.sublimation_m_yr >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier sublimation_m_yr must be finite and >= 0",
            ));
        }
        if !(self.nucleation_m_yr.is_finite() && self.nucleation_m_yr >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier nucleation_m_yr must be finite and >= 0",
            ));
        }
        if !(self.persistence_m_yr.is_finite() && self.persistence_m_yr >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier persistence_m_yr must be finite and >= 0",
            ));
        }
        if self.persistence_m_yr > self.nucleation_m_yr {
            return Err(DeepTimeError::invalid_config(format!(
                "glacier persistence_m_yr ({}) must not exceed nucleation_m_yr ({})",
                self.persistence_m_yr, self.nucleation_m_yr
            )));
        }
        if !(self.persistence_min_thickness_m.is_finite()
            && self.persistence_min_thickness_m >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "glacier persistence_min_thickness_m must be finite and >= 0",
            ));
        }
        if !(self.glen_rate_factor.is_finite() && self.glen_rate_factor > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier glen_rate_factor must be finite and > 0",
            ));
        }
        if !(self.sliding_fraction.is_finite() && (0.0..=1.0).contains(&self.sliding_fraction)) {
            return Err(DeepTimeError::invalid_config(
                "glacier sliding_fraction must lie in [0, 1]",
            ));
        }
        if !(self.erosion_k.is_finite()
            && self.erosion_k >= 0.0
            && self.erosion_exponent.is_finite()
            && self.erosion_exponent >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "glacier erosion parameters must be finite and >= 0",
            ));
        }
        if !(self.ice_density_kg_m3.is_finite()
            && self.ice_density_kg_m3 > 0.0
            && self.water_density_kg_m3.is_finite()
            && self.water_density_kg_m3 > 0.0
            && self.gravity_m_s2.is_finite()
            && self.gravity_m_s2 > 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "glacier densities and gravity must be finite and > 0",
            ));
        }
        if !(self.mass_balance_interval_yr.is_finite() && self.mass_balance_interval_yr > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "glacier mass_balance_interval_yr must be finite and > 0",
            ));
        }
        if self.max_substeps == 0 {
            return Err(DeepTimeError::invalid_config(
                "glacier max_substeps must be > 0",
            ));
        }
        Ok(())
    }
}

/// Monthly-cycle surface mass balance at a surface whose mean annual temperature is `t_c`.
pub fn surface_mass_balance_m_we(
    p: &GlacierParams,
    t_annual_c: f64,
    seasonal_amplitude_k: f64,
    precip_m_yr: f64,
) -> f64 {
    let mut acc = 0.0;
    let mut pdd = 0.0;
    for m in 0..12 {
        let phase = 2.0 * std::f64::consts::PI * (m as f64 + 0.5) / 12.0;
        let t = t_annual_c + seasonal_amplitude_k * phase.cos();
        let snow = ((p.rain_threshold_c - t) / p.rain_threshold_c).clamp(0.0, 1.0);
        acc += precip_m_yr / 12.0 * snow;
        pdd += positive_degree_days(t, p.pdd_sigma_k) * DAYS_PER_MONTH;
    }
    acc - p.sublimation_m_yr.min(acc) - p.degree_day_factor_m_k_day * pdd
}

/// Glacier state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IceSheet {
    pub thickness_m: Vec<f64>,
    /// Step-mean sliding velocity (m/yr).
    pub sliding_velocity_m_yr: Vec<f64>,
    /// Cumulative glacial erosion (m).
    pub glacial_erosion_m: Vec<f64>,
    cell_edges: Vec<Vec<u32>>,
}

/// Climate seen by the glaciers this step.
#[derive(Clone, Copy, Debug)]
pub struct GlacierInputs<'a> {
    /// Sea-level mean annual temperature including the forcing anomaly (C).
    pub temperature_sl_c: &'a [f64],
    pub seasonal_amplitude_k: &'a [f64],
    pub precip_m_yr: &'a [f64],
    pub sea_level_m: f64,
}

/// Glacier step bookkeeping.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlacierReport {
    pub substeps: u32,
    /// Ice removed by calving where it floated (m^3 of ice).
    pub calved_m3: f64,
    /// Rock eroded by sliding (m^3).
    pub eroded_rock_m3: f64,
    pub max_sliding_m_yr: f64,
}

impl IceSheet {
    pub fn new(grid: &HydroGrid) -> Self {
        let n = grid.cell_count();
        let mut cell_edges = vec![Vec::new(); n];
        for (e, &(a, b, _, _)) in grid.edges.iter().enumerate() {
            cell_edges[a as usize].push(e as u32);
            cell_edges[b as usize].push(e as u32);
        }
        Self {
            thickness_m: vec![0.0; n],
            sliding_velocity_m_yr: vec![0.0; n],
            glacial_erosion_m: vec![0.0; n],
            cell_edges,
        }
    }

    pub fn volume_m3(&self, grid: &HydroGrid) -> f64 {
        kahan_sum(
            self.thickness_m
                .iter()
                .zip(&grid.area_m2)
                .map(|(h, a)| h * a),
        )
    }

    fn floats(p: &GlacierParams, h: f64, bed: f64, sea_level: f64) -> bool {
        p.ice_density_kg_m3 * h < p.water_density_kg_m3 * (sea_level - bed)
    }

    /// Advances ice over `dt_yr`, eroding `bed_m` under sliding grounded ice.
    pub fn step(
        &mut self,
        grid: &HydroGrid,
        p: &GlacierParams,
        inputs: &GlacierInputs<'_>,
        bed_m: &mut [f64],
        dt_yr: f64,
    ) -> DeepTimeResult<GlacierReport> {
        let n = grid.cell_count();
        p.validate()?;
        grid.check_field("glacier.bed_m", bed_m)?;
        let rho_g = p.ice_density_kg_m3 * p.gravity_m_s2;
        let gamma = 2.0 * p.glen_rate_factor * rho_g.powi(3) / 5.0;
        let ice_per_we = p.water_density_kg_m3 / p.ice_density_kg_m3;
        let mut report = GlacierReport {
            substeps: 0,
            calved_m3: 0.0,
            eroded_rock_m3: 0.0,
            max_sliding_m_yr: 0.0,
        };
        let mut speed_time = vec![0.0; n];
        let mut balance = vec![0.0; n];
        let mut t = 0.0;
        let mut next_mb = 0.0;
        let mut edge_mark = vec![false; grid.edges.len()];
        let mut active: Vec<u32> = Vec::new();
        let mut flux = Vec::new();
        let mut out = vec![0.0; n];
        while t < dt_yr {
            if t >= next_mb {
                for c in 0..n {
                    let h = self.thickness_m[c];
                    let floating = Self::floats(p, h, bed_m[c], inputs.sea_level_m);
                    if bed_m[c] < inputs.sea_level_m && (h == 0.0 || floating) {
                        balance[c] = 0.0;
                        continue;
                    }
                    let z = bed_m[c] + h;
                    let ta = inputs.temperature_sl_c[c] - p.lapse_rate_k_m * z;
                    let b = surface_mass_balance_m_we(
                        p,
                        ta,
                        inputs.seasonal_amplitude_k[c],
                        inputs.precip_m_yr[c],
                    );
                    let established = h > 0.0 && h >= p.persistence_min_thickness_m;
                    balance[c] = if established {
                        if b >= p.persistence_m_yr {
                            b * ice_per_we
                        } else {
                            (b - p.persistence_m_yr) * ice_per_we
                        }
                    } else if b >= p.nucleation_m_yr {
                        b * ice_per_we
                    } else if h > 0.0 && b < p.persistence_m_yr {
                        (b - p.persistence_m_yr) * ice_per_we
                    } else {
                        0.0
                    };
                }
                next_mb += p.mass_balance_interval_yr;
            }
            report.substeps += 1;
            if report.substeps > p.max_substeps {
                return Err(DeepTimeError::new(
                    ErrorCode::NumericalDivergence,
                    format!("ice flow needed more than {} substeps", p.max_substeps),
                ));
            }
            // Active edges: touching an ice-covered cell.
            for &e in &active {
                edge_mark[e as usize] = false;
            }
            active.clear();
            for c in 0..n {
                if self.thickness_m[c] > 0.0 {
                    for &e in &self.cell_edges[c] {
                        if !edge_mark[e as usize] {
                            edge_mark[e as usize] = true;
                            active.push(e);
                        }
                    }
                }
            }
            // Fluxes and the explicit stability bound.
            flux.clear();
            let mut max_rate: f64 = 0.0;
            for &e in &active {
                let (a, b, len, dist) = grid.edges[e as usize];
                let (ai, bi) = (a as usize, b as usize);
                let sa = bed_m[ai] + self.thickness_m[ai];
                let sb = bed_m[bi] + self.thickness_m[bi];
                let (up, down) = if sa >= sb { (ai, bi) } else { (bi, ai) };
                let hup = self.thickness_m[up];
                if hup <= 0.0 {
                    continue;
                }
                let g = (sa - sb).abs() / dist;
                let diff = gamma * hup.powi(5) * g * g;
                let q = diff * g * len; // m^3/yr
                flux.push((up as u32, down as u32, q, len));
                let r = diff * len / dist;
                max_rate = max_rate
                    .max(r / grid.area_m2[up])
                    .max(r / grid.area_m2[down]);
            }
            let stable = if max_rate > 0.0 {
                0.2 / max_rate
            } else {
                f64::INFINITY
            };
            let sub = stable.min(dt_yr - t).min((next_mb - t).max(1e-9));
            // Positivity limiter on outflow.
            for &(u, _, _, _) in &flux {
                out[u as usize] = 0.0;
            }
            for &(u, _, q, _) in &flux {
                out[u as usize] += q * sub;
            }
            let mut dh = vec![0.0; n];
            let mut vel = vec![0.0; n];
            for &(u, d, q, len) in &flux {
                let (ui, di) = (u as usize, d as usize);
                let avail = self.thickness_m[ui] * grid.area_m2[ui];
                let scale = if out[ui] > avail {
                    avail / out[ui]
                } else {
                    1.0
                };
                let v = q * sub * scale;
                dh[ui] -= v / grid.area_m2[ui];
                dh[di] += v / grid.area_m2[di];
                // SIA depth-averaged speed of the cell's own outflowing ice,
                // `q / (len H) = Gamma H^4 |grad s|^3` (m/yr). Deep, flat-surfaced ice in an
                // overdeepening moves slowly, so trough erosion limits itself without any cap.
                let speed = q * scale / (len * self.thickness_m[ui]);
                vel[ui] = f64::max(vel[ui], speed);
            }
            for c in 0..n {
                let h_old = self.thickness_m[c];
                // Sliding erosion where the ice is grounded during this substep.
                if h_old > 0.0 && !Self::floats(p, h_old, bed_m[c], inputs.sea_level_m) {
                    speed_time[c] += vel[c] * sub;
                    let us = p.sliding_fraction * vel[c];
                    let e = p.erosion_k * us.powf(p.erosion_exponent) * sub;
                    bed_m[c] -= e;
                    self.glacial_erosion_m[c] += e;
                    report.eroded_rock_m3 += e * grid.area_m2[c];
                }
                // Ablation removes at most the ice present (mass is booked from the field).
                let mut h = (h_old + dh[c] + balance[c] * sub).max(0.0);
                if h > 0.0 && Self::floats(p, h, bed_m[c], inputs.sea_level_m) {
                    report.calved_m3 += h * grid.area_m2[c];
                    h = 0.0;
                }
                self.thickness_m[c] = h;
            }
            t += sub;
        }
        for (c, st) in speed_time.iter().enumerate() {
            self.sliding_velocity_m_yr[c] = p.sliding_fraction * st / dt_yr;
            report.max_sliding_m_yr = report.max_sliding_m_yr.max(self.sliding_velocity_m_yr[c]);
        }
        Ok(report)
    }
}

/// Outburst-flood parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MegafloodParams {
    /// Breach efficiency `eta <= 1`.
    pub breach_efficiency: f64,
    /// Breach width `W_b` (m).
    pub breach_width_m: f64,
    /// Plucking coefficient `k_p` (m s^-1 Pa^-a).
    pub plucking_k: f64,
    pub plucking_exponent: f64,
    /// Plucking threshold shear stress (Pa).
    pub critical_shear_pa: f64,
    /// Unit stream power marking coulee-forming scour (W/m^2).
    pub critical_stream_power_w_m2: f64,
    pub geometry: HydraulicGeometry,
    /// Minimum incision per event that leaves a cataract (m).
    pub cataract_min_m: f64,
    /// Retreat law for spawned cataracts (joint-controlled plucking).
    pub cataract_law: RetreatLaw,
    /// Minimum ice-dam thickness and drained water head `H_d` (m) required to trigger a
    /// discrete outburst flood event (filters out sub-meter numerical ice-rim ripples).
    #[serde(default = "default_min_outburst_dam_m")]
    pub min_outburst_dam_m: f64,
    /// Minimum drained lake volume (m^3) required to record a discrete outburst flood event.
    #[serde(default = "default_min_outburst_volume_m3")]
    pub min_outburst_volume_m3: f64,
}

impl Default for MegafloodParams {
    fn default() -> Self {
        Self {
            breach_efficiency: DEFAULT_BREACH_EFFICIENCY,
            breach_width_m: DEFAULT_BREACH_WIDTH_M,
            plucking_k: 5e-13,
            plucking_exponent: 1.5,
            critical_shear_pa: 1000.0,
            critical_stream_power_w_m2: 100.0,
            geometry: HydraulicGeometry {
                width_coeff: 4.0,
                width_exp: 0.5,
                depth_coeff: 0.27,
                depth_exp: 0.4,
            },
            cataract_min_m: 5.0,
            cataract_law: RetreatLaw::JointControlled {
                v0_m_yr: 0.05,
                p0_w_m: 1.0e6,
                beta: 2.0,
                joint_spacing_m: 2.0,
                ref_spacing_m: 2.0,
            },
            min_outburst_dam_m: DEFAULT_MIN_OUTBURST_DAM_M,
            min_outburst_volume_m3: DEFAULT_MIN_OUTBURST_VOLUME_M3,
        }
    }
}

impl MegafloodParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.breach_efficiency.is_finite() && (0.0..=1.0).contains(&self.breach_efficiency)) {
            return Err(DeepTimeError::invalid_config(
                "megaflood breach_efficiency must lie in [0, 1]",
            ));
        }
        if !(self.breach_width_m.is_finite() && self.breach_width_m > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "megaflood breach_width_m must be finite and > 0",
            ));
        }
        if !(self.plucking_k.is_finite()
            && self.plucking_k >= 0.0
            && self.plucking_exponent.is_finite()
            && self.plucking_exponent >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "megaflood plucking parameters must be finite and >= 0",
            ));
        }
        if !(self.critical_shear_pa.is_finite()
            && self.critical_shear_pa >= 0.0
            && self.critical_stream_power_w_m2.is_finite()
            && self.critical_stream_power_w_m2 >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "megaflood thresholds must be finite and >= 0",
            ));
        }
        if !(self.cataract_min_m.is_finite() && self.cataract_min_m >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "megaflood cataract_min_m must be finite and >= 0",
            ));
        }
        if !(self.min_outburst_dam_m.is_finite() && self.min_outburst_dam_m >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "megaflood min_outburst_dam_m must be finite and >= 0",
            ));
        }
        if !(self.min_outburst_volume_m3.is_finite() && self.min_outburst_volume_m3 >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "megaflood min_outburst_volume_m3 must be finite and >= 0",
            ));
        }
        Ok(())
    }
}

/// Combined calibrated cryosphere and outburst-flood parameter bundle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CryoParams {
    pub glacier: GlacierParams,
    pub megaflood: MegafloodParams,
}

impl CryoParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        self.glacier.validate()?;
        self.megaflood.validate()?;
        Ok(())
    }
}

/// One recorded outburst-flood cluster.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MegafloodEvent {
    pub id: StableId,
    pub time_yr: f64,
    pub lake_pit: u32,
    pub dam_cell: u32,
    pub volume_m3: f64,
    pub dam_height_m: f64,
    pub peak_discharge_m3_s: f64,
    pub duration_s: f64,
    /// Floods represented by this step (refill-limited).
    pub recurrence: u32,
    pub path: Vec<u32>,
    pub eroded_m: Vec<f64>,
    pub max_stream_power_w_m2: f64,
}

/// One lowstand/highstand curve and climate anomaly sample.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForcingSample {
    pub temperature_anomaly_k: f64,
    pub precipitation_factor: f64,
    /// Grounded ice held outside the resolved glaciers (unresolved ice sheets), kg.
    pub far_field_ice_kg: f64,
}

/// Climate driver of the finisher (prescribed curve in M2, the M3 climate later).
pub trait FinisherForcing {
    fn sample(&self, time_yr: f64) -> DeepTimeResult<ForcingSample>;
}

/// One orbital cycle of the prescribed curve.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrbitalCycle {
    pub period_yr: f64,
    pub amplitude_k: f64,
    pub phase_rad: f64,
}

/// Prescribed Milankovitch temperature curve with far-field ice growing in cold phases.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrescribedMilankovitch {
    pub mean_anomaly_k: f64,
    pub cycles: Vec<OrbitalCycle>,
    /// Fractional precipitation change per K of anomaly.
    pub precipitation_per_k: f64,
    /// Far-field grounded ice per K of cooling below zero anomaly (kg/K).
    pub far_field_ice_per_k_kg: f64,
}

impl FinisherForcing for PrescribedMilankovitch {
    fn sample(&self, time_yr: f64) -> DeepTimeResult<ForcingSample> {
        let dt: f64 = self.mean_anomaly_k
            + self
                .cycles
                .iter()
                .map(|c| {
                    c.amplitude_k
                        * (2.0 * std::f64::consts::PI * time_yr / c.period_yr + c.phase_rad).cos()
                })
                .sum::<f64>();
        let pf = 1.0 + self.precipitation_per_k * dt;
        if pf.is_nan() || pf <= 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "precipitation factor {pf} <= 0 at t = {time_yr}"
            )));
        }
        Ok(ForcingSample {
            temperature_anomaly_k: dt,
            precipitation_factor: pf,
            far_field_ice_kg: self.far_field_ice_per_k_kg * (-dt).max(0.0),
        })
    }
}

/// Base climate fields of the finisher (per cell, before the forcing anomaly).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinisherClimate {
    pub temperature_sl_c: Vec<f64>,
    pub seasonal_amplitude_k: Vec<f64>,
    pub precip_m_yr: Vec<f64>,
    /// Fraction of liquid precipitation that runs off.
    pub runoff_ratio: Vec<f64>,
    pub lake_evaporation_m_yr: Vec<f64>,
    pub solute_kg_m3: Vec<f64>,
    pub uplift_m_yr: Vec<f64>,
}

/// Finisher configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinisherConfig {
    pub seed: u64,
    /// Start time (yr, negative before present).
    pub start_time_yr: f64,
    pub duration_yr: f64,
    /// Step length, 5 to 20 kyr.
    pub step_yr: f64,
    pub glacier: GlacierParams,
    pub stream_power: StreamPowerParams,
    pub routing: RoutingParams,
    pub megaflood: MegafloodParams,
    pub knickpoint_env: KnickpointEnv,
    /// Glacial erosion that marks a trough (m) for the fjord classification.
    pub fjord_min_erosion_m: f64,
}

impl FinisherConfig {
    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(5_000.0..=20_000.0).contains(&self.step_yr) {
            return Err(DeepTimeError::invalid_config(format!(
                "finisher step {} yr outside the 5 to 20 kyr kyr-clock range",
                self.step_yr
            )));
        }
        if !(self.duration_yr > 0.0 && self.duration_yr.is_finite()) {
            return Err(DeepTimeError::invalid_config(
                "finisher duration must be > 0",
            ));
        }
        self.glacier.validate()?;
        self.stream_power.validate()?;
        self.routing.validate()?;
        self.megaflood.validate()?;
        Ok(())
    }
}

/// Evolving finisher state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FinisherState {
    pub time_yr: f64,
    /// Rock surface with no water or ice load (the frozen-baseline field).
    pub baseline: SeaLevelBaseline,
    pub inventory: FreshwaterInventory,
    pub ice: IceSheet,
    pub sea: SeaLevelState,
    /// Loaded rock surface at the start of the run.
    pub initial_bed_m: Vec<f64>,
    pub initial_ocean: Vec<bool>,
    pub evaporite_thickness_m: Vec<f64>,
    pub scabland_intensity: Vec<f64>,
    pub megaflood_incision_m: Vec<f64>,
    /// Time each cell spent subaerially exposed (yr).
    pub exposed_yr: Vec<f64>,
    /// Time each cell spent under the sea (yr).
    pub submerged_yr: Vec<f64>,
    pub min_sea_level_m: f64,
    pub max_sea_level_m: f64,
    pub previous_receiver: Option<Vec<u32>>,
    pub previous_network: Option<ReachNetwork>,
    pub knickpoints: KnickpointStore,
    pub escarpments: Vec<EscarpmentFront>,
    pub megafloods: Vec<MegafloodEvent>,
    pub far_field_ice_kg: f64,
    pub sea_level_history_m: Vec<(f64, f64)>,
    pub last_drainage: Option<Drainage>,
}

impl FinisherState {
    /// Starts a finisher on an unloaded rock surface with `ocean_mass_kg` of liquid ocean.
    pub fn new(
        grid: &HydroGrid,
        baseline: SeaLevelBaseline,
        ocean_mass_kg: f64,
        start_time_yr: f64,
    ) -> DeepTimeResult<Self> {
        let n = grid.cell_count();
        let inventory = FreshwaterInventory::new(ocean_mass_kg)?;
        let ice = IceSheet::new(grid);
        let sea = solve_sea_level(grid, &baseline, &ice.thickness_m, &inventory)?;
        Ok(Self {
            time_yr: start_time_yr,
            initial_bed_m: sea.bed_m.clone(),
            initial_ocean: sea.ocean.clone(),
            baseline,
            inventory,
            ice,
            min_sea_level_m: sea.sea_level_m,
            max_sea_level_m: sea.sea_level_m,
            sea,
            evaporite_thickness_m: vec![0.0; n],
            scabland_intensity: vec![0.0; n],
            megaflood_incision_m: vec![0.0; n],
            exposed_yr: vec![0.0; n],
            submerged_yr: vec![0.0; n],
            previous_receiver: None,
            previous_network: None,
            knickpoints: KnickpointStore::default(),
            escarpments: Vec::new(),
            megafloods: Vec::new(),
            far_field_ice_kg: 0.0,
            sea_level_history_m: Vec::new(),
            last_drainage: None,
        })
    }

    /// Cells that were land at the start, were glacially eroded, and are now ice-free open sea.
    pub fn drowned_fjord_cells(&self, min_erosion_m: f64) -> Vec<u32> {
        (0..self.sea.ocean.len())
            .filter(|&c| {
                !self.initial_ocean[c]
                    && self.sea.ocean[c]
                    && self.ice.thickness_m[c] == 0.0
                    && self.ice.glacial_erosion_m[c] >= min_erosion_m
            })
            .map(|c| c as u32)
            .collect()
    }
}

/// Per-step finisher record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinisherStepReport {
    pub time_yr: f64,
    pub forcing: ForcingSample,
    pub sea_level_m: f64,
    pub ice_volume_m3: f64,
    pub lakes: usize,
    pub playas: usize,
    pub megafloods: usize,
    pub fluvial_substeps: u32,
    pub glacier_substeps: u32,
    pub water_closure_rel: f64,
}

/// The Recent-Epoch kyr Finisher clock.
pub struct FinisherClock<'a> {
    pub grid: &'a HydroGrid,
    pub config: FinisherConfig,
    pub climate: FinisherClimate,
    pub forcing: &'a dyn FinisherForcing,
}

impl<'a> FinisherClock<'a> {
    pub fn new(
        grid: &'a HydroGrid,
        config: FinisherConfig,
        climate: FinisherClimate,
        forcing: &'a dyn FinisherForcing,
    ) -> DeepTimeResult<Self> {
        config.validate()?;
        for (name, f) in [
            ("temperature_sl_c", &climate.temperature_sl_c),
            ("seasonal_amplitude_k", &climate.seasonal_amplitude_k),
            ("precip_m_yr", &climate.precip_m_yr),
            ("runoff_ratio", &climate.runoff_ratio),
            ("lake_evaporation_m_yr", &climate.lake_evaporation_m_yr),
            ("solute_kg_m3", &climate.solute_kg_m3),
            ("uplift_m_yr", &climate.uplift_m_yr),
        ] {
            grid.check_field(name, f)?;
        }
        Ok(Self {
            grid,
            config,
            climate,
            forcing,
        })
    }

    /// Number of steps for the configured duration.
    pub fn step_count(&self) -> usize {
        (self.config.duration_yr / self.config.step_yr).round() as usize
    }

    /// Books the resolved ice field plus far-field ice into the inventory, solves sea level,
    /// calves floating ice, and re-solves.
    fn solve_water(&self, state: &mut FinisherState) -> DeepTimeResult<()> {
        let grid = self.grid;
        let rho_i = self.config.glacier.ice_density_kg_m3;
        let resolved = rho_i * state.ice.volume_m3(grid);
        state
            .inventory
            .apply_ice_split(resolved + state.far_field_ice_kg, 0.0)?;
        let mut sea = solve_sea_level(
            grid,
            &state.baseline,
            &state.ice.thickness_m,
            &state.inventory,
        )?;
        let mut calved = false;
        for c in 0..grid.cell_count() {
            if sea.ocean[c] && state.ice.thickness_m[c] > 0.0 {
                state.ice.thickness_m[c] = 0.0;
                calved = true;
            }
        }
        if calved {
            let resolved = rho_i * state.ice.volume_m3(grid);
            state
                .inventory
                .apply_ice_split(resolved + state.far_field_ice_kg, 0.0)?;
            sea = solve_sea_level(
                grid,
                &state.baseline,
                &state.ice.thickness_m,
                &state.inventory,
            )?;
        }
        state.sea = sea;
        Ok(())
    }

    /// Advances one finisher step.
    pub fn step(&self, state: &mut FinisherState) -> DeepTimeResult<FinisherStepReport> {
        let grid = self.grid;
        let n = grid.cell_count();
        let cfg = &self.config;
        let dt = cfg.step_yr;
        let mid = state.time_yr + 0.5 * dt;
        let forcing = self.forcing.sample(mid)?;
        let temp: Vec<f64> = self
            .climate
            .temperature_sl_c
            .iter()
            .map(|t| t + forcing.temperature_anomaly_k)
            .collect();
        let precip: Vec<f64> = self
            .climate
            .precip_m_yr
            .iter()
            .map(|p| p * forcing.precipitation_factor)
            .collect();

        // 1. Glaciers on the loaded bed; erosion is applied to the unloaded bed by the same amount.
        let mut bed = state.sea.bed_m.clone();
        let before = bed.clone();
        let glacier = state.ice.step(
            grid,
            &cfg.glacier,
            &GlacierInputs {
                temperature_sl_c: &temp,
                seasonal_amplitude_k: &self.climate.seasonal_amplitude_k,
                precip_m_yr: &precip,
                sea_level_m: state.sea.sea_level_m,
            },
            &mut bed,
            dt,
        )?;
        for c in 0..n {
            state.baseline.unloaded_bed_m[c] += bed[c] - before[c];
        }

        // 2. Water: ice + far-field ice, pure sea-level solve, calving.
        state.far_field_ice_kg = forcing.far_field_ice_kg;
        self.solve_water(state)?;

        // 3. Routing with lakes on bed + grounded ice.
        let surface: Vec<f64> = (0..n)
            .map(|c| state.sea.bed_m[c] + state.ice.thickness_m[c])
            .collect();
        let runoff: Vec<f64> = (0..n)
            .map(|c| {
                if state.ice.thickness_m[c] > 0.0 {
                    0.0
                } else {
                    precip[c] * self.climate.runoff_ratio[c]
                }
            })
            .collect();
        let drainage = route(
            grid,
            &RoutingInputs {
                surface_m: &surface,
                ocean: &state.sea.ocean,
                sea_level_m: state.sea.sea_level_m,
                runoff_m_yr: &runoff,
                lake_evaporation_m_yr: &self.climate.lake_evaporation_m_yr,
                solute_kg_m3: &self.climate.solute_kg_m3,
                previous_receiver: state.previous_receiver.as_deref(),
            },
            &cfg.routing,
        )?;
        let lake_mass = cfg.glacier.water_density_kg_m3 * drainage.lake_volume_m3();
        state
            .inventory
            .exchange_with_ocean(Reservoir::Lake, lake_mass)?;
        self.solve_water(state)?;

        // 4. Megafloods from ice-dammed lakes.
        let floods = self.megafloods(state, &drainage, &surface, mid, dt)?;

        // 5. Evaporites in endorheic pans.
        drainage.deposit_evaporites(grid, &cfg.routing, dt, &mut state.evaporite_thickness_m)?;

        // 6. FastScape on ice-free land.
        let mut base = vec![false; n];
        let mut base_level = vec![0.0; n];
        for c in 0..n {
            if state.sea.ocean[c]
                || drainage.lake_of_cell[c] != NO_CELL
                || state.ice.thickness_m[c] > 0.0
                || drainage.receiver[c] == NO_CELL
            {
                base[c] = true;
                base_level[c] = drainage.water_surface_m[c];
            }
        }
        let mut h = state.sea.bed_m.clone();
        let before = h.clone();
        let solver = FluvialSolver::new(cfg.stream_power)?;
        let fl = solver.advance(
            grid,
            &FluvialInputs {
                drainage: &drainage,
                base: &base,
                base_level_m: &base_level,
                uplift_m_yr: &self.climate.uplift_m_yr,
            },
            &mut h,
            dt,
        )?;
        for c in 0..n {
            if !base[c] {
                state.baseline.unloaded_bed_m[c] += h[c] - before[c];
            }
        }

        // 7. Knickpoints and escarpments.
        let network = ReachNetwork::from_drainage(grid, &drainage)?;
        if let Some(prev) = &state.previous_network {
            state.knickpoints.rebind(prev, &network)?;
        }
        state
            .knickpoints
            .advance(&network, &cfg.knickpoint_env, cfg.seed, state.time_yr, dt)?;
        for e in &mut state.escarpments {
            e.advance(grid.radius_m, dt)?;
        }

        // 8. Final water solve and exposure integrals.
        self.solve_water(state)?;
        for c in 0..n {
            if state.sea.ocean[c] {
                state.submerged_yr[c] += dt;
            } else {
                state.exposed_yr[c] += dt;
            }
        }
        state.min_sea_level_m = state.min_sea_level_m.min(state.sea.sea_level_m);
        state.max_sea_level_m = state.max_sea_level_m.max(state.sea.sea_level_m);
        state.time_yr += dt;
        state
            .sea_level_history_m
            .push((state.time_yr, state.sea.sea_level_m));
        state.previous_receiver = Some(drainage.receiver.clone());
        state.previous_network = Some(network);
        let lakes = drainage
            .lakes
            .iter()
            .filter(|l| matches!(l.kind, LakeKind::Open | LakeKind::Closed))
            .count();
        let playas = drainage
            .lakes
            .iter()
            .filter(|l| l.kind == LakeKind::Playa)
            .count();
        state.last_drainage = Some(drainage);
        let closure = state.inventory.closure_error_rel();
        if closure > 1e-12 {
            return Err(DeepTimeError::conservation_violation(
                "hydrology.finisher",
                0,
                format!("freshwater closure {closure} exceeds 1e-12"),
            ));
        }
        Ok(FinisherStepReport {
            time_yr: state.time_yr,
            forcing,
            sea_level_m: state.sea.sea_level_m,
            ice_volume_m3: state.ice.volume_m3(grid),
            lakes,
            playas,
            megafloods: floods,
            fluvial_substeps: fl.substeps,
            glacier_substeps: glacier.substeps,
            water_closure_rel: closure,
        })
    }

    /// Runs the full configured duration.
    pub fn run(&self, state: &mut FinisherState) -> DeepTimeResult<Vec<FinisherStepReport>> {
        (0..self.step_count()).map(|_| self.step(state)).collect()
    }

    fn megafloods(
        &self,
        state: &mut FinisherState,
        drainage: &Drainage,
        surface: &[f64],
        time_yr: f64,
        dt: f64,
    ) -> DeepTimeResult<usize> {
        let grid = self.grid;
        let cfg = &self.config;
        let mp = &cfg.megaflood;
        let g = cfg.glacier.gravity_m_s2;
        let rho_w = cfg.glacier.water_density_kg_m3;
        let rho_i = cfg.glacier.ice_density_kg_m3;
        let mut count = 0;
        for lake in &drainage.lakes {
            if matches!(lake.kind, LakeKind::Dry) {
                continue;
            }
            let lake_floor = lake
                .cells
                .iter()
                .map(|&(c, _)| surface[c as usize])
                .fold(f64::INFINITY, f64::min);
            if !lake_floor.is_finite() {
                continue;
            }
            let member = |c: u32| lake.cells.iter().any(|&(m, _)| m == c);
            // Collect candidate ice-dam cells bordering the lake (starting with `sill_cell`, plus
            // any ice-covered boundary neighbor whose bedrock sits below `lake.level_m` so a lake
            // held at an alternate rock spillway still floats a flanking glacier dam when
            // `rho_w * (z_L - b_dam) > rho_i * H_dam`).
            let mut dam_candidates: Vec<u32> = Vec::new();
            if lake.sill_cell != NO_CELL {
                dam_candidates.push(lake.sill_cell);
            }
            for &(lc, _) in &lake.cells {
                for (nb, _) in grid.neighbors(lc as usize) {
                    if !member(nb) && !dam_candidates.contains(&nb) {
                        dam_candidates.push(nb);
                    }
                }
            }
            // Pick the deepest-bedrock floating ice dam that meets the minimum dam height and has
            // an external downhill escape route.
            let mut chosen: Option<(u32, f64, f64, f64)> = None;
            for x in dam_candidates {
                let xi = x as usize;
                let h_ice = state.ice.thickness_m[xi];
                if h_ice <= 0.0 || h_ice < mp.min_outburst_dam_m {
                    continue;
                }
                let bed_dam = state.sea.bed_m[xi];
                let h_w = lake.level_m - bed_dam;
                if h_w <= 0.0 || rho_w * h_w <= rho_i * h_ice {
                    continue;
                }
                // Must have an external outlet cell lower than the lake level.
                let has_outlet = grid.neighbors(xi).any(|(o, _)| {
                    !member(o)
                        && (surface[o as usize] < lake.level_m || state.sea.ocean[o as usize])
                });
                if !has_outlet {
                    continue;
                }
                let z_new = bed_dam.max(lake_floor);
                let h_d = lake.level_m - z_new;
                if h_d <= 0.0 || h_d < mp.min_outburst_dam_m {
                    continue;
                }
                let replace = match chosen {
                    None => true,
                    Some((prev_x, prev_bed, _, _)) => {
                        bed_dam < prev_bed || (bed_dam == prev_bed && x < prev_x)
                    }
                };
                if replace {
                    chosen = Some((x, bed_dam, z_new, h_d));
                }
            }
            let Some((x, _bed_dam, z_new, h_d)) = chosen else {
                continue;
            };
            let xi = x as usize;
            let volume = kahan_sum(lake.cells.iter().map(|&(c, f)| {
                let ci = c as usize;
                f * grid.area_m2[ci] * (lake.level_m - surface[ci].max(z_new)).max(0.0)
            }));
            if volume <= 0.0 || volume < mp.min_outburst_volume_m3 {
                continue;
            }
            let q_p =
                mp.breach_efficiency * 8.0 / 27.0 * g.sqrt() * h_d.powf(1.5) * mp.breach_width_m;
            if q_p <= 0.0 {
                continue;
            }
            let duration = 2.0 * volume / q_p;
            let recurrence = ((lake.inflow_m3_yr * dt / volume).floor() as u32).max(1);
            // Flood path: out of the lake across the dam, then down the drainage graph.
            let mut path = vec![x];
            let mut next = grid
                .neighbors(xi)
                .filter(|&(o, _)| !member(o))
                .map(|(o, d)| (o, (surface[xi] - surface[o as usize]) / d))
                .filter(|&(_, s)| s > 0.0)
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .map(|(o, _)| o);
            while let Some(nx) = next {
                if state.sea.ocean[nx as usize] || path.len() > grid.cell_count() {
                    break;
                }
                path.push(nx);
                let r = drainage.receiver[nx as usize];
                next = if r == NO_CELL || member(r) {
                    None
                } else {
                    Some(r)
                };
            }
            let mut eroded = Vec::with_capacity(path.len());
            let mut max_omega: f64 = 0.0;
            let mut best: Option<(usize, f64)> = None;
            for (k, &c) in path.iter().enumerate() {
                let ci = c as usize;
                let down = if k + 1 < path.len() {
                    path[k + 1] as usize
                } else {
                    // Last land cell: slope to the lowest neighbour.
                    grid.neighbors(ci)
                        .min_by(|a, b| surface[a.0 as usize].total_cmp(&surface[b.0 as usize]))
                        .map(|(o, _)| o as usize)
                        .unwrap_or(ci)
                };
                let dist = if down == ci {
                    1.0
                } else {
                    grid.link_length_m(c, down as u32)?
                };
                let s = ((surface[ci] - surface[down]) / dist).max(0.0);
                let w = mp.geometry.width_m(q_p);
                let d = mp.geometry.depth_m(q_p);
                let tau = rho_w * g * d * s;
                let omega = rho_w * g * q_p * s / w;
                max_omega = max_omega.max(omega);
                let excess = tau - mp.critical_shear_pa;
                let e = if excess > 0.0 {
                    mp.plucking_k * excess.powf(mp.plucking_exponent) * duration * recurrence as f64
                } else {
                    0.0
                };
                if state.ice.thickness_m[ci] == 0.0 {
                    state.baseline.unloaded_bed_m[ci] -= e;
                    state.megaflood_incision_m[ci] += e;
                }
                if omega > mp.critical_stream_power_w_m2 {
                    let frac = (w / grid.area_m2[ci].sqrt()).min(1.0);
                    state.scabland_intensity[ci] = state.scabland_intensity[ci].max(frac);
                }
                if e >= mp.cataract_min_m && best.is_none_or(|(_, be)| e > be) {
                    best = Some((k, e));
                }
                eroded.push(e);
            }
            let mut key = Vec::new();
            key.extend_from_slice(&lake.pit_cell.to_le_bytes());
            key.extend_from_slice(&time_yr.to_bits().to_le_bytes());
            let id = StableId::derive("hydrology.megaflood", cfg.seed, 0, &key);
            if let Some((k, e)) = best {
                let c = path[k];
                if drainage.receiver[c as usize] != NO_CELL {
                    let network = ReachNetwork::from_drainage(grid, drainage)?;
                    state.knickpoints.spawn(
                        &network,
                        cfg.seed,
                        KnickpointCause::MegafloodCataract,
                        cfg.megaflood.cataract_law,
                        c,
                        0.0,
                        e,
                        mp.geometry.width_m(q_p),
                        time_yr,
                    )?;
                }
            }
            state.megafloods.push(MegafloodEvent {
                id,
                time_yr,
                lake_pit: lake.pit_cell,
                dam_cell: x,
                volume_m3: volume,
                dam_height_m: h_d,
                peak_discharge_m3_s: q_p,
                duration_s: duration,
                recurrence,
                path,
                eroded_m: eroded,
                max_stream_power_w_m2: max_omega,
            });
            count += 1;
        }
        Ok(count)
    }
}
