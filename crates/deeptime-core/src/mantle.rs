// SPDX-License-Identifier: MPL-2.0
//! 1D core-mantle thermal evolution (Stevenson/Korenaga/Nimmo), endogenous tectonic regime
//! scaling (Moresi & Solomatov / Foley), and 2D spherical convective mantle buoyancy shell
//! (continental thermal blanketing, cold slab chilling, dynamic topography, and CMB plumes/LIPs).

use crate::mesh::{CubedSphere, dot3, normalize3};
use crate::planet::PlanetSpec;
use crate::rng::{Rng, fbm3};
use deeptime_format::{EventKind, EventLog};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TectonicRegime {
    MobileLid,
    EpisodicLid,
    StagnantLid,
}

impl TectonicRegime {
    pub fn as_str(&self) -> &'static str {
        match self {
            TectonicRegime::MobileLid => "mobile_lid",
            TectonicRegime::EpisodicLid => "episodic_lid",
            TectonicRegime::StagnantLid => "stagnant_lid",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MantlePlume {
    pub id: u32,
    pub dir: [f64; 3],
    pub radius_rad: f32,
    /// Excess potential temperature at plume head/tail in K (150..350 K).
    pub excess_temp_k: f32,
    pub age_myr: f32,
    pub max_age_myr: f32,
    pub is_lip_head: bool,
}

#[derive(Clone, Debug)]
pub struct MantleState {
    pub t_mantle_k: f64,
    pub t_cmb_k: f64,
    pub q_rad_w_kg: f64,
    pub q_surface_w_m2: f64,
    pub rayleigh: f64,
    pub conv_stress_mpa: f64,
    pub regime: TectonicRegime,
    /// Episodic-lid overturn timer (0..1); spikes into active overturn when >= 1.
    pub episodic_buildup: f64,
    pub overturn_active_myr: f64,
    /// 2D spherical upper-mantle temperature anomaly `delta_T_m` in K (`-250..+250 K`).
    pub delta_t_k: Vec<f32>,
    /// Dynamic topography contribution in meters (`-1200..+1500 m`).
    pub dyn_topo_m: Vec<f32>,
    pub plumes: Vec<MantlePlume>,
    next_plume_id: u32,
}

impl MantleState {
    pub fn new(mesh: &CubedSphere, spec: &PlanetSpec, rng: &mut Rng) -> Self {
        let n = mesh.cell_count;
        let mut delta_t_k = vec![0.0f32; n];
        let mut dyn_topo_m = vec![0.0f32; n];

        // Long-wavelength degree 2-5 convective structure (Earth-like LLSVP + upwelling pattern).
        let seed_conv = spec.seed.wrapping_add(0x4D41_4E54_4C45);
        for i in 0..n {
            let p = mesh.pos[i];
            let dt = fbm3([p[0] * 1.9, p[1] * 1.9, p[2] * 1.9], seed_conv, 3, 2.0, 0.5) * 145.0;
            delta_t_k[i] = dt as f32;
            dyn_topo_m[i] = (dt * 4.5) as f32;
        }

        // Seed initial mantle plumes (3 to 5 active hotspots).
        let num_plumes = 4;
        let mut plumes = Vec::with_capacity(num_plumes);
        for k in 0..num_plumes {
            plumes.push(MantlePlume {
                id: k as u32 + 1,
                dir: rng.unit_sphere(),
                radius_rad: rng.range_f64(0.06, 0.12) as f32,
                excess_temp_k: rng.range_f64(180.0, 290.0) as f32,
                age_myr: rng.range_f64(0.0, 60.0) as f32,
                max_age_myr: rng.range_f64(90.0, 180.0) as f32,
                is_lip_head: false,
            });
        }

        let mut s = Self {
            t_mantle_k: spec.initial_mantle_temp_k,
            t_cmb_k: spec.initial_mantle_temp_k * 2.15,
            q_rad_w_kg: 7.4e-12 * spec.radiogenic_heat_scale,
            q_surface_w_m2: 0.085,
            rayleigh: 1.0e7,
            conv_stress_mpa: 60.0,
            regime: TectonicRegime::MobileLid,
            episodic_buildup: 0.0,
            overturn_active_myr: 0.0,
            delta_t_k,
            dyn_topo_m,
            plumes,
            next_plume_id: num_plumes as u32 + 1,
        };
        s.update_1d_diagnostics(spec, 0.0);
        s
    }

    fn update_1d_diagnostics(&mut self, spec: &PlanetSpec, time_myr: f64) {
        // Radiogenic heat decay (weighted blend of 238U, 235U, 232Th, 40K; effective half-life ~2.6 Gyr).
        let decay = (-time_myr * (2.0_f64.ln() / 2600.0)).exp();
        self.q_rad_w_kg = 7.4e-12 * spec.radiogenic_heat_scale * decay;

        // Arrhenius upper-mantle viscosity relative to Earth reference (1e21 Pa*s at 1620 K).
        let t_ref = 1620.0;
        let ea_over_r = 36_000.0; // E_a / R_g ~ 300 kJ/mol / 8.314
        let visc_factor = (ea_over_r * (1.0 / self.t_mantle_k.max(900.0) - 1.0 / t_ref))
            .clamp(-12.0, 18.0)
            .exp();
        let eta_m = 1.0e21 * visc_factor;

        let d_m = spec.radius_m * (1.0 - spec.core_radius_frac);
        let alpha_m = 3.0e-5;
        let kappa_m = 1.0e-6;
        let delta_t = (self.t_mantle_k - 288.0).max(200.0);
        self.rayleigh =
            (spec.mantle_density_kg_m3 * spec.gravity_m_s2 * alpha_m * delta_t * d_m.powi(3))
                / (kappa_m * eta_m);

        // Convective stress scaling (Moresi & Solomatov 1998; Foley & Driscoll 2016):
        // Calibrated so Earth (R=6371km, g=9.81, T_m=1620K) yields ~65 MPa convective stress.
        let size_scale = (spec.gravity_m_s2 / 9.81) * (d_m / 2_899_000.0);
        let ra_scale = (self.rayleigh / 1.0e7).clamp(1e-4, 1e4).powf(0.22);
        self.conv_stress_mpa = 68.0 * size_scale * ra_scale;

        // Endogenous lid regime from stress ratio tau_conv / tau_yield.
        let ratio = self.conv_stress_mpa / spec.yield_stress_mpa.max(1.0);
        self.regime = if ratio >= 1.0 {
            TectonicRegime::MobileLid
        } else if ratio >= 0.45 {
            TectonicRegime::EpisodicLid
        } else {
            TectonicRegime::StagnantLid
        };

        // Surface heat flux from Nu ~ (Ra / Ra_c)^(1/3) scaled by lid mobility.
        let k_therm = 4.0;
        let lid_eff = match self.regime {
            TectonicRegime::MobileLid => 1.0,
            TectonicRegime::EpisodicLid => {
                if self.overturn_active_myr > 0.0 {
                    1.35
                } else {
                    0.35
                }
            }
            TectonicRegime::StagnantLid => 0.28,
        };
        let nu = (self.rayleigh / 1000.0).max(1.0).powf(1.0 / 3.0);
        self.q_surface_w_m2 = (k_therm * delta_t / d_m) * nu * 0.24 * lid_eff;
    }

    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        time_myr: f64,
        dt_myr: f64,
        h_felsic_m: &[f32],
        subduction_flux: &[f32],
        fantasy_heat_w_m2: &[f32],
        rng: &mut Rng,
        events: &mut EventLog,
    ) {
        let prev_regime = self.regime;
        self.update_1d_diagnostics(spec, time_myr);

        // Episodic-lid overturn cycle (Venus-like): builds thermal stress under stagnant lid until
        // lithospheric instability triggers a ~35 Myr global resurfacing overturn.
        if self.regime == TectonicRegime::EpisodicLid {
            if self.overturn_active_myr > 0.0 {
                self.overturn_active_myr = (self.overturn_active_myr - dt_myr).max(0.0);
            } else {
                self.episodic_buildup += dt_myr / 180.0;
                if self.episodic_buildup >= 1.0 {
                    self.episodic_buildup = 0.0;
                    self.overturn_active_myr = 35.0;
                    events.push(
                        time_myr,
                        EventKind::RegimeTransition,
                        [0.0, 1.0, 0.0],
                        (spec.radius_m * 1e-3) as f32,
                        1.0,
                        "Episodic-lid global mantle overturn triggered",
                    );
                }
            }
        }
        if prev_regime != self.regime && time_myr > 0.0 {
            events.push(
                time_myr,
                EventKind::RegimeTransition,
                [0.0, 1.0, 0.0],
                (spec.radius_m * 1e-3) as f32,
                1.0,
                format!("Tectonic regime shifted to {}", self.regime.as_str()),
            );
        }

        // 1D secular cooling: rho * c_p * V_m * dT/dt = M_m * Q_rad - A_surf * Q_surf
        let dt_s = dt_myr * 1.0e6 * 365.25 * 86_400.0;
        let d_m = spec.radius_m * (1.0 - spec.core_radius_frac);
        let cp = 1200.0;
        let area_surf = 4.0 * std::f64::consts::PI * spec.radius_m * spec.radius_m;
        let vol_m = (4.0 / 3.0)
            * std::f64::consts::PI
            * (spec.radius_m.powi(3) - (spec.radius_m * spec.core_radius_frac).powi(3));
        let mass_m = vol_m * spec.mantle_density_kg_m3;
        let dt_m =
            ((mass_m * self.q_rad_w_kg - area_surf * self.q_surface_w_m2) / (mass_m * cp)) * dt_s;
        self.t_mantle_k = (self.t_mantle_k + dt_m).clamp(1050.0, 2200.0);
        self.t_cmb_k = (self.t_cmb_k + dt_m * 1.1).clamp(2000.0, 4600.0);

        // Update plumes: age, slowly wander (true polar wander / CMB drift), spawn new LIP heads.
        for p in &mut self.plumes {
            p.age_myr += dt_myr as f32;
            p.is_lip_head = p.age_myr < 12.0;
            let jitter = [
                rng.normal_f64() * 0.0025 * dt_myr,
                rng.normal_f64() * 0.0025 * dt_myr,
                rng.normal_f64() * 0.0025 * dt_myr,
            ];
            p.dir = normalize3([
                p.dir[0] + jitter[0],
                p.dir[1] + jitter[1],
                p.dir[2] + jitter[2],
            ]);
        }
        self.plumes.retain(|p| p.age_myr < p.max_age_myr);

        // Maintain 3..6 active plumes; new plumes start with a LIP head eruption event.
        if self.plumes.len() < 4 && rng.next_f64() < 0.045 * dt_myr {
            let dir = rng.unit_sphere();
            let id = self.next_plume_id;
            self.next_plume_id += 1;
            let excess = rng.range_f64(220.0, 340.0) as f32;
            let rad = rng.range_f64(0.08, 0.14) as f32;
            self.plumes.push(MantlePlume {
                id,
                dir,
                radius_rad: rad,
                excess_temp_k: excess,
                age_myr: 0.0,
                max_age_myr: rng.range_f64(85.0, 175.0) as f32,
                is_lip_head: true,
            });
            events.push(
                time_myr,
                EventKind::LipEruption,
                dir,
                (rad as f64 * spec.radius_m * 1e-3) as f32,
                excess / 300.0,
                format!("Mantle plume #{id} LIP eruption (+{excess:.0} K)"),
            );
        }

        // 2D convective mantle temperature anomaly evolution:
        // - Thermal blanketing beneath thick continents (+2.2 K/Myr when h_felsic > 25 km)
        // - Cold subducted slabs chill mantle (-6.0 K/Myr proportional to subduction_flux)
        // - Plume heads heat local mantle
        // - Lateral convective diffusion + radiative/overturn relaxation keeping mean ~0
        let n = mesh.cell_count;
        let mut next_dt = vec![0.0f32; n];
        let diff_coeff = 6.5e-2 * (spec.radius_m / 6_371_000.0).powi(2); // normalized spherical diffusivity

        let mut mean_t = 0.0f64;
        let mut area_sum = 0.0f64;

        for i in 0..n {
            let old = self.delta_t_k[i] as f64;
            // Lateral diffusion on unit sphere
            let mut lap = 0.0;
            for k in 0..4 {
                let nb = mesh.nbr4[i][k];
                lap += ((self.delta_t_k[nb] as f64 - old) / mesh.dist_unit[i][k])
                    * mesh.edge_len_unit[i][k];
            }
            lap /= mesh.area_unit[i];

            // Continental thermal blanketing (supercontinent breakup engine!)
            let blanket = if h_felsic_m[i] > 22_000.0 {
                2.1 * ((h_felsic_m[i] as f64 - 22_000.0) / 18_000.0).clamp(0.0, 1.5)
            } else {
                -0.35
            };

            // Cold subducting slab chilling
            let slab_cool = -18.0 * (subduction_flux[i] as f64).clamp(0.0, 2.0);

            // Fantasy internal heat coupling
            let fant_heat = (fantasy_heat_w_m2[i] as f64) * 35.0;

            // Plume heating
            let mut plume_heat = 0.0;
            let p = mesh.pos[i];
            for pl in &self.plumes {
                let ang = dot3(p, pl.dir).clamp(-1.0, 1.0).acos();
                if ang < pl.radius_rad as f64 * 2.5 {
                    let g = (-0.5 * (ang / pl.radius_rad as f64).powi(2)).exp();
                    let head_boost = if pl.is_lip_head { 1.8 } else { 1.0 };
                    plume_heat += (pl.excess_temp_k as f64) * 0.045 * head_boost * g;
                }
            }

            // Relaxation time ~90 Myr
            let relax = -old / 95.0;
            let updated = (old
                + dt_myr
                    * (diff_coeff * lap + blanket + slab_cool + fant_heat + plume_heat + relax))
                .clamp(-280.0, 320.0);
            next_dt[i] = updated as f32;
            mean_t += updated * mesh.area_unit[i];
            area_sum += mesh.area_unit[i];
        }

        // Subtract global area-weighted mean so delta_T_m stays a true zero-mean buoyancy anomaly
        let avg = (mean_t / area_sum) as f32;
        let dyn_scale = (3.0e-5 * spec.mantle_density_kg_m3 * (d_m * 0.14)
            / (spec.mantle_density_kg_m3 - spec.ocean_density_kg_m3).max(500.0))
            as f32;
        for i in 0..n {
            let v = next_dt[i] - avg;
            self.delta_t_k[i] = v;
            self.dyn_topo_m[i] = (v * dyn_scale).clamp(-1400.0, 1600.0);
        }
    }
}
