// SPDX-License-Identifier: MPL-2.0
//! Chronological, feature-local structural geology reference evaluator. Coordinates
//! are east, north, elevation in metres. Time increases from old to young in seconds.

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

fn require(condition: bool, message: &str) -> DeepTimeResult<()> {
    if condition {
        Ok(())
    } else {
        Err(DeepTimeError::invalid_config(message))
    }
}

fn finite(value: f64, name: &str) -> DeepTimeResult<f64> {
    require(value.is_finite(), name)?;
    Ok(value)
}

fn positive(value: f64, name: &str) -> DeepTimeResult<()> {
    require(value.is_finite() && value > 0.0, name)
}

fn nonnegative(value: f64, name: &str) -> DeepTimeResult<()> {
    require(value.is_finite() && value >= 0.0, name)
}

fn point(p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    require(
        p.iter().all(|v| v.is_finite()),
        "nonfinite structural coordinates",
    )?;
    Ok(p)
}
