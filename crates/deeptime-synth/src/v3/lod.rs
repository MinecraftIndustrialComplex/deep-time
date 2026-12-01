// SPDX-License-Identifier: MPL-2.0
//! 14-level Planetarium LOD reducer contract (Decision D-12).
//!
//! Level 0 is the block lattice at a pin and is the truth. Level `L` (`0..=14`) tiles the
//! lattice into aligned `stride x stride` cells, `stride = 2^L` (1 to 16,384 blocks). The
//! declared reduction of a cell is:
//!
//! * **height / material:** point-sampled at the representative block, the cell centre
//!   `(x0 + stride/2, z0 + stride/2)` (the block itself at Level 0), using the exact Level-0
//!   evaluator, so a Planetarium tile and a server chunk agree to the block at that point;
//! * **error envelope:** `[envelope_min_y, envelope_max_y]`, a conservative bound of the base
//!   `surface_y` of every Level-0 block in the cell. Hence for every Level-0 block `b` in the
//!   cell, `|surface_y(L) - surface_y(b)| <= envelope_max_y - envelope_min_y`.
//!
//! A cell whose representative block does not resolve (cross-net void outside the seam band)
//! is an explicit error, never a substituted value.

use super::evaluator::MaterialEvaluator;
use super::math::floor_div;
use deeptime_live::LiveOverlaySnapshot;
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialId};

/// Highest Planetarium LOD level (`stride = 16,384` blocks).
pub const MAX_LOD_LEVEL: u8 = 14;

/// One reduced LOD cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodSample {
    pub level: u8,
    pub stride: i64,
    pub origin_bx: i64,
    pub origin_bz: i64,
    pub representative_bx: i64,
    pub representative_bz: i64,
    /// Base `surface_y` at the representative block.
    pub surface_y: i32,
    /// Base `ocean_floor_y` at the representative block.
    pub ocean_floor_y: i32,
    pub surface_material: MaterialId,
    /// Conservative bound of the base `surface_y` of every Level-0 block in the cell.
    pub envelope_min_y: f32,
    pub envelope_max_y: f32,
    /// Overlay-composed `surface_y` (snow) at the representative block.
    pub overlay_surface_y: i32,
    pub snow_depth_m: f32,
    pub fallout_kg_m2: f32,
}

impl LodSample {
    /// Declared maximum height error versus any Level-0 block in the cell.
    pub fn error_bound(&self) -> f32 {
        self.envelope_max_y - self.envelope_min_y
    }
}

/// Evaluates the Level-`level` cell containing block `(bx, bz)`.
pub fn sample_lod_cell(
    eval: &MaterialEvaluator,
    level: u8,
    bx: i64,
    bz: i64,
    overlay: Option<&LiveOverlaySnapshot>,
) -> DeepTimeResult<LodSample> {
    let max = eval
        .projection()
        .realization()
        .max_lod_level
        .min(MAX_LOD_LEVEL);
    if level > max {
        return Err(DeepTimeError::invalid_config(format!(
            "LOD level {level} exceeds the realization maximum {max}"
        )));
    }
    let stride = 1i64 << level;
    let (x0, z0) = (
        floor_div(bx, stride) * stride,
        floor_div(bz, stride) * stride,
    );
    let (rx, rz) = if level == 0 {
        (x0, z0)
    } else {
        (x0 + stride / 2, z0 + stride / 2)
    };
    let col = eval.evaluate_column_with_overlay(rx, rz, overlay)?;
    let (lo, hi) = if level == 0 {
        (col.base.surface_y as f32, col.base.surface_y as f32)
    } else {
        // Clip the cell to the projection's z range; x wraps.
        let (zmin, zmax) = eval.projection().z_range();
        eval.surface_bounds_over_blocks(x0, z0.max(zmin), x0 + stride, (z0 + stride).min(zmax))?
    };
    Ok(LodSample {
        level,
        stride,
        origin_bx: x0,
        origin_bz: z0,
        representative_bx: rx,
        representative_bz: rz,
        surface_y: col.base.surface_y,
        ocean_floor_y: col.base.ocean_floor_y,
        surface_material: col.base.surface_material,
        envelope_min_y: lo,
        envelope_max_y: hi,
        overlay_surface_y: col.surface_y,
        snow_depth_m: col.overlay.map_or(0.0, |o| o.snow_depth_m),
        fallout_kg_m2: col.overlay.map_or(0.0, |o| o.fallout_kg_m2),
    })
}
