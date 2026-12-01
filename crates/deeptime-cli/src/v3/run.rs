// SPDX-License-Identifier: MPL-2.0
//! `v3 run`: a coupled V3 planet run (`deeptime_core::v3::CoupledEngine`) into a run store.
//!
//! A fresh run builds the recipe from `--preset` plus the recipe flags and commits epoch 0.
//! `--resume` continues from the store's latest checkpoint; any recipe flag given alongside it
//! must equal the stored recipe. `--stop-after <E>` checkpoints at epoch `E` and exits, so a
//! later `--resume` finishes bit-identically to an uninterrupted run (D-07). A completed run
//! prints its `EarthScorecard`. Engine failures persist a `FailureBundle` in `--store` and exit 2.

use super::args::Args;
use super::coupled::{self, RecipeFlags};
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{CoupledEngine, PresetKind};
use deeptime_model::NoopObserver;
use serde_json::{Value, json};
use std::path::PathBuf;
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
        ],
        &["--resume"],
    )?;
    let store_path = PathBuf::from(a.require("--store")?);
    let flags = RecipeFlags::parse(&a)?;
    let preset = a.get("--preset").map(PresetKind::from_name).transpose()?;
    let stop_after: Option<u64> = a.parse_opt("--stop-after")?;
    let executor = coupled::executor(a.parse_opt("--threads")?)?;
    let observer = Arc::new(NoopObserver);

    let (mut engine, resumed_from) = if a.flag("--resume") {
        let store = coupled::open_existing_store(&store_path)?;
        if coupled::is_complete(&store_path)? {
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
        let engine = CoupledEngine::resume(store, last, executor, observer)
            .map_err(coupled::engine_error)?;
        flags.check_matches(preset, &engine.ctx.recipe)?;
        (engine, Some(last))
    } else {
        let preset = preset.ok_or_else(|| {
            CliError::new("missing required flag --preset (or pass --resume to continue a store)")
        })?;
        coupled::require_fresh_store(&store_path, "pass --resume to continue it")?;
        let recipe = flags.recipe(preset)?;
        let store = deeptime_core::v3::RunStore::create(&store_path)?;
        let engine = CoupledEngine::new(recipe, executor, observer, Some(store))
            .map_err(coupled::engine_error)?;
        (engine, None)
    };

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

    let driven = coupled::drive(&mut engine, stop_after).map_err(coupled::engine_error)?;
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
