// SPDX-License-Identifier: MPL-2.0
//! Single Tier 1 observability & forensics sink shared by CLI, Studio, C FFI, and Minecraft
//! plugin (Round 2 P0-4).

use crate::hash::ContentHash;
use crate::ids::{RunId, SimEra};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressUpdate {
    pub run_id: RunId,
    pub era: SimEra,
    pub epoch: u64,
    pub total_epochs: u64,
    pub sim_time_s: f64,
    pub stage: String,
    pub fraction: f32,
}

/// Per-stage output digest enabling mechanical bisection to first divergent `(epoch, stage, field)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageDigest {
    pub epoch: u64,
    pub era: SimEra,
    pub stage: String,
    pub field_name: String,
    pub output_hash: ContentHash,
}

/// Conservation check entry emitted by the scheduler at epoch commit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConservationRecord {
    pub epoch: u64,
    pub stage: String,
    pub budget_name: String,
    pub before_si: f64,
    pub after_si: f64,
    pub expected_delta_si: f64,
    pub residual_abs: f64,
    pub residual_rel: f64,
    pub tolerance_rel: f64,
    pub passed: bool,
}

/// Per-epoch scalar metric + resource attribution sample.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub epoch: u64,
    pub stage: String,
    pub metric: String,
    pub value: f64,
    pub unit: String,
}

/// Header for an automatic forensic Failure Bundle written when a stage fails explicitly (D-04).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FailureBundleHeader {
    pub run_id: RunId,
    pub last_accepted_epoch: u64,
    pub failing_epoch: u64,
    pub failing_stage: String,
    pub error_message: String,
    pub baseline_hash: ContentHash,
    pub offending_cells: Vec<u32>,
    pub replay_command: String,
}

/// Observer sink implemented by CLI, Studio, C FFI, and Minecraft plugin.
pub trait Observer: Send + Sync {
    fn on_progress(&self, _update: &ProgressUpdate) {}
    fn on_stage_digest(&self, _digest: &StageDigest) {}
    fn on_conservation(&self, _record: &ConservationRecord) {}
    fn on_metric(&self, _sample: &MetricSample) {}
    fn on_failure_bundle(&self, _bundle: &FailureBundleHeader) {}
    fn on_log(&self, _level: LogLevel, _stage: &str, _message: &str) {}
}

#[derive(Default)]
pub struct NoopObserver;

impl Observer for NoopObserver {}

/// In-memory thread-safe observer used by tests and stage bisection harnesses.
#[derive(Default)]
pub struct RecordingObserver {
    pub digests: Mutex<Vec<StageDigest>>,
    pub conservation: Mutex<Vec<ConservationRecord>>,
    pub metrics: Mutex<Vec<MetricSample>>,
    pub failures: Mutex<Vec<FailureBundleHeader>>,
}

impl Observer for RecordingObserver {
    fn on_stage_digest(&self, digest: &StageDigest) {
        if let Ok(mut g) = self.digests.lock() {
            g.push(digest.clone());
        }
    }

    fn on_conservation(&self, record: &ConservationRecord) {
        if let Ok(mut g) = self.conservation.lock() {
            g.push(record.clone());
        }
    }

    fn on_metric(&self, sample: &MetricSample) {
        if let Ok(mut g) = self.metrics.lock() {
            g.push(sample.clone());
        }
    }

    fn on_failure_bundle(&self, bundle: &FailureBundleHeader) {
        if let Ok(mut g) = self.failures.lock() {
            g.push(bundle.clone());
        }
    }
}
