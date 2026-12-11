// SPDX-License-Identifier: MPL-2.0
use super::biomes::{BiomeColumn, BiomeKey};
use super::registry::LeasedPlanetView;
use deeptime_model::{CatalogDigest, DeepTimeError, DeepTimeResult, ReadModel};
use deeptime_synth::v3::{
    BaseColumnSample, CompiledChunk, OreCommodity, SectionContent, VoxelKind, VoxelMaterial,
};
use mic_native_bridge::{
    BridgeError, CHUNK_COLUMNS, ChunkColumnWriter, ChunkHeader, DecodedBiomes, KIND_BIOME,
    KIND_BLOCK_STATE, RegistryTable, SECTION_BIOMES, SECTION_BLOCKS, biome_index,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Values are MNR1 registry names. Unaliased catalog keys resolve by their exact name.
/// `biome` is the single biome of every section, unless `biomes` maps canonical biome keys
/// (see [`BiomeKey`]); then every section carries 4x4x4 dense biomes and `biome` closes the
/// fallback chain of unmapped keys.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteBindings {
    #[serde(default)]
    pub rocks: BTreeMap<String, String>,
    /// Optional rock bindings keyed by canonical catalog key. Unlike `rocks`, keys absent
    /// from the loaded planet's catalog are ignored (so one mapping covers Earth, Mars,
    /// Venus, Europa and Aether), while every referenced MNR1 block name is still validated.
    #[serde(default)]
    pub optional_rocks: BTreeMap<String, String>,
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
    /// Optional block used for crustal voxels with positive anchored `ore_grade`.
    #[serde(default)]
    pub ore_block: Option<String>,
    /// Optional ore blocks keyed by commodity name (`"iron"`, `"copper"`, `"gold"`, `"coal"`,
    /// `"zinc"`, ...; see `OreCommodity::name`). Solid ores without a binding use `ore_block`;
    /// oil and travertine without a binding render as their host rock.
    #[serde(default)]
    pub ore_blocks: BTreeMap<String, String>,
    /// Optional MNR1 biome names keyed by canonical biome key. Empty keeps one biome per frame.
    #[serde(default)]
    pub biomes: BTreeMap<String, String>,
    /// Optional climate-driven top surface block (warm non-arid non-snow dry land).
    #[serde(default)]
    pub surface_grass: Option<String>,
    /// Optional 2-block subsoil directly under `surface_grass`.
    #[serde(default)]
    pub surface_dirt: Option<String>,
    /// Optional surface block for arid deserts (`BWh`/`BWk`) and low coastal beaches.
    #[serde(default)]
    pub surface_sand: Option<String>,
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
    ore_block: Option<u16>,
    /// Block of each commodity code (index 0 unused).
    ore_blocks: [Option<u16>; 17],
    /// Resolved biome ID of every canonical key, when dense biomes are bound.
    biome_ids: Option<Vec<u16>>,
    surface_grass: Option<u16>,
    surface_dirt: Option<u16>,
    surface_sand: Option<u16>,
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
        let mut optional_by_id: BTreeMap<u16, u16> = BTreeMap::new();
        for (key, name) in &config.optional_rocks {
            let block_id = block(name)?;
            if let Ok(id) = model.material_catalog.resolve(key) {
                optional_by_id.insert(id.0, block_id);
            }
        }
        let rocks = model
            .material_catalog
            .materials
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                if let Some(name) = config.rocks.get(&m.key) {
                    return block(name);
                }
                if let Some(id) = blocks.id_of(&m.key) {
                    return Ok(id);
                }
                if let Some(&id) = optional_by_id.get(&(idx as u16)) {
                    return Ok(id);
                }
                default.ok_or_else(|| DeepTimeError::unknown_material(&m.key))
            })
            .collect::<DeepTimeResult<_>>()?;
        let mut ore_blocks = [None; 17];
        for (name, block_name) in &config.ore_blocks {
            let commodity = OreCommodity::from_name(name).ok_or_else(|| {
                DeepTimeError::invalid_config(format!("unknown ore commodity '{name}'"))
            })?;
            ore_blocks[usize::from(commodity.code())] = Some(block(block_name)?);
        }
        let default_biome = biomes
            .id_of(&config.biome)
            .ok_or_else(|| DeepTimeError::unknown_material(&config.biome))?;
        let biome_ids = if config.biomes.is_empty() {
            None
        } else {
            let mut bound = vec![None; BiomeKey::ALL.len()];
            for (key, name) in &config.biomes {
                let k = BiomeKey::from_name(key).ok_or_else(|| {
                    DeepTimeError::invalid_config(format!("unknown canonical biome key '{key}'"))
                })?;
                bound[k as usize] = Some(
                    biomes
                        .id_of(name)
                        .ok_or_else(|| DeepTimeError::unknown_material(name))?,
                );
            }
            Some(
                BiomeKey::ALL
                    .iter()
                    .map(|&k| {
                        std::iter::once(k)
                            .chain(k.fallbacks().iter().copied())
                            .find_map(|c| bound[c as usize])
                            .unwrap_or(default_biome)
                    })
                    .collect(),
            )
        };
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
            biome: default_biome,
            ore_block: config.ore_block.as_deref().map(block).transpose()?,
            ore_blocks,
            biome_ids,
            surface_grass: config.surface_grass.as_deref().map(block).transpose()?,
            surface_dirt: config.surface_dirt.as_deref().map(block).transpose()?,
            surface_sand: config.surface_sand.as_deref().map(block).transpose()?,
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
        size_of::<Self>()
            + self.rocks.capacity() * size_of::<u16>()
            + self
                .biome_ids
                .as_ref()
                .map_or(0, |v| v.capacity() * size_of::<u16>())
    }

    /// Biome ID of a canonical key (the single biome when dense biomes are not bound).
    pub fn biome_id(&self, key: BiomeKey) -> u16 {
        self.biome_ids
            .as_ref()
            .map_or(self.biome, |ids| ids[key as usize])
    }

    /// `true` when frames carry 4x4x4 dense biomes.
    pub fn dense_biomes(&self) -> bool {
        self.biome_ids.is_some()
    }

    fn has_surface_cover(&self) -> bool {
        self.surface_grass.is_some() || self.surface_dirt.is_some() || self.surface_sand.is_some()
    }

    fn block(&self, v: &VoxelMaterial) -> DeepTimeResult<u16> {
        if let Some(id) = v.material_id {
            if v.ore_grade > 0.0 {
                let bound = v
                    .ore_commodity
                    .and_then(|c| self.ore_blocks[usize::from(c.code())]);
                if let Some(ore) = bound {
                    return Ok(ore);
                }
                if v.ore_commodity.is_none_or(OreCommodity::is_solid_ore)
                    && let Some(ore) = self.ore_block
                {
                    return Ok(ore);
                }
            }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceCover {
    None,
    Grass,
    Sand,
    Snow,
}

/// Climate surface cover of every column. `columns` are the chunk's compiled base columns
/// (`x + 16 * z`); each carries its categorical climate cell, the same one the biome classifier
/// reads, so cover and biome borders coincide.
///
/// Gentle and moderate slopes (`max_drop <= 3`) keep coherent grass/dirt, desert/coastal sand,
/// or alpine/polar snow cover so rolling terrain never strips to blotchy raw rock; sheer cliffs
/// (`max_drop >= 4`, or `>= 3` above alpine treeline) expose authentic geological strata.
fn column_surface_covers(
    view: &LeasedPlanetView,
    columns: &[BaseColumnSample],
    surface_y: &[i32; CHUNK_COLUMNS],
    ocean_floor_y: &[i32; CHUNK_COLUMNS],
) -> [SurfaceCover; CHUNK_COLUMNS] {
    let mut out = [SurfaceCover::None; CHUNK_COLUMNS];
    let vb = view.evaluator.projection().vertical();
    let sea_y = vb.sea_level_y;

    for lz in 0..16usize {
        for lx in 0..16usize {
            let idx = lx + 16 * lz;
            let top = surface_y[idx];
            if top != ocean_floor_y[idx] || top < sea_y {
                continue;
            }
            let mut max_drop = 0i32;
            let mut near_sea = false;
            for (dx, dz) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let nx = lx as isize + dx;
                let nz = lz as isize + dz;
                if (0..16).contains(&nx) && (0..16).contains(&nz) {
                    let nidx = nx as usize + 16 * nz as usize;
                    max_drop = max_drop.max((top - surface_y[nidx]).abs());
                    if ocean_floor_y[nidx] < sea_y {
                        near_sea = true;
                    }
                }
            }
            let col = &columns[idx];
            let elev_m = col.elevation_m;
            let temp_k = f64::from(col.surface_temp_k);
            // Expose raw rock on sheer cliff walls; slightly lower threshold on high alpine crags.
            let cliff_drop = if elev_m >= 2_400.0 { 3 } else { 4 };
            if max_drop >= cliff_drop {
                continue;
            }
            out[idx] = match view.evaluator.koppen_at(col) {
                // BWh (3), BWk (4): arid desert
                Some(3 | 4) => SurfaceCover::Sand,
                // ET (28), EF (29): polar / alpine tundra & ice cap -> snow on gentle slopes
                Some(28 | 29) => {
                    if temp_k < 273.15 && max_drop <= 2 {
                        SurfaceCover::Snow
                    } else {
                        SurfaceCover::None
                    }
                }
                // Ocean (30) fallback on dry land edge
                Some(30) => {
                    if top <= sea_y + 2 && max_drop <= 1 && temp_k >= 274.15 {
                        SurfaceCover::Sand
                    } else if temp_k >= 271.15 && elev_m < 2_400.0 {
                        SurfaceCover::Grass
                    } else if temp_k < 272.15 && max_drop <= 2 {
                        SurfaceCover::Snow
                    } else {
                        SurfaceCover::None
                    }
                }
                // Warm/temperate/boreal/steppe land (or models without Koppen plane)
                _ => {
                    if (top <= sea_y + 2 && (near_sea || elev_m <= 2.2 * vb.land_m_per_unit))
                        && max_drop <= 1
                        && temp_k >= 274.15
                    {
                        SurfaceCover::Sand
                    } else if temp_k < 270.15 || elev_m >= 2_800.0 {
                        if temp_k < 273.15 && max_drop <= 2 {
                            SurfaceCover::Snow
                        } else {
                            SurfaceCover::None
                        }
                    } else if elev_m < 2_400.0 {
                        SurfaceCover::Grass
                    } else if temp_k < 273.15 && max_drop <= 2 {
                        SurfaceCover::Snow
                    } else {
                        SurfaceCover::None
                    }
                }
            };
        }
    }
    out
}

fn apply_surface_cover_voxel(
    palette: &PinnedPalette,
    cover: SurfaceCover,
    depth: i32,
    voxel: &VoxelMaterial,
    base_id: u16,
) -> u16 {
    if voxel.kind != VoxelKind::Bedrock || voxel.is_cave || voxel.ore_grade > 0.0 {
        return base_id;
    }
    match cover {
        SurfaceCover::Grass => {
            if !(269.15..=328.0).contains(&voxel.temperature_k) {
                return base_id;
            }
            if depth == 0 {
                palette.surface_grass.unwrap_or(base_id)
            } else if depth <= 3 {
                palette.surface_dirt.unwrap_or(base_id)
            } else {
                base_id
            }
        }
        SurfaceCover::Sand => {
            if !(268.15..=340.0).contains(&voxel.temperature_k) {
                return base_id;
            }
            if depth <= 2 {
                palette.surface_sand.unwrap_or(base_id)
            } else {
                base_id
            }
        }
        SurfaceCover::Snow => {
            if depth == 0 && voxel.temperature_k < 274.15 {
                palette.snow
            } else {
                base_id
            }
        }
        SurfaceCover::None => base_id,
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
    /// Extra bytes of a dense biome payload over a single one (mode byte and 64 IDs).
    pub const DENSE_BIOME_EXTRA: usize = 1 + 2 * super::SECTION_BIOMES - BIOME;
}

/// Per-column inputs of the dense biome classifier for one chunk: one column per 4x4 cell,
/// read from the chunk's compiled base columns (`x + 16 * z`) at each cell's `(2, 2)` block.
fn chunk_biome_columns(
    view: &LeasedPlanetView,
    columns: &[BaseColumnSample],
    chunk: &CompiledChunk,
) -> [(BiomeColumn, BiomeKey); 16] {
    let eval = &view.evaluator;
    let vb = eval.projection().vertical();
    let catalog = &view.model.material_catalog;
    let mut out = Vec::with_capacity(16);
    for qz in 0..4 {
        for qx in 0..4 {
            let base = columns[(4 * qx + 2) + 16 * (4 * qz + 2)];
            let climate = eval.column_climate(&base, base.surface_y);
            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
            for z in 4 * qz..4 * qz + 4 {
                for x in 4 * qx..4 * qx + 4 {
                    let y = chunk.ocean_floor_y[x + 16 * z];
                    lo = lo.min(y);
                    hi = hi.max(y);
                }
            }
            let column = BiomeColumn::new(
                &base,
                &climate,
                catalog,
                vb.sea_level_y,
                vb.ocean_m_per_unit,
                hi - lo,
            );
            out.push((column, column.surface_key()));
        }
    }
    out.try_into().expect("sixteen biome cells")
}

/// Dense 4x4x4 biome IDs of the section at `y_base`, collapsing uniform sections (such as high
/// sky or deep mantle on 64-section tall overworlds) to `DecodedBiomes::Single` for speed and
/// smaller wire frames.
fn section_biomes(
    palette: &PinnedPalette,
    columns: &[(BiomeColumn, BiomeKey); 16],
    y_base: i32,
) -> DecodedBiomes {
    let mut ids = [0u16; SECTION_BIOMES];
    let mut first = 0u16;
    let mut uniform = true;
    for qy in 0..4 {
        let y = y_base + 4 * qy as i32 + 2;
        for qz in 0..4 {
            for qx in 0..4 {
                let (column, surface) = &columns[qx + 4 * qz];
                let id = palette.biome_id(column.key_at(y, *surface));
                let idx = biome_index(qx, qy, qz);
                if idx == 0 {
                    first = id;
                } else if id != first {
                    uniform = false;
                }
                ids[idx] = id;
            }
        }
    }
    if uniform {
        DecodedBiomes::Single(first)
    } else {
        DecodedBiomes::Dense(ids)
    }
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
    let (chunk, columns) =
        view.evaluator
            .compile_chunk_with_columns(cx, cz, Some(&view.overlay))?;
    let mut surface = [0i16; CHUNK_COLUMNS];
    let mut ocean = [0i16; CHUNK_COLUMNS];
    for i in 0..CHUNK_COLUMNS {
        surface[i] = wire(chunk.surface_y[i])?;
        ocean[i] = wire(chunk.ocean_floor_y[i])?;
    }
    let covers = palette
        .has_surface_cover()
        .then(|| column_surface_covers(view, &columns, &chunk.surface_y, &chunk.ocean_floor_y));
    // Precompute which sections are touched by surface cover in one O(256) pass instead of
    // rescanning all 256 columns per section (important for 64-section / 1024-tall worlds).
    let section_count = chunk.sections.len();
    let min_section_y = vb.min_y / 16;
    let mut section_touched = vec![false; section_count];
    if let Some(ref covers) = covers {
        for (idx, &c) in covers.iter().enumerate() {
            if c == SurfaceCover::None {
                continue;
            }
            let top = chunk.surface_y[idx];
            let s_lo = ((top - 3).div_euclid(16) - min_section_y).max(0) as usize;
            let s_hi = (top.div_euclid(16) - min_section_y)
                .min(section_count as i32 - 1);
            if s_hi >= 0 {
                for slot in section_touched
                    .iter_mut()
                    .take(s_hi as usize + 1)
                    .skip(s_lo)
                {
                    *slot = true;
                }
            }
        }
    }
    let biome_columns = palette
        .dense_biomes()
        .then(|| chunk_biome_columns(view, &columns, &chunk));
    let dense_extra = if biome_columns.is_some() {
        frame_size::DENSE_BIOME_EXTRA * section_count
    } else {
        0
    };
    // Reserve the worst-case payload only for genuinely mixed sections (or sections touched by cover).
    let capacity = dense_extra
        + frame_size::HEADER
        + frame_size::HEIGHTMAPS
        + chunk
            .sections
            .iter()
            .enumerate()
            .map(|(si, s)| match s.content {
                SectionContent::EmptyAir => frame_size::EMPTY_AIR_SECTION,
                SectionContent::SingleValue(_) if !section_touched[si] => {
                    frame_size::SINGLE_VALUE_SECTION
                }
                SectionContent::SingleValue(_) | SectionContent::Mixed(_) => {
                    frame_size::MIXED_SECTION_MAX
                }
            })
            .sum::<usize>();
    let single = DecodedBiomes::Single(palette.biome);
    let mut frame = vec![0; capacity];
    let mut writer =
        ChunkColumnWriter::begin(&mut frame, header, &surface, &ocean).map_err(bridge_error)?;
    let mut blocks = [0u16; SECTION_BLOCKS];
    for (si, section) in chunk.sections.into_iter().enumerate() {
        let y_base = section.y_base;
        let touched = section_touched[si];
        let dense = biome_columns
            .as_ref()
            .map(|columns| section_biomes(palette, columns, y_base));
        let biome = dense.as_ref().unwrap_or(&single);
        match section.content {
            SectionContent::EmptyAir => writer.write_empty_air_section(biome),
            SectionContent::SingleValue(v) if !touched => {
                let id = palette.block(&v)?;
                if id == palette.air {
                    writer.write_empty_air_section(biome)
                } else {
                    writer.write_single_value_section(id, biome)
                }
            }
            SectionContent::SingleValue(v) => {
                let base_id = palette.block(&v)?;
                let covers = covers.as_ref().expect("touched implies covers");
                for ly in 0..16usize {
                    let y = y_base + ly as i32;
                    let row = ly * 256;
                    for (col, &c) in covers.iter().enumerate() {
                        let depth = chunk.surface_y[col] - y;
                        blocks[row + col] = if (0..=3).contains(&depth) {
                            apply_surface_cover_voxel(palette, c, depth, &v, base_id)
                        } else {
                            base_id
                        };
                    }
                }
                writer.write_blocks_auto(&blocks, palette.air, biome)
            }
            SectionContent::Mixed(voxels) => {
                for (slot, voxel) in blocks.iter_mut().zip(voxels.iter()) {
                    *slot = palette.block(voxel)?;
                }
                if touched {
                    let covers = covers.as_ref().expect("touched implies covers");
                    for ly in 0..16usize {
                        let y = y_base + ly as i32;
                        let row = ly * 256;
                        for (col, &c) in covers.iter().enumerate() {
                            if c == SurfaceCover::None {
                                continue;
                            }
                            let depth = chunk.surface_y[col] - y;
                            if (0..=3).contains(&depth) {
                                let i = row + col;
                                blocks[i] = apply_surface_cover_voxel(
                                    palette, c, depth, &voxels[i], blocks[i],
                                );
                            }
                        }
                    }
                }
                writer.write_blocks_auto(&blocks, palette.air, biome)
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

    #[test]
    fn optional_rocks_and_ore_and_surface_cover_validate_and_resolve() {
        let model = deeptime_synth::v3::two_age_specimen(1).unwrap();
        let mut blocks = RegistryTable::new(KIND_BLOCK_STATE);
        for name in [
            "air",
            "water",
            "ice",
            "snow",
            "basement",
            "mantle",
            "outer_core",
            "inner_core",
            "mc:granite",
            "mc:grass",
            "mc:dirt",
            "mc:sand",
            "mc:iron_ore",
            "mc:copper_ore",
        ] {
            blocks.intern(name).unwrap();
        }
        let mut biomes = RegistryTable::new(KIND_BIOME);
        biomes.insert(0, "mc:plains").unwrap();
        biomes.insert(1, "mc:river").unwrap();
        biomes.insert(2, "mc:desert").unwrap();
        let mut optional = BTreeMap::new();
        optional.insert("granite".into(), "mc:granite".into());
        optional.insert("nonexistent_alien_rock".into(), "mc:granite".into());
        let mut cfg = PaletteBindings {
            rocks: BTreeMap::new(),
            optional_rocks: optional,
            default_rock: Some("basement".into()),
            air: "air".into(),
            water: "water".into(),
            ice: "ice".into(),
            snow: "snow".into(),
            basement: "basement".into(),
            mantle: "mantle".into(),
            outer_core_liquid: "outer_core".into(),
            inner_core_solid: "inner_core".into(),
            biome: "mc:plains".into(),
            ore_block: Some("mc:iron_ore".into()),
            ore_blocks: BTreeMap::new(),
            biomes: BTreeMap::new(),
            surface_grass: Some("mc:grass".into()),
            surface_dirt: Some("mc:dirt".into()),
            surface_sand: Some("mc:sand".into()),
        };
        let pal = PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &cfg).unwrap();
        let granite_id = model.material_catalog.resolve("granite").unwrap();
        let rock_voxel = VoxelMaterial {
            kind: VoxelKind::Bedrock,
            material_id: Some(granite_id),
            formation_id: deeptime_model::StableId(1),
            ore_grade: 0.0,
            ore_commodity: None,
            is_cave: false,
            temperature_k: 290.0,
            fallout_kg_m2: 0.0,
        };
        assert_eq!(
            pal.block(&rock_voxel).unwrap(),
            blocks.id_of("mc:granite").unwrap()
        );
        let mut ore_voxel = rock_voxel;
        ore_voxel.ore_grade = 0.5;
        assert_eq!(
            pal.block(&ore_voxel).unwrap(),
            blocks.id_of("mc:iron_ore").unwrap()
        );
        assert!(!pal.dense_biomes());
        assert_eq!(pal.biome_id(BiomeKey::Savanna), 0);
        // Commodity bindings, the solid-ore fallback, and fluids without a binding.
        cfg.ore_blocks
            .insert("copper".into(), "mc:copper_ore".into());
        cfg.biomes.insert("river".into(), "mc:river".into());
        cfg.biomes.insert("hot_desert".into(), "mc:desert".into());
        let pal = PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &cfg).unwrap();
        ore_voxel.ore_commodity = Some(OreCommodity::Copper);
        assert_eq!(
            pal.block(&ore_voxel).unwrap(),
            blocks.id_of("mc:copper_ore").unwrap()
        );
        ore_voxel.ore_commodity = Some(OreCommodity::Gold);
        assert_eq!(
            pal.block(&ore_voxel).unwrap(),
            blocks.id_of("mc:iron_ore").unwrap()
        );
        ore_voxel.ore_commodity = Some(OreCommodity::Oil);
        assert_eq!(
            pal.block(&ore_voxel).unwrap(),
            blocks.id_of("mc:granite").unwrap()
        );
        assert!(pal.dense_biomes());
        assert_eq!(pal.biome_id(BiomeKey::River), 1);
        assert_eq!(pal.biome_id(BiomeKey::FrozenRiver), 1);
        assert_eq!(pal.biome_id(BiomeKey::Badlands), 2);
        assert_eq!(pal.biome_id(BiomeKey::Taiga), 0);
        let mut bad: PaletteBindings =
            serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        bad.biomes.insert("not_a_biome".into(), "mc:river".into());
        assert!(PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &bad).is_err());
        let mut bad: PaletteBindings =
            serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        bad.ore_blocks
            .insert("unobtainium".into(), "mc:iron_ore".into());
        assert!(PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &bad).is_err());
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Grass, 0, &rock_voxel, 99),
            blocks.id_of("mc:grass").unwrap()
        );
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Grass, 1, &rock_voxel, 99),
            blocks.id_of("mc:dirt").unwrap()
        );
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Sand, 0, &rock_voxel, 99),
            blocks.id_of("mc:sand").unwrap()
        );
        // Invalid target block name in optional_rocks must still fail strictly (D-04).
        cfg.optional_rocks
            .insert("basalt".into(), "mc:does_not_exist".into());
        assert!(PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &cfg).is_err());
    }

    #[test]
    fn surface_cover_handles_grass_sand_and_cold_snow_cleanly() {
        let model = deeptime_synth::v3::two_age_specimen(1).unwrap();
        let mut blocks = RegistryTable::new(KIND_BLOCK_STATE);
        for name in [
            "air",
            "water",
            "ice",
            "snow",
            "basement",
            "mantle",
            "outer_core",
            "inner_core",
            "mc:grass",
            "mc:dirt",
            "mc:sand",
        ] {
            blocks.intern(name).unwrap();
        }
        let mut biomes = RegistryTable::new(KIND_BIOME);
        biomes.insert(0, "mc:plains").unwrap();
        let cfg = PaletteBindings {
            rocks: BTreeMap::new(),
            optional_rocks: BTreeMap::new(),
            default_rock: Some("basement".into()),
            air: "air".into(),
            water: "water".into(),
            ice: "ice".into(),
            snow: "snow".into(),
            basement: "basement".into(),
            mantle: "mantle".into(),
            outer_core_liquid: "outer_core".into(),
            inner_core_solid: "inner_core".into(),
            biome: "mc:plains".into(),
            ore_block: None,
            ore_blocks: BTreeMap::new(),
            biomes: BTreeMap::new(),
            surface_grass: Some("mc:grass".into()),
            surface_dirt: Some("mc:dirt".into()),
            surface_sand: Some("mc:sand".into()),
        };
        let pal = PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &cfg).unwrap();
        let granite_id = model.material_catalog.resolve("granite").unwrap();
        let mut cool_rock = VoxelMaterial {
            kind: VoxelKind::Bedrock,
            material_id: Some(granite_id),
            formation_id: deeptime_model::StableId(1),
            ore_grade: 0.0,
            ore_commodity: None,
            is_cave: false,
            temperature_k: 272.0,
            fallout_kg_m2: 0.0,
        };
        // Cool boreal hill keeps grass/dirt instead of stripping to blotchy rock.
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Grass, 0, &cool_rock, 99),
            blocks.id_of("mc:grass").unwrap()
        );
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Grass, 3, &cool_rock, 99),
            blocks.id_of("mc:dirt").unwrap()
        );
        // Freezing alpine/polar surface receives snow cover at depth 0.
        cool_rock.temperature_k = 266.0;
        assert_eq!(
            apply_surface_cover_voxel(&pal, SurfaceCover::Snow, 0, &cool_rock, 99),
            blocks.id_of("snow").unwrap()
        );
    }
}
