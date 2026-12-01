// SPDX-License-Identifier: MPL-2.0
//! Temporal mineral systems and derived geography for immutable planet products.

pub mod deposits;
pub mod orientation;
pub mod petroleum;
pub mod views;

use deeptime_model::{DeepTimeError, DeepTimeResult};

fn require(condition: bool, message: &str) -> DeepTimeResult<()> {
    if condition {
        Ok(())
    } else {
        Err(DeepTimeError::invalid_config(message))
    }
}

fn nonnegative(value: f64, name: &str) -> DeepTimeResult<f64> {
    require(value.is_finite() && value >= 0.0, name)?;
    Ok(value)
}

fn positive(value: f64, name: &str) -> DeepTimeResult<f64> {
    require(value.is_finite() && value > 0.0, name)?;
    Ok(value)
}

fn fraction(value: f64, name: &str) -> DeepTimeResult<f64> {
    require((0.0..=1.0).contains(&value), name)?;
    Ok(value)
}

#[cfg(test)]
mod tests;
