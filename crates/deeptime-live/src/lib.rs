// SPDX-License-Identifier: MPL-2.0
//! `deeptime-live`: isolated daily `PlanetDynamics` overlay decoupled from base geology.
//!
//! Publishes compact versioned overlays (hundreds of KB) and ~30 KB GPU cubemap snapshots for
//! Orbis Planetarium shaders without ever cloning base planet state.
//!
//! * [`overlay`]: exact coarse cubed-sphere topology, `LiveBaseline` (restricted from a
//!   `ReadModel`, which is never held), sequenced `LiveCommand`s, `TracerSpec` registry, and the
//!   immutable `LiveOverlaySnapshot`.
//! * [`engine`]: `LiveDynamicsEngine` (seasonal snow / Semtner sea ice, Toon/Robock aerosol,
//!   magma pulses, CFL-substepped conservative donor-cell tracer transport) and the idempotent
//!   target-state `query_column`.
//! * [`checkpoint`]: bit-exact `to_bytes` / `from_bytes`.
//! * [`cubemap`]: 5-channel `u8` Orbis Planetarium cubemap export / decode.

// Numeric stencil loops index several parallel per-cell arrays at once; iterator zips of five
// arrays are less readable than indexed loops there.
#![allow(clippy::needless_range_loop)]

pub mod checkpoint;
pub mod cubemap;
pub mod engine;
pub mod overlay;

#[cfg(test)]
mod tests;

pub use cubemap::{DecodedCubemap, export_cubemap};
pub use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode, PlanetId, PlanetView};
pub use engine::{LiveDynamicsEngine, StepStats, TracerInventory, query_column};
pub use overlay::{
    ColumnOverlay, ColumnTracer, LiveAction, LiveBaseline, LiveCommand, LiveGridSpec,
    LiveOverlaySnapshot, LiveTopology, MagmaPulse, TracerClass, TracerLayer, TracerSpec,
    WindSource,
};
