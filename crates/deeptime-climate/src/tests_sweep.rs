// SPDX-License-Identifier: MPL-2.0
//! Topography-sweep regression tests: the moisture solve on steep, cold 12 km peaks at
//! `N = 32` and `N = 64` (residual, positivity, conservation, resolution scaling), the cell-local
//! root at a cold summit, Budyko-Fu, the monthly and seasonal outputs, and the categorical land
//! cover.

use crate::PlanetClimate;
use crate::circulation::{CirculationParams, ZonalWindProfile, hadley_extent};
use crate::moisture::{LocalParams, MoistCell, budyko_fu_d};
use crate::orbit::{InsolationCalendar, OrbitalElements, StellarOrbit};
use crate::satellite::{
    CellClimateSummary, LandCover, LandCoverClass, LandCoverGroup, ReflectanceTable,
    SatelliteInputs, classify_land_cover, pack_rgb, render_composite,
};
use crate::topography_sweep::{
    SeasonalHarmonics, SweepInputs, SweepParams, TopographySweep, budyko_fu,
    moist_adiabatic_lapse_rate, run_topography_sweep,
};
use deeptime_kernel::mesh::{CubedSphere, dir_from_lat_lon, dot3, lat_lon};
use std::f64::consts::TAU;

const R_EARTH: f64 = 6.371e6;

/// Owned inputs of a synthetic sweep.
struct Planet {
    mesh: CubedSphere,
    elevation_m: Vec<f64>,
    land_frac: Vec<f64>,
    relief_m: Vec<f64>,
    t_air: Vec<Vec<f64>>,
    insolation: Vec<Vec<f64>>,
    wind: Vec<Vec<[f64; 2]>>,
    albedo: Vec<f64>,
}

impl Planet {
    fn inputs(&self) -> SweepInputs<'_> {
        SweepInputs {
            elevation_m: &self.elevation_m,
            land_frac: &self.land_frac,
            subgrid_relief_m: &self.relief_m,
            monthly_t_air_k: &self.t_air,
            monthly_sst_k: &self.t_air,
            monthly_insolation_w_m2: &self.insolation,
            monthly_wind_m_s: &self.wind,
            surface_albedo: &self.albedo,
        }
    }

    fn sweep(&self) -> TopographySweep {
        run_topography_sweep(
            &self.mesh,
            &PlanetClimate::earthlike(),
            &self.inputs(),
            &SweepParams::earthlike(),
        )
        .unwrap()
    }
}

/// Unit direction of a latitude / longitude in degrees.
fn dir(lat_deg: f64, lon_deg: f64) -> [f64; 3] {
    dir_from_lat_lon(lat_deg.to_radians(), lon_deg.to_radians())
}

/// A seasonal Earth-like planet with one continent (10 to 75 N, -40 to 60 E) carrying two
/// steep `peak_m` summits about one cell wide: a cold one at 65 N, where the column above the
/// summit is near 150 K and `Q_sat` falls to ~1e-11 kg m^-2, and a subtropical one at 20 N.
fn steep_peak_planet(n: u32, peak_m: f64) -> Planet {
    let mesh = CubedSphere::new(n, R_EARTH).unwrap();
    let cells = mesh.cell_count();
    let planet = PlanetClimate::earthlike();
    // One cell spans 90 / N degrees; the peaks are Gaussian with that sigma.
    let sigma = (90.0 / n as f64).to_radians();
    let peaks = [dir(65.0, 30.0), dir(20.0, 0.0)];
    let mut land_frac = vec![0.0; cells];
    let mut elevation_m = vec![-4000.0; cells];
    for c in 0..cells {
        let (la, lo) = lat_lon(mesh.pos[c]);
        let (la, lo) = (la.to_degrees(), lo.to_degrees());
        if (10.0..75.0).contains(&la) && (-40.0..60.0).contains(&lo) {
            land_frac[c] = 1.0;
            elevation_m[c] = 400.0;
            for p in &peaks {
                let ang = dot3(mesh.pos[c], *p).clamp(-1.0, 1.0).acos();
                elevation_m[c] += peak_m * (-0.5 * (ang / sigma).powi(2)).exp();
            }
        }
    }
    let relief_m = (0..cells)
        .map(|c| {
            let s = mesh.stencil_of(c);
            let mean = s.iter().map(|&j| elevation_m[j as usize]).sum::<f64>() / s.len() as f64;
            (elevation_m[c] - mean).abs()
        })
        .collect();
    let prof = ZonalWindProfile::new(
        hadley_extent(&planet, R_EARTH, 288.0, 1.0 / 3.0),
        &CirculationParams::earthlike(),
    )
    .unwrap();
    let winds = prof.cell_winds(&mesh);
    let cal = InsolationCalendar::new(
        &StellarOrbit::earth_present(),
        &OrbitalElements::earth_present(),
        48,
    )
    .unwrap();
    let t_air = (0..12)
        .map(|m| {
            let season = (TAU * (m as f64 + 0.5 - 6.5) / 12.0).cos();
            (0..cells)
                .map(|c| {
                    let lat = lat_lon(mesh.pos[c]).0;
                    300.0 - 45.0 * lat.sin().powi(2) + 10.0 * lat.sin() * season
                })
                .collect()
        })
        .collect();
    let insolation = (0..12)
        .map(|m| {
            (0..cells)
                .map(|c| cal.monthly_mean(m, lat_lon(mesh.pos[c]).0))
                .collect()
        })
        .collect();
    let albedo = land_frac
        .iter()
        .map(|&f| if f > 0.5 { 0.2 } else { 0.06 })
        .collect();
    Planet {
        mesh,
        elevation_m,
        land_frac,
        relief_m,
        t_air,
        insolation,
        wind: vec![winds; 12],
        albedo,
    }
}

/// Converged, non-negative, conservative and cheap at any resolution.
fn assert_tight_solve(p: &Planet, s: &TopographySweep, max_sweeps_per_month: usize) {
    let params = SweepParams::earthlike();
    for (m, r) in s.moisture.iter().enumerate() {
        assert!(
            r.rel_residual <= params.rel_tol,
            "month {m}: residual {:e} of the mean evaporation",
            r.rel_residual
        );
        assert!(
            r.min_vapour_kg_m2 >= 0.0 && r.min_cloud_kg_m2 >= 0.0,
            "month {m}: {r:?}"
        );
        assert!(r.max_vapour_kg_m2.is_finite() && r.max_vapour_kg_m2 > 0.0);
        assert_eq!(s.sweeps_per_month[m], r.sweeps());
        assert!(
            r.sweeps() <= max_sweeps_per_month,
            "month {m}: {} sweeps ({r:?})",
            r.sweeps()
        );
    }
    // Conservation, checked on the output fluxes independently of the solver's own residual.
    assert!(
        s.water_budget_rel_residual < 1e-9,
        "water budget {:e}",
        s.water_budget_rel_residual
    );
    for m in 0..12 {
        let (mut e, mut pr) = (0.0, 0.0);
        for c in 0..p.mesh.cell_count() {
            let precip = s.monthly_precip_kg_m2_s[m][c];
            assert!(
                precip.is_finite() && precip >= 0.0,
                "month {m} cell {c}: {precip}"
            );
            e += p.mesh.area_m2[c] * s.monthly_evaporation_kg_m2_s[m][c];
            pr += p.mesh.area_m2[c] * precip;
        }
        assert!((e - pr).abs() <= 1e-9 * e, "month {m}: E {e:e} P {pr:e}");
    }
}

#[test]
fn moisture_converges_on_steep_cold_12_km_peaks_at_n32() {
    let p = steep_peak_planet(32, 12_000.0);
    let zmax = p.elevation_m.iter().cloned().fold(f64::MIN, f64::max);
    assert!(zmax > 11_500.0, "{zmax}");
    let s = p.sweep();
    assert_tight_solve(&p, &s, 120);
    // The cold summit is the stiff regime that broke the point solver: a tiny saturation
    // column, all inflow rained out on the windward side.
    let summit = (0..p.mesh.cell_count())
        .max_by(|&a, &b| {
            let la = lat_lon(p.mesh.pos[a]).0;
            let lb = lat_lon(p.mesh.pos[b]).0;
            let ka = if la > 50f64.to_radians() {
                p.elevation_m[a]
            } else {
                0.0
            };
            let kb = if lb > 50f64.to_radians() {
                p.elevation_m[b]
            } else {
                0.0
            };
            ka.total_cmp(&kb)
        })
        .unwrap();
    let t_summit = s.monthly_t_surf_k[0][summit];
    assert!(t_summit < 175.0, "summit {t_summit} K");
    assert!(s.annual_precip_mm[summit].is_finite());
}

#[test]
fn moisture_converges_on_steep_cold_12_km_peaks_at_n64() {
    let p = steep_peak_planet(64, 12_000.0);
    let s = p.sweep();
    // Point Gauss-Seidel needed ~500-1000 sweeps per month here; the Newton-Krylov work is
    // nearly resolution independent.
    assert_tight_solve(&p, &s, 120);
}

#[test]
fn moisture_converges_above_a_19_km_summit() {
    // The epoch-43 regime of seed 2026 at N = 32: ice-capped relief near 19 km, ~90 K columns.
    let p = steep_peak_planet(32, 19_000.0);
    let s = p.sweep();
    assert_tight_solve(&p, &s, 120);
}

#[test]
fn moisture_work_does_not_grow_with_resolution() {
    let total = |n: u32| -> usize {
        steep_peak_planet(n, 12_000.0)
            .sweep()
            .sweeps_per_month
            .iter()
            .sum()
    };
    let (w16, w32, w64) = (total(16), total(32), total(64));
    // Point Gauss-Seidel grows ~4x per doubling of N; this solver stays within 2x over 4x.
    assert!(w64 <= 2 * w16 && w64 <= 2 * w32, "{w16} {w32} {w64}");
}

#[test]
fn moisture_cell_root_is_exact_at_a_cold_summit() {
    // A cell of the failing epoch-43 state: Q_sat = 8.2e-13 kg m^-2, where the old point solve
    // returned a non-root with f ~ 1e84 for any start.
    let params = SweepParams::earthlike();
    let lp = LocalParams::new(&params);
    let cell = MoistCell {
        qsat: 8.154_611_309_589_036e-13,
        c_oro: 5.379_968_402_176_964e-18,
        eta: 1.0,
        e_sea: 0.0,
        land_frac: 1.0,
        pet: 2.0e-7,
    };
    let (a, in_v, in_c) = (8.092e-5, 1.94e-7, 1.04e-8);
    let (tc, tf, alpha) = (
        params.tau_condense_s,
        params.tau_fallout_s,
        params.reevaporation,
    );
    let den = a + alpha / tc + 1.0 / tf;
    let mut roots = Vec::new();
    for guess in [0.0, 1e-14, 1.7e-11, 1e-3, 10.0] {
        let (x, y) = lp.solve_local(0, &cell, a, in_v, in_c, guess).unwrap();
        // Independent check of both budgets at the returned state.
        let s = lp.s_oro(&cell, x);
        let pc = lp.p_conv(&cell, x);
        let precip = y / tf + pc;
        let (le, _) = lp.land_evap_d(&cell, precip);
        let rv = (a + 1.0 / tc) * x - in_v - alpha / tc * y + s + pc - le;
        let rq = den * y - in_c - x / tc - s;
        let scale = in_v + in_c;
        assert!(x >= 0.0 && y >= 0.0);
        assert!(rv.abs() <= 1e-9 * scale, "guess {guess}: R_v {rv:e}");
        assert!(rq.abs() <= 1e-9 * scale, "guess {guess}: R_c {rq:e}");
        // Practically all inflow rains out: the column holds a few Q_sat.
        assert!(x < 10.0 * cell.qsat, "x / Q_sat = {}", x / cell.qsat);
        roots.push(x);
    }
    for r in &roots {
        assert!((r - roots[0]).abs() <= 1e-12 * roots[0], "{roots:?}");
    }
}

#[test]
fn budyko_fu_symmetric_form_matches_fu_and_stays_finite() {
    let omega = 2.6;
    let fu = |p: f64, e0: f64| {
        let phi = e0 / p;
        p * (1.0 + phi - (1.0 + phi.powf(omega)).powf(1.0 / omega))
    };
    for &p in &[1e-3, 0.1, 1.0, 7.0, 300.0] {
        for &e0 in &[1e-3, 0.1, 1.0, 7.0, 300.0] {
            let (e, de) = budyko_fu_d(p, e0, omega);
            // The nested reference form cancels to about eps * max(p, e0).
            assert!(
                (e - fu(p, e0)).abs() <= 1e-13 * p.max(e0),
                "{p} {e0}: {e:e} vs {:e}",
                fu(p, e0)
            );
            assert!(e >= 0.0 && e <= p.min(e0) * (1.0 + 1e-14));
            assert_eq!(budyko_fu(p, e0, omega), e);
            let h = 1e-6 * p;
            let fd = (budyko_fu(p + h, e0, omega) - budyko_fu(p - h, e0, omega)) / (2.0 * h);
            assert!((de - fd).abs() <= 1e-6, "{p} {e0}: {de} vs {fd}");
            assert!((0.0..1.0).contains(&de));
        }
    }
    // Extreme ratios: the nested power form overflows, the symmetric one does not.
    let (e, de) = budyko_fu_d(1e-200, 1e-5, omega);
    assert!((e - 1e-200).abs() <= 1e-212, "{e:e}");
    assert!((de - 1.0).abs() < 1e-12);
    let (e, de) = budyko_fu_d(1e5, 1e-200, omega);
    assert!((e - 1e-200).abs() <= 1e-212 && de.abs() < 1e-12);
    assert_eq!(budyko_fu_d(0.0, 1.0, omega), (0.0, 0.0));
    assert_eq!(budyko_fu_d(1.0, 0.0, omega), (0.0, 0.0));
}

#[test]
fn seasonal_harmonics_fit_is_exact_for_two_harmonics() {
    let truth = SeasonalHarmonics {
        mean: 280.0,
        annual_cos: -12.0,
        annual_sin: 3.0,
        semiannual_cos: 1.5,
        semiannual_sin: -0.5,
    };
    let months: [f64; 12] = std::array::from_fn(|m| truth.at((m as f64 + 0.5) / 12.0));
    let fit = SeasonalHarmonics::fit(&months);
    for (a, b) in [
        (fit.mean, truth.mean),
        (fit.annual_cos, truth.annual_cos),
        (fit.annual_sin, truth.annual_sin),
        (fit.semiannual_cos, truth.semiannual_cos),
        (fit.semiannual_sin, truth.semiannual_sin),
    ] {
        assert!((a - b).abs() < 1e-12, "{fit:?}");
    }
    assert!((fit.annual_amplitude() - 12f64.hypot(3.0)).abs() < 1e-12);
    // A pure cosine peaking mid-July (t = 6.5 / 12).
    let july: [f64; 12] = std::array::from_fn(|m| (TAU * (m as f64 - 6.0) / 12.0).cos());
    let h = SeasonalHarmonics::fit(&july);
    assert!(
        (h.annual_peak() - 6.5 / 12.0).abs() < 1e-12,
        "{}",
        h.annual_peak()
    );
    assert!(h.mean.abs() < 1e-12 && h.semiannual_cos.abs() < 1e-12);
}

#[test]
fn sweep_exposes_monthly_sea_level_surface_lapse_and_precip() {
    let p = steep_peak_planet(16, 6_000.0);
    let s = p.sweep();
    let n = p.mesh.cell_count();
    let g = PlanetClimate::earthlike().gravity_m_s2;
    let p_s = PlanetClimate::earthlike().surface_pressure_pa;
    assert_eq!(s.monthly_t_sea_level_k, p.t_air);
    assert_eq!(s.monthly_lapse_rate_k_m.len(), 12);
    let seasonal = s.seasonal_climate();
    assert_eq!(seasonal.t_sea_level_k.len(), n);
    for c in 0..n {
        let z = p.elevation_m[c].max(0.0);
        let cm = s.cell_monthly(c);
        for m in 0..12 {
            let rate = cm.lapse_rate_k_m[m];
            assert!((cm.t_surface_k[m] - (cm.t_sea_level_k[m] - rate * z)).abs() < 1e-9);
            if z > 0.0 {
                // A column mean of the moist adiabat, bounded by the dry rate.
                assert!(rate > 2.0e-3 && rate <= g / crate::CP_AIR + 1e-12, "{rate}");
            } else {
                let sl = moist_adiabatic_lapse_rate(cm.t_sea_level_k[m], p_s, g).unwrap();
                assert_eq!(rate, sl);
            }
            assert!((cm.rain_kg_m2_s[m] + cm.snow_kg_m2_s[m] - cm.precip_kg_m2_s[m]).abs() < 1e-18);
            assert_eq!(cm.precip_kg_m2_s[m], s.monthly_precip_kg_m2_s[m][c]);
        }
        let mean_t = cm.t_surface_k.iter().sum::<f64>() / 12.0;
        assert!((seasonal.t_surface_k[c].mean - mean_t).abs() < 1e-9);
        let annual_mm = seasonal.precip_kg_m2_s[c].mean * SweepParams::earthlike().year_s;
        assert!((annual_mm - s.annual_precip_mm[c]).abs() <= 1e-9 * s.annual_precip_mm[c].max(1.0));
        let h = &seasonal.t_sea_level_k[c];
        for m in 0..12 {
            // The synthetic forcing has only an annual harmonic, so the fit reproduces it.
            let t = (m as f64 + 0.5) / 12.0;
            assert!((h.at(t) - cm.t_sea_level_k[m]).abs() < 1e-9);
        }
    }
}

#[test]
fn land_cover_classes_are_v1s_legend() {
    // v1-archive:crates/deeptime-viewer/assets/ramps.json, ramp "satellite".
    let labels = [
        "Tropical rainforest",
        "Temperate forest",
        "Boreal forest",
        "Savanna and shrubland",
        "Grassland and steppe",
        "Hot desert",
        "Cold desert",
        "Tundra",
        "Bare rock and high mountains",
        "Volcanic rock",
        "Salt flat",
        "Snow",
        "Glacier ice",
        "Sea ice",
        "Shallow sea",
        "Continental shelf",
        "Ocean",
        "Deep ocean",
    ];
    let colours = [
        0x24461b, 0x3a5a2a, 0x2a3f26, 0x7a7845, 0x9c9460, 0xd4b483, 0xa89a7c, 0x6f6a50, 0x8a8070,
        0x57514b, 0xe3ddd0, 0xdfe5ec, 0xf4f7fb, 0xe2eaf2, 0x3fa5b5, 0x25649a, 0x113a78, 0x071a42,
    ];
    assert_eq!(LandCoverClass::ALL.len(), labels.len());
    for (k, class) in LandCoverClass::ALL.iter().enumerate() {
        assert_eq!(class.code() as usize, k);
        assert_eq!(LandCoverClass::from_code(k as u8), Some(*class));
        assert_eq!(class.name(), labels[k]);
        assert_eq!(pack_rgb(class.legend_rgb()), colours[k]);
        let group = match k {
            0..=10 => LandCoverGroup::Land,
            11..=13 => LandCoverGroup::SnowAndIce,
            _ => LandCoverGroup::Sea,
        };
        assert_eq!(class.group(), group);
        assert!(
            !class.key().is_empty()
                && class
                    .key()
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch == '_')
        );
    }
    assert_eq!(LandCoverClass::from_code(18), None);
    assert_eq!(LandCoverGroup::SnowAndIce.name(), "Snow and ice");
}

#[test]
fn land_cover_classification_rules() {
    let only = |f: fn(&mut LandCover)| {
        let mut lc = LandCover::default();
        f(&mut lc);
        lc
    };
    let climate = |t_annual_c: f64, t_coldest_c: f64, aridity: f64| CellClimateSummary {
        t_annual_c,
        t_coldest_c,
        aridity,
    };
    let land = |lc: &LandCover, cl: &CellClimateSummary| classify_land_cover(1.0, lc, 0.0, 0.0, cl);
    let forest = only(|l| l.forest = 0.9);
    assert_eq!(
        land(&forest, &climate(26.0, 22.0, 2.0)),
        LandCoverClass::TropicalRainforest
    );
    assert_eq!(
        land(&forest, &climate(10.0, 2.0, 1.2)),
        LandCoverClass::TemperateForest
    );
    assert_eq!(
        land(&forest, &climate(-2.0, -25.0, 1.0)),
        LandCoverClass::BorealForest
    );
    let grass = only(|l| l.grass = 0.8);
    assert_eq!(
        land(&grass, &climate(24.0, 18.0, 0.8)),
        LandCoverClass::SavannaShrubland
    );
    let steppe = only(|l| l.steppe = 0.7);
    assert_eq!(
        land(&steppe, &climate(8.0, -8.0, 0.35)),
        LandCoverClass::GrasslandSteppe
    );
    let tundra = only(|l| l.tundra = 0.6);
    assert_eq!(
        land(&tundra, &climate(-8.0, -30.0, 1.0)),
        LandCoverClass::Tundra
    );
    let sand = only(|l| l.sand = 0.95);
    assert_eq!(
        land(&sand, &climate(25.0, 14.0, 0.05)),
        LandCoverClass::HotDesert
    );
    assert_eq!(
        land(&sand, &climate(6.0, -10.0, 0.05)),
        LandCoverClass::ColdDesert
    );
    let rock = only(|l| l.bare_rock = 0.9);
    assert_eq!(
        land(&rock, &climate(-5.0, -20.0, 0.9)),
        LandCoverClass::BareRock
    );
    let snow = only(|l| l.snow = 0.7);
    assert_eq!(
        land(&snow, &climate(-15.0, -30.0, 2.0)),
        LandCoverClass::Snow
    );
    let ice = only(|l| l.glacier = 1.0);
    assert_eq!(
        land(&ice, &climate(-25.0, -40.0, 2.0)),
        LandCoverClass::GlacierIce
    );
    let cl = climate(15.0, 10.0, 1.0);
    let water = LandCover::default();
    let sea = |ice: f64, depth: f64| classify_land_cover(0.2, &water, ice, depth, &cl);
    assert_eq!(sea(0.8, 3000.0), LandCoverClass::SeaIce);
    assert_eq!(sea(0.0, 10.0), LandCoverClass::ShallowSea);
    assert_eq!(sea(0.0, 120.0), LandCoverClass::ContinentalShelf);
    assert_eq!(sea(0.0, 3000.0), LandCoverClass::Ocean);
    assert_eq!(sea(0.0, 6000.0), LandCoverClass::DeepOcean);
}

#[test]
fn composite_returns_class_and_packed_rgb_per_cell() {
    let p = steep_peak_planet(16, 6_000.0);
    let s = p.sweep();
    let n = p.mesh.cell_count();
    let table = ReflectanceTable::earthlike().unwrap();
    let zero = vec![0.0; n];
    let glacier: Vec<f64> = s
        .glaciated
        .iter()
        .map(|&g| if g { 1.0 } else { 0.0 })
        .collect();
    let comp = render_composite(
        &p.mesh,
        &table,
        &s,
        &SatelliteInputs {
            elevation_m: &p.elevation_m,
            land_frac: &p.land_frac,
            sea_ice_cover: &zero,
            glacier_frac: &glacier,
            bio_cover: 1.0,
        },
    )
    .unwrap();
    assert_eq!(comp.land_cover_class.len(), n);
    let packed = comp.satellite_rgb();
    assert_eq!(packed.len(), n);
    let mut seen = [0usize; 18];
    for c in 0..n {
        assert_eq!(packed[c], pack_rgb(comp.rgb[c]));
        let class = LandCoverClass::from_code(comp.land_cover_class[c]).unwrap();
        seen[class.code() as usize] += 1;
        let water = p.land_frac[c] < 0.5;
        assert_eq!(
            class.group() == LandCoverGroup::Sea,
            water,
            "cell {c}: {class:?}"
        );
        if !water && s.glaciated[c] {
            assert_eq!(class, LandCoverClass::GlacierIce);
        }
        assert_ne!(class, LandCoverClass::VolcanicRock);
        assert_ne!(class, LandCoverClass::SaltFlat);
    }
    // The 4 km abyss is ocean; the continent shows several biomes.
    assert!(seen[LandCoverClass::Ocean as usize] > n / 2, "{seen:?}");
    let land_kinds = seen[..11].iter().filter(|&&k| k > 0).count();
    assert!(land_kinds >= 3, "{seen:?}");
}

#[test]
fn snowball_frozen_planet_keeps_moisture_iterates_non_negative() {
    let mut p = steep_peak_planet(16, 8_000.0);
    // Deep Snowball Earth: all sea-level temperatures well below freezing and full sea ice.
    for m in 0..12 {
        for c in 0..p.mesh.cell_count() {
            p.monthly_t_sl_k[m][c] = 215.0;
            p.monthly_sea_ice[m][c] = 1.0;
        }
    }
    let s = p.sweep();
    for m in 0..12 {
        let rep = &s.solver_reports[m];
        assert!(
            rep.min_vapour_kg_m2 >= 0.0 && rep.min_cloud_kg_m2 >= 0.0,
            "month {m}: negative moisture state {rep:?}"
        );
        assert!(rep.rel_residual <= 1e-10, "month {m}: {rep:?}");
    }
}
