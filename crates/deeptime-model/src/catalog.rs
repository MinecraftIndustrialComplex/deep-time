// SPDX-License-Identifier: MPL-2.0
//! Open typed `FieldCatalog` and validated, interned `MaterialCatalog` (Decisions D-04, D-06,
//! D-08, D-11).

use crate::error::{DeepTimeError, DeepTimeResult};
use crate::hash::Sha256;
use crate::ids::CatalogDigest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Stable numeric identifier for a registered field or carrier column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FieldId(pub u32);

/// Compile-time and runtime frame-of-reference ownership (Invariant 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameClass {
    /// Lagrangian SoA carrier column advected by the single motion kernel.
    Carrier,
    /// Per-kind discrete anchored geological/historical record table.
    Anchored,
    /// Mantle, geographic, climate, or ocean grid field.
    GeoField,
    /// Purely reconstructible view memoized by input digest.
    Derived,
    /// Multi-step carried state that feeds the next accepted step and must be checkpointed
    /// (e.g., previous drainage graph, warm climate backbone, tracked boundary IDs).
    CarriedState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldDType {
    F32,
    F64,
    U16,
    U32,
    I32,
    Vec3F32,
    Vec3F64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvectionRule {
    None,
    ExtensiveVolume,
    IntensiveAreaWeighted,
    TangentVectorParallelTransport,
    MonotoneMax,
    FlipIncrement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitMergeRule {
    NotApplicable,
    ConserveSum,
    AreaWeightedMean,
    MaxValue,
    KeepOldest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSemantics {
    ContinuousSubtract,
    CategoricalExact,
    AngleWrapRad,
    NonComparable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldTimeRef {
    PrevAccepted,
    CurrentTrial,
    PrescribedForcing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDesc {
    pub id: FieldId,
    /// Namespaced field name, e.g., `"tectonics.h_felsic_m"` or `"biosphere.grass_frac"`.
    pub name: String,
    pub dtype: FieldDType,
    pub si_unit: String,
    pub frame: FrameClass,
    pub advection: AdvectionRule,
    pub split_merge: SplitMergeRule,
    pub diff: DiffSemantics,
    pub owner_stage: String,
}

/// Open schema authority for carrier columns, grid fields, formats, 58 layers, A/B diff, and ABI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldCatalog {
    pub fields: Vec<FieldDesc>,
    #[serde(skip)]
    by_name: BTreeMap<String, usize>,
    #[serde(skip)]
    by_id: BTreeMap<FieldId, usize>,
}

impl FieldCatalog {
    pub fn new() -> Self {
        Self {
            fields: Vec::new(),
            by_name: BTreeMap::new(),
            by_id: BTreeMap::new(),
        }
    }

    /// Standard Deep Time V2 core field catalog; open for extension by future eras/fantasy fields.
    pub fn core_default() -> Self {
        type CoreFieldRow<'a> = (
            u32,
            &'a str,
            FieldDType,
            &'a str,
            FrameClass,
            AdvectionRule,
            SplitMergeRule,
            DiffSemantics,
            &'a str,
        );
        let mut cat = Self::new();
        let specs: &[CoreFieldRow<'_>] = &[
            (
                1,
                "carrier.area_m2",
                FieldDType::F64,
                "m^2",
                FrameClass::Carrier,
                AdvectionRule::ExtensiveVolume,
                SplitMergeRule::ConserveSum,
                DiffSemantics::ContinuousSubtract,
                "kernel.carrier",
            ),
            (
                2,
                "carrier.vol_felsic_m3",
                FieldDType::F64,
                "m^3",
                FrameClass::Carrier,
                AdvectionRule::ExtensiveVolume,
                SplitMergeRule::ConserveSum,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                3,
                "carrier.vol_mafic_m3",
                FieldDType::F64,
                "m^3",
                FrameClass::Carrier,
                AdvectionRule::ExtensiveVolume,
                SplitMergeRule::ConserveSum,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                4,
                "carrier.vol_sed_m3",
                FieldDType::F64,
                "m^3",
                FrameClass::Carrier,
                AdvectionRule::ExtensiveVolume,
                SplitMergeRule::ConserveSum,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                5,
                "carrier.age_s",
                FieldDType::F64,
                "s",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                6,
                "carrier.lithosphere_thickness_m",
                FieldDType::F32,
                "m",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                7,
                "carrier.damage",
                FieldDType::F32,
                "1",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                8,
                "carrier.flexural_offset_m",
                FieldDType::F32,
                "m",
                FrameClass::Carrier,
                AdvectionRule::FlipIncrement,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "flexure",
            ),
            (
                9,
                "carrier.ln_te_m",
                FieldDType::F32,
                "ln(m)",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
            (
                10,
                "carrier.incised_depth_m",
                FieldDType::F32,
                "m",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                11,
                "carrier.channel_width_frac",
                FieldDType::F32,
                "1",
                FrameClass::Carrier,
                AdvectionRule::IntensiveAreaWeighted,
                SplitMergeRule::AreaWeightedMean,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                20,
                "mantle.delta_t_k",
                FieldDType::F32,
                "K",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "mantle",
            ),
            (
                21,
                "mantle.h_dyn_m",
                FieldDType::F32,
                "m",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "mantle",
            ),
            (
                22,
                "mantle.slab_state_kg_m2",
                FieldDType::F64,
                "kg/m^2",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "tectonics",
            ),
            (
                30,
                "surface.elevation_m",
                FieldDType::F32,
                "m",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
            (
                31,
                "surface.airy_elevation_m",
                FieldDType::F32,
                "m",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
            (
                32,
                "surface.rock_id",
                FieldDType::U16,
                "material_id",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::CategoricalExact,
                "structure",
            ),
            (
                33,
                "hydrology.discharge_m3_s",
                FieldDType::F32,
                "m^3/s",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                34,
                "hydrology.ice_thickness_m",
                FieldDType::F32,
                "m",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                35,
                "hydrology.lake_depth_m",
                FieldDType::F32,
                "m",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "hydrology",
            ),
            (
                40,
                "climate.mean_temp_k",
                FieldDType::F32,
                "K",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "climate",
            ),
            (
                41,
                "climate.precip_m_s",
                FieldDType::F32,
                "m/s",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "climate",
            ),
            (
                42,
                "climate.runoff_m_s",
                FieldDType::F32,
                "m/s",
                FrameClass::GeoField,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "climate",
            ),
            (
                43,
                "climate.koppen_class",
                FieldDType::U16,
                "code",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::CategoricalExact,
                "climate",
            ),
            (
                50,
                "interior.moho_depth_m",
                FieldDType::F32,
                "m",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
            (
                51,
                "interior.lab_depth_m",
                FieldDType::F32,
                "m",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
            (
                52,
                "interior.heat_flow_w_m2",
                FieldDType::F32,
                "W/m^2",
                FrameClass::Derived,
                AdvectionRule::None,
                SplitMergeRule::NotApplicable,
                DiffSemantics::ContinuousSubtract,
                "column",
            ),
        ];
        for &(id, name, dtype, unit, frame, adv, sm, diff, owner) in specs {
            cat.register(FieldDesc {
                id: FieldId(id),
                name: name.to_string(),
                dtype,
                si_unit: unit.to_string(),
                frame,
                advection: adv,
                split_merge: sm,
                diff,
                owner_stage: owner.to_string(),
            })
            .expect("core field catalog must be valid");
        }
        cat
    }

    pub fn register(&mut self, desc: FieldDesc) -> DeepTimeResult<FieldId> {
        if desc.name.trim().is_empty() {
            return Err(DeepTimeError::catalog_validation("field name is empty"));
        }
        if self.by_name.contains_key(&desc.name) {
            return Err(DeepTimeError::catalog_validation(format!(
                "duplicate field name '{}'",
                desc.name
            )));
        }
        if self.by_id.contains_key(&desc.id) {
            return Err(DeepTimeError::catalog_validation(format!(
                "duplicate field id {}",
                desc.id.0
            )));
        }
        let idx = self.fields.len();
        let id = desc.id;
        self.by_name.insert(desc.name.clone(), idx);
        self.by_id.insert(id, idx);
        self.fields.push(desc);
        Ok(id)
    }

    pub fn rebuild_indices(&mut self) -> DeepTimeResult<()> {
        self.by_name.clear();
        self.by_id.clear();
        for (idx, desc) in self.fields.iter().enumerate() {
            if self.by_name.insert(desc.name.clone(), idx).is_some() {
                return Err(DeepTimeError::catalog_validation(format!(
                    "duplicate field name '{}'",
                    desc.name
                )));
            }
            if self.by_id.insert(desc.id, idx).is_some() {
                return Err(DeepTimeError::catalog_validation(format!(
                    "duplicate field id {}",
                    desc.id.0
                )));
            }
        }
        Ok(())
    }

    pub fn get_by_name(&self, name: &str) -> DeepTimeResult<&FieldDesc> {
        self.by_name
            .get(name)
            .map(|&i| &self.fields[i])
            .ok_or_else(|| DeepTimeError::unknown_field(name))
    }

    pub fn get_by_id(&self, id: FieldId) -> DeepTimeResult<&FieldDesc> {
        self.by_id
            .get(&id)
            .map(|&i| &self.fields[i])
            .ok_or_else(|| DeepTimeError::unknown_field(&format!("FieldId({})", id.0)))
    }

    pub fn hash_into(&self, h: &mut Sha256) {
        h.update_str("deeptime:field-catalog:v1");
        h.update_u64(self.fields.len() as u64);
        for f in &self.fields {
            h.update_u32(f.id.0);
            h.update_str(&f.name);
            h.update_str(&f.si_unit);
            h.update_str(&f.owner_stage);
        }
    }
}

impl Default for FieldCatalog {
    fn default() -> Self {
        Self::core_default()
    }
}

/// Dense run-local interned material identifier (backed by stable namespaced string key).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct MaterialId(pub u16);

/// Physical coupling from an extension/fantasy/future-era carrier channel into column mechanics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialLawCoupling {
    pub channel_field: String,
    pub density_offset_kg_m3: f64,
    pub heat_flux_w_m2: f64,
    pub erodibility_mult: f64,
    pub albedo_offset: f64,
    pub critical_slope_offset: f64,
    pub weathering_mult: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialDef {
    /// Stable namespaced identifier, e.g. `"deeptime:granite"`.
    pub key: String,
    pub family: String,
    pub density_kg_m3: f32,
    pub erodibility: f32,
    pub diffusivity: f32,
    /// Relative mechanical competence for detachment folding (Decision D-06, default 1.0).
    #[serde(default = "default_competence")]
    pub competence: f32,
    #[serde(default)]
    pub weathers_to: Option<String>,
    #[serde(default)]
    pub metamorphic_path: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_competence() -> f32 {
    1.0
}

/// Validated, immutable material catalog embedded per artifact (zero silent index-0 fallback, D-04).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialCatalog {
    pub preset: String,
    pub materials: Vec<MaterialDef>,
    #[serde(default)]
    pub couplings: Vec<MaterialLawCoupling>,
    #[serde(skip)]
    by_key: BTreeMap<String, MaterialId>,
}

impl MaterialCatalog {
    /// Loads and strictly validates the embedded Earth-like `data/earthlike/rocks.json`.
    pub fn earthlike_default() -> DeepTimeResult<Self> {
        let raw = include_str!("../../../data/earthlike/rocks.json");
        Self::from_rocks_json(raw)
    }

    /// Parses and validates a `rocks.json` schema v2+ file, normalizing bare names into
    /// `"deeptime:<id>"` while validating all ranges and cross-references at once.
    pub fn from_rocks_json(text: &str) -> DeepTimeResult<Self> {
        #[derive(Deserialize)]
        struct RawRheology {
            #[serde(default = "default_competence")]
            competence: f32,
        }
        #[derive(Deserialize)]
        struct RawRock {
            id: String,
            family: String,
            density_kg_m3: f32,
            erodibility: f32,
            diffusivity: f32,
            #[serde(default)]
            rheology: Option<RawRheology>,
            #[serde(default)]
            weathers_to: Option<String>,
            #[serde(default)]
            metamorphic_path: Vec<String>,
            #[serde(default)]
            tags: Vec<String>,
        }
        #[derive(Deserialize)]
        struct RawFile {
            #[serde(default = "default_preset")]
            preset: String,
            rocks: Vec<RawRock>,
        }
        fn default_preset() -> String {
            "earthlike".to_string()
        }

        let parsed: RawFile = serde_json::from_str(text)?;
        let materials = parsed
            .rocks
            .into_iter()
            .map(|r| {
                let key = normalize_key(&r.id);
                let weathers_to = r.weathers_to.map(|w| normalize_key(&w));
                let metamorphic_path = r
                    .metamorphic_path
                    .into_iter()
                    .map(|m| normalize_key(&m))
                    .collect();
                MaterialDef {
                    key,
                    family: r.family,
                    density_kg_m3: r.density_kg_m3,
                    erodibility: r.erodibility,
                    diffusivity: r.diffusivity,
                    competence: r.rheology.map_or(1.0, |rh| rh.competence),
                    weathers_to,
                    metamorphic_path,
                    tags: r.tags,
                }
            })
            .collect();

        Self::from_validated(parsed.preset, materials, Vec::new())
    }

    pub fn from_validated(
        preset: String,
        materials: Vec<MaterialDef>,
        couplings: Vec<MaterialLawCoupling>,
    ) -> DeepTimeResult<Self> {
        if materials.is_empty() {
            return Err(DeepTimeError::catalog_validation(
                "MaterialCatalog cannot be empty",
            ));
        }
        if materials.len() > u16::MAX as usize {
            return Err(DeepTimeError::catalog_validation(
                "MaterialCatalog exceeds u16::MAX entries",
            ));
        }

        let mut errors = Vec::new();
        let mut by_key = BTreeMap::new();
        let mut keys = BTreeSet::new();

        for (i, m) in materials.iter().enumerate() {
            if m.key.trim().is_empty() || !m.key.contains(':') {
                errors.push(format!(
                    "entry {i}: material key '{}' must be namespaced (e.g. 'deeptime:granite')",
                    m.key
                ));
            }
            if !keys.insert(m.key.clone()) {
                errors.push(format!("duplicate material key '{}'", m.key));
            } else {
                by_key.insert(m.key.clone(), MaterialId(i as u16));
            }
            if !m.density_kg_m3.is_finite() || m.density_kg_m3 <= 0.0 {
                errors.push(format!(
                    "'{}': density_kg_m3 must be finite > 0 (got {})",
                    m.key, m.density_kg_m3
                ));
            }
            if !m.erodibility.is_finite() || m.erodibility < 0.0 {
                errors.push(format!(
                    "'{}': erodibility must be finite >= 0 (got {})",
                    m.key, m.erodibility
                ));
            }
            if !m.diffusivity.is_finite() || m.diffusivity < 0.0 {
                errors.push(format!(
                    "'{}': diffusivity must be finite >= 0 (got {})",
                    m.key, m.diffusivity
                ));
            }
            if !m.competence.is_finite() || m.competence <= 0.0 {
                errors.push(format!(
                    "'{}': competence must be finite > 0 (got {})",
                    m.key, m.competence
                ));
            }
        }

        // Cross-reference validation (weathers_to & metamorphic_path).
        for m in &materials {
            if let Some(target) = &m.weathers_to
                && !keys.contains(target)
            {
                errors.push(format!(
                    "'{}': weathers_to references unknown material '{}'",
                    m.key, target
                ));
            }
            for step in &m.metamorphic_path {
                if !keys.contains(step) {
                    errors.push(format!(
                        "'{}': metamorphic_path references unknown material '{}'",
                        m.key, step
                    ));
                }
            }
        }

        if !errors.is_empty() {
            return Err(DeepTimeError::catalog_validation(errors.join("; ")));
        }

        Ok(Self {
            preset,
            materials,
            couplings,
            by_key,
        })
    }

    pub fn rebuild_index(&mut self) -> DeepTimeResult<()> {
        let validated = Self::from_validated(
            self.preset.clone(),
            self.materials.clone(),
            self.couplings.clone(),
        )?;
        self.by_key = validated.by_key;
        Ok(())
    }

    /// Strict lookup: accepts either `"deeptime:granite"` or bare `"granite"` and returns an
    /// explicit `UnknownMaterial` error on a miss (NEVER silently returns index 0, D-04).
    pub fn resolve(&self, name: &str) -> DeepTimeResult<MaterialId> {
        let key = normalize_key(name);
        self.by_key
            .get(&key)
            .copied()
            .ok_or_else(|| DeepTimeError::unknown_material(name))
    }

    pub fn get(&self, id: MaterialId) -> DeepTimeResult<&MaterialDef> {
        self.materials
            .get(id.0 as usize)
            .ok_or_else(|| DeepTimeError::unknown_material(&format!("MaterialId({})", id.0)))
    }

    pub fn digest(&self, fields: &FieldCatalog) -> CatalogDigest {
        let mut h = Sha256::new();
        h.update_str("deeptime:material-catalog:v1");
        h.update_str(&self.preset);
        h.update_u64(self.materials.len() as u64);
        for m in &self.materials {
            h.update_str(&m.key);
            h.update_str(&m.family);
            h.update_f32(m.density_kg_m3);
            h.update_f32(m.erodibility);
            h.update_f32(m.diffusivity);
            h.update_f32(m.competence);
            if let Some(w) = &m.weathers_to {
                h.update_str(w);
            } else {
                h.update_str("");
            }
        }
        h.update_u64(self.couplings.len() as u64);
        for c in &self.couplings {
            h.update_str(&c.channel_field);
            h.update_f64(c.density_offset_kg_m3);
            h.update_f64(c.heat_flux_w_m2);
            h.update_f64(c.erodibility_mult);
            h.update_f64(c.albedo_offset);
        }
        fields.hash_into(&mut h);
        CatalogDigest(h.finalize())
    }
}

fn normalize_key(raw: &str) -> String {
    if raw.contains(':') {
        raw.to_string()
    } else {
        format!("deeptime:{raw}")
    }
}
