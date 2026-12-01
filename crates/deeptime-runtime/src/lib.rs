// SPDX-License-Identifier: MPL-2.0
//! Material-frame simulation stores, deterministic execution and the accepted-epoch driver.
pub mod carrier;

pub mod exec;
pub mod forensics;
pub mod rng;
pub mod scheduler;

pub use carrier::*;
pub use deeptime_model::{DeepTimeError, DeepTimeResult};
pub use exec::*;
pub use forensics::*;
pub use rng::*;
pub use scheduler::*;

#[cfg(test)]
mod gate_tests;

#[cfg(test)]
mod driver_tests;
#[cfg(test)]
mod exec_tests;
