// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 mantle physics stage crate (M1): 1D core-mantle thermal evolution with an
//! endogenous lid regime, the 2D convective buoyancy shell with Hoggard dynamic topography and a
//! basal traction proxy, and discrete CMB plumes / Large Igneous Provinces.
//!
//! Strict SI throughout. All randomness is keyed Philox4x64; every invalid input is an explicit
//! `DeepTimeError` (D-04), never a silent fallback.

pub mod plumes;
pub mod shell_2d;
pub mod thermal_1d;

pub use plumes::{
    EVENT_LIP_ERUPTION, EVENT_PLUME_BIRTH, EVENT_PLUME_DEATH, MantlePlume, PlumeEngine,
    PlumeParams, PlumePhase, PlumePopulation, PlumeStep, PlumeSurfaceFlux,
};
pub use shell_2d::{
    MantleShell, ShellForcing, ShellParams, ShellStepReport, area_mean, tangent_gradient,
};
pub use thermal_1d::{
    EnergyClosure, EnergyLedger, LidRegime, MYR_S, RadiogenicIsotope, ThermalDiagnostics,
    ThermalForcing, ThermalModel, ThermalParams, ThermalState1d,
};

#[cfg(test)]
mod tests;
