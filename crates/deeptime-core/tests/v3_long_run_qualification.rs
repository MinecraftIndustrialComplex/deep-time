// SPDX-License-Identifier: MPL-2.0
//! 250 Myr coupled Earthlike qualification (`N = 8`, 50 x 5 Myr epochs + 2 finisher steps).
//!
//! Gates the long-term behaviour of the coupled engine: closed conservation ledgers at every
//! epoch, plate speeds, hypsometry and elevation bounds (no flexural coastline cliffs, no
//! single-cell collision spikes), a stable carbon-silicate thermostat, and cohesive continents
//! that move without being riddled by oceanic holes.
//!
//! The plate kinematics are gated at every epoch: the median cell speed stays mobile
//! (`v_p50 >= 2` cm/yr), no grid-scale cell outruns the plates (`v_max <= 4.5 v_p50`), and the
//! established slabs (`S > S_est / 4`) cover a band of cells that a trench network of Earth's
//! length fills at this resolution. Over the run the continents travel at least 3,500 km and
//! end where less than 45% of their epoch-1 footprint overlaps (a Wilson cycle, not continents
//! frozen in place).
//!
//! The mantle shell relaxes lateral anomalies by conduction and plate-stirred convective
//! overturn, the epoch-0 lid starts from a tectonic spin-up, continental denudation is balanced
//! by arcs and accretionary wedges, collisions stack into regional belts, and gaps inside a
//! continent migrate to its margin or stretch it instead of opening oceanic pinholes.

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
        "{:>5} {:>6} {:>6} {:>6} {:>6} {:>6} {:>9} {:>8} {:>8} {:>7} {:>5}",
        "epoch",
        "v_cm/y",
        "v_p50",
        "mx/p50",
        "slab%",
        "cont",
        "ocean_min",
        "land_max",
        "co2",
        "T_K",
        "holes"
    );
    let mut worst_holes = 0usize;
    let mut v_epochs = Vec::new();
    let mut first_cont: Option<Vec<bool>> = None;
    let mut iou = 1.0;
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
        // Plate kinematics: median and fastest cell speed, established slab footprint, and the
        // overlap of the continents with their epoch-1 footprint.
        let tect = &st.tectonics;
        let mut speeds: Vec<f64> = (0..n)
            .map(|c| tect.v[2 * c].hypot(tect.v[2 * c + 1]) / CM_YR)
            .collect();
        speeds.sort_by(f64::total_cmp);
        let v_p50 = speeds[((n - 1) as f64 * 0.5).round() as usize];
        let v_max = speeds[n - 1];
        let slab_params = &eng.ctx.params.sheet.slab;
        let slab_frac = (0..n)
            .filter(|&c| {
                tect.slab.s_kg_m2[c] > 0.25 * slab_params.established_kg_m2(mesh.cell_spacing_m(c))
            })
            .count() as f64
            / n as f64;
        match &first_cont {
            None => first_cont = Some(cont.clone()),
            Some(f) => {
                let (mut inter, mut union) = (0.0, 0.0);
                for c in 0..n {
                    if f[c] && cont[c] {
                        inter += mesh.area_m2[c];
                    }
                    if f[c] || cont[c] {
                        union += mesh.area_m2[c];
                    }
                }
                iou = inter / union;
            }
        }
        eprintln!(
            "{:>5} {:>6.2} {:>6.2} {:>6.2} {:>6.1} {:>6.3} {:>9.0} {:>8.0} {:>8.1} {:>7.1} {:>5}",
            st.epoch,
            v,
            v_p50,
            v_max / v_p50,
            100.0 * slab_frac,
            cont_frac,
            omin,
            lmax,
            co2,
            st.climate.global_mean_t_k,
            holes
        );
        v_epochs.push(v);
        assert!(
            v_p50 >= 2.0,
            "epoch {}: median plate speed {v_p50} cm/yr",
            st.epoch
        );
        assert!(
            v_max <= 4.5 * v_p50,
            "epoch {}: fastest cell {v_max} cm/yr against a median of {v_p50} cm/yr",
            st.epoch
        );
        // A one-cell-wide slab line fills a fraction of the cells proportional to the cell size:
        // the 2% to 15% band of N = 16 is 4% to 30% at N = 8.
        assert!(
            (0.04..=0.30).contains(&slab_frac),
            "epoch {}: established slabs on {slab_frac} of the cells",
            st.epoch
        );
        assert!(
            (-11_500.0..=-3_500.0).contains(&omin),
            "epoch {}: deepest ocean {omin} m",
            st.epoch
        );
        assert!(lmax <= 9_500.0, "epoch {}: highest land {lmax} m", st.epoch);
        // Mountain belts stand from epoch 2 on: at N = 8 the plates of one 5 Myr epoch move
        // less than one 1,100 km cell, so carriers first stack into collision belts in the
        // second epoch, and epoch 1 shows the relief of the initial cratons alone.
        assert!(
            st.epoch < 2 || lmax >= 2_000.0,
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
         {mean_drift_km:.0} km, continental overlap with epoch 1 {iou:.3}, {:.1} s",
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
    assert!(
        mean_drift_km >= 3_500.0,
        "continents drifted only {mean_drift_km} km"
    );
    assert!(
        iou <= 0.45,
        "continents still cover {iou} of their epoch-1 footprint"
    );
}
