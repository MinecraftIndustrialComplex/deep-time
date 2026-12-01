// SPDX-License-Identifier: MPL-2.0
//! 250 Myr coupled Earthlike qualification (`N = 8`, 50 x 5 Myr epochs + 2 finisher steps).
//!
//! Gates the long-term behaviour of the coupled engine: closed conservation ledgers at every
//! epoch, plate speeds, hypsometry and elevation bounds (no flexural coastline cliffs, no
//! single-cell collision spikes), a stable carbon-silicate thermostat, and cohesive continents
//! that move without being riddled by oceanic holes.
//!
//! Status (2026-11-30): not yet passing, so it is ignored by default and run explicitly with
//! `cargo nextest run -p deeptime-core --run-ignored all -E 'test(earthlike_250_myr)'`.
//! Conservation, cohesion (no holes, area preserved) and elevation bounds hold; two slow drifts
//! remain. The mantle shell anomaly keeps growing (about 92 K to 190 K: 290 Myr conductive
//! relaxation and no convective overturn sink), so plate speeds climb from a 6.5 cm/yr
//! plateau to 10 to 15 cm/yr; and net continental denudation (felsic 20 to 16 km) with
//! sediment-driven sea-level rise takes the land fraction to about 0.16.

use deeptime_core::v3::export::{FIELD_ELEVATION, FIELD_OCEAN};
use deeptime_core::v3::geo::thicknesses;
use deeptime_core::v3::{
    CoupledEngine, EarthScorecard, MetricStatus, PresetKind, RayonExecutor, RunRecipe, StepOutcome,
};
use deeptime_model::{FieldBuffer, FieldId, NoopObserver, ReadModel, StableId};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

const CM_YR: f64 = 0.01 / 3.155_76e7;

fn f32_plane(model: &ReadModel, id: FieldId) -> &[f32] {
    match &model.fields[&id].buffer {
        FieldBuffer::F32(v) => v,
        other => panic!("field {} is not F32: {other:?}", id.0),
    }
}

fn angle(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
        .clamp(-1.0, 1.0)
        .acos()
}

#[test]
#[ignore = "250 Myr gate: mantle-shell speed drift and continental freeboard loss (see module docs)"]
fn earthlike_250_myr_coupled_qualification() {
    let t0 = Instant::now();
    let mut recipe = RunRecipe::new(PresetKind::Earthlike, 2026, 8, 250.0);
    recipe.finisher_steps = 2;
    let mut eng = CoupledEngine::new(
        recipe,
        RayonExecutor::new(4).expect("pool"),
        Arc::new(NoopObserver),
        None,
    )
    .expect("init");
    let thr = eng.ctx.params.crust.continental_threshold_m;
    let radius = eng.ctx.spec.radius_m;
    let n = eng.ctx.mesh.cell_count();
    let continental = |eng: &CoupledEngine<RayonExecutor>| -> Vec<bool> {
        (0..n)
            .map(|c| thicknesses(&eng.state().carriers, c).1 >= thr)
            .collect()
    };
    // Epoch-0 continental carriers and where they start.
    let start: BTreeMap<StableId, [f64; 3]> = {
        let st = eng.state();
        let cont = continental(&eng);
        (0..n)
            .filter(|&c| cont[c])
            .map(|c| (st.carriers.stable_id[c], st.carriers.pos_unit[c]))
            .collect()
    };

    eprintln!(
        "{:>5} {:>6} {:>6} {:>9} {:>8} {:>8} {:>7} {:>5}",
        "epoch", "v_cm/y", "cont", "ocean_min", "land_max", "co2", "T_K", "holes"
    );
    let mut worst_holes = 0usize;
    let mut v_epochs = Vec::new();
    loop {
        match eng
            .step()
            .unwrap_or_else(|e| panic!("coupled run failed: {e}"))
        {
            StepOutcome::Finished => break,
            StepOutcome::Accepted(_) => {}
        }
        let st = eng.state();
        if st.finisher_step > 0 {
            continue;
        }
        let mesh = &eng.ctx.mesh;
        let area: f64 = mesh.area_m2.iter().sum();
        let cont = continental(&eng);
        // A continental hole: an oceanic cell whose whole stencil is continental.
        let holes = (0..n)
            .filter(|&c| !cont[c] && mesh.stencil_of(c)[1..].iter().all(|&j| cont[j as usize]))
            .count();
        worst_holes = worst_holes.max(holes);
        let (mut omin, mut lmax) = (f64::INFINITY, f64::NEG_INFINITY);
        for c in 0..n {
            let z = st.surface.elevation_m[c];
            if st.surface.ocean[c] {
                omin = omin.min(z);
            } else {
                lmax = lmax.max(z);
            }
        }
        let cont_frac = (0..n)
            .filter(|&c| cont[c])
            .map(|c| mesh.area_m2[c])
            .sum::<f64>()
            / area;
        let v = st.tectonics.rms_speed_m_s / CM_YR;
        let co2 = st.carbon.as_ref().map_or(0.0, |c| c.pco2_ppm);
        eprintln!(
            "{:>5} {:>6.2} {:>6.3} {:>9.0} {:>8.0} {:>8.1} {:>7.1} {:>5}",
            st.epoch, v, cont_frac, omin, lmax, co2, st.climate.global_mean_t_k, holes
        );
        v_epochs.push(v);
        assert!(
            (-11_500.0..=-3_500.0).contains(&omin),
            "epoch {}: deepest ocean {omin} m",
            st.epoch
        );
        assert!(
            (2_000.0..=9_500.0).contains(&lmax),
            "epoch {}: highest land {lmax} m",
            st.epoch
        );
    }
    let report = eng.report().expect("report");
    let model = eng.last_read_model().expect("final read model").clone();
    let card = EarthScorecard::evaluate(&model, &report).expect("scorecard");

    // Every ledger closed at every epoch.
    assert!(report.conservation.records.iter().all(|r| r.passed));
    let worst = report
        .conservation
        .records
        .iter()
        .map(|r| r.residual_rel)
        .fold(0.0, f64::max);
    assert!(worst <= 1e-9, "worst conservation residual {worst:e}");

    // Cohesive moving continents: no holes, and measurable drift of the original crust.
    let st = eng.state();
    let index: BTreeMap<StableId, usize> = st
        .carriers
        .stable_id
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    let drift: Vec<f64> = start
        .iter()
        .filter_map(|(id, p0)| index.get(id).map(|&i| angle(*p0, st.carriers.pos_unit[i])))
        .collect();
    let mean_drift_km = drift.iter().sum::<f64>() / drift.len().max(1) as f64 * radius / 1e3;

    let elevation = f32_plane(&model, FIELD_ELEVATION);
    let ocean = f32_plane(&model, FIELD_OCEAN);
    let (mut omin, mut lmax) = (f32::INFINITY, f32::NEG_INFINITY);
    for (z, o) in elevation.iter().zip(ocean) {
        if *o > 0.5 {
            omin = omin.min(*z);
        } else {
            lmax = lmax.max(*z);
        }
    }
    eprintln!(
        "250 Myr: v {:.2} cm/yr (min over epochs {:.2}), land {:.3}, bimodality {:.2}, ocean min \
         {omin:.0} m, land max {lmax:.0} m, CO2 {:.0} ppm, T {:.1} K, worst budget {worst:.2e}, \
         worst holes {worst_holes}, {} of {} epoch-0 continental carriers survive with mean drift \
         {mean_drift_km:.0} km, {:.1} s",
        card.rms_plate_speed_cm_yr,
        v_epochs.iter().copied().fold(f64::INFINITY, f64::min),
        card.land_fraction,
        card.hypsometric_bimodality,
        card.co2_ppm,
        card.mean_surface_temp_k,
        drift.len(),
        start.len(),
        t0.elapsed().as_secs_f64()
    );
    let speed = card.metric("rms_plate_speed_cm_yr").expect("speed metric");
    assert_eq!(speed.status, MetricStatus::Pass, "{speed:?}");
    assert!((1.5..=10.0).contains(&card.rms_plate_speed_cm_yr));
    assert!(
        (0.20..=0.42).contains(&card.land_fraction),
        "land fraction {}",
        card.land_fraction
    );
    assert!(card.hypsometric_bimodality > 2.0);
    assert!((-11_500.0..=-3_500.0).contains(&f64::from(omin)), "{omin}");
    assert!((2_000.0..=9_500.0).contains(&f64::from(lmax)), "{lmax}");
    assert!(
        (100.0..=3_000.0).contains(&card.co2_ppm),
        "{}",
        card.co2_ppm
    );
    assert!(
        (275.0..=302.0).contains(&card.mean_surface_temp_k),
        "{}",
        card.mean_surface_temp_k
    );
    assert_eq!(worst_holes, 0, "continents riddled with oceanic holes");
    assert!(drift.len() * 2 > start.len(), "continental crust lost");
    assert!(mean_drift_km > 1_000.0, "continents barely moved");
}
