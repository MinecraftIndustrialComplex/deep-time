// SPDX-License-Identifier: MPL-2.0
//! Wave 4-5 (M7) coupled ensemble and 5-world planetary diversity qualification suite.
//!
//! 1. 6-seed Earthlike coupled ensemble (`seeds 101..=106`, `N = 8`) across all three eras
//!    (`DeepTime` -> `RecentFinisher` -> `LiveDynamics`), verifying distinct content-addressed
//!    `PlanetId`s, closed conservation ledgers (`<= 1e-9`), mobile lid regime with moving plates
//!    on every seed (RMS speed `>= 1.8` cm/yr, median cell speed `>= 1` cm/yr), Earthlike
//!    scorecard metrics, and cold store reload parity.
//! 2. 5-world planetary diversity gate (`earthlike`, `marslike`, `venuslike`, `europa_ice`,
//!    `aether_fantasy`) verifying physical regime separation, non-silicate Europa ice strata,
//!    Aether extension buoyancy/heat coupling, and deterministic `LiveDynamicsEngine` plus
//!    30,824-byte `OrbisCubemap` (`N_d = 32`) export from the coupled Earthlike run.

use deeptime_core::v3::export::{
    FIELD_ELEVATION, FIELD_ICE_SHELL, FIELD_MEAN_TEMP, FIELD_OCEAN, FIELD_ROCK, live_baseline,
};
use deeptime_core::v3::geo::thicknesses;
use deeptime_core::v3::presets::{AETHER_CHANNEL, FIELD_AETHER_FLUX, europa_catalog};
use deeptime_core::v3::{
    CoupledEngine, CoupledRunReport, EarthScorecard, MetricStatus, PresetKind, RunRecipe, RunStore,
    ScorecardReport, SerialExecutor,
};
use deeptime_kernel::column::ColumnInput;
use deeptime_kernel::mesh::CubedSphere;
use deeptime_live::cubemap::{CH_ASH, CUBEMAP_CHANNELS, CUBEMAP_HEADER_BYTES};
use deeptime_live::{
    DecodedCubemap, LiveAction, LiveCommand, LiveDynamicsEngine, LiveGridSpec, TracerSpec,
    export_cubemap,
};
use deeptime_model::{
    ContentHash, ErrorCode, FieldBuffer, FieldId, NoopObserver, PlanetId, ReadModel,
};
use deeptime_physics::landforms::KIND_VOLCANO;
use deeptime_physics::landforms::volcanoes::max_edifice_height_m;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Scratch directory rooted on `/dev/shm` when available so container fsync stays fast.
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
        let dir = base.join("deeptime-core-m7-qual").join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clear stale test dir");
        }
        std::fs::create_dir_all(&dir).expect("create test dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn coupled_recipe(preset: PresetKind, seed: u64) -> RunRecipe {
    let mut r = RunRecipe::new(preset, seed, 8, 10.0);
    r.finisher_steps = 2;
    r
}

fn f32_plane(model: &ReadModel, id: FieldId) -> &[f32] {
    match &model.fields[&id].buffer {
        FieldBuffer::F32(v) => v,
        other => panic!("field {} is not F32: {other:?}", id.0),
    }
}

struct SeedOutcome {
    seed: u64,
    report: CoupledRunReport,
    card: ScorecardReport,
    elevation_m: Vec<f32>,
    /// Median cell plate speed at the end of the deep-time era (cm/yr).
    v_p50_cm_yr: f64,
    elapsed_s: f64,
}

#[test]
fn m7_six_seed_earthlike_coupled_ensemble() {
    let t_all = Instant::now();
    let seeds: [u64; 6] = [101, 102, 103, 104, 105, 106];

    let outcomes: Vec<SeedOutcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = seeds
            .into_iter()
            .map(|seed| {
                scope.spawn(move || {
                    let t0 = Instant::now();
                    let dir = ScratchDir::new(&format!("earth-seed-{seed}"));
                    let store = RunStore::create(dir.0.join("run")).expect("create run store");
                    let mut eng = CoupledEngine::new(
                        coupled_recipe(PresetKind::Earthlike, seed),
                        SerialExecutor,
                        Arc::new(NoopObserver),
                        Some(store.clone()),
                    )
                    .unwrap_or_else(|e| panic!("seed {seed} init failed: {e}"));
                    let report = eng
                        .run_to_completion()
                        .unwrap_or_else(|e| panic!("seed {seed} run failed: {e}"));
                    let model = eng.last_read_model().expect("final read model").clone();
                    let reloaded = store
                        .load_read_model(report.final_epoch)
                        .expect("reload final epoch from store");
                    assert_eq!(reloaded.compute_planet_id(), report.final_planet_id);
                    assert_eq!(model.compute_planet_id(), report.final_planet_id);
                    let card = EarthScorecard::evaluate(&model, &report)
                        .expect("evaluate earth scorecard");
                    let elevation_m = f32_plane(&model, FIELD_ELEVATION).to_vec();
                    let v = &eng.state().tectonics.v;
                    let mut speeds: Vec<f64> = v
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|[e, n]| e.hypot(*n) / (0.01 / 3.155_76e7))
                        .collect();
                    speeds.sort_by(f64::total_cmp);
                    let v_p50_cm_yr = speeds[((speeds.len() - 1) as f64 * 0.5).round() as usize];
                    SeedOutcome {
                        seed,
                        report,
                        card,
                        elevation_m,
                        v_p50_cm_yr,
                        elapsed_s: t0.elapsed().as_secs_f64(),
                    }
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    eprintln!(
        "\n=== M7 6-Seed Earthlike Coupled Ensemble (N=8, 10 Myr + 2 kyr finisher + Live) ==="
    );
    eprintln!(
        "{:<6} {:<14} {:>7} {:>7} {:>8} {:>8} {:>8} {:>7} {:>6} {:>6} {:>5} {:>5} {:>10} {:<7} {:>7} {:>6}",
        "seed",
        "planet_id",
        "land_f",
        "bimod",
        "T_surf_K",
        "CO2_ppm",
        "q_mW/m2",
        "v_cm/y",
        "v_p50",
        "ores",
        "prov",
        "wond",
        "max_cons",
        "lid",
        "P/W/F",
        "wall_s"
    );

    let mut planet_ids = BTreeSet::new();
    let mut run_ids = BTreeSet::new();
    let mut elev_digests = BTreeSet::new();

    for out in &outcomes {
        let r = &out.report;
        let c = &out.card;
        let pass = c.count(MetricStatus::Pass);
        let warn = c.count(MetricStatus::Warn);
        let fail = c.count(MetricStatus::Fail);
        let id_hex = r.final_planet_id.0.to_hex();
        eprintln!(
            "{:<6} {:<14} {:>7.3} {:>7.2} {:>8.2} {:>8.1} {:>8.2} {:>7.2} {:>6.2} {:>6} {:>5} {:>5} {:>10.2e} {:<7} {:>2}/{:>2}/{:>1} {:>6.2}",
            out.seed,
            &id_hex[..12],
            c.land_fraction,
            c.hypsometric_bimodality,
            c.mean_surface_temp_k,
            c.co2_ppm,
            c.mean_heat_flow_mw_m2,
            c.rms_plate_speed_cm_yr,
            out.v_p50_cm_yr,
            c.ore_deposit_count,
            c.province_count,
            c.wonder_classes_present,
            c.conservation_max_rel_err,
            c.lid_regime,
            pass,
            warn,
            fail,
            out.elapsed_s
        );

        // Non-zero, content-addressed identity and full three-era completion.
        assert_ne!(
            r.final_planet_id,
            PlanetId(ContentHash::ZERO),
            "seed {} produced zero PlanetId",
            out.seed
        );
        assert_eq!(r.final_epoch, 4, "seed {} final epoch", out.seed);
        let eras: BTreeSet<String> = r
            .milestones
            .iter()
            .map(|m| m.era.slug().to_string())
            .collect();
        assert!(
            eras.contains("deep_time") && eras.contains("recent_finisher"),
            "seed {} missing eras: {eras:?}",
            out.seed
        );
        let live = r.live.as_ref().expect("live dynamics handoff");
        assert_eq!(live.planet_id, r.final_planet_id);
        assert_eq!(live.elapsed_days, 1);
        assert!(
            live.ash_tracer_residual_rel < 1e-9,
            "seed {} live ash residual {:e}",
            out.seed,
            live.ash_tracer_residual_rel
        );

        // Conservation closure across every required ledger (<= 1e-9).
        assert!(
            r.conservation.records.iter().all(|rec| rec.passed),
            "seed {} had a failed conservation record",
            out.seed
        );
        assert!(
            c.conservation_max_rel_err <= 1e-9,
            "seed {} conservation_max_rel_err = {:e} > 1e-9",
            out.seed,
            c.conservation_max_rel_err
        );
        for budget in [
            "energy",
            "energy_closure",
            "freshwater_kg",
            "freshwater_inventory_closure",
            "finisher_water_closure",
            "trench_solid_m3",
            "trench_ledger_closure",
            "slab_mass_kg",
            "rock_volume_m3",
            "carbon_mol",
            "ebm_enthalpy_j",
        ] {
            let max = r
                .max_residual(budget)
                .unwrap_or_else(|| panic!("seed {} never measured budget {budget}", out.seed));
            assert!(
                max <= 1e-9,
                "seed {} budget {budget} residual {max:e} > 1e-9",
                out.seed
            );
        }

        // Physical Earthlike regime and scorecard sanity.
        assert_eq!(r.lid_regime, "mobile", "seed {} lid regime", out.seed);
        assert_eq!(c.lid_regime, "mobile", "seed {} scorecard lid", out.seed);
        assert!(
            c.rms_plate_speed_cm_yr >= 1.8,
            "seed {} rms plate speed {} cm/yr",
            out.seed,
            c.rms_plate_speed_cm_yr
        );
        assert!(
            out.v_p50_cm_yr >= 1.0,
            "seed {} median plate speed {} cm/yr",
            out.seed,
            out.v_p50_cm_yr
        );
        assert_eq!(c.metrics.len(), 19);
        assert!(
            c.land_fraction > 0.1 && c.land_fraction < 0.6,
            "seed {} land_fraction = {}",
            out.seed,
            c.land_fraction
        );
        assert!(
            c.hypsometric_bimodality > 1.0,
            "seed {} hypsometric_bimodality = {}",
            out.seed,
            c.hypsometric_bimodality
        );
        assert!(
            (260.0..=310.0).contains(&c.mean_surface_temp_k),
            "seed {} mean_surface_temp_k = {}",
            out.seed,
            c.mean_surface_temp_k
        );
        assert!(
            c.mean_heat_flow_mw_m2 > 30.0 && c.mean_heat_flow_mw_m2 < 200.0,
            "seed {} mean_heat_flow_mw_m2 = {}",
            out.seed,
            c.mean_heat_flow_mw_m2
        );
        assert!(
            c.ore_deposit_count > 0,
            "seed {} had zero ore deposits",
            out.seed
        );
        assert!(
            c.province_count >= 2,
            "seed {} had {} provinces",
            out.seed,
            c.province_count
        );

        planet_ids.insert(r.final_planet_id);
        run_ids.insert(r.run_id);
        let elev_bytes: Vec<u8> = out
            .elevation_m
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        elev_digests.insert(ContentHash::of_bytes(&elev_bytes));
    }

    assert_eq!(
        planet_ids.len(),
        seeds.len(),
        "all 6 Earthlike seeds must yield distinct PlanetIds"
    );
    assert_eq!(
        run_ids.len(),
        seeds.len(),
        "all 6 Earthlike seeds must yield distinct RunIds"
    );
    assert_eq!(
        elev_digests.len(),
        seeds.len(),
        "all 6 Earthlike seeds must yield distinct surface topography"
    );
    eprintln!(
        "Ensemble verified: 6 distinct PlanetIds in {:.2}s wall time.\n",
        t_all.elapsed().as_secs_f64()
    );
}

struct WorldOutcome {
    report: CoupledRunReport,
    model: ReadModel,
    tidal_j: f64,
    aether_column_contrast: Option<(f64, f64, f64, f64)>,
    orbis_cubemap_bytes: Option<(Vec<u8>, Vec<u8>, f64)>,
    elapsed_s: f64,
}

fn run_world(preset: PresetKind, seed: u64) -> WorldOutcome {
    let t0 = Instant::now();
    let mut eng = CoupledEngine::new(
        coupled_recipe(preset, seed),
        SerialExecutor,
        Arc::new(NoopObserver),
        None,
    )
    .unwrap_or_else(|e| panic!("preset {preset:?} init failed: {e}"));
    let report = eng
        .run_to_completion()
        .unwrap_or_else(|e| panic!("preset {preset:?} run failed: {e}"));
    let model = eng.last_read_model().expect("final read model").clone();
    let st = eng.state();

    // For Aether, compare the peak-flux carrier through coupled vs uncoupled column models.
    let aether_column_contrast = eng.ctx.params.extension.as_ref().map(|ext| {
        let peak_cell = (0..st.surface.extension_values.len())
            .max_by(|&a, &b| {
                st.surface.extension_values[a].total_cmp(&st.surface.extension_values[b])
            })
            .expect("non-empty extension array");
        let (sed, felsic, mafic) = thicknesses(&st.carriers, peak_cell);
        let mk_input = |channels: BTreeMap<String, f64>| ColumnInput {
            sediment_thickness_m: sed,
            felsic_thickness_m: felsic,
            mafic_thickness_m: mafic,
            thermal_age_myr: 50.0,
            mantle_delta_t_k: 0.0,
            ice_thickness_m: 0.0,
            water_depth_m: 0.0,
            extension_channels: channels,
        };
        let mut ch = BTreeMap::new();
        ch.insert(
            ext.channel.field_name.clone(),
            st.surface.extension_values[peak_cell],
        );
        let coupled = eng.ctx.surface_column.evaluate(&mk_input(ch)).unwrap();
        let plain = eng
            .ctx
            .sheet_column
            .evaluate(&mk_input(BTreeMap::new()))
            .unwrap();
        (
            coupled.airy_elev_m,
            plain.airy_elev_m,
            coupled.surface_heat_flow_w_m2,
            plain.surface_heat_flow_w_m2,
        )
    });

    // For Earthlike, verify deterministic LiveDynamicsEngine + 30,824-byte OrbisCubemap (N_d = 32).
    let orbis_cubemap_bytes = if preset == PresetKind::Earthlike {
        let grid = LiveGridSpec::new(32).expect("N_d = 32 live grid");
        let baseline = live_baseline(&eng.ctx, &model, report.final_planet_id, grid)
            .expect("live baseline from coupled Earthlike ReadModel");
        let release_pos = model
            .anchored_headers
            .iter()
            .filter(|h| h.kind_id == KIND_VOLCANO && h.death_time_s.is_none())
            .max_by(|a, b| {
                a.birth_time_s
                    .total_cmp(&b.birth_time_s)
                    .then(a.stable_id.cmp(&b.stable_id))
            })
            .map_or([0.0, 0.0, 1.0], |h| h.pos_unit);
        let tracers = vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()];
        let cmds = [
            LiveCommand::new(
                1,
                0,
                "m7.qual",
                LiveAction::PointRelease {
                    pos_unit: release_pos,
                    tracer: "volcanic_ash".into(),
                    mass_kg: 1.0e10,
                },
            ),
            LiveCommand::new(
                2,
                1,
                "m7.qual",
                LiveAction::SolarFluxMultiplier { factor: 0.95 },
            ),
        ];

        // Engine A: continuous 5-day advance.
        let mut live_a =
            LiveDynamicsEngine::new(baseline.clone(), tracers.clone()).expect("live engine A");
        for cmd in &cmds {
            live_a.apply_command(cmd.clone()).expect("cmd A");
        }
        let snap_a = live_a.step_days(5).expect("step A 5 days");
        let blob_a = export_cubemap(&snap_a).expect("export cubemap A");
        let ash_residual = live_a
            .tracer_inventory("volcanic_ash")
            .expect("ash inventory")
            .relative_residual();

        // Engine B: 2 days -> checkpoint roundtrip -> remaining 3 days (determinism check).
        let mut live_b = LiveDynamicsEngine::new(baseline, tracers).expect("live engine B");
        for cmd in &cmds {
            live_b.apply_command(cmd.clone()).expect("cmd B");
        }
        live_b.step_days(2).expect("step B 2 days");
        let ckpt = live_b.to_bytes();
        let mut live_b = LiveDynamicsEngine::from_bytes(&ckpt).expect("restore live engine B");
        let snap_b = live_b.step_days(3).expect("step B 3 days");
        let blob_b = export_cubemap(&snap_b).expect("export cubemap B");

        Some((blob_a, blob_b, ash_residual))
    } else {
        None
    };

    WorldOutcome {
        tidal_j: st.mantle.thermal.ledger.tidal_j,
        report,
        model,
        aether_column_contrast,
        orbis_cubemap_bytes,
        elapsed_s: t0.elapsed().as_secs_f64(),
    }
}

#[test]
fn m7_five_world_planetary_diversity_and_orbis_cubemap() {
    let t_all = Instant::now();
    let outcomes: BTreeMap<PresetKind, WorldOutcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = PresetKind::ALL
            .iter()
            .map(|&preset| (preset, scope.spawn(move || run_world(preset, 2027))))
            .collect();
        handles
            .into_iter()
            .map(|(preset, h)| (preset, h.join().unwrap()))
            .collect()
    });

    eprintln!("\n=== M7 5-World Planetary Diversity Gate (seed 2027, N=8, 10 Myr + finisher) ===");
    eprintln!(
        "{:<15} {:<10} {:>7} {:>8} {:>9} {:>8} {:>7} {:>7} {:>10} {:>6}",
        "preset",
        "lid",
        "g_m/s2",
        "T_surf_K",
        "CO2_ppm",
        "q_mW/m2",
        "v_cm/y",
        "hadley",
        "max_cons",
        "wall_s"
    );

    let mut planet_ids = BTreeSet::new();
    for (preset, out) in &outcomes {
        let r = &out.report;
        let max_cons = r
            .conservation
            .records
            .iter()
            .map(|rec| rec.residual_rel)
            .fold(0.0, f64::max);
        eprintln!(
            "{:<15} {:<10} {:>7.2} {:>8.1} {:>9.0} {:>8.2} {:>7.2} {:>7.2} {:>10.2e} {:>6.2}",
            preset.name(),
            r.lid_regime,
            out.model.body_params.gravity_m_s2,
            r.mean_surface_temp_k,
            r.co2_ppm,
            r.mean_heat_flow_mw_m2,
            r.rms_plate_speed_cm_yr,
            r.hadley_extent_rad,
            max_cons,
            out.elapsed_s
        );
        assert_ne!(r.final_planet_id, PlanetId(ContentHash::ZERO));
        assert!(
            r.conservation.records.iter().all(|rec| rec.passed),
            "{preset:?} failed a conservation ledger"
        );
        assert!(
            max_cons <= 1e-9,
            "{preset:?} max conservation residual {max_cons:e} > 1e-9"
        );
        assert!(r.live.is_some(), "{preset:?} missing live dynamics handoff");
        planet_ids.insert(r.final_planet_id);
    }
    assert_eq!(
        planet_ids.len(),
        5,
        "all 5 presets must yield distinct PlanetIds"
    );

    let earth = &outcomes[&PresetKind::Earthlike];
    let mars = &outcomes[&PresetKind::Marslike];
    let venus = &outcomes[&PresetKind::Venuslike];
    let europa = &outcomes[&PresetKind::EuropaIce];
    let aether = &outcomes[&PresetKind::AetherFantasy];

    // 1. Lid regime separation.
    assert_eq!(earth.report.lid_regime, "mobile");
    assert_eq!(mars.report.lid_regime, "stagnant");
    assert_eq!(venus.report.lid_regime, "episodic");
    assert_eq!(aether.report.lid_regime, "mobile");

    // 2. Surface temperature ordering across icy, cold arid, temperate, and runaway greenhouse.
    assert!(europa.report.mean_surface_temp_k < 130.0);
    assert!(mars.report.mean_surface_temp_k < 250.0);
    assert!((260.0..=310.0).contains(&earth.report.mean_surface_temp_k));
    assert!(venus.report.mean_surface_temp_k > 700.0);
    assert!(
        europa.report.mean_surface_temp_k < mars.report.mean_surface_temp_k
            && mars.report.mean_surface_temp_k < earth.report.mean_surface_temp_k
            && earth.report.mean_surface_temp_k < venus.report.mean_surface_temp_k
    );

    // 3. Gravity and interior profile separation.
    let g_europa = europa.model.body_params.gravity_m_s2;
    let g_mars = mars.model.body_params.gravity_m_s2;
    let g_venus = venus.model.body_params.gravity_m_s2;
    let g_earth = earth.model.body_params.gravity_m_s2;
    assert!(g_europa < g_mars && g_mars < g_venus && g_venus < g_earth);
    assert!(
        max_edifice_height_m(g_mars).unwrap() > 2.0 * max_edifice_height_m(g_earth).unwrap(),
        "Mars lower gravity must support > 2x taller volcanic shields"
    );
    let earth_moho_min = earth
        .model
        .interior
        .iter()
        .map(|i| i.moho_depth_m)
        .fold(f32::MAX, f32::min);
    let earth_moho_max = earth
        .model
        .interior
        .iter()
        .map(|i| i.moho_depth_m)
        .fold(0.0f32, f32::max);
    assert!(
        earth_moho_max > 2.0 * earth_moho_min,
        "Earth continental vs oceanic Moho contrast missing: {earth_moho_min}..{earth_moho_max}"
    );
    let cmb_depths: BTreeSet<u32> = [earth, mars, venus, europa]
        .iter()
        .map(|w| w.model.interior[0].cmb_depth_m.to_bits())
        .collect();
    assert_eq!(
        cmb_depths.len(),
        4,
        "distinct CMB depths across four body classes"
    );

    // 4. Mars dry surface and high CO2; Venus retrograde spin, global Hadley cell, near-isothermal.
    assert!(
        f32_plane(&mars.model, FIELD_OCEAN)
            .iter()
            .all(|&o| o == 0.0)
    );
    assert!(mars.report.co2_ppm > 9.0e5);
    assert!(venus.model.body_params.obliquity_rad > std::f64::consts::FRAC_PI_2);
    assert!(venus.report.hadley_extent_rad > 1.5);
    let meridional_contrast_k = |model: &ReadModel| -> f64 {
        let mesh = CubedSphere::new(model.face_res, model.spec.radius_m).unwrap();
        let temps = f32_plane(model, FIELD_MEAN_TEMP);
        let (mut eq_sum, mut eq_a, mut pol_sum, mut pol_a) = (0.0, 0.0, 0.0, 0.0);
        for (c, (&pos, &area)) in mesh.pos.iter().zip(&mesh.area_m2).enumerate() {
            let abs_lat = pos[1].clamp(-1.0, 1.0).asin().abs();
            if abs_lat < 30.0_f64.to_radians() {
                eq_sum += f64::from(temps[c]) * area;
                eq_a += area;
            } else if abs_lat > 60.0_f64.to_radians() {
                pol_sum += f64::from(temps[c]) * area;
                pol_a += area;
            }
        }
        (eq_sum / eq_a) - (pol_sum / pol_a)
    };
    let venus_meridional = meridional_contrast_k(&venus.model);
    let mars_meridional = meridional_contrast_k(&mars.model);
    assert!(
        venus_meridional.abs() < 5.0,
        "Venus equator-to-pole contrast {venus_meridional:.2} K exceeds global Hadley expectation"
    );
    assert!(
        mars_meridional > 10.0 && mars_meridional > 3.0 * venus_meridional.abs(),
        "Mars equator-to-pole contrast {mars_meridional:.2} K vs Venus {venus_meridional:.2} K"
    );
    let venus_t = f32_plane(&venus.model, FIELD_MEAN_TEMP);
    let venus_spread = f64::from(
        venus_t.iter().copied().fold(f32::MIN, f32::max)
            - venus_t.iter().copied().fold(f32::MAX, f32::min),
    );
    assert!(
        venus_spread / venus.report.mean_surface_temp_k < 0.05,
        "Venus relative spread {:.3} ({venus_spread:.2} K) too wide",
        venus_spread / venus.report.mean_surface_temp_k
    );

    // 5. Non-silicate Europa ice strata and subsurface ocean interior.
    let ecat = europa_catalog().expect("europa catalog");
    assert_eq!(
        ecat.resolve("granite").unwrap_err().code,
        ErrorCode::UnknownMaterial
    );
    let silicate_core = ecat.resolve("deeptime:silicate_core").unwrap();
    let europa_rock = match &europa.model.fields[&FIELD_ROCK].buffer {
        FieldBuffer::U16(v) => v,
        other => panic!("europa rock plane wrong dtype: {other:?}"),
    };
    assert!(
        europa_rock.iter().all(|&id| id != silicate_core.0),
        "silicate_core leaked onto Europa ice surface"
    );
    for unit in europa.model.strata.iter().flat_map(|s| &s.units) {
        let fam = &europa
            .model
            .material_catalog
            .get(unit.material_id)
            .unwrap()
            .family;
        assert!(
            fam.starts_with("ice"),
            "non-ice family '{fam}' found in Europa ice-shell strata"
        );
        assert!(
            unit.attained_pt.is_none(),
            "silicate metamorphism must not run on non-silicate ice strata"
        );
    }
    assert!(
        f32_plane(&europa.model, FIELD_ICE_SHELL)
            .iter()
            .all(|&h| h > 10_000.0)
    );
    assert!(
        europa
            .model
            .interior
            .iter()
            .all(|i| i.moho_depth_m > 10_000.0)
    );
    assert!(europa.tidal_j > 0.0, "Europa must accumulate tidal heating");

    // 6. Aether extension channel buoyancy and basal heat coupling.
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
    let flux_min = flux.iter().copied().fold(f32::MAX, f32::min);
    let flux_max = flux.iter().copied().fold(f32::MIN, f32::max);
    assert!(flux_max > flux_min, "aether flux must vary spatially");
    let (h_coupled, h_plain, q_coupled, q_plain) =
        aether.aether_column_contrast.expect("aether contrast");
    assert!(
        h_coupled > h_plain,
        "aether buoyancy must lift column ({h_coupled} <= {h_plain})"
    );
    assert!(
        q_coupled > q_plain,
        "aether heat coupling must raise surface heat flow ({q_coupled} <= {q_plain})"
    );
    assert!(
        aether.tidal_j > earth.tidal_j,
        "aether basal heat must enter mantle thermal ledger"
    );
    assert!(aether.report.mean_heat_flow_mw_m2 > earth.report.mean_heat_flow_mw_m2);

    // 7. Deterministic LiveDynamicsEngine + 30,824-byte OrbisCubemap export from coupled Earthlike.
    let (blob_a, blob_b, ash_residual) = earth
        .orbis_cubemap_bytes
        .as_ref()
        .expect("earthlike Orbis cubemap");
    let expected_bytes = CUBEMAP_HEADER_BYTES + 6 * 32 * 32 * CUBEMAP_CHANNELS;
    assert_eq!(expected_bytes, 30_824);
    assert_eq!(
        blob_a.len(),
        30_824,
        "OrbisCubemap at N_d=32 must be exactly 30,824 bytes"
    );
    assert_eq!(
        blob_a, blob_b,
        "OrbisCubemap export must be bit-identical across checkpoint/resume"
    );
    assert!(
        *ash_residual < 1e-9,
        "live volcanic ash mass conservation residual {ash_residual:e} >= 1e-9"
    );
    let decoded = DecodedCubemap::decode(blob_a).expect("decode 30,824-byte OrbisCubemap");
    assert_eq!(decoded.header.n_d, 32);
    assert_eq!(decoded.header.planet_id, earth.report.final_planet_id);
    assert_eq!(decoded.header.elapsed_days, 5);
    assert_eq!(decoded.header.overlay_epoch, 5);
    assert_eq!(decoded.header.applied_cmd_seq, 2);
    assert!(
        decoded.header.channel_scale[CH_ASH] > 0.0,
        "volcanic ash release must appear in OrbisCubemap ash channel"
    );
    assert!((decoded.header.solar_flux_mult - 0.95).abs() < 1e-5);

    eprintln!(
        "5-world gate + 30,824-byte OrbisCubemap (hash {}) verified in {:.2}s.\n",
        &ContentHash::of_bytes(blob_a).to_hex()[..12],
        t_all.elapsed().as_secs_f64()
    );
}
