// SPDX-License-Identifier: MPL-2.0
//! Foreign callers share an explicit registry handle. A retained Arc keeps an
//! in-flight call alive when another caller closes that registry.
use super::PlanetRegistry;
use deeptime_format::v3::ContainerStore;
use deeptime_live::{LiveBaseline, LiveDynamicsEngine, LiveGridSpec, TracerSpec};
use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetGenerationKey, Realization};
use deeptime_synth::v3::WorldProjection;
use mic_native_rt::snapshot::SnapshotCell;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
};

static REGISTRIES: LazyLock<SnapshotCell<BTreeMap<u64, Arc<PlanetRegistry>>>> =
    LazyLock::new(|| SnapshotCell::new(BTreeMap::new()));
static NEXT: Mutex<u64> = Mutex::new(1);

pub(super) fn create(limit: usize) -> DeepTimeResult<u64> {
    let mut next = NEXT
        .lock()
        .map_err(|_| DeepTimeError::executor_failure("registry handles poisoned"))?;
    let id = *next;
    *next = id
        .checked_add(1)
        .ok_or_else(|| DeepTimeError::budget_exceeded("registry handles exhausted"))?;
    let mut map = (*REGISTRIES.load_full()).clone();
    map.insert(id, Arc::new(PlanetRegistry::new(limit)));
    REGISTRIES.publish(map);
    Ok(id)
}

pub(super) fn get(id: u64) -> DeepTimeResult<Arc<PlanetRegistry>> {
    REGISTRIES
        .load()
        .get(&id)
        .cloned()
        .ok_or_else(|| DeepTimeError::unknown_planet("closed or unknown registry handle"))
}

pub(super) fn close(id: u64) -> DeepTimeResult<()> {
    let _guard = NEXT
        .lock()
        .map_err(|_| DeepTimeError::executor_failure("registry handles poisoned"))?;
    let mut map = (*REGISTRIES.load_full()).clone();
    map.remove(&id)
        .ok_or_else(|| DeepTimeError::unknown_planet("closed or unknown registry handle"))?;
    REGISTRIES.publish(map);
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
enum OverlaySource {
    ReadModel {
        resolution: u32,
        tracers: Vec<TracerSpec>,
    },
    Checkpoint {
        path: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadConfig {
    archive: PathBuf,
    epoch: u64,
    realization: Realization,
    overlay: OverlaySource,
}

pub(super) fn register(id: u64, key: PlanetGenerationKey, config: &str) -> DeepTimeResult<u64> {
    let registry = get(id)?;
    let cfg: LoadConfig =
        serde_json::from_str(config).map_err(|e| DeepTimeError::invalid_config(e.to_string()))?;
    registry.register_with(key, || {
        let model = Arc::new(ContainerStore::open(cfg.archive)?.load_read_model(cfg.epoch)?);
        let projection = WorldProjection::new(cfg.realization, model.body_params.radius_m)?;
        let engine = match cfg.overlay {
            OverlaySource::ReadModel {
                resolution,
                tracers,
            } => LiveDynamicsEngine::new(
                LiveBaseline::from_read_model(
                    &model,
                    model.compute_planet_id(),
                    LiveGridSpec::new(resolution)?,
                )?,
                tracers,
            )?,
            OverlaySource::Checkpoint { path } => {
                LiveDynamicsEngine::from_bytes(&std::fs::read(path)?)?
            }
        };
        Ok((model, projection, engine))
    })
}
