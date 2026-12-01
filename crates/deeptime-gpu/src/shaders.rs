// SPDX-License-Identifier: MPL-2.0
//! WGSL sources (embedded at compile time) and headless `naga` validation.
//!
//! `pcg.wgsl` is written once against the `Real` interface; a precision prelude
//! (`df64.wgsl` or `f32.wgsl`) supplies it. [`validate_module`] parses and validates a module
//! with `naga` and *no* optional capabilities (in particular no `FLOAT64`), so a passing check
//! on a headless CI host proves the kernels need nothing beyond baseline WebGPU.

use crate::backend::GpuPrecisionMode;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use naga::valid::{Capabilities, ValidationFlags, Validator};

/// Double-float (`vec2<f32>` hi + lo) prelude.
pub const DF64_PRELUDE: &str = include_str!("../shaders/df64.wgsl");
/// Plain `f32` prelude (explicit `F32Fast` mode only).
pub const F32_PRELUDE: &str = include_str!("../shaders/f32.wgsl");
/// CSR SpMV, update and fixed-order reduction kernels.
pub const PCG_KERNELS: &str = include_str!("../shaders/pcg.wgsl");

/// Workgroup size shared by every kernel (`@workgroup_size(256)` in `pcg.wgsl`).
pub const WORKGROUP_SIZE: u32 = 256;

pub const ENTRY_SPMV_DOT: &str = "spmv_dot";
pub const ENTRY_UPDATE_XR_DOT: &str = "update_xr_dot";
pub const ENTRY_UPDATE_P: &str = "update_p";
pub const ENTRY_POINTS: [&str; 3] = [ENTRY_SPMV_DOT, ENTRY_UPDATE_XR_DOT, ENTRY_UPDATE_P];

/// Complete WGSL module for a precision mode.
pub fn pcg_module_source(mode: GpuPrecisionMode) -> String {
    let prelude = match mode {
        GpuPrecisionMode::DoubleFloatEmulated => DF64_PRELUDE,
        GpuPrecisionMode::F32Fast => F32_PRELUDE,
    };
    format!("{prelude}\n{PCG_KERNELS}")
}

/// Parses and validates a WGSL module with baseline capabilities and checks that every
/// expected entry point is present.
pub fn validate_module(label: &str, source: &str, entry_points: &[&str]) -> DeepTimeResult<()> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| {
        DeepTimeError::invalid_config(format!(
            "WGSL module '{label}' failed to parse:\n{}",
            e.emit_to_string(source)
        ))
    })?;
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| {
            DeepTimeError::invalid_config(format!(
                "WGSL module '{label}' failed validation without optional capabilities:\n{}",
                e.emit_to_string(source)
            ))
        })?;
    for name in entry_points {
        if !module.entry_points.iter().any(|ep| ep.name == *name) {
            return Err(DeepTimeError::invalid_config(format!(
                "WGSL module '{label}' has no entry point '{name}'"
            )));
        }
    }
    Ok(())
}

/// Validates the PCG module for one precision mode.
pub fn validate_pcg_module(mode: GpuPrecisionMode) -> DeepTimeResult<()> {
    validate_module(mode.label(), &pcg_module_source(mode), &ENTRY_POINTS)
}

/// Validates every shipped module (both precision modes). Needs no GPU.
pub fn validate_all() -> DeepTimeResult<()> {
    for mode in [
        GpuPrecisionMode::DoubleFloatEmulated,
        GpuPrecisionMode::F32Fast,
    ] {
        validate_pcg_module(mode)?;
    }
    Ok(())
}
