// SPDX-License-Identifier: MPL-2.0
//! `deeptime-landforms`: every discrete `Anchored` landform of Deep Time V2 (M2).
//!
//! Volcanoes, hotspot chains and LIP columnar basalts; Collins impact craters; Plummer-Busenberg
//! karst, tower karst and cenotes; Darwinian reefs and atolls; granite exfoliation domes,
//! sandstone pillar fields and aeolian dune ergs. Each record converts cleanly to an
//! `AnchoredHeader` plus a typed JSON payload through the [`Landform`] trait.
//!
//! Conventions: SI units, deterministic keyed randomness only, and typed errors instead of silent
//! fallbacks (Decision D-04).

pub mod common;
pub mod impacts;
pub mod karst;
pub mod monoliths_ergs;
pub mod reefs;
pub mod volcanoes;

pub use common::{
    G_EARTH, KIND_CENOTE, KIND_DUNE_ERG, KIND_GRANITE_DOME, KIND_IMPACT_CRATER, KIND_KARST_FIELD,
    KIND_PILLAR_FIELD, KIND_REEF_COMPLEX, KIND_VOLCANO, Landform, Placement, Site, decode_payload,
};

#[cfg(test)]
mod tests;
