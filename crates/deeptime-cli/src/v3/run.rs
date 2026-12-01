// SPDX-License-Identifier: MPL-2.0
//! `v3 run`: a coupled V3 planet run (`deeptime_core::v3::CoupledEngine`) into a run store.
//!
//! A fresh run builds the recipe from `--preset` plus the recipe flags and commits epoch 0.
//! `--spec-json` adds parameter overrides (see [`super::spec_json`]): recipe-tier keys change
//! their `RunRecipe` fields, spec and body keys go into `RunRecipe::spec_overrides`, which
//! `RunRecipe::build` applies on top of the preset. The overrides and every derived slot they
//! reached are written to `<store>/cli_reports/spec_overrides.json` and echoed as
//! `spec_overrides`.
//!
//! `--resume` continues from the store's latest checkpoint, whose recipe carries every override,
//! so an overridden planet resumes as itself; any recipe flag or `--spec-json` key given
//! alongside it must equal the stored recipe. Only a legacy store, built with spec or body
//! overrides before the recipe carried them, is refused, explicitly
//! (`deeptime_studio::v3::spec::check_resumable`).
//! `--stop-after <E>` checkpoints at epoch `E` and exits, so a later `--resume` finishes
//! bit-identically to an uninterrupted run (D-07). A completed run prints its `EarthScorecard`.
//! Engine failures persist a `FailureBundle` in `--store` and exit 2.
//!
//! Throughout, `<store>/progress.json` carries the live stage, epoch, permille, ETA and peak RSS.

use super::args::Args;
use super::coupled::{self, RecipeFlags};
use super::progress::ProgressWriter;
use super::spec_json::SpecDoc;
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{CoupledEngine, PresetKind, RayonExecutor, RunStore};
use deeptime_model::NoopObserver;
use deeptime_studio::v3::spec::{self, OVERRIDES_SIDECAR};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let started = Instant::now();
    let a = Args::parse(
        raw,
        &[
            "--preset",
            "--store",
            "--seed",
            "--face-res",
            "--duration-myr",
            "--dt-myr",
            "--finisher-steps",
            "--threads",
            "--stop-after",
            "--spec-json",
        ],
        &["--resume"],
    )?;
    let store_path = PathBuf::from(a.require("--store")?);
    let mut flags = RecipeFlags::parse(&a)?;
    let mut preset = a.get("--preset").map(PresetKind::from_name).transpose()?;
    let mut threads: Option<usize> = a.parse_opt("--threads")?;
    let doc = a.get("--spec-json").map(SpecDoc::load).transpose()?;
    if let Some(d) = &doc {
        d.merge_into(&mut flags, &mut preset, &mut threads)?;
    }
    let overrides = doc.map(|d| d.overrides).unwrap_or_default();
    let has_overrides = !spec::entries(&overrides)?.is_empty();
    let stop_after: Option<u64> = a.parse_opt("--stop-after")?;
    let executor = coupled::executor(threads)?;

    let (engine, resumed_from, applied, progress) = if a.flag("--resume") {
        resume_engine(&store_path, &flags, preset, &overrides, executor, started)?
    } else {
        fresh_engine(
            &store_path,
            &flags,
            preset,
            &overrides,
            has_overrides,
            executor,
            started,
        )?
    };
    let mut engine = engine;
    let mut progress = progress;

    let recipe = engine.ctx.recipe.clone();
    let final_epoch = coupled::final_epoch(&recipe);
    if let Some(stop) = stop_after {
        let current = engine.state().epoch;
        if stop <= current || stop >= final_epoch {
            return Err(CliError::new(format!(
                "--stop-after {stop} must lie strictly between the current epoch {current} and \
                 the final epoch {final_epoch} (omit it to run to completion)"
            )));
        }
    }

    let driven = coupled::drive_observed(&mut engine, stop_after, &mut |ev| progress.on_drive(ev));
    let driven = match driven {
        Ok(d) => d,
        Err(e) => {
            let epoch = engine.state().epoch;
            return Err(progress.fail(epoch, e));
        }
    };
    let status = if driven.report.is_some() {
        "completed"
    } else {
        "stopped"
    };
    progress.finish(status, engine.state().epoch, None)?;
    let mut out = json!({
        "command": "run",
        "store": store_path.display().to_string(),
        "run_id": engine.run_id().0.to_hex(),
        "preset": recipe.preset.name(),
        "recipe": to_json!(&recipe),
        "resumed_from": resumed_from,
        "epochs": driven.committed,
        "epoch": engine.state().epoch,
        "final_epoch": final_epoch,
        "completed": driven.report.is_some(),
        "spec_overrides": applied,
        "progress": to_json!(progress.record()),
    });
    match (&driven.report, &driven.final_model) {
        (Some(report), Some(model)) => {
            let summary = coupled::completed_json(report, model)?;
            for key in [
                "planet_id",
                "milestones",
                "scorecard",
                "conservation",
                "lid_regime",
                "co2_ppm",
                "sea_level_m",
                "wonder_kinds",
                "finisher",
                "live",
                "hash_ledger_entries",
            ] {
                out[key] = summary[key].clone();
            }
        }
        (None, _) => {
            out["planet_id"] = json!(engine.milestones().last().map(|m| m.planet_id.0.to_hex()));
            out["scorecard"] = Value::Null;
            out["stopped_after"] = json!(stop_after);
        }
        (Some(_), None) => {
            return Err(CliError::new(
                "completed run has no final read model in memory",
            ));
        }
    }
    out["wall_ms"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    Ok(out)
}

type Started = (
    CoupledEngine<RayonExecutor>,
    Option<u64>,
    Value,
    ProgressWriter,
);

fn resume_engine(
    store_path: &Path,
    flags: &RecipeFlags,
    preset: Option<PresetKind>,
    overrides: &deeptime_studio::v3::api::SpecOverrides,
    executor: RayonExecutor,
    started: Instant,
) -> CliResult<Started> {
    let store = coupled::open_existing_store(store_path)?;
    if coupled::is_complete(store_path)? {
        return Err(CliError::new(format!(
            "{} already holds a completed run; read it with `v3 scorecard`",
            store_path.display()
        )));
    }
    let last = *store.checkpoint_epochs()?.last().ok_or_else(|| {
        CliError::new(format!(
            "{} has no checkpoint to resume from",
            store_path.display()
        ))
    })?;
    spec::check_resumable(store_path, &store, last, "v3 run --resume")?;
    let engine = CoupledEngine::resume(store, last, executor, Arc::new(NoopObserver))
        .map_err(coupled::engine_error)?;
    flags.check_matches(preset, &engine.ctx.recipe)?;
    // `--spec-json` keys must restate the stored recipe: recipe keys their fields, spec and body
    // keys the carried `spec_overrides` (values are fixed when the run starts).
    let mut with = engine.ctx.recipe.clone();
    spec::apply_recipe_overrides(&mut with, overrides);
    if spec::has_physical(overrides)? {
        with.spec_overrides = Some(spec::physical_map(overrides)?);
    }
    if with != engine.ctx.recipe {
        return Err(CliError::new(
            "--resume --spec-json keys disagree with the stored run recipe (every override is \
             fixed when the run starts; omit --spec-json to continue the stored planet)",
        ));
    }
    let mut progress = ProgressWriter::new(store_path, "run", &engine.ctx.recipe, last, started);
    progress.set_run_id(engine.run_id().0.to_hex());
    Ok((engine, Some(last), Value::Null, progress))
}

fn fresh_engine(
    store_path: &Path,
    flags: &RecipeFlags,
    preset: Option<PresetKind>,
    overrides: &deeptime_studio::v3::api::SpecOverrides,
    has_overrides: bool,
    executor: RayonExecutor,
    started: Instant,
) -> CliResult<Started> {
    let preset = preset.ok_or_else(|| {
        CliError::new("missing required flag --preset (or pass --resume to continue a store)")
    })?;
    coupled::require_fresh_store(store_path, "pass --resume to continue it")?;
    let recipe = flags.recipe(preset)?;
    // With overrides the recipe and tuple are validated before anything runs; an invalid value
    // exits 2 without touching the store.
    let built = if has_overrides {
        Some(spec::build_run(recipe.clone(), overrides)?)
    } else {
        None
    };
    let store = RunStore::create(store_path)?;
    let applied = match &built {
        Some(b) => {
            let applied = to_json!(&b.applied);
            write_sidecar(store_path, overrides, &applied, b.physical)?;
            applied
        }
        None => Value::Null,
    };
    let run_recipe = built.as_ref().map_or(&recipe, |b| &b.recipe);
    let mut progress = ProgressWriter::new(store_path, "run", run_recipe, 0, started);
    progress.stage("init", 0)?;
    let observer = Arc::new(NoopObserver);
    // The built tuple is exactly `b.recipe.build()`: the recipe carries every override.
    let engine = match built {
        Some(b) => CoupledEngine::from_tuple(b.tuple, executor, observer, Some(store)),
        None => CoupledEngine::new(recipe, executor, observer, Some(store)),
    };
    let engine = match engine {
        Ok(e) => e,
        Err(e) => return Err(progress.fail(0, e)),
    };
    progress.set_run_id(engine.run_id().0.to_hex());
    Ok((engine, None, applied, progress))
}

/// Writes the overrides sidecar. `resumable` is always true now that `RunRecipe` carries spec
/// and body values (older CLIs wrote `false` for physical overrides); `spec::check_resumable`
/// decides from the checkpointed recipe itself, not from this flag.
fn write_sidecar(
    store: &Path,
    overrides: &deeptime_studio::v3::api::SpecOverrides,
    applied: &Value,
    physical: bool,
) -> CliResult<()> {
    let path = store.join(OVERRIDES_SIDECAR);
    let dir = path
        .parent()
        .ok_or_else(|| CliError::new("overrides sidecar has no parent directory"))?;
    fs::create_dir_all(dir)?;
    let doc = json!({
        "overrides": to_json!(overrides),
        "applied": applied,
        "physical": physical,
        "resumable": true,
    });
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&doc)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}
