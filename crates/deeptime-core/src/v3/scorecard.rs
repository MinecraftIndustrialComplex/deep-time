// SPDX-License-Identifier: MPL-2.0
//! Quantitative Earth scorecard over a published `ReadModel` and its coupled run report.
//!
//! The scorecard is an informational diagnostic only. It never retries, refuses, reverts, or
//! steers a run (Decision D-04); callers decide what to do with a `Fail` row.

use super::engine::CoupledRunReport;
use super::export::{
    FIELD_ELEVATION, FIELD_HEAT_FLOW, FIELD_ICE, FIELD_MEAN_TEMP, FIELD_OCEAN, KIND_ORE_DEPOSIT,
};
use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult, FieldBuffer, PlanetId, ReadModel};
use deeptime_physics::landforms::KIND_VOLCANO;
use deeptime_physics::minerals::views::WonderRegistry;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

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
    #[serde(default)]
    pub major_continent_count: usize,
    #[serde(default)]
    pub island_count: usize,
    #[serde(default)]
    pub coast_speckle_fraction: f64,
    #[serde(default)]
    pub land_elev_p50_m: f64,
    #[serde(default)]
    pub land_elev_p95_m: f64,
    #[serde(default)]
    pub land_ice_fraction: f64,
    #[serde(default)]
    pub active_hotspot_count: usize,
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
        let ice = plane_f32(model, FIELD_ICE).ok();

        let n = model.cell_count();
        let land_mask: Vec<bool> = (0..n).map(|c| ocean[c] < 0.5).collect();
        let mut land_area = 0.0;
        let mut land_ice_area = 0.0;
        let mut land_elevs: Vec<f64> = Vec::new();
        let (mut wl, mut sl, mut sl2) = (0.0, 0.0, 0.0);
        let (mut wo, mut so, mut so2) = (0.0, 0.0, 0.0);
        let (mut t_sum, mut q_sum) = (0.0, 0.0);
        for (c, &a) in area.iter().enumerate() {
            let z = f64::from(elev[c]);
            if land_mask[c] {
                land_area += a;
                wl += a;
                sl += a * z;
                sl2 += a * z * z;
                land_elevs.push(z);
                if ice.is_some_and(|v| f64::from(v[c]) > 1.0) {
                    land_ice_area += a;
                }
            } else {
                wo += a;
                so += a * z;
                so2 += a * z * z;
            }
            t_sum += a * f64::from(temp[c]);
            q_sum += a * f64::from(heat[c]);
        }
        land_elevs.sort_by(|a, b| a.total_cmp(b));
        let quantile = |p: f64| -> f64 {
            if land_elevs.is_empty() {
                0.0
            } else {
                land_elevs[((land_elevs.len() - 1) as f64 * p).round() as usize]
            }
        };
        let land_elev_p50_m = quantile(0.50);
        let land_elev_p95_m = quantile(0.95);
        let land_ice_fraction = if land_area > 0.0 {
            land_ice_area / land_area
        } else {
            0.0
        };

        // Connected land components (continents vs islands) and coastline speckle diagnostics.
        let mut seen = vec![false; n];
        let mut major_continent_count = 0usize;
        let mut island_count = 0usize;
        for c in 0..n {
            if !land_mask[c] || seen[c] {
                continue;
            }
            let mut q = VecDeque::from([c]);
            seen[c] = true;
            let mut cells = 0usize;
            let mut comp_area = 0.0;
            while let Some(u) = q.pop_front() {
                cells += 1;
                comp_area += area[u];
                for &v in &mesh.stencil_of(u)[1..] {
                    let v = v as usize;
                    if land_mask[v] && !seen[v] {
                        seen[v] = true;
                        q.push_back(v);
                    }
                }
            }
            if comp_area / total_area >= 0.005 {
                major_continent_count += 1;
            } else if cells >= 2 {
                island_count += 1;
            }
        }
        let land_cells = land_mask.iter().filter(|&&b| b).count();
        // Isolated 1-cell confetti pixels (8/8 ocean neighbours) or 1-neighbour hanging
        // whiskers (7/8 ocean neighbours) on the 8-neighbour cubed-sphere stencil.
        let speckle_cells = (0..n)
            .filter(|&c| {
                land_mask[c]
                    && mesh.stencil_of(c)[1..]
                        .iter()
                        .filter(|&&v| !land_mask[v as usize])
                        .count()
                        >= 7
            })
            .count();
        let coast_speckle_fraction = if land_cells > 0 {
            speckle_cells as f64 / land_cells as f64
        } else {
            0.0
        };
        let mut active_hotspot_count = 0usize;
        let mut emergent_volcanic_islands = 0usize;
        for h in &model.anchored_headers {
            if h.kind_id != KIND_VOLCANO
                || h.death_time_s.is_some_and(|t| t <= model.sim_time_s)
            {
                continue;
            }
            if let Some(p) = model.anchored_payloads.get(&h.stable_id) {
                let kind = p.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if kind.contains("shield") {
                    active_hotspot_count += 1;
                }
                if let Ok(cell) = mesh.locate(h.pos_unit) {
                    let cell = cell as usize;
                    let hb = p
                        .get("height_above_basement_m")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    if !land_mask[cell] && f64::from(elev[cell]) + hb > 0.0 {
                        emergent_volcanic_islands += 1;
                    }
                }
            }
        }
        island_count += emergent_volcanic_islands;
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
            ScorecardMetric::banded(
                "major_continent_count",
                major_continent_count as f64,
                "count",
                [3.0, 10.0],
                [2.0, 14.0],
            ),
            ScorecardMetric::banded(
                "island_count",
                island_count as f64,
                "count",
                [4.0, 300.0],
                [1.0, 600.0],
            ),
            ScorecardMetric::banded(
                "coast_speckle_fraction",
                coast_speckle_fraction,
                "1",
                [0.0, 0.06],
                [0.0, 0.14],
            ),
            ScorecardMetric::banded(
                "land_elev_p50_m",
                land_elev_p50_m,
                "m",
                [200.0, 1_200.0],
                [50.0, 2_000.0],
            ),
            ScorecardMetric::banded(
                "land_elev_p95_m",
                land_elev_p95_m,
                "m",
                [1_500.0, 6_500.0],
                [800.0, 8_500.0],
            ),
            ScorecardMetric::banded(
                "land_ice_fraction",
                land_ice_fraction,
                "1",
                [0.0, 0.25],
                [0.0, 0.45],
            ),
            ScorecardMetric::banded(
                "active_hotspot_count",
                active_hotspot_count as f64,
                "count",
                [10.0, 600.0],
                [3.0, 1_000.0],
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
            major_continent_count,
            island_count,
            coast_speckle_fraction,
            land_elev_p50_m,
            land_elev_p95_m,
            land_ice_fraction,
            active_hotspot_count,
            metrics,
        })
    }
}
