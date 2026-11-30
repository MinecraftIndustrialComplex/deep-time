// SPDX-License-Identifier: MPL-2.0
//! Deterministic, checkpointable, resumable simulation session (`SimSession`), immutable
//! `PlanetWorld`, `.dtplanet` persistence, and academic Earth-observables validation suite.

use crate::climate::{ClimateState, KoppenClass};
use crate::deposits::populate_mineral_systems;
use crate::dynamics::PlanetDynamics;
use crate::exec::Executor;
use crate::lithosphere::LithosphereState;
use crate::mantle::MantleState;
use crate::mesh::CubedSphere;
use crate::planet::{LithologyCatalog, PlanetSpec};
use crate::rng::Rng;
use crate::structure::StructureField;
use crate::surface::SurfaceState;
use deeptime_format::{
    EventKind, EventLog, FORMAT_VERSION, LayerData, PlanetArchive, PlanetManifest, SiteRegistry,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct PlanetWorld {
    pub spec: PlanetSpec,
    pub mesh: CubedSphere,
    pub catalog: LithologyCatalog,
    pub simulated_myr: f64,
    pub mantle: MantleState,
    pub lithosphere: LithosphereState,
    pub surface: SurfaceState,
    pub climate: ClimateState,
    pub structure: StructureField,
    pub events: EventLog,
    pub sites: SiteRegistry,
    pub dynamics: PlanetDynamics,
}

impl PlanetWorld {
    pub fn manifest(&self) -> PlanetManifest {
        let min_elev = self
            .surface
            .elevation_m
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let max_elev = self
            .surface
            .elevation_m
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let mut metadata = BTreeMap::new();
        metadata.insert("phase".into(), format!("{:?}", self.climate.phase));
        metadata.insert("pco2_bar".into(), format!("{:.6}", self.climate.pco2_bar));
        metadata.insert(
            "rms_plate_cm_yr".into(),
            format!("{:.2}", self.lithosphere.rms_velocity_cm_yr(&self.mesh)),
        );
        PlanetManifest {
            format_version: FORMAT_VERSION,
            preset: self.spec.preset.clone(),
            seed: self.spec.seed,
            face_res: self.mesh.face_res,
            radius_m: self.spec.radius_m,
            gravity_m_s2: self.spec.gravity_m_s2,
            simulated_myr: self.simulated_myr,
            regime: self.mantle.regime.as_str().into(),
            land_fraction: self.surface.land_fraction(&self.mesh),
            mean_temp_k: self.climate.mean_temp_k,
            min_elev_m: min_elev,
            max_elev_m: max_elev,
            sea_level_m: self.surface.sea_level_m,
            layers: vec![
                "elevation_m".into(),
                "water_depth_m".into(),
                "h_felsic_m".into(),
                "h_mafic_m".into(),
                "h_sed_m".into(),
                "crust_age_myr".into(),
                "temp_mean_k".into(),
                "precip_m_yr".into(),
                "discharge_m3_s".into(),
                "glacial_erosion_m".into(),
                "surface_rock_id".into(),
                "koppen".into(),
            ],
            metadata,
        }
    }

    pub fn save_archive(&self, dir: impl AsRef<Path>) -> io::Result<()> {
        let archive = PlanetArchive::create(dir)?;
        archive.write_manifest(&self.manifest())?;
        let n = self.mesh.face_res;
        archive.write_layer(
            "elevation_m",
            n,
            &LayerData::F32(self.surface.elevation_m.clone()),
        )?;
        archive.write_layer(
            "water_depth_m",
            n,
            &LayerData::F32(self.surface.water_depth_m.clone()),
        )?;
        archive.write_layer(
            "h_felsic_m",
            n,
            &LayerData::F32(self.lithosphere.h_felsic_m.clone()),
        )?;
        archive.write_layer(
            "h_mafic_m",
            n,
            &LayerData::F32(self.lithosphere.h_mafic_m.clone()),
        )?;
        archive.write_layer(
            "h_sed_m",
            n,
            &LayerData::F32(self.lithosphere.h_sed_m.clone()),
        )?;
        archive.write_layer(
            "crust_age_myr",
            n,
            &LayerData::F32(self.lithosphere.crust_age_myr.clone()),
        )?;
        archive.write_layer(
            "temp_mean_k",
            n,
            &LayerData::F32(self.climate.temp_mean_k.clone()),
        )?;
        archive.write_layer(
            "precip_m_yr",
            n,
            &LayerData::F32(self.climate.precip_m_yr.clone()),
        )?;
        archive.write_layer(
            "discharge_m3_s",
            n,
            &LayerData::F32(self.surface.discharge_m3_s.clone()),
        )?;
        archive.write_layer(
            "glacial_erosion_m",
            n,
            &LayerData::F32(self.surface.glacial_erosion_m.clone()),
        )?;
        archive.write_layer(
            "surface_rock_id",
            n,
            &LayerData::U16(self.surface.surface_rock_id.clone()),
        )?;
        archive.write_layer("koppen", n, &LayerData::U8(self.climate.koppen.clone()))?;
        archive.write_events(&self.events)?;
        archive.write_sites(&self.sites)?;
        Ok(())
    }

    /// Computes Earth-observables academic validation metrics against published planetary baselines.
    pub fn validate_earth_observables(&self, wall_time_s: f64) -> EarthValidationReport {
        let n = self.mesh.cell_count;
        let land_fraction = self.surface.land_fraction(&self.mesh);
        let rms_vel_cm_yr = self.lithosphere.rms_velocity_cm_yr(&self.mesh);

        // Mean continental vs oceanic crust thickness
        let mut cont_sum = 0.0;
        let mut cont_area = 0.0;
        let mut ocean_sum = 0.0;
        let mut ocean_area = 0.0;
        let mut min_elev = f32::INFINITY;
        let mut max_elev = f32::NEG_INFINITY;
        let mut koppen_set = HashSet::new();

        // Hypsometry bimodality check: area in shelf/lowland [-500..+1500m] vs abyssal [-5500..-2000m]
        // vs mid-slope [-2000..-500m]
        let mut area_land_shelf = 0.0;
        let mut area_slope = 0.0;
        let mut area_abyssal = 0.0;
        let mut total_area = 0.0;

        for i in 0..n {
            let a = self.mesh.area_unit[i];
            let e = self.surface.elevation_m[i];
            min_elev = min_elev.min(e);
            max_elev = max_elev.max(e);
            total_area += a;

            if (-500.0..1800.0).contains(&e) {
                area_land_shelf += a;
            } else if (-2000.0..=-500.0).contains(&e) {
                area_slope += a;
            } else if (-6000.0..-2000.0).contains(&e) {
                area_abyssal += a;
            }

            let c_km = self.lithosphere.total_crust_m(i) as f64 * 1e-3;
            if self.lithosphere.h_felsic_m[i] > 14_000.0 {
                cont_sum += c_km * a;
                cont_area += a;
            } else {
                ocean_sum += c_km * a;
                ocean_area += a;
            }
            if self.climate.koppen[i] != KoppenClass::Ocean as u8 {
                koppen_set.insert(self.climate.koppen[i]);
            }
        }

        let mean_cont_crust_km = if cont_area > 0.0 {
            cont_sum / cont_area
        } else {
            0.0
        };
        let mean_ocean_crust_km = if ocean_area > 0.0 {
            ocean_sum / ocean_area
        } else {
            0.0
        };
        // Normalized densities per km of elevation band
        let d_land = (area_land_shelf / total_area) / 2.3;
        let d_slope = (area_slope / total_area) / 1.5;
        let d_abyssal = (area_abyssal / total_area) / 4.0;
        let hypsometry_bimodal = d_land > d_slope * 1.05 && d_abyssal > d_slope * 1.05;

        let checks = vec![
            ObservableCheck::new(
                "tectonic_regime",
                self.mantle.regime.as_str() == "mobile_lid",
                self.mantle.regime.as_str(),
                "mobile_lid",
            ),
            ObservableCheck::new(
                "land_fraction",
                (0.18..=0.45).contains(&land_fraction),
                format!("{:.1}%", land_fraction * 100.0),
                "18-45% (Earth 29%)",
            ),
            ObservableCheck::new(
                "hypsometry_bimodal",
                hypsometry_bimodal,
                format!("land={d_land:.3} slope={d_slope:.3} abyss={d_abyssal:.3}"),
                "bimodal shelf & abyssal peaks",
            ),
            ObservableCheck::new(
                "cont_crust_km",
                (28.0..=52.0).contains(&mean_cont_crust_km),
                format!("{mean_cont_crust_km:.1} km"),
                "28-52 km (Earth ~38 km)",
            ),
            ObservableCheck::new(
                "ocean_crust_km",
                (5.5..=12.0).contains(&mean_ocean_crust_km),
                format!("{mean_ocean_crust_km:.1} km"),
                "5.5-12 km (Earth ~7 km)",
            ),
            ObservableCheck::new(
                "max_elevation_m",
                (3000.0..=11500.0).contains(&max_elev),
                format!("{max_elev:.0} m"),
                "3000-11500 m (Earth 8848 m)",
            ),
            ObservableCheck::new(
                "min_bathymetry_m",
                (-12000.0..=-3200.0).contains(&min_elev),
                format!("{min_elev:.0} m"),
                "-12000..-3200 m (Earth -10984 m)",
            ),
            ObservableCheck::new(
                "rms_plate_speed_cm_yr",
                (0.8..=12.0).contains(&rms_vel_cm_yr),
                format!("{rms_vel_cm_yr:.2} cm/yr"),
                "0.8-12 cm/yr (Earth ~4.5)",
            ),
            ObservableCheck::new(
                "mean_surface_temp_k",
                (278.0..=298.0).contains(&self.climate.mean_temp_k),
                format!("{:.1} K", self.climate.mean_temp_k),
                "278-298 K (Earth 288 K)",
            ),
            ObservableCheck::new(
                "eq_pole_gradient_k",
                (22.0..=68.0).contains(&self.climate.eq_pole_diff_k),
                format!("{:.1} K", self.climate.eq_pole_diff_k),
                "22-68 K (Earth ~44 K)",
            ),
            ObservableCheck::new(
                "koppen_land_diversity",
                koppen_set.len() >= 5,
                format!("{} classes", koppen_set.len()),
                ">= 5 Koppen classes",
            ),
            ObservableCheck::new(
                "mineral_sites",
                self.sites.sites().len() >= 10,
                format!("{} sites", self.sites.sites().len()),
                ">= 10 mineral sites",
            ),
        ];

        let passed = checks.iter().filter(|c| c.pass).count();
        let total = checks.len();
        EarthValidationReport {
            preset: self.spec.preset.clone(),
            seed: self.spec.seed,
            face_res: self.mesh.face_res,
            cell_count: n,
            simulated_myr: self.simulated_myr,
            wall_time_s,
            passed,
            total,
            checks,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObservableCheck {
    pub name: String,
    pub pass: bool,
    pub observed: String,
    pub target: String,
}

impl ObservableCheck {
    fn new(name: &str, pass: bool, observed: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pass,
            observed: observed.into(),
            target: target.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EarthValidationReport {
    pub preset: String,
    pub seed: u64,
    pub face_res: usize,
    pub cell_count: usize,
    pub simulated_myr: f64,
    pub wall_time_s: f64,
    pub passed: usize,
    pub total: usize,
    pub checks: Vec<ObservableCheck>,
}

/// Resumable, budget-steppable planetary simulation session.
pub struct SimSession {
    pub spec: PlanetSpec,
    pub mesh: CubedSphere,
    pub catalog: LithologyCatalog,
    pub rng: Rng,
    pub time_myr: f64,
    pub step_index: u64,
    pub mantle: MantleState,
    pub lithosphere: LithosphereState,
    pub surface: SurfaceState,
    pub climate: ClimateState,
    pub events: EventLog,
    pub sites: SiteRegistry,
    pub finalized: bool,
}

impl SimSession {
    pub fn new(spec: PlanetSpec) -> Self {
        let mesh = CubedSphere::new(spec.face_res);
        let catalog = LithologyCatalog::earthlike_default();
        let mut rng = Rng::new(spec.seed);
        let mantle = MantleState::new(&mesh, &spec, &mut rng);
        let lithosphere = LithosphereState::new(&mesh, &spec, &mut rng);
        let surface = SurfaceState::new(&mesh, &spec, &lithosphere, &mantle, &catalog);
        let mut climate = ClimateState::new(&mesh, &spec);
        climate.solve(&mesh, &spec, &surface, 0.0);

        let mut events = EventLog::new();
        events.push(
            0.0,
            EventKind::RegimeTransition,
            [0.0, 1.0, 0.0],
            (spec.radius_m * 1e-3) as f32,
            1.0,
            format!(
                "Initial planetary state: {} ({})",
                spec.preset,
                mantle.regime.as_str()
            ),
        );

        Self {
            spec,
            mesh,
            catalog,
            rng,
            time_myr: 0.0,
            step_index: 0,
            mantle,
            lithosphere,
            surface,
            climate,
            events,
            sites: SiteRegistry::new(),
            finalized: false,
        }
    }

    pub fn progress(&self) -> f64 {
        (self.time_myr / self.spec.duration_myr.max(1e-6)).clamp(0.0, 1.0)
    }

    pub fn is_complete(&self) -> bool {
        self.time_myr >= self.spec.duration_myr - 1e-6
    }

    /// Advances the planetary history by one macro step (`dt_myr`).
    pub fn step_once(&mut self, exec: &dyn Executor) -> bool {
        if self.is_complete() {
            return false;
        }
        let dt = self
            .spec
            .dt_myr
            .min(self.spec.duration_myr - self.time_myr)
            .max(0.1);
        let (_, fant_heat, _) = self.lithosphere.fantasy_couplings(&self.spec);

        self.mantle.step(
            &self.mesh,
            &self.spec,
            self.time_myr,
            dt,
            &self.lithosphere.h_felsic_m,
            &self.lithosphere.subduction_flux,
            &fant_heat,
            &mut self.rng,
            &mut self.events,
        );

        self.lithosphere.step(
            &self.mesh,
            &self.spec,
            &self.mantle,
            self.time_myr,
            dt,
            &mut self.rng,
            &mut self.events,
            exec,
        );

        // Re-solve climate every 5 steps (~10 Myr) or on the final step
        if self.step_index.is_multiple_of(5) || self.time_myr + dt >= self.spec.duration_myr - 1e-6
        {
            self.climate
                .solve(&self.mesh, &self.spec, &self.surface, dt * 5.0);
        }

        self.surface.step(
            &self.mesh,
            &self.spec,
            &mut self.lithosphere,
            &self.mantle,
            &self.climate,
            &self.catalog,
            self.time_myr,
            dt,
            &mut self.rng,
            &mut self.events,
        );

        // Record major orogeny events occasionally
        if self.step_index.is_multiple_of(25)
            && let Some((idx, &max_h)) = self
                .surface
                .elevation_m
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
            && max_h > 4200.0
        {
            self.events.push(
                self.time_myr,
                EventKind::Orogeny,
                self.mesh.pos[idx],
                450.0,
                max_h / 8000.0,
                format!("Major collisional orogeny peak ({max_h:.0} m)"),
            );
        }

        self.time_myr += dt;
        self.step_index += 1;
        true
    }

    /// Runs incremental steps within a wall-clock budget (for 20h background exoplanet generation).
    pub fn step_budget(&mut self, max_budget: Duration, exec: &dyn Executor) -> usize {
        let start = Instant::now();
        let mut count = 0;
        while !self.is_complete() {
            self.step_once(exec);
            count += 1;
            if start.elapsed() >= max_budget {
                break;
            }
        }
        count
    }

    /// Runs to completion and builds the final immutable `PlanetWorld` (including Noddy structures,
    /// mineral systems, and initialized live `PlanetDynamics`).
    pub fn run_to_completion(mut self, exec: &dyn Executor) -> PlanetWorld {
        while self.step_once(exec) {}
        self.finalize()
    }

    pub fn finalize(mut self) -> PlanetWorld {
        if !self.finalized {
            self.climate
                .solve(&self.mesh, &self.spec, &self.surface, 0.0);
            populate_mineral_systems(
                &self.mesh,
                &self.spec,
                &self.lithosphere,
                &self.surface,
                &self.climate,
                &self.catalog,
                &mut self.rng,
                &mut self.events,
                &mut self.sites,
            );
            self.finalized = true;
        }
        let structure = StructureField::from_planet(
            &self.mesh,
            &self.lithosphere,
            &self.surface,
            &self.catalog,
            self.spec.seed,
        );
        let live_res = self.mesh.face_res.clamp(12, 20);
        let dynamics = PlanetDynamics::from_planet(
            &self.mesh,
            &self.spec,
            &self.surface,
            &self.climate,
            live_res,
        );
        PlanetWorld {
            spec: self.spec,
            mesh: self.mesh,
            catalog: self.catalog,
            simulated_myr: self.time_myr,
            mantle: self.mantle,
            lithosphere: self.lithosphere,
            surface: self.surface,
            climate: self.climate,
            structure,
            events: self.events,
            sites: self.sites,
            dynamics,
        }
    }
}
