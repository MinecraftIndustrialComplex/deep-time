// SPDX-License-Identifier: MPL-2.0
//! Live real-time planetary dynamics (`PlanetDynamics`) on a coarse cubed-sphere (<1 ms/step).
//!
//! Handles seasonal arctic/antarctic ice-cap advance & retreat, stratospheric aerosol cooling
//! (nuclear winter / supervolcanoes), Dyson-swarm solar flux forcing, and a generic 2D spherical
//! advection-diffusion-decay-rain-washout tracer solver (nuclear fallout, volcanic ash,
//! industrial pollution, fantasy miasma/mana plumes).

use crate::climate::ClimateState;
use crate::mesh::{CubedSphere, dot3};
use crate::planet::PlanetSpec;
use crate::surface::SurfaceState;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TracerSpec {
    pub id: String,
    pub name: String,
    /// Radioactive/chemical decay half-life in days (`<= 0` means no decay).
    pub half_life_days: f32,
    /// Dry gravitational settling fraction per day (`0..1`).
    pub dry_dep_per_day: f32,
    /// Precipitation washout scavenging coefficient per meter of rain (`0..20`).
    pub wet_washout_per_m: f32,
    /// Lateral eddy diffusivity on the unit sphere (rad^2 / day).
    pub eddy_diff_rad2_day: f32,
}

impl TracerSpec {
    pub fn nuclear_fallout_cs137() -> Self {
        Self {
            id: "fallout_cs137".into(),
            name: "Cs-137 Nuclear Fallout".into(),
            half_life_days: 30.17 * 365.25,
            dry_dep_per_day: 0.08,
            wet_washout_per_m: 12.0,
            eddy_diff_rad2_day: 0.0045,
        }
    }

    pub fn volcanic_ash() -> Self {
        Self {
            id: "volcanic_ash".into(),
            name: "Volcanic Tephra Plume".into(),
            half_life_days: 0.0,
            dry_dep_per_day: 0.28,
            wet_washout_per_m: 18.0,
            eddy_diff_rad2_day: 0.003,
        }
    }

    pub fn fantasy_miasma() -> Self {
        Self {
            id: "aether_miasma".into(),
            name: "Arcane Corruption Plume".into(),
            half_life_days: 180.0,
            dry_dep_per_day: 0.04,
            wet_washout_per_m: 4.0,
            eddy_diff_rad2_day: 0.006,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TracerField {
    pub spec: TracerSpec,
    /// Airborne column burden in kg/m^2 (or arbitrary units/m^2).
    pub airborne: Vec<f32>,
    /// Cumulative surface ground deposition in kg/m^2.
    pub deposited: Vec<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Impulse {
    /// Scales incoming stellar irradiance (e.g. 0.5 = Dyson shade, 2.2 = Dyson solar mirror melt).
    SolarFluxMultiplier(f32),
    /// Injects stratospheric soot/sulfate aerosols (nuclear winter or supervolcano).
    /// `mass_tg`: teragrams of black carbon soot (5 Tg = regional nuclear winter, 150 Tg = global).
    StratosphericAerosol { mass_tg: f32, tau_years: f32 },
    /// Point release of a named tracer (nuclear detonation, volcano, smelter, magic rift).
    PointRelease {
        dir: [f64; 3],
        tracer_id: String,
        mass_kg: f32,
        /// Initial plume angular spread in radians (e.g. 0.05 rad).
        spread_rad: f32,
    },
    /// Localized planetary impact thermal + dust impulse.
    ImpactEvent { dir: [f64; 3], energy_joules: f64 },
}

#[derive(Clone, Debug)]
pub struct PlanetDynamics {
    pub mesh: CubedSphere,
    pub radius_m: f64,
    pub obliquity_rad: f64,
    pub solar_constant_w_m2: f64,
    pub orbital_days: f64,
    pub has_liquid_water: bool,

    pub day_of_year: f64,
    pub total_days: f64,
    pub epoch: u64,
    pub solar_flux_mult: f32,
    /// Stratospheric aerosol optical depth (0 = clear, 0.4 = severe nuclear winter, >1.5 = extreme).
    pub aerosol_tau: f32,
    pub aerosol_decay_days: f32,

    // Baseline geography resampled onto the coarse live mesh
    pub elevation_m: Vec<f32>,
    pub base_temp_mean_k: Vec<f32>,
    pub base_temp_amp_k: Vec<f32>,
    pub base_precip_m_day: Vec<f32>,
    pub wind_east_m_s: Vec<f32>,
    pub wind_north_m_s: Vec<f32>,

    // Live state fields
    pub temp_k: Vec<f32>,
    pub snow_depth_m: Vec<f32>,
    pub sea_ice_m: Vec<f32>,
    /// Local thermal anomaly from impacts or Dyson beam focus (K).
    pub local_heat_k: Vec<f32>,
    pub tracers: Vec<TracerField>,
}

impl PlanetDynamics {
    /// Creates a fast live dynamics state on a coarse cubed-sphere (`face_res = 20` -> 2,400 cells,
    /// ~0.2-0.5 ms per daily step).
    pub fn from_planet(
        macro_mesh: &CubedSphere,
        spec: &PlanetSpec,
        surface: &SurfaceState,
        climate: &ClimateState,
        live_face_res: usize,
    ) -> Self {
        let mesh = CubedSphere::new(live_face_res.clamp(8, 32));
        let n = mesh.cell_count;

        let elevation_m = macro_mesh.resample_to(&mesh, &surface.elevation_m);
        let base_temp_mean_k = macro_mesh.resample_to(&mesh, &climate.temp_mean_k);
        let summer = macro_mesh.resample_to(&mesh, &climate.temp_summer_k);
        let winter = macro_mesh.resample_to(&mesh, &climate.temp_winter_k);
        let base_temp_amp_k: Vec<f32> = (0..n)
            .map(|i| {
                let raw = 0.5 * (summer[i] - winter[i]).abs();
                // Polar night / midnight-sun insolation contrast gives high-latitude marginal seas
                // a realistic seasonal temperature swing (~8-14 K) driving annual sea-ice advance/retreat.
                let polar_floor =
                    (mesh.lat[i].abs().sin() * spec.obliquity_deg.to_radians().sin() * 28.0) as f32;
                raw.max(polar_floor)
            })
            .collect();
        let precip_yr = macro_mesh.resample_to(&mesh, &climate.precip_m_yr);
        let base_precip_m_day: Vec<f32> = precip_yr.iter().map(|&p| p / 365.25).collect();
        let wind_east_m_s = macro_mesh.resample_to(&mesh, &climate.wind_east_m_s);
        let wind_north_m_s = macro_mesh.resample_to(&mesh, &climate.wind_north_m_s);

        let mut snow_depth_m = vec![0.0f32; n];
        let mut sea_ice_m = vec![0.0f32; n];
        for i in 0..n {
            if base_temp_mean_k[i] < 271.5 && climate.phase.has_liquid_water() {
                if elevation_m[i] > 0.0 {
                    snow_depth_m[i] = 1.2;
                } else {
                    sea_ice_m[i] = 1.8;
                }
            }
        }

        let mut dyn_state = Self {
            mesh,
            radius_m: spec.radius_m,
            obliquity_rad: spec.obliquity_deg.to_radians(),
            solar_constant_w_m2: spec.solar_constant_w_m2,
            orbital_days: (spec.orbital_period_s / 86_400.0).max(10.0),
            has_liquid_water: climate.phase.has_liquid_water(),
            day_of_year: 0.0,
            total_days: 0.0,
            epoch: 0,
            solar_flux_mult: 1.0,
            aerosol_tau: 0.0,
            aerosol_decay_days: 5.0 * 365.25,
            elevation_m,
            base_temp_mean_k: base_temp_mean_k.clone(),
            base_temp_amp_k,
            base_precip_m_day,
            wind_east_m_s,
            wind_north_m_s,
            temp_k: base_temp_mean_k,
            snow_depth_m,
            sea_ice_m,
            local_heat_k: vec![0.0; n],
            tracers: Vec::new(),
        };
        // Register default fallout tracer slot lazily or on demand; start clean
        dyn_state.step_days(0.0);
        dyn_state
    }

    pub fn register_tracer(&mut self, spec: TracerSpec) -> usize {
        if let Some(pos) = self.tracers.iter().position(|t| t.spec.id == spec.id) {
            return pos;
        }
        let n = self.mesh.cell_count;
        self.tracers.push(TracerField {
            spec,
            airborne: vec![0.0; n],
            deposited: vec![0.0; n],
        });
        self.tracers.len() - 1
    }

    pub fn tracer(&self, id: &str) -> Option<&TracerField> {
        self.tracers.iter().find(|t| t.spec.id == id)
    }

    pub fn apply_impulse(&mut self, impulse: Impulse) {
        self.epoch += 1;
        match impulse {
            Impulse::SolarFluxMultiplier(mult) => {
                self.solar_flux_mult = mult.clamp(0.0, 20.0);
            }
            Impulse::StratosphericAerosol { mass_tg, tau_years } => {
                // Robock et al. / Toon et al. nuclear winter optical depth scaling:
                // ~5 Tg black carbon -> tau ~ 0.14 (-2 to -4 K); 150 Tg -> tau ~ 1.6 (-12 to -22 K).
                let add_tau = (mass_tg.max(0.0) * 0.012).min(4.0);
                self.aerosol_tau = (self.aerosol_tau + add_tau).min(5.0);
                self.aerosol_decay_days = (tau_years.max(0.25) * 365.25).min(3650.0);
            }
            Impulse::PointRelease {
                dir,
                tracer_id,
                mass_kg,
                spread_rad,
            } => {
                let idx = if let Some(i) = self.tracers.iter().position(|t| t.spec.id == tracer_id)
                {
                    i
                } else {
                    let spec = match tracer_id.as_str() {
                        "volcanic_ash" => TracerSpec::volcanic_ash(),
                        "aether_miasma" => TracerSpec::fantasy_miasma(),
                        _ => TracerSpec {
                            id: tracer_id.clone(),
                            ..TracerSpec::nuclear_fallout_cs137()
                        },
                    };
                    self.register_tracer(spec)
                };
                let spread = spread_rad.max(self.mesh.mean_dx_unit as f32 * 0.8) as f64;
                let r2 = self.radius_m * self.radius_m;
                let mut weights = vec![0.0f64; self.mesh.cell_count];
                let mut w_area_sum = 0.0;
                for i in 0..self.mesh.cell_count {
                    let ang = dot3(self.mesh.pos[i], dir).clamp(-1.0, 1.0).acos();
                    if ang < spread * 3.5 {
                        let g = (-0.5 * (ang / spread).powi(2)).exp();
                        weights[i] = g;
                        w_area_sum += g * self.mesh.area_unit[i] * r2;
                    }
                }
                if w_area_sum > 0.0 {
                    let scale = mass_kg as f64 / w_area_sum;
                    let field = &mut self.tracers[idx];
                    for (i, &w) in weights.iter().enumerate() {
                        if w > 0.0 {
                            field.airborne[i] += (w * scale) as f32;
                        }
                    }
                }
            }
            Impulse::ImpactEvent { dir, energy_joules } => {
                // Injects local thermal spike + global stratospheric dust
                let e_mt = (energy_joules / 4.184e15).max(1.0); // megatons TNT
                let dust_tg = (e_mt.powf(0.45) * 0.08).min(200.0) as f32;
                self.aerosol_tau = (self.aerosol_tau + dust_tg * 0.012).min(5.0);
                let spread = (0.04 * e_mt.ln().max(1.0)).clamp(0.05, 0.35);
                let peak_heat = (25.0 * e_mt.ln().max(1.0)).clamp(15.0, 900.0);
                for i in 0..self.mesh.cell_count {
                    let ang = dot3(self.mesh.pos[i], dir).clamp(-1.0, 1.0).acos();
                    if ang < spread * 3.0 {
                        let g = (-0.5 * (ang / spread).powi(2)).exp();
                        self.local_heat_k[i] += (peak_heat * g) as f32;
                    }
                }
            }
        }
    }

    /// Advances live planetary dynamics by `dt_days` (sub-stepping internally if `dt_days > 2.0`).
    pub fn step_days(&mut self, dt_days: f32) {
        let steps = ((dt_days / 2.0).ceil() as usize).max(1);
        let dt = dt_days / steps as f32;
        let n = self.mesh.cell_count;

        for _ in 0..steps {
            self.total_days += dt as f64;
            self.day_of_year = (self.day_of_year + dt as f64) % self.orbital_days;
            if dt > 0.0 {
                self.epoch += 1;
            }

            // Stratospheric aerosol exponential clearance
            if self.aerosol_tau > 1e-5 && dt > 0.0 {
                self.aerosol_tau *= (-dt / self.aerosol_decay_days.max(30.0)).exp();
            }

            // Global radiative forcing delta-T from solar flux multiplier (Dyson swarm) & aerosol optical depth
            let effective_s =
                (self.solar_flux_mult as f64) * (-0.55 * self.aerosol_tau as f64).exp();
            // Stefan-Boltzmann sensitivity around equilibrium: dT ~ T_eq * (S^0.25 - 1) * climate_feedback
            let rad_factor = effective_s.max(0.05).powf(0.25);

            // Seasonal phase (day 0 = vernal equinox; day ~91 = northern summer solstice)
            let season_sin = (2.0 * PI * self.day_of_year / self.orbital_days).sin();

            // 1. Update live temperature, snowpack, and sea ice caps!
            for i in 0..n {
                let hemi = if self.mesh.lat[i] >= 0.0 { 1.0 } else { -1.0 };
                let base_t = self.base_temp_mean_k[i] as f64
                    + (self.base_temp_amp_k[i] as f64) * hemi * season_sin;
                // Apply radiative forcing + local impact/beam heat
                let mut t_target = base_t * rad_factor + self.local_heat_k[i] as f64;
                // Ice-albedo amplification when aerosol cooling pushes sea ice equatorward
                if self.sea_ice_m[i] > 0.2 || self.snow_depth_m[i] > 0.2 {
                    t_target -= 2.5 * (self.aerosol_tau as f64).min(1.5);
                }

                // Thermal inertia relaxation (~12 days over land, ~45 days over ocean)
                let tau_t = if self.elevation_m[i] <= 0.0 {
                    40.0
                } else {
                    10.0
                };
                let alpha = (dt as f64 / tau_t).clamp(0.0, 1.0);
                let t_new = if dt <= 0.0 {
                    t_target
                } else {
                    self.temp_k[i] as f64 * (1.0 - alpha) + t_target * alpha
                };
                self.temp_k[i] = t_new.clamp(35.0, 2200.0) as f32;
                self.local_heat_k[i] *= (-dt / 60.0).exp();

                // Seasonal snowpack & arctic/antarctic sea-ice cap growth/retreat
                if self.has_liquid_water && dt > 0.0 {
                    if self.elevation_m[i] > 0.0 {
                        if t_new < 273.15 {
                            // Snowfall accumulation
                            let snow_add = self.base_precip_m_day[i] * dt * 8.0; // snow depth ~8x liquid eq
                            self.snow_depth_m[i] = (self.snow_depth_m[i] + snow_add).min(12.0);
                        } else {
                            // Positive degree-day melt
                            let melt = ((t_new - 273.15) * 0.028 * dt as f64) as f32;
                            self.snow_depth_m[i] = (self.snow_depth_m[i] - melt).max(0.0);
                        }
                    } else {
                        // Sea ice forms below -1.8 C (271.35 K) and melts above it!
                        if t_new < 271.35 {
                            let freeze = ((271.35 - t_new) * 0.0045 * dt as f64) as f32;
                            self.sea_ice_m[i] = (self.sea_ice_m[i] + freeze).min(4.5);
                        } else {
                            let melt = ((t_new - 271.35) * 0.015 * dt as f64) as f32;
                            self.sea_ice_m[i] = (self.sea_ice_m[i] - melt).max(0.0);
                        }
                    }
                }
            }

            // 2. Generic 2D spherical tracer advection + diffusion + radioactive decay + rain washout!
            if dt > 0.0 {
                let dt_s = dt as f64 * 86_400.0;
                for tracer in &mut self.tracers {
                    let mut next_air = vec![0.0f32; n];
                    let decay_mult = if tracer.spec.half_life_days > 0.0 {
                        (-2.0_f64.ln() * dt as f64 / tracer.spec.half_life_days as f64).exp()
                    } else {
                        1.0
                    };

                    for i in 0..n {
                        let c0 = tracer.airborne[i] as f64;
                        let ue = self.wind_east_m_s[i] as f64;
                        let vn = self.wind_north_m_s[i] as f64;
                        let wind3 = [
                            ue * self.mesh.east[i][0] + vn * self.mesh.north[i][0],
                            ue * self.mesh.east[i][1] + vn * self.mesh.north[i][1],
                            ue * self.mesh.east[i][2] + vn * self.mesh.north[i][2],
                        ];

                        // Conservative upwind FV advection + spherical eddy diffusion
                        let area_m2 = self.mesh.area_unit[i] * self.radius_m * self.radius_m;
                        let mut adv_flux = 0.0;
                        let mut diff_lap = 0.0;
                        for k in 0..4 {
                            let nb = self.mesh.nbr4[i][k];
                            let vn_out = dot3(wind3, self.mesh.edge_dir[i][k]);
                            let src = if vn_out >= 0.0 { i } else { nb };
                            let edge_m = self.mesh.edge_len_unit[i][k] * self.radius_m;
                            adv_flux -= vn_out * edge_m * dt_s * tracer.airborne[src] as f64;

                            diff_lap += ((tracer.airborne[nb] as f64 - c0)
                                / self.mesh.dist_unit[i][k])
                                * self.mesh.edge_len_unit[i][k];
                        }
                        diff_lap /= self.mesh.area_unit[i];

                        let c_adv = (c0
                            + adv_flux / area_m2
                            + tracer.spec.eddy_diff_rad2_day as f64 * dt as f64 * diff_lap)
                            .max(0.0);

                        // Dry settling + precipitation washout scavenging onto ground surface!
                        let rain_day = self.base_precip_m_day[i] as f64 * dt as f64;
                        let scavenge_rate = (tracer.spec.dry_dep_per_day as f64 * dt as f64
                            + tracer.spec.wet_washout_per_m as f64 * rain_day)
                            .clamp(0.0, 0.95);
                        let dep_add = c_adv * scavenge_rate;
                        let c_rem = (c_adv - dep_add) * decay_mult;

                        next_air[i] = c_rem as f32;
                        tracer.deposited[i] =
                            ((tracer.deposited[i] as f64 * decay_mult) + dep_add) as f32;
                    }
                    tracer.airborne = next_air;
                }
            }
        }
    }

    pub fn sea_ice_area_fraction(&self) -> f64 {
        let mut ice = 0.0;
        let mut total = 0.0;
        for i in 0..self.mesh.cell_count {
            if self.sea_ice_m[i] > 0.1 {
                ice += self.mesh.area_unit[i];
            }
            total += self.mesh.area_unit[i];
        }
        ice / total
    }

    pub fn north_sea_ice_area_fraction(&self) -> f64 {
        let mut ice = 0.0;
        let mut total = 0.0;
        for i in 0..self.mesh.cell_count {
            if self.mesh.lat[i] > 0.0 {
                if self.sea_ice_m[i] > 0.1 {
                    ice += self.mesh.area_unit[i];
                }
                total += self.mesh.area_unit[i];
            }
        }
        ice / total
    }

    pub fn global_mean_temp_k(&self) -> f64 {
        let mut sum = 0.0;
        let mut asum = 0.0;
        for i in 0..self.mesh.cell_count {
            sum += self.temp_k[i] as f64 * self.mesh.area_unit[i];
            asum += self.mesh.area_unit[i];
        }
        sum / asum
    }
}
