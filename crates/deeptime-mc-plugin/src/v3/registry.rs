// SPDX-License-Identifier: MPL-2.0
use super::mnc1::PinnedPalette;
use deeptime_live::overlay::LiveEdge;
use deeptime_live::{LiveCommand, LiveDynamicsEngine, LiveOverlaySnapshot};
use deeptime_model::{
    DeepTimeError, DeepTimeResult, FieldBuffer, PlanetGenerationKey, PlanetView, ReadModel,
};
use deeptime_synth::v3::{MaterialEvaluator, WorldProjection};
use mic_native_rt::snapshot::SnapshotCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    Generating,
    Committed,
    Unloaded,
}

#[derive(Clone)]
pub struct LeasedPlanetView {
    pub model: Arc<ReadModel>,
    pub evaluator: Arc<MaterialEvaluator>,
    pub overlay: Arc<LiveOverlaySnapshot>,
    pub pin: PlanetView,
    pub palette: Option<Arc<PinnedPalette>>,
    /// Bytes of live checkpoint data captured for rollback in this publication.
    pub rollback_bytes: usize,
}

#[derive(Clone)]
struct Publication {
    rollback_bytes: usize,
    overlay: Arc<LiveOverlaySnapshot>,
    palette: Option<Arc<PinnedPalette>>,
}

struct Writer {
    engine: LiveDynamicsEngine,
    overlays: Vec<(Weak<LiveOverlaySnapshot>, usize)>,
    palettes: Vec<(Weak<PinnedPalette>, usize)>,
    // Pending commands own their payload until their effective day. Thermal pulses can
    // outlive that day, so reserve their data separately in the published snapshot.
    pending: Vec<(u64, usize)>,
    unloaded: bool,
}

impl Writer {
    /// Bytes still pinned by this generation: every overlay and palette that a
    /// lease or the current publication still holds, plus queued command payloads.
    fn reserved(&mut self) -> usize {
        self.overlays.retain(|(v, _)| v.strong_count() != 0);
        self.palettes.retain(|(v, _)| v.strong_count() != 0);
        self.overlays
            .iter()
            .map(|(_, n)| *n)
            .chain(self.palettes.iter().map(|(_, n)| *n))
            .chain(self.pending.iter().map(|(_, n)| *n))
            .fold(0, usize::saturating_add)
    }
}

/// Timekeeper tokens stay below `i64::MAX` so Java can hold them in a `long`.
static NEXT_TIMEKEEPER: AtomicU64 = AtomicU64::new(1);

struct Planet {
    timekeeper: u64,
    evaluator: Arc<MaterialEvaluator>,
    writer: Mutex<Writer>,
    published: SnapshotCell<Publication>,
    fixed_bytes: usize,
}

#[derive(Clone)]
enum Entry {
    Generating,
    Committed(Arc<Planet>),
    Unloaded,
}

/// Admission and publication charge estimated resident generation bytes, including
/// old overlay and palette allocations still retained by leases. The configured
/// cap covers persistent data. Codec scratch space and allocator overhead are separate.
pub struct PlanetRegistry {
    pub max_bytes_per_planet: usize,
    entries: SnapshotCell<BTreeMap<PlanetGenerationKey, Entry>>,
    edits: Mutex<()>,
}

fn poisoned<T>(_: std::sync::PoisonError<T>) -> DeepTimeError {
    DeepTimeError::executor_failure("planet writer lock poisoned")
}

fn missing(key: &PlanetGenerationKey) -> DeepTimeError {
    DeepTimeError::unknown_planet(&format!(
        "{}/{}/{}",
        key.save_id, key.dimension_id, key.generation
    ))
}

fn vec_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity() * size_of::<T>()
}

// Capacity accounting for the large typed arrays. Charge variable metadata at its
// serialized size plus in-memory record storage and the duplicated catalog indexes.
fn fixed_bytes(model: &ReadModel, engine: &LiveDynamicsEngine) -> DeepTimeResult<usize> {
    let mut n = size_of::<Planet>() + size_of::<ReadModel>() + size_of::<MaterialEvaluator>();
    for plane in model.fields.values() {
        n += size_of_val(plane)
            + match &plane.buffer {
                FieldBuffer::F32(v) => vec_bytes(v),
                FieldBuffer::F64(v) => vec_bytes(v),
                FieldBuffer::U16(v) => vec_bytes(v),
                FieldBuffer::U32(v) => vec_bytes(v),
            };
    }
    n += vec_bytes(&model.strata)
        + model
            .strata
            .iter()
            .map(|s| vec_bytes(&s.units))
            .sum::<usize>()
        + vec_bytes(&model.interior)
        + vec_bytes(&model.anchored_headers)
        + vec_bytes(&model.events)
        + vec_bytes(&model.provinces.nodes)
        + vec_bytes(&model.provinces.edges);
    n += 2 * serde_json::to_vec(&(
        &model.material_catalog,
        &model.field_catalog,
        &model.spec,
        &model.anchored_headers,
        &model.anchored_payloads,
        &model.events,
        &model.provinces,
    ))?
    .len();
    // Checkpoints include the baseline, tracer arrays and pending commands. Derived
    // topology has three bases, two scalar tables, two edges per cell; the engine also
    // owns three derived cell tables and one edge flux per edge.
    n += engine.to_bytes().len()
        + engine.grid().cell_count()
            * (3 * size_of::<[f64; 3]>() + 7 * size_of::<f64>() + 2 * size_of::<LiveEdge>());
    Ok(n)
}

/// Rejects a change whose estimated resident bytes (the sum of `parts`) exceed the
/// per-planet cap. Nothing pinned is ever evicted to make room: the caller gets
/// RESOURCE_BUDGET_EXCEEDED and the generation keeps its previous publication.
/// A sum that overflows `usize` is over every budget.
fn check_budget(limit: usize, parts: &[usize]) -> DeepTimeResult<()> {
    match parts.iter().try_fold(0usize, |sum, &n| sum.checked_add(n)) {
        Some(needed) if needed <= limit => Ok(()),
        Some(needed) => Err(DeepTimeError::budget_exceeded(format!(
            "planet needs {needed} bytes, configured limit is {limit}"
        ))),
        None => Err(DeepTimeError::budget_exceeded(format!(
            "planet byte estimate overflows usize, configured limit is {limit}"
        ))),
    }
}

fn overlay_bytes(snapshot: &LiveOverlaySnapshot) -> usize {
    size_of_val(snapshot)
        + snapshot.approx_bytes()
        + snapshot
            .tracers
            .iter()
            .map(|t| size_of_val(t) + t.name.capacity())
            .sum::<usize>()
}

impl PlanetRegistry {
    pub fn new(max_bytes_per_planet: usize) -> Self {
        Self {
            max_bytes_per_planet,
            entries: SnapshotCell::new(BTreeMap::new()),
            edits: Mutex::new(()),
        }
    }

    fn edit(
        &self,
        f: impl FnOnce(&mut BTreeMap<PlanetGenerationKey, Entry>) -> DeepTimeResult<()>,
    ) -> DeepTimeResult<()> {
        let _lock = self.edits.lock().map_err(poisoned)?;
        let mut entries = (*self.entries.load_full()).clone();
        f(&mut entries)?;
        self.entries.publish(entries);
        Ok(())
    }

    pub fn lifecycle(&self, key: &PlanetGenerationKey) -> DeepTimeResult<Lifecycle> {
        match self.entries.load().get(key) {
            Some(Entry::Generating) => Ok(Lifecycle::Generating),
            Some(Entry::Committed(_)) => Ok(Lifecycle::Committed),
            Some(Entry::Unloaded) => Ok(Lifecycle::Unloaded),
            None => Err(missing(key)),
        }
    }

    fn planet(&self, key: &PlanetGenerationKey) -> DeepTimeResult<Arc<Planet>> {
        match self.entries.load().get(key) {
            Some(Entry::Committed(p)) => Ok(Arc::clone(p)),
            Some(Entry::Generating) => Err(DeepTimeError::invalid_config(
                "planet generation in progress",
            )),
            _ => Err(missing(key)),
        }
    }

    /// Commit one generation and return its foreign timekeeper token.
    pub fn register_planet(
        &self,
        key: PlanetGenerationKey,
        model: Arc<ReadModel>,
        projection: WorldProjection,
        engine: LiveDynamicsEngine,
    ) -> DeepTimeResult<u64> {
        self.register_with(key, || Ok((model, projection, engine)))
    }

    pub(super) fn register_with(
        &self,
        key: PlanetGenerationKey,
        load: impl FnOnce() -> DeepTimeResult<(Arc<ReadModel>, WorldProjection, LiveDynamicsEngine)>,
    ) -> DeepTimeResult<u64> {
        self.edit(|entries| {
            if entries.contains_key(&key) {
                return Err(DeepTimeError::invalid_config("generation key already used"));
            }
            entries.insert(key.clone(), Entry::Generating);
            Ok(())
        })?;
        let build = || {
            let (model, projection, engine) = load()?;
            if engine.baseline().planet_radius_m != model.body_params.radius_m {
                return Err(DeepTimeError::invalid_config(
                    "live baseline radius disagrees with the read model",
                ));
            }
            let fixed_bytes = fixed_bytes(&model, &engine)?;
            check_budget(self.max_bytes_per_planet, &[fixed_bytes])?;
            let evaluator = Arc::new(MaterialEvaluator::new(model, projection)?);
            let overlay = Arc::new(engine.snapshot());
            evaluator.view_with_overlay(Some(&overlay))?;
            let bytes = overlay_bytes(&overlay);
            check_budget(self.max_bytes_per_planet, &[fixed_bytes, bytes])?;
            let timekeeper = NEXT_TIMEKEEPER
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                    (id < i64::MAX as u64).then(|| id + 1)
                })
                .map_err(|_| DeepTimeError::budget_exceeded("timekeeper handles exhausted"))?;
            Ok(Arc::new(Planet {
                timekeeper,
                writer: Mutex::new(Writer {
                    engine,
                    overlays: vec![(Arc::downgrade(&overlay), bytes)],
                    palettes: Vec::new(),
                    pending: Vec::new(),
                    unloaded: false,
                }),
                published: SnapshotCell::new(Publication {
                    rollback_bytes: 0,
                    overlay,
                    palette: None,
                }),
                evaluator,
                fixed_bytes,
            }))
        };
        let result = build();
        self.edit(|entries| {
            if !matches!(entries.get(&key), Some(Entry::Generating)) {
                return Err(missing(&key));
            }
            match &result {
                Ok(p) => {
                    entries.insert(key.clone(), Entry::Committed(Arc::clone(p)));
                }
                Err(_) => {
                    entries.remove(&key);
                }
            }
            Ok(())
        })?;
        result.map(|p| p.timekeeper)
    }

    pub fn acquire_view(&self, key: &PlanetGenerationKey) -> DeepTimeResult<LeasedPlanetView> {
        let planet = self.planet(key)?;
        let publication = planet.published.load();
        let pin = planet
            .evaluator
            .view_with_overlay(Some(&publication.overlay))?;
        Ok(LeasedPlanetView {
            model: Arc::clone(planet.evaluator.model()),
            evaluator: Arc::clone(&planet.evaluator),
            overlay: Arc::clone(&publication.overlay),
            pin,
            palette: publication.palette.clone(),
            rollback_bytes: publication.rollback_bytes,
        })
    }

    pub fn unload_planet(&self, key: &PlanetGenerationKey) -> DeepTimeResult<()> {
        self.edit(|entries| {
            match entries.get(key) {
                Some(Entry::Committed(p)) => p.writer.lock().map_err(poisoned)?.unloaded = true,
                Some(Entry::Generating) => (),
                _ => return Err(missing(key)),
            }
            entries.insert(key.clone(), Entry::Unloaded);
            Ok(())
        })
    }

    fn write<T>(
        &self,
        key: &PlanetGenerationKey,
        f: impl FnOnce(&Planet, &mut Writer) -> DeepTimeResult<T>,
    ) -> DeepTimeResult<T> {
        let p = self.planet(key)?;
        let mut writer = p.writer.lock().map_err(poisoned)?;
        if writer.unloaded {
            return Err(missing(key));
        }
        f(&p, &mut writer)
    }

    pub fn set_palette(
        &self,
        key: &PlanetGenerationKey,
        palette: PinnedPalette,
    ) -> DeepTimeResult<()> {
        self.write(key, |p, w| {
            let prior = p.published.load();
            palette.validate_catalog(p.evaluator.view().catalog_digest)?;
            if prior
                .palette
                .as_ref()
                .is_some_and(|old| old.palette_generation >= palette.palette_generation)
            {
                return Err(DeepTimeError::invalid_config(
                    "palette generation must increase",
                ));
            }
            let bytes = palette.bytes();
            check_budget(
                self.max_bytes_per_planet,
                &[p.fixed_bytes, w.reserved(), bytes],
            )?;
            let palette = Arc::new(palette);
            w.palettes.push((Arc::downgrade(&palette), bytes));
            p.published.publish(Publication {
                rollback_bytes: prior.rollback_bytes,
                overlay: Arc::clone(&prior.overlay),
                palette: Some(palette),
            });
            Ok(())
        })
    }

    pub fn push_overlay_command(
        &self,
        key: &PlanetGenerationKey,
        cmd: LiveCommand,
    ) -> DeepTimeResult<()> {
        self.write(key, |p, w| {
            let day = cmd.effective_day;
            let new = cmd.seq > w.engine.accepted_cmd_seq();
            let charge = size_of::<LiveCommand>() + serde_json::to_vec(&cmd)?.len();
            if new {
                check_budget(
                    self.max_bytes_per_planet,
                    &[p.fixed_bytes, w.reserved(), charge],
                )?;
            }
            w.engine.apply_command(cmd)?;
            if new {
                w.pending.push((day, charge));
            }
            Ok(())
        })
    }

    pub fn step_overlay(&self, key: &PlanetGenerationKey, days: u32) -> DeepTimeResult<u64> {
        self.advance(key, None, days)
    }

    /// Foreign timekeepers supply the day they observed. A duplicate advance from
    /// another caller cannot move the same generation past the requested day.
    pub(super) fn advance(
        &self,
        key: &PlanetGenerationKey,
        authority: Option<(u64, u64)>,
        days: u32,
    ) -> DeepTimeResult<u64> {
        self.write(key, |p, w| {
            let day = w.engine.elapsed_days();
            if authority.is_some_and(|(token, expected)| token != p.timekeeper || day != expected) {
                return Err(DeepTimeError::invalid_config(
                    "wrong timekeeper or stale simulation day",
                ));
            }
            if days == 0 {
                return Ok(w.engine.overlay_epoch());
            }
            let end = day
                .checked_add(u64::from(days))
                .ok_or_else(|| DeepTimeError::invalid_config("day overflow"))?;
            w.engine
                .overlay_epoch()
                .checked_add(u64::from(days))
                .ok_or_else(|| DeepTimeError::invalid_config("epoch overflow"))?;
            let prior = p.published.load();
            let bytes = overlay_bytes(&prior.overlay);
            // Each pending command can add at most one pulse to the next publication.
            let pulse_growth = w.pending.iter().filter(|(d, _)| *d < end).count()
                * size_of::<deeptime_live::MagmaPulse>();
            check_budget(
                self.max_bytes_per_planet,
                &[p.fixed_bytes, w.reserved(), bytes, pulse_growth],
            )?;
            // The engine may fail after applying a command or changing tracer mass.
            // Restore this checkpoint on failure so the generation keeps its previous
            // state and the caller can decide whether to advance again.
            let checkpoint = w.engine.to_bytes();
            let trial = w.engine.step_days(days).and_then(|snapshot| {
                // A restored checkpoint may contain queued pulses that preceded
                // registration. Charge their actual publication before committing.
                check_budget(
                    self.max_bytes_per_planet,
                    &[
                        p.fixed_bytes,
                        w.reserved(),
                        overlay_bytes(&snapshot),
                        snapshot.magma_pulses.len() * size_of::<deeptime_live::MagmaPulse>(),
                    ],
                )?;
                Ok(snapshot)
            });
            let overlay = match trial {
                Ok(overlay) => overlay,
                Err(error) => {
                    w.engine = LiveDynamicsEngine::from_bytes(&checkpoint).map_err(|restore| {
                        DeepTimeError::executor_failure(format!(
                            "{error}; restoring the pre-advance checkpoint also failed: {restore}"
                        ))
                    })?;
                    return Err(error);
                }
            };
            w.pending.retain(|(d, _)| *d >= end);
            w.overlays
                .push((Arc::downgrade(&overlay), overlay_bytes(&overlay)));
            let epoch = overlay.overlay_epoch;
            p.published.publish(Publication {
                rollback_bytes: checkpoint.len(),
                overlay,
                palette: prior.palette.clone(),
            });
            Ok(epoch)
        })
    }
}

#[cfg(test)]
mod budget_tests {
    use super::check_budget;
    use deeptime_model::ErrorCode;

    #[test]
    fn budget_checks_reject_overflowing_and_oversized_sums() {
        assert!(check_budget(10, &[4, 6]).is_ok());
        assert_eq!(
            check_budget(10, &[4, 7]).unwrap_err().code,
            ErrorCode::ResourceBudgetExceeded
        );
        // A wrapped sum would look tiny. It must count as over every budget.
        assert_eq!(
            check_budget(usize::MAX, &[usize::MAX, 2]).unwrap_err().code,
            ErrorCode::ResourceBudgetExceeded
        );
    }
}
