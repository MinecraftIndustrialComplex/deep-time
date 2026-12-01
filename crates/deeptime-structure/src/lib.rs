// SPDX-License-Identifier: MPL-2.0
//! Chronological, feature-local structural geology reference evaluator. Coordinates
//! are east, north, elevation in metres. Time increases from old to young in seconds.
//!
//! Every invalid input is reported as a [`DeepTimeError`]; nothing is clamped or
//! replaced with a default to make an inconsistent history evaluate.

mod crust;
mod geometry;
mod history;
mod kinematics;
mod metamorphism;
mod province;

pub use crust::*;
pub use geometry::*;
pub use history::*;
pub use kinematics::*;
pub use metamorphism::*;
pub use province::*;

use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Report `message` as an invalid configuration unless `condition` holds.
fn require(condition: bool, message: &str) -> DeepTimeResult<()> {
    if condition {
        Ok(())
    } else {
        Err(DeepTimeError::invalid_config(message))
    }
}

/// Pass a finite value through, otherwise report `message`.
fn finite(value: f64, message: &str) -> DeepTimeResult<f64> {
    require(value.is_finite(), message)?;
    Ok(value)
}

/// Require every value to be finite. Use for parameter tuples that are not coordinates.
fn all_finite(values: &[f64], message: &str) -> DeepTimeResult<()> {
    require(values.iter().all(|v| v.is_finite()), message)
}

/// Require a finite, strictly positive value.
fn positive(value: f64, message: &str) -> DeepTimeResult<()> {
    require(value.is_finite() && value > 0.0, message)
}

/// Require a finite value that is zero or greater.
fn nonnegative(value: f64, message: &str) -> DeepTimeResult<()> {
    require(value.is_finite() && value >= 0.0, message)
}

/// Pass a finite feature-frame coordinate triple through.
fn point(p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    all_finite(&p, "nonfinite structural coordinates")?;
    Ok(p)
}
