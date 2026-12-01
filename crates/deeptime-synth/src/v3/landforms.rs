// SPDX-License-Identifier: MPL-2.0
//! Heightfield, cap-rock and cave geometry of the anchored landform records the coupled engine
//! emits (`deeptime-landforms` kinds `0x0002_xxxx`, hydrology and structure wonders
//! `0x0003_xxxx`).
//!
//! Each record becomes a radially supported [`LandformSpec`]: a surface offset profile in the
//! record's normalized radius, an optional cap rock (volcanic edifice, granite dome, reef
//! limestone, evaporite, travertine, ...), a relief-noise suppression weight (smooth cones,
//! flat crater floors and playas), a cave-propensity bias (karst, lava tubes) and, for cenotes, a
//! pit-lake level. Payloads are the serialized landform structs; every field is optional with a
//! documented default, and a present non-finite number is an explicit error (D-04).
//!
//! The evaluator scales the support with the realization's `wonders` rule and widens it so the
//! realized flank slope stays walkable (vertical metres per block are fixed, horizontal are not).

use super::math::{atan2, cos, ridged3, scale3, sin, smoothstep, splitmix64, value_noise3};
use deeptime_model::{
    AnchoredKindId, DeepTimeError, DeepTimeResult, MaterialCatalog, MaterialId, StableId,
};
use serde_json::Value;

pub const KIND_VOLCANO: AnchoredKindId = AnchoredKindId(0x0002_0001);
pub const KIND_IMPACT_CRATER: AnchoredKindId = AnchoredKindId(0x0002_0002);
pub const KIND_KARST_FIELD: AnchoredKindId = AnchoredKindId(0x0002_0003);
pub const KIND_CENOTE: AnchoredKindId = AnchoredKindId(0x0002_0004);
pub const KIND_REEF_COMPLEX: AnchoredKindId = AnchoredKindId(0x0002_0005);
pub const KIND_GRANITE_DOME: AnchoredKindId = AnchoredKindId(0x0002_0006);
pub const KIND_PILLAR_FIELD: AnchoredKindId = AnchoredKindId(0x0002_0007);
pub const KIND_DUNE_ERG: AnchoredKindId = AnchoredKindId(0x0002_0008);
pub const KIND_CANYON: AnchoredKindId = AnchoredKindId(0x0003_0001);
pub const KIND_WATERFALL: AnchoredKindId = AnchoredKindId(0x0003_0002);
pub const KIND_FJORD: AnchoredKindId = AnchoredKindId(0x0003_0003);
pub const KIND_SALT_FLAT: AnchoredKindId = AnchoredKindId(0x0003_0004);
pub const KIND_SCABLAND: AnchoredKindId = AnchoredKindId(0x0003_0005);
pub const KIND_TRAVERTINE: AnchoredKindId = AnchoredKindId(0x0003_0006);
pub const KIND_TEPUI: AnchoredKindId = AnchoredKindId(0x0003_0007);

/// `true` for every kind with landform geometry.
pub fn is_landform_kind(kind: AnchoredKindId) -> bool {
    matches!(kind.0 >> 16, 0x0002 | 0x0003) && (kind.0 & 0xFFFF) >= 1 && (kind.0 & 0xFFFF) <= 8
}

/// Human-readable slug of a landform kind (sites metadata).
pub fn landform_slug(kind: AnchoredKindId) -> Option<&'static str> {
    Some(match kind {
        KIND_VOLCANO => "volcano",
        KIND_IMPACT_CRATER => "impact_crater",
        KIND_KARST_FIELD => "karst_field",
        KIND_CENOTE => "cenote",
        KIND_REEF_COMPLEX => "reef_complex",
        KIND_GRANITE_DOME => "granite_dome",
        KIND_PILLAR_FIELD => "pillar_field",
        KIND_DUNE_ERG => "dune_erg",
        KIND_CANYON => "canyon",
        KIND_WATERFALL => "waterfall",
        KIND_FJORD => "fjord",
        KIND_SALT_FLAT => "salt_flat",
        KIND_SCABLAND => "scabland",
        KIND_TRAVERTINE => "travertine",
        KIND_TEPUI => "tepui",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) enum LandformShape {
    Volcano {
        height_m: f64,
        exponent: f64,
        crater_r: f64,
        crater_depth_m: f64,
        gullies: f64,
        gully_amp: f64,
    },
    Crater {
        depth_m: f64,
        rim_m: f64,
        peak_r: f64,
        peak_m: f64,
    },
    Karst {
        relief_m: f64,
        spacing_m: f64,
    },
    Cenote {
        depth_m: f64,
        level_m: Option<f64>,
    },
    Reef,
    Dome {
        height_m: f64,
        exponent: f64,
    },
    Pillars {
        relief_m: f64,
        spacing_m: f64,
    },
    Dunes {
        height_m: f64,
        spacing_m: f64,
    },
    Canyon {
        depth_m: f64,
    },
    Waterfall {
        height_m: f64,
    },
    Fjord {
        water_depth_m: f64,
    },
    SaltFlat {
        evaporite_m: f64,
    },
    Scabland {
        depth_m: f64,
    },
    Travertine {
        height_m: f64,
    },
    Tepui {
        relief_m: f64,
    },
}

/// Parsed landform with its support radius and offset bounds.
#[derive(Clone, Copy, Debug)]
pub(super) struct LandformSpec {
    pub shape: LandformShape,
    /// Physical outer support radius (m).
    pub outer_m: f64,
    /// Largest raise (m) and largest cut (m) of the offset, for envelopes and slope scaling.
    pub raise_m: f64,
    pub cut_m: f64,
    pub cap: Option<MaterialId>,
    /// Axis azimuth (rad) from local east, for canyons, fjords and waterfalls.
    pub axis: f64,
    pub seed: u64,
}

/// Effect of all landforms on one column.
///
/// Positive constructional raises (volcanoes, domes, reefs, dunes) combine by envelope (`max`),
/// and negative erosional cuts (craters, canyons, fjords) combine by deepest cut (`min`), with
/// `offset_m = raise_m + cut_m`. That prevents overlapping hotspot volcanoes from stacking
/// linearly into unphysical 30+ km towers and keeps the combined offset strictly inside the
/// `[-max(cut_m), +max(raise_m)]` conservative surface envelope used by `MaterialEvaluator`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct LandformEffect {
    pub raise_m: f64,
    pub cut_m: f64,
    pub offset_m: f64,
    /// Fraction of the amplification relief removed (smooth cones, flat floors).
    pub suppress: f64,
    /// Cap rock thickness (m) below the surface and its material.
    pub cap_m: f64,
    pub cap: Option<MaterialId>,
    pub cap_formation: StableId,
    pub cave_bias: f64,
    pub cenote_level_m: Option<f64>,
}

fn opt(v: &Value, path: &[&str], id: StableId) -> DeepTimeResult<Option<f64>> {
    let mut cur = v;
    for key in path {
        match cur.get(key) {
            Some(next) => cur = next,
            None => return Ok(None),
        }
    }
    match cur {
        Value::Null => Ok(None),
        x => x
            .as_f64()
            .filter(|x| x.is_finite())
            .map(Some)
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!(
                    "landform record {id}: payload field '{}' is not a finite number",
                    path.join(".")
                ))
            }),
    }
}

fn material(catalog: &MaterialCatalog, keys: &[&str]) -> Option<MaterialId> {
    keys.iter().find_map(|k| catalog.resolve(k).ok())
}

impl LandformSpec {
    /// Parses a landform record; `None` for kinds without geometry.
    pub fn parse(
        kind: AnchoredKindId,
        payload: &Value,
        id: StableId,
        footprint_m: f64,
        catalog: &MaterialCatalog,
    ) -> DeepTimeResult<Option<Self>> {
        let f = |path: &[&str]| opt(payload, path, id);
        let seed = splitmix64(id.0 ^ 0x1A4D_F0E3);
        let axis = (seed >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU;
        let r = footprint_m.max(1.0);
        let (shape, outer_m, raise_m, cut_m, cap) = match kind {
            KIND_VOLCANO => {
                let base = f(&["base_radius_m"])?.filter(|x| *x > 0.0).unwrap_or(r);
                let eroded = f(&["gully", "eroded_fraction"])?
                    .unwrap_or(0.0)
                    .clamp(0.0, 0.95);
                let height = f(&["height_above_basement_m"])?
                    .unwrap_or(0.12 * base)
                    .max(0.0)
                    * (1.0 - eroded);
                let shield = payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.contains("shield") || k.contains("lip"));
                let exponent = f(&["profile_exponent"])?
                    .unwrap_or(if shield { 0.8 } else { 1.6 })
                    .clamp(0.5, 3.0);
                let caldera = f(&["caldera_diameter_m"])?.filter(|x| *x > 0.0);
                let crater_r = caldera.map_or(0.06, |d| (0.5 * d / base).clamp(0.04, 0.45));
                let crater_depth_m = if caldera.is_some() {
                    0.3 * height
                } else {
                    0.08 * height
                };
                let gullies = f(&["gully", "basin_count"])?
                    .unwrap_or(14.0)
                    .clamp(4.0, 40.0);
                let gully_amp = f(&["gully", "amplitude_m"])?
                    .map_or(0.06, |a| a / height.max(1.0))
                    .clamp(0.0, 0.2);
                (
                    LandformShape::Volcano {
                        height_m: height,
                        exponent,
                        crater_r,
                        crater_depth_m,
                        gullies: gullies.round(),
                        gully_amp,
                    },
                    1.1 * base,
                    height,
                    0.0,
                    material(catalog, &["basalt", "andesite"]),
                )
            }
            KIND_IMPACT_CRATER => {
                let d = f(&["final_diameter_m"])?.filter(|x| *x > 0.0).unwrap_or(r);
                let relief = f(&["relief_fraction"])?.unwrap_or(1.0).clamp(0.05, 1.0);
                let depth = f(&["final_depth_m"])?.unwrap_or(0.2 * d).max(0.0) * relief;
                let rim = f(&["rim_height_m"])?.unwrap_or(0.04 * d).max(0.0) * relief;
                let peak = f(&["central_peak_diameter_m"])?.filter(|x| *x > 0.0);
                (
                    LandformShape::Crater {
                        depth_m: depth,
                        rim_m: rim,
                        peak_r: peak.map_or(0.0, |p| (p / d).clamp(0.0, 0.4)),
                        peak_m: if peak.is_some() { 0.45 * depth } else { 0.0 },
                    },
                    1.5 * d,
                    rim.max(0.45 * depth),
                    depth,
                    material(catalog, &["impact_breccia", "impact_melt"]),
                )
            }
            KIND_KARST_FIELD => {
                let area = f(&["area_m2"])?.filter(|x| *x > 0.0);
                let outer = area.map_or(r, |a| (a / std::f64::consts::PI).sqrt());
                let relief = f(&["tower_relief_m"])?.unwrap_or(120.0).clamp(0.0, 600.0);
                let width = f(&["tower_width_m"])?.unwrap_or(250.0).max(20.0);
                (
                    LandformShape::Karst {
                        relief_m: relief,
                        spacing_m: 2.5 * width,
                    },
                    outer,
                    relief,
                    0.0,
                    None,
                )
            }
            KIND_CENOTE => {
                let width = f(&["width_m"])?.unwrap_or(60.0).max(4.0);
                let depth = f(&["depth_m"])?.unwrap_or(40.0).max(2.0);
                (
                    LandformShape::Cenote {
                        depth_m: depth,
                        level_m: f(&["level_elevation_m"])?,
                    },
                    0.5 * width,
                    0.0,
                    depth,
                    None,
                )
            }
            KIND_REEF_COMPLEX => (
                LandformShape::Reef,
                r,
                0.0,
                0.0,
                material(catalog, &["limestone", "chalk"]),
            ),
            KIND_GRANITE_DOME => {
                let axes = payload
                    .get("inputs")
                    .and_then(|i| i.get("semi_axes_m"))
                    .and_then(Value::as_array)
                    .map(|v| v.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
                    .unwrap_or_default();
                let (sa, sb, sc) = match axes[..] {
                    [x, y, z] if x > 0.0 && y > 0.0 && z > 0.0 => (x, y, z),
                    _ => (r, r, 0.3 * r),
                };
                let exponent = f(&["inputs", "shape_exponent"])?
                    .unwrap_or(2.0)
                    .clamp(1.0, 6.0);
                (
                    LandformShape::Dome {
                        height_m: sc,
                        exponent,
                    },
                    1.05 * sa.max(sb),
                    sc,
                    0.0,
                    material(catalog, &["granite", "granodiorite"]),
                )
            }
            KIND_PILLAR_FIELD => {
                let relief = f(&["inputs", "relief_to_base_level_m"])?
                    .unwrap_or(120.0)
                    .clamp(0.0, 500.0);
                let spacing = payload
                    .get("inputs")
                    .and_then(|i| i.get("joint_spacing_m"))
                    .and_then(Value::as_array)
                    .and_then(|v| v.first())
                    .and_then(Value::as_f64)
                    .filter(|x| x.is_finite() && *x > 0.0)
                    .unwrap_or(80.0)
                    .max(10.0);
                (
                    LandformShape::Pillars {
                        relief_m: relief,
                        spacing_m: 2.0 * spacing,
                    },
                    r,
                    relief,
                    0.0,
                    material(catalog, &["sandstone", "quartzite"]),
                )
            }
            KIND_DUNE_ERG => {
                let height = f(&["dune_height_m"])?
                    .or(f(&["height_m"])?)
                    .unwrap_or(40.0)
                    .clamp(1.0, 300.0);
                let spacing = f(&["wavelength_m"])?
                    .or(f(&["spacing_m"])?)
                    .unwrap_or(20.0 * height)
                    .max(50.0);
                (
                    LandformShape::Dunes {
                        height_m: height,
                        spacing_m: spacing,
                    },
                    r,
                    height,
                    0.0,
                    material(catalog, &["sand"]),
                )
            }
            KIND_CANYON => {
                let depth = f(&["incision_m"])?.unwrap_or(400.0).clamp(0.0, 3_000.0);
                (
                    LandformShape::Canyon { depth_m: depth },
                    r,
                    0.0,
                    depth,
                    None,
                )
            }
            KIND_WATERFALL => {
                let h = f(&["height_m"])?.unwrap_or(60.0).clamp(0.0, 1_000.0);
                (
                    LandformShape::Waterfall { height_m: h },
                    r,
                    0.5 * h,
                    0.5 * h,
                    None,
                )
            }
            KIND_FJORD => {
                let depth = f(&["water_depth_m"])?.unwrap_or(300.0).clamp(10.0, 2_000.0);
                (
                    LandformShape::Fjord {
                        water_depth_m: depth,
                    },
                    r,
                    0.0,
                    depth,
                    None,
                )
            }
            KIND_SALT_FLAT => {
                let evap = f(&["evaporite_m"])?.unwrap_or(5.0).clamp(0.5, 200.0);
                (
                    LandformShape::SaltFlat { evaporite_m: evap },
                    r,
                    0.0,
                    0.0,
                    material(catalog, &["halite", "gypsum"]),
                )
            }
            KIND_SCABLAND => (
                LandformShape::Scabland { depth_m: 60.0 },
                r,
                0.0,
                60.0,
                material(catalog, &["basalt"]),
            ),
            KIND_TRAVERTINE => (
                LandformShape::Travertine { height_m: 30.0 },
                r,
                30.0,
                0.0,
                material(catalog, &["travertine", "limestone"]),
            ),
            KIND_TEPUI => {
                let relief = f(&["relief_m"])?.unwrap_or(800.0).clamp(0.0, 3_000.0);
                (
                    LandformShape::Tepui { relief_m: relief },
                    r,
                    relief,
                    0.0,
                    material(catalog, &["quartzite", "sandstone"]),
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(Self {
            shape,
            outer_m: outer_m.max(1.0),
            raise_m,
            cut_m,
            cap,
            axis,
            seed,
        }))
    }

    /// Ratio of the outer support to the radius at which the main relief ends.
    fn relief_extent(&self) -> f64 {
        match self.shape {
            LandformShape::Crater { .. } => 1.0 / 3.0,
            LandformShape::Volcano { .. } => 1.0 / 1.1,
            _ => 1.0,
        }
    }

    /// Smallest realized outer radius (blocks) keeping flank slopes under `max_slope`.
    pub fn slope_footprint_blocks(&self, land_m: f64, max_slope: f64) -> f64 {
        let relief_blocks = self.raise_m.max(self.cut_m) / land_m;
        relief_blocks / max_slope / self.relief_extent()
    }

    /// Evaluates the landform at normalized outer radius `rho` (< 1), local direction
    /// `(cos_t, sin_t)` from the centre in the east/north frame, planet direction `dir`, the
    /// macro surface `e_pre` and the radius-to-metre factor `metres_per_rho`.
    #[allow(clippy::too_many_arguments)]
    pub fn eval(
        &self,
        id: StableId,
        rho: f64,
        (cos_t, sin_t): (f64, f64),
        dir: [f64; 3],
        radius_m: f64,
        e_pre: f64,
        voxel_m: f64,
        acc: &mut LandformEffect,
    ) {
        let taper = smoothstep(1.0, 0.85, rho);
        let mut offset = 0.0;
        let mut suppress: f64 = 0.0;
        let mut cap_m = 0.0;
        let mut cave = 0.0;
        // Coordinates along and across the record's axis, in outer-radius units.
        let (sa, ca) = super::math::sin_cos(self.axis);
        let along = rho * (cos_t * ca + sin_t * sa);
        let across = rho * (sin_t * ca - cos_t * sa);
        let noise = |wavelength_m: f64, salt: u64| {
            value_noise3(
                self.seed ^ salt,
                scale3(dir, radius_m / wavelength_m.max(1.0)),
            )
        };
        match self.shape {
            LandformShape::Volcano {
                height_m,
                exponent,
                crater_r,
                crater_depth_m,
                gullies,
                gully_amp,
            } => {
                let r = rho * 1.1;
                if r < 1.0 {
                    let cone = |x: f64| height_m * super::math::powf(1.0 - x, exponent);
                    let mut h = if r < crater_r {
                        let t = r / crater_r;
                        cone(crater_r) - crater_depth_m * (1.0 - t * t)
                    } else {
                        cone(r)
                    };
                    if r >= crater_r {
                        let theta = atan2(sin_t, cos_t);
                        let g = 0.5 + 0.5 * cos(gullies * theta);
                        h *=
                            1.0 - gully_amp * g * smoothstep(0.1, 0.5, r) * smoothstep(1.0, 0.6, r);
                    }
                    offset = h;
                    // A solidified feeder throat under the summit.
                    let throat = if r < crater_r.max(0.03) {
                        0.15 * height_m + 200.0
                    } else {
                        0.0
                    };
                    cap_m = h + throat + voxel_m;
                    cave = if (0.2..0.9).contains(&r) { 0.6 } else { 0.0 };
                }
                suppress = smoothstep(1.0, 0.6, r);
            }
            LandformShape::Crater {
                depth_m,
                rim_m,
                peak_r,
                peak_m,
            } => {
                let r = rho * 3.0;
                let mut h = if r < 1.0 {
                    let r2 = r * r;
                    -depth_m * (1.0 - r2) + rim_m * r2 * r2
                } else {
                    rim_m / (r * r * r) * smoothstep(3.0, 2.2, r)
                };
                if peak_r > 0.0 && r < peak_r {
                    let t = 1.0 - r / peak_r;
                    h += peak_m * t * t;
                }
                offset = h;
                suppress = smoothstep(1.4, 0.9, r);
                if r < 1.0 {
                    cap_m = (0.15 * depth_m).max(voxel_m) * (1.0 - r * r);
                }
            }
            LandformShape::Karst {
                relief_m,
                spacing_m,
            } => {
                let n = noise(spacing_m, 0x7A51);
                offset = relief_m * smoothstep(0.2, 0.45, n) * taper;
                cave = 1.0 * taper;
            }
            LandformShape::Cenote { depth_m, level_m } => {
                let wall = smoothstep(1.0, 0.85, rho);
                offset = -depth_m * wall;
                if rho < 0.9 {
                    let lowest = e_pre - 2.0 * voxel_m;
                    acc.cenote_level_m =
                        Some(level_m.map_or(e_pre - 0.6 * depth_m, |l| l.min(lowest)));
                }
                cave = 0.8;
            }
            LandformShape::Reef => {
                let ring = super::math::smoothstep(0.18, 0.0, (rho - 0.7).abs());
                let lagoon = smoothstep(0.58, 0.45, rho);
                let crest = -0.5 * voxel_m;
                let floor = -15.0;
                let raise_ring = (crest - e_pre).max(0.0) * ring;
                let raise_lagoon = (floor - e_pre).max(0.0) * lagoon;
                offset = raise_ring.max(raise_lagoon);
                cap_m = offset + voxel_m;
            }
            LandformShape::Dome { height_m, exponent } => {
                let r = rho * 1.05;
                if r < 1.0 {
                    let inner = 1.0 - super::math::powf(r, exponent);
                    offset = height_m * super::math::powf(inner.max(0.0), 1.0 / exponent);
                    cap_m = offset + 2.0 * height_m;
                }
                suppress = smoothstep(1.0, 0.7, r);
            }
            LandformShape::Pillars {
                relief_m,
                spacing_m,
            } => {
                let n = noise(spacing_m, 0x9111);
                offset = relief_m * smoothstep(0.3, 0.5, n) * taper;
                cap_m = offset + voxel_m;
            }
            LandformShape::Dunes {
                height_m,
                spacing_m,
            } => {
                let p = scale3(dir, radius_m / spacing_m);
                offset = height_m * ridged3(self.seed ^ 0xD00E, p, 2, 1.0) * taper;
                cap_m = offset + 2.0 * voxel_m;
                suppress = 0.8 * taper;
            }
            LandformShape::Canyon { depth_m } => {
                let wiggle = 0.06 * sin(9.0 * along + (self.seed & 0xFF) as f64);
                let u = (across - wiggle).abs() / 0.14;
                if u < 1.0 {
                    let bench = (u * 4.0).floor() / 4.0;
                    offset = -depth_m * (1.0 - bench) * smoothstep(1.0, 0.75, along.abs());
                    suppress = 1.0;
                }
            }
            LandformShape::Waterfall { height_m } => {
                let step = smoothstep(-0.03, 0.03, along) - 0.5;
                offset = height_m * step * smoothstep(1.0, 0.6, across.abs() / 0.5) * taper;
            }
            LandformShape::Fjord { water_depth_m } => {
                let u = across.abs() / 0.12;
                if u < 1.0 && e_pre > -water_depth_m {
                    let wall = 1.0 - u * u * u * u;
                    offset = (-water_depth_m - e_pre) * wall * smoothstep(1.0, 0.7, along.abs());
                    suppress = wall;
                }
            }
            LandformShape::SaltFlat { evaporite_m } => {
                suppress = smoothstep(1.0, 0.7, rho);
                if rho < 0.9 {
                    cap_m = evaporite_m.max(voxel_m);
                }
            }
            LandformShape::Scabland { depth_m } => {
                let n = noise(3_000.0, 0x5CAB).abs();
                if n < 0.12 {
                    offset = -depth_m * (1.0 - n / 0.12) * taper;
                }
                cap_m = (-offset).max(0.0) + voxel_m;
            }
            LandformShape::Travertine { height_m } => {
                let h = height_m * (1.0 - rho).max(0.0);
                let step = 2.0 * voxel_m;
                offset = (h / step).floor() * step;
                cap_m = offset + voxel_m;
            }
            LandformShape::Tepui { relief_m } => {
                offset = relief_m * smoothstep(0.72, 0.62, rho);
                cap_m = offset + 50.0;
                suppress = smoothstep(0.75, 0.6, rho);
            }
        }
        if offset > 0.0 {
            acc.raise_m = acc.raise_m.max(offset);
        } else if offset < 0.0 {
            acc.cut_m = acc.cut_m.min(offset);
        }
        acc.offset_m = acc.raise_m + acc.cut_m;
        acc.suppress = acc.suppress.max(suppress);
        acc.cave_bias = acc.cave_bias.max(cave);
        if let Some(m) = self.cap
            && cap_m > acc.cap_m
        {
            acc.cap_m = cap_m;
            acc.cap = Some(m);
            acc.cap_formation = id;
        }
    }
}
