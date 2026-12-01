// SPDX-License-Identifier: MPL-2.0
//! Temporal mineral systems and derived geography for immutable planet products: the
//! data-driven deposit-type catalog (products, USGS grades, bodies), deposit formation,
//! erosion, children and the per-type census.

pub mod catalog;
pub mod census;
pub mod deposits;
pub mod orientation;
pub mod petroleum;
pub mod views;

use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Report `message` as an invalid configuration unless `condition` holds.
fn require(condition: bool, message: &str) -> DeepTimeResult<()> {
    if condition {
        Ok(())
    } else {
        Err(DeepTimeError::invalid_config(message))
    }
}

/// Pass through a finite value that is zero or greater.
fn nonnegative(value: f64, name: &str) -> DeepTimeResult<f64> {
    require(value.is_finite() && value >= 0.0, name)?;
    Ok(value)
}

/// Pass through a finite, strictly positive value.
fn positive(value: f64, name: &str) -> DeepTimeResult<f64> {
    require(value.is_finite() && value > 0.0, name)?;
    Ok(value)
}

/// Pass through a value in `[0, 1]`. NaN is rejected.
fn fraction(value: f64, name: &str) -> DeepTimeResult<f64> {
    require((0.0..=1.0).contains(&value), name)?;
    Ok(value)
}

#[cfg(test)]
mod tests;
