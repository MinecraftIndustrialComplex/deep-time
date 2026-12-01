// SPDX-License-Identifier: MPL-2.0
//! Interactive run launching for Studio (Decision D-10, Round 2 P1-10 item 1; gaps 2.13 to
//! 2.15).
//!
//! [`JobService`] validates a request strictly, turns it into the exact `deeptime-cli` argument
//! list and hands it to [`ChildRunLauncher`], which runs the simulation in an isolated child
//! process writing into `<runs_root>/<run_id>`. Studio itself never simulates: progress is
//! observed only by reading the run store. A job's `committed_epochs` is the latest epoch the
//! child has published, and its `stage`, `permille`, `eta_s` and `peak_rss_bytes` come from the
//! `progress.json` record the child rewrites atomically (see [`crate::v3::spec::ProgressRecord`]).
//!
//! Four kinds of job:
//! * `launch` (`POST /api/v3/jobs`): `v3 run --preset ...` into a fresh store, optionally with
//!   `--spec-json` overrides.
//! * `resume` (`POST /api/v3/jobs/resume` without an extension): `v3 run --resume` continues a
//!   stopped, cancelled or failed run in place.
//! * `continue` (`POST /api/v3/jobs/resume` with `extend_myr` or `target_duration_myr`):
//!   `v3 fork` from the source's last deep-time checkpoint with the longer duration into a new
//!   store (a stored recipe never changes in place).
//! * `fork` (`POST /api/v3/jobs/fork`): `v3 fork` from any checkpoint with explicit overrides.
//!
//! Every source recipe carries its spec and body overrides (`RunRecipe::spec_overrides`), so an
//! overridden run resumes, continues and forks as itself; only a legacy store whose recipe
//! predates that is refused (`spec::check_resumable`).

use super::api::{
    ApiError, ApiResult, ForkJobRequest, JobDto, JobsResponse, LaunchJobRequest, ResumeJobRequest,
    SpecOverrides, parse_body,
};
use super::launcher::{ChildJobId, ChildJobInfo, ChildRunLauncher, ChildRunStatus};
use super::spec;
use super::store::{StudioStoreService, validate_run_id};
use deeptime_core::v3::{PresetKind, RunRecipe, RunStore};
use deeptime_model::{DeepTimeError, SimEra};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Presets `deeptime-cli v3 run --preset` accepts.
pub const PRESETS: [&str; 5] = [
    "earthlike",
    "marslike",
    "venuslike",
    "europa_ice",
    "aether_fantasy",
];
/// Kernel resolutions offered for interactive runs.
pub const FACE_RES_CHOICES: [u32; 5] = [8, 16, 32, 64, 128];
/// Largest accepted `finisher_steps`.
pub const MAX_FINISHER_STEPS: u32 = 200;
/// Largest accepted `threads`.
pub const MAX_THREADS: u32 = 16;
/// Bytes of child log shown for a failed job.
const ERROR_TAIL_BYTES: u64 = super::launcher::DEFAULT_LOG_TAIL_BYTES;
/// Marker of a completed coupled run (`deeptime-cli` writes it after the live handoff).
const FINAL_REPORT: &str = "cli_reports/final.json";

/// A validated job: what the DTO reports and the child argument list.
#[derive(Clone, Debug, PartialEq)]
pub struct JobPlan {
    /// `launch`, `resume`, `continue` or `fork`.
    pub kind: &'static str,
    /// Store the child writes (the launcher appends `--store <runs_root>/<run_id>`).
    pub run_id: String,
    pub preset: String,
    pub seed: u64,
    pub face_res: u32,
    pub duration_myr: f64,
    pub dt_myr: f64,
    pub finisher_steps: u32,
    pub threads: u32,
    pub expected_epochs: u64,
    /// Arguments before the launcher's `--store <dir>`.
    pub args: Vec<String>,
    pub source_run_id: Option<String>,
    pub fork_epoch: Option<u64>,
    pub spec_overrides: Option<SpecOverrides>,
    /// Whether the target store must not exist yet (everything but an in-place resume).
    pub fresh_store: bool,
}

fn check_threads(threads: u32) -> ApiResult<()> {
    if !(1..=MAX_THREADS).contains(&threads) {
        return Err(ApiError::bad_request(format!(
            "threads {threads} must lie in 1..={MAX_THREADS}"
        )));
    }
    Ok(())
}

fn s(x: impl ToString) -> String {
    x.to_string()
}

/// Effective finisher steps of a recipe (0 when the era is dropped).
fn finisher_of(r: &RunRecipe) -> u32 {
    if r.eras.contains(&SimEra::RecentFinisher) {
        r.finisher_steps
    } else {
        0
    }
}

/// Final epoch of a recipe (deep-time epochs, then finisher steps).
fn final_epoch(r: &RunRecipe) -> u64 {
    r.deep_time_epochs() + u64::from(finisher_of(r))
}

/// Validates every field of `req` (but not the target store, which needs the file system).
pub fn validate_launch(req: &LaunchJobRequest) -> ApiResult<JobPlan> {
    validate_run_id(&req.run_id)?;
    if !PRESETS.contains(&req.preset.as_str()) {
        return Err(ApiError::bad_request(format!(
            "unknown preset '{}' (expected one of {})",
            req.preset,
            PRESETS.join(", ")
        )));
    }
    if !FACE_RES_CHOICES.contains(&req.face_res) {
        return Err(ApiError::bad_request(format!(
            "face_res {} is not one of {FACE_RES_CHOICES:?}",
            req.face_res
        )));
    }
    let deep_epochs = spec::deep_epochs(req.duration_myr, req.dt_myr)?;
    if req.finisher_steps > MAX_FINISHER_STEPS {
        return Err(ApiError::bad_request(format!(
            "finisher_steps {} exceeds {MAX_FINISHER_STEPS}",
            req.finisher_steps
        )));
    }
    check_threads(req.threads)?;
    let mut args = vec![
        s("v3"),
        s("run"),
        s("--preset"),
        req.preset.clone(),
        s("--seed"),
        req.seed.to_string(),
        s("--face-res"),
        req.face_res.to_string(),
        s("--duration-myr"),
        req.duration_myr.to_string(),
        s("--dt-myr"),
        req.dt_myr.to_string(),
        s("--finisher-steps"),
        req.finisher_steps.to_string(),
        s("--threads"),
        req.threads.to_string(),
    ];
    // Overrides are validated by building the exact recipe and tuple the child will build, so a
    // bad value is a 400 here instead of a failed job.
    let overrides = match &req.spec_overrides {
        Some(o) if !spec::entries(o)?.is_empty() => {
            let preset = PresetKind::from_name(&req.preset)?;
            let mut recipe = RunRecipe::new(preset, req.seed, req.face_res, req.duration_myr);
            recipe.dt_myr = req.dt_myr;
            recipe.finisher_steps = req.finisher_steps;
            if req.finisher_steps == 0 {
                recipe.eras.retain(|e| *e != SimEra::RecentFinisher);
            }
            spec::build_run(recipe, o)?;
            args.push(s("--spec-json"));
            args.push(serde_json::to_string(o).map_err(DeepTimeError::from)?);
            Some(o.clone())
        }
        _ => None,
    };
    Ok(JobPlan {
        kind: "launch",
        run_id: req.run_id.clone(),
        preset: req.preset.clone(),
        seed: req.seed,
        face_res: req.face_res,
        duration_myr: req.duration_myr,
        dt_myr: req.dt_myr,
        finisher_steps: req.finisher_steps,
        threads: req.threads,
        expected_epochs: deep_epochs.saturating_add(u64::from(req.finisher_steps)),
        args,
        source_run_id: None,
        fork_epoch: None,
        spec_overrides: overrides,
        fresh_store: true,
    })
}

/// Parses a `POST /api/v3/jobs` body: a JSON object with the [`LaunchJobRequest`] fields
/// (every non-`Option` field required, unknown fields refused).
pub fn parse_launch_body(body: &[u8]) -> ApiResult<LaunchJobRequest> {
    parse_body::<LaunchJobRequest>(body)
}

/// The fields of a checkpoint envelope the job planner needs (serde skips the state body).
#[derive(Deserialize)]
struct EnvelopePeek {
    recipe: RunRecipe,
    state: StatePeek,
}

#[derive(Deserialize)]
struct StatePeek {
    epoch: u64,
    deep_epoch: u64,
}

/// An existing coupled run store under `runs_root`.
struct SourceRun {
    dir: PathBuf,
    store: RunStore,
    checkpoints: Vec<u64>,
    complete: bool,
}

impl SourceRun {
    fn open(runs_root: &Path, run_id: &str) -> ApiResult<Self> {
        validate_run_id(run_id)?;
        let dir = runs_root.join(run_id);
        if !dir.join("checkpoints").is_dir() {
            return Err(ApiError::bad_request(format!(
                "run '{run_id}' is not a coupled run store with checkpoints (only runs written \
                 by deeptime-cli v3 run or v3 fork can be resumed or forked)"
            )));
        }
        let store = RunStore::create(&dir)?;
        let checkpoints = store.checkpoint_epochs()?;
        let Some(&latest) = checkpoints.last() else {
            return Err(ApiError::bad_request(format!(
                "run '{run_id}' has no checkpoint yet"
            )));
        };
        // Spec and body overrides travel in the checkpointed recipe; only a legacy store whose
        // recipe lacks them is refused.
        spec::check_resumable(&dir, &store, latest, "resume or fork")?;
        let complete = dir
            .join(FINAL_REPORT)
            .try_exists()
            .map_err(|e| ApiError::from(DeepTimeError::from(e)))?;
        Ok(Self {
            dir,
            store,
            checkpoints,
            complete,
        })
    }

    fn peek(&self, epoch: u64) -> ApiResult<EnvelopePeek> {
        let raw = self
            .store
            .container()
            .load_checkpoint(self.store.checkpoint_hash(epoch)?)?;
        let env: EnvelopePeek = serde_json::from_slice(&raw).map_err(DeepTimeError::from)?;
        if env.state.epoch != epoch {
            return Err(DeepTimeError::corrupt_archive(format!(
                "checkpoint {epoch} holds epoch {}",
                env.state.epoch
            ))
            .into());
        }
        Ok(env)
    }

    fn latest(&self) -> u64 {
        *self.checkpoints.last().unwrap_or(&0)
    }

    fn path_arg(&self) -> String {
        self.dir.display().to_string()
    }
}

/// The spec and body overrides a stored recipe carries, as the API object.
fn carried_overrides(r: &RunRecipe) -> ApiResult<Option<SpecOverrides>> {
    let Some(o) = &r.spec_overrides else {
        return Ok(None);
    };
    let map = o
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::Value::from(*v)))
        .collect();
    Ok(Some(spec::from_entries(map)?))
}

fn plan_from_recipe(
    kind: &'static str,
    run_id: &str,
    r: &RunRecipe,
    threads: u32,
    args: Vec<String>,
) -> ApiResult<JobPlan> {
    Ok(JobPlan {
        kind,
        run_id: run_id.to_string(),
        preset: r.preset.name().to_string(),
        seed: r.seed,
        face_res: r.face_res,
        duration_myr: r.duration_myr,
        dt_myr: r.dt_myr,
        finisher_steps: finisher_of(r),
        threads,
        expected_epochs: final_epoch(r),
        args,
        source_run_id: None,
        fork_epoch: None,
        spec_overrides: carried_overrides(r)?,
        fresh_store: true,
    })
}

/// Plans a `POST /api/v3/jobs/resume` (in-place resume or a longer `continue` branch).
fn plan_resume(runs_root: &Path, req: &ResumeJobRequest) -> ApiResult<JobPlan> {
    check_threads(req.threads)?;
    let src = SourceRun::open(runs_root, &req.run_id)?;
    let latest = src.peek(src.latest())?;
    let recipe = latest.recipe;
    let threads = req.threads.to_string();
    let target = match (req.extend_myr, req.target_duration_myr) {
        (None, None) => None,
        (Some(e), None) => {
            if !(e.is_finite() && e > 0.0) {
                return Err(ApiError::bad_request("extend_myr must be finite and > 0"));
            }
            Some(recipe.duration_myr + e)
        }
        (None, Some(t)) => Some(t),
        (Some(_), Some(_)) => {
            return Err(ApiError::bad_request(
                "give extend_myr or target_duration_myr, not both",
            ));
        }
    };
    let Some(target) = target else {
        if let Some(n) = &req.new_run_id {
            return Err(ApiError::bad_request(format!(
                "new_run_id '{n}' is only used with extend_myr or target_duration_myr (an \
                 in-place resume writes into '{}')",
                req.run_id
            )));
        }
        if src.complete {
            return Err(ApiError::bad_request(format!(
                "run '{}' already completed; pass extend_myr or target_duration_myr with \
                 new_run_id to continue it as a longer lineage branch",
                req.run_id
            )));
        }
        let args = vec![s("v3"), s("run"), s("--resume"), s("--threads"), threads];
        return Ok(JobPlan {
            fresh_store: false,
            ..plan_from_recipe("resume", &req.run_id, &recipe, req.threads, args)?
        });
    };
    if !(target.is_finite() && target > recipe.duration_myr) {
        return Err(ApiError::bad_request(format!(
            "target duration {target} Myr must exceed the run's {} Myr",
            recipe.duration_myr
        )));
    }
    spec::deep_epochs(target, recipe.dt_myr)?;
    let new_run_id = req.new_run_id.as_deref().ok_or_else(|| {
        ApiError::bad_request(
            "continuing with a longer duration writes a new lineage branch: give new_run_id",
        )
    })?;
    validate_run_id(new_run_id)?;
    if new_run_id == req.run_id {
        return Err(ApiError::bad_request("new_run_id must differ from run_id"));
    }
    // The last checkpoint before the recent finisher: deep time continues from there and the
    // finisher runs once, at the new present.
    let deep_end = recipe.deep_time_epochs();
    let epoch = *src
        .checkpoints
        .iter()
        .rev()
        .find(|e| **e <= deep_end)
        .ok_or_else(|| ApiError::bad_request("no checkpoint at or before the deep-time end"))?;
    let mut longer = recipe.clone();
    longer.duration_myr = target;
    let args = vec![
        s("v3"),
        s("fork"),
        s("--from-store"),
        src.path_arg(),
        s("--epoch"),
        epoch.to_string(),
        s("--duration-myr"),
        target.to_string(),
        s("--threads"),
        threads,
    ];
    Ok(JobPlan {
        source_run_id: Some(req.run_id.clone()),
        fork_epoch: Some(epoch),
        ..plan_from_recipe("continue", new_run_id, &longer, req.threads, args)?
    })
}

/// Plans a `POST /api/v3/jobs/fork`.
fn plan_fork(runs_root: &Path, req: &ForkJobRequest) -> ApiResult<JobPlan> {
    check_threads(req.threads)?;
    validate_run_id(&req.run_id)?;
    if req.run_id == req.source_run_id {
        return Err(ApiError::bad_request(
            "run_id must differ from source_run_id",
        ));
    }
    let src = SourceRun::open(runs_root, &req.source_run_id)?;
    if !src.checkpoints.contains(&req.epoch) {
        return Err(ApiError::bad_request(format!(
            "run '{}' has no checkpoint at epoch {} ({} checkpoints, epochs {}..={})",
            req.source_run_id,
            req.epoch,
            src.checkpoints.len(),
            src.checkpoints[0],
            src.latest()
        )));
    }
    let env = src.peek(req.epoch)?;
    let mut recipe = env.recipe;
    let mut args = vec![
        s("v3"),
        s("fork"),
        s("--from-store"),
        src.path_arg(),
        s("--epoch"),
        req.epoch.to_string(),
    ];
    if let Some(seed) = req.seed {
        recipe.seed = seed;
        args.extend([s("--seed"), seed.to_string()]);
    }
    if let Some(d) = req.duration_myr {
        spec::deep_epochs(d, recipe.dt_myr)?;
        recipe.duration_myr = d;
        args.extend([s("--duration-myr"), d.to_string()]);
    }
    if recipe.deep_time_epochs() < env.state.deep_epoch {
        return Err(ApiError::bad_request(format!(
            "fork duration {} Myr ends before the checkpoint's deep-time epoch {}",
            recipe.duration_myr, env.state.deep_epoch
        )));
    }
    if let Some(k) = req.solar_constant_scale {
        if !(k.is_finite() && k > 0.0) {
            return Err(ApiError::bad_request(
                "solar_constant_scale must be finite and > 0",
            ));
        }
        recipe.solar_constant_scale = k;
        args.extend([s("--solar-constant-scale"), k.to_string()]);
    }
    recipe.co2_override_ppm = req.co2_ppm;
    if let Some(c) = req.co2_ppm {
        if !(c.is_finite() && c > 0.0) {
            return Err(ApiError::bad_request("co2_ppm must be finite and > 0"));
        }
        args.extend([s("--co2-ppm"), c.to_string()]);
    }
    let tuple = recipe.build()?;
    if req.co2_ppm.is_some() && tuple.4.carbon.is_none() {
        return Err(ApiError::bad_request(format!(
            "co2_ppm needs a preset with an active carbon cycle; {} has none",
            recipe.preset.name()
        )));
    }
    args.extend([s("--threads"), req.threads.to_string()]);
    Ok(JobPlan {
        source_run_id: Some(req.source_run_id.clone()),
        fork_epoch: Some(req.epoch),
        ..plan_from_recipe("fork", &req.run_id, &recipe, req.threads, args)?
    })
}

/// One job's plan and the highest epoch Studio has seen it publish.
struct JobEntry {
    plan: JobPlan,
    /// Watermark so a manifest read that races the child's atomic publish never makes the
    /// reported progress step backwards.
    committed: AtomicU64,
}

/// Job table of an interactive Studio session: the launcher plus each job's plan.
pub struct JobService {
    launcher: Arc<ChildRunLauncher>,
    launches: Mutex<BTreeMap<ChildJobId, Arc<JobEntry>>>,
}

impl JobService {
    pub fn new(launcher: Arc<ChildRunLauncher>) -> Self {
        Self {
            launcher,
            launches: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn launcher(&self) -> &Arc<ChildRunLauncher> {
        &self.launcher
    }

    fn launches(&self) -> ApiResult<MutexGuard<'_, BTreeMap<ChildJobId, Arc<JobEntry>>>> {
        self.launches.lock().map_err(|_| {
            ApiError::from(DeepTimeError::executor_failure("job table mutex poisoned"))
        })
    }

    fn dto(&self, svc: &StudioStoreService, info: &ChildJobInfo, entry: &JobEntry) -> JobDto {
        let l = &entry.plan;
        let (status, exit_code, signal) = match info.status {
            ChildRunStatus::Running { .. } => ("running", None, None),
            ChildRunStatus::Exited { code: 0 } => ("completed", Some(0), None),
            ChildRunStatus::Exited { code } => ("failed", Some(code), None),
            ChildRunStatus::Cancelled => ("cancelled", None, None),
            ChildRunStatus::Signaled { signal } => ("signaled", None, Some(signal)),
        };
        let error_tail = matches!(status, "failed" | "signaled").then(|| {
            self.launcher
                .log_tail(info.id, ERROR_TAIL_BYTES)
                .unwrap_or_else(|e| format!("(log unavailable: {e})"))
        });
        // The store may not hold a manifest yet (the child is still building epoch 0) or may
        // be mid-publish; either way nothing is committed that Studio can read.
        let seen = svc.describe_run(&info.run_id).map_or(0, |r| r.latest_epoch);
        let committed_epochs = entry.committed.fetch_max(seen, Ordering::AcqRel).max(seen);
        // A record from another process (an earlier child of the same store) is not this job's.
        let (progress, progress_error) = match spec::read_progress(&info.store_dir) {
            Ok(Some(p)) if p.pid == info.pid => (Some(p), None),
            Ok(_) => (None, None),
            Err(e) => (None, Some(e.to_string())),
        };
        let p = progress.as_ref();
        JobDto {
            job_id: info.id.0,
            run_id: info.run_id.clone(),
            status: status.to_string(),
            exit_code,
            signal,
            pid: info.pid,
            preset: l.preset.clone(),
            seed: l.seed,
            face_res: l.face_res,
            duration_myr: l.duration_myr,
            dt_myr: l.dt_myr,
            finisher_steps: l.finisher_steps,
            threads: l.threads,
            expected_epochs: l.expected_epochs,
            committed_epochs,
            started_unix_s: info.started_unix_s,
            error_tail,
            kind: l.kind.to_string(),
            source_run_id: l.source_run_id.clone(),
            fork_epoch: l.fork_epoch,
            spec_overrides: l.spec_overrides.clone(),
            stage: p.map(|p| p.stage.clone()),
            permille: p.map(|p| p.permille),
            elapsed_s: p.map(|p| p.elapsed_s),
            eta_s: p.and_then(|p| p.eta_s),
            peak_rss_bytes: p.and_then(|p| p.peak_rss_bytes),
            progress_error,
        }
    }

    /// Every job launched through this service, oldest first.
    pub fn list(&self, svc: &StudioStoreService) -> ApiResult<JobsResponse> {
        let infos = self.launcher.list()?;
        let launches: BTreeMap<ChildJobId, Arc<JobEntry>> = self.launches()?.clone();
        let jobs = infos
            .iter()
            .filter_map(|i| launches.get(&i.id).map(|l| self.dto(svc, i, l)))
            .collect();
        Ok(JobsResponse {
            enabled: true,
            jobs,
        })
    }

    fn entry(&self, raw_id: &str) -> ApiResult<(ChildJobId, Arc<JobEntry>)> {
        let id = raw_id
            .parse::<u64>()
            .map(ChildJobId)
            .map_err(|_| ApiError::bad_request(format!("job id '{raw_id}' is not an integer")))?;
        let entry = self
            .launches()?
            .get(&id)
            .cloned()
            .ok_or_else(|| ApiError::with_status(404, format!("no job {raw_id}")))?;
        Ok((id, entry))
    }

    /// `GET /api/v3/jobs/{job_id}`.
    pub fn get(&self, svc: &StudioStoreService, raw_id: &str) -> ApiResult<JobDto> {
        let (id, entry) = self.entry(raw_id)?;
        let info = self.launcher.info(id)?;
        Ok(self.dto(svc, &info, &entry))
    }

    /// Checks the target store (and, for resume, that nothing else writes it) and spawns the
    /// child. The job table lock is held across the check and the spawn so two identical
    /// requests cannot both pass the check and race two children into one store.
    fn spawn(&self, svc: &StudioStoreService, plan: JobPlan) -> ApiResult<JobDto> {
        let mut launches = self.launches()?;
        let infos = self.launcher.list()?;
        if infos
            .iter()
            .any(|i| i.run_id == plan.run_id && !i.status.is_finished())
        {
            return Err(ApiError::bad_request(format!(
                "run '{}' already has a running job",
                plan.run_id
            )));
        }
        if plan.fresh_store {
            let dir = self.launcher.runs_root().join(&plan.run_id);
            for marker in ["manifest.json", "checkpoints"] {
                if dir
                    .join(marker)
                    .try_exists()
                    .map_err(|e| ApiError::from(DeepTimeError::from(e)))?
                {
                    return Err(ApiError::bad_request(format!(
                        "run '{}' already exists under runs_root ({marker} present); choose a \
                         new run id",
                        plan.run_id
                    )));
                }
            }
        }
        let id = self.launcher.launch(&plan.run_id, &plan.args)?;
        let entry = Arc::new(JobEntry {
            plan,
            committed: AtomicU64::new(0),
        });
        launches.insert(id, entry.clone());
        drop(launches);
        let info = self.launcher.info(id)?;
        Ok(self.dto(svc, &info, &entry))
    }

    /// Validates `req`, checks the target store is fresh and spawns the child.
    pub fn launch(&self, svc: &StudioStoreService, req: &LaunchJobRequest) -> ApiResult<JobDto> {
        self.spawn(svc, validate_launch(req)?)
    }

    /// `POST /api/v3/jobs` with a raw JSON body.
    pub fn launch_json(&self, svc: &StudioStoreService, body: &[u8]) -> ApiResult<JobDto> {
        let req = parse_launch_body(body)?;
        self.launch(svc, &req)
    }

    /// `POST /api/v3/jobs/resume`.
    pub fn resume(&self, svc: &StudioStoreService, req: &ResumeJobRequest) -> ApiResult<JobDto> {
        let plan = plan_resume(self.launcher.runs_root(), req)?;
        self.spawn(svc, plan)
    }

    /// `POST /api/v3/jobs/fork`.
    pub fn fork(&self, svc: &StudioStoreService, req: &ForkJobRequest) -> ApiResult<JobDto> {
        let plan = plan_fork(self.launcher.runs_root(), req)?;
        self.spawn(svc, plan)
    }

    /// `POST /api/v3/jobs/{job_id}/cancel`.
    pub fn cancel(&self, svc: &StudioStoreService, raw_id: &str) -> ApiResult<JobDto> {
        let (id, entry) = self.entry(raw_id)?;
        self.launcher.cancel(id)?;
        let info = self.launcher.info(id)?;
        Ok(self.dto(svc, &info, &entry))
    }
}
