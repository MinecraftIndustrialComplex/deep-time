// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 hydrology physics stage crate (M2).
//!
//! - [`water_budget`]: the single freshwater owner and the flotation-corrected glacio-eustatic
//!   sea-level solve against a frozen unloaded baseline (zero double-loading).
//! - [`routing`]: Priority-Flood, the sill/depression hierarchy, Fill-Spill-Merge water-balance
//!   lakes, playas and evaporites, antecedent routing and the shared `(D, phi_c)` relief closure.
//! - [`fluvial`]: sub-stepped implicit FastScape + Yuan stream power, nonlinear hillslope creep and
//!   branching river / delta / meander / braid / fan descriptors.
//! - [`knickpoints`]: multi-link `f64` knickpoint fronts and anchored `f64` escarpment fronts.
//! - [`cryo_finisher`]: glaciers, fjords, outburst megafloods and the Recent-Epoch kyr Finisher.

pub mod cryo_finisher;
pub mod fluvial;
pub mod grid;
pub mod knickpoints;
pub mod routing;
pub mod water_budget;

pub use cryo_finisher::*;
pub use fluvial::*;
pub use grid::*;
pub use knickpoints::*;
pub use routing::*;
pub use water_budget::*;

#[cfg(test)]
mod tests;
