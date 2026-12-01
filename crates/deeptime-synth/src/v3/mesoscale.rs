// SPDX-License-Identifier: MPL-2.0
//! Scale-bounded, planet-frame tributary and ridge detail.

use super::math::{cos, dot3, norm3, scale3, splitmix64, unit3};
use super::projection::WorldProjection;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::f64::consts::TAU;

/// Continuous macro inputs at the sample direction. The gradient is a planet-frame
/// tangent vector in metres per metre. `dissected_fraction` is the carrier's phi_c.
#[derive(Clone, Copy, Debug)]
pub struct MesoscaleInputs {
    pub slope: [f64; 3],
    pub relief_depth_m: f64,
    pub dissected_fraction: f64,
    pub competence: f64,
}

#[derive(Clone, Copy, Debug)]
struct Band {
    axis: [f64; 3],
    cycles_per_radius: f64,
    phase: f64,
    weight: f64,
}

/// Immutable finite spectral sum. Identical planet-frame inputs reproduce the same detail
/// regardless of chunk, face, or folded lattice coordinates.
#[derive(Debug)]
pub struct MesoscaleRefinement {
    bands: Vec<[Band; 3]>,
}

impl MesoscaleRefinement {
    pub fn new(
        projection: &WorldProjection,
        seed: u64,
        macro_wavelength_m: f64,
    ) -> DeepTimeResult<Self> {
        if !macro_wavelength_m.is_finite() || !(18_000.0..=72_000.0).contains(&macro_wavelength_m) {
            return Err(DeepTimeError::invalid_config(
                "mesoscale wavelength must be 18 to 72 km",
            ));
        }
        // The squared wave adds a second harmonic, and modulation by the preceding
        // octave adds at most half the fundamental frequency. Keep that shortest
        // combined wavelength at least twice the maximum axial block span.
        let radius = projection.planet_radius_m();
        let min_wavelength = 5.0 * projection.max_block_angle_rad() * radius;
        if min_wavelength > macro_wavelength_m || radius / min_wavelength > (1u64 << 50) as f64 {
            return Err(DeepTimeError::invalid_config(
                "projection cannot resolve mesoscale refinement at this wavelength",
            ));
        }

        let mut bands = Vec::new();
        let mut wavelength = macro_wavelength_m;
        let mut weight = 1.0;
        let mut key = seed;
        while wavelength >= min_wavelength {
            // Three differently oriented waves at each scale let short tributaries
            // intersect the longer valleys. Axes are fixed in the planet frame.
            let axes = [[1.0, 0.46, -0.28], [-0.51, 1.0, 0.12], [0.32, -0.19, 1.0]];
            bands.push(axes.map(|axis| {
                key = splitmix64(key);
                let phase = (key >> 11) as f64 / (1u64 << 53) as f64;
                Band {
                    axis: unit3(axis),
                    cycles_per_radius: radius / wavelength,
                    phase,
                    weight,
                }
            }));
            wavelength *= 0.5;
            weight *= 0.58;
        }
        Ok(Self { bands })
    }

    /// Signed elevation relative to the macro surface. Each wave redistributes relief
    /// between a narrow trough and adjacent broad ridges.
    pub fn elevation_offset_m(
        &self,
        dir_unit: [f64; 3],
        inputs: MesoscaleInputs,
    ) -> DeepTimeResult<f64> {
        let MesoscaleInputs {
            slope,
            relief_depth_m,
            dissected_fraction,
            competence,
        } = inputs;
        let slope_norm = norm3(slope);
        if !slope_norm.is_finite()
            || !relief_depth_m.is_finite()
            || relief_depth_m < 0.0
            || !(0.0..=1.0).contains(&dissected_fraction)
            || !competence.is_finite()
            || competence <= 0.0
            || (norm3(dir_unit) - 1.0).abs() > 1e-9
            || dir_unit.iter().any(|x| !x.is_finite())
        {
            return Err(DeepTimeError::invalid_config(
                "invalid mesoscale sample inputs",
            ));
        }
        let slope = scale3(slope, 1.0 / (1.0 + slope_norm));
        let mut valley = 0.0;
        let mut ridge = 0.0;
        let mut weight_sum = 0.0;
        let mut parent = [0.5; 3];
        for octave in &self.bands {
            let mut troughs = [0.0; 3];
            for (i, band) in octave.iter().enumerate() {
                let cycles = dot3(dir_unit, band.axis) * band.cycles_per_radius + band.phase;
                let wave = cos(TAU * (cycles - cycles.round()));
                let trough = (1.0 + wave) * 0.5;
                troughs[i] = trough;
                let weight = band.weight * (1.0 - dot3(slope, band.axis).abs());
                // Tributaries on a crossing axis deepen as they approach a parent
                // valley. The product keeps the spatial spectrum finite.
                let connection = 0.65 + 0.35 * parent[(i + 1) % 3];
                valley += weight * connection * (trough * trough - 0.375);
                ridge += weight * wave;
                weight_sum += weight;
            }
            parent = troughs;
        }

        let strength = (0.2 + 0.8 * (slope_norm / (1.0 + slope_norm))) * dissected_fraction;
        let ridge_weight = 0.25 * (competence / (1.0 + competence));
        Ok(relief_depth_m * strength * ((ridge_weight * ridge - valley) / weight_sum))
    }
}
