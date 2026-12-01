// SPDX-License-Identifier: MPL-2.0
//! Mineral bodies in voxels: commodity identity, flexible `0x0005_0001` payload parsing, and the
//! zoned depth intervals (dense core, dithered alteration halo, gossan cap, supergene blanket)
//! that the evaluator and the interval chunk compiler share.
//!
//! The engine writes mineral bodies as `MINERAL_BODY_KIND` (`0x0005_0001`) with a serialized
//! `DepositState` payload: `kind`, `host_formation_id`, `offset_m`, `thickness_m`,
//! `original_tonnage_kg`, `irreversible_eroded_kg`, `provenance`. Richer producers may add
//! `top_depth_m` / `bottom_depth_m`, `primary_commodity`, `grade`, `products` and a `body`
//! object (`shape`, `rx_m`, `ry_m`, `rz_m`, `yaw_deg`, `dip_deg`, `zones`). Every optional field
//! has a documented default, and a present but non-finite number is an explicit error (D-04).
//!
//! Commodity names are geological (iron, copper, ...). Mapping them to game blocks is Tier 3.

use deeptime_model::{DeepTimeError, DeepTimeResult, StableId, StrataStack};
use serde_json::Value;

/// Anchored kind of engine mineral bodies (`deeptime_minerals::deposits::MINERAL_BODY_KIND`).
pub const ANCHORED_KIND_MINERAL_BODY: deeptime_model::AnchoredKindId =
    deeptime_model::AnchoredKindId(0x0005_0001);

/// Primary commodity carried by an ore voxel. Codes are stable wire values (`0` means none).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u16)]
pub enum OreCommodity {
    Iron = 1,
    Copper = 2,
    Gold = 3,
    Silver = 4,
    Coal = 5,
    Zinc = 6,
    Lead = 7,
    Nickel = 8,
    Platinum = 9,
    Molybdenum = 10,
    Diamond = 11,
    Uranium = 12,
    Oil = 13,
    Travertine = 14,
    Tin = 15,
    Phosphate = 16,
}

impl OreCommodity {
    pub const ALL: [Self; 16] = [
        Self::Iron,
        Self::Copper,
        Self::Gold,
        Self::Silver,
        Self::Coal,
        Self::Zinc,
        Self::Lead,
        Self::Nickel,
        Self::Platinum,
        Self::Molybdenum,
        Self::Diamond,
        Self::Uranium,
        Self::Oil,
        Self::Travertine,
        Self::Tin,
        Self::Phosphate,
    ];

    pub fn code(self) -> u16 {
        self as u16
    }

    pub fn from_code(code: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.code() == code)
    }

    /// Canonical lowercase name (the `ore_blocks` binding key in Tier 3).
    pub fn name(self) -> &'static str {
        match self {
            Self::Iron => "iron",
            Self::Copper => "copper",
            Self::Gold => "gold",
            Self::Silver => "silver",
            Self::Coal => "coal",
            Self::Zinc => "zinc",
            Self::Lead => "lead",
            Self::Nickel => "nickel",
            Self::Platinum => "platinum",
            Self::Molybdenum => "molybdenum",
            Self::Diamond => "diamond",
            Self::Uranium => "uranium",
            Self::Oil => "oil",
            Self::Travertine => "travertine",
            Self::Tin => "tin",
            Self::Phosphate => "phosphate",
        }
    }

    /// Parses a commodity or product name: `"iron"`, `"c:iron"`, `"Fe"`, `"crude_oil"`, ...
    pub fn from_name(name: &str) -> Option<Self> {
        let n = name.trim().to_ascii_lowercase();
        let n = n.rsplit(':').next().unwrap_or(&n);
        Some(match n {
            "iron" | "fe" | "hematite" | "magnetite" => Self::Iron,
            "copper" | "cu" => Self::Copper,
            "gold" | "au" => Self::Gold,
            "silver" | "ag" => Self::Silver,
            "coal" | "lignite" | "anthracite" => Self::Coal,
            "zinc" | "zn" => Self::Zinc,
            "lead" | "pb" => Self::Lead,
            "nickel" | "ni" => Self::Nickel,
            "platinum" | "pt" | "pge" => Self::Platinum,
            "molybdenum" | "mo" => Self::Molybdenum,
            "diamond" | "diamonds" => Self::Diamond,
            "uranium" | "u" => Self::Uranium,
            "oil" | "crude_oil" | "petroleum" | "gas" | "natural_gas" => Self::Oil,
            "travertine" => Self::Travertine,
            "tin" | "sn" => Self::Tin,
            "phosphate" | "phosphorite" => Self::Phosphate,
            _ => return None,
        })
    }

    /// `true` for solid ore minerals. Fluids (oil) and building stone (travertine) are not ore
    /// blocks; Tier 3 renders them only through an explicit binding.
    pub fn is_solid_ore(self) -> bool {
        !matches!(self, Self::Oil | Self::Travertine)
    }

    /// Default primary commodity of a deposit kind (`DepositKind` snake case or a deposits.json
    /// id such as `"deeptime:porphyry_cu_mo_au"`).
    pub fn for_deposit_kind(kind: &str) -> Option<Self> {
        let k = kind.to_ascii_lowercase().replace(['-', ' '], "_");
        let k = k.rsplit(':').next().unwrap_or(&k).to_string();
        let has = |s: &str| k.contains(s);
        Some(
            if has("bif") || has("gossan") || has("iron") || has("_fe") {
                Self::Iron
            } else if has("diamond") {
                Self::Diamond
            } else if has("impact_u") || has("basin_u") || has("uranium") {
                Self::Uranium
            } else if has("ni_cu") || has("nicu") || has("nickel") {
                Self::Nickel
            } else if has("porphyry") || has("vms") || has("supergene") || has("copper") {
                Self::Copper
            } else if has("orogenic") || has("placer") || has("gold") {
                Self::Gold
            } else if has("coal") {
                Self::Coal
            } else if has("mvt") || has("sedex") || has("zinc") || has("hydrothermal_cu_zn") {
                Self::Zinc
            } else if has("petroleum") || has("oil") {
                Self::Oil
            } else if has("travertine") {
                Self::Travertine
            } else {
                return None;
            },
        )
    }
}

/// Geometric family of a mineral body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyShape {
    /// Stratabound lens: thin vertically, broad horizontally (default).
    Lens,
    /// Ellipsoidal stock (porphyry, VMS mound).
    Ellipsoid,
    /// Vertical pipe (kimberlite, breccia pipe).
    Pipe,
    /// Dipping tabular vein.
    Vein,
}

impl BodyShape {
    fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "ellipsoid" | "stock" | "mound" | "blob" => Self::Ellipsoid,
            "pipe" | "cylinder" | "chimney" => Self::Pipe,
            "vein" | "sheet" | "dyke" | "dike" | "lode" => Self::Vein,
            _ => Self::Lens,
        }
    }
}

/// Which outer zones a body carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ZoneSet {
    pub halo: bool,
    pub gossan: bool,
    pub supergene: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum BodyDepth {
    Explicit {
        top_m: f64,
        bottom_m: f64,
    },
    Lens {
        host: StableId,
        offset_m: f64,
        thickness_m: f64,
    },
}

/// Parsed, validated mineral body record (shape in metres, before the realization's scale rules).
#[derive(Clone, Copy, Debug)]
pub(super) struct MineralBodySpec {
    pub commodity: Option<OreCommodity>,
    pub grade: f64,
    pub depth: BodyDepth,
    pub shape: BodyShape,
    pub rx_m: f64,
    pub ry_m: f64,
    pub rz_m: Option<f64>,
    pub yaw_rad: f64,
    pub tan_dip: f64,
    pub zones: ZoneSet,
}

fn opt_f64(v: &Value, key: &str, id: StableId) -> DeepTimeResult<Option<f64>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x
            .as_f64()
            .filter(|x| x.is_finite())
            .map(Some)
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!(
                    "mineral body {id}: payload field '{key}' is not a finite number"
                ))
            }),
    }
}

fn stable_id_of(v: &Value) -> Option<StableId> {
    match v {
        Value::Number(n) => n.as_u64().map(StableId),
        Value::String(s) => s.parse::<u64>().ok().map(StableId),
        _ => None,
    }
}

/// Default zone set of a deposit kind (porphyry: halo, gossan, supergene; VMS: halo, gossan; ...).
fn default_zones(kind: &str) -> ZoneSet {
    let k = kind.to_ascii_lowercase();
    let has = |s: &str| k.contains(s);
    if has("porphyry") {
        ZoneSet {
            halo: true,
            gossan: true,
            supergene: true,
        }
    } else if has("vms") || has("ni_cu") || has("sedex") || has("gossan") {
        ZoneSet {
            halo: true,
            gossan: true,
            supergene: false,
        }
    } else if has("orogenic") || has("mvt") || has("hydrothermal") {
        ZoneSet {
            halo: true,
            gossan: false,
            supergene: false,
        }
    } else {
        ZoneSet::default()
    }
}

/// Default grade (0..1 game-scale richness) of a deposit kind when the payload has none.
fn default_grade(kind: &str) -> f64 {
    let k = kind.to_ascii_lowercase();
    if k.contains("coal") || k.contains("bif") || k.contains("petroleum") {
        0.85
    } else if k.contains("placer") || k.contains("diamond") || k.contains("orogenic") {
        0.45
    } else {
        0.65
    }
}

impl MineralBodySpec {
    /// Parses a `0x0005_0001` payload. `footprint_m` is the header's footprint radius.
    pub fn parse(payload: &Value, id: StableId, footprint_m: f64) -> DeepTimeResult<Self> {
        let kind = payload
            .get("deposit_kind")
            .or_else(|| payload.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let commodity = payload
            .get("primary_commodity")
            .or_else(|| payload.get("commodity"))
            .and_then(Value::as_str)
            .and_then(OreCommodity::from_name)
            .or_else(|| {
                payload
                    .get("products")
                    .and_then(Value::as_array)
                    .and_then(|ps| {
                        ps.iter().find_map(|p| {
                            let name = p
                                .as_str()
                                .or_else(|| p.get("material").and_then(Value::as_str))
                                .or_else(|| p.get("commodity").and_then(Value::as_str))?;
                            OreCommodity::from_name(name)
                        })
                    })
            })
            .or_else(|| OreCommodity::for_deposit_kind(kind));
        let grade = match opt_f64(payload, "grade", id)? {
            Some(g) => g.clamp(0.0, 1.0),
            None => {
                // Depletion lowers richness: remaining / original tonnage when both exist.
                let base = default_grade(kind);
                let original = opt_f64(payload, "original_tonnage_kg", id)?;
                let remaining = opt_f64(payload, "remaining_tonnage_kg", id)?.or(
                    match (original, opt_f64(payload, "irreversible_eroded_kg", id)?) {
                        (Some(o), Some(e)) => Some(o - e),
                        _ => None,
                    },
                );
                match (original, remaining) {
                    (Some(o), Some(r)) if o > 0.0 => base * (0.35 + 0.65 * (r / o).clamp(0.0, 1.0)),
                    _ => base,
                }
            }
        };
        let top = opt_f64(payload, "top_depth_m", id)?;
        let bottom = opt_f64(payload, "bottom_depth_m", id)?;
        let depth = match (top, bottom) {
            (Some(top_m), Some(bottom_m)) => {
                if bottom_m <= top_m || top_m < 0.0 {
                    return Err(DeepTimeError::invalid_config(format!(
                        "mineral body {id}: needs 0 <= top_depth_m < bottom_depth_m"
                    )));
                }
                BodyDepth::Explicit { top_m, bottom_m }
            }
            _ => {
                let host = payload
                    .get("host_formation_id")
                    .and_then(stable_id_of)
                    .unwrap_or(StableId::ZERO);
                let offset_m = opt_f64(payload, "offset_m", id)?.unwrap_or(0.0).max(0.0);
                let thickness_m = opt_f64(payload, "thickness_m", id)?
                    .unwrap_or(10.0)
                    .max(0.0);
                BodyDepth::Lens {
                    host,
                    offset_m,
                    thickness_m,
                }
            }
        };
        let body = payload.get("body").filter(|b| b.is_object());
        let field = |key: &str| -> DeepTimeResult<Option<f64>> {
            match body {
                Some(b) => opt_f64(b, key, id),
                None => Ok(None),
            }
        };
        let shape = body
            .and_then(|b| b.get("shape"))
            .and_then(Value::as_str)
            .map_or_else(
                || {
                    if kind.contains("porphyry") || kind.contains("vms") {
                        BodyShape::Ellipsoid
                    } else if kind.contains("orogenic") {
                        BodyShape::Vein
                    } else {
                        BodyShape::Lens
                    }
                },
                BodyShape::parse,
            );
        let rx_m = field("rx_m")?.filter(|r| *r > 0.0).unwrap_or(footprint_m);
        let ry_m = field("ry_m")?.filter(|r| *r > 0.0).unwrap_or(rx_m);
        let rz_m = field("rz_m")?.filter(|r| *r > 0.0);
        let yaw_rad = field("yaw_deg")?.unwrap_or(0.0).to_radians();
        let dip = field("dip_deg")?
            .unwrap_or(70.0)
            .clamp(0.0, 85.0)
            .to_radians();
        let (sd, cd) = super::math::sin_cos(dip);
        let mut zones = default_zones(kind);
        if let Some(list) = body.and_then(|b| b.get("zones")).and_then(Value::as_array) {
            zones = ZoneSet::default();
            for z in list {
                let name = z
                    .as_str()
                    .or_else(|| z.get("kind").and_then(Value::as_str))
                    .or_else(|| z.get("name").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                zones.halo |= name.contains("halo") || name.contains("alteration");
                zones.gossan |= name.contains("gossan") || name.contains("cap");
                zones.supergene |= name.contains("supergene") || name.contains("blanket");
            }
        }
        Ok(Self {
            commodity,
            grade,
            depth,
            shape,
            rx_m,
            ry_m,
            rz_m,
            yaw_rad,
            tan_dip: sd / cd,
            zones,
        })
    }
}

/// Public description of a mineral body record (sites and probes).
#[derive(Clone, Debug, PartialEq)]
pub struct MineralBodyInfo {
    /// Deposit kind as written by the producer (`DepositKind` snake case), possibly empty.
    pub deposit_kind: String,
    pub commodity: Option<OreCommodity>,
    /// Every product commodity in payload order (the primary first when no list is given).
    pub products: Vec<OreCommodity>,
    /// Game-scale richness in `[0, 1]` (payload `grade`, else the kind default scaled by the
    /// surviving tonnage fraction).
    pub grade: f64,
    pub original_tonnage_kg: Option<f64>,
    pub remaining_tonnage_kg: Option<f64>,
    pub forming_event: Option<StableId>,
    pub host_formation_id: Option<StableId>,
    pub top_depth_m: Option<f64>,
    pub bottom_depth_m: Option<f64>,
    pub shape: &'static str,
}

/// Describes a `0x0005_0001` payload with the evaluator's own parsing rules.
pub fn mineral_body_info(
    payload: &Value,
    id: StableId,
    footprint_m: f64,
) -> DeepTimeResult<MineralBodyInfo> {
    let spec = MineralBodySpec::parse(payload, id, footprint_m)?;
    let deposit_kind = payload
        .get("deposit_kind")
        .or_else(|| payload.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut products: Vec<OreCommodity> = payload
        .get("products")
        .and_then(Value::as_array)
        .map(|ps| {
            ps.iter()
                .filter_map(|p| {
                    p.as_str()
                        .or_else(|| p.get("material").and_then(Value::as_str))
                        .or_else(|| p.get("commodity").and_then(Value::as_str))
                        .and_then(OreCommodity::from_name)
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(c) = spec.commodity
        && !products.contains(&c)
    {
        products.insert(0, c);
    }
    let original = opt_f64(payload, "original_tonnage_kg", id)?;
    let remaining = opt_f64(payload, "remaining_tonnage_kg", id)?.or(
        match (original, opt_f64(payload, "irreversible_eroded_kg", id)?) {
            (Some(o), Some(e)) => Some((o - e).max(0.0)),
            _ => None,
        },
    );
    let forming_event = payload
        .get("provenance")
        .and_then(|p| p.get("source_event"))
        .and_then(stable_id_of)
        .or_else(|| payload.get("forming_event").and_then(stable_id_of));
    let (top_depth_m, bottom_depth_m) = match spec.depth {
        BodyDepth::Explicit { top_m, bottom_m } => (Some(top_m), Some(bottom_m)),
        BodyDepth::Lens { .. } => (None, None),
    };
    let host_formation_id = match spec.depth {
        BodyDepth::Lens { host, .. } if host != StableId::ZERO => Some(host),
        _ => None,
    };
    Ok(MineralBodyInfo {
        deposit_kind,
        commodity: spec.commodity,
        products,
        grade: spec.grade,
        original_tonnage_kg: original,
        remaining_tonnage_kg: remaining,
        forming_event,
        host_formation_id,
        top_depth_m,
        bottom_depth_m,
        shape: match spec.shape {
            BodyShape::Lens => "lens",
            BodyShape::Ellipsoid => "ellipsoid",
            BodyShape::Pipe => "pipe",
            BodyShape::Vein => "vein",
        },
    })
}

/// Depth interval `(top, bottom)` below the solid surface of a host-formation lens in `stack`
/// (same walk as Studio's `lens_depths`): the lens sits `offset_m` above the host unit's base.
pub(super) fn lens_depths(
    stack: &StrataStack,
    host: StableId,
    offset_m: f64,
    thickness_m: f64,
) -> Option<(f64, f64)> {
    if host == StableId::ZERO {
        return None;
    }
    let limit = stack.truncation_index.min(stack.units.len());
    let mut top = 0.0;
    for u in stack.units[..limit].iter().rev() {
        let t = f64::from(u.remaining_thickness_m);
        if u.formation_id == host {
            let base = top + t.max(0.0);
            let lens_top = (base - offset_m - thickness_m).max(top);
            return Some((lens_top, (base - offset_m).max(lens_top)));
        }
        top += t.max(0.0);
    }
    None
}

/// Zoned depth intervals of one column through a body (`(top, bottom)`; empty when
/// `top > bottom`). Depths are below the original (unshifted) surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OreZones {
    pub core: (f64, f64),
    pub halo: (f64, f64),
    pub cap: (f64, f64),
    pub blanket: (f64, f64),
    pub core_grade: f32,
    pub halo_grade: f32,
    pub cap_grade: f32,
    pub blanket_grade: f32,
    /// Fraction of halo voxels holding ore, in 1/65536 (`u16::MAX` = all).
    pub halo_density: u16,
    pub cap_density: u16,
    pub cap_commodity: Option<OreCommodity>,
    pub blanket_commodity: Option<OreCommodity>,
}

impl OreZones {
    pub(super) const EMPTY: (f64, f64) = (f64::INFINITY, f64::NEG_INFINITY);

    /// `(grade, commodity override, density)` of the zone holding `depth`, highest priority
    /// first: supergene blanket, dense core, gossan cap, alteration halo.
    #[inline]
    pub(super) fn at(&self, depth: f64) -> Option<(f32, Option<Option<OreCommodity>>, u16)> {
        let inside = |(a, b): (f64, f64)| depth >= a && depth <= b;
        if inside(self.blanket) {
            Some((self.blanket_grade, Some(self.blanket_commodity), u16::MAX))
        } else if inside(self.core) {
            Some((self.core_grade, None, u16::MAX))
        } else if inside(self.cap) {
            Some((self.cap_grade, Some(self.cap_commodity), self.cap_density))
        } else if inside(self.halo) {
            Some((self.halo_grade, None, self.halo_density))
        } else {
            None
        }
    }

    /// Every interval boundary, for the compiled host-run cuts.
    pub(super) fn intervals(&self) -> [(f64, f64); 4] {
        [self.blanket, self.core, self.cap, self.halo]
    }
}

/// Vertical metres per realized land voxel used for minimum body thickness.
pub(super) struct BodyScale {
    pub min_half_thickness_m: f64,
    pub voxel_m: f64,
}

/// Builds a column's zones. `rho` is the column's normalized horizontal distance (< 1 inside),
/// `along_dip_m` its signed metric distance along the body's dip direction, `(top, bottom)` the
/// body's central depth interval in this column (from explicit depths or the host lens).
pub(super) fn column_zones(
    spec: &MineralBodySpec,
    taper_grade: f32,
    rho: f64,
    along_dip_m: f64,
    (top, bottom): (f64, f64),
    scale: &BodyScale,
) -> OreZones {
    let center = 0.5 * (top + bottom);
    let half = (0.5 * (bottom - top))
        .max(spec.rz_m.unwrap_or(0.0))
        .max(scale.min_half_thickness_m);
    let (center, profile) = match spec.shape {
        BodyShape::Pipe => (center, 1.0),
        BodyShape::Vein => (center + spec.tan_dip * along_dip_m, 1.0),
        BodyShape::Lens | BodyShape::Ellipsoid => (center, (1.0 - rho * rho).max(0.0).sqrt()),
    };
    let h = (half * profile).max(0.5 * scale.voxel_m);
    let core_on = rho < 0.6;
    let core = if core_on {
        let hc = h * (1.0 - rho / 0.6).max(0.0).sqrt().max(0.35);
        ((center - hc).max(0.0), center + hc)
    } else {
        OreZones::EMPTY
    };
    let halo = if spec.zones.halo {
        let hh = h * 1.8 + scale.voxel_m;
        ((center - hh).max(0.0), center + hh)
    } else if core_on {
        OreZones::EMPTY
    } else {
        ((center - h).max(0.0), center + h)
    };
    let top_of_body = (center - h).max(0.0);
    let cap = if spec.zones.gossan && rho < 0.8 && top_of_body < 12.0 * scale.voxel_m {
        (0.0, 2.5 * scale.voxel_m)
    } else {
        OreZones::EMPTY
    };
    let blanket = if spec.zones.supergene && rho < 0.9 {
        let thick = (0.35 * h).max(1.5 * scale.voxel_m);
        let base = (center - h).max(thick);
        ((base - thick).max(0.0), base)
    } else {
        OreZones::EMPTY
    };
    let g = taper_grade.clamp(0.0, 1.0);
    OreZones {
        core,
        halo,
        cap,
        blanket,
        core_grade: g,
        halo_grade: (g * 0.35).max(f32::MIN_POSITIVE),
        cap_grade: (g * 0.5).max(f32::MIN_POSITIVE),
        blanket_grade: (g * 1.4).clamp(f32::MIN_POSITIVE, 1.0),
        halo_density: if spec.zones.halo {
            (6_000.0 + 14_000.0 * f64::from(g)) as u16
        } else {
            u16::MAX
        },
        cap_density: 22_000,
        cap_commodity: Some(OreCommodity::Iron),
        // Supergene enrichment concentrates copper sulphides below the leached cap.
        blanket_commodity: Some(OreCommodity::Copper),
    }
}

/// Resolves the body's central depth interval in a column, falling back to the anchor cell's
/// stack and finally to an exhumed near-surface body when the host formation has eroded away.
pub(super) fn body_depths(
    spec: &MineralBodySpec,
    column_stack: &StrataStack,
    anchor_stack: Option<&StrataStack>,
) -> (f64, f64) {
    match spec.depth {
        BodyDepth::Explicit { top_m, bottom_m } => (top_m, bottom_m),
        BodyDepth::Lens {
            host,
            offset_m,
            thickness_m,
        } => lens_depths(column_stack, host, offset_m, thickness_m)
            .or_else(|| anchor_stack.and_then(|s| lens_depths(s, host, offset_m, thickness_m)))
            .unwrap_or((0.0, thickness_m.max(1.0))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commodity_inference_covers_every_engine_deposit_kind() {
        for (kind, c) in [
            ("bif", OreCommodity::Iron),
            ("iron_gossan", OreCommodity::Iron),
            ("porphyry_cu_au", OreCommodity::Copper),
            ("vms", OreCommodity::Copper),
            ("supergene_cu", OreCommodity::Copper),
            ("orogenic_au", OreCommodity::Gold),
            ("paleo_placer", OreCommodity::Gold),
            ("coal", OreCommodity::Coal),
            ("mvt_pb_zn", OreCommodity::Zinc),
            ("sedex", OreCommodity::Zinc),
            ("impact_ni_cu", OreCommodity::Nickel),
            ("impact_diamond", OreCommodity::Diamond),
            ("impact_u", OreCommodity::Uranium),
            ("petroleum_trap", OreCommodity::Oil),
            ("geothermal_travertine", OreCommodity::Travertine),
            ("deeptime:mvt_zn_pb", OreCommodity::Zinc),
        ] {
            assert_eq!(OreCommodity::for_deposit_kind(kind), Some(c), "{kind}");
        }
        for c in OreCommodity::ALL {
            assert_eq!(OreCommodity::from_code(c.code()), Some(c));
            assert_eq!(OreCommodity::from_name(c.name()), Some(c));
        }
        assert_eq!(
            OreCommodity::from_name("c:crude_oil"),
            Some(OreCommodity::Oil)
        );
        assert_eq!(OreCommodity::from_code(0), None);
    }

    #[test]
    fn payloads_parse_master_and_enriched_forms() {
        let id = StableId(9);
        let master = serde_json::json!({
            "kind": "porphyry_cu_au", "host_formation_id": 77u64, "offset_m": 2.0,
            "thickness_m": 5.0, "original_tonnage_kg": 1e9, "irreversible_eroded_kg": 5e8,
        });
        let s = MineralBodySpec::parse(&master, id, 1_000.0).unwrap();
        assert_eq!(s.commodity, Some(OreCommodity::Copper));
        assert!(matches!(
            s.depth,
            BodyDepth::Lens {
                host: StableId(77),
                ..
            }
        ));
        assert!(s.zones.supergene && s.zones.halo);
        assert!(s.grade > 0.0 && s.grade < 0.65);
        let rich = serde_json::json!({
            "deposit_kind": "bif", "top_depth_m": 10.0, "bottom_depth_m": 60.0,
            "primary_commodity": "c:gold", "grade": 0.9,
            "body": {"shape": "pipe", "rx_m": 300.0, "ry_m": 150.0, "yaw_deg": 30.0,
                     "zones": ["core", "halo"]},
        });
        let s = MineralBodySpec::parse(&rich, id, 1_000.0).unwrap();
        assert_eq!(s.commodity, Some(OreCommodity::Gold));
        assert_eq!(s.shape, BodyShape::Pipe);
        assert!(matches!(s.depth, BodyDepth::Explicit { .. }));
        assert!(s.zones.halo && !s.zones.gossan);
        assert_eq!(s.rx_m, 300.0);
        let bad = serde_json::json!({"kind": "coal", "grade": "x"});
        assert!(MineralBodySpec::parse(&bad, id, 1.0).is_err());
    }
}
