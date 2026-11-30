// SPDX-License-Identifier: MPL-2.0
//! `deeptime-live`: isolated daily `PlanetDynamics` overlay decoupled from base geology.
//!
//! Publishes compact versioned overlays (hundreds of KB) and ~50 KB GPU cubemap snapshots for
//! Orbis Planetarium shaders without ever cloning base planet state.

pub use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetId, PlanetView};
