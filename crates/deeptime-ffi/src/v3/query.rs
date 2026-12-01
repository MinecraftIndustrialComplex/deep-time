// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_model::{
    DepthMode, FieldBuffer, FieldId, InteriorLayerKind, ProjectionKind, Realization, VerticalBudget,
};
use deeptime_synth::v3::projection::dir_to_face_xi_eta;
use deeptime_synth::v3::{MAX_LOD_LEVEL, MaterialEvaluator, VoxelKind, WorldProjection};

pub struct DtEvaluatorV3(MaterialEvaluator);
static EVALUATORS: Handles<DtEvaluatorV3> = Handles::new();

impl DtRealizationV3 {
    /// Builds the world projection with identity orientation and the default scale
    /// policy. `WorldProjection::new` validates the remaining realization fields.
    fn projection(&self, radius: f64) -> DeepTimeResult<WorldProjection> {
        let projection = match self.projection {
            DT_CUBE_CROSS_NET => ProjectionKind::CubeCrossNet,
            DT_EQUATORIAL_STRIP => ProjectionKind::EquatorialStrip,
            DT_CYLINDRICAL => ProjectionKind::Cylindrical,
            _ => return Err(DeepTimeError::invalid_config("unknown projection")),
        };
        let depth_mode = match self.depth_mode {
            DT_SINGLE_RADIAL_COLUMN => DepthMode::SingleRadialColumn,
            DT_MULTI_SHELL => DepthMode::MultiShell,
            _ => return Err(DeepTimeError::invalid_config("unknown depth mode")),
        };
        let height = i64::from(self.max_y) - i64::from(self.min_y) + 1;
        if !(1..=i32::MAX as i64).contains(&height)
            || !self.land_m_per_unit.is_finite()
            || !self.ocean_m_per_unit.is_finite()
        {
            return Err(DeepTimeError::invalid_config("invalid vertical budget"));
        }
        WorldProjection::new(
            Realization {
                realization_version: Realization::CURRENT_VERSION,
                projection,
                circumference_units: self.circumference_units,
                // Identity quaternion (x, y, z, w).
                so3_orientation: [0., 0., 0., 1.],
                scale_policy: Default::default(),
                max_lod_level: MAX_LOD_LEVEL,
                vertical: VerticalBudget {
                    min_y: self.min_y,
                    max_y: self.max_y,
                    sea_level_y: self.sea_level_y,
                    land_m_per_unit: self.land_m_per_unit,
                    ocean_m_per_unit: self.ocean_m_per_unit,
                    depth_mode,
                },
            },
            radius,
        )
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// config and out follow the struct and output buffer contracts in deeptime_v3.h.
pub unsafe extern "C" fn deeptime_v3_evaluator_create(
    p: *const DtPlanetV3,
    config: *const DtRealizationV3,
    out: *mut *mut DtEvaluatorV3,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        unsafe { sized(config)? };
        let p = PLANETS.get(p)?;
        let projection = unsafe { &*config }.projection(p.model.body_params.radius_m)?;
        let eval = MaterialEvaluator::new(p.model.clone(), projection)?;
        unsafe { out.write(EVALUATORS.insert(Arc::new(DtEvaluatorV3(eval)))?) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_v3_evaluator_free(e: *mut DtEvaluatorV3) -> DtStatus {
    boundary(|| EVALUATORS.remove(e))
}

impl DtEvaluatorV3 {
    /// Reduces the periodic x axis first. The synth wrap translation negates the
    /// wrapped multiple of the circumference, which overflows for `bx` near `i64::MIN`.
    fn wrap_x(&self, bx: i64) -> i64 {
        bx.rem_euclid(self.0.projection().circumference_units())
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to a size-prefixed writable result as described in deeptime_v3.h.
pub unsafe extern "C" fn deeptime_v3_project_block(
    e: *const DtEvaluatorV3,
    bx: i64,
    bz: i64,
    out: *mut DtProjectedPointV3,
) -> DtStatus {
    boundary(|| {
        unsafe { sized(out)? };
        let e = EVALUATORS.get(e)?;
        let p = e.0.projection().block_to_sphere(e.wrap_x(bx), bz)?;
        unsafe {
            out.write(DtProjectedPointV3 {
                struct_size: size_of::<DtProjectedPointV3>() as u32,
                dir_unit: p.dir_unit,
                face: p.face,
                u_face: p.u_face,
                v_face: p.v_face,
                jacobian_m_per_unit: p.jacobian_m_per_unit,
                canonical_bx: p.canonical_bx,
                canonical_bz: p.canonical_bz,
            })
        };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to a size-prefixed writable result as described in deeptime_v3.h.
pub unsafe extern "C" fn deeptime_v3_query_column(
    e: *const DtEvaluatorV3,
    overlay: *const DtOverlaySnapshotV3,
    bx: i64,
    bz: i64,
    out: *mut DtColumnSampleV3,
) -> DtStatus {
    boundary(|| {
        unsafe { sized(out)? };
        let e = EVALUATORS.get(e)?;
        let snap = optional_snapshot(overlay)?;
        let c =
            e.0.evaluate_column_with_overlay(e.wrap_x(bx), bz, snap.as_deref())?;
        unsafe {
            out.write(DtColumnSampleV3 {
                struct_size: size_of::<DtColumnSampleV3>() as u32,
                cell: c.base.cell,
                elevation_m: c.base.elevation_m,
                surface_y: c.surface_y,
                ocean_floor_y: c.base.ocean_floor_y,
                surface_material: c.base.surface_material.0,
                moho_y: c.base.moho_y,
                cmb_y: c.base.cmb_y,
                icb_y: c.base.icb_y,
                has_overlay: c.overlay.is_some() as u8,
                overlay_epoch: c.overlay.map_or(0, |s| s.overlay_epoch),
                snow_voxels: c.snow_voxels,
                sea_ice_voxels: c.sea_ice_voxels,
                temperature_k: c.overlay.map_or(c.base.surface_temp_k, |s| s.temp_k),
                snow_depth_m: c.overlay.map_or(0., |s| s.snow_depth_m),
                sea_ice_m: c.overlay.map_or(0., |s| s.sea_ice_m),
                fallout_kg_m2: c.overlay.map_or(0., |s| s.fallout_kg_m2),
            })
        };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to a size-prefixed writable result as described in deeptime_v3.h.
pub unsafe extern "C" fn deeptime_v3_query_voxel(
    e: *const DtEvaluatorV3,
    overlay: *const DtOverlaySnapshotV3,
    bx: i64,
    by: i32,
    bz: i64,
    out: *mut DtVoxelSampleV3,
) -> DtStatus {
    boundary(|| {
        unsafe { sized(out)? };
        let e = EVALUATORS.get(e)?;
        let snap = optional_snapshot(overlay)?;
        let v =
            e.0.evaluate_voxel_with_overlay(e.wrap_x(bx), by, bz, snap.as_deref())?;
        unsafe {
            out.write(DtVoxelSampleV3 {
                struct_size: size_of::<DtVoxelSampleV3>() as u32,
                kind: voxel_kind_code(v.kind),
                material_id: v.material_id.map_or(DT_MATERIAL_NONE, |m| u32::from(m.0)),
                formation_id: v.formation_id.0,
                ore_grade: v.ore_grade,
                is_cave: v.is_cave as u8,
                temperature_k: v.temperature_k,
                fallout_kg_m2: v.fallout_kg_m2,
            })
        };
        Ok(())
    })
}

const fn voxel_kind_code(kind: VoxelKind) -> u32 {
    match kind {
        VoxelKind::Air => DT_AIR,
        VoxelKind::Water => DT_WATER,
        VoxelKind::Ice => DT_ICE,
        VoxelKind::Snow => DT_SNOW,
        VoxelKind::Bedrock => DT_BEDROCK,
        VoxelKind::Mantle => DT_MANTLE,
        VoxelKind::OuterCoreLiquid => DT_OUTER_CORE_LIQUID,
        VoxelKind::InnerCoreSolid => DT_INNER_CORE_SOLID,
    }
}

const fn layer_code(layer: InteriorLayerKind) -> u32 {
    match layer {
        InteriorLayerKind::Crust => DT_LAYER_CRUST,
        InteriorLayerKind::LithosphericMantle => DT_LAYER_LITHOSPHERIC_MANTLE,
        InteriorLayerKind::AsthenosphericMantle => DT_LAYER_ASTHENOSPHERIC_MANTLE,
        InteriorLayerKind::OuterCoreLiquid => DT_LAYER_OUTER_CORE_LIQUID,
        InteriorLayerKind::InnerCoreSolid => DT_LAYER_INNER_CORE_SOLID,
    }
}

/// Index of the native-grid cell containing `dir`, in `(face, eta, xi)` row-major
/// order over a `6 * face_res * face_res` plane.
fn cell(dir: [f64; 3], face_res: u32) -> DeepTimeResult<usize> {
    if !dir.iter().all(|x| x.is_finite()) || dir == [0.; 3] {
        return Err(DeepTimeError::invalid_config(
            "expected finite nonzero direction",
        ));
    }
    let n = face_res as usize;
    if n == 0 || n.checked_mul(n).and_then(|s| s.checked_mul(6)).is_none() {
        return Err(DeepTimeError::corrupt_archive("invalid plane dimensions"));
    }
    let (face, xi, eta) = dir_to_face_xi_eta(dir);
    // Map a face coordinate in [-1, 1] to [0, n). The +1 edge belongs to the last cell.
    let index = |x: f64| (((x + 1.) * 0.5 * n as f64).floor() as usize).min(n - 1);
    Ok((face * n + index(eta)) * n + index(xi))
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to writable f64 storage.
pub unsafe extern "C" fn deeptime_v3_query_field_by_id(
    p: *const DtPlanetV3,
    field_id: u32,
    x: f64,
    y: f64,
    z: f64,
    out: *mut f64,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        let p = PLANETS.get(p)?;
        let id = FieldId(field_id);
        let desc = p.model.field_catalog.get_by_id(id)?;
        let plane = p
            .model
            .fields
            .get(&id)
            .ok_or_else(|| DeepTimeError::unknown_field(&desc.name))?;
        let i = cell([x, y, z], plane.face_res)?;
        let v = match &plane.buffer {
            FieldBuffer::F32(v) => v.get(i).copied().map(f64::from),
            FieldBuffer::F64(v) => v.get(i).copied(),
            FieldBuffer::U16(v) => v.get(i).copied().map(f64::from),
            FieldBuffer::U32(v) => v.get(i).copied().map(f64::from),
        }
        .ok_or_else(|| DeepTimeError::corrupt_archive("field cell missing"))?;
        unsafe { out.write(v) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// lo and hi point to distinct writable f32 values.
pub unsafe extern "C" fn deeptime_v3_query_surface_bounds(
    e: *const DtEvaluatorV3,
    face: u8,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    lo: *mut f32,
    hi: *mut f32,
) -> DtStatus {
    boundary(|| {
        let (lo, hi) = (output(lo)?, output(hi)?);
        if lo == hi {
            return Err(DeepTimeError::invalid_config(
                "surface bounds require distinct outputs",
            ));
        }
        let (a, b) = EVALUATORS
            .get(e)?
            .0
            .query_surface_bounds(face, u_min, u_max, v_min, v_max)?;
        unsafe {
            lo.write(a);
            hi.write(b)
        };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to a size-prefixed writable result as described in deeptime_v3.h.
pub unsafe extern "C" fn deeptime_v3_query_interior(
    p: *const DtPlanetV3,
    x: f64,
    y: f64,
    z: f64,
    depth_m: f64,
    out: *mut DtInteriorSampleV3,
) -> DtStatus {
    boundary(|| {
        unsafe { sized(out)? };
        let p = PLANETS.get(p)?;
        let r = p.model.body_params.radius_m;
        if !(0.0..=r).contains(&depth_m) {
            return Err(DeepTimeError::invalid_config("depth outside planet"));
        }
        let profile = p
            .model
            .interior
            .get(cell([x, y, z], p.model.face_res)?)
            .ok_or_else(|| DeepTimeError::corrupt_archive("missing interior cell"))?;
        let v = profile.sample_at_depth(depth_m, r);
        unsafe {
            out.write(DtInteriorSampleV3 {
                struct_size: size_of::<DtInteriorSampleV3>() as u32,
                layer: layer_code(v.layer),
                temperature_k: v.temperature_k,
                pressure_pa: v.pressure_pa,
                gravity_m_s2: v.gravity_m_s2,
                melt_fraction: v.melt_fraction,
                relative_hardness: v.relative_hardness,
                moho_depth_m: profile.moho_depth_m,
                lab_depth_m: profile.lab_depth_m,
                cmb_depth_m: profile.cmb_depth_m,
                icb_depth_m: profile.icb_depth_m,
            })
        };
        Ok(())
    })
}
