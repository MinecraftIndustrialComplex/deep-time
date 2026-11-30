// SPDX-License-Identifier: MPL-2.0
//! Canonical planet, run, realization, catalog, and query-pin identities (Decisions D-07, D-11).

use crate::hash::ContentHash;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Unique run identity hash over build, parameters, catalogs, `PlanetSpec`, `RunConfig`, seed,
/// platform class, CPU features, thread count, and solver choice.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct RunId(pub ContentHash);

/// Immutable planet identity: the SHA-256 content hash of its published `ReadModel` artifact.
/// Seeds are inputs to generation, never planet identities (Decision D-07).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct PlanetId(pub ContentHash);

/// Content digest of a `Realization` (projection, circumference, SO(3) rotation, vertical budget,
/// scale policy, and realization version).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct RealizationId(pub ContentHash);

/// Content digest of the validated, interned `MaterialCatalog` + `FieldCatalog`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct CatalogDigest(pub ContentHash);

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run:{}", self.0.short_hex())
    }
}

impl fmt::Display for PlanetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "planet:{}", self.0.short_hex())
    }
}

impl fmt::Display for RealizationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "realization:{}", self.0.short_hex())
    }
}

impl fmt::Display for CatalogDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "catalog:{}", self.0.short_hex())
    }
}

/// Explicit immutable query pin required by every consumer (CLI, Studio, C FFI, Orbis server &
/// Planetarium client). Caches key strictly on this pin (Invariant 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlanetView {
    pub planet_id: PlanetId,
    pub realization_id: RealizationId,
    pub catalog_digest: CatalogDigest,
    /// Accepted geological epoch of the base geology snapshot.
    pub base_epoch: u64,
    /// Monotonic live overlay revision (`0` = static base with no live overlay applied).
    pub overlay_epoch: u64,
}

/// Multi-planet host registry key replacing process-wide singletons in Tier 3.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PlanetGenerationKey {
    pub save_id: String,
    pub dimension_id: String,
    pub generation: u64,
}

impl PlanetGenerationKey {
    pub fn new(
        save_id: impl Into<String>,
        dimension_id: impl Into<String>,
        generation: u64,
    ) -> Self {
        Self {
            save_id: save_id.into(),
            dimension_id: dimension_id.into(),
            generation,
        }
    }
}

/// Named simulation era in an extensible multi-era pipeline (Decision D-11).
///
/// Eras chain cleanly over immutable `.dtrun` checkpoints so future upstream or downstream
/// simulations (accretion, biosphere, macro-evolution, prehistory/civilization) plug in without
/// rewriting the core tectonic/climate engine.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum SimEra {
    AccretionHadean,
    DeepTime,
    RecentFinisher,
    BiosphereEvolution,
    PrehistoryCivilization,
    LiveDynamics,
    Custom(String),
}

impl SimEra {
    pub fn slug(&self) -> &str {
        match self {
            Self::AccretionHadean => "accretion_hadean",
            Self::DeepTime => "deep_time",
            Self::RecentFinisher => "recent_finisher",
            Self::BiosphereEvolution => "biosphere_evolution",
            Self::PrehistoryCivilization => "prehistory_civilization",
            Self::LiveDynamics => "live_dynamics",
            Self::Custom(name) => name.as_str(),
        }
    }
}
