// SPDX-License-Identifier: MPL-2.0
//! Large-scale circulation fields (spec 05 2.3).
//!
//! - Hadley extent from the thermal Rossby number (Held and Hou 1980):
//!   `Ro_T = g H_t Delta_h / (Omega^2 R^2)`, `phi_H = min(pi/2, sqrt(5/3 Ro_T))`.
//! - Alternating surface wind belts of width `(pi/2) / n` with `n = round((pi/2) / phi_H)`
//!   (trades, westerlies, polar easterlies for Earth; one pole-to-pole cell for slow rotators;
//!   more jets for fast rotators).
//! - The non-divergent energy-advection wind as a vertex streamfunction in the kernel
//!   convention (`psi = +R * int u dphi`, giving `Q = psi[v1] - psi[v0]` from `cells[0]` to
//!   `cells[1]`), so every cell's advective fluxes telescope to zero.
//! - The divergent moisture wind adds the Hadley inflow toward the ITCZ (latitude of maximum
//!   zonal-mean moist static energy) and the friction-geostrophic thermal-low (monsoon) wind.

use crate::{CP_AIR, LATENT_VAPORIZATION, PlanetClimate, R_DRY, tangent_gradient};
use deeptime_kernel::mesh::{CubedSphere, lat_lon};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::f64::consts::FRAC_PI_2;

/// Circulation parameters (`from-v1` calibrated Earth defaults in [`Self::earthlike`]).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CirculationParams {
    /// Equator-pole potential temperature contrast scale `Delta_h` (dimensionless).
    pub delta_h: f64,
    /// Trade-wind (first band) amplitude (m/s).
    pub trade_m_s: f64,
    /// Westerly (even bands) amplitude (m/s).
    pub westerly_m_s: f64,
    /// Polar/odd outer band easterly amplitude (m/s).
    pub polar_m_s: f64,
    /// Peak Hadley inflow toward the ITCZ (m/s).
    pub hadley_inflow_m_s: f64,
    /// Thermal-low pressure response `kappa_p` (Pa/K, negative: warm air gives low pressure).
    pub thermal_low_pa_per_k: f64,
    /// Rayleigh friction of the boundary layer (1/s).
    pub rayleigh_drag_s: f64,
    /// Relative humidity used for the moist static energy (ITCZ).
    pub mse_relative_humidity: f64,
}

impl CirculationParams {
    pub fn earthlike() -> Self {
        Self {
            delta_h: 1.0 / 3.0,
            trade_m_s: 5.0,
            westerly_m_s: 8.0,
            polar_m_s: 3.0,
            hadley_inflow_m_s: 1.5,
            thermal_low_pa_per_k: -60.0,
            rayleigh_drag_s: 1e-5,
            mse_relative_humidity: 0.8,
        }
    }
}

/// Hadley-cell edge latitude (rad) from the thermal Rossby number.
pub fn hadley_extent(
    planet: &PlanetClimate,
    radius_m: f64,
    mean_temperature_k: f64,
    delta_h: f64,
) -> f64 {
    let h_t = R_DRY * mean_temperature_k / planet.gravity_m_s2;
    let ro = planet.gravity_m_s2 * h_t * delta_h
        / (planet.omega_rad_s * planet.omega_rad_s * radius_m * radius_m);
    (5.0 / 3.0 * ro).sqrt().min(FRAC_PI_2)
}

/// Zonal surface wind profile of alternating belts.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZonalWindProfile {
    /// Hadley extent that set the belts (rad).
    pub hadley_lat_rad: f64,
    /// Belt width (rad).
    pub band_width_rad: f64,
    /// Signed amplitude of each belt from the equator (m/s; negative = easterly).
    pub band_amplitude_m_s: Vec<f64>,
}

impl ZonalWindProfile {
    pub fn new(hadley_lat_rad: f64, params: &CirculationParams) -> DeepTimeResult<Self> {
        if !(hadley_lat_rad.is_finite() && hadley_lat_rad > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "Hadley extent must be finite and > 0, got {hadley_lat_rad}"
            )));
        }
        let n = ((FRAC_PI_2 / hadley_lat_rad).round() as usize).max(1);
        let band_amplitude_m_s = (0..n)
            .map(|k| {
                if k == 0 {
                    -params.trade_m_s
                } else if k % 2 == 1 {
                    params.westerly_m_s
                } else {
                    -params.polar_m_s
                }
            })
            .collect();
        Ok(Self {
            hadley_lat_rad,
            band_width_rad: FRAC_PI_2 / n as f64,
            band_amplitude_m_s,
        })
    }

    /// Eastward wind (m/s) at latitude `lat`.
    pub fn u(&self, lat: f64) -> f64 {
        let a = lat.abs().min(FRAC_PI_2);
        let k = ((a / self.band_width_rad) as usize).min(self.band_amplitude_m_s.len() - 1);
        let x = (a - k as f64 * self.band_width_rad) / self.band_width_rad;
        self.band_amplitude_m_s[k] * (std::f64::consts::PI * x).sin()
    }

    /// `int_{-pi/2}^{lat} u dphi` (m/s rad), exact per-belt integral of the sine profile.
    pub fn integral(&self, lat: f64) -> f64 {
        let w = self.band_width_rad;
        let pi = std::f64::consts::PI;
        // Integral from 0 to a >= 0 of u.
        let half = |a: f64| -> f64 {
            let mut s = 0.0;
            for (k, &amp) in self.band_amplitude_m_s.iter().enumerate() {
                let lo = k as f64 * w;
                if a <= lo {
                    break;
                }
                let hi = (lo + w).min(a);
                let x1 = (hi - lo) / w;
                s += amp * w / pi * (1.0 - (pi * x1).cos());
            }
            s
        };
        let total = half(FRAC_PI_2);
        let l = lat.clamp(-FRAC_PI_2, FRAC_PI_2);
        if l >= 0.0 {
            total + half(l)
        } else {
            total - half(-l)
        }
    }

    /// Vertex streamfunction (m^2/s, kernel convention) of the non-divergent zonal flow.
    pub fn vertex_streamfunction(&self, mesh: &CubedSphere) -> Vec<f64> {
        let r = mesh.radius_m();
        mesh.vertices
            .iter()
            .map(|v| r * self.integral(lat_lon(*v).0))
            .collect()
    }

    /// Zonal wind per cell as `(east, north)` components.
    pub fn cell_winds(&self, mesh: &CubedSphere) -> Vec<[f64; 2]> {
        mesh.pos
            .iter()
            .map(|p| [self.u(lat_lon(*p).0), 0.0])
            .collect()
    }
}

/// Number of latitude bins used for zonal means at face resolution `n`.
fn zonal_bins(mesh: &CubedSphere) -> usize {
    4 * mesh.face_res() as usize
}

fn zonal_bin(mesh: &CubedSphere, c: usize) -> usize {
    let nb = zonal_bins(mesh);
    let s = mesh.pos[c][1].clamp(-1.0, 1.0);
    (((s + 1.0) * 0.5 * nb as f64) as usize).min(nb - 1)
}

/// Area-weighted zonal mean of a cell field in equal-area (`sin lat`) bins, returned per cell.
pub fn zonal_mean_per_cell(mesh: &CubedSphere, field: &[f64], weight: Option<&[f64]>) -> Vec<f64> {
    let nb = zonal_bins(mesh);
    let mut sum = vec![0.0; nb];
    let mut wsum = vec![0.0; nb];
    for c in 0..mesh.cell_count() {
        let w = mesh.area_m2[c] * weight.map_or(1.0, |w| w[c]);
        let b = zonal_bin(mesh, c);
        sum[b] += w * field[c];
        wsum[b] += w;
    }
    (0..mesh.cell_count())
        .map(|c| {
            let b = zonal_bin(mesh, c);
            if wsum[b] > 0.0 {
                sum[b] / wsum[b]
            } else {
                field[c]
            }
        })
        .collect()
}

/// ITCZ latitude (rad): latitude of the bin with maximum zonal-mean moist static energy
/// `c_p T + L_v RH q*(T)` of the cell-mean air temperature.
pub fn itcz_latitude(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    t_air_k: &[f64],
    params: &CirculationParams,
) -> DeepTimeResult<f64> {
    let nb = zonal_bins(mesh);
    let mut sum = vec![0.0; nb];
    let mut wsum = vec![0.0; nb];
    for c in 0..mesh.cell_count() {
        let q = crate::saturation_specific_humidity(t_air_k[c], planet.surface_pressure_pa)?;
        let h = CP_AIR * t_air_k[c] + LATENT_VAPORIZATION * params.mse_relative_humidity * q;
        let b = zonal_bin(mesh, c);
        sum[b] += mesh.area_m2[c] * h;
        wsum[b] += mesh.area_m2[c];
    }
    let mut best = (f64::NEG_INFINITY, 0usize);
    for b in 0..nb {
        if wsum[b] > 0.0 {
            let m = sum[b] / wsum[b];
            if m > best.0 {
                best = (m, b);
            }
        }
    }
    let s = -1.0 + (best.1 as f64 + 0.5) * 2.0 / nb as f64;
    Ok(s.asin())
}

/// Divergent low-level moisture wind `(east, north)` per cell: zonal belts, Hadley inflow
/// toward the ITCZ and the friction-geostrophic thermal-low response to the departure of the
/// cell-mean air temperature from its zonal mean.
pub fn moisture_winds(
    mesh: &CubedSphere,
    planet: &PlanetClimate,
    profile: &ZonalWindProfile,
    itcz_lat: f64,
    t_air_k: &[f64],
    params: &CirculationParams,
) -> Vec<[f64; 2]> {
    let zonal_t = zonal_mean_per_cell(mesh, t_air_k, None);
    let p_anom: Vec<f64> = t_air_k
        .iter()
        .zip(&zonal_t)
        .map(|(t, z)| params.thermal_low_pa_per_k * (t - z))
        .collect();
    let grad = tangent_gradient(mesh, &p_anom);
    let r = params.rayleigh_drag_s;
    let phi_h = profile.hadley_lat_rad;
    (0..mesh.cell_count())
        .map(|c| {
            let lat = lat_lon(mesh.pos[c]).0;
            let mut u = profile.u(lat);
            let d = lat - itcz_lat;
            let mut v = if d.abs() < phi_h {
                -params.hadley_inflow_m_s * (std::f64::consts::PI * d / phi_h).sin()
            } else {
                0.0
            };
            let rho = planet.surface_pressure_pa / (R_DRY * t_air_k[c]);
            let (a, b) = (-grad[c][0] / rho, -grad[c][1] / rho);
            let f = planet.coriolis(mesh.pos[c]);
            let den = r * r + f * f;
            u += (r * a + f * b) / den;
            v += (r * b - f * a) / den;
            [u, v]
        })
        .collect()
}
