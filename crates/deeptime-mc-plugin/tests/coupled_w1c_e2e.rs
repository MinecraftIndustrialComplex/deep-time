// SPDX-License-Identifier: MPL-2.0
//! Wave 1C on a real coupled Earthlike planet: engine mineral bodies (`0x0005_0001`) become ore
//! voxels of several commodities and populated `deeptime.sites` entries, MNC1 frames carry
//! dense per-section biomes, inland water, ice sheets and landforms reach compiled chunks,
//! process-conditioned relief beats the legacy surface, every compiled chunk equals the
//! reference bit for bit, the climate service answers, and the 191-section compile is timed.

use deeptime_core::v3::export::live_baseline;
use deeptime_core::v3::{CoupledEngine, PresetKind, RunRecipe};
use deeptime_live::{LiveDynamicsEngine, LiveGridSpec, TracerSpec};
use deeptime_mc_plugin::v3::services::{
    CLIMATE_KOPPEN_KNOWN, SITE_DEPOSITS, SITE_LANDFORMS, climate_sample, describe_site,
    site_headers,
};
use deeptime_mc_plugin::v3::{
    BiomeKey, PaletteBindings, PinnedPalette, PlanetGenerationKey, PlanetRegistry,
    encode_chunk_mnc1,
};
use deeptime_model::{AnchoredHeader, FieldBuffer, NoopObserver, Realization, VerticalBudget};
use deeptime_runtime::RayonExecutor;
use deeptime_synth::v3::{
    ANCHORED_KIND_MINERAL_BODY, CompiledChunk, InlandWater, MaterialEvaluator, OreCommodity,
    SynthesisConfig, VoxelKind, WorldProjection, landform_slug, mineral_body_info,
    projection::cell_center_dir,
};
use mic_native_bridge::{
    DecodedBiomes, DecodedSection, KIND_BIOME, KIND_BLOCK_STATE, RegistryTable, decode_chunk_column,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

fn cell_dir(n: usize, c: usize) -> [f64; 3] {
    cell_center_dir(n as u32, c)
}

fn f32_plane(model: &deeptime_model::ReadModel, name: &str) -> Option<Vec<f32>> {
    let id = model.field_catalog.get_by_name(name).ok()?.id;
    match &model.fields.get(&id)?.buffer {
        FieldBuffer::F32(v) => Some(v.clone()),
        _ => None,
    }
}

#[test]
fn coupled_planet_renders_ores_sites_biomes_water_landforms_and_relief() {
    // ---- Real coupled Earthlike run ---------------------------------------------------------
    let mut recipe = RunRecipe::new(PresetKind::Earthlike, 2026, 8, 10.0);
    recipe.finisher_steps = 2;
    let exec = RayonExecutor::new(4).expect("rayon pool");
    let mut eng = CoupledEngine::new(recipe, exec, Arc::new(NoopObserver), None).expect("engine");
    let report = eng.run_to_completion().expect("coupled run");
    let model = Arc::new(eng.last_read_model().expect("read model").clone());
    let baseline = live_baseline(
        &eng.ctx,
        &model,
        report.final_planet_id,
        LiveGridSpec::new(32).unwrap(),
    )
    .expect("live baseline");
    drop(eng);
    let alive: Vec<&AnchoredHeader> = model
        .anchored_headers
        .iter()
        .filter(|h| {
            h.birth_time_s <= model.sim_time_s
                && h.death_time_s.is_none_or(|t| t > model.sim_time_s)
        })
        .collect();
    let mut inventory: BTreeMap<String, usize> = BTreeMap::new();
    for h in &alive {
        let name = landform_slug(h.kind_id)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{:#010x}", h.kind_id.0));
        *inventory.entry(name).or_default() += 1;
    }
    eprintln!("[w1c] alive anchored records: {inventory:?}");

    let mut realization = Realization::orbis_mega(2_097_152);
    realization.vertical = VerticalBudget::orbis_radial_191();
    realization.so3_orientation = report.so3_orientation;
    let proj = WorldProjection::new(realization, model.body_params.radius_m).unwrap();
    let eval = MaterialEvaluator::new(model.clone(), proj.clone()).unwrap();
    assert_eq!(eval.synthesis_config(), SynthesisConfig::FULL);
    let legacy =
        MaterialEvaluator::with_config(model.clone(), proj.clone(), SynthesisConfig::LEGACY)
            .unwrap();
    let mut parity_chunks = 0usize;
    let mut parity = |cx: i64, cz: i64| -> CompiledChunk {
        let fast = eval.compile_chunk_sections(cx, cz, None).unwrap();
        let reference = eval.compile_chunk_sections_reference(cx, cz, None).unwrap();
        assert_eq!(fast, reference, "Gate #6 mismatch at chunk ({cx}, {cz})");
        parity_chunks += 1;
        fast
    };
    let chunk_at = |dir: [f64; 3]| {
        let (bx, bz) = proj.dir_to_block(dir);
        (bx.div_euclid(16), bz.div_euclid(16))
    };
    let voxels = |c: &CompiledChunk| {
        let mut out = Vec::new();
        for y in c.min_y..c.min_y + 16 * c.sections.len() as i32 {
            for z in 0..16 {
                for x in 0..16 {
                    out.push((x, y, z, c.voxel(x, y, z).unwrap()));
                }
            }
        }
        out
    };

    // ---- Ore voxels from engine mineral bodies ----------------------------------------------
    let bodies: Vec<&AnchoredHeader> = alive
        .iter()
        .copied()
        .filter(|h| h.kind_id == ANCHORED_KIND_MINERAL_BODY)
        .collect();
    assert!(
        !bodies.is_empty(),
        "the coupled planet emits mineral bodies"
    );
    let mut expected = BTreeSet::new();
    let mut rendered: BTreeMap<OreCommodity, usize> = BTreeMap::new();
    let mut ore_chunks = Vec::new();
    for h in &bodies {
        let info = mineral_body_info(
            &model.anchored_payloads[&h.stable_id],
            h.stable_id,
            h.footprint_radius_m,
        )
        .unwrap();
        if let Some(c) = info.commodity {
            expected.insert(c);
        }
        let (cx, cz) = chunk_at(h.pos_unit);
        let c = parity(cx, cz);
        let mut here = 0;
        for (_, _, _, v) in voxels(&c) {
            if v.ore_grade > 0.0 {
                here += 1;
                if let Some(com) = v.ore_commodity {
                    *rendered.entry(com).or_default() += 1;
                }
            }
        }
        if here > 0 {
            ore_chunks.push((cx, cz));
        }
    }
    let ore_total: usize = rendered.values().sum();
    eprintln!(
        "[w1c] {} mineral bodies, commodities {expected:?}; ore voxels by commodity {rendered:?}",
        bodies.len()
    );
    assert!(ore_total > 0, "engine mineral bodies render ore voxels");
    assert!(
        rendered.len() >= expected.len().min(2),
        "ore voxels span several commodities: {rendered:?} of {expected:?}"
    );

    // ---- deeptime.sites over a leased view --------------------------------------------------
    let registry = PlanetRegistry::new(512 << 20);
    let key = PlanetGenerationKey::new("w1c", "orbis-2m", 1);
    let live = LiveDynamicsEngine::new(
        baseline,
        vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()],
    )
    .unwrap();
    registry
        .register_planet(key.clone(), model.clone(), proj.clone(), live)
        .unwrap();
    let view = registry.acquire_view(&key).unwrap();
    let deposits = site_headers(&view, SITE_DEPOSITS).unwrap();
    assert!(deposits.len() >= bodies.len());
    let mut site_kinds = BTreeMap::new();
    for h in &deposits {
        let (info, json) = describe_site(&view, h).unwrap();
        assert_eq!(info.id, h.stable_id.0);
        if h.kind_id == ANCHORED_KIND_MINERAL_BODY {
            assert!(json["deposit_type"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(info.grade.is_finite() && info.grade > 0.0);
            assert!(info.tonnage_kg.is_finite() && info.tonnage_kg >= 0.0);
            assert!(
                info.forming_event != 0,
                "deposits carry their forming event"
            );
            assert!(json["products"].as_array().is_some());
            if info.commodity != 0 {
                assert!(json["primary_commodity"].is_string());
            }
            *site_kinds
                .entry(json["deposit_type"].as_str().unwrap().to_string())
                .or_insert(0) += 1;
        }
    }
    let all_sites = site_headers(&view, SITE_DEPOSITS | SITE_LANDFORMS).unwrap();
    let landform_sites = site_headers(&view, SITE_LANDFORMS).unwrap();
    assert_eq!(all_sites.len(), deposits.len() + landform_sites.len());
    eprintln!(
        "[w1c] sites: {} deposits {site_kinds:?}, {} landforms",
        deposits.len(),
        landform_sites.len()
    );
    if let Some(h) = deposits.first() {
        let (_, json) = describe_site(&view, h).unwrap();
        eprintln!("[w1c] example site JSON: {json}");
    }

    // ---- Climate service --------------------------------------------------------------------
    let (bx, bz) = proj.dir_to_block(bodies[0].pos_unit);
    let base = eval.evaluate_base_column(bx, bz).unwrap();
    let c = climate_sample(&view, bx, base.surface_y + 40, bz).unwrap();
    assert!(c.temp_k.is_finite() && c.temp_k < c.surface_temp_k + 1e-3);
    assert!(c.flags & CLIMATE_KOPPEN_KNOWN != 0);
    assert!(c.monthly_temp_k.iter().all(|t| t.is_finite()));
    assert!(
        c.monthly_precip_mm
            .iter()
            .all(|p| p.is_finite() && *p >= 0.0)
    );
    eprintln!(
        "[w1c] climate at ({bx}, {}, {bz}): {:.1} K (surface {:.1} K), range {:.1} K, {:.0} mm/yr, aridity {:.2}, koppen {}",
        base.surface_y + 40,
        c.temp_k,
        c.surface_temp_k,
        c.seasonal_amplitude_k,
        c.precip_mm_yr,
        c.aridity_index,
        c.koppen
    );

    // ---- Inland water and ice sheets --------------------------------------------------------
    let n = model.face_res as usize;
    let elev = f32_plane(&model, "surface.elevation_m").unwrap();
    let mut water_found: BTreeMap<&str, (i64, i64, usize)> = BTreeMap::new();
    let count_fill = |c: &CompiledChunk| {
        let mut water = 0;
        let mut ice = 0;
        for z in 0..16 {
            for x in 0..16 {
                let floor = c.ocean_floor_y[x + 16 * z];
                for y in floor + 1..=c.surface_y[x + 16 * z] {
                    let v = c.voxel(x, y, z).unwrap();
                    match (v.kind, v.material_id) {
                        (VoxelKind::Water, None) => water += 1,
                        (VoxelKind::Ice, None) => ice += 1,
                        _ => {}
                    }
                }
            }
        }
        (water, ice)
    };
    for (label, plane, threshold) in [
        ("lake", "hydrology.lake_depth_m", 0.25f32),
        ("glacier", "hydrology.ice_thickness_m", 0.5),
    ] {
        let Some(v) = f32_plane(&model, plane) else {
            continue;
        };
        let cell = (0..v.len())
            .filter(|&c| v[c] > threshold && elev[c] > 0.0)
            .max_by(|&a, &b| v[a].total_cmp(&v[b]));
        let Some(cell) = cell else {
            eprintln!("[w1c] no land {label} cells on this planet");
            continue;
        };
        let (bx, bz) = proj.dir_to_block(cell_dir(n, cell));
        let b = eval.evaluate_base_column(bx, bz).unwrap();
        let want = if label == "lake" {
            InlandWater::Lake
        } else {
            InlandWater::Glacier
        };
        assert_eq!(b.inland, Some(want), "{label} cell centre column: {b:?}");
        let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
        let (w, i) = count_fill(&parity(cx, cz));
        assert!(w + i > 0, "{label} chunk holds water or ice");
        water_found.insert(label, (cx, cz, w + i));
    }
    // Rivers: walk from the highest-discharge land cell until a channel crosses.
    if let Some(q) = f32_plane(&model, "hydrology.discharge_m3_s") {
        let cell = (0..q.len())
            .filter(|&c| elev[c] > 50.0)
            .max_by(|&a, &b| q[a].total_cmp(&q[b]))
            .unwrap();
        let (bx0, bz0) = proj.dir_to_block(cell_dir(n, cell));
        let mut hit = None;
        'walk: for k in 0..120_000i64 {
            for (dx, dz) in [(k, 0), (0, k), (-k, 0), (0, -k)] {
                let Ok(b) = eval.evaluate_base_column(bx0 + dx, bz0 + dz) else {
                    continue;
                };
                if b.inland == Some(InlandWater::River) {
                    hit = Some(((bx0 + dx).div_euclid(16), (bz0 + dz).div_euclid(16)));
                    break 'walk;
                }
            }
        }
        let (cx, cz) = hit.expect("a river channel near the largest discharge");
        let (w, i) = count_fill(&parity(cx, cz));
        assert!(w + i > 0, "river chunk holds water");
        water_found.insert("river", (cx, cz, w + i));
    }
    eprintln!("[w1c] inland water chunks (cx, cz, fill voxels): {water_found:?}");
    assert!(water_found.contains_key("river"));

    // ---- Landforms --------------------------------------------------------------------------
    let mut landforms = BTreeMap::new();
    for h in &alive {
        let Some(slug) = landform_slug(h.kind_id) else {
            continue;
        };
        let (bx, bz) = proj.dir_to_block(h.pos_unit);
        let b = eval.evaluate_base_column(bx, bz).unwrap();
        let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
        if landforms.contains_key(slug) {
            continue;
        }
        parity(cx, cz);
        landforms.insert(slug, (b.strata_shift_m, b.cap.is_some()));
    }
    eprintln!("[w1c] landform centre (bed shift m, cap): {landforms:?}");
    if let Some((shift, cap)) = landforms.get("volcano") {
        assert!(*shift > 0.0 && *cap, "volcano raises a capped cone");
    }
    if let Some((shift, _)) = landforms.get("impact_crater") {
        assert!(*shift < 0.0, "impact crater excavates its floor");
    }

    // ---- Amplified relief vs legacy ---------------------------------------------------------
    let peak = (0..elev.len())
        .max_by(|&a, &b| elev[a].total_cmp(&elev[b]))
        .unwrap();
    let (px, pz) = proj.dir_to_block(cell_dir(n, peak));
    let relief = |e: &MaterialEvaluator| {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for k in 0..48 {
            for j in 0..6 {
                if let Ok(b) = e.evaluate_base_column(px + 64 * k, pz + 64 * j) {
                    lo = lo.min(b.elevation_m);
                    hi = hi.max(b.elevation_m);
                }
            }
        }
        hi - lo
    };
    let (amplified, flat) = (relief(&eval), relief(&legacy));
    eprintln!(
        "[w1c] relief near the highest cell ({:.0} m): amplified {amplified:.0} m, legacy {flat:.0} m",
        elev[peak]
    );
    assert!(amplified > flat, "amplification adds relief");
    parity(px.div_euclid(16), pz.div_euclid(16));

    // ---- Dense biomes and commodity ore blocks in MNC1 --------------------------------------
    let mut blocks = RegistryTable::new(KIND_BLOCK_STATE);
    for name in [
        "minecraft:air",
        "minecraft:water",
        "minecraft:packed_ice",
        "minecraft:snow_block",
        "minecraft:deepslate",
        "deeptime:mantle",
        "deeptime:outer_core",
        "deeptime:inner_core",
        "minecraft:iron_ore",
    ] {
        blocks.intern(name).unwrap();
    }
    for m in &model.material_catalog.materials {
        blocks.intern(&m.key).unwrap();
    }
    let mut ore_blocks = BTreeMap::new();
    for c in OreCommodity::ALL {
        let name = format!("deeptime:{}_ore", c.name());
        blocks.intern(&name).unwrap();
        ore_blocks.insert(c.name().to_string(), name);
    }
    let mut biomes = RegistryTable::new(KIND_BIOME);
    biomes.insert(0, "deeptime:default").unwrap();
    let mut biome_bindings = BTreeMap::new();
    for (i, k) in BiomeKey::ALL.iter().enumerate() {
        let name = format!("deeptime:{}", k.name());
        biomes.insert(i as u16 + 1, &name).unwrap();
        biome_bindings.insert(k.name().to_string(), name);
    }
    let bindings = PaletteBindings {
        rocks: BTreeMap::new(),
        optional_rocks: BTreeMap::new(),
        default_rock: None,
        air: "minecraft:air".into(),
        water: "minecraft:water".into(),
        ice: "minecraft:packed_ice".into(),
        snow: "minecraft:snow_block".into(),
        basement: "minecraft:deepslate".into(),
        mantle: "deeptime:mantle".into(),
        outer_core_liquid: "deeptime:outer_core".into(),
        inner_core_solid: "deeptime:inner_core".into(),
        biome: "deeptime:default".into(),
        ore_block: Some("minecraft:iron_ore".into()),
        ore_blocks,
        biomes: biome_bindings,
        surface_grass: None,
        surface_dirt: None,
        surface_sand: None,
    };
    let palette = PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &bindings).unwrap();
    let ore_ids: BTreeMap<u16, &'static str> = OreCommodity::ALL
        .iter()
        .map(|c| {
            (
                blocks.id_of(&format!("deeptime:{}_ore", c.name())).unwrap(),
                c.name(),
            )
        })
        .collect();
    let mut biome_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut dense_sections = 0usize;
    let mut densest: (usize, Vec<u8>) = (0, Vec::new());
    let mut ore_blocks_seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut frame_chunks: Vec<(i64, i64)> = ore_chunks.clone();
    let s = proj.face_size();
    for (col, row) in [(0, 0), (0, 1), (1, 1), (2, 1), (3, 1), (0, 2)] {
        for a in 0..5 {
            for b in 0..5 {
                let bx = col * s + (2 * a + 1) * s / 10;
                let bz = row * s + (2 * b + 1) * s / 10;
                frame_chunks.push((bx.div_euclid(16), bz.div_euclid(16)));
            }
        }
    }
    frame_chunks.extend(water_found.values().map(|&(cx, cz, _)| (cx, cz)));
    // Every frame chunk is also proven bit-exact against the reference.
    for &(cx, cz) in &frame_chunks {
        parity(cx, cz);
    }
    let t_encode = Instant::now();
    for &(cx, cz) in &frame_chunks {
        let frame = encode_chunk_mnc1(&view, &palette, cx, cz).unwrap();
        let decoded = decode_chunk_column(&frame).unwrap();
        let dense_here = decoded
            .sections
            .iter()
            .filter(|s| matches!(s.1, DecodedBiomes::Dense(_)))
            .count();
        if dense_here > densest.0 {
            densest = (dense_here, frame.clone());
        }
        for (section, biome) in &decoded.sections {
            match biome {
                DecodedBiomes::Single(id) => {
                    *biome_counts
                        .entry(biomes.name_of(*id).unwrap_or("?").to_string())
                        .or_default() += 64;
                }
                DecodedBiomes::Dense(ids) => {
                    dense_sections += 1;
                    for id in ids {
                        *biome_counts
                            .entry(biomes.name_of(*id).unwrap_or("?").to_string())
                            .or_default() += 1;
                    }
                }
            }
            match section {
                DecodedSection::SingleValue(id) => {
                    if let Some(name) = ore_ids.get(id) {
                        *ore_blocks_seen.entry(name).or_default() += 4096;
                    }
                }
                DecodedSection::Paletted { palette, indices } => {
                    for &i in indices {
                        if let Some(name) = ore_ids.get(&palette[usize::from(i)]) {
                            *ore_blocks_seen.entry(name).or_default() += 1;
                        }
                    }
                }
                DecodedSection::EmptyAir => {}
            }
        }
    }
    let encode_ms = t_encode.elapsed().as_secs_f64() * 1e3 / frame_chunks.len() as f64;
    eprintln!(
        "[w1c] biome cells by key over {} frames: {biome_counts:?}",
        frame_chunks.len()
    );
    eprintln!("[w1c] commodity ore blocks in frames: {ore_blocks_seen:?}");
    eprintln!("[w1c] MNC1 encode with dense biomes: {encode_ms:.2} ms per 191-section chunk");
    let distinct = biome_counts
        .keys()
        .filter(|k| *k != "deeptime:default")
        .count();
    assert!(
        distinct >= 5,
        "dense biomes vary across the planet: {biome_counts:?}"
    );
    assert!(dense_sections > 0, "some sections mix biomes");
    verify_dense_frame_in_java(&densest.1);
    assert!(
        biome_counts.keys().any(|k| k.contains("ocean")),
        "ocean biomes present"
    );
    assert!(
        !ore_blocks_seen.is_empty(),
        "frames carry commodity ore blocks"
    );

    // ---- 191-section compile latency --------------------------------------------------------
    let bench: Vec<(i64, i64)> = frame_chunks.iter().copied().take(64).collect();
    let time = |e: &MaterialEvaluator| {
        let t = Instant::now();
        for &(cx, cz) in &bench {
            std::hint::black_box(e.compile_chunk_sections(cx, cz, None).unwrap());
        }
        t.elapsed().as_secs_f64() * 1e3 / bench.len() as f64
    };
    let (full_ms, legacy_ms) = (time(&eval), time(&legacy));
    eprintln!(
        "[w1c] compile_chunk 191 sections: full {full_ms:.2} ms, legacy {legacy_ms:.2} ms (mean of {} chunks); {parity_chunks} chunks proven bit-exact",
        bench.len()
    );
    assert!(full_ms < 50.0, "compile stays fast: {full_ms} ms");
}

/// Decodes a dense-biome frame with the real Java `ChunkColumnCodecSelfTest` when the sibling
/// mic-native checkout and a JDK are available.
fn verify_dense_frame_in_java(frame: &[u8]) {
    use std::path::Path;
    use std::process::Command;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../mic-native/neoforge/src");
    let main = source.join("main/java/com/minecraftindustrialcomplex/micnative/bridge");
    if !main.join("ChunkColumnCodec.java").is_file() {
        eprintln!("[w1c] Java dense-biome check skipped: no adjacent mic-native checkout");
        return;
    }
    let dir = std::env::temp_dir().join(format!("deeptime-w1c-java-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ok = Command::new("javac")
        .arg("-d")
        .arg(&dir)
        .arg(main.join("ChunkColumnCodec.java"))
        .arg(main.join("RegistryTableCodec.java"))
        .arg(source.join(
            "test/java/com/minecraftindustrialcomplex/micnative/bridge/ChunkColumnCodecSelfTest.java",
        ))
        .status()
        .unwrap()
        .success();
    assert!(ok, "javac failed");
    let path = dir.join("dense.mnc1");
    std::fs::write(&path, frame).unwrap();
    let out = Command::new("java")
        .arg("-cp")
        .arg(&dir)
        .arg("com.minecraftindustrialcomplex.micnative.bridge.ChunkColumnCodecSelfTest")
        .arg("--verify-mnc1")
        .arg(&path)
        .arg("191")
        .arg("-")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "Java rejects the dense-biome frame: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["sectionCount"], 191);
    eprintln!("[w1c] Java decoded a dense-biome frame: {json}");
}
