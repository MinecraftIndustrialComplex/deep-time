// SPDX-License-Identifier: MPL-2.0
//! Fast unit and gate tests (N = 8 / 16).

use crate::PlanetClimate;
use crate::carbon::{
    CarbonFluxes, CarbonReservoir, CarbonStepConfig, Ebm2dClimateState, Ebm2dWeatheringClimate,
    Ebm2dWeatheringConfig, WeatheringClimate, WeatheringLaw, ZonalEbm, ZonalEbmParams,
    implicit_carbon_step, smooth_min,
};
use crate::circulation::{CirculationParams, ZonalWindProfile, hadley_extent};
use crate::ebm::{
    EbmForcing, EbmOperators, EbmParams, EbmState, EbmSurface, HzBoundary, OlrClosure, PlanetPhase,
    classify_phase_with_olr_model, run_year,
};
use crate::koppen::{KoppenClass, classify, summer_months};
use crate::multigrid::{DofMap, Hierarchy, Pcg};
use crate::ocean::{BasinNeumann, NeumannWarmStart, advect_slab_heat};
use crate::ocean::{
    CircumpolarParams, DeepOcean, EkmanUpwellingParams, GyreParams, OceanBasins, WalinInputs,
    WalinParams, apply_overturning_heat, circumpolar_channel_transport, coastal_ekman_upwelling,
    ekman_upwelling_cooling_w_m2, godfrey_island_rule, stommel_gyres, stommel_gyres_with_acc,
    transport_between, walin_overturning, wind_stress,
};
use crate::olr::{KopparapuOlrConfig, KopparapuOlrTable, OlrModel, kopparapu_2014_seff};
use crate::orbit::{
    InsolationCalendar, MilankovitchSeries, OrbitalElements, StellarOrbit, daily_mean_insolation,
    solve_kepler,
};
use crate::satellite::{
    ReflectanceTable, SHADE_MAX, SHADE_MIN, SatelliteInputs, open_water_rgb, relief_shade,
    render_composite, srgb_oetf,
};
use crate::topography_sweep::{
    SweepInputs, SweepParams, moist_adiabatic_lapse_rate, run_topography_sweep,
};
use deeptime_kernel::mesh::{CubedSphere, dot3, lat_lon, sub3};
use deeptime_kernel::solver::{
    CsrMatrix, LinearSolver, PreconditionerKind, SolverConfig, SpdMatrix, advect_diffuse_step,
    assemble_scalar_laplacian, cell_net_outflow, solve_basin_neumann,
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
    // Relief and depth shape only the picture: doubling the relief and deepening the ocean
    // leaves both broadband albedos bit-identical.
    let relief: Vec<f64> = elev
        .iter()
        .map(|&z| if z > 0.0 { 2.0 * z } else { 3.0 * z - 500.0 })
        .collect();
    let comp2 = render_composite(
        &m,
        &table,
        &sweep,
        &SatelliteInputs {
            elevation_m: &relief,
            land_frac: &land,
            sea_ice_cover: &ice,
            glacier_frac: &ice,
            bio_cover: 1.0,
        },
    )
    .unwrap();
    assert_eq!(comp2.land_albedo, comp.land_albedo);
    assert_eq!(comp2.surface_albedo, comp.surface_albedo);
    assert_ne!(comp2.rgb, comp.rgb);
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

// ---------------------------------------------------------------- Wave 4-2 science completion

#[test]
fn kopparapu_olr_table_regimes_limits_ebm_and_d04_validation() {
    let tbl = KopparapuOlrTable::earthlike().unwrap();
    let bounds = tbl.bounds();
    assert_eq!(bounds.t_min_k, 180.0);
    assert_eq!(bounds.t_max_k, 400.0);

    // Earth clear-sky and all-sky anchors at 288.15 K, 280 ppm.
    let olr_sat = tbl.olr(288.15, 280e-6, 1.0).unwrap();
    let olr_earth = tbl.olr(288.15, 280e-6, 0.8).unwrap();
    let olr_dry = tbl.olr(288.15, 280e-6, 0.0).unwrap();
    assert!(
        (250.0..270.0).contains(&olr_sat),
        "saturated 288 K OLR {olr_sat}"
    );
    assert!(
        (258.0..278.0).contains(&olr_earth),
        "RH=0.8 288 K OLR {olr_earth}"
    );
    // Water vapor greenhouse: strictly lower OLR with higher H2O relative humidity.
    assert!(olr_dry > olr_earth && olr_earth > olr_sat);
    let kcfg = KopparapuOlrConfig::earthlike();
    let (olr_allsky, slope_allsky) = kcfg.evaluate(&tbl, 288.15, 280.0).unwrap();
    assert!(
        (230.0..248.0).contains(&olr_allsky),
        "all-sky 288 K OLR {olr_allsky}"
    );
    assert!(
        (1.0..2.8).contains(&slope_allsky),
        "288 K slope {slope_allsky}"
    );

    // Myhre 2xCO2 forcing and high-CO2 snowball forcing.
    let df_2x = tbl.co2_forcing(288.15, 560e-6, 280e-6, 0.8).unwrap();
    assert!((3.0..5.0).contains(&df_2x), "2xCO2 forcing {df_2x}");
    let df_snow_01 = tbl.co2_forcing(250.0, 0.1, 280e-6, 0.8).unwrap();
    let df_snow_1 = tbl.co2_forcing(250.0, 1.0, 280e-6, 0.8).unwrap();
    assert!(
        (28.0..48.0).contains(&df_snow_01),
        "250 K 0.1 bar forcing {df_snow_01}"
    );
    assert!(
        (65.0..95.0).contains(&df_snow_1),
        "250 K 1 bar forcing {df_snow_1}"
    );

    // Moist greenhouse flattening vs dry atmosphere.
    let t_moist = tbl
        .moist_greenhouse_temperature_k(280e-6, 1.0)
        .unwrap()
        .expect("saturated H2O enters moist greenhouse");
    assert!(
        (315.0..365.0).contains(&t_moist),
        "moist greenhouse onset {t_moist} K"
    );
    assert!(
        tbl.moist_greenhouse_temperature_k(280e-6, 0.0)
            .unwrap()
            .is_none(),
        "dry atmosphere has no H2O moist greenhouse plateau"
    );
    // Dry planet OLR keeps climbing past 1000 W/m2 at 400 K; saturated hits Simpson-Nakajima limit.
    assert!(tbl.olr(400.0, 280e-6, 0.0).unwrap() > 1100.0);
    let lim_earth = tbl.runaway_limit_w_m2(280e-6, 1.0, 9.81).unwrap();
    let lim_low_g = tbl.runaway_limit_w_m2(280e-6, 1.0, 3.71).unwrap();
    let lim_high_g = tbl.runaway_limit_w_m2(280e-6, 1.0, 18.0).unwrap();
    assert!(
        (275.0..298.0).contains(&lim_earth),
        "Simpson-Nakajima limit {lim_earth}"
    );
    assert!(lim_low_g < lim_earth && lim_earth < lim_high_g);

    // Maximum greenhouse outer limit (Kopparapu 2013).
    let max_gh = tbl.maximum_greenhouse(273.15, 1.0, 5780.0).unwrap();
    assert!(max_gh.pco2_bar >= 4.0, "max GH pCO2 {}", max_gh.pco2_bar);
    assert!(
        (0.28..0.44).contains(&max_gh.s_eff),
        "max GH S_eff {}",
        max_gh.s_eff
    );

    // Kopparapu (2014) mass-dependent HZ boundaries.
    let s_rv = kopparapu_2014_seff(HzBoundary::RecentVenus, 5780.0, 1.0).unwrap();
    let s_rg_01 = kopparapu_2014_seff(HzBoundary::RunawayGreenhouse, 5780.0, 0.1).unwrap();
    let s_rg_10 = kopparapu_2014_seff(HzBoundary::RunawayGreenhouse, 5780.0, 1.0).unwrap();
    let s_rg_50 = kopparapu_2014_seff(HzBoundary::RunawayGreenhouse, 5780.0, 5.0).unwrap();
    let s_mg = kopparapu_2014_seff(HzBoundary::MoistGreenhouse, 5780.0, 1.0).unwrap();
    let s_max = kopparapu_2014_seff(HzBoundary::MaximumGreenhouse, 5780.0, 1.0).unwrap();
    let s_em = kopparapu_2014_seff(HzBoundary::EarlyMars, 5780.0, 1.0).unwrap();
    assert!(s_rg_01 < s_rg_10 && s_rg_10 < s_rg_50);
    assert!(s_rv > s_rg_10 && s_rg_10 > s_mg && s_mg > s_max && s_max > s_em);

    // Phase classification with Kopparapu OlrModel.
    let phase_earth = classify_phase_with_olr_model(
        1.0,
        5780.0,
        288.0,
        0.1,
        240.0,
        280.0,
        &OlrClosure::earthlike(),
        &OlrModel::Kopparapu(kcfg),
        Some(&tbl),
    )
    .unwrap();
    assert_eq!(phase_earth, PlanetPhase::Temperate);
    let phase_venus = classify_phase_with_olr_model(
        1.91,
        5780.0,
        350.0,
        0.0,
        320.0,
        280.0,
        &OlrClosure::earthlike(),
        &OlrModel::Kopparapu(KopparapuOlrConfig::clear_sky_saturated()),
        Some(&tbl),
    )
    .unwrap();
    assert_eq!(phase_venus, PlanetPhase::RunawaySteam);

    // Strict D-04 validation: out-of-table inputs must fail explicitly (no silent clamping).
    for (t, pc, rh) in [
        (150.0, 280e-6, 0.8),
        (420.0, 280e-6, 0.8),
        (288.0, 1e-8, 0.8),
        (288.0, 25.0, 0.8),
        (288.0, 280e-6, -0.1),
        (288.0, 280e-6, 1.2),
        (f64::NAN, 280e-6, 0.8),
    ] {
        let err = tbl.olr(t, pc, rh).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidConfig);
    }
    assert_eq!(
        kopparapu_2014_seff(HzBoundary::RunawayGreenhouse, 2000.0, 1.0)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(
        kopparapu_2014_seff(HzBoundary::RunawayGreenhouse, 5780.0, 10.0)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );

    // Real 2D seasonal EBM driven by Kopparapu OlrModel: exact energy conservation + CO2 warming.
    let m = mesh(8);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let mut p = EbmParams::earthlike();
    p.steps_per_month = 1;
    p.olr_model = OlrModel::Kopparapu(KopparapuOlrConfig::earthlike());
    let land = vec![0.3; n];
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        12,
    )
    .unwrap();
    let surface = EbmSurface::uniform(&m, 0.2);

    let run_co2 = |ppm: f64| -> (f64, f64) {
        let mut st = EbmState::uniform(
            &m,
            land.clone(),
            285.0,
            DeepOcean::new(276.0, 1e24).unwrap(),
        )
        .unwrap();
        let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
        let forcing = EbmForcing {
            calendar: &cal,
            pco2_ppm: ppm,
            year_s: crate::SECONDS_PER_YEAR,
        };
        let mut last = None;
        for _ in 0..2 {
            let c = run_year(&m, &planet, &p, &surface, &ops, &mut st, &forcing).unwrap();
            assert!(c.ledger.rel_error < 1e-12, "{:?}", c.ledger);
            last = Some(c);
        }
        let c = last.unwrap();
        (c.global_mean_t_k, c.ledger.rel_error)
    };
    let (t_280, rel_280) = run_co2(280.0);
    let (t_2800, rel_2800) = run_co2(2800.0);
    eprintln!(
        "Kopparapu 2D EBM: 280ppm T={t_280:.2} K (rel={rel_280:.2e}), 2800ppm T={t_2800:.2} K (rel={rel_2800:.2e})"
    );
    assert!(
        t_2800 > t_280 + 1.5,
        "10x CO2 must warm Kopparapu 2D EBM: 280ppm={t_280:.2} K vs 2800ppm={t_2800:.2} K"
    );

    // Out-of-table temperature in Kopparapu 2D EBM returns an explicit error (D-04).
    let mut bad_st =
        EbmState::uniform(&m, land, 420.0, DeepOcean::new(276.0, 1e24).unwrap()).unwrap();
    let bad_ops = EbmOperators::build(&m, &planet, &p, &bad_st).unwrap();
    let err = run_year(
        &m,
        &planet,
        &p,
        &surface,
        &bad_ops,
        &mut bad_st,
        &EbmForcing {
            calendar: &cal,
            pco2_ppm: 280.0,
            year_s: crate::SECONDS_PER_YEAR,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
}

#[test]
fn la2004_full_series_present_elements_and_500kyr_spectral_peaks() {
    let s = MilankovitchSeries::la2004_dominant_lines();
    let s_json = MilankovitchSeries::la2004_table().unwrap();
    assert_eq!(s.eccentricity_modes.len(), 10);
    assert_eq!(s.obliquity_lines.len(), 10);
    assert_eq!(s.eccentricity_modes.len(), s_json.eccentricity_modes.len());
    assert_eq!(s.obliquity_lines.len(), s_json.obliquity_lines.len());

    // Exact J2000 elements and present decreasing trends on both constructors.
    for series in [&s, &s_json] {
        let el0 = series.elements_at(0.0);
        assert!((el0.eccentricity - 0.0167).abs() < 1e-9, "{el0:?}");
        assert!((el0.obliquity_rad.to_degrees() - 23.44).abs() < 1e-9);
        assert!((el0.perihelion_longitude_rad.to_degrees() - 283.0).abs() < 1e-9);
        let el_plus = series.elements_at(500.0);
        assert!(
            el_plus.eccentricity < el0.eccentricity,
            "present Earth eccentricity is decreasing"
        );
        assert!(
            el_plus.obliquity_rad < el0.obliquity_rad,
            "present Earth obliquity is decreasing"
        );
    }

    // DFT amplitude at period_kyr for a 1 kyr-sampled series.
    let dft_amp = |vals: &[f64], period_kyr: f64| -> f64 {
        let n = vals.len() as f64;
        let mean = vals.iter().sum::<f64>() / n;
        let omega = 2.0 * PI / period_kyr;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in vals.iter().enumerate() {
            let x = v - mean;
            let (si, co) = (omega * i as f64).sin_cos();
            re += x * co;
            im += x * si;
        }
        (re * re + im * im).sqrt() / n
    };

    // 500 kyr window at 1 kyr step: verify dominant peaks.
    let n500 = 500usize;
    let mut e500 = Vec::with_capacity(n500);
    let mut o500 = Vec::with_capacity(n500);
    let mut p500 = Vec::with_capacity(n500);
    for k in 0..n500 {
        let t = -1_000.0 * k as f64;
        let el = s.elements_at(t);
        e500.push(el.eccentricity);
        o500.push(el.obliquity_rad.to_degrees());
        p500.push(s.climatic_precession_at(t));
    }
    // Eccentricity: 405 kyr and ~95/99/124/131 kyr bands far above 50/70 kyr background.
    let bg_e = dft_amp(&e500, 50.0).max(dft_amp(&e500, 70.0));
    for &per in &[405.0, 131.0, 124.0, 99.0, 95.0] {
        let amp = dft_amp(&e500, per);
        assert!(
            amp > 3.5 * bg_e,
            "500 kyr eccentricity peak at {per} kyr ({amp:.5}) not well above background ({bg_e:.5})"
        );
    }
    // Obliquity: 41.0, 53.7, and 28.9 kyr (29 kyr) peaks well above 20 kyr background.
    let bg_o = dft_amp(&o500, 20.0);
    for &per in &[41.0, 53.7, 28.9] {
        let amp = dft_amp(&o500, per);
        assert!(
            amp > 5.0 * bg_o,
            "500 kyr obliquity peak at {per} kyr ({amp:.5}) not well above background ({bg_o:.5})"
        );
    }
    // Precession: 23.7, 22.4, and 19.0 kyr peaks far above 15/30 kyr background.
    let bg_p = dft_amp(&p500, 15.0).max(dft_amp(&p500, 30.0));
    for &per in &[23.7, 22.4, 19.0] {
        let amp = dft_amp(&p500, per);
        assert!(
            amp > 12.0 * bg_p,
            "500 kyr precession peak at {per} kyr ({amp:.5}) not well above background ({bg_p:.5})"
        );
    }
    // D-04: non-finite phases rejected.
    let mut bad_ep = vec![0.0; s.eccentricity_modes.len()];
    bad_ep[0] = f64::NAN;
    let ok_op = vec![0.0; s.obliquity_lines.len()];
    assert_eq!(
        s.with_phases(&bad_ep, &ok_op, 1.0).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
}

#[test]
fn ebm2d_weathering_climate_closes_carbon_ledger_and_stabilizes_co2() {
    let m = mesh(8);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let mut p = EbmParams::earthlike();
    p.steps_per_month = 1;
    p.mixed_layer_m = 30.0;
    p.olr_model = OlrModel::Kopparapu(KopparapuOlrConfig::earthlike());
    // Tropical + mid-latitude continents in a global ocean.
    let land: Vec<f64> = (0..n)
        .map(|c| {
            let (la, lo) = latlon_deg(&m, c);
            if (-35.0..55.0).contains(&la) && (-20.0..70.0).contains(&lo) {
                1.0
            } else {
                0.0
            }
        })
        .collect();
    let warm_ebm = EbmState::uniform(
        &m,
        land.clone(),
        288.0,
        DeepOcean::new(276.0, 1e24).unwrap(),
    )
    .unwrap();
    let ops = EbmOperators::build(&m, &planet, &p, &warm_ebm).unwrap();
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        12,
    )
    .unwrap();
    let surface = EbmSurface::uniform(&m, 0.2);
    let law = WeatheringLaw::earthlike();
    let cfg_2d = Ebm2dWeatheringConfig {
        max_years: 3,
        tol_k: 0.05,
        ..Ebm2dWeatheringConfig::default()
    };
    let mut clim = Ebm2dWeatheringClimate::new(
        m.clone(),
        planet,
        p,
        surface,
        ops,
        cal,
        crate::SECONDS_PER_YEAR,
        law,
        vec![1.0; n],
        vec![1e-4; n],
        vec![law.q0_m_yr; n],
        2700.0,
        cfg_2d,
    )
    .unwrap();

    let res = CarbonReservoir::earthlike();
    let warm_start = Ebm2dClimateState::from_ebm_state(warm_ebm);
    let st_ref = clim.calibrate_kinetics(280.0, &warm_start, F_V0).unwrap();
    assert!(!clim.is_frozen(&st_ref));

    // High CO2 perturbation: 2D EBM silicate weathering draws CO2 down and closes ledger < 1e-9.
    let fluxes = CarbonFluxes {
        ridge_mol_yr: 0.8 * F_V0,
        arc_mol_yr: 0.2 * F_V0,
        ..Default::default()
    };
    let step_cfg = CarbonStepConfig {
        ln_pco2_min: 100.0_f64.ln(),
        ln_pco2_max: 2_500.0_f64.ln(),
        ln_pco2_tol: 1e-10,
        closure_tol: 1e-9,
        max_root_iters: 80,
        max_branch_changes: 4,
    };
    let p_high = 1200.0;
    let m_high = res.inventory_mol(p_high);
    let st_high = clim.equilibrate(p_high, &st_ref).unwrap();
    let t_high = st_high.annual.as_ref().unwrap().global_mean_t_k;
    let r_draw =
        implicit_carbon_step(&res, &clim, &st_high, m_high, &fluxes, 1.0e6, &step_cfg).unwrap();
    assert!(!r_draw.frozen);
    for e in &r_draw.ledger {
        assert!(e.rel_residual < 1e-9, "2D ledger residual {e:?}");
        let lhs = e.inventory_after_mol - e.inventory_before_mol;
        let rhs = e.dt_yr * (e.degassing_mol_yr - e.organic_net_mol_yr - e.silicate_mol_yr);
        assert!((lhs - rhs).abs() <= 1e-9 * e.inventory_before_mol.abs());
    }
    assert!(
        r_draw.pco2_ppm < 600.0 && r_draw.pco2_ppm < p_high,
        "2D EBM silicate thermostat must draw CO2 down from {p_high}, got {}",
        r_draw.pco2_ppm
    );
    assert!(
        r_draw.global_mean_t_k < t_high,
        "drawdown must cool 2D climate: {} vs {}",
        r_draw.global_mean_t_k,
        t_high
    );

    // Doubled degassing drives higher equilibrium CO2 and warmer 2D temperature.
    let high_degas = CarbonFluxes {
        ridge_mol_yr: 1.6 * F_V0,
        arc_mol_yr: 0.4 * F_V0,
        ..Default::default()
    };
    let m_ref = res.inventory_mol(280.0);
    let r_warm =
        implicit_carbon_step(&res, &clim, &st_ref, m_ref, &high_degas, 1.0e6, &step_cfg).unwrap();
    for e in &r_warm.ledger {
        assert!(e.rel_residual < 1e-9, "2D high-degas ledger {e:?}");
    }
    assert!(
        r_warm.pco2_ppm > 350.0,
        "doubled degassing must raise pCO2 above 280 ppm, got {}",
        r_warm.pco2_ppm
    );
    assert!(
        r_warm.global_mean_t_k > st_ref.annual.as_ref().unwrap().global_mean_t_k,
        "doubled degassing must warm the 2D EBM"
    );
    eprintln!(
        "2D EBM WeatheringClimate: ref(280ppm) T={:.2} K, high(1200ppm) T={t_high:.2} K -> \
         drawdown pCO2={:.1} ppm T={:.2} K (max_res={:.2e}); 2x degas pCO2={:.1} ppm T={:.2} K (max_res={:.2e})",
        st_ref.annual.as_ref().unwrap().global_mean_t_k,
        r_draw.pco2_ppm,
        r_draw.global_mean_t_k,
        r_draw
            .ledger
            .iter()
            .map(|e| e.rel_residual)
            .fold(0.0f64, f64::max),
        r_warm.pco2_ppm,
        r_warm.global_mean_t_k,
        r_warm
            .ledger
            .iter()
            .map(|e| e.rel_residual)
            .fold(0.0f64, f64::max),
    );

    // Frozen snowball state has zero weathering on the 2D seam.
    let cold_ebm =
        EbmState::uniform(&m, land, 220.0, DeepOcean::new(270.0, 1e24).unwrap()).unwrap();
    let cold_st = Ebm2dClimateState::from_ebm_state(cold_ebm);
    assert!(clim.is_frozen(&cold_st));
}

#[test]
fn ekman_coastal_upwelling_and_acc_drake_passage_island_rule() {
    let m = mesh(16);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();

    // Part A: Ekman coastal upwelling on eastern vs western basin boundaries in NH and SH.
    let sea_basin: Vec<f64> = (0..n)
        .map(|c| {
            let (la, lo) = latlon_deg(&m, c);
            if (-45.0..45.0).contains(&la) && (-65.0..-5.0).contains(&lo) {
                1.0
            } else {
                0.0
            }
        })
        .collect();
    let ocean_b = OceanBasins::from_sea_fraction(&m, &sea_basin, 0.5).unwrap();
    // Equatorward alongshore wind stress (0.10 Pa): southward in NH, northward in SH.
    let tau_eq: Vec<[f64; 3]> = (0..n)
        .map(|c| {
            let la = latlon_deg(&m, c).0;
            let v_n = if la >= 0.0 { -0.10 } else { 0.10 };
            m.tangent_to_3d(c, [0.0, v_n])
        })
        .collect();
    let ek_params = EkmanUpwellingParams::earthlike();
    let ek = coastal_ekman_upwelling(&m, &planet, &ocean_b, &tau_eq, &ek_params).unwrap();

    let mean_w = |pred: &dyn Fn(usize) -> bool| -> (f64, usize) {
        let cells: Vec<usize> = (0..n).filter(|&c| pred(c)).collect();
        let s: f64 = cells.iter().map(|&c| ek.w_ekman_m_s[c]).sum();
        (s / cells.len().max(1) as f64, cells.len())
    };
    let (w_east_nh, n_enh) =
        mean_w(&|c| ek.is_eastern_boundary[c] && (12.0..38.0).contains(&latlon_deg(&m, c).0));
    let (w_east_sh, n_esh) =
        mean_w(&|c| ek.is_eastern_boundary[c] && (-38.0..-12.0).contains(&latlon_deg(&m, c).0));
    let (w_west_nh, n_wnh) = mean_w(&|c| {
        ek.is_coastal[c]
            && !ek.is_eastern_boundary[c]
            && (12.0..38.0).contains(&latlon_deg(&m, c).0)
            && latlon_deg(&m, c).1 < -50.0
    });
    assert!(n_enh > 0 && n_esh > 0 && n_wnh > 0);
    assert!(
        w_east_nh > 0.0 && w_east_sh > 0.0,
        "equatorward winds must drive eastern-boundary upwelling in both hemispheres: NH={w_east_nh:e}, SH={w_east_sh:e}"
    );
    assert!(
        w_west_nh < 0.0,
        "equatorward winds on NH western boundary must downwell: {w_west_nh:e}"
    );
    // Reversing wind stress flips coastal w_ekman sign identically.
    let tau_rev: Vec<[f64; 3]> = tau_eq.iter().map(|t| [-t[0], -t[1], -t[2]]).collect();
    let ek_rev = coastal_ekman_upwelling(&m, &planet, &ocean_b, &tau_rev, &ek_params).unwrap();
    for c in 0..n {
        assert!((ek.w_ekman_m_s[c] + ek_rev.w_ekman_m_s[c]).abs() < 1e-18);
    }
    // Cooling heat sink is strictly non-positive and active on upwelling coasts.
    let t_slab = vec![295.0; n];
    let cool = ekman_upwelling_cooling_w_m2(&m, &ek, &t_slab, 276.0, &ek_params).unwrap();
    assert!(cool.iter().all(|&q| q <= 0.0));
    assert!(
        (0..n)
            .filter(|&c| ek.is_eastern_boundary[c] && latlon_deg(&m, c).0.abs() > 12.0)
            .any(|c| cool[c] < -1.0)
    );
    // D-04 check on invalid rho_0.
    let mut bad_ek = ek_params;
    bad_ek.rho_0 = -10.0;
    assert_eq!(
        coastal_ekman_upwelling(&m, &planet, &ocean_b, &tau_eq, &bad_ek)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );

    // Part B: Drake Passage open vs closed -> ACC transport & Godfrey's Island Rule.
    let make_southern_world = |drake_open: bool| -> Vec<f64> {
        (0..n)
            .map(|c| {
                let (la, lo) = latlon_deg(&m, c);
                let antarctica = la < -65.0;
                let americas =
                    (-80.0..-45.0).contains(&lo) && la > if drake_open { -50.0 } else { -70.0 };
                let australia = (-38.0..-14.0).contains(&la) && (112.0..152.0).contains(&lo);
                if antarctica || americas || australia {
                    0.0
                } else {
                    1.0
                }
            })
            .collect()
    };
    let prof = ZonalWindProfile::new(
        hadley_extent(&planet, R_EARTH, 288.0, 1.0 / 3.0),
        &CirculationParams::earthlike(),
    )
    .unwrap();
    let tau_zonal = wind_stress(&m, &planet, &prof.cell_winds(&m), 288.0, 3.0).unwrap();
    let circ_params = CircumpolarParams::earthlike();

    let sea_open = make_southern_world(true);
    let ocean_open = OceanBasins::from_sea_fraction(&m, &sea_open, 0.5).unwrap();
    let acc_open =
        circumpolar_channel_transport(&m, &planet, &ocean_open, &tau_zonal, &circ_params).unwrap();
    let sh_passage = acc_open
        .passages
        .iter()
        .find(|p| p.mean_lat_rad < -30.0_f64.to_radians())
        .expect("open Drake Passage must produce a Southern Ocean circumpolar passage");
    let acc_sv = sh_passage.transport_m3_s / 1e6;
    assert!(
        (40.0..300.0).contains(&acc_sv),
        "open Drake Passage ACC transport {acc_sv:.1} Sv outside realistic 40..300 Sv band"
    );

    // Godfrey's Island Rule diagnoses both isolated Antarctica (ACC) and Australia-like island.
    let islands = godfrey_island_rule(&m, &planet, &ocean_open, &tau_zonal, &circ_params).unwrap();
    let ant = islands
        .iter()
        .find(|i| i.is_polar_cap && i.lat_min_rad < -70.0_f64.to_radians())
        .expect("Antarctica polar cap island");
    assert!(ant.is_isolated);
    assert!((ant.psi_m3_s - sh_passage.transport_m3_s).abs() < 1e-6);
    let aus = islands
        .iter()
        .find(|i| !i.is_polar_cap && i.lat_min_rad > -45.0_f64.to_radians() && i.lat_max_rad < 0.0)
        .expect("Australia-like mid-latitude island");
    assert!(aus.is_isolated && aus.psi_m3_s.abs() > 1e6);
    eprintln!(
        "Ekman+ACC: w_east_NH={:.2e} m/s, w_east_SH={:.2e} m/s, w_west_NH={:.2e} m/s; \
         Drake open ACC={acc_sv:.1} Sv, Australia Island Rule={:.1} Sv",
        w_east_nh,
        w_east_sh,
        w_west_nh,
        aus.psi_m3_s / 1e6
    );

    // Stommel gyres + ACC superposition preserves zero divergence and zero cross-coast flux.
    let (gyre_acc, _) = stommel_gyres_with_acc(
        &m,
        &planet,
        &ocean_open,
        &tau_zonal,
        &GyreParams::earthlike(),
        &circ_params,
    )
    .unwrap();
    for (e, edge) in m.edges.iter().enumerate() {
        if !ocean_open.wet[edge.cells[0] as usize] || !ocean_open.wet[edge.cells[1] as usize] {
            assert_eq!(
                gyre_acc.edge_flux_m3_s[e], 0.0,
                "coastal edge {e} leaked flux"
            );
        }
    }
    let net = cell_net_outflow(&m, &gyre_acc.edge_flux_m3_s).unwrap();
    let qmax = gyre_acc
        .edge_flux_m3_s
        .iter()
        .fold(0.0f64, |a, v| a.max(v.abs()));
    assert!(net.iter().all(|v| v.abs() < 1e-9 * qmax));

    // Close Drake Passage: Southern Ocean circumpolar transport vanishes!
    let sea_closed = make_southern_world(false);
    let ocean_closed = OceanBasins::from_sea_fraction(&m, &sea_closed, 0.5).unwrap();
    let acc_closed =
        circumpolar_channel_transport(&m, &planet, &ocean_closed, &tau_zonal, &circ_params)
            .unwrap();
    assert!(
        acc_closed
            .passages
            .iter()
            .all(|p| p.mean_lat_rad > -30.0_f64.to_radians()),
        "closed Drake Passage must block Southern Ocean circumpolar transport: {:?}",
        acc_closed.passages
    );
}

#[test]
fn carbon_ledger_stays_closed_over_250_myr_of_varying_degassing() {
    // 100 steps of 2.5 Myr: oscillating degassing, flood-basalt pulses, a starved interval and
    // net organic burial. Every sub-step ledger closes, and the inventory change over the whole
    // run equals the integrated fluxes (no drift, no steering).
    let (mut z, res) = zonal_climate(8.0);
    let warm = z.uniform_state(288.0);
    z.calibrate_kinetics(280.0, &warm, F_V0).unwrap();
    let cfg = CarbonStepConfig::default();
    let mut st = z.equilibrate(280.0, &warm).unwrap();
    let m0 = res.inventory_mol(280.0);
    let (mut m, mut integrated) = (m0, 0.0);
    let (mut p_lo, mut p_hi) = (f64::INFINITY, 0.0f64);
    for k in 0..100 {
        let t_myr = 2.5 * k as f64;
        let starved = (75.0..95.0).contains(&t_myr);
        let fluxes = CarbonFluxes {
            ridge_mol_yr: if starved {
                0.15 * F_V0
            } else {
                F_V0 * (1.0 + 0.5 * (2.0 * PI * t_myr / 50.0).sin())
            },
            lip_mol_yr: if k % 40 == 15 { 4.0 * F_V0 } else { 0.0 },
            organic_burial_mol_yr: 0.10 * F_V0,
            organic_weathering_mol_yr: 0.08 * F_V0,
            ..Default::default()
        };
        let r = implicit_carbon_step(&res, &z, &st, m, &fluxes, 2.5e6, &cfg).unwrap();
        for e in &r.ledger {
            assert!(e.rel_residual <= cfg.closure_tol, "step {k}: {e:?}");
            integrated += e.dt_yr * (e.degassing_mol_yr - e.organic_net_mol_yr - e.silicate_mol_yr);
        }
        (p_lo, p_hi) = (p_lo.min(r.pco2_ppm), p_hi.max(r.pco2_ppm));
        m = r.inventory_mol;
        st = r.state;
    }
    assert!(((m - m0) - integrated).abs() <= 1e-8 * m0);
    assert!(p_lo < 100.0 && p_hi > 1000.0, "pCO2 range {p_lo}..{p_hi}");
}

// ---------------------------------------------------------------- solvers and sweeps

/// Mixed shoreline: an all-land continent, all-sea ocean and a band of partial cells.
fn mixed_land(m: &CubedSphere) -> Vec<f64> {
    (0..m.cell_count())
        .map(|c| {
            let (la, lo) = latlon_deg(m, c);
            if (10.0..60.0).contains(&la) && (0.0..70.0).contains(&lo) {
                1.0
            } else if (-30.0..10.0).contains(&la) && (0.0..70.0).contains(&lo) {
                0.2 + 0.6 * ((c % 7) as f64 / 6.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// Synthetic sub-step coefficients `(cap, rad, gc)` of an EBM shoreline.
fn step_coefficients(m: &CubedSphere, p: &EbmParams, land: &[f64]) -> [Vec<f64>; 3] {
    let n = m.cell_count();
    let (cl, ca, cm) = (p.c_land_j_m2_k, p.c_air_j_m2_k, p.c_slab_j_m2_k());
    let (mut cap, mut rad, mut gc) = (vec![0.0; 3 * n], vec![0.0; 3 * n], vec![0.0; n]);
    for c in 0..n {
        let (f, ar) = (land[c], m.area_m2[c]);
        let wob = 1.0 + 0.1 * ((c * 37 % 11) as f64);
        if f > 0.0 {
            cap[3 * c] = ar * f * cl;
            rad[3 * c] = ar * f * 2.09 * wob;
        }
        if f < 1.0 {
            cap[3 * c + 1] = ar * (1.0 - f) * ca;
            rad[3 * c + 1] = ar * (1.0 - f) * 1.7 * wob;
            cap[3 * c + 2] = ar * (1.0 - f) * cm;
            gc[c] = ar * (1.0 - f) * p.ocean_air_coupling(0.3 * (wob - 1.0));
        }
    }
    [cap, rad, gc]
}

#[test]
fn ebm_direct_fill_matches_reference_assembly_and_is_exactly_symmetric() {
    let m = mesh(8);
    let n = m.cell_count();
    let planet = PlanetClimate::earthlike();
    let p = EbmParams::earthlike();
    let land = mixed_land(&m);
    let st = EbmState::uniform(
        &m,
        land.clone(),
        288.0,
        DeepOcean::new(277.0, 1e24).unwrap(),
    )
    .unwrap();
    let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
    let dt = crate::SECONDS_PER_YEAR / 48.0;
    let [cap, rad, gc] = step_coefficients(&m, &p, &land);
    let sys = ops.system();
    let mut a = sys.template();
    sys.fill(&mut a, &cap, &rad, &gc, dt).unwrap();
    // Symmetric by construction: no symmetrization, defect exactly zero.
    let spd = SpdMatrix::new(a.clone(), None).unwrap();
    assert_eq!(spd.symmetry_defect(), 0.0);
    // Reference: the per-sub-step assembly this replaced (full stencil pattern, searched adds,
    // then `symmetrize_exact`).
    let r2 = R_EARTH * R_EARTH;
    let kdiff: Vec<f64> = (0..n)
        .map(|c| r2 * p.diffusion(lat_lon(m.pos[c]).0, land[c]))
        .collect();
    let k = assemble_scalar_laplacian(&m, &kdiff).unwrap();
    let mut rows: Vec<Vec<u32>> = Vec::with_capacity(3 * n);
    for c in 0..n {
        for t in 0..3u32 {
            let mut row = Vec::new();
            for &j in m.stencil_of(c) {
                if t < 2 {
                    row.extend([3 * j, 3 * j + 1]);
                } else {
                    row.push(3 * j + 2);
                }
            }
            let c3 = 3 * c as u32;
            row.push(c3 + t);
            if t == 1 {
                row.push(c3 + 2);
            }
            if t == 2 {
                row.push(c3 + 1);
            }
            rows.push(row);
        }
    }
    let mut b = CsrMatrix::from_pattern(3 * n, 3 * n, rows);
    for c in 0..n {
        let (f, i3) = (land[c], 3 * c);
        let ex = m.area_m2[c] * p.land_sea_exchange_w_m2_k * f * (1.0 - f);
        if f > 0.0 {
            b.add(i3, i3 as u32, cap[i3] / dt + rad[i3] + ex).unwrap();
        } else {
            b.add(i3, i3 as u32, 1.0).unwrap();
        }
        if f < 1.0 {
            let g = gc[c];
            b.add(
                i3 + 1,
                i3 as u32 + 1,
                cap[i3 + 1] / dt + rad[i3 + 1] + ex + g,
            )
            .unwrap();
            b.add(i3 + 2, i3 as u32 + 2, cap[i3 + 2] / dt + g).unwrap();
            b.add(i3 + 1, i3 as u32 + 2, -g).unwrap();
            b.add(i3 + 2, i3 as u32 + 1, -g).unwrap();
        } else {
            b.add(i3 + 1, i3 as u32 + 1, 1.0).unwrap();
            b.add(i3 + 2, i3 as u32 + 2, 1.0).unwrap();
        }
        if ex != 0.0 {
            b.add(i3, i3 as u32 + 1, -ex).unwrap();
            b.add(i3 + 1, i3 as u32, -ex).unwrap();
        }
    }
    for i in 0..n {
        let pi = [land[i], 1.0 - land[i]];
        let (cols, vals) = k.csr().row(i);
        for (&j, &kij) in cols.iter().zip(vals) {
            let pj = [land[j as usize], 1.0 - land[j as usize]];
            for ta in 0..2 {
                for tb in 0..2 {
                    let w = pi[ta] * pj[tb];
                    if w != 0.0 {
                        b.add(3 * i + ta, 3 * j + tb as u32, kij * w).unwrap();
                    }
                }
            }
        }
    }
    let sea: Vec<f64> = land.iter().map(|f| 1.0 - f).collect();
    for e in &m.edges {
        let (ca, cb) = (e.cells[0] as usize, e.cells[1] as usize);
        if ops.ocean.wet[ca] && ops.ocean.wet[cb] {
            let w = p.ocean_eddy_w_m2_k
                * r2
                * (2.0 * sea[ca] * sea[cb] / (sea[ca] + sea[cb]))
                * e.length_m
                / e.center_dist_m;
            let (ia, ib) = (3 * ca + 2, 3 * cb + 2);
            b.add(ia, ia as u32, w).unwrap();
            b.add(ib, ib as u32, w).unwrap();
            b.add(ia, ib as u32, -w).unwrap();
            b.add(ib, ia as u32, -w).unwrap();
        }
    }
    b.symmetrize_exact().unwrap();
    assert!(
        a.nnz() < b.nnz(),
        "pruned pattern {} vs {}",
        a.nnz(),
        b.nnz()
    );
    for i in 0..3 * n {
        let scale = b.vals[b.find(i, i as u32).unwrap()].abs();
        let (cols, vals) = b.row(i);
        for (&j, &v) in cols.iter().zip(vals) {
            let w = a.find(i, j).map_or(0.0, |s| a.vals[s]);
            assert!(
                (v - w).abs() <= 1e-14 * scale,
                "entry ({i}, {j}): reference {v}, direct fill {w}"
            );
        }
        for &j in a.row(i).0 {
            assert!(
                b.find(i, j).is_some(),
                "entry ({i}, {j}) outside the reference"
            );
        }
    }
}

#[test]
fn multigrid_pcg_matches_kernel_and_converges_independent_of_resolution() {
    let mut iters = Vec::new();
    for res in [16u32, 32] {
        let m = mesh(res);
        let n = m.cell_count();
        let k = assemble_scalar_laplacian(&m, &vec![R_EARTH * R_EARTH; n]).unwrap();
        let mut a = k.csr().clone();
        for i in 0..n {
            let d = a.find(i, i as u32).unwrap();
            a.vals[d] += 40.0 * m.area_m2[i];
        }
        let map = DofMap {
            face_res: res,
            comps: 1,
            cell: (0..n as u32).collect(),
            comp: vec![0; n],
        };
        let h = Hierarchy::build(&a, None, &map, "test").unwrap();
        assert!(h.coarse_levels() >= 1);
        let b: Vec<f64> = (0..n).map(|i| ((i * 7919) % 1000) as f64 - 500.0).collect();
        let mut x = vec![0.0; n];
        let rep = Pcg::new(&h)
            .solve(&a, &h, &b, &mut x, 1e-12, 200, "test")
            .unwrap();
        assert!(rep.rel_residual <= 1e-10, "{rep:?}");
        let mut cfg = SolverConfig::new("test", PreconditionerKind::Jacobi);
        cfg.rel_tol = 1e-12;
        cfg.max_iters = 20_000;
        let spd = SpdMatrix::new(a.clone(), None).unwrap();
        let (xr, _) = LinearSolver::new(cfg).solve(&spd, &b, None).unwrap();
        let xmax = xr.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(x.iter().zip(&xr).all(|(u, v)| (u - v).abs() <= 1e-8 * xmax));
        // Running out of iterations is an explicit error, never a silent early stop.
        let mut y = vec![0.0; n];
        let err = Pcg::new(&h)
            .solve(&a, &h, &b, &mut y, 1e-12, 2, "test")
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NumericalDivergence);
        iters.push(rep.iters);
    }
    assert!(
        iters.iter().all(|&k| k <= 25) && iters[1] <= iters[0] + 3,
        "{iters:?}"
    );
}

#[test]
fn ebm_multigrid_step_iterations_do_not_grow_with_resolution() {
    let planet = PlanetClimate::earthlike();
    let p = EbmParams::earthlike();
    let dt = crate::SECONDS_PER_YEAR / 48.0;
    let mut iters = Vec::new();
    for res in [8u32, 16, 32] {
        let m = mesh(res);
        let n = m.cell_count();
        let land = mixed_land(&m);
        let st = EbmState::uniform(
            &m,
            land.clone(),
            288.0,
            DeepOcean::new(277.0, 1e24).unwrap(),
        )
        .unwrap();
        let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
        let [cap, rad, gc] = step_coefficients(&m, &p, &land);
        let sys = ops.system();
        let mut a = sys.template();
        sys.fill(&mut a, &cap, &rad, &gc, dt).unwrap();
        let h = sys.hierarchy(&a).unwrap();
        let x0: Vec<f64> = (0..3 * n)
            .map(|i| 300.0 - 40.0 * lat_lon(m.pos[i / 3]).0.sin().powi(2))
            .collect();
        let b: Vec<f64> = (0..3 * n)
            .map(|i| {
                if cap[i] > 0.0 {
                    cap[i] / dt * x0[i] + cap[i] * 1e-6 * ((i * 7919 % 101) as f64 - 50.0)
                } else {
                    x0[i]
                }
            })
            .collect();
        let mut x = x0.clone();
        let rep = Pcg::new(&h)
            .solve(&a, &h, &b, &mut x, 1e-10, 200, "test")
            .unwrap();
        iters.push(rep.iters);
    }
    // Point-Jacobi PCG needs ~30 / 60 / 125 iterations here; the hierarchy stays flat.
    assert!(
        iters.iter().all(|&k| k <= 20) && iters[2] <= iters[0] + 4,
        "{iters:?}"
    );
}

#[test]
fn basin_neumann_matches_kernel_solve_and_rejects_incompatible_sources() {
    let m = mesh(16);
    let n = m.cell_count();
    let (sea, _, _) = two_basin_sea(&m, false);
    let ocean = OceanBasins::from_sea_fraction(&m, &sea, 0.5).unwrap();
    assert_eq!(ocean.count(), 2);
    let mut src = vec![0.0; n];
    for members in &ocean.basins.cells {
        let mut total = 0.0;
        for &c in &members[1..] {
            let v = ((c as usize * 7919) % 997) as f64 - 498.0;
            src[c as usize] = v;
            total += v;
        }
        src[members[0] as usize] = -total;
    }
    let cond: Vec<f64> = sea
        .iter()
        .map(|&s| if s > 0.0 { 1.0 } else { 0.0 })
        .collect();
    let mut cfg = SolverConfig::new("test", PreconditionerKind::Jacobi);
    cfg.rel_tol = 1e-12;
    cfg.max_iters = 20_000;
    let reference = solve_basin_neumann(&m, &ocean.basins, &src, &cond, &cfg).unwrap();
    let qmax = reference
        .edge_flux
        .iter()
        .fold(0.0f64, |a, v| a.max(v.abs()));
    let solver = BasinNeumann::new(&m, &ocean).unwrap();
    let mut warm = NeumannWarmStart::default();
    for _ in 0..2 {
        // Second pass starts from the first solution.
        let flux = solver.solve(&m, &ocean, &src, &mut warm).unwrap();
        assert!(
            flux.iter()
                .zip(&reference.edge_flux)
                .all(|(a, b)| (a - b).abs() <= 1e-8 * qmax)
        );
    }
    let mut bad = src.clone();
    bad[ocean.basins.cells[1][1] as usize] += 1.0;
    let err = solver.solve(&m, &ocean, &bad, &mut warm).unwrap_err();
    assert_eq!(err.code, ErrorCode::ConservationViolation);
}

#[test]
fn slab_heat_sweep_matches_kernel_transport_step_bitwise() {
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
    let prof = ZonalWindProfile::new(
        hadley_extent(&planet, R_EARTH, 288.0, 1.0 / 3.0),
        &CirculationParams::earthlike(),
    )
    .unwrap();
    let tau = wind_stress(&m, &planet, &prof.cell_winds(&m), 288.0, 3.0).unwrap();
    let g = stommel_gyres(&m, &planet, &ocean, &tau, &GyreParams::earthlike()).unwrap();
    let flux: Vec<f64> = g.edge_flux_m3_s.iter().map(|q| 0.6 * q / 60.0).collect();
    let dt = crate::SECONDS_PER_YEAR / 48.0;
    let amount: Vec<f64> = (0..n)
        .map(|c| m.area_m2[c] * sea[c] * 2.45e8 * (280.0 + latlon_deg(&m, c).0.abs() * 0.3))
        .collect();
    let mut planned = amount.clone();
    let k = advect_slab_heat(&m, &mut planned, &flux, dt).unwrap();
    assert!(k >= 1);
    let mut kernel = amount.clone();
    let zero = vec![0.0; n];
    for _ in 0..k {
        advect_diffuse_step(&m, &mut kernel, &flux, &zero, dt / k as f64).unwrap();
    }
    assert_eq!(planned, kernel);
}

// ---------------------------------------------------------------- satellite relief

#[test]
fn satellite_relief_shade_contrast_and_bathymetric_tones() {
    let m = mesh(32);
    let n = m.cell_count();
    // A 5 km massif (Gaussian, 400 km e-folding) at 30 N on a flat plain.
    let center = {
        let (la, lo) = (30f64.to_radians(), 0.0f64);
        [la.cos() * lo.sin(), la.sin(), la.cos() * lo.cos()]
    };
    let elev: Vec<f64> = (0..n)
        .map(|c| {
            let d = R_EARTH * dot3(m.pos[c], center).clamp(-1.0, 1.0).acos();
            5000.0 * (-(d / 4.0e5).powi(2)).exp()
        })
        .collect();
    let grad = crate::tangent_gradient(&m, &elev);
    // The true planetary-scale slope is tiny: a raw Lambert shade would be invisible.
    let steepest = grad.iter().map(|g| g[0].hypot(g[1])).fold(0.0, f64::max);
    assert!(steepest < 0.03, "steepest mean slope {steepest}");
    let shade: Vec<f64> = (0..n).map(|c| relief_shade(&m, c, grad[c])).collect();
    assert!(shade.iter().all(|s| (SHADE_MIN..=SHADE_MAX).contains(s)));
    let massif: Vec<usize> = (0..n).filter(|&c| elev[c] > 500.0).collect();
    let lit = massif.iter().map(|&c| shade[c]).fold(0.0, f64::max);
    let dark = massif
        .iter()
        .map(|&c| shade[c])
        .fold(f64::INFINITY, f64::min);
    assert!(lit > 1.15 && dark < 0.8, "massif shade range {dark}..{lit}");
    // Flat ground is untouched.
    let far = (0..n).find(|&c| elev[c] < 1e-9 && grad[c] == [0.0, 0.0]);
    if let Some(c) = far {
        assert_eq!(shade[c], 1.0);
    }
    // Bathymetric tones: shelf, slope, abyssal plain, trench darken monotonically, stay blue,
    // grow less green, and land on distinct sRGB codes; very shallow water keeps the K_d bottom.
    let t = ReflectanceTable::earthlike().unwrap();
    let depths = [100.0, 2000.0, 4500.0, 7000.0];
    let tones: Vec<[f64; 3]> = depths.iter().map(|&z| open_water_rgb(&t, z)).collect();
    let lum = |c: &[f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let code = |c: &[f64; 3]| -> [i32; 3] {
        std::array::from_fn(|b| {
            let hazed = c[b] * (1.0 - t.haze.transmittance_loss)
                + t.haze.transmittance_loss * t.haze.sky_rgb[b];
            (srgb_oetf(t.exposure * hazed) * 255.0).round() as i32
        })
    };
    for w in tones.windows(2) {
        assert!(lum(&w[0]) > lum(&w[1]), "{w:?}");
        assert!(w[0][1] / w[0][2] > w[1][1] / w[1][2], "{w:?}");
        let (a, b) = (code(&w[0]), code(&w[1]));
        let step = (0..3).map(|k| (a[k] - b[k]).abs()).max().unwrap();
        assert!(step >= 4, "tones {a:?} and {b:?} are not distinguishable");
    }
    assert!(tones.iter().all(|c| c[2] > c[0]));
    assert_eq!(open_water_rgb(&t, 0.0), t.shallow_bottom.rgb);
}

#[test]
fn satellite_growing_season_rgb_preserves_broadband_snow_albedo() {
    let m = mesh(8);
    let n = m.cell_count();
    let table = ReflectanceTable::earthlike().unwrap();
    let mut sweep = crate::topography_sweep::TopographySweep {
        monthly_t_surf_k: (0..12)
            .map(|mo| vec![273.15 + 10.0 + 10.0 * (mo as f64 * 0.5).sin(); n])
            .collect(),
        monthly_precip_kg_m2_s: vec![vec![0.0; n]; 12],
        monthly_orographic_kg_m2_s: vec![vec![0.0; n]; 12],
        monthly_evaporation_kg_m2_s: vec![vec![0.0; n]; 12],
        annual_precip_mm: vec![1_200.0; n],
        annual_pet_mm: vec![800.0; n],
        annual_runoff_mm: vec![400.0; n],
        aridity: vec![1.5; n],
        ela_m: vec![4_000.0; n],
        glaciated: vec![false; n],
        koppen: vec![KoppenClass::Dfb; n],
        snow_cover: vec![0.35; n],
        hydrology: crate::topography_sweep::HydrologyForcing {
            monthly_rain_kg_m2_s: vec![vec![0.0; n]; 12],
            monthly_snow_kg_m2_s: vec![vec![0.0; n]; 12],
            monthly_pet_kg_m2_s: vec![vec![0.0; n]; 12],
            annual_runoff_m_yr: vec![0.4; n],
        },
        water_budget_rel_residual: 0.0,
        sweeps_per_month: [1; 12],
        moisture: Default::default(),
        monthly_t_sea_level_k: vec![vec![283.15; n]; 12],
        monthly_lapse_rate_k_m: vec![vec![6.5e-3; n]; 12],
    };
    let elev = vec![300.0; n];
    let land = vec![1.0; n];
    let zero = vec![0.0; n];
    let comp = render_composite(
        &m,
        &table,
        &sweep,
        &SatelliteInputs {
            elevation_m: &elev,
            land_frac: &land,
            sea_ice_cover: &zero,
            glacier_frac: &zero,
            bio_cover: 1.0,
        },
    )
    .unwrap();
    // Seasonal winter snow (35% of the year) still lifts broadband surface_albedo for EBM
    // coupling, while visible RGB shows the green temperate forest rather than bleaching white.
    let [r, g, b] = comp.rgb[0];
    assert!(
        g > r && g > b,
        "temperate forest must stay green, got {:?}",
        comp.rgb[0]
    );
    assert!(comp.surface_albedo[0] > comp.land_albedo[0] + 0.15);
    // Persistent snowpack (90% of the year) still renders bright white.
    sweep.snow_cover.fill(0.9);
    let comp_snow = render_composite(
        &m,
        &table,
        &sweep,
        &SatelliteInputs {
            elevation_m: &elev,
            land_frac: &land,
            sea_ice_cover: &zero,
            glacier_frac: &zero,
            bio_cover: 1.0,
        },
    )
    .unwrap();
    assert!(comp_snow.rgb[0][0] > 200 && comp_snow.rgb[0][1] > 200 && comp_snow.rgb[0][2] > 200);
}

// ---------------------------------------------------------------- timing

/// Release timing of `EbmOperators::build` + one `run_year` at N = 32 and N = 64 (run with
/// `cargo test --release -p deeptime-climate ebm_release_timing -- --ignored --nocapture`).
#[test]
#[ignore]
fn ebm_release_timing() {
    for res in [32u32, 64] {
        let m = mesh(res);
        let n = m.cell_count();
        let planet = PlanetClimate::earthlike();
        let p = EbmParams::earthlike();
        let land: Vec<f64> = (0..n)
            .map(|c| {
                let (la, lo) = latlon_deg(&m, c);
                if ((10.0..70.0).contains(&la) && (0.0..80.0).contains(&lo))
                    || ((-50.0..15.0).contains(&la) && (-80.0..-35.0).contains(&lo))
                {
                    1.0
                } else if (5.0..10.0).contains(&la) && (0.0..80.0).contains(&lo) {
                    0.4
                } else {
                    0.0
                }
            })
            .collect();
        let mut st =
            EbmState::uniform(&m, land, 288.0, DeepOcean::new(277.0, 1e24).unwrap()).unwrap();
        for c in 0..n {
            let t0 = 302.0 - 45.0 * lat_lon(m.pos[c]).0.sin().powi(2);
            st.t_land_k[c] = t0;
            st.t_ocean_air_k[c] = t0;
            st.t_slab_k[c] = t0.max(p.freezing_k);
        }
        let t0 = std::time::Instant::now();
        let ops = EbmOperators::build(&m, &planet, &p, &st).unwrap();
        let t_build = t0.elapsed();
        let cal = InsolationCalendar::new(
            &StellarOrbit::earth_present(),
            &OrbitalElements::earth_present(),
            12 * p.steps_per_month,
        )
        .unwrap();
        let surface = EbmSurface::uniform(&m, 0.2);
        let forcing = EbmForcing {
            calendar: &cal,
            pco2_ppm: 280.0,
            year_s: crate::SECONDS_PER_YEAR,
        };
        let mut years = Vec::new();
        let mut last = None;
        for _ in 0..2 {
            let t1 = std::time::Instant::now();
            let c = run_year(&m, &planet, &p, &surface, &ops, &mut st, &forcing).unwrap();
            years.push(t1.elapsed());
            last = Some(c);
        }
        let c = last.unwrap();
        println!(
            "N={res}: build {:?}, run_year {:?}, ledger rel_error {:e}, global T {:.6} K, \
             gyre iters {}",
            t_build, years, c.ledger.rel_error, c.global_mean_t_k, ops.gyre.iterations
        );
    }
}
