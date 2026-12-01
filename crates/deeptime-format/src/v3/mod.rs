// SPDX-License-Identifier: MPL-2.0
//! Portable v3 archives and the independently versioned DTVA section stream.

mod blob;
pub mod container;
pub mod dtva;

pub use container::{ContainerProfile, ContainerStore, FailureBundle, ProfileOrEpoch};

#[cfg(test)]
mod tests;
