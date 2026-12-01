// SPDX-License-Identifier: MPL-2.0
//! `ColumnModel` checks and the Gate #4 flexure fixtures (Kelvin disk load, 1 km erosion).

use super::kelvin::point_load_deflection;
use super::*;
use crate::mesh::{CubedSphere, geodesic_angle};
use crate::solver::{DEFAULT_BENDING_STAB_CS, LinearSolver, assemble_bending_operator};
use deeptime_model::{ErrorCode, MaterialLawCoupling, PlanetSpec};
use std::collections::BTreeMap;

fn model() -> ColumnModel {
    let params = ColumnParams::silicate_from_spec(&PlanetSpec::earthlike(), 288.0).unwrap();
    ColumnModel::new(params, Vec::new()).unwrap()
}

fn column(sed: f64, felsic: f64, mafic: f64, age: f64) -> ColumnInput {
    ColumnInput {
        sediment_thickness_m: sed,
        felsic_thickness_m: felsic,
        mafic_thickness_m: mafic,
        thermal_age_myr: age,
        mantle_delta_t_k: 0.0,
        ice_thickness_m: 0.0,
        water_depth_m: 0.0,
        extension_channels: BTreeMap::new(),
    }
}

#[test]
fn erf_is_accurate() {
    // erf(0.5) = 0.520499877813047, erf(1) = 0.842700792949715, erf(3) = 0.999977909503001.
    assert!((erf(0.5) - 0.520_499_877_813_047).abs() < 1e-14);
    assert!((erf(1.0) - 0.842_700_792_949_715).abs() < 1e-14);
    assert!((erf(3.0) - 0.999_977_909_503_001).abs() < 1e-13);
    assert!((erf(-1.0) + 0.842_700_792_949_715).abs() < 1e-14);
}

#[test]
fn column_airy_identity_and_profile_are_consistent() {
    let m = model();
    let p = m.params().clone();
    let c = m
        .evaluate(&column(1_000.0, 30_000.0, 8_000.0, 500.0))
        .unwrap();
    assert_eq!(c.solid_thickness_m, 39_000.0);
    let h = c.solid_thickness_m - c.load_q_pa / (p.mantle_density_kg_m3 * p.gravity_m_s2);
    assert_eq!(c.airy_elev_m, h);
    assert_eq!(c.interior_profile.moho_depth_m, 39_000.0);
    assert!(c.interior_profile.lab_depth_m > c.interior_profile.moho_depth_m);
    let cmb = 6_371_000.0 * (1.0 - 0.546);
    assert!((c.interior_profile.cmb_depth_m as f64 - cmb).abs() < 1.0);
    let kinds: Vec<ColumnLayerKind> = c.density_profile.iter().map(|l| l.kind).collect();
    assert_eq!(
        kinds,
        vec![
            ColumnLayerKind::Sediment,
            ColumnLayerKind::FelsicCrust,
            ColumnLayerKind::MaficCrust,
            ColumnLayerKind::LithosphericMantle
        ]
    );
    // A continent stands well above a zero-age ridge.
    let ridge = m.evaluate(&column(0.0, 0.0, 7_000.0, 0.0)).unwrap();
    eprintln!(
        "column: continent h_A {:.0} m, ridge h_A {:.0} m, Te {:.1} km, strength {:.2e} N/m",
        c.airy_elev_m,
        ridge.airy_elev_m,
        c.te_m / 1e3,
        c.integrated_strength_n_m
    );
    assert!(c.airy_elev_m - ridge.airy_elev_m > 1_000.0);
    // Pure function: bit-identical repeated evaluation.
    assert_eq!(
        c,
        m.evaluate(&column(1_000.0, 30_000.0, 8_000.0, 500.0))
            .unwrap()
    );
}

#[test]
fn thermal_subsidence_matches_half_space_cooling() {
    let m = model();
    let p = m.params().clone();
    let dt_k = p.mantle_potential_temp_k - p.surface_temp_k;
    let h = |age: f64| m.evaluate(&column(0.0, 0.0, 0.0, age)).unwrap().airy_elev_m;
    for (t1, t2) in [(1.0, 25.0), (10.0, 80.0)] {
        let num = h(t1) - h(t2);
        let s =
            |t: f64| (p.thermal_diffusivity_m2_s * t * 3.155_76e13 / std::f64::consts::PI).sqrt();
        let exact = 2.0 * p.thermal_expansion_per_k * dt_k * (s(t2) - s(t1));
        eprintln!(
            "column: air-loaded subsidence {t1}->{t2} Myr {num:.1} m vs analytic {exact:.1} m"
        );
        assert!((num - exact).abs() / exact < 0.01);
    }
    // Older oceanic lithosphere is stiffer.
    let te = |age: f64| m.evaluate(&column(0.0, 0.0, 7_000.0, age)).unwrap().te_m;
    assert!(te(5.0) < te(30.0) && te(30.0) < te(100.0));
    eprintln!(
        "column: oceanic Te 5/30/100 Myr = {:.1}/{:.1}/{:.1} km",
        te(5.0) / 1e3,
        te(30.0) / 1e3,
        te(100.0) / 1e3
    );
}

#[test]
fn material_law_couplings_are_strict_and_physical() {
    let params = ColumnParams::silicate_from_spec(&PlanetSpec::earthlike(), 288.0).unwrap();
    let density = MaterialLawCoupling {
        channel_field: "fantasy.mana_density".to_string(),
        density_offset_kg_m3: -100.0,
        heat_flux_w_m2: 0.0,
        erodibility_mult: 2.0,
        albedo_offset: 0.05,
        critical_slope_offset: 0.0,
        weathering_mult: 1.0,
    };
    let heat = MaterialLawCoupling {
        channel_field: "fantasy.heat".to_string(),
        density_offset_kg_m3: 0.0,
        heat_flux_w_m2: 0.02,
        erodibility_mult: 1.0,
        albedo_offset: 0.0,
        critical_slope_offset: 0.0,
        weathering_mult: 1.0,
    };
    let m = ColumnModel::new(params.clone(), vec![density.clone(), heat]).unwrap();
    let mut input = column(0.0, 35_000.0, 0.0, 300.0);
    // Missing channel values: explicit error, never a silent zero.
    let err = m.evaluate(&input).unwrap_err();
    assert_eq!(err.code, ErrorCode::UnknownField);
    input
        .extension_channels
        .insert("fantasy.mana_density".into(), 0.0);
    input.extension_channels.insert("fantasy.heat".into(), 0.0);
    // Unknown channel: explicit error.
    let mut stray = input.clone();
    stray.extension_channels.insert("typo.channel".into(), 1.0);
    assert_eq!(
        m.evaluate(&stray).unwrap_err().code,
        ErrorCode::UnknownField
    );

    let base = m.evaluate(&input).unwrap();
    // Density coupling: lighter crust lowers the load by g * 100 * 35 km (plus the thermal
    // contraction of that density change, a factor (1 + alpha dT) < 1.04).
    let mut light = input.clone();
    light
        .extension_channels
        .insert("fantasy.mana_density".into(), 1.0);
    let on = m.evaluate(&light).unwrap();
    let dq_expect = -params.gravity_m_s2 * 100.0 * 35_000.0;
    let dq = on.load_q_pa - base.load_q_pa;
    assert!(
        ((dq - dq_expect) / dq_expect).abs() < 0.04,
        "dq {dq} vs {dq_expect}"
    );
    assert!(on.airy_elev_m > base.airy_elev_m);
    assert_eq!(on.surface_law.erodibility_mult, 2.0);
    assert!((on.surface_law.albedo_offset - 0.05).abs() < 1e-15);
    // Heat coupling: higher surface heat flow, a hotter and weaker lithosphere.
    let mut hot = input.clone();
    hot.extension_channels.insert("fantasy.heat".into(), 1.0);
    let warm = m.evaluate(&hot).unwrap();
    assert!(warm.surface_heat_flow_w_m2 > base.surface_heat_flow_w_m2 + 0.019);
    assert!(warm.te_m < base.te_m);
    assert!(warm.integrated_strength_n_m < base.integrated_strength_n_m);
    // Duplicate couplings are rejected at construction.
    assert!(ColumnModel::new(params, vec![density.clone(), density]).is_err());
}

// ---------------------------------------------------------------------------------------------
// Gate #4 flexure fixtures
// ---------------------------------------------------------------------------------------------

const G: f64 = 9.81;
const RHO_M: f64 = 3_300.0;
const RHO_ROCK: f64 = 2_700.0;

fn rigidity(te: f64) -> f64 {
    7.0e10 * te.powi(3) / (12.0 * (1.0 - 0.25f64.powi(2)))
}

fn disk_load_case(center: [f64; 3], label: &str) {
    // Stiff plate Te = 90 km (flexural parameter l ~ 109 km) on a 1125 km planet at N = 48
    // (h ~ 37 km, l/h ~ 3).
    let mesh = CubedSphere::new(48, 1_125_000.0).unwrap();
    let n = mesh.cell_count();
    let d = rigidity(90_000.0);
    let k = RHO_M * G;
    let ell = (d / k).powf(0.25);
    let radius = mesh.radius_m();
    let a = ell;
    let q0 = RHO_ROCK * G * 3_000.0;
    let dist: Vec<f64> = mesh
        .pos
        .iter()
        .map(|p| geodesic_angle(*p, center) * radius)
        .collect();
    let loaded: Vec<usize> = (0..n).filter(|&c| dist[c] <= a).collect();
    let mut dq = vec![0.0; n];
    for &c in &loaded {
        dq[c] = q0;
    }
    let solver = FlexureSolver::new();
    let (w, rep) = solver
        .solve_with_report(&mesh, &vec![d; n], &vec![k; n], &dq)
        .unwrap();
    // Analytic Kelvin reference for the same rasterized load (superposed point loads).
    let near: Vec<usize> = (0..n).filter(|&c| dist[c] < 6.0 * ell).collect();
    let mut w_ref = vec![0.0; n];
    for &i in &near {
        let mut s = 0.0;
        for &j in &loaded {
            let r = geodesic_angle(mesh.pos[i], mesh.pos[j]) * radius;
            s += point_load_deflection(q0 * mesh.area_m2[j], d, k, r);
        }
        w_ref[i] = s;
    }
    let peak_num = near.iter().map(|&i| w[i]).fold(f64::MIN, f64::max);
    let peak_ref = near.iter().map(|&i| w_ref[i]).fold(f64::MIN, f64::max);
    let airy = q0 / k;
    // Moat: unloaded cells still depressed by the plate (h = -w < 0 with no load).
    let moat: Vec<usize> = near
        .iter()
        .copied()
        .filter(|&i| dist[i] > a && dist[i] < 2.5 * ell && w_ref[i] > 0.0)
        .collect();
    let area: f64 = moat.iter().map(|&i| mesh.area_m2[i]).sum();
    let moat_num: f64 = moat.iter().map(|&i| w[i] * mesh.area_m2[i]).sum::<f64>() / area;
    let moat_ref: f64 = moat
        .iter()
        .map(|&i| w_ref[i] * mesh.area_m2[i])
        .sum::<f64>()
        / area;
    let peak_err = (peak_num - peak_ref).abs() / peak_ref;
    let moat_err = (moat_num - moat_ref).abs() / moat_ref;
    eprintln!(
        "gate4 kelvin disk ({label}): l={:.1} km, {} loaded cells, {} iters | peak dw {peak_num:.1} m \
         vs Kelvin {peak_ref:.1} m (err {:.1}%), Airy {airy:.1} m | moat mean dw {moat_num:.1} m vs \
         Kelvin {moat_ref:.1} m (err {:.1}%)",
        ell / 1e3,
        loaded.len(),
        rep.iters,
        100.0 * peak_err,
        100.0 * moat_err
    );
    // The load stands above Airy: surface change 3000 - dw exceeds the Airy change 3000 - airy.
    assert!(
        peak_num < 0.8 * airy,
        "stiff plate must hold the disk above Airy"
    );
    assert!(peak_err < 0.15, "peak deflection within 15% of Kelvin");
    assert!(moat_err < 0.15, "moat within 15% of Kelvin");
    assert!(moat_num > 0.0, "a flexural moat must form around the load");
}

#[test]
fn gate4_rock_disk_on_stiff_plate_matches_kelvin_at_face_center() {
    disk_load_case([0.0, 0.0, 1.0], "face center");
}

#[test]
fn gate4_rock_disk_on_stiff_plate_matches_kelvin_at_cube_corner() {
    let s = 3f64.sqrt();
    disk_load_case([1.0 / s, 1.0 / s, 1.0 / s], "cube corner");
}

#[test]
fn gate4_one_km_erosion_on_stiff_craton_lowers_surface_by_at_least_90_percent() {
    let mesh = CubedSphere::new(48, 1_125_000.0).unwrap();
    let n = mesh.cell_count();
    let d = rigidity(90_000.0);
    let k = RHO_M * G;
    let cell = mesh.locate([0.3, 0.4, 0.8]).unwrap() as usize;
    let eroded = 1_000.0;
    // Material-frame increments of the column: dT_s = -1 km, dq = -rho g 1 km.
    let mut dts = vec![0.0; n];
    let mut dq = vec![0.0; n];
    dts[cell] = -eroded;
    dq[cell] = -RHO_ROCK * G * eroded;
    let dw = FlexureSolver::new()
        .solve_deflection_increment(&mesh, &vec![d; n], &vec![k; n], &dq)
        .unwrap();
    let dh = mean_elevation(&dts, &dw, &vec![0.0; n]).unwrap();
    let lowered = -dh[cell] / eroded;
    // The Rev 2.0 elevation filter (D_op + K) dh = K dh_A, on the same operator.
    let a = assemble_bending_operator(&mesh, &vec![d; n], &vec![k; n], DEFAULT_BENDING_STAB_CS)
        .unwrap();
    let rhs: Vec<f64> = (0..n)
        .map(|c| mesh.area_m2[c] * k * (dts[c] - dq[c] / k))
        .collect();
    let (dh_e3, _) = LinearSolver::new(FlexureSolver::new().config)
        .solve(&a, &rhs, None)
        .unwrap();
    let lowered_e3 = -dh_e3[cell] / eroded;
    eprintln!(
        "gate4 erosion: 1 km eroded on Te=90 km craton lowers the cell by {:.1}% (rebound {:.1} m); \
         the Rev 2.0 Airy filter would lower it by {:.1}%",
        100.0 * lowered,
        -dw[cell],
        100.0 * lowered_e3
    );
    assert!(
        lowered >= 0.90,
        "surface must drop by >= 90% of the eroded thickness"
    );
    assert!(
        lowered_e3 < 0.5,
        "the filter law fails this test, which is why it was replaced"
    );
}

#[test]
fn gate4_zero_rigidity_reduces_to_airy() {
    let mesh = CubedSphere::new(16, 6_371_000.0).unwrap();
    let n = mesh.cell_count();
    let k = RHO_M * G;
    let dq: Vec<f64> = (0..n).map(|c| 1e7 * (c % 5) as f64).collect();
    let dw = FlexureSolver::new()
        .solve_deflection_increment(&mesh, &vec![0.0; n], &vec![k; n], &dq)
        .unwrap();
    for c in 0..n {
        assert!((dw[c] - dq[c] / k).abs() < 1e-8 * (1.0 + dq[c] / k));
    }
    // Non-positive restoring stiffness is an explicit error.
    let mut bad = vec![k; n];
    bad[0] = 0.0;
    assert!(
        FlexureSolver::new()
            .solve_deflection_increment(&mesh, &vec![0.0; n], &bad, &dq)
            .is_err()
    );
}
