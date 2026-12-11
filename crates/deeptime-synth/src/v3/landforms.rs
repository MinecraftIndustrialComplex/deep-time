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
//! On a small world, where one block spans kilometres, that widening is bounded and the relief is
//! lowered instead ([`LandformSpec::scaled`]), so a wonder stays a local feature.
//!
//! Overlapping landforms do not stack: raises combine by their upper envelope and cuts by the
//! deepest cut ([`LandformEffect`]). Landforms that only exist on dry land (tepuis, domes, karst
//! towers, pillars, dunes, travertine) fade out toward the shore ([`LandformSpec::eval`]), and a
//! volcano's edifice height is fitted to the basement it stands on
//! ([`LandformSpec::on_basement`]).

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

/// Tallest tepui wall (m). The engine reports the plateau's stand above its neighbours, which
/// the macro surface already carries; the mesa adds only the cliff a real tepui shows.
const TEPUI_MAX_RELIEF_M: f64 = 900.0;
/// Share of a dome's radius taken by its outer flank ramp.
const DOME_FLANK: f64 = 0.3;
/// Narrowest elevation band (m) over which a land-only landform fades in above sea level.
const SHORE_FADE_MIN_M: f64 = 150.0;
/// Seafloor-to-summit limit of an edifice at Earth gravity (m): the engine's
/// `max_edifice_height_m`, `9 km * (g_E / g)`.
const EDIFICE_LIMIT_EARTH_M: f64 = 9_000.0;
const G_EARTH_M_S2: f64 = 9.806_65;
/// Share of the edifice limit that may stand above sea level on a sea-level basement. The
/// 9 km limit is calibrated on oceanic shields, which hide about half of their height under
/// water (Mauna Kea: 4.2 km of 9 to 10 km).
const SUBAERIAL_EDIFICE_SHARE: f64 = 0.5;
/// Summit ceiling gained per metre of basement elevation above sea level. High-standing crust is
/// itself a load on the lithosphere, so only half of its stand carries an edifice higher (Ojos
/// del Salado, 6.9 km, stands on a 4.5 km plateau; Kilimanjaro rises 4.9 km from a 0.9 km plain).
const SUMMIT_GAIN_PER_BASEMENT_M: f64 = 0.5;
/// Smallest edifice kept on a very high basement, as a share of the edifice limit.
const MIN_EDIFICE_SHARE: f64 = 0.1;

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
                // The engine nests the measured relief in the landform observation.
                let relief = f(&["relief_m"])?
                    .or(f(&["landform_observation", "metrics", "relief_m"])?)
                    .unwrap_or(800.0)
                    .clamp(0.0, TEPUI_MAX_RELIEF_M);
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

    /// The same landform with every vertical dimension multiplied by `k` (`0 < k <= 1`). The
    /// evaluator uses it when the support cannot widen enough to keep the flank slope walkable.
    pub fn scaled(mut self, k: f64) -> Self {
        use LandformShape as S;
        self.shape = match self.shape {
            S::Volcano {
                height_m,
                exponent,
                crater_r,
                crater_depth_m,
                gullies,
                gully_amp,
            } => S::Volcano {
                height_m: height_m * k,
                exponent,
                crater_r,
                crater_depth_m: crater_depth_m * k,
                gullies,
                gully_amp,
            },
            S::Crater {
                depth_m,
                rim_m,
                peak_r,
                peak_m,
            } => S::Crater {
                depth_m: depth_m * k,
                rim_m: rim_m * k,
                peak_r,
                peak_m: peak_m * k,
            },
            S::Karst {
                relief_m,
                spacing_m,
            } => S::Karst {
                relief_m: relief_m * k,
                spacing_m,
            },
            S::Cenote { depth_m, level_m } => S::Cenote {
                depth_m: depth_m * k,
                level_m,
            },
            S::Reef => S::Reef,
            S::Dome { height_m, exponent } => S::Dome {
                height_m: height_m * k,
                exponent,
            },
            S::Pillars {
                relief_m,
                spacing_m,
            } => S::Pillars {
                relief_m: relief_m * k,
                spacing_m,
            },
            S::Dunes {
                height_m,
                spacing_m,
            } => S::Dunes {
                height_m: height_m * k,
                spacing_m,
            },
            S::Canyon { depth_m } => S::Canyon {
                depth_m: depth_m * k,
            },
            S::Waterfall { height_m } => S::Waterfall {
                height_m: height_m * k,
            },
            S::Fjord { water_depth_m } => S::Fjord {
                water_depth_m: water_depth_m * k,
            },
            S::SaltFlat { evaporite_m } => S::SaltFlat { evaporite_m },
            S::Scabland { depth_m } => S::Scabland {
                depth_m: depth_m * k,
            },
            S::Travertine { height_m } => S::Travertine {
                height_m: height_m * k,
            },
            S::Tepui { relief_m } => S::Tepui {
                relief_m: relief_m * k,
            },
        };
        self.raise_m *= k;
        self.cut_m *= k;
        self
    }

    /// Fits a volcano to the basement it stands on, on a world with a sea. The engine grows
    /// every edifice toward one limit above its own basement, a limit calibrated on oceanic
    /// shields that rise from abyssal seafloor. Taken as is on a continental highland it puts a
    /// summit 10 km above the sea. Here the summit may reach `SUBAERIAL_EDIFICE_SHARE` of the
    /// limit plus `SUMMIT_GAIN_PER_BASEMENT_M` of the basement's stand above the sea, so a
    /// submarine shield still rises its full height to an island, while an edifice on high
    /// ground adds less the higher the ground already is. Other landforms are returned as is.
    pub fn on_basement(self, basement_m: f64, gravity_m_s2: f64) -> Self {
        let LandformShape::Volcano { height_m, .. } = self.shape else {
            return self;
        };
        if !(height_m > 0.0 && gravity_m_s2 > 0.0 && basement_m.is_finite()) {
            return self;
        }
        let limit = EDIFICE_LIMIT_EARTH_M * G_EARTH_M_S2 / gravity_m_s2;
        let ceiling =
            SUBAERIAL_EDIFICE_SHARE * limit + SUMMIT_GAIN_PER_BASEMENT_M * basement_m.max(0.0);
        let fitted = height_m.min((ceiling - basement_m).max(MIN_EDIFICE_SHARE * limit));
        self.scaled(fitted / height_m)
    }

    /// `true` for landforms that only exist on dry land; they fade out toward the shore.
    fn land_only(&self) -> bool {
        matches!(
            self.shape,
            LandformShape::Tepui { .. }
                | LandformShape::Dome { .. }
                | LandformShape::Karst { .. }
                | LandformShape::Pillars { .. }
                | LandformShape::Dunes { .. }
                | LandformShape::Travertine { .. }
        )
    }

    /// Smallest realized outer radius (blocks) keeping flank slopes under `max_slope`.
    pub fn slope_footprint_blocks(&self, land_m: f64, max_slope: f64) -> f64 {
        let relief_blocks = self.raise_m.max(self.cut_m) / land_m;
        relief_blocks / max_slope / self.relief_extent()
    }

    /// Evaluates the landform at normalized outer radius `rho` (< 1), local direction
    /// `(cos_t, sin_t)` from the centre in the east/north frame, planet direction `dir`, the
    /// macro surface `e_pre` and the land voxel height `voxel_m`. `has_sea` says whether zero
    /// elevation is a shoreline: land-only landforms then fade in over the first
    /// `max(SHORE_FADE_MIN_M, 2 * raise)` metres of macro elevation, so no mesa, dome or tower
    /// stands in the water and a coastal one rises with the land behind it, adding at most
    /// three quarters of the land's own slope.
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
        has_sea: bool,
        acc: &mut LandformEffect,
    ) {
        let shore = if has_sea && self.land_only() {
            let fade = smoothstep(0.0, (2.0 * self.raise_m).max(SHORE_FADE_MIN_M), e_pre);
            if fade <= 0.0 {
                return;
            }
            fade
        } else {
            1.0
        };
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
                    // Concave stratovolcanoes (`exponent >= 1`) taper smoothly to zero slope at
                    // the base. Convex shields (`exponent < 1`) would have an unbounded vertical
                    // cliff at `r -> 1` under `(1 - r)^exponent`, so realize shields with a smooth
                    // broad-summit / zero-slope-apron profile `(1 - r^2)^1.5`.
                    let cone = |x: f64| {
                        if exponent < 1.0 {
                            let q = (1.0 - x * x).max(0.0);
                            height_m * q * q.sqrt()
                        } else {
                            height_m * super::math::powf(1.0 - x, exponent)
                        }
                    };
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
                    // A superellipse stands vertical at its rim (at exponent 6 it is a cylinder
                    // with a rounded edge), so the outer flank is a ramp instead.
                    let inner = 1.0 - super::math::powf(r, exponent);
                    let dome = super::math::powf(inner.max(0.0), 1.0 / exponent);
                    offset = height_m * dome.min((1.0 - r) / DOME_FLANK);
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
                // A flat summit over the inner half and a talus ramp down to the plain.
                offset = relief_m * smoothstep(0.85, 0.52, rho);
                cap_m = offset + 50.0;
                suppress = smoothstep(0.9, 0.6, rho);
            }
        }
        let (offset, suppress, cap_m, cave) = (
            offset * shore,
            suppress * shore,
            cap_m * shore,
            cave * shore,
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::fixtures::process_specimen;

    fn parse(kind: AnchoredKindId, payload: serde_json::Value, footprint_m: f64) -> LandformSpec {
        let catalog = process_specimen().unwrap().material_catalog;
        LandformSpec::parse(kind, &payload, StableId(7), footprint_m, &catalog)
            .unwrap()
            .expect("landform kind")
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
    }

    /// Offset (m) of `spec` alone at radius `rho` over a macro surface at `e_pre`.
    fn offset(spec: &LandformSpec, rho: f64, e_pre: f64, has_sea: bool) -> f64 {
        let mut acc = LandformEffect::default();
        spec.eval(
            StableId(7),
            rho,
            (1.0, 0.0),
            [1.0, 0.0, 0.0],
            6_371_000.0,
            e_pre,
            10.5,
            has_sea,
            &mut acc,
        );
        acc.offset_m
    }

    #[test]
    fn tepui_reads_the_nested_relief_and_is_a_bounded_mesa_with_a_ramp() {
        let nested = serde_json::json!({
            "landform_observation": {
                "formation_event": 1u64,
                "metrics": {"process": "resistant_plateau", "relief_m": 430.0, "summit_width_m": 3.0e5},
            },
        });
        let t = parse(KIND_TEPUI, nested, 80_000.0);
        assert_eq!(
            t.raise_m, 430.0,
            "relief comes from the landform observation"
        );
        let flat = parse(KIND_TEPUI, serde_json::json!({"relief_m": 610.0}), 80_000.0);
        assert_eq!(flat.raise_m, 610.0, "a top-level relief wins");
        let tall = parse(
            KIND_TEPUI,
            serde_json::json!({"relief_m": 2_700.0}),
            80_000.0,
        );
        assert_eq!(tall.raise_m, TEPUI_MAX_RELIEF_M);
        assert_eq!(
            parse(KIND_TEPUI, serde_json::json!({}), 80_000.0).raise_m,
            800.0
        );

        // Flat summit, then a ramp over a third of the radius: no step of the profile is
        // steeper than one and a half times the mean ramp slope.
        let high = 5_000.0;
        assert_eq!(offset(&t, 0.3, high, true), 430.0);
        assert_eq!(offset(&t, 0.5, high, true), 430.0);
        assert_eq!(offset(&t, 0.86, high, true), 0.0);
        let mean_slope = 430.0 / (0.85 - 0.52);
        let mut steepest: f64 = 0.0;
        for k in 0..1_000 {
            let (a, b) = (k as f64 / 1_000.0, (k + 1) as f64 / 1_000.0);
            let fall = offset(&t, a, high, true) - offset(&t, b, high, true);
            assert!(fall >= 0.0, "the mesa only falls outward");
            steepest = steepest.max(fall * 1_000.0);
        }
        assert!(
            steepest <= 1.51 * mean_slope,
            "ramp slope {steepest} vs mean {mean_slope}"
        );
    }

    #[test]
    fn land_only_landforms_fade_out_at_the_shore_and_volcanoes_do_not() {
        let tepui = parse(KIND_TEPUI, serde_json::json!({"relief_m": 600.0}), 80_000.0);
        let dome = parse(
            KIND_GRANITE_DOME,
            serde_json::json!({"inputs": {"semi_axes_m": [4_000.0, 3_000.0, 500.0], "shape_exponent": 6.0}}),
            4_000.0,
        );
        for (spec, raise) in [(&tepui, 600.0), (&dome, 500.0)] {
            // Under water and at the waterline there is nothing; the raise grows with the land.
            assert_eq!(offset(spec, 0.0, -2_000.0, true), 0.0);
            assert_eq!(offset(spec, 0.0, 0.0, true), 0.0);
            let mut last = 0.0;
            for share in [0.05, 0.2, 0.5, 0.8, 0.99] {
                let o = offset(spec, 0.0, share * 2.0 * raise, true);
                assert!(o > last && o < raise, "raise {o} at {share} of the fade");
                last = o;
            }
            assert!(close(offset(spec, 0.0, 2.0 * raise, true), raise));
            // A world without a sea has no shoreline at zero elevation.
            assert!(close(offset(spec, 0.0, -2_000.0, false), raise));
        }
        // A volcanic island is real: the edifice keeps its height in deep water.
        let volcano = parse(
            KIND_VOLCANO,
            serde_json::json!({"kind": "shield", "height_above_basement_m": 6_000.0, "base_radius_m": 60_000.0}),
            60_000.0,
        );
        assert!(offset(&volcano, 0.3, -4_000.0, true) > 2_000.0);
    }

    #[test]
    fn dome_flank_is_a_ramp_not_a_cliff() {
        let dome = parse(
            KIND_GRANITE_DOME,
            serde_json::json!({"inputs": {"semi_axes_m": [4_000.0, 4_000.0, 600.0], "shape_exponent": 6.0}}),
            4_000.0,
        );
        // Radii are in units of the outer support, 1.05 times the dome radius.
        let rim = 1.0 / 1.05;
        assert!(close(offset(&dome, 0.0, 5_000.0, false), 600.0));
        assert_eq!(offset(&dome, rim + 1e-9, 5_000.0, false), 0.0);
        let flank_slope = 600.0 / (DOME_FLANK * rim);
        for k in 0..1_000 {
            let (a, b) = (k as f64 / 1_000.0, (k + 1) as f64 / 1_000.0);
            let fall = offset(&dome, a, 5_000.0, false) - offset(&dome, b, 5_000.0, false);
            assert!(
                (-1e-9..=1.001 * flank_slope / 1_000.0).contains(&fall),
                "fall of {fall} m between rho {a} and {b}"
            );
        }
    }

    #[test]
    fn volcano_height_follows_its_basement() {
        let volcano = |h: f64| {
            parse(
                KIND_VOLCANO,
                serde_json::json!({"kind": "shield", "height_above_basement_m": h, "base_radius_m": 60_000.0}),
                60_000.0,
            )
        };
        let g = G_EARTH_M_S2;
        let height = |spec: LandformSpec| match spec.shape {
            LandformShape::Volcano { height_m, .. } => {
                assert_eq!(height_m, spec.raise_m);
                height_m
            }
            _ => unreachable!(),
        };
        // A shield on abyssal seafloor keeps its full height and makes a 4.2 km island.
        assert_eq!(height(volcano(8_720.0).on_basement(-4_500.0, g)), 8_720.0);
        // On a sea-level basement the summit stops at half the edifice limit.
        assert!(close(height(volcano(6_518.0).on_basement(0.0, g)), 4_500.0));
        // On a 3.5 km highland the same record adds 2,750 m, not 6.5 km: summit 6,250 m.
        assert!(close(
            height(volcano(6_518.0).on_basement(3_500.0, g)),
            2_750.0
        ));
        // A small edifice is never raised to the ceiling, and a very high basement keeps a cone.
        assert_eq!(height(volcano(1_200.0).on_basement(3_500.0, g)), 1_200.0);
        assert!(close(
            height(volcano(6_518.0).on_basement(8_500.0, g)),
            900.0
        ));
        // The summit never falls as the basement rises, and the edifice never grows.
        let mut last = (f64::NEG_INFINITY, f64::INFINITY);
        for basement in (-6_000..=9_000).step_by(250) {
            let b = f64::from(basement);
            let h = height(volcano(8_000.0).on_basement(b, g));
            assert!(
                b + h >= last.0 - 1e-6 && h <= last.1 + 1e-6,
                "basement {b}: edifice {h}"
            );
            last = (b + h, h);
        }
        // Lower gravity carries taller edifices, as in the engine's limit.
        assert!(close(
            height(volcano(20_000.0).on_basement(0.0, g / 2.0)),
            9_000.0
        ));
        // The crater and the bounds scale with the cone.
        let (full, fitted) = (volcano(6_000.0), volcano(6_000.0).on_basement(4_000.0, g));
        let depth = |s: &LandformSpec| match s.shape {
            LandformShape::Volcano { crater_depth_m, .. } => crater_depth_m,
            _ => unreachable!(),
        };
        assert!(close(fitted.raise_m, 2_500.0));
        assert!((depth(&fitted) / depth(&full) - 2_500.0 / 6_000.0).abs() < 1e-12);
    }

    #[test]
    fn shield_volcano_has_no_base_cliff_singularity() {
        let shield = parse(
            KIND_VOLCANO,
            serde_json::json!({
                "kind": "hotspot_shield",
                "height_above_basement_m": 4_000.0,
                "base_radius_m": 60_000.0,
                "profile_exponent": 0.75,
                "caldera_diameter_m": 2_000.0,
            }),
            60_000.0,
        );
        let mut max_drop = 0.0f64;
        for k in 50..999 {
            let a = k as f64 / 1_000.0;
            let b = (k + 1) as f64 / 1_000.0;
            let drop = (offset(&shield, a, 0.0, false) - offset(&shield, b, 0.0, false)).abs();
            max_drop = max_drop.max(drop * 1_000.0);
        }
        // `(1 - r^2)^1.5` has bounded flank slope ~1.5 * 1.1 * height_m (<= 7,000 m per unit rho),
        // never the infinite vertical cliff at the base of `(1 - r)^0.75`.
        assert!(
            max_drop < 7_500.0,
            "shield flank slope spike {max_drop} m per unit rho"
        );
    }
}
