// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 climate physics stage crate (M3): the two-tier climate.
//!
//! **Tier 1, epoch backbone** (runs once per climate epoch):
//! - [`orbit`]: La2004-style Milankovitch elements, Kepler calendar and daily-mean insolation on
//!   the kernel's `+Y` north-pole frame, plus the Gough faint-young-Sun law.
//! - [`circulation`]: thermal-Rossby-number (Held-Hou) Hadley extent, alternating surface wind
//!   belts, ITCZ, Hadley inflow and friction-geostrophic thermal-low (monsoon) winds.
//! - [`ebm`]: 2D seasonal energy balance model with land, ocean-air and ocean-slab tiles,
//!   greenhouse OLR closure, ice-albedo feedback, sea ice enthalpy, a deep-ocean enthalpy
//!   reservoir and exact tile-enthalpy transfer across moving shorelines.
//! - [`ocean`]: per-connected-basin Stommel gyres on a vertex streamfunction (Engine 2 oriented
//!   edge fluxes, western boundary currents) and Walin-bounded overturning with per-basin
//!   zero-net-source Neumann closure.
//! - [`carbon`]: implicit backward-Euler carbon-silicate ledger with an explicit frozen branch,
//!   driven by a climate model through the [`carbon::WeatheringClimate`] seam (the zonal
//!   surrogate [`carbon::ZonalEbm`] ships here).
//!
//! **Tier 2, per-step topography sweep** (runs every macro step against current relief):
//! - [`topography_sweep`]: moist-adiabatic lapse, LFPM two-component moisture with
//!   Smith-Barstad upslope condensation solved by Newton-Krylov behind exact cell-local sweeps
//!   (the private `moisture` module), Priestley-Taylor PET, Budyko-Fu runoff (fluxes only;
//!   freshwater storage belongs to `deeptime-hydrology`), ELA, monthly and seasonal-harmonic
//!   climate summaries.
//! - [`koppen`]: Koppen-Geiger classification (Peel et al. 2007 criteria).
//! - [`satellite`]: reflectance-mixture satellite RGB whose class fractions also give the
//!   broadband land albedo fed back to the EBM, so picture and energy balance agree, plus the
//!   categorical [`satellite::LandCoverClass`] of every cell (v1's 18 legend classes).
//!
//! Conventions: SI units, temperatures in kelvin, `+Y` is the north pole (`lat = asin(y)`), the
//! kernel edge streamfunction convention `Q = psi[verts[1]] - psi[verts[0]]` (positive from
//! `cells[0]` to `cells[1]`). D-04: no silent fallbacks, no CO2 steering multipliers, no
//! automatic solver switching; every failed solve or broken budget is an explicit error.

#![allow(clippy::needless_range_loop)] // Index loops mirror the physics notation.

pub mod carbon;
pub mod circulation;
pub mod ebm;
pub mod koppen;
mod moisture;
mod multigrid;
pub mod ocean;
pub mod olr;
pub mod orbit;
pub mod satellite;
pub mod topography_sweep;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_sweep;

use deeptime_kernel::mesh::{CubedSphere, dot3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Stefan-Boltzmann constant (W m^-2 K^-4).
pub const STEFAN_BOLTZMANN: f64 = 5.670_374e-8;
/// Latent heat of vaporization (J kg^-1).
pub const LATENT_VAPORIZATION: f64 = 2.50e6;
/// Latent heat of fusion (J kg^-1).
pub const LATENT_FUSION: f64 = 3.34e5;
/// Specific heat of dry air at constant pressure (J kg^-1 K^-1).
pub const CP_AIR: f64 = 1005.0;
/// Gas constant of dry air (J kg^-1 K^-1).
pub const R_DRY: f64 = 287.0;
/// Gas constant of water vapour (J kg^-1 K^-1).
pub const R_VAPOUR: f64 = 461.5;
/// Ratio of the gas constants `R_d / R_v`.
pub const EPS_WATER: f64 = 0.622;
/// Sea-water density (kg m^-3).
pub const RHO_SEAWATER: f64 = 1025.0;
/// Sea-water specific heat (J kg^-1 K^-1).
pub const CP_SEAWATER: f64 = 3990.0;
/// Ice density (kg m^-3).
pub const RHO_ICE: f64 = 917.0;
/// Freezing point of water at the triple point (K).
pub const T_TRIPLE: f64 = 273.16;
/// Celsius offset (K).
pub const KELVIN: f64 = 273.15;
/// Seconds per Julian year.
pub const SECONDS_PER_YEAR: f64 = 365.25 * 86_400.0;

/// Bulk planetary parameters the climate needs (one epoch of `PlanetBodyParams(t)`).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlanetClimate {
    /// Surface gravity (m s^-2).
    pub gravity_m_s2: f64,
    /// Sidereal rotation rate (rad s^-1).
    pub omega_rad_s: f64,
    /// Mean sea-level surface pressure (Pa).
    pub surface_pressure_pa: f64,
}

impl PlanetClimate {
    /// Earth-like preset (present day).
    pub fn earthlike() -> Self {
        Self {
            gravity_m_s2: 9.81,
            omega_rad_s: 7.292_115e-5,
            surface_pressure_pa: 101_325.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        for (name, v) in [
            ("gravity_m_s2", self.gravity_m_s2),
            ("omega_rad_s", self.omega_rad_s),
            ("surface_pressure_pa", self.surface_pressure_pa),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "planet climate {name} must be finite and > 0, got {v}"
                )));
            }
        }
        Ok(())
    }

    /// Column mass of the atmosphere (kg m^-2).
    pub fn air_column_kg_m2(&self) -> f64 {
        self.surface_pressure_pa / self.gravity_m_s2
    }

    /// Coriolis parameter `2 Omega sin(lat)` at unit direction `dir` (`+Y` north).
    #[inline]
    pub fn coriolis(&self, dir: [f64; 3]) -> f64 {
        2.0 * self.omega_rad_s * dir[1]
    }
}

/// Saturation vapour pressure over water (Pa), Clausius-Clapeyron form of spec 05 2.2.3.
#[inline]
pub fn saturation_vapour_pressure(t_k: f64) -> f64 {
    611.2 * ((LATENT_VAPORIZATION / R_VAPOUR) * (1.0 / T_TRIPLE - 1.0 / t_k)).exp()
}

/// `d e* / dT` (Pa K^-1).
#[inline]
pub fn saturation_vapour_slope(t_k: f64) -> f64 {
    saturation_vapour_pressure(t_k) * LATENT_VAPORIZATION / (R_VAPOUR * t_k * t_k)
}

/// Saturation specific humidity at temperature `t_k` and pressure `p_pa`.
///
/// Requires `e* < p`; above the boiling point of the column the EBM is outside its validity
/// range and this returns an explicit error.
pub fn saturation_specific_humidity(t_k: f64, p_pa: f64) -> DeepTimeResult<f64> {
    let e = saturation_vapour_pressure(t_k);
    if e.partial_cmp(&p_pa) != Some(std::cmp::Ordering::Less) {
        return Err(DeepTimeError::invalid_config(format!(
            "saturation vapour pressure {e:.1} Pa >= air pressure {p_pa:.1} Pa at {t_k:.2} K \
             (outside the climate validity range)"
        )));
    }
    Ok(EPS_WATER * e / (p_pa - e))
}

/// Checks that a per-cell field has `n` finite entries.
pub(crate) fn check_field(name: &str, vals: &[f64], n: usize) -> DeepTimeResult<()> {
    if vals.len() != n {
        return Err(DeepTimeError::invalid_config(format!(
            "{name}: {} values, expected {n}",
            vals.len()
        )));
    }
    if let Some(i) = vals.iter().position(|v| !v.is_finite()) {
        return Err(DeepTimeError::invalid_config(format!(
            "{name}: non-finite value {} at index {i}",
            vals[i]
        )));
    }
    Ok(())
}

/// Checks that a per-cell fraction field lies in `[0, 1]`.
pub(crate) fn check_fraction(name: &str, vals: &[f64], n: usize) -> DeepTimeResult<()> {
    check_field(name, vals, n)?;
    if let Some(i) = vals.iter().position(|v| !(0.0..=1.0).contains(v)) {
        return Err(DeepTimeError::invalid_config(format!(
            "{name}: fraction {} at index {i} outside [0, 1]",
            vals[i]
        )));
    }
    Ok(())
}

/// Weighted least-squares tangent gradient `(d/d east, d/d north)` of a cell field (per metre),
/// over every stencil neighbour with weights `1 / d^2` (spec 05 2.0.2).
pub(crate) fn tangent_gradient(mesh: &CubedSphere, field: &[f64]) -> Vec<[f64; 2]> {
    let r = mesh.radius_m();
    (0..mesh.cell_count())
        .map(|c| {
            let (mut sxx, mut sxy, mut syy, mut bx, mut by) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for &o in mesh.stencil_of(c).iter().skip(1) {
                let o = o as usize;
                let d3 = sub3(mesh.pos[o], mesh.pos[c]);
                let dx = r * dot3(d3, mesh.east[c]);
                let dy = r * dot3(d3, mesh.north[c]);
                let w = 1.0 / (dx * dx + dy * dy);
                let df = field[o] - field[c];
                sxx += w * dx * dx;
                sxy += w * dx * dy;
                syy += w * dy * dy;
                bx += w * dx * df;
                by += w * dy * df;
            }
            let det = sxx * syy - sxy * sxy;
            [(syy * bx - sxy * by) / det, (sxx * by - sxy * bx) / det]
        })
        .collect()
}

/// C1 smoothstep from 0 (at `t <= lo`) to 1 (at `t >= hi`), exactly 0 and 1 outside the ramp.
#[inline]
pub(crate) fn smoothstep(lo: f64, hi: f64, t: f64) -> f64 {
    if t <= lo {
        0.0
    } else if t >= hi {
        1.0
    } else {
        let s = (t - lo) / (hi - lo);
        s * s * (3.0 - 2.0 * s)
    }
}

/// Derivative of [`smoothstep`] with respect to `t`.
#[inline]
pub(crate) fn smoothstep_slope(lo: f64, hi: f64, t: f64) -> f64 {
    if t <= lo || t >= hi {
        0.0
    } else {
        let s = (t - lo) / (hi - lo);
        6.0 * s * (1.0 - s) / (hi - lo)
    }
}
