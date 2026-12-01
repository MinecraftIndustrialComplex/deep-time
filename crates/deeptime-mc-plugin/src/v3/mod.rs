// SPDX-License-Identifier: MPL-2.0
//! Generation-pinned host services for the v3 read model.

pub mod biomes;
pub mod exec;
mod host;
pub mod jni_api;
pub mod mnc1;
pub mod registry;
pub mod services;

pub use biomes::BiomeKey;
pub use deeptime_model::PlanetGenerationKey;
pub use exec::MicNativeExecutor;
pub use mnc1::{PaletteBindings, PinnedPalette, encode_chunk_mnc1};
pub use registry::{LeasedPlanetView, Lifecycle, PlanetRegistry};

#[cfg(test)]
mod tests;
