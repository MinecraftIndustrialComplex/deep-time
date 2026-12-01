// SPDX-License-Identifier: MPL-2.0
//! Accepted-epoch scheduler. Stages read immutable inputs and write private deltas.
use crate::{
    DeepTimeError, DeepTimeResult,
    carrier::{AnchoredStore, CarrierStore, ColumnValues},
    exec::{CancelToken, Executor, RayonExecutor, YieldBudget},
    forensics::*,
};
use deeptime_model::{
    CausalEvent, ContentHash, ErrorCode, FailureBundleHeader, FieldTimeRef, MetricSample, Observer,
    ProgressUpdate, RunId, SimEra, StableId, StageDigest,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimState {
    pub run_id: RunId,
    pub seed: u64,
    pub epoch: u64,
    pub sim_time_s: f64,
    pub era: SimEra,
    pub carriers: CarrierStore,
    pub anchored: AnchoredStore,
    pub fields: BTreeMap<String, ColumnValues>,
    /// Host-prescribed fields are immutable throughout the run and included in the checkpoint.
    pub forcing: BTreeMap<String, ColumnValues>,
    pub events: Vec<CausalEvent>,
    pub water_kg: f64,
    pub carbon_kg: f64,
    pub energy_j: f64,
}
impl SimState {
    pub fn new(run_id: RunId, seed: u64, era: SimEra) -> Self {
        Self {
            run_id,
            seed,
            era,
            epoch: 0,
            sim_time_s: 0.,
            carriers: CarrierStore::default(),
            anchored: AnchoredStore::default(),
            fields: BTreeMap::new(),
            forcing: BTreeMap::new(),
            events: Vec::new(),
            water_kg: 0.,
            carbon_kg: 0.,
            energy_j: 0.,
        }
    }
    pub fn state_hash(&self) -> DeepTimeResult<ContentHash> {
        self.validate()?;
        // Run identity can include the host worker count. Hash only simulation state.
        let Self {
            run_id: _,
            seed,
            epoch,
            sim_time_s,
            era,
            carriers,
            anchored,
            fields,
            forcing,
            events,
            water_kg,
            carbon_kg,
            energy_j,
        } = self;
        digest(&(
            seed, epoch, sim_time_s, era, carriers, anchored, fields, forcing, events, water_kg,
            carbon_kg, energy_j,
        ))
    }
    fn validate(&self) -> DeepTimeResult<()> {
        if ![
            self.sim_time_s,
            self.water_kg,
            self.carbon_kg,
            self.energy_j,
        ]
        .iter()
        .all(|x| x.is_finite())
        {
            return Err(DeepTimeError::new(
                ErrorCode::NumericalDivergence,
                "nonfinite state clock or inventory",
            ));
        }
        self.carriers.validate()?;
        self.anchored.validate(&self.carriers)?;
        for (name, v) in self.fields.iter().chain(&self.forcing) {
            validate_field(name, v)?;
        }
        let mut ids = BTreeSet::new();
        for e in &self.events {
            validate_event(e)?;
            if e.epoch > self.epoch || !ids.insert(e.stable_id) {
                return Err(DeepTimeError::invalid_config(
                    "invalid event epoch or duplicate id",
                ));
            }
        }
        Ok(())
    }
}
fn digest(value: &impl Serialize) -> DeepTimeResult<ContentHash> {
    Ok(ContentHash::of_bytes(&serde_json::to_vec(value)?))
}
fn validate_event(e: &CausalEvent) -> DeepTimeResult<()> {
    if !e.sim_time_s.is_finite() || e.pos_unit.is_some_and(|p| p.iter().any(|x| !x.is_finite())) {
        return Err(DeepTimeError::new(
            ErrorCode::NumericalDivergence,
            "nonfinite event",
        ));
    }
    if e.stable_id == StableId::ZERO
        || !e
            .kind
            .split_once('.')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
    {
        return Err(DeepTimeError::invalid_config(
            "event needs a stable id and namespaced kind",
        ));
    }
    Ok(())
}
fn validate_field(name: &str, v: &ColumnValues) -> DeepTimeResult<()> {
    if name.is_empty() || reserved(name) {
        return Err(DeepTimeError::invalid_config(format!(
            "reserved or empty field name {name}"
        )));
    }
    if let Some(i) = v.nonfinite_index() {
        return Err(DeepTimeError::new(
            ErrorCode::NumericalDivergence,
            format!("{name}[{i}] is nonfinite"),
        ));
    }
    Ok(())
}
fn reserved(name: &str) -> bool {
    name.starts_with("carrier.")
        || name.starts_with("anchored.")
        || matches!(
            name,
            "carriers" | "anchored" | "events" | "water_kg" | "energy_j" | "carbon_kg"
        )
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EraPhase {
    pub era: SimEra,
    pub epochs: u64,
    pub dt_s: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageSpec {
    pub name: String,
    pub era: SimEra,
    pub reads: Vec<(String, FieldTimeRef)>,
    /// Output names. "carriers" and "anchored" publish per-column or per-kind digests.
    pub writes: Vec<String>,
    pub budgets: Vec<BudgetRule>,
}

pub struct StageContext<'a, E> {
    pub executor: &'a E,
    pub cancel: &'a CancelToken,
    pub previous_accepted: &'a SimState,
    current_trial: &'a SimState,
    reads: &'a [(String, FieldTimeRef)],
    pub epoch: u64,
    pub era: &'a SimEra,
    pub end_time_s: f64,
    pub dt_s: f64,
}

impl<E> StageContext<'_, E> {
    /// Resolve a declared dense input at its exact logical time.
    pub fn read_field(&self, name: &str, time: FieldTimeRef) -> DeepTimeResult<&ColumnValues> {
        if !self
            .reads
            .iter()
            .any(|(field, version)| field == name && *version == time)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "undeclared {time:?} read of {name}"
            )));
        }
        let fields = match time {
            FieldTimeRef::PrevAccepted => &self.previous_accepted.fields,
            FieldTimeRef::CurrentTrial => &self.current_trial.fields,
            FieldTimeRef::PrescribedForcing => &self.previous_accepted.forcing,
        };
        fields
            .get(name)
            .ok_or_else(|| DeepTimeError::unknown_field(name))
    }
    fn validate_reads(&self) -> DeepTimeResult<()> {
        for (name, time) in self.reads {
            if matches!(
                name.as_str(),
                "carriers" | "anchored" | "events" | "water_kg" | "carbon_kg" | "energy_j"
            ) && *time != FieldTimeRef::PrescribedForcing
            {
                continue;
            }
            self.read_field(name, *time)?;
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageStatus {
    Complete,
    Yield,
}

/// Stages can retain a cursor and completed substeps in their delta across slices.
/// An executor budget error abandons only the current stage delta and retries from its inputs.
pub trait Stage<E: Executor>: Send + Sync {
    fn spec(&self) -> &StageSpec;
    fn advance(
        &self,
        ctx: &StageContext<'_, E>,
        inputs: &SimState,
        trial: &mut StageTrial,
    ) -> DeepTimeResult<StageStatus>;
}

#[derive(Default)]
pub struct StageTrial {
    pub fields: BTreeMap<String, ColumnValues>,
    pub carriers: Option<CarrierStore>,
    pub anchored: Option<AnchoredStore>,
    pub events: Vec<CausalEvent>,
    pub water_kg: Option<f64>,
    pub carbon_kg: Option<f64>,
    pub energy_j: Option<f64>,
    /// External transfers for declared budgets. A missing transfer declares a closed budget.
    pub expected_deltas: BTreeMap<Budget, f64>,
    pub residuals: Vec<f64>,
    pub offending_cells: Vec<u32>,
    pub cursor: usize,
    /// Stage-owned allocated bytes, including temporary buffers freed before commit.
    tracked_allocated_bytes: u64,
}
impl StageTrial {
    pub fn track_allocation(&mut self, bytes: usize) -> DeepTimeResult<()> {
        self.tracked_allocated_bytes = self
            .tracked_allocated_bytes
            .checked_add(bytes as u64)
            .ok_or_else(|| DeepTimeError::budget_exceeded("allocation counter overflow"))?;
        Ok(())
    }
    fn outputs(&self) -> Vec<&str> {
        let mut keys: Vec<_> = self.fields.keys().map(String::as_str).collect();
        for (name, present) in [
            ("carriers", self.carriers.is_some()),
            ("anchored", self.anchored.is_some()),
            ("water_kg", self.water_kg.is_some()),
            ("carbon_kg", self.carbon_kg.is_some()),
            ("energy_j", self.energy_j.is_some()),
            ("events", !self.events.is_empty()),
        ] {
            if present {
                keys.push(name);
            }
        }
        keys
    }
    fn prepare(
        &mut self,
        state: &SimState,
        spec: &StageSpec,
    ) -> DeepTimeResult<BTreeMap<String, ContentHash>> {
        if self
            .outputs()
            .iter()
            .any(|k| !spec.writes.iter().any(|name| name == k))
        {
            return Err(DeepTimeError::invalid_config(format!(
                "undeclared output of {}",
                spec.name
            )));
        }
        if self
            .expected_deltas
            .keys()
            .any(|b| !spec.budgets.iter().any(|r| r.budget == *b))
        {
            return Err(DeepTimeError::invalid_config(
                "undeclared conservation transfer",
            ));
        }
        let mut hashes = BTreeMap::new();
        for (name, v) in &self.fields {
            if let Some(i) = v.nonfinite_index() {
                // The failure bundle header stores cell indices as u32. A cell
                // beyond that range still fails as a divergence, with the full
                // index in the message, rather than as an unrelated error.
                let Ok(cell) = u32::try_from(i) else {
                    return Err(DeepTimeError::new(
                        ErrorCode::NumericalDivergence,
                        format!(
                            "{name}[{i}] is nonfinite; the cell index exceeds the u32 \
                             failure bundle range"
                        ),
                    ));
                };
                self.offending_cells.push(cell);
            }
            validate_field(name, v)?;
            hashes.insert(name.clone(), digest(v)?);
        }
        if let Some(c) = &self.carriers {
            c.validate()?;
            macro_rules! column {
                ($field:ident) => {
                    hashes.insert(
                        concat!("carrier.", stringify!($field)).into(),
                        digest(&c.$field)?,
                    );
                };
            }
            column!(stable_id);
            column!(pos_unit);
            column!(tangent_east);
            column!(area_m2);
            column!(vol_felsic_m3);
            column!(vol_mafic_m3);
            column!(vol_sed_m3);
            column!(strata);
            for (id, col) in &c.columns {
                hashes.insert(format!("carrier.registered.{}", id.0), digest(col)?);
            }
            hashes.insert(
                "carrier.column_ids".into(),
                digest(&c.columns.keys().collect::<Vec<_>>())?,
            );
        }
        if self.anchored.is_some() || self.carriers.is_some() {
            self.anchored
                .as_ref()
                .unwrap_or(&state.anchored)
                .validate(self.carriers.as_ref().unwrap_or(&state.carriers))?;
        }
        if let Some(a) = &self.anchored {
            hashes.insert(
                "anchored.kinds".into(),
                digest(&a.tables.keys().collect::<Vec<_>>())?,
            );
            for (id, rows) in &a.tables {
                hashes.insert(format!("anchored.{}", id.0), digest(rows)?);
            }
        }
        for (name, value) in [
            ("water_kg", self.water_kg),
            ("carbon_kg", self.carbon_kg),
            ("energy_j", self.energy_j),
        ] {
            if let Some(x) = value {
                if !x.is_finite() {
                    return Err(DeepTimeError::new(
                        ErrorCode::NumericalDivergence,
                        format!("{name} is nonfinite"),
                    ));
                }
                hashes.insert(name.into(), digest(&x)?);
            }
        }
        if !self.events.is_empty() {
            self.events.sort_by_key(|e| e.stable_id);
            let mut ids: BTreeSet<_> = state.events.iter().map(|e| e.stable_id).collect();
            for e in &self.events {
                validate_event(e)?;
                if e.epoch != state.epoch || e.era != state.era || !ids.insert(e.stable_id) {
                    return Err(DeepTimeError::invalid_config(
                        "duplicate event id or wrong event clock",
                    ));
                }
            }
            hashes.insert("events".into(), digest(&self.events)?);
        }
        Ok(hashes)
    }
    fn prepare_for_commit(
        &mut self,
        input: &SimState,
        spec: &StageSpec,
        ledger: &mut ConservationLedger,
    ) -> DeepTimeResult<BTreeMap<String, ContentHash>> {
        let hashes = self.prepare(input, spec)?;
        for rule in &spec.budgets {
            ledger.measure(
                input.epoch,
                &spec.name,
                rule,
                rule.budget.measure(input),
                self.inventory(rule.budget, input),
                self.expected_deltas
                    .get(&rule.budget)
                    .copied()
                    .unwrap_or(0.),
            )?;
        }
        ledger.check_commit()?;
        Ok(hashes)
    }
    fn apply(self, state: &mut SimState) {
        state.fields.extend(self.fields);
        state.events.extend(self.events);
        if let Some(c) = self.carriers {
            state.carriers = c;
        }
        if let Some(a) = self.anchored {
            state.anchored = a;
        }
        if let Some(v) = self.water_kg {
            state.water_kg = v;
        }
        if let Some(v) = self.carbon_kg {
            state.carbon_kg = v;
        }
        if let Some(v) = self.energy_j {
            state.energy_j = v;
        }
    }
    fn inventory(&self, b: Budget, input: &SimState) -> f64 {
        match b {
            Budget::RockVolume => self
                .carriers
                .as_ref()
                .unwrap_or(&input.carriers)
                .rock_volume(),
            Budget::Area => self
                .carriers
                .as_ref()
                .unwrap_or(&input.carriers)
                .area_m2
                .iter()
                .sum(),
            Budget::Water => self.water_kg.unwrap_or(input.water_kg),
            Budget::Carbon => self.carbon_kg.unwrap_or(input.carbon_kg),
            Budget::Energy => self.energy_j.unwrap_or(input.energy_j),
        }
    }
}

struct EpochTrial {
    state: SimState,
    stages: Vec<usize>,
    next: usize,
    delta: StageTrial,
    wall_us: u64,
    dt_s: f64,
    digests: Vec<StageDigest>,
    conservation: ConservationLedger,
    benchmarks: BenchmarkLedger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepResult {
    Accepted,
    Yielded,
    Finished,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    version: u32,
    replay_command: String,
    state: SimState,
    plan: Vec<EraPhase>,
    stages: Vec<StageSpec>,
    hashes: StateHashLedger,
    conservation: ConservationLedger,
    benchmarks: BenchmarkLedger,
}

pub struct RunDriver<E: Executor = RayonExecutor> {
    state: SimState,
    plan: Vec<EraPhase>,
    total_epochs: u64,
    replay_command: String,
    stages: Vec<Box<dyn Stage<E>>>,
    executor: E,
    observer: Arc<dyn Observer>,
    cancel: CancelToken,
    pending: Option<EpochTrial>,
    hashes: StateHashLedger,
    conservation: ConservationLedger,
    benchmarks: BenchmarkLedger,
    failure: Option<FailureBundle>,
}
impl<E: Executor> RunDriver<E> {
    /// The host supplies its replay invocation, including its run store or input arguments.
    pub fn new(
        state: SimState,
        plan: Vec<EraPhase>,
        stages: Vec<Box<dyn Stage<E>>>,
        executor: E,
        observer: Arc<dyn Observer>,
        replay_command: String,
    ) -> DeepTimeResult<Self> {
        state.validate()?;
        if replay_command.trim().is_empty() {
            return Err(DeepTimeError::invalid_config("missing host replay command"));
        }
        let mut total = 0u64;
        if plan.first().is_none_or(|p| p.era != state.era) || state.epoch != 0 {
            return Err(DeepTimeError::invalid_config(
                "expected epoch zero in first era",
            ));
        }
        for p in &plan {
            if p.epochs == 0
                || !p.dt_s.is_finite()
                || p.dt_s <= 0.
                || !stages.iter().any(|s| s.spec().era == p.era)
            {
                return Err(DeepTimeError::invalid_config(
                    "era requires positive duration, timestep and registered stages",
                ));
            }
            total = total
                .checked_add(p.epochs)
                .ok_or_else(|| DeepTimeError::invalid_config("epoch count overflow"))?;
        }
        let mut names = BTreeSet::new();
        let mut owners = BTreeSet::new();
        for s in &stages {
            let spec = s.spec();
            if spec.name.is_empty()
                || !names.insert((&spec.era, &spec.name))
                || !plan.iter().any(|p| p.era == spec.era)
            {
                return Err(DeepTimeError::invalid_config("invalid stage name or era"));
            }
            for w in &spec.writes {
                if w.is_empty() || (w != "events" && !owners.insert((&spec.era, w))) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "invalid or duplicate writer for {w}"
                    )));
                }
            }
            let mut budgets = BTreeSet::new();
            for r in &spec.budgets {
                if !r.tolerance_rel.is_finite() || r.tolerance_rel < 0. || !budgets.insert(r.budget)
                {
                    return Err(DeepTimeError::invalid_config("invalid or duplicate budget"));
                }
            }
        }
        let mut ready = BTreeSet::new();
        for stage in &stages {
            let spec = stage.spec();
            for (name, version) in &spec.reads {
                if *version == FieldTimeRef::CurrentTrial
                    && owners.contains(&(&spec.era, name))
                    && !ready.contains(&(&spec.era, name))
                {
                    return Err(DeepTimeError::invalid_config(format!(
                        "{} reads {name} before its current-trial writer",
                        spec.name
                    )));
                }
            }
            ready.extend(spec.writes.iter().map(|w| (&spec.era, w)));
        }
        Ok(Self {
            state,
            plan,
            total_epochs: total,
            replay_command,
            stages,
            executor,
            observer,
            cancel: CancelToken::default(),
            pending: None,
            hashes: StateHashLedger::default(),
            conservation: ConservationLedger::default(),
            benchmarks: BenchmarkLedger::default(),
            failure: None,
        })
    }
    pub fn state(&self) -> &SimState {
        &self.state
    }
    pub fn hashes(&self) -> &StateHashLedger {
        &self.hashes
    }
    pub fn conservation(&self) -> &ConservationLedger {
        &self.conservation
    }
    pub fn benchmarks(&self) -> &BenchmarkLedger {
        &self.benchmarks
    }
    pub fn failure_bundle(&self) -> Option<&FailureBundle> {
        self.failure.as_ref()
    }
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
    fn phase(&self, epoch: u64) -> Option<&EraPhase> {
        let mut last = 0;
        self.plan.iter().find(|p| {
            last += p.epochs;
            epoch <= last
        })
    }
    fn begin(&self) -> DeepTimeResult<EpochTrial> {
        let epoch = self.state.epoch + 1;
        let phase = self
            .phase(epoch)
            .ok_or_else(|| DeepTimeError::invalid_config("epoch outside era plan"))?;
        let mut state = self.state.clone();
        state.epoch = epoch;
        state.era = phase.era.clone();
        state.sim_time_s += phase.dt_s;
        if !state.sim_time_s.is_finite() || state.sim_time_s <= self.state.sim_time_s {
            return Err(DeepTimeError::numerical_divergence(
                "clock",
                epoch,
                "clock cannot advance",
            ));
        }
        let stages = self
            .stages
            .iter()
            .enumerate()
            .filter(|(_, s)| s.spec().era == phase.era)
            .map(|(i, _)| i)
            .collect();
        Ok(EpochTrial {
            delta: StageTrial::default(),
            state,
            stages,
            next: 0,
            wall_us: 0,
            dt_s: phase.dt_s,
            digests: Vec::new(),
            conservation: ConservationLedger::default(),
            benchmarks: BenchmarkLedger::default(),
        })
    }
    pub fn step_one(&mut self) -> DeepTimeResult<StepResult> {
        self.step(None)
    }
    pub fn step_budget(&mut self, budget: &YieldBudget) -> DeepTimeResult<StepResult> {
        self.step(Some(budget))
    }
    fn step(&mut self, budget: Option<&YieldBudget>) -> DeepTimeResult<StepResult> {
        if let Err(e) = self.cancel.check() {
            self.pending = None;
            return Err(e);
        }
        if self.state.epoch == self.total_epochs {
            return Ok(StepResult::Finished);
        }
        if budget.is_some_and(YieldBudget::exhausted) {
            return Ok(StepResult::Yielded);
        }
        let mut t = match self.pending.take() {
            Some(t) => t,
            None => self.begin()?,
        };
        let token = match budget {
            Some(b) => self.cancel.with_budget(b.clone()),
            None => self.cancel.clone(),
        };
        while t.next < t.stages.len() {
            let stage = &self.stages[t.stages[t.next]];
            let spec = stage.spec().clone();
            let ctx = StageContext {
                executor: &self.executor,
                cancel: &token,
                previous_accepted: &self.state,
                current_trial: &t.state,
                reads: &spec.reads,
                epoch: t.state.epoch,
                era: &t.state.era,
                end_time_s: t.state.sim_time_s,
                dt_s: t.dt_s,
            };
            let start = Instant::now();
            let result = ctx
                .validate_reads()
                .and_then(|_| stage.advance(&ctx, &t.state, &mut t.delta));
            t.wall_us = t
                .wall_us
                .saturating_add(start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
            self.cancel.check()?;
            match result {
                Err(ref e) if token.slice_error(e) => {
                    t.delta = StageTrial::default();
                    self.pending = Some(t);
                    return Ok(StepResult::Yielded);
                }
                Err(e) => return Err(self.abort(&t, &spec, e)?),
                Ok(StageStatus::Yield) => {
                    self.pending = Some(t);
                    return Ok(StepResult::Yielded);
                }
                Ok(StageStatus::Complete) => {}
            }
            let prepared = t
                .delta
                .prepare_for_commit(&t.state, &spec, &mut t.conservation);
            let hashes = match prepared {
                Ok(h) => h,
                Err(e) => return Err(self.abort(&t, &spec, e)?),
            };
            t.digests.extend(
                hashes
                    .into_iter()
                    .map(|(field_name, output_hash)| StageDigest {
                        epoch: t.state.epoch,
                        era: t.state.era.clone(),
                        stage: spec.name.clone(),
                        field_name,
                        output_hash,
                    }),
            );
            t.benchmarks.records.push(StageBenchmark {
                epoch: t.state.epoch,
                stage: spec.name.clone(),
                wall_us: t.wall_us,
                tracked_allocated_bytes: t.delta.tracked_allocated_bytes,
            });
            std::mem::take(&mut t.delta).apply(&mut t.state);
            t.next += 1;
            t.wall_us = 0;
            if t.next < t.stages.len() && budget.is_some_and(YieldBudget::exhausted) {
                self.pending = Some(t);
                return Ok(StepResult::Yielded);
            }
        }
        self.commit(t)?;
        Ok(StepResult::Accepted)
    }
    /// Publish a fully prepared trial as the new accepted state. Every stage
    /// already passed its own conservation check; the ledger is re-checked as
    /// a whole here because this is the only point that mutates `self.state`.
    fn commit(&mut self, t: EpochTrial) -> DeepTimeResult<()> {
        self.cancel.check()?;
        t.conservation.check_commit()?;
        self.state = t.state;
        self.failure = None;
        for d in t.digests {
            self.observer.on_stage_digest(&d);
            self.hashes.record(d);
        }
        for r in &t.conservation.records {
            self.observer.on_conservation(r);
        }
        self.conservation.records.extend(t.conservation.records);
        for b in &t.benchmarks.records {
            for (metric, unit, value) in [
                ("wall", "us", b.wall_us),
                ("tracked_allocations", "bytes", b.tracked_allocated_bytes),
            ] {
                self.observer.on_metric(&MetricSample {
                    epoch: b.epoch,
                    stage: b.stage.clone(),
                    metric: metric.into(),
                    unit: unit.into(),
                    value: value as f64,
                });
            }
        }
        self.benchmarks.records.extend(t.benchmarks.records);
        self.observer.on_progress(&ProgressUpdate {
            run_id: self.state.run_id,
            era: self.state.era.clone(),
            epoch: self.state.epoch,
            total_epochs: self.total_epochs,
            sim_time_s: self.state.sim_time_s,
            stage: "commit".into(),
            fraction: self.state.epoch as f32 / self.total_epochs as f32,
        });
        Ok(())
    }
    fn abort(
        &mut self,
        t: &EpochTrial,
        spec: &StageSpec,
        e: DeepTimeError,
    ) -> DeepTimeResult<DeepTimeError> {
        let e = e.with_context(&spec.name, t.state.epoch);
        let header = FailureBundleHeader {
            run_id: self.state.run_id,
            last_accepted_epoch: self.state.epoch,
            failing_epoch: t.state.epoch,
            failing_stage: spec.name.clone(),
            error_message: e.to_string(),
            baseline_hash: self.state.state_hash()?,
            offending_cells: t.delta.offending_cells.clone(),
            replay_command: self.replay_command.clone(),
        };
        self.observer.on_failure_bundle(&header);
        self.failure = Some(FailureBundle {
            header,
            error: e.clone(),
            baseline_era: self.state.era.clone(),
            baseline_time_s: self.state.sim_time_s,
            stage_inputs: t.state.clone(),
            residuals: t.delta.residuals.clone(),
            conservation: t.conservation.records.clone(),
        });
        Ok(e)
    }
    /// Verify the rejected stage in isolation against this driver's pinned baseline.
    /// Earlier accepted stages and subsequent epochs are never executed by replay.
    pub fn replay_failure(&self, bundle: &FailureBundle) -> DeepTimeResult<()> {
        let header = &bundle.header;
        let input = &bundle.stage_inputs;
        if header.run_id != self.state.run_id
            || header.baseline_hash != self.state.state_hash()?
            || header.last_accepted_epoch != self.state.epoch
            || self.state.epoch.checked_add(1) != Some(header.failing_epoch)
            || input.epoch != header.failing_epoch
            || input.run_id != header.run_id
            || input.seed != self.state.seed
        {
            return Err(DeepTimeError::invalid_config(
                "failure bundle baseline or stage clock differs",
            ));
        }
        input.validate()?;
        let phase = self
            .phase(input.epoch)
            .ok_or_else(|| DeepTimeError::invalid_config("failure outside era plan"))?;
        if phase.era != input.era || input.sim_time_s != self.state.sim_time_s + phase.dt_s {
            return Err(DeepTimeError::invalid_config(
                "failure bundle era or simulation time differs",
            ));
        }
        let stage = self
            .stages
            .iter()
            .find(|s| s.spec().era == input.era && s.spec().name == header.failing_stage)
            .ok_or_else(|| {
                DeepTimeError::invalid_config("failure stage missing from replay pipeline")
            })?;
        let ctx = StageContext {
            executor: &self.executor,
            cancel: &self.cancel,
            previous_accepted: &self.state,
            current_trial: input,
            reads: &stage.spec().reads,
            epoch: input.epoch,
            era: &input.era,
            end_time_s: input.sim_time_s,
            dt_s: phase.dt_s,
        };
        let mut delta = StageTrial::default();
        let error = loop {
            self.cancel.check()?;
            match ctx
                .validate_reads()
                .and_then(|_| stage.advance(&ctx, input, &mut delta))
            {
                Ok(StageStatus::Yield) => continue,
                Err(e) => break e,
                Ok(StageStatus::Complete) => match delta.prepare_for_commit(
                    input,
                    stage.spec(),
                    &mut ConservationLedger::default(),
                ) {
                    Ok(_) => {
                        return Err(DeepTimeError::invalid_config(
                            "replay succeeded but bundle records a failure",
                        ));
                    }
                    Err(e) => break e,
                },
            }
        };
        if error.with_context(&header.failing_stage, input.epoch) != bundle.error
            || delta.offending_cells != header.offending_cells
        {
            return Err(DeepTimeError::invalid_config(
                "stage replay produced a different failure",
            ));
        }
        Ok(())
    }
    /// Checkpoints are always taken at the last accepted epoch, including while a stage is yielded.
    pub fn checkpoint_bytes(&self) -> DeepTimeResult<Vec<u8>> {
        let cp = Checkpoint {
            version: 1,
            replay_command: self.replay_command.clone(),
            state: self.state.clone(),
            plan: self.plan.clone(),
            stages: self.stages.iter().map(|s| s.spec().clone()).collect(),
            hashes: self.hashes.clone(),
            conservation: self.conservation.clone(),
            benchmarks: self.benchmarks.clone(),
        };
        let body = serde_json::to_vec(&cp)?;
        let mut bytes = ContentHash::of_bytes(&body).0.to_vec();
        bytes.extend(body);
        Ok(bytes)
    }
    pub fn restore_from_checkpoint(
        bytes: &[u8],
        stages: Vec<Box<dyn Stage<E>>>,
        executor: E,
        observer: Arc<dyn Observer>,
    ) -> DeepTimeResult<Self> {
        let (hash, body) = bytes
            .split_at_checked(32)
            .ok_or_else(|| DeepTimeError::corrupt_archive("truncated runtime checkpoint"))?;
        if ContentHash::of_bytes(body).0 != hash {
            return Err(DeepTimeError::corrupt_archive(
                "runtime checkpoint hash mismatch",
            ));
        }
        let cp: Checkpoint = serde_json::from_slice(body)?;
        if cp.version != 1 {
            return Err(DeepTimeError::unsupported_version(
                "unknown runtime checkpoint version",
            ));
        }
        if !stages.iter().map(|s| s.spec()).eq(&cp.stages) {
            return Err(DeepTimeError::invalid_config(
                "stage pipeline differs from checkpoint",
            ));
        }
        cp.state.validate()?;
        cp.hashes.validate()?;
        cp.conservation.check_commit()?;
        let first = cp
            .plan
            .first()
            .ok_or_else(|| DeepTimeError::corrupt_archive("empty checkpoint plan"))?;
        let initial = SimState::new(cp.state.run_id, cp.state.seed, first.era.clone());
        let mut driver = Self::new(
            initial,
            cp.plan,
            stages,
            executor,
            observer,
            cp.replay_command,
        )?;
        if driver
            .phase(cp.state.epoch)
            .is_none_or(|p| p.era != cp.state.era)
        {
            return Err(DeepTimeError::corrupt_archive(
                "checkpoint era cursor mismatch",
            ));
        }
        driver.state = cp.state;
        driver.hashes = cp.hashes;
        driver.conservation = cp.conservation;
        driver.benchmarks = cp.benchmarks;
        Ok(driver)
    }
}
