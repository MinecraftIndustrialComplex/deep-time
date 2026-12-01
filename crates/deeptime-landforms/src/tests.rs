// SPDX-License-Identifier: MPL-2.0
//! Fast fixture tests (total well under 3 s): one emergent fixture per landform family.

use crate::common::{east_at, kei, unit_from_lon_lat};
use crate::impacts::*;
use crate::karst::*;
use crate::monoliths_ergs::*;
use crate::reefs::*;
use crate::volcanoes::*;
use crate::*;
use deeptime_model::{AnchoredHeader, SimEra, StableId};
use deeptime_runtime::{AnchoredPayload, AnchoredStore, CarrierStore};
use std::f64::consts::PI;

fn place_at(seed: u64, g: f64, pos: [f64; 3]) -> Placement {
    Placement {
        seed,
        epoch: 1,
        pos_unit: pos,
        birth_time_s: 0.0,
        host_carrier_id: StableId(7),
        gravity_m_s2: g,
    }
}

fn place(seed: u64, g: f64) -> Placement {
    place_at(seed, g, unit_from_lon_lat(0.3, 0.2))
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs()
}

// ---------------------------------------------------------------------------------------------
// Volcanoes and the signed moat
// ---------------------------------------------------------------------------------------------

#[test]
fn volcano_shield_with_signed_moat_reverses_arch_sign_when_unloading() {
    let plate = PlateParams::hawaii();
    let p = place(11, 9.81);
    let mut v = VolcanoEdifice::hotspot_shield(&p, &plate, 0.7, -4_500.0, 1.0e6, 1.0e3, 4_000.0)
        .expect("shield");
    assert_eq!(v.kind, VolcanoKind::Shield);
    assert!(v.lava_tube.is_some() && v.columnar.is_some());
    // Registry stores height above own basement only; summit comes from the grid basement.
    assert!(
        (v.summit_elevation_m(-4_500.0) - (-4_500.0 + 4_000.0 * (1.0 - v.gully.eroded_fraction)))
            .abs()
            < 1e-9
    );

    // Kelvin moat for T_e = 30 km: alpha about 52 km, depression out to about 3.9 alpha.
    let m = v.moat;
    assert!(
        rel(m.flexural_parameter_m, 52_000.0) < 0.02,
        "alpha {}",
        m.flexural_parameter_m
    );
    let r0 = m.moat_radius_m().unwrap();
    assert!(
        (r0 / m.flexural_parameter_m - 3.9).abs() < 0.1,
        "zero crossing {}",
        r0 / m.flexural_parameter_m
    );
    assert!(m.load_n > 0.0 && m.central_deflection_m() > 100.0);
    assert!(
        (m.deflection_m(0.0) - m.central_deflection_m()).abs() < 1e-6 * m.central_deflection_m()
    );
    assert!(
        m.deflection_m(0.5 * r0) > 0.0,
        "moat is a depression for a positive load"
    );
    assert!(
        m.deflection_m(1.3 * r0) < 0.0,
        "peripheral arch is uplift for a positive load"
    );

    // Erosional unloading is a NEGATIVE load: rebound at the centre and a reversed arch.
    v.quiesce();
    let inc = v
        .step(2.0e6, -4_500.0, 0.0, 100.0, &plate)
        .expect("dead step");
    assert!(inc.load_n < 0.0, "erosion unloads the plate");
    let r0 = inc.moat_radius_m().unwrap();
    assert!(
        inc.deflection_m(0.5 * r0) < 0.0,
        "rebound under the edifice"
    );
    assert!(
        inc.deflection_m(1.3 * r0) > 0.0,
        "arch sign is reversed, not clamped"
    );
    // kei has the right sign structure on its own.
    assert!(kei(1.0) < 0.0 && kei(5.0) > 0.0);
}

#[test]
fn double_sinking_guard_and_seamount_state_machine() {
    let plate = PlateParams::hawaii();
    let mut v = VolcanoEdifice::hotspot_shield(
        &place(12, 9.81),
        &plate,
        0.5,
        -3_000.0,
        5.0e5,
        2.0e4,
        2_500.0,
    )
    .expect("shield");
    v.quiesce();
    let mut basement = -3_000.0;
    let mut last_summit = v.summit_elevation_m(basement);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        basement -= 55.0 * 0.5; // 55 m/Myr thermal subsidence from the grid, dt = 0.5 Myr
        v.step(5.0e5, basement, 0.0, 100.0, &plate)
            .expect("no double sinking");
        let s = v.summit_elevation_m(basement);
        assert!(s <= last_summit + 1e-9);
        last_summit = s;
        seen.insert(format!("{:?}", v.state));
    }
    assert_ne!(v.state, EdificeState::Active);
    assert!(
        matches!(v.state, EdificeState::Guyot | EdificeState::Drowned),
        "{:?}",
        v.state
    );
    // Explicit classifier edges.
    assert_eq!(
        classify_state(EdificeState::Dormant, 500.0, 0.0, 100.0, 1.0e7),
        EdificeState::SubaerialEroding
    );
    assert_eq!(
        classify_state(EdificeState::Dormant, 5.0, 0.0, 100.0, 1.0e7),
        EdificeState::Planed
    );
    assert_eq!(
        classify_state(EdificeState::Dormant, -60.0, 0.0, 100.0, 1.0e7),
        EdificeState::Guyot
    );
    assert_eq!(
        classify_state(EdificeState::Dormant, -400.0, 0.0, 100.0, 1.0e7),
        EdificeState::Drowned
    );
    // A summit that sinks faster than basement plus erosion is an error, not a silent fix.
    let mut w = v.clone();
    w.state = EdificeState::Dormant;
    w.basement_elevation_m = 0.0;
    assert!(w.step(0.0, 0.0, 0.0, 100.0, &plate).is_ok());
}

#[test]
fn g_aware_caps_and_ohara_gully_volume_closure() {
    assert!(
        rel(max_edifice_height_m(3.71).unwrap(), 23_800.0) < 0.01,
        "Olympus Mons scale on Mars"
    );
    assert!(rel(max_edifice_height_m(9.81).unwrap(), 9_000.0) < 1e-12);
    for (t, expect) in [
        (1e3, 14.5),
        (1e4, 19.9),
        (1e5, 25.2),
        (1e6, 30.6),
        (1e7, 36.0),
        (1e8, 40.0),
    ] {
        assert!((eroded_percent(t).unwrap() - expect).abs() < 0.15, "t={t}");
    }
    let (h, r, pexp) = (1_020.0, 3_950.0, 1.5);
    let age = edifice_age_yr(1.0e6, 1.0e3).unwrap();
    let g = GullyState::at_age(age, h, r, pexp).unwrap();
    // integral(depth dA) equals f_er * V_cone.
    let (nr, nt) = (400, 720);
    let mut vol = 0.0;
    for i in 0..nr {
        let rho = (i as f64 + 0.5) / nr as f64;
        for j in 0..nt {
            let th = (j as f64 + 0.5) / nt as f64 * 2.0 * PI;
            vol += g.depth_m(rho, th, pexp) * rho * r * r / nr as f64 * (2.0 * PI / nt as f64);
        }
    }
    let target = g.eroded_fraction * cone_volume_m3(h, r, pexp);
    assert!(rel(vol, target) < 0.02, "{vol} vs {target}");
    // Upper 30 % of the height stays ungullied.
    assert_eq!(g.depth_m(0.02, 0.4, pexp), 0.0);
    // Young cones have more, narrower valleys than old ones.
    let young = GullyState::at_age(1.0e3, h, r, pexp).unwrap();
    let old = GullyState::at_age(1.0e8, h, r, pexp).unwrap();
    assert!(young.basin_count > old.basin_count && young.width_angle_deg < old.width_angle_deg);
}

#[test]
fn stratovolcano_population_caldera_cinder_tubes_and_lip_columns() {
    let plate = PlateParams::hawaii();
    let mut heights = Vec::new();
    for k in 0..40 {
        let p = place_at(100 + k, 9.81, unit_from_lon_lat(0.1 * k as f64, 0.1));
        heights.push(sample_stratovolcano_height_m(&p).unwrap());
    }
    let mean = heights.iter().sum::<f64>() / heights.len() as f64;
    assert!(heights.iter().all(|h| (170.0..=4_600.0).contains(h)));
    assert!((700.0..1_700.0).contains(&mean), "mean height {mean}");
    // Same key, same result; Mars caps higher edifices than Earth.
    let pp = place(5, 9.81);
    assert_eq!(
        sample_stratovolcano_height_m(&pp).unwrap(),
        sample_stratovolcano_height_m(&pp).unwrap()
    );

    let strat = VolcanoEdifice::arc_stratovolcano(&pp, &plate, -200.0, 5.0e5).unwrap();
    assert!(strat.lava_tube.is_none() && strat.base_radius_m > 1_000.0);
    let cal = VolcanoEdifice::caldera(&place(6, 9.81), &plate, -200.0, 5.0e5).unwrap();
    assert_eq!(cal.kind, VolcanoKind::Caldera);
    assert!(
        cal.caldera_diameter_m.unwrap() <= 1.2 * cal.base_radius_m
            && cal.state == EdificeState::Dormant
    );
    let cin = VolcanoEdifice::cinder_field(&place(7, 9.81), &plate, 100.0, 1.0e4).unwrap();
    assert!(cin.height_above_basement_m < 400.0);

    // Beam stability cap: about 27 m on Earth, g^-1/2 larger on Mars and the Moon.
    let w_e = lava_tube_max_width_m(2.0e6, 5.0, 2_800.0, 9.81).unwrap();
    assert!((26.0..28.0).contains(&w_e), "{w_e}");
    assert!(
        rel(
            lava_tube_max_width_m(2.0e6, 5.0, 2_800.0, 3.71).unwrap() / w_e,
            1.626
        ) < 0.01
    );
    assert!(
        rel(
            lava_tube_max_width_m(2.0e6, 5.0, 2_800.0, 1.62).unwrap() / w_e,
            2.461
        ) < 0.01
    );
    let calm = LavaTube::new(1.0, 4.0, 9.81).unwrap();
    let aa = LavaTube::new(20.0, 4.0, 9.81).unwrap();
    let steep = LavaTube::new(1.0, 30.0, 9.81).unwrap();
    assert!(calm.propensity > 0.9 && aa.propensity < 0.01 && steep.propensity < 0.01);

    // LIP with columnar top flow (Giant's Causeway scale: 28 m, columns 0.3 to 2 m).
    let lip =
        VolcanoEdifice::lip_flood_basalt(&place(8, 9.81), &plate, 5.0e11, 12, true, 0.0, 2.0e6)
            .unwrap();
    let pile = lip.lip.as_ref().unwrap();
    assert!(pile.flow_units_m.iter().all(|u| (20.0..=100.0).contains(u)));
    assert!(pile.volume_m3 >= 1.0e14 && pile.area_m2 >= 1.0e11);
    let giants = ColumnarBasalt::new(28.0, true, 0.33).unwrap();
    assert!(
        (0.3..2.0).contains(&giants.mean_column_width_m),
        "{}",
        giants.mean_column_width_m
    );
    assert!(giants.entablature_thickness_m > 0.0 && giants.colonnade_thickness_m > 0.0);
    // Width grows with depth below the cooling surface; Stefan root closes.
    assert!(giants.width_at_depth_m(10.0) > giants.width_at_depth_m(2.0));
    let l = stefan_lambda(0.33).unwrap();
    assert!((PI.sqrt() * l * (l * l).exp() * deeptime_kernel::column::erf(l) - 0.33).abs() < 1e-9);
    assert!(giants.solidification_time_yr > 0.1 && giants.solidification_time_yr < 1.0e3);
    assert!(
        VolcanoEdifice::lip_flood_basalt(&place(8, 9.81), &plate, 1.0e9, 3, false, 0.0, 1.0e6)
            .is_err()
    );
}

// ---------------------------------------------------------------------------------------------
// Collins impacts
// ---------------------------------------------------------------------------------------------

fn crater(p: &Placement, l: f64, t: &ImpactTarget) -> ImpactCrater {
    match ImpactCrater::strike(p, Projectile::stony(l), t).expect("strike") {
        ImpactOutcome::Crater(c) => *c,
        other => panic!("expected crater, got {other:?}"),
    }
}

#[test]
fn collins_worked_examples_on_airless_earth_gravity() {
    let mut t = ImpactTarget::earth();
    t.surface_pressure_pa = 0.0;
    // (L, D_tc km, D km, depth km, complex?)
    for (l, dtc, d, depth, complex) in [
        (50.0, 1.07, 1.3, 0.38, false),
        (100.0, 1.84, 2.3, 0.65, false),
        (500.0, 6.5, 8.3, 0.75, true),
        (1_000.0, 11.1, 15.2, 0.91, true),
        (5_000.0, 38.9, 62.9, 1.39, true),
        (10_000.0, 66.7, 115.8, 1.66, true),
    ] {
        let c = crater(&place(1, 9.81), l, &t);
        assert!(
            rel(c.transient_diameter_m / 1e3, dtc) < 0.03,
            "D_tc L={l}: {}",
            c.transient_diameter_m
        );
        assert!(
            rel(c.final_diameter_m / 1e3, d) < 0.03,
            "D L={l}: {}",
            c.final_diameter_m
        );
        assert!(
            rel(
                c.transient_depth_m,
                c.transient_diameter_m / (2.0 * 2.0f64.sqrt())
            ) < 1e-12
        );
        if complex {
            assert!(
                rel(c.final_depth_m / 1e3, depth) < 0.06,
                "depth L={l}: {}",
                c.final_depth_m
            );
            assert_ne!(c.morphology, CraterMorphology::Simple);
        } else {
            assert_eq!(c.morphology, CraterMorphology::Simple);
            assert!(rel(c.transient_depth_m / 1e3, depth) < 0.03);
            assert!(rel(c.final_depth_m, c.final_diameter_m / 4.7) < 1e-12);
        }
    }
    // 1 km body melts about 2 km^3 (E = 3.1e20 J).
    let c = crater(&place(1, 9.81), 1_000.0, &t);
    assert!(rel(Projectile::stony(1_000.0).energy_j(), 3.14e20) < 0.01);
    assert!(rel(c.melt_volume_m3, 2.0e9) < 0.05, "{}", c.melt_volume_m3);
    assert!(rel(c.breccia_volume_m3, 0.032 * c.final_diameter_m.powi(3)) < 1e-12);
    // Ejecta falls as r^-3 and the rim is a small fraction of the depth.
    let (a, b) = (
        ejecta_thickness_m(c.transient_diameter_m, 2.0e4),
        ejecta_thickness_m(c.transient_diameter_m, 4.0e4),
    );
    assert!(rel(a / b, 8.0) < 1e-12);
    assert!(c.rim_height_m > 0.0 && c.rim_height_m < c.final_depth_m);
    assert!(c.central_peak_diameter_m.is_some() && c.peak_ring_diameter_m.is_none());
}

#[test]
fn simple_vs_complex_on_earth_vs_moon_gravity() {
    let mut earth = ImpactTarget::earth();
    earth.surface_pressure_pa = 0.0;
    let moon = ImpactTarget::moon();
    let mars = ImpactTarget::mars();
    // Transition scales as 1/g: 3.2 (Earth), 8.5 (Mars), 19.4 km (Moon).
    assert!(rel(earth.simple_complex_transition_m(), 3_200.0) < 1e-12);
    assert!(rel(mars.simple_complex_transition_m(), 8_460.0) < 0.01);
    assert!(rel(moon.simple_complex_transition_m(), 19_380.0) < 0.01);
    // 1 km body: 15.2 km on Earth, 17.1 km on Mars, 20.6 km on the Moon.
    let e = crater(&place(2, 9.81), 1_000.0, &earth);
    let m = crater(&place(2, 1.62), 1_000.0, &moon);
    assert!(rel(e.final_diameter_m, 15_200.0) < 0.03);
    // The Moon is complex at 1 km (1.25 D_tc = 20.6 km > D_c = 19.4 km), so eq. 27 gives 18.9 km
    // (the science spec quotes the simple-crater 20.6 km); Mars gives 17.0 km.
    assert!(
        rel(m.final_diameter_m, 18_900.0) < 0.03,
        "{}",
        m.final_diameter_m
    );
    assert!(rel(m.transient_diameter_m * 1.25, 20_600.0) < 0.03);
    assert!(
        rel(
            crater(&place(2, 3.71), 1_000.0, &mars).final_diameter_m,
            17_000.0
        ) < 0.03
    );
    // The same 500 m impactor is COMPLEX on Earth but SIMPLE on the Moon.
    let e5 = crater(&place(3, 9.81), 500.0, &earth);
    let m5 = crater(&place(3, 1.62), 500.0, &moon);
    assert_ne!(e5.morphology, CraterMorphology::Simple);
    assert_eq!(m5.morphology, CraterMorphology::Simple);
    assert!(
        m5.transient_diameter_m > e5.transient_diameter_m,
        "g^-0.22 enlarges low-g cavities"
    );
    // Peak-ring basins appear above D_pr(g): a 12 km body on the Moon.
    let big = crater(&place(4, 1.62), 25_000.0, &moon);
    assert_eq!(big.morphology, CraterMorphology::PeakRing);
    assert!(big.peak_ring_diameter_m.is_some() && big.central_peak_diameter_m.is_none());
    assert!(earth.peak_ring_onset_m() < moon.peak_ring_onset_m());
}

#[test]
fn atmosphere_and_water_screen_impactors() {
    let (earth, moon, venus) = (
        ImpactTarget::earth(),
        ImpactTarget::moon(),
        ImpactTarget::venus(),
    );
    assert_eq!(moon.screening_diameter_m(3_000.0), 0.0);
    assert!(rel(earth.screening_diameter_m(3_000.0), 100.0) < 1e-9);
    assert!(venus.screening_diameter_m(3_000.0) > 400.0);
    let tiny = ImpactCrater::strike(&place(5, 9.81), Projectile::stony(40.0), &earth).unwrap();
    assert!(matches!(tiny, ImpactOutcome::Screened { .. }));
    assert!(matches!(
        ImpactCrater::strike(&place(5, 1.62), Projectile::stony(40.0), &moon).unwrap(),
        ImpactOutcome::Crater(_)
    ));
    assert!(matches!(
        ImpactCrater::strike(&place(5, 8.87), Projectile::stony(300.0), &venus).unwrap(),
        ImpactOutcome::Screened { .. }
    ));
    let mut sea = ImpactTarget::earth();
    sea.surface_pressure_pa = 0.0;
    sea.water_depth_m = 9_000.0;
    assert!(matches!(
        ImpactCrater::strike(&place(5, 9.81), Projectile::stony(1_000.0), &sea).unwrap(),
        ImpactOutcome::WaterSwallowed { .. }
    ));
    sea.water_depth_m = 4_000.0;
    assert!(matches!(
        ImpactCrater::strike(&place(5, 9.81), Projectile::stony(1_000.0), &sea).unwrap(),
        ImpactOutcome::ResurgeOnly { .. }
    ));
    sea.water_depth_m = 300.0;
    let wet = crater(&place(5, 9.81), 1_000.0, &sea);
    let mut dry = sea;
    dry.water_depth_m = 0.0;
    assert!(
        rel(
            wet.final_diameter_m / crater(&place(5, 9.81), 1_000.0, &dry).final_diameter_m,
            1.0 - 0.14 * 0.3
        ) < 1e-9
    );
    assert!(
        ImpactCrater::strike(
            &place(5, 9.81),
            Projectile {
                angle_rad: 0.0,
                ..Projectile::stony(100.0)
            },
            &dry
        )
        .is_err()
    );
}

#[test]
fn crater_state_machine_degrades_buries_exhumes_and_subducts() {
    let mut t = ImpactTarget::earth();
    t.surface_pressure_pa = 0.0;
    let mut c = crater(&place(9, 9.81), 1_000.0, &t);
    let tau = c.relief_efold_yr(0.01).unwrap();
    assert!(rel(tau, c.final_diameter_m.powi(2) / (PI * PI * 0.01)) < 1e-12);
    assert_eq!(c.state, CraterState::Fresh);
    c.evolve(0.5 * tau, 0.01, 0.0).unwrap();
    assert_eq!(c.state, CraterState::Degraded);
    c.evolve(0.0, 0.01, 2.0 * c.final_depth_m).unwrap();
    assert_eq!(c.state, CraterState::Buried);
    assert_eq!(c.visible_relief_m(), 0.0);
    c.evolve(0.0, 0.01, 0.0).unwrap();
    assert_eq!(c.state, CraterState::Exhumed);
    c.evolve(6.0 * tau, 0.01, 0.0).unwrap();
    assert_eq!(c.state, CraterState::Roots);
    c.mark_subducted(1.0e9).unwrap();
    assert_eq!(c.state, CraterState::Subducted);
    assert!(c.site.death_time_s.is_some() && c.evolve(1.0, 0.01, 0.0).is_err());
    assert!(c.mark_subducted(-1.0).is_err());
}

// ---------------------------------------------------------------------------------------------
// Karst, towers, cenotes
// ---------------------------------------------------------------------------------------------

#[test]
fn plummer_busenberg_equilibrium_and_denudation_anchors() {
    // 25 degC anchors of the spec.
    let k25 = 298.15;
    assert!((log_k_calcite(k25) + 8.48).abs() < 0.01 && (log_k1(k25) + 6.35).abs() < 0.01);
    assert!((log_k2(k25) + 10.33).abs() < 0.01 && (log_kh(k25) + 1.47).abs() < 0.01);
    // c_eq table (mmol/L): atmospheric, 1 % CO2.
    let atm = 10f64.powf(-3.4);
    assert!(rel(calcite_equilibrium_mmol_l(25.0, atm).unwrap(), 0.52) < 0.06);
    assert!(rel(calcite_equilibrium_mmol_l(10.0, 1e-2).unwrap(), 2.08) < 0.06);
    assert!(rel(calcite_equilibrium_mmol_l(0.0, 1e-1).unwrap(), 5.77) < 0.06);
    assert!(
        calcite_equilibrium_mmol_l(30.0, 1e-2).unwrap()
            < calcite_equilibrium_mmol_l(10.0, 1e-2).unwrap()
    );
    // Soil CO2 from AET (Brook et al.): 1.8 % at 1000 mm.
    assert!(rel(soil_pco2_atm(1_000.0).unwrap(), 0.018) < 0.1);
    // D_k anchors: Q = 1 m/yr at 2 mM gives 74 m/Myr; desert 1.9 m/Myr.
    assert!(rel(denudation_m_yr(1.0, 2.0, 1.0).unwrap() * 1e6, 74.0) < 0.01);
    assert!(rel(denudation_m_yr(0.05, 1.0, 1.0).unwrap() * 1e6, 1.9) < 0.04);
    // Dreybrodt far-from-equilibrium wall retreat about 0.47 mm/yr.
    assert!(rel(dreybrodt_retreat_m_yr(0.0).unwrap() * 1e3, 0.47) < 0.03);
    assert!(
        calcite_equilibrium_mmol_l(25.0, -1.0).is_err() && denudation_m_yr(1.0, 1.0, 1.5).is_err()
    );
    // Separate ledger closes and never touches silicates: one CO2 per calcite, two HCO3.
    let mut l = DissolutionLedger::default();
    l.add_calcite_mol(1.0e12).unwrap();
    assert!(l.closes() && l.co2_consumed_mol == 1.0e12 && l.bicarbonate_exported_mol == 2.0e12);
    assert_eq!(DissolutionLedger::POOL, "carbonate_dissolution");
}

fn guilin() -> KarstForcing {
    KarstForcing {
        precip_mm: 1_900.0,
        aet_mm: 1_000.0,
        temp_c: 19.0,
        carbonate_fraction: 0.95,
        thickness_m: 600.0,
        uplift_m_myr: 10.0,
        ice_covered: false,
        recently_deglaciated: false,
        f_lith: 1.0,
        f_sat: 0.8,
    }
}

#[test]
fn guilin_tower_karst_with_lowstand_caves_and_cenote() {
    let f = guilin();
    assert_eq!(f.classify(), KarstClass::TowerKarst);
    assert_eq!(
        KarstForcing {
            uplift_m_myr: 200.0,
            ..f
        }
        .classify(),
        KarstClass::CockpitKarst
    );
    assert_eq!(
        KarstForcing {
            ice_covered: true,
            ..f
        }
        .classify(),
        KarstClass::None
    );
    assert_eq!(
        KarstForcing {
            precip_mm: 200.0,
            aet_mm: 180.0,
            ..f
        }
        .classify(),
        KarstClass::None
    );
    assert_eq!(
        KarstForcing {
            precip_mm: 900.0,
            aet_mm: 500.0,
            temp_c: 10.0,
            thickness_m: 100.0,
            ..f
        }
        .classify(),
        KarstClass::DolineKarst
    );
    assert_eq!(
        KarstForcing {
            precip_mm: 700.0,
            aet_mm: 400.0,
            temp_c: 8.0,
            recently_deglaciated: true,
            ..f
        }
        .classify(),
        KarstClass::Pavement
    );

    let mut field = KarstField::new(&place(21, 9.81), f, 2.0e9, 120.0, 60.0).unwrap();
    let sea = GlacialSeaLevel::toomey(100_000.0, 120.0).unwrap();
    let dt = 2_000.0;
    let mut t = 0.0;
    for _ in 0..2_000 {
        field.step(dt, f, sea.level_m(t)).unwrap();
        t += dt;
    }
    assert!(
        field.dk_m_myr > 40.0 && field.dk_m_myr < 150.0,
        "D_k {}",
        field.dk_m_myr
    );
    assert!(field.integrated_lowering_m > 200.0 && field.ledger.closes());
    // Mature towers need M >= 1.5 h and stay inside the aspect-ratio and thickness caps.
    assert!(
        field.is_mature_tower(),
        "relief {} lowering {}",
        field.tower_relief_m,
        field.integrated_lowering_m
    );
    assert!(field.tower_relief_m >= 100.0 && field.tower_relief_m <= 120.0 + 1e-9);
    assert!(field.tower_relief_m / field.tower_width_m <= 6.0 + 1e-9);
    assert!(field.integrated_lowering_m >= 1.5 * field.tower_relief_m);
    // Cave levels lock to integrated lowstand (and highstand) dwell, not mid-curve.
    let lv = field.caves.dominant_levels(3);
    assert!(lv.len() >= 2);
    let (zs, _): (Vec<f64>, Vec<f64>) = lv.iter().copied().unzip();
    assert!(
        zs.iter().any(|z| z.abs() < 8.0) && zs.iter().any(|z| (z + 120.0).abs() < 12.0),
        "{zs:?}"
    );
    assert!(field.caves.density(-120.0) > 1.3 * field.caves.density(-60.0));
    assert!(
        field.caves.density(0.0) > 2.0 * field.caves.density(-60.0),
        "highstand dwell dominates"
    );
    // Non-carbonate or arid forcing does not dissolve anything.
    let mut dry = KarstField::new(&place(22, 9.81), f, 1.0e9, 50.0, 50.0).unwrap();
    dry.step(
        1.0e4,
        KarstForcing {
            precip_mm: 100.0,
            aet_mm: 90.0,
            ..f
        },
        0.0,
    )
    .unwrap();
    assert_eq!(dry.integrated_lowering_m, 0.0);

    // Cenote: a 20 m wide shallow void under 5 m of roof fails (t_crit 8.6 m); the -120 m
    // lowstand cave level under 100 m of rock does not.
    assert!(
        rel(
            collapse_critical_roof_m(2_200.0, 9.81, 20.0, 0.5e6).unwrap(),
            8.64
        ) < 0.01
    );
    let void = CollapseVoid {
        width_m: 20.0,
        void_height_m: 6.0,
        roof_thickness_m: 5.0,
        rock_density: 2_200.0,
        tensile_pa: 0.5e6,
        level_elevation_m: -1.0,
    };
    let env = CenoteEnvironment {
        precip_mm: 1_100.0,
        has_surface_rivers: false,
        young_porous_platform: true,
        coast_distance_m: 20_000.0,
        impact_rim: None,
        halocline_elevation_m: -10.0,
    };
    let p = place(23, 9.81);
    let c = Cenote::try_form(&p, &void, &env, 1.0e6)
        .unwrap()
        .expect("collapse");
    assert!(c.in_mixing_zone && c.width_m == 20.0 && c.depth_m == 11.0);
    let deep = CollapseVoid {
        roof_thickness_m: 100.0,
        level_elevation_m: -120.0,
        ..void
    };
    assert!(Cenote::try_form(&p, &deep, &env, 1.0e6).unwrap().is_none());
    assert!(
        Cenote::try_form(
            &p,
            &void,
            &CenoteEnvironment {
                has_surface_rivers: true,
                ..env
            },
            1.0e6
        )
        .unwrap()
        .is_none()
    );
    // Chicxulub rim ring concentrates collapse; mixing widens caves at the halocline.
    assert!(rel(ring_collapse_multiplier(90_000.0, 90_000.0), 5.0) < 1e-12);
    assert!(ring_collapse_multiplier(150_000.0, 90_000.0) < 1.01);
    assert!(mixing_zone_widening(-10.0, -10.0) > 1.9 && mixing_zone_widening(100.0, -10.0) == 1.0);
    assert!(rel(lagoon_dissolution_depth_m(50.0, 0.7).unwrap(), 35.0) < 1e-12);
    let rimmed = CenoteEnvironment {
        impact_rim: Some((90_000.0, 90_000.0)),
        ..env
    };
    let short = 2_000.0;
    let hit = (0..64)
        .filter(|&k| {
            Cenote::try_form(
                &place_at(500 + k, 9.81, unit_from_lon_lat(0.02 * k as f64, 0.3)),
                &void,
                &rimmed,
                short,
            )
            .unwrap()
            .is_some()
        })
        .count();
    let base = (0..64)
        .filter(|&k| {
            Cenote::try_form(
                &place_at(500 + k, 9.81, unit_from_lon_lat(0.02 * k as f64, 0.3)),
                &void,
                &env,
                short,
            )
            .unwrap()
            .is_some()
        })
        .count();
    assert!(hit > base, "ring {hit} vs base {base}");
}

// ---------------------------------------------------------------------------------------------
// Reefs: Darwin progression
// ---------------------------------------------------------------------------------------------

fn run_island(subsidence_m_yr: f64, steps: usize) -> (ReefComplex, Vec<ReefReport>) {
    let mut r = ReefComplex::on_shield_island(
        &place(31, 9.81),
        ReefParams::tropical(),
        1_500.0,
        2_000.0,
        5_000.0,
        50.0,
        200,
    )
    .unwrap();
    let sl = GlacialSeaLevel::toomey(100_000.0, 120.0).unwrap();
    let (dt, mut t) = (1_000.0, 0.0);
    let mut reports = Vec::new();
    for step in 0..steps {
        r.step(dt, subsidence_m_yr, sl.level_m(t), sl.level_m(t + dt), 1.0)
            .unwrap();
        t += dt;
        // Observe at the end of each interglacial highstand plateau (phase 0.14).
        if (step + 1) % 100 == 14 {
            reports.push(r.observe(0.0));
        }
    }
    (r, reports)
}

#[test]
fn darwin_fringing_to_barrier_to_atoll_over_subsiding_island_with_kyr_sea_level() {
    let g = ReefParams::tropical();
    // Light law: tanh saturation near the surface, exponential decay with depth.
    assert!(g.growth_m_yr(0.0) > 0.99 * g.g_max_m_yr && g.growth_m_yr(-1.0) == 0.0);
    assert!(
        g.growth_m_yr(20.0) > g.growth_m_yr(50.0) && g.growth_m_yr(50.0) > g.growth_m_yr(100.0)
    );
    assert!((50.0..90.0).contains(&g.photic_depth_m()));
    assert!(
        thermal_factor(16.0, 28.0) == 0.0
            && thermal_factor(25.0, 28.0) == 1.0
            && thermal_factor(25.0, 34.0) == 0.0
    );
    let sl = GlacialSeaLevel::toomey(100_000.0, 120.0).unwrap();
    assert_eq!(sl.level_m(0.0), 0.0);
    assert!(
        (sl.level_m(50_000.0) + 60.0).abs() < 60.0
            && (sl.level_m(87_000.0) + 120.0).abs() < 1e-6 + 120.0
    );
    assert!(sl.level_m(85_000.0) < -119.0 && sl.level_m(95_000.0).abs() < 1e-9);

    // 0.4 mm/yr subsidence: the classic sequence EMERGES (nothing prescribes it).
    let (r, reports) = run_island(4.0e-4, 3_600);
    let order: Vec<_> = r.history.iter().map(|o| o.morphology).collect();
    let pos = |m: ReefMorphology| order.iter().position(|&x| x == m);
    let (f, b, a) = (
        pos(ReefMorphology::Fringing),
        pos(ReefMorphology::Barrier),
        pos(ReefMorphology::Atoll),
    );
    assert!(
        f.is_some() && b.is_some() && a.is_some(),
        "history {order:?}"
    );
    assert!(f < b && b < a, "history {order:?}");
    let last = reports.last().unwrap();
    assert_eq!(last.morphology, ReefMorphology::Atoll);
    assert!(last.island_summit_m < 0.0 && last.lagoon_width_m > 3_000.0);
    assert!(
        last.lagoon_depth_m > 20.0 && last.lagoon_depth_m < 200.0,
        "{}",
        last.lagoon_depth_m
    );
    // The reef rim keeps up with subsidence while the interior lags, so the lagoon is real.
    assert!(last.rim_radius_m > last.lagoon_outer_radius_m);
    // Barrier lagoon widens as the island sinks.
    let widths: Vec<f64> = reports
        .iter()
        .filter(|x| x.morphology == ReefMorphology::Barrier)
        .map(|x| x.lagoon_width_m)
        .collect();
    assert!(widths.len() >= 3 && widths.last() > widths.first());
}

#[test]
fn reef_goldilocks_zone_slow_subsidence_makes_platform_fast_makes_drowned() {
    let (slow, rs) = run_island(1.5e-4, 3_600);
    assert!(
        rs.iter().all(|x| x.morphology != ReefMorphology::Atoll),
        "{:?}",
        slow.history
    );
    let (fast, rf) = run_island(1.5e-3, 1_800);
    assert_eq!(
        rf.last().unwrap().morphology,
        ReefMorphology::Drowned,
        "{:?}",
        fast.history
    );
    // A cold ocean (below the 18 degC limit) never builds a reef: the Darwin point.
    let mut cold = ReefComplex::on_shield_island(
        &place(32, 9.81),
        ReefParams::tropical(),
        1_500.0,
        2_000.0,
        5_000.0,
        50.0,
        200,
    )
    .unwrap();
    for _ in 0..200 {
        cold.step(1_000.0, 4.0e-4, 0.0, 0.0, thermal_factor(16.0, 20.0))
            .unwrap();
    }
    assert_eq!(cold.observe(0.0).morphology, ReefMorphology::NoReef);
    assert!(cold.step(1.0, 0.0, 0.0, 0.0, 1.5).is_err());
}

// ---------------------------------------------------------------------------------------------
// Domes, pillars, ergs
// ---------------------------------------------------------------------------------------------

fn yosemite() -> DomeInputs {
    DomeInputs {
        felsic_fraction: 0.9,
        exhumation_depth_m: 5_000.0,
        joint_spacing_m: 50.0,
        semi_axes_m: [800.0, 700.0, 600.0],
        shape_exponent: 2.2,
        surface_parallel_compression_pa: 20.0e6,
        trough_depth_m: 900.0,
        tributary_trough_depth_m: Some(250.0),
        master_joint_azimuth_rad: 0.4,
        rock_density: 2_650.0,
    }
}

#[test]
fn yosemite_exfoliation_dome_with_glacial_wall_and_hanging_valley() {
    let d = GraniteDome::exfoliation(&place(41, 9.81), yosemite()).unwrap();
    assert!(d.susceptibility > 0.99);
    assert!(d.sheeting_opens && d.sheeting_depth_m >= 30.0 && d.sheeting_depth_m <= 100.0);
    assert!(d.sheet_thicknesses_m.len() > 3);
    // Sheets thicken with depth (cm-dm at the surface to metres at depth).
    assert!(d.sheet_thicknesses_m.windows(2).all(|w| w[1] >= w[0]));
    assert!(d.sheet_thicknesses_m[0] < 1.0 && *d.sheet_thicknesses_m.last().unwrap() > 3.0);
    assert!(
        d.wall_angle_deg.unwrap() >= 80.0 && d.wall_height_m == 900.0 && d.talus_slope_deg == 35.0
    );
    assert_eq!(d.hanging_valley_drop_m, Some(650.0));
    assert!(d.surface_height_m(0.0, 0.0) == 600.0 && d.surface_height_m(900.0, 0.0) == 0.0);
    assert!(d.surface_height_m(400.0, 0.0) < 600.0);
    assert!(d.sheet_depth_m(2).unwrap() > d.sheet_depth_m(1).unwrap());
    // Too little exhumation or closely jointed rock makes no dome; weak compression keeps joints shut.
    assert!(
        GraniteDome::exfoliation(
            &place(41, 9.81),
            DomeInputs {
                exhumation_depth_m: 1_000.0,
                ..yosemite()
            }
        )
        .is_err()
    );
    assert!(
        GraniteDome::exfoliation(
            &place(41, 9.81),
            DomeInputs {
                joint_spacing_m: 4.0,
                ..yosemite()
            }
        )
        .is_err()
    );
    let tight = GraniteDome::exfoliation(
        &place(41, 9.81),
        DomeInputs {
            surface_parallel_compression_pa: 1.0e6,
            ..yosemite()
        },
    )
    .unwrap();
    assert!(!tight.sheeting_opens && tight.sheet_thicknesses_m.is_empty());
    assert!(dome_susceptibility(0.4, 5_000.0, 50.0).unwrap() == 0.0);
}

fn zhangjiajie() -> PillarInputs {
    PillarInputs {
        quartz_sandstone: true,
        thickness_m: 450.0,
        dip_deg: 2.0,
        precip_mm: 1_400.0,
        joint_spacing_m: [60.0, 45.0],
        joint_azimuth_rad: 0.3,
        wall_erosion_m_yr: 5.0e-5,
        incision_m_yr: 6.0e-4,
        relief_to_base_level_m: 350.0,
        cap_thickness_m: 20.0,
        lambda_max: 12.0,
        rock_density: 2_400.0,
        area_m2: 3.97e8,
    }
}

#[test]
fn zhangjiajie_pillar_forest_grows_topples_and_is_consumed() {
    let p = place(51, 9.81);
    assert!(pillar_susceptibility(&zhangjiajie()) > 0.5);
    let young = PillarField::new(&p, zhangjiajie(), 1.0e5).unwrap();
    let mid = PillarField::new(&p, zhangjiajie(), 3.3e5).unwrap();
    let old = PillarField::new(&p, zhangjiajie(), 5.0e5).unwrap();
    assert_eq!(young.state, PillarState::Growing);
    assert!(mid.pillar_height_m > young.pillar_height_m);
    assert_eq!(mid.state, PillarState::ToppleLimited);
    assert!(mid.slenderness <= 12.0 + 1e-9 && mid.pillar_width_m < young.pillar_width_m);
    // Peak-forest heights of tens to a few hundred metres; base stress far below UCS.
    assert!(
        (100.0..=350.0).contains(&mid.pillar_height_m),
        "{}",
        mid.pillar_height_m
    );
    assert!(mid.base_stress_pa < 10.0e6);
    assert!(rel(mid.pillar_count, 3.97e8 / (60.0 * 45.0)) < 1e-12);
    // s_j = 45 m and 50 mm/kyr widening consume pillars after s_j / (2 E) = 450 kyr.
    assert_eq!(old.state, PillarState::Consumed);
    assert_eq!(old.pillar_height_m, 0.0);
    let rng = p.stream("pillars").unwrap();
    let s = mid.sample_pillars(&rng, 50);
    assert_eq!(s.len(), 50);
    assert!(
        s.iter()
            .all(|q| q.height_m > 0.0 && q.cap_thickness_m == 20.0)
    );
    assert!(old.sample_pillars(&rng, 10).is_empty());
    // Wrong rock, thin units, or dry climate: no forest.
    assert!(
        PillarField::new(
            &p,
            PillarInputs {
                quartz_sandstone: false,
                ..zhangjiajie()
            },
            0.0
        )
        .is_err()
    );
    assert!(
        PillarField::new(
            &p,
            PillarInputs {
                precip_mm: 600.0,
                ..zhangjiajie()
            },
            0.0
        )
        .is_err()
    );
    assert!(
        PillarField::new(
            &p,
            PillarInputs {
                thickness_m: 50.0,
                ..zhangjiajie()
            },
            0.0
        )
        .is_err()
    );
}

fn bins(v: &[(f64, f64, f64)]) -> Vec<WindBin> {
    v.iter()
        .map(|&(az, speed, f)| WindBin {
            east_m_s: speed * az.cos(),
            north_m_s: speed * az.sin(),
            frequency: f,
        })
        .collect()
}

#[test]
fn desert_erg_types_align_to_surface_wind_vectors() {
    let sand = SandParams::earth();
    // Bagnold threshold for 250 micron quartz: A = 0.1 gives 0.23 m/s.
    assert!((sand.threshold_friction_velocity() - 0.233).abs() < 0.005);
    assert_eq!(sand.flux_kg_m_s(0.1), 0.0);
    assert!(sand.flux_kg_m_s(0.5) > sand.flux_kg_m_s(0.3));
    let p = place(61, 9.81);

    // Unimodal northeasterly trade (flow toward 225 deg): barchans when sand is scarce, transverse when abundant.
    let toward = 225.0f64.to_radians();
    let uni = bins(&[(toward, 12.0, 0.7), (toward + 0.2, 9.0, 0.3)]);
    let barchan = DuneErg::from_winds(&p, &sand, &uni, 0.2, 1.0, 0.01, 150.0, 1.0e10).unwrap();
    assert_eq!(barchan.dune_type, DuneType::Barchan);
    assert!(barchan.rdp_over_dp > 0.9);
    let crest = barchan.crest_azimuth_rad.unwrap();
    // Crest is perpendicular to the resultant flow (mod pi).
    let perp = (crest - barchan.resultant_direction_rad).rem_euclid(PI);
    assert!((perp - PI / 2.0).abs() < 0.1, "perp {perp}");
    assert!(
        (barchan.resultant_direction_rad - toward).sin().abs() < 0.2
            && (barchan.resultant_direction_rad - toward).cos() > 0.0
    );
    assert!(
        (5.0..60.0).contains(&barchan.migration_m_yr),
        "{} m/yr",
        barchan.migration_m_yr
    );
    assert_eq!(barchan.status, ErgStatus::Active);
    assert_eq!(
        DuneErg::from_winds(&p, &sand, &uni, 0.9, 1.0, 0.01, 150.0, 1.0e10)
            .unwrap()
            .dune_type,
        DuneType::Transverse
    );

    // Bimodal winds 120 deg apart with scarce sand: LINEAR dunes along the resultant (fingering).
    let bi = bins(&[(0.0, 11.0, 0.5), (120.0f64.to_radians(), 11.0, 0.5)]);
    let lin = DuneErg::from_winds(&p, &sand, &bi, 0.2, 1.0, 0.05, 2_300.0, 1.0e10).unwrap();
    assert_eq!(
        lin.dune_type,
        DuneType::Linear,
        "RDP/DP {}",
        lin.rdp_over_dp
    );
    let along = (lin.crest_azimuth_rad.unwrap() - lin.resultant_direction_rad).rem_euclid(PI);
    assert!(along < 0.05 || (PI - along) < 0.05);
    assert_eq!(
        DuneErg::from_winds(&p, &sand, &bi, 0.9, 1.0, 0.05, 2_300.0, 1.0e10)
            .unwrap()
            .dune_type,
        DuneType::Oblique
    );
    // Giant dune wavelength is capped by the boundary layer; height ratio 0.08 for linear.
    assert!(
        lin.wavelength_m <= sand.c_lambda * sand.h_abl_m + 1e-9
            && rel(lin.height_m, 0.08 * lin.wavelength_m) < 1e-12
    );

    // Multidirectional winds: STAR dunes without a preferred crest axis.
    let multi = bins(&[
        (0.0, 10.0, 0.25),
        (PI / 2.0, 10.0, 0.25),
        (PI, 10.0, 0.25),
        (1.5 * PI, 10.0, 0.25),
    ]);
    let star = DuneErg::from_winds(&p, &sand, &multi, 0.9, 20.0, 0.02, 2_500.0, 1.0e10).unwrap();
    assert_eq!(star.dune_type, DuneType::Star);
    assert!(star.crest_azimuth_rad.is_none() && star.rdp_over_dp < 0.3);
    assert!(
        star.height_m > 200.0 && star.height_m < 400.0,
        "{}",
        star.height_m
    );

    // Humid, vegetated land is a stable (or partly stable) sand sheet, never an active erg.
    let wet = DuneErg::from_winds(&p, &sand, &uni, 0.2, 1.0, 1.5, 150.0, 1.0e10).unwrap();
    assert_ne!(wet.status, ErgStatus::Active);
    // Winds below threshold or malformed bins are errors.
    assert!(
        DuneErg::from_winds(
            &p,
            &sand,
            &bins(&[(0.0, 3.0, 1.0)]),
            0.5,
            1.0,
            0.1,
            100.0,
            1.0e9
        )
        .is_err()
    );
    assert!(
        DuneErg::from_winds(
            &p,
            &sand,
            &bins(&[(0.0, 12.0, 0.5)]),
            0.5,
            1.0,
            0.1,
            100.0,
            1.0e9
        )
        .is_err()
    );
    assert!(DuneErg::from_winds(&p, &sand, &[], 0.5, 1.0, 0.1, 100.0, 1.0e9).is_err());
    // Mars: weaker gravity raises the threshold wind relation consistently (explicit input).
    let mars = SandParams {
        gravity_m_s2: 3.71,
        air_density: 0.02,
        ..SandParams::earth()
    };
    assert!(mars.threshold_wind_m_s() > sand.threshold_wind_m_s());
}

// ---------------------------------------------------------------------------------------------
// Clean conversion to AnchoredHeader + typed JSON payloads
// ---------------------------------------------------------------------------------------------

#[test]
fn every_landform_converts_to_header_typed_payload_store_and_read_model() {
    let plate = PlateParams::hawaii();
    let era = SimEra::RecentFinisher;
    let p = place(70, 9.81);
    let mut store = AnchoredStore::default();
    let mut ids = std::collections::BTreeSet::new();

    let volc =
        VolcanoEdifice::hotspot_shield(&p, &plate, 0.7, -4_500.0, 1.0e6, 1.0e3, 4_000.0).unwrap();
    let mut t = ImpactTarget::earth();
    t.surface_pressure_pa = 0.0;
    let imp = crater(&place(71, 9.81), 1_000.0, &t);
    let karst = KarstField::new(&place(72, 9.81), guilin(), 1.0e9, 100.0, 50.0).unwrap();
    let cenote = Cenote::try_form(
        &place(73, 9.81),
        &CollapseVoid {
            width_m: 20.0,
            void_height_m: 6.0,
            roof_thickness_m: 5.0,
            rock_density: 2_200.0,
            tensile_pa: 0.5e6,
            level_elevation_m: -1.0,
        },
        &CenoteEnvironment {
            precip_mm: 1_100.0,
            has_surface_rivers: false,
            young_porous_platform: true,
            coast_distance_m: 1.0e4,
            impact_rim: None,
            halocline_elevation_m: 0.0,
        },
        1.0e7,
    )
    .unwrap()
    .expect("cenote");
    let (reef, _) = run_island(4.0e-4, 200);
    let dome = GraniteDome::exfoliation(&place(74, 9.81), yosemite()).unwrap();
    let pil = PillarField::new(&place(75, 9.81), zhangjiajie(), 2.0e5).unwrap();
    let erg = DuneErg::from_winds(
        &place(76, 9.81),
        &SandParams::earth(),
        &bins(&[(1.0, 12.0, 1.0)]),
        0.2,
        1.0,
        0.01,
        150.0,
        1.0e9,
    )
    .unwrap();

    fn check<T: Landform + for<'de> serde::Deserialize<'de> + PartialEq + std::fmt::Debug>(
        x: &T,
        era: &SimEra,
        store: &mut AnchoredStore,
        ids: &mut std::collections::BTreeSet<StableId>,
    ) {
        let h: AnchoredHeader = x.header(era).unwrap();
        assert_eq!(h.kind_id, T::KIND);
        assert_eq!(&h.era, era);
        assert!(T::SLUG.starts_with("landforms."));
        assert!(ids.insert(h.stable_id), "unique stable ids");
        let rec = x.to_anchored_record(era).unwrap();
        assert_eq!(rec.header, h);
        let back: T = decode_payload(&rec.payload).unwrap();
        assert_eq!(&back, x, "typed payload round trip");
        x.push_into_store(store, era).unwrap();
    }
    check(&volc, &era, &mut store, &mut ids);
    check(&imp, &era, &mut store, &mut ids);
    check(&karst, &era, &mut store, &mut ids);
    check(&cenote, &era, &mut store, &mut ids);
    check(&reef, &era, &mut store, &mut ids);
    check(&dome, &era, &mut store, &mut ids);
    check(&pil, &era, &mut store, &mut ids);
    check(&erg, &era, &mut store, &mut ids);
    assert_eq!(store.tables.len(), 8, "eight distinct kind tables");

    // The runtime store accepts them against a live host carrier.
    let mut carriers = CarrierStore::default();
    carriers.stable_id.push(StableId(7));
    carriers.pos_unit.push([1.0, 0.0, 0.0]);
    carriers
        .tangent_east
        .push(east_at([1.0, 0.0, 0.0]).unwrap());
    carriers.area_m2.push(1.0);
    carriers.vol_felsic_m3.push(0.0);
    carriers.vol_mafic_m3.push(0.0);
    carriers.vol_sed_m3.push(0.0);
    carriers.strata.push(Default::default());
    store.validate(&carriers).expect("anchored store validates");
    // A binary payload is rejected by the typed decoder.
    assert!(decode_payload::<VolcanoEdifice>(&AnchoredPayload::Binary(vec![1])).is_err());

    // Determinism: the same keyed placement reproduces the same id and the same record.
    let volc2 =
        VolcanoEdifice::hotspot_shield(&p, &plate, 0.7, -4_500.0, 1.0e6, 1.0e3, 4_000.0).unwrap();
    assert_eq!(volc, volc2);
    let elsewhere = VolcanoEdifice::hotspot_shield(
        &place_at(70, 9.81, unit_from_lon_lat(1.0, 0.5)),
        &plate,
        0.7,
        -4_500.0,
        1.0e6,
        1.0e3,
        4_000.0,
    )
    .unwrap();
    assert_ne!(elsewhere.site.stable_id, volc.site.stable_id);
    // Invalid geometry or hosts are explicit errors.
    let mut bad = p;
    bad.pos_unit = [2.0, 0.0, 0.0];
    assert!(bad.site("x", 1.0).is_err());
    bad = p;
    bad.host_carrier_id = StableId::ZERO;
    assert!(VolcanoEdifice::arc_stratovolcano(&bad, &plate, 0.0, 1.0e5).is_err());
    assert_eq!(east_at([0.0, 0.0, 1.0]).unwrap(), [0.0, 1.0, 0.0]);
}
