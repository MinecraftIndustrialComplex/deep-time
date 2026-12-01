// SPDX-License-Identifier: MPL-2.0
//! DTVA v2 encoding of [`MaterialEvaluator::compile_chunk_sections`] output for the Dual 3D
//! Slicer.
//!
//! A DTVA voxel record carries a `MaterialId`, ore grade, cave flag and formation. Evaluator
//! voxels that have no catalog material (air, ocean water, ocean ice, snow, crystalline basement,
//! mantle and core) are written with reserved codes at the top of the `u16` range. A catalog
//! large enough to reach the reserved range is rejected explicitly, so a reserved code can never
//! alias a real material. Temperature and fallout are not part of DTVA v2 and are not written.
//!
//! Section coordinates are `[cx, y_base / 16, cz]` (`y_base` is always a multiple of 16).
//! `EmptyAir` sections become DTVA `Empty` frames; `SingleValue` sections become `Uniform`
//! frames; `Mixed` sections are written voxel-for-voxel in the shared `x + 16 * (z + 16 * y)`
//! order.

use deeptime_format::v3::dtva::{DtvaWriter, SECTION_VOLUME, SectionBlocks, Voxel};
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialCatalog, MaterialId};
use deeptime_synth::v3::{CompiledChunk, SectionContent, VoxelKind, VoxelMaterial};

/// Open air (also cave voxels, which keep `is_cave = true` and their host formation).
pub const WIRE_AIR: u16 = 0xFFFF;
/// Liquid ocean fill.
pub const WIRE_WATER: u16 = 0xFFFE;
/// Ice with no catalog material (frozen ocean fill or live sea ice).
pub const WIRE_FLUID_ICE: u16 = 0xFFFD;
/// Live overlay snow.
pub const WIRE_SNOW: u16 = 0xFFFC;
/// Crystalline basement below the described strata stack.
pub const WIRE_BASEMENT: u16 = 0xFFFB;
/// Lithospheric or asthenospheric mantle.
pub const WIRE_MANTLE: u16 = 0xFFFA;
pub const WIRE_OUTER_CORE: u16 = 0xFFF9;
pub const WIRE_INNER_CORE: u16 = 0xFFF8;
/// Lowest reserved code; catalog material IDs must lie strictly below it.
pub const FIRST_RESERVED_CODE: u16 = WIRE_INNER_CORE;

/// `(code, name, meaning)` of every reserved code, published in the API schema.
pub const RESERVED_CODES: &[(u16, &str, &str)] = &[
    (
        WIRE_AIR,
        "air",
        "open air; cave voxels keep is_cave=true and their formation",
    ),
    (WIRE_WATER, "water", "liquid ocean fill"),
    (
        WIRE_FLUID_ICE,
        "fluid_ice",
        "ice with no catalog material (frozen ocean or sea ice)",
    ),
    (WIRE_SNOW, "snow", "live overlay snow"),
    (
        WIRE_BASEMENT,
        "basement",
        "crystalline basement below the described strata",
    ),
    (
        WIRE_MANTLE,
        "mantle",
        "lithospheric or asthenospheric mantle",
    ),
    (WIRE_OUTER_CORE, "outer_core", "liquid outer core"),
    (WIRE_INNER_CORE, "inner_core", "solid inner core"),
];

/// Rejects a catalog whose material IDs would reach the reserved code range.
pub fn check_catalog(catalog: &MaterialCatalog) -> DeepTimeResult<()> {
    if catalog.materials.len() > FIRST_RESERVED_CODE as usize {
        return Err(DeepTimeError::catalog_validation(format!(
            "material catalog has {} entries; DTVA slicing needs every material id below the \
             reserved code 0x{FIRST_RESERVED_CODE:04x}",
            catalog.materials.len()
        )));
    }
    Ok(())
}

/// Maps one evaluator voxel to its DTVA record.
pub fn wire_voxel(v: &VoxelMaterial) -> DeepTimeResult<Voxel> {
    let code = match (v.kind, v.material_id) {
        (VoxelKind::Bedrock | VoxelKind::Ice, Some(m)) => {
            if m.0 >= FIRST_RESERVED_CODE {
                return Err(DeepTimeError::catalog_validation(format!(
                    "material id {} collides with the reserved DTVA code range",
                    m.0
                )));
            }
            m.0
        }
        (VoxelKind::Air, None) => WIRE_AIR,
        (VoxelKind::Water, None) => WIRE_WATER,
        (VoxelKind::Ice, None) => WIRE_FLUID_ICE,
        (VoxelKind::Snow, None) => WIRE_SNOW,
        (VoxelKind::Bedrock, None) => WIRE_BASEMENT,
        (VoxelKind::Mantle, None) => WIRE_MANTLE,
        (VoxelKind::OuterCoreLiquid, None) => WIRE_OUTER_CORE,
        (VoxelKind::InnerCoreSolid, None) => WIRE_INNER_CORE,
        (kind, Some(m)) => {
            return Err(DeepTimeError::invalid_config(format!(
                "voxel kind {kind:?} unexpectedly carries catalog material {}",
                m.0
            )));
        }
    };
    Ok(Voxel {
        material_id: MaterialId(code),
        ore_grade: v.ore_grade,
        is_cave: v.is_cave,
        formation_id: v.formation_id,
    })
}

/// DTVA section coordinate of a compiled section.
pub fn section_coords(chunk: &CompiledChunk, y_base: i32) -> [i64; 3] {
    [chunk.cx, i64::from(y_base.div_euclid(16)), chunk.cz]
}

/// Encodes every section of `chunk` as one standalone DTVA v2 stream pinned to `chunk.view`.
pub fn encode_chunk(chunk: &CompiledChunk) -> DeepTimeResult<Vec<u8>> {
    let mut writer = DtvaWriter::new(Vec::new(), chunk.view, chunk.sections.len() as u64)?;
    let mut dense = Box::new(
        [Voxel {
            material_id: MaterialId(WIRE_AIR),
            ore_grade: 0.0,
            is_cave: false,
            formation_id: Default::default(),
        }; SECTION_VOLUME],
    );
    for section in &chunk.sections {
        if section.y_base.rem_euclid(16) != 0 {
            return Err(DeepTimeError::invalid_config(format!(
                "section y_base {} is not a multiple of 16",
                section.y_base
            )));
        }
        let coords = section_coords(chunk, section.y_base);
        match &section.content {
            SectionContent::EmptyAir => writer.write_section(coords, SectionBlocks::Empty)?,
            SectionContent::SingleValue(v) => {
                writer.write_section(coords, SectionBlocks::Uniform(wire_voxel(v)?))?
            }
            SectionContent::Mixed(voxels) => {
                if voxels.len() != SECTION_VOLUME {
                    return Err(DeepTimeError::invalid_config(format!(
                        "mixed section holds {} voxels, expected {SECTION_VOLUME}",
                        voxels.len()
                    )));
                }
                for (slot, v) in dense.iter_mut().zip(voxels.iter()) {
                    *slot = wire_voxel(v)?;
                }
                writer.write_section(coords, SectionBlocks::Voxels(&dense))?;
            }
        }
    }
    writer.finish()
}
