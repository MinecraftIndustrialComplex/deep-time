// SPDX-License-Identifier: MPL-2.0
//! Explicit typed error taxonomy across all three tiers (Decision D-04).
//!
//! Zero silent fallbacks, zero silent index-0 rock substitutions, zero fabricated default planets.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable numeric error category mirrored across the C ABI and Studio HTTP API.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum ErrorCode {
    Ok = 0,
    InvalidConfig = 1,
    CatalogValidation = 2,
    UnknownMaterial = 3,
    UnknownField = 4,
    UnknownPlanet = 5,
    NumericalDivergence = 6,
    ConservationViolation = 7,
    ExecutorFailure = 8,
    GpuDeviceError = 9,
    CorruptArchive = 10,
    UnsupportedVersion = 11,
    ResourceBudgetExceeded = 12,
    Cancelled = 13,
    Io = 14,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepTimeError {
    pub code: ErrorCode,
    pub message: String,
    pub stage: Option<String>,
    pub epoch: Option<u64>,
    pub failure_bundle_path: Option<String>,
}

impl DeepTimeError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            stage: None,
            epoch: None,
            failure_bundle_path: None,
        }
    }

    pub fn with_context(mut self, stage: impl Into<String>, epoch: u64) -> Self {
        self.stage = Some(stage.into());
        self.epoch = Some(epoch);
        self
    }

    pub fn with_failure_bundle(mut self, path: impl Into<String>) -> Self {
        self.failure_bundle_path = Some(path.into());
        self
    }

    pub fn invalid_config(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidConfig, msg)
    }

    pub fn catalog_validation(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::CatalogValidation, msg)
    }

    pub fn unknown_material(name: &str) -> Self {
        Self::new(
            ErrorCode::UnknownMaterial,
            format!("unknown material key '{name}'"),
        )
    }

    pub fn unknown_field(name: &str) -> Self {
        Self::new(ErrorCode::UnknownField, format!("unknown field '{name}'"))
    }

    pub fn unknown_planet(id: &str) -> Self {
        Self::new(ErrorCode::UnknownPlanet, format!("unknown planet '{id}'"))
    }

    pub fn numerical_divergence(
        stage: impl Into<String>,
        epoch: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(ErrorCode::NumericalDivergence, detail).with_context(stage, epoch)
    }

    pub fn conservation_violation(
        stage: impl Into<String>,
        epoch: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(ErrorCode::ConservationViolation, detail).with_context(stage, epoch)
    }

    pub fn executor_failure(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ExecutorFailure, msg)
    }

    pub fn corrupt_archive(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::CorruptArchive, msg)
    }

    pub fn unsupported_version(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::UnsupportedVersion, msg)
    }

    pub fn budget_exceeded(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ResourceBudgetExceeded, msg)
    }

    pub fn cancelled(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Cancelled, msg)
    }
}

impl fmt::Display for DeepTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:?}] {}", self.code, self.message)?;
        if let Some(stage) = &self.stage {
            write!(f, " (stage={stage}")?;
            if let Some(epoch) = self.epoch {
                write!(f, ", epoch={epoch}")?;
            }
            write!(f, ")")?;
        }
        if let Some(bundle) = &self.failure_bundle_path {
            write!(f, " [failure_bundle={bundle}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for DeepTimeError {}

impl From<std::io::Error> for DeepTimeError {
    fn from(err: std::io::Error) -> Self {
        Self::new(ErrorCode::Io, err.to_string())
    }
}

impl From<serde_json::Error> for DeepTimeError {
    fn from(err: serde_json::Error) -> Self {
        Self::new(ErrorCode::CorruptArchive, err.to_string())
    }
}

pub type DeepTimeResult<T> = Result<T, DeepTimeError>;
