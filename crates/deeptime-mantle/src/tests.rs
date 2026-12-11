// SPDX-License-Identifier: MPL-2.0
//! Fast M1 mantle gate tests: 1D thermal history and lid regimes for Earth, Mars and Venus,
//! the 2D buoyancy shell with dynamic topography, and keyed plume / LIP determinism.

use super::*;
use deeptime_kernel::mesh::{CubedSphere, dot3};
use deeptime_model::{ErrorCode, PlanetBodyParams, PlanetSpec};
use deeptime_runtime::{CancelToken, RayonExecutor};

fn earth() -> (PlanetSpec, ThermalParams, f64) {
    (
        PlanetSpec::earthlike(),
        ThermalParams::earth_calibrated(),
        288.0,
    )
}

fn mars() -> (PlanetSpec, ThermalParams, f64) {
    let mut spec = PlanetSpec::earthlike();
    spec.preset_name = "mars".to_string();
    spec.radius_m = 3.39e6;
    spec.gravity_m_s2 = 3.71;
    spec.core_radius_frac = 0.5;
    spec.inner_core_radius_frac = 0.0;
    spec.initial_mantle_temp_k = 1_700.0;
    spec.yield_stress_pa = 180.0e6;
    let mut params = ThermalParams::earth_calibrated();
    params.core_density_kg_m3 = 7_000.0;
    params.core_liquidus_cmb_k = Some(2_300.0);
    (spec, params, 220.0)
}

fn venus() -> (PlanetSpec, ThermalParams, f64) {
    let mut spec = PlanetSpec::earthlike();
    spec.preset_name = "venus".to_string();
    spec.radius_m = 6.052e6;
    spec.gravity_m_s2 = 8.87;
    spec.core_radius_frac = 0.52;
    spec.inner_core_radius_frac = 0.0;
    spec.initial_mantle_temp_k = 1_700.0;
    // A 737 K surface stiffens the lid, so the yield stress is higher than the cool Earth lid.
    spec.yield_stress_pa = 65.0e6;
    let mut params = ThermalParams::earth_calibrated();
    params.core_liquidus_cmb_k = Some(3_500.0);
    (spec, params, 737.0)
}

/// Runs 500 Myr in 5 Myr steps and returns samples every 100 Myr plus the final state.
fn run_500_myr(
    case: (PlanetSpec, ThermalParams, f64),
    tidal_w: f64,
) -> (
    ThermalModel,
    ThermalState1d,
    ThermalState1d,
    Vec<ThermalDiagnostics>,
) {
    let (spec, params, t_surface) = case;
    let model = ThermalModel::new(&spec, params).unwrap();
    let initial = model.initial_state().unwrap();
    let mut s = initial.clone();
    let mut body = PlanetBodyParams::earth_present(&spec);
    body.lunar_tidal_heat_w = tidal_w;
    let forcing = ThermalForcing::from_body(&body, t_surface);
    let mut samples = vec![model.diagnose(&s, &forcing).unwrap()];
    for step in 1..=100 {
        let d = model.advance(&mut s, 5.0 * MYR_S, &forcing).unwrap();
        if step % 20 == 0 {
            samples.push(d);
        }
    }
    (model, initial, s, samples)
}

#[test]
fn earth_mobile_lid_cools_with_realistic_heat_flow_and_closes_energy() {
    let (model, initial, end, samples) = run_500_myr(earth(), 3.7e12);
    assert!(
        end.t_mantle_k < initial.t_mantle_k - 20.0,
        "mantle must cool"
    );
    assert!(end.t_cmb_k < initial.t_cmb_k, "core must cool");
    assert!(
        end.inner_core_radius_m >= initial.inner_core_radius_m,
        "inner core must not shrink while the core cools"
    );
    assert!((initial.inner_core_radius_m - 0.192 * 6.371e6).abs() < 1.0e3);
    for d in &samples {
        assert_eq!(d.lid_regime, LidRegime::Mobile);
        let q = d.surface_heat_flow_w_m2 * 1.0e3;
        assert!((65.0..=95.0).contains(&q), "heat flow {q} mW/m^2");
        assert!(
            (0.15..0.45).contains(&d.urey_ratio),
            "Urey {}",
            d.urey_ratio
        );
        assert!((1.0e6..1.0e8).contains(&d.convective_stress_pa));
        assert!(d.q_cmb_w > 0.0 && d.cmb_jump_k > 0.0);
    }
    assert!(
        (10.0e12..13.0e12).contains(&samples[0].h_rad_w),
        "radiogenic heat {}",
        samples[0].h_rad_w
    );
    // Radiogenic heat decays: all four isotopes decline in time.
    assert!(samples[5].h_rad_w < samples[0].h_rad_w);
    let closure = model.energy_closure(&end);
    assert!(closure.relative < 1e-9, "closure {closure:?}");
    assert!(closure.gross_flux_j > 1.0e29);
}

#[test]
fn mars_is_stagnant_lid_with_low_heat_flow() {
    let (model, initial, end, samples) = run_500_myr(mars(), 0.0);
    let (_, _, _, earth_samples) = run_500_myr(earth(), 0.0);
    for d in &samples {
        assert_eq!(d.lid_regime, LidRegime::Stagnant);
        assert_eq!(d.mobile_fraction, 0.0);
        assert!(d.surface_heat_flow_w_m2 < 0.4 * earth_samples[0].surface_heat_flow_w_m2);
    }
    assert!(end.t_cmb_k < initial.t_cmb_k, "core must cool");
    assert!(model.energy_closure(&end).relative < 1e-9);
}

#[test]
fn venus_is_episodic_with_partial_mobile_fraction() {
    let (model, initial, end, samples) = run_500_myr(venus(), 0.0);
    for d in &samples {
        assert_eq!(
            d.lid_regime,
            LidRegime::Episodic,
            "ratio {}",
            d.stress_ratio
        );
        assert!(d.mobile_fraction > 0.0 && d.mobile_fraction < 1.0);
    }
    assert!(end.t_cmb_k < initial.t_cmb_k);
    assert!(model.energy_closure(&end).relative < 1e-9);
}

#[test]
fn lunar_tidal_heat_from_body_params_warms_the_mantle_and_enters_the_ledger() {
    let (_, _, with_tide, _) = run_500_myr(earth(), 3.7e12);
    let (model, _, no_tide, _) = run_500_myr(earth(), 0.0);
    assert!(with_tide.t_mantle_k > no_tide.t_mantle_k + 0.3);
    let expected = 0.1 * 3.7e12 * 500.0 * MYR_S;
    assert!((with_tide.ledger.tidal_j - expected).abs() < 1e-6 * expected);
    assert_eq!(no_tide.ledger.tidal_j, 0.0);
    assert!(model.energy_closure(&with_tide).relative < 1e-9);
}

#[test]
fn invalid_inputs_are_explicit_errors() {
    let (spec, params, t_s) = earth();
    let mut bad = spec.clone();
    bad.yield_stress_pa = 0.0;
    let err = ThermalModel::new(&bad, params.clone()).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    // No inner core and no explicit liquidus.
    let mut no_core = spec.clone();
    no_core.inner_core_radius_frac = 0.0;
    assert!(ThermalModel::new(&no_core, params.clone()).is_err());
    // Explicit liquidus conflicts with a specified inner core.
    let mut conflict = params.clone();
    conflict.core_liquidus_cmb_k = Some(3_000.0);
    assert!(ThermalModel::new(&spec, conflict).is_err());
    let model = ThermalModel::new(&spec, params).unwrap();
    let mut s = model.initial_state().unwrap();
    let hot_surface = ThermalForcing {
        t_surface_k: s.t_mantle_k + 1.0,
        lunar_tidal_heat_w: 0.0,
    };
    assert!(model.advance(&mut s, MYR_S, &hot_surface).is_err());
    let ok = ThermalForcing {
        t_surface_k: t_s,
        lunar_tidal_heat_w: 0.0,
    };
    assert!(model.advance(&mut s, 0.0, &ok).is_err());
}

fn cap_mask(mesh: &CubedSphere, axis: [f64; 3], half_angle_deg: f64) -> Vec<bool> {
    let c = half_angle_deg.to_radians().cos();
    mesh.pos.iter().map(|&p| dot3(p, axis) > c).collect()
}

/// Convective overturn time of the initial Earth mantle from the 1D thermal model.
fn earth_overturn_s() -> f64 {
    let (spec, params, t_surface) = earth();
    let model = ThermalModel::new(&spec, params).unwrap();
    let body = PlanetBodyParams::earth_present(&spec);
    let forcing = ThermalForcing::from_body(&body, t_surface);
    model
        .diagnose(&model.initial_state().unwrap(), &forcing)
        .unwrap()
        .convective_overturn_time_s
}

fn shell_params() -> ShellParams {
    ShellParams::from_spec(&PlanetSpec::earthlike()).unwrap()
}

#[test]
fn continental_cap_blankets_and_warms_the_mantle_beneath_it() {
    let mesh = CubedSphere::new(16, 6.371e6).unwrap();
    let cap = cap_mask(&mesh, [0.0, 0.0, 1.0], 35.0);
    let n = mesh.cell_count();
    let h_felsic: Vec<f64> = cap.iter().map(|&c| if c { 35.0e3 } else { 0.0 }).collect();
    let slab = vec![0.0; n];
    let mut shell = MantleShell::new(&mesh, shell_params()).unwrap();
    let forcing = ShellForcing {
        q_reference_w_m2: 0.08,
        h_felsic_m: &h_felsic,
        slab_state: &slab,
        plume_swell_k: None,
        convective_overturn_time_s: earth_overturn_s(),
    };
    let mut warming = Vec::new();
    for step in 1..=20 {
        let report = shell.step(&mesh, 5.0 * MYR_S, &forcing).unwrap();
        assert!(report.solve.converged);
        if step % 10 == 0 {
            let (sum, cnt) = cap
                .iter()
                .zip(&shell.delta_t_k)
                .filter(|(c, _)| **c)
                .fold((0.0, 0), |(s, k), (_, t)| (s + t, k + 1));
            warming.push(sum / f64::from(cnt));
        }
    }
    // 50 Myr and 100 Myr: warming grows and lands in the +40..+200 K window at 100 Myr.
    assert!(warming[0] > 0.0 && warming[1] > warming[0], "{warming:?}");
    assert!(
        (40.0..=200.0).contains(&warming[1]),
        "100 Myr warming {warming:?}"
    );
    assert!(area_mean(&mesh, &shell.delta_t_k).abs() < 1e-9);
    // Warm sub-continental mantle uplifts the continent dynamically.
    let cap_h = cap
        .iter()
        .zip(&shell.h_dyn_m)
        .filter(|(c, _)| **c)
        .map(|(_, h)| *h)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(cap_h > 0.0);
}

#[test]
fn cold_slab_downwelling_subsides_the_surface_with_zero_mean_topography() {
    let mesh = CubedSphere::new(16, 6.371e6).unwrap();
    let n = mesh.cell_count();
    let slab_cells = cap_mask(&mesh, [1.0, 0.0, 0.0], 20.0);
    let slab: Vec<f64> = slab_cells
        .iter()
        .map(|&c| if c { 0.5 } else { 0.0 })
        .collect();
    let h_felsic = vec![0.0; n];
    let mut shell = MantleShell::new(&mesh, shell_params()).unwrap();
    let forcing = ShellForcing {
        q_reference_w_m2: 0.08,
        h_felsic_m: &h_felsic,
        slab_state: &slab,
        plume_swell_k: None,
        convective_overturn_time_s: earth_overturn_s(),
    };
    for _ in 0..10 {
        shell.step(&mesh, 5.0 * MYR_S, &forcing).unwrap();
    }
    let centre = mesh.locate([1.0, 0.0, 0.0]).unwrap() as usize;
    assert!(
        shell.delta_t_k[centre] < -40.0,
        "slab anomaly {}",
        shell.delta_t_k[centre]
    );
    assert!(
        shell.h_dyn_m[centre] < -200.0,
        "h_dyn {}",
        shell.h_dyn_m[centre]
    );
    let peak = shell.h_dyn_m.iter().fold(0.0f64, |m, h| m.max(h.abs()));
    assert!((200.0..2_500.0).contains(&peak), "peak |h_dyn| {peak} m");
    let moment: f64 = mesh
        .area_m2
        .iter()
        .zip(&shell.h_dyn_m)
        .map(|(a, h)| a * h)
        .sum();
    let scale: f64 = mesh
        .area_m2
        .iter()
        .zip(&shell.h_dyn_m)
        .map(|(a, h)| a * h.abs())
        .sum();
    assert!(moment.abs() / scale < 1e-9, "sum(area h_dyn) = {moment}");
    // Basal traction proxy is finite and nonzero where the anomaly has a gradient.
    let traction = shell.basal_traction_pa(&mesh).unwrap();
    assert!(
        traction
            .iter()
            .all(|t| t[0].is_finite() && t[1].is_finite())
    );
    assert!(traction.iter().any(|t| t[0].hypot(t[1]) > 1.0e3));
    // Same state, same inputs: the step is deterministic.
    let mut again = MantleShell::new(&mesh, shell_params()).unwrap();
    for _ in 0..10 {
        again.step(&mesh, 5.0 * MYR_S, &forcing).unwrap();
    }
    assert_eq!(again.delta_t_k, shell.delta_t_k);
}

#[test]
fn tangent_gradient_recovers_a_linear_field_and_inputs_are_validated() {
    let mesh = CubedSphere::new(16, 6.371e6).unwrap();
    let c = 3.0e-6; // K per metre of z
    let field: Vec<f64> = mesh.pos.iter().map(|p| c * 6.371e6 * p[1]).collect(); // the mesh pole axis is +Y
    let g = tangent_gradient(&mesh, &field).unwrap();
    for cell in (0..mesh.cell_count()).step_by(37) {
        let lat = mesh.cell_lat_lon(cell as u32).0;
        let want = c * lat.cos();
        assert!(g[cell][0].abs() < 0.1 * c, "east {}", g[cell][0]);
        assert!(
            (g[cell][1] - want).abs() < 0.1 * c,
            "north {} vs {want}",
            g[cell][1]
        );
    }
    let n = mesh.cell_count();
    let mut shell = MantleShell::new(&mesh, shell_params()).unwrap();
    let bad_slab = vec![1.5; n];
    let zeros = vec![0.0; n];
    let forcing = ShellForcing {
        q_reference_w_m2: 0.08,
        h_felsic_m: &zeros,
        slab_state: &bad_slab,
        plume_swell_k: None,
        convective_overturn_time_s: earth_overturn_s(),
    };
    assert!(shell.step(&mesh, MYR_S, &forcing).is_err());
    let short = vec![0.0; n - 1];
    let forcing = ShellForcing {
        slab_state: &short,
        ..forcing
    };
    assert!(shell.step(&mesh, MYR_S, &forcing).is_err());
}

#[test]
fn convective_seed_is_keyed_zero_mean_large_scale_and_drives_topography() {
    let mesh = CubedSphere::new(16, 6.371e6).unwrap();
    let n = mesh.cell_count();
    let rms_k = 120.0;
    let shell = MantleShell::with_convective_seed(&mesh, shell_params(), 42, rms_k).unwrap();
    // Zero area mean and the requested RMS.
    assert!(area_mean(&mesh, &shell.delta_t_k).abs() < 1e-9);
    let sq: Vec<f64> = shell.delta_t_k.iter().map(|t| t * t).collect();
    let rms = area_mean(&mesh, &sq).sqrt();
    assert!((rms - rms_k).abs() < 1e-9 * rms_k, "rms {rms}");
    // Degrees 2..=5 only: no dipole (l = 1) moment, and the planform is smooth cell to cell.
    for axis in 0..3 {
        let moment: Vec<f64> = shell
            .delta_t_k
            .iter()
            .zip(&mesh.pos)
            .map(|(t, p)| t * p[axis])
            .collect();
        let m = area_mean(&mesh, &moment);
        assert!(m.abs() < 0.02 * rms_k, "dipole moment {axis}: {m}");
    }
    // Large-scale planform: the departure from the stencil mean (a discrete Laplacian) is a
    // small fraction of the anomaly itself.
    let rough: Vec<f64> = (0..n)
        .map(|c| {
            let st = &mesh.stencil_of(c)[1..];
            let mean =
                st.iter().map(|&s| shell.delta_t_k[s as usize]).sum::<f64>() / st.len() as f64;
            (shell.delta_t_k[c] - mean).powi(2)
        })
        .collect();
    let rough = area_mean(&mesh, &rough).sqrt();
    assert!(rough < 0.15 * rms_k, "stencil roughness {rough} K");
    // Live dynamic topography (+/- several hundred metres) and basal traction gradients.
    let (lo, hi) = shell
        .h_dyn_m
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), h| {
            (a.min(*h), b.max(*h))
        });
    eprintln!("convective seed: h_dyn {lo:.0}..{hi:.0} m, stencil roughness {rough:.2} K");
    assert!(lo < -300.0 && hi > 300.0, "h_dyn {lo}..{hi}");
    assert!(lo > -2_500.0 && hi < 2_500.0, "h_dyn {lo}..{hi}");
    let traction = shell.basal_traction_pa(&mesh).unwrap();
    assert!(traction.iter().any(|t| t[0].hypot(t[1]) > 1.0e3));
    // Keyed: same seed bit-identical, another seed different, and the pattern is a function of
    // position, not of the mesh resolution.
    let again = MantleShell::with_convective_seed(&mesh, shell_params(), 42, rms_k).unwrap();
    assert_eq!(again, shell);
    let other = MantleShell::with_convective_seed(&mesh, shell_params(), 43, rms_k).unwrap();
    assert_ne!(other.delta_t_k, shell.delta_t_k);
    let fine = CubedSphere::new(32, 6.371e6).unwrap();
    let fine_shell = MantleShell::with_convective_seed(&fine, shell_params(), 42, rms_k).unwrap();
    let mismatch: Vec<f64> = (0..fine.cell_count())
        .map(|c| {
            let coarse = mesh.locate(fine.pos[c]).unwrap() as usize;
            (fine_shell.delta_t_k[c] - shell.delta_t_k[coarse]).powi(2)
        })
        .collect();
    let mismatch = area_mean(&fine, &mismatch).sqrt();
    eprintln!("convective seed: N=16 vs N=32 RMS mismatch {mismatch:.2} K");
    assert!(
        mismatch < 0.25 * rms_k,
        "N=16 vs N=32 seed mismatch {mismatch} K"
    );
    // A zero amplitude is the quiescent shell; invalid amplitudes are explicit errors.
    let quiet = MantleShell::with_convective_seed(&mesh, shell_params(), 42, 0.0).unwrap();
    assert_eq!(quiet, MantleShell::new(&mesh, shell_params()).unwrap());
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        assert!(MantleShell::with_convective_seed(&mesh, shell_params(), 42, bad).is_err());
    }
}

struct PlumeRun {
    pop: PlumePopulation,
    events: Vec<deeptime_model::CausalEvent>,
}

fn run_plumes(threads: usize, seed: u64) -> PlumeRun {
    let mesh = CubedSphere::new(8, 6.371e6).unwrap();
    let exec = RayonExecutor::new(threads).unwrap();
    let engine = PlumeEngine::new(&mesh, seed, PlumeParams::earth_like()).unwrap();
    let cancel = CancelToken::default();
    let anomaly: Vec<f64> = mesh
        .pos
        .iter()
        .map(|p| 150.0 * p[0] + 80.0 * p[2])
        .collect();
    let mut pop = PlumePopulation::default();
    let mut events = Vec::new();
    for epoch in 0..120u64 {
        let input = PlumeStep {
            epoch,
            t_start_s: epoch as f64 * 5.0 * MYR_S,
            dt_s: 5.0 * MYR_S,
            q_cmb_w: 5.0e12,
            cmb_anomaly_k: &anomaly,
        };
        events.extend(
            engine
                .step(&mut pop, &mesh, &exec, &cancel, &input)
                .unwrap(),
        );
    }
    PlumeRun { pop, events }
}

#[test]
fn plume_and_lip_nucleation_is_thread_count_and_seed_keyed() {
    let one = run_plumes(1, 42);
    let many = run_plumes(8, 42);
    assert_eq!(one.events, many.events);
    assert_eq!(
        serde_json::to_string(&one.pop).unwrap(),
        serde_json::to_string(&many.pop).unwrap()
    );
    let other = run_plumes(4, 43);
    assert_ne!(one.events, other.events);

    let births: Vec<_> = one
        .events
        .iter()
        .filter(|e| e.kind == EVENT_PLUME_BIRTH)
        .collect();
    let lips: Vec<_> = one
        .events
        .iter()
        .filter(|e| e.kind == EVENT_LIP_ERUPTION)
        .collect();
    let deaths = one
        .events
        .iter()
        .filter(|e| e.kind == EVENT_PLUME_DEATH)
        .count();
    assert!(births.len() >= 10, "births {}", births.len());
    assert!(!lips.is_empty() && lips.len() <= births.len());
    // LIP rate over 600 Myr is of order 1 per 20 Myr.
    assert!((8..=60).contains(&lips.len()), "LIPs {}", lips.len());
    assert_eq!(one.pop.total_born as usize, births.len());
    assert_eq!(one.pop.total_lips as usize, lips.len());
    assert_eq!(one.pop.total_died as usize, deaths);
    assert_eq!(one.pop.plumes.len(), births.len() - deaths);
    for lip in &lips {
        let vol = lip.payload["volume_m3"].as_f64().unwrap();
        assert!(
            vol >= 1.0e14,
            "LIP volume {vol} below the 0.1 Mkm^3 definition"
        );
        assert_eq!(lip.causes.len(), 1);
    }
    // One LIP per plume, and all event ids are unique content-derived ids.
    let mut causes: Vec<_> = lips.iter().map(|l| l.causes[0]).collect();
    causes.sort();
    causes.dedup();
    assert_eq!(causes.len(), lips.len());
    let mut ids: Vec<_> = one.events.iter().map(|e| e.stable_id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), one.events.len());
}

#[test]
fn plume_surface_expression_swell_and_nucleation_bias() {
    let mesh = CubedSphere::new(8, 6.371e6).unwrap();
    let run = run_plumes(2, 7);
    let params = PlumeParams::earth_like();
    // Find an instant with at least one head burst and check flux and swell.
    let plume = run
        .pop
        .plumes
        .first()
        .expect("a surviving plume to inspect");
    let t = plume.birth_time_s + plume.ascent_time_s + 0.5 * plume.burst_duration_s;
    let flux = run.pop.surface_expression(t);
    let mine = flux.iter().find(|f| f.id == plume.id).unwrap();
    assert_eq!(mine.phase, PlumePhase::HeadBurst);
    assert!((mine.magma_flux_m3_s - plume.lip_volume_m3 / plume.burst_duration_s).abs() < 1e-6);
    let before = run.pop.surface_expression(plume.birth_time_s);
    assert_eq!(
        before
            .iter()
            .find(|f| f.id == plume.id)
            .unwrap()
            .magma_flux_m3_s,
        0.0
    );
    let swell = run.pop.swell_anomaly_k(&mesh, &params, t);
    let peak = swell.iter().fold(0.0f64, |m, v| m.max(*v));
    assert!(peak > 0.2 * plume.delta_t_plume_k);
    // Hot anomaly bias: births favour the +x/+z hemisphere where the anomaly is positive.
    let hot = run
        .events
        .iter()
        .filter(|e| e.kind == EVENT_PLUME_BIRTH)
        .filter(|e| {
            let p = e.pos_unit.unwrap();
            150.0 * p[0] + 80.0 * p[2] > 0.0
        })
        .count();
    let total = run
        .events
        .iter()
        .filter(|e| e.kind == EVENT_PLUME_BIRTH)
        .count();
    assert!(hot * 3 > total * 2, "hot-side births {hot} of {total}");
}

#[test]
fn plume_step_rejects_bad_inputs() {
    let mesh = CubedSphere::new(8, 6.371e6).unwrap();
    let exec = RayonExecutor::new(1).unwrap();
    let engine = PlumeEngine::new(&mesh, 1, PlumeParams::earth_like()).unwrap();
    let mut pop = PlumePopulation::default();
    let cancel = CancelToken::default();
    let short = vec![0.0; 3];
    let input = PlumeStep {
        epoch: 0,
        t_start_s: 0.0,
        dt_s: MYR_S,
        q_cmb_w: 5.0e12,
        cmb_anomaly_k: &short,
    };
    assert!(
        engine
            .step(&mut pop, &mesh, &exec, &cancel, &input)
            .is_err()
    );
    // A hazard above 1 (absurd dt) is an explicit error, not a clamp.
    let zeros = vec![0.0; mesh.cell_count()];
    let huge = PlumeStep {
        dt_s: 1.0e6 * MYR_S,
        cmb_anomaly_k: &zeros,
        ..input
    };
    assert!(engine.step(&mut pop, &mesh, &exec, &cancel, &huge).is_err());
    let mut bad = PlumeParams::earth_like();
    bad.lifetime_s = [MYR_S, 2.0 * MYR_S];
    assert!(PlumeEngine::new(&mesh, 1, bad).is_err());
}

#[test]
fn initial_plume_population_seeds_equilibrium_tails_at_epoch_zero() {
    let mesh = CubedSphere::new(16, 6.371e6).unwrap();
    let engine = PlumeEngine::new(&mesh, 42, PlumeParams::earth_like()).unwrap();
    let anomaly: Vec<f64> = mesh
        .pos
        .iter()
        .map(|p| 150.0 * p[0] + 80.0 * p[2])
        .collect();
    let a = engine.initial_population(&mesh, 5.4e12, &anomaly).unwrap();
    let b = engine.initial_population(&mesh, 5.4e12, &anomaly).unwrap();
    assert_eq!(a, b);
    assert!(
        a.plumes.len() >= 10,
        "expected steady-state plume population, got {}",
        a.plumes.len()
    );
    let active_tails = a
        .surface_expression(0.0)
        .iter()
        .filter(|f| f.phase == PlumePhase::Tail && f.magma_flux_m3_s > 0.0)
        .count();
    assert!(
        active_tails >= 6,
        "expected mature active hotspot tails at t=0, got {active_tails}"
    );
    let cold = engine.initial_population(&mesh, 0.0, &anomaly).unwrap();
    assert!(cold.plumes.is_empty());
}
