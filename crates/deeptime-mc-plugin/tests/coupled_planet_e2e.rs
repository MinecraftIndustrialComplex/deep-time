// SPDX-License-Identifier: MPL-2.0
//! Wave 4-5 (M7) full end-to-end real coupled Earthlike planet qualification:
//! Core V3 -> ContainerStore -> Relocated Cold Reopen -> Slim `PlanetClient` Pack ->
//! `deeptime-synth::v3` Gate #6 accelerated vs reference bit-exactness at BOTH 64k (80 sections)
//! and 2M+ (191 sections) across land, ocean, and seam-band chunks ->
//! `deeptime-mc-plugin::v3` `MNC1` frame encoding verified by the real Java
//! `ChunkColumnCodecSelfTest --verify-mnc1` subprocess.

use deeptime_core::v3::export::live_baseline;
use deeptime_core::v3::{CoupledEngine, PresetKind, RunRecipe, RunStore};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_live::{
    DecodedCubemap, LiveAction, LiveCommand, LiveDynamicsEngine, LiveGridSpec, TracerSpec,
    export_cubemap,
};
use deeptime_mc_plugin::v3::{
    PaletteBindings, PinnedPalette, PlanetGenerationKey, PlanetRegistry, encode_chunk_mnc1,
};
use deeptime_model::{
    ContentHash, ErrorCode, FieldId, NoopObserver, ReadModel, Realization, VerticalBudget,
};
use deeptime_runtime::RayonExecutor;
use deeptime_synth::v3::{
    CompiledChunk, MaterialEvaluator, SectionContent, SynthesisConfig, WorldProjection,
    synthesis_field_names,
};
use mic_native_bridge::{
    DecodedSection, KIND_BIOME, KIND_BLOCK_STATE, RegistryTable, decode_chunk_column,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let shm = PathBuf::from("/dev/shm");
        let base = if shm.is_dir() {
            shm
        } else {
            std::env::temp_dir()
        };
        let dir = base.join("deeptime-mc-e2e-qual").join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("clear old scratch dir");
        }
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    for entry in fs::read_dir(path).expect("read_dir") {
        let entry = entry.expect("dir entry");
        let meta = entry.metadata().expect("metadata");
        total += if meta.is_dir() {
            dir_size(&entry.path())
        } else {
            meta.len()
        };
    }
    total
}

fn run_cmd(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed (status {}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// Locates `mic-native/neoforge/src` whether running inside the primary checkout or a git worktree.
fn find_mic_native_neoforge_src() -> PathBuf {
    if let Some(env_path) = std::env::var_os("MIC_NATIVE_SRC") {
        let p = PathBuf::from(env_path);
        if p.join("test/java/com/minecraftindustrialcomplex/micnative/bridge/ChunkColumnCodecSelfTest.java").is_file() {
            return p;
        }
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let direct = manifest_dir.join("../../../mic-native/neoforge/src");
    if direct.is_dir() {
        return direct;
    }
    if let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        && out.status.success()
    {
        let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if let Some(mods_dir) = common.parent().and_then(Path::parent) {
            let via_common = mods_dir.join("mic-native/neoforge/src");
            if via_common.is_dir() {
                return via_common;
            }
        }
    }
    panic!(
        "unable to locate mic-native/neoforge/src for Java ChunkColumnCodecSelfTest verification"
    );
}

/// Every plane the reference evaluator reads, so the slim client synthesizes the same world.
fn synth_fields_for(model: &ReadModel) -> Vec<FieldId> {
    synthesis_field_names(model)
        .iter()
        .map(|name| model.field_catalog.get_by_name(name).unwrap().id)
        .collect()
}

fn compare_chunk_zero_mismatch(
    reference: &CompiledChunk,
    accelerated: &CompiledChunk,
    expected_sections: usize,
    label: &str,
) {
    assert_eq!(reference.sections.len(), expected_sections, "{label}");
    assert_eq!(accelerated.sections.len(), expected_sections, "{label}");
    for (exp, got) in reference.sections.iter().zip(&accelerated.sections) {
        assert_eq!(
            std::mem::discriminant(&exp.content),
            std::mem::discriminant(&got.content),
            "{label} section {} packing mismatch",
            exp.index
        );
        let bits = |(lo, hi): (f32, f32)| (lo.to_bits(), hi.to_bits());
        assert_eq!(
            exp.temperature_range_k.map(bits),
            got.temperature_range_k.map(bits),
            "{label} section {} temperature range mismatch",
            exp.index
        );
    }
    let mut checked = 0usize;
    for y in reference.min_y..reference.min_y + 16 * expected_sections as i32 {
        for z in 0..16 {
            for x in 0..16 {
                let exp = reference.voxel(x, y, z).expect("reference voxel");
                let got = accelerated.voxel(x, y, z).expect("accelerated voxel");
                assert!(
                    exp.same_block(&got)
                        && exp.temperature_k.to_bits() == got.temperature_k.to_bits(),
                    "{label} voxel mismatch at ({x}, {y}, {z}): {exp:?} vs {got:?}"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, expected_sections * 4096, "{label}");
    assert_eq!(reference, accelerated, "{label} full CompiledChunk parity");
}

fn compare_full_vs_slim_chunk(
    full: &CompiledChunk,
    slim: &CompiledChunk,
    expected_sections: usize,
    label: &str,
) {
    assert_eq!(full.min_y, slim.min_y, "{label} min_y");
    assert_eq!(full.surface_y, slim.surface_y, "{label} surface_y");
    assert_eq!(
        full.ocean_floor_y, slim.ocean_floor_y,
        "{label} ocean_floor_y"
    );
    assert_eq!(full.sections.len(), expected_sections, "{label}");
    assert_eq!(slim.sections.len(), expected_sections, "{label}");
    assert_eq!(full.sections, slim.sections, "{label} sections");
}

/// Scans belt tiles on the real coupled planet to pick a genuine land chunk and ocean chunk.
fn find_land_and_ocean_chunks(eval: &MaterialEvaluator) -> ((i64, i64), (i64, i64)) {
    let s = eval.projection().face_size();
    let step = (s / 16).max(16);
    let mut land = None;
    let mut ocean = None;
    'outer: for col in 0..4 {
        let mut dz = step / 2;
        while dz < s {
            let mut dx = step / 2;
            while dx < s {
                let bx = col * s + dx;
                let bz = s + dz;
                let cx = bx.div_euclid(16);
                let cz = bz.div_euclid(16);
                let sample = eval
                    .evaluate_base_column(cx * 16 + 8, cz * 16 + 8)
                    .expect("evaluate base column");
                if land.is_none() && sample.fluid.is_none() && sample.elevation_m > 50.0 {
                    land = Some((cx, cz));
                }
                if ocean.is_none()
                    && sample.fluid.is_some()
                    && sample.surface_y > sample.ocean_floor_y
                {
                    ocean = Some((cx, cz));
                }
                if land.is_some() && ocean.is_some() {
                    break 'outer;
                }
                dx += step;
            }
            dz += step;
        }
    }
    (
        land.expect("coupled Earthlike planet must have a land chunk"),
        ocean.expect("coupled Earthlike planet must have an ocean chunk"),
    )
}

fn build_palette(model: &ReadModel) -> (RegistryTable, RegistryTable, PaletteBindings) {
    let mut blocks = RegistryTable::new(KIND_BLOCK_STATE);
    for base in [
        "minecraft:air",
        "minecraft:water",
        "minecraft:packed_ice",
        "minecraft:snow_block",
        "minecraft:deepslate",
        "deeptime:mantle",
        "deeptime:outer_core",
        "deeptime:inner_core",
    ] {
        blocks.intern(base).unwrap();
    }
    for mat in &model.material_catalog.materials {
        blocks.intern(&mat.key).unwrap();
    }
    let mut biomes = RegistryTable::new(KIND_BIOME);
    biomes.insert(42, "deeptime:coupled_biome").unwrap();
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
        biome: "deeptime:coupled_biome".into(),
        ore_block: None,
        ore_blocks: BTreeMap::new(),
        biomes: BTreeMap::new(),
        surface_grass: None,
        surface_dirt: None,
        surface_sand: None,
    };
    (blocks, biomes, bindings)
}

#[test]
fn coupled_earthlike_e2e_store_relocate_pack_gate6_and_java_mnc1() {
    let t_total = Instant::now();
    let scratch = ScratchDir::new("coupled-e2e");

    // -----------------------------------------------------------------------------------------
    // 1. Run real coupled Earthlike simulation -> v3 ContainerStore (`RunStore`)
    // -----------------------------------------------------------------------------------------
    let t_sim = Instant::now();
    let orig_store_dir = scratch.0.join("run-original");
    let run_store = RunStore::create(&orig_store_dir).expect("create run store");
    let mut recipe = RunRecipe::new(PresetKind::Earthlike, 2026, 8, 10.0);
    recipe.finisher_steps = 2;
    let exec = RayonExecutor::new(4).expect("rayon pool");
    let mut eng = CoupledEngine::new(recipe, exec, Arc::new(NoopObserver), Some(run_store))
        .expect("init coupled engine");
    let report = eng.run_to_completion().expect("run coupled Earthlike");
    let in_mem_model = eng.last_read_model().expect("final read model").clone();
    let source_id = report.final_planet_id;
    assert_eq!(report.final_epoch, 4);
    assert_eq!(report.lid_regime, "mobile");
    assert!(report.conservation.records.iter().all(|r| r.passed));
    assert!(report.live.is_some());
    assert_eq!(in_mem_model.compute_planet_id(), source_id);

    // Build a real N_d = 32 LiveBaseline from the coupled run for both Gate #6 and MNC1 tests.
    let live_grid = LiveGridSpec::new(32).expect("N_d = 32");
    let coupled_baseline = live_baseline(&eng.ctx, &in_mem_model, source_id, live_grid)
        .expect("coupled live baseline");
    let volcano_pos = in_mem_model
        .anchored_headers
        .iter()
        .filter(|h| h.death_time_s.is_none())
        .max_by(|a, b| {
            a.birth_time_s
                .total_cmp(&b.birth_time_s)
                .then(a.stable_id.cmp(&b.stable_id))
        })
        .map_or([0.0, 0.0, 1.0], |h| h.pos_unit);
    drop(eng);
    eprintln!(
        "[e2e 1/5] Coupled Earthlike finished in {:.2}s (epoch {}, planet {})",
        t_sim.elapsed().as_secs_f64(),
        report.final_epoch,
        &source_id.0.to_hex()[..12]
    );

    // -----------------------------------------------------------------------------------------
    // 2. Relocate container directory on disk & reopen cold
    // -----------------------------------------------------------------------------------------
    let relocated_store_dir = scratch.0.join("relocated").join("earthlike-cold-reopen");
    fs::create_dir_all(relocated_store_dir.parent().unwrap()).unwrap();
    fs::rename(&orig_store_dir, &relocated_store_dir).expect("physically rename store dir");
    assert!(!orig_store_dir.exists());

    let cold_store = ContainerStore::open(&relocated_store_dir).expect("cold open relocated store");
    let epoch1 = cold_store.load_read_model(1).expect("load epoch 1 cold");
    assert_ne!(epoch1.compute_planet_id(), source_id);
    let reloaded = Arc::new(
        cold_store
            .load_read_model(ContainerProfile::Run)
            .expect("load latest run epoch cold"),
    );
    assert_eq!(*reloaded, in_mem_model);
    assert_eq!(reloaded.compute_planet_id(), source_id);
    assert_eq!(reloaded.catalog_digest(), in_mem_model.catalog_digest());
    let run_store_bytes = dir_size(&relocated_store_dir);

    // -----------------------------------------------------------------------------------------
    // 3. Export slim PlanetClient bundle, check size reduction, relocate & cold reopen
    // -----------------------------------------------------------------------------------------
    let synth_ids = synth_fields_for(&reloaded);
    // Elevation, rock and temperature, plus the process planes the conditioned terms read.
    assert_eq!(synth_ids.len(), 11, "Earthlike synth fields");
    assert_eq!(
        SynthesisConfig::for_model(&reloaded),
        SynthesisConfig::FULL,
        "a coupled Earthlike run publishes the process planes"
    );
    let client_dir = scratch.0.join("client-pack");
    let client_id = ContainerStore::create(&client_dir)
        .expect("create client container")
        .export_planet_client(&reloaded, &synth_ids)
        .expect("export slim PlanetClient");
    assert_ne!(client_id, source_id);
    let client_bytes = dir_size(&client_dir);
    assert!(
        client_bytes < run_store_bytes,
        "slim client ({client_bytes} B) must be smaller than run store ({run_store_bytes} B)"
    );

    let relocated_client_dir = scratch.0.join("relocated").join("client-cold-reopen");
    fs::rename(&client_dir, &relocated_client_dir).expect("relocate client bundle");
    let cold_client = ContainerStore::open(&relocated_client_dir).expect("cold open client");
    assert_eq!(cold_client.source_planet_id().unwrap(), Some(source_id));
    assert_eq!(
        cold_client
            .load_planet_client(client_id, client_id)
            .unwrap_err()
            .code,
        ErrorCode::CorruptArchive
    );
    let slim_model = Arc::new(
        cold_client
            .load_planet_client(source_id, client_id)
            .expect("load slim client with verified pins"),
    );
    assert_eq!(slim_model.compute_planet_id(), client_id);
    assert_eq!(slim_model.fields.len(), synth_ids.len());
    assert!(slim_model.events.is_empty());
    assert!(slim_model.provinces.nodes.is_empty());
    assert_eq!(slim_model.strata, reloaded.strata);
    assert_eq!(slim_model.interior, reloaded.interior);
    assert_eq!(slim_model.anchored_headers, reloaded.anchored_headers);
    eprintln!(
        "[e2e 2-3/5] Relocated cold reopen + slim PlanetClient verified ({run_store_bytes} B -> {client_bytes} B, {} fields -> {} fields)",
        reloaded.fields.len(),
        slim_model.fields.len()
    );

    // Prepare a real stepped LiveOverlaySnapshot from the coupled baseline (also verifying 30,824 B).
    let mut live_eng = LiveDynamicsEngine::new(
        coupled_baseline.clone(),
        vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()],
    )
    .expect("live engine");
    live_eng
        .apply_command(LiveCommand::new(
            1,
            0,
            "e2e.test",
            LiveAction::PointRelease {
                pos_unit: volcano_pos,
                tracer: "volcanic_ash".into(),
                mass_kg: 1.0e10,
            },
        ))
        .expect("ash command");
    let live_snap = live_eng.step_days(2).expect("step live overlay 2 days");
    let cubemap = export_cubemap(&live_snap).expect("export cubemap");
    assert_eq!(cubemap.len(), 30_824);
    assert_eq!(
        DecodedCubemap::decode(&cubemap).unwrap().header.planet_id,
        source_id
    );

    // -----------------------------------------------------------------------------------------
    // 4. Gate #6: accelerated vs reference bit-exactness at BOTH 64k (80-sec) & 2M+ (191-sec)
    //    across real land, ocean, and seam-band chunks (both base and live overlay, full vs slim)
    // -----------------------------------------------------------------------------------------
    struct SizeChunks {
        circ: i64,
        vertical: VerticalBudget,
        section_count: usize,
        land_chunk: (i64, i64),
        ocean_chunk: (i64, i64),
    }
    let t_gate6 = Instant::now();
    let mut chunks_by_size: Vec<SizeChunks> = Vec::new();
    for (circ, vertical, section_count) in [
        (65_536i64, VerticalBudget::tall_80(), 80usize),
        (2_097_152i64, VerticalBudget::orbis_radial_191(), 191usize),
    ] {
        let mut realization = Realization::orbis_mega(circ);
        realization.vertical = vertical;
        realization.so3_orientation = report.so3_orientation;
        let mut proj =
            WorldProjection::new(realization, reloaded.body_params.radius_m).expect("projection");
        proj.set_seam_band_width(32).expect("seam band width");
        let s = proj.face_size();

        let full_eval =
            MaterialEvaluator::new(Arc::clone(&reloaded), proj.clone()).expect("full evaluator");
        let slim_eval =
            MaterialEvaluator::new(Arc::clone(&slim_model), proj.clone()).expect("slim evaluator");

        let (land_chunk, ocean_chunk) = find_land_and_ocean_chunks(&full_eval);
        // Seam-band chunk inside the north glued void tile along the +X top edge (distance <= 16).
        let seam_chunk = ((s + 16) / 16, (s - 16) / 16);
        let seam_cell = proj
            .canonicalize(seam_chunk.0 * 16, seam_chunk.1 * 16)
            .expect("seam-band block must resolve through glue isometry");
        assert!(
            seam_cell.band_distance > 0 && seam_cell.band_distance <= 32,
            "expected seam band cell, got distance {}",
            seam_cell.band_distance
        );

        let mut saw_empty = false;
        let mut saw_single = false;
        let mut saw_mixed = false;
        for (kind, (cx, cz)) in [
            ("land", land_chunk),
            ("ocean", ocean_chunk),
            ("seam_band", seam_chunk),
        ] {
            for (ov_label, overlay) in [("base", None), ("live", Some(live_snap.as_ref()))] {
                let tag = format!("circ={circ} sec={section_count} {kind} ({cx},{cz}) {ov_label}");
                let reference = full_eval
                    .compile_chunk_sections_reference(cx, cz, overlay)
                    .expect("reference compile");
                let accelerated = full_eval
                    .compile_chunk_sections(cx, cz, overlay)
                    .expect("accelerated compile");
                compare_chunk_zero_mismatch(&reference, &accelerated, section_count, &tag);
                if overlay.is_none() {
                    let slim_chunk = slim_eval
                        .compile_chunk_sections(cx, cz, None)
                        .expect("slim compile");
                    compare_full_vs_slim_chunk(&accelerated, &slim_chunk, section_count, &tag);
                }
                for sec in &accelerated.sections {
                    match sec.content {
                        SectionContent::EmptyAir => saw_empty = true,
                        SectionContent::SingleValue(_) => saw_single = true,
                        SectionContent::Mixed(_) => saw_mixed = true,
                    }
                }
            }
        }
        assert!(
            saw_empty && saw_single && saw_mixed,
            "circ={circ} must exercise EmptyAir, SingleValue, and Mixed sections"
        );
        chunks_by_size.push(SizeChunks {
            circ,
            vertical,
            section_count,
            land_chunk,
            ocean_chunk,
        });
    }
    eprintln!(
        "[e2e 4/5] Gate #6 zero-mismatch verified across 64k (80-sec) and 2M+ (191-sec) land/ocean/seam-band chunks in {:.2}s",
        t_gate6.elapsed().as_secs_f64()
    );

    // -----------------------------------------------------------------------------------------
    // 5. MNC1 encoding + Real Java `ChunkColumnCodecSelfTest --verify-mnc1` at 64k & 2M+
    // -----------------------------------------------------------------------------------------
    let t_java = Instant::now();
    let neoforge_src = find_mic_native_neoforge_src();
    let java_build = scratch.0.join("java-classes");
    fs::create_dir_all(&java_build).unwrap();
    let bridge_main =
        neoforge_src.join("main/java/com/minecraftindustrialcomplex/micnative/bridge");
    run_cmd(
        Command::new("javac")
            .arg("-d")
            .arg(&java_build)
            .arg(bridge_main.join("ChunkColumnCodec.java"))
            .arg(bridge_main.join("RegistryTableCodec.java"))
            .arg(neoforge_src.join(
                "test/java/com/minecraftindustrialcomplex/micnative/bridge/ChunkColumnCodecSelfTest.java",
            )),
    );

    let (blocks, biomes, bindings) = build_palette(&reloaded);
    let palette = PinnedPalette::from_registries(&reloaded, 1, &blocks, &biomes, &bindings)
        .expect("build pinned palette for coupled catalog");
    let registry = PlanetRegistry::new(64 << 20);

    for (
        gen_idx,
        SizeChunks {
            circ,
            vertical,
            section_count,
            land_chunk,
            ocean_chunk,
        },
    ) in chunks_by_size.into_iter().enumerate()
    {
        let mut realization = Realization::orbis_mega(circ);
        realization.vertical = vertical;
        realization.so3_orientation = report.so3_orientation;
        let proj =
            WorldProjection::new(realization, reloaded.body_params.radius_m).expect("projection");

        let engine = LiveDynamicsEngine::new(
            coupled_baseline.clone(),
            vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()],
        )
        .expect("registry live engine");
        let key = PlanetGenerationKey::new("m7-e2e", format!("orbis-{circ}"), gen_idx as u64 + 1);
        registry
            .register_planet(key.clone(), Arc::clone(&reloaded), proj, engine)
            .expect("register coupled planet");
        registry
            .push_overlay_command(
                &key,
                LiveCommand::new(
                    1,
                    0,
                    "m7.e2e",
                    LiveAction::PointRelease {
                        pos_unit: volcano_pos,
                        tracer: "volcanic_ash".into(),
                        mass_kg: 1.0e10,
                    },
                ),
            )
            .expect("queue live ash command");
        let tick = registry
            .step_overlay(&key, 2)
            .expect("advance overlay 2 days");
        assert_eq!(tick, 2);
        let view = registry.acquire_view(&key).expect("acquire leased view");
        assert_eq!(view.pin.planet_id, source_id);
        assert_eq!(view.pin.overlay_epoch, 2);

        for (label, (cx, cz)) in [("land", land_chunk), ("ocean", ocean_chunk)] {
            let frame =
                encode_chunk_mnc1(&view, &palette, cx, cz).expect("encode coupled MNC1 frame");
            let decoded = decode_chunk_column(&frame).expect("Rust decode MNC1 frame");
            assert_eq!(decoded.header.section_count as usize, section_count);
            assert_eq!(decoded.header.min_section_y, (vertical.min_y / 16) as i16);
            assert_eq!(decoded.header.chunk_x, cx as i32);
            assert_eq!(decoded.header.chunk_z, cz as i32);
            assert_eq!(decoded.header.planet_tick, view.pin.overlay_epoch);
            assert_eq!(decoded.sections.len(), section_count);
            assert_eq!(decoded.sections.last().unwrap().0, DecodedSection::EmptyAir);
            assert_eq!(
                decoded.sections[0].0,
                DecodedSection::SingleValue(blocks.id_of("deeptime:inner_core").unwrap())
            );
            for deep_name in [
                "deeptime:mantle",
                "deeptime:outer_core",
                "deeptime:inner_core",
            ] {
                let single = DecodedSection::SingleValue(blocks.id_of(deep_name).unwrap());
                assert!(
                    decoded.sections.iter().any(|s| s.0 == single),
                    "circ={circ} {label}: {deep_name} section not compacted"
                );
            }

            let frame_path = scratch.0.join(format!("coupled-{circ}-{label}.mnc1"));
            fs::write(&frame_path, &frame).unwrap();
            let java_out = run_cmd(
                Command::new("java")
                    .arg("-cp")
                    .arg(&java_build)
                    .arg("com.minecraftindustrialcomplex.micnative.bridge.ChunkColumnCodecSelfTest")
                    .arg("--verify-mnc1")
                    .arg(&frame_path)
                    .arg(section_count.to_string())
                    .arg("-"),
            );
            let json: serde_json::Value =
                serde_json::from_slice(&java_out.stdout).expect("parse Java verify JSON");
            assert_eq!(json["sectionCount"], section_count);
            assert_eq!(json["minSectionY"], vertical.min_y / 16);
            assert_eq!(json["chunkX"], cx);
            assert_eq!(json["chunkZ"], cz);
            assert_eq!(json["planetTick"], view.pin.overlay_epoch);
            assert_eq!(json["frameSha256"], ContentHash::of_bytes(&frame).to_hex());

            let empty_count = decoded
                .sections
                .iter()
                .filter(|s| s.0 == DecodedSection::EmptyAir)
                .count();
            let single_count = decoded
                .sections
                .iter()
                .filter(|s| matches!(s.0, DecodedSection::SingleValue(_)))
                .count();
            let paletted_count = decoded
                .sections
                .iter()
                .filter(|s| matches!(s.0, DecodedSection::Paletted { .. }))
                .count();
            assert_eq!(json["emptyAir"], empty_count);
            assert_eq!(json["singleValue"], single_count);
            assert_eq!(json["paletted"], paletted_count);
            assert!(
                paletted_count > 0,
                "real terrain must emit paletted sections"
            );

            // Independent per-column evaluator check of both MNC1 heightmaps.
            let mut surface_bytes = Vec::with_capacity(256 * 2);
            let mut ocean_bytes = Vec::with_capacity(256 * 2);
            for z in 0..16 {
                for x in 0..16 {
                    let col = view
                        .evaluator
                        .evaluate_column_with_overlay(16 * cx + x, 16 * cz + z, Some(&view.overlay))
                        .expect("evaluate column with overlay");
                    surface_bytes
                        .extend_from_slice(&i16::try_from(col.surface_y).unwrap().to_le_bytes());
                    ocean_bytes.extend_from_slice(
                        &i16::try_from(col.base.ocean_floor_y).unwrap().to_le_bytes(),
                    );
                }
            }
            if label == "ocean" {
                assert_ne!(
                    surface_bytes, ocean_bytes,
                    "ocean chunk must have distinct surface_y and ocean_floor_y heightmaps"
                );
            }
            assert_eq!(
                json["surfaceYSha256"],
                ContentHash::of_bytes(&surface_bytes).to_hex()
            );
            assert_eq!(
                json["oceanFloorYSha256"],
                ContentHash::of_bytes(&ocean_bytes).to_hex()
            );
            eprintln!(
                "Java MNC1 OK [circ={circ} {section_count}-sec {label} ({cx},{cz})]: {} bytes, empty={empty_count} single={single_count} paletted={paletted_count}",
                frame.len()
            );
        }
    }
    eprintln!(
        "[e2e 5/5] Java ChunkColumnCodecSelfTest verified all 4 real coupled MNC1 frames in {:.2}s (total {:.2}s).",
        t_java.elapsed().as_secs_f64(),
        t_total.elapsed().as_secs_f64()
    );
}
