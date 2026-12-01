// SPDX-License-Identifier: MPL-2.0
//! Read-only climate at a block: the published annual mean temperature lapsed to the local
//! surface and to the queried height, an estimated seasonal cycle, monthly temperature and
//! precipitation, the Koppen class and an aridity index.
//!
//! The `ReadModel` publishes annual means only (`climate.mean_temp_k`, `climate.precip_m_s`,
//! `climate.koppen_class`). The seasonal cycle is an estimate: the annual range grows with
//! latitude and continentality (about 3 K on tropical oceans to 39 K in high continental
//! interiors, the observed envelope of Legates and Willmott 1990), peaks in mid July in the north
//! and mid January in the south, and the precipitation regime follows the Koppen second letter
//! (`s` dry summer, `w` dry winter, `m` monsoon, `f` no dry season). Aridity is `P / PET` with
//! Holdridge's potential evapotranspiration `PET = 58.93 * biotemperature` (mm/yr).
//!
//! Everything uses [`super::math`] only (D-07).

use super::math::{asin, atan2, cos, powf};

/// Standard atmospheric lapse rate (K/m).
pub const LAPSE_K_PER_M: f64 = 0.0065;

/// Climate at one block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClimateSample {
    pub latitude_rad: f64,
    pub longitude_rad: f64,
    /// Solid or fill surface under the block (m above sea level).
    pub surface_elevation_m: f64,
    /// Elevation (m) of the queried block centre.
    pub altitude_m: f64,
    /// Annual mean air temperature at the surface (K).
    pub surface_temp_k: f32,
    /// Annual mean air temperature at the queried height (K; the surface value underground).
    pub temp_k: f32,
    /// Warmest minus coldest monthly mean (K).
    pub seasonal_amplitude_k: f32,
    /// Annual precipitation (mm/yr); NaN when the model publishes none.
    pub precip_mm_yr: f32,
    /// `P / PET` (UNEP: < 0.05 hyper-arid, < 0.2 arid, < 0.5 semi-arid, < 0.65 dry sub-humid).
    pub aridity_index: f32,
    /// Published Koppen code (`0 = Af` .. `29 = EF`, `30 = ocean`), if any.
    pub koppen: Option<u16>,
    pub monthly_temp_k: [f32; 12],
    pub monthly_precip_mm: [f32; 12],
}

/// Precipitation seasonality of a Koppen code: positive = wet summer, negative = dry summer.
fn seasonality(koppen: Option<u16>) -> f64 {
    match koppen {
        Some(1) => 1.0,
        Some(2 | 10..=12 | 20..=23) => 0.8,
        Some(7..=9 | 16..=19) => -0.8,
        Some(3..=6) => 0.4,
        Some(28 | 29) => 0.3,
        Some(30) => 0.1,
        _ => 0.15,
    }
}

/// Builds the sample from published annual means at a planet-frame direction.
#[allow(clippy::too_many_arguments)]
pub(super) fn estimate(
    dir: [f64; 3],
    surface_elevation_m: f64,
    altitude_m: f64,
    surface_temp_k: f64,
    precip_mm_yr: Option<f64>,
    koppen: Option<u16>,
    ocean: bool,
) -> ClimateSample {
    let latitude_rad = asin(dir[1].clamp(-1.0, 1.0));
    let longitude_rad = atan2(-dir[2], dir[0]);
    let above = (altitude_m - surface_elevation_m).max(0.0);
    let temp_k = surface_temp_k - LAPSE_K_PER_M * above;
    let s = dir[1].abs().min(1.0);
    let continental = if ocean || koppen == Some(30) {
        0.35
    } else {
        1.0
    };
    let amplitude = (3.0 + 36.0 * powf(s, 1.6)) * (0.45 + 0.55 * continental);
    let sign = if dir[1] >= 0.0 { 1.0 } else { -1.0 };
    let wet = seasonality(koppen);
    let mut monthly_temp_k = [0f32; 12];
    let mut weights = [0f64; 12];
    let mut weight_sum = 0.0;
    let mut biotemp = 0.0;
    for m in 0..12 {
        // Month index 6 (July) is northern midsummer.
        let phase = (m as f64 - 6.0) / 12.0 * std::f64::consts::TAU;
        let summer = sign * cos(phase);
        let t = temp_k + 0.5 * amplitude * summer;
        monthly_temp_k[m] = t as f32;
        biotemp += (t - 273.15).clamp(0.0, 30.0);
        weights[m] = (1.0 + wet * summer).max(0.05);
        weight_sum += weights[m];
    }
    let biotemp = biotemp / 12.0;
    let pet = 58.93 * biotemp;
    let (precip, monthly_precip_mm, aridity) = match precip_mm_yr {
        Some(p) => {
            let p = p.max(0.0);
            let monthly = weights.map(|w| (p * w / weight_sum) as f32);
            let aridity = if pet > 0.0 { (p / pet).min(99.0) } else { 99.0 };
            (p as f32, monthly, aridity as f32)
        }
        None => (f32::NAN, [f32::NAN; 12], f32::NAN),
    };
    ClimateSample {
        latitude_rad,
        longitude_rad,
        surface_elevation_m,
        altitude_m,
        surface_temp_k: surface_temp_k as f32,
        temp_k: temp_k as f32,
        seasonal_amplitude_k: amplitude as f32,
        precip_mm_yr: precip,
        aridity_index: aridity,
        koppen,
        monthly_temp_k,
        monthly_precip_mm,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seasons_flip_between_hemispheres_and_lapse_with_height() {
        let north = estimate(
            [0.0, 0.7, 0.714],
            100.0,
            1_100.0,
            285.0,
            Some(800.0),
            Some(25),
            false,
        );
        let south = estimate(
            [0.0, -0.7, 0.714],
            100.0,
            100.0,
            285.0,
            Some(800.0),
            Some(25),
            false,
        );
        assert!(north.monthly_temp_k[6] > north.monthly_temp_k[0]);
        assert!(south.monthly_temp_k[0] > south.monthly_temp_k[6]);
        assert!((north.temp_k - (285.0 - 6.5) as f32).abs() < 1e-3);
        let total: f32 = north.monthly_precip_mm.iter().sum();
        assert!((total - 800.0).abs() < 1e-2);
        assert!(north.seasonal_amplitude_k > 15.0);
        let tropic = estimate(
            [1.0, 0.0, 0.0],
            0.0,
            0.0,
            300.0,
            Some(2_500.0),
            Some(0),
            true,
        );
        assert!(tropic.seasonal_amplitude_k < 3.0);
        assert!(tropic.aridity_index > 1.0);
        let desert = estimate([1.0, 0.4, 0.0], 0.0, 0.0, 298.0, Some(80.0), Some(3), false);
        assert!(desert.aridity_index < 0.2);
        let dry = estimate([0.0, 0.6, 0.8], 0.0, 0.0, 290.0, None, None, false);
        assert!(dry.precip_mm_yr.is_nan());
    }
}
