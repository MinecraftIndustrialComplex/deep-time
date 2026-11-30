// SPDX-License-Identifier: MPL-2.0
//! Zero-copy `MNC1` tall-world chunk column (`y = -256..1023`, 80 sections) and Distant Horizons
//! LOD generator backed by `deeptime-synth` and `mic-native-bridge`.

use deeptime_core::PlanetWorld;
use deeptime_synth::{HeightMapping, PlanetSynthesizer};
use mic_native_bridge::{
    BridgeError, ChunkColumnWriter, ChunkHeader, DecodedBiomes, RegistryTable, SECTION_BIOMES,
    SECTION_BLOCKS, block_index,
};

/// Dense runtime `u16` Minecraft BlockState and Biome palette mapped from an `MNR1` frame.
#[derive(Clone, Debug)]
pub struct RuntimePalette {
    pub air_id: u16,
    pub water_id: u16,
    pub ice_id: u16,
    pub snow_id: u16,
    pub grass_id: u16,
    pub dirt_id: u16,
    pub sand_id: u16,
    pub gravel_id: u16,
    pub bedrock_id: u16,
    pub fallout_ash_id: u16,
    /// Maps Deep Time `rock_id` (index into `LithologyCatalog`) -> MC BlockState `u16`.
    pub rock_to_block: Vec<u16>,
    /// Maps Deep Time `KoppenClass` (`0..12`) -> MC Biome `u16`.
    pub koppen_to_biome: [u16; 16],
}

impl RuntimePalette {
    /// Builds a default palette (usable in tests/benchmarks before Java sends a real `MNR1` table).
    pub fn default_synthetic(world: &PlanetWorld) -> Self {
        let mut rock_to_block = Vec::with_capacity(world.catalog.rocks.len());
        for i in 0..world.catalog.rocks.len() {
            rock_to_block.push(16 + i as u16);
        }
        let mut koppen_to_biome = [0u16; 16];
        for (i, slot) in koppen_to_biome.iter_mut().enumerate() {
            *slot = i as u16;
        }
        Self {
            air_id: 0,
            water_id: 1,
            ice_id: 2,
            snow_id: 3,
            grass_id: 4,
            dirt_id: 5,
            sand_id: 6,
            gravel_id: 7,
            bedrock_id: 8,
            fallout_ash_id: 9,
            rock_to_block,
            koppen_to_biome,
        }
    }

    /// Resolves block & biome names from `MNR1` `RegistryTable`s sent by Java on world load.
    pub fn from_registry_tables(
        world: &PlanetWorld,
        blocks: &RegistryTable,
        biomes: &RegistryTable,
    ) -> Self {
        let find_block = |candidates: &[&str], fallback: u16| -> u16 {
            for &name in candidates {
                if let Some(id) = blocks.id_of(name) {
                    return id;
                }
            }
            fallback
        };
        let find_biome = |candidates: &[&str], fallback: u16| -> u16 {
            for &name in candidates {
                if let Some(id) = biomes.id_of(name) {
                    return id;
                }
            }
            fallback
        };

        let air_id = find_block(&["minecraft:air"], 0);
        let stone_id = find_block(&["minecraft:stone"], 1);
        let water_id = find_block(&["minecraft:water"], stone_id);
        let ice_id = find_block(&["minecraft:packed_ice", "minecraft:ice"], stone_id);
        let snow_id = find_block(&["minecraft:snow_block", "minecraft:snow"], stone_id);
        let grass_id = find_block(&["minecraft:grass_block"], stone_id);
        let dirt_id = find_block(&["minecraft:dirt"], stone_id);
        let sand_id = find_block(&["minecraft:sand"], stone_id);
        let gravel_id = find_block(&["minecraft:gravel"], stone_id);
        let bedrock_id = find_block(&["minecraft:bedrock"], stone_id);
        let fallout_ash_id = find_block(
            &["minecraft:gray_concrete_powder", "minecraft:coarse_dirt"],
            dirt_id,
        );

        let mut rock_to_block = Vec::with_capacity(world.catalog.rocks.len());
        for rock in &world.catalog.rocks {
            let exact = format!("deeptime:{}", rock.id);
            let mc_vanilla = match rock.id.as_str() {
                "granite" => "minecraft:granite",
                "diorite" => "minecraft:diorite",
                "andesite" => "minecraft:andesite",
                "basalt" => "minecraft:basalt",
                "sandstone" => "minecraft:sandstone",
                "limestone" | "dolostone" | "chalk" => "minecraft:calcite",
                "shale" | "slate" | "mudstone" | "gneiss" | "gabbro" => "minecraft:deepslate",
                "coal" => "minecraft:coal_ore",
                "tuff" => "minecraft:tuff",
                _ => "minecraft:stone",
            };
            rock_to_block.push(find_block(
                &[exact.as_str(), mc_vanilla, "minecraft:stone"],
                stone_id,
            ));
        }

        let mut koppen_to_biome = [0u16; 16];
        let biome_map: [(usize, &[&str]); 12] = [
            (0, &["minecraft:ocean"]),
            (1, &["minecraft:jungle"]),
            (2, &["minecraft:savanna"]),
            (3, &["minecraft:desert"]),
            (4, &["minecraft:badlands", "minecraft:savanna"]),
            (5, &["minecraft:forest", "minecraft:plains"]),
            (6, &["minecraft:meadow", "minecraft:plains"]),
            (7, &["minecraft:taiga", "minecraft:forest"]),
            (8, &["minecraft:snowy_taiga", "minecraft:taiga"]),
            (9, &["minecraft:snowy_plains"]),
            (10, &["minecraft:ice_spikes", "minecraft:frozen_ocean"]),
            (11, &["minecraft:stony_peaks", "minecraft:desert"]),
        ];
        for (idx, names) in biome_map {
            koppen_to_biome[idx] = find_biome(names, 0);
        }

        Self {
            air_id,
            water_id,
            ice_id,
            snow_id,
            grass_id,
            dirt_id,
            sand_id,
            gravel_id,
            bedrock_id,
            fallout_ash_id,
            rock_to_block,
            koppen_to_biome,
        }
    }

    #[inline]
    pub fn block_for_rock(&self, rock_id: u16) -> u16 {
        self.rock_to_block
            .get(rock_id as usize)
            .copied()
            .unwrap_or(self.rock_to_block.first().copied().unwrap_or(1))
    }

    #[inline]
    pub fn biome_for_koppen(&self, koppen: u8) -> u16 {
        self.koppen_to_biome[(koppen as usize).min(15)]
    }
}

/// Fills an entire Minecraft tall chunk column (`y = -256..1023`, 80 sections) into `out_slab`
/// using `mic-native-bridge` `MNC1` zero-copy framing.
///
/// Key fast-flight optimization:
/// - Any section strictly above the chunk's max surface Y writes a 1-byte `EmptyAir` marker!
/// - Any deep bedrock or deep ocean section writes a 3-byte `SingleValue` marker!
/// - Only active terrain/cave/surface sections materialize a 4,096-block array and pack into
///   compact 4-bit or 8-bit local palettes.
pub fn fill_chunk_column_mnc1(
    world: &PlanetWorld,
    palette: &RuntimePalette,
    mapping: HeightMapping,
    circumference_blocks: f64,
    chunk_x: i32,
    chunk_z: i32,
    out_slab: &mut [u8],
) -> Result<usize, BridgeError> {
    let synth = PlanetSynthesizer::new(world, mapping);
    let base_x = chunk_x * 16;
    let base_z = chunk_z * 16;
    let patch = synth.synthesize_patch(base_x, base_z, 16, 16, circumference_blocks);

    let min_section_y = mapping.min_y.div_euclid(16);
    let max_section_y = mapping.max_y.div_euclid(16);
    let section_count = (max_section_y - min_section_y + 1) as u16;
    let sea_y = mapping.sea_level_y;
    let has_water = world.climate.phase.has_liquid_water();

    let mut surface_y = [mapping.min_y as i16; 256];
    let mut ocean_floor_y = [mapping.min_y as i16; 256];
    let mut chunk_max_y = mapping.min_y;
    let mut chunk_min_bed_y = mapping.max_y;

    for dz in 0..16 {
        for dx in 0..16 {
            let col = patch.get(dx, dz);
            let idx = dz * 16 + dx;
            let sy = col.surface_y.clamp(mapping.min_y, mapping.max_y);
            let oy = col.ocean_floor_y.clamp(mapping.min_y, mapping.max_y);
            surface_y[idx] = sy as i16;
            ocean_floor_y[idx] = oy as i16;
            chunk_max_y = chunk_max_y.max(sy + if col.snow_depth_m > 0.1 { 2 } else { 0 });
            chunk_min_bed_y = chunk_min_bed_y.min(oy);
        }
    }

    let header = ChunkHeader {
        chunk_x,
        chunk_z,
        min_section_y: min_section_y as i16,
        section_count,
        planet_tick: world.dynamics.epoch,
        flags: 0,
    };
    let mut cw = ChunkColumnWriter::begin(out_slab, header, &surface_y, &ocean_floor_y)?;

    // Build chunk quart-biome array (4x4 horizontal copied vertically per section)
    let mut chunk_biomes = [0u16; SECTION_BIOMES];
    let mut all_same_biome = true;
    let first_b = palette.biome_for_koppen(patch.get(0, 0).koppen);
    for qz in 0..4 {
        for qx in 0..4 {
            let b = palette.biome_for_koppen(patch.get(qx * 4 + 2, qz * 4 + 2).koppen);
            if b != first_b {
                all_same_biome = false;
            }
            for qy in 0..4 {
                chunk_biomes[(qy * 4 + qz) * 4 + qx] = b;
            }
        }
    }
    let biomes = if all_same_biome {
        DecodedBiomes::Single(first_b)
    } else {
        DecodedBiomes::Dense(chunk_biomes)
    };

    // Dominant deep bedrock block for uniform deep sections
    let deep_rock = palette.block_for_rock(patch.get(8, 8).surface_rock_id);
    let mut section_blocks = [palette.air_id; SECTION_BLOCKS];

    for sec_i in 0..section_count as i32 {
        let sec_y0 = (min_section_y + sec_i) * 16;
        let sec_y1 = sec_y0 + 15;

        // Fast-skip 1: Entire section is open sky above the highest terrain/snow -> 1-byte EmptyAir!
        if sec_y0 > chunk_max_y {
            cw.write_empty_air_section(&biomes)?;
            continue;
        }

        // Fast-skip 2: Deep uniform bedrock below cave floor & above bedrock floor -> 3-byte SingleValue!
        if sec_y0 > mapping.min_y + 16 && sec_y1 < chunk_min_bed_y - 96 {
            cw.write_single_value_section(deep_rock, &biomes)?;
            continue;
        }

        // Fast-skip 3: Pure open ocean water section (below sea ice and above ocean floor)
        if has_water
            && sec_y1 < sea_y - 4
            && sec_y0 > chunk_max_y.min(chunk_min_bed_y)
            && sec_y0 > chunk_min_bed_y + 2
        {
            // Only if every column's ocean floor is strictly below this section
            let mut all_underwater = true;
            for &oy in &ocean_floor_y {
                if (oy as i32) >= sec_y0 {
                    all_underwater = false;
                    break;
                }
            }
            if all_underwater {
                cw.write_single_value_section(palette.water_id, &biomes)?;
                continue;
            }
        }

        // Active surface / shallow-crust / cave section: fill 4,096 blocks!
        section_blocks.fill(palette.air_id);
        for dz in 0..16 {
            for dx in 0..16 {
                let col = patch.get(dx, dz);
                let bed_y = col.ocean_floor_y;
                let rock_blk = palette.block_for_rock(col.surface_rock_id);
                let is_arid = col.koppen == 3 || col.koppen == 4;
                let is_snowy = col.snow_depth_m > 0.15 || col.live_temp_k < 271.0;
                let has_fallout = col.fallout_dep > 1.0e-7;

                for dy in 0..16 {
                    let wy = sec_y0 + dy;
                    let blk = if wy <= mapping.min_y + 1 {
                        palette.bedrock_id
                    } else if wy <= bed_y {
                        if wy == bed_y {
                            if has_water && bed_y < sea_y {
                                if col.river_depth_m > 0.5 {
                                    palette.gravel_id
                                } else {
                                    palette.sand_id
                                }
                            } else if has_fallout {
                                palette.fallout_ash_id
                            } else if is_snowy {
                                palette.snow_id
                            } else if is_arid {
                                palette.sand_id
                            } else if bed_y > sea_y + 260 {
                                rock_blk // exposed alpine peaks!
                            } else {
                                palette.grass_id
                            }
                        } else if wy >= bed_y - 3 && bed_y <= sea_y + 220 {
                            if is_arid {
                                palette.sand_id
                            } else {
                                palette.dirt_id
                            }
                        } else {
                            rock_blk
                        }
                    } else if has_water && wy <= sea_y {
                        if col.sea_ice_m > 0.15 && wy >= sea_y - 1 {
                            palette.ice_id
                        } else {
                            palette.water_id
                        }
                    } else if col.snow_depth_m > 0.6 && wy == bed_y + 1 && bed_y >= sea_y {
                        palette.snow_id
                    } else {
                        palette.air_id
                    };

                    if blk != palette.air_id {
                        section_blocks[block_index(dx, dy as usize, dz)] = blk;
                    }
                }
            }
        }
        cw.write_blocks_auto(&section_blocks, palette.air_id, &biomes)?;
    }

    cw.finish()
}

/// Compact Distant Horizons LOD column point synthesized without generating full chunks.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhLodColumn {
    pub surface_y: i16,
    pub ocean_floor_y: i16,
    pub surface_block_id: u16,
    pub biome_id: u16,
}

/// Synthesizes a `grid_size x grid_size` Distant Horizons LOD region at stride `step_blocks`.
#[allow(clippy::too_many_arguments)]
pub fn fill_dh_lod_grid(
    world: &PlanetWorld,
    palette: &RuntimePalette,
    mapping: HeightMapping,
    circumference_blocks: f64,
    origin_x: i32,
    origin_z: i32,
    step_blocks: i32,
    grid_size: usize,
) -> Vec<DhLodColumn> {
    let synth = PlanetSynthesizer::new(world, mapping);
    let detail_m = (world.spec.radius_m * 2.0 * std::f64::consts::PI)
        / circumference_blocks.max(1024.0)
        * (step_blocks.max(1) as f64)
        * 4.0;
    let mut out = Vec::with_capacity(grid_size * grid_size);
    for gz in 0..grid_size {
        for gx in 0..grid_size {
            let wx = origin_x + (gx as i32) * step_blocks;
            let wz = origin_z + (gz as i32) * step_blocks;
            let dir =
                PlanetSynthesizer::cylindrical_to_dir(wx as f64, wz as f64, circumference_blocks);
            let col = synth.sample_column(dir, detail_m);
            let blk = if col.sea_ice_m > 0.15 && col.ocean_floor_y < mapping.sea_level_y {
                palette.ice_id
            } else if col.ocean_floor_y < mapping.sea_level_y
                && world.climate.phase.has_liquid_water()
            {
                palette.water_id
            } else if col.snow_depth_m > 0.15 {
                palette.snow_id
            } else if col.surface_y > mapping.sea_level_y + 260 {
                palette.block_for_rock(col.surface_rock_id)
            } else {
                palette.grass_id
            };
            out.push(DhLodColumn {
                surface_y: col.surface_y as i16,
                ocean_floor_y: col.ocean_floor_y as i16,
                surface_block_id: blk,
                biome_id: palette.biome_for_koppen(col.koppen),
            });
        }
    }
    out
}
