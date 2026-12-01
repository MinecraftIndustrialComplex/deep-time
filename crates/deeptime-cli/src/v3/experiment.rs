// SPDX-License-Identifier: MPL-2.0
//! `v3 experiment`: deterministic multi-run experiment manifest schema and runner.
//!
//! Reads a strictly validated JSON manifest declaring named runs, seeds, parameters, and A/B diff
//! pairs. Runs execute deterministically in declaration order, store-producing runs write valid v3
//! containers under `<out_dir>/runs/<run_id>` (directly browsable by `deeptime-cli v3 serve`), and
//! A/B diffs evaluate through Studio's exact `DiffSemantics` engine. `ExperimentRunKind::CoupledPreset`
//! runs the coupled V3 planetary engine (`deeptime_core::v3::CoupledEngine`) to completion into a
//! run store with milestone `ReadModel`s at every produced epoch, so multi-preset and multi-seed
//! coupled experiments diff end to end. Every coupled recipe is validated before any run starts.

use super::args::Args;
use super::bench;
use super::coupled;
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{CoupledEngine, PresetKind, RunRecipe, RunStore};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_kernel::mesh::KERNEL_FACE_RES;
use deeptime_model::{ContentHash, NoopObserver, PlanetId, ReadModel, SimEra};
use deeptime_studio::v3::api::{self, DiffResponse};
use deeptime_studio::v3::{StudioStoreConfig, StudioStoreService, validate_run_id};
use deeptime_synth::v3::{fantasy_channel_specimen, non_silicate_ice_specimen, two_age_specimen};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const SCHEMA_VERSION: u32 = 1;
const REPORT_SCHEMA: &str = "deeptime-experiment-report-v1";
const DIFF_CACHE_BYTES: u64 = 512 * 1024 * 1024;

fn default_two_age_stop_after() -> u64 {
    2
}

fn default_bench_face_res() -> u32 {
    16
}

fn default_coupled_face_res() -> u32 {
    32
}

/// Top-level JSON experiment manifest (`schema_version = 1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentManifest {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub runs: Vec<ExperimentRunSpec>,
    #[serde(default)]
    pub diffs: Vec<ExperimentDiffSpec>,
}

/// One named run declared inside an [`ExperimentManifest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentRunSpec {
    pub id: String,
    pub seed: u64,
    pub kind: ExperimentRunKind,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
}

/// Runner variant for an experiment entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExperimentRunKind {
    /// Walking-skeleton two-age fixture container (epochs `1..=stop_after`).
    FixtureTwoAge {
        #[serde(default = "default_two_age_stop_after")]
        stop_after: u64,
    },
    /// Walking-skeleton fantasy extension-channel fixture container (epoch 1).
    FixtureFantasy,
    /// Walking-skeleton non-silicate ice-world fixture container (epoch 1).
    FixtureNonSilicateIce,
    /// Vertical-slice stage wall-time, allocation, and RSS benchmark ledger (M0b Gate #7).
    Benchmark {
        #[serde(default = "default_bench_face_res")]
        face_res: u32,
    },
    /// Coupled V3 planetary engine run (`deeptime_core::v3::CoupledEngine`). `duration_myr`
    /// defaults to 50 and `dt_myr` to 5. The finisher defaults to `RunRecipe::new` (3 steps of
    /// 20 kyr); `finisher_duration_myr` must be a whole number of `finisher_dt_kyr` steps, and
    /// an explicit `0` drops the `RecentFinisher` era.
    CoupledPreset {
        preset: String,
        #[serde(default = "default_coupled_face_res")]
        face_res: u32,
        #[serde(default)]
        duration_myr: Option<f64>,
        #[serde(default)]
        dt_myr: Option<f64>,
        #[serde(default)]
        finisher_duration_myr: Option<f64>,
        #[serde(default)]
        finisher_dt_kyr: Option<f64>,
    },
}

impl ExperimentRunKind {
    fn type_slug(&self) -> &'static str {
        match self {
            Self::FixtureTwoAge { .. } => "fixture_two_age",
            Self::FixtureFantasy => "fixture_fantasy",
            Self::FixtureNonSilicateIce => "fixture_non_silicate_ice",
            Self::Benchmark { .. } => "benchmark",
            Self::CoupledPreset { .. } => "coupled_preset",
        }
    }

    fn produces_store(&self) -> bool {
        !matches!(self, Self::Benchmark { .. })
    }

    fn produced_epochs(&self, seed: u64) -> CliResult<Vec<u64>> {
        Ok(match *self {
            Self::FixtureTwoAge { stop_after } => (1..=stop_after).collect(),
            Self::FixtureFantasy | Self::FixtureNonSilicateIce => vec![1],
            Self::Benchmark { .. } => Vec::new(),
            Self::CoupledPreset { .. } => coupled::milestone_epochs(&self.coupled_recipe(seed)?),
        })
    }

    /// The validated coupled recipe of a `coupled_preset` run.
    fn coupled_recipe(&self, seed: u64) -> CliResult<RunRecipe> {
        let Self::CoupledPreset {
            preset,
            face_res,
            duration_myr,
            dt_myr,
            finisher_duration_myr,
            finisher_dt_kyr,
        } = self
        else {
            return Err(CliError::new(format!(
                "{} is not a coupled_preset run",
                self.type_slug()
            )));
        };
        let mut r = RunRecipe::new(
            PresetKind::from_name(preset)?,
            seed,
            *face_res,
            duration_myr.unwrap_or(coupled::DEFAULT_DURATION_MYR),
        );
        if let Some(dt) = dt_myr {
            r.dt_myr = *dt;
        }
        if let Some(kyr) = finisher_dt_kyr {
            r.finisher_step_yr = kyr * 1_000.0;
        }
        if *finisher_duration_myr == Some(0.0) {
            r.finisher_steps = 0;
            r.eras.retain(|e| *e != SimEra::RecentFinisher);
        } else if let Some(myr) = finisher_duration_myr {
            let steps = myr * 1.0e6 / r.finisher_step_yr;
            if (steps - steps.round()).abs() > 1e-9 || steps.round() < 1.0 {
                return Err(CliError::new(format!(
                    "finisher_duration_myr {myr} is not a positive whole number of {} yr \
                     finisher steps",
                    r.finisher_step_yr
                )));
            }
            r.finisher_steps = u32::try_from(steps.round() as u64).map_err(|_| {
                CliError::new(format!("finisher_duration_myr {myr} needs too many steps"))
            })?;
        }
        r.validate()?;
        Ok(r)
    }
}

/// One A/B field comparison evaluated across two produced run snapshots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentDiffSpec {
    #[serde(default)]
    pub label: Option<String>,
    pub run_a: String,
    pub epoch_a: u64,
    pub run_b: String,
    pub epoch_b: u64,
    pub field: String,
}

impl ExperimentManifest {
    pub fn validate(&self) -> CliResult<()> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(CliError::new(format!(
                "unsupported experiment manifest schema_version {} (expected {SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        if self.name.trim().is_empty() {
            return Err(CliError::new(
                "experiment manifest 'name' must be non-empty",
            ));
        }
        if self.runs.is_empty() {
            return Err(CliError::new(
                "experiment manifest 'runs' must declare at least one run",
            ));
        }

        let mut run_index: BTreeMap<&str, &ExperimentRunSpec> = BTreeMap::new();
        for run in &self.runs {
            validate_run_id(&run.id).map_err(|e| {
                CliError::new(format!("invalid experiment run id '{}': {e}", run.id))
            })?;
            if run_index.insert(run.id.as_str(), run).is_some() {
                return Err(CliError::new(format!(
                    "duplicate experiment run id '{}'",
                    run.id
                )));
            }
            match &run.kind {
                ExperimentRunKind::FixtureTwoAge { stop_after } => {
                    if !(1..=2).contains(stop_after) {
                        return Err(CliError::new(format!(
                            "run '{}': fixture_two_age stop_after must be 1 or 2, got {stop_after}",
                            run.id
                        )));
                    }
                }
                ExperimentRunKind::FixtureFantasy | ExperimentRunKind::FixtureNonSilicateIce => {}
                ExperimentRunKind::Benchmark { face_res } => {
                    if !KERNEL_FACE_RES.contains(face_res) {
                        return Err(CliError::new(format!(
                            "run '{}': benchmark face_res {face_res} is not a kernel resolution \
                             (expected one of {KERNEL_FACE_RES:?})",
                            run.id
                        )));
                    }
                }
                ExperimentRunKind::CoupledPreset {
                    duration_myr,
                    dt_myr,
                    finisher_duration_myr,
                    finisher_dt_kyr,
                    ..
                } => {
                    for (fname, opt) in [
                        ("duration_myr", *duration_myr),
                        ("dt_myr", *dt_myr),
                        ("finisher_dt_kyr", *finisher_dt_kyr),
                    ] {
                        if let Some(v) = opt
                            && (!v.is_finite() || v <= 0.0)
                        {
                            return Err(CliError::new(format!(
                                "run '{}': coupled_preset {fname} must be finite and > 0",
                                run.id
                            )));
                        }
                    }
                    if let Some(v) = finisher_duration_myr
                        && (!v.is_finite() || *v < 0.0)
                    {
                        return Err(CliError::new(format!(
                            "run '{}': coupled_preset finisher_duration_myr must be finite and \
                             >= 0",
                            run.id
                        )));
                    }
                    run.kind.coupled_recipe(run.seed).map_err(|e| {
                        CliError::new(format!("run '{}': coupled_preset: {e}", run.id))
                    })?;
                }
            }
        }

        let mut seen_labels: BTreeSet<&str> = BTreeSet::new();
        for (idx, diff) in self.diffs.iter().enumerate() {
            if let Some(label) = &diff.label
                && !seen_labels.insert(label.as_str())
            {
                return Err(CliError::new(format!(
                    "duplicate diff label '{label}' in experiment manifest"
                )));
            }
            if diff.field.trim().is_empty() {
                return Err(CliError::new(format!(
                    "diff[{idx}]: 'field' must be non-empty"
                )));
            }
            for (side, run_id, epoch) in [
                ("run_a", diff.run_a.as_str(), diff.epoch_a),
                ("run_b", diff.run_b.as_str(), diff.epoch_b),
            ] {
                let Some(spec) = run_index.get(run_id) else {
                    return Err(CliError::new(format!(
                        "diff[{idx}]: {side} '{run_id}' is not declared in manifest 'runs'"
                    )));
                };
                if !spec.kind.produces_store() {
                    return Err(CliError::new(format!(
                        "diff[{idx}]: {side} '{run_id}' ({}) does not produce a container store",
                        spec.kind.type_slug()
                    )));
                }
                let epochs = spec.kind.produced_epochs(spec.seed)?;
                if !epochs.contains(&epoch) {
                    return Err(CliError::new(format!(
                        "diff[{idx}]: {side} '{run_id}' does not produce epoch {epoch} \
                         (produced epochs: {epochs:?})"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Manages either a persisted `<out_dir>/runs` directory or an ephemeral scratch workspace.
struct WorkspaceDir {
    out_dir: Option<PathBuf>,
    runs_root: PathBuf,
    ephemeral: bool,
}

impl WorkspaceDir {
    fn open(out_dir: Option<PathBuf>, needs_stores: bool) -> CliResult<Self> {
        match out_dir {
            Some(dir) => {
                fs::create_dir_all(&dir)?;
                let runs_root = dir.join("runs");
                if needs_stores {
                    fs::create_dir_all(&runs_root)?;
                }
                Ok(Self {
                    out_dir: Some(dir),
                    runs_root,
                    ephemeral: false,
                })
            }
            None => {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                let base = std::env::temp_dir();
                let dir = base.join(format!(
                    "dt-cli-exp-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                let runs_root = dir.join("runs");
                if needs_stores {
                    fs::create_dir_all(&runs_root)?;
                }
                Ok(Self {
                    out_dir: None,
                    runs_root,
                    ephemeral: true,
                })
            }
        }
    }
}

impl Drop for WorkspaceDir {
    fn drop(&mut self) {
        if self.ephemeral
            && let Some(parent) = self.runs_root.parent()
        {
            let _ = fs::remove_dir_all(parent);
        }
    }
}

pub fn run(raw: &[String]) -> CliResult<Value> {
    let started = Instant::now();
    let a = Args::parse(raw, &["--manifest", "--out-dir"], &[])?;
    let manifest_path = PathBuf::from(a.require("--manifest")?);
    let out_dir = a.get("--out-dir").map(PathBuf::from);

    let manifest_bytes = fs::read(&manifest_path).map_err(|e| {
        CliError::new(format!(
            "cannot read experiment manifest {}: {e}",
            manifest_path.display()
        ))
    })?;
    let manifest: ExperimentManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        CliError::new(format!(
            "invalid experiment manifest {}: {e}",
            manifest_path.display()
        ))
    })?;
    manifest.validate()?;
    let manifest_sha256 = ContentHash::of_bytes(&manifest_bytes).to_hex();

    let needs_stores = manifest.runs.iter().any(|r| r.kind.produces_store());
    let ws = WorkspaceDir::open(out_dir, needs_stores)?;

    // Refuse upfront if any target container already exists (never overwrite prior experiment data).
    if needs_stores {
        for run in &manifest.runs {
            if run.kind.produces_store() {
                let target = ws.runs_root.join(&run.id);
                if target.join("manifest.json").try_exists()? {
                    return Err(CliError::new(format!(
                        "run store {} already contains a container; use a fresh --out-dir",
                        target.display()
                    )));
                }
            }
        }
    }

    let mut run_records = Vec::with_capacity(manifest.runs.len());
    for spec in &manifest.runs {
        run_records.push(execute_run(spec, &ws)?);
    }

    let mut diff_records = Vec::with_capacity(manifest.diffs.len());
    if !manifest.diffs.is_empty() {
        let svc = StudioStoreService::new(StudioStoreConfig::new(&ws.runs_root, DIFF_CACHE_BYTES))?;
        for diff in &manifest.diffs {
            diff_records.push(execute_diff(&svc, diff)?);
        }
    }

    let total_wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    let summary_path = ws.out_dir.as_ref().map(|d| d.join("summary.json"));
    let report = json!({
        "command": "experiment",
        "schema": REPORT_SCHEMA,
        "schema_version": manifest.schema_version,
        "name": manifest.name,
        "description": manifest.description,
        "manifest_path": manifest_path.display().to_string(),
        "manifest_sha256": manifest_sha256,
        "persisted": ws.out_dir.is_some(),
        "out_dir": ws.out_dir.as_ref().map(|d| d.display().to_string()),
        "runs_root": if ws.out_dir.is_some() && needs_stores {
            Some(ws.runs_root.display().to_string())
        } else {
            None
        },
        "summary_path": summary_path.as_ref().map(|p| p.display().to_string()),
        "run_count": run_records.len(),
        "diff_count": diff_records.len(),
        "total_wall_ms": total_wall_ms,
        "runs": run_records,
        "diffs": diff_records,
    });

    if let Some(path) = &summary_path {
        write_json_atomic(path, &report)?;
    }
    Ok(report)
}

fn execute_run(spec: &ExperimentRunSpec, ws: &WorkspaceDir) -> CliResult<Value> {
    let t0 = Instant::now();
    match &spec.kind {
        ExperimentRunKind::FixtureTwoAge { stop_after } => {
            let store_dir = ws.runs_root.join(&spec.id);
            let store = ContainerStore::create(&store_dir)?;
            let mut committed = Vec::new();
            let mut latest_model = None;
            for epoch in 1..=*stop_after {
                let model = two_age_specimen(epoch)?;
                let id = store.save_read_model(ContainerProfile::Run, &model)?;
                write_fixture_checkpoint(&store, epoch, id)?;
                committed.push(epoch);
                latest_model = Some((id, model));
            }
            let (planet_id, head) = latest_model
                .ok_or_else(|| CliError::new("fixture_two_age committed zero epochs"))?;
            Ok(store_run_record(
                spec,
                &store_dir,
                ws.out_dir.is_some(),
                planet_id,
                &head,
                &committed,
                t0.elapsed().as_secs_f64() * 1000.0,
            ))
        }
        ExperimentRunKind::FixtureFantasy => {
            let store_dir = ws.runs_root.join(&spec.id);
            let store = ContainerStore::create(&store_dir)?;
            let model = fantasy_channel_specimen()?;
            let planet_id = store.save_read_model(ContainerProfile::Run, &model)?;
            Ok(store_run_record(
                spec,
                &store_dir,
                ws.out_dir.is_some(),
                planet_id,
                &model,
                &[model.epoch],
                t0.elapsed().as_secs_f64() * 1000.0,
            ))
        }
        ExperimentRunKind::FixtureNonSilicateIce => {
            let store_dir = ws.runs_root.join(&spec.id);
            let store = ContainerStore::create(&store_dir)?;
            let model = non_silicate_ice_specimen()?;
            let planet_id = store.save_read_model(ContainerProfile::Run, &model)?;
            Ok(store_run_record(
                spec,
                &store_dir,
                ws.out_dir.is_some(),
                planet_id,
                &model,
                &[model.epoch],
                t0.elapsed().as_secs_f64() * 1000.0,
            ))
        }
        ExperimentRunKind::Benchmark { face_res } => {
            let bench_report = bench::measure_json(*face_res)?;
            let stage_count = bench_report
                .get("stages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Ok(json!({
                "id": spec.id,
                "seed": spec.seed,
                "type": spec.kind.type_slug(),
                "parameters": spec.parameters,
                "face_res": face_res,
                "stage_count": stage_count,
                "wall_ms": t0.elapsed().as_secs_f64() * 1000.0,
                "benchmark": bench_report,
            }))
        }
        ExperimentRunKind::CoupledPreset { .. } => {
            let tag = |mut e: CliError| {
                e.message = format!("run '{}': {}", spec.id, e.message);
                e
            };
            let recipe = spec.kind.coupled_recipe(spec.seed).map_err(tag)?;
            let store_dir = ws.runs_root.join(&spec.id);
            let store = RunStore::create(&store_dir)?;
            let mut engine = CoupledEngine::new(
                recipe.clone(),
                coupled::executor(None)?,
                Arc::new(NoopObserver),
                Some(store),
            )
            .map_err(|e| tag(coupled::engine_error(e)))?;
            let driven =
                coupled::drive(&mut engine, None).map_err(|e| tag(coupled::engine_error(e)))?;
            let (Some(report), Some(model)) = (&driven.report, &driven.final_model) else {
                return Err(tag(CliError::new("coupled run did not complete")));
            };
            let summary = coupled::completed_json(report, model)?;
            let mut record = store_run_record(
                spec,
                &store_dir,
                ws.out_dir.is_some(),
                report.final_planet_id,
                model,
                &driven.committed,
                t0.elapsed().as_secs_f64() * 1000.0,
            );
            record["preset"] = json!(recipe.preset.name());
            record["recipe"] = to_json!(&recipe);
            for key in [
                "milestones",
                "scorecard",
                "conservation",
                "lid_regime",
                "co2_ppm",
                "mean_surface_temp_k",
                "sea_level_m",
                "rms_plate_speed_cm_yr",
                "wonder_kinds",
                "live",
            ] {
                record[key] = summary[key].clone();
            }
            Ok(record)
        }
    }
}

fn store_run_record(
    spec: &ExperimentRunSpec,
    store_dir: &Path,
    persisted: bool,
    planet_id: PlanetId,
    head: &ReadModel,
    committed_epochs: &[u64],
    wall_ms: f64,
) -> Value {
    json!({
        "id": spec.id,
        "seed": spec.seed,
        "type": spec.kind.type_slug(),
        "parameters": spec.parameters,
        "run_identity": head.run_id.0.to_hex(),
        "planet_id": planet_id.0.to_hex(),
        "epoch": head.epoch,
        "epochs": committed_epochs,
        "face_res": head.face_res,
        "field_count": head.fields.len(),
        "anchored_count": head.anchored_headers.len(),
        "catalog_digest": head.catalog_digest().0.to_hex(),
        "store_path": if persisted {
            Some(store_dir.display().to_string())
        } else {
            None
        },
        "wall_ms": wall_ms,
    })
}

fn write_fixture_checkpoint(store: &ContainerStore, epoch: u64, id: PlanetId) -> CliResult<String> {
    let bytes = serde_json::to_vec(&json!({
        "kind": "fixture-checkpoint",
        "fixture": "two-age",
        "epoch": epoch,
        "planet_id": id.0.to_hex(),
    }))?;
    Ok(store.save_checkpoint(epoch, &bytes)?.to_hex())
}

fn execute_diff(svc: &StudioStoreService, diff: &ExperimentDiffSpec) -> CliResult<Value> {
    let target = format!(
        "/api/v3/diff?run_a={}&epoch_a={}&run_b={}&epoch_b={}&field={}",
        percent_encode(&diff.run_a),
        diff.epoch_a,
        percent_encode(&diff.run_b),
        diff.epoch_b,
        percent_encode(&diff.field),
    );
    let resp = api::handle(svc, "GET", &target);
    if resp.status != 200 {
        let detail = String::from_utf8_lossy(&resp.body);
        return Err(CliError::new(format!(
            "diff '{}' ({}@{} vs {}@{}) failed with HTTP {}: {detail}",
            diff.field, diff.run_a, diff.epoch_a, diff.run_b, diff.epoch_b, resp.status
        )));
    }
    let parsed: DiffResponse = serde_json::from_slice(&resp.body)?;
    let continuous = parsed.continuous.as_ref().map(|c| {
        json!({
            "min": c.min,
            "max": c.max,
            "mean": c.mean,
            "mean_abs": c.mean_abs,
            "changed_cells": c.changed_cells,
            "non_finite_cells": c.non_finite_cells,
        })
    });
    let categorical = parsed.categorical.as_ref().map(|c| {
        json!({
            "mismatch_count": c.mismatch_count,
        })
    });
    Ok(json!({
        "label": diff.label,
        "field": parsed.field,
        "semantics": parsed.semantics,
        "a": parsed.a,
        "b": parsed.b,
        "delta_time_s": parsed.delta_time_s,
        "face_res": parsed.face_res,
        "cell_count": parsed.cell_count,
        "continuous": continuous,
        "categorical": categorical,
    }))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn write_json_atomic(path: &Path, value: &Value) -> CliResult<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_validation_rejects_unknown_fields_and_bad_refs() {
        let bad_field = r#"{
            "schema_version": 1,
            "name": "bad",
            "runs": [{ "id": "a", "seed": 1, "kind": { "type": "fixture_fantasy" } }],
            "extra": true
        }"#;
        assert!(serde_json::from_str::<ExperimentManifest>(bad_field).is_err());

        let bad_diff = r#"{
            "schema_version": 1,
            "name": "bad-diff",
            "runs": [{ "id": "a", "seed": 1, "kind": { "type": "benchmark", "face_res": 16 } }],
            "diffs": [{ "run_a": "a", "epoch_a": 1, "run_b": "a", "epoch_b": 1, "field": "surface.elevation_m" }]
        }"#;
        let m: ExperimentManifest = serde_json::from_str(bad_diff).unwrap();
        let err = m.validate().unwrap_err().to_string();
        assert!(err.contains("does not produce a container store"), "{err}");

        let coupled = r#"{
            "schema_version": 1,
            "name": "coupled",
            "runs": [{ "id": "c", "seed": 7, "kind": { "type": "coupled_preset", "preset": "earthlike", "face_res": 8, "duration_myr": 10.0, "finisher_duration_myr": 0.04 } }],
            "diffs": [{ "run_a": "c", "epoch_a": 4, "run_b": "c", "epoch_b": 1, "field": "surface.elevation_m" }]
        }"#;
        let m: ExperimentManifest = serde_json::from_str(coupled).unwrap();
        m.validate().unwrap();
        let r = m.runs[0].kind.coupled_recipe(7).unwrap();
        assert_eq!((r.finisher_steps, r.finisher_step_yr), (2, 20_000.0));
        assert_eq!(m.runs[0].kind.produced_epochs(7).unwrap(), vec![1, 2, 3, 4]);

        for (kind, needle) in [
            (
                r#"{ "type": "coupled_preset", "preset": "krypton" }"#,
                "unknown planetary preset",
            ),
            (
                r#"{ "type": "coupled_preset", "preset": "earthlike", "face_res": 12 }"#,
                "face_res 12",
            ),
            (
                r#"{ "type": "coupled_preset", "preset": "earthlike", "duration_myr": 12.0 }"#,
                "integer multiple",
            ),
            (
                r#"{ "type": "coupled_preset", "preset": "earthlike", "finisher_duration_myr": 0.03 }"#,
                "whole number",
            ),
        ] {
            let text = format!(
                r#"{{ "schema_version": 1, "name": "x", "runs": [{{ "id": "c", "seed": 1, "kind": {kind} }}] }}"#
            );
            let m: ExperimentManifest = serde_json::from_str(&text).unwrap();
            let err = m.validate().unwrap_err().to_string();
            assert!(err.contains(needle), "{kind}: {err}");
        }
    }
}
