// SPDX-License-Identifier: MPL-2.0
//! `deeptime-gpu`: explicit opt-in Tier 1/2 `wgpu` sparse SPD linear solver for `N = 256/512`
//! offline mega-world bakes (M7, D-12).
//!
//! Governance:
//! - **D-10:** Tier 1/2 only. `deeptime-mc-plugin` (and every crate it depends on) must never
//!   depend on this crate or on `wgpu`; `tests::tier3_never_depends_on_gpu` enforces it.
//! - **D-04:** zero silent CPU fallback. No adapter, a software adapter that was not explicitly
//!   requested, an unsupported preconditioner, a device error, NaN, non-positive curvature, or a
//!   residual that misses tolerance all return an explicit [`DeepTimeError`]. The host
//!   reference emulator used by the tests is compiled only under `cfg(test)`, so it can never
//!   be selected at runtime.
//! - **D-07:** the solve is deterministic for a given adapter and driver: one invocation per
//!   row, fixed-shape workgroup tree reductions, host partial sums in index order, no atomics.
//!
//! Numerics: Jacobi PCG with the preconditioner applied as the exact symmetric scaling
//! `D^-1/2 A D^-1/2`, double-float (`df64`) WGSL arithmetic by default
//! ([`GpuPrecisionMode::DoubleFloatEmulated`]), and f64 iterative refinement on the host
//! against the true residual `|b - A x| / |b|`, so both precision modes meet the same `f64`
//! tolerance as `deeptime_kernel::solver::LinearSolver`.
//!
//! [`DeepTimeError`]: deeptime_model::DeepTimeError

pub mod backend;
pub mod device;
pub mod df64;
pub mod pcg_gpu;
pub mod shaders;

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

pub use backend::{DEFAULT_MAX_REFINEMENTS, GpuPrecisionMode, GpuSolverConfig};
pub use device::{AdapterPreference, GpuConfig, GpuContext};
pub use df64::Df64;
pub use pcg_gpu::GpuLinearSolver;
