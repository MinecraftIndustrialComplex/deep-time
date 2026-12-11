// SPDX-License-Identifier: MPL-2.0
//! Fast isolated tests for the live overlay (whole module targets < 2 s).

use crate::cubemap::{CH_ASH, CH_FALLOUT, CH_MAGMA_GLOW, CH_SEA_ICE, CH_SNOW};
use crate::overlay::{dot, unit};
use crate::*;
use deeptime_model::{
    AdvectionRule, ContentHash, DenseFieldPlane, DiffSemantics, FieldBuffer, FieldCatalog,
    FieldDType, FieldDesc, FieldId, FrameClass, InteriorProfile, MaterialCatalog, PlanetBodyParams,
    PlanetSpec, ProvinceGraph, ReadModel, RunId, SimEra, SplitMergeRule, StrataStack,
};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Instant;

fn pid() -> PlanetId {
    PlanetId(ContentHash::of_bytes(b"live-test-planet"))
}

fn baseline(n_d: u32) -> LiveBaseline {
    LiveBaseline::idealized_earthlike(LiveGridSpec::new(n_d).unwrap(), pid()).unwrap()
}

fn engine(n_d: u32) -> LiveDynamicsEngine {
    LiveDynamicsEngine::new(
        baseline(n_d),
        vec![TracerSpec::fallout_cs137(), TracerSpec::volcanic_ash()],
    )
    .unwrap()
}

fn release(seq: u64, day: u64, pos: [f64; 3], tracer: &str, kg: f64) -> LiveCommand {
    LiveCommand::new(
        seq,
        day,
        "test",
        LiveAction::PointRelease {
            pos_unit: unit(pos),
            tracer: tracer.into(),
            mass_kg: kg,
        },
    )
}

#[test]
fn grid_areas_are_exact_and_topology_is_closed() {
    for n_d in [16, 32] {
        let topo = LiveTopology::build(LiveGridSpec::new(n_d).unwrap()).unwrap();
        let rel = (topo.total_area_unit() - 4.0 * PI).abs() / (4.0 * PI);
        assert!(rel < 1e-12, "N_d={n_d} area rel err {rel:e}");
        assert_eq!(topo.edges.len(), 12 * (n_d * n_d) as usize);
        let r = 6_371_000.0;
        let total: f64 = topo.area_m2(r).iter().sum();
        assert!((total - 4.0 * PI * r * r).abs() / (4.0 * PI * r * r) < 1e-12);
    }
    assert_eq!(
        LiveGridSpec::new(24).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
}

#[test]
fn step_is_fast_finite_and_snapshot_is_small() {
    let mut e = engine(32);
    let t = Instant::now();
    let snap = e.step_days(1).unwrap();
    let dt = t.elapsed();
    assert!(dt.as_millis() < 400, "step_days(1) took {dt:?}");
    for v in [
        &snap.temp_k,
        &snap.snow_depth_m,
        &snap.sea_ice_m,
        &snap.magma_glow,
    ] {
        assert!(v.iter().all(|x| x.is_finite()));
    }
    assert!(snap.temp_k.iter().all(|&t| (150.0..360.0).contains(&t)));
    assert!(snap.approx_bytes() < 1_000_000, "{}", snap.approx_bytes());
    assert_eq!(snap.overlay_epoch, 1);
    assert_eq!(snap.elapsed_days, 1);
    assert_eq!(snap.planet_id, pid());
    let shared: Arc<LiveOverlaySnapshot> = Arc::clone(&snap);
    assert_eq!(Arc::strong_count(&shared), 2);
}

#[test]
fn tracer_mass_closes_across_cube_seams_under_strong_winds() {
    let mut b = baseline(16);
    b.wind_east_m_s.iter_mut().for_each(|w| *w = 70.0);
    b.wind_north_m_s.iter_mut().for_each(|w| *w = 25.0);
    let mut e = LiveDynamicsEngine::new(
        b,
        vec![TracerSpec::fallout_cs137(), TracerSpec::volcanic_ash()],
    )
    .unwrap();
    // release at a cube vertex (three faces meet) and near an edge
    e.apply_command(release(1, 0, [1.0, 1.0, 1.0], "fallout_cs137", 3.7e9))
        .unwrap();
    e.apply_command(release(2, 0, [1.0, 0.999, 0.1], "volcanic_ash", 1.0e12))
        .unwrap();
    let snap = e.step_days(12).unwrap();
    let stats = e.last_step_stats();
    assert!(
        stats.substeps > 4,
        "expected CFL substepping, got {stats:?}"
    );
    assert!(stats.max_daily_cfl > 1.0);
    assert!(stats.max_substep_cfl <= 0.45 + 1e-12);
    for (name, kg) in [("fallout_cs137", 3.7e9), ("volcanic_ash", 1.0e12)] {
        let inv = e.tracer_inventory(name).unwrap();
        assert!((inv.released_kg - kg).abs() < 1e-3);
        assert!(
            inv.relative_residual() < 1e-11,
            "{name}: residual {:e} ({inv:?})",
            inv.relative_residual()
        );
        assert!(inv.deposited_kg > 0.0);
    }
    // the plume must really have crossed seams: mass present on several faces
    let layer = snap.tracer("volcanic_ash").unwrap();
    let n = snap.grid.n_d() as usize;
    let mut faces = [false; 6];
    for (i, (a, d)) in layer
        .airborne_kg_m2
        .iter()
        .zip(&layer.deposited_kg_m2)
        .enumerate()
    {
        if a + d > 0.0 {
            faces[i / (n * n)] = true;
        }
    }
    assert!(faces.iter().filter(|&&f| f).count() >= 3, "{faces:?}");
}

#[test]
fn unknown_tracer_is_an_explicit_error_never_a_silent_fallback() {
    let mut e = engine(16);
    let err = e
        .apply_command(release(1, 0, [0.0, 0.0, 1.0], "not_a_tracer", 1.0))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    assert!(err.message.contains("not_a_tracer"));
    assert_eq!(e.accepted_cmd_seq(), 0);
    assert_eq!(
        e.tracer_inventory("not_a_tracer").unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(e.tracer_names(), vec!["fallout_cs137", "volcanic_ash"]);

    // dynamic registration works, conflicting re-registration does not
    let mut custom = TracerSpec::volcanic_ash();
    custom.name = "aether_miasma".into();
    custom.class = TracerClass::Other;
    e.register_tracer(custom.clone()).unwrap();
    e.register_tracer(custom.clone()).unwrap();
    custom.half_life_days = 5.0;
    assert_eq!(
        e.register_tracer(custom).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    e.apply_command(release(1, 0, [0.0, 0.0, 1.0], "aether_miasma", 10.0))
        .unwrap();
    e.step_days(1).unwrap();
    assert!(
        e.tracer_inventory("aether_miasma")
            .unwrap()
            .relative_residual()
            < 1e-11
    );
}

#[test]
fn commands_are_idempotent_and_ordered() {
    let mut e = engine(16);
    let c1 = LiveCommand::new(
        1,
        0,
        "orbis",
        LiveAction::SolarFluxMultiplier { factor: 0.8 },
    );
    e.apply_command(c1.clone()).unwrap();
    e.apply_command(c1.clone()).unwrap(); // redelivery: documented no-op
    assert_eq!(e.accepted_cmd_seq(), 1);

    // gap is out of order
    let gap = release(3, 0, [0.0, 0.0, 1.0], "fallout_cs137", 1.0);
    assert_eq!(
        e.apply_command(gap).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(e.accepted_cmd_seq(), 1);
    // seq 0 reserved
    assert_eq!(
        e.apply_command(LiveCommand::new(0, 0, "x", c1.action.clone()))
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );

    let mut a = engine(16);
    a.apply_command(c1.clone()).unwrap();
    let before = a.step_days(3).unwrap();
    a.apply_command(c1).unwrap(); // late redelivery changes nothing
    let after_noop = a.step_days(0).unwrap();
    assert_eq!(before, after_noop);
    assert_eq!(after_noop.applied_cmd_seq, 1);
    assert!(after_noop.solar_flux_mult.iter().all(|&m| m == 0.8));

    // past effective day rejected
    assert_eq!(
        a.apply_command(LiveCommand::new(
            2,
            1,
            "x",
            LiveAction::SolarFluxMultiplier { factor: 1.0 }
        ))
        .unwrap_err()
        .code,
        ErrorCode::InvalidConfig
    );
}

fn scripted(e: &mut LiveDynamicsEngine) {
    e.apply_command(release(1, 2, [1.0, 0.2, 0.3], "fallout_cs137", 5.0e8))
        .unwrap();
    e.apply_command(LiveCommand::new(
        2,
        3,
        "volcano",
        LiveAction::StratosphericAerosol {
            mass_tg: 20.0,
            tau_days: 300.0,
        },
    ))
    .unwrap();
    e.apply_command(LiveCommand::new(
        3,
        7,
        "rift",
        LiveAction::MagmaThermalPulse {
            pos_unit: unit([0.0, 1.0, 0.1]),
            radius_m: 40_000.0,
            heat_w_m2: 600.0,
            decay_days: 6.0,
        },
    ))
    .unwrap();
}

#[test]
fn save_reload_is_equivalent_to_continuous_stepping() {
    let mut a = engine(16);
    scripted(&mut a);
    let full = a.step_days(10).unwrap();

    let mut b = engine(16);
    scripted(&mut b);
    b.step_days(5).unwrap();
    // seq 3 (day 7) is still pending across the checkpoint
    assert_eq!(b.applied_cmd_seq(), 2);
    let bytes = b.to_bytes();
    let mut c = LiveDynamicsEngine::from_bytes(&bytes).unwrap();
    assert_eq!(c.overlay_epoch(), 5);
    assert_eq!(c.elapsed_days(), 5);
    assert_eq!(c.accepted_cmd_seq(), 3);
    let resumed = c.step_days(5).unwrap();
    assert_eq!(*full, *resumed);
    assert_eq!(full.applied_cmd_seq, 3);
    assert_eq!(full.overlay_epoch, 10);
    assert_eq!(a.to_bytes(), c.to_bytes());

    // corruption is explicit
    let mut bad = bytes.clone();
    bad[100] ^= 0xff;
    assert_eq!(
        LiveDynamicsEngine::from_bytes(&bad).unwrap_err().code,
        ErrorCode::CorruptArchive
    );
    assert_eq!(
        LiveDynamicsEngine::from_bytes(&bytes[..bytes.len() - 20])
            .unwrap_err()
            .code,
        ErrorCode::CorruptArchive
    );
}

#[test]
fn physics_responds_sensibly() {
    // seasons: northern high-latitude land is colder at day ~270 than at day ~91
    let mut e = engine(16);
    let topo = LiveTopology::build(e.grid()).unwrap();
    let north_land: Vec<usize> = (0..topo.center.len())
        .filter(|&i| topo.lat_rad[i] > 0.6 && e.baseline().land_frac[i] > 0.5)
        .collect();
    assert!(!north_land.is_empty());
    let mean = |s: &LiveOverlaySnapshot| -> f32 {
        north_land.iter().map(|&i| s.temp_k[i]).sum::<f32>() / north_land.len() as f32
    };
    let mut summer = 0.0;
    let mut winter = 0.0;
    for _ in 0..4 {
        // run whole years to approach a periodic state
        e.step_days(365).unwrap();
    }
    summer += mean(&e.step_days(91).unwrap());
    winter += mean(&e.step_days(182).unwrap());
    assert!(summer > winter + 5.0, "summer {summer} winter {winter}");

    // aerosol cooling and solar flux forcing
    let mut cool = engine(16);
    let mut ctl = engine(16);
    cool.apply_command(LiveCommand::new(
        1,
        0,
        "war",
        LiveAction::StratosphericAerosol {
            mass_tg: 150.0,
            tau_days: 700.0,
        },
    ))
    .unwrap();
    let (c, k) = (cool.step_days(60).unwrap(), ctl.step_days(60).unwrap());
    let avg = |s: &LiveOverlaySnapshot| s.temp_k.iter().sum::<f32>() / s.temp_k.len() as f32;
    assert!(avg(&k) - avg(&c) > 4.0, "{} vs {}", avg(&k), avg(&c));
    assert!(c.aerosol_optical_depth[0] > 1.0);
    assert!(c.sea_ice_m.iter().sum::<f32>() > k.sea_ice_m.iter().sum::<f32>());

    // magma pulse glows and heats, then decays away
    let mut m = engine(16);
    let pos = unit([1.0, 0.1, 0.1]);
    m.apply_command(LiveCommand::new(
        1,
        0,
        "rift",
        LiveAction::MagmaThermalPulse {
            pos_unit: pos,
            radius_m: 80_000.0,
            heat_w_m2: 2000.0,
            decay_days: 4.0,
        },
    ))
    .unwrap();
    let s1 = m.step_days(1).unwrap();
    let col = query_column(&s1, pos).unwrap();
    assert!(col.magma_glow > 0.9, "glow {}", col.magma_glow);
    let s2 = m.step_days(60).unwrap();
    assert!(query_column(&s2, pos).unwrap().magma_glow < 1e-3);
}

#[test]
fn column_query_is_target_state_and_idempotent() {
    let mut e = engine(16);
    let site = unit([0.3, -0.5, 0.8]);
    e.apply_command(release(1, 0, site, "fallout_cs137", 1.0e9))
        .unwrap();
    let snap = e.step_days(3).unwrap();
    let a = query_column(&snap, site).unwrap();
    let b = query_column(&snap, site).unwrap();
    assert_eq!(a, b);
    assert!(a.fallout_deposition_kg_m2() > 0.0);
    assert_eq!(a.overlay_epoch, 3);
    assert_eq!(a.temp_k, snap.temp_k[a.cell as usize]);
    // any direction within the same cell gives the same target state
    let nudged = unit([site[0] + 1e-9, site[1], site[2]]);
    assert_eq!(query_column(&snap, nudged).unwrap(), a);
    assert!(dot(site, site) > 0.0);
    assert_eq!(
        query_column(&snap, [0.0; 3]).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
}

#[test]
fn orbis_cubemap_is_tiny_and_round_trips() {
    let mut e = engine(32);
    scripted(&mut e);
    e.apply_command(release(4, 0, [0.5, 0.5, 0.2], "volcanic_ash", 4.0e11))
        .unwrap();
    let snap = e.step_days(9).unwrap();
    let blob = export_cubemap(&snap).unwrap();
    assert!(blob.len() < 32 * 1024, "{} bytes", blob.len());
    assert_eq!(blob.len(), 104 + 6 * 32 * 32 * 5);

    let cm = DecodedCubemap::decode(&blob).unwrap();
    assert_eq!(cm.header.n_d, 32);
    assert_eq!(cm.header.planet_id, snap.planet_id);
    assert_eq!(cm.header.overlay_epoch, 9);
    assert_eq!(cm.header.applied_cmd_seq, snap.applied_cmd_seq);
    let ash = snap.tracer("volcanic_ash").unwrap();
    let fall = snap.tracer("fallout_cs137").unwrap();
    let n = 32usize;
    for face in 0..6 {
        for j in 0..n {
            for i in 0..n {
                let idx = (face * n + j) * n + i;
                let expect = [
                    snap.snow_depth_m[idx],
                    snap.sea_ice_m[idx],
                    ash.airborne_kg_m2[idx] + ash.deposited_kg_m2[idx],
                    fall.airborne_kg_m2[idx] + fall.deposited_kg_m2[idx],
                    snap.magma_glow[idx],
                ];
                for (ch, want) in [CH_SNOW, CH_SEA_ICE, CH_ASH, CH_FALLOUT, CH_MAGMA_GLOW]
                    .into_iter()
                    .zip(expect)
                {
                    let got = cm.value(ch, face, i, j).unwrap();
                    assert!(
                        (got - want).abs() <= cm.max_quantization_error(ch) * 1.001 + 1e-6,
                        "ch {ch} face {face} ({i},{j}): {got} vs {want}"
                    );
                }
            }
        }
    }
    assert!(cm.header.channel_scale[CH_ASH] > 0.0);
    assert!(cm.header.channel_scale[CH_MAGMA_GLOW] > 0.0);
    assert!(cm.value_at_dir(CH_SNOW, [0.0, 0.0, 1.0]).unwrap() >= 0.0);

    // bounds + corruption verification
    assert_eq!(
        cm.raw(0, 6, 0, 0).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(
        cm.raw(5, 0, 0, 0).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    let mut bad = blob.clone();
    bad[200] ^= 1;
    assert_eq!(
        DecodedCubemap::decode(&bad).unwrap_err().code,
        ErrorCode::CorruptArchive
    );
    assert_eq!(
        DecodedCubemap::decode(&blob[..500]).unwrap_err().code,
        ErrorCode::CorruptArchive
    );
    let mut lz = blob.clone();
    lz[10] = 1;
    assert_eq!(
        DecodedCubemap::decode(&lz).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
}

// ---- baseline restriction from a ReadModel ------------------------------------------------

fn wind_field(name: &str, id: u32) -> FieldDesc {
    FieldDesc {
        id: FieldId(id),
        name: name.into(),
        dtype: FieldDType::F32,
        si_unit: "m/s".into(),
        frame: FrameClass::GeoField,
        advection: AdvectionRule::IntensiveAreaWeighted,
        split_merge: SplitMergeRule::AreaWeightedMean,
        diff: DiffSemantics::ContinuousSubtract,
        owner_stage: "climate".into(),
    }
}

fn read_model(with_wind: bool) -> ReadModel {
    let spec = PlanetSpec::earthlike();
    let body = PlanetBodyParams::earth_present(&spec);
    let mut fc = FieldCatalog::core_default();
    let res = 32u32;
    let cells = 6 * (res * res) as usize;
    let mut fields = BTreeMap::new();
    let mut put = |fc: &FieldCatalog, name: &str, vals: Vec<f32>| {
        let id = fc.get_by_name(name).unwrap().id;
        fields.insert(
            id,
            DenseFieldPlane {
                field_id: id,
                face_res: res,
                buffer: FieldBuffer::F32(vals),
            },
        );
    };
    put(
        &fc,
        "surface.elevation_m",
        (0..cells)
            .map(|i| if i % 3 == 0 { 400.0 } else { -2000.0 })
            .collect(),
    );
    put(&fc, "climate.mean_temp_k", vec![285.0; cells]);
    put(&fc, "climate.precip_m_s", vec![3.0e-8; cells]);
    if with_wind {
        fc.register(wind_field("climate.wind_east_m_s", 7001))
            .unwrap();
        fc.register(wind_field("climate.wind_north_m_s", 7002))
            .unwrap();
        put(&fc, "climate.wind_east_m_s", vec![10.0; cells]);
        put(&fc, "climate.wind_north_m_s", vec![0.0; cells]);
    }
    ReadModel {
        run_id: RunId(ContentHash::of_bytes(b"live-run")),
        era: SimEra::DeepTime,
        epoch: 1,
        sim_time_s: 0.0,
        face_res: res,
        spec,
        body_params: body,
        field_catalog: fc,
        material_catalog: MaterialCatalog::earthlike_default().unwrap(),
        fields,
        strata: vec![StrataStack::default(); cells],
        interior: vec![InteriorProfile::earth_continental_default(); cells],
        anchored_headers: Vec::new(),
        anchored_payloads: BTreeMap::new(),
        events: Vec::new(),
        provinces: ProvinceGraph::default(),
    }
}

#[test]
fn baseline_restricts_read_model_without_holding_it() {
    let rm = read_model(false);
    let id = rm.compute_planet_id();
    let grid = LiveGridSpec::new(16).unwrap();
    let b = LiveBaseline::from_read_model(&rm, id, grid).unwrap();
    assert_eq!(b.planet_id, id);
    assert_eq!(b.wind_source, WindSource::ZonalClimatology);
    assert!(b.mean_temp_k.iter().all(|&t| (t - 285.0).abs() < 1e-3));
    assert!(b.land_frac.iter().all(|&f| (0.0..=1.0).contains(&f)));
    assert!(b.land_frac.iter().any(|&f| f > 0.0));
    assert!((b.planet_radius_m - rm.body_params.radius_m).abs() < 1.0);
    drop(rm); // the baseline owns plain arrays only
    let mut e = LiveDynamicsEngine::new(b, vec![TracerSpec::fallout_cs137()]).unwrap();
    assert!(e.step_days(2).unwrap().temp_k.iter().all(|t| t.is_finite()));

    // required plane missing => explicit UnknownField, never a fabricated planet
    let mut missing = read_model(false);
    let precip = missing
        .field_catalog
        .get_by_name("climate.precip_m_s")
        .unwrap()
        .id;
    missing.fields.remove(&precip);
    assert_eq!(
        LiveBaseline::from_read_model(&missing, id, grid)
            .unwrap_err()
            .code,
        ErrorCode::UnknownField
    );
}

#[test]
fn baseline_restricts_published_wind_in_3d() {
    let rm = read_model(true);
    let b =
        LiveBaseline::from_read_model(&rm, rm.compute_planet_id(), LiveGridSpec::new(16).unwrap())
            .unwrap();
    assert_eq!(b.wind_source, WindSource::ReadModelFields);
    // a uniform "10 m/s east" field restricts to ~10 m/s east, ~0 north
    let mean_e: f32 = b.wind_east_m_s.iter().sum::<f32>() / b.wind_east_m_s.len() as f32;
    let max_n = b.wind_north_m_s.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    assert!((mean_e - 10.0).abs() < 0.5, "{mean_e}");
    assert!(max_n < 0.5, "{max_n}");
}

#[test]
fn baseline_falls_back_to_zonal_wind_when_catalog_lists_stripped_wind_planes() {
    // Slim planet-client archives retain the full field_catalog while stripping non-synthesis
    // wind planes from rm.fields. LiveBaseline::from_read_model must fall back to ZonalClimatology
    // instead of failing with UnknownField, while still rejecting half-populated wind pairs.
    let mut rm = read_model(true);
    let id_e = rm
        .field_catalog
        .get_by_name("climate.wind_east_m_s")
        .unwrap()
        .id;
    let id_n = rm
        .field_catalog
        .get_by_name("climate.wind_north_m_s")
        .unwrap()
        .id;
    let plane_e = rm.fields.remove(&id_e).unwrap();
    let grid = LiveGridSpec::new(16).unwrap();

    // Only north wind present => explicit InvalidConfig.
    assert_eq!(
        LiveBaseline::from_read_model(&rm, rm.compute_planet_id(), grid)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );

    // Neither wind plane present (both still registered in catalog) => ZonalClimatology.
    rm.fields.remove(&id_n).unwrap();
    let b = LiveBaseline::from_read_model(&rm, rm.compute_planet_id(), grid).unwrap();
    assert_eq!(b.wind_source, WindSource::ZonalClimatology);
    assert!(b.wind_east_m_s.iter().all(|v| v.is_finite()));
    assert!(b.wind_north_m_s.iter().all(|v| v.is_finite()));

    // Only east wind present => explicit InvalidConfig.
    rm.fields.insert(id_e, plane_e);
    assert_eq!(
        LiveBaseline::from_read_model(&rm, rm.compute_planet_id(), grid)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );
}
