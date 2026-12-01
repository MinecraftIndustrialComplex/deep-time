// SPDX-License-Identifier: MPL-2.0
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.
use super::*;
use deeptime_kernel::column::{ColumnInput, ColumnModel, ColumnParams};
use deeptime_kernel::mesh::{CubedSphere, lat_lon};
use deeptime_model::PlanetSpec;
use std::collections::{BTreeMap, BTreeSet};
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

    // Coupled response of a saturated lid: Earth's margin fails and its slowly converging
    // lithosphere starts to sink (a slab can only grow from lithosphere that converges into it,
    // so under the ridge push of this probe alone it stays a stub); Mars's lid stays intact and
    // its flow is unchanged.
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
        // Megathrust-weak: the slab has taken the yield strength more than half way from the
        // intact lid toward the megathrust line strength.
        let sol = tm.solution();
        let weak = (0..n)
            .filter(|&c| sol.yield_strength_n_m[c] < 0.5 * (sol.intact_yield_n_m[c] + megathrust))
            .count();
        eprintln!(
            "{name} coupled 16 Myr: rms {:.3} -> {:.3} cm/yr, slab mass {slab_mass:.3e} kg, \
             {established} established-slab cells, {weak} megathrust-weak cells",
            v0 / CM_YR,
            v1 / CM_YR
        );
        coupled.insert(name, (v1 / v0, slab_mass, established, weak));
    }
    let (_, earth_mass, _, _) = coupled["earth"];
    assert!(earth_mass > 0.0, "Earth's failing margin starts to subduct");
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

// ---------------------------------------------------------------------------------------------
// Wave 4-2: NNR-MORVEL56 Day-1 real-Earth benchmark & N=8/16/32 resolution convergence
// ---------------------------------------------------------------------------------------------

#[test]
fn nnr_morvel56_present_earth_benchmark_reproduces_plate_speed_contrast_and_correlation() {
    let t0 = Instant::now();
    let (model, rep) = run_nnr_morvel56_benchmark(16).unwrap();
    model.state().validate(model.mesh()).unwrap();

    eprintln!(
        "NNR-MORVEL56 N=16: {:.2}s, Picard {} iters, {} PCG iters, global RMS pred {:.2} vs ref \
         {:.2} cm/yr, vec_corr={:.3}, speed_r={:.3}, oc/cont={:.2}",
        t0.elapsed().as_secs_f64(),
        rep.picard_iters,
        rep.linear_iters,
        rep.global_rms_predicted_cm_yr,
        rep.global_rms_reference_cm_yr,
        rep.global_vector_correlation,
        rep.plate_speed_pearson_r,
        rep.oceanic_to_continental_speed_ratio,
    );
    for p in &rep.plates {
        eprintln!(
            "  {:15} ({:3} cells): pred={:5.2} cm/yr, ref={:5.2} cm/yr, align={:+.3}",
            p.plate.name(),
            p.cell_count,
            p.predicted_mean_speed_cm_yr,
            p.reference_mean_speed_cm_yr,
            p.vector_alignment,
        );
    }

    let pac = rep.plate(EarthPlate::Pacific).unwrap();
    let naz = rep.plate(EarthPlate::Nazca).unwrap();
    let aus = rep.plate(EarthPlate::IndoAustralian).unwrap();
    let afr = rep.plate(EarthPlate::Africa).unwrap();
    let ant = rep.plate(EarthPlate::Antarctica).unwrap();
    let eur = rep.plate(EarthPlate::Eurasia).unwrap();

    // Fast slab-pulled oceanic plates (5 to 11 cm/yr) toward circum-Pacific trenches.
    assert!(
        (5.0..=11.0).contains(&pac.predicted_mean_speed_cm_yr),
        "Pacific speed {:.2} cm/yr",
        pac.predicted_mean_speed_cm_yr
    );
    assert!(
        (5.0..=11.0).contains(&naz.predicted_mean_speed_cm_yr),
        "Nazca speed {:.2} cm/yr",
        naz.predicted_mean_speed_cm_yr
    );
    assert!(
        pac.vector_alignment > 0.7,
        "Pacific must move toward circum-Pacific trenches (align={:.3})",
        pac.vector_alignment
    );
    assert!(
        naz.vector_alignment > 0.7,
        "Nazca must move eastward toward Peru-Chile trench (align={:.3})",
        naz.vector_alignment
    );
    assert!(
        aus.vector_alignment > 0.7,
        "Indo-Australian plate must move northward toward Sunda trench (align={:.3})",
        aus.vector_alignment
    );

    // Slower continental / ridge-bounded plates (Africa, Antarctica, Eurasia: 1 to 3 cm/yr).
    for slow in [afr, ant, eur] {
        assert!(
            (1.0..=3.0).contains(&slow.predicted_mean_speed_cm_yr),
            "{} speed {:.2} cm/yr outside 1..=3 cm/yr",
            slow.plate.name(),
            slow.predicted_mean_speed_cm_yr
        );
        assert!(
            slow.predicted_mean_speed_cm_yr < 0.55 * pac.predicted_mean_speed_cm_yr,
            "{} ({:.2}) not clearly slower than Pacific ({:.2})",
            slow.plate.name(),
            slow.predicted_mean_speed_cm_yr,
            pac.predicted_mean_speed_cm_yr
        );
    }

    // Clear oceanic-vs-continental contrast and positive correlations with NNR-MORVEL56.
    assert!(
        rep.oceanic_to_continental_speed_ratio > 2.5,
        "oceanic/continental contrast {:.2}",
        rep.oceanic_to_continental_speed_ratio
    );
    assert!(
        rep.plate_speed_pearson_r > 0.85,
        "speed correlation {:.3} with NNR-MORVEL56",
        rep.plate_speed_pearson_r
    );
    assert!(
        rep.global_vector_correlation > 0.70,
        "global vector correlation {:.3} with NNR-MORVEL56",
        rep.global_vector_correlation
    );
    // Slab pull dominates driving power over GPE (Forsyth & Uyeda 1975).
    assert!(rep.slab_pull_power_w > rep.gpe_power_w);
}

#[test]
fn resolution_convergence_across_n8_n16_n32_velocity_and_dissipation() {
    let t0 = Instant::now();

    // Part A: Slip-based crack-band plastic dissipation across N = 8, 16, 32 (mesh-independent).
    let rate = 2.5 * CM_YR;
    let dmg = DamageParams::default();
    let dt = 0.5 * MYR;
    let eq_len = 2.0 * std::f64::consts::PI * R_EARTH;
    let mut diss_kin = Vec::new();
    for face_res in [8u32, 16, 32] {
        let fx = KinematicFixture::equatorial_transform(face_res, R_EARTH, rate, 5).unwrap();
        let mesh = fx.mesh();
        let n = mesh.cell_count();
        let eps = &fx.state().eps_ii_s;
        let mut damage = vec![0.0; n];
        for _ in 0..2 {
            damage_step(mesh, &mut damage, eps, &dmg, dt).unwrap();
        }
        let s_y = vec![45e6 * 100_000.0; n];
        let phi = plastic_dissipation_per_length(mesh, &s_y, &damage, eps, &dmg, eq_len);
        diss_kin.push((face_res, phi));
    }
    let phi32 = diss_kin[2].1;
    for &(res, phi) in &diss_kin {
        let rel = (phi - phi32).abs() / phi32;
        assert!(
            rel < 0.06,
            "kinematic plastic dissipation N={res} ({phi:.4e}) vs N=32 ({phi32:.4e}): rel={rel:.3}"
        );
    }

    // Part B: Dynamic thin-sheet solve across N = 8, 16, 32 on the Earth snapshot geometry.
    // Keeps tolerances crisp yet fast so N = 32 finishes well inside the < 4s crate test budget.
    let col_model = earth_column_model();
    let sea = ridge_sea_level(&col_model);
    let mut dyn_results = Vec::new();
    let mut prev_sol: Option<(CubedSphere, Vec<f64>)> = None;
    for face_res in [8u32, 16, 32] {
        let mesh = CubedSphere::new(face_res, R_EARTH).unwrap();
        let n = mesh.cell_count();
        let h = (4.0 * std::f64::consts::PI / n as f64).sqrt();
        let grad = GradientOperator::new(&mesh).unwrap();
        let mut cols = ocean_columns(n, 100.0);
        let mut damage = vec![0.0; n];
        let mut slab = SlabState::new(n);
        let slab_line =
            half_space_mass_deficit(3_300.0 * 3.0e-5 * 1_362.0, 1.0e-6, 120.0 * MYR) * 660_000.0;
        let mut p_interior = Vec::new();
        for c in 0..n {
            let p = mesh.pos[c];
            let (lat, lon) = lat_lon_deg(&mesh, c);
            let bin = |age: f64| ((age / 10.0).round() * 10.0).clamp(10.0, 150.0);
            if (0.0..90.0).contains(&lon) {
                let dist = R_EARTH * (-p[2]).clamp(0.0, 1.0).asin();
                cols.thermal_age_myr[c] = bin(dist / (5.0 * CM_YR) / MYR);
                if lat.abs() < 45.0 && (25.0..65.0).contains(&lon) {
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
            if p[2].abs() < h && p[0] > 0.0 {
                damage[c] = 1.0;
            }
            if p[0].abs() < h && p[2] < 0.0 {
                damage[c] = 1.0;
                slab.s_kg_m2[c] = slab_line / (2.0 * mesh.cell_spacing_m(c));
                let t = mesh.tangent_from_3d(c, [-1.0, 0.0, 0.0]);
                let p3 = mesh.tangent_to_3d(c, t);
                let nn = (p3[0] * p3[0] + p3[1] * p3[1] + p3[2] * p3[2]).sqrt();
                slab.polarity_dir[c] = [p3[0] / nn, p3[1] / nn, p3[2] / nn];
            }
        }
        let fields = ColumnFields::evaluate(&col_model, &cols, sea).unwrap();
        let mut params = SheetParams::earth_like(PlanetSpec::earthlike().yield_stress_pa);
        if face_res == 32 {
            params.linear_rel_tol = 1.0e-6;
            params.picard_rel_tol = 1.0e-2;
        }
        // Nested prolongation from the previous 2x coarser converged velocity field.
        let v0_buf = prev_sol.as_ref().map(|(cmesh, cv)| {
            let nf = face_res as usize;
            let nc = cmesh.face_res() as usize;
            let mut out = Vec::with_capacity(2 * n);
            for c in 0..n {
                let face = c / (nf * nf);
                let rem = c % (nf * nf);
                let j = rem / nf;
                let i = rem % nf;
                let pc = face * nc * nc + (j / 2) * nc + (i / 2);
                let v3 = cmesh.tangent_to_3d(pc, [cv[2 * pc], cv[2 * pc + 1]]);
                let t = mesh.tangent_from_3d(c, v3);
                out.extend_from_slice(&t);
            }
            out
        });
        let sol = solve_sheet(
            &mesh,
            &grad,
            &params,
            &fields,
            &damage,
            &slab,
            v0_buf.as_deref(),
        )
        .unwrap();
        let p_mean = p_interior.iter().map(|&c| sol.speed_m_s(c)).sum::<f64>()
            / p_interior.len() as f64
            / CM_YR;
        let rms = sol.rms_speed_m_s(&mesh) / CM_YR;
        let drag_diss = sol.forces.basal_drag_dissipation_w;
        let plastic_diss = plastic_dissipation_per_length(
            &mesh,
            &sol.intact_yield_n_m,
            &damage,
            &sol.strain.eps_ii_s,
            &params.damage,
            std::f64::consts::PI * R_EARTH,
        );
        eprintln!(
            "convergence N={face_res:2}: plate_P={p_mean:.2} cm/yr, rms={rms:.2} cm/yr, \
             drag_diss={drag_diss:.3e} W, plastic_diss={plastic_diss:.3e} W/m, picard={}, pcg={}",
            sol.picard_iters, sol.linear_iters
        );
        dyn_results.push((face_res, p_mean, rms, drag_diss, plastic_diss));
        prev_sol = Some((mesh, sol.v));
    }

    let (_, p8, rms8, drag8, pl8) = dyn_results[0];
    let (_, p16, rms16, drag16, pl16) = dyn_results[1];
    let (_, p32, rms32, drag32, pl32) = dyn_results[2];
    eprintln!(
        "N=8/16/32 convergence total wall time: {:.2}s",
        t0.elapsed().as_secs_f64()
    );

    // Plate P speed and global RMS speed stay consistent across N = 8 -> 16 -> 32, tightening from
    // coarse (8 vs 32) to finer (16 vs 32).
    assert!(
        (p16 - p32).abs() / p32 < 0.25,
        "plate P speed N=16 ({p16:.2}) vs N=32 ({p32:.2})"
    );
    assert!(
        (p8 - p32).abs() / p32 < 0.45,
        "plate P speed N=8 ({p8:.2}) vs N=32 ({p32:.2})"
    );
    assert!(
        (rms16 - rms32).abs() / rms32 < 0.25,
        "global RMS speed N=16 ({rms16:.2}) vs N=32 ({rms32:.2})"
    );
    assert!(
        (rms8 - rms32).abs() / rms32 < 0.45,
        "global RMS speed N=8 ({rms8:.2}) vs N=32 ({rms32:.2})"
    );
    // Basal drag dissipation and plastic dissipation per meter stay consistent across refinement.
    assert!(
        (drag16 - drag32).abs() / drag32 < 0.40 && (drag8 - drag32).abs() / drag32 < 0.65,
        "basal drag dissipation N=8/16/32: {drag8:.3e} / {drag16:.3e} / {drag32:.3e}"
    );
    assert!(
        (pl16 - pl32).abs() / pl32 < 0.45 && (pl8 - pl32).abs() / pl32 < 0.65,
        "plastic dissipation N=8/16/32: {pl8:.3e} / {pl16:.3e} / {pl32:.3e}"
    );
}

// ---------------------------------------------------------------------------------------------
// Coupled self-organization from an unstructured start
// ---------------------------------------------------------------------------------------------

/// Legendre polynomial `P_l(x)`.
fn legendre(l: u32, x: f64) -> f64 {
    let (mut p0, mut p1) = (1.0, x);
    if l == 0 {
        return p0;
    }
    for k in 1..l {
        let k = f64::from(k);
        let p2 = ((2.0 * k + 1.0) * x * p1 - k * p0) / (k + 1.0);
        p0 = p1;
        p1 = p2;
    }
    p1
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / n, v[1] / n, v[2] / n]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Smooth zero-mean large-scale mantle anomaly (degrees 2..4 zonal harmonics about fixed axes),
/// scaled to an area-weighted RMS of `rms_k`.
fn mantle_anomaly_k(mesh: &CubedSphere, rms_k: f64) -> Vec<f64> {
    let modes: [(u32, [f64; 3], f64); 5] = [
        (2, [0.3, 0.9, 0.2], 1.0),
        (2, [0.8, -0.1, 0.6], -0.7),
        (3, [-0.5, 0.4, 0.75], 0.6),
        (3, [0.2, -0.6, 0.7], -0.5),
        (4, [0.9, 0.3, -0.3], 0.35),
    ];
    let mut f: Vec<f64> = mesh
        .pos
        .iter()
        .map(|&p| {
            modes
                .iter()
                .map(|&(l, u, a)| a * legendre(l, dot(unit(u), p)))
                .sum()
        })
        .collect();
    let area: f64 = mesh.area_m2.iter().sum();
    let mean = f.iter().zip(&mesh.area_m2).map(|(t, a)| t * a).sum::<f64>() / area;
    f.iter_mut().for_each(|t| *t -= mean);
    let rms = (f
        .iter()
        .zip(&mesh.area_m2)
        .map(|(t, a)| t * t * a)
        .sum::<f64>()
        / area)
        .sqrt();
    f.iter_mut().for_each(|t| *t *= rms_k / rms);
    f
}

/// Oceanic + continental lithosphere over a convecting mantle, with no slab, no damage and no
/// prescribed plate kinematics: young sea floor over upwellings, old sea floor over
/// downwellings, three continental blocks with passive margins.
fn unorganized_planet(face_res: u32) -> (CubedSphere, SheetColumns) {
    let mesh = CubedSphere::new(face_res, R_EARTH).unwrap();
    let n = mesh.cell_count();
    let dt = mantle_anomaly_k(&mesh, 100.0);
    let mut cols = ocean_columns(n, 60.0);
    let continents: [([f64; 3], f64); 3] = [
        ([1.0, 0.2, 0.3], 32.0),
        ([-0.4, -0.3, 0.85], 26.0),
        ([-0.5, 0.6, -0.6], 22.0),
    ];
    for c in 0..n {
        let p = mesh.pos[c];
        cols.mantle_delta_t_k[c] = dt[c];
        let age = (70.0 - 0.6 * dt[c]).clamp(5.0, 150.0);
        cols.thermal_age_myr[c] = (age / 5.0).round() * 5.0;
        if continents
            .iter()
            .any(|&(u, r)| dot(unit(u), p) > r.to_radians().cos())
        {
            set_continent(&mut cols, c);
        }
    }
    (mesh, cols)
}

/// Area-weighted RMS speed (cm/yr) over the cells selected by `keep`.
fn rms_cm_yr(mesh: &CubedSphere, sol: &SheetSolution, keep: &dyn Fn(usize) -> bool) -> f64 {
    let (mut s, mut a) = (0.0, 0.0);
    for c in (0..mesh.cell_count()).filter(|&c| keep(c)) {
        s += mesh.area_m2[c] * sol.speed_m_s(c).powi(2);
        a += mesh.area_m2[c];
    }
    (s / a).sqrt() / CM_YR
}

#[test]
fn coupled_lid_self_organizes_into_localized_subduction_and_mobile_plates() {
    let t0 = Instant::now();
    let (mesh, cols) = unorganized_planet(16);
    let n = mesh.cell_count();
    let grad = GradientOperator::new(&mesh).unwrap();
    let model = earth_column_model();
    let sea = ridge_sea_level(&model);
    let params = SheetParams::earth_like(PlanetSpec::earthlike().yield_stress_pa);
    let continental = |c: usize| cols.felsic_thickness_m[c] >= 5_000.0;
    let ocean: Vec<usize> = (0..n).filter(|&c| !continental(c)).collect();
    let margin = |c: usize| {
        mesh.stencil_of(c)[1..]
            .iter()
            .any(|&s| continental(s as usize))
    };

    // Root cause of diffuse nucleation: driving nucleation with the full thermal deficit of
    // every column that has any net-deficit gradient fails nearly the whole old ocean floor on
    // its own weight. The edge-load drive fails on buoyancy only columns with a free edge
    // against buoyant lithosphere; elsewhere only compression beyond yield (induced initiation)
    // can fail the lid.
    let mut tm = TectonicModel::new(
        mesh.clone(),
        model,
        sea,
        params,
        BoundaryParams::default(),
        cols.clone(),
        vec![0.0; n],
        SlabState::new(n),
        17,
    )
    .unwrap();
    let fields = tm.fields().clone();
    let sol0 = tm.solution().clone();
    let net_grad = grad.scalar_gradient(&fields.net_deficit_kg_m2).unwrap();
    let buoyancy_fails = |c: usize, load_kg_m2: f64| {
        fields.net_deficit_kg_m2[c] > 0.0
            && fields.gravity_m_s2 * load_kg_m2 * fields.lithosphere_thickness_m[c]
                > sol0.intact_yield_n_m[c]
    };
    let full_column: Vec<usize> = ocean
        .iter()
        .copied()
        .filter(|&c| {
            net_grad[c][0].hypot(net_grad[c][1]) > 0.0
                && buoyancy_fails(c, fields.thermal_deficit_kg_m2[c].max(0.0))
        })
        .collect();
    let edge: Vec<usize> = ocean
        .iter()
        .copied()
        .filter(|&c| buoyancy_fails(c, fields.edge_load_kg_m2(&grad, c)))
        .collect();
    let edge_on_margin = edge.iter().filter(|&&c| margin(c)).count();
    let ratios = failure_ratios(
        &grad,
        &fields,
        &sol0.compressive_stress_n_m,
        &sol0.intact_yield_n_m,
    )
    .unwrap();
    let failing = ocean.iter().filter(|&&c| ratios[c] > 1.0).count();
    eprintln!(
        "epoch 0: {} ocean cells fail on buoyancy: full column {}, edge load {} ({edge_on_margin} \
         on continental margins); {failing} fail with compression; rms {:.2} cm/yr",
        ocean.len(),
        full_column.len(),
        edge.len(),
        sol0.rms_speed_m_s(&mesh) / CM_YR
    );
    assert!(full_column.len() as f64 > 0.5 * ocean.len() as f64);
    assert!(!edge.is_empty() && edge_on_margin == edge.len());

    // Ten 5 Myr epochs from zero slab, zero damage and no prescribed kinematics.
    for _ in 0..10 {
        tm.advance(5.0 * MYR).unwrap();
        assert!(tm.last_slab_report().relative_residual() < 1e-12);
    }
    tm.state().validate(&mesh).unwrap();
    let sol = tm.solution();
    let sp = &tm.params().slab;
    let slab_cells: Vec<usize> = ocean
        .iter()
        .copied()
        .filter(|&c| tm.slab().presence(&mesh, sp, c) > 0.1)
        .collect();
    let slab_frac = slab_cells.len() as f64 / ocean.len() as f64;
    let mass = |cells: &mut dyn Iterator<Item = usize>| {
        cells
            .map(|c| tm.slab().s_kg_m2[c] * mesh.area_m2[c])
            .sum::<f64>()
    };
    let total_mass = mass(&mut (0..n));
    let b = &tm.state().boundaries;
    let near_trench = |c: usize| {
        mesh.stencil_of(c)
            .iter()
            .any(|&s| b.class[s as usize] == BoundaryClass::Trench)
    };
    let localized_mass = mass(&mut (0..n).filter(|&c| margin(c) || near_trench(c)));
    let count = |k: BoundaryClass| b.count(k);
    let mut eps = sol.strain.eps_ii_s.clone();
    eps.sort_by(|a, b| a.total_cmp(b));
    let median = eps[n / 2];
    let p99 = eps[n * 99 / 100];
    let boundary_cells = n - count(BoundaryClass::Interior);
    let rms = sol.rms_speed_m_s(&mesh) / CM_YR;
    let rms_ocean = rms_cm_yr(&mesh, sol, &|c| !continental(c));
    let rms_cont = rms_cm_yr(&mesh, sol, &continental);
    let damaged = tm.damage().iter().filter(|d| **d > 0.5).count();
    eprintln!(
        "50 Myr ({:.2}s): rms {rms:.2} cm/yr (ocean {rms_ocean:.2}, continent {rms_cont:.2}); \
         slab on {:.1}% of ocean cells, {:.1}% of slab mass on margins or trenches; ridge {}, \
         trench {}, transform {}, collision {}, rift {}; p99/median eps {:.1}, max/median {:.0}; \
         {damaged} damaged cells; forces {:?}",
        t0.elapsed().as_secs_f64(),
        100.0 * slab_frac,
        100.0 * localized_mass / total_mass,
        count(BoundaryClass::Ridge),
        count(BoundaryClass::Trench),
        count(BoundaryClass::Transform),
        count(BoundaryClass::CollisionOrogen),
        count(BoundaryClass::Rift),
        p99 / median,
        eps[n - 1] / median,
        sol.forces,
    );
    // Localized subduction: slabs on a minority of the ocean floor, on margins and trenches.
    assert!(
        slab_frac > 0.0 && slab_frac < 0.25,
        "slab ocean fraction {slab_frac}"
    );
    // Saturating damage heals bands that stop slipping, so a few abandoned slab stubs linger
    // off the active margins (89.7% localized at N = 16 after 50 Myr).
    assert!(localized_mass > 0.85 * total_mass);
    // Mobile plates at plate-tectonic speeds, the oceans faster than the continents.
    assert!((1.5..=10.0).contains(&rms), "rms {rms} cm/yr");
    assert!(rms_ocean > rms_cont);
    // Distinct boundary classes and crisp localization: a boundary network on a minority of
    // cells, deforming far faster than the plate interiors, with damage confined to it.
    assert!(count(BoundaryClass::Ridge) > 0);
    assert!(count(BoundaryClass::Trench) > 0);
    assert!(count(BoundaryClass::Transform) + count(BoundaryClass::CollisionOrogen) > 0);
    assert!((boundary_cells as f64) < 0.4 * n as f64);
    assert!(
        p99 / median > 8.0,
        "p99/median strain rate {}",
        p99 / median
    );
    assert!(damaged > 0 && (damaged as f64) < 0.35 * n as f64);
    // Trenches converge and carry slabs with a polarity.
    let trenches: Vec<usize> = (0..n)
        .filter(|&c| b.class[c] == BoundaryClass::Trench)
        .collect();
    let fed = trenches
        .iter()
        .filter(|&&c| b.convergence_m_s[c] > 0.0 && b.slab_kg_m2[c] > 0.0)
        .count();
    assert!(fed as f64 > 0.5 * trenches.len() as f64);
}

#[test]
fn executor_sheet_solve_is_thread_count_independent_and_fully_converged() {
    let (model, _) = run_nnr_morvel56_benchmark(16).unwrap();
    let mesh = model.mesh();
    let params = model.params();
    let solve_on = |threads: Option<usize>| {
        let cancel = deeptime_runtime::CancelToken::default();
        match threads {
            None => solve_sheet_with_executor(
                mesh,
                model.gradient(),
                params,
                model.fields(),
                model.damage(),
                model.slab(),
                None,
                &deeptime_runtime::SerialExecutor,
                &cancel,
            ),
            Some(t) => solve_sheet_with_executor(
                mesh,
                model.gradient(),
                params,
                model.fields(),
                model.damage(),
                model.slab(),
                None,
                &deeptime_runtime::RayonExecutor::new(t).unwrap(),
                &cancel,
            ),
        }
        .unwrap()
    };
    let serial = solve_on(None);
    let four = solve_on(Some(4));
    let pool = solve_sheet(
        mesh,
        model.gradient(),
        params,
        model.fields(),
        model.damage(),
        model.slab(),
        None,
    )
    .unwrap();
    // D-07: bit-identical for every executor and thread count.
    assert_eq!(serial, four);
    assert_eq!(serial, pool);
    assert_eq!(&serial, model.solution());
    // The accepted iterate solves its own linear system to the full linear tolerance.
    let n = mesh.cell_count();
    let forces = sheet_forces(
        mesh,
        model.gradient(),
        params,
        model.fields(),
        model.damage(),
        model.slab(),
    )
    .unwrap();
    let drag: Vec<f64> = forces
        .slab_drag_pa_s_m
        .iter()
        .map(|d| params.basal_drag_pa_s_m + d)
        .collect();
    let a = deeptime_kernel::solver::assemble_viscous_sheet(
        mesh,
        &serial.eta_bar,
        &drag,
        &vec![0.0; n],
    )
    .unwrap();
    let rhs = forces.total();
    let mut av = vec![0.0; 2 * n];
    a.csr().matvec(&serial.v, &mut av);
    let res = av
        .iter()
        .zip(&rhs)
        .map(|(x, b)| (b - x) * (b - x))
        .sum::<f64>()
        .sqrt()
        / rhs.iter().map(|b| b * b).sum::<f64>().sqrt();
    eprintln!(
        "executor solve N=16: Picard {}, PCG {}, final relative residual {res:.2e}",
        serial.picard_iters, serial.linear_iters
    );
    assert!(res <= 2.0 * params.linear_rel_tol, "final residual {res:e}");
    // Cancellation is honoured with no partial result.
    let cancel = deeptime_runtime::CancelToken::default();
    cancel.cancel();
    let err = solve_sheet_with_executor(
        mesh,
        model.gradient(),
        params,
        model.fields(),
        model.damage(),
        model.slab(),
        None,
        &deeptime_runtime::SerialExecutor,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::Cancelled);
}

/// `N = 32` (6,144 cells) sheet solve timing on the NNR-MORVEL56 present-day Earth.
#[test]
#[ignore]
fn bench_sheet_solve_n32() {
    let (model, rep) = run_nnr_morvel56_benchmark(32).unwrap();
    eprintln!(
        "NNR-MORVEL56 N=32: rms {:.2} vs {:.2} cm/yr, vec_corr {:.3}, speed_r {:.3}",
        rep.global_rms_predicted_cm_yr,
        rep.global_rms_reference_cm_yr,
        rep.global_vector_correlation,
        rep.plate_speed_pearson_r
    );
    let mesh = model.mesh();
    let cold = || {
        solve_sheet(
            mesh,
            model.gradient(),
            model.params(),
            model.fields(),
            model.damage(),
            model.slab(),
            None,
        )
        .unwrap()
    };
    let warm_v0 = model.solution().v.clone();
    for _ in 0..2 {
        let t = Instant::now();
        let sol = cold();
        let cold_s = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let warm = solve_sheet(
            mesh,
            model.gradient(),
            model.params(),
            model.fields(),
            model.damage(),
            model.slab(),
            Some(&warm_v0),
        )
        .unwrap();
        let warm_s = t.elapsed().as_secs_f64();
        eprintln!(
            "solve_sheet N=32: cold {cold_s:.3}s (Picard {}, PCG {}), warm {warm_s:.3}s \
             (Picard {}, PCG {})",
            sol.picard_iters, sol.linear_iters, warm.picard_iters, warm.linear_iters
        );
    }
    let cancel = deeptime_runtime::CancelToken::default();
    let serial = deeptime_runtime::SerialExecutor;
    let four = deeptime_runtime::RayonExecutor::new(4).unwrap();
    let on = |exec_name: &str, sol: &dyn Fn() -> SheetSolution| {
        let t = Instant::now();
        let s = sol();
        eprintln!(
            "solve_sheet_with_executor N=32 cold, {exec_name}: {:.3}s (Picard {}, PCG {})",
            t.elapsed().as_secs_f64(),
            s.picard_iters,
            s.linear_iters
        );
        s
    };
    let a = on("SerialExecutor", &|| {
        solve_sheet_with_executor(
            mesh,
            model.gradient(),
            model.params(),
            model.fields(),
            model.damage(),
            model.slab(),
            None,
            &serial,
            &cancel,
        )
        .unwrap()
    });
    let b = on("RayonExecutor(4)", &|| {
        solve_sheet_with_executor(
            mesh,
            model.gradient(),
            model.params(),
            model.fields(),
            model.damage(),
            model.slab(),
            None,
            &four,
            &cancel,
        )
        .unwrap()
    });
    assert_eq!(a, b);
}

// ---------------------------------------------------------------------------------------------
// A mature subduction system sustains itself
// ---------------------------------------------------------------------------------------------

/// The Earth snapshot evolved with its own slab and damage (columns fixed in the mantle frame):
/// the trench keeps consuming converging lithosphere, its slab keeps pulling the plate behind
/// it, and the plate keeps a steady trench-ward speed below the slab's terminal speed with no
/// grid-scale cell racing ahead of it.
#[test]
fn mature_subduction_system_sustains_trenchward_plate_motion() {
    let mut snap = earth_snapshot(16);
    let mesh = snap.model.mesh().clone();
    let n = mesh.cell_count();
    let terminal = snap.model.params().slab.terminal_speed_m_s / CM_YR;
    let mut speeds = Vec::new();
    for _ in 0..10 {
        snap.model.advance(5.0 * MYR).unwrap();
        assert!(snap.model.last_slab_report().relative_residual() < 1e-12);
        let sol = snap.model.solution();
        let mean = snap
            .p_interior
            .iter()
            .map(|&c| sol.speed_m_s(c))
            .sum::<f64>()
            / snap.p_interior.len() as f64
            / CM_YR;
        let vmax = (0..n).map(|c| sol.speed_m_s(c)).fold(0.0, f64::max) / CM_YR;
        let trench_mass: f64 = snap
            .trench_band
            .iter()
            .map(|&c| snap.model.slab().s_kg_m2[c] * mesh.area_m2[c])
            .sum();
        eprintln!(
            "mature system: plate P {mean:.2} cm/yr, vmax {vmax:.2} cm/yr, trench slab {trench_mass:.3e} kg"
        );
        assert!(trench_mass > 0.0);
        assert!(
            vmax < 2.0 * mean,
            "a grid-scale cell outruns the plate: {vmax} vs {mean}"
        );
        speeds.push(mean);
    }
    let last = *speeds.last().unwrap();
    assert!(
        (5.0..terminal).contains(&last),
        "plate P settles at {last} cm/yr"
    );
    assert!(
        (last - speeds[speeds.len() - 2]).abs() < 0.05 * last,
        "plate P speed settles: {speeds:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Plate identity.
// ---------------------------------------------------------------------------------------------

/// The partition of a two-plate Euler fixture recovers both plates, their prescribed Euler
/// vectors and the fixture's plate of almost every cell; boundary cells join the plate whose
/// rotation predicts their velocity.
#[test]
fn plate_partition_recovers_the_rigid_plates_of_a_kinematic_fixture() {
    let rate = 5.0 * CM_YR;
    let fx = KinematicFixture::divergent_convergent(8, R_EARTH, rate, 35_000.0, 0.0, 7).unwrap();
    let mesh = fx.mesh();
    let st = fx.state();
    let part = partition_plates(
        mesh,
        &st.velocity_dofs(),
        &st.eps_ii_s,
        &st.boundaries.class,
    )
    .unwrap();
    assert_eq!(part.count(), 2, "plates: {:?}", part.plates);
    assert_eq!(part.plate_of_cell.len(), mesh.cell_count());
    // Map provisional labels to the fixture's plates by majority.
    let mut agree = 0usize;
    for want in 0..2u16 {
        let label = part.plate_of_cell[fx.plate_of_cell().iter().position(|&p| p == want).unwrap()];
        let plate = part.plate(label).unwrap();
        let w = fx.plates()[want as usize].omega_rad_s;
        let err = (0..3)
            .map(|i| (plate.omega_rad_s[i] - w[i]).powi(2))
            .sum::<f64>()
            .sqrt();
        let norm = (0..3).map(|i| w[i] * w[i]).sum::<f64>().sqrt();
        assert!(
            err <= 0.05 * norm,
            "plate {want}: omega {:?} vs {w:?}",
            plate.omega_rad_s
        );
        assert!(
            plate.rms_misfit_m_s < 0.2 * rate,
            "misfit {}",
            plate.rms_misfit_m_s
        );
        agree += (0..mesh.cell_count())
            .filter(|&c| fx.plate_of_cell()[c] == want && part.plate_of_cell[c] == label)
            .count();
    }
    assert!(
        agree as f64 >= 0.97 * mesh.cell_count() as f64,
        "{agree} of {} cells on their fixture plate",
        mesh.cell_count()
    );
    // A boundary network with gaps (here: none classified at all) still separates the two
    // rigid plates along the strain-rate ridge.
    let open = vec![BoundaryClass::Interior; mesh.cell_count()];
    let gap = partition_plates(mesh, &st.velocity_dofs(), &st.eps_ii_s, &open).unwrap();
    assert_eq!(
        gap.count(),
        2,
        "plates across a gapped boundary: {:?}",
        gap.plates
    );
    let total: f64 = part.plates.iter().map(|p| p.area_m2).sum();
    let sphere: f64 = mesh.area_m2.iter().sum();
    assert!((total - sphere).abs() <= 1e-9 * sphere);
    let ([lat, _], w) = part.plates[0].euler_pole();
    assert!((w - rate / R_EARTH).abs() <= 0.05 * rate / R_EARTH);
    assert!(
        (lat.abs() - std::f64::consts::FRAC_PI_2).abs() < 0.1,
        "fixture plates spin about the polar (+-y) axis: pole latitude {lat}"
    );
}

/// Labels persist across epochs, a new plate gets a fresh label, and a sheet with no interior
/// cell is a single plate.
#[test]
fn plate_tracker_keeps_labels_and_issues_fresh_ones() {
    let fx = KinematicFixture::equatorial_transform(8, R_EARTH, 3.0 * CM_YR, 3).unwrap();
    let mesh = fx.mesh();
    let st = fx.state();
    let mut tracker = PlateTracker::default();
    let mut first = partition_plates(
        mesh,
        &st.velocity_dofs(),
        &st.eps_ii_s,
        &st.boundaries.class,
    )
    .unwrap();
    tracker.assign(mesh, &mut first).unwrap();
    assert_eq!(first.count(), 2);
    let mut again = partition_plates(
        mesh,
        &st.velocity_dofs(),
        &st.eps_ii_s,
        &st.boundaries.class,
    )
    .unwrap();
    tracker.assign(mesh, &mut again).unwrap();
    assert_eq!(again.plate_of_cell, first.plate_of_cell);
    assert_eq!(tracker.next_label, 2);
    // Split the northern plate in two along a meridian: one half keeps its label.
    let mut split = again.clone();
    let north = split.plate_of_cell[mesh.locate([0.0, 1.0, 0.0]).unwrap() as usize];
    let mut provisional: Vec<u16> = Vec::new();
    for c in 0..mesh.cell_count() {
        let p = split.plate_of_cell[c];
        provisional.push(if p == north && mesh.pos[c][0] > 0.3 {
            2
        } else {
            p
        });
    }
    split.plate_of_cell = provisional;
    let mut extra = split.plates[0].clone();
    extra.label = 2;
    split.plates.push(extra);
    tracker.assign(mesh, &mut split).unwrap();
    let labels: BTreeSet<u16> = split.plate_of_cell.iter().copied().collect();
    assert_eq!(labels.len(), 3);
    assert!(labels.contains(&0) && labels.contains(&1) && labels.contains(&2));
    assert_eq!(tracker.next_label, 3);
    // No interior cell: no marker, one plate.
    let all = vec![BoundaryClass::Rift; mesh.cell_count()];
    let one = partition_plates(mesh, &st.velocity_dofs(), &st.eps_ii_s, &all).unwrap();
    assert_eq!(one.count(), 1);
    assert!(one.plate_of_cell.iter().all(|&p| p == 0));
    // Wrong lengths are explicit errors.
    assert!(
        partition_plates(
            mesh,
            &st.velocity_dofs()[1..],
            &st.eps_ii_s,
            &st.boundaries.class
        )
        .is_err()
    );
}
