// SPDX-License-Identifier: MPL-2.0
//! Interactive run launching for Studio (Decision D-10, Round 2 P1-10 item 1).
//!
//! [`JobService`] validates a [`LaunchJobRequest`] strictly, turns it into the exact
//! `deeptime-cli v3 run` argument list and hands it to [`ChildRunLauncher`], which runs the
//! simulation in an isolated child process writing into `<runs_root>/<run_id>`. Studio itself
//! never simulates: progress is observed only by reading the run store, so a job's
//! `committed_epochs` is the latest epoch the child has published.

use super::api::{ApiError, ApiResult, ApiType, JobDto, JobsResponse, LaunchJobRequest};
use super::launcher::{ChildJobId, ChildJobInfo, ChildRunLauncher, ChildRunStatus};
use super::store::{StudioStoreService, validate_run_id};
use deeptime_model::DeepTimeError;
use serde_json::Value;
use std::collections::BTreeMap;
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
/// Tolerance on `duration_myr / dt_myr` being an integer (same as `RunRecipe::validate`).
const EPOCH_RATIO_TOLERANCE: f64 = 1e-9;

/// A validated launch: the request, its epoch count and the child argument list.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedLaunch {
    pub request: LaunchJobRequest,
    pub expected_epochs: u64,
    /// Arguments before the launcher's `--store <dir>`.
    pub args: Vec<String>,
}

/// Validates every field of `req` (but not the target store, which needs the file system).
pub fn validate_launch(req: &LaunchJobRequest) -> ApiResult<ValidatedLaunch> {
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
    if !(req.duration_myr.is_finite() && req.duration_myr > 0.0) {
        return Err(ApiError::bad_request("duration_myr must be finite and > 0"));
    }
    if !(req.dt_myr.is_finite() && req.dt_myr > 0.0) {
        return Err(ApiError::bad_request("dt_myr must be finite and > 0"));
    }
    let ratio = req.duration_myr / req.dt_myr;
    if !ratio.is_finite()
        || ratio.round() < 1.0
        || (ratio - ratio.round()).abs() > EPOCH_RATIO_TOLERANCE
        || ratio.round() >= u64::MAX as f64
    {
        return Err(ApiError::bad_request(format!(
            "duration_myr / dt_myr = {} / {} must be a positive integer number of epochs",
            req.duration_myr, req.dt_myr
        )));
    }
    if req.finisher_steps > MAX_FINISHER_STEPS {
        return Err(ApiError::bad_request(format!(
            "finisher_steps {} exceeds {MAX_FINISHER_STEPS}",
            req.finisher_steps
        )));
    }
    if !(1..=MAX_THREADS).contains(&req.threads) {
        return Err(ApiError::bad_request(format!(
            "threads {} must lie in 1..={MAX_THREADS}",
            req.threads
        )));
    }
    let deep_epochs = ratio.round() as u64;
    let expected_epochs = deep_epochs.saturating_add(u64::from(req.finisher_steps));
    let args = [
        "v3".to_string(),
        "run".to_string(),
        "--preset".to_string(),
        req.preset.clone(),
        "--seed".to_string(),
        req.seed.to_string(),
        "--face-res".to_string(),
        req.face_res.to_string(),
        "--duration-myr".to_string(),
        req.duration_myr.to_string(),
        "--dt-myr".to_string(),
        req.dt_myr.to_string(),
        "--finisher-steps".to_string(),
        req.finisher_steps.to_string(),
        "--threads".to_string(),
        req.threads.to_string(),
    ]
    .to_vec();
    Ok(ValidatedLaunch {
        request: req.clone(),
        expected_epochs,
        args,
    })
}

/// Parses a `POST /api/v3/jobs` body: a JSON object with exactly the [`LaunchJobRequest`]
/// fields (a typo must never fall back to a default).
pub fn parse_launch_body(body: &[u8]) -> ApiResult<LaunchJobRequest> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| ApiError::bad_request(format!("request body is not valid JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| ApiError::bad_request("request body must be a JSON object"))?;
    let allowed: Vec<&str> = LaunchJobRequest::FIELDS.iter().map(|(k, _)| *k).collect();
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(ApiError::bad_request(format!(
            "unknown field '{k}' (allowed: {})",
            allowed.join(", ")
        )));
    }
    if let Some(k) = allowed.iter().find(|k| !obj.contains_key(**k)) {
        return Err(ApiError::bad_request(format!(
            "missing required field '{k}'"
        )));
    }
    serde_json::from_value(v).map_err(|e| ApiError::bad_request(format!("invalid field: {e}")))
}

/// One job's launch request and the highest epoch Studio has seen it publish.
struct JobEntry {
    launch: ValidatedLaunch,
    /// Watermark so a manifest read that races the child's atomic publish never makes the
    /// reported progress step backwards.
    committed: AtomicU64,
}

/// Job table of an interactive Studio session: the launcher plus each job's launch request.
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
        let l = &entry.launch;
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
        let r = &l.request;
        JobDto {
            job_id: info.id.0,
            run_id: info.run_id.clone(),
            status: status.to_string(),
            exit_code,
            signal,
            pid: info.pid,
            preset: r.preset.clone(),
            seed: r.seed,
            face_res: r.face_res,
            duration_myr: r.duration_myr,
            dt_myr: r.dt_myr,
            finisher_steps: r.finisher_steps,
            threads: r.threads,
            expected_epochs: l.expected_epochs,
            committed_epochs,
            started_unix_s: info.started_unix_s,
            error_tail,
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

    /// Validates `req`, checks the target store is fresh and spawns the child.
    pub fn launch(&self, svc: &StudioStoreService, req: &LaunchJobRequest) -> ApiResult<JobDto> {
        let v = validate_launch(req)?;
        // Held across the check and the spawn so two identical requests cannot both pass the
        // freshness check and race two children into one store.
        let mut launches = self.launches()?;
        let infos = self.launcher.list()?;
        if infos
            .iter()
            .any(|i| i.run_id == req.run_id && !i.status.is_finished())
        {
            return Err(ApiError::bad_request(format!(
                "run '{}' already has a running job",
                req.run_id
            )));
        }
        let dir = self.launcher.runs_root().join(&req.run_id);
        for marker in ["manifest.json", "checkpoints"] {
            if dir
                .join(marker)
                .try_exists()
                .map_err(|e| ApiError::from(DeepTimeError::from(e)))?
            {
                return Err(ApiError::bad_request(format!(
                    "run '{}' already exists under runs_root ({marker} present); choose a new \
                     run id",
                    req.run_id
                )));
            }
        }
        let id = self.launcher.launch(&req.run_id, &v.args)?;
        let entry = Arc::new(JobEntry {
            launch: v,
            committed: AtomicU64::new(0),
        });
        launches.insert(id, entry.clone());
        drop(launches);
        let info = self.launcher.info(id)?;
        Ok(self.dto(svc, &info, &entry))
    }

    /// `POST /api/v3/jobs` with a raw JSON body.
    pub fn launch_json(&self, svc: &StudioStoreService, body: &[u8]) -> ApiResult<JobDto> {
        let req = parse_launch_body(body)?;
        self.launch(svc, &req)
    }

    /// `POST /api/v3/jobs/{job_id}/cancel`.
    pub fn cancel(&self, svc: &StudioStoreService, raw_id: &str) -> ApiResult<JobDto> {
        let id = raw_id
            .parse::<u64>()
            .map(ChildJobId)
            .map_err(|_| ApiError::bad_request(format!("job id '{raw_id}' is not an integer")))?;
        let entry = self
            .launches()?
            .get(&id)
            .cloned()
            .ok_or_else(|| ApiError::with_status(404, format!("no job {raw_id}")))?;
        self.launcher.cancel(id)?;
        let info = self.launcher.info(id)?;
        Ok(self.dto(svc, &info, &entry))
    }
}
