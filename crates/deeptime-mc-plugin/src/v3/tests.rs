// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_live::{
    LiveAction, LiveBaseline, LiveCommand, LiveDynamicsEngine, LiveGridSpec, TracerSpec,
};
use deeptime_model::{ContentHash, ErrorCode, Realization, VerticalBudget};
use deeptime_synth::v3::{WorldProjection, two_age_specimen};
use mic_native_bridge::{
    DecodedSection, KIND_BIOME, KIND_BLOCK_STATE, RegistryTable, decode_chunk_column,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::Arc,
};

fn setup(
    r: &PlanetRegistry,
    key: &PlanetGenerationKey,
    epoch: u64,
    realization: Realization,
) -> deeptime_model::DeepTimeResult<u64> {
    let model = Arc::new(two_age_specimen(epoch)?);
    let projection = WorldProjection::new(realization, model.body_params.radius_m)?;
    // This fixture publishes no precipitation plane. Its live weather is an explicit
    // test input, paired with the real specimen by its full content hash.
    let baseline =
        LiveBaseline::idealized_earthlike(LiveGridSpec::new(32)?, model.compute_planet_id())?;
    let engine = LiveDynamicsEngine::new(baseline, vec![TracerSpec::fallout_cs137()])?;
    r.register_planet(key.clone(), model, projection, engine)
}

#[test]
fn interleaved_generations_preserve_views_and_single_timekeeper() {
    let r = PlanetRegistry::new(32 << 20);
    let a = PlanetGenerationKey::new("save", "orbis:home", 1);
    let b = PlanetGenerationKey::new("save", "orbis:home", 2);
    let other = PlanetGenerationKey::new("other-save", "orbis:home", 1);
    let realization = Realization::cylindrical_dev(65_536);
    let timekeeper = setup(&r, &a, 1, realization.clone()).unwrap();
    setup(&r, &other, 2, realization.clone()).unwrap();
    let old = r.acquire_view(&a).unwrap();
    let before = deeptime_live::export_cubemap(&old.overlay).unwrap();
    r.push_overlay_command(
        &a,
        LiveCommand::new(
            1,
            0,
            "test",
            LiveAction::SolarFluxMultiplier { factor: 0.9 },
        ),
    )
    .unwrap();
    assert_eq!(r.advance(&a, Some((timekeeper, 0)), 1).unwrap(), 1);
    assert_eq!(
        r.advance(&a, Some((timekeeper, 0)), 1).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    let next = r.acquire_view(&a).unwrap();
    assert!(Arc::ptr_eq(&old.model, &next.model));
    assert!(Arc::ptr_eq(&old.evaluator, &next.evaluator));
    assert!(!Arc::ptr_eq(&old.overlay, &next.overlay));
    assert_eq!(next.overlay.applied_cmd_seq, 1);
    assert_eq!(r.acquire_view(&other).unwrap().overlay.elapsed_days, 0);
    let bytes = next.overlay.approx_bytes();
    assert!(bytes + next.rollback_bytes < 1_000_000);
    eprintln!(
        "daily publication: {bytes} field bytes, {} rollback bytes, identical base and evaluator Arc",
        next.rollback_bytes
    );
    r.unload_planet(&a).unwrap();
    assert_eq!(r.lifecycle(&a).unwrap(), Lifecycle::Unloaded);
    assert_eq!(
        r.acquire_view(&a).err().unwrap().code,
        ErrorCode::UnknownPlanet
    );
    assert_eq!(
        r.step_overlay(&a, 1).unwrap_err().code,
        ErrorCode::UnknownPlanet
    );
    setup(&r, &b, 2, realization).unwrap();
    r.step_overlay(&b, 2).unwrap();
    let current = r.acquire_view(&b).unwrap();
    assert_eq!(current.pin.base_epoch, 2);
    assert_eq!(current.pin.overlay_epoch, 2);
    assert_ne!(current.pin.planet_id, old.pin.planet_id);
    assert_eq!(old.pin.planet_id, old.model.compute_planet_id());
    assert_eq!(old.pin.overlay_epoch, 0);
    assert_eq!(before, deeptime_live::export_cubemap(&old.overlay).unwrap());
}

#[test]
fn rejects_over_budget_before_commit() {
    let r = PlanetRegistry::new(1);
    let key = PlanetGenerationKey::new("save", "dim", 1);
    assert_eq!(
        setup(&r, &key, 1, Realization::cylindrical_dev(65536))
            .unwrap_err()
            .code,
        ErrorCode::ResourceBudgetExceeded
    );
    assert_eq!(
        r.acquire_view(&key).err().unwrap().code,
        ErrorCode::UnknownPlanet
    );
}

#[test]
fn unloading_during_registration_cannot_resurrect_a_generation() {
    use std::sync::Barrier;
    let r = PlanetRegistry::new(32 << 20);
    let key = PlanetGenerationKey::new("save", "orbis", 1);
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        let registration = scope.spawn(|| {
            r.register_with(key.clone(), || {
                barrier.wait();
                barrier.wait();
                Err(deeptime_model::DeepTimeError::cancelled(
                    "test loader stopped",
                ))
            })
        });
        barrier.wait();
        assert_eq!(r.lifecycle(&key).unwrap(), Lifecycle::Generating);
        r.unload_planet(&key).unwrap();
        barrier.wait();
        assert_eq!(
            registration.join().unwrap().unwrap_err().code,
            ErrorCode::UnknownPlanet
        );
    });
    assert_eq!(r.lifecycle(&key).unwrap(), Lifecycle::Unloaded);
}

#[test]
fn held_snapshots_are_charged_and_release_their_budget_on_drop() {
    let r = PlanetRegistry::new(8 << 20);
    let k = PlanetGenerationKey::new("save", "dim", 4);
    setup(&r, &k, 1, Realization::cylindrical_dev(65_536)).unwrap();
    let mut held = Vec::new();
    loop {
        let old = r.acquire_view(&k).unwrap();
        let day = old.overlay.elapsed_days;
        held.push(old);
        match r.step_overlay(&k, 1) {
            Err(e) => {
                assert_eq!(e.code, ErrorCode::ResourceBudgetExceeded);
                assert_eq!(r.acquire_view(&k).unwrap().overlay.elapsed_days, day);
                drop(held);
                assert_eq!(r.step_overlay(&k, 1).unwrap(), day + 1);
                break;
            }
            Ok(_) => assert!(held.len() < 64, "uncharged historical overlays"),
        }
    }
}

#[test]
fn encodes_a_datapack_vertical_budget_and_rejects_unrepresentable_chunk_x() {
    let r = PlanetRegistry::new(32 << 20);
    let k = PlanetGenerationKey::new("save", "compact", 1);
    let mut realization = Realization::cylindrical_dev(65536);
    realization.vertical.min_y = -64;
    realization.vertical.max_y = 207;
    setup(&r, &k, 1, realization).unwrap();
    let v = r.acquire_view(&k).unwrap();
    let (blocks, biomes, mut bindings) = mappings();
    bindings.default_rock = Some("basement".into());
    let p = PinnedPalette::from_registries(&v.model, 5, &blocks, &biomes, &bindings).unwrap();
    let f = encode_chunk_mnc1(&v, &p, 0, 0).unwrap();
    let chunk = decode_chunk_column(&f).unwrap();
    assert_eq!(chunk.header.min_section_y, -4);
    assert_eq!(chunk.sections.len(), 17);
    assert_eq!(
        encode_chunk_mnc1(&v, &p, i64::MAX, 0).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
}

fn mappings() -> (RegistryTable, RegistryTable, PaletteBindings) {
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
    ] {
        blocks.intern(name).unwrap();
    }
    let mut biomes = RegistryTable::new(KIND_BIOME);
    biomes.insert(37, "test:biome").unwrap();
    (
        blocks,
        biomes,
        PaletteBindings {
            rocks: BTreeMap::new(),
            default_rock: None,
            air: "air".into(),
            water: "water".into(),
            ice: "ice".into(),
            snow: "snow".into(),
            basement: "basement".into(),
            mantle: "mantle".into(),
            outer_core_liquid: "outer_core".into(),
            inner_core_solid: "inner_core".into(),
            biome: "test:biome".into(),
        },
    )
}

#[test]
fn palettes_require_explicit_mappings_and_hold_old_generation() {
    let r = PlanetRegistry::new(32 << 20);
    let key = PlanetGenerationKey::new("save", "dim", 1);
    setup(&r, &key, 1, Realization::cylindrical_dev(65536)).unwrap();
    let model = r.acquire_view(&key).unwrap().model;
    let (blocks, biomes, mut config) = mappings();
    assert_eq!(
        PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &config)
            .unwrap_err()
            .code,
        ErrorCode::UnknownMaterial
    );
    config.default_rock = Some("basement".into());
    let palette = |n| PinnedPalette::from_registries(&model, n, &blocks, &biomes, &config).unwrap();
    r.set_palette(&key, palette(1)).unwrap();
    let old = r.acquire_view(&key).unwrap();
    r.set_palette(&key, palette(2)).unwrap();
    assert_eq!(
        r.set_palette(&key, palette(2)).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(old.palette.unwrap().palette_generation, 1);
    assert_eq!(
        r.acquire_view(&key)
            .unwrap()
            .palette
            .unwrap()
            .palette_generation,
        2
    );
}

struct JavaBuild(PathBuf);
impl Drop for JavaBuild {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn verify_native_clients(
    build: &Path,
    v: &LeasedPlanetView,
    blocks: &RegistryTable,
    biomes: &RegistryTable,
    bindings: &PaletteBindings,
    (cx, cz): (i64, i64),
) {
    let archive = build.join("world");
    deeptime_format::v3::ContainerStore::create(&archive)
        .unwrap()
        .save_read_model(deeptime_format::v3::ContainerProfile::Planet, &v.model)
        .unwrap();
    let baseline =
        LiveBaseline::idealized_earthlike(LiveGridSpec::new(32).unwrap(), v.pin.planet_id).unwrap();
    let engine = LiveDynamicsEngine::new(baseline, vec![TracerSpec::fallout_cs137()]).unwrap();
    let checkpoint = build.join("day-zero");
    fs::write(&checkpoint, engine.to_bytes()).unwrap();
    fs::write(
                    build.join("load.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "archive":archive,"epoch":v.pin.base_epoch,"realization":v.evaluator.projection().realization(),
                        "overlay":{"source":"checkpoint","path":checkpoint}
                    }))
                    .unwrap(),
                )
                .unwrap();
    fs::write(
        build.join("bindings.json"),
        serde_json::to_vec(bindings).unwrap(),
    )
    .unwrap();
    fs::write(
        build.join("overlay.dtcm"),
        deeptime_live::export_cubemap(&v.overlay).unwrap(),
    )
    .unwrap();
    for (name, table) in [("blocks.mnr1", blocks), ("biomes.mnr1", biomes)] {
        let mut bytes = vec![0; 65536];
        let len = table.encode(&mut bytes).unwrap();
        fs::write(build.join(name), &bytes[..len]).unwrap();
    }
    let library = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!(
            "{}deeptime_mc_plugin{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
    let probe = run(Command::new("java")
        .arg("-cp")
        .arg(build)
        .arg("com.minecraftindustrialcomplex.deeptime.DeepTimeNative")
        .arg(&library)
        .arg(build)
        .arg(cx.to_string())
        .arg(cz.to_string()));
    eprint!("{}", String::from_utf8_lossy(&probe.stdout));

    // A built mic-native host is optional for the standalone crate. When supplied,
    // a real C process uses that host to load the plugin and look up every descriptor.
    if let Some(host) = std::env::var_os("MIC_NATIVE_TEST_HOST_LIB") {
        let host = Path::new(&host).canonicalize().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let exe = build.join("services-probe");
        run(Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
            .arg(root.join("src/v3/tests/services.c"))
            .arg("-I")
            .arg(root.join("../../../mic-native/include"))
            .arg(&host)
            .arg(format!("-Wl,-rpath,{}", host.parent().unwrap().display()))
            .arg("-o")
            .arg(&exe));
        let probe = run(Command::new(exe)
            .arg(library)
            .arg(fs::read_to_string(build.join("load.json")).unwrap()));
        eprint!("{}", String::from_utf8_lossy(&probe.stdout));
    }
}

#[test]
fn real_java_decodes_two_ages_at_both_world_sizes() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../mic-native/neoforge/src");
    if !source
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .try_exists()
        .unwrap()
    {
        eprintln!("Java interoperability requires the adjacent mic-native checkout");
        return;
    }
    let tmp = std::env::temp_dir().join(format!(
        "deeptime-mnc1-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&tmp).unwrap();
    let build = JavaBuild(tmp);
    let main = source.join("main/java/com/minecraftindustrialcomplex/micnative/bridge");
    run(Command::new("javac")
        .arg("-d").arg(&build.0)
        .arg(main.join("ChunkColumnCodec.java"))
        .arg(main.join("RegistryTableCodec.java"))
        .arg(source.join("test/java/com/minecraftindustrialcomplex/micnative/bridge/ChunkColumnCodecSelfTest.java"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/v3/tests/DeepTimeNative.java")));
    for (width, count, vertical) in [
        (65_536, 80, VerticalBudget::tall_80()),
        (2_097_152, 191, VerticalBudget::orbis_radial_191()),
    ] {
        let mut realization = Realization::orbis_mega(width);
        realization.vertical = vertical;
        for epoch in [1, 2] {
            // Compare a land chunk and an ocean chunk so the two heightmaps
            // cannot be interchanged without failing the Java-side digest check.
            let cx = if epoch == 1 {
                width / 128
            } else {
                3 * width / 128
            };
            let cz = 3 * width / 128;
            let r = PlanetRegistry::new(32 << 20);
            let key = PlanetGenerationKey::new("codec", "orbis", epoch);
            setup(&r, &key, epoch, realization.clone()).unwrap();
            r.step_overlay(&key, epoch as u32).unwrap();
            let v = r.acquire_view(&key).unwrap();
            let (mut blocks, biomes, bindings) = mappings();
            for m in &v.model.material_catalog.materials {
                blocks.intern(&m.key).unwrap();
            }
            let p =
                PinnedPalette::from_registries(&v.model, 1, &blocks, &biomes, &bindings).unwrap();
            let frame = encode_chunk_mnc1(&v, &p, cx, cz).unwrap();
            let decoded = decode_chunk_column(&frame).unwrap();
            assert_eq!(decoded.sections.len(), count);
            assert_eq!(decoded.sections.last().unwrap().0, DecodedSection::EmptyAir);
            for name in ["mantle", "outer_core", "inner_core"] {
                let single = DecodedSection::SingleValue(blocks.id_of(name).unwrap());
                assert!(
                    decoded.sections.iter().any(|s| s.0 == single),
                    "{name} not compacted"
                );
            }
            assert_eq!(
                decoded.sections[0].0,
                DecodedSection::SingleValue(blocks.id_of("inner_core").unwrap())
            );
            let path = build.0.join("chunk.mnc1");
            fs::write(&path, &frame).unwrap();
            if count == 191 && epoch == 1 {
                verify_native_clients(&build.0, &v, &blocks, &biomes, &bindings, (cx, cz));
            }
            let out = run(Command::new("java")
                .arg("-cp")
                .arg(&build.0)
                .arg("com.minecraftindustrialcomplex.micnative.bridge.ChunkColumnCodecSelfTest")
                .arg("--verify-mnc1")
                .arg(path)
                .arg(count.to_string())
                .arg("-"));
            let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(json["sectionCount"], count);
            assert_eq!(json["minSectionY"], vertical.min_y / 16);
            assert_eq!(json["chunkX"], cx);
            assert_eq!(json["chunkZ"], cz);
            assert_eq!(json["planetTick"], v.pin.overlay_epoch);
            assert_eq!(
                json["emptyAir"],
                decoded
                    .sections
                    .iter()
                    .filter(|s| s.0 == DecodedSection::EmptyAir)
                    .count()
            );
            assert_eq!(
                json["singleValue"],
                decoded
                    .sections
                    .iter()
                    .filter(|s| matches!(s.0, DecodedSection::SingleValue(_)))
                    .count()
            );
            let mut heights = Vec::new();
            let mut ocean = Vec::new();
            for z in 0..16 {
                for x in 0..16 {
                    let c = v
                        .evaluator
                        .evaluate_column_with_overlay(16 * cx + x, 16 * cz + z, Some(&v.overlay))
                        .unwrap();
                    heights.extend(i16::try_from(c.surface_y).unwrap().to_le_bytes());
                    ocean.extend(i16::try_from(c.base.ocean_floor_y).unwrap().to_le_bytes());
                }
            }
            if epoch == 2 {
                assert_ne!(heights, ocean);
            }
            assert_eq!(
                json["surfaceYSha256"],
                ContentHash::of_bytes(&heights).to_hex()
            );
            assert_eq!(
                json["oceanFloorYSha256"],
                ContentHash::of_bytes(&ocean).to_hex()
            );
            eprintln!(
                "age {epoch} width {width}: {} {}",
                String::from_utf8_lossy(&out.stderr).trim_end(),
                String::from_utf8_lossy(&out.stdout).trim_end()
            );
        }
    }
}
