// SPDX-License-Identifier: MPL-2.0
//! Isolated simulation child processes (Decision D-10, Round 2 P1-10 item 1).
//!
//! Studio never simulates in its own process. "Start a run" spawns `deeptime-cli` as a child
//! process that writes immutable epochs into a run store directory under `runs_root`; Studio
//! observes progress only by reading that store. A child that diverges, panics, aborts or is
//! killed for memory exhaustion ends as a status on its job record and cannot take Studio down.
//! Cancellation is a signal to the child.
//!
//! The launcher appends `--store <run dir>` to the configured arguments, so the child contract is
//! `<program> <args...> --store <runs_root>/<run_id>`.

use super::store::validate_run_id;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Launcher configuration.
#[derive(Clone, Debug)]
pub struct ChildRunLauncherConfig {
    /// Simulation executable (normally the `deeptime-cli` binary).
    pub program: PathBuf,
    /// Root under which each run gets its own store directory.
    pub runs_root: PathBuf,
    /// Directory for per-job child stdout/stderr logs (kept outside the stores so a container
    /// directory only ever holds what the format writes).
    pub log_dir: PathBuf,
}

/// Identifier of one launched child job (process-local, monotonic).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChildJobId(pub u64);

/// Lifecycle state of a child job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildRunStatus {
    Running {
        pid: u32,
    },
    /// The child exited on its own with this code.
    Exited {
        code: i32,
    },
    /// The child was terminated by a signal it did not receive from Studio (for example the
    /// kernel OOM killer or an abort).
    Signaled {
        signal: i32,
    },
    /// Studio cancelled the job.
    Cancelled,
}

impl ChildRunStatus {
    pub fn is_finished(&self) -> bool {
        !matches!(self, Self::Running { .. })
    }
}

/// Public view of one job.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildJobInfo {
    pub id: ChildJobId,
    pub run_id: String,
    pub pid: u32,
    pub store_dir: PathBuf,
    pub stdout_log: PathBuf,
    pub stderr_log: PathBuf,
    pub status: ChildRunStatus,
}

struct Job {
    info: ChildJobInfo,
    child: Child,
}

/// `SIGKILL`, the signal `Child::kill` delivers on Unix.
const SIGKILL: i32 = 9;

fn finished_status(status: ExitStatus) -> DeepTimeResult<ChildRunStatus> {
    if let Some(code) = status.code() {
        return Ok(ChildRunStatus::Exited { code });
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return Ok(ChildRunStatus::Signaled { signal });
        }
    }
    Err(DeepTimeError::executor_failure(format!(
        "child exit status {status:?} has neither an exit code nor a signal"
    )))
}

impl Job {
    /// Non-blocking status refresh (`try_wait` is a single `waitpid(WNOHANG)`).
    fn refresh(&mut self) -> DeepTimeResult<ChildRunStatus> {
        if let ChildRunStatus::Running { .. } = self.info.status
            && let Some(status) = self.child.try_wait()?
        {
            self.info.status = finished_status(status)?;
        }
        Ok(self.info.status)
    }
}

/// Spawns and tracks isolated simulation child processes.
pub struct ChildRunLauncher {
    config: ChildRunLauncherConfig,
    jobs: Mutex<BTreeMap<ChildJobId, Job>>,
    next_id: Mutex<u64>,
}

impl ChildRunLauncher {
    pub fn new(config: ChildRunLauncherConfig) -> DeepTimeResult<Self> {
        if !config.runs_root.is_dir() {
            return Err(DeepTimeError::invalid_config(format!(
                "runs_root {} is not a directory",
                config.runs_root.display()
            )));
        }
        fs::create_dir_all(&config.log_dir)?;
        Ok(Self {
            config,
            jobs: Mutex::new(BTreeMap::new()),
            next_id: Mutex::new(1),
        })
    }

    fn jobs(&self) -> DeepTimeResult<MutexGuard<'_, BTreeMap<ChildJobId, Job>>> {
        self.jobs
            .lock()
            .map_err(|_| DeepTimeError::executor_failure("launcher job table mutex poisoned"))
    }

    /// Spawns `<program> <args...> --store <runs_root>/<run_id>` with stdin closed and
    /// stdout/stderr captured to per-job log files. The spawn happens with no lock held.
    pub fn launch(&self, run_id: &str, args: &[String]) -> DeepTimeResult<ChildJobId> {
        validate_run_id(run_id)?;
        let store_dir = self.config.runs_root.join(run_id);
        fs::create_dir_all(&store_dir)?;
        let id = {
            let mut next = self
                .next_id
                .lock()
                .map_err(|_| DeepTimeError::executor_failure("launcher id mutex poisoned"))?;
            let id = ChildJobId(*next);
            *next += 1;
            id
        };
        let stdout_log = self
            .config
            .log_dir
            .join(format!("{run_id}.job{}.stdout.log", id.0));
        let stderr_log = self
            .config
            .log_dir
            .join(format!("{run_id}.job{}.stderr.log", id.0));
        let child = Command::new(&self.config.program)
            .args(args)
            .arg("--store")
            .arg(&store_dir)
            .stdin(Stdio::null())
            .stdout(File::create(&stdout_log)?)
            .stderr(File::create(&stderr_log)?)
            .spawn()
            .map_err(|e| {
                DeepTimeError::executor_failure(format!(
                    "failed to spawn {}: {e}",
                    self.config.program.display()
                ))
            })?;
        let pid = child.id();
        let info = ChildJobInfo {
            id,
            run_id: run_id.to_string(),
            pid,
            store_dir,
            stdout_log,
            stderr_log,
            status: ChildRunStatus::Running { pid },
        };
        self.jobs()?.insert(id, Job { info, child });
        Ok(id)
    }

    /// Current status of `id` (non-blocking).
    pub fn status(&self, id: ChildJobId) -> DeepTimeResult<ChildRunStatus> {
        let mut jobs = self.jobs()?;
        let job = jobs
            .get_mut(&id)
            .ok_or_else(|| DeepTimeError::invalid_config(format!("unknown child job {}", id.0)))?;
        job.refresh()
    }

    /// Every job with a refreshed status.
    pub fn list(&self) -> DeepTimeResult<Vec<ChildJobInfo>> {
        let mut jobs = self.jobs()?;
        let mut out = Vec::with_capacity(jobs.len());
        for job in jobs.values_mut() {
            job.refresh()?;
            out.push(job.info.clone());
        }
        Ok(out)
    }

    /// Cancels a running job by signalling the child and reaping it. Cancelling a finished job
    /// returns its final status unchanged.
    pub fn cancel(&self, id: ChildJobId) -> DeepTimeResult<ChildRunStatus> {
        let mut jobs = self.jobs()?;
        let job = jobs
            .get_mut(&id)
            .ok_or_else(|| DeepTimeError::invalid_config(format!("unknown child job {}", id.0)))?;
        if job.refresh()?.is_finished() {
            return Ok(job.info.status);
        }
        job.child.kill()?;
        // If the child exited on its own between the refresh and the signal, report how it
        // actually ended instead of claiming a cancellation.
        job.info.status = match finished_status(job.child.wait()?)? {
            ChildRunStatus::Signaled { signal: SIGKILL } => ChildRunStatus::Cancelled,
            other => other,
        };
        Ok(job.info.status)
    }

    /// Polls `id` until it finishes or `timeout` elapses, sleeping between polls with no lock
    /// held. Returns the last observed status (still `Running` on timeout).
    pub fn wait_timeout(
        &self,
        id: ChildJobId,
        timeout: Duration,
    ) -> DeepTimeResult<ChildRunStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.status(id)?;
            if status.is_finished() || Instant::now() >= deadline {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}
