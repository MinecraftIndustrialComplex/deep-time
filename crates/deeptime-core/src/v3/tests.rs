// SPDX-License-Identifier: MPL-2.0
//! Standing coupled-run gates for the V3 engine (fast: `N = 8`, 5 Myr epochs).

use super::export::{FIELD_ICE_SHELL, FIELD_MEAN_TEMP, FIELD_OCEAN, FIELD_ROCK};
use super::presets::{AETHER_CHANNEL, FIELD_AETHER_FLUX, europa_catalog};
use super::*;
use deeptime_kernel::column::ColumnInput;
use deeptime_model::{
    ErrorCode, FieldBuffer, NoopObserver, PlanetId, ReadModel, RecordingObserver, StableId,
};
use deeptime_physics::landforms::KIND_VOLCANO;
use deeptime_physics::landforms::volcanoes::max_edifice_height_m;
use deeptime_physics::minerals::deposits::MINERAL_BODY_KIND;
use deeptime_runtime::{RayonExecutor, SerialExecutor, bisect_first_divergence};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

fn rayon(threads: usize) -> RayonExecutor {
    RayonExecutor::new(threads).expect("rayon pool")
}

/// Test stores live on tmpfs when available: the container fsyncs every blob, and these gates
/// measure the engine, not the host disk. `DEEPTIME_TEST_STORE_DIR` overrides the location.
fn store_base() -> PathBuf {
    if let Some(dir) = std::env::var_os("DEEPTIME_TEST_STORE_DIR") {
        return PathBuf::from(dir);
    }
    let shm = PathBuf::from("/dev/shm");
    if shm.is_dir() {
        shm
    } else {
        std::env::temp_dir()
    }
}

/// Removes a test container directory when dropped.
struct StoreDir(PathBuf);

impl Drop for StoreDir {
    fn drop(&mut self) {
        // Best-effort cleanup of a scratch directory owned by this test.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_store(name: &str) -> (StoreDir, RunStore) {
    let dir: PathBuf = store_base()
        .join("deeptime-core-v3-tests")
        .join(format!("{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear old test store");
    }
    let store = RunStore::create(&dir).expect("create store");
    (StoreDir(dir), store)
}

fn recipe(preset: PresetKind, seed: u64, duration_myr: f64, finisher_steps: u32) -> RunRecipe {
    let mut r = RunRecipe::new(preset, seed, 8, duration_myr);
    r.finisher_steps = finisher_steps;
    r
}

fn f32_plane(m: &ReadModel, id: deeptime_model::FieldId) -> &[f32] {
    match &m.fields[&id].buffer {
        FieldBuffer::F32(v) => v,
        other => panic!("field {} is not F32: {other:?}", id.0),
    }
}

#[test]
fn preset_names_parse_and_unknown_names_fail_explicitly() {
    for p in PresetKind::ALL {
        assert_eq!(PresetKind::from_name(p.name()).unwrap(), p);
    }
    let err = PresetKind::from_name("krypton").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    let mut bad = RunRecipe::new(PresetKind::Earthlike, 1, 8, 12.0);
    bad.dt_myr = 5.0;
    assert_eq!(bad.validate().unwrap_err().code, ErrorCode::InvalidConfig);
    let (spec, bodies, mats, fields, params) = earthlike(1, 8, 10.0).unwrap();
    assert_eq!(spec.preset_name, "earthlike");
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].solar_constant_w_m2 < bodies[2].solar_constant_w_m2);
    assert!(mats.resolve("granite").is_ok());
    assert!(fields.get_by_name("climate.wind_east_m_s").is_ok());
    assert_eq!(params.deep_time_epochs(), 2);
}

/// Standing coupled Earth run: DeepTime + RecentFinisher + LiveDynamics into a v3 store.
#[test]
fn standing_coupled_earthlike_run() {
    let (_dir, store) = fresh_store("standing");
    let obs = Arc::new(RecordingObserver::default());
    let mut eng = CoupledEngine::new(
        recipe(PresetKind::Earthlike, 2026, 10.0, 2),
        rayon(4),
        obs.clone(),
        Some(store.clone()),
    )
    .unwrap();
    let report = eng.run_to_completion().unwrap();
    let model = eng.last_read_model().unwrap().clone();
    let n = model.cell_count();

    // Published, content-addressed, reloadable milestones across both eras.
    assert_eq!(report.final_epoch, 4);
    let eras: BTreeSet<String> = report
        .milestones
        .iter()
        .map(|m| m.era.slug().to_string())
        .collect();
    assert!(eras.contains("deep_time") && eras.contains("recent_finisher"));
    let reloaded = store.load_read_model(report.final_epoch).unwrap();
    assert_eq!(reloaded.compute_planet_id(), report.final_planet_id);
    assert_eq!(model.compute_planet_id(), report.final_planet_id);
    let first = store.load_read_model(1).unwrap();
    assert_eq!(first.compute_planet_id(), report.milestones[0].planet_id);

    // Every conservation ledger closed, and each required ledger was measured.
    assert!(report.conservation.records.iter().all(|r| r.passed));
    for (budget, tol) in [
        ("energy", 1e-9),
        ("energy_closure", 1e-9),
        ("freshwater_kg", 1e-12),
        ("freshwater_inventory_closure", 1e-12),
        ("finisher_water_closure", 1e-12),
        ("trench_solid_m3", 1e-12),
        ("trench_ledger_closure", 1e-12),
        ("slab_mass_kg", 1e-12),
        ("rock_volume_m3", 1e-9),
        ("carbon_mol", 1e-9),
        ("ebm_enthalpy_j", 1e-9),
    ] {
        let max = report
            .max_residual(budget)
            .unwrap_or_else(|| panic!("budget {budget} was never measured"));
        assert!(max <= tol, "{budget} residual {max:e} > {tol:e}");
        eprintln!("conservation {budget:<32} max_rel_err = {max:.3e} (tol {tol:.0e})");
    }
    let st = eng.state();
    st.carriers.validate().unwrap();
    st.anchored.validate(&st.carriers).unwrap();
    assert_eq!(st.carriers.stable_id.len(), n);

    // Strata, interior, anchored features, provinces, causal events.
    assert_eq!(model.strata.len(), n);
    let units: usize = model.strata.iter().map(|s| s.units.len()).sum();
    assert!(units > n, "strata too thin: {units} units");
    assert!(
        model
            .strata
            .iter()
            .flat_map(|s| &s.units)
            .any(|u| u.attained_pt.is_some())
    );
    assert!(
        model
            .strata
            .iter()
            .flat_map(|s| &s.units)
            .any(|u| u.thermal_maturity > 0.0)
    );
    let moho: Vec<f32> = model.interior.iter().map(|i| i.moho_depth_m).collect();
    let (lo, hi) = moho
        .iter()
        .fold((f32::MAX, 0.0f32), |(a, b), &m| (a.min(m), b.max(m)));
    assert!(
        hi > 2.0 * lo,
        "continental vs oceanic Moho not resolved: {lo}..{hi}"
    );
    assert!(
        model
            .interior
            .iter()
            .all(|i| i.cmb_depth_m == model.interior[0].cmb_depth_m)
    );
    assert!(
        model
            .interior
            .iter()
            .all(|i| i.surface_heat_flow_w_m2 > 0.0)
    );
    let kinds: BTreeSet<u32> = model.anchored_headers.iter().map(|h| h.kind_id.0).collect();
    assert!(
        kinds.contains(&KIND_VOLCANO.0),
        "no volcano landforms: {kinds:x?}"
    );
    assert!(kinds.contains(&MINERAL_BODY_KIND.0), "no mineral deposits");
    assert!(
        !report.wonder_kinds.is_empty(),
        "no natural wonders emerged"
    );
    assert!(model.provinces.nodes.len() >= 2 && !model.provinces.edges.is_empty());
    let mut ids = BTreeSet::new();
    for e in &model.events {
        assert!(ids.insert(e.stable_id), "duplicate event {}", e.stable_id);
        assert!(e.kind.contains('.'), "non-namespaced event kind {}", e.kind);
    }
    for ns in ["tectonics.", "mantle.", "mineral.", "landforms."] {
        assert!(
            model.events.iter().any(|e| e.kind.starts_with(ns)),
            "no {ns} events"
        );
    }

    // Live dynamics handoff with a valid Orbis cubemap.
    let live = report.live.as_ref().expect("live handoff");
    assert_eq!(live.planet_id, report.final_planet_id);
    assert_eq!(live.elapsed_days, 1);
    assert_eq!(live.cubemap_bytes, 104 + 6 * 16 * 16 * 5);
    assert!(live.ash_tracer_residual_rel < 1e-9);

    // Observer saw the same spine the report carries.
    assert_eq!(
        obs.digests.lock().unwrap().len(),
        report.hashes.entries().len()
    );
    assert_eq!(
        obs.conservation.lock().unwrap().len(),
        report.conservation.records.len()
    );

    // Informational Earth scorecard.
    let card = EarthScorecard::evaluate(&model, &report).unwrap();
    for m in &card.metrics {
        eprintln!(
            "scorecard {:<26} {:>14.6} {:<8} {:?}",
            m.name, m.value, m.unit, m.status
        );
    }
    assert_eq!(card.metrics.len(), 19);
    assert!(card.land_fraction > 0.1 && card.land_fraction < 0.6);
    assert!(card.hypsometric_bimodality > 1.0);
    assert!(card.conservation_max_rel_err <= 1e-9);
    assert_eq!(card.lid_regime, "mobile");
    assert!(card.ore_deposit_count > 0 && card.province_count >= 2);
    eprintln!(
        "standing run: planet {} final epoch {} ({} hash-ledger entries, {} conservation records)",
        report.final_planet_id,
        report.final_epoch,
        report.hashes.entries().len(),
        report.conservation.records.len()
    );
}

/// D-07: identical PlanetId and StateHashLedger for 1 vs 4 threads and across interrupt-resume.
#[test]
fn thread_count_and_checkpoint_resume_are_bit_exact() {
    let r = recipe(PresetKind::Earthlike, 99, 5.0, 1);
    let (serial, parallel, resumed) = std::thread::scope(|s| {
        let a = s.spawn(|| {
            let (_dir, store) = fresh_store("bitexact-serial");
            let mut e = CoupledEngine::new(
                r.clone(),
                SerialExecutor,
                Arc::new(NoopObserver),
                Some(store),
            )
            .unwrap();
            e.run_to_completion().unwrap()
        });
        let b = s.spawn(|| {
            let (_dir, store) = fresh_store("bitexact-rayon");
            let mut e =
                CoupledEngine::new(r.clone(), rayon(4), Arc::new(NoopObserver), Some(store))
                    .unwrap();
            e.run_to_completion().unwrap()
        });
        let c = s.spawn(|| {
            let (_dir, store) = fresh_store("bitexact-resume");
            let mut e = CoupledEngine::new(
                r.clone(),
                rayon(4),
                Arc::new(NoopObserver),
                Some(store.clone()),
            )
            .unwrap();
            assert!(e.run_until(Some(1)).unwrap().is_none());
            assert_eq!(e.state().epoch, 1);
            drop(e);
            let mut resumed =
                CoupledEngine::resume(store, 1, rayon(4), Arc::new(NoopObserver)).unwrap();
            resumed.run_to_completion().unwrap()
        });
        (a.join().unwrap(), b.join().unwrap(), c.join().unwrap())
    });
    assert_eq!(serial.final_planet_id, parallel.final_planet_id);
    assert_eq!(serial.final_planet_id, resumed.final_planet_id);
    assert_eq!(serial.hashes, parallel.hashes);
    assert_eq!(serial.hashes, resumed.hashes);
    assert!(bisect_first_divergence(&serial.hashes, &resumed.hashes).is_none());
    assert_eq!(serial.milestones, resumed.milestones);
    assert_eq!(serial.conservation, resumed.conservation);
    eprintln!(
        "bit-exact: planet {} across 1 thread, 4 threads, and interrupt/resume ({} ledger entries)",
        serial.final_planet_id,
        serial.hashes.entries().len()
    );
}

/// Spec and body overrides travel in the recipe: a physically overridden run resumes
/// bit-identically (D-07) and forks as the same planet, and a recipe without overrides
/// serializes exactly as before (no `spec_overrides` key, so existing run ids are unchanged).
#[test]
fn spec_overrides_in_the_recipe_resume_and_fork_as_the_same_planet() {
    let plain = recipe(PresetKind::Earthlike, 7, 5.0, 1);
    let json = serde_json::to_value(&plain).unwrap();
    assert!(json.get("spec_overrides").is_none(), "{json}");
    assert_eq!(serde_json::from_value::<RunRecipe>(json).unwrap(), plain);

    let mut r = plain.clone();
    r.spec_overrides = Some(BTreeMap::from([
        ("radius_m".to_string(), 6.5e6),
        ("rotation_period_s".to_string(), 90_000.0),
    ]));
    let (spec, bodies, _, _, params) = r.build().unwrap();
    assert_eq!(spec.radius_m, 6.5e6);
    assert!(
        bodies
            .iter()
            .all(|b| b.radius_m == 6.5e6 && b.rotation_period_s == 90_000.0)
    );
    assert_eq!(params.column.planet_radius_m, 6.5e6);
    assert_eq!(params.recipe, r);
    let (_, report) = r.build_with_report().unwrap();
    assert_eq!(
        report.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
        ["radius_m", "rotation_period_s"]
    );
    let id = |r: &RunRecipe| context::EngineContext::from_recipe(r).unwrap().run_id;
    assert_ne!(
        id(&r),
        id(&plain),
        "an overridden planet has its own identity"
    );
    for (map, needle) in [
        (BTreeMap::new(), "at least one"),
        (
            BTreeMap::from([("radius".to_string(), 6.5e6)]),
            "not a spec or body value",
        ),
        (
            BTreeMap::from([("co2_ppm".to_string(), 400.0)]),
            "not a spec or body value",
        ),
        (
            BTreeMap::from([("radius_m".to_string(), f64::INFINITY)]),
            "finite",
        ),
    ] {
        let mut bad = plain.clone();
        bad.spec_overrides = Some(map);
        let e = bad.build().unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidConfig);
        assert!(e.to_string().contains(needle), "{needle}: {e}");
    }

    let (_whole_dir, whole_store) = fresh_store("spec-overrides-whole");
    let (_dir, store) = fresh_store("spec-overrides-resume");
    let (whole, resumed) = std::thread::scope(|s| {
        let a = s.spawn(|| {
            let mut e = CoupledEngine::new(
                r.clone(),
                rayon(2),
                Arc::new(NoopObserver),
                Some(whole_store.clone()),
            )
            .unwrap();
            e.run_to_completion().unwrap()
        });
        let b = s.spawn(|| {
            let mut e = CoupledEngine::new(
                r.clone(),
                rayon(2),
                Arc::new(NoopObserver),
                Some(store.clone()),
            )
            .unwrap();
            assert!(e.run_until(Some(1)).unwrap().is_none());
            drop(e);
            // The checkpointed recipe carries the overrides, so the rebuilt planet passes the
            // run-identity check.
            let mut resumed =
                CoupledEngine::resume(store.clone(), 1, rayon(2), Arc::new(NoopObserver)).unwrap();
            assert_eq!(resumed.ctx.recipe.spec_overrides, r.spec_overrides);
            assert_eq!(resumed.ctx.spec.radius_m, 6.5e6);
            resumed.run_to_completion().unwrap()
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(whole.run_id, resumed.run_id);
    assert_eq!(whole.final_planet_id, resumed.final_planet_id);
    assert_eq!(whole.hashes, resumed.hashes);
    assert!(bisect_first_divergence(&whole.hashes, &resumed.hashes).is_none());

    let (_fork_dir, fork_store) = fresh_store("spec-overrides-fork");
    let overrides = ForkOverrides {
        seed: Some(8),
        ..ForkOverrides::default()
    };
    let mut f = fork_run(
        &store,
        1,
        fork_store,
        overrides,
        rayon(2),
        Arc::new(NoopObserver),
    )
    .unwrap();
    assert_eq!(f.ctx.recipe.spec_overrides, r.spec_overrides);
    assert_eq!(f.ctx.spec.radius_m, 6.5e6);
    assert!(f.ctx.bodies.iter().all(|b| b.rotation_period_s == 90_000.0));
    let forked = f.run_to_completion().unwrap();
    assert_ne!(forked.run_id, whole.run_id);
    assert_eq!(forked.recipe.spec_overrides, r.spec_overrides);
    assert_eq!(whole.milestones[0], forked.milestones[0]);
}

/// Fork at epoch 1 with modified seed and CO2: shared prefix, divergent deterministic epoch 2.
#[test]
fn fork_from_checkpoint_shares_prefix_and_diverges_deterministically() {
    let mut r = recipe(PresetKind::Earthlike, 5, 10.0, 0);
    r.eras = vec![deeptime_model::SimEra::DeepTime];
    let (_source_dir, source_store) = fresh_store("fork-source");
    let mut src = CoupledEngine::new(
        r,
        rayon(4),
        Arc::new(NoopObserver),
        Some(source_store.clone()),
    )
    .unwrap();
    let source = src.run_to_completion().unwrap();
    let overrides = ForkOverrides {
        seed: Some(6),
        co2_ppm: Some(800.0),
        ..ForkOverrides::default()
    };
    let (f1, f2) = std::thread::scope(|s| {
        let run = |name: &'static str| {
            let source_store = &source_store;
            let overrides = overrides.clone();
            move || {
                let (_dir, store) = fresh_store(name);
                let mut e = fork_run(
                    source_store,
                    1,
                    store,
                    overrides,
                    rayon(2),
                    Arc::new(NoopObserver),
                )
                .unwrap();
                e.run_to_completion().unwrap()
            }
        };
        let a = s.spawn(run("fork-a"));
        let b = s.spawn(run("fork-b"));
        (a.join().unwrap(), b.join().unwrap())
    });
    // Independent branch identity with recorded lineage.
    assert_ne!(f1.run_id, source.run_id);
    let parent = f1.recipe.fork_parent.as_ref().expect("fork lineage");
    assert_eq!(parent.0, source.run_id.0.to_hex());
    assert_eq!(parent.1, 1);
    assert_eq!(f1.recipe.seed, 6);
    // Shared prefix through epoch 1: identical ledger entries and milestone.
    let prefix = |h: &deeptime_runtime::StateHashLedger| {
        h.entries()
            .iter()
            .filter(|d| d.epoch <= 1)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(prefix(&source.hashes), prefix(&f1.hashes));
    assert_eq!(source.milestones[0], f1.milestones[0]);
    assert_eq!(
        bisect_first_divergence(&source.hashes, &f1.hashes)
            .expect("fork must diverge")
            .epoch,
        2
    );
    // Divergent but deterministic epoch-2 planet.
    let at2 = |rep: &CoupledRunReport| -> PlanetId {
        rep.milestones
            .iter()
            .find(|m| m.epoch == 2)
            .unwrap()
            .planet_id
    };
    assert_ne!(at2(&source), at2(&f1));
    assert_eq!(at2(&f1), at2(&f2));
    assert_eq!(f1.hashes, f2.hashes);
    assert!((f1.co2_ppm - source.co2_ppm).abs() > 1.0);
}

struct PresetOutcome {
    report: CoupledRunReport,
    model: ReadModel,
    tidal_j: f64,
    surface_vs_sheet: Option<(f64, f64, f64, f64)>,
}

fn run_preset(p: PresetKind) -> PresetOutcome {
    let mut e = CoupledEngine::new(
        recipe(p, 11, 5.0, 1),
        rayon(2),
        Arc::new(NoopObserver),
        None,
    )
    .unwrap();
    let report = e.run_to_completion().unwrap();
    let model = e.last_read_model().unwrap().clone();
    let st = e.state();
    // Aether: same column through the coupled surface model and the uncoupled sheet model.
    let surface_vs_sheet = e.ctx.params.extension.as_ref().map(|ext| {
        let c = (0..st.surface.extension_values.len())
            .max_by(|&a, &b| {
                st.surface.extension_values[a].total_cmp(&st.surface.extension_values[b])
            })
            .unwrap();
        let (s, f, m) = super::geo::thicknesses(&st.carriers, c);
        let input = |channels: BTreeMap<String, f64>| ColumnInput {
            sediment_thickness_m: s,
            felsic_thickness_m: f,
            mafic_thickness_m: m,
            thermal_age_myr: 50.0,
            mantle_delta_t_k: 0.0,
            ice_thickness_m: 0.0,
            water_depth_m: 0.0,
            extension_channels: channels,
        };
        let mut ch = BTreeMap::new();
        ch.insert(
            ext.channel.field_name.clone(),
            st.surface.extension_values[c],
        );
        let coupled = e.ctx.surface_column.evaluate(&input(ch)).unwrap();
        let plain = e
            .ctx
            .sheet_column
            .evaluate(&input(BTreeMap::new()))
            .unwrap();
        (
            coupled.airy_elev_m,
            plain.airy_elev_m,
            coupled.surface_heat_flow_w_m2,
            plain.surface_heat_flow_w_m2,
        )
    });
    PresetOutcome {
        tidal_j: st.mantle.thermal.ledger.tidal_j,
        report,
        model,
        surface_vs_sheet,
    }
}

/// All five presets run end to end and differentiate physically.
#[test]
fn all_five_presets_run_and_differentiate() {
    let outcomes: BTreeMap<PresetKind, PresetOutcome> = std::thread::scope(|s| {
        let handles: Vec<_> = PresetKind::ALL
            .iter()
            .map(|&p| (p, s.spawn(move || run_preset(p))))
            .collect();
        handles
            .into_iter()
            .map(|(p, h)| (p, h.join().unwrap()))
            .collect()
    });
    let ids: BTreeSet<PlanetId> = outcomes
        .values()
        .map(|o| o.report.final_planet_id)
        .collect();
    assert_eq!(ids.len(), 5, "presets must produce distinct planets");
    for (p, o) in &outcomes {
        assert!(
            o.report.conservation.records.iter().all(|r| r.passed),
            "{p:?}"
        );
        assert!(o.report.live.is_some(), "{p:?} live handoff");
        eprintln!(
            "{:<14} lid={:<9} T={:7.1} K co2={:>9.0} ppm v={:5.2} cm/yr q={:6.1} mW/m2 \
             hadley={:4.2} wonders={:?}",
            p.name(),
            o.report.lid_regime,
            o.report.mean_surface_temp_k,
            o.report.co2_ppm,
            o.report.rms_plate_speed_cm_yr,
            o.report.mean_heat_flow_mw_m2,
            o.report.hadley_extent_rad,
            o.report.wonder_kinds
        );
    }
    let earth = &outcomes[&PresetKind::Earthlike];
    let mars = &outcomes[&PresetKind::Marslike];
    let venus = &outcomes[&PresetKind::Venuslike];
    let europa = &outcomes[&PresetKind::EuropaIce];
    let aether = &outcomes[&PresetKind::AetherFantasy];

    // Earth: mobile lid, oceans, temperate.
    assert_eq!(earth.report.lid_regime, "mobile");
    let ocean = f32_plane(&earth.model, FIELD_OCEAN);
    let ocean_frac = ocean.iter().map(|&o| f64::from(o)).sum::<f64>() / ocean.len() as f64;
    assert!(
        ocean_frac > 0.5 && ocean_frac < 0.85,
        "ocean fraction {ocean_frac}"
    );
    assert!((260.0..310.0).contains(&earth.report.mean_surface_temp_k));

    // Mars: stagnant lid, lower gravity, taller shields, cold thin CO2, dry.
    assert_eq!(mars.report.lid_regime, "stagnant");
    assert!(mars.model.body_params.gravity_m_s2 < 0.5 * earth.model.body_params.gravity_m_s2);
    assert!(
        max_edifice_height_m(mars.model.body_params.gravity_m_s2).unwrap()
            > 2.0 * max_edifice_height_m(earth.model.body_params.gravity_m_s2).unwrap()
    );
    assert!(
        f32_plane(&mars.model, FIELD_OCEAN)
            .iter()
            .all(|&o| o == 0.0)
    );
    assert!(mars.report.mean_surface_temp_k < 250.0 && mars.report.co2_ppm > 9.0e5);

    // Venus: episodic lid, global Hadley cell from slow retrograde spin, runaway greenhouse.
    assert_eq!(venus.report.lid_regime, "episodic");
    assert!(venus.model.body_params.obliquity_rad > std::f64::consts::FRAC_PI_2);
    assert!(venus.report.hadley_extent_rad > 1.5);
    assert!(venus.report.mean_surface_temp_k > 700.0);
    let vt = f32_plane(&venus.model, FIELD_MEAN_TEMP);
    let spread =
        vt.iter().copied().fold(f32::MIN, f32::max) - vt.iter().copied().fold(f32::MAX, f32::min);
    assert!(
        spread < 5.0,
        "Venus temperature spread {spread} K despite a global Hadley cell"
    );

    // Europa: non-silicate ice shell over a subsurface ocean, zero silicate stone at the surface.
    let cat = europa_catalog().unwrap();
    assert_eq!(
        cat.resolve("granite").unwrap_err().code,
        ErrorCode::UnknownMaterial
    );
    let silicate = cat.resolve("deeptime:silicate_core").unwrap();
    let rock = match &europa.model.fields[&FIELD_ROCK].buffer {
        FieldBuffer::U16(v) => v.clone(),
        other => panic!("rock field {other:?}"),
    };
    assert!(rock.iter().all(|&r| r != silicate.0));
    for u in europa.model.strata.iter().flat_map(|s| &s.units) {
        let fam = &europa
            .model
            .material_catalog
            .get(u.material_id)
            .unwrap()
            .family;
        assert!(
            fam.starts_with("ice"),
            "silicate unit {fam} in the ice shell"
        );
        assert!(u.attained_pt.is_none());
    }
    assert!(
        f32_plane(&europa.model, FIELD_ICE_SHELL)
            .iter()
            .all(|&h| h > 10_000.0)
    );
    assert!(europa.report.mean_surface_temp_k < 130.0);
    assert!(
        europa
            .model
            .interior
            .iter()
            .all(|i| i.moho_depth_m > 10_000.0)
    );
    assert!(europa.tidal_j > 0.0);

    // Aether: registered extension channel physically lifts columns and raises heat flow.
    let fid = europa
        .model
        .field_catalog
        .get_by_name("surface.elevation_m")
        .unwrap()
        .id;
    assert!(europa.model.fields.contains_key(&fid));
    assert_eq!(
        aether
            .model
            .field_catalog
            .get_by_name(AETHER_CHANNEL)
            .unwrap()
            .id,
        FIELD_AETHER_FLUX
    );
    let flux = f32_plane(&aether.model, FIELD_AETHER_FLUX);
    assert!(
        flux.iter().copied().fold(f32::MIN, f32::max)
            > flux.iter().copied().fold(f32::MAX, f32::min)
    );
    let (h_coupled, h_plain, q_coupled, q_plain) = aether.surface_vs_sheet.unwrap();
    assert!(h_coupled > h_plain, "aether buoyancy must lift the column");
    assert!(
        q_coupled > q_plain,
        "aether heat flux must raise surface heat flow"
    );
    assert!(
        aether.tidal_j > earth.tidal_j,
        "aether basal heat must enter the mantle ledger"
    );
    assert!(aether.report.mean_heat_flow_mw_m2 > earth.report.mean_heat_flow_mw_m2);
}

/// D-04: invalid config, cancellation, and broken forcing fail explicitly and persist loadable
/// failure bundles; the accepted state is never advanced by a failed epoch.
#[test]
fn explicit_errors_persist_loadable_failure_bundles() {
    // Invalid config (face_res 12 is not a kernel resolution).
    let (_dir, store) = fresh_store("fail-config");
    let mut bad = recipe(PresetKind::Marslike, 1, 5.0, 1);
    bad.face_res = 12;
    let err = CoupledEngine::new(
        bad,
        SerialExecutor,
        Arc::new(NoopObserver),
        Some(store.clone()),
    )
    .err()
    .expect("invalid face_res must fail");
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    let bundle = store
        .read_failure(err.failure_bundle_path.as_ref().expect("bundle path"))
        .unwrap();
    assert!(bundle.header.error_message.contains("face_res"));

    // Cancellation mid-run.
    let (_dir, store) = fresh_store("fail-cancel");
    let token = deeptime_runtime::CancelToken::default();
    let obs = Arc::new(RecordingObserver::default());
    let mut eng = CoupledEngine::with_cancel(
        recipe(PresetKind::Marslike, 2, 5.0, 1),
        rayon(2),
        obs.clone(),
        Some(store.clone()),
        token.clone(),
    )
    .unwrap();
    let before = eng.state().state_hash().unwrap();
    token.cancel();
    let err = eng.step().unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(eng.state().epoch, 0);
    assert_eq!(eng.state().state_hash().unwrap(), before);
    let bundle = store
        .read_failure(err.failure_bundle_path.unwrap())
        .unwrap();
    assert_eq!(bundle.header.last_accepted_epoch, 0);
    assert_eq!(bundle.header.failing_epoch, 1);
    assert_eq!(bundle.header.baseline_hash, before);
    assert_eq!(obs.failures.lock().unwrap().len(), 1);

    // Broken forcing (non-finite solar constant in the body schedule).
    let (_dir, store) = fresh_store("fail-forcing");
    let mut tuple = marslike(3, 8, 5.0).unwrap();
    tuple.1[1].solar_constant_w_m2 = f64::NAN;
    let err = CoupledEngine::from_tuple(
        tuple,
        SerialExecutor,
        Arc::new(NoopObserver),
        Some(store.clone()),
    )
    .err()
    .expect("broken forcing must fail");
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    assert!(store.read_failure(err.failure_bundle_path.unwrap()).is_ok());
    assert_eq!(store.failure_bundles().unwrap().len(), 1);
}

#[test]
fn marslike_finisher_checkpoints_endorheic_infinity_sills_cleanly() {
    let (_dir, store) = fresh_store("mars-finisher-ckpt");
    let mut eng = CoupledEngine::new(
        recipe(PresetKind::Marslike, 7, 10.0, 2),
        SerialExecutor,
        Arc::new(NoopObserver),
        Some(store.clone()),
    )
    .unwrap();
    let report = eng.run_to_completion().unwrap();
    assert_eq!(report.final_epoch, 4);
    let reloaded = store.load_read_model(report.final_epoch).unwrap();
    assert_eq!(reloaded.compute_planet_id(), report.final_planet_id);
}

#[test]
fn checkpoint_roundtrips_infinite_polar_aridity_losslessly() {
    let (_dir, store) = fresh_store("polar-aridity-inf");
    let eng = CoupledEngine::new(
        recipe(PresetKind::Earthlike, 11, 5.0, 1),
        SerialExecutor,
        Arc::new(NoopObserver),
        Some(store.clone()),
    )
    .unwrap();
    let mut env = store.load_checkpoint(0).unwrap();
    assert!(!env.state.climate.aridity.is_empty());
    env.state.climate.aridity[0] = f64::INFINITY;
    env.state.epoch = 1;
    let hash = store.save_checkpoint(&env).unwrap();
    assert_eq!(store.checkpoint_hash(1).unwrap(), hash);
    let back = store.load_checkpoint(1).unwrap();
    assert!(back.state.climate.aridity[0].is_infinite());
    assert!(back.state.climate.aridity[0].is_sign_positive());
    assert_eq!(
        back.state.climate.aridity[1..],
        env.state.climate.aridity[1..]
    );
    let _ = eng;
}

/// Flexure carries the Airy buoyancy relief: no ringing across a sharp continental LAB step at
/// any resolution, the exact Airy limit for `D = 0`, a flat sphere for uniform relief, and
/// conserved area-weighted buoyancy.
#[test]
fn flexure_carries_airy_relief_without_lab_ringing() {
    use deeptime_kernel::column::{ColumnModel, ColumnParams, FlexureSolver};
    use deeptime_kernel::mesh::CubedSphere;
    use deeptime_model::PlanetSpec;
    let spec = PlanetSpec::earthlike();
    let model = ColumnModel::new(
        ColumnParams::silicate_from_spec(&spec, 288.0).unwrap(),
        vec![],
    )
    .unwrap();
    let p = model.params().clone();
    let kv = p.mantle_density_kg_m3 * p.gravity_m_s2;
    for face_res in [8u32, 16, 32, 64] {
        let mesh = CubedSphere::new(face_res, spec.radius_m).unwrap();
        let n = mesh.cell_count();
        // A sharp hemispheric step: 600 Myr craton (35 km felsic) against 80 Myr ocean floor.
        let outs: Vec<_> = mesh
            .pos
            .iter()
            .map(|q| {
                let cont = q[0] > 0.1;
                model
                    .evaluate(&ColumnInput {
                        sediment_thickness_m: if cont { 1_000.0 } else { 300.0 },
                        felsic_thickness_m: if cont { 35_000.0 } else { 0.0 },
                        mafic_thickness_m: if cont { 8_000.0 } else { 7_000.0 },
                        thermal_age_myr: if cont { 600.0 } else { 80.0 },
                        mantle_delta_t_k: 0.0,
                        ice_thickness_m: 0.0,
                        water_depth_m: 0.0,
                        extension_channels: BTreeMap::new(),
                    })
                    .unwrap()
            })
            .collect();
        let d: Vec<f64> = outs.iter().map(|o| o.flexural_rigidity_n_m).collect();
        let k = vec![kv; n];
        let airy: Vec<f64> = outs.iter().map(|o| o.airy_elev_m).collect();
        let zero = vec![0.0; n];
        let bed = super::geo::flexural_bed(&mesh, &d, &k, &airy, &zero).unwrap();
        let lo = airy.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = airy.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let (bmin, bmax) = bed
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| {
                (a.min(x), b.max(x))
            });
        // The former `T_s - w` with `(D_op + K) w = q` rings along the lithosphere step.
        let q: Vec<f64> = outs.iter().map(|o| o.load_q_pa).collect();
        let w = FlexureSolver::new()
            .solve_deflection_increment(&mesh, &d, &k, &q)
            .unwrap();
        let old: Vec<f64> = outs
            .iter()
            .zip(&w)
            .map(|(o, w)| o.solid_thickness_m - w)
            .collect();
        let ring = |v: &[f64]| {
            v.iter()
                .map(|x| (lo - x).max(x - hi).max(0.0))
                .fold(0.0, f64::max)
        };
        eprintln!(
            "N={face_res}: airy [{lo:.0}, {hi:.0}] m, flexed [{bmin:.0}, {bmax:.0}] m, former \
             overshoot {:.0} m",
            ring(&old)
        );
        let relief = hi - lo;
        assert!(
            ring(&bed) < 0.05 * relief,
            "N={face_res}: flexed bed overshoots the Airy range by {} m",
            ring(&bed)
        );
        // Area-weighted buoyancy `sum A K h` is conserved.
        let buoy =
            |v: &[f64]| -> f64 { v.iter().zip(&mesh.area_m2).map(|(h, a)| kv * h * a).sum() };
        let scale: f64 = airy
            .iter()
            .zip(&mesh.area_m2)
            .map(|(h, a)| kv * h.abs() * a)
            .sum();
        assert!(
            (buoy(&bed) - buoy(&airy)).abs() < 1e-8 * scale,
            "N={face_res}: buoyancy {} vs {}",
            buoy(&bed),
            buoy(&airy)
        );
        // Exact Airy limit without rigidity, flat for uniform relief, and `h_dyn` is additive.
        let airy_only = super::geo::flexural_bed(&mesh, &zero, &k, &airy, &zero).unwrap();
        for (a, b) in airy_only.iter().zip(&airy) {
            assert!((a - b).abs() <= 1e-6 * (1.0 + b.abs()), "{a} vs {b}");
        }
        let flat = super::geo::flexural_bed(&mesh, &d, &k, &vec![-2_500.0; n], &zero).unwrap();
        assert!(flat.iter().all(|h| (h + 2_500.0).abs() < 1e-3), "{flat:?}");
        let lifted = super::geo::flexural_bed(&mesh, &d, &k, &airy, &vec![100.0; n]).unwrap();
        for (l, b) in lifted.iter().zip(&bed) {
            assert!((l - b - 100.0).abs() < 1e-6);
        }
    }
}

/// The single-pass checkpoint encoder rejects any raw non-finite `f64` / `f32` (which JSON
/// would write as a lossy `null`) without publishing, while lossless string-encoded
/// infinities (`aridity = +inf`) round-trip.
#[test]
fn checkpoint_rejects_raw_non_finite_floats_and_keeps_encoded_infinities() {
    let (_dir, store) = fresh_store("ckpt-nonfinite");
    let _eng = CoupledEngine::new(
        recipe(PresetKind::Earthlike, 11, 5.0, 1),
        SerialExecutor,
        Arc::new(NoopObserver),
        Some(store.clone()),
    )
    .unwrap();
    let base = store.load_checkpoint(0).unwrap();
    for (k, poison) in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
        .into_iter()
        .enumerate()
    {
        let mut env = base.clone();
        env.state.surface.bed_m[3] = poison;
        env.state.epoch = 10 + k as u64;
        let err = store.save_checkpoint(&env).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidConfig, "{err}");
        assert!(
            err.to_string().contains("losslessly representable"),
            "{err}"
        );
        assert!(store.checkpoint_hash(env.state.epoch).is_err());
    }
    let mut env = base.clone();
    env.state.surface.interior[0].mantle_temp_k = f32::NAN;
    env.state.epoch = 20;
    assert_eq!(
        store.save_checkpoint(&env).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    let mut env = base.clone();
    env.state.climate.aridity[0] = f64::INFINITY;
    env.state.epoch = 21;
    store.save_checkpoint(&env).unwrap();
    let back = store.load_checkpoint(21).unwrap();
    assert!(back.state.climate.aridity[0].is_infinite() && back.state.climate.aridity[0] > 0.0);
    assert_eq!(
        serde_json::to_vec(&back.state).unwrap(),
        serde_json::to_vec(&env.state).unwrap()
    );
}

// ---------------------------------------------------------------------------------------------
// Wave 1B export contracts: plates and motion, drainage graph, structural history, positioned
// tectonic events, formation links, metamorphic strata, dip domains, intrusive contacts, the
// unified mineral payload and the deposit census.
// ---------------------------------------------------------------------------------------------

/// Counts measured by [`assert_export_contracts`].
#[derive(Debug, Default)]
struct ExportCounts {
    plates: usize,
    boundary_events: usize,
    linked_landforms: usize,
    metamorphosed_units: usize,
    dip_domains: usize,
    intrusive_contacts: usize,
    mineral_bodies: usize,
    census_events: usize,
    deposit_kinds: BTreeSet<String>,
    land_cells_draining: usize,
}

fn plane<'a>(m: &'a ReadModel, name: &str) -> &'a FieldBuffer {
    let id = m.field_catalog.get_by_name(name).unwrap().id;
    &m.fields
        .get(&id)
        .unwrap_or_else(|| panic!("{name} not exported"))
        .buffer
}

/// Asserts every Wave 1B contract on one snapshot and returns what it counted.
fn assert_export_contracts(model: &ReadModel, st: &CoupledState) -> ExportCounts {
    use super::deformation::{KIND_DIP_DOMAIN, KIND_INTRUSIVE_CONTACT};
    let n = model.cell_count();
    let mut out = ExportCounts::default();
    // Plate identity and motion.
    let FieldBuffer::U16(plates) = plane(model, "tectonics.plate_id") else {
        panic!("plate_id is not U16")
    };
    assert_eq!(plates.len(), n);
    out.plates = plates.iter().collect::<BTreeSet<_>>().len();
    let (FieldBuffer::F32(ve), FieldBuffer::F32(vn), FieldBuffer::F32(speed)) = (
        plane(model, "tectonics.velocity_east_m_s"),
        plane(model, "tectonics.velocity_north_m_s"),
        plane(model, "tectonics.speed_m_s"),
    ) else {
        panic!("velocity planes are not F32")
    };
    for c in 0..n {
        let s = f64::from(ve[c]).hypot(f64::from(vn[c]));
        assert!((s - f64::from(speed[c])).abs() <= 1e-6 * f64::from(speed[c]).max(1e-12));
    }
    // Drainage graph.
    let FieldBuffer::F64(down) = plane(model, "hydrology.downstream_cell") else {
        panic!("downstream_cell is not F64")
    };
    for (c, &d) in down.iter().enumerate() {
        assert!(d == -1.0 || (d >= 0.0 && d < n as f64 && d.fract() == 0.0 && d as usize != c));
        if st.surface.ocean[c] {
            assert_eq!(d, -1.0, "ocean cell {c} drains");
        } else if d >= 0.0 {
            out.land_cells_draining += 1;
        }
    }
    // Structural history planes.
    for name in [
        "structure.fold_amplitude_m",
        "structure.fault_throw_m",
        "structure.deformation_events",
    ] {
        let FieldBuffer::F32(v) = plane(model, name) else {
            panic!("{name} is not F32")
        };
        assert!(v.iter().all(|x| x.is_finite() && *x >= 0.0), "{name}");
    }
    // Every boundary event is positioned on the sphere.
    let events: BTreeMap<StableId, &deeptime_model::CausalEvent> =
        model.events.iter().map(|e| (e.stable_id, e)).collect();
    for e in &model.events {
        if e.kind.starts_with("tectonics.boundary_born.")
            || e.kind.starts_with("tectonics.boundary_ended.")
            || e.kind == "tectonics.segment_identity"
        {
            let p = e
                .pos_unit
                .unwrap_or_else(|| panic!("unpositioned {} {}", e.kind, e.stable_id));
            assert!(((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 1.0).abs() < 1e-9);
            out.boundary_events += 1;
        }
        if e.kind == deeptime_physics::minerals::census::EVENT_DEPOSIT_CENSUS {
            out.census_events += 1;
            assert!(e.payload["kinds"].get("impact_basin_u").is_some());
        }
    }
    // Every volcano, crater and erg links to its formation event.
    use deeptime_physics::landforms::{KIND_DUNE_ERG, KIND_IMPACT_CRATER};
    for h in &model.anchored_headers {
        if [KIND_VOLCANO, KIND_IMPACT_CRATER, KIND_DUNE_ERG].contains(&h.kind_id) {
            let p = &model.anchored_payloads[&h.stable_id];
            let id = p["landform_observation"]["formation_event"]
                .as_u64()
                .unwrap_or_else(|| {
                    panic!("record {} of kind {:x} unlinked", h.stable_id, h.kind_id.0)
                });
            assert!(
                events.contains_key(&StableId(id)),
                "formation event {id} missing"
            );
            out.linked_landforms += 1;
        }
    }
    // Metamorphosed strata carry metamorphic rock ids: compare the published units with the
    // carrier's depositional units of the same formation.
    for c in 0..n {
        let deposited: BTreeMap<StableId, deeptime_model::MaterialId> = st.carriers.strata[c]
            .units
            .iter()
            .map(|u| (u.formation_id, u.material_id))
            .collect();
        for u in &model.strata[c].units {
            if let Some(&m0) = deposited.get(&u.formation_id)
                && m0 != u.material_id
            {
                assert!(u.attained_pt.is_some());
                let fam = &model.material_catalog.get(u.material_id).unwrap().family;
                assert!(
                    fam == "metamorphic" || fam == "chemical_sedimentary",
                    "unit {} became {}",
                    u.formation_id,
                    model.material_catalog.get(u.material_id).unwrap().key
                );
                out.metamorphosed_units += 1;
            }
        }
    }
    // Dip domains and intrusive contacts satisfy the evaluator's payload contract.
    for h in &model.anchored_headers {
        let p = &model.anchored_payloads[&h.stable_id];
        if h.kind_id == KIND_DIP_DOMAIN {
            let dip = p["dip_deg"].as_f64().unwrap();
            assert!((0.0..89.0).contains(&dip), "dip {dip}");
            assert!(p["azimuth_deg"].as_f64().unwrap().is_finite());
            assert!(h.footprint_radius_m > 0.0);
            assert!(events.contains_key(&StableId(p["formation_event"].as_u64().unwrap())));
            out.dip_domains += 1;
        }
        if h.kind_id == KIND_INTRUSIVE_CONTACT {
            model
                .material_catalog
                .resolve(p["material"].as_str().unwrap())
                .unwrap();
            let top = p["top_depth_m"].as_f64().unwrap();
            assert!(top.is_finite() && top >= 0.0);
            assert!(p["bottom_depth_m"].as_f64().unwrap() > top);
            assert!(h.footprint_radius_m > 0.0);
            assert!(events.contains_key(&StableId(p["formation_event"].as_u64().unwrap())));
            out.intrusive_contacts += 1;
        }
        if h.kind_id == MINERAL_BODY_KIND {
            for key in [
                "kind",
                "deposit_kind",
                "host_formation_id",
                "offset_m",
                "thickness_m",
                "original_tonnage_kg",
                "remaining_tonnage_kg",
                "parent_deposit_id",
                "provenance",
                "top_depth_m",
                "bottom_depth_m",
                "primary_commodity",
                "grade",
                "products",
                "scores",
                "body",
            ] {
                assert!(
                    p.get(key).is_some(),
                    "mineral body {} lacks {key}",
                    h.stable_id
                );
            }
            let grade = p["grade"].as_f64().unwrap();
            assert!(grade > 0.0 && grade <= 1.0);
            assert!(p["bottom_depth_m"].as_f64().unwrap() > p["top_depth_m"].as_f64().unwrap());
            assert!(p["products"].as_array().is_some_and(|a| !a.is_empty()));
            assert!(p["body"]["rz_m"].as_f64().unwrap() > 0.0);
            out.deposit_kinds
                .insert(p["deposit_kind"].as_str().unwrap().to_string());
            out.mineral_bodies += 1;
        }
    }
    out
}

/// The standing Earth run satisfies every export contract.
#[test]
fn standing_run_satisfies_the_wave1b_export_contracts() {
    let mut eng = CoupledEngine::new(
        recipe(PresetKind::Earthlike, 2026, 10.0, 1),
        rayon(4),
        Arc::new(NoopObserver),
        None,
    )
    .unwrap();
    eng.run_to_completion().unwrap();
    let model = eng.last_read_model().unwrap().clone();
    let counts = assert_export_contracts(&model, eng.state());
    eprintln!("wave1b standing: {counts:?}");
    assert!(counts.plates >= 2, "{counts:?}");
    assert!(counts.boundary_events > 0);
    assert!(counts.linked_landforms > 0);
    assert!(counts.mineral_bodies > 0);
    assert!(counts.census_events >= 2);
    assert!(counts.land_cells_draining > 0);
}

/// Over 60 Myr the collisions, arcs and burial of a mobile lid fold belts into dip domains,
/// emplace plutons behind intrusive contacts and metamorphose deep strata; every contract holds
/// at every epoch.
#[test]
fn sixty_myr_run_builds_structures_metamorphism_and_deposit_families() {
    let mut eng = CoupledEngine::new(
        recipe(PresetKind::Earthlike, 2026, 60.0, 1),
        rayon(4),
        Arc::new(NoopObserver),
        None,
    )
    .unwrap();
    let mut last = ExportCounts::default();
    loop {
        match eng.step().unwrap() {
            StepOutcome::Finished => break,
            StepOutcome::Accepted(_) => {
                let model = eng.last_read_model().unwrap().clone();
                last = assert_export_contracts(&model, eng.state());
            }
        }
    }
    eprintln!("wave1b 60 Myr: {last:?}");
    assert!(last.plates >= 2, "{last:?}");
    assert!(last.dip_domains > 0, "{last:?}");
    assert!(last.intrusive_contacts > 0, "{last:?}");
    assert!(last.metamorphosed_units > 0, "{last:?}");
    assert!(last.deposit_kinds.len() >= 3, "{last:?}");
    assert_eq!(last.census_events, 12);
}
