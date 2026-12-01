// SPDX-License-Identifier: MPL-2.0
//! Fast unit and gate tests for the M2 hydrology stage.

use crate::*;
use deeptime_kernel::mesh::{CubedSphere, geodesic_angle};

fn grid(n: u32, radius_m: f64) -> HydroGrid {
    HydroGrid::from_mesh(&CubedSphere::new(n, radius_m).unwrap()).unwrap()
}

fn densities() -> WaterDensities {
    WaterDensities::new(1028.0, 917.0, 3300.0).unwrap()
}

/// Cell `(i, j)` of cube face 0.
fn f0(n: u32, i: u32, j: u32) -> u32 {
    j * n + i
}

fn rel(a: f64, b: f64) -> f64 {
    ((a - b) / b.abs().max(1e-300)).abs()
}

fn check_water(state: &SeaLevelState, inv: &FreshwaterInventory, ice_kg: f64) {
    assert!(
        inv.closure_error_rel() < 1e-12,
        "closure {}",
        inv.closure_error_rel()
    );
    assert!(
        rel(state.ocean_mass_kg, inv.ocean_mass_kg) < 1e-12,
        "ocean {} vs inventory {}",
        state.ocean_mass_kg,
        inv.ocean_mass_kg
    );
    assert!(rel(inv.ice_mass_kg(), ice_kg) < 1e-12 || ice_kg == 0.0 && inv.ice_mass_kg() == 0.0);
    assert!(
        (state.grounded_ice_mass_kg + state.floating_ice_mass_kg - ice_kg).abs()
            <= 1e-12 * inv.declared_total_kg
    );
}

#[test]
fn water_conservation_through_marine_ice_grounding_floating_and_sill_flooding() {
    let n = 8;
    let g = grid(n, 6.371e6);
    let d = densities();
    let cells = g.cell_count();
    let mut bed = vec![-4000.0; cells];
    let basin: Vec<u32> = [(3, 3), (4, 3), (3, 4), (4, 4)]
        .iter()
        .map(|&(i, j)| f0(n, i, j))
        .collect();
    let sill: Vec<u32> = [(5, 3), (6, 3), (7, 3)]
        .iter()
        .map(|&(i, j)| f0(n, i, j))
        .collect();
    for j in 0..n {
        for i in 0..n {
            bed[f0(n, i, j) as usize] = 500.0;
        }
    }
    for &c in &basin {
        bed[c as usize] = -800.0;
    }
    for &c in &sill {
        bed[c as usize] = 20.0;
    }
    let seed = 3 * n * n + n * n / 2 + n / 2;
    let base = SeaLevelBaseline::from_loaded(
        &g,
        &bed,
        &vec![0.0; cells],
        &vec![0.0; cells],
        vec![seed],
        d,
    )
    .unwrap();
    // Ice sheet over face 0 including the dry marine basin.
    let mut ice = vec![0.0; cells];
    for j in 0..n {
        for i in 0..n {
            ice[f0(n, i, j) as usize] = 1500.0;
        }
    }
    let ice_kg =
        |ice: &[f64]| -> f64 { kahan_sum((0..cells).map(|c| d.ice_kg_m3 * ice[c] * g.area_m2[c])) };
    let ocean0 = base.trial_ocean_mass_kg(&g, &ice, -50.0).unwrap();
    let mut inv = FreshwaterInventory::new(ocean0 + ice_kg(&ice)).unwrap();
    inv.transfer(Reservoir::Ocean, Reservoir::GroundedIce, ice_kg(&ice))
        .unwrap();

    // Stage A: grounded ice sheet, sea at -50 m, basin dry under ice.
    let a = solve_and_book(&g, &base, &ice, &mut inv).unwrap();
    assert!((a.sea_level_m + 50.0).abs() < 1e-6, "S = {}", a.sea_level_m);
    check_water(&a, &inv, ice_kg(&ice));
    assert!(
        basin
            .iter()
            .all(|&c| a.grounded[c as usize] && !a.ocean[c as usize])
    );
    assert!(a.above_flotation_volume_m3 > 0.0);

    // Stage B: thin the basin ice, clear the sill: the hollow stays dry (R9), sea rises.
    for &c in basin.iter().chain(&sill) {
        ice[c as usize] = if sill.contains(&c) { 0.0 } else { 200.0 };
    }
    let b = solve_and_book(&g, &base, &ice, &mut inv).unwrap();
    check_water(&b, &inv, ice_kg(&ice));
    assert!(b.sea_level_m > a.sea_level_m);
    assert!(
        b.sea_level_m < 20.0,
        "sea must stay below the sill, S = {}",
        b.sea_level_m
    );
    assert!(basin.iter().all(|&c| !b.ocean[c as usize]));

    // Stage C: melt everything: the sea tops the sill and floods the basin.
    let ice0 = vec![0.0; cells];
    let c_state = solve_and_book(&g, &base, &ice0, &mut inv).unwrap();
    check_water(&c_state, &inv, 0.0);
    assert!(c_state.sea_level_m > 20.0, "S = {}", c_state.sea_level_m);
    assert!(basin.iter().all(|&c| c_state.ocean[c as usize]));
    // Hydro-isostasy: the flooded basin floor sank under its new water load.
    assert!(basin.iter().all(|&c| c_state.bed_m[c as usize] < -800.0));
    assert_eq!(inv.ice_mass_kg(), 0.0);
    assert!(inv.closure_error_rel() < 1e-12);

    // Stage D: re-grow a marine ice shelf that floats in the flooded basin.
    for &c in &basin {
        ice[c as usize] = 100.0;
    }
    for &c in &sill {
        ice[c as usize] = 0.0;
    }
    for j in 0..n {
        for i in 0..n {
            let c = f0(n, i, j);
            if !basin.contains(&c) && !sill.contains(&c) {
                ice[c as usize] = 0.0;
            }
        }
    }
    let dd = solve_and_book(&g, &base, &ice, &mut inv).unwrap();
    check_water(&dd, &inv, ice_kg(&ice));
    assert!(dd.floating_ice_mass_kg > 0.0);
    assert!(rel(inv.floating_ice_mass_kg, ice_kg(&ice)) < 1e-12);
    // Archimedes: floating ice does not change sea level when it melts.
    let melted = solve_and_book(&g, &base, &ice0, &mut inv).unwrap();
    assert!(
        (melted.sea_level_m - dd.sea_level_m).abs() < 1e-9,
        "floating melt moved sea level {} -> {}",
        dd.sea_level_m,
        melted.sea_level_m
    );
    assert!(inv.closure_error_rel() < 1e-12);
}

#[test]
fn sea_level_trials_are_pure_and_never_double_load() {
    let n = 8;
    let g = grid(n, 6.371e6);
    let d = densities();
    let cells = g.cell_count();
    let mut bed = vec![-3500.0; cells];
    for j in 1..n - 1 {
        for i in 1..n - 1 {
            bed[f0(n, i, j) as usize] = 300.0 + 10.0 * i as f64 - 50.0 * j as f64;
        }
    }
    let seed = 3 * n * n;
    let base = SeaLevelBaseline::from_loaded(
        &g,
        &bed,
        &vec![0.0; cells],
        &vec![0.0; cells],
        vec![seed],
        d,
    )
    .unwrap();
    let mut ice = vec![0.0; cells];
    ice[f0(n, 3, 5) as usize] = 900.0;
    let target = base.trial_ocean_mass_kg(&g, &ice, 12.5).unwrap();
    let inv = FreshwaterInventory::new(target).unwrap();
    let s1 = solve_sea_level(&g, &base, &ice, &inv).unwrap();
    let s2 = solve_sea_level(&g, &base, &ice, &inv).unwrap();
    assert_eq!(s1, s2, "a trial must not mutate the baseline");
    assert!((s1.sea_level_m - 12.5).abs() < 1e-7);
    // Re-freeze the solved, loaded state: the unloaded bed and the sea level reproduce exactly.
    let re = SeaLevelBaseline::from_loaded(&g, &s1.bed_m, &s1.water_depth_m, &ice, vec![seed], d)
        .unwrap();
    for c in 0..cells {
        assert!((re.unloaded_bed_m[c] - base.unloaded_bed_m[c]).abs() < 1e-8);
    }
    let s3 = solve_sea_level(&g, &re, &ice, &inv).unwrap();
    assert!((s3.sea_level_m - s1.sea_level_m).abs() < 1e-8);
    // The flotation-corrected budget: grounded marine ice holds no ocean water.
    let marine = (0..cells).find(|&c| s1.grounded[c] && s1.bed_m[c] < s1.sea_level_m);
    if let Some(c) = marine {
        assert_eq!(s1.water_depth_m[c], 0.0);
    }
}

fn plain_land(n: u32, g: &HydroGrid, f: impl Fn(u32, u32) -> f64) -> (Vec<f64>, Vec<bool>) {
    let cells = g.cell_count();
    let mut surface = vec![-3000.0; cells];
    let mut ocean = vec![true; cells];
    for j in 1..n - 1 {
        for i in 1..n - 1 {
            let c = f0(n, i, j) as usize;
            surface[c] = f(i, j);
            ocean[c] = false;
        }
    }
    (surface, ocean)
}

fn routing_params() -> RoutingParams {
    RoutingParams {
        playa_max_depth_m: 30.0,
        playa_max_area_m2: 1e8,
        evaporite_density_kg_m3: 2160.0,
        evaporite_porosity: 0.45,
    }
}

#[test]
fn fill_spill_merge_lakes_balance_water_and_deposit_evaporites() {
    let n = 16;
    let g = grid(n, 1.0e6);
    let cells = g.cell_count();
    // A humid upper basin A spills over a sill into an arid closed basin B.
    let a_cells = [(4u32, 7u32), (5, 7), (4, 8), (5, 8)];
    let b_cells = [(9u32, 7u32), (10, 7), (9, 8), (10, 8)];
    let (surface, ocean) = plain_land(n, &g, |i, j| {
        if let Some(k) = a_cells.iter().position(|&p| p == (i, j)) {
            900.0 + k as f64
        } else if let Some(k) = b_cells.iter().position(|&p| p == (i, j)) {
            300.0 + k as f64
        } else if (i, j) == (7, 7) || (i, j) == (6, 7) || (i, j) == (8, 7) {
            // Spillway from A down into B.
            [950.0, 700.0, 500.0][(i - 6) as usize]
        } else if (3..=11).contains(&i) && (6..=9).contains(&j) {
            1500.0
        } else {
            1000.0 + 20.0 * (i as f64 - 8.0).abs() + 20.0 * j as f64
        }
    });
    let mut runoff = vec![0.0; cells];
    let mut evap = vec![0.0; cells];
    let mut solute = vec![0.0; cells];
    for (c, o) in ocean.iter().enumerate() {
        if !o {
            runoff[c] = 0.05;
            evap[c] = 1.5;
            solute[c] = 0.3;
        }
    }
    for &(i, j) in &a_cells {
        let c = f0(n, i, j) as usize;
        runoff[c] = 1.0;
        evap[c] = 0.2;
    }
    for &(i, j) in &b_cells {
        evap[f0(n, i, j) as usize] = 3.0;
    }
    let inputs = RoutingInputs {
        surface_m: &surface,
        ocean: &ocean,
        sea_level_m: 0.0,
        runoff_m_yr: &runoff,
        lake_evaporation_m_yr: &evap,
        solute_kg_m3: &solute,
        previous_receiver: None,
    };
    let dr = route(&g, &inputs, &routing_params()).unwrap();
    let lake_a = &dr.lakes[dr.lake_of_cell[f0(n, 4, 7) as usize] as usize];
    let lake_b = &dr.lakes[dr.lake_of_cell[f0(n, 9, 7) as usize] as usize];
    assert_eq!(lake_a.kind, LakeKind::Open);
    assert!(lake_a.outflow_m3_yr > 0.0);
    assert!(lake_b.is_endorheic(), "B = {:?}", lake_b.kind);
    // B receives A's overflow and evaporates exactly what arrives.
    assert!(lake_b.inflow_m3_yr > lake_a.outflow_m3_yr);
    assert!(rel(lake_b.evaporation_m3_yr, lake_b.inflow_m3_yr) < 1e-9);
    assert!(lake_b.level_m < lake_b.sill_m);
    // Global water balance: runoff = ocean inflow + lake evaporation.
    let total_runoff = kahan_sum(
        (0..cells)
            .filter(|&c| !ocean[c])
            .map(|c| runoff[c] * g.area_m2[c]),
    );
    let lake_evap = kahan_sum(dr.lakes.iter().map(|l| l.evaporation_m3_yr));
    assert!(
        rel(dr.ocean_inflow_m3_yr + lake_evap, total_runoff) < 1e-9,
        "runoff {total_runoff} vs ocean {} + lakes {lake_evap}",
        dr.ocean_inflow_m3_yr
    );
    // Evaporites: dH = J dt / (rho_e (1 - phi) A_pan).
    let p = routing_params();
    let mut ev = vec![0.0; cells];
    let mass = dr.deposit_evaporites(&g, &p, 1.0e4, &mut ev).unwrap();
    let pit = lake_b.pit_cell as usize;
    let expect = lake_b.solute_flux_kg_yr * 1.0e4
        / (p.evaporite_density_kg_m3 * (1.0 - p.evaporite_porosity) * lake_b.area_m2);
    assert!(rel(ev[pit], expect) < 1e-12);
    assert!(mass > 0.0);
    // Exact receivers-first stack.
    let pos: Vec<usize> = {
        let mut p = vec![0; cells];
        for (k, &c) in dr.stack.iter().enumerate() {
            p[c as usize] = k;
        }
        p
    };
    for c in 0..cells {
        let r = dr.receiver[c];
        if r != NO_CELL {
            assert!(pos[r as usize] < pos[c]);
        }
    }
}

fn stream_params(k: f64, tol: f64) -> StreamPowerParams {
    StreamPowerParams {
        erodibility: k,
        area_exponent_m: 0.4,
        slope_exponent_n: 1.0,
        deposition_g: 0.0,
        hillslope_kappa_m2_yr: 0.0036,
        critical_slope: 0.6,
        convergence_tol_m: tol,
        max_substeps: 4096,
    }
}

fn simple_route(g: &HydroGrid, surface: &[f64], ocean: &[bool], prev: Option<&[u32]>) -> Drainage {
    let cells = g.cell_count();
    route(
        g,
        &RoutingInputs {
            surface_m: surface,
            ocean,
            sea_level_m: 0.0,
            runoff_m_yr: &vec![1.0; cells],
            lake_evaporation_m_yr: &vec![1.0; cells],
            solute_kg_m3: &vec![0.0; cells],
            previous_receiver: prev,
        },
        &routing_params(),
    )
    .unwrap()
}

#[test]
fn fastscape_dt_halving_invariance() {
    let n = 16;
    let g = grid(n, 1.0e6);
    let cells = g.cell_count();
    let (mut h, ocean) = plain_land(n, &g, |i, j| {
        200.0 + 150.0 * j as f64 + 40.0 * (i as f64 - 7.5).abs()
    });
    let dr = simple_route(&g, &h, &ocean, None);
    let base: Vec<bool> = ocean.clone();
    let base_level = vec![0.0; cells];
    let uplift: Vec<f64> = ocean.iter().map(|&o| if o { 0.0 } else { 2e-4 }).collect();
    let inputs = FluvialInputs {
        drainage: &dr,
        base: &base,
        base_level_m: &base_level,
        uplift_m_yr: &uplift,
    };
    let tol = 1e-3;
    let solver = FluvialSolver::new(stream_params(2e-5, tol)).unwrap();
    for c in 0..cells {
        if ocean[c] {
            h[c] = 0.0;
        }
    }
    let dt = 2.0e5;
    let mut one = h.clone();
    let rep = solver.advance(&g, &inputs, &mut one, dt).unwrap();
    assert!(rep.substeps >= 2);
    let mut four = h.clone();
    for _ in 0..4 {
        solver.advance(&g, &inputs, &mut four, dt / 4.0).unwrap();
    }
    let diff = one
        .iter()
        .zip(&four)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(diff < 4.0 * tol, "1 step vs 4 substeps differ by {diff} m");
    // An uncorrected backward-Euler step is far from converged: sub-stepping matters.
    let mut raw = h.clone();
    solver
        .single_implicit_step(&g, &inputs, &mut raw, dt)
        .unwrap();
    let raw_diff = raw
        .iter()
        .zip(&four)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(raw_diff > 100.0 * tol, "raw step only {raw_diff} m off");
    let eroded = kahan_sum((0..cells).map(|c| (h[c] + dt * uplift[c] - one[c]) * g.area_m2[c]));
    assert!(eroded > 0.0);
    // m/n outside [0.35, 0.45] is rejected.
    let mut bad = stream_params(1e-5, tol);
    bad.area_exponent_m = 0.5;
    assert!(FluvialSolver::new(bad).is_err());
}

#[test]
fn antecedent_river_holds_course_across_rising_block() {
    let n = 16;
    let g = grid(n, 1.0e6);
    let cells = g.cell_count();
    let (h0, ocean) = plain_land(n, &g, |i, j| {
        50.0 + 60.0 * j as f64 + 30.0 * (i as f64 - 7.0).abs()
    });
    // A rising block across the trunk valley, shorter than the land so a diversion exists.
    let block: Vec<usize> = (3..=11).map(|i| f0(n, i, 6) as usize).collect();
    let mut uplift = vec![0.0; cells];
    for &c in &block {
        uplift[c] = 2e-3;
    }
    let trunk_up = f0(n, 7, 7) as usize;
    let trunk_block = f0(n, 7, 6) as usize;
    // Share of the trunk's water that still crosses the block at its original cell.
    let run = |k: f64| -> f64 {
        let mut h = h0.clone();
        let solver = FluvialSolver::new(stream_params(k, 0.05)).unwrap();
        let mut prev: Option<Vec<u32>> = None;
        let mut share = f64::INFINITY;
        for _ in 0..20 {
            let dr = simple_route(&g, &h, &ocean, prev.as_deref());
            share = share.min(dr.discharge_m3_yr[trunk_block] / dr.discharge_m3_yr[trunk_up]);
            let base_level = vec![0.0; cells];
            solver
                .advance(
                    &g,
                    &FluvialInputs {
                        drainage: &dr,
                        base: &ocean,
                        base_level_m: &base_level,
                        uplift_m_yr: &uplift,
                    },
                    &mut h,
                    5.0e4,
                )
                .unwrap();
            prev = Some(dr.receiver.clone());
        }
        share
    };
    // Incision keeps pace: the trunk keeps crossing the block (an antecedent canyon).
    let held = run(2e-5);
    assert!(held >= 1.0, "antecedent trunk lost: share {held}");
    // Without incision the block dams the river, which ponds and is diverted around the block.
    let weak = run(1e-9);
    assert!(
        weak < 0.5,
        "weak river still crosses the block: share {weak}"
    );
}

/// Greedy stencil walk from `start` toward `target` (crosses cube seams).
fn walk(g: &HydroGrid, start: u32, target: [f64; 3], steps: usize) -> Vec<u32> {
    let mut path = vec![start];
    let mut cur = start;
    for _ in 0..steps {
        let next = g
            .neighbors(cur as usize)
            .map(|(o, _)| o)
            .filter(|o| !path.contains(o))
            .min_by(|&a, &b| {
                geodesic_angle(g.pos[a as usize], target)
                    .total_cmp(&geodesic_angle(g.pos[b as usize], target))
            })
            .unwrap();
        path.push(next);
        cur = next;
    }
    path
}

#[test]
fn knickpoint_migrates_exactly_across_confluence_and_cube_seam() {
    let n = 8;
    let g = grid(n, 1.0e6);
    let cells = g.cell_count();
    let start = f0(n, 3, 4);
    let target = g.pos[(4 * n * n + n * n / 2 + n / 2) as usize];
    let path = walk(&g, start, target, 6);
    assert!(
        path.windows(2).any(|w| g.face_of(w[0]) != g.face_of(w[1])),
        "path must cross a cube seam"
    );
    let trib = g
        .neighbors(path[2] as usize)
        .map(|(o, _)| o)
        .find(|o| {
            !path.contains(o)
                && !g.neighbors(path[1] as usize).any(|(p, _)| p == *o)
                && !g.neighbors(path[3] as usize).any(|(p, _)| p == *o)
        })
        .unwrap();
    let mut receiver = vec![NO_CELL; cells];
    let mut len = vec![0.0; cells];
    let mut area = vec![1.0e6; cells];
    for k in 1..path.len() {
        receiver[path[k] as usize] = path[k - 1];
        len[path[k] as usize] = g.link_length_m(path[k], path[k - 1]).unwrap();
        area[path[k] as usize] = 1.0e10;
    }
    receiver[trib as usize] = path[2];
    len[trib as usize] = g.link_length_m(trib, path[2]).unwrap();
    area[trib as usize] = 1.0e9;
    let net = ReachNetwork::new(
        receiver,
        len.clone(),
        area,
        vec![100.0; cells],
        g.pos.clone(),
        g.radius_m,
    )
    .unwrap();
    let law = RetreatLaw::Wave {
        erodibility: 1e-4,
        area_exponent_m: 0.4,
        slope_exponent_n: 1.0,
        slope: 0.01,
    };
    let env = KnickpointEnv {
        water_density_kg_m3: 1000.0,
        gravity_m_s2: 9.81,
    };
    let v = 1e-4 * 1.0e10f64.powf(0.4);
    let v_trib = 1e-4 * 1.0e9f64.powf(0.4);
    let (h_step, w) = (40.0, 300.0);
    let mut store = KnickpointStore::default();
    store
        .spawn(
            &net,
            7,
            KnickpointCause::BaseLevelFall,
            law,
            path[1],
            0.0,
            h_step,
            w,
            0.0,
        )
        .unwrap();
    // Height ownership before passing anything: every upstream node carries H.
    let off = store.bed_offset_m(&net);
    assert_eq!(off[path[6] as usize], h_step);
    assert_eq!(off[trib as usize], h_step);
    assert_eq!(off[path[0] as usize], 0.0);

    let trunk_len: f64 = path[1..].iter().map(|&c| len[c as usize]).sum();
    let t_cross = (len[path[1] as usize] + len[path[2] as usize]) / v;
    let dt = 2.0e4;
    let mut t = 0.0;
    let mut sediment = 0.0;
    let mut last_pos = store.position(&net, 0);
    let mut last_travel = 0.0;
    while store.fronts.iter().any(|f| f.is_alive()) {
        let rep = store.advance(&net, &env, 7, t, dt).unwrap();
        t += dt;
        sediment += rep.sediment_source_m3.iter().sum::<f64>();
        let f = &store.fronts[0];
        let expected = (v * t).min(trunk_len);
        assert!(
            (f.travelled_m - expected).abs() <= 1e-9 * expected,
            "{} vs {expected}",
            f.travelled_m
        );
        let p = store.position(&net, 0);
        let jump = geodesic_angle(last_pos, p) * g.radius_m;
        assert!(
            jump <= f.travelled_m - last_travel + 1e-6,
            "teleport {jump} m"
        );
        last_pos = p;
        last_travel = f.travelled_m;
        // The tributary keeps its step: its node never loses H while a front is below it.
        let off = store.bed_offset_m(&net);
        if store
            .fronts
            .iter()
            .any(|f| f.is_alive() && f.link_cell == trib)
            || t < t_cross
        {
            assert_eq!(off[trib as usize], h_step);
        }
        assert!(t < 1e8, "front never reached the divide");
    }
    let trunk = &store.fronts[0];
    let t_death = trunk_len / v;
    assert!((trunk.death_time_yr.unwrap() - t_death).abs() < 1e-6 * t_death);
    let child = store
        .fronts
        .iter()
        .find(|f| f.parent == Some(trunk.id))
        .expect("confluence spawns a tributary front");
    assert_eq!(child.link_cell, trib);
    let t_child_death = t_cross + len[trib as usize] / v_trib;
    assert!((child.death_time_yr.unwrap() - t_child_death).abs() < 1e-6 * t_child_death);
    assert!((child.birth_time_yr - t_cross).abs() < 1e-6 * t_cross);
    // Excavated rock = H w distance, all charged to Q_s.
    let excavated: f64 = store.fronts.iter().map(|f| f.excavated_m3).sum();
    let expect = h_step * w * (trunk_len + len[trib as usize]);
    assert!(rel(excavated, expect) < 1e-12);
    assert!(rel(sediment, expect) < 1e-12);
}

#[test]
fn escarpment_50_m_per_myr_over_500_myr_reaches_25_km() {
    let r = 6.371e6;
    let verts: Vec<[f64; 3]> = (0..5)
        .map(|k| {
            let lat = -0.02 + 0.01 * k as f64;
            [lat.cos(), lat.sin(), 0.0]
        })
        .collect();
    let law = EscarpmentLaw {
        undercut_efficiency: 1.0,
        weak_erosion_m_yr: 15e-6,
        weak_slope: 0.3,
    };
    assert!((law.retreat_rate_m_yr() - 5e-5).abs() < 1e-18);
    let mut e = EscarpmentFront::new(1, verts.clone(), true, 300.0, 600.0, law, 0.0).unwrap();
    let mut prev = e.vertices[2];
    for _ in 0..500 {
        e.advance(r, 1.0e6).unwrap();
        let step = geodesic_angle(prev, e.vertices[2]) * r;
        assert!(
            step > 49.9 && step < 50.1,
            "step {step} m: pinned or jumped"
        );
        prev = e.vertices[2];
    }
    assert!((e.retreat_distance_m - 25_000.0).abs() <= 250.0);
    let disp = e.displacement_m(2, verts[2], r);
    assert!((disp - 25_000.0).abs() <= 250.0, "moved {disp} m");
}

#[test]
fn relief_closure_and_descriptors() {
    let p = ReliefProfile::new(2000.0, 1800.0, 0.2).unwrap();
    assert_eq!(p.mean_height_m(), 2000.0 - 0.2 * 1800.0 / 2.0);
    assert_eq!(p.thalweg_m(), 200.0);
    let q = ReliefProfile::from_mean_height(p.mean_height_m(), 1800.0, 0.2).unwrap();
    assert!((q.rim_m - p.rim_m).abs() < 1e-12);
    assert!((p.removed_volume_m3(1e9) - 1e9 * 180.0).abs() < 1e-3);
    assert!(ReliefProfile::new(0.0, -1.0, 0.2).is_err());
    assert!(ReliefProfile::new(0.0, 1.0, 1.5).is_err());

    let n = 16;
    let g = grid(n, 1.0e6);
    let (surface, ocean) = plain_land(n, &g, |i, j| {
        if j >= 10 {
            3000.0 + 300.0 * (j as f64 - 10.0) + 40.0 * (i as f64 - 7.0).abs()
        } else {
            30.0 + 8.0 * j as f64 + 4.0 * (i as f64 - 7.0).abs()
        }
    });
    let dr = simple_route(&g, &surface, &ocean, None);
    let sed: Vec<f64> = dr.discharge_m3_yr.iter().map(|q| q * 1e-4).collect();
    let params = DescriptorParams {
        geometry: HydraulicGeometry {
            width_coeff: 4.0,
            width_exp: 0.5,
            depth_coeff: 0.27,
            depth_exp: 0.4,
        },
        channel_min_discharge_m3_s: 50.0,
        meander_min_discharge_m3_s: 500.0,
        meander_max_angle_rad: 1.2,
        fan_slope_break: 3.0,
        sediment_density_kg_m3: 2650.0,
    };
    let d = fluvial_descriptors(&g, &dr, &surface, &ocean, &sed, &params).unwrap();
    assert!(d.iter().any(|x| x.delta.is_some()));
    assert!(
        d.iter()
            .any(|x| x.pattern == ChannelPattern::Meandering && x.sinuosity > 1.3)
    );
    assert!(d.iter().any(|x| x.fan.is_some()));
    for x in &d {
        assert!(x.width_m > 0.0 && x.depth_m > 0.0);
        if let Some(delta) = x.delta {
            assert!((1..=8).contains(&delta.mouths) && delta.plain_area_m2 > 0.0);
        }
    }
}

#[test]
fn pdd_and_mass_balance_match_reference_values() {
    // Spec 04 F.1 reference PDD values at sigma = 4.5 K.
    for (t, want) in [
        (-5.0, 0.30),
        (-2.0, 0.97),
        (0.0, 1.80),
        (2.0, 2.97),
        (5.0, 5.3),
        (8.0, 8.07),
    ] {
        let got = positive_degree_days(t, 4.5);
        assert!((got - want).abs() < 0.02, "PDD({t}) = {got}, want {want}");
    }
    assert!((erfc(0.0) - 1.0).abs() < 1e-7);
    assert!((erfc(1.0) - 0.157_299_207).abs() < 1e-7);
}

// ---------------------------------------------------------------------------------------------
// Recent-Epoch kyr Finisher gate.

struct Scenario {
    n: u32,
    grid: HydroGrid,
    baseline: SeaLevelBaseline,
    climate: FinisherClimate,
    salar: Vec<u32>,
    shelf: Vec<u32>,
    river_link: u32,
}

fn finisher_scenario() -> Scenario {
    let n = 16u32;
    let g = grid(n, 1.0e6);
    let cells = g.cell_count();
    let mut bed = vec![-3000.0; cells];
    let mut temp = vec![15.0; cells];
    let amp = vec![8.0; cells];
    let mut precip = vec![1.0; cells];
    let mut runoff = vec![0.5; cells];
    let mut evap = vec![1.0; cells];
    let mut solute = vec![0.05; cells];
    let mut shelf = Vec::new();
    for j in 1..=14 {
        for i in 1..=14 {
            let c = f0(n, i, j) as usize;
            let land = (2..=13).contains(&i) && (2..=13).contains(&j);
            if !land {
                bed[c] = -60.0;
                shelf.push(c as u32);
                continue;
            }
            // Default: humid plain drained by a trunk valley at i = 7 to the south coast.
            bed[c] = 100.0 + 70.0 * (j as f64 - 2.0) + 25.0 * (i as f64 - 7.0).abs();
            temp[c] = 10.0;
            precip[c] = 1.5;
            runoff[c] = 0.5;
            evap[c] = 1.0;
        }
    }
    // Cold coastal range with a glacial valley to the north coast (fjord zone).
    for j in 11..=13 {
        for i in 2..=6 {
            let c = f0(n, i, j) as usize;
            bed[c] = match j {
                11 => 2600.0,
                12 => 2000.0,
                _ => 250.0 + 150.0 * (i as f64 - 4.0).abs(),
            };
            temp[c] = 2.0;
            precip[c] = 2.5;
        }
    }
    // Arid salar basin.
    let mut salar = Vec::new();
    for j in 2..=5 {
        for i in 2..=5 {
            let c = f0(n, i, j) as usize;
            let inner = (3..=4).contains(&i) && (3..=4).contains(&j);
            bed[c] = if inner {
                800.0 + (i - 3) as f64 + 2.0 * (j - 3) as f64
            } else {
                1600.0
            };
            if inner {
                salar.push(c as u32);
            }
            temp[c] = 15.0;
            precip[c] = 0.15;
            runoff[c] = 0.3;
            evap[c] = 2.0;
            solute[c] = 0.02;
        }
    }
    // Ice-dammed basin draining east through a cold gap.
    for j in 5..=9 {
        for i in 8..=12 {
            let c = f0(n, i, j) as usize;
            let inner = (9..=11).contains(&i) && (6..=8).contains(&j);
            bed[c] = if inner {
                400.0 + 3.0 * (i - 9) as f64 + (j - 6) as f64
            } else {
                1400.0
            };
            temp[c] = 9.0;
            precip[c] = 2.0;
            runoff[c] = 0.7;
            evap[c] = 0.8;
        }
    }
    for (i, j, b) in [(12u32, 7u32, 650.0), (13, 7, 300.0)] {
        let c = f0(n, i, j) as usize;
        bed[c] = b;
    }
    let dam = f0(n, 12, 7) as usize;
    temp[dam] = -3.0;
    precip[dam] = 3.0;
    for (i, j) in [(12u32, 6u32), (12, 8)] {
        let c = f0(n, i, j) as usize;
        temp[c] = -3.0;
        precip[c] = 3.0;
    }
    let seed = 3 * n * n + n * n / 2 + n / 2;
    let baseline = SeaLevelBaseline::from_loaded(
        &g,
        &bed,
        &vec![0.0; cells],
        &vec![0.0; cells],
        vec![seed],
        densities(),
    )
    .unwrap();
    Scenario {
        n,
        climate: FinisherClimate {
            temperature_sl_c: temp,
            seasonal_amplitude_k: amp,
            precip_m_yr: precip,
            runoff_ratio: runoff,
            lake_evaporation_m_yr: evap,
            solute_kg_m3: solute,
            uplift_m_yr: vec![0.0; cells],
        },
        grid: g,
        baseline,
        salar,
        shelf,
        river_link: f0(n, 7, 3),
    }
}

fn finisher_config() -> FinisherConfig {
    let cryo = CryoParams::default();
    FinisherConfig {
        seed: 42,
        start_time_yr: -2.6e6,
        duration_yr: 2.6e6,
        step_yr: 2.0e4,
        glacier: cryo.glacier,
        stream_power: StreamPowerParams {
            erodibility: 2e-6,
            area_exponent_m: 0.4,
            slope_exponent_n: 1.0,
            deposition_g: 0.0,
            hillslope_kappa_m2_yr: 0.0036,
            critical_slope: 0.6,
            convergence_tol_m: 0.5,
            max_substeps: 1024,
        },
        routing: RoutingParams {
            playa_max_depth_m: 30.0,
            playa_max_area_m2: 2e9,
            evaporite_density_kg_m3: 2160.0,
            evaporite_porosity: 0.45,
        },
        megaflood: cryo.megaflood,
        knickpoint_env: KnickpointEnv {
            water_density_kg_m3: 1000.0,
            gravity_m_s2: 9.81,
        },
        fjord_min_erosion_m: 10.0,
    }
}

#[test]
fn finisher_kyr_clock_makes_waterfall_fjord_salar_and_megaflood() {
    let sc = finisher_scenario();
    let g = &sc.grid;
    let cfg = finisher_config();
    let forcing = PrescribedMilankovitch {
        mean_anomaly_k: -2.5,
        cycles: vec![
            OrbitalCycle {
                period_yr: 1.0e5,
                amplitude_k: 3.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 4.1e4,
                amplitude_k: 1.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 2.3e4,
                amplitude_k: 0.8,
                phase_rad: 0.0,
            },
        ],
        precipitation_per_k: 0.03,
        far_field_ice_per_k_kg: 1.7e17,
    };
    let ocean_mass = sc
        .baseline
        .trial_ocean_mass_kg(g, &vec![0.0; g.cell_count()], 0.0)
        .unwrap();
    let mut state =
        FinisherState::new(g, sc.baseline.clone(), ocean_mass, cfg.start_time_yr).unwrap();
    assert!(state.sea.sea_level_m.abs() < 1e-6);
    // Niagara-class caprock falls on the trunk river near its mouth.
    let clock = FinisherClock::new(g, cfg.clone(), sc.climate.clone(), &forcing).unwrap();
    let first = clock.step(&mut state).unwrap();
    let net = state.previous_network.clone().unwrap();
    assert_eq!(net.receiver[sc.river_link as usize], f0(sc.n, 7, 2));
    state
        .knickpoints
        .spawn(
            &net,
            cfg.seed,
            KnickpointCause::Stratigraphic,
            RetreatLaw::WeakSubcap {
                v0_m_yr: 1.0,
                p0_w_m: 3.8e6,
                beta: 1.0,
                sigma0_pa: 1.0,
                sigma_weak_pa: 1.0,
                gamma: 1.0,
            },
            sc.river_link,
            0.0,
            51.0,
            670.0,
            state.time_yr,
        )
        .unwrap();
    let mut reports = vec![first];
    for _ in 1..clock.step_count() {
        reports.push(clock.step(&mut state).unwrap());
    }
    assert_eq!(reports.len(), 130);
    assert!((state.time_yr - 0.0).abs() < 1e-6);
    assert!(reports.iter().all(|r| r.water_closure_rel < 1e-12));

    // Glacial cycles drive eustasy and lowstand exposure of the shelf.
    assert!(
        state.min_sea_level_m < -60.0,
        "min sea {}",
        state.min_sea_level_m
    );
    assert!(state.max_sea_level_m > -5.0);
    let shelf_exposed = sc
        .shelf
        .iter()
        .filter(|&&c| state.exposed_yr[c as usize] > 0.0 && state.submerged_yr[c as usize] > 0.0)
        .count();
    assert!(
        shelf_exposed > 10,
        "shelf cells with lowstand exposure: {shelf_exposed}"
    );

    // Niagara-class fast retreating waterfall.
    let falls = &state.knickpoints.fronts[0];
    assert!(
        falls.max_velocity_m_yr > 0.5,
        "falls velocity {}",
        falls.max_velocity_m_yr
    );
    assert!(
        falls.travelled_m > 20_000.0,
        "falls retreated {} m",
        falls.travelled_m
    );
    assert!(falls.excavated_m3 > 0.0);

    // Drowned glacial fjord.
    let fjords = state.drowned_fjord_cells(cfg.fjord_min_erosion_m);
    assert!(
        fjords.iter().any(|&c| (11..=13).contains(&(c / sc.n))),
        "no drowned fjord in the coastal range: {fjords:?}"
    );

    // Salar de Uyuni-type evaporite playa.
    let salt = sc
        .salar
        .iter()
        .map(|&c| state.evaporite_thickness_m[c as usize])
        .fold(0.0, f64::max);
    assert!(salt > 1.0, "salar evaporite {salt} m");
    let dr = state.last_drainage.as_ref().unwrap();
    let salar_lake = dr.lake_of_cell[sc.salar[0] as usize];
    assert!(salar_lake != NO_CELL);
    assert!(dr.lakes[salar_lake as usize].is_endorheic());

    // Channeled-Scablands megaflood.
    assert!(!state.megafloods.is_empty(), "no megaflood");
    let biggest = state
        .megafloods
        .iter()
        .map(|e| e.peak_discharge_m3_s)
        .fold(0.0, f64::max);
    assert!(biggest > 1.0e6, "peak {biggest} m^3/s");
    assert!(state.scabland_intensity.iter().any(|&x| x > 0.0));
    assert!(state.megaflood_incision_m.iter().any(|&x| x > 0.0));
}

fn pleistocene_forcing() -> PrescribedMilankovitch {
    PrescribedMilankovitch {
        mean_anomaly_k: -2.5,
        cycles: vec![
            OrbitalCycle {
                period_yr: 1.0e5,
                amplitude_k: 3.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 4.1e4,
                amplitude_k: 1.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 2.3e4,
                amplitude_k: 0.8,
                phase_rad: 0.0,
            },
        ],
        precipitation_per_k: 0.03,
        far_field_ice_per_k_kg: 1.7e17,
    }
}

#[test]
fn calibrated_pleistocene_finisher_preserves_coastal_ranges_and_glacial_cycles() {
    let sc = finisher_scenario();
    let g = &sc.grid;
    let cfg = finisher_config();
    let forcing = pleistocene_forcing();
    let ocean_mass = sc
        .baseline
        .trial_ocean_mass_kg(g, &vec![0.0; g.cell_count()], 0.0)
        .unwrap();
    let mut state =
        FinisherState::new(g, sc.baseline.clone(), ocean_mass, cfg.start_time_yr).unwrap();
    let clock = FinisherClock::new(g, cfg.clone(), sc.climate.clone(), &forcing).unwrap();
    let reports = clock.run(&mut state).unwrap();
    assert_eq!(reports.len(), 130);

    // Coastal mountain range crests (j=11) and mid-range (j=12) survive the full 2.6 Myr
    // Pleistocene Finisher instead of eroding below sea level by 1.2 Ma (zero hard caps, D-04).
    let crest_max = (2..=6)
        .map(|i| state.sea.bed_m[f0(sc.n, i, 11) as usize])
        .fold(f64::NEG_INFINITY, f64::max);
    let mid_max = (2..=6)
        .map(|i| state.sea.bed_m[f0(sc.n, i, 12) as usize])
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        crest_max > 900.0 && crest_max < 2_500.0,
        "coastal crest should erode realistically yet survive above 900 m: {crest_max:.1} m"
    );
    assert!(
        mid_max > 500.0,
        "coastal mid-range should survive above 500 m: {mid_max:.1} m"
    );

    // Drowned coastal fjords still incise below sea level at the range margin.
    let fjords = state.drowned_fjord_cells(cfg.fjord_min_erosion_m);
    assert!(
        fjords.iter().any(|&c| (11..=13).contains(&(c / sc.n))),
        "expected drowned coastal fjords: {fjords:?}"
    );

    // Glacial cycles remain active throughout the second half (-1.3 Ma to 0 Ma).
    let second_half_glaciated = reports
        .iter()
        .skip(65)
        .filter(|r| r.ice_volume_m3 > 0.0)
        .count();
    let final_20_glaciated = reports
        .iter()
        .skip(110)
        .filter(|r| r.ice_volume_m3 > 0.0)
        .count();
    assert!(
        second_half_glaciated >= 50,
        "expected persistent glacial cycles in second half, got {second_half_glaciated}/65"
    );
    assert!(
        final_20_glaciated >= 15,
        "expected active late-Pleistocene glaciation, got {final_20_glaciated}/20"
    );

    // Confirm no hard elevation cap exists (D-04): zero sliding fraction leaves crest un-eroded.
    let mut no_slide_cfg = cfg;
    no_slide_cfg.glacier.sliding_fraction = 0.0;
    let mut no_slide = FinisherState::new(
        g,
        sc.baseline.clone(),
        ocean_mass,
        no_slide_cfg.start_time_yr,
    )
    .unwrap();
    let no_slide_clock = FinisherClock::new(g, no_slide_cfg, sc.climate.clone(), &forcing).unwrap();
    no_slide_clock.run(&mut no_slide).unwrap();
    let unglacially_eroded_crest = (2..=6)
        .map(|i| no_slide.sea.bed_m[f0(sc.n, i, 11) as usize])
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        unglacially_eroded_crest > crest_max + 500.0,
        "crest height must be governed by physical sliding erosion, not a cap ({unglacially_eroded_crest:.1} vs {crest_max:.1})"
    );
}

#[test]
fn megaflood_dam_threshold_filters_ripples_and_hits_missoula_scale() {
    let sc = finisher_scenario();
    let g = &sc.grid;
    let cfg = finisher_config();
    let forcing = pleistocene_forcing();
    let ocean_mass = sc
        .baseline
        .trial_ocean_mass_kg(g, &vec![0.0; g.cell_count()], 0.0)
        .unwrap();

    // 1. Full calibrated Pleistocene run: every discrete outburst flood lands in the realistic
    // Missoula range (1e6 to 3e7 m^3/s), with zero sub-threshold micro-ripples.
    let mut state =
        FinisherState::new(g, sc.baseline.clone(), ocean_mass, cfg.start_time_yr).unwrap();
    let clock = FinisherClock::new(g, cfg.clone(), sc.climate.clone(), &forcing).unwrap();
    clock.run(&mut state).unwrap();
    assert!(
        !state.megafloods.is_empty() && state.megafloods.len() <= 130,
        "expected discrete outburst count, got {}",
        state.megafloods.len()
    );
    let mut min_q = f64::INFINITY;
    let mut max_q = 0.0f64;
    for ev in &state.megafloods {
        assert!(
            ev.dam_height_m >= cfg.megaflood.min_outburst_dam_m,
            "dam_height_m {} below threshold {}",
            ev.dam_height_m,
            cfg.megaflood.min_outburst_dam_m
        );
        assert!(
            ev.volume_m3 >= cfg.megaflood.min_outburst_volume_m3,
            "volume_m3 {} below threshold {}",
            ev.volume_m3,
            cfg.megaflood.min_outburst_volume_m3
        );
        assert!(
            ev.recurrence >= 1 && ev.recurrence < 10_000,
            "unrealistic recurrence {}",
            ev.recurrence
        );
        min_q = min_q.min(ev.peak_discharge_m3_s);
        max_q = max_q.max(ev.peak_discharge_m3_s);
    }
    assert!(
        min_q >= 1.0e6 && max_q <= 3.0e7,
        "megaflood peak range [{min_q:.3e}, {max_q:.3e}] outside Missoula bounds [1e6, 3e7] m^3/s"
    );

    // 2. Direct sub-threshold ripple test: a 5 cm ice veneer on a lake sill must NOT trigger
    // an outburst event when min_outburst_dam_m = 20 m, whereas a 150 m ice dam does.
    let n = 16u32;
    let g2 = grid(n, 1.0e6);
    let cells = g2.cell_count();
    let mut bed = vec![-3000.0; cells];
    for j in 2..=13 {
        for i in 2..=13 {
            bed[f0(n, i, j) as usize] = 100.0;
        }
    }
    for j in 5..=9 {
        for i in 5..=9 {
            let inner = (6..=8).contains(&i) && (6..=8).contains(&j);
            bed[f0(n, i, j) as usize] = if inner { 400.0 } else { 1200.0 };
        }
    }
    let sill = f0(n, 9, 7) as usize;
    bed[sill] = 550.0;
    let seed = 3 * n * n + n * n / 2 + n / 2;
    let base = SeaLevelBaseline::from_loaded(
        &g2,
        &bed,
        &vec![0.0; cells],
        &vec![0.0; cells],
        vec![seed],
        densities(),
    )
    .unwrap();
    let ocean2 = base
        .trial_ocean_mass_kg(&g2, &vec![0.0; cells], 0.0)
        .unwrap();
    // Warm ice-free basin draining through a cold ice-dammed sill with zero net mass balance so
    // the seeded ice-dam thickness is preserved cleanly over one step.
    let mut temp = vec![25.0; cells];
    let mut precip = vec![1.0; cells];
    temp[sill] = -30.0;
    precip[sill] = 0.02;
    let climate = FinisherClimate {
        temperature_sl_c: temp,
        seasonal_amplitude_k: vec![2.0; cells],
        precip_m_yr: precip,
        runoff_ratio: vec![0.8; cells],
        lake_evaporation_m_yr: vec![0.1; cells],
        solute_kg_m3: vec![0.0; cells],
        uplift_m_yr: vec![0.0; cells],
    };
    let flat_forcing = PrescribedMilankovitch {
        mean_anomaly_k: 0.0,
        cycles: Vec::new(),
        precipitation_per_k: 0.0,
        far_field_ice_per_k_kg: 0.0,
    };
    let mut small_cfg = finisher_config();
    small_cfg.step_yr = 5_000.0;
    small_cfg.duration_yr = small_cfg.step_yr;
    small_cfg.glacier.sublimation_m_yr = 0.02;
    small_cfg.glacier.sliding_fraction = 0.0;
    small_cfg.glacier.persistence_m_yr = 0.0;
    small_cfg.glacier.persistence_min_thickness_m = 0.0;
    small_cfg.glacier.glen_rate_factor = 1e-30;
    small_cfg.megaflood.min_outburst_dam_m = 20.0;

    // 5 cm ice ripple and 10 m sub-threshold dam on the sill: both filtered out completely.
    for h_sub in [0.05, 10.0] {
        let mut ripple_state =
            FinisherState::new(&g2, base.clone(), ocean2, small_cfg.start_time_yr).unwrap();
        ripple_state.ice.thickness_m[sill] = h_sub;
        let ripple_clock =
            FinisherClock::new(&g2, small_cfg.clone(), climate.clone(), &flat_forcing).unwrap();
        ripple_clock.step(&mut ripple_state).unwrap();
        assert!(
            ripple_state.megafloods.is_empty(),
            "{h_sub} m ice dam below 20 m threshold must not trigger a megaflood: {:?}",
            ripple_state.megafloods
        );
    }

    // 250 m ice dam on the sill: exceeds min_outburst_dam_m and records one Missoula-scale flood.
    let mut dam_state = FinisherState::new(&g2, base, ocean2, small_cfg.start_time_yr).unwrap();
    dam_state.ice.thickness_m[sill] = 250.0;
    let dam_clock = FinisherClock::new(&g2, small_cfg, climate, &flat_forcing).unwrap();
    dam_clock.step(&mut dam_state).unwrap();
    assert_eq!(dam_state.megafloods.len(), 1);
    let ev = &dam_state.megafloods[0];
    assert!(ev.dam_height_m >= 200.0, "dam_height_m {}", ev.dam_height_m);
    assert!(
        (1.0e6..=3.0e7).contains(&ev.peak_discharge_m3_s),
        "peak {} m^3/s",
        ev.peak_discharge_m3_s
    );
}

#[test]
fn glacial_persistence_hysteresis_separates_dry_valleys_from_dome_fuji() {
    let n = 8u32;
    let g = grid(n, 6.371e6);
    let cells = g.cell_count();
    let mut bed = vec![-2000.0; cells];
    // Four isolated plateau cells on face 0 (spaced apart so no lateral SIA flow couples them).
    let dry_free = f0(n, 1, 1) as usize;
    let dry_existing = f0(n, 1, 5) as usize;
    let dome_free = f0(n, 5, 1) as usize;
    let dome_veneer = f0(n, 3, 3) as usize;
    let dome_existing = f0(n, 5, 5) as usize;
    let humid_free = f0(n, 6, 3) as usize;
    for &c in &[
        dry_free,
        dry_existing,
        dome_free,
        dome_veneer,
        dome_existing,
        humid_free,
    ] {
        bed[c] = 1000.0;
    }

    // All test cells are deeply cold (-30 C) so PDD melt is negligible; net balance is
    // `precip - sublimation_m_yr` (sublimation = 0.02 m w.e./yr).
    let mut temp = vec![20.0; cells];
    let mut precip = vec![0.0; cells];
    for &c in &[dry_free, dry_existing] {
        // Dry Valleys: A_net = 0.030 - 0.020 = 0.010 m w.e./yr (< A_min = 0.025).
        temp[c] = -30.0;
        precip[c] = 0.030;
    }
    for &c in &[dome_free, dome_veneer, dome_existing] {
        // Dome Fuji hysteresis band: A_net = 0.055 - 0.020 = 0.035 m w.e./yr (in [0.025, 0.15]).
        temp[c] = -30.0;
        precip[c] = 0.055;
    }
    // Humid polar cell: A_net = 0.300 - 0.020 = 0.280 m w.e./yr (> A_nuc = 0.15).
    temp[humid_free] = -30.0;
    precip[humid_free] = 0.300;

    let params = GlacierParams {
        nucleation_m_yr: 0.15,
        persistence_m_yr: 0.025,
        persistence_min_thickness_m: 1.0,
        sliding_fraction: 0.0,
        glen_rate_factor: 1e-30, // isolate pure mass-balance hysteresis from lateral creep
        ..Default::default()
    };

    let mut ice = IceSheet::new(&g);
    ice.thickness_m[dry_existing] = 50.0;
    ice.thickness_m[dome_veneer] = 0.2;
    ice.thickness_m[dome_existing] = 200.0;

    ice.step(
        &g,
        &params,
        &GlacierInputs {
            temperature_sl_c: &temp,
            seasonal_amplitude_k: &vec![2.0; cells],
            precip_m_yr: &precip,
            sea_level_m: 0.0,
        },
        &mut bed,
        1_000.0,
    )
    .unwrap();

    // Dry Valleys (< A_min): ice-free stays bare; existing ice retreats instead of persisting.
    assert_eq!(ice.thickness_m[dry_free], 0.0);
    assert!(
        ice.thickness_m[dry_existing] < 40.0,
        "existing ice below A_min should thin, got {} m",
        ice.thickness_m[dry_existing]
    );
    // Dome Fuji band ([A_min, A_nuc)): ice-free stays bare, thin veneer does not lock into
    // persistence, while established ice sheet (>= 1 m) persists and thickens!
    assert_eq!(ice.thickness_m[dome_free], 0.0);
    assert!(
        (ice.thickness_m[dome_veneer] - 0.2).abs() < 1e-9,
        "sub-threshold veneer must not accumulate in hysteresis band: {} m",
        ice.thickness_m[dome_veneer]
    );
    assert!(
        ice.thickness_m[dome_existing] > 230.0,
        "established ice sheet above A_min must persist and grow: {} m",
        ice.thickness_m[dome_existing]
    );
    // Humid cell (>= A_nuc): nucleates from bare rock and grows past persistence thickness.
    assert!(
        ice.thickness_m[humid_free] > 250.0,
        "humid cell above A_nuc must nucleate: {} m",
        ice.thickness_m[humid_free]
    );

    // Validation rejects invalid threshold orderings and negative bounds.
    let bad_glacier = GlacierParams {
        persistence_m_yr: DEFAULT_NUCLEATION_M_YR + 0.05,
        ..Default::default()
    };
    assert!(bad_glacier.validate().is_err());
    let bad_flood = MegafloodParams {
        min_outburst_dam_m: -1.0,
        ..Default::default()
    };
    assert!(bad_flood.validate().is_err());
    let bad_vol = MegafloodParams {
        min_outburst_volume_m3: -10.0,
        ..Default::default()
    };
    assert!(bad_vol.validate().is_err());
}
