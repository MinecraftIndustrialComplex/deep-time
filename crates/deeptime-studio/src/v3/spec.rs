// SPDX-License-Identifier: MPL-2.0
//! Run editor back end shared by Studio and `deeptime-cli v3 run --spec-json` (gaps 2.13 to
//! 2.15 of `docs/reviews/v1-viewer-merge-and-backend-gaps.md`).
//!
//! * [`PARAMS`]: the catalog of every overridable parameter (all 14 `PlanetSpec` physics
//!   values, the body and orbit values of `PlanetBodyParams`, and the recipe extensions), with
//!   the validity domain the core validators enforce, SI units and a display unit.
//! * [`build_run`]: applies a [`SpecOverrides`] object to a preset recipe. Recipe-tier keys
//!   change the `RunRecipe` (carried in every checkpoint, so such runs resume and fork). Spec and
//!   body keys change the built `PresetTuple`; the engine then starts with
//!   `CoupledEngine::from_tuple`.
//! * [`estimate`]: cost, memory and grid-spacing estimate calibrated from measured numbers.
//! * [`encode_share_code`] / [`decode_share_code`]: deterministic `DT2.` share codes.
//!
//! How a spec override reaches the derived parameters: the presets copy several spec values
//! into derived structs (the column model, the buoyancy shell, the sheet yield stress, the
//! hydrology water budget, the glacier gravity, the oxygen pressure, the body schedule) and
//! derive the climate CO2 mixing ratio from `initial_co2_pa`. An override follows into a
//! derived slot exactly when the preset set that slot equal to the overridden spec value (or its
//! documented formula), so a derived value the preset set by hand (the Europa ice column, its
//! dry shell) keeps its preset value. Every slot an override reached is listed in the
//! [`AppliedOverride`] report the CLI prints.
//!
//! Resume and fork rebuild the engine from the checkpointed `RunRecipe`, which carries no spec
//! or body values, so a run started with spec or body overrides cannot be resumed or forked
//! until the recipe carries them (a `deeptime-core` change). [`has_physical_overrides`] lets
//! both the CLI and Studio say so explicitly instead of silently rebuilding the preset planet.

use super::api::{EstimateResponse, ParamDto, PresetDefaultsDto, ShareCodeSpec, SpecOverrides};
use deeptime_core::v3::{PresetKind, PresetTuple, RunRecipe};
use deeptime_model::{ContentHash, DeepTimeError, DeepTimeResult, PlanetBodyParams, SimEra};
use deeptime_physics::mantle::ShellParams;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::path::Path;

/// Sidecar written by `deeptime-cli v3 run` next to the run reports when `--spec-json` was given.
pub const OVERRIDES_SIDECAR: &str = "cli_reports/spec_overrides.json";
/// Live progress record written atomically by `deeptime-cli v3 run` and `v3 fork`.
pub const PROGRESS_FILE: &str = "progress.json";
/// `schema` tag of [`PROGRESS_FILE`].
pub const PROGRESS_SCHEMA: &str = "deeptime-progress-v1";
/// Prefix of every share code.
pub const SHARE_CODE_PREFIX: &str = "DT2.";
/// Version inside the share-code payload.
pub const SHARE_CODE_VERSION: u64 = 2;
/// Seed of the reference recipe whose built tuple supplies the preset defaults (the defaults of
/// spec, body and recipe-extension values do not depend on seed, resolution or duration).
const DEFAULTS_SEED: u64 = 42;

/// The record `deeptime-cli v3 run` and `v3 fork` publish atomically (write a temporary file,
/// then rename) to [`PROGRESS_FILE`] in the run store whenever the stage changes and after every
/// committed epoch, so Studio can show stage, progress, ETA and memory of a running child.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressRecord {
    /// [`PROGRESS_SCHEMA`].
    pub schema: String,
    /// Process id of the writer (Studio ignores a record from another process).
    pub pid: u32,
    /// `run` or `fork`.
    pub command: String,
    /// `running`, `completed`, `stopped` (`--stop-after`) or `failed`.
    pub status: String,
    /// `init` (building epoch 0 or loading a checkpoint), `deep_time` or `recent_finisher` (the
    /// epoch being computed), `live_handoff`, `completed`, `stopped` or `failed`.
    pub stage: String,
    /// Latest committed epoch.
    pub epoch: u64,
    /// Epoch this process started from (0 for a fresh run, the checkpoint for resume or fork).
    pub start_epoch: u64,
    /// Final epoch of the run.
    pub total_epochs: u64,
    /// `epoch / total_epochs` in 1/1000.
    pub permille: u32,
    /// Wall time since this process started.
    pub elapsed_s: f64,
    /// Mean wall time of the epochs this process committed times the epochs left (`None` before
    /// its first committed epoch).
    pub eta_s: Option<f64>,
    /// `VmRSS` and `VmHWM` of the writer (Linux only).
    pub rss_bytes: Option<u64>,
    pub peak_rss_bytes: Option<u64>,
    pub run_id: Option<String>,
    pub preset: String,
    pub seed: u64,
    pub face_res: u32,
    pub duration_myr: f64,
    pub dt_myr: f64,
    pub finisher_steps: u32,
    pub updated_unix_ms: u64,
    /// The failure message when `status` is `failed`.
    pub error: Option<String>,
}

/// Reads a run store's progress record (`Ok(None)` when it has none yet).
pub fn read_progress(store: &Path) -> DeepTimeResult<Option<ProgressRecord>> {
    let path = store.join(PROGRESS_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let rec: ProgressRecord = serde_json::from_slice(&bytes)
        .map_err(|e| DeepTimeError::corrupt_archive(format!("{}: {e}", path.display())))?;
    if rec.schema != PROGRESS_SCHEMA {
        return Err(DeepTimeError::unsupported_version(format!(
            "{} has schema '{}', expected '{PROGRESS_SCHEMA}'",
            path.display(),
            rec.schema
        )));
    }
    Ok(Some(rec))
}

/// Where a parameter lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// `PlanetSpec` (not carried by checkpoints).
    Spec,
    /// Every entry of the `PlanetBodyParams` schedule (not carried by checkpoints).
    Body,
    /// `RunRecipe` (carried by checkpoints: resumable and forkable).
    Recipe,
}

/// Value type of a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    F64,
    U64,
    Bool,
}

/// One overridable parameter.
#[derive(Clone, Copy, Debug)]
pub struct ParamDef {
    pub key: &'static str,
    pub label: &'static str,
    /// `orbital_stellar`, `interior_tectonics`, `atmosphere_ocean` or `simulation`.
    pub category: &'static str,
    pub tier: Tier,
    pub kind: Kind,
    /// SI unit of the API value.
    pub unit: &'static str,
    /// Unit the editor shows; `display = si * display_scale`.
    pub display_unit: &'static str,
    pub display_scale: f64,
    /// Validity domain enforced by the core validators (never a new limit): lower and upper
    /// bounds with their inclusiveness.
    pub min: Option<(f64, bool)>,
    pub max: Option<(f64, bool)>,
    pub doc: &'static str,
}

const fn p(
    key: &'static str,
    label: &'static str,
    category: &'static str,
    tier: Tier,
    unit: &'static str,
    display: (&'static str, f64),
    doc: &'static str,
) -> ParamDef {
    ParamDef {
        key,
        label,
        category,
        tier,
        kind: Kind::F64,
        unit,
        display_unit: display.0,
        display_scale: display.1,
        min: None,
        max: None,
        doc,
    }
}

impl ParamDef {
    /// Sets the validity domain (the bounds the core validators enforce).
    const fn domain(self, min: Option<(f64, bool)>, max: Option<(f64, bool)>) -> Self {
        Self { min, max, ..self }
    }
}

const POS: Option<(f64, bool)> = Some((0.0, false));
const NONNEG: Option<(f64, bool)> = Some((0.0, true));
const SI: (&str, f64) = ("", 1.0);

/// Every overridable parameter, in editor order.
pub const PARAMS: &[ParamDef] = &[
    // Orbital and stellar.
    p(
        "rotation_period_s",
        "Day length (sidereal)",
        "orbital_stellar",
        Tier::Body,
        "s",
        ("h", 1.0 / 3600.0),
        "Sidereal rotation period. Drives the Coriolis parameter and the circulation cells.",
    )
    .domain(POS, None),
    p(
        "orbital_period_s",
        "Year length",
        "orbital_stellar",
        Tier::Body,
        "s",
        ("d", 1.0 / 86_400.0),
        "Orbital period around the star.",
    )
    .domain(POS, None),
    p(
        "obliquity_rad",
        "Obliquity (axial tilt)",
        "orbital_stellar",
        Tier::Body,
        "rad",
        ("deg", 180.0 / PI),
        "Axial tilt; above 90 degrees encodes retrograde spin.",
    )
    .domain(NONNEG, Some((PI, true))),
    p(
        "eccentricity",
        "Orbital eccentricity",
        "orbital_stellar",
        Tier::Body,
        "1",
        SI,
        "Orbital eccentricity.",
    )
    .domain(NONNEG, Some((0.95, false))),
    p(
        "solar_constant_scale",
        "Stellar luminosity scale",
        "orbital_stellar",
        Tier::Recipe,
        "1",
        ("x", 1.0),
        "Multiplier on the solar-constant schedule (faint young star included). Recipe value: \
         resumable and forkable.",
    )
    .domain(POS, None),
    p(
        "lunar_tidal_heat_w",
        "Tidal heating",
        "orbital_stellar",
        Tier::Body,
        "W",
        ("TW", 1.0e-12),
        "Tidal dissipation power delivered to the body.",
    )
    .domain(NONNEG, None),
    // Planetary interior and tectonics.
    p(
        "radius_m",
        "Planet radius",
        "interior_tectonics",
        Tier::Spec,
        "m",
        ("km", 1.0e-3),
        "Mean planetary radius; sets the mesh, cell spacing and every area.",
    )
    .domain(POS, None),
    p(
        "gravity_m_s2",
        "Surface gravity",
        "interior_tectonics",
        Tier::Spec,
        "m/s^2",
        SI,
        "Surface gravity; follows into the body schedule, buoyancy shell, column model, \
         knickpoint jets and glacier flow.",
    )
    .domain(POS, None),
    p(
        "core_radius_frac",
        "Core radius fraction",
        "interior_tectonics",
        Tier::Spec,
        "1",
        SI,
        "Core radius over planet radius.",
    )
    .domain(POS, Some((1.0, false))),
    p(
        "inner_core_radius_frac",
        "Inner core radius fraction",
        "interior_tectonics",
        Tier::Spec,
        "1",
        SI,
        "Initial inner-core radius over planet radius (at most the core fraction).",
    )
    .domain(NONNEG, Some((1.0, false))),
    p(
        "initial_mantle_temp_k",
        "Initial mantle temperature",
        "interior_tectonics",
        Tier::Spec,
        "K",
        SI,
        "Initial mantle potential temperature.",
    )
    .domain(POS, None),
    p(
        "radiogenic_heat_scale",
        "Radiogenic heating scale",
        "interior_tectonics",
        Tier::Spec,
        "1",
        ("x", 1.0),
        "Multiplier on mantle and crustal radiogenic heat production.",
    )
    .domain(NONNEG, None),
    p(
        "yield_stress_pa",
        "Lithosphere yield stress",
        "interior_tectonics",
        Tier::Spec,
        "Pa",
        ("MPa", 1.0e-6),
        "Plastic yield stress of the lid; low values favour a mobile lid.",
    )
    .domain(POS, None),
    p(
        "initial_felsic_fraction",
        "Initial continental fraction",
        "interior_tectonics",
        Tier::Spec,
        "1",
        SI,
        "Initial felsic (continental) crust fraction.",
    )
    .domain(NONNEG, Some((1.0, true))),
    p(
        "mantle_density_kg_m3",
        "Mantle density",
        "interior_tectonics",
        Tier::Spec,
        "kg/m^3",
        SI,
        "Mantle density for isostasy, the buoyancy shell and the water budget.",
    )
    .domain(POS, None),
    p(
        "felsic_density_kg_m3",
        "Felsic crust density",
        "interior_tectonics",
        Tier::Spec,
        "kg/m^3",
        SI,
        "Continental crust density.",
    )
    .domain(POS, None),
    p(
        "mafic_density_kg_m3",
        "Mafic crust density",
        "interior_tectonics",
        Tier::Spec,
        "kg/m^3",
        SI,
        "Oceanic crust density.",
    )
    .domain(POS, None),
    // Atmosphere and ocean.
    p(
        "ocean_water_mass_kg",
        "Surface water budget",
        "atmosphere_ocean",
        Tier::Spec,
        "kg",
        ("Eg", 1.0e-18),
        "Surface water mass (oceans, lakes and ice). Earth holds about 1.38e21 kg.",
    )
    .domain(NONNEG, None),
    p(
        "initial_co2_pa",
        "Initial CO2 partial pressure",
        "atmosphere_ocean",
        Tier::Spec,
        "Pa",
        SI,
        "Initial CO2 partial pressure; the climate CO2 mixing ratio follows it.",
    )
    .domain(NONNEG, None),
    p(
        "initial_o2_pa",
        "Initial O2 partial pressure",
        "atmosphere_ocean",
        Tier::Spec,
        "Pa",
        SI,
        "Initial O2 partial pressure (redox of ore and weathering).",
    )
    .domain(NONNEG, None),
    p(
        "co2_ppm",
        "Carbon-cycle CO2 reset",
        "atmosphere_ocean",
        Tier::Recipe,
        "ppm",
        SI,
        "Explicit carbon-cycle CO2 at epoch 0 (presets with an active carbon cycle only). \
         Recipe value: resumable and forkable.",
    )
    .domain(POS, None),
    // Simulation grid and duration (the recipe extensions; resolution, duration, dt, finisher
    // steps and threads are first-class fields of every launch request).
    p(
        "finisher_step_yr",
        "Finisher step length",
        "simulation",
        Tier::Recipe,
        "yr",
        ("kyr", 1.0e-3),
        "Length of one recent-finisher step.",
    )
    .domain(Some((5_000.0, true)), Some((20_000.0, true))),
    ParamDef {
        kind: Kind::U64,
        ..p(
            "milestone_every_epochs",
            "Publish every N epochs",
            "simulation",
            Tier::Recipe,
            "epochs",
            SI,
            "Read-model milestone (and checkpoint) cadence; era ends always publish.",
        )
        .domain(Some((1.0, true)), None)
    },
    ParamDef {
        kind: Kind::Bool,
        ..p(
            "live_dynamics",
            "Live dynamics handoff",
            "simulation",
            Tier::Recipe,
            "bool",
            SI,
            "Run the live-dynamics handoff after the finisher.",
        )
        .domain(None, None)
    },
];

/// The parameter definition of `key`.
pub fn param(key: &str) -> Option<&'static ParamDef> {
    PARAMS.iter().find(|p| p.key == key)
}

/// The non-null overrides as `(key, value)`, in serialization order.
pub fn entries(o: &SpecOverrides) -> DeepTimeResult<Vec<(String, Value)>> {
    let v = serde_json::to_value(o)?;
    let Value::Object(map) = v else {
        return Err(DeepTimeError::invalid_config(
            "SpecOverrides must be an object",
        ));
    };
    Ok(map.into_iter().filter(|(_, v)| !v.is_null()).collect())
}

/// Builds overrides from non-null `(key, value)` pairs (unknown keys are an error).
pub fn from_entries(map: Map<String, Value>) -> DeepTimeResult<SpecOverrides> {
    serde_json::from_value(Value::Object(map))
        .map_err(|e| DeepTimeError::invalid_config(format!("invalid spec overrides: {e}")))
}

fn as_f64(key: &str, v: &Value) -> DeepTimeResult<f64> {
    v.as_f64()
        .ok_or_else(|| DeepTimeError::invalid_config(format!("{key} must be a number")))
}

/// Every given value is finite and inside the domain the core validators enforce.
pub fn validate_overrides(o: &SpecOverrides) -> DeepTimeResult<()> {
    for (key, v) in entries(o)? {
        let def = param(&key).ok_or_else(|| {
            DeepTimeError::invalid_config(format!("'{key}' has no parameter definition"))
        })?;
        if def.kind == Kind::Bool {
            continue;
        }
        let x = as_f64(&key, &v)?;
        if !x.is_finite() {
            return Err(DeepTimeError::invalid_config(format!(
                "{key} must be finite"
            )));
        }
        let below = def
            .min
            .is_some_and(|(m, inc)| if inc { x < m } else { x <= m });
        let above = def
            .max
            .is_some_and(|(m, inc)| if inc { x > m } else { x >= m });
        if below || above {
            return Err(DeepTimeError::invalid_config(format!(
                "{key} = {x} lies outside its domain {}",
                domain_text(def)
            )));
        }
    }
    Ok(())
}

fn domain_text(def: &ParamDef) -> String {
    let lo = match def.min {
        Some((m, true)) => format!("[{m}"),
        Some((m, false)) => format!("({m}"),
        None => "(-inf".to_string(),
    };
    let hi = match def.max {
        Some((m, true)) => format!("{m}]"),
        Some((m, false)) => format!("{m})"),
        None => "inf)".to_string(),
    };
    format!("{lo}, {hi}")
}

/// Whether `o` sets any spec or body value (which checkpoints do not carry).
pub fn has_physical(o: &SpecOverrides) -> DeepTimeResult<bool> {
    Ok(entries(o)?
        .iter()
        .any(|(k, _)| param(k).is_some_and(|d| d.tier != Tier::Recipe)))
}

/// The spec and body keys a run store was built with, read from [`OVERRIDES_SIDECAR`] (empty
/// when the store has no sidecar).
pub fn stored_physical_overrides(store: &Path) -> DeepTimeResult<Vec<String>> {
    let path = store.join(OVERRIDES_SIDECAR);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let v: Value = serde_json::from_slice(&bytes)?;
    let o: SpecOverrides =
        serde_json::from_value(v.get("overrides").cloned().ok_or_else(|| {
            DeepTimeError::corrupt_archive(format!("{} lacks 'overrides'", path.display()))
        })?)
        .map_err(|e| DeepTimeError::corrupt_archive(format!("{}: {e}", path.display())))?;
    Ok(entries(&o)?
        .into_iter()
        .map(|(k, _)| k)
        .filter(|k| param(k).is_some_and(|d| d.tier != Tier::Recipe))
        .collect())
}

/// Explicit refusal text for resuming or forking a store built with spec or body overrides.
pub fn physical_resume_error(store: &Path, keys: &[String], action: &str) -> DeepTimeError {
    DeepTimeError::invalid_config(format!(
        "{} was built with spec/body overrides ({}); `{action}` rebuilds the planet from the \
         checkpointed RunRecipe, which does not carry them, so it would silently continue a \
         different planet. Continuing such a run needs RunRecipe to carry the overrides \
         (deeptime-core).",
        store.display(),
        keys.join(", ")
    ))
}

/// One applied override and every slot it reached.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppliedOverride {
    pub key: String,
    pub value: Value,
    pub targets: Vec<String>,
}

/// A recipe with its overrides applied, and the custom tuple when spec or body values changed.
pub struct BuiltRun {
    pub recipe: RunRecipe,
    /// `Some` when spec or body overrides were applied: start the engine with
    /// `CoupledEngine::from_tuple`. `None`: the recipe alone rebuilds the planet.
    pub tuple: Option<PresetTuple>,
    pub applied: Vec<AppliedOverride>,
}

/// Applies the recipe-tier overrides to `recipe`.
pub fn apply_recipe_overrides(recipe: &mut RunRecipe, o: &SpecOverrides) -> Vec<AppliedOverride> {
    let mut out = Vec::new();
    let mut note = |key: &str, value: Value, target: &str| {
        out.push(AppliedOverride {
            key: key.to_string(),
            value,
            targets: vec![target.to_string()],
        });
    };
    if let Some(k) = o.solar_constant_scale {
        recipe.solar_constant_scale = k;
        note(
            "solar_constant_scale",
            json!(k),
            "recipe.solar_constant_scale",
        );
    }
    if let Some(c) = o.co2_ppm {
        recipe.co2_override_ppm = Some(c);
        note("co2_ppm", json!(c), "recipe.co2_override_ppm");
    }
    if let Some(y) = o.finisher_step_yr {
        recipe.finisher_step_yr = y;
        note("finisher_step_yr", json!(y), "recipe.finisher_step_yr");
    }
    if let Some(m) = o.milestone_every_epochs {
        recipe.milestone_every_epochs = m;
        note(
            "milestone_every_epochs",
            json!(m),
            "recipe.milestone_every_epochs",
        );
    }
    if let Some(live) = o.live_dynamics {
        let has = recipe.eras.contains(&SimEra::LiveDynamics);
        if live && !has {
            recipe.eras.push(SimEra::LiveDynamics);
        } else if !live {
            recipe.eras.retain(|e| *e != SimEra::LiveDynamics);
        }
        note("live_dynamics", json!(live), "recipe.eras");
    }
    out
}

fn follow(slot: &mut f64, old: f64, new: f64, target: &str, out: &mut Vec<String>) {
    // Exact equality: the preset copied this slot from the spec value.
    if *slot == old {
        *slot = new;
        out.push(target.to_string());
    }
}

/// [`follow`] over every entry of the body schedule, noted once.
fn follow_bodies(
    bodies: &mut [PlanetBodyParams],
    slot: impl Fn(&mut PlanetBodyParams) -> &mut f64,
    old: f64,
    new: f64,
    target: &str,
    out: &mut Vec<String>,
) {
    let mut hits = Vec::new();
    for b in bodies.iter_mut() {
        follow(slot(b), old, new, target, &mut hits);
    }
    if !hits.is_empty() {
        out.push(target.to_string());
    }
}

fn follow_formula(
    slot: &mut f64,
    old_derived: f64,
    new_derived: f64,
    target: &str,
    out: &mut Vec<String>,
) {
    // Formula links tolerate the rounding of a hand-folded constant (Venus writes 0.965e6 for
    // 0.965 * 9.2e6 / 9.2e6 * 1e6).
    let tol = 1.0e-9 * old_derived.abs().max(f64::MIN_POSITIVE);
    if (*slot - old_derived).abs() <= tol {
        *slot = new_derived;
        out.push(target.to_string());
    }
}

/// Applies the spec and body overrides to a built preset tuple, following each into the
/// derived slots the preset tied to it (see the module docs). Returns one record per key.
pub fn apply_physical_overrides(
    tuple: &mut PresetTuple,
    o: &SpecOverrides,
) -> DeepTimeResult<Vec<AppliedOverride>> {
    let (spec, bodies, _materials, _fields, params) = tuple;
    let old = spec.clone();
    let shell_derived = ShellParams::from_spec(&old).is_ok_and(|s| s == params.shell);
    let mut applied = Vec::new();
    for (key, value) in entries(o)? {
        let Some(def) = param(&key) else { continue };
        if def.tier == Tier::Recipe {
            continue;
        }
        let new = as_f64(&key, &value)?;
        let mut t = Vec::new();
        match key.as_str() {
            "radius_m" => {
                spec.radius_m = new;
                t.push("spec.radius_m".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.radius_m,
                    old.radius_m,
                    new,
                    "bodies[*].radius_m",
                    &mut t,
                );
                follow(
                    &mut params.column.planet_radius_m,
                    old.radius_m,
                    new,
                    "column.planet_radius_m",
                    &mut t,
                );
            }
            "gravity_m_s2" => {
                spec.gravity_m_s2 = new;
                t.push("spec.gravity_m_s2".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "bodies[*].gravity_m_s2",
                    &mut t,
                );
                if !shell_derived {
                    follow(
                        &mut params.shell.gravity_m_s2,
                        old.gravity_m_s2,
                        new,
                        "shell.gravity_m_s2",
                        &mut t,
                    );
                }
                follow(
                    &mut params.column.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "column.gravity_m_s2",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.knickpoint_env.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "hydrology.knickpoint_env.gravity_m_s2",
                    &mut t,
                );
                follow(
                    &mut params.finisher.glacier.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "finisher.glacier.gravity_m_s2",
                    &mut t,
                );
            }
            "core_radius_frac" => {
                spec.core_radius_frac = new;
                t.push("spec.core_radius_frac".into());
                follow(
                    &mut params.column.core_radius_frac,
                    old.core_radius_frac,
                    new,
                    "column.core_radius_frac",
                    &mut t,
                );
            }
            "inner_core_radius_frac" => {
                spec.inner_core_radius_frac = new;
                t.push("spec.inner_core_radius_frac".into());
                follow(
                    &mut params.column.inner_core_radius_frac,
                    old.inner_core_radius_frac,
                    new,
                    "column.inner_core_radius_frac",
                    &mut t,
                );
            }
            "initial_mantle_temp_k" => {
                spec.initial_mantle_temp_k = new;
                t.push("spec.initial_mantle_temp_k".into());
                follow(
                    &mut params.column.mantle_potential_temp_k,
                    old.initial_mantle_temp_k,
                    new,
                    "column.mantle_potential_temp_k",
                    &mut t,
                );
            }
            "radiogenic_heat_scale" => {
                spec.radiogenic_heat_scale = new;
                t.push("spec.radiogenic_heat_scale".into());
                // `ColumnParams::silicate_from_spec`: 0.8e-6 W/m^3 per unit scale.
                follow_formula(
                    &mut params.column.felsic_heat_production_w_m3,
                    0.8e-6 * old.radiogenic_heat_scale,
                    0.8e-6 * new,
                    "column.felsic_heat_production_w_m3",
                    &mut t,
                );
            }
            "yield_stress_pa" => {
                spec.yield_stress_pa = new;
                t.push("spec.yield_stress_pa".into());
                follow(
                    &mut params.sheet.yield_stress_pa,
                    old.yield_stress_pa,
                    new,
                    "sheet.yield_stress_pa",
                    &mut t,
                );
            }
            "initial_felsic_fraction" => {
                spec.initial_felsic_fraction = new;
                t.push("spec.initial_felsic_fraction".into());
            }
            "mantle_density_kg_m3" => {
                spec.mantle_density_kg_m3 = new;
                t.push("spec.mantle_density_kg_m3".into());
                if !shell_derived {
                    follow(
                        &mut params.shell.mantle_density_kg_m3,
                        old.mantle_density_kg_m3,
                        new,
                        "shell.mantle_density_kg_m3",
                        &mut t,
                    );
                }
                follow(
                    &mut params.column.mantle_density_kg_m3,
                    old.mantle_density_kg_m3,
                    new,
                    "column.mantle_density_kg_m3",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.densities.mantle_kg_m3,
                    old.mantle_density_kg_m3,
                    new,
                    "hydrology.densities.mantle_kg_m3",
                    &mut t,
                );
            }
            "felsic_density_kg_m3" => {
                spec.felsic_density_kg_m3 = new;
                t.push("spec.felsic_density_kg_m3".into());
                follow(
                    &mut params.column.felsic_density_kg_m3,
                    old.felsic_density_kg_m3,
                    new,
                    "column.felsic_density_kg_m3",
                    &mut t,
                );
            }
            "mafic_density_kg_m3" => {
                spec.mafic_density_kg_m3 = new;
                t.push("spec.mafic_density_kg_m3".into());
                follow(
                    &mut params.column.mafic_density_kg_m3,
                    old.mafic_density_kg_m3,
                    new,
                    "column.mafic_density_kg_m3",
                    &mut t,
                );
            }
            "ocean_water_mass_kg" => {
                spec.ocean_water_mass_kg = new;
                t.push("spec.ocean_water_mass_kg".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.volatile_water_mass_kg,
                    old.ocean_water_mass_kg,
                    new,
                    "bodies[*].volatile_water_mass_kg",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.surface_water_kg,
                    old.ocean_water_mass_kg,
                    new,
                    "hydrology.surface_water_kg",
                    &mut t,
                );
            }
            "initial_co2_pa" => {
                spec.initial_co2_pa = new;
                t.push("spec.initial_co2_pa".into());
                let sp = params.climate.surface_pressure_pa;
                if sp > 0.0 {
                    follow_formula(
                        &mut params.climate.co2_ppm,
                        old.initial_co2_pa / sp * 1.0e6,
                        new / sp * 1.0e6,
                        "climate.co2_ppm",
                        &mut t,
                    );
                }
            }
            "initial_o2_pa" => {
                spec.initial_o2_pa = new;
                t.push("spec.initial_o2_pa".into());
                follow(
                    &mut params.minerals.oxygen_pa,
                    old.initial_o2_pa,
                    new,
                    "minerals.oxygen_pa",
                    &mut t,
                );
            }
            "rotation_period_s" => {
                bodies.iter_mut().for_each(|b| b.rotation_period_s = new);
                t.push("bodies[*].rotation_period_s".into());
            }
            "orbital_period_s" => {
                bodies.iter_mut().for_each(|b| b.orbital_period_s = new);
                t.push("bodies[*].orbital_period_s".into());
            }
            "obliquity_rad" => {
                bodies.iter_mut().for_each(|b| b.obliquity_rad = new);
                t.push("bodies[*].obliquity_rad".into());
            }
            "eccentricity" => {
                bodies.iter_mut().for_each(|b| b.eccentricity = new);
                t.push("bodies[*].eccentricity".into());
            }
            "lunar_tidal_heat_w" => {
                bodies.iter_mut().for_each(|b| b.lunar_tidal_heat_w = new);
                t.push("bodies[*].lunar_tidal_heat_w".into());
            }
            other => {
                return Err(DeepTimeError::invalid_config(format!(
                    "spec override '{other}' has no application rule"
                )));
            }
        }
        applied.push(AppliedOverride {
            key,
            value,
            targets: t,
        });
    }
    if shell_derived {
        let rebuilt = ShellParams::from_spec(spec)?;
        if rebuilt != params.shell {
            params.shell = rebuilt;
            for a in applied.iter_mut().filter(|a| {
                matches!(
                    a.key.as_str(),
                    "gravity_m_s2" | "mantle_density_kg_m3" | "ocean_water_mass_kg"
                )
            }) {
                a.targets.push("shell (ShellParams::from_spec)".into());
            }
        }
    }
    spec.validate()?;
    params.validate()?;
    Ok(applied)
}

/// Applies `o` to `recipe`: recipe-tier keys always, spec and body keys onto the built tuple.
/// `co2_ppm` on a preset without an active carbon cycle is refused, because the engine would
/// ignore it at epoch 0.
pub fn build_run(mut recipe: RunRecipe, o: &SpecOverrides) -> DeepTimeResult<BuiltRun> {
    validate_overrides(o)?;
    let mut applied = apply_recipe_overrides(&mut recipe, o);
    recipe.validate()?;
    let mut tuple = recipe.build()?;
    if o.co2_ppm.is_some() && tuple.4.carbon.is_none() {
        return Err(DeepTimeError::invalid_config(format!(
            "co2_ppm needs a preset with an active carbon cycle; {} has none (set \
             initial_co2_pa instead)",
            recipe.preset.name()
        )));
    }
    if !has_physical(o)? {
        return Ok(BuiltRun {
            recipe,
            tuple: None,
            applied,
        });
    }
    applied.extend(apply_physical_overrides(&mut tuple, o)?);
    Ok(BuiltRun {
        recipe,
        tuple: Some(tuple),
        applied,
    })
}

/// The reference tuple of a preset, from which every default is read.
fn reference_tuple(preset: PresetKind) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(preset, DEFAULTS_SEED, 16, 50.0).build()
}

/// Exact no-op value of every parameter for `preset` (`co2_ppm` has none: any value is a
/// reset) plus the reference CO2 mixing ratio and whether a carbon cycle runs.
pub fn preset_defaults(preset: PresetKind) -> DeepTimeResult<PresetDefaultsDto> {
    let (spec, bodies, _, _, params) = reference_tuple(preset)?;
    let recipe = &params.recipe;
    let body = bodies
        .last()
        .ok_or_else(|| DeepTimeError::invalid_config("preset built an empty body schedule"))?;
    let mut values = BTreeMap::new();
    let mut put = |k: &str, v: Value| {
        values.insert(k.to_string(), v);
    };
    put("rotation_period_s", json!(body.rotation_period_s));
    put("orbital_period_s", json!(body.orbital_period_s));
    put("obliquity_rad", json!(body.obliquity_rad));
    put("eccentricity", json!(body.eccentricity));
    put("solar_constant_scale", json!(recipe.solar_constant_scale));
    put("lunar_tidal_heat_w", json!(body.lunar_tidal_heat_w));
    put("radius_m", json!(spec.radius_m));
    put("gravity_m_s2", json!(spec.gravity_m_s2));
    put("core_radius_frac", json!(spec.core_radius_frac));
    put("inner_core_radius_frac", json!(spec.inner_core_radius_frac));
    put("initial_mantle_temp_k", json!(spec.initial_mantle_temp_k));
    put("radiogenic_heat_scale", json!(spec.radiogenic_heat_scale));
    put("yield_stress_pa", json!(spec.yield_stress_pa));
    put(
        "initial_felsic_fraction",
        json!(spec.initial_felsic_fraction),
    );
    put("mantle_density_kg_m3", json!(spec.mantle_density_kg_m3));
    put("felsic_density_kg_m3", json!(spec.felsic_density_kg_m3));
    put("mafic_density_kg_m3", json!(spec.mafic_density_kg_m3));
    put("ocean_water_mass_kg", json!(spec.ocean_water_mass_kg));
    put("initial_co2_pa", json!(spec.initial_co2_pa));
    put("initial_o2_pa", json!(spec.initial_o2_pa));
    put("finisher_step_yr", json!(recipe.finisher_step_yr));
    put(
        "milestone_every_epochs",
        json!(recipe.milestone_every_epochs),
    );
    put(
        "live_dynamics",
        json!(recipe.eras.contains(&SimEra::LiveDynamics)),
    );
    Ok(PresetDefaultsDto {
        preset: preset.name().to_string(),
        values,
        carbon_cycle: params.carbon.is_some(),
        reference_co2_ppm: params.climate.co2_ppm,
    })
}

/// Public catalog entry of one parameter.
pub fn param_dto(d: &ParamDef) -> ParamDto {
    ParamDto {
        key: d.key.to_string(),
        label: d.label.to_string(),
        category: d.category.to_string(),
        tier: match d.tier {
            Tier::Spec => "spec",
            Tier::Body => "body",
            Tier::Recipe => "recipe",
        }
        .to_string(),
        kind: match d.kind {
            Kind::F64 => "f64",
            Kind::U64 => "u64",
            Kind::Bool => "bool",
        }
        .to_string(),
        unit: d.unit.to_string(),
        display_unit: if d.display_unit.is_empty() {
            d.unit.to_string()
        } else {
            d.display_unit.to_string()
        },
        display_scale: d.display_scale,
        min: d.min.map(|(m, _)| m),
        min_inclusive: d.min.is_some_and(|(_, inc)| inc),
        max: d.max.map(|(m, _)| m),
        max_inclusive: d.max.is_some_and(|(_, inc)| inc),
        doc: d.doc.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Cost and memory estimate
// ---------------------------------------------------------------------------------------------

/// Peak process RSS (bytes) of `deeptime-cli v3 bench --face-res N` by cell count:
/// `docs/BENCHMARKS.md` Baseline 2 (`de654b2d7`, XiaServer), N = 32, 64, 128, 256. This is the
/// kernel, transport and synthesis bench, not a coupled run; it is published as
/// `bench_rss_bytes` for reference.
pub const BENCH_MEMORY_POINTS: [(f64, f64); 4] = [
    (6_144.0, 17.6e6),
    (24_576.0, 59.7e6),
    (98_304.0, 190.5e6),
    (393_216.0, 716.5e6),
];
/// Measured peak RSS (`VmHWM` from `progress.json`) of coupled `deeptime-cli v3 run --preset
/// earthlike` runs on XiaServer (2026-12-01 PT, release, 4 threads, this branch), split as
/// `base + per_epoch * epochs` from runs of 5 epochs (10 Myr) and 13 epochs (50 Myr) at each N:
///
/// | N | 5 epochs | 13 epochs |
/// |---|---:|---:|
/// | 8 | 19.71 MB | 24.98 MB |
/// | 16 | 56.55 MB | 108.67 MB |
/// | 32 | 165.04 MB | 184.44 MB |
///
/// A coupled run holds far more than the bench (the carried state, catalogs, read models and
/// the per-epoch ledgers), so the bench table understates it by an order of magnitude. N >= 64
/// is extrapolated with the N = 16 to 32 slopes and is likely high (an N = 64 run reached
/// 303 MB building epoch 0 but did not commit epoch 1 within 25 minutes on the loaded host, so
/// it is not a calibration point).
pub const RUN_MEMORY_BASE_POINTS: [(f64, f64); 3] = [
    (384.0, 16_424_448.0),
    (1_536.0, 23_973_376.0),
    (6_144.0, 152_920_064.0),
];
/// Per-epoch growth of the measured coupled-run peak (see [`RUN_MEMORY_BASE_POINTS`]).
pub const RUN_MEMORY_PER_EPOCH_POINTS: [(f64, f64); 3] = [
    (384.0, 657_920.0),
    (1_536.0, 6_515_200.0),
    (6_144.0, 2_424_832.0),
];
/// Seconds per coupled `v3 run` epoch by cell count, measured on local release builds
/// (N = 8, 16, 32, 64; the same table the New Run dialog has shown since it shipped).
pub const EPOCH_SECONDS_POINTS: [(f64, f64); 4] = [
    (384.0, 0.5),
    (1_536.0, 2.4),
    (6_144.0, 10.5),
    (24_576.0, 55.0),
];
/// Where the calibration came from, echoed in every estimate.
pub const CALIBRATION_NOTE: &str = "memory: base + per-epoch growth of the measured peak RSS \
     of coupled earthlike v3 runs on XiaServer (N=8, 16, 32 at 5 and 13 epochs), log-log in cell \
     count, extrapolated with the end slopes beyond N=32; bench_rss_bytes is the v3 bench peak \
     from docs/BENCHMARKS.md Baseline 2 (kernel only, not a coupled run). time: measured release \
     seconds per coupled epoch at N=8..64 (default threads), log-log, the epoch-0 build counted \
     as one epoch. Thread count is not modeled. A running job reports its measured peak RSS in \
     progress.json.";

/// Log-log piecewise-linear interpolation through `points` (ascending x), extrapolated with
/// the first or last segment's slope.
pub fn loglog(points: &[(f64, f64)], x: f64) -> f64 {
    let lx = x.ln();
    let seg = points
        .windows(2)
        .position(|w| x <= w[1].0)
        .unwrap_or(points.len() - 2);
    let (x0, y0) = points[seg];
    let (x1, y1) = points[seg + 1];
    let t = (lx - x0.ln()) / (x1.ln() - x0.ln());
    (y0.ln() + t * (y1.ln() - y0.ln())).exp()
}

/// Deep-time epochs of `duration / dt`, or an error when the ratio is not a positive integer
/// (the tolerance of `RunRecipe::validate`).
pub fn deep_epochs(duration_myr: f64, dt_myr: f64) -> DeepTimeResult<u64> {
    if !(duration_myr.is_finite() && duration_myr > 0.0) {
        return Err(DeepTimeError::invalid_config(
            "duration_myr must be finite and > 0",
        ));
    }
    if !(dt_myr.is_finite() && dt_myr > 0.0) {
        return Err(DeepTimeError::invalid_config(
            "dt_myr must be finite and > 0",
        ));
    }
    let ratio = duration_myr / dt_myr;
    if !ratio.is_finite()
        || ratio.round() < 1.0
        || (ratio - ratio.round()).abs() > 1e-9
        || ratio.round() >= u64::MAX as f64
    {
        return Err(DeepTimeError::invalid_config(format!(
            "duration_myr / dt_myr = {duration_myr} / {dt_myr} must be a positive integer \
             number of epochs"
        )));
    }
    Ok(ratio.round() as u64)
}

/// Pure estimate for one run configuration.
pub fn estimate(
    preset: PresetKind,
    face_res: u32,
    duration_myr: f64,
    dt_myr: f64,
    finisher_steps: u32,
    threads: u32,
    radius_override_m: Option<f64>,
) -> DeepTimeResult<EstimateResponse> {
    let deep = deep_epochs(duration_myr, dt_myr)?;
    // The recipe validator owns the set of kernel resolutions.
    let mut probe = RunRecipe::new(preset, DEFAULTS_SEED, face_res, duration_myr);
    probe.dt_myr = dt_myr;
    probe.validate()?;
    let radius_m = match radius_override_m {
        Some(r) if r.is_finite() && r > 0.0 => r,
        Some(r) => {
            return Err(DeepTimeError::invalid_config(format!(
                "radius_m = {r} must be finite and > 0"
            )));
        }
        None => reference_tuple(preset)?.0.radius_m,
    };
    let cells = 6 * u64::from(face_res) * u64::from(face_res);
    let n = cells as f64;
    let expected = deep.saturating_add(u64::from(finisher_steps));
    let sec_per_epoch = loglog(&EPOCH_SECONDS_POINTS, n);
    Ok(EstimateResponse {
        preset: preset.name().to_string(),
        face_res,
        cells,
        radius_m,
        cell_spacing_km: (4.0 * PI * radius_m * radius_m / n).sqrt() / 1000.0,
        face_center_spacing_km: PI / 2.0 / f64::from(face_res) * radius_m / 1000.0,
        deep_time_epochs: deep,
        expected_epochs: expected,
        peak_rss_bytes: (loglog(&RUN_MEMORY_BASE_POINTS, n)
            + loglog(&RUN_MEMORY_PER_EPOCH_POINTS, n) * expected as f64)
            .round() as u64,
        bench_rss_bytes: loglog(&BENCH_MEMORY_POINTS, n).round() as u64,
        sec_per_epoch,
        total_seconds: sec_per_epoch * (expected as f64 + 1.0),
        threads,
        calibration: CALIBRATION_NOTE.to_string(),
    })
}

// ---------------------------------------------------------------------------------------------
// DT2 share codes
// ---------------------------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded base64url.
pub fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for k in 0..chars {
            out.push(B64[((n >> (18 - 6 * k)) & 63) as usize] as char);
        }
    }
    out
}

/// Strict unpadded base64url decode (any other byte, padding or a dangling sextet is an error).
pub fn b64url_decode(s: &str) -> DeepTimeResult<Vec<u8>> {
    let bad = || DeepTimeError::invalid_config("share code body is not unpadded base64url");
    if s.len() % 4 == 1 {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (k, &c) in chunk.iter().enumerate() {
            let v = B64.iter().position(|&x| x == c).ok_or_else(bad)? as u32;
            n |= v << (18 - 6 * k);
        }
        let bytes = chunk.len() - 1;
        for k in 0..bytes {
            out.push(((n >> (16 - 8 * k)) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn checksum(payload: &[u8]) -> [u8; 4] {
    let h = ContentHash::of_bytes(payload).0;
    [h[0], h[1], h[2], h[3]]
}

/// Validates a share spec as a launchable run (preset, epochs, overrides, full build) and
/// returns it with every override equal to the preset default dropped, plus the dropped keys.
pub fn normalize_share_spec(spec: &ShareCodeSpec) -> DeepTimeResult<(ShareCodeSpec, Vec<String>)> {
    let preset = PresetKind::from_name(&spec.preset)?;
    deep_epochs(spec.duration_myr, spec.dt_myr)?;
    let defaults = preset_defaults(preset)?;
    let mut kept = Map::new();
    let mut dropped = Vec::new();
    if let Some(o) = &spec.spec_overrides {
        validate_overrides(o)?;
        for (k, v) in entries(o)? {
            if defaults.values.get(&k) == Some(&v) {
                dropped.push(k);
            } else {
                kept.insert(k, v);
            }
        }
    }
    let overrides = from_entries(kept.clone())?;
    let mut recipe = RunRecipe::new(preset, spec.seed, spec.face_res, spec.duration_myr);
    recipe.dt_myr = spec.dt_myr;
    recipe.finisher_steps = spec.finisher_steps;
    if spec.finisher_steps == 0 {
        recipe.eras.retain(|e| *e != SimEra::RecentFinisher);
    }
    build_run(recipe, &overrides)?;
    Ok((
        ShareCodeSpec {
            spec_overrides: (!kept.is_empty()).then_some(overrides),
            ..spec.clone()
        },
        dropped,
    ))
}

/// Canonical payload bytes of a normalized share spec: compact JSON with sorted keys.
fn share_payload(spec: &ShareCodeSpec) -> DeepTimeResult<Vec<u8>> {
    let mut m = Map::new();
    m.insert("v".into(), json!(SHARE_CODE_VERSION));
    m.insert("p".into(), json!(spec.preset));
    m.insert("s".into(), json!(spec.seed));
    m.insert("n".into(), json!(spec.face_res));
    m.insert("m".into(), json!(spec.duration_myr));
    m.insert("d".into(), json!(spec.dt_myr));
    m.insert("f".into(), json!(spec.finisher_steps));
    if let Some(o) = &spec.spec_overrides {
        let map: Map<String, Value> = entries(o)?.into_iter().collect();
        if !map.is_empty() {
            m.insert("o".into(), Value::Object(map));
        }
    }
    Ok(serde_json::to_vec(&Value::Object(m))?)
}

/// `DT2.<base64url(payload || sha256(payload)[0..4])>` of the normalized spec.
pub fn encode_share_code(
    spec: &ShareCodeSpec,
) -> DeepTimeResult<(String, ShareCodeSpec, Vec<String>)> {
    let (norm, dropped) = normalize_share_spec(spec)?;
    let mut bytes = share_payload(&norm)?;
    let sum = checksum(&bytes);
    bytes.extend_from_slice(&sum);
    Ok((
        format!("{SHARE_CODE_PREFIX}{}", b64url_encode(&bytes)),
        norm,
        dropped,
    ))
}

/// Decodes and fully validates a share code; it must be exactly the canonical encoding of what
/// it decodes to.
pub fn decode_share_code(code: &str) -> DeepTimeResult<ShareCodeSpec> {
    let code = code.trim();
    let body = code.strip_prefix(SHARE_CODE_PREFIX).ok_or_else(|| {
        DeepTimeError::invalid_config(format!("share code must start with '{SHARE_CODE_PREFIX}'"))
    })?;
    let bytes = b64url_decode(body)?;
    if bytes.len() < 5 {
        return Err(DeepTimeError::invalid_config("share code is too short"));
    }
    let (payload, sum) = bytes.split_at(bytes.len() - 4);
    if checksum(payload) != sum {
        return Err(DeepTimeError::invalid_config(
            "share code checksum mismatch (mistyped or truncated)",
        ));
    }
    let v: Value = serde_json::from_slice(payload)
        .map_err(|e| DeepTimeError::invalid_config(format!("share code payload: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| DeepTimeError::invalid_config("share code payload is not an object"))?;
    const KEYS: [&str; 8] = ["v", "p", "s", "n", "m", "d", "f", "o"];
    if let Some(k) = obj.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(DeepTimeError::invalid_config(format!(
            "share code payload has unknown key '{k}'"
        )));
    }
    let need = |k: &str| {
        obj.get(k)
            .ok_or_else(|| DeepTimeError::invalid_config(format!("share code payload lacks '{k}'")))
    };
    let version = need("v")?.as_u64();
    if version != Some(SHARE_CODE_VERSION) {
        return Err(DeepTimeError::unsupported_version(format!(
            "share code version {} (this Studio reads {SHARE_CODE_VERSION})",
            need("v")?
        )));
    }
    let num = |k: &str| -> DeepTimeResult<f64> {
        need(k)?.as_f64().ok_or_else(|| {
            DeepTimeError::invalid_config(format!("share code '{k}' is not a number"))
        })
    };
    let int = |k: &str| -> DeepTimeResult<u64> {
        need(k)?.as_u64().ok_or_else(|| {
            DeepTimeError::invalid_config(format!("share code '{k}' is not an unsigned integer"))
        })
    };
    let narrow = |k: &str| -> DeepTimeResult<u32> {
        u32::try_from(int(k)?)
            .map_err(|_| DeepTimeError::invalid_config(format!("share code '{k}' exceeds u32")))
    };
    let overrides = match obj.get("o") {
        None => None,
        Some(Value::Object(m)) => Some(from_entries(m.clone())?),
        Some(_) => {
            return Err(DeepTimeError::invalid_config(
                "share code 'o' is not an object",
            ));
        }
    };
    let spec = ShareCodeSpec {
        preset: need("p")?
            .as_str()
            .ok_or_else(|| DeepTimeError::invalid_config("share code 'p' is not a string"))?
            .to_string(),
        seed: int("s")?,
        face_res: narrow("n")?,
        duration_myr: num("m")?,
        dt_myr: num("d")?,
        finisher_steps: narrow("f")?,
        spec_overrides: overrides,
    };
    let (again, _, _) = encode_share_code(&spec)?;
    if again != code {
        return Err(DeepTimeError::invalid_config(
            "share code is not in canonical form (it was not produced by encode)",
        ));
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips_every_length_and_rejects_garbage() {
        for len in 0..40usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let s = b64url_encode(&data);
            assert!(!s.contains('=') && !s.contains('+') && !s.contains('/'));
            assert_eq!(b64url_decode(&s).unwrap(), data, "len {len}");
        }
        assert!(b64url_decode("A").is_err());
        assert!(b64url_decode("AB=C").is_err());
        assert!(b64url_decode("AB+C").is_err());
    }

    fn overrides(v: Value) -> SpecOverrides {
        serde_json::from_value(v).unwrap()
    }

    fn built(preset: PresetKind, v: Value) -> (PresetTuple, Vec<AppliedOverride>) {
        let run = build_run(RunRecipe::new(preset, 1, 8, 10.0), &overrides(v)).unwrap();
        (
            run.tuple.expect("physical overrides build a tuple"),
            run.applied,
        )
    }

    fn targets(applied: &[AppliedOverride], key: &str) -> Vec<String> {
        applied
            .iter()
            .find(|a| a.key == key)
            .map(|a| a.targets.clone())
            .unwrap_or_default()
    }

    #[test]
    fn every_override_key_has_a_definition_and_a_preset_default() {
        use super::super::api::ApiType;
        let keys: Vec<&str> = PARAMS.iter().map(|p| p.key).collect();
        let fields: Vec<&str> = SpecOverrides::FIELDS.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, fields);
        for preset in PresetKind::ALL {
            let d = preset_defaults(preset).unwrap();
            for k in &keys {
                assert_eq!(d.values.contains_key(*k), *k != "co2_ppm", "{preset:?} {k}");
            }
            // Every default lies in its own domain.
            let all: Map<String, Value> = d
                .values
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            validate_overrides(&from_entries(all).unwrap()).unwrap();
        }
    }

    #[test]
    fn spec_overrides_follow_only_slots_the_preset_tied_to_the_spec() {
        // Earth: the silicate column, shell, sheet, hydrology and oxygen follow.
        let (t, applied) = built(
            PresetKind::Earthlike,
            json!({ "mantle_density_kg_m3": 3400.0, "yield_stress_pa": 30.0e6,
                    "initial_o2_pa": 1000.0, "initial_co2_pa": 80.0, "radiogenic_heat_scale": 2.0 }),
        );
        let p = &t.4;
        assert_eq!(t.0.mantle_density_kg_m3, 3400.0);
        assert_eq!(
            (p.column.mantle_density_kg_m3, p.shell.mantle_density_kg_m3),
            (3400.0, 3400.0)
        );
        assert_eq!(p.hydrology.densities.mantle_kg_m3, 3400.0);
        assert_eq!(p.sheet.yield_stress_pa, 30.0e6);
        assert_eq!(p.minerals.oxygen_pa, 1000.0);
        assert!((p.climate.co2_ppm - 80.0 / 101_325.0 * 1.0e6).abs() < 1e-9);
        assert!((p.column.felsic_heat_production_w_m3 - 1.6e-6).abs() < 1e-18);
        assert!(
            targets(&applied, "mantle_density_kg_m3")
                .iter()
                .any(|t| t.starts_with("shell"))
        );

        // Mars: a new ocean reaches the water budget and turns the shell's water load on.
        let (t, applied) = built(
            PresetKind::Marslike,
            json!({ "ocean_water_mass_kg": 5.0e20 }),
        );
        assert_eq!(t.4.hydrology.surface_water_kg, 5.0e20);
        assert!(t.1.iter().all(|b| b.volatile_water_mass_kg == 5.0e20));
        assert_eq!(t.4.shell.water_density_kg_m3, 1_000.0);
        assert!(
            targets(&applied, "ocean_water_mass_kg")
                .iter()
                .any(|t| t.starts_with("shell"))
        );

        // Venus: the hand-folded CO2 mixing ratio follows its formula.
        let (t, _) = built(PresetKind::Venuslike, json!({ "initial_co2_pa": 4.6e6 }));
        assert!(
            (t.4.climate.co2_ppm - 0.5e6).abs() < 1e-3,
            "{}",
            t.4.climate.co2_ppm
        );

        // Europa: the hand-set ice column keeps its mafic density; the subsurface ocean stays out
        // of the surface water budget; gravity follows everywhere it was copied.
        let base = RunRecipe::new(PresetKind::EuropaIce, 1, 8, 10.0)
            .build()
            .unwrap();
        let (t, applied) = built(
            PresetKind::EuropaIce,
            json!({ "mafic_density_kg_m3": 950.0, "ocean_water_mass_kg": 4.0e21, "gravity_m_s2": 1.5 }),
        );
        assert_eq!(
            t.4.column.mafic_density_kg_m3,
            base.4.column.mafic_density_kg_m3
        );
        assert!(targets(&applied, "mafic_density_kg_m3") == ["spec.mafic_density_kg_m3"]);
        assert_eq!(t.4.hydrology.surface_water_kg, 0.0);
        assert!(t.1.iter().all(|b| b.volatile_water_mass_kg == 4.0e21));
        assert_eq!(
            t.4.shell.water_density_kg_m3, 0.0,
            "the dry ice shell stays dry"
        );
        assert_eq!(
            (t.4.shell.gravity_m_s2, t.4.column.gravity_m_s2),
            (1.5, 1.5)
        );
        assert_eq!(t.4.finisher.glacier.gravity_m_s2, 1.5);

        // Recipe-only overrides keep the recipe path (resumable).
        let run = build_run(
            RunRecipe::new(PresetKind::Earthlike, 1, 8, 10.0),
            &overrides(
                json!({ "solar_constant_scale": 0.9, "live_dynamics": false, "co2_ppm": 350.0 }),
            ),
        )
        .unwrap();
        assert!(run.tuple.is_none());
        assert_eq!(run.recipe.solar_constant_scale, 0.9);
        assert_eq!(run.recipe.co2_override_ppm, Some(350.0));
        assert!(!run.recipe.eras.contains(&SimEra::LiveDynamics));
    }

    #[test]
    fn share_codes_round_trip_and_reject_noncanonical_input() {
        let spec = ShareCodeSpec {
            preset: "aether_fantasy".into(),
            seed: u64::MAX,
            face_res: 32,
            duration_myr: 250.0,
            dt_myr: 2.5,
            finisher_steps: 0,
            spec_overrides: Some(overrides(
                json!({ "obliquity_rad": 0.7, "eccentricity": 0.0167 }),
            )),
        };
        let (code, norm, dropped) = encode_share_code(&spec).unwrap();
        assert_eq!(
            dropped,
            ["eccentricity"],
            "Earth's eccentricity is the Aether default"
        );
        assert_eq!(decode_share_code(&code).unwrap(), norm);
        assert_eq!(decode_share_code(&format!("  {code}\n")).unwrap(), norm);
        // A hand-made payload with a default left in is valid JSON with a valid checksum, but it
        // is not what encode produces, so it is refused.
        let payload = br#"{"d":2.5,"f":0,"m":250.0,"n":32,"o":{"eccentricity":0.0167},"p":"aether_fantasy","s":1,"v":2}"#;
        let mut bytes = payload.to_vec();
        bytes.extend_from_slice(&checksum(payload));
        let hand = format!("{SHARE_CODE_PREFIX}{}", b64url_encode(&bytes));
        let e = decode_share_code(&hand).unwrap_err().to_string();
        assert!(e.contains("canonical"), "{e}");
    }

    #[test]
    fn loglog_interpolates_through_points_and_extrapolates_with_end_slopes() {
        for (x, y) in BENCH_MEMORY_POINTS {
            assert!((loglog(&BENCH_MEMORY_POINTS, x) - y).abs() / y < 1e-12);
        }
        let n16 = loglog(&BENCH_MEMORY_POINTS, 1_536.0);
        assert!(n16 > 3.0e6 && n16 < 17.6e6, "{n16}");
        let n512 = loglog(&BENCH_MEMORY_POINTS, 1_572_864.0);
        assert!(n512 > 716.5e6, "{n512}");
        // The coupled-run model reproduces its measurements.
        for (n, cells, five, thirteen) in [
            (8, 384.0, 19_714_048.0, 24_977_408.0),
            (16, 1_536.0, 56_549_376.0, 108_670_976.0),
            (32, 6_144.0, 165_044_224.0, 184_442_880.0),
        ] {
            let at = |e: f64| {
                loglog(&RUN_MEMORY_BASE_POINTS, cells)
                    + loglog(&RUN_MEMORY_PER_EPOCH_POINTS, cells) * e
            };
            assert!((at(5.0) - five).abs() / five < 1e-9, "N={n}");
            assert!((at(13.0) - thirteen).abs() / thirteen < 1e-9, "N={n}");
        }
        assert!((loglog(&EPOCH_SECONDS_POINTS, 384.0) - 0.5).abs() < 1e-12);
    }
}
