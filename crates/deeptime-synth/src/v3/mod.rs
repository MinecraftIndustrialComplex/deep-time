// SPDX-License-Identifier: MPL-2.0
//! `deeptime-synth` v3: pinned `i64`/`f64` world projections and the reference voxel evaluator
//! over the immutable `ReadModel` (strangler cutover; the v2 synthesizer at the crate root stays
//! intact until consumers move).
//!
//! * [`math`]: cross-platform bit-exact trig, SplitMix64, and lattice value noise (D-07).
//! * [`projection`]: `WorldProjection` for `CubeCrossNet` (`4s x 3s`), `EquatorialStrip`, and
//!   corrected `W x W/2` `Cylindrical`; exact `CellIsometry` seam bands; vertical budgets from
//!   80 to 191+ sections and multi-shell radial levels (D-03, D-12, D-13).
//! * [`evaluator`]: `MaterialEvaluator` composing immutable base geology with an uncached
//!   `deeptime-live` overlay, the per-section chunk compiler, and zero-allocation supercruise
//!   `query_surface_bounds`.
//! * [`lod`]: the 14-level Planetarium LOD reducer contract.
//! * [`fixtures`]: deterministic walking-skeleton fixture planets.

pub mod evaluator;
pub mod fixtures;
pub mod lod;
pub mod math;
pub mod projection;

#[cfg(test)]
mod tests;

pub use evaluator::{
    ANCHORED_KIND_DIP_DOMAIN, ANCHORED_KIND_INTRUSIVE_CONTACT, ANCHORED_KIND_ORE_DEPOSIT,
    BaseColumnSample, ColumnSample, CompiledChunk, CompiledSection, ContactHit, MaterialEvaluator,
    OreHit, OverlayColumn, SectionContent, VoxelKind, VoxelMaterial,
};
pub use fixtures::{fantasy_channel_specimen, non_silicate_ice_specimen, two_age_specimen};
pub use lod::{LodSample, MAX_LOD_LEVEL, sample_lod_cell};
pub use projection::{
    CellIsometry, ProjectedPoint, QuarterTurn, RadialMap, RadialSpan, SeamBandCell,
    WorldProjection, elev_m_to_y, y_to_depth_below_surface_m, y_to_elev_m,
};
