// SPDX-License-Identifier: MPL-2.0
//! Deposit-type catalog: the products, grade distributions, ore density, emplacement depth,
//! body geometry and zoning of every [`DepositKind`], read from data.
//!
//! Sources, all embedded at build time:
//! - `data/earthlike/deposits.json`: the deposit types (products, hosts, sizing, geometry,
//!   zoning, children, preservation depths).
//! - `data/earthlike/usgs/*.json`: the USGS grade-tonnage models. A product grade comes from
//!   the USGS model the type names in `sizing.grade_tonnage` wherever that model publishes a
//!   median for the grade (with its unit); the type's own `sizing.grades` design values are used
//!   only where the USGS model has none, and every realized grade records which one it used.
//! - `crates/deeptime-minerals/data/deposit_systems.json`: binds `DepositKind` to a type, adds
//!   the four v2 types `deposits.json` lacks, the unified body shape names, the stoichiometric
//!   grade ceilings and the constants of the child and impact systems.
//!
//! Grades are realized once per deposit from the percentiles by a draw keyed on the deposit id
//! (deterministic, D-07): a log-normal through the positive percentiles, conditional on the
//! product's presence, correlated with earlier products where the data lists a correlation,
//! and truncated at the commodity's stoichiometric ceiling (the mass fraction of the commodity
//! in its richest ore mineral), so no grade is ever physically impossible and none is clipped.
//! The contained mass of the primary commodity is physical (the mineral system's yield); the
//! ore tonnage follows as `contained / grade`, and the body volume as `ore / density`.

use crate::deposits::DepositKind;
use crate::{nonnegative, positive, require};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::Philox4x64;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DEPOSITS_JSON: &str = include_str!("../../../data/earthlike/deposits.json");
const SYSTEMS_JSON: &str = include_str!("../data/deposit_systems.json");
const USGS_JSON: [&str; 9] = [
    include_str!("../../../data/earthlike/usgs/bif_fe.json"),
    include_str!("../../../data/earthlike/usgs/coal.json"),
    include_str!("../../../data/earthlike/usgs/impact_structures.json"),
    include_str!("../../../data/earthlike/usgs/mvt_zn_pb.json"),
    include_str!("../../../data/earthlike/usgs/petroleum.json"),
    include_str!("../../../data/earthlike/usgs/placer_au.json"),
    include_str!("../../../data/earthlike/usgs/porphyry_cu.json"),
    include_str!("../../../data/earthlike/usgs/sedex_zn_pb.json"),
    include_str!("../../../data/earthlike/usgs/supergene_cu.json"),
];

/// Standard normal quantiles of the USGS p90, p50 and p10 (cumulative 0.1, 0.5, 0.9).
const USGS_QUANTILES: [f64; 3] = [0.1, 0.5, 0.9];

// ---------------------------------------------------------------------------------------------
// Raw schemas (unknown keys are ignored: the files carry provenance this crate does not read).
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawDepositsFile {
    deposits: Vec<RawType>,
}

#[derive(Clone, Deserialize)]
struct RawType {
    id: String,
    family: String,
    #[serde(default)]
    child_only: bool,
    products: Vec<RawProduct>,
    #[serde(default)]
    hosts: RawHosts,
    sizing: RawSizing,
    #[serde(default)]
    preservation: Option<RawPreservation>,
    geometry: RawGeometry,
    #[serde(default)]
    integration_myr: Option<f64>,
    #[serde(default)]
    weathering: Option<RawWeathering>,
}

#[derive(Clone, Deserialize)]
struct RawWeathering {
    max_top_depth_m: f64,
    min_water_table_m: f64,
    precip_mm: [f64; 2],
    max_erosion_m_myr: f64,
    grade_mult: [f64; 2],
    leach_depth_m: f64,
}

#[derive(Clone, Deserialize)]
struct RawProduct {
    material: String,
    #[serde(default)]
    grade_key: Option<String>,
    role: String,
}

#[derive(Clone, Default, Deserialize)]
struct RawHosts {
    #[serde(default)]
    any_of: Vec<String>,
}

#[derive(Clone, Deserialize)]
struct RawPct {
    p90: f64,
    p50: f64,
    p10: f64,
}

#[derive(Clone, Deserialize)]
struct RawGrade {
    p90: f64,
    p50: f64,
    p10: f64,
    #[serde(default = "one")]
    presence: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Clone, Deserialize)]
struct RawSizing {
    grade_tonnage: String,
    tonnage_mt: RawPct,
    #[serde(default)]
    grades: BTreeMap<String, RawGrade>,
    #[serde(default)]
    correlations: Vec<(String, String, f64)>,
    ore_density_t_m3: f64,
}

#[derive(Clone, Deserialize)]
struct RawPreservation {
    #[serde(default)]
    formation_depth_m: f64,
    #[serde(default)]
    vertical_extent_m: f64,
}

#[derive(Clone, Deserialize)]
struct RawZone {
    zone: String,
    #[serde(default)]
    d: Option<[f64; 2]>,
    #[serde(default)]
    v: Option<[f64; 2]>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    rock_class: Option<String>,
    #[serde(default)]
    grade_mult: Option<f64>,
}

#[derive(Clone, Deserialize)]
struct RawExtra {
    role: String,
    #[serde(default)]
    rock_class: Option<String>,
}

#[derive(Clone, Deserialize)]
struct RawChild {
    type_id: String,
    relation: String,
}

#[derive(Clone, Deserialize)]
struct RawGeometry {
    shape: String,
    aspect: [f64; 3],
    #[serde(default)]
    dip_deg: [f64; 2],
    #[serde(default)]
    rock_class: Option<String>,
    #[serde(default)]
    zoning: Vec<RawZone>,
    #[serde(default)]
    extra_bodies: Vec<RawExtra>,
    #[serde(default)]
    children: Vec<RawChild>,
}

#[derive(Deserialize)]
struct RawSource {
    key: String,
    #[serde(default)]
    citation: String,
}

#[derive(Deserialize)]
struct RawUsgsGrade {
    #[serde(default)]
    p90: Option<f64>,
    #[serde(default)]
    p50: Option<f64>,
    #[serde(default)]
    p10: Option<f64>,
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Deserialize)]
struct RawUsgs {
    id: String,
    title: String,
    #[serde(default)]
    sources: Vec<RawSource>,
    #[serde(default)]
    n_deposits: Option<u64>,
    #[serde(default)]
    grades: BTreeMap<String, RawUsgsGrade>,
}

#[derive(Deserialize)]
struct RawKind {
    #[serde(rename = "type")]
    type_id: String,
    emplacement: Emplacement,
    #[serde(default)]
    sulfide_fe_fraction: f64,
}

#[derive(Deserialize)]
struct RawValue<T> {
    value: T,
}

#[derive(Deserialize)]
struct RawSystemConstants {
    sulfide_oxidation_rate_s: RawValue<f64>,
    supergene_leach_efficiency: RawValue<f64>,
    impact_diamond_shock_pa: RawValue<f64>,
    impact_diamond_conversion: RawValue<f64>,
    target_carbon_mass_fraction: RawValue<BTreeMap<String, f64>>,
    melt_heat_j_kg: RawValue<f64>,
    fluid_heat_j_kg: RawValue<f64>,
    hydrothermal_metal_kg_m3: RawValue<f64>,
    groundwater_darcy_m_s: RawValue<f64>,
    groundwater_uranium_kg_m3: RawValue<f64>,
    uranium_mobility_oxygen_pa: RawValue<f64>,
    basement_felsic_m: RawValue<f64>,
}

#[derive(Deserialize)]
struct RawSystemsFile {
    kinds: BTreeMap<String, RawKind>,
    shapes: BTreeMap<String, String>,
    max_mass_fraction: BTreeMap<String, RawValue<f64>>,
    systems: RawSystemConstants,
    deposits: Vec<RawType>,
}

// ---------------------------------------------------------------------------------------------
// Resolved catalog.
// ---------------------------------------------------------------------------------------------

/// Whether a deposit forms at the surface or sea floor (and is buried by what follows) or
/// inside the crust at its type's formation depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Emplacement {
    Syngenetic,
    Epigenetic,
}

/// Unit a grade distribution is published in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradeUnit {
    Percent,
    GramsPerTonne,
}

impl GradeUnit {
    /// Mass fraction of one published unit.
    pub fn to_fraction(self) -> f64 {
        match self {
            Self::Percent => 0.01,
            Self::GramsPerTonne => 1e-6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Percent => "percent",
            Self::GramsPerTonne => "g/t",
        }
    }

    fn from_usgs(unit: &str) -> Option<Self> {
        let u = unit.to_ascii_lowercase();
        if u.contains("percent") {
            Some(Self::Percent)
        } else if u.contains("gram") {
            Some(Self::GramsPerTonne)
        } else {
            None
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        if key.ends_with("_pct") {
            Some(Self::Percent)
        } else if key.ends_with("_gpt") {
            Some(Self::GramsPerTonne)
        } else {
            None
        }
    }
}

/// Grade distribution of one product, in its published unit.
#[derive(Clone, Debug, PartialEq)]
pub struct GradeModel {
    pub key: String,
    pub unit: GradeUnit,
    /// USGS convention: `p90` is exceeded by 90 % of deposits (the small end).
    pub p90: f64,
    pub p50: f64,
    pub p10: f64,
    /// Share of deposits that carry the product at all.
    pub presence: f64,
    /// `usgs:<model> (<source key>)` or `design:<type id>`.
    pub basis: String,
}

impl GradeModel {
    /// Log-normal `(mu, sigma)` of the present deposits, fitted (least squares in `z`) through
    /// the positive percentiles at their quantiles conditional on presence. `None` when no
    /// percentile is positive; a single positive percentile takes `sigma_single`.
    fn lognormal(&self, sigma_single: f64) -> Option<(f64, f64)> {
        let p = self.presence;
        let mut pts = Vec::new();
        for (q, x) in USGS_QUANTILES.iter().zip([self.p90, self.p50, self.p10]) {
            let qc = (q - (1.0 - p)) / p;
            if x > 0.0 && qc > 0.0 && qc < 1.0 {
                pts.push((inv_norm_cdf(qc), x.ln()));
            }
        }
        match pts.len() {
            0 => None,
            1 => Some((pts[0].1 - sigma_single * pts[0].0, sigma_single)),
            _ => {
                let m = pts.len() as f64;
                let zb = pts.iter().map(|p| p.0).sum::<f64>() / m;
                let yb = pts.iter().map(|p| p.1).sum::<f64>() / m;
                let sxx: f64 = pts.iter().map(|p| (p.0 - zb).powi(2)).sum();
                let sxy: f64 = pts.iter().map(|p| (p.0 - zb) * (p.1 - yb)).sum();
                let sigma = if sxx > 0.0 { (sxy / sxx).max(0.0) } else { 0.0 };
                Some((yb - sigma * zb, sigma))
            }
        }
    }
}

/// One product of a deposit type.
#[derive(Clone, Debug, PartialEq)]
pub struct ProductDef {
    pub commodity: String,
    pub grade_key: Option<String>,
    /// `primary`, `coproduct` or `byproduct`.
    pub role: String,
}

/// A zone of a body (radial shell or vertical layer) from the type's zoning.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneDef {
    pub name: String,
    pub inner_frac: f64,
    pub outer_frac: f64,
    /// `radial` (fractions of the body radius from its centre) or `vertical` (fractions of its
    /// height from its top).
    pub position: &'static str,
    pub commodity: Option<String>,
    pub rock: Option<String>,
    pub grade_mult: f64,
}

/// Body geometry of a deposit type.
#[derive(Clone, Debug, PartialEq)]
pub struct GeometryDef {
    /// Unified body shape (`lens`, `porphyry_stock`, `pluton_aureole`, `stratiform_blanket`,
    /// `pipe`, `vein_swarm`, `placer_channel`, `reservoir`).
    pub shape: String,
    /// The shape name of the source data.
    pub source_shape: String,
    /// Relative semi-axes `[along strike, vertical, across]`.
    pub aspect: [f64; 3],
    pub dip_deg: [f64; 2],
    pub rock: Option<String>,
    pub zones: Vec<ZoneDef>,
    /// Rock of the gossan cap where the type forms one when exposed.
    pub gossan_rock: Option<String>,
    /// `(child type id, relation)`.
    pub children: Vec<(String, String)>,
}

/// Weathering window of a supergene child type (`deposits.json` `weathering`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatheringDef {
    /// Deepest top of the parent body that still weathers (m).
    pub max_top_depth_m: f64,
    /// Shallowest water table that leaves an oxidized cap (m).
    pub min_water_table_m: f64,
    /// Annual precipitation window (mm/yr).
    pub precip_mm: [f64; 2],
    /// Fastest denudation that still preserves the blanket (m/Myr).
    pub max_erosion_m_myr: f64,
    /// Enrichment of the blanket grade over the parent grade.
    pub grade_mult: [f64; 2],
    /// Thickness of the oxidized, leached cap (m).
    pub leach_depth_m: f64,
}

/// One deposit type.
#[derive(Clone, Debug, PartialEq)]
pub struct DepositType {
    pub id: String,
    pub family: String,
    pub child_only: bool,
    pub emplacement: Emplacement,
    /// Mass fraction of sulfide iron in the ore (the iron a gossan inherits).
    pub sulfide_fe_fraction: f64,
    pub products: Vec<ProductDef>,
    pub grades: BTreeMap<String, GradeModel>,
    pub correlations: Vec<(String, String, f64)>,
    pub ore_density_t_m3: f64,
    /// Ore tonnage percentiles `[p90, p50, p10]` (Mt).
    pub tonnage_mt: [f64; 3],
    pub formation_depth_m: f64,
    pub vertical_extent_m: f64,
    /// Host rock keys and `#deeptime:rock/<group>` tags.
    pub hosts: Vec<String>,
    pub geometry: GeometryDef,
    pub grade_tonnage: String,
    /// Time over which the type's mineral system integrates (s); 10 Myr where the data is silent.
    pub integration_s: f64,
    pub weathering: Option<WeatheringDef>,
}

/// Constants of the child and impact systems (see `deposit_systems.json` for sources).
#[derive(Clone, Debug, PartialEq)]
pub struct SystemConstants {
    pub sulfide_oxidation_rate_s: f64,
    pub supergene_leach_efficiency: f64,
    pub impact_diamond_shock_pa: f64,
    pub impact_diamond_conversion: f64,
    /// Carbon mass fraction by bare rock name.
    pub target_carbon_mass_fraction: BTreeMap<String, f64>,
    pub melt_heat_j_kg: f64,
    pub fluid_heat_j_kg: f64,
    pub hydrothermal_metal_kg_m3: f64,
    pub groundwater_darcy_m_s: f64,
    pub groundwater_uranium_kg_m3: f64,
    pub uranium_mobility_oxygen_pa: f64,
    pub basement_felsic_m: f64,
}

/// Header facts of a USGS grade-tonnage model.
#[derive(Clone, Debug, PartialEq)]
pub struct UsgsModel {
    pub id: String,
    pub title: String,
    pub source_key: String,
    pub citation: String,
    pub n_deposits: Option<u64>,
}

/// The validated deposit-type catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct DepositCatalog {
    types: BTreeMap<String, DepositType>,
    kinds: BTreeMap<String, String>,
    max_fraction: BTreeMap<String, f64>,
    usgs: BTreeMap<String, UsgsModel>,
    pub systems: SystemConstants,
}

fn kind_slug(kind: DepositKind) -> DeepTimeResult<String> {
    match serde_json::to_value(kind)? {
        serde_json::Value::String(s) => Ok(s),
        other => Err(DeepTimeError::invalid_config(format!(
            "deposit kind serializes as {other}"
        ))),
    }
}

/// Catalog key of a bare rock name (`greenstone` -> `deeptime:greenstone`).
pub fn rock_key(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("deeptime:{name}")
    }
}

fn commodity_of(material: &str) -> DeepTimeResult<String> {
    material
        .strip_prefix("c:")
        .map(str::to_string)
        .ok_or_else(|| {
            DeepTimeError::invalid_config(format!(
                "deposit product '{material}' is not a 'c:' commodity"
            ))
        })
}

impl DepositCatalog {
    /// The Earth-like catalog embedded at build time.
    pub fn earthlike() -> DeepTimeResult<Self> {
        Self::from_json(DEPOSITS_JSON, &USGS_JSON, SYSTEMS_JSON)
    }

    /// Parses and validates the three sources (see the module docs).
    pub fn from_json(deposits: &str, usgs: &[&str], systems: &str) -> DeepTimeResult<Self> {
        let file: RawDepositsFile = serde_json::from_str(deposits)?;
        let sys: RawSystemsFile = serde_json::from_str(systems)?;
        let mut usgs_models = BTreeMap::new();
        let mut usgs_grades: BTreeMap<String, BTreeMap<String, RawUsgsGrade>> = BTreeMap::new();
        for text in usgs {
            let raw: RawUsgs = serde_json::from_str(text)?;
            let (source_key, citation) = raw
                .sources
                .first()
                .map(|s| (s.key.clone(), s.citation.clone()))
                .unwrap_or_default();
            usgs_models.insert(
                raw.id.clone(),
                UsgsModel {
                    id: raw.id.clone(),
                    title: raw.title,
                    source_key,
                    citation,
                    n_deposits: raw.n_deposits,
                },
            );
            usgs_grades.insert(raw.id, raw.grades);
        }
        let mut max_fraction = BTreeMap::new();
        for (k, v) in &sys.max_mass_fraction {
            require(
                v.value > 0.0 && v.value <= 1.0,
                "max_mass_fraction outside (0, 1]",
            )?;
            max_fraction.insert(k.clone(), v.value);
        }
        let mut types = BTreeMap::new();
        for raw in file.deposits.iter().chain(&sys.deposits) {
            let binding = sys.kinds.values().find(|k| k.type_id == raw.id);
            let Some(binding) = binding else {
                // A type no DepositKind forms (none today); kept out of the catalog.
                continue;
            };
            let t = resolve_type(raw, binding, &sys.shapes, &usgs_models, &usgs_grades)?;
            for p in &t.products {
                require(
                    max_fraction.contains_key(&p.commodity),
                    "deposit product has no stoichiometric grade ceiling",
                )
                .map_err(|e| e.with_context(format!("{} {}", t.id, p.commodity), 0))?;
            }
            if types.insert(t.id.clone(), t).is_some() {
                return Err(DeepTimeError::invalid_config(format!(
                    "duplicate deposit type {}",
                    raw.id
                )));
            }
        }
        let mut kinds = BTreeMap::new();
        for (slug, k) in &sys.kinds {
            if !types.contains_key(&k.type_id) {
                return Err(DeepTimeError::invalid_config(format!(
                    "deposit kind {slug} names unknown type {}",
                    k.type_id
                )));
            }
            kinds.insert(slug.clone(), k.type_id.clone());
        }
        let c = &sys.systems;
        let systems = SystemConstants {
            sulfide_oxidation_rate_s: positive(c.sulfide_oxidation_rate_s.value, "oxidation rate")?,
            supergene_leach_efficiency: crate::fraction(
                c.supergene_leach_efficiency.value,
                "supergene efficiency",
            )?,
            impact_diamond_shock_pa: positive(c.impact_diamond_shock_pa.value, "diamond shock")?,
            impact_diamond_conversion: crate::fraction(
                c.impact_diamond_conversion.value,
                "diamond conversion",
            )?,
            target_carbon_mass_fraction: c.target_carbon_mass_fraction.value.clone(),
            melt_heat_j_kg: positive(c.melt_heat_j_kg.value, "melt heat")?,
            fluid_heat_j_kg: positive(c.fluid_heat_j_kg.value, "fluid heat")?,
            hydrothermal_metal_kg_m3: nonnegative(
                c.hydrothermal_metal_kg_m3.value,
                "hydrothermal metal load",
            )?,
            groundwater_darcy_m_s: nonnegative(c.groundwater_darcy_m_s.value, "groundwater flux")?,
            groundwater_uranium_kg_m3: nonnegative(
                c.groundwater_uranium_kg_m3.value,
                "groundwater uranium",
            )?,
            uranium_mobility_oxygen_pa: nonnegative(
                c.uranium_mobility_oxygen_pa.value,
                "uranium mobility oxygen",
            )?,
            basement_felsic_m: nonnegative(c.basement_felsic_m.value, "basement felsic")?,
        };
        let cat = Self {
            types,
            kinds,
            max_fraction,
            usgs: usgs_models,
            systems,
        };
        for kind in DepositKind::ALL {
            cat.type_of(kind)?;
        }
        Ok(cat)
    }

    /// The type a deposit kind forms.
    pub fn type_of(&self, kind: DepositKind) -> DeepTimeResult<&DepositType> {
        let slug = kind_slug(kind)?;
        self.kinds
            .get(&slug)
            .and_then(|id| self.types.get(id))
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!("no deposit type for kind {slug}"))
            })
    }

    /// Every type, by id.
    pub fn types(&self) -> impl Iterator<Item = &DepositType> {
        self.types.values()
    }

    /// The USGS model a type sizes against, if the catalog holds it.
    pub fn usgs(&self, id: &str) -> Option<&UsgsModel> {
        self.usgs.get(id)
    }

    /// Stoichiometric ceiling of a commodity's grade (mass fraction).
    pub fn max_fraction(&self, commodity: &str) -> DeepTimeResult<f64> {
        self.max_fraction.get(commodity).copied().ok_or_else(|| {
            DeepTimeError::invalid_config(format!("no grade ceiling for {commodity}"))
        })
    }

    /// Every rock key the catalog's bodies and zones name (for validation against a material
    /// catalog).
    pub fn rock_keys(&self) -> Vec<String> {
        let mut out = std::collections::BTreeSet::new();
        for t in self.types.values() {
            out.extend(t.geometry.rock.iter().cloned());
            out.extend(t.geometry.gossan_rock.iter().cloned());
            for z in &t.geometry.zones {
                out.extend(z.rock.iter().cloned());
            }
        }
        out.into_iter().collect()
    }
}

fn resolve_type(
    raw: &RawType,
    binding: &RawKind,
    shapes: &BTreeMap<String, String>,
    usgs: &BTreeMap<String, UsgsModel>,
    usgs_grades: &BTreeMap<String, BTreeMap<String, RawUsgsGrade>>,
) -> DeepTimeResult<DepositType> {
    let ctx = |msg: &str| DeepTimeError::invalid_config(format!("deposit type {}: {msg}", raw.id));
    let s = &raw.sizing;
    positive(s.ore_density_t_m3, "ore density").map_err(|_| ctx("invalid ore density"))?;
    let mut products = Vec::new();
    for p in &raw.products {
        products.push(ProductDef {
            commodity: commodity_of(&p.material)?,
            grade_key: p.grade_key.clone(),
            role: p.role.clone(),
        });
    }
    if products.first().is_none_or(|p| p.role != "primary") {
        return Err(ctx("first product must be the primary commodity"));
    }
    let model = usgs.get(&s.grade_tonnage);
    let model_grades = usgs_grades.get(&s.grade_tonnage);
    let mut grades = BTreeMap::new();
    for p in &products {
        let Some(key) = &p.grade_key else { continue };
        let design = s.grades.get(key);
        let published = model_grades
            .and_then(|g| g.get(key))
            .filter(|g| g.p50.is_some());
        let g = match (published, design) {
            (Some(u), _) => {
                let unit = u
                    .unit
                    .as_deref()
                    .and_then(GradeUnit::from_usgs)
                    .or_else(|| GradeUnit::from_key(key))
                    .ok_or_else(|| ctx("USGS grade has no recognizable unit"))?;
                let m = model.ok_or_else(|| ctx("USGS grades without a model header"))?;
                GradeModel {
                    key: key.clone(),
                    unit,
                    p90: u.p90.unwrap_or(0.0),
                    p50: u.p50.unwrap_or(0.0),
                    p10: u.p10.unwrap_or(0.0),
                    presence: design.map_or(1.0, |d| d.presence),
                    basis: format!("usgs:{} ({})", m.id, m.source_key),
                }
            }
            (None, Some(d)) => GradeModel {
                key: key.clone(),
                unit: GradeUnit::from_key(key).ok_or_else(|| ctx("grade key has no unit"))?,
                p90: d.p90,
                p50: d.p50,
                p10: d.p10,
                presence: d.presence,
                basis: format!("design:{}", raw.id),
            },
            (None, None) => return Err(ctx(&format!("no grade distribution for {key}"))),
        };
        for v in [g.p90, g.p50, g.p10] {
            nonnegative(v, "grade percentile").map_err(|_| ctx("invalid grade percentile"))?;
        }
        crate::fraction(g.presence, "presence").map_err(|_| ctx("invalid presence"))?;
        grades.insert(key.clone(), g);
    }
    let geo = &raw.geometry;
    let shape = shapes
        .get(&geo.shape)
        .cloned()
        .ok_or_else(|| ctx(&format!("no unified shape for '{}'", geo.shape)))?;
    for a in geo.aspect {
        positive(a, "aspect").map_err(|_| ctx("invalid aspect"))?;
    }
    let mut zones = Vec::new();
    for z in &geo.zoning {
        let (range, position) = match (z.d, z.v) {
            (Some(d), _) => (d, "radial"),
            (None, Some(v)) => (v, "vertical"),
            (None, None) => return Err(ctx(&format!("zone {} has no extent", z.zone))),
        };
        if !(0.0..=1.0).contains(&range[0]) || !(range[0]..=1.0).contains(&range[1]) {
            return Err(ctx(&format!("zone {} extent outside [0, 1]", z.zone)));
        }
        zones.push(ZoneDef {
            name: z.zone.clone(),
            inner_frac: range[0],
            outer_frac: range[1],
            position,
            commodity: z.material.as_deref().map(commodity_of).transpose()?,
            rock: z.rock_class.as_deref().map(rock_key),
            grade_mult: z
                .grade_mult
                .unwrap_or(if z.material.is_some() { 1.0 } else { 0.0 }),
        });
    }
    let pres = raw.preservation.clone().unwrap_or(RawPreservation {
        formation_depth_m: 0.0,
        vertical_extent_m: 0.0,
    });
    Ok(DepositType {
        id: raw.id.clone(),
        family: raw.family.clone(),
        child_only: raw.child_only,
        emplacement: binding.emplacement,
        sulfide_fe_fraction: crate::fraction(binding.sulfide_fe_fraction, "sulfide Fe")
            .map_err(|_| ctx("invalid sulfide_fe_fraction"))?,
        products,
        grades,
        correlations: s
            .correlations
            .iter()
            .filter(|(a, b, _)| a != "tonnage_mt" && b != "tonnage_mt")
            .cloned()
            .collect(),
        ore_density_t_m3: s.ore_density_t_m3,
        tonnage_mt: [s.tonnage_mt.p90, s.tonnage_mt.p50, s.tonnage_mt.p10],
        formation_depth_m: nonnegative(pres.formation_depth_m, "formation depth")
            .map_err(|_| ctx("invalid formation depth"))?,
        vertical_extent_m: pres.vertical_extent_m.max(0.0),
        hosts: raw.hosts.any_of.clone(),
        geometry: GeometryDef {
            shape,
            source_shape: geo.shape.clone(),
            aspect: geo.aspect,
            dip_deg: geo.dip_deg,
            rock: geo.rock_class.as_deref().map(rock_key),
            zones,
            gossan_rock: geo
                .extra_bodies
                .iter()
                .find(|e| e.role == "gossan")
                .and_then(|e| e.rock_class.as_deref())
                .map(rock_key),
            children: geo
                .children
                .iter()
                .map(|c| (c.type_id.clone(), c.relation.clone()))
                .collect(),
        },
        grade_tonnage: s.grade_tonnage.clone(),
        integration_s: raw.integration_myr.unwrap_or(10.0).max(0.0) * 3.155_76e13,
        weathering: raw.weathering.as_ref().map(|w| WeatheringDef {
            max_top_depth_m: w.max_top_depth_m,
            min_water_table_m: w.min_water_table_m,
            precip_mm: w.precip_mm,
            max_erosion_m_myr: w.max_erosion_m_myr,
            grade_mult: w.grade_mult,
            leach_depth_m: w.leach_depth_m,
        }),
    })
}

// ---------------------------------------------------------------------------------------------
// Realization.
// ---------------------------------------------------------------------------------------------

/// One commodity a deposit holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Product {
    pub commodity: String,
    /// Mass fraction of the commodity in the ore.
    pub grade: f64,
    /// Grade in the unit its distribution is published in.
    pub grade_reported: f64,
    pub grade_reported_unit: String,
    /// Contained commodity (t): `grade * ore tonnage`.
    pub tonnage_t: f64,
    /// `primary`, `coproduct` or `byproduct`.
    pub role: String,
    pub grade_basis: String,
}

/// Realized commodities of one deposit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommodityRealization {
    pub primary_commodity: String,
    /// Mass fraction of the primary commodity in the ore.
    pub grade: f64,
    pub ore_tonnage_t: f64,
    pub ore_density_t_m3: f64,
    pub products: Vec<Product>,
}

/// Standard normal CDF (Numerical Recipes `erfcc`, fractional error below 1.2e-7).
pub fn norm_cdf(z: f64) -> f64 {
    let x = -z / std::f64::consts::SQRT_2;
    let a = x.abs();
    let t = 1.0 / (1.0 + 0.5 * a);
    let r = t
        * (-a * a - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    0.5 * if x >= 0.0 { r } else { 2.0 - r }
}

/// Standard normal quantile (Acklam's rational approximation, relative error below 1.2e-9).
/// `p` must lie in `(0, 1)`.
pub fn inv_norm_cdf(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_69e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838,
        -2.549_732_539_343_734,
        4.374_664_141_464_968,
        2.938_163_982_698_783,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996,
        3.754_408_661_907_416,
    ];
    let lo = 0.02425;
    if p < lo {
        let q = (-2.0 * p.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= 1.0 - lo {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    }
}

impl DepositType {
    /// Realizes the grades and products of one deposit whose primary commodity has the physical
    /// contained mass `contained_kg`, from the keyed draws `rng` (see the module docs).
    pub fn realize(
        &self,
        catalog: &DepositCatalog,
        contained_kg: f64,
        rng: &Philox4x64,
    ) -> DeepTimeResult<CommodityRealization> {
        positive(contained_kg, "contained mass")?;
        let mut zs: BTreeMap<String, f64> = BTreeMap::new();
        let mut out = Vec::new();
        let primary_sigma = self
            .products
            .first()
            .and_then(|p| p.grade_key.as_ref())
            .and_then(|k| self.grades.get(k))
            .and_then(|g| g.lognormal(0.0))
            .map_or(0.0, |(_, s)| s);
        for (i, p) in self.products.iter().enumerate() {
            let ceiling = catalog.max_fraction(&p.commodity)?;
            let Some(key) = &p.grade_key else {
                if i == 0 {
                    out.push(Product {
                        commodity: p.commodity.clone(),
                        grade: 1.0_f64.min(ceiling),
                        grade_reported: 1.0_f64.min(ceiling),
                        grade_reported_unit: "mass_fraction".into(),
                        tonnage_t: 0.0,
                        role: p.role.clone(),
                        grade_basis: "bulk: the ore is the commodity".into(),
                    });
                }
                continue;
            };
            let g = &self.grades[key];
            let k = i as u64;
            let present = i == 0 || rng.f64(2 * k + 1) < g.presence;
            let n = rng.standard_normal(2 * k);
            let z = self
                .correlations
                .iter()
                .find_map(|(a, b, r)| {
                    if b == key {
                        zs.get(a).map(|za| (za, r))
                    } else if a == key {
                        zs.get(b).map(|zb| (zb, r))
                    } else {
                        None
                    }
                })
                .map_or(n, |(za, r)| r * za + (1.0 - r * r).max(0.0).sqrt() * n);
            zs.insert(key.clone(), z);
            if !present {
                continue;
            }
            let Some((mu, sigma)) = g.lognormal(primary_sigma) else {
                require(i != 0, "primary grade has no positive percentile")?;
                continue;
            };
            let cap = ceiling / g.unit.to_fraction();
            let x = if sigma > 0.0 {
                let u_cap = norm_cdf((cap.ln() - mu) / sigma);
                let u = (norm_cdf(z) * u_cap).clamp(f64::MIN_POSITIVE, 1.0 - f64::EPSILON);
                (mu + sigma * inv_norm_cdf(u)).exp().min(cap)
            } else {
                let x = mu.exp();
                require(
                    x <= cap,
                    "grade distribution exceeds its stoichiometric ceiling",
                )?;
                x
            };
            out.push(Product {
                commodity: p.commodity.clone(),
                grade: x * g.unit.to_fraction(),
                grade_reported: x,
                grade_reported_unit: g.unit.label().into(),
                tonnage_t: 0.0,
                role: p.role.clone(),
                grade_basis: g.basis.clone(),
            });
        }
        let grade = out
            .first()
            .map(|p| p.grade)
            .ok_or_else(|| DeepTimeError::invalid_config("deposit realized no primary product"))?;
        positive(grade, "primary grade")?;
        let ore_t = contained_kg / 1_000.0 / grade;
        for p in &mut out {
            p.tonnage_t = p.grade * ore_t;
        }
        Ok(CommodityRealization {
            primary_commodity: self.products[0].commodity.clone(),
            grade,
            ore_tonnage_t: ore_t,
            ore_density_t_m3: self.ore_density_t_m3,
            products: out,
        })
    }

    /// Body geometry of `ore_tonnage_t` of ore: an ellipsoid of the type's aspect with the
    /// volume `ore / density`, its long axis at `yaw_deg` (from the record's `tangent_east`
    /// toward north) and a dip drawn in the type's range, zoned as the type's zoning. Zones
    /// without a rock of their own are mineralized `host_rock`.
    pub fn body(
        &self,
        ore_tonnage_t: f64,
        yaw_deg: f64,
        rng: &Philox4x64,
        host_rock: &str,
    ) -> DeepTimeResult<BodyGeometry> {
        positive(ore_tonnage_t, "ore tonnage")?;
        let g = &self.geometry;
        let volume = ore_tonnage_t / self.ore_density_t_m3;
        let [a0, a1, a2] = g.aspect;
        let s = (3.0 * volume / (4.0 * std::f64::consts::PI * a0 * a1 * a2)).cbrt();
        let [d0, d1] = g.dip_deg;
        let dip = d0 + (d1 - d0) * rng.f64(64);
        let body_rock = g.rock.clone().unwrap_or_else(|| rock_key(host_rock));
        let zones = g
            .zones
            .iter()
            .map(|z| BodyZone {
                name: z.name.clone(),
                rock_key: z.rock.clone().unwrap_or_else(|| body_rock.clone()),
                commodity: z.commodity.clone(),
                radius_frac: z.outer_frac,
                inner_frac: z.inner_frac,
                position: z.position.to_string(),
                grade_mult: z.grade_mult,
                thickness_m: None,
            })
            .collect();
        Ok(BodyGeometry {
            shape: g.shape.clone(),
            source_shape: g.source_shape.clone(),
            rx_m: s * a0,
            ry_m: s * a2,
            rz_m: s * a1,
            yaw_deg: yaw_deg.rem_euclid(360.0),
            dip_deg: dip,
            volume_m3: volume,
            rock_key: body_rock,
            zones,
        })
    }

    /// Contained primary commodity of the type's median deposit (kg): median ore tonnage times
    /// median primary grade (1 for bulk commodities).
    pub fn median_contained_kg(&self) -> f64 {
        let grade = self
            .products
            .first()
            .and_then(|p| p.grade_key.as_ref())
            .and_then(|k| self.grades.get(k))
            .map_or(1.0, |g| g.p50 * g.unit.to_fraction());
        self.tonnage_mt[1] * 1.0e9 * grade
    }

    /// Whether a host (catalog key, family and tags) is one of the type's listed hosts.
    pub fn hosts_in(&self, key: &str, family: &str, carbonate: bool) -> bool {
        let bare = key.rsplit(':').next().unwrap_or(key);
        self.hosts
            .iter()
            .any(|h| match h.strip_prefix("#deeptime:rock/") {
                Some("carbonate") => carbonate,
                Some(group) => family == group || family.starts_with(group),
                None => h == bare,
            })
    }
}

/// One zone of a body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyZone {
    pub name: String,
    pub rock_key: String,
    pub commodity: Option<String>,
    /// Outer bound as a fraction of the body radius (`radial`) or height from its top
    /// (`vertical`, `cap`).
    pub radius_frac: f64,
    pub inner_frac: f64,
    /// `radial`, `vertical`, or `cap` (a layer on top of the body, `thickness_m` thick).
    pub position: String,
    pub grade_mult: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_m: Option<f64>,
}

/// Parametric 3D body of a deposit: an ellipsoid with semi-axes `rx` (along strike), `ry`
/// (across) and `rz` (vertical), its strike at `yaw_deg` from the record's `tangent_east`
/// toward north, dipping `dip_deg`, centred on the deposit's lens.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyGeometry {
    pub shape: String,
    pub source_shape: String,
    pub rx_m: f64,
    pub ry_m: f64,
    pub rz_m: f64,
    pub yaw_deg: f64,
    pub dip_deg: f64,
    pub volume_m3: f64,
    pub rock_key: String,
    pub zones: Vec<BodyZone>,
}

impl BodyGeometry {
    /// Adds a cap zone (gossan, leached cap) once; a second call with the same name is a no-op.
    pub fn add_cap(
        &mut self,
        name: &str,
        rock_key: &str,
        commodity: Option<&str>,
        thickness_m: f64,
    ) {
        if self.zones.iter().any(|z| z.name == name) {
            return;
        }
        self.zones.push(BodyZone {
            name: name.to_string(),
            rock_key: rock_key.to_string(),
            commodity: commodity.map(str::to_string),
            radius_frac: 1.0,
            inner_frac: 0.0,
            position: "cap".into(),
            grade_mult: if commodity.is_some() { 1.0 } else { 0.0 },
            thickness_m: Some(thickness_m.max(0.0)),
        });
    }
}
