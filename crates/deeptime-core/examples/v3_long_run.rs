// SPDX-License-Identifier: MPL-2.0
//! Long coupled-run probe: prints per-epoch tectonic, hypsometric, carbon and climate metrics.
//!
//! `cargo run --release -p deeptime-core --example v3_long_run -- <preset> <seed> <N> <Myr> [threads]`
//! (`DT_SLAB_DEBUG=1` also prints the heaviest slab cells and the stress-to-yield spread).
#![allow(clippy::needless_range_loop)]

use deeptime_core::v3::geo::thicknesses;
use deeptime_core::v3::{CoupledEngine, PresetKind, RunRecipe, StepOutcome};
use deeptime_model::NoopObserver;
use deeptime_physics::tectonics::BoundaryClass;
use deeptime_runtime::RayonExecutor;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let preset = PresetKind::from_name(args.get(1).map_or("earthlike", |s| s.as_str()))
        .expect("preset name");
    let seed: u64 = args.get(2).map_or(2026, |s| s.parse().expect("seed"));
    let n: u32 = args.get(3).map_or(8, |s| s.parse().expect("face_res"));
    let myr: f64 = args.get(4).map_or(250.0, |s| s.parse().expect("duration"));
    let threads: usize = args.get(5).map_or(4, |s| s.parse().expect("threads"));
    let mut recipe = RunRecipe::new(preset, seed, n, myr);
    recipe.finisher_steps = 2;
    let t0 = Instant::now();
    let mut eng = CoupledEngine::new(
        recipe,
        RayonExecutor::new(threads).expect("pool"),
        Arc::new(NoopObserver),
        None,
    )
    .expect("init");
    println!("init {:.2}s", t0.elapsed().as_secs_f64());
    {
        let c = &eng.state().carriers;
        println!(
            "volumes0: felsic {:.3e} sed {:.3e} mafic {:.3e}",
            c.vol_felsic_m3.iter().sum::<f64>(),
            c.vol_sed_m3.iter().sum::<f64>(),
            c.vol_mafic_m3.iter().sum::<f64>()
        );
    }
    println!(
        "{:>5} {:>6} {:>6} {:>6} {:>9} {:>8} {:>8} {:>7} {:>7} {:>7} {:>7} {:>6}",
        "epoch",
        "v_cm/y",
        "land",
        "cont",
        "ocean_min",
        "land_max",
        "co2",
        "T_K",
        "subd",
        "accr",
        "sec",
        "holes"
    );
    let f0 = eng
        .ctx
        .params
        .carbon
        .as_ref()
        .map_or(1.0, |c| c.reference_degassing_mol_yr);
    loop {
        let t = Instant::now();
        let out = match eng.step() {
            Ok(o) => o,
            Err(e) => {
                println!("ERROR: {e}");
                std::process::exit(1);
            }
        };
        let dt = t.elapsed().as_secs_f64();
        if matches!(out, StepOutcome::Finished) {
            break;
        }
        let st = eng.state();
        let mesh = &eng.ctx.mesh;
        let area: f64 = mesh.area_m2.iter().sum();
        let mut land = 0.0;
        let mut cont = 0.0;
        let mut omin = f64::INFINITY;
        let mut lmax = f64::NEG_INFINITY;
        let thr = eng.ctx.params.crust.continental_threshold_m;
        let mut is_cont = vec![false; mesh.pos.len()];
        for c in 0..mesh.pos.len() {
            let a = mesh.area_m2[c];
            let z = st.surface.elevation_m[c];
            if st.surface.ocean[c] {
                omin = omin.min(z);
            } else {
                land += a;
                lmax = lmax.max(z);
            }
            let (_, f, _) = thicknesses(&st.carriers, c);
            if f > thr {
                cont += a;
                is_cont[c] = true;
            }
        }
        // Continental "holes": oceanic cells whose every neighbour is continental.
        let mut holes = 0;
        for c in 0..mesh.pos.len() {
            if !is_cont[c] {
                let nb = &mesh.stencil_of(c)[1..];
                if nb.iter().all(|&j| is_cont[j as usize]) {
                    holes += 1;
                }
            }
        }
        if std::env::var_os("DT_SLAB_DEBUG").is_some() {
            let sp = &eng.ctx.params.sheet.slab;
            let mut cells: Vec<usize> = (0..mesh.pos.len())
                .filter(|&c| st.tectonics.slab.s_kg_m2[c] > 0.0)
                .collect();
            cells.sort_by(|&a, &b| {
                st.tectonics.slab.s_kg_m2[b].total_cmp(&st.tectonics.slab.s_kg_m2[a])
            });
            for &c in cells.iter().take(6) {
                println!(
                    "   slab cell {c}: S={:.3e} presence={:.3} class={:?} conv={:.2e} eps={:.2e} peps={:.2e} div={:.2e} felsic={:.0} age={:.0}",
                    st.tectonics.slab.s_kg_m2[c],
                    st.tectonics.slab.presence(mesh, sp, c),
                    st.tectonics.boundaries.class[c],
                    st.tectonics.boundaries.convergence_m_s[c] * 3.15576e9,
                    st.tectonics.eps_ii_s[c],
                    st.tectonics.plastic_strain_rate_s[c],
                    st.tectonics.div_v_s[c],
                    thicknesses(&st.carriers, c).1,
                    deeptime_core::v3::geo::carrier_age_s(&st.carriers, c).unwrap() / 3.15576e13,
                );
            }
            let mut e = st.tectonics.eps_ii_s.clone();
            e.sort_by(|a, b| a.total_cmp(b));
            let t = &st.tectonics;
            let mut r: Vec<f64> = (0..mesh.pos.len())
                .map(|c| t.compressive_stress_n_m[c] / t.intact_yield_n_m[c])
                .collect();
            r.sort_by(|a, b| a.total_cmp(b));
            let lt: Vec<f64> = t.lithosphere_thickness_m.clone();
            println!(
                "   stress/yield median {:.3} p90 {:.3} max {:.3}; lith min {:.0} max {:.0}; yield median {:.2e}",
                r[r.len() / 2],
                r[r.len() * 9 / 10],
                r[r.len() - 1],
                lt.iter().copied().fold(f64::INFINITY, f64::min),
                lt.iter().copied().fold(0.0, f64::max),
                {
                    let mut y = t.intact_yield_n_m.clone();
                    y.sort_by(|a, b| a.total_cmp(b));
                    y[y.len() / 2]
                }
            );
            println!(
                "   eps median {:.2e} max {:.2e}; slab cells {}",
                e[e.len() / 2],
                e[e.len() - 1],
                cells.len()
            );
        }
        println!(
            "{:>5} {:>6.2} {:>6.3} {:>6.3} {:>9.0} {:>8.0} {:>8.1} {:>7.1} {:>7.2e} {:>7.2e} {:>7.2} {:>6} deg={:.2} sil={:.2} dT={:.1} slab={:.2e} dmg={}/{:.1} trench={} ridge={} sea={:.0} felsic={:.0} oage={:.0} q={:.0}/{:.0}",
            st.epoch,
            st.tectonics.rms_speed_m_s * 3.15576e7 * 100.0,
            land / area,
            cont / area,
            omin,
            lmax,
            st.carbon.as_ref().map_or(0.0, |c| c.pco2_ppm),
            st.climate.global_mean_t_k,
            st.rock.subducted_m3,
            st.rock.accreted_m3,
            dt,
            holes,
            st.carbon
                .as_ref()
                .map_or(0.0, |c| c.last_degassing_mol_yr / f0),
            st.carbon
                .as_ref()
                .map_or(0.0, |c| c.last_silicate_mol_yr / f0),
            (st.mantle
                .shell
                .delta_t_k
                .iter()
                .zip(&mesh.area_m2)
                .map(|(t, a)| t * t * a)
                .sum::<f64>()
                / area)
                .sqrt(),
            st.tectonics
                .slab
                .s_kg_m2
                .iter()
                .zip(&mesh.area_m2)
                .map(|(s, a)| s * a)
                .sum::<f64>(),
            st.tectonics.damage.iter().filter(|d| **d > 0.5).count(),
            st.tectonics.damage.iter().copied().fold(0.0, f64::max),
            st.tectonics.boundaries.count(BoundaryClass::Trench),
            st.tectonics.boundaries.count(BoundaryClass::Ridge),
            st.surface.sea_level_m - st.surface.initial_sea_level_m,
            {
                let (mut f, mut a) = (0.0, 0.0);
                for c in 0..mesh.pos.len() {
                    if is_cont[c] {
                        f += thicknesses(&st.carriers, c).1 * mesh.area_m2[c];
                        a += mesh.area_m2[c];
                    }
                }
                f / a
            },
            {
                let (mut f, mut a) = (0.0, 0.0);
                for c in 0..mesh.pos.len() {
                    if !is_cont[c] {
                        f += deeptime_core::v3::geo::carrier_age_s(&st.carriers, c).unwrap()
                            / 3.15576e13
                            * mesh.area_m2[c];
                        a += mesh.area_m2[c];
                    }
                }
                f / a
            },
            st.surface
                .heat_flow_w_m2
                .iter()
                .zip(&mesh.area_m2)
                .map(|(q, a)| q * a)
                .sum::<f64>()
                / area
                * 1e3,
            st.surface
                .heat_flow_w_m2
                .iter()
                .copied()
                .fold(0.0, f64::max)
                * 1e3,
        );
    }
    {
        let st = eng.state();
        let c = &st.carriers;
        let fel: f64 = c.vol_felsic_m3.iter().sum();
        let sed: f64 = c.vol_sed_m3.iter().sum();
        let maf: f64 = c.vol_mafic_m3.iter().sum();
        println!(
            "volumes: felsic {fel:.3e} sed {sed:.3e} mafic {maf:.3e}; rock budget {:?}",
            st.rock
        );
    }
    let report = eng.report().expect("report");
    let worst = report
        .conservation
        .records
        .iter()
        .map(|r| r.residual_rel)
        .fold(0.0, f64::max);
    println!(
        "final: lid={} v={:.2} co2={:.1} T={:.1} worst_budget={:.2e} total {:.1}s",
        report.lid_regime,
        report.rms_plate_speed_cm_yr,
        report.co2_ppm,
        report.mean_surface_temp_k,
        worst,
        t0.elapsed().as_secs_f64()
    );
}
