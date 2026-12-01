// SPDX-License-Identifier: MPL-2.0
//! Read-only multi-run store service (Decision D-10, Round 2 P1-10 item 1).
//!
//! The run store is the only channel between a simulation and Studio. This service discovers v3
//! containers directly under `runs_root`, opens immutable epoch snapshots through
//! [`ContainerStore`], and keeps a bounded LRU cache of `Arc<ReadModel>` snapshots.
//!
//! Locking discipline: the cache mutex is held only for map bookkeeping. Disk reads, JSON
//! decoding, size estimation and every synthesis call run with no lock held.
//!
//! Budget semantics: a snapshot is *pinned* while any caller still holds its `Arc` (the cache
//! itself holds one reference). Unpinned snapshots are recomputable from disk and are evicted in
//! LRU order to make room. When pinned snapshots alone leave no room for a newly opened one,
//! the request fails with `ResourceBudgetExceeded`; nothing is silently dropped or truncated.

use deeptime_format::v3::{ContainerProfile, ContainerStore, FailureBundle};
use deeptime_model::{
    AnchoredHeader, CausalEvent, DeepTimeError, DeepTimeResult, FieldBuffer, FieldDesc,
    InteriorProfile, MaterialDef, PlanetId, ReadModel, StrataStack, StrataUnit,
};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Maximum byte length of a run identifier (one directory name under `runs_root`).
pub const MAX_RUN_ID_LEN: usize = 128;

/// Validates a run identifier taken from an untrusted request.
///
/// A run identifier names exactly one directory directly under `runs_root`. Only ASCII
/// letters, digits, `_`, `-` and `.` are accepted, and the first character may not be `.`, so
/// `.`, `..`, hidden entries, separators and percent-encoded sequences are all rejected before
/// any filesystem access.
pub fn validate_run_id(run_id: &str) -> DeepTimeResult<()> {
    if run_id.is_empty() || run_id.len() > MAX_RUN_ID_LEN {
        return Err(DeepTimeError::invalid_config(format!(
            "run id must be 1..={MAX_RUN_ID_LEN} bytes"
        )));
    }
    if run_id.starts_with('.') {
        return Err(DeepTimeError::invalid_config(
            "run id may not start with '.' (path traversal or hidden entry)",
        ));
    }
    if let Some(bad) = run_id
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        return Err(DeepTimeError::invalid_config(format!(
            "run id contains forbidden character {bad:?}"
        )));
    }
    Ok(())
}

/// Store service configuration.
#[derive(Clone, Debug)]
pub struct StudioStoreConfig {
    /// Directory whose immediate subdirectories are v3 containers.
    pub runs_root: PathBuf,
    /// Upper bound on the estimated bytes of all cached snapshots, pinned or not.
    pub max_cached_bytes: u64,
}

impl StudioStoreConfig {
    pub fn new(runs_root: impl Into<PathBuf>, max_cached_bytes: u64) -> Self {
        Self {
            runs_root: runs_root.into(),
            max_cached_bytes,
        }
    }
}

/// The subset of a v3 root manifest needed to list a container without decoding it.
#[derive(Deserialize)]
struct ManifestPeek {
    format_version: u32,
    profile: ContainerProfile,
    epoch: u64,
    planet_id: PlanetId,
}

/// One discovered container.
#[derive(Clone, Debug, PartialEq)]
pub struct RunListing {
    pub run_id: String,
    pub profile: ContainerProfile,
    pub latest_epoch: u64,
    /// Every published epoch, ascending (the latest root plus retained historical roots).
    pub epochs: Vec<u64>,
    pub latest_planet_id: PlanetId,
}

/// A directory under `runs_root` that is not a loadable v3 container, with the reason.
#[derive(Clone, Debug, PartialEq)]
pub struct RejectedEntry {
    pub name: String,
    pub reason: String,
}

/// Result of scanning `runs_root`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Discovery {
    pub runs: Vec<RunListing>,
    pub rejected: Vec<RejectedEntry>,
}

/// One persisted failure bundle, keyed by its content-addressed file stem.
#[derive(Debug, PartialEq)]
pub struct StoredFailure {
    pub bundle_id: String,
    pub bundle: FailureBundle,
}

/// Cache occupancy snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub cached_bytes: u64,
    pub pinned_bytes: u64,
    pub max_cached_bytes: u64,
}

struct Entry {
    model: Arc<ReadModel>,
    bytes: u64,
    last_used: u64,
}

impl Entry {
    fn pinned(&self) -> bool {
        Arc::strong_count(&self.model) > 1
    }
}

#[derive(Default)]
struct Lru {
    entries: HashMap<(String, u64), Entry>,
    total_bytes: u64,
    tick: u64,
}

impl Lru {
    fn touch(&mut self, key: &(String, u64)) -> Option<Arc<ReadModel>> {
        self.tick += 1;
        let tick = self.tick;
        self.entries.get_mut(key).map(|e| {
            e.last_used = tick;
            e.model.clone()
        })
    }

    /// Makes room for `bytes` by evicting unpinned entries in LRU order.
    fn reserve(&mut self, bytes: u64, budget: u64) -> DeepTimeResult<()> {
        if bytes > budget {
            return Err(DeepTimeError::budget_exceeded(format!(
                "snapshot needs {bytes} bytes but the configured cache budget is {budget} bytes"
            )));
        }
        while self.total_bytes + bytes > budget {
            let victim = self
                .entries
                .iter()
                .filter(|(_, e)| !e.pinned())
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());
            let Some(key) = victim else {
                let pinned: u64 = self.entries.values().map(|e| e.bytes).sum();
                return Err(DeepTimeError::budget_exceeded(format!(
                    "pinned snapshots hold {pinned} bytes; a further {bytes} bytes exceeds the \
                     configured cache budget of {budget} bytes"
                )));
            };
            if let Some(e) = self.entries.remove(&key) {
                self.total_bytes -= e.bytes;
            }
        }
        Ok(())
    }
}

/// Read-only multi-run viewer over a directory of v3 containers.
pub struct StudioStoreService {
    config: StudioStoreConfig,
    cache: Mutex<Lru>,
}

impl StudioStoreService {
    pub fn new(config: StudioStoreConfig) -> DeepTimeResult<Self> {
        let meta = fs::metadata(&config.runs_root).map_err(|e| {
            DeepTimeError::invalid_config(format!(
                "runs_root {} is not readable: {e}",
                config.runs_root.display()
            ))
        })?;
        if !meta.is_dir() {
            return Err(DeepTimeError::invalid_config(format!(
                "runs_root {} is not a directory",
                config.runs_root.display()
            )));
        }
        if config.max_cached_bytes == 0 {
            return Err(DeepTimeError::invalid_config(
                "max_cached_bytes must be > 0",
            ));
        }
        Ok(Self {
            config,
            cache: Mutex::new(Lru::default()),
        })
    }

    pub fn runs_root(&self) -> &Path {
        &self.config.runs_root
    }

    fn lock(&self) -> DeepTimeResult<MutexGuard<'_, Lru>> {
        self.cache
            .lock()
            .map_err(|_| DeepTimeError::executor_failure("snapshot cache mutex poisoned"))
    }

    /// Validated directory of `run_id` (it must exist).
    pub fn run_dir(&self, run_id: &str) -> DeepTimeResult<PathBuf> {
        validate_run_id(run_id)?;
        let dir = self.config.runs_root.join(run_id);
        match fs::metadata(&dir) {
            Ok(m) if m.is_dir() => Ok(dir),
            Ok(_) => Err(DeepTimeError::unknown_planet(run_id)),
            Err(e) if e.kind() == ErrorKind::NotFound => Err(DeepTimeError::unknown_planet(run_id)),
            Err(e) => Err(e.into()),
        }
    }

    /// Lists one container without decoding any blob.
    pub fn describe_run(&self, run_id: &str) -> DeepTimeResult<RunListing> {
        let dir = self.run_dir(run_id)?;
        peek_container(run_id, &dir)
    }

    /// Scans `runs_root` for v3 containers. Entries that are not loadable containers are
    /// reported in [`Discovery::rejected`] with the reason, never silently dropped.
    pub fn discover(&self) -> DeepTimeResult<Discovery> {
        let mut out = Discovery::default();
        for entry in fs::read_dir(&self.config.runs_root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir() {
                out.rejected.push(RejectedEntry {
                    name,
                    reason: "not a directory".to_string(),
                });
                continue;
            }
            if let Err(e) = validate_run_id(&name) {
                out.rejected.push(RejectedEntry {
                    name,
                    reason: e.message,
                });
                continue;
            }
            match peek_container(&name, &entry.path()) {
                Ok(run) => out.runs.push(run),
                Err(e) => out.rejected.push(RejectedEntry {
                    name,
                    reason: e.to_string(),
                }),
            }
        }
        out.runs.sort_by(|a, b| a.run_id.cmp(&b.run_id));
        out.rejected.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Opens (or returns the cached) immutable snapshot of `run_id` at exactly `epoch`.
    pub fn snapshot(&self, run_id: &str, epoch: u64) -> DeepTimeResult<Arc<ReadModel>> {
        validate_run_id(run_id)?;
        let key = (run_id.to_string(), epoch);
        if let Some(hit) = self.lock()?.touch(&key) {
            return Ok(hit);
        }
        // Miss: all I/O and decoding happens with no lock held.
        let listing = self.describe_run(run_id)?;
        if !listing.epochs.contains(&epoch) {
            return Err(DeepTimeError::unknown_planet(&format!(
                "{run_id} has no published epoch {epoch} (published: {:?})",
                listing.epochs
            )));
        }
        let store = ContainerStore::open(self.config.runs_root.join(run_id))?;
        let model = store.load_read_model(epoch)?;
        if model.epoch != epoch {
            return Err(DeepTimeError::corrupt_archive(format!(
                "{run_id}: requested epoch {epoch} but the snapshot is epoch {}",
                model.epoch
            )));
        }
        let bytes = estimate_read_model_bytes(&model);
        let model = Arc::new(model);

        let mut cache = self.lock()?;
        // Another request may have opened the same snapshot meanwhile; share it.
        if let Some(hit) = cache.touch(&key) {
            return Ok(hit);
        }
        cache.reserve(bytes, self.config.max_cached_bytes)?;
        cache.tick += 1;
        let tick = cache.tick;
        cache.total_bytes += bytes;
        cache.entries.insert(
            key,
            Entry {
                model: model.clone(),
                bytes,
                last_used: tick,
            },
        );
        Ok(model)
    }

    pub fn cache_stats(&self) -> DeepTimeResult<CacheStats> {
        let cache = self.lock()?;
        Ok(CacheStats {
            entries: cache.entries.len(),
            cached_bytes: cache.total_bytes,
            pinned_bytes: cache
                .entries
                .values()
                .filter(|e| e.pinned())
                .map(|e| e.bytes)
                .sum(),
            max_cached_bytes: self.config.max_cached_bytes,
        })
    }

    /// Reads every persisted failure bundle of `run_id`, verifying each content digest.
    pub fn failures(&self, run_id: &str) -> DeepTimeResult<Vec<StoredFailure>> {
        let dir = self.run_dir(run_id)?;
        let store = ContainerStore::open(&dir)?;
        let failures_dir = dir.join("failures");
        let entries = match fs::read_dir(&failures_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".json") else {
                return Err(DeepTimeError::corrupt_archive(format!(
                    "unexpected entry '{name}' in {run_id}/failures"
                )));
            };
            out.push(StoredFailure {
                bundle_id: stem.to_string(),
                bundle: store.read_failure_bundle(&path)?,
            });
        }
        out.sort_by(|a, b| a.bundle_id.cmp(&b.bundle_id));
        Ok(out)
    }
}

fn peek_container(run_id: &str, dir: &Path) -> DeepTimeResult<RunListing> {
    let manifest_path = dir.join("manifest.json");
    let bytes = match fs::read(&manifest_path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(DeepTimeError::unknown_planet(&format!(
                "{run_id} has no manifest.json (not a v3 container)"
            )));
        }
        Err(e) => return Err(e.into()),
    };
    let m: ManifestPeek = serde_json::from_slice(&bytes)?;
    if m.format_version != 3 {
        return Err(DeepTimeError::unsupported_version(format!(
            "{run_id}: container format version {}",
            m.format_version
        )));
    }
    let mut epochs = BTreeSet::from([m.epoch]);
    if m.profile == ContainerProfile::Run {
        match fs::read_dir(dir.join("epochs")) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry?.file_name().to_string_lossy().into_owned();
                    let epoch = name
                        .strip_prefix("epoch_")
                        .and_then(|s| s.strip_suffix(".json"))
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| {
                            DeepTimeError::corrupt_archive(format!(
                                "unexpected entry '{name}' in {run_id}/epochs"
                            ))
                        })?;
                    // Tolerate `epoch == m.epoch` because `ContainerStore::save()` retains
                    // `epochs/epoch_N.json` before atomically renaming `manifest.json` to N+1.
                    if epoch > m.epoch {
                        return Err(DeepTimeError::corrupt_archive(format!(
                            "{run_id}: historical epoch {epoch} is newer than the root epoch {}",
                            m.epoch
                        )));
                    }
                    epochs.insert(epoch);
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(RunListing {
        run_id: run_id.to_string(),
        profile: m.profile,
        latest_epoch: m.epoch,
        epochs: epochs.into_iter().collect(),
        latest_planet_id: m.planet_id,
    })
}

/// Deterministic estimate of the resident bytes of a decoded snapshot (dense planes are exact;
/// tables use their in-memory element sizes; JSON payloads use their encoded length).
pub fn estimate_read_model_bytes(m: &ReadModel) -> u64 {
    use std::mem::size_of;
    let planes: usize = m
        .fields
        .values()
        .map(|p| match &p.buffer {
            FieldBuffer::F32(v) => v.len() * 4,
            FieldBuffer::F64(v) => v.len() * 8,
            FieldBuffer::U16(v) => v.len() * 2,
            FieldBuffer::U32(v) => v.len() * 4,
        })
        .sum();
    let strata: usize = m
        .strata
        .iter()
        .map(|s| size_of::<StrataStack>() + s.units.len() * size_of::<StrataUnit>())
        .sum();
    let json_len = |v: &serde_json::Value| serde_json::to_vec(v).map_or(0, |b| b.len());
    let payloads: usize = m.anchored_payloads.values().map(json_len).sum();
    let events: usize = m
        .events
        .iter()
        .map(|e| size_of::<CausalEvent>() + e.kind.len() + json_len(&e.payload))
        .sum();
    let catalogs = m.field_catalog.fields.len() * size_of::<FieldDesc>()
        + m.material_catalog.materials.len() * size_of::<MaterialDef>();
    let total = size_of::<ReadModel>()
        + planes
        + strata
        + m.interior.len() * size_of::<InteriorProfile>()
        + m.anchored_headers.len() * size_of::<AnchoredHeader>()
        + payloads
        + events
        + catalogs;
    total as u64
}
