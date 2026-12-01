// SPDX-License-Identifier: MPL-2.0
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.
use super::*;
use deeptime_kernel::column::{ColumnInput, ColumnModel, ColumnParams};
use deeptime_kernel::mesh::{CubedSphere, lat_lon};
use deeptime_model::PlanetSpec;
use std::collections::BTreeMap;
use std::time::Instant;

const MYR: f64 = SECONDS_PER_MYR;
const CM_YR: f64 = 0.01 / (SECONDS_PER_MYR * 1e-6);
const R_EARTH: f64 = 6.371e6;

fn earth_column_model() -> ColumnModel {
    ColumnModel::new(
        ColumnParams::silicate_from_spec(&PlanetSpec::earthlike(), 288.0).unwrap(),
        vec![],
    )
    .unwrap()
}

/// Sea level that puts a zero-age 7 km mafic ridge column 2.6 km under water.
fn ridge_sea_level(model: &ColumnModel) -> f64 {
    let p = model.params();
    let dry = model
        .evaluate(&ColumnInput {
            sediment_thickness_m: 0.0,
            felsic_thickness_m: 0.0,
            mafic_thickness_m: 7_000.0,
            thermal_age_myr: 0.0,
            mantle_delta_t_k: 0.0,
            ice_thickness_m: 0.0,
            water_depth_m: 0.0,
            extension_channels: BTreeMap::new(),
        })
        .unwrap();
    dry.airy_elev_m + 2_600.0 * (1.0 - p.water_density_kg_m3 / p.mantle_density_kg_m3)
}

fn ocean_columns(n: usize, age_myr: f64) -> SheetColumns {
    SheetColumns {
        sediment_thickness_m: vec![0.0; n],
        felsic_thickness_m: vec![0.0; n],
        mafic_thickness_m: vec![7_000.0; n],
        thermal_age_myr: vec![age_myr; n],
        mantle_delta_t_k: vec![0.0; n],
    }
}

fn set_continent(cols: &mut SheetColumns, c: usize) {
    cols.felsic_thickness_m[c] = 35_000.0;
    cols.mafic_thickness_m[c] = 0.0;
    cols.thermal_age_myr[c] = 300.0;
}

fn deg(x: f64) -> f64 {
    x.to_degrees()
}

/// Synthetic present-day Earth: plate P (lon 0..90) between a ridge (lon 0) and an old dense
/// trench (lon 90) under a continental block (lon 90..150); everything else is one plate.
struct EarthSnapshot {
    model: TectonicModel,
    ridge_band: Vec<usize>,
    trench_band: Vec<usize>,
    p_interior: Vec<usize>,
}

fn earth_snapshot(face_res: u32) -> EarthSnapshot {
    let mesh = CubedSphere::new(face_res, R_EARTH).unwrap();
    let n = mesh.cell_count();
    let h = (4.0 * std::f64::consts::PI / n as f64).sqrt();
    let model = earth_column_model();
    let sea = ridge_sea_level(&model);
    let mut cols = ocean_columns(n, 100.0);
    let mut damage = vec![0.0; n];
    let mut slab = SlabState::new(n);
    let params = SheetParams::earth_like(PlanetSpec::earthlike().yield_stress_pa);
    let slab_line =
        half_space_mass_deficit(3_300.0 * 3.0e-5 * 1_362.0, 1.0e-6, 120.0 * MYR) * 660_000.0;
    let (mut ridge_band, mut trench_band, mut p_interior) = (vec![], vec![], vec![]);
    for c in 0..n {
        let p = mesh.pos[c];
        let (lat, lon) = lat_lon(p);
        let (lat, lon) = (deg(lat), deg(lon));
        let bin = |age: f64| ((age / 5.0).round() * 5.0).clamp(5.0, 150.0);
        if (0.0..90.0).contains(&lon) {
            let dist = R_EARTH * (-p[2]).clamp(0.0, 1.0).asin();
            cols.thermal_age_myr[c] = bin(dist / (5.0 * CM_YR) / MYR);
            if lat.abs() < 50.0 && (20.0..70.0).contains(&lon) {
                p_interior.push(c);
            }
        } else if (-50.0..0.0).contains(&lon) {
            let dist = R_EARTH * p[2].clamp(0.0, 1.0).asin();
            cols.thermal_age_myr[c] = bin(dist / (2.5 * CM_YR) / MYR);
        } else if lat.abs() < 70.0
            && ((90.0..150.0).contains(&lon) || (-90.0..-50.0).contains(&lon))
        {
            set_continent(&mut cols, c);
        }
        let ridge = p[2].abs() < h && p[0] > 0.0;
        let trench = p[0].abs() < h && p[2] < 0.0;
        if ridge {
            damage[c] = 1.0;
            ridge_band.push(c);
        }
        if trench {
            damage[c] = 1.0;
            trench_band.push(c);
            slab.s_kg_m2[c] = slab_line / (2.0 * mesh.cell_spacing_m(c));
            let t = mesh.tangent_from_3d(c, [-1.0, 0.0, 0.0]);
            let p3 = mesh.tangent_to_3d(c, t);
            let nn = (p3[0] * p3[0] + p3[1] * p3[1] + p3[2] * p3[2]).sqrt();
            slab.polarity_dir[c] = [p3[0] / nn, p3[1] / nn, p3[2] / nn];
        }
    }
    let model = TectonicModel::new(
        mesh,
        model,
        sea,
        params,
        BoundaryParams::default(),
        cols,
        damage,
        slab,
        7,
    )
    .unwrap();
    EarthSnapshot {
        model,
        ridge_band,
        trench_band,
        p_interior,
    }
}

fn margin_columns(mesh: &CubedSphere, age: f64) -> SheetColumns {
    let n = mesh.cell_count();
    let mut cols = ocean_columns(n, age);
    for c in 0..n {
        let p = mesh.pos[c];
        // Continental cap of 50 deg radius around (lat 0, lon 0) = +x.
        if p[0] > (50.0f64).to_radians().cos() {
            set_continent(&mut cols, c);
        }
    }
    cols
}

fn lat_lon_deg(mesh: &CubedSphere, c: usize) -> (f64, f64) {
    let (lat, lon) = lat_lon(mesh.pos[c]);
    (deg(lat), deg(lon))
}

fn class_histogram(b: &BoundaryState, cells: &[usize]) -> BTreeMap<BoundaryClass, usize> {
    let mut h = BTreeMap::new();
    for &c in cells {
        *h.entry(b.class[c]).or_insert(0) += 1;
    }
    h
}

fn share(h: &BTreeMap<BoundaryClass, usize>, class: BoundaryClass) -> f64 {
    let total: usize = h.values().sum();
    *h.get(&class).unwrap_or(&0) as f64 / total.max(1) as f64
}

// ---------------------------------------------------------------------------------------------
// Day-1 force balance
// ---------------------------------------------------------------------------------------------

#[test]
fn earth_snapshot_single_solve_gives_realistic_trenchward_plate_motion() {
    let t0 = Instant::now();
    let snap = earth_snapshot(16);
    let m = &snap.model;
    let mesh = m.mesh();
    let sol = m.solution();
    let b = &m.state().boundaries;
    m.state().validate(mesh).unwrap();
    let speeds: Vec<f64> = snap
        .p_interior
        .iter()
        .map(|&c| sol.speed_m_s(c) / CM_YR)
        .collect();
    let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
    eprintln!(
        "earth snapshot N=16: {:.2}s, Picard {} (change {:.1e}), {} PCG iterations, {} unique \
         columns; plate P speed {:.2}..{:.2} (mean {:.2}) cm/yr; rms {:.2} cm/yr; {:?}",
        t0.elapsed().as_secs_f64(),
        sol.picard_iters,
        sol.picard_rel_change,
        sol.linear_iters,
        m.fields().unique_columns,
        speeds.iter().cloned().fold(f64::INFINITY, f64::min),
        speeds.iter().cloned().fold(0.0, f64::max),
        mean,
        sol.rms_speed_m_s(mesh) / CM_YR,
        sol.forces
    );
    // Realistic speeds, all trench-ward (east, toward the trench at lon 90).
    assert!(!snap.p_interior.is_empty());
    for (k, &c) in snap.p_interior.iter().enumerate() {
        assert!(
            (1.0..=15.0).contains(&speeds[k]),
            "plate P speed {} cm/yr at cell {c} outside 1..15",
            speeds[k]
        );
        let east = sol.v[2 * c];
        assert!(
            east > 0.9 * sol.speed_m_s(c),
            "plate P must move trench-ward (east) at cell {c}"
        );
    }
    // The overriding continental block moves much slower than the subducting plate.
    let block: Vec<usize> = (0..mesh.cell_count())
        .filter(|&c| {
            let (lat, lon) = lat_lon_deg(mesh, c);
            lat.abs() < 50.0 && (105.0..135.0).contains(&lon)
        })
        .collect();
    let block_mean =
        block.iter().map(|&c| sol.speed_m_s(c)).sum::<f64>() / block.len() as f64 / CM_YR;
    assert!(
        block_mean < 0.5 * mean,
        "overriding block {block_mean} cm/yr vs P {mean}"
    );
    // Forces as outputs (spec 01 T10): slab pull dominates, ridge push (in GPE) helps.
    assert!(sol.forces.slab_pull_power_w > sol.forces.gpe_power_w);
    assert!(sol.forces.gpe_power_w > 0.0);
    assert!(sol.picard_iters < m.params().picard_max_iters);
    // Clean boundary classification at |lat| < 60.
    let low = |cells: &[usize]| -> Vec<usize> {
        cells
            .iter()
            .copied()
            .filter(|&c| lat_lon_deg(mesh, c).0.abs() < 60.0)
            .collect()
    };
    let ridge = class_histogram(b, &low(&snap.ridge_band));
    let trench_cells = low(&snap.trench_band);
    let trench = class_histogram(b, &trench_cells);
    let interior = class_histogram(b, &snap.p_interior);
    eprintln!("ridge band {ridge:?}; trench band {trench:?}; P interior {interior:?}");
    assert!(share(&ridge, BoundaryClass::Ridge) >= 0.9, "{ridge:?}");
    assert!(share(&trench, BoundaryClass::Trench) >= 0.9, "{trench:?}");
    assert_eq!(
        share(&interior, BoundaryClass::Interior),
        1.0,
        "{interior:?}"
    );
    for &c in &trench_cells {
        if b.class[c] == BoundaryClass::Trench {
            assert!(b.convergence_m_s[c] > 1.0 * CM_YR);
            assert!(b.slab_kg_m2[c] > 0.0);
            // Polarity from S(x): toward the overriding block (-x).
            assert!(b.polarity[c][0] < -0.7, "polarity {:?}", b.polarity[c]);
        }
    }
    for &c in &low(&snap.ridge_band) {
        if b.class[c] == BoundaryClass::Ridge {
            assert!(b.convergence_m_s[c] < -CM_YR);
            assert_eq!(b.polarity[c], [0.0; 3]);
        }
    }
    assert!(!b.class.contains(&BoundaryClass::CollisionOrogen));
}

// ---------------------------------------------------------------------------------------------
// Lid regimes
// ---------------------------------------------------------------------------------------------

#[test]
fn lid_regime_contrast_earth_mobile_venus_episodic_mars_stagnant() {
    let mesh = CubedSphere::new(8, R_EARTH).unwrap();
    let grad = GradientOperator::new(&mesh).unwrap();
    let model = earth_column_model();
    let sea = ridge_sea_level(&model);
    let probe = RegimeProbeParams::default();
    let mut reports = BTreeMap::new();
    for (name, yield_pa) in [("earth", 45e6), ("venus", 95e6), ("mars", 160e6)] {
        let params = SheetParams::earth_like(yield_pa);
        let rep = probe_lid_regime(
            &mesh,
            &grad,
            &model,
            sea,
            &params,
            &|a| margin_columns(&mesh, a),
            &probe,
        )
        .unwrap();
        eprintln!(
            "{name} ({} MPa): {:?}, failure age {:?} Myr, ratios {:?}",
            yield_pa / 1e6,
            rep.regime,
            rep.failure_age_myr,
            rep.samples
                .iter()
                .map(|s| (s.age_myr, (s.max_failure_ratio * 1e3).round() / 1e3))
                .collect::<Vec<_>>()
        );
        reports.insert(name, rep);
    }
    assert_eq!(reports["earth"].regime, LidRegime::Mobile);
    assert_eq!(reports["venus"].regime, LidRegime::Episodic);
    assert_eq!(reports["mars"].regime, LidRegime::Stagnant);
    // Same equations, monotone in yield: the stronger lid needs an older lid to fail.
    let ratio_at = |name: &str, age: f64| {
        reports[name]
            .samples
            .iter()
            .find(|s| s.age_myr == age)
            .map(|s| s.max_failure_ratio)
    };
    assert!(ratio_at("venus", 10.0).unwrap() > ratio_at("mars", 10.0).unwrap());
    let mars_last = reports["mars"].samples.last().unwrap();
    assert!(
        mars_last.max_failure_ratio < 0.8,
        "Mars stays well below yield"
    );

    // Coupled response of a saturated lid: Earth's margin fails, a slab establishes and its
    // megathrust becomes the weak trench; Mars's lid stays intact and its flow is unchanged.
    let mut coupled = BTreeMap::new();
    for (name, yield_pa) in [("earth", 45e6), ("mars", 160e6)] {
        let n = mesh.cell_count();
        let params = SheetParams::earth_like(yield_pa);
        let megathrust = params.megathrust_strength_n_m;
        let mut tm = TectonicModel::new(
            mesh.clone(),
            model.clone(),
            sea,
            params,
            BoundaryParams::default(),
            margin_columns(&mesh, 120.0),
            vec![0.0; n],
            SlabState::new(n),
            3,
        )
        .unwrap();
        let v0 = tm.solution().rms_speed_m_s(&mesh);
        for _ in 0..8 {
            tm.advance(2.0 * MYR).unwrap();
            assert!(tm.last_slab_report().relative_residual() < 1e-12);
        }
        let v1 = tm.solution().rms_speed_m_s(&mesh);
        let slab_mass = tm.slab().total_mass_kg(&mesh);
        let slab_params = &tm.params().slab;
        let established = (0..n)
            .filter(|&c| tm.slab().presence(&mesh, slab_params, c) > 0.5)
            .count();
        let weak = (0..n)
            .filter(|&c| tm.solution().yield_strength_n_m[c] < 2.0 * megathrust)
            .count();
        eprintln!(
            "{name} coupled 16 Myr: rms {:.3} -> {:.3} cm/yr, slab mass {slab_mass:.3e} kg, \
             {established} established-slab cells, {weak} megathrust-weak cells",
            v0 / CM_YR,
            v1 / CM_YR
        );
        coupled.insert(name, (v1 / v0, slab_mass, established, weak));
    }
    let (_, earth_mass, earth_established, earth_weak) = coupled["earth"];
    assert!(earth_mass > 0.0 && earth_established > 0 && earth_weak > 0);
    let (mars_ratio, mars_mass, mars_established, mars_weak) = coupled["mars"];
    assert_eq!((mars_mass, mars_established, mars_weak), (0.0, 0, 0));
    assert!((mars_ratio - 1.0).abs() < 1e-9);
}

// ---------------------------------------------------------------------------------------------
// Slab state
// ---------------------------------------------------------------------------------------------

#[test]
fn slab_nucleates_grows_and_breaks_off_after_collision() {
    let rate = 2.5 * CM_YR;
    let fx = KinematicFixture::divergent_convergent(8, R_EARTH, rate, 35_000.0, 0.0, 11).unwrap();
    let mesh = fx.mesh();
    let n = mesh.cell_count();
    let grad = fx.gradient();
    let b = fx.state().boundaries.clone();
    let column_model = earth_column_model();
    let sea = ridge_sea_level(&column_model);
    let mut cols = ocean_columns(n, 100.0);
    for c in 0..n {
        if fx.felsic_thickness_m()[c] > 0.0 {
            set_continent(&mut cols, c);
        }
    }
    let params = SheetParams::earth_like(45e6);
    let sp = &params.slab;
    let trench: Vec<usize> = (0..n)
        .filter(|&c| b.class[c] == BoundaryClass::Trench)
        .collect();
    assert!(!trench.is_empty());
    let trench_mass = |s: &SlabState| {
        trench
            .iter()
            .map(|&c| s.s_kg_m2[c] * mesh.area_m2[c])
            .sum::<f64>()
    };
    let mut slab = SlabState::new(n);
    let dt = 0.5 * MYR;
    let step = |slab: &mut SlabState, fields: &ColumnFields| {
        let (_, intact) = yield_strengths(mesh, &params, fields, &vec![0.0; n], slab);
        let f = slab_forcing(
            mesh,
            grad,
            &b,
            fields,
            &vec![0.0; n],
            &intact,
            slab,
            sp.nucleation_contrast_scale_kg_m2,
        )
        .unwrap();
        let rep = slab.step(mesh, sp, &f, dt).unwrap();
        assert!(rep.relative_residual() < 1e-12, "slab ledger {rep:?}");
        rep
    };
    // Phase 1: nucleation at the old ocean / continent contrast (no hazard draw).
    let fields = ColumnFields::evaluate(&column_model, &cols, sea).unwrap();
    let rep = step(&mut slab, &fields);
    assert!(rep.nucleating_cells > 0 && rep.nucleated_kg > 0.0);
    let m_nuc = trench_mass(&slab);
    assert!(m_nuc > 0.0, "a slab nucleates at the trench");
    let mut pol = [0.0; 3];
    for &c in &trench {
        for k in 0..3 {
            pol[k] += slab.s_kg_m2[c] * mesh.area_m2[c] * slab.polarity_dir[c][k];
        }
    }
    let pn = (pol[0] * pol[0] + pol[1] * pol[1] + pol[2] * pol[2]).sqrt();
    assert!(
        pol[0] / pn < -0.9,
        "mean polarity toward the continent: {pol:?}"
    );
    // Phase 2: oceanic feed grows it toward steady state.
    let mut series = vec![m_nuc];
    for _ in 0..80 {
        step(&mut slab, &fields);
        series.push(trench_mass(&slab));
    }
    for w in series.windows(2) {
        assert!(w[1] >= w[0], "slab grows monotonically under oceanic feed");
    }
    let m_grown = *series.last().unwrap();
    let seed_line = sp.nucleation_seed_kg_m;
    let trench_len: f64 = trench.iter().map(|&c| b.line_length_m[c]).sum();
    let line = m_grown / trench_len;
    eprintln!(
        "slab: nucleated {:.2e} kg, after 40 Myr {:.2e} kg = {:.2e} kg/m ({:.1} seeds per m)",
        m_nuc,
        m_grown,
        line,
        line / seed_line
    );
    assert!(
        m_grown > 10.0 * m_nuc,
        "the oceanic feed, not nucleation, builds the slab"
    );
    assert!(
        line > 1.5 * seed_line,
        "slab must grow well beyond the seed"
    );
    let late_growth = (series[80] - series[70]) / series[80];
    assert!(
        late_growth < 0.05,
        "approaching steady state, late growth {late_growth}"
    );
    let out = slab.outputs(mesh, sp).unwrap();
    // Arc and back-arc sit on the overriding (-x) side of the equatorial trench.
    let region = |c: usize| {
        let p = mesh.pos[c];
        p[1].abs() < 0.6 && p[2] < 0.0 && p[0].abs() < 0.6
    };
    let centroid_x = |w: &dyn Fn(usize) -> f64| {
        let (mut sx, mut sw) = (0.0, 0.0);
        for c in (0..n).filter(|&c| region(c)) {
            sx += w(c) * mesh.pos[c][0];
            sw += w(c);
        }
        assert!(sw > 0.0);
        sx / sw
    };
    let slab_x = centroid_x(&|c| slab.s_kg_m2[c] * mesh.area_m2[c]);
    let arc_x = centroid_x(&|c| out.arc_volcanic_line[c]);
    let backarc_x = centroid_x(&|c| out.backarc_heat_trigger[c]);
    eprintln!("centroid x: slab {slab_x:.3}, arc {arc_x:.3}, back-arc {backarc_x:.3}");
    assert!(arc_x <= slab_x + 1e-12);
    assert!(backarc_x < slab_x - 0.05);
    assert!(out.backarc_heat_trigger.iter().sum::<f64>() > 0.0);
    let sink: f64 = (0..n)
        .map(|c| out.cold_sink_kg_m2_s[c] * mesh.area_m2[c])
        .sum();
    assert!(sink > 0.0, "cold slab mass reaches the mantle");
    // Phase 3: collision, the subducting plate's continent closes the basin at the trench.
    for c in 0..n {
        let p = mesh.pos[c];
        if p[0].abs() < 0.35 && p[2] < 0.0 {
            set_continent(&mut cols, c);
        }
    }
    let collided = ColumnFields::evaluate(&column_model, &cols, sea).unwrap();
    let mut decay = vec![m_grown];
    for _ in 0..12 {
        step(&mut slab, &collided);
        decay.push(trench_mass(&slab));
    }
    eprintln!(
        "break-off: {:?}",
        decay
            .iter()
            .map(|m| (m / m_grown * 1e3).round() / 1e3)
            .collect::<Vec<_>>()
    );
    for w in decay.windows(2) {
        assert!(w[1] < w[0], "slab decays once the feed is buoyant");
    }
    let rate_sink = (-dt / sp.tau_sink_s).exp();
    assert!(
        decay[1] / decay[0] < 0.9 * rate_sink,
        "break-off is faster than plain sinking"
    );
    assert!(*decay.last().unwrap() < 0.1 * m_grown);
}

// ---------------------------------------------------------------------------------------------
// Slip damage
// ---------------------------------------------------------------------------------------------

#[test]
fn slip_damage_dissipation_per_meter_is_mesh_independent() {
    let rate = 2.5 * CM_YR;
    let slip_rate = 2.0 * rate;
    let dmg = DamageParams::default();
    let dt = 0.5 * MYR;
    let steps = 2;
    let mut results = Vec::new();
    for face_res in [8u32, 16] {
        let fx = KinematicFixture::equatorial_transform(face_res, R_EARTH, rate, 5).unwrap();
        let mesh = fx.mesh();
        let n = mesh.cell_count();
        let b = &fx.state().boundaries;
        let transform = b.count(BoundaryClass::Transform);
        let boundary = n - b.count(BoundaryClass::Interior);
        assert_eq!(transform, boundary, "the equator is a pure transform");
        let eps = &fx.state().eps_ii_s;
        let mut damage = vec![0.0; n];
        for _ in 0..steps {
            damage_step(mesh, &mut damage, eps, &dmg, dt).unwrap();
        }
        let s_y = vec![45e6 * 100_000.0; n];
        let length = 2.0 * std::f64::consts::PI * R_EARTH;
        let phi = plastic_dissipation_per_length(mesh, &s_y, &damage, eps, &dmg, length);
        let band_len: f64 = b.line_length_m.iter().sum();
        let d_mean = (0..n).map(|c| damage[c] * b.line_length_m[c]).sum::<f64>() / band_len;
        let slip_m: f64 = (0..n)
            .map(|c| eps[c] * mesh.cell_spacing_m(c) * mesh.cell_spacing_m(c))
            .sum::<f64>()
            / length;
        eprintln!(
            "N={face_res}: dissipation {phi:.4e} W/m, mean band D {d_mean:.4}, band slip-rate integral \
             {:.4} of imposed, transform length {:.4e} m",
            slip_m / slip_rate,
            b.class_length_m(BoundaryClass::Transform)
        );
        results.push((phi, d_mean));
    }
    let (p8, d8) = results[0];
    let (p16, d16) = results[1];
    assert!((p8 - p16).abs() / p16 < 0.05, "dissipation {p8} vs {p16}");
    assert!((d8 - d16).abs() / d16 < 0.05, "damage {d8} vs {d16}");
    // Analytic plastic dissipation of a band slipping at 5 cm/yr with the damaged strength.
    let analytic = 45e6 * 100_000.0 * dmg.strength_factor(d16) * slip_rate;
    assert!(
        (p16 - analytic).abs() / analytic < 0.15,
        "{p16} vs analytic {analytic}"
    );
    // Thermal healing.
    let mut d = vec![1.0; 6 * 8 * 8];
    let mesh = CubedSphere::new(8, R_EARTH).unwrap();
    let zero = vec![0.0; d.len()];
    damage_step(&mesh, &mut d, &zero, &dmg, dmg.heal_time_s).unwrap();
    assert!((d[0] - (-1.0f64).exp()).abs() < 1e-14);
}

// ---------------------------------------------------------------------------------------------
// Trench ledger
// ---------------------------------------------------------------------------------------------

#[test]
fn stern_scholl_trench_ledger_conserves_solid_volume() {
    let params = TrenchParams::default();
    let mut ledger = TrenchLedger::new();
    let ids: Vec<deeptime_model::StableId> = (0..12u64)
        .map(|k| deeptime_model::StableId::derive("test.trench", 1, 0, &k.to_le_bytes()))
        .collect();
    for (k, id) in ids.iter().enumerate().take(6) {
        ledger
            .insert_segment(
                *id,
                TrenchReservoir {
                    trench_sediment_m3: 1e12 * (k as f64 + 1.0),
                    prism_m3: if k % 2 == 0 { 0.0 } else { 3e13 },
                    overriding_crust_m3: if k == 4 { 1e9 } else { 2e15 },
                },
            )
            .unwrap();
    }
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut unit = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut limited = false;
    for step in 0..400 {
        let inputs: Vec<TrenchSegmentInput> = ids
            .iter()
            .map(|id| TrenchSegmentInput {
                id: *id,
                length_m: 2e5 + 3e6 * unit(),
                convergence_m_s: (12.0 * unit() - 1.0) * CM_YR,
                sediment_delivery_m3_s: if unit() < 0.3 { 0.0 } else { 20.0 * unit() },
                slab_weight: unit(),
            })
            .collect();
        let rep = ledger.step(&params, &inputs, 0.25 * MYR).unwrap();
        limited |= rep.supply_limited;
        let res = ledger.relative_residual();
        assert!(res < 1e-12, "step {step}: residual {res:e}");
    }
    assert!(limited, "the run must exercise supply-limited transfers");
    assert!(ledger.subducted_sediment_m3 > 0.0 && ledger.subducted_crust_m3 > 0.0);

    // Earth calibration: 43,000 km of margin at 62.3 mm/yr with a sediment-starved erosive mix
    // gives Stern-Scholl magnitudes (2.5 AU arc; erosion and sediment subduction of order 1 AU).
    let mut earth = TrenchLedger::new();
    let id = deeptime_model::StableId::derive("test.trench", 2, 0, b"earth");
    earth
        .insert_segment(
            id,
            TrenchReservoir {
                trench_sediment_m3: 43_000e3 * params.trench_width_m * 600.0,
                prism_m3: 1e15,
                overriding_crust_m3: 1e17,
            },
        )
        .unwrap();
    let inp = TrenchSegmentInput {
        id,
        length_m: 43_000e3,
        convergence_m_s: 62.3e-3 / (SECONDS_PER_MYR * 1e-6),
        sediment_delivery_m3_s: 1.1 * AU_M3_S,
        slab_weight: 1.0,
    };
    let rep = earth.step(&params, &[inp], 0.1 * MYR).unwrap();
    let au = |x: f64| x / AU_M3_S;
    eprintln!(
        "Earth trench budget: arc {:.2} AU, sediment subduction {:.2} AU, erosion {:.2} AU, \
         accretion {:.2} AU",
        au(rep.arc_m3_s),
        au(rep.sediment_subducted_m3_s),
        au(rep.erosion_m3_s),
        au(rep.accreted_m3_s)
    );
    assert!((au(rep.arc_m3_s) - 2.5).abs() < 0.1);
    assert!((0.3..3.0).contains(&au(rep.sediment_subducted_m3_s)));
    assert!((0.3..3.0).contains(&au(rep.erosion_m3_s)));
    assert!(earth.relative_residual() < 1e-12);
}

// ---------------------------------------------------------------------------------------------
// Kinematic fixture contract
// ---------------------------------------------------------------------------------------------

#[test]
fn kinematic_fixture_honours_the_tectonic_state_contract() {
    let rate = 3.0 * CM_YR;
    let slab_line = 4e12;
    let mut fx =
        KinematicFixture::divergent_convergent(8, R_EARTH, rate, 35_000.0, slab_line, 42).unwrap();
    let mesh = fx.mesh().clone();
    let n = mesh.cell_count();
    for c in 0..n {
        assert!(fx.radial_velocity(c).abs() < 1e-22);
        let v3 = fx.rigid_velocity_3d(c);
        let s = fx.state();
        let local = mesh.tangent_from_3d(c, v3);
        assert!((local[0] - s.v_east_m_s[c]).abs() < 1e-20);
        assert!((local[1] - s.v_north_m_s[c]).abs() < 1e-20);
    }
    let s0 = fx.state().clone();
    s0.validate(&mesh).unwrap();
    let b = &s0.boundaries;
    // Plate interiors are rigid: no strain, Interior class.
    for c in 0..n {
        let x = mesh.pos[c][0];
        if x.abs() > 0.35 {
            assert_eq!(b.class[c], BoundaryClass::Interior, "cell {c}");
            assert!(s0.eps_ii_s[c] < 1e-17);
        }
    }
    // Ridge around lon -90 (z > 0), trench around lon +90 (z < 0), equatorial band.
    let band = |c: usize| mesh.pos[c][0].abs() < 0.25 && mesh.pos[c][1].abs() < 0.6;
    let ridge: Vec<usize> = (0..n)
        .filter(|&c| band(c) && mesh.pos[c][2] > 0.5)
        .collect();
    let trench: Vec<usize> = (0..n)
        .filter(|&c| band(c) && mesh.pos[c][2] < -0.5)
        .collect();
    let hr = class_histogram(b, &ridge);
    let ht = class_histogram(b, &trench);
    eprintln!(
        "fixture ridge {hr:?} trench {ht:?} shares {:?}",
        b.class_length_shares()
    );
    assert_eq!(share(&hr, BoundaryClass::Ridge), 1.0);
    assert_eq!(share(&ht, BoundaryClass::Trench), 1.0);
    for &c in &trench {
        let expected = 2.0 * rate * mesh.pos[c][2].abs().max(0.0);
        assert!(b.convergence_m_s[c] > 0.5 * expected, "trench closes");
        assert!(b.slab_kg_m2[c] > 0.0);
        assert!(b.polarity[c][0] < -0.9, "polarity from S(x) points -x");
        assert!(s0.div_v_s[c] < 0.0);
    }
    for &c in &ridge {
        assert!(b.convergence_m_s[c] < 0.0, "ridge opens");
        assert!(s0.div_v_s[c] > 0.0);
    }
    let shares: f64 = b.class_length_shares().values().sum();
    assert!((shares - 1.0).abs() < 1e-12);
    // Epoch-0 events announce every segment; identities persist with no new events after.
    assert_eq!(s0.events.len(), b.segments.len());
    assert!(
        s0.events
            .iter()
            .all(|e| e.kind.starts_with("tectonics.boundary_born."))
    );
    let ids0: Vec<u64> = b.segments.iter().map(|s| s.id.0).collect();
    assert!(ids0.iter().all(|&id| id != 0));
    for k in 1..=3u64 {
        let s = fx.advance(1.0 * MYR).unwrap();
        assert_eq!(s.epoch, k);
        assert!(s.events.is_empty());
        let ids: Vec<u64> = s.boundaries.segments.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, ids0);
    }
    assert!(fx.advance(0.0).is_err());
    // The ledger consumes the same tracked trench segments.
    let s = fx.state();
    let weights: Vec<f64> = (0..n)
        .map(|c| fx.slab().presence(&mesh, &SlabParams::default(), c))
        .collect();
    let inputs = trench_inputs_from_boundaries(&s.boundaries, &weights, &vec![1.0; n]).unwrap();
    assert!(!inputs.is_empty());
    assert!(
        inputs
            .iter()
            .all(|i| i.convergence_m_s > 0.0 && i.length_m > 0.0)
    );
    // Equatorial transform preset: pure strike slip at twice the plate rate.
    let tf = KinematicFixture::equatorial_transform(8, R_EARTH, rate, 1).unwrap();
    let tb = &tf.state().boundaries;
    for c in 0..n {
        if tb.class[c] != BoundaryClass::Interior {
            assert_eq!(tb.class[c], BoundaryClass::Transform);
            let lat = lat_lon_deg(&mesh, c).0;
            let expected = 2.0 * rate * lat.to_radians().cos();
            assert!((tb.slip_m_s[c].abs() - expected).abs() < 0.15 * expected);
            assert!(tb.convergence_m_s[c].abs() < 0.05 * expected);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// D-04 explicit failures
// ---------------------------------------------------------------------------------------------

#[test]
fn sheet_solver_fails_explicitly_instead_of_accepting_bad_states() {
    let mesh = CubedSphere::new(8, R_EARTH).unwrap();
    let grad = GradientOperator::new(&mesh).unwrap();
    let n = mesh.cell_count();
    let model = earth_column_model();
    let sea = ridge_sea_level(&model);
    let fields = ColumnFields::evaluate(&model, &margin_columns(&mesh, 60.0), sea).unwrap();
    let params = SheetParams::earth_like(45e6);
    let slab = SlabState::new(n);
    let mut bad = vec![0.0; n];
    bad[17] = f64::NAN;
    let err = solve_sheet(&mesh, &grad, &params, &fields, &bad, &slab, None).unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::NumericalDivergence);
    let mut capped = params.clone();
    capped.picard_max_iters = 1;
    let err = solve_sheet(&mesh, &grad, &capped, &fields, &vec![0.0; n], &slab, None).unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::NumericalDivergence);
    let mut no_drag = params.clone();
    no_drag.basal_drag_pa_s_m = 0.0;
    assert!(no_drag.validate().is_err());
    let mut s = SlabState::new(n);
    s.s_kg_m2[3] = -1.0;
    assert!(s.outputs(&mesh, &SlabParams::default()).is_err());
}
