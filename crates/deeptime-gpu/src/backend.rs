// SPDX-License-Identifier: MPL-2.0
//! Solver configuration: precision mode, refinement budget, and the explicit error helpers.

use deeptime_kernel::solver::{PreconditionerKind, SolverConfig};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode};

/// Default number of host f64 refinement steps (each restarts device CG on the true residual).
pub const DEFAULT_MAX_REFINEMENTS: usize = 16;

/// Device arithmetic for the inner CG iterations. The host always finishes dot products and
/// the true residual in `f64`; this only selects the per-element device arithmetic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GpuPrecisionMode {
    /// Portable default: double-float `vec2<f32>` (about 48 significand bits) on any adapter,
    /// no `SHADER_F64` needed.
    #[default]
    DoubleFloatEmulated,
    /// Plain `f32` storage and arithmetic. Only when explicitly chosen; it needs more host
    /// refinement steps on high-contrast operators and may miss tight tolerances (explicit
    /// error, never a silent mode change).
    F32Fast,
}

impl GpuPrecisionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::DoubleFloatEmulated => "pcg-df64",
            Self::F32Fast => "pcg-f32",
        }
    }

    /// Bytes per device scalar.
    pub fn bytes_per_real(self) -> u64 {
        match self {
            Self::DoubleFloatEmulated => 8,
            Self::F32Fast => 4,
        }
    }

    /// Smallest inner (device recurrence) relative residual requested per refinement step:
    /// a few units of roundoff of the device arithmetic, below which the recurrence stalls.
    pub fn inner_tol_floor(self) -> f64 {
        match self {
            Self::DoubleFloatEmulated => 1e-12,
            Self::F32Fast => 1e-5,
        }
    }
}

/// Configuration of [`crate::GpuLinearSolver`].
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSolverConfig {
    /// Same meaning as for `deeptime_kernel::solver::LinearSolver`: `rel_tol` bounds the true
    /// f64 residual, `max_iters` bounds total device iterations over all refinement steps,
    /// and `preconditioner` must be `Jacobi` (the only GPU preconditioner).
    pub solver: SolverConfig,
    pub precision: GpuPrecisionMode,
    /// Host f64 refinement steps before reporting `NumericalDivergence`.
    pub max_refinements: usize,
}

impl GpuSolverConfig {
    /// Jacobi PCG, double-float device arithmetic, kernel default tolerance and iteration cap.
    pub fn new(stage: impl Into<String>) -> Self {
        Self {
            solver: SolverConfig::new(stage, PreconditionerKind::Jacobi),
            precision: GpuPrecisionMode::DoubleFloatEmulated,
            max_refinements: DEFAULT_MAX_REFINEMENTS,
        }
    }

    pub fn with_precision(mut self, precision: GpuPrecisionMode) -> Self {
        self.precision = precision;
        self
    }

    /// Rejects anything the GPU path cannot honor. D-04: never substitutes a different
    /// preconditioner or solver.
    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.solver.preconditioner != PreconditionerKind::Jacobi {
            return Err(DeepTimeError::invalid_config(format!(
                "GPU solver supports only PreconditionerKind::Jacobi, got {:?}; SSOR and \
                 CoarseGridGalerkin run only on the CPU LinearSolver and are never \
                 substituted automatically (D-04)",
                self.solver.preconditioner
            )));
        }
        let tol = self.solver.rel_tol;
        if !(tol > 0.0 && tol.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "GPU solver rel_tol must be positive and finite, got {tol}"
            )));
        }
        if self.max_refinements == 0 {
            return Err(DeepTimeError::invalid_config(
                "GPU solver max_refinements must be at least 1",
            ));
        }
        Ok(())
    }
}

/// `ErrorCode::GpuDeviceError` with a message.
pub(crate) fn gpu_error(msg: impl Into<String>) -> DeepTimeError {
    DeepTimeError::new(ErrorCode::GpuDeviceError, msg)
}
