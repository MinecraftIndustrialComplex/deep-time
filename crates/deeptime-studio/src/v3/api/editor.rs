// SPDX-License-Identifier: MPL-2.0
//! Run editor endpoints and types (gaps 2.13 to 2.15): the parameter catalog
//! (`GET /api/v3/editor`), the cost and memory estimate (`POST /api/v3/estimate`), `DT2.` share
//! codes (`POST /api/v3/share-code/encode` and `/decode`), and the request bodies of the resume
//! and fork job endpoints. The logic lives in [`crate::v3::spec`]; this module is the contract.
//!
//! The `POST` endpoints here are pure computations, but they read a request body, so like every
//! `POST` they exist only on an interactive server and only from the same origin.

use super::*;
use crate::v3::jobs::{FACE_RES_CHOICES, MAX_FINISHER_STEPS, MAX_THREADS, PRESETS};
use crate::v3::spec;
use deeptime_core::v3::PresetKind;
use serde::de::DeserializeOwned;

/// Like `api_struct!` for request objects whose unknown keys must be refused: the serde
/// attributes come after the derive, and every missing field defaults (required fields are
/// enforced by [`parse_body`], which knows which ones are `Option`).
macro_rules! strict_struct {
    ($(#[$meta:meta])* pub struct $name:ident { $($(#[$fmeta:meta])* pub $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields, default)]
        pub struct $name { $($(#[$fmeta])* pub $field: $ty),* }
        impl ApiType for $name {
            const NAME: &'static str = stringify!($name);
            const FIELDS: &'static [(&'static str, &'static str)] =
                &[$((stringify!($field), stringify!($ty))),*];
        }
    };
}

strict_struct! {
    /// Explicit per-run parameter overrides in SI units; `null` (or absent) keeps the preset
    /// value. Every key is carried by the run's checkpoints, so the run resumes and forks as the
    /// planet it started as: recipe keys (`solar_constant_scale`, `co2_ppm`, `finisher_step_yr`,
    /// `milestone_every_epochs`, `live_dynamics`) in their `RunRecipe` fields, spec and body keys
    /// in `RunRecipe::spec_overrides`. `GET /api/v3/editor` documents every key.
    pub struct SpecOverrides {
        pub rotation_period_s: Option<f64>,
        pub orbital_period_s: Option<f64>,
        pub obliquity_rad: Option<f64>,
        pub eccentricity: Option<f64>,
        pub solar_constant_scale: Option<f64>,
        pub lunar_tidal_heat_w: Option<f64>,
        pub radius_m: Option<f64>,
        pub gravity_m_s2: Option<f64>,
        pub core_radius_frac: Option<f64>,
        pub inner_core_radius_frac: Option<f64>,
        pub initial_mantle_temp_k: Option<f64>,
        pub radiogenic_heat_scale: Option<f64>,
        pub yield_stress_pa: Option<f64>,
        pub initial_felsic_fraction: Option<f64>,
        pub mantle_density_kg_m3: Option<f64>,
        pub felsic_density_kg_m3: Option<f64>,
        pub mafic_density_kg_m3: Option<f64>,
        pub ocean_water_mass_kg: Option<f64>,
        pub initial_co2_pa: Option<f64>,
        pub initial_o2_pa: Option<f64>,
        pub co2_ppm: Option<f64>,
        pub finisher_step_yr: Option<f64>,
        pub milestone_every_epochs: Option<u64>,
        pub live_dynamics: Option<bool>,
    }
}

api_struct! {
    /// One overridable parameter. `display = si * display_scale`.
    pub struct ParamDto {
        pub key: String,
        pub label: String,
        /// `orbital_stellar`, `interior_tectonics`, `atmosphere_ocean` or `simulation`.
        pub category: String,
        /// `spec`, `body` or `recipe` (where the value lives; all three survive resume and fork:
        /// spec and body values in `RunRecipe::spec_overrides`).
        pub tier: String,
        /// `f64`, `u64` or `bool`.
        pub kind: String,
        pub unit: String,
        pub display_unit: String,
        pub display_scale: f64,
        /// Validity domain the core validators enforce (never an extra limit).
        pub min: Option<f64>,
        pub min_inclusive: bool,
        pub max: Option<f64>,
        pub max_inclusive: bool,
        pub doc: String,
    }
}

api_struct! {
    /// The no-op value of every parameter for one preset (`co2_ppm` has none: any value resets
    /// the carbon cycle at epoch 0).
    pub struct PresetDefaultsDto {
        pub preset: String,
        pub values: BTreeMap<String, Value>,
        /// Whether `co2_ppm` applies (an active carbon cycle).
        pub carbon_cycle: bool,
        /// The climate CO2 mixing ratio the preset starts from.
        pub reference_co2_ppm: f64,
    }
}

api_struct! {
    pub struct CategoryDto {
        pub key: String,
        pub label: String,
    }
}

api_struct! {
    /// Everything the New Run editor needs to render every parameter section.
    pub struct EditorCatalog {
        pub categories: Vec<CategoryDto>,
        pub params: Vec<ParamDto>,
        pub presets: Vec<PresetDefaultsDto>,
        /// Resolutions offered for launches (`POST /api/v3/estimate` accepts every kernel N).
        pub face_res_choices: Vec<u32>,
        pub max_finisher_steps: u32,
        pub max_threads: u32,
        pub share_code_prefix: String,
    }
}

api_struct! {
    /// Body of `POST /api/v3/estimate`.
    pub struct EstimateRequest {
        pub preset: String,
        pub face_res: u32,
        pub duration_myr: f64,
        pub dt_myr: f64,
        pub finisher_steps: u32,
        pub threads: u32,
        /// Only `radius_m` changes the estimate (cell spacing); the rest is validated.
        pub spec_overrides: Option<SpecOverrides>,
    }
}

api_struct! {
    /// Estimate of one run configuration (see `calibration`).
    pub struct EstimateResponse {
        pub preset: String,
        pub face_res: u32,
        pub cells: u64,
        pub radius_m: f64,
        /// Mean cell spacing `sqrt(4 pi R^2 / cells)`.
        pub cell_spacing_km: f64,
        /// Cell spacing at a face centre, `(pi / 2) / N * R`.
        pub face_center_spacing_km: f64,
        pub deep_time_epochs: u64,
        pub expected_epochs: u64,
        /// Estimated peak RSS of the coupled run (measured coupled-run calibration).
        pub peak_rss_bytes: u64,
        /// Peak RSS of `v3 bench` at this N (`docs/BENCHMARKS.md`; kernel only).
        pub bench_rss_bytes: u64,
        pub sec_per_epoch: f64,
        pub total_seconds: f64,
        pub threads: u32,
        pub calibration: String,
    }
}

api_struct! {
    /// What a `DT2.` share code carries (threads are not part of a planet).
    pub struct ShareCodeSpec {
        pub preset: String,
        pub seed: u64,
        pub face_res: u32,
        pub duration_myr: f64,
        pub dt_myr: f64,
        pub finisher_steps: u32,
        pub spec_overrides: Option<SpecOverrides>,
    }
}

api_struct! {
    /// Body of `POST /api/v3/share-code/decode`.
    pub struct ShareCodeDecodeRequest {
        pub code: String,
    }
}

api_struct! {
    /// A share code and the normalized spec it encodes.
    pub struct ShareCodeResponse {
        pub code: String,
        pub spec: ShareCodeSpec,
        /// Overrides dropped because they equal the preset default (encode only).
        pub dropped_defaults: Vec<String>,
    }
}

api_struct! {
    /// Body of `POST /api/v3/jobs/resume`.
    ///
    /// Without an extension the stopped, cancelled or failed run continues in place
    /// (`deeptime-cli v3 run --resume`, bit-identical to an uninterrupted run). With
    /// `extend_myr` or `target_duration_myr` (one of them) the run continues as a new lineage
    /// branch `new_run_id` forked from its last deep-time checkpoint with the longer duration,
    /// because a stored recipe never changes in place.
    pub struct ResumeJobRequest {
        pub run_id: String,
        pub threads: u32,
        pub extend_myr: Option<f64>,
        pub target_duration_myr: Option<f64>,
        pub new_run_id: Option<String>,
    }
}

api_struct! {
    /// Body of `POST /api/v3/jobs/fork`: an independent lineage branch `run_id` from the
    /// checkpoint of `source_run_id` at `epoch` (`deeptime-cli v3 fork`). The overrides are the
    /// ones a fork may change; the source's spec and body overrides (`RunRecipe::spec_overrides`)
    /// carry over unchanged.
    pub struct ForkJobRequest {
        pub source_run_id: String,
        pub run_id: String,
        pub epoch: u64,
        pub threads: u32,
        pub seed: Option<u64>,
        pub co2_ppm: Option<f64>,
        pub solar_constant_scale: Option<f64>,
        pub duration_myr: Option<f64>,
    }
}

/// Parses a JSON request body into `T`: an object with no unknown key and every non-`Option`
/// field present (a typo must never fall back to a default).
pub fn parse_body<T: ApiType + DeserializeOwned>(body: &[u8]) -> ApiResult<T> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| ApiError::bad_request(format!("request body is not valid JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| ApiError::bad_request("request body must be a JSON object"))?;
    let allowed: Vec<&str> = T::FIELDS.iter().map(|(k, _)| *k).collect();
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(ApiError::bad_request(format!(
            "unknown field '{k}' (allowed: {})",
            allowed.join(", ")
        )));
    }
    if let Some((k, _)) = T::FIELDS
        .iter()
        .find(|(k, ty)| !ty.trim_start().starts_with("Option") && !obj.contains_key(*k))
    {
        return Err(ApiError::bad_request(format!(
            "missing required field '{k}'"
        )));
    }
    serde_json::from_value(v).map_err(|e| ApiError::bad_request(format!("invalid field: {e}")))
}

const CATEGORIES: [(&str, &str); 4] = [
    ("orbital_stellar", "Orbital & Stellar"),
    ("interior_tectonics", "Planetary Interior & Tectonics"),
    ("atmosphere_ocean", "Atmosphere & Ocean"),
    ("simulation", "Simulation Grid & Duration"),
];

/// `GET /api/v3/editor`.
pub fn editor_catalog() -> ApiResult<EditorCatalog> {
    let presets = PresetKind::ALL
        .iter()
        .map(|&p| spec::preset_defaults(p))
        .collect::<DeepTimeResult<Vec<_>>>()?;
    Ok(EditorCatalog {
        categories: CATEGORIES
            .iter()
            .map(|(k, l)| CategoryDto {
                key: (*k).to_string(),
                label: (*l).to_string(),
            })
            .collect(),
        params: spec::PARAMS.iter().map(spec::param_dto).collect(),
        presets,
        face_res_choices: FACE_RES_CHOICES.to_vec(),
        max_finisher_steps: MAX_FINISHER_STEPS,
        max_threads: MAX_THREADS,
        share_code_prefix: spec::SHARE_CODE_PREFIX.to_string(),
    })
}

fn preset_kind(name: &str) -> ApiResult<PresetKind> {
    if !PRESETS.contains(&name) {
        return Err(ApiError::bad_request(format!(
            "unknown preset '{name}' (expected one of {})",
            PRESETS.join(", ")
        )));
    }
    Ok(PresetKind::from_name(name)?)
}

/// `POST /api/v3/estimate`.
pub fn estimate(req: &EstimateRequest) -> ApiResult<EstimateResponse> {
    let preset = preset_kind(&req.preset)?;
    let radius = match &req.spec_overrides {
        Some(o) => {
            spec::validate_overrides(o)?;
            o.radius_m
        }
        None => None,
    };
    Ok(spec::estimate(
        preset,
        req.face_res,
        req.duration_myr,
        req.dt_myr,
        req.finisher_steps,
        req.threads,
        radius,
    )?)
}

/// `POST /api/v3/share-code/encode`.
pub fn share_encode(req: &ShareCodeSpec) -> ApiResult<ShareCodeResponse> {
    preset_kind(&req.preset)?;
    let (code, spec, dropped_defaults) = spec::encode_share_code(req)?;
    Ok(ShareCodeResponse {
        code,
        spec,
        dropped_defaults,
    })
}

/// `POST /api/v3/share-code/decode`.
pub fn share_decode(req: &ShareCodeDecodeRequest) -> ApiResult<ShareCodeResponse> {
    let spec = spec::decode_share_code(&req.code)?;
    Ok(ShareCodeResponse {
        code: req.code.trim().to_string(),
        spec,
        dropped_defaults: Vec::new(),
    })
}
