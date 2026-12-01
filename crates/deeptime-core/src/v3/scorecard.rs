// SPDX-License-Identifier: MPL-2.0
//! Quantitative Earth scorecard over a published `ReadModel` and its coupled run report.
//!
//! The scorecard is an informational diagnostic only. It never retries, refuses, reverts, or
//! steers a run (Decision D-04); callers decide what to do with a `Fail` row.

use super::engine::CoupledRunReport;
use super::export::{
    FIELD_ELEVATION, FIELD_HEAT_FLOW, FIELD_MEAN_TEMP, FIELD_OCEAN, KIND_ORE_DEPOSIT,
};
use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult, FieldBuffer, PlanetId, ReadModel};
use deeptime_physics::minerals::views::WonderRegistry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Diagnostic verdict of one metric against the present-day Earth reference band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricStatus {
    Pass,
    Warn,
    Fail,
}

/// One scorecard row: measured value, the Earth reference band, and its verdict.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScorecardMetric {
    pub name: String,
    pub value: f64,
    pub unit: String,
    /// Inclusive `[lo, hi]` band that scores `Pass`.
    pub pass_band: [f64; 2],
    /// Inclusive `[lo, hi]` band that scores `Warn` when outside the pass band.
    pub warn_band: [f64; 2],
    pub status: MetricStatus,
}

impl ScorecardMetric {
    fn banded(name: &str, value: f64, unit: &str, pass: [f64; 2], warn: [f64; 2]) -> Self {
        let inside = |b: [f64; 2]| value.is_finite() && value >= b[0] && value <= b[1];
        let status = if inside(pass) {
            MetricStatus::Pass
        } else if inside(warn) {
            MetricStatus::Warn
        } else {
            MetricStatus::Fail
        };
        Self {
            name: name.to_string(),
            value,
            unit: unit.to_string(),
            pass_band: pass,
            warn_band: warn,
            status,
        }
    }
}

/// Full scorecard report for one planet snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScorecardReport {
    pub preset: String,
    pub planet_id: PlanetId,
    pub land_fraction: f64,
    /// Ashman's D between continental and oceanic elevation populations (`> 2` is bimodal).
    pub hypsometric_bimodality: f64,
    pub mean_surface_temp_k: f64,
    pub co2_ppm: f64,
    pub mean_heat_flow_mw_m2: f64,
    pub rms_plate_speed_cm_yr: f64,
    pub lid_regime: String,
    pub sea_level_m: f64,
    pub wonder_classes_present: usize,
    pub ore_deposit_count: usize,
    pub province_count: usize,
    pub conservation_max_rel_err: f64,
    pub metrics: Vec<ScorecardMetric>,
}

impl ScorecardReport {
    pub fn metric(&self, name: &str) -> Option<&ScorecardMetric> {
        self.metrics.iter().find(|m| m.name == name)
    }

    pub fn count(&self, status: MetricStatus) -> usize {
        self.metrics.iter().filter(|m| m.status == status).count()
    }
}

/// Present-day Earth reference scorecard.
pub struct EarthScorecard;

fn plane_f32(model: &ReadModel, id: deeptime_model::FieldId) -> DeepTimeResult<&[f32]> {
    match model.fields.get(&id).map(|p| &p.buffer) {
        Some(FieldBuffer::F32(v)) if v.len() == model.cell_count() => Ok(v),
        Some(_) => Err(DeepTimeError::corrupt_archive(format!(
            "scorecard field {} has wrong dtype or length",
            id.0
        ))),
        None => Err(DeepTimeError::unknown_field(&format!(
            "scorecard field {}",
            id.0
        ))),
    }
}

impl EarthScorecard {
    pub fn evaluate(model: &ReadModel, run: &CoupledRunReport) -> DeepTimeResult<ScorecardReport> {
        let mesh = CubedSphere::new(model.face_res, model.spec.radius_m)?;
        let area = &mesh.area_m2;
        let total_area: f64 = area.iter().sum();
        let elev = plane_f32(model, FIELD_ELEVATION)?;
        let temp = plane_f32(model, FIELD_MEAN_TEMP)?;
        let heat = plane_f32(model, FIELD_HEAT_FLOW)?;
        let ocean = plane_f32(model, FIELD_OCEAN)?;

        let mut land_area = 0.0;
        let (mut wl, mut sl, mut sl2) = (0.0, 0.0, 0.0);
        let (mut wo, mut so, mut so2) = (0.0, 0.0, 0.0);
        let (mut t_sum, mut q_sum) = (0.0, 0.0);
        for (c, &a) in area.iter().enumerate() {
            let z = f64::from(elev[c]);
            if ocean[c] < 0.5 {
                land_area += a;
                wl += a;
                sl += a * z;
                sl2 += a * z * z;
            } else {
                wo += a;
                so += a * z;
                so2 += a * z * z;
            }
            t_sum += a * f64::from(temp[c]);
            q_sum += a * f64::from(heat[c]);
        }
        let stats = |w: f64, s: f64, s2: f64| {
            if w > 0.0 {
                let m = s / w;
                (m, (s2 / w - m * m).max(0.0))
            } else {
                (0.0, 0.0)
            }
        };
        let (ml, vl) = stats(wl, sl, sl2);
        let (mo, vo) = stats(wo, so, so2);
        let bimodality = if wl > 0.0 && wo > 0.0 && vl + vo > 0.0 {
            std::f64::consts::SQRT_2 * (ml - mo).abs() / (vl + vo).sqrt()
        } else {
            0.0
        };
        let land_fraction = land_area / total_area;
        let mean_temp = t_sum / total_area;
        let mean_q_mw = 1_000.0 * q_sum / total_area;

        let classes: BTreeSet<String> = WonderRegistry::from_read_model(model)?
            .wonders
            .iter()
            .map(|w| format!("{:?}", w.kind))
            .collect();
        let ores = model
            .anchored_headers
            .iter()
            .filter(|h| h.kind_id == KIND_ORE_DEPOSIT && h.death_time_s.is_none())
            .count();
        let conservation_max = run
            .conservation
            .records
            .iter()
            .map(|r| r.residual_rel)
            .fold(0.0, f64::max);

        let metrics = vec![
            ScorecardMetric::banded("land_fraction", land_fraction, "1", [0.2, 0.4], [0.08, 0.6]),
            ScorecardMetric::banded(
                "hypsometric_bimodality",
                bimodality,
                "ashman_d",
                [2.0, 50.0],
                [1.0, 50.0],
            ),
            ScorecardMetric::banded(
                "mean_surface_temp_k",
                mean_temp,
                "K",
                [278.0, 298.0],
                [260.0, 310.0],
            ),
            ScorecardMetric::banded(
                "co2_ppm",
                run.co2_ppm,
                "ppm",
                [150.0, 1_500.0],
                [50.0, 5_000.0],
            ),
            ScorecardMetric::banded(
                "mean_heat_flow_mw_m2",
                mean_q_mw,
                "mW/m^2",
                [55.0, 120.0],
                [30.0, 200.0],
            ),
            ScorecardMetric::banded(
                "rms_plate_speed_cm_yr",
                run.rms_plate_speed_cm_yr,
                "cm/yr",
                [1.0, 12.0],
                [0.2, 25.0],
            ),
            ScorecardMetric::banded(
                "sea_level_m",
                run.sea_level_m,
                "m",
                [-150.0, 300.0],
                [-500.0, 600.0],
            ),
            ScorecardMetric::banded(
                "wonder_classes_present",
                classes.len() as f64,
                "count",
                [1.0, 12.0],
                [0.0, 12.0],
            ),
            ScorecardMetric::banded(
                "ore_deposit_count",
                ores as f64,
                "count",
                [1.0, f64::MAX],
                [0.0, f64::MAX],
            ),
            ScorecardMetric::banded(
                "province_count",
                model.provinces.nodes.len() as f64,
                "count",
                [2.0, f64::MAX],
                [1.0, f64::MAX],
            ),
            ScorecardMetric::banded(
                "conservation_max_rel_err",
                conservation_max,
                "1",
                [0.0, 1e-9],
                [0.0, 1e-6],
            ),
            ScorecardMetric::banded(
                "lid_regime_mobile",
                f64::from(u8::from(run.lid_regime == "mobile")),
                "bool",
                [1.0, 1.0],
                [0.0, 1.0],
            ),
        ];

        Ok(ScorecardReport {
            preset: model.spec.preset_name.clone(),
            planet_id: model.compute_planet_id(),
            land_fraction,
            hypsometric_bimodality: bimodality,
            mean_surface_temp_k: mean_temp,
            co2_ppm: run.co2_ppm,
            mean_heat_flow_mw_m2: mean_q_mw,
            rms_plate_speed_cm_yr: run.rms_plate_speed_cm_yr,
            lid_regime: run.lid_regime.clone(),
            sea_level_m: run.sea_level_m,
            wonder_classes_present: classes.len(),
            ore_deposit_count: ores,
            province_count: model.provinces.nodes.len(),
            conservation_max_rel_err: conservation_max,
            metrics,
        })
    }
}
