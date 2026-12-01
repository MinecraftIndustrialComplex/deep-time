// SPDX-License-Identifier: MPL-2.0
//! Wall time of `encode_chunk_mnc1` on a real coupled-engine archive (`earth-n32`) under the
//! realization and palette a 512-block-face Minecraft planet uses: dense 4x4x4 biomes, climate
//! surface cover, and either one band of 24 sections or two bands of 48.
//!
//! Ignored by default because it needs the archive. Run it with
//! `DEEPTIME_EARTH_N32_ARCHIVE=<store dir> cargo test --release -p deeptime-mc-plugin \
//!  --test earth_n32_encode_bench -- --ignored --nocapture`.
//! `DEEPTIME_BENCH_STRIDE` (default 7) thins the chunk sample, `DEEPTIME_BENCH_REPEATS`
//! (default 3) sets how many passes feed the per-chunk minimum.

use deeptime_format::v3::ContainerStore;
use deeptime_live::{LiveBaseline, LiveDynamicsEngine, LiveGridSpec};
use deeptime_mc_plugin::v3::{
    PaletteBindings, PinnedPalette, PlanetGenerationKey, PlanetRegistry, encode_chunk_mnc1,
};
use deeptime_model::{ReadModel, Realization};
use deeptime_synth::v3::{
    ChunkGeologyProgram, SectionContent, WorldProjection, projection::net_tile_face,
};
use mic_native_bridge::{KIND_BIOME, KIND_BLOCK_STATE, RegistryTable};
use std::{collections::BTreeMap, sync::Arc, time::Instant};

const ARCHIVE_ENV: &str = "DEEPTIME_EARTH_N32_ARCHIVE";
const FACE: i64 = 512;
const LEVEL_HEIGHT: i32 = 384;
const SEA_LEVEL_Y: i32 = 127;

fn realization(bands: i32) -> Realization {
    let above = f64::from((LEVEL_HEIGHT - 1 - SEA_LEVEL_Y).max(32));
    let below = f64::from(SEA_LEVEL_Y.max(32));
    let rule = |isotropic: bool, footprint: f64, dip: f64| {
        serde_json::json!({
            "isotropic_in_realized_units": isotropic,
            "min_footprint_units": footprint,
            "max_apparent_dip_exaggeration": dip,
        })
    };
    serde_json::from_value(serde_json::json!({
        "realization_version": 1,
        "projection": "cube_cross_net",
        "circumference_units": 4 * FACE,
        "so3_orientation": [0.0, 0.0, 0.0, 1.0],
        "vertical": {
            "min_y": -(bands - 1) * LEVEL_HEIGHT,
            "max_y": LEVEL_HEIGHT - 1,
            "sea_level_y": SEA_LEVEL_Y,
            "land_m_per_unit": (9_200.0 / (above - 16.0).max(16.0)).max(10.5),
            "ocean_m_per_unit": (7_200.0 / (below - 16.0).max(16.0)).max(30.0),
            "depth_mode": "single_radial_column",
        },
        "scale_policy": {
            "wonders": rule(true, 48.0, 4.0),
            "strata_dips": rule(false, 1.0, 3.0),
            "faults": rule(false, 2.0, 3.0),
            "channels": rule(true, 8.0, 2.0),
            "caves": rule(true, 4.0, 1.5),
        },
        "max_lod_level": 14,
    }))
    .expect("realization JSON")
}

fn load_model() -> Arc<ReadModel> {
    let dir = std::env::var_os(ARCHIVE_ENV)
        .unwrap_or_else(|| panic!("{ARCHIVE_ENV} must name the earth-n32 store directory"));
    let dir = std::path::PathBuf::from(dir);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest.json"))
            .expect("manifest JSON");
    let epoch = manifest["epoch"].as_u64().expect("manifest epoch");
    Arc::new(
        ContainerStore::open(&dir)
            .expect("open store")
            .load_read_model(epoch)
            .expect("load read model"),
    )
}

/// Canonical biome keys bound to distinct biome IDs, so every section carries dense biomes.
const BIOME_KEYS: [&str; 40] = [
    "deep_frozen_ocean",
    "frozen_ocean",
    "deep_cold_ocean",
    "cold_ocean",
    "deep_ocean",
    "ocean",
    "lukewarm_ocean",
    "warm_ocean",
    "beach",
    "snowy_beach",
    "stony_shore",
    "river",
    "frozen_river",
    "lake",
    "frozen_lake",
    "glacier",
    "snowy_peaks",
    "jagged_peaks",
    "stony_peaks",
    "rainforest",
    "seasonal_forest",
    "savanna",
    "hot_desert",
    "cold_desert",
    "badlands",
    "steppe",
    "mediterranean_shrubland",
    "humid_subtropical_forest",
    "temperate_forest",
    "temperate_plains",
    "temperate_rainforest",
    "continental_forest",
    "taiga",
    "tundra",
    "ice_plains",
    "salt_flat",
    "volcanic_peaks",
    "basalt_deltas",
    "karst_caves",
    "dripstone_caves",
];

fn palette(model: &ReadModel) -> PinnedPalette {
    let mut blocks = RegistryTable::new(KIND_BLOCK_STATE);
    for name in [
        "mc:air",
        "mc:water",
        "mc:packed_ice",
        "mc:snow_block",
        "mc:deepslate",
        "mc:basalt",
        "mc:magma_block",
        "mc:raw_iron_block",
        "mc:stone",
        "mc:iron_ore",
        "mc:grass_block",
        "mc:dirt",
        "mc:sand",
    ] {
        blocks.intern(name).unwrap();
    }
    // Every catalog rock gets its own block, as the game's optional rock bindings do.
    for mat in &model.material_catalog.materials {
        blocks.intern(&mat.key).unwrap();
    }
    let mut biomes = RegistryTable::new(KIND_BIOME);
    biomes.insert(0, "surface").unwrap();
    let mut bound = BTreeMap::new();
    for (i, key) in BIOME_KEYS.iter().enumerate() {
        biomes.insert(i as u16 + 1, format!("biome:{key}")).unwrap();
        bound.insert((*key).to_string(), format!("biome:{key}"));
    }
    let bindings = PaletteBindings {
        rocks: BTreeMap::new(),
        optional_rocks: BTreeMap::new(),
        default_rock: Some("mc:stone".into()),
        air: "mc:air".into(),
        water: "mc:water".into(),
        ice: "mc:packed_ice".into(),
        snow: "mc:snow_block".into(),
        basement: "mc:deepslate".into(),
        mantle: "mc:basalt".into(),
        outer_core_liquid: "mc:magma_block".into(),
        inner_core_solid: "mc:raw_iron_block".into(),
        biome: "surface".into(),
        ore_block: Some("mc:iron_ore".into()),
        ore_blocks: BTreeMap::new(),
        biomes: bound,
        surface_grass: Some("mc:grass_block".into()),
        surface_dirt: Some("mc:dirt".into()),
        surface_sand: Some("mc:sand".into()),
    };
    PinnedPalette::from_registries(model, 1, &blocks, &biomes, &bindings).expect("palette")
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        hash = (hash ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

#[test]
#[ignore = "needs DEEPTIME_EARTH_N32_ARCHIVE (the earth-n32 store)"]
fn earth_n32_encode_chunk_mnc1_wall_time() {
    let model = load_model();
    let stride = env_usize("DEEPTIME_BENCH_STRIDE", 7).max(1) as i64;
    let repeats = env_usize("DEEPTIME_BENCH_REPEATS", 3).max(1);
    let registry = PlanetRegistry::new(1 << 40);
    let pinned = palette(&model);
    for (generation, bands) in [(1u64, 1), (2, 2)] {
        let projection = WorldProjection::new(realization(bands), model.body_params.radius_m)
            .expect("projection");
        let baseline = LiveBaseline::from_read_model(
            &model,
            model.compute_planet_id(),
            LiveGridSpec::new(32).expect("live grid"),
        )
        .expect("live baseline");
        let engine = LiveDynamicsEngine::new(baseline, Vec::new()).expect("live engine");
        let key = PlanetGenerationKey::new("earth-n32-bench", format!("bands-{bands}"), generation);
        registry
            .register_planet(key.clone(), Arc::clone(&model), projection, engine)
            .expect("register");
        let view = registry.acquire_view(&key).expect("view");
        let sections = view.evaluator.projection().vertical().section_count();

        let mut chunks = Vec::new();
        for row in 0..3 {
            for col in 0..4 {
                if net_tile_face(col, row).is_none() {
                    continue;
                }
                for cz in 0..FACE / 16 {
                    for cx in 0..FACE / 16 {
                        if (cx + 3 * cz) % stride == 0 {
                            chunks.push((col * FACE / 16 + cx, row * FACE / 16 + cz));
                        }
                    }
                }
            }
        }
        // Warm the allocator and caches on a few chunks before timing.
        for &(cx, cz) in chunks.iter().take(8) {
            encode_chunk_mnc1(&view, &pinned, cx, cz).expect("warm-up encode");
        }
        let mut best = vec![f64::INFINITY; chunks.len()];
        let mut compile_best = vec![f64::INFINITY; chunks.len()];
        // Phases of the compile: the 256 base columns alone, the column programs (base columns,
        // host runs, cave masks, uniform certificates), and the section execution.
        let mut columns_best = vec![f64::INFINITY; chunks.len()];
        let mut bare_best = vec![f64::INFINITY; chunks.len()];
        let mut program_best = vec![f64::INFINITY; chunks.len()];
        let mut execute_best = vec![f64::INFINITY; chunks.len()];
        let mut mixed = 0usize;
        let cap = 17.0 * view.evaluator.projection().max_block_angle_rad();
        let (mut hash, mut bytes) = (0xCBF2_9CE4_8422_2325u64, 0usize);
        for pass in 0..repeats {
            for (i, &(cx, cz)) in chunks.iter().enumerate() {
                let t = Instant::now();
                let frame = encode_chunk_mnc1(&view, &pinned, cx, cz).expect("encode");
                best[i] = best[i].min(t.elapsed().as_secs_f64() * 1e3);
                if pass == 0 {
                    hash = fnv1a(hash, &frame);
                    bytes += frame.len();
                }
                let t = Instant::now();
                let compiled = view
                    .evaluator
                    .compile_chunk_sections(cx, cz, Some(&view.overlay))
                    .expect("compile");
                compile_best[i] = compile_best[i].min(t.elapsed().as_secs_f64() * 1e3);
                if pass == 0 {
                    mixed += compiled
                        .sections
                        .iter()
                        .filter(|s| matches!(s.content, SectionContent::Mixed(_)))
                        .count();
                }
                std::hint::black_box(compiled);

                let t = Instant::now();
                let centre = view
                    .evaluator
                    .projection()
                    .block_to_sphere(16 * cx + 8, 16 * cz + 8)
                    .expect("chunk centre");
                let candidates = view
                    .evaluator
                    .feature_candidates_in_cap(centre.dir_unit, cap);
                for lz in 0..16 {
                    for lx in 0..16 {
                        std::hint::black_box(
                            view.evaluator
                                .evaluate_base_column_among(16 * cx + lx, 16 * cz + lz, &candidates)
                                .expect("column"),
                        );
                    }
                }
                columns_best[i] = columns_best[i].min(t.elapsed().as_secs_f64() * 1e3);
                // The same columns with no anchored feature: the field and noise share.
                let t = Instant::now();
                for lz in 0..16 {
                    for lx in 0..16 {
                        std::hint::black_box(
                            view.evaluator
                                .evaluate_base_column_among(16 * cx + lx, 16 * cz + lz, &[])
                                .expect("column"),
                        );
                    }
                }
                bare_best[i] = bare_best[i].min(t.elapsed().as_secs_f64() * 1e3);
                let t = Instant::now();
                let program =
                    ChunkGeologyProgram::compile_chunk(&view.evaluator, cx, cz).expect("program");
                program_best[i] = program_best[i].min(t.elapsed().as_secs_f64() * 1e3);
                let t = Instant::now();
                std::hint::black_box(program.execute(Some(&view.overlay)).expect("execute"));
                execute_best[i] = execute_best[i].min(t.elapsed().as_secs_f64() * 1e3);
            }
        }
        let stats = |v: &[f64]| {
            let mut s = v.to_vec();
            s.sort_by(f64::total_cmp);
            let at = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
            (
                s.iter().sum::<f64>() / s.len() as f64,
                at(0.5),
                at(0.95),
                s[s.len() - 1],
            )
        };
        let (mean, p50, p95, max) = stats(&best);
        let (c_mean, c_p50, c_p95, c_max) = stats(&compile_best);
        println!(
            "EARTH_N32_BENCH {sections} sections ({bands} band): {} chunks, best of {repeats}: \
             encode mean {mean:.3} ms p50 {p50:.3} p95 {p95:.3} max {max:.3} | \
             compile only mean {c_mean:.3} ms p50 {c_p50:.3} p95 {c_p95:.3} max {c_max:.3} | \
             frames {bytes} bytes fnv {hash:016x}",
            chunks.len()
        );
        println!(
            "EARTH_N32_BENCH {sections} sections ({bands} band) phases, mean ms: base columns \
             {:.3} (without features {:.3}) | column programs {:.3} | execute sections {:.3} | \
             mixed sections per chunk {:.2}",
            stats(&columns_best).0,
            stats(&bare_best).0,
            stats(&program_best).0,
            stats(&execute_best).0,
            mixed as f64 / chunks.len() as f64
        );
        assert!(mean.is_finite() && bytes > 0);
    }
}
