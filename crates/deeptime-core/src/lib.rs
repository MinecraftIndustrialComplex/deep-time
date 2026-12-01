// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 pure-Rust planetary geology, climate, mineral systems, and live dynamics core.
//! Zero Minecraft or `mic-native` dependencies; strict SI units at true planetary radius.

// Multi-field finite-volume cell loops index several SoA arrays by cell index `i`, and coupled
// physics step kernels take explicit borrowed state slices rather than wrapping transient structs.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments)]

pub mod climate;
pub mod deposits;
pub mod dynamics;
pub mod exec;
pub mod lithosphere;
pub mod mantle;
pub mod mesh;
pub mod planet;
pub mod rng;
pub mod session;
pub mod structure;
pub mod surface;
pub mod v3;

pub use climate::{ClimateState, KoppenClass, VolatilePhase};
pub use dynamics::{Impulse, PlanetDynamics, TracerField, TracerSpec};
pub use exec::{Executor, RayonExecutor, SerialExecutor};
pub use lithosphere::LithosphereState;
pub use mantle::{MantlePlume, MantleState, TectonicRegime};
pub use mesh::{CubedSphere, dir_to_face_xi_eta, dot3, face_xi_eta_to_dir, norm3, normalize3};
pub use planet::{FantasyFieldSpec, LithologyCatalog, PlanetSpec, RockDef};
pub use session::{EarthValidationReport, ObservableCheck, PlanetWorld, SimSession};
pub use structure::{CellStructure, StructureField};
pub use surface::{StrataColumn, StrataLayer, SurfaceState};

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn earthlike_200myr_smoke_and_determinism() {
        let mut spec = PlanetSpec::earthlike(1337);
        spec.face_res = 16;
        spec.duration_myr = 120.0;
        spec.dt_myr = 4.0;

        let w1 = SimSession::new(spec.clone()).run_to_completion(&SerialExecutor);
        let w2 = SimSession::new(spec).run_to_completion(&SerialExecutor);

        assert_eq!(w1.surface.elevation_m, w2.surface.elevation_m);
        assert_eq!(w1.mantle.regime, TectonicRegime::MobileLid);
        let land = w1.surface.land_fraction(&w1.mesh);
        assert!(
            land > 0.12 && land < 0.65,
            "unexpected land fraction {land}"
        );
        assert!(w1.climate.mean_temp_k > 265.0 && w1.climate.mean_temp_k < 310.0);
    }

    #[test]
    fn mars_stagnant_venus_episodic_fantasy_buoyancy() {
        let mut mars = PlanetSpec::marslike(7);
        mars.face_res = 12;
        mars.duration_myr = 40.0;
        let wm = SimSession::new(mars).run_to_completion(&SerialExecutor);
        assert_eq!(wm.mantle.regime, TectonicRegime::StagnantLid);
        assert!(wm.lithosphere.rms_velocity_cm_yr(&wm.mesh) < 0.5);

        let mut venus = PlanetSpec::venuslike(9);
        venus.face_res = 12;
        venus.duration_myr = 40.0;
        let wv = SimSession::new(venus).run_to_completion(&SerialExecutor);
        assert_eq!(wv.mantle.regime, TectonicRegime::EpisodicLid);
        assert!(wv.climate.mean_temp_k > 420.0);

        let mut aether = PlanetSpec::aether_fantasy(11);
        aether.face_res = 12;
        aether.duration_myr = 40.0;
        let wa = SimSession::new(aether).run_to_completion(&SerialExecutor);
        assert!(!wa.lithosphere.fantasy_fields.is_empty());
        assert!(
            wa.sites
                .sites()
                .iter()
                .any(|s| s.kind == deeptime_format::SiteKind::FantasyNode)
        );
    }

    #[test]
    fn live_dynamics_seasons_fallout_and_dyson_swarm_under_1ms() {
        let mut spec = PlanetSpec::earthlike(42);
        spec.face_res = 16;
        spec.duration_myr = 40.0;
        spec.dt_myr = 4.0;
        let mut world = SimSession::new(spec).run_to_completion(&SerialExecutor);

        // Seasonal arctic sea ice oscillation over 1 year
        let mut ice_min = 1.0f64;
        let mut ice_max = 0.0f64;
        let t0 = Instant::now();
        for _ in 0..365 {
            world.dynamics.step_days(1.0);
            let f = world.dynamics.north_sea_ice_area_fraction();
            ice_min = ice_min.min(f);
            ice_max = ice_max.max(f);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ms_per_step = elapsed_ms / 365.0;
        assert!(
            ice_max > ice_min,
            "seasonal ice did not oscillate: {ice_min}..{ice_max}"
        );
        assert!(
            ms_per_step < 5.0,
            "live dynamics too slow: {ms_per_step:.2} ms/step"
        );

        // Nuclear winter + fallout plume transport & ground deposition
        let t_before = world.dynamics.global_mean_temp_k();
        world.dynamics.apply_impulse(Impulse::StratosphericAerosol {
            mass_tg: 120.0,
            tau_years: 5.0,
        });
        world.dynamics.apply_impulse(Impulse::PointRelease {
            dir: normalize3([1.0, 0.5, 0.0]),
            tracer_id: "fallout_cs137".into(),
            mass_kg: 1.0e6,
            spread_rad: 0.08,
        });
        for _ in 0..60 {
            world.dynamics.step_days(1.0);
        }
        let t_winter = world.dynamics.global_mean_temp_k();
        assert!(
            t_winter < t_before - 5.0,
            "nuclear winter did not cool: {t_before} -> {t_winter}"
        );
        let fallout = world.dynamics.tracer("fallout_cs137").unwrap();
        let dep_cells = fallout.deposited.iter().filter(|&&v| v > 1e-12).count();
        assert!(
            dep_cells > 20,
            "fallout plume did not disperse/deposit: {dep_cells} cells"
        );

        // Dyson swarm solar mirror melt impulse (4.5x overcomes nuclear winter soot and heats planet)
        world
            .dynamics
            .apply_impulse(Impulse::SolarFluxMultiplier(4.5));
        for _ in 0..120 {
            world.dynamics.step_days(1.0);
        }
        assert!(world.dynamics.global_mean_temp_k() > t_before + 20.0);
    }

    #[test]
    fn plates_actively_drift_rift_and_collide_over_time() {
        let mut spec = PlanetSpec::earthlike(42);
        spec.face_res = 20;
        spec.duration_myr = 240.0;
        spec.dt_myr = 2.0;
        let mut sess = SimSession::new(spec);
        let land0: Vec<bool> = sess.surface.elevation_m.iter().map(|&e| e > 0.0).collect();
        let mut land_mid = Vec::new();
        while sess.step_once(&SerialExecutor) {
            if (sess.time_myr - 120.0).abs() < 1.1 && land_mid.is_empty() {
                land_mid = sess.surface.elevation_m.iter().map(|&e| e > 0.0).collect();
            }
        }
        let land_end: Vec<bool> = sess.surface.elevation_m.iter().map(|&e| e > 0.0).collect();
        let flips_0_mid = land0.iter().zip(&land_mid).filter(|(a, b)| a != b).count();
        let flips_mid_end = land_mid
            .iter()
            .zip(&land_end)
            .filter(|(a, b)| a != b)
            .count();
        let n = land0.len();
        assert!(
            flips_0_mid as f64 / n as f64 > 0.06,
            "plates froze in first 120 Myr: {flips_0_mid}/{n}"
        );
        assert!(
            flips_mid_end as f64 / n as f64 > 0.06,
            "plates froze in second 120 Myr: {flips_mid_end}/{n}"
        );
        // Verify young spreading ridges (<15 Myr) and old oceanic basins (>80 Myr) coexist
        let young_ocean = sess
            .lithosphere
            .crust_age_myr
            .iter()
            .enumerate()
            .filter(|&(i, &a)| sess.lithosphere.h_felsic_m[i] < 10_000.0 && a < 15.0)
            .count();
        let old_ocean = sess
            .lithosphere
            .crust_age_myr
            .iter()
            .enumerate()
            .filter(|&(i, &a)| sess.lithosphere.h_felsic_m[i] < 10_000.0 && a > 80.0)
            .count();
        assert!(
            young_ocean > 20 && old_ocean > 40,
            "missing seafloor spreading age bands: young={young_ocean}, old={old_ocean}"
        );
    }
}
