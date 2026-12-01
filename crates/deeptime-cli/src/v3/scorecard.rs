// SPDX-License-Identifier: MPL-2.0
//! `v3 scorecard`: cold `EarthScorecard` evaluation of a coupled run store (zero simulation).
//!
//! Loads the immutable milestone `ReadModel` at `--epoch` (default: the completed run's final
//! epoch, else the latest milestone with a run report) and the run-report sidecar the coupled
//! subcommands persist for that epoch, checks that both describe the same planet, and prints
//! the scorecard plus a provenance summary.

use super::args::Args;
use super::coupled;
use super::{CliError, CliResult};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let started = Instant::now();
    let a = Args::parse(raw, &["--store", "--epoch"], &[])?;
    let path = PathBuf::from(a.require("--store")?);
    let epoch: Option<u64> = a.parse_opt("--epoch")?;
    let store = coupled::open_existing_store(&path)?;
    let stored = coupled::load_report(&path, epoch)?;
    let report = &stored.report;

    let milestone = report
        .milestones
        .iter()
        .rev()
        .find(|m| m.epoch == stored.epoch)
        .ok_or_else(|| {
            CliError::new(format!(
                "run report {} lists no milestone for epoch {}",
                stored.path.display(),
                stored.epoch
            ))
        })?;
    let model = store.load_read_model(stored.epoch)?;
    let planet_id = model.compute_planet_id();
    if planet_id != milestone.planet_id {
        return Err(CliError::with_details(
            format!(
                "read model at epoch {} does not match its run report",
                stored.epoch
            ),
            json!({
                "read_model_planet_id": planet_id.0.to_hex(),
                "report_planet_id": milestone.planet_id.0.to_hex(),
            }),
        ));
    }
    let scorecard = coupled::scorecard_json(&model, report)?;

    let d02_path = path.join("d02_selection.json");
    let d02 = if d02_path.try_exists()? {
        Some(serde_json::from_slice::<Value>(&fs::read(&d02_path)?)?)
    } else {
        None
    };
    let failure_bundles: Vec<String> = store
        .failure_bundles()?
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let checkpoint = store
        .checkpoint_epochs()?
        .contains(&stored.epoch)
        .then(|| store.checkpoint_hash(stored.epoch))
        .transpose()?;
    let recipe = &report.recipe;
    let provenance = json!({
        "run_id": report.run_id.0.to_hex(),
        "model_run_id": model.run_id.0.to_hex(),
        "preset": recipe.preset.name(),
        "seed": recipe.seed,
        "face_res": recipe.face_res,
        "duration_myr": recipe.duration_myr,
        "dt_myr": recipe.dt_myr,
        "finisher_steps": recipe.finisher_steps,
        "eras": recipe.eras.iter().map(|e| e.slug()).collect::<Vec<_>>(),
        "fork_parent": recipe.fork_parent.as_ref().map(|(run, ep, sha)| json!({
            "run_id": run,
            "epoch": ep,
            "checkpoint_sha256": sha,
        })),
        "era": model.era.slug(),
        "sim_time_s": model.sim_time_s,
        "catalog_digest": model.catalog_digest().0.to_hex(),
        "checkpoint_sha256": checkpoint.map(|h| h.to_hex()),
        "report_path": stored.path.display().to_string(),
        "report_is_final": stored.is_final,
        "milestones": report.milestones.len(),
        "hash_ledger_entries": report.hashes.entries().len(),
        "conservation_records": report.conservation.records.len(),
        "failure_bundles": failure_bundles,
        "d02_selection": d02,
    });
    Ok(json!({
        "command": "scorecard",
        "store": path.display().to_string(),
        "epoch": stored.epoch,
        "planet_id": planet_id.0.to_hex(),
        "scorecard": scorecard,
        "conservation": coupled::conservation_json(report),
        "live": coupled::live_json(report)?,
        "provenance": provenance,
        "wall_ms": started.elapsed().as_secs_f64() * 1000.0,
    }))
}
