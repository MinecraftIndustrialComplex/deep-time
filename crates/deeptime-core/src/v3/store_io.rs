// SPDX-License-Identifier: MPL-2.0
//! Run container I/O: immutable milestone `ReadModel`s, checkpoint envelopes (bit-exact resume),
//! fork-from-checkpoint, and persisted failure bundles, all through
//! `deeptime_format::v3::ContainerStore`.

use super::engine::{CoupledEngine, ForkOverrides, MilestoneRecord};
use super::presets::RunRecipe;
use super::state::CoupledState;
use deeptime_format::v3::{ContainerProfile, ContainerStore, FailureBundle};
use deeptime_model::{
    ContentHash, DeepTimeError, DeepTimeResult, FailureBundleHeader, MetricSample, Observer,
    PlanetId, ReadModel, RunId,
};
use deeptime_runtime::{ConservationLedger, Executor, StateHashLedger};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Current checkpoint envelope version.
pub const CHECKPOINT_VERSION: u32 = 1;

/// Everything needed to resume a run bit-identically.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointEnvelope {
    pub version: u32,
    pub recipe: RunRecipe,
    pub run_id: RunId,
    pub state: CoupledState,
    pub hashes: StateHashLedger,
    pub conservation: ConservationLedger,
    pub metrics: Vec<MetricSample>,
    pub milestones: Vec<MilestoneRecord>,
}

/// A run container directory (`run` profile).
#[derive(Clone, Debug)]
pub struct RunStore {
    root: PathBuf,
    store: ContainerStore,
}

impl RunStore {
    /// Creates (or reopens) the container directory.
    pub fn create(root: impl AsRef<Path>) -> DeepTimeResult<Self> {
        let root = root.as_ref().to_owned();
        let store = ContainerStore::create(&root)?;
        Ok(Self { root, store })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn container(&self) -> &ContainerStore {
        &self.store
    }

    pub fn save_read_model(&self, model: &ReadModel) -> DeepTimeResult<PlanetId> {
        self.store.save_read_model(ContainerProfile::Run, model)
    }

    pub fn load_read_model(&self, epoch: u64) -> DeepTimeResult<ReadModel> {
        self.store.load_read_model(epoch)
    }

    pub fn save_checkpoint(&self, env: &CheckpointEnvelope) -> DeepTimeResult<ContentHash> {
        let bytes = serde_json::to_vec(env)?;
        // Reject lossy encodings (non-finite floats) before they become a resume point.
        let back: CheckpointEnvelope = serde_json::from_slice(&bytes)?;
        if serde_json::to_vec(&back)? != bytes {
            return Err(DeepTimeError::invalid_config(
                "checkpoint state is not losslessly representable",
            ));
        }
        self.store.save_checkpoint(env.state.epoch, &bytes)
    }

    /// Content hash of the checkpoint published for `epoch`.
    pub fn checkpoint_hash(&self, epoch: u64) -> DeepTimeResult<ContentHash> {
        let path = self
            .root
            .join("checkpoints")
            .join(format!("epoch_{epoch}.json"));
        let bytes = std::fs::read(&path).map_err(|e| {
            DeepTimeError::invalid_config(format!("no checkpoint for epoch {epoch}: {e}"))
        })?;
        let v: serde_json::Value = serde_json::from_slice(&bytes)?;
        let hex = v.get("sha256").and_then(|h| h.as_str()).ok_or_else(|| {
            DeepTimeError::corrupt_archive(format!(
                "checkpoint reference {} lacks sha256",
                path.display()
            ))
        })?;
        ContentHash::from_hex(hex).map_err(DeepTimeError::corrupt_archive)
    }

    pub fn load_checkpoint(&self, epoch: u64) -> DeepTimeResult<CheckpointEnvelope> {
        let raw = self.store.load_checkpoint(self.checkpoint_hash(epoch)?)?;
        let env: CheckpointEnvelope = serde_json::from_slice(&raw)?;
        if env.version != CHECKPOINT_VERSION {
            return Err(DeepTimeError::unsupported_version(format!(
                "checkpoint envelope version {}",
                env.version
            )));
        }
        if env.state.epoch != epoch {
            return Err(DeepTimeError::corrupt_archive(
                "checkpoint epoch does not match its reference",
            ));
        }
        Ok(env)
    }

    /// Epochs that have a published checkpoint, ascending.
    pub fn checkpoint_epochs(&self) -> DeepTimeResult<Vec<u64>> {
        let dir = self.root.join("checkpoints");
        let mut out = Vec::new();
        if !dir.try_exists()? {
            return Ok(out);
        }
        for e in std::fs::read_dir(dir)? {
            let name = e?.file_name();
            let name = name.to_string_lossy();
            if let Some(k) = name
                .strip_prefix("epoch_")
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                out.push(k);
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    pub fn persist_failure(
        &self,
        header: &FailureBundleHeader,
        payload: &serde_json::Value,
    ) -> DeepTimeResult<PathBuf> {
        self.store.write_failure_bundle(header, payload)
    }

    pub fn read_failure(&self, path: impl AsRef<Path>) -> DeepTimeResult<FailureBundle> {
        self.store.read_failure_bundle(path)
    }

    /// Paths of every persisted failure bundle, sorted.
    pub fn failure_bundles(&self) -> DeepTimeResult<Vec<PathBuf>> {
        let dir = self.root.join("failures");
        let mut out = Vec::new();
        if !dir.try_exists()? {
            return Ok(out);
        }
        for e in std::fs::read_dir(dir)? {
            out.push(e?.path());
        }
        out.sort();
        Ok(out)
    }
}

/// Forks a new independent run (new `RunId`) from the checkpoint of `source` at `epoch`, with
/// explicit overrides, publishing into `dest`.
pub fn fork_run<E: Executor>(
    source: &RunStore,
    epoch: u64,
    dest: RunStore,
    overrides: ForkOverrides,
    executor: E,
    observer: Arc<dyn Observer>,
) -> DeepTimeResult<CoupledEngine<E>> {
    CoupledEngine::fork(source, epoch, dest, overrides, executor, observer)
}
