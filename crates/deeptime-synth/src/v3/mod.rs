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
//! * [`bvh`] and [`program`]: full-footprint feature lookup and reusable chunk intervals.
//! * [`mesoscale`] and [`sdf`]: optional planet-frame relief and bounded 3D modifiers.
//! * [`landscape`], [`landforms`] and [`minerals`]: process-conditioned relief amplification,
//!   inland water and ice, landform geometry, and zoned mineral bodies.
//! * [`climate`]: read-only climate sampling at a block (lapse, seasons, aridity).
//! * [`lod`]: the 14-level Planetarium LOD reducer contract.
//! * [`fixtures`]: deterministic walking-skeleton fixture planets.

pub mod bvh;
pub mod climate;
pub mod evaluator;
pub mod fixtures;
pub mod landforms;
pub mod landscape;
pub mod lod;
pub mod math;
pub mod mesoscale;
pub mod minerals;
pub mod program;
pub mod projection;
pub mod sdf;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_accel;
#[cfg(test)]
mod tests_small_world;
#[cfg(test)]
mod tests_w1c;

pub use bvh::{DisplacedSupport, FaceSpatialBvh};
pub use climate::ClimateSample;
pub use evaluator::{
    ANCHORED_KIND_DIP_DOMAIN, ANCHORED_KIND_INTRUSIVE_CONTACT, ANCHORED_KIND_ORE_DEPOSIT,
    BaseColumnSample, CapLayer, ColumnSample, CompiledChunk, CompiledSection, ContactHit,
    MaterialEvaluator, OreHit, OverlayColumn, SectionContent, VoxelKind, VoxelMaterial,
};
pub use fixtures::{
    fantasy_channel_specimen, non_silicate_ice_specimen, process_specimen, two_age_specimen,
};
pub use landforms::{is_landform_kind, landform_slug};
pub use landscape::{
    InlandWater, SYNTHESIS_OPTIONAL_FIELDS, SynthesisConfig, synthesis_field_names,
};
pub use lod::{LodSample, MAX_LOD_LEVEL, sample_lod_cell};
pub use mesoscale::{
    MesoscaleInputs, MesoscaleRefinement, ReliefClosure, relief_mean_from_surface,
};
pub use minerals::{
    ANCHORED_KIND_MINERAL_BODY, MineralBodyInfo, OreCommodity, OreZones, mineral_body_info,
};
pub use program::{ChunkGeologyOptions, ChunkGeologyProgram};
pub use projection::{
    CellIsometry, ProjectedPoint, QuarterTurn, RadialMap, RadialSpan, SeamBandCell,
    WorldProjection, elev_m_to_y, y_to_depth_below_surface_m, y_to_elev_m,
};
pub use sdf::{SdfBox, SdfModifier, SdfModifiers, VerticalWarp};
