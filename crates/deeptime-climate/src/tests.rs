// SPDX-License-Identifier: MPL-2.0
//! Fast unit and gate tests (N = 8 / 16).

use crate::PlanetClimate;
use crate::carbon::{
    CarbonFluxes, CarbonReservoir, CarbonStepConfig, WeatheringClimate, WeatheringLaw, ZonalEbm,
    ZonalEbmParams, implicit_carbon_step, smooth_min,
};
use crate::circulation::{CirculationParams, ZonalWindProfile, hadley_extent};
use crate::ebm::{EbmForcing, EbmOperators, EbmParams, EbmState, EbmSurface, run_year};
use crate::koppen::{KoppenClass, classify, summer_months};
use crate::ocean::{
    DeepOcean, GyreParams, OceanBasins, WalinInputs, WalinParams, apply_overturning_heat,
    stommel_gyres, transport_between, walin_overturning, wind_stress,
};
use crate::orbit::{
    InsolationCalendar, MilankovitchSeries, OrbitalElements, StellarOrbit, daily_mean_insolation,
    solve_kepler,
};
use crate::satellite::{ReflectanceTable, SatelliteInputs, render_composite};
use crate::topography_sweep::{
    SweepInputs, SweepParams, moist_adiabatic_lapse_rate, run_topography_sweep,
};
use deeptime_kernel::mesh::{CubedSphere, lat_lon, sub3};
use deeptime_kernel::solver::{
    PreconditionerKind, SolverConfig, cell_net_outflow, solve_basin_neumann,
};
use deeptime_model::ErrorCode;
use std::f64::consts::PI;

const R_EARTH: f64 = 6.371e6;

fn mesh(n: u32) -> CubedSphere {
    CubedSphere::new(n, R_EARTH).unwrap()
}

fn latlon_deg(m: &CubedSphere, c: usize) -> (f64, f64) {
    let (la, lo) = lat_lon(m.pos[c]);
    (la.to_degrees(), lo.to_degrees())
}

// ---------------------------------------------------------------- orbit

#[test]
fn orbit_present_elements_kepler_and_insolation_identity() {
    let s = MilankovitchSeries::la2004_dominant_lines();
    let el = s.elements_at(0.0);
    assert!((el.eccentricity - 0.0167).abs() < 1e-9, "{el:?}");
    assert!((el.obliquity_rad.to_degrees() - 23.44).abs() < 1e-9);
    assert!((el.perihelion_longitude_rad.to_degrees() - 283.0).abs() < 1e-9);
    for k in 0..400 {
        let e = s.elements_at(-5_000.0 * k as f64);
        assert!((0.0..0.07).contains(&e.eccentricity));
        let o = e.obliquity_rad.to_degrees();
        assert!((21.5..25.0).contains(&o), "obliquity {o}");
    }
    for &e in &[0.0, 0.3, 0.9] {
        for k in 0..16 {
            let m = k as f64 * 0.41;
            let ea = solve_kepler(m, e).unwrap();
            assert!((ea - e * ea.sin() - m.rem_euclid(2.0 * PI)).abs() < 1e-12);
        }
    }
    // Global annual mean <Q> = S_a / (4 sqrt(1 - e^2)) (Berger 1978).
    let orbit = StellarOrbit::earth_present();
    for &e in &[0.0167, 0.06] {
        let el = OrbitalElements {
            eccentricity: e,
            ..OrbitalElements::earth_present()
        };
        let cal = InsolationCalendar::new(&orbit, &el, 1200).unwrap();
        let nb = 400;
        let mut mean = 0.0;
        for b in 0..nb {
            let x = -1.0 + (b as f64 + 0.5) * 2.0 / nb as f64;
            mean += cal.annual_mean(x.asin()) / nb as f64;
        }
        let exact = orbit.flux_at_a() / (4.0 * (1.0 - e * e).sqrt());
        assert!(
            (mean / exact - 1.0).abs() < 2e-4,
            "e={e}: {mean} vs {exact}"
        );
    }
    // Polar night and polar day.
    assert_eq!(daily_mean_insolation(1361.0, 85f64.to_radians(), -0.4), 0.0);
    let pd = daily_mean_insolation(1361.0, 85f64.to_radians(), 0.4);
    assert!((pd - 1361.0 * (85f64.to_radians().sin() * 0.4f64.sin())).abs() < 1e-9);
}

// ---------------------------------------------------------------- circulation

#[test]
fn rossby_scaled_belts_and_wind_streamfunction_sign() {
    let earth = PlanetClimate::earthlike();
    let phi = hadley_extent(&earth, R_EARTH, 288.0, 1.0 / 3.0).to_degrees();
    assert!((24.0..30.0).contains(&phi), "Hadley extent {phi}");
    let venus = PlanetClimate {
        omega_rad_s: 2.99e-7,
        ..earth
    };
    assert_eq!(hadley_extent(&venus, R_EARTH, 288.0, 1.0 / 3.0), PI / 2.0);
    let prof = ZonalWindProfile::new(phi.to_radians(), &CirculationParams::earthlike()).unwrap();
    assert_eq!(prof.band_amplitude_m_s.len(), 3);
    assert!(prof.u(15f64.to_radians()) < 0.0); // trades
    assert!(prof.u(45f64.to_radians()) > 0.0); // westerlies
    assert!(prof.u(-45f64.to_radians()) > 0.0);
    assert!(prof.u(75f64.to_radians()) < 0.0); // polar easterlies
    let m = mesh(8);
    let psi = prof.vertex_streamfunction(&m);
    let q = deeptime_kernel::solver::edge_fluxes_from_streamfunction(&m, &psi).unwrap();
    // Non-divergent: every cell's net outflow telescopes to zero.
    let net = cell_net_outflow(&m, &q).unwrap();
    let qmax = q.iter().fold(0.0f64, |a, v| a.max(v.abs()));
    assert!(net.iter().all(|v| v.abs() < 1e-9 * qmax));
    // Flux crosses east-west edges in the wind direction.
    let mut checked = 0;
    for (e, edge) in m.edges.iter().enumerate() {
        let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
        let d = sub3(m.pos[b], m.pos[a]);
        let east = deeptime_kernel::mesh::dot3(d, m.east[a]);
        let north = deeptime_kernel::mesh::dot3(d, m.north[a]);
        let lat = 0.5 * (lat_lon(m.pos[a]).0 + lat_lon(m.pos[b]).0);
        let u = prof.u(lat);
        if east.abs() > 3.0 * north.abs() && u.abs() > 2.0 {
            assert_eq!(q[e].signum(), (u * east).signum(), "edge {e} at lat {lat}");
            checked += 1;
        }
    }
    assert!(checked > 50);
}

// ---------------------------------------------------------------- ocean

/// Land everywhere except basin A (lon -95..-20), basin B (lon 20..95), |lat| < 60; with
/// `strait` an equatorial channel |lon| <= 20, |lat| < 16 joins them.
fn two_basin_sea(m: &CubedSphere, strait: bool) -> (Vec<f64>, Vec<bool>, Vec<bool>) {
    let n = m.cell_count();
    let mut sea = vec![0.0; n];
    let mut in_a = vec![false; n];
    let mut in_b = vec![false; n];
    for c in 0..n {
        let (la, lo) = latlon_deg(m, c);
        if la.abs() < 60.0 {
            if (-95.0..-20.0).contains(&lo) {
                sea[c] = 1.0;
                in_a[c] = true;
            } else if lo > 20.0 && lo < 95.0 {
                sea[c] = 1.0;
                in_b[c] = true;
            } else if strait && lo.abs() <= 20.0 && la.abs() < 16.0 {
                sea[c] = 1.0;
            }
        }
    }
    (sea, in_a, in_b)
}

#[test]
fn two_basin_strait_opening_per_basin_closure_and_heat() {
    let m = mesh(8);
    let n = m.cell_count();
    let walin = WalinParams::earthlike();
    let (sea, in_a, in_b) = two_basin_sea(&m, false);
    let ocean = OceanBasins::from_sea_fraction(&m, &sea, 0.5).unwrap();
    assert_eq!(ocean.count(), 2, "two disconnected basins");
    // Cooling only at the poleward end of basin A drives sinking there.
    let loss: Vec<f64> = (0..n)
        .map(|c| {
            if in_a[c] && latlon_deg(&m, c).0 > 35.0 {
                150.0
            } else {
                0.0
            }
        })
        .collect();
    let t_slab: Vec<f64> = (0..n)
        .map(|c| if in_b[c] { 296.0 } else { 280.0 })
        .collect();
    let zero = vec![0.0; n];
    let inputs = WalinInputs {
        sea_frac: &sea,
        heat_loss_w_m2: &loss,
        ice_cover: &zero,
        t_slab_k: &t_slab,
        t_deep_k: 275.0,
    };
    let closed = walin_overturning(&m, &ocean, &inputs, &walin).unwrap();
    let psi_a = closed.basin_overturning_m3_s
        [ocean.basins.basin_of[in_a.iter().position(|&x| x).unwrap()] as usize];
    assert!(psi_a > 1e6, "basin A sinks {psi_a} m^3/s");
    // Each basin is individually compatible: zero net source within the basin.
    for members in &ocean.basins.cells {
        let net: f64 = members
            .iter()
            .map(|&c| closed.upwell_m3_s[c as usize] - closed.sink_m3_s[c as usize])
            .sum();
        assert!(net.abs() <= 1e-12 * psi_a, "basin net source {net}");
    }
    assert!(
        (0..n)
            .filter(|&c| in_b[c])
            .all(|c| closed.upwell_m3_s[c] == 0.0)
    );
    assert_eq!(transport_between(&m, &closed.edge_flux_m3_s, &in_b), 0.0);
    // A global-only closure (upwelling spread over both basins) is rejected per basin.
    let wet_area: f64 = (0..n).filter(|&c| sea[c] > 0.0).map(|c| m.area_m2[c]).sum();
    let global: Vec<f64> = (0..n)
        .map(|c| {
            if sea[c] > 0.0 {
                psi_a * m.area_m2[c] / wet_area - closed.sink_m3_s[c]
            } else {
                0.0
            }
        })
        .collect();
    let cond: Vec<f64> = sea
        .iter()
        .map(|&s| if s > 0.0 { 1.0 } else { 0.0 })
        .collect();
    let cfg = SolverConfig::new("test", PreconditionerKind::Jacobi);
    let err = solve_basin_neumann(&m, &ocean.basins, &global, &cond, &cfg).unwrap_err();
    assert_eq!(err.code, ErrorCode::ConservationViolation);
    // Closed basins conserve heat and exchange nothing.
    let rc = crate::RHO_SEAWATER * crate::CP_SEAWATER;
    let heat = |t: &[f64], cells: &[bool]| -> f64 {
        (0..n)
            .filter(|&c| cells[c])
            .map(|c| rc * m.area_m2[c] * sea[c] * 60.0 * t[c])
            .sum()
    };
    let all: Vec<bool> = sea.iter().map(|&s| s > 0.0).collect();
    let mut deep = DeepOcean::new(275.0, 1e24).unwrap();
    let mut t = t_slab.clone();
    let before = heat(&t, &all) + deep.enthalpy_j;
    let hb_before = heat(&t, &in_b);
    apply_overturning_heat(&m, &closed, &sea, 60.0, &mut t, &mut deep, 30.0 * 86_400.0).unwrap();
    let after = heat(&t, &all) + deep.enthalpy_j;
    assert!((after - before).abs() <= 1e-13 * before);
    assert_eq!(heat(&t, &in_b), hb_before, "closed basin B untouched");

    // Open the strait: one merged basin, through-strait exchange.
    let (sea2, _, _) = two_basin_sea(&m, true);
    let ocean2 = OceanBasins::from_sea_fraction(&m, &sea2, 0.5).unwrap();
    assert_eq!(ocean2.count(), 1, "strait merges the basins");
    let inputs2 = WalinInputs {
        sea_frac: &sea2,
        ..inputs
    };
    let open = walin_overturning(&m, &ocean2, &inputs2, &walin).unwrap();
    let net: f64 = (0..n)
        .map(|c| open.upwell_m3_s[c] - open.sink_m3_s[c])
        .sum();
    assert!(net.abs() <= 1e-12 * psi_a);
    let through = transport_between(&m, &open.edge_flux_m3_s, &in_b);
    let upwell_b: f64 = (0..n)
        .filter(|&c| in_b[c])
        .map(|c| open.upwell_m3_s[c])
        .sum();
    assert!(upwell_b > 0.0);
    assert!(
        (through - upwell_b).abs() <= 1e-6 * psi_a,
        "basin B exports its upwelling through the strait: {through} vs {upwell_b}"
    );
    let all2: Vec<bool> = sea2.iter().map(|&s| s > 0.0).collect();
    let heat2 = |t: &[f64], cells: &[bool]| -> f64 {
        (0..n)
            .filter(|&c| cells[c])
            .map(|c| rc * m.area_m2[c] * sea2[c] * 60.0 * t[c])
            .sum()
    };
    let mut deep2 = DeepOcean::new(275.0, 1e24).unwrap();
    let mut t2 = t_slab.clone();
    let before2 = heat2(&t2, &all2) + deep2.enthalpy_j;
    let hb2 = heat2(&t2, &in_b);
    apply_overturning_heat(&m, &open, &sea2, 60.0, &mut t2, &mut deep2, 30.0 * 86_400.0).unwrap();
    let after2 = heat2(&t2, &all2) + deep2.enthalpy_j;
    assert!((after2 - before2).abs() <= 1e-13 * before2);
    assert!(heat2(&t2, &in_b) < hb2, "warm basin B now exports heat");

    // Full EBM years on both shorelines close the energy identity.
    let planet = PlanetClimate::earthlike();
    let mut p = EbmParams::earthlike();
    p.steps_per_month = 1;
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        12,
    )
    .unwrap();
    let surface = EbmSurface::uniform(&m, 0.2);
    for s in [&sea, &sea2] {
        let land: Vec<f64> = s.iter().map(|x| 1.0 - x).collect();
        let mut st =
            EbmState::uniform(&m, land, 285.0, DeepOcean::new(276.0, 1e24).unwrap()).unwrap();
        let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
        assert!(ops.gyre.edge_flux_m3_s.iter().zip(&m.edges).all(|(q, e)| {
            *q == 0.0 || (s[e.cells[0] as usize] > 0.0 && s[e.cells[1] as usize] > 0.0)
        }));
        let forcing = EbmForcing {
            calendar: &cal,
            pco2_ppm: 280.0,
            year_s: crate::SECONDS_PER_YEAR,
        };
        let clim = run_year(&m, &planet, &p, &surface, &ops, &mut st, &forcing).unwrap();
        assert!(clim.ledger.rel_error < 1e-12, "{:?}", clim.ledger);
    }
}

#[test]
fn stommel_gyre_is_westward_intensified_and_coast_tight() {
    let m = mesh(16);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let sea: Vec<f64> = (0..n)
        .map(|c| {
            let (la, lo) = latlon_deg(&m, c);
            if (8.0..52.0).contains(&la) && (-75.0..-5.0).contains(&lo) {
                1.0
            } else {
                0.0
            }
        })
        .collect();
    let ocean = OceanBasins::from_sea_fraction(&m, &sea, 0.5).unwrap();
    assert_eq!(ocean.count(), 1);
    let prof = ZonalWindProfile::new(
        hadley_extent(&planet, R_EARTH, 288.0, 1.0 / 3.0),
        &CirculationParams::earthlike(),
    )
    .unwrap();
    let tau = wind_stress(&m, &planet, &prof.cell_winds(&m), 288.0, 3.0).unwrap();
    let g = stommel_gyres(&m, &planet, &ocean, &tau, &GyreParams::earthlike()).unwrap();
    assert!(g.interior_vertices > 20);
    // Coasts are impermeable and every cell's transport telescopes to zero.
    for (e, edge) in m.edges.iter().enumerate() {
        if sea[edge.cells[0] as usize] == 0.0 || sea[edge.cells[1] as usize] == 0.0 {
            assert_eq!(g.edge_flux_m3_s[e], 0.0);
        }
    }
    let net = cell_net_outflow(&m, &g.edge_flux_m3_s).unwrap();
    let qmax = g.edge_flux_m3_s.iter().fold(0.0f64, |a, v| a.max(v.abs()));
    assert!(net.iter().all(|v| v.abs() < 1e-9 * qmax));
    // Subtropical gyre: anticyclonic (chi = -psi > 0), maximum hugging the western coast.
    let (mut best, mut best_v) = (0.0f64, 0usize);
    for (v, &p) in g.psi_vertex_m3_s.iter().enumerate() {
        if -p > best {
            best = -p;
            best_v = v;
        }
    }
    let lon_max = lat_lon(m.vertices[best_v]).1.to_degrees();
    assert!(best > 1e6, "gyre transport {best} m^3/s");
    assert!(
        lon_max < -50.0,
        "gyre maximum at lon {lon_max} is not westward intensified"
    );
}

// ---------------------------------------------------------------- EBM

#[test]
fn moving_shoreline_conserves_tile_enthalpy() {
    let m = mesh(8);
    let n = m.cell_count();
    let p = EbmParams::earthlike();
    let land: Vec<f64> = (0..n).map(|c| ((c * 7) % 11) as f64 / 10.0).collect();
    let mut st = EbmState::uniform(&m, land, 280.0, DeepOcean::new(275.5, 3e24).unwrap()).unwrap();
    for c in 0..n {
        st.t_land_k[c] = 250.0 + 40.0 * (c as f64 * 0.37).sin().abs();
        st.t_ocean_air_k[c] = 255.0 + 30.0 * (c as f64 * 0.11).cos().abs();
        st.t_slab_k[c] = 271.35 + 25.0 * (c as f64 * 0.23).sin().abs();
        st.sea_ice_m[c] = if c % 5 == 0 { 1.3 } else { 0.0 };
    }
    let e0 = st.total_enthalpy(&m, &p);
    for k in 0..6 {
        let new: Vec<f64> = (0..n)
            .map(|c| (((c * 7 + 3 * k + 1) % 11) as f64 / 10.0).min(1.0))
            .collect();
        let rep = st.shift_shoreline(&m, &p, &new).unwrap();
        assert!(rep.cells_changed > 0);
        let e = st.total_enthalpy(&m, &p);
        assert!(
            ((e - e0) / e0).abs() < 1e-11,
            "shift {k}: relative enthalpy drift {:e}",
            (e - e0) / e0
        );
        assert!(
            st.t_land_k
                .iter()
                .chain(&st.t_slab_k)
                .all(|t| t.is_finite())
        );
    }
}

#[test]
fn seasonal_ebm_energy_identity_and_climate_shape() {
    let m = mesh(8);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let mut p = EbmParams::earthlike();
    p.steps_per_month = 2;
    // One mid-latitude continent in an ocean planet.
    let land: Vec<f64> = (0..n)
        .map(|c| {
            let (la, lo) = latlon_deg(&m, c);
            if (10.0..70.0).contains(&la) && (0.0..80.0).contains(&lo) {
                1.0
            } else {
                0.0
            }
        })
        .collect();
    let mut st = EbmState::uniform(
        &m,
        land.clone(),
        288.0,
        DeepOcean::new(277.0, 1e24).unwrap(),
    )
    .unwrap();
    for c in 0..n {
        let t0 = 302.0 - 45.0 * lat_lon(m.pos[c]).0.sin().powi(2);
        st.t_land_k[c] = t0;
        st.t_ocean_air_k[c] = t0;
        st.t_slab_k[c] = t0.max(p.freezing_k);
    }
    let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        24,
    )
    .unwrap();
    let surface = EbmSurface::uniform(&m, 0.2);
    let forcing = EbmForcing {
        calendar: &cal,
        pco2_ppm: 280.0,
        year_s: crate::SECONDS_PER_YEAR,
    };
    let mut clim = None;
    for _ in 0..3 {
        let c = run_year(&m, &planet, &p, &surface, &ops, &mut st, &forcing).unwrap();
        assert!(c.ledger.rel_error < 1e-12, "{:?}", c.ledger);
        clim = Some(c);
    }
    let clim = clim.unwrap();
    let band = |lo: f64, hi: f64| -> f64 {
        let cells: Vec<usize> = (0..n)
            .filter(|&c| (lo..hi).contains(&latlon_deg(&m, c).0.abs()))
            .collect();
        cells.iter().map(|&c| clim.annual_t_air_k[c]).sum::<f64>() / cells.len() as f64
    };
    assert!(
        band(0.0, 20.0) > band(60.0, 90.0) + 20.0,
        "equator-pole contrast {} vs {}",
        band(0.0, 20.0),
        band(60.0, 90.0)
    );
    assert!((240.0..310.0).contains(&clim.global_mean_t_k));
    // Continental seasonality: northern land warmer in months 2..4 than 8..10.
    let land_cells: Vec<usize> = (0..n).filter(|&c| land[c] == 1.0).collect();
    let mean = |mo: usize| -> f64 {
        land_cells
            .iter()
            .map(|&c| clim.monthly_t_air_k[mo][c])
            .sum::<f64>()
            / land_cells.len() as f64
    };
    assert!(
        mean(3) > mean(9) + 10.0,
        "summer {} winter {}",
        mean(3),
        mean(9)
    );
}

// ---------------------------------------------------------------- carbon

fn zonal_climate(cloud: f64) -> (ZonalEbm, CarbonReservoir) {
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        48,
    )
    .unwrap();
    let bands = 24;
    let mut params = ZonalEbmParams::earthlike();
    params.snowball_cloud_w_m2 = cloud;
    let z = ZonalEbm::new(
        params,
        WeatheringLaw::earthlike(),
        &cal,
        R_EARTH,
        vec![0.3; bands],
        vec![1.0; bands],
        vec![1e-4; bands],
        2700.0,
    )
    .unwrap();
    (z, CarbonReservoir::earthlike())
}

const F_V0: f64 = 6.65e12;

#[test]
fn implicit_carbon_temperate_equilibrium_closes_ledger() {
    let (mut z, res) = zonal_climate(0.0);
    let warm = z.uniform_state(288.0);
    z.calibrate_kinetics(280.0, &warm, F_V0).unwrap();
    let fluxes = CarbonFluxes {
        ridge_mol_yr: 0.8 * F_V0,
        arc_mol_yr: 0.2 * F_V0,
        ..Default::default()
    };
    let cfg = CarbonStepConfig::default();
    let mut p = 1000.0;
    let mut m = res.inventory_mol(p);
    let mut st = z.equilibrate(p, &warm).unwrap();
    for _ in 0..4 {
        let r = implicit_carbon_step(&res, &z, &st, m, &fluxes, 1e6, &cfg).unwrap();
        for e in &r.ledger {
            assert!(e.rel_residual < 1e-9, "{e:?}");
            let lhs = e.inventory_after_mol - e.inventory_before_mol;
            let rhs = e.dt_yr * (e.degassing_mol_yr - e.organic_net_mol_yr - e.silicate_mol_yr);
            assert!((lhs - rhs).abs() <= 1e-9 * e.inventory_before_mol.abs());
        }
        assert!(!r.frozen);
        assert!(r.pco2_ppm < p, "CO2 draws down toward balance");
        p = r.pco2_ppm;
        m = r.inventory_mol;
        st = r.state;
    }
    assert!((p / 280.0 - 1.0).abs() < 0.01, "equilibrium pCO2 {p}");
    // Inventory inversion round-trips.
    assert!((res.pco2_from_inventory(m).unwrap() / p - 1.0).abs() < 1e-12);
}

#[test]
fn snowball_builds_co2_without_weathering_until_deglaciation() {
    assert_eq!(smooth_min(0.0, 5.0, 4.0), 0.0);
    assert_eq!(smooth_min(5.0, 0.0, 4.0), 0.0);
    let (mut z, res) = zonal_climate(10.0);
    let warm = z.uniform_state(288.0);
    z.calibrate_kinetics(280.0, &warm, F_V0).unwrap();
    let fluxes = CarbonFluxes {
        ridge_mol_yr: F_V0,
        ..Default::default()
    };
    let cfg = CarbonStepConfig::default();
    let mut p = 100.0;
    let mut m = res.inventory_mol(p);
    let mut st = z.equilibrate(p, &z.uniform_state(220.0)).unwrap();
    assert!(z.is_frozen(&st), "cold start is a snowball");
    let dt = 5e5;
    let mut thawed_at = None;
    let mut frozen_steps = 0;
    for step in 0..40 {
        let r = implicit_carbon_step(&res, &z, &st, m, &fluxes, dt, &cfg).unwrap();
        for e in &r.ledger {
            assert!(e.rel_residual < 1e-9, "{e:?}");
            assert!(e.silicate_mol_yr.is_finite() && e.pco2_after_ppm.is_finite());
            if e.frozen {
                assert_eq!(e.silicate_mol_yr, 0.0, "a snowball weathers nothing");
            }
        }
        if r.frozen {
            frozen_steps += 1;
            // Pure volcanic accumulation: dM = dt F_v exactly.
            assert!((r.inventory_mol - m - dt * F_V0).abs() <= 1e-9 * r.inventory_mol);
            assert!(r.pco2_ppm > p, "CO2 rises during the snowball");
        } else if thawed_at.is_none() {
            thawed_at = Some((step, r.pco2_ppm, r.ledger.len()));
        }
        p = r.pco2_ppm;
        m = r.inventory_mol;
        st = r.state;
        if let Some((s0, _, _)) = thawed_at
            && step >= s0 + 3
        {
            break;
        }
    }
    let (_, p_escape, entries) = thawed_at.expect("deglaciation happens");
    assert!(frozen_steps >= 2, "snowball lasted {frozen_steps} steps");
    assert!(p_escape > 1e3, "escape pCO2 {p_escape}");
    assert!(entries >= 1);
    assert!(!z.is_frozen(&st));
    assert!(p < p_escape, "weathering draws CO2 down after deglaciation");
}

// ---------------------------------------------------------------- per-step sweep

#[test]
fn moist_lapse_rate_limits() {
    let g = 9.81;
    let warm = moist_adiabatic_lapse_rate(300.0, 1e5, g).unwrap();
    let cold = moist_adiabatic_lapse_rate(240.0, 1e5, g).unwrap();
    assert!((3.0e-3..4.5e-3).contains(&warm), "{warm}");
    assert!(cold > 8.5e-3 && cold <= g / crate::CP_AIR, "{cold}");
}

#[test]
fn orographic_rain_shadow_on_earthlike_westerly_cordillera() {
    let m = mesh(16);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let ridge_lon = 15.0;
    // Mid-latitude continent with a north-south cordillera across the westerlies.
    let mut land = vec![0.0; n];
    let mut elev = vec![-4000.0; n];
    for c in 0..n {
        let (la, lo) = latlon_deg(&m, c);
        if (20.0..70.0).contains(&la) && (-10.0..70.0).contains(&lo) {
            land[c] = 1.0;
            elev[c] = 300.0 + 3500.0 * (-((lo - ridge_lon) / 7.0).powi(2)).exp();
        }
    }
    let prof = ZonalWindProfile::new(
        hadley_extent(&planet, R_EARTH, 288.0, 1.0 / 3.0),
        &CirculationParams::earthlike(),
    )
    .unwrap();
    let winds = prof.cell_winds(&m);
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        48,
    )
    .unwrap();
    let t_air: Vec<f64> = (0..n)
        .map(|c| 300.0 - 45.0 * lat_lon(m.pos[c]).0.sin().powi(2))
        .collect();
    let monthly_t: Vec<Vec<f64>> = vec![t_air.clone(); 12];
    let monthly_q: Vec<Vec<f64>> = (0..12)
        .map(|mo| {
            (0..n)
                .map(|c| cal.monthly_mean(mo, lat_lon(m.pos[c]).0))
                .collect()
        })
        .collect();
    let monthly_w = vec![winds; 12];
    let albedo: Vec<f64> = land
        .iter()
        .map(|&f| if f > 0.5 { 0.2 } else { 0.06 })
        .collect();
    let relief = vec![0.0; n];
    let sweep = run_topography_sweep(
        &m,
        &planet,
        &SweepInputs {
            elevation_m: &elev,
            land_frac: &land,
            subgrid_relief_m: &relief,
            monthly_t_air_k: &monthly_t,
            monthly_sst_k: &monthly_t,
            monthly_insolation_w_m2: &monthly_q,
            monthly_wind_m_s: &monthly_w,
            surface_albedo: &albedo,
        },
        &SweepParams::earthlike(),
    )
    .unwrap();
    assert!(
        sweep.water_budget_rel_residual < 1e-6,
        "{}",
        sweep.water_budget_rel_residual
    );
    let mean_p = |lo0: f64, lo1: f64| -> f64 {
        let cells: Vec<usize> = (0..n)
            .filter(|&c| {
                let (la, lo) = latlon_deg(&m, c);
                land[c] == 1.0 && (35.0..60.0).contains(&la) && lo >= lo0 && lo < lo1
            })
            .collect();
        assert!(!cells.is_empty());
        cells
            .iter()
            .map(|&c| sweep.annual_precip_mm[c])
            .sum::<f64>()
            / cells.len() as f64
    };
    let windward = mean_p(-10.0, ridge_lon);
    let leeward = mean_p(ridge_lon + 0.5, ridge_lon + 25.0);
    assert!(
        windward > 2.0 * leeward,
        "windward {windward:.0} mm/yr vs leeward {leeward:.0} mm/yr"
    );
    // Orographic condensation happens on the windward slope.
    let oro_w: f64 = (0..n)
        .filter(|&c| {
            let (la, lo) = latlon_deg(&m, c);
            land[c] == 1.0 && (35.0..60.0).contains(&la) && lo < ridge_lon
        })
        .map(|c| sweep.monthly_orographic_kg_m2_s[0][c])
        .sum();
    assert!(oro_w > 0.0);
    // Global ocean evaporation in the Earth range (~0.8-1.6 m/yr over open ocean).
    let mut e = 0.0;
    let mut a = 0.0;
    for c in 0..n {
        if land[c] == 0.0 && lat_lon(m.pos[c]).0.abs() < 0.6 {
            e += m.area_m2[c] * sweep.monthly_evaporation_kg_m2_s[0][c];
            a += m.area_m2[c];
        }
    }
    let e_m_yr = e / a * crate::SECONDS_PER_YEAR * 1e-3;
    assert!(
        (0.6..2.5).contains(&e_m_yr),
        "ocean evaporation {e_m_yr} m/yr"
    );
    // Runoff never exceeds precipitation; the ridge crest is glaciated or near the ELA.
    assert!((0..n).all(|c| sweep.annual_runoff_mm[c] <= sweep.annual_precip_mm[c] + 1e-9));
    assert!((0..n).any(|c| land[c] == 1.0 && sweep.koppen[c] != KoppenClass::Ocean));
    // Satellite composite couples land albedo back to the EBM.
    let table = ReflectanceTable::earthlike().unwrap();
    let ice = vec![0.0; n];
    let comp = render_composite(
        &m,
        &table,
        &sweep,
        &SatelliteInputs {
            elevation_m: &elev,
            land_frac: &land,
            sea_ice_cover: &ice,
            glacier_frac: &ice,
            bio_cover: 1.0,
        },
    )
    .unwrap();
    assert!(comp.land_albedo.iter().all(|a| (0.05..0.8).contains(a)));
    let ocean_c = (0..n).find(|&c| land[c] == 0.0).unwrap();
    let [r, _, b] = comp.rgb[ocean_c];
    assert!(b > r, "open ocean renders blue");
}

#[test]
fn koppen_reference_climates() {
    let s = summer_months(0.3);
    assert_eq!(classify(&[27.0; 12], &[200.0; 12], &s), KoppenClass::Af);
    assert_eq!(classify(&[28.0; 12], &[2.0; 12], &s), KoppenClass::BWh);
    let tundra: [f64; 12] = std::array::from_fn(|i| if i < 6 { 5.0 } else { -25.0 });
    assert_eq!(classify(&tundra, &[30.0; 12], &s), KoppenClass::ET);
    let ice: [f64; 12] = [-20.0; 12];
    assert_eq!(classify(&ice, &[10.0; 12], &s), KoppenClass::EF);
    // Marine west coast: mild, wet all year, cool summer.
    let cfb: [f64; 12] = std::array::from_fn(|i| if i < 6 { 16.0 } else { 6.0 });
    assert_eq!(classify(&cfb, &[80.0; 12], &s), KoppenClass::Cfb);
    // Mediterranean: dry hot summer, wet winter.
    let csa_t: [f64; 12] = std::array::from_fn(|i| if i < 6 { 25.0 } else { 11.0 });
    let csa_p: [f64; 12] = std::array::from_fn(|i| if i < 6 { 5.0 } else { 90.0 });
    assert_eq!(classify(&csa_t, &csa_p, &s), KoppenClass::Csa);
}
