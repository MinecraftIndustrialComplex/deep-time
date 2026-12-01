// SPDX-License-Identifier: MPL-2.0
//! Plate-kinematics probe of a coupled run: per-epoch speed percentiles, continental and oceanic
//! mean speeds, slab footprint, damaged boundary network, boundary classes, continental overlap
//! with epoch 1 and the mean drift of the epoch-0 continental carriers, plus the surface
//! scorecard rows that depend on the lid (sea level, heat flow, hypsometry, climate).
//!
//! `cargo run --release -p deeptime-core --example v3_plate_probe -- <preset> <seed> <N> <Myr> [threads]`
#![allow(clippy::needless_range_loop)]

use deeptime_core::v3::geo::thicknesses;
use deeptime_core::v3::{
    CoupledEngine, EarthScorecard, PresetKind, RayonExecutor, RunRecipe, StepOutcome,
};
use deeptime_model::{NoopObserver, StableId};
use deeptime_physics::tectonics::BoundaryClass;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

const CM_YR: f64 = 0.01 / 3.155_76e7;

fn angle(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
        .clamp(-1.0, 1.0)
        .acos()
}

/// Writes the per-cell tectonic fields and the three driving forces of the sheet (GPE, slab
/// pull, mantle traction, each in N as 3D vectors) of the accepted epoch to `dir/epNNN.json`.
fn dump_epoch(eng: &CoupledEngine<RayonExecutor>, dir: &std::path::Path, cont: &[bool]) {
    use deeptime_core::v3::geo::{carrier_age_s, sheet_columns};
    use deeptime_physics::tectonics::ColumnFields;
    let st = eng.state();
    let ctx = &eng.ctx;
    let mesh = &ctx.mesh;
    let n = mesh.cell_count();
    let t = &st.tectonics;
    let cols = sheet_columns(&st.carriers, &st.mantle.shell).expect("columns");
    let sea = if ctx.params.hydrology.surface_water_kg > 0.0 {
        st.surface.sea_level_m
    } else {
        st.surface
            .airy_m
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min)
            - 10_000.0
    };
    let fields = ColumnFields::evaluate(&ctx.sheet_column, &cols, sea).expect("fields");
    let forces = deeptime_physics::tectonics::sheet_forces(
        mesh,
        &ctx.grad,
        &ctx.params.sheet,
        &fields,
        &t.damage,
        &t.slab,
    )
    .expect("forces");
    let (f_gpe, f_slab) = (&forces.gpe, &forces.slab);
    let sp = &ctx.params.sheet;
    let to3 = |c: usize, e: f64, nn: f64| mesh.tangent_to_3d(c, [e, nn]);
    let mut out = serde_json::Map::new();
    let put =
        |out: &mut serde_json::Map<String, serde_json::Value>, k: &str, v: serde_json::Value| {
            out.insert(k.to_string(), v);
        };
    put(&mut out, "epoch", serde_json::json!(st.epoch));
    put(&mut out, "pos", serde_json::json!(mesh.pos));
    put(&mut out, "area", serde_json::json!(mesh.area_m2));
    put(
        &mut out,
        "h",
        serde_json::json!((0..n).map(|c| mesh.cell_spacing_m(c)).collect::<Vec<_>>()),
    );
    put(
        &mut out,
        "stencil",
        serde_json::json!(
            (0..n)
                .map(|c| mesh.stencil_of(c).to_vec())
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "v3",
        serde_json::json!(
            (0..n)
                .map(|c| to3(c, t.v[2 * c], t.v[2 * c + 1]))
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "f_gpe",
        serde_json::json!(
            (0..n)
                .map(|c| to3(c, f_gpe[2 * c], f_gpe[2 * c + 1]))
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "f_slab",
        serde_json::json!(
            (0..n)
                .map(|c| to3(c, f_slab[2 * c], f_slab[2 * c + 1]))
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "f_mantle",
        serde_json::json!(
            (0..n)
                .map(|c| to3(c, forces.mantle[2 * c], forces.mantle[2 * c + 1]))
                .collect::<Vec<_>>()
        ),
    );
    let forcing = deeptime_physics::tectonics::slab_forcing_with_divergence(
        mesh,
        &ctx.grad,
        &t.boundaries,
        &fields,
        &t.compressive_stress_n_m,
        &t.intact_yield_n_m,
        &t.slab,
        Some(&t.div_v_s),
        sp.slab.nucleation_contrast_scale_kg_m2,
    )
    .expect("forcing");
    put(
        &mut out,
        "w_fail",
        serde_json::json!(
            (0..n)
                .map(|c| deeptime_physics::tectonics::SlabState::failure_weight(&forcing, c))
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "drive",
        serde_json::json!(forcing.nucleation_drive_n_m),
    );
    put(
        &mut out,
        "contrast",
        serde_json::json!(forcing.nucleation_contrast),
    );
    put(
        &mut out,
        "f_conv",
        serde_json::json!(forcing.convergence_m_s),
    );
    put(
        &mut out,
        "f_entering_thermal",
        serde_json::json!(forcing.entering_thermal_deficit_kg_m2),
    );
    put(
        &mut out,
        "f_entering_net",
        serde_json::json!(forcing.entering_net_deficit_kg_m2),
    );
    // Re-solve the sheet on the current columns, damage and slab (the next epoch's solve
    // without its slab and damage update) for the full stress state.
    let sol = deeptime_physics::tectonics::solve_sheet(
        mesh,
        &ctx.grad,
        &ctx.params.sheet,
        &fields,
        &t.damage,
        &t.slab,
        Some(&t.v),
    )
    .expect("re-solve");
    put(&mut out, "eta", serde_json::json!(sol.eta_bar));
    put(
        &mut out,
        "eps_resolve",
        serde_json::json!(sol.strain.eps_ii_s),
    );
    put(&mut out, "yielding", serde_json::json!(sol.yielding));
    put(&mut out, "yeff", serde_json::json!(sol.yield_strength_n_m));
    put(
        &mut out,
        "sig_max",
        serde_json::json!(
            sol.line_stress_n_m
                .iter()
                .map(|s| deeptime_physics::tectonics::sym_eigen(s).1)
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "sig_min",
        serde_json::json!(
            sol.line_stress_n_m
                .iter()
                .map(|s| deeptime_physics::tectonics::sym_eigen(s).0)
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "v3_resolve",
        serde_json::json!(
            (0..n)
                .map(|c| to3(c, sol.v[2 * c], sol.v[2 * c + 1]))
                .collect::<Vec<_>>()
        ),
    );
    put(&mut out, "slab", serde_json::json!(t.slab.s_kg_m2));
    put(&mut out, "pol", serde_json::json!(t.slab.polarity_dir));
    put(
        &mut out,
        "s_est",
        serde_json::json!(
            (0..n)
                .map(|c| sp.slab.established_kg_m2(mesh.cell_spacing_m(c)))
                .collect::<Vec<_>>()
        ),
    );
    put(&mut out, "damage", serde_json::json!(t.damage));
    put(
        &mut out,
        "class",
        serde_json::json!(
            t.boundaries
                .class
                .iter()
                .map(|c| *c as u8)
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "conv",
        serde_json::json!(t.boundaries.convergence_m_s),
    );
    put(&mut out, "div", serde_json::json!(t.div_v_s));
    put(&mut out, "eps", serde_json::json!(t.eps_ii_s));
    put(&mut out, "peps", serde_json::json!(t.plastic_strain_rate_s));
    put(
        &mut out,
        "comp",
        serde_json::json!(t.compressive_stress_n_m),
    );
    put(&mut out, "yint", serde_json::json!(t.intact_yield_n_m));
    put(
        &mut out,
        "lith",
        serde_json::json!(t.lithosphere_thickness_m),
    );
    put(&mut out, "net", serde_json::json!(fields.net_deficit_kg_m2));
    put(
        &mut out,
        "thermal",
        serde_json::json!(fields.thermal_deficit_kg_m2),
    );
    put(&mut out, "gamma", serde_json::json!(fields.gamma_n_m));
    put(
        &mut out,
        "envelope",
        serde_json::json!(fields.envelope_strength_n_m),
    );
    put(&mut out, "dT", serde_json::json!(st.mantle.shell.delta_t_k));
    put(&mut out, "cont", serde_json::json!(cont));
    put(
        &mut out,
        "felsic",
        serde_json::json!(
            (0..n)
                .map(|c| thicknesses(&st.carriers, c).1)
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "age",
        serde_json::json!(
            (0..n)
                .map(|c| carrier_age_s(&st.carriers, c).expect("age") / 3.155_76e13)
                .collect::<Vec<_>>()
        ),
    );
    put(
        &mut out,
        "carrier_pos",
        serde_json::json!(st.carriers.pos_unit),
    );
    put(&mut out, "elev", serde_json::json!(st.surface.elevation_m));
    put(&mut out, "ocean", serde_json::json!(st.surface.ocean));
    put(&mut out, "ice", serde_json::json!(st.surface.ice_m));
    put(
        &mut out,
        "heat",
        serde_json::json!(st.surface.heat_flow_w_m2),
    );
    std::fs::create_dir_all(dir).expect("dump dir");
    let path = dir.join(format!("ep{:03}.json", st.epoch));
    std::fs::write(path, serde_json::to_vec(&out).expect("json")).expect("write dump");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let preset = PresetKind::from_name(args.get(1).map_or("earthlike", |s| s.as_str()))
        .expect("preset name");
    let seed: u64 = args.get(2).map_or(2026, |s| s.parse().expect("seed"));
    let face_res: u32 = args.get(3).map_or(16, |s| s.parse().expect("face_res"));
    let myr: f64 = args.get(4).map_or(250.0, |s| s.parse().expect("duration"));
    let threads: usize = args.get(5).map_or(4, |s| s.parse().expect("threads"));
    let mut recipe = RunRecipe::new(preset, seed, face_res, myr);
    recipe.finisher_steps = 2;
    let t0 = Instant::now();
    let mut eng = CoupledEngine::new(
        recipe,
        RayonExecutor::new(threads).expect("pool"),
        Arc::new(NoopObserver),
        None,
    )
    .expect("init");
    let n = eng.ctx.mesh.cell_count();
    let radius = eng.ctx.spec.radius_m;
    let thr = eng.ctx.params.crust.continental_threshold_m;
    let continental = |eng: &CoupledEngine<RayonExecutor>| -> Vec<bool> {
        (0..n)
            .map(|c| thicknesses(&eng.state().carriers, c).1 >= thr)
            .collect()
    };
    let start: BTreeMap<StableId, [f64; 3]> = {
        let st = eng.state();
        let cont = continental(&eng);
        (0..n)
            .filter(|&c| cont[c])
            .map(|c| (st.carriers.stable_id[c], st.carriers.pos_unit[c]))
            .collect()
    };
    println!(
        "init {:.2}s, {n} cells, {} continental carriers",
        t0.elapsed().as_secs_f64(),
        start.len()
    );
    if std::env::var_os("DT_PROBE_PLATES").is_some() {
        let st = eng.state();
        let cont = continental(&eng);
        let crust =
            deeptime_core::v3::geo::initial_crust(&eng.ctx, &st.mantle.shell.delta_t_k, true)
                .expect("initial crust");
        let mesh = &eng.ctx.mesh;
        let plates = crust.plate_of_cell.iter().copied().max().unwrap_or(0) + 1;
        let v0 = &st.tectonics.v;
        for k in 0..plates {
            let cells: Vec<usize> = (0..n).filter(|&c| crust.plate_of_cell[c] == k).collect();
            let area: f64 = cells.iter().map(|&c| mesh.area_m2[c]).sum();
            let ncont = cells.iter().filter(|&&c| cont[c]).count();
            let trench = cells
                .iter()
                .filter(|&&c| crust.slab.s_kg_m2[c] > 0.0)
                .count();
            let dmg = cells
                .iter()
                .filter(|&&c| crust.inherited_damage[c] > 0.5)
                .count();
            let v_mean = cells
                .iter()
                .map(|&c| v0[2 * c].hypot(v0[2 * c + 1]) * mesh.area_m2[c])
                .sum::<f64>()
                / area
                / CM_YR;
            println!(
                "  plate {k:2}: {:4} cells ({ncont:3} continental), area {:.1}%, faulted {dmg:3}, slab cells {trench:3}, epoch-0 mean speed {v_mean:.2} cm/yr",
                cells.len(),
                100.0 * area / mesh.area_m2.iter().sum::<f64>()
            );
        }
        let bnd = (0..n).filter(|&c| crust.inherited_damage[c] > 0.5).count();
        println!(
            "  faulted cells {bnd} ({:.1}%)",
            100.0 * bnd as f64 / n as f64
        );
    }
    println!(
        "{:>3} {:>5} {:>5} {:>5} {:>6} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>4} {:>4} {:>4} {:>4} {:>4} {:>5} {:>5} {:>5} {:>6} {:>6} {:>6} {:>5} {:>6} {:>5} {:>3} {:>5}",
        "ep",
        "v50",
        "v90",
        "vmax",
        "mx/50",
        "vcon",
        "voce",
        "rms",
        "slab%",
        "dmg%",
        "bnd%",
        "rdg",
        "trn",
        "tfm",
        "col",
        "rft",
        "IoU",
        "dispK",
        "land",
        "omin",
        "lmax",
        "co2",
        "T",
        "sea",
        "q",
        "hol",
        "sec"
    );
    let mut first_cont: Option<Vec<bool>> = None;
    let mut last = Instant::now();
    loop {
        let out = match eng.step() {
            Ok(o) => o,
            Err(e) => {
                println!("ERROR: {e}");
                std::process::exit(1);
            }
        };
        if matches!(out, StepOutcome::Finished) {
            break;
        }
        let st = eng.state();
        if st.finisher_step > 0 {
            continue;
        }
        let mesh = &eng.ctx.mesh;
        let area: f64 = mesh.area_m2.iter().sum();
        let cont = continental(&eng);
        let t = &st.tectonics;
        let speeds: Vec<f64> = (0..n)
            .map(|c| t.v[2 * c].hypot(t.v[2 * c + 1]) / CM_YR)
            .collect();
        let mut sorted = speeds.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| sorted[((p * (n - 1) as f64).round() as usize).min(n - 1)];
        let (v50, v90, vmax) = (pct(0.5), pct(0.9), sorted[n - 1]);
        let mean_over = |keep: &dyn Fn(usize) -> bool| {
            let (mut s, mut a) = (0.0, 0.0);
            for c in (0..n).filter(|&c| keep(c)) {
                s += speeds[c] * mesh.area_m2[c];
                a += mesh.area_m2[c];
            }
            if a > 0.0 { s / a } else { 0.0 }
        };
        let vcon = mean_over(&|c| cont[c]);
        let voce = mean_over(&|c| !cont[c]);
        let sp = &eng.ctx.params.sheet.slab;
        let slabs = (0..n)
            .filter(|&c| t.slab.s_kg_m2[c] > 0.25 * sp.established_kg_m2(mesh.cell_spacing_m(c)))
            .count();
        let dmg = t.damage.iter().filter(|d| **d > 0.5).count();
        let b = &t.boundaries;
        let bnd = n - b.count(BoundaryClass::Interior);
        let iou = match &first_cont {
            None => {
                first_cont = Some(cont.clone());
                1.0
            }
            Some(f) => {
                let (mut i, mut u) = (0.0, 0.0);
                for c in 0..n {
                    if f[c] && cont[c] {
                        i += mesh.area_m2[c];
                    }
                    if f[c] || cont[c] {
                        u += mesh.area_m2[c];
                    }
                }
                i / u
            }
        };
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
        let disp_km = drift.iter().sum::<f64>() / drift.len().max(1) as f64 * radius / 1e3;
        let (mut land, mut omin, mut lmax) = (0.0, f64::INFINITY, f64::NEG_INFINITY);
        for c in 0..n {
            let z = st.surface.elevation_m[c];
            if st.surface.ocean[c] {
                omin = omin.min(z);
            } else {
                land += mesh.area_m2[c];
                lmax = lmax.max(z);
            }
        }
        let holes = (0..n)
            .filter(|&c| !cont[c] && mesh.stencil_of(c)[1..].iter().all(|&j| cont[j as usize]))
            .count();
        let q = st
            .surface
            .heat_flow_w_m2
            .iter()
            .zip(&mesh.area_m2)
            .map(|(q, a)| q * a)
            .sum::<f64>()
            / area
            * 1e3;
        let pctn = |k: usize| 100.0 * k as f64 / n as f64;
        println!(
            "{:>3} {:>5.2} {:>5.2} {:>5.2} {:>6.2} {:>5.2} {:>5.2} {:>5.2} {:>5.1} {:>5.1} {:>5.1} {:>4} {:>4} {:>4} {:>4} {:>4} {:>5.3} {:>5.0} {:>5.3} {:>6.0} {:>6.0} {:>6.0} {:>5.1} {:>6.0} {:>5.1} {:>3} {:>5.1}",
            st.epoch,
            v50,
            v90,
            vmax,
            vmax / v50.max(1e-9),
            vcon,
            voce,
            t.rms_speed_m_s / CM_YR,
            pctn(slabs),
            pctn(dmg),
            pctn(bnd),
            b.count(BoundaryClass::Ridge),
            b.count(BoundaryClass::Trench),
            b.count(BoundaryClass::Transform),
            b.count(BoundaryClass::CollisionOrogen),
            b.count(BoundaryClass::Rift),
            iou,
            disp_km,
            land / area,
            omin,
            lmax,
            st.carbon.as_ref().map_or(0.0, |c| c.pco2_ppm),
            st.climate.global_mean_t_k,
            st.surface.sea_level_m - st.surface.initial_sea_level_m,
            q,
            holes,
            last.elapsed().as_secs_f64()
        );
        last = Instant::now();
        let from: u64 = std::env::var("DT_PROBE_DUMP_FROM")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if let Some(dir) = std::env::var_os("DT_PROBE_DUMP")
            && eng.state().epoch >= from
        {
            dump_epoch(&eng, std::path::Path::new(&dir), &cont);
        }
    }
    let report = eng.report().expect("report");
    let model = eng.last_read_model().expect("read model").clone();
    let card = EarthScorecard::evaluate(&model, &report).expect("scorecard");
    let worst = report
        .conservation
        .records
        .iter()
        .map(|r| r.residual_rel)
        .fold(0.0, f64::max);
    println!(
        "final: lid={} rms={:.2} land={:.3} bimod={:.2} T={:.1} co2={:.0} q={:.1} sea={:.0} worst_budget={:.1e} total {:.1}s",
        report.lid_regime,
        card.rms_plate_speed_cm_yr,
        card.land_fraction,
        card.hypsometric_bimodality,
        card.mean_surface_temp_k,
        card.co2_ppm,
        card.mean_heat_flow_mw_m2,
        card.sea_level_m,
        worst,
        t0.elapsed().as_secs_f64()
    );
    for m in &card.metrics {
        println!("  {:<26} {:>12.4} {:?}", m.name, m.value, m.status);
    }
}
