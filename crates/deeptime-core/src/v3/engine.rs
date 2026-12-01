// SPDX-License-Identifier: MPL-2.0
//! The coupled V3 planetary engine: a transactional, checkpointable, three-era pipeline
//! (`DeepTime` -> `RecentFinisher` -> `LiveDynamics`) with `RunDriver` semantics.
//!
//! Every accepted epoch is computed on a private trial copy of the carried state and committed
//! only when every stage succeeded and every conservation budget closed. Any error (invalid
//! config, cancellation, numerical divergence, conservation breach) leaves the accepted state
//! untouched, persists a `FailureBundle` into the run container, and is returned (D-04).

use super::context::{EngineContext, EpochLog};
use super::export::{ExportExtras, build_read_model, live_baseline};
use super::features::{
    FeatureInputs, features_stage, finisher_wonders, identity_events, travertine_wonders,
};
use super::geo::{
    carrier_stage, column_stage, extension_values, init_carriers, init_mantle, init_tectonics,
    initial_crust, mantle_stage, tectonics_stage,
};
use super::presets::{RunRecipe, YEAR_S};
use super::state::{CoupledState, RockBudget, SurfaceCarried};
use super::store_io::{CHECKPOINT_VERSION, CheckpointEnvelope, RunStore};
use super::surface::{
    carbon_stage, climate_stage, hydrology_stage, init_carbon, init_climate, init_hydro,
    published_elevation, sea_level_stage,
};
use deeptime_live::{
    DecodedCubemap, LiveAction, LiveCommand, LiveDynamicsEngine, LiveGridSpec, TracerSpec,
    export_cubemap,
};
use deeptime_model::{
    CausalEvent, ContentHash, DeepTimeError, DeepTimeResult, FailureBundleHeader, MetricSample,
    Observer, PlanetBodyParams, PlanetId, ProgressUpdate, ReadModel, RunId, SimEra, StableId,
};
use deeptime_physics::hydrology::{
    FinisherClimate, FinisherClock, FinisherConfig, FinisherState, KnickpointCause,
    SeaLevelBaseline,
};
use deeptime_physics::landforms::KIND_VOLCANO;
use deeptime_runtime::{CancelToken, ConservationLedger, Executor, StateHashLedger};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// One published milestone read model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MilestoneRecord {
    pub epoch: u64,
    pub era: SimEra,
    pub sim_time_s: f64,
    pub planet_id: PlanetId,
    pub run_id: RunId,
}

/// Explicit fork-from-checkpoint overrides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ForkOverrides {
    pub seed: Option<u64>,
    pub co2_ppm: Option<f64>,
    pub duration_myr: Option<f64>,
    pub solar_constant_scale: Option<f64>,
}

/// Live-dynamics handoff verification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveHandoffReport {
    pub planet_id: PlanetId,
    pub live_grid_n: u32,
    pub elapsed_days: u64,
    pub overlay_epoch: u64,
    pub cubemap_bytes: usize,
    pub cubemap_hash: ContentHash,
    pub ash_released_kg: f64,
    pub ash_tracer_residual_rel: f64,
}

/// Recent finisher summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinisherSummary {
    pub steps: u64,
    pub step_yr: f64,
    /// Finisher sea-level extremes relative to the epoch-0 sea level (m).
    pub min_sea_level_m: f64,
    pub max_sea_level_m: f64,
    pub fjord_cells: usize,
    pub megafloods: usize,
    pub live_knickpoints: usize,
    pub exposed_shelf_cells: usize,
    pub evaporite_cells: usize,
}

/// Report of a completed coupled run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoupledRunReport {
    pub run_id: RunId,
    pub preset: String,
    pub recipe: RunRecipe,
    pub final_epoch: u64,
    pub final_planet_id: PlanetId,
    pub milestones: Vec<MilestoneRecord>,
    pub hashes: StateHashLedger,
    pub conservation: ConservationLedger,
    pub lid_regime: String,
    pub mobile_fraction: f64,
    pub co2_ppm: f64,
    pub mean_surface_temp_k: f64,
    /// Eustatic sea-level change since epoch 0 (m).
    pub sea_level_m: f64,
    pub rms_plate_speed_cm_yr: f64,
    pub mean_heat_flow_mw_m2: f64,
    pub hadley_extent_rad: f64,
    pub rock_budget: RockBudget,
    pub so3_orientation: [f64; 4],
    pub orientation_objective_before: f64,
    pub orientation_objective_after: f64,
    pub wonder_kinds: Vec<String>,
    pub province_classes: usize,
    pub finisher: Option<FinisherSummary>,
    pub live: Option<LiveHandoffReport>,
    pub metrics: Vec<MetricSample>,
}

impl CoupledRunReport {
    /// Maximum relative residual of a named budget across the run.
    pub fn max_residual(&self, budget: &str) -> Option<f64> {
        self.conservation
            .records
            .iter()
            .filter(|r| r.budget_name == budget)
            .map(|r| r.residual_rel)
            .reduce(f64::max)
    }
}

/// Result of one `step()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Accepted(u64),
    Finished,
}

/// The coupled planetary engine.
pub struct CoupledEngine<E: Executor> {
    pub ctx: EngineContext,
    state: CoupledState,
    hashes: StateHashLedger,
    conservation: ConservationLedger,
    metrics: Vec<MetricSample>,
    milestones: Vec<MilestoneRecord>,
    last_model: Option<(ReadModel, ExportExtras)>,
    live: Option<LiveHandoffReport>,
    executor: E,
    observer: Arc<dyn Observer>,
    cancel: CancelToken,
    store: Option<RunStore>,
}

fn recipe_run_id(recipe: &RunRecipe) -> RunId {
    RunId(ContentHash::of_bytes(
        format!("deeptime:core-v3:unbuilt-recipe:{recipe:?}").as_bytes(),
    ))
}

impl<E: Executor> CoupledEngine<E> {
    /// Builds a run from a recipe and commits epoch 0 (a checkpoint when a store is attached).
    pub fn new(
        recipe: RunRecipe,
        executor: E,
        observer: Arc<dyn Observer>,
        store: Option<RunStore>,
    ) -> DeepTimeResult<Self> {
        let built = recipe.build().and_then(EngineContext::from_tuple);
        let ctx = match built {
            Ok(ctx) => ctx,
            Err(e) => {
                return Err(persist_early_failure(
                    store.as_ref(),
                    observer.as_ref(),
                    recipe_run_id(&recipe),
                    &recipe,
                    e,
                ));
            }
        };
        Self::start(ctx, executor, observer, store, CancelToken::default())
    }

    /// Builds a run from an explicit (possibly user-modified) preset tuple. Such runs resume
    /// only from checkpoints whose run identity matches the rebuilt recipe.
    pub fn from_tuple(
        tuple: super::presets::PresetTuple,
        executor: E,
        observer: Arc<dyn Observer>,
        store: Option<RunStore>,
    ) -> DeepTimeResult<Self> {
        let recipe = tuple.4.recipe.clone();
        let ctx = match EngineContext::from_tuple(tuple) {
            Ok(ctx) => ctx,
            Err(e) => {
                return Err(persist_early_failure(
                    store.as_ref(),
                    observer.as_ref(),
                    recipe_run_id(&recipe),
                    &recipe,
                    e,
                ));
            }
        };
        Self::start(ctx, executor, observer, store, CancelToken::default())
    }

    /// Same as `new` with an externally owned cancellation token.
    pub fn with_cancel(
        recipe: RunRecipe,
        executor: E,
        observer: Arc<dyn Observer>,
        store: Option<RunStore>,
        cancel: CancelToken,
    ) -> DeepTimeResult<Self> {
        let ctx = match recipe.build().and_then(EngineContext::from_tuple) {
            Ok(ctx) => ctx,
            Err(e) => {
                return Err(persist_early_failure(
                    store.as_ref(),
                    observer.as_ref(),
                    recipe_run_id(&recipe),
                    &recipe,
                    e,
                ));
            }
        };
        Self::start(ctx, executor, observer, store, cancel)
    }

    fn start(
        ctx: EngineContext,
        executor: E,
        observer: Arc<dyn Observer>,
        store: Option<RunStore>,
        cancel: CancelToken,
    ) -> DeepTimeResult<Self> {
        let mut log = EpochLog::new(0, SimEra::DeepTime);
        let state = match init_state(&ctx, &executor, &cancel, &mut log).and_then(|st| {
            log.check()?;
            Ok(st)
        }) {
            Ok(st) => st,
            Err(e) => {
                return Err(persist_early_failure(
                    store.as_ref(),
                    observer.as_ref(),
                    ctx.run_id,
                    &ctx.recipe,
                    e,
                ));
            }
        };
        let mut engine = Self {
            state,
            ctx,
            hashes: StateHashLedger::default(),
            conservation: ConservationLedger::default(),
            metrics: Vec::new(),
            milestones: Vec::new(),
            last_model: None,
            live: None,
            executor,
            observer,
            cancel,
            store,
        };
        engine.commit_log(log)?;
        engine.save_checkpoint()?;
        Ok(engine)
    }

    /// Resumes from the checkpoint published at `epoch` in `store`.
    pub fn resume(
        store: RunStore,
        epoch: u64,
        executor: E,
        observer: Arc<dyn Observer>,
    ) -> DeepTimeResult<Self> {
        let env = store.load_checkpoint(epoch)?;
        let ctx = EngineContext::from_recipe(&env.recipe)?;
        if ctx.run_id != env.run_id {
            return Err(DeepTimeError::corrupt_archive(
                "checkpoint run identity does not match its recipe (custom preset tuple?)",
            ));
        }
        Ok(Self {
            ctx,
            state: env.state,
            hashes: env.hashes,
            conservation: env.conservation,
            metrics: env.metrics,
            milestones: env.milestones,
            last_model: None,
            live: None,
            executor,
            observer,
            cancel: CancelToken::default(),
            store: Some(store),
        })
    }

    /// Forks an independent run (new `RunId`) from a saved checkpoint with explicit overrides.
    pub fn fork(
        source: &RunStore,
        epoch: u64,
        dest: RunStore,
        overrides: ForkOverrides,
        executor: E,
        observer: Arc<dyn Observer>,
    ) -> DeepTimeResult<Self> {
        let env = source.load_checkpoint(epoch)?;
        let parent_hash = source.checkpoint_hash(epoch)?;
        let mut recipe = env.recipe.clone();
        if let Some(s) = overrides.seed {
            recipe.seed = s;
        }
        if let Some(d) = overrides.duration_myr {
            recipe.duration_myr = d;
        }
        if let Some(k) = overrides.solar_constant_scale {
            recipe.solar_constant_scale = k;
        }
        recipe.co2_override_ppm = overrides.co2_ppm;
        recipe.fork_parent = Some((env.run_id.0.to_hex(), epoch, parent_hash.to_hex()));
        let ctx = EngineContext::from_recipe(&recipe)?;
        if env.state.deep_epoch > ctx.params.deep_time_epochs() {
            return Err(DeepTimeError::invalid_config(
                "fork duration is shorter than the parent checkpoint",
            ));
        }
        let mut state = env.state;
        if let Some(co2) = overrides.co2_ppm {
            match (&mut state.carbon, &ctx.params.carbon) {
                (Some(c), Some(cfg)) => {
                    c.pco2_ppm = co2;
                    c.inventory_mol = cfg.reservoir.inventory_mol(co2);
                }
                _ => {
                    return Err(DeepTimeError::invalid_config(
                        "co2 override requires a preset with an active carbon cycle",
                    ));
                }
            }
        }
        let engine = Self {
            ctx,
            state,
            hashes: env.hashes,
            conservation: env.conservation,
            metrics: env.metrics,
            milestones: env.milestones,
            last_model: None,
            live: None,
            executor,
            observer,
            cancel: CancelToken::default(),
            store: Some(dest),
        };
        engine.save_checkpoint()?;
        Ok(engine)
    }

    pub fn state(&self) -> &CoupledState {
        &self.state
    }

    pub fn hashes(&self) -> &StateHashLedger {
        &self.hashes
    }

    pub fn conservation(&self) -> &ConservationLedger {
        &self.conservation
    }

    pub fn milestones(&self) -> &[MilestoneRecord] {
        &self.milestones
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    pub fn store(&self) -> Option<&RunStore> {
        self.store.as_ref()
    }

    pub fn last_read_model(&self) -> Option<&ReadModel> {
        self.last_model.as_ref().map(|(m, _)| m)
    }

    pub fn run_id(&self) -> RunId {
        self.ctx.run_id
    }

    fn total_finisher_steps(&self) -> u64 {
        if self.ctx.recipe.eras.contains(&SimEra::RecentFinisher) {
            u64::from(self.ctx.recipe.finisher_steps)
        } else {
            0
        }
    }

    fn final_epoch(&self) -> u64 {
        self.ctx.params.deep_time_epochs() + self.total_finisher_steps()
    }

    /// Advances one accepted epoch in the current era (transactional).
    pub fn step(&mut self) -> DeepTimeResult<StepOutcome> {
        let deep = self.ctx.params.deep_time_epochs();
        let fin = self.total_finisher_steps();
        let next_era = if self.state.deep_epoch < deep {
            SimEra::DeepTime
        } else if self.state.finisher_step < fin {
            SimEra::RecentFinisher
        } else {
            return Ok(StepOutcome::Finished);
        };
        let epoch = self.state.epoch + 1;
        let mut trial = self.state.clone();
        let mut log = EpochLog::new(epoch, next_era.clone());
        let res = match next_era {
            SimEra::DeepTime => deep_time_epoch(
                &self.ctx,
                &mut trial,
                &self.executor,
                &self.cancel,
                &mut log,
            ),
            _ => finisher_epoch(&self.ctx, &mut trial, &self.cancel, &mut log),
        };
        let res = res.and_then(|()| log.check());
        match res {
            Ok(()) => {
                self.state = trial;
                self.commit_log(log)?;
                self.observer.on_progress(&ProgressUpdate {
                    run_id: self.ctx.run_id,
                    era: next_era.clone(),
                    epoch,
                    total_epochs: self.final_epoch(),
                    sim_time_s: self.state.sim_time_s,
                    stage: "epoch.accepted".into(),
                    fraction: epoch as f32 / self.final_epoch().max(1) as f32,
                });
                let era_end = epoch == deep || epoch == self.final_epoch();
                if epoch.is_multiple_of(self.ctx.recipe.milestone_every_epochs) || era_end {
                    self.publish_milestone()?;
                }
                Ok(StepOutcome::Accepted(epoch))
            }
            Err(e) => Err(self.persist_failure(e, epoch)),
        }
    }

    /// Runs until `stop_epoch` (checkpointing there) or to completion (including the live
    /// handoff). Returns the report when the run finished.
    pub fn run_until(
        &mut self,
        stop_epoch: Option<u64>,
    ) -> DeepTimeResult<Option<CoupledRunReport>> {
        loop {
            if let Some(stop) = stop_epoch
                && self.state.epoch >= stop
            {
                self.save_checkpoint()?;
                return Ok(None);
            }
            match self.step()? {
                StepOutcome::Accepted(_) => {}
                StepOutcome::Finished => break,
            }
        }
        if self.ctx.recipe.eras.contains(&SimEra::LiveDynamics) && self.live.is_none() {
            let res = self.live_handoff();
            match res {
                Ok(r) => self.live = Some(r),
                Err(e) => return Err(self.persist_failure(e, self.state.epoch)),
            }
        }
        self.report().map(Some)
    }

    pub fn run_to_completion(&mut self) -> DeepTimeResult<CoupledRunReport> {
        self.run_until(None)?.ok_or_else(|| {
            DeepTimeError::invalid_config("run_to_completion stopped before the final epoch")
        })
    }

    fn body_now(&self) -> PlanetBodyParams {
        let k = (self.state.deep_epoch as usize).min(self.ctx.bodies.len() - 1);
        let mut b = self.ctx.bodies[k].clone();
        b.sim_time_s = self.state.sim_time_s;
        b
    }

    fn publish_milestone(&mut self) -> DeepTimeResult<()> {
        let body = self.body_now();
        let built = build_read_model(&self.ctx, &self.state, &body, &self.executor, &self.cancel);
        let (model, extras) = match built {
            Ok(x) => x,
            Err(e) => return Err(self.persist_failure(e, self.state.epoch)),
        };
        let planet_id = match &self.store {
            Some(s) => s.save_read_model(&model)?,
            None => model.compute_planet_id(),
        };
        self.milestones.push(MilestoneRecord {
            epoch: model.epoch,
            era: model.era.clone(),
            sim_time_s: model.sim_time_s,
            planet_id,
            run_id: self.ctx.run_id,
        });
        self.last_model = Some((model, extras));
        self.save_checkpoint().map(|_| ())
    }

    fn envelope(&self) -> CheckpointEnvelope {
        CheckpointEnvelope {
            version: CHECKPOINT_VERSION,
            recipe: self.ctx.recipe.clone(),
            run_id: self.ctx.run_id,
            state: self.state.clone(),
            hashes: self.hashes.clone(),
            conservation: self.conservation.clone(),
            metrics: self.metrics.clone(),
            milestones: self.milestones.clone(),
        }
    }

    /// Publishes a checkpoint of the accepted state (no-op without a store).
    pub fn save_checkpoint(&self) -> DeepTimeResult<Option<ContentHash>> {
        match &self.store {
            Some(s) => Ok(Some(s.save_checkpoint(&self.envelope())?)),
            None => Ok(None),
        }
    }

    fn commit_log(&mut self, log: EpochLog) -> DeepTimeResult<()> {
        for d in log.digests {
            self.observer.on_stage_digest(&d);
            self.hashes.record(d);
        }
        let mut state_digest = EpochLog::new(log.epoch, self.state.era.clone());
        state_digest.digest("core.v3", "accepted_state", &self.state)?;
        for d in state_digest.digests {
            self.observer.on_stage_digest(&d);
            self.hashes.record(d);
        }
        for r in log.conservation {
            self.observer.on_conservation(&r);
            self.conservation.records.push(r);
        }
        for m in log.metrics {
            self.observer.on_metric(&m);
            self.metrics.push(m);
        }
        Ok(())
    }

    fn persist_failure(&self, e: DeepTimeError, failing_epoch: u64) -> DeepTimeError {
        let header = FailureBundleHeader {
            run_id: self.ctx.run_id,
            last_accepted_epoch: self.state.epoch,
            failing_epoch,
            failing_stage: e.stage.clone().unwrap_or_else(|| "core.v3".into()),
            error_message: e.to_string(),
            baseline_hash: self.state.state_hash().unwrap_or(ContentHash::ZERO),
            offending_cells: Vec::new(),
            replay_command: format!(
                "deeptime resume --store <run> --epoch {} --recipe <recipe.json>",
                self.state.epoch
            ),
        };
        self.observer.on_failure_bundle(&header);
        let payload = serde_json::json!({
            "error": e,
            "recipe": self.ctx.recipe,
            "era": self.state.era,
            "last_accepted_epoch": self.state.epoch,
        });
        match &self.store {
            Some(s) => match s.persist_failure(&header, &payload) {
                Ok(path) => e.with_failure_bundle(path.display().to_string()),
                Err(io) => DeepTimeError::new(
                    e.code,
                    format!("{} (failure bundle could not be written: {io})", e.message),
                ),
            },
            None => e,
        }
    }

    fn live_handoff(&mut self) -> DeepTimeResult<LiveHandoffReport> {
        if self.last_model.is_none() {
            self.publish_milestone()?;
        }
        let (model, _) = self
            .last_model
            .as_ref()
            .ok_or_else(|| DeepTimeError::invalid_config("no read model for live handoff"))?;
        let planet_id = self
            .milestones
            .last()
            .map(|m| m.planet_id)
            .ok_or_else(|| DeepTimeError::invalid_config("no published milestone"))?;
        let grid = LiveGridSpec::new(self.ctx.params.live_grid_n)?;
        let baseline = live_baseline(&self.ctx, model, planet_id, grid)?;
        let mut eng = LiveDynamicsEngine::new(baseline, vec![TracerSpec::volcanic_ash()])?;
        // Ash from the youngest live volcano (if any) exercises tracer transport and export.
        let volcano = model
            .anchored_headers
            .iter()
            .filter(|h| h.kind_id == KIND_VOLCANO && h.death_time_s.is_none())
            .max_by(|a, b| {
                a.birth_time_s
                    .total_cmp(&b.birth_time_s)
                    .then(a.stable_id.cmp(&b.stable_id))
            });
        let mut released = 0.0;
        if let Some(v) = volcano {
            released = 1.0e10;
            eng.apply_command(LiveCommand::new(
                1,
                0,
                "core.v3.handoff",
                LiveAction::PointRelease {
                    pos_unit: v.pos_unit,
                    tracer: "volcanic_ash".into(),
                    mass_kg: released,
                },
            ))?;
        }
        let snap = eng.step_days(1)?;
        let blob = export_cubemap(&snap)?;
        let decoded = DecodedCubemap::decode(&blob)?;
        if decoded.header.planet_id != planet_id || decoded.header.elapsed_days != 1 {
            return Err(DeepTimeError::corrupt_archive(
                "live cubemap header does not match the handoff planet",
            ));
        }
        let inv = eng.tracer_inventory("volcanic_ash")?;
        Ok(LiveHandoffReport {
            planet_id,
            live_grid_n: grid.n_d(),
            elapsed_days: eng.elapsed_days(),
            overlay_epoch: eng.overlay_epoch(),
            cubemap_bytes: blob.len(),
            cubemap_hash: ContentHash::of_bytes(&blob),
            ash_released_kg: released,
            ash_tracer_residual_rel: inv.relative_residual(),
        })
    }

    /// Run report from the accepted state and the last published milestone.
    pub fn report(&self) -> DeepTimeResult<CoupledRunReport> {
        let (_, extras) = self
            .last_model
            .as_ref()
            .ok_or_else(|| DeepTimeError::invalid_config("no published milestone"))?;
        let st = &self.state;
        let area: f64 = self.ctx.mesh.area_m2.iter().sum();
        let mean = |v: &[f64]| {
            v.iter()
                .zip(&self.ctx.mesh.area_m2)
                .map(|(x, a)| x * a)
                .sum::<f64>()
                / area
        };
        let fin = st.finisher.as_ref().map(|f| FinisherSummary {
            steps: st.finisher_step,
            step_yr: self.ctx.recipe.finisher_step_yr,
            min_sea_level_m: f.min_sea_level_m - st.surface.initial_sea_level_m,
            max_sea_level_m: f.max_sea_level_m - st.surface.initial_sea_level_m,
            fjord_cells: f
                .drowned_fjord_cells(self.ctx.params.finisher.fjord_min_erosion_m)
                .len(),
            megafloods: f.megafloods.len(),
            live_knickpoints: f.knickpoints.fronts.iter().filter(|k| k.is_alive()).count(),
            exposed_shelf_cells: f.exposed_yr.iter().filter(|&&y| y > 0.0).count(),
            evaporite_cells: f.evaporite_thickness_m.iter().filter(|&&t| t > 0.0).count(),
        });
        let last = self
            .milestones
            .last()
            .ok_or_else(|| DeepTimeError::invalid_config("no published milestone"))?;
        let mut kinds: Vec<String> = extras
            .wonders
            .wonders
            .iter()
            .map(|w| format!("{:?}", w.kind))
            .collect();
        kinds.sort();
        kinds.dedup();
        Ok(CoupledRunReport {
            run_id: self.ctx.run_id,
            preset: self.ctx.spec.preset_name.clone(),
            recipe: self.ctx.recipe.clone(),
            final_epoch: st.epoch,
            final_planet_id: last.planet_id,
            milestones: self.milestones.clone(),
            hashes: self.hashes.clone(),
            conservation: self.conservation.clone(),
            lid_regime: st.mantle.diag.lid_regime.as_str().to_string(),
            mobile_fraction: st.mantle.diag.mobile_fraction,
            co2_ppm: st
                .carbon
                .as_ref()
                .map_or(self.ctx.params.climate.co2_ppm, |c| c.pco2_ppm),
            mean_surface_temp_k: st.climate.global_mean_t_k,
            sea_level_m: st.surface.sea_level_m - st.surface.initial_sea_level_m,
            rms_plate_speed_cm_yr: st.tectonics.rms_speed_m_s * YEAR_S * 100.0,
            mean_heat_flow_mw_m2: 1_000.0 * mean(&st.surface.heat_flow_w_m2),
            hadley_extent_rad: st.climate.hadley_extent_rad,
            rock_budget: st.rock.clone(),
            so3_orientation: extras.orientation.so3_orientation,
            orientation_objective_before: extras.orientation.before.objective(),
            orientation_objective_after: extras.orientation.after.objective(),
            wonder_kinds: kinds,
            province_classes: extras.province_classes.len(),
            finisher: fin,
            live: self.live.clone(),
            metrics: self.metrics.clone(),
        })
    }
}

fn persist_early_failure(
    store: Option<&RunStore>,
    observer: &dyn Observer,
    run_id: RunId,
    recipe: &RunRecipe,
    e: DeepTimeError,
) -> DeepTimeError {
    let header = FailureBundleHeader {
        run_id,
        last_accepted_epoch: 0,
        failing_epoch: 0,
        failing_stage: e.stage.clone().unwrap_or_else(|| "core.v3.config".into()),
        error_message: e.to_string(),
        baseline_hash: ContentHash::ZERO,
        offending_cells: Vec::new(),
        replay_command: "deeptime run --recipe <recipe.json>".into(),
    };
    observer.on_failure_bundle(&header);
    let payload = serde_json::json!({ "error": e, "recipe": recipe });
    match store {
        Some(s) => match s.persist_failure(&header, &payload) {
            Ok(path) => e.with_failure_bundle(path.display().to_string()),
            Err(io) => DeepTimeError::new(
                e.code,
                format!("{} (failure bundle could not be written: {io})", e.message),
            ),
        },
        None => e,
    }
}

/// Epoch-0 state: carriers and crust, mantle, sheet solve, isostasy, sea level, climate spin-up,
/// carbon calibration.
fn init_state<E: Executor>(
    ctx: &EngineContext,
    exec: &E,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<CoupledState> {
    let n = ctx.n();
    let body0 = &ctx.bodies[0];
    let ext = extension_values(ctx)?;
    let t0 = ctx.params.climate.initial_surface_temp_k;
    let mantle = init_mantle(ctx, t0, body0, &ext)?;
    let lid_mobile = mantle.diag.lid_regime == deeptime_physics::mantle::LidRegime::Mobile;
    let crust = initial_crust(ctx, &mantle.shell.delta_t_k, lid_mobile)?;
    let (carriers, structure) = init_carriers(ctx, &crust.columns)?;
    let (outs, bed, interior) = column_stage(
        ctx,
        &carriers,
        &mantle.shell,
        &ext,
        &vec![t0; n],
        mantle.thermal.t_mantle_k,
        mantle.thermal.inner_core_radius_m,
        exec,
        cancel,
        0,
    )?;
    let mut surface = SurfaceCarried {
        cell_carrier: (0..n as u32).collect(),
        airy_m: outs.iter().map(|o| o.airy_elev_m).collect(),
        bed_m: bed,
        ice_m: vec![0.0; n],
        ocean: vec![false; n],
        water_depth_m: vec![0.0; n],
        sea_level_m: 0.0,
        initial_sea_level_m: 0.0,
        elevation_m: vec![0.0; n],
        previous_elevation_m: vec![0.0; n],
        heat_flow_w_m2: outs.iter().map(|o| o.surface_heat_flow_w_m2).collect(),
        interior,
        extension_values: ext,
        albedo_offset: outs.iter().map(|o| o.surface_law.albedo_offset).collect(),
    };
    let mut hydro = init_hydro(ctx)?;
    sea_level_stage(ctx, &mut surface, &mut hydro, log)?;
    surface.initial_sea_level_m = surface.sea_level_m;
    surface.previous_elevation_m = surface.elevation_m.clone();
    let (tectonics, tect_events) = init_tectonics(
        ctx,
        &carriers,
        &mantle.shell,
        surface.sea_level_m,
        &surface.airy_m,
        crust.inherited_damage,
        crust.slab,
        exec,
        cancel,
    )?;
    let mut st = CoupledState {
        epoch: 0,
        deep_epoch: 0,
        finisher_step: 0,
        era: SimEra::DeepTime,
        sim_time_s: 0.0,
        mantle,
        tectonics,
        carriers,
        anchored: Default::default(),
        surface,
        climate: init_climate(ctx)?,
        carbon: None,
        hydro,
        structure,
        petroleum: Vec::new(),
        deposits: Vec::new(),
        events: Vec::new(),
        finisher: None,
        rock: RockBudget::default(),
        feature_hosts: BTreeMap::new(),
    };
    let cal = climate_stage(ctx, &mut st, body0, log)?;
    st.carbon = init_carbon(ctx, &st, &cal)?;
    if let (Some(co2), Some(c), Some(cfg)) = (
        ctx.recipe.co2_override_ppm,
        st.carbon.as_mut(),
        ctx.params.carbon.as_ref(),
    ) {
        c.pco2_ppm = co2;
        c.inventory_mol = cfg.reservoir.inventory_mol(co2);
    }
    let ids = identity_events(
        ctx,
        &st,
        &tect_events,
        &st.tectonics.boundaries,
        &SimEra::DeepTime,
        0,
        0.0,
    );
    st.events.extend(tect_events);
    st.events.extend(ids);
    log.digest("core.v3.init", "carriers", &st.carriers)?;
    log.digest("core.v3.init", "tectonics", &st.tectonics.boundaries)?;
    log.digest("core.v3.init", "climate", &st.climate)?;
    Ok(st)
}

/// One accepted deep-time epoch (macro clock).
fn deep_time_epoch<E: Executor>(
    ctx: &EngineContext,
    st: &mut CoupledState,
    exec: &E,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let dt = ctx.dt_s();
    let k = st.deep_epoch + 1;
    let epoch = st.epoch + 1;
    let t0 = st.sim_time_s;
    let t1 = t0 + dt;
    let mut body = ctx.bodies[k as usize].clone();
    body.sim_time_s = t1;
    st.era = SimEra::DeepTime;
    st.epoch = epoch;
    st.deep_epoch = k;

    let plume_events = mantle_stage(
        ctx,
        &mut st.mantle,
        &st.carriers,
        &st.tectonics.slab,
        st.tectonics.rms_speed_m_s,
        &st.surface.extension_values,
        st.climate.global_mean_t_k,
        &body,
        k,
        t0,
        exec,
        cancel,
        log,
    )?;
    cancel.check()?;
    let delivery: Vec<f64> = st.hydro.sink_m3.iter().map(|v| v.max(0.0) / dt).collect();
    let tect_events = tectonics_stage(
        ctx,
        &mut st.tectonics,
        &st.carriers,
        &st.mantle.shell,
        st.surface.sea_level_m,
        &st.surface.airy_m,
        &delivery,
        epoch,
        t1,
        exec,
        cancel,
        log,
    )?;
    let rec = carrier_stage(
        ctx,
        &mut st.carriers,
        &mut st.anchored,
        &mut st.structure,
        &st.tectonics,
        &mut st.rock,
        epoch,
        t1,
        cancel,
        log,
    )?;
    cancel.check()?;
    let (outs, bed, interior) = column_stage(
        ctx,
        &st.carriers,
        &st.mantle.shell,
        &st.surface.extension_values,
        &st.climate.mean_temp_k,
        st.mantle.thermal.t_mantle_k,
        st.mantle.thermal.inner_core_radius_m,
        exec,
        cancel,
        epoch,
    )?;
    st.surface.bed_m = bed;
    st.surface.airy_m = outs.iter().map(|o| o.airy_elev_m).collect();
    st.surface.heat_flow_w_m2 = outs.iter().map(|o| o.surface_heat_flow_w_m2).collect();
    st.surface.albedo_offset = outs.iter().map(|o| o.surface_law.albedo_offset).collect();
    st.surface.interior = interior;
    log.digest("column", "bed_m", &st.surface.bed_m)?;
    sea_level_stage(ctx, &mut st.surface, &mut st.hydro, log)?;
    cancel.check()?;
    let cal = climate_stage(ctx, st, &body, log)?;
    cancel.check()?;
    hydrology_stage(ctx, st, t0, t1, epoch, log)?;
    st.sim_time_s = t1;

    // Causal log: plume, tectonic, identity, and the per-epoch mantle energy event.
    let mut new_events = plume_events;
    new_events.extend(tect_events);
    let energy = CausalEvent {
        stable_id: StableId::derive_u64("core.v3.mantle_epoch", ctx.params.seed(), epoch, 0),
        kind: "mantle.thermal_epoch".into(),
        era: SimEra::DeepTime,
        epoch,
        sim_time_s: t1,
        pos_unit: None,
        causes: Vec::new(),
        payload: serde_json::json!({
            "t_mantle_k": st.mantle.thermal.t_mantle_k,
            "q_surface_w": st.mantle.diag.q_surf_w,
            "lid_regime": st.mantle.diag.lid_regime.as_str(),
        }),
    };
    let energy_id = energy.stable_id;
    new_events.push(energy);
    let ids = identity_events(
        ctx,
        st,
        &new_events,
        &st.tectonics.boundaries,
        &SimEra::DeepTime,
        epoch,
        t1,
    );
    st.events.extend(new_events.iter().cloned());
    st.events.extend(ids);
    let lip = features_stage(
        ctx,
        st,
        &FeatureInputs {
            era: SimEra::DeepTime,
            epoch,
            t0,
            t1,
            new_events: &new_events,
            collision_cells: &rec.collision_cells,
            energy_event: energy_id,
        },
        log,
    )?;
    carbon_stage(ctx, st, &cal, lip, log)?;
    travertine_wonders(ctx, st, &SimEra::DeepTime, epoch, t1)?;
    log.digest("events", "events", &st.events)?;
    Ok(())
}

/// Per-cell annual climate handed to the kyr finisher.
fn finisher_climate(ctx: &EngineContext, st: &CoupledState) -> DeepTimeResult<FinisherClimate> {
    let n = ctx.n();
    let lapse = ctx.params.finisher.glacier.lapse_rate_k_m;
    let mut c = FinisherClimate {
        temperature_sl_c: Vec::with_capacity(n),
        seasonal_amplitude_k: st.climate.seasonal_amplitude_k.clone(),
        precip_m_yr: Vec::with_capacity(n),
        runoff_ratio: Vec::with_capacity(n),
        lake_evaporation_m_yr: st.climate.pet_m_yr.clone(),
        solute_kg_m3: vec![ctx.params.hydrology.solute_kg_m3; n],
        uplift_m_yr: vec![0.0; n],
    };
    for i in 0..n {
        let z = st.surface.elevation_m[i].max(0.0);
        c.temperature_sl_c
            .push(st.climate.mean_temp_k[i] + lapse * z - 273.15);
        let p = st.climate.precip_m_s[i] * YEAR_S;
        let r = st.climate.runoff_m_s[i] * YEAR_S;
        c.precip_m_yr.push(p);
        let ratio = if p > 0.0 { r / p } else { 0.0 };
        if !(0.0..=1.0 + 1e-9).contains(&ratio) {
            return Err(DeepTimeError::numerical_divergence(
                "hydrology.finisher",
                st.epoch,
                format!("runoff ratio {ratio} outside [0, 1] at cell {i}"),
            ));
        }
        c.runoff_ratio.push(ratio.min(1.0));
    }
    Ok(c)
}

/// One accepted kyr finisher step.
fn finisher_epoch(
    ctx: &EngineContext,
    st: &mut CoupledState,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    cancel.check()?;
    let n = ctx.n();
    let r = &ctx.recipe;
    let steps = f64::from(r.finisher_steps);
    let config = FinisherConfig {
        seed: ctx.params.seed(),
        start_time_yr: -steps * r.finisher_step_yr,
        duration_yr: steps * r.finisher_step_yr,
        step_yr: r.finisher_step_yr,
        glacier: ctx.params.finisher.glacier,
        stream_power: ctx.params.finisher.stream_power,
        routing: ctx.params.hydrology.routing,
        megaflood: ctx.params.finisher.megaflood,
        knickpoint_env: ctx.params.hydrology.knickpoint_env,
        fjord_min_erosion_m: ctx.params.finisher.fjord_min_erosion_m,
    };
    if st.finisher.is_none() {
        // Handoff: every macro-era water kilogram returns to the liquid ocean; the finisher grows
        // its own ice from the kyr climate.
        let seed_cell = (0..n)
            .min_by(|&a, &b| {
                st.surface.bed_m[a]
                    .total_cmp(&st.surface.bed_m[b])
                    .then(a.cmp(&b))
            })
            .ok_or_else(|| DeepTimeError::invalid_config("empty mesh"))?
            as u32;
        let zeros = vec![0.0; n];
        let baseline = SeaLevelBaseline::from_loaded(
            &ctx.grid,
            &st.surface.bed_m,
            &zeros,
            &zeros,
            vec![seed_cell],
            ctx.params.hydrology.densities,
        )?;
        let water = st.hydro.inventory.total_mass_kg();
        let fin = FinisherState::new(&ctx.grid, baseline, water, config.start_time_yr)?;
        log.budget(
            "hydrology.finisher",
            "finisher_handoff_water_kg",
            water,
            fin.inventory.total_mass_kg(),
            0.0,
            1e-12,
        )?;
        st.finisher = Some(fin);
    }
    let climate = finisher_climate(ctx, st)?;
    let forcing = ctx.params.finisher.forcing.clone();
    let clock = FinisherClock::new(&ctx.grid, config, climate, &forcing)?;
    let mut fin = st
        .finisher
        .take()
        .ok_or_else(|| DeepTimeError::invalid_config("finisher state missing"))?;
    let before = fin.inventory.total_mass_kg();
    let rep = clock
        .step(&mut fin)
        .map_err(|e| e.with_context("hydrology.finisher", log.epoch))?;
    log.budget(
        "hydrology.finisher",
        "freshwater_kg",
        before,
        fin.inventory.total_mass_kg(),
        0.0,
        1e-12,
    )?;
    log.closure(
        "hydrology.finisher",
        "finisher_water_closure",
        rep.water_closure_rel,
        1e-12,
    )?;
    // Stratigraphic waterfalls on caprock-over-weak-rock reaches once the network exists.
    if st.finisher_step == 0
        && let Some(net) = fin.previous_network.clone()
    {
        let mut spawned = 0;
        for c in 0..n {
            if spawned >= 3 {
                break;
            }
            let stack = &st.carriers.strata[c];
            let live: Vec<_> = stack
                .units
                .iter()
                .filter(|u| u.remaining_thickness_m > 0.0)
                .collect();
            if live.len() < 2
                || fin.sea.ocean[c]
                || net.receiver[c] == deeptime_physics::hydrology::NO_CELL
            {
                continue;
            }
            let cap = ctx
                .materials
                .get(live[live.len() - 1].material_id)?
                .competence;
            let weak = ctx
                .materials
                .get(live[live.len() - 2].material_id)?
                .competence;
            if net.discharge_m3_s[c] >= 100.0 && cap >= 1.5 * weak {
                let height =
                    f64::from(live[live.len() - 1].remaining_thickness_m).clamp(30.0, 150.0);
                fin.knickpoints.spawn(
                    &net,
                    ctx.params.seed(),
                    KnickpointCause::Stratigraphic,
                    ctx.params.finisher.waterfall_law,
                    c as u32,
                    0.0,
                    height,
                    4.0 * net.discharge_m3_s[c].sqrt(),
                    fin.time_yr,
                )?;
                spawned += 1;
            }
        }
    }
    let step_s = r.finisher_step_yr * YEAR_S;
    st.epoch += 1;
    st.finisher_step += 1;
    st.era = SimEra::RecentFinisher;
    st.sim_time_s += step_s;
    st.surface.ocean = fin.sea.ocean.clone();
    st.surface.water_depth_m = fin.sea.water_depth_m.clone();
    st.surface.sea_level_m = fin.sea.sea_level_m;
    st.surface.ice_m = fin.ice.thickness_m.clone();
    st.surface.previous_elevation_m = std::mem::take(&mut st.surface.elevation_m);
    st.surface.elevation_m = published_elevation(ctx, &fin.sea.bed_m, fin.sea.sea_level_m);
    if let Some(d) = &fin.last_drainage {
        st.hydro.discharge_m3_s = super::surface::outflow_m3_s(&d.discharge_m3_yr);
    }
    log.metric("hydrology.finisher", "sea_level_m", rep.sea_level_m, "m");
    log.metric(
        "hydrology.finisher",
        "ice_volume_m3",
        rep.ice_volume_m3,
        "m^3",
    );
    log.metric(
        "hydrology.finisher",
        "megafloods",
        rep.megafloods as f64,
        "1",
    );
    log.digest("hydrology.finisher", "finisher_state", &fin)?;
    st.finisher = Some(fin);
    let epoch = st.epoch;
    let t = st.sim_time_s;
    finisher_wonders(ctx, st, epoch, t)?;
    if st.finisher_step == u64::from(r.finisher_steps)
        && let Some(f) = &st.finisher
    {
        for (acc, add) in st
            .hydro
            .evaporite_m
            .iter_mut()
            .zip(&f.evaporite_thickness_m)
        {
            *acc += add;
        }
    }
    let ids = identity_events(
        ctx,
        st,
        &[],
        &st.tectonics.boundaries,
        &SimEra::RecentFinisher,
        epoch,
        t,
    );
    st.events.extend(ids);
    log.digest("events", "events", &st.events)?;
    Ok(())
}

/// Convenience: complete run with a fresh store and default observer.
pub fn run_recipe<E: Executor>(
    recipe: RunRecipe,
    executor: E,
    observer: Arc<dyn Observer>,
    store: Option<RunStore>,
) -> DeepTimeResult<(CoupledRunReport, ReadModel)> {
    let mut engine = CoupledEngine::new(recipe, executor, observer, store)?;
    let report = engine.run_to_completion()?;
    let model = engine
        .last_read_model()
        .cloned()
        .ok_or_else(|| DeepTimeError::invalid_config("no final read model"))?;
    Ok((report, model))
}
