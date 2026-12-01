// SPDX-License-Identifier: MPL-2.0
//! Live progress telemetry of `v3 run` and `v3 fork` (gap 2.13): an atomically replaced
//! `<store>/progress.json` holding the stage, the committed epoch, permille, elapsed time, ETA
//! and the process's resident and peak memory. The record type is
//! `deeptime_studio::v3::spec::ProgressRecord`, so Studio reads exactly what is written here.
//!
//! The file is rewritten when a stage starts (before every epoch, before the live handoff) and
//! when the process ends (`completed`, `stopped` or `failed`). A write failure is an error of the
//! subcommand like every other store write; it is never skipped silently.

use super::CliError;
use super::coupled::{self, DriveEvent};
use deeptime_core::v3::RunRecipe;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_studio::v3::spec::{PROGRESS_FILE, PROGRESS_SCHEMA, ProgressRecord};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// `VmRSS` and `VmHWM` of this process in bytes (`None` off Linux or when unreadable; the
/// record then shows `null`, never a guess).
pub fn rss_bytes() -> (Option<u64>, Option<u64>) {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return (None, None);
    };
    let kb = |key: &str| -> Option<u64> {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key)?.trim().strip_suffix("kB"))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|k| k * 1024)
    };
    (kb("VmRSS:"), kb("VmHWM:"))
}

/// Writer of one store's progress record.
pub struct ProgressWriter {
    path: PathBuf,
    tmp: PathBuf,
    started: Instant,
    record: ProgressRecord,
    /// When this process started stepping, and from which epoch (ETA excludes setup time).
    stepping: Option<(Instant, u64)>,
}

impl ProgressWriter {
    /// A writer for `store` describing `recipe`; `started` is when the subcommand started.
    pub fn new(
        store: &Path,
        command: &str,
        recipe: &RunRecipe,
        start_epoch: u64,
        started: Instant,
    ) -> Self {
        let record = ProgressRecord {
            schema: PROGRESS_SCHEMA.to_string(),
            pid: std::process::id(),
            command: command.to_string(),
            status: "running".to_string(),
            stage: "init".to_string(),
            epoch: start_epoch,
            start_epoch,
            total_epochs: coupled::final_epoch(recipe),
            permille: 0,
            elapsed_s: 0.0,
            eta_s: None,
            rss_bytes: None,
            peak_rss_bytes: None,
            run_id: None,
            preset: recipe.preset.name().to_string(),
            seed: recipe.seed,
            face_res: recipe.face_res,
            duration_myr: recipe.duration_myr,
            dt_myr: recipe.dt_myr,
            finisher_steps: if recipe
                .eras
                .contains(&deeptime_model::SimEra::RecentFinisher)
            {
                recipe.finisher_steps
            } else {
                0
            },
            updated_unix_ms: 0,
            error: None,
        };
        Self {
            path: store.join(PROGRESS_FILE),
            tmp: store.join(format!("{PROGRESS_FILE}.tmp")),
            started,
            record,
            stepping: None,
        }
    }

    pub fn set_run_id(&mut self, hex: String) {
        self.record.run_id = Some(hex);
    }

    /// The current record (what was last written, or will be written next).
    pub fn record(&self) -> &ProgressRecord {
        &self.record
    }

    fn write(&mut self) -> DeepTimeResult<()> {
        let r = &mut self.record;
        r.elapsed_s = self.started.elapsed().as_secs_f64();
        // A run with no epochs to compute is complete.
        r.permille = (r.epoch.min(r.total_epochs).saturating_mul(1000))
            .checked_div(r.total_epochs)
            .map_or(1000, |p| u32::try_from(p).unwrap_or(1000));
        r.eta_s = match self.stepping {
            Some((t0, e0)) if r.epoch > e0 && r.status == "running" => {
                let per = t0.elapsed().as_secs_f64() / (r.epoch - e0) as f64;
                Some(per * r.total_epochs.saturating_sub(r.epoch) as f64)
            }
            _ => None,
        };
        (r.rss_bytes, r.peak_rss_bytes) = rss_bytes();
        r.updated_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        fs::write(&self.tmp, serde_json::to_vec_pretty(&self.record)?)?;
        fs::rename(&self.tmp, &self.path)?;
        Ok(())
    }

    /// Publishes `stage` as running at committed `epoch`.
    pub fn stage(&mut self, stage: &str, epoch: u64) -> DeepTimeResult<()> {
        self.record.status = "running".to_string();
        self.record.stage = stage.to_string();
        self.record.epoch = epoch;
        self.write()
    }

    /// The drive callback: one write per stage start, epoch commits only advance the counters.
    pub fn on_drive(&mut self, ev: DriveEvent) -> DeepTimeResult<()> {
        match ev {
            DriveEvent::Next { epoch, stage } => {
                if self.stepping.is_none() {
                    self.stepping = Some((Instant::now(), epoch));
                }
                self.stage(stage, epoch)
            }
            DriveEvent::Committed { epoch } => {
                self.record.epoch = epoch;
                Ok(())
            }
        }
    }

    /// Publishes the end of this process: `completed`, `stopped` or `failed`.
    pub fn finish(
        &mut self,
        status: &str,
        epoch: u64,
        error: Option<String>,
    ) -> DeepTimeResult<()> {
        self.record.status = status.to_string();
        self.record.stage = status.to_string();
        self.record.epoch = epoch;
        self.record.error = error;
        self.write()
    }

    /// Publishes `failed` and turns the engine error into the subcommand error. A failure to
    /// write the record is attached to the error details, never dropped.
    pub fn fail(&mut self, epoch: u64, e: DeepTimeError) -> CliError {
        let msg = e.to_string();
        let err = coupled::engine_error(e);
        match self.finish("failed", epoch, Some(msg)) {
            Ok(()) => err,
            Err(w) => err.with_extra("progress_write_error", w.to_string().into()),
        }
    }
}
