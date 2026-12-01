// SPDX-License-Identifier: MPL-2.0
//! `v3 fixture-run`: the two-age walking-skeleton run, one committed epoch at a time.
//!
//! Epoch 1 is `two_age_specimen(1)` plus a checkpoint, epoch 2 is `two_age_specimen(2)`. The
//! store layout and `--store` flag are the child-process contract of
//! `deeptime_studio::v3::ChildRunLauncher`. `--resume` continues whatever the store's
//! published root says is committed, so a run killed at any point between two root
//! publications picks up at the next epoch and ends with the same bytes as an uninterrupted
//! run.

use super::args::Args;
use super::{CliError, CliResult};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::PlanetId;
use deeptime_synth::v3::two_age_specimen;
use serde_json::{Value, json};
use std::path::PathBuf;

const LAST_EPOCH: u64 = 2;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let a = Args::parse(raw, &["--store", "--stop-after"], &["--resume"])?;
    let path = PathBuf::from(a.require("--store")?);
    let stop_after: u64 = a.parse_opt("--stop-after")?.unwrap_or(LAST_EPOCH);
    if !(1..=LAST_EPOCH).contains(&stop_after) {
        return Err(CliError::new(format!(
            "--stop-after must be 1 or {LAST_EPOCH}, got {stop_after}"
        )));
    }
    let resume = a.flag("--resume");

    let store;
    let mut committed = Vec::new();
    let mut checkpoints = serde_json::Map::new();
    let first_new;
    if resume {
        // A clear error for the commonest mistake: resuming a store that was never started.
        super::peek_manifest(&path)?;
        store = ContainerStore::open(&path)?;
        let model = store.load_read_model(ContainerProfile::Run)?;
        let id = model.compute_planet_id();
        let expected = two_age_specimen(model.epoch)?.compute_planet_id();
        if id != expected {
            return Err(CliError::new(format!(
                "store {} is not the two-age fixture at epoch {}",
                path.display(),
                model.epoch
            )));
        }
        if model.epoch > stop_after {
            return Err(CliError::new(format!(
                "store is already at epoch {} beyond --stop-after {stop_after}",
                model.epoch
            )));
        }
        // A kill between the root publication and the checkpoint leaves a committed epoch
        // with no checkpoint. The write is idempotent for identical bytes.
        let hash = write_checkpoint(&store, model.epoch, id)?;
        checkpoints.insert(model.epoch.to_string(), json!(hash));
        first_new = model.epoch + 1;
    } else {
        if path.join("manifest.json").try_exists()? {
            return Err(CliError::new(format!(
                "{} already holds a container; pass --resume to continue it",
                path.display()
            )));
        }
        store = ContainerStore::create(&path)?;
        first_new = 1;
    }
    let resumed_from = first_new - 1;

    for epoch in first_new..=stop_after {
        let model = two_age_specimen(epoch)?;
        let id = store.save_read_model(ContainerProfile::Run, &model)?;
        let hash = write_checkpoint(&store, epoch, id)?;
        checkpoints.insert(epoch.to_string(), json!(hash));
        committed.push(epoch);
    }

    let head = store.load_read_model(ContainerProfile::Run)?;
    Ok(json!({
        "command": "fixture-run",
        "run_id": head.run_id.0.to_hex(),
        "planet_id": head.compute_planet_id().0.to_hex(),
        "epoch": head.epoch,
        "store_path": path.display().to_string(),
        "resumed": resume,
        "resumed_from_epoch": resumed_from,
        "committed_epochs": committed,
        "checkpoints": checkpoints,
    }))
}

/// The fixture has no solver state to snapshot, so the checkpoint is a small deterministic
/// marker that pins the epoch to its planet id.
fn write_checkpoint(store: &ContainerStore, epoch: u64, id: PlanetId) -> CliResult<String> {
    let bytes = serde_json::to_vec(&json!({
        "kind": "fixture-checkpoint",
        "fixture": "two-age",
        "epoch": epoch,
        "planet_id": id.0.to_hex(),
    }))?;
    Ok(store.save_checkpoint(epoch, &bytes)?.to_hex())
}
