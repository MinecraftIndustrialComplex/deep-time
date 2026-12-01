// SPDX-License-Identifier: MPL-2.0
//! Deep Time V3 coupled planetary engine.
//!
//! Unites the seven Wave 2 physics stage crates (`mantle`, `tectonics`, `hydrology`,
//! `landforms`, `climate`, `structure`, `minerals`) with the runtime motion kernel, the kernel
//! column/flexure model, the v3 container store, and the live-dynamics overlay into one ordered,
//! transactional, checkpointable three-era pipeline:
//!
//! 1. `SimEra::DeepTime` macro epochs: mantle -> tectonics -> carrier motion -> column isostasy
//!    -> sea level -> climate -> hydrology -> landforms/structure/minerals -> carbon.
//! 2. `SimEra::RecentFinisher` kyr steps (`deeptime-hydrology::FinisherClock`).
//! 3. `SimEra::LiveDynamics` handoff (`deeptime-live`) with an Orbis cubemap export.
//!
//! Policies: no automatic rules or silent fallbacks (D-04): every invalid input, divergence,
//! cancellation, or conservation breach is an explicit error that persists a `FailureBundle`.
//! Bit-exact determinism across executor thread counts and across interrupt/resume (D-07).

pub mod context;
pub mod deformation;
pub mod engine;
pub mod export;
pub mod features;
pub mod geo;
pub mod metamorphic;
pub mod overrides;
pub mod presets;
pub mod scorecard;
pub mod state;
pub mod store_io;
mod strict_json;
pub mod surface;

pub use deeptime_runtime::{Executor, RayonExecutor, SerialExecutor};
pub use engine::{
    CoupledEngine, CoupledRunReport, FinisherSummary, ForkOverrides, LiveHandoffReport,
    MilestoneRecord, StepOutcome, run_recipe,
};
pub use overrides::{AppliedSpecOverride, SPEC_OVERRIDE_KEYS, apply_spec_overrides};
pub use presets::{
    PresetKind, PresetTuple, RunRecipe, aether_fantasy, earthlike, europa_ice, marslike, venuslike,
};
pub use scorecard::{EarthScorecard, MetricStatus, ScorecardMetric, ScorecardReport};
pub use state::CoupledState;
pub use store_io::{CheckpointEnvelope, RunStore, fork_run};

#[cfg(test)]
mod tests;
