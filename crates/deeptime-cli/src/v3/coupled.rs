// SPDX-License-Identifier: MPL-2.0
//! Shared plumbing for the subcommands that drive `deeptime_core::v3::CoupledEngine`
//! (`run`, `fork`, `scorecard`, `experiment` `coupled_preset`, `select-seed --preset`).
//!
//! The driver steps the engine one transactional epoch at a time. After every published
//! milestone it persists the engine's `CoupledRunReport` as a sidecar under
//! `<store>/cli_reports/epoch_<E>.json`, and after completion (including the live handoff) as
//! `<store>/cli_reports/final.json`. Those sidecars are what lets `v3 scorecard` evaluate
//! `EarthScorecard` cold from a store with zero simulation: the scorecard needs run-level
//! quantities (carbon, lid regime, sea level, plate speed, conservation ledger) that a
//! `ReadModel` alone does not carry. The engine persists its own `FailureBundle`s (D-04).

use super::args::Args;
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{
    CoupledEngine, CoupledRunReport, EarthScorecard, MetricStatus, PresetKind, RunRecipe, RunStore,
    StepOutcome,
};
use deeptime_model::{DeepTimeError, DeepTimeResult, ReadModel, SimEra};
use deeptime_runtime::{Executor, RayonExecutor};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Documented defaults of the coupled recipe flags (echoed in every report's `recipe`).
pub const DEFAULT_SEED: u64 = 42;
pub const DEFAULT_FACE_RES: u32 = 16;
pub const DEFAULT_DURATION_MYR: f64 = 50.0;

const REPORTS_DIR: &str = "cli_reports";
const FINAL_REPORT: &str = "final.json";

/// Rayon executor with `threads` workers, or one per available core.
pub fn executor(threads: Option<usize>) -> CliResult<RayonExecutor> {
    Ok(match threads {
        Some(n) => RayonExecutor::new(n)?,
        None => RayonExecutor::tier_one()?,
    })
}

/// An engine error with its code, stage, epoch, and persisted failure bundle path as details.
pub fn engine_error(e: DeepTimeError) -> CliError {
    CliError::with_details(
        e.to_string(),
        json!({
            "code": format!("{:?}", e.code),
            "stage": e.stage,
            "epoch": e.epoch,
            "failure_bundle_path": e.failure_bundle_path,
        }),
    )
}

/// Recipe-shaping flags shared by `v3 run` and `v3 select-seed --preset`.
#[derive(Clone, Debug, Default)]
pub struct RecipeFlags {
    pub seed: Option<u64>,
    pub face_res: Option<u32>,
    pub duration_myr: Option<f64>,
    pub dt_myr: Option<f64>,
    pub finisher_steps: Option<usize>,
}

impl RecipeFlags {
    pub fn parse(a: &Args) -> CliResult<Self> {
        Ok(Self {
            seed: a.parse_opt("--seed")?,
            face_res: a.parse_opt("--face-res")?,
            duration_myr: a.parse_opt("--duration-myr")?,
            dt_myr: a.parse_opt("--dt-myr")?,
            finisher_steps: a.parse_opt("--finisher-steps")?,
        })
    }

    /// The fast development recipe (`RunRecipe::new`) with every given flag applied.
    /// `--finisher-steps 0` explicitly drops the `RecentFinisher` era. Validation of the
    /// result is the engine's job, so an invalid combination persists a failure bundle.
    pub fn recipe(&self, preset: PresetKind) -> CliResult<RunRecipe> {
        let mut r = RunRecipe::new(
            preset,
            self.seed.unwrap_or(DEFAULT_SEED),
            self.face_res.unwrap_or(DEFAULT_FACE_RES),
            self.duration_myr.unwrap_or(DEFAULT_DURATION_MYR),
        );
        if let Some(dt) = self.dt_myr {
            r.dt_myr = dt;
        }
        if let Some(steps) = self.finisher_steps {
            r.finisher_steps = u32::try_from(steps)
                .map_err(|_| CliError::new(format!("--finisher-steps {steps} exceeds u32")))?;
            if steps == 0 {
                r.eras.retain(|e| *e != SimEra::RecentFinisher);
            }
        }
        Ok(r)
    }

    /// Every given flag must equal the stored recipe (a resumed run is never silently changed).
    pub fn check_matches(&self, preset: Option<PresetKind>, r: &RunRecipe) -> CliResult<()> {
        let mut mismatches = Vec::new();
        if let Some(p) = preset
            && p != r.preset
        {
            mismatches.push(format!(
                "--preset {} (stored {})",
                p.name(),
                r.preset.name()
            ));
        }
        if let Some(s) = self.seed
            && s != r.seed
        {
            mismatches.push(format!("--seed {s} (stored {})", r.seed));
        }
        if let Some(n) = self.face_res
            && n != r.face_res
        {
            mismatches.push(format!("--face-res {n} (stored {})", r.face_res));
        }
        if let Some(d) = self.duration_myr
            && d != r.duration_myr
        {
            mismatches.push(format!("--duration-myr {d} (stored {})", r.duration_myr));
        }
        if let Some(d) = self.dt_myr
            && d != r.dt_myr
        {
            mismatches.push(format!("--dt-myr {d} (stored {})", r.dt_myr));
        }
        if let Some(f) = self.finisher_steps
            && u64::try_from(f).ok() != Some(u64::from(r.finisher_steps))
        {
            mismatches.push(format!(
                "--finisher-steps {f} (stored {})",
                r.finisher_steps
            ));
        }
        if mismatches.is_empty() {
            Ok(())
        } else {
            Err(CliError::new(format!(
                "--resume flags disagree with the stored run recipe: {}",
                mismatches.join(", ")
            )))
        }
    }
}

/// Final accepted epoch of a recipe (deep-time epochs, then finisher steps).
pub fn final_epoch(r: &RunRecipe) -> u64 {
    let fin = if r.eras.contains(&SimEra::RecentFinisher) {
        u64::from(r.finisher_steps)
    } else {
        0
    };
    r.deep_time_epochs() + fin
}

/// Epochs at which the engine publishes a milestone `ReadModel`.
pub fn milestone_epochs(r: &RunRecipe) -> Vec<u64> {
    let deep = r.deep_time_epochs();
    let last = final_epoch(r);
    let every = r.milestone_every_epochs.max(1);
    (1..=last)
        .filter(|e| e.is_multiple_of(every) || *e == deep || *e == last)
        .collect()
}

/// Outcome of driving an engine in this process.
pub struct Driven {
    /// Epochs accepted by this invocation, ascending.
    pub committed: Vec<u64>,
    /// The completed run report (`None` when stopped early by `stop_after`).
    pub report: Option<CoupledRunReport>,
    /// The final published read model of a completed run.
    pub final_model: Option<ReadModel>,
}

/// What [`drive_observed`] reports while it steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveEvent {
    /// About to compute the work after committed `epoch`: `deep_time`, `recent_finisher` or
    /// `live_handoff`.
    Next { epoch: u64, stage: &'static str },
    /// `epoch` was accepted.
    Committed { epoch: u64 },
}

/// The stage the engine computes next.
fn next_stage<E: Executor>(engine: &CoupledEngine<E>) -> &'static str {
    let r = &engine.ctx.recipe;
    let st = engine.state();
    let fin = if r.eras.contains(&SimEra::RecentFinisher) {
        u64::from(r.finisher_steps)
    } else {
        0
    };
    if st.deep_epoch < r.deep_time_epochs() {
        "deep_time"
    } else if st.finisher_step < fin {
        "recent_finisher"
    } else {
        "live_handoff"
    }
}

/// Steps the engine to completion (or until `stop_after`, checkpointing there), persisting a
/// run-report sidecar after every published milestone when a store is attached.
pub fn drive<E: Executor>(
    engine: &mut CoupledEngine<E>,
    stop_after: Option<u64>,
) -> DeepTimeResult<Driven> {
    drive_observed(engine, stop_after, &mut |_| Ok(()))
}

/// [`drive`] that reports every stage start and epoch commit to `on` (live progress).
pub fn drive_observed<E: Executor>(
    engine: &mut CoupledEngine<E>,
    stop_after: Option<u64>,
    on: &mut dyn FnMut(DriveEvent) -> DeepTimeResult<()>,
) -> DeepTimeResult<Driven> {
    let mut committed = Vec::new();
    loop {
        if let Some(stop) = stop_after
            && engine.state().epoch >= stop
        {
            engine.save_checkpoint()?;
            return Ok(Driven {
                committed,
                report: None,
                final_model: None,
            });
        }
        let stage = next_stage(engine);
        if stage != "live_handoff" {
            on(DriveEvent::Next {
                epoch: engine.state().epoch,
                stage,
            })?;
        }
        let published = engine.milestones().len();
        match engine.step()? {
            StepOutcome::Accepted(epoch) => {
                committed.push(epoch);
                if engine.milestones().len() > published
                    && let Some(store) = engine.store()
                {
                    let root = store.root().to_owned();
                    write_report(&root, &format!("epoch_{epoch}.json"), &engine.report()?)?;
                }
                on(DriveEvent::Committed { epoch })?;
            }
            StepOutcome::Finished => break,
        }
    }
    // Finished: performs the live handoff (when the recipe asks for it) and builds the report.
    if engine.ctx.recipe.eras.contains(&SimEra::LiveDynamics) {
        on(DriveEvent::Next {
            epoch: engine.state().epoch,
            stage: "live_handoff",
        })?;
    }
    let report = engine.run_until(None)?.ok_or_else(|| {
        DeepTimeError::invalid_config("engine reported Finished but produced no run report")
    })?;
    if let Some(store) = engine.store() {
        let root = store.root().to_owned();
        write_report(&root, FINAL_REPORT, &report)?;
    }
    let final_model = engine.last_read_model().cloned();
    Ok(Driven {
        committed,
        report: Some(report),
        final_model,
    })
}

fn write_report(root: &Path, name: &str, report: &CoupledRunReport) -> DeepTimeResult<()> {
    let dir = root.join(REPORTS_DIR);
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, serde_json::to_vec(report)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Whether a completed-run report has been published into `root`.
pub fn is_complete(root: &Path) -> CliResult<bool> {
    Ok(root.join(REPORTS_DIR).join(FINAL_REPORT).try_exists()?)
}

/// Milestone epochs with a persisted run-report sidecar, ascending.
pub fn report_epochs(root: &Path) -> CliResult<Vec<u64>> {
    let dir = root.join(REPORTS_DIR);
    let mut out = Vec::new();
    if !dir.try_exists()? {
        return Ok(out);
    }
    for e in fs::read_dir(&dir)? {
        let name = e?.file_name();
        if let Some(k) = name
            .to_str()
            .and_then(|s| s.strip_prefix("epoch_"))
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            out.push(k);
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// A persisted run report and where it came from.
pub struct StoredReport {
    pub report: CoupledRunReport,
    pub epoch: u64,
    pub path: PathBuf,
    /// `true` for the completed-run report (includes the live handoff).
    pub is_final: bool,
}

/// Loads the run report for `epoch`, or the latest one (the completed-run report when present).
pub fn load_report(root: &Path, epoch: Option<u64>) -> CliResult<StoredReport> {
    let dir = root.join(REPORTS_DIR);
    let final_path = dir.join(FINAL_REPORT);
    let read = |path: &Path| -> CliResult<CoupledRunReport> {
        let bytes = fs::read(path)
            .map_err(|e| CliError::new(format!("cannot read {}: {e}", path.display())))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| CliError::new(format!("invalid run report {}: {e}", path.display())))
    };
    if final_path.try_exists()? {
        let report = read(&final_path)?;
        if epoch.is_none_or(|e| e == report.final_epoch) {
            return Ok(StoredReport {
                epoch: report.final_epoch,
                report,
                path: final_path,
                is_final: true,
            });
        }
    }
    let available = report_epochs(root)?;
    let chosen = match epoch {
        Some(e) => e,
        None => *available.last().ok_or_else(|| {
            CliError::new(format!(
                "{} holds no coupled run report; it is written by `v3 run`, `v3 fork` and \
                 `v3 experiment` coupled_preset",
                root.display()
            ))
        })?,
    };
    if !available.contains(&chosen) {
        return Err(CliError::with_details(
            format!("{} has no run report for epoch {chosen}", root.display()),
            json!({ "available_epochs": available }),
        ));
    }
    let path = dir.join(format!("epoch_{chosen}.json"));
    let report = read(&path)?;
    if report.final_epoch != chosen {
        return Err(CliError::new(format!(
            "{} describes epoch {}, not {chosen}",
            path.display(),
            report.final_epoch
        )));
    }
    Ok(StoredReport {
        report,
        epoch: chosen,
        path,
        is_final: false,
    })
}

/// `EarthScorecard` over a read model and its run report, with pass/warn/fail counts.
pub fn scorecard_json(model: &ReadModel, report: &CoupledRunReport) -> CliResult<Value> {
    let card = EarthScorecard::evaluate(model, report)?;
    let mut v = to_json!(&card);
    // Hex like every other id the CLI prints (the serde form is a byte array).
    v["planet_id"] = json!(card.planet_id.0.to_hex());
    v["summary"] = json!({
        "pass": card.count(MetricStatus::Pass),
        "warn": card.count(MetricStatus::Warn),
        "fail": card.count(MetricStatus::Fail),
        "metrics": card.metrics.len(),
    });
    Ok(v)
}

/// Per-budget conservation summary: record count, worst relative residual, failures.
pub fn conservation_json(report: &CoupledRunReport) -> Value {
    let mut budgets: BTreeMap<&str, (usize, f64, usize)> = BTreeMap::new();
    for r in &report.conservation.records {
        let e = budgets.entry(r.budget_name.as_str()).or_insert((0, 0.0, 0));
        e.0 += 1;
        e.1 = e.1.max(r.residual_rel);
        e.2 += usize::from(!r.passed);
    }
    let per_budget: serde_json::Map<String, Value> = budgets
        .into_iter()
        .map(|(name, (records, max_rel, failed))| {
            (
                name.to_string(),
                json!({ "records": records, "max_residual_rel": max_rel, "failed": failed }),
            )
        })
        .collect();
    json!({
        "records": report.conservation.records.len(),
        "max_residual_rel": report
            .conservation
            .records
            .iter()
            .map(|r| r.residual_rel)
            .fold(0.0, f64::max),
        "all_passed": report.conservation.records.iter().all(|r| r.passed),
        "budgets": per_budget,
    })
}

/// The live-dynamics handoff summary with its planet id in hex (`null` when not run).
pub fn live_json(report: &CoupledRunReport) -> CliResult<Value> {
    let mut v = to_json!(&report.live);
    if let Some(live) = &report.live {
        v["planet_id"] = json!(live.planet_id.0.to_hex());
    }
    Ok(v)
}

/// Compact milestone list (`epoch`, `era`, `planet_id`).
pub fn milestones_json(report: &CoupledRunReport) -> Value {
    Value::Array(
        report
            .milestones
            .iter()
            .map(|m| {
                json!({
                    "epoch": m.epoch,
                    "era": m.era.slug(),
                    "sim_time_s": m.sim_time_s,
                    "planet_id": m.planet_id.0.to_hex(),
                })
            })
            .collect(),
    )
}

/// The run-level summary every coupled subcommand prints for a completed run.
pub fn completed_json(report: &CoupledRunReport, model: &ReadModel) -> CliResult<Value> {
    Ok(json!({
        "run_id": report.run_id.0.to_hex(),
        "planet_id": report.final_planet_id.0.to_hex(),
        "preset": report.preset,
        "final_epoch": report.final_epoch,
        "milestones": milestones_json(report),
        "scorecard": scorecard_json(model, report)?,
        "conservation": conservation_json(report),
        "lid_regime": report.lid_regime,
        "co2_ppm": report.co2_ppm,
        "mean_surface_temp_k": report.mean_surface_temp_k,
        "sea_level_m": report.sea_level_m,
        "rms_plate_speed_cm_yr": report.rms_plate_speed_cm_yr,
        "wonder_kinds": report.wonder_kinds,
        "finisher": to_json!(&report.finisher),
        "live": live_json(report)?,
        "hash_ledger_entries": report.hashes.entries().len(),
    }))
}

/// A store directory must not already hold a run (fresh `run`, `fork`, `experiment`).
pub fn require_fresh_store(path: &Path, hint: &str) -> CliResult<()> {
    for marker in ["manifest.json", "checkpoints"] {
        if path.join(marker).try_exists()? {
            return Err(CliError::new(format!(
                "{} already holds a run ({marker} exists); {hint}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Opens an existing run store for reading. Never creates one at a mistyped path.
pub fn open_existing_store(path: &Path) -> CliResult<RunStore> {
    if !path.join("checkpoints").is_dir() && !path.join("manifest.json").is_file() {
        return Err(CliError::new(format!(
            "{} is not a coupled run store (no manifest.json or checkpoints/)",
            path.display()
        )));
    }
    Ok(RunStore::create(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_flags_apply_defaults_and_explicit_finisher_removal() {
        let f = RecipeFlags {
            seed: Some(7),
            face_res: Some(8),
            duration_myr: Some(10.0),
            dt_myr: None,
            finisher_steps: Some(0),
        };
        let r = f.recipe(PresetKind::Marslike).unwrap();
        assert_eq!((r.seed, r.face_res, r.duration_myr), (7, 8, 10.0));
        assert!(!r.eras.contains(&SimEra::RecentFinisher));
        assert_eq!(final_epoch(&r), 2);
        assert_eq!(milestone_epochs(&r), vec![1, 2]);
        assert!(f.check_matches(Some(PresetKind::Marslike), &r).is_ok());
        let wrong = RecipeFlags {
            seed: Some(8),
            ..RecipeFlags::default()
        };
        let err = wrong
            .check_matches(Some(PresetKind::Earthlike), &r)
            .unwrap_err();
        assert!(err.to_string().contains("--seed 8"), "{err}");
        assert!(err.to_string().contains("--preset earthlike"), "{err}");

        let d = RecipeFlags::default()
            .recipe(PresetKind::Earthlike)
            .unwrap();
        assert_eq!(d.seed, DEFAULT_SEED);
        assert_eq!(d.face_res, DEFAULT_FACE_RES);
        assert_eq!(final_epoch(&d), 10 + 3);
    }
}
