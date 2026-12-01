// SPDX-License-Identifier: MPL-2.0
use super::registry::LeasedPlanetView;
use deeptime_model::{CatalogDigest, DeepTimeError, DeepTimeResult, ReadModel};
use deeptime_synth::v3::{SectionContent, VoxelKind, VoxelMaterial};
use mic_native_bridge::{
    BridgeError, CHUNK_COLUMNS, ChunkColumnWriter, ChunkHeader, DecodedBiomes, KIND_BIOME,
    KIND_BLOCK_STATE, RegistryTable, SECTION_BLOCKS,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Values are MNR1 registry names. Unaliased catalog keys resolve by their exact name.
/// The biome is required because the v3 section compiler produces no biome-class channel.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteBindings {
    #[serde(default)]
    pub rocks: BTreeMap<String, String>,
    pub default_rock: Option<String>,
    pub air: String,
    pub water: String,
    pub ice: String,
    pub snow: String,
    pub basement: String,
    pub mantle: String,
    pub outer_core_liquid: String,
    pub inner_core_solid: String,
    pub biome: String,
}

#[derive(Debug)]
pub struct PinnedPalette {
    pub palette_generation: u64,
    catalog: CatalogDigest,
    rocks: Vec<u16>,
    air: u16,
    water: u16,
    ice: u16,
    snow: u16,
    basement: u16,
    mantle: u16,
    outer_core: u16,
    inner_core: u16,
    biome: u16,
}

pub(super) fn bridge_error(e: BridgeError) -> DeepTimeError {
    DeepTimeError::invalid_config(format!("mic-native bridge: {e}"))
}

impl PinnedPalette {
    pub fn from_registries(
        model: &ReadModel,
        generation: u64,
        blocks: &RegistryTable,
        biomes: &RegistryTable,
        config: &PaletteBindings,
    ) -> DeepTimeResult<Self> {
        if blocks.kind() != KIND_BLOCK_STATE || biomes.kind() != KIND_BIOME {
            return Err(DeepTimeError::invalid_config("wrong MNR1 registry kind"));
        }
        let block = |name: &str| {
            blocks
                .id_of(name)
                .ok_or_else(|| DeepTimeError::unknown_material(name))
        };
        let default = config.default_rock.as_deref().map(block).transpose()?;
        for key in config.rocks.keys() {
            let id = model.material_catalog.resolve(key)?;
            if model.material_catalog.get(id)?.key != *key {
                return Err(DeepTimeError::invalid_config(
                    "rock bindings must use canonical catalog keys",
                ));
            }
        }
        let rocks = model
            .material_catalog
            .materials
            .iter()
            .map(|m| {
                if let Some(name) = config.rocks.get(&m.key) {
                    return block(name);
                }
                blocks
                    .id_of(&m.key)
                    .or(default)
                    .ok_or_else(|| DeepTimeError::unknown_material(&m.key))
            })
            .collect::<DeepTimeResult<_>>()?;
        Ok(Self {
            palette_generation: generation,
            catalog: model.catalog_digest(),
            rocks,
            air: block(&config.air)?,
            water: block(&config.water)?,
            ice: block(&config.ice)?,
            snow: block(&config.snow)?,
            basement: block(&config.basement)?,
            mantle: block(&config.mantle)?,
            outer_core: block(&config.outer_core_liquid)?,
            inner_core: block(&config.inner_core_solid)?,
            biome: biomes
                .id_of(&config.biome)
                .ok_or_else(|| DeepTimeError::unknown_material(&config.biome))?,
        })
    }

    pub(super) fn validate_catalog(&self, digest: CatalogDigest) -> DeepTimeResult<()> {
        if self.catalog != digest {
            return Err(DeepTimeError::invalid_config(
                "palette catalog does not match view",
            ));
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>() + self.rocks.capacity() * size_of::<u16>()
    }

    fn block(&self, v: &VoxelMaterial) -> DeepTimeResult<u16> {
        if let Some(id) = v.material_id {
            // A geological ice stratum has a catalog key; frozen surface water does not.
            return self
                .rocks
                .get(usize::from(id.0))
                .copied()
                .ok_or_else(|| DeepTimeError::unknown_material(&id.0.to_string()));
        }
        Ok(match v.kind {
            VoxelKind::Air => self.air,
            VoxelKind::Water => self.water,
            VoxelKind::Ice => self.ice,
            VoxelKind::Snow => self.snow,
            VoxelKind::Mantle => self.mantle,
            VoxelKind::OuterCoreLiquid => self.outer_core,
            VoxelKind::InnerCoreSolid => self.inner_core,
            VoxelKind::Bedrock => self.basement,
        })
    }
}

/// MNC1 frame sizes written by `ChunkColumnWriter` (mic-native-bridge `section.rs`).
mod frame_size {
    use super::{CHUNK_COLUMNS, SECTION_BLOCKS};
    /// Magic, version, section count, chunk x and z, min section, padding, flags, tick.
    pub const HEADER: usize = 4 + 2 + 2 + 4 + 4 + 2 + 2 + 4 + 8;
    /// Surface and ocean-floor `i16` heightmaps.
    pub const HEIGHTMAPS: usize = 2 * CHUNK_COLUMNS * size_of::<i16>();
    /// Single-biome payload: mode byte and one `u16` biome ID.
    const BIOME: usize = 1 + 2;
    pub const EMPTY_AIR_SECTION: usize = 1 + BIOME;
    pub const SINGLE_VALUE_SECTION: usize = 1 + 2 + BIOME;
    /// Worst-case paletted section: mode, `u16` palette length, one `u16` palette
    /// entry per block, then 16-bit indices for every block.
    pub const MIXED_SECTION_MAX: usize = 1 + 2 + 2 * SECTION_BLOCKS + 2 * SECTION_BLOCKS + BIOME;
}

/// Converts a coordinate or count to its MNC1 wire integer type, or fails explicitly.
fn wire<T, U: TryFrom<T>>(v: T) -> DeepTimeResult<U> {
    U::try_from(v)
        .map_err(|_| DeepTimeError::invalid_config("coordinate or count outside MNC1 wire range"))
}

/// Encodes one chunk column of the leased generation with a single biome, using the
/// view's pinned overlay epoch as the MNC1 planet tick.
pub fn encode_chunk_mnc1(
    view: &LeasedPlanetView,
    palette: &PinnedPalette,
    cx: i64,
    cz: i64,
) -> DeepTimeResult<Vec<u8>> {
    palette.validate_catalog(view.pin.catalog_digest)?;
    let vb = view.evaluator.projection().vertical();
    if vb.min_y % 16 != 0 {
        return Err(DeepTimeError::invalid_config(
            "MNC1 requires a section-aligned minimum Y",
        ));
    }
    let header = ChunkHeader {
        chunk_x: wire(cx)?,
        chunk_z: wire(cz)?,
        min_section_y: wire(vb.min_y / 16)?,
        section_count: wire(vb.section_count())?,
        planet_tick: view.pin.overlay_epoch,
        flags: 0,
    };
    let chunk = view
        .evaluator
        .compile_chunk_sections(cx, cz, Some(&view.overlay))?;
    let mut surface = [0i16; CHUNK_COLUMNS];
    let mut ocean = [0i16; CHUNK_COLUMNS];
    for i in 0..CHUNK_COLUMNS {
        surface[i] = wire(chunk.surface_y[i])?;
        ocean[i] = wire(chunk.ocean_floor_y[i])?;
    }
    // Reserve the worst-case payload only for genuinely mixed sections.
    let capacity = frame_size::HEADER
        + frame_size::HEIGHTMAPS
        + chunk
            .sections
            .iter()
            .map(|s| match s.content {
                SectionContent::EmptyAir => frame_size::EMPTY_AIR_SECTION,
                SectionContent::SingleValue(_) => frame_size::SINGLE_VALUE_SECTION,
                SectionContent::Mixed(_) => frame_size::MIXED_SECTION_MAX,
            })
            .sum::<usize>();
    let biome = DecodedBiomes::Single(palette.biome);
    let mut frame = vec![0; capacity];
    let mut writer =
        ChunkColumnWriter::begin(&mut frame, header, &surface, &ocean).map_err(bridge_error)?;
    let mut blocks = [0u16; SECTION_BLOCKS];
    for section in chunk.sections {
        match section.content {
            SectionContent::EmptyAir => writer.write_empty_air_section(&biome),
            SectionContent::SingleValue(v) => {
                let id = palette.block(&v)?;
                if id == palette.air {
                    writer.write_empty_air_section(&biome)
                } else {
                    writer.write_single_value_section(id, &biome)
                }
            }
            SectionContent::Mixed(voxels) => {
                for (slot, voxel) in blocks.iter_mut().zip(voxels.iter()) {
                    *slot = palette.block(voxel)?;
                }
                writer.write_blocks_auto(&blocks, palette.air, &biome)
            }
        }
        .map_err(bridge_error)?;
    }
    let len = writer.finish().map_err(bridge_error)?;
    frame.truncate(len);
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Length of a frame holding `sections` sections written by `write`.
    fn frame_len(
        sections: u16,
        write: impl FnOnce(&mut ChunkColumnWriter<'_>) -> Result<(), BridgeError>,
    ) -> usize {
        let mut buf = vec![0; 1 << 16];
        let header = ChunkHeader {
            chunk_x: 0,
            chunk_z: 0,
            min_section_y: 0,
            section_count: sections,
            planet_tick: 0,
            flags: 0,
        };
        let heights = [0; CHUNK_COLUMNS];
        let mut writer = ChunkColumnWriter::begin(&mut buf, header, &heights, &heights).unwrap();
        write(&mut writer).unwrap();
        writer.finish().unwrap()
    }

    /// The capacity bound must match what the bridge writer really emits, or a
    /// mixed chunk could overflow the frame and fail with a bridge error.
    #[test]
    fn frame_size_constants_match_the_bridge_writer() {
        let biome = DecodedBiomes::Single(7);
        let base = frame_size::HEADER + frame_size::HEIGHTMAPS;
        assert_eq!(frame_len(0, |_| Ok(())), base);
        assert_eq!(
            frame_len(1, |w| w.write_empty_air_section(&biome)),
            base + frame_size::EMPTY_AIR_SECTION
        );
        assert_eq!(
            frame_len(1, |w| w.write_single_value_section(3, &biome)),
            base + frame_size::SINGLE_VALUE_SECTION
        );
        // Every block distinct forces the widest (16-bit) paletted encoding.
        let distinct: [u16; SECTION_BLOCKS] = std::array::from_fn(|i| i as u16);
        assert_eq!(
            frame_len(1, |w| w.write_blocks_auto(&distinct, u16::MAX, &biome)),
            base + frame_size::MIXED_SECTION_MAX
        );
    }
}
