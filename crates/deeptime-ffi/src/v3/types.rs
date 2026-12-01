// SPDX-License-Identifier: MPL-2.0
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DtRealizationV3 {
    pub struct_size: u32,
    pub projection: u32,
    pub circumference_units: i64,
    pub min_y: i32,
    pub max_y: i32,
    pub sea_level_y: i32,
    pub depth_mode: u32,
    pub land_m_per_unit: f64,
    pub ocean_m_per_unit: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DtProjectedPointV3 {
    pub struct_size: u32,
    pub face: u8,
    pub dir_unit: [f64; 3],
    pub u_face: f64,
    pub v_face: f64,
    pub jacobian_m_per_unit: [[f64; 2]; 2],
    pub canonical_bx: i64,
    pub canonical_bz: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DtColumnSampleV3 {
    pub struct_size: u32,
    pub cell: u32,
    pub elevation_m: f64,
    pub surface_y: i32,
    pub ocean_floor_y: i32,
    pub moho_y: i32,
    pub cmb_y: i32,
    pub icb_y: i32,
    pub surface_material: u16,
    pub has_overlay: u8,
    pub overlay_epoch: u64,
    pub snow_voxels: i32,
    pub sea_ice_voxels: i32,
    pub temperature_k: f32,
    pub snow_depth_m: f32,
    pub sea_ice_m: f32,
    pub fallout_kg_m2: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DtVoxelSampleV3 {
    pub struct_size: u32,
    pub kind: u32,
    pub material_id: u32,
    pub is_cave: u8,
    pub formation_id: u64,
    pub ore_grade: f32,
    pub temperature_k: f32,
    pub fallout_kg_m2: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DtInteriorSampleV3 {
    pub struct_size: u32,
    pub layer: u32,
    pub temperature_k: f32,
    pub pressure_pa: f32,
    pub gravity_m_s2: f32,
    pub melt_fraction: f32,
    pub relative_hardness: f32,
    pub moho_depth_m: f32,
    pub lab_depth_m: f32,
    pub cmb_depth_m: f32,
    pub icb_depth_m: f32,
}
