// SPDX-License-Identifier: MPL-2.0
//! `v3 fork`: an independent lineage branch (new `RunId`) from the checkpoint of an existing
//! coupled run at `--epoch`, with explicit overrides, run forward to completion into the output
//! store (`deeptime_core::v3::fork_run`). The source store is only read.
//!
//! The output store is `--out-store <dir>` or, equivalently, `--store <dir>` (the contract of
//! Studio's child launcher, which appends `--store <runs_root>/<run_id>`); give exactly one.
//! The overrides are the ones the checkpointed recipe carries: `--seed`, `--co2-ppm`,
//! `--duration-myr` (a longer duration continues deep time) and `--solar-constant-scale`. The
//! fork rebuilds the planet from the checkpointed recipe, which carries the source's spec and
//! body overrides (`v3 run --spec-json`, `RunRecipe::spec_overrides`), so an overridden source
//! forks as itself. Only a legacy source, built with such overrides before the recipe carried
//! them, is refused explicitly (`deeptime_studio::v3::spec::check_resumable`). Live progress is
//! written to `<out store>/progress.json` like `v3 run`.

use super::args::Args;
use super::coupled;
use super::progress::ProgressWriter;
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{ForkOverrides, RunStore, fork_run};
use deeptime_model::NoopObserver;
use deeptime_studio::v3::spec;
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
            "--store",
            "--seed",
            "--co2-ppm",
            "--duration-myr",
            "--solar-constant-scale",
            "--threads",
        ],
        &[],
    )?;
    let from = PathBuf::from(a.require("--from-store")?);
    let out_path = match (a.get("--out-store"), a.get("--store")) {
        (Some(p), None) | (None, Some(p)) => PathBuf::from(p),
        (Some(_), Some(_)) => {
            return Err(CliError::new(
                "give the output store once: --out-store or --store, not both",
            ));
        }
        (None, None) => return Err(CliError::new("missing required flag --out-store")),
    };
    let epoch: u64 = a.parse_req("--epoch")?;
    let overrides = ForkOverrides {
        seed: a.parse_opt("--seed")?,
        co2_ppm: a.parse_opt("--co2-ppm")?,
        duration_myr: a.parse_opt("--duration-myr")?,
        solar_constant_scale: a.parse_opt("--solar-constant-scale")?,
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
    spec::check_resumable(&from, &source, epoch, "v3 fork")?;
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
    let mut progress = ProgressWriter::new(&out_path, "fork", &recipe, epoch, started);
    progress.set_run_id(engine.run_id().0.to_hex());

    let driven = coupled::drive_observed(&mut engine, None, &mut |ev| progress.on_drive(ev));
    let driven = match driven {
        Ok(d) => d,
        Err(e) => {
            let at = engine.state().epoch;
            return Err(progress.fail(at, e));
        }
    };
    let (Some(report), Some(model)) = (&driven.report, &driven.final_model) else {
        return Err(CliError::new("fork did not run to completion"));
    };
    progress.finish("completed", engine.state().epoch, None)?;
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
            "solar_constant_scale": overrides.solar_constant_scale,
        },
        "recipe": to_json!(&recipe),
        "epochs": driven.committed,
        "milestones": summary["milestones"],
        "scorecard": summary["scorecard"],
        "conservation": summary["conservation"],
        "lid_regime": summary["lid_regime"],
        "co2_ppm": summary["co2_ppm"],
        "live": summary["live"],
        "progress": to_json!(progress.record()),
        "wall_ms": started.elapsed().as_secs_f64() * 1000.0,
    }))
}
