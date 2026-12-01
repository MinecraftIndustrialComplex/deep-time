// SPDX-License-Identifier: MPL-2.0
//! `v3 fork`: an independent lineage branch (new `RunId`) from the checkpoint of an existing
//! coupled run at `--epoch`, with explicit overrides, run forward to completion into
//! `--out-store` (`deeptime_core::v3::fork_run`). The source store is only read.

use super::args::Args;
use super::coupled;
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{ForkOverrides, RunStore, fork_run};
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
            "--from-store",
            "--epoch",
            "--out-store",
            "--seed",
            "--co2-ppm",
            "--duration-myr",
            "--threads",
        ],
        &[],
    )?;
    let from = PathBuf::from(a.require("--from-store")?);
    let out_path = PathBuf::from(a.require("--out-store")?);
    let epoch: u64 = a.parse_req("--epoch")?;
    let overrides = ForkOverrides {
        seed: a.parse_opt("--seed")?,
        co2_ppm: a.parse_opt("--co2-ppm")?,
        duration_myr: a.parse_opt("--duration-myr")?,
        solar_constant_scale: None,
    };
    let executor = coupled::executor(a.parse_opt("--threads")?)?;

    let source = coupled::open_existing_store(&from)?;
    let available = source.checkpoint_epochs()?;
    if !available.contains(&epoch) {
        return Err(CliError::with_details(
            format!("{} has no checkpoint at epoch {epoch}", from.display()),
            json!({ "available_epochs": available }),
        ));
    }
    coupled::require_fresh_store(&out_path, "pass a fresh --out-store path")?;
    let dest = RunStore::create(&out_path)?;
    let mut engine = fork_run(
        &source,
        epoch,
        dest,
        overrides.clone(),
        executor,
        Arc::new(NoopObserver),
    )
    .map_err(coupled::engine_error)?;
    let recipe = engine.ctx.recipe.clone();
    let lineage = recipe
        .fork_parent
        .clone()
        .ok_or_else(|| CliError::new("forked recipe carries no fork lineage"))?;

    let driven = coupled::drive(&mut engine, None).map_err(coupled::engine_error)?;
    let (Some(report), Some(model)) = (&driven.report, &driven.final_model) else {
        return Err(CliError::new("fork did not run to completion"));
    };
    let summary = coupled::completed_json(report, model)?;
    Ok(json!({
        "command": "fork",
        "from_store": from.display().to_string(),
        "out_store": out_path.display().to_string(),
        "source_run_id": lineage.0,
        "source_checkpoint_sha256": lineage.2,
        "fork_epoch": lineage.1,
        "fork_run_id": report.run_id.0.to_hex(),
        "final_planet_id": report.final_planet_id.0.to_hex(),
        "final_epoch": report.final_epoch,
        "overrides": {
            "seed": overrides.seed,
            "co2_ppm": overrides.co2_ppm,
            "duration_myr": overrides.duration_myr,
        },
        "recipe": to_json!(&recipe),
        "epochs": driven.committed,
        "milestones": summary["milestones"],
        "scorecard": summary["scorecard"],
        "conservation": summary["conservation"],
        "lid_regime": summary["lid_regime"],
        "co2_ppm": summary["co2_ppm"],
        "live": summary["live"],
        "wall_ms": started.elapsed().as_secs_f64() * 1000.0,
    }))
}
