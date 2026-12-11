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
            optional_rocks: BTreeMap::new(),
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
            ore_block: None,
            ore_blocks: BTreeMap::new(),
            biomes: BTreeMap::new(),
            surface_grass: None,
            surface_dirt: None,
            surface_sand: None,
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

/// Error edges of the published C service tables: NULL and misaligned outputs,
/// zero budgets, forged, released and double-released leases, closed registries,
/// wrong timekeepers, out-of-range indices and depths, and extreme x coordinates.
#[test]
fn service_tables_reject_invalid_handles_and_arguments() {
    use services::{Address, DYNAMICS, INTERIOR, Interior, PLANET, PROJECTION, Pin, SITES, Site};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    const OK: u32 = ErrorCode::Ok as u32;
    const INVALID: u32 = ErrorCode::InvalidConfig as u32;
    const UNKNOWN: u32 = ErrorCode::UnknownPlanet as u32;

    let mut id = 0u64;
    unsafe {
        assert_eq!((PLANET.create_registry)(0, &mut id), INVALID, "zero budget");
        assert_eq!((PLANET.create_registry)(32 << 20, null_mut()), INVALID);
        let mut storage = [0u64; 2];
        let misaligned = storage.as_mut_ptr().cast::<u8>().add(4).cast::<u64>();
        assert_eq!((PLANET.create_registry)(32 << 20, misaligned), INVALID);
        assert_eq!(storage, [0, 0]);
        assert_eq!((PLANET.create_registry)(32 << 20, &mut id), OK);
    }
    let mut a = Address {
        registry: id,
        save: c"save".as_ptr(),
        dimension: c"dim".as_ptr(),
        generation: 1,
    };
    let key = PlanetGenerationKey::new("save", "dim", 1);
    let timekeeper = setup(
        &host::get(id).unwrap(),
        &key,
        1,
        Realization::cylindrical_dev(65_536),
    )
    .unwrap();

    let mut lease: *const c_void = null();
    unsafe {
        assert_eq!((PLANET.acquire)(a, null_mut()), INVALID);
        a.save = null();
        assert_eq!((PLANET.acquire)(a, &mut lease), INVALID, "null save string");
        a.save = c"save".as_ptr();
        a.generation = 2;
        assert_eq!((PLANET.acquire)(a, &mut lease), UNKNOWN);
        a.generation = 1;
        assert!(lease.is_null(), "a failed acquire wrote its output");
        assert_eq!((PLANET.acquire)(a, &mut lease), OK);
        assert!(!lease.is_null());

        // Leases are tokens: NULL, forged and released values fail explicitly.
        let mut pin: Pin = std::mem::zeroed();
        assert_eq!((PLANET.pin)(null(), &mut pin), INVALID);
        assert_eq!(
            (PLANET.pin)(std::ptr::without_provenance(usize::MAX), &mut pin),
            INVALID
        );
        assert_eq!((PLANET.pin)(lease, null_mut()), INVALID);
        assert_eq!((PLANET.release)(null()), INVALID);

        // Extreme x wraps around the circumference instead of overflowing.
        let mut dir = [f64::NAN; 3];
        assert_eq!(
            (PROJECTION.block_to_sphere)(lease, i64::MIN, 0, &mut dir),
            OK
        );
        let mut same = [f64::NAN; 3];
        assert_eq!((PROJECTION.block_to_sphere)(lease, 0, 0, &mut same), OK);
        assert_eq!(dir, same);
        let mut bounds = [f32::NAN; 2];
        assert_eq!(
            (PROJECTION.surface_bounds)(lease, 4, 0.5, 0.5, 0.5, 0.5, null_mut()),
            INVALID
        );
        assert_eq!(
            (PROJECTION.surface_bounds)(lease, 4, 0.5, 0.5, 0.5, 0.5, &mut bounds),
            OK
        );
        assert!(bounds[0] <= bounds[1]);

        let mut sample: Interior = std::mem::zeroed();
        sample.layer = u32::MAX;
        for depth in [-1., f64::NAN, f64::INFINITY, 1e9] {
            assert_eq!(
                (INTERIOR.sample)(lease, 0, 0, depth, &mut sample),
                INVALID,
                "{depth}"
            );
        }
        assert_eq!(sample.layer, u32::MAX, "a rejected sample wrote its output");
        assert_eq!(
            (INTERIOR.sample)(lease, i64::MIN, 0, 1000., &mut sample),
            OK
        );
        assert_eq!(sample.layer, 0, "crust");

        let mut count = usize::MAX;
        let mut site: Site = std::mem::zeroed();
        assert_eq!((SITES.count)(lease, &mut count), OK);
        assert_eq!((SITES.get)(lease, count, &mut site), INVALID);

        // Clock ownership, command parsing and a closed registry.
        let mut epoch = u64::MAX;
        assert_eq!(
            (DYNAMICS.advance)(a, timekeeper + 1, 0, 1, &mut epoch),
            INVALID
        );
        assert_eq!(
            (DYNAMICS.advance)(a, timekeeper, 1, 1, &mut epoch),
            INVALID,
            "stale day"
        );
        assert_eq!(epoch, u64::MAX);
        assert_eq!((DYNAMICS.command_json)(a, null()), INVALID);
        assert_eq!((DYNAMICS.command_json)(a, c"{\"seq\":".as_ptr()), INVALID);
        assert_eq!((PLANET.close_registry)(id), OK);
        assert_eq!((PLANET.close_registry)(id), UNKNOWN, "double close");
        assert_eq!((DYNAMICS.advance)(a, timekeeper, 0, 1, &mut epoch), UNKNOWN);

        // The lease outlives its registry, then fails explicitly once released.
        assert_eq!((PLANET.pin)(lease, &mut pin), OK);
        assert_eq!(pin.base_epoch, 1);
        assert_eq!((PLANET.release)(lease), OK);
        assert_eq!((PLANET.release)(lease), INVALID, "double release");
        assert_eq!((PLANET.pin)(lease, &mut pin), INVALID, "use after release");
        assert_eq!(
            (SITES.count)(lease, &mut count),
            INVALID,
            "use after release"
        );
    }
}

#[test]
fn concurrent_readers_survive_a_racing_release() {
    use services::{PLANET, PROJECTION};
    use std::ffi::c_void;
    let id = host::create(32 << 20).unwrap();
    let key = PlanetGenerationKey::new("race", "dim", 1);
    setup(
        &host::get(id).unwrap(),
        &key,
        1,
        Realization::cylindrical_dev(65_536),
    )
    .unwrap();
    let a = services::Address {
        registry: id,
        save: c"race".as_ptr(),
        dimension: c"dim".as_ptr(),
        generation: 1,
    };
    let mut lease: *const c_void = std::ptr::null();
    assert_eq!(unsafe { (PLANET.acquire)(a, &mut lease) }, 0);
    let token = lease.addr();
    let codes = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(move || {
                    let lease = std::ptr::without_provenance::<c_void>(token);
                    let mut dir = [0.; 3];
                    (0..200)
                        .map(|x| unsafe { (PROJECTION.block_to_sphere)(lease, x, 0, &mut dir) })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        assert_eq!((PLANET.release)(lease), 0);
        readers
            .into_iter()
            .flat_map(|r| r.join().unwrap())
            .collect::<Vec<_>>()
    });
    // Each read either finished on the live view or saw the release explicitly.
    assert!(
        codes
            .iter()
            .all(|&c| c == 0 || c == ErrorCode::InvalidConfig as u32)
    );
    assert_eq!((PLANET.release)(lease), ErrorCode::InvalidConfig as u32);
    host::close(id).unwrap();
}

#[test]
fn maximal_budget_admits_and_advances_a_generation() {
    let r = PlanetRegistry::new(usize::MAX);
    let k = PlanetGenerationKey::new("save", "dim", 9);
    setup(&r, &k, 1, Realization::cylindrical_dev(65_536)).unwrap();
    // A cap of usize::MAX still has to account every pinned byte exactly.
    assert_eq!(r.step_overlay(&k, 1).unwrap(), 1);
}

/// The 3.1 site queries and the climate table over a lease of the process specimen: deposits
/// of both kinds, landforms, rich metadata, JSON with an explicit short-buffer contract, and
/// climate at a block.
#[test]
fn sites_and_climate_tables_cover_bodies_landforms_and_blocks() {
    use services::{
        CLIMATE, CLIMATE_KOPPEN_KNOWN, Climate, PLANET, SITE_DEPOSITS, SITE_LANDFORMS, SITES, Site,
        SiteInfo,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    const OK: u32 = ErrorCode::Ok as u32;
    const INVALID: u32 = ErrorCode::InvalidConfig as u32;
    const SHORT: u32 = ErrorCode::ResourceBudgetExceeded as u32;

    let mut id = 0u64;
    unsafe {
        assert_eq!((PLANET.create_registry)(64 << 20, &mut id), OK);
    }
    let a = services::Address {
        registry: id,
        save: c"w1c".as_ptr(),
        dimension: c"process".as_ptr(),
        generation: 1,
    };
    let key = PlanetGenerationKey::new("w1c", "process", 1);
    let model = Arc::new(deeptime_synth::v3::process_specimen().unwrap());
    let mut realization = Realization::orbis_mega(2_097_152);
    realization.vertical = VerticalBudget::orbis_radial_191();
    let projection = WorldProjection::new(realization, model.body_params.radius_m).unwrap();
    let baseline = LiveBaseline::idealized_earthlike(
        LiveGridSpec::new(32).unwrap(),
        model.compute_planet_id(),
    )
    .unwrap();
    let engine = LiveDynamicsEngine::new(baseline, vec![TracerSpec::fallout_cs137()]).unwrap();
    host::get(id)
        .unwrap()
        .register_planet(key, model.clone(), projection.clone(), engine)
        .unwrap();

    let mut lease: *const c_void = null();
    unsafe {
        assert_eq!((PLANET.acquire)(a, &mut lease), OK);
        let mut count = 0usize;
        assert_eq!((SITES.count)(lease, &mut count), OK);
        // One legacy anchored ore record plus four engine mineral bodies.
        assert_eq!(count, 5);
        let mut site: Site = std::mem::zeroed();
        assert_eq!((SITES.get)(lease, count - 1, &mut site), OK);
        assert_eq!((SITES.get)(lease, count, &mut site), INVALID);
        let mut landforms = 0usize;
        assert_eq!(
            (SITES.count_filtered)(lease, SITE_LANDFORMS, &mut landforms),
            OK
        );
        assert_eq!(landforms, 5);
        let mut all = 0usize;
        assert_eq!(
            (SITES.count_filtered)(lease, SITE_DEPOSITS | SITE_LANDFORMS, &mut all),
            OK
        );
        assert_eq!(all, count + landforms);
        assert_eq!((SITES.count_filtered)(lease, 0, &mut all), INVALID);
        assert_eq!((SITES.count_filtered)(lease, 4, &mut all), INVALID);

        let mut commodities = std::collections::BTreeSet::new();
        for i in 0..count {
            let mut info: SiteInfo = std::mem::zeroed();
            assert_eq!((SITES.get_info)(lease, SITE_DEPOSITS, i, &mut info), OK);
            assert_eq!(info.category, SITE_DEPOSITS as u16);
            if info.kind_id == 0x0005_0001 {
                assert!(info.grade > 0.0 && info.commodity != 0);
                commodities.insert(info.commodity);
            }
        }
        for name in ["copper", "iron", "gold", "coal"] {
            let c = deeptime_synth::v3::OreCommodity::from_name(name).unwrap();
            assert!(commodities.contains(&c.code()), "{name} site");
        }
        let mut info: SiteInfo = std::mem::zeroed();
        assert_eq!(
            (SITES.get_info)(lease, SITE_DEPOSITS | SITE_LANDFORMS, count, &mut info),
            OK
        );
        assert_eq!(info.category, SITE_LANDFORMS as u16);

        // JSON: a short buffer reports the needed length and writes nothing else.
        let mut len = 0usize;
        let mut tiny = [0x55 as std::ffi::c_char; 4];
        assert_eq!(
            (SITES.get_json)(
                lease,
                SITE_DEPOSITS,
                1,
                tiny.as_mut_ptr(),
                tiny.len(),
                &mut len
            ),
            SHORT
        );
        assert!(len > 4);
        assert!(tiny.iter().all(|&c| c == 0x55));
        let mut buf = vec![0 as std::ffi::c_char; len + 1];
        let mut len2 = 0usize;
        assert_eq!(
            (SITES.get_json)(
                lease,
                SITE_DEPOSITS,
                1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut len2
            ),
            OK
        );
        assert_eq!(len, len2);
        let text = std::ffi::CStr::from_ptr(buf.as_ptr()).to_str().unwrap();
        let json: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(json["category"], "deposit");
        assert!(json["products"].is_array());
        assert_eq!(
            (SITES.get_json)(lease, SITE_DEPOSITS, 1, null_mut(), 0, null_mut()),
            INVALID
        );

        // Climate at a land block above the porphyry body, and the budget check.
        let (bx, bz) = projection.dir_to_block(deeptime_synth::v3::math::unit3(
            deeptime_synth::v3::fixtures::PROCESS_PORPHYRY_DIR,
        ));
        let mut c: Climate = std::mem::zeroed();
        assert_eq!((CLIMATE.sample)(lease, bx, 300, bz, &mut c), OK);
        assert!(c.temp_k.is_finite() && c.surface_temp_k >= c.temp_k);
        assert!(c.flags & CLIMATE_KOPPEN_KNOWN != 0);
        assert!(c.precip_mm_yr > 0.0);
        let total: f32 = c.monthly_precip_mm.iter().sum();
        assert!((total - c.precip_mm_yr).abs() < 1e-2 * c.precip_mm_yr);
        assert_eq!((CLIMATE.sample)(lease, bx, 5_000, bz, &mut c), INVALID);
        assert_eq!((CLIMATE.sample)(lease, bx, 300, bz, null_mut()), INVALID);
        assert_eq!((PLANET.release)(lease), OK);
        assert_eq!((PLANET.close_registry)(id), OK);
    }
}

#[test]
fn orbis_tall_16k_and_small_512_mnc1_roundtrip() {
    use deeptime_model::{DepthMode, ProjectionKind, ScalePolicy};

    let model = Arc::new(deeptime_synth::v3::process_specimen().unwrap());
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
        "mc:ore",
    ] {
        blocks.intern(name).unwrap();
    }
    let mut biomes = RegistryTable::new(KIND_BIOME);
    biomes.insert(0, "mc:plains").unwrap();
    biomes.insert(1, "mc:ocean").unwrap();
    biomes.insert(2, "mc:river").unwrap();
    biomes.insert(3, "mc:desert").unwrap();
    let mut biome_map = BTreeMap::new();
    biome_map.insert("ocean".into(), "mc:ocean".into());
    biome_map.insert("river".into(), "mc:river".into());
    biome_map.insert("hot_desert".into(), "mc:desert".into());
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
        ore_block: Some("mc:ore".into()),
        ore_blocks: BTreeMap::new(),
        biomes: biome_map,
        surface_grass: Some("mc:grass".into()),
        surface_dirt: Some("mc:dirt".into()),
        surface_sand: Some("mc:sand".into()),
    };
    let palette = PinnedPalette::from_registries(&model, 1, &blocks, &biomes, &cfg).unwrap();

    // Test both Orbis's new default playable 16k tall overworld (face_size=4096, height=1024,
    // 64 sections, min_y=-256, chart sea_level_y=319) and compact 512 test scale (height=384).
    let configs = [
        (4096i64, -256i32, 767i32, 319i32, 14.88f64, 30.0f64, 64u16),
        (512i64, -64i32, 319i32, 127i32, 44.6f64, 65.0f64, 24u16),
    ];
    for (face_size, min_y, max_y, sea_y, land_m, ocean_m, expected_sections) in configs {
        let realization = Realization {
            realization_version: Realization::CURRENT_VERSION,
            projection: ProjectionKind::CubeCrossNet,
            circumference_units: face_size * 4,
            so3_orientation: [0.0, 0.0, 0.0, 1.0],
            vertical: VerticalBudget {
                min_y,
                max_y,
                sea_level_y: sea_y,
                land_m_per_unit: land_m,
                ocean_m_per_unit: ocean_m,
                depth_mode: DepthMode::SingleRadialColumn,
            },
            scale_policy: ScalePolicy::default(),
            max_lod_level: 14,
        };
        let proj = WorldProjection::new(realization, model.body_params.radius_m).unwrap();
        let baseline = LiveBaseline::idealized_earthlike(
            LiveGridSpec::new(16).unwrap(),
            model.compute_planet_id(),
        )
        .unwrap();
        let live = LiveDynamicsEngine::new(baseline, Vec::new()).unwrap();
        let registry = PlanetRegistry::new(64 << 20);
        let key = PlanetGenerationKey::new("orbis", "dim", face_size as u64);
        registry
            .register_planet(key.clone(), model.clone(), proj.clone(), live)
            .unwrap();
        let view = registry.acquire_view(&key).unwrap();
        let (bx, bz) = proj.dir_to_block(deeptime_synth::v3::math::unit3(
            deeptime_synth::v3::fixtures::PROCESS_PORPHYRY_DIR,
        ));
        let bytes = encode_chunk_mnc1(&view, &palette, bx.div_euclid(16), bz.div_euclid(16))
            .unwrap();
        let decoded = decode_chunk_column(&bytes).unwrap();
        assert_eq!(decoded.sections.len(), expected_sections as usize);
        assert_eq!(decoded.header.min_section_y, (min_y / 16) as i16);
        assert!(
            decoded
                .sections
                .iter()
                .any(|s| s.0 == DecodedSection::EmptyAir),
            "sky sections must compact to EmptyAir"
        );
    }
}

#[test]
fn register_planet_loads_planet_client_archive_with_read_model_overlay() {
    use deeptime_format::v3::{ContainerProfile, ContainerStore};
    use deeptime_model::{
        AdvectionRule, DepthMode, DiffSemantics, FieldDType, FieldDesc, FieldId, FrameClass,
        ProjectionKind, ScalePolicy, SplitMergeRule,
    };

    // Simulate a pack-client archive: wind fields remain registered in field_catalog while their
    // DenseFieldPlanes are stripped from fields, keeping only synthesis planes.
    let mut model = deeptime_synth::v3::process_specimen().unwrap();
    for (id, name) in [
        (7001u32, "climate.wind_east_m_s"),
        (7002u32, "climate.wind_north_m_s"),
    ] {
        if model.field_catalog.get_by_name(name).is_err() {
            model
                .field_catalog
                .register(FieldDesc {
                    id: FieldId(id),
                    name: name.to_string(),
                    dtype: FieldDType::F32,
                    si_unit: "m/s".to_string(),
                    frame: FrameClass::Derived,
                    advection: AdvectionRule::None,
                    split_merge: SplitMergeRule::NotApplicable,
                    diff: DiffSemantics::ContinuousSubtract,
                    owner_stage: "climate".to_string(),
                })
                .unwrap();
        }
    }

    let tmp = std::env::temp_dir().join(format!(
        "deeptime-planet-client-register-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let store = ContainerStore::create(&tmp).unwrap();
    store
        .save_read_model(ContainerProfile::PlanetClient, &model)
        .unwrap();

    let reg_id = host::create(128 << 20).unwrap();
    let key = PlanetGenerationKey::new("orbis-client-test", "overworld", 1);
    let realization = Realization {
        realization_version: Realization::CURRENT_VERSION,
        projection: ProjectionKind::CubeCrossNet,
        circumference_units: 4096 * 4,
        so3_orientation: [0.0, 0.0, 0.0, 1.0],
        vertical: VerticalBudget {
            min_y: -256,
            max_y: 767,
            sea_level_y: 319,
            land_m_per_unit: 14.88,
            ocean_m_per_unit: 30.0,
            depth_mode: DepthMode::SingleRadialColumn,
        },
        scale_policy: ScalePolicy::default(),
        max_lod_level: 14,
    };
    let load_cfg = serde_json::json!({
        "archive": tmp,
        "epoch": model.epoch,
        "realization": realization,
        "overlay": {
            "source": "read_model",
            "resolution": 16,
            "tracers": []
        }
    })
    .to_string();

    let token = host::register(reg_id, key.clone(), &load_cfg).unwrap();
    assert!(token > 0);
    let view = host::get(reg_id).unwrap().acquire_view(&key).unwrap();
    assert_eq!(view.pin.base_epoch, model.epoch);
    host::close(reg_id).unwrap();
    let _ = fs::remove_dir_all(&tmp);
}
