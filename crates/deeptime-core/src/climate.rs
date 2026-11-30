// SPDX-License-Identifier: MPL-2.0
//! Generalized 2D spherical seasonal Energy Balance Model (North & Coakley 1979),
//! Rossby-number-scaled atmospheric circulation (Held & Hou 1980; Kaspi & Showman 2015),
//! 2D moisture advection + Smith-Barstad orographic rain, Walker carbonate-silicate weathering,
//! volatile phase states, and Koppen climate classification.

use crate::mesh::{CubedSphere, dot3};
use crate::planet::PlanetSpec;
use crate::surface::SurfaceState;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolatilePhase {
    Airless,
    Frozen,
    Temperate,
    Greenhouse,
    RunawaySteam,
    MagmaOcean,
}

impl VolatilePhase {
    pub fn has_liquid_water(&self) -> bool {
        matches!(self, VolatilePhase::Temperate | VolatilePhase::Greenhouse)
    }
}

/// Compact Koppen-Geiger climate code for worldbuilding & biome synthesis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum KoppenClass {
    Ocean = 0,
    TropicalRainforest = 1, // Af
    TropicalSavanna = 2,    // Aw
    AridDesert = 3,         // BW
    SemiAridSteppe = 4,     // BS
    TemperateOceanic = 5,   // Cf
    Mediterranean = 6,      // Cs
    Continental = 7,        // Df
    SubarcticTaiga = 8,     // Dfc
    Tundra = 9,             // ET
    IceCap = 10,            // EF
    BarrenExotic = 11,      // Mars/Venus/Airless
}

#[derive(Clone, Debug)]
pub struct ClimateState {
    pub temp_mean_k: Vec<f32>,
    pub temp_summer_k: Vec<f32>,
    pub temp_winter_k: Vec<f32>,
    pub precip_m_yr: Vec<f32>,
    pub runoff_m_yr: Vec<f32>,
    pub wind_east_m_s: Vec<f32>,
    pub wind_north_m_s: Vec<f32>,
    pub albedo: Vec<f32>,
    pub koppen: Vec<u8>,
    pub pco2_bar: f64,
    pub mean_temp_k: f64,
    pub eq_pole_diff_k: f64,
    pub hadley_lat_rad: f64,
    pub phase: VolatilePhase,
}

impl ClimateState {
    pub fn new(mesh: &CubedSphere, spec: &PlanetSpec) -> Self {
        let n = mesh.cell_count;
        Self {
            temp_mean_k: vec![288.0; n],
            temp_summer_k: vec![298.0; n],
            temp_winter_k: vec![278.0; n],
            precip_m_yr: vec![0.9; n],
            runoff_m_yr: vec![0.3; n],
            wind_east_m_s: vec![0.0; n],
            wind_north_m_s: vec![0.0; n],
            albedo: vec![0.30; n],
            koppen: vec![KoppenClass::Ocean as u8; n],
            pco2_bar: spec.initial_co2_bar,
            mean_temp_k: 288.0,
            eq_pole_diff_k: 40.0,
            hadley_lat_rad: 30.0_f64.to_radians(),
            phase: VolatilePhase::Temperate,
        }
    }

    /// Computes daily-mean top-of-atmosphere insolation (W/m^2) at latitude `lat` for solar
    /// declination `decl` and orbital distance factor `r_inv_sq`.
    #[inline]
    pub fn daily_insolation(s0: f64, lat: f64, decl: f64, r_inv_sq: f64) -> f64 {
        let cos_h0 = (-lat.tan() * decl.tan()).clamp(-1.0, 1.0);
        let h0 = cos_h0.acos();
        (s0 * r_inv_sq / PI)
            * (h0 * lat.sin() * decl.sin() + lat.cos() * decl.cos() * h0.sin()).max(0.0)
    }

    /// Solves 12-month seasonal 2D spherical EBM + Rossby winds + 2D moisture/orographic rain +
    /// silicate weathering equilibrium.
    pub fn solve(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        surface: &SurfaceState,
        dt_myr: f64,
    ) {
        let n = mesh.cell_count;
        let obliq = spec.obliquity_deg.to_radians();
        let p_atm = spec.surface_pressure_bar.max(0.0);

        // Greenhouse radiative forcing relative to 1 bar Earth (300 ppm CO2)
        // Includes both CO2 logarithmic forcing and pressure-broadening for thick Venus-like atmospheres!
        let co2_forcing = if self.pco2_bar > 1e-6 {
            5.35 * (self.pco2_bar / 0.00028).ln().clamp(-18.0, 65.0)
        } else {
            -18.0
        };
        let pressure_gh = if p_atm > 2.0 {
            // Super-greenhouse optically thick infrared blanketing (Venus ~92 bar -> ~735 K)
            78.0 * (p_atm / 1.0).ln().powf(1.25)
        } else if p_atm < 0.05 {
            // Thin atmosphere (Mars/airless): minimal greenhouse retention
            -30.0 * (1.0 - p_atm / 0.05)
        } else {
            0.0
        };

        // Linearized OLR coefficients A + B*(T - 273.15) (North & Coakley 1979; adjusted for greenhouse)
        let olr_a = (203.3 - co2_forcing - pressure_gh).clamp(-350.0, 260.0);
        let olr_b = if p_atm > 10.0 { 1.15 } else { 2.09 };

        // Atmospheric + oceanic meridional/zonal heat diffusivity D (W / (m^2 K)) in unit-sphere
        // coordinates (North & Coakley 1979: D ~ 0.52 W/(m^2 K) on 1 bar Earth).
        let d_heat = (0.52 * (p_atm.clamp(0.005, 30.0)).powf(0.32)).clamp(0.02, 2.5);

        // Lapse rate: ~6.2 K/km on wet Earth, ~8.5 K/km dry adiabatic, ~0 on airless bodies
        let lapse_k_m = if p_atm < 1e-4 {
            0.0
        } else if spec.water_inventory_m > 10.0 {
            0.0062 * (spec.gravity_m_s2 / 9.81)
        } else {
            0.0085 * (spec.gravity_m_s2 / 9.81)
        };

        // Initialize sea-level temperature with analytical Legendre P2 latitudinal profile
        // (North & Coakley 1979: T(phi) = T_0 + T_2 * P2(sin phi)), then refine with in-place
        // Gauss-Seidel sweeps on the cubed-sphere so equilibrium converges accurately at ANY N!
        let mean_q0 = spec.solar_constant_w_m2 * 0.25;
        let t_eq_mean = (273.15 + ((1.0 - 0.30) * mean_q0 - olr_a) / olr_b).clamp(60.0, 1400.0);
        // P2 insolation contrast Q_2 ~ -0.48 * S_0 / 4; radiative-diffusive response = Q_2 / (B + 6 D)
        let q2_amp = -0.48 * (1.0 - 0.30) * mean_q0;
        let t2_amp = (q2_amp / (olr_b + 6.0 * d_heat)).clamp(-45.0, 0.0);
        let mut t_cur: Vec<f64> = (0..n)
            .map(|i| {
                let s = mesh.lat[i].sin();
                let p2 = 0.5 * (3.0 * s * s - 1.0);
                (t_eq_mean + t2_amp * p2).clamp(45.0, 1500.0)
            })
            .collect();
        let mut t_next = vec![0.0f64; n];

        // 45 in-place Gauss-Seidel equilibrium sweeps (unconditionally stable, <0.4 ms)
        for _eq in 0..45 {
            for i in 0..n {
                let is_ocean = surface.elevation_m[i] <= 0.0 && spec.water_inventory_m > 10.0;
                let elev_pos = surface.elevation_m[i].max(0.0) as f64;
                let t_surf = t_cur[i] - lapse_k_m * elev_pos;
                let ice_frac = if spec.water_inventory_m > 5.0 {
                    ((274.0 - t_surf) / 14.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let base_alb = if p_atm > 30.0 {
                    0.72
                } else if is_ocean {
                    0.10
                } else if spec.water_inventory_m < 10.0 {
                    0.25
                } else {
                    0.22
                };
                let cloud_alb = if p_atm > 0.2 && spec.water_inventory_m > 10.0 {
                    0.15 * (1.0 - 0.25 * mesh.lat[i].sin().abs())
                } else {
                    0.0
                };
                let alb =
                    ((base_alb + cloud_alb) * (1.0 - ice_frac) + 0.58 * ice_frac).clamp(0.08, 0.80);
                // Annual-mean insolation ~ average of equinox + both solstices
                let q_ann = 0.5
                    * Self::daily_insolation(spec.solar_constant_w_m2, mesh.lat[i], 0.0, 1.0)
                    + 0.25
                        * Self::daily_insolation(spec.solar_constant_w_m2, mesh.lat[i], obliq, 1.0)
                    + 0.25
                        * Self::daily_insolation(
                            spec.solar_constant_w_m2,
                            mesh.lat[i],
                            -obliq,
                            1.0,
                        );
                let mut sum_w = 0.0;
                let mut sum_wt = 0.0;
                for k in 0..4 {
                    let nb = mesh.nbr4[i][k];
                    let w = (mesh.edge_len_unit[i][k] / mesh.dist_unit[i][k]) / mesh.area_unit[i];
                    sum_w += w;
                    sum_wt += w * t_cur[nb];
                }
                let t_gs = (((1.0 - alb) * q_ann - olr_a + olr_b * 273.15 + d_heat * sum_wt)
                    / (olr_b + d_heat * sum_w))
                    .clamp(40.0, 1600.0);
                // Over-relaxation (omega = 1.45) accelerates long-wavelength convergence 4x
                t_cur[i] = (t_cur[i] + 1.45 * (t_gs - t_cur[i])).clamp(40.0, 1600.0);
            }
        }

        // Unconditionally stable semi-implicit 12-month seasonal EBM (3 annual cycles)
        let mut t_sum = vec![0.0f64; n];
        let mut t_max = vec![f64::NEG_INFINITY; n];
        let mut t_min = vec![f64::INFINITY; n];

        let months = 12;
        let cycles = 3;
        let dt_sec = spec.orbital_period_s / months as f64;
        let c_ocean = 2.1e8;
        let c_land = 2.2e7;

        for cyc in 0..cycles {
            if cyc == cycles - 1 {
                t_sum.fill(0.0);
                t_max.fill(f64::NEG_INFINITY);
                t_min.fill(f64::INFINITY);
            }
            for m in 0..months {
                let phase = (m as f64 + 0.5) * (2.0 * PI / months as f64);
                let decl = obliq * phase.sin();
                let r_inv_sq = 1.0 + 2.0 * spec.eccentricity * phase.cos();

                for i in 0..n {
                    let is_ocean = surface.elevation_m[i] <= 0.0 && spec.water_inventory_m > 10.0;
                    let t_sl = t_cur[i];
                    let elev_pos = surface.elevation_m[i].max(0.0) as f64;
                    let t_surf = t_sl - lapse_k_m * elev_pos;

                    let ice_frac = if spec.water_inventory_m > 5.0 {
                        ((274.0 - t_surf) / 14.0).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let base_alb = if p_atm > 30.0 {
                        0.72
                    } else if is_ocean {
                        0.10
                    } else if spec.water_inventory_m < 10.0 {
                        0.25
                    } else {
                        0.22
                    };
                    let cloud_alb = if p_atm > 0.2 && spec.water_inventory_m > 10.0 {
                        0.15 * (1.0 - 0.25 * mesh.lat[i].sin().abs())
                    } else {
                        0.0
                    };
                    let alb = ((base_alb + cloud_alb) * (1.0 - ice_frac) + 0.58 * ice_frac)
                        .clamp(0.08, 0.80);
                    self.albedo[i] = alb as f32;

                    let q_in = Self::daily_insolation(
                        spec.solar_constant_w_m2,
                        mesh.lat[i],
                        decl,
                        r_inv_sq,
                    );

                    let mut sum_w = 0.0;
                    let mut sum_wt = 0.0;
                    for k in 0..4 {
                        let nb = mesh.nbr4[i][k];
                        let w =
                            (mesh.edge_len_unit[i][k] / mesh.dist_unit[i][k]) / mesh.area_unit[i];
                        sum_w += w;
                        sum_wt += w * t_cur[nb];
                    }

                    let c_col = if p_atm < 0.05 && !is_ocean {
                        c_land * 0.15
                    } else if is_ocean {
                        c_ocean
                    } else {
                        c_land
                    };
                    let c_over_dt = c_col / dt_sec;
                    let num = c_over_dt * t_sl + (1.0 - alb) * q_in - olr_a
                        + olr_b * 273.15
                        + d_heat * sum_wt;
                    let den = c_over_dt + olr_b + d_heat * sum_w;
                    let t_new = (num / den).clamp(40.0, 1600.0);
                    t_next[i] = t_new;

                    if cyc == cycles - 1 {
                        let t_local = (t_new - lapse_k_m * elev_pos).clamp(35.0, 1600.0);
                        t_sum[i] += t_local;
                        t_max[i] = t_max[i].max(t_local);
                        t_min[i] = t_min[i].min(t_local);
                    }
                }
                std::mem::swap(&mut t_cur, &mut t_next);
            }
        }

        // Summarize annual mean, seasonal extremes, global mean, and equator-pole gradient
        let mut g_temp = 0.0;
        let mut g_area = 0.0;
        let mut eq_temp = 0.0;
        let mut eq_area = 0.0;
        let mut pole_temp = 0.0;
        let mut pole_area = 0.0;

        for i in 0..n {
            let tm = t_sum[i] / months as f64;
            self.temp_mean_k[i] = tm as f32;
            self.temp_summer_k[i] = t_max[i] as f32;
            self.temp_winter_k[i] = t_min[i] as f32;
            let a = mesh.area_unit[i];
            g_temp += tm * a;
            g_area += a;
            let alat = mesh.lat[i].abs();
            if alat < 20.0_f64.to_radians() {
                eq_temp += tm * a;
                eq_area += a;
            } else if alat > 68.0_f64.to_radians() {
                pole_temp += tm * a;
                pole_area += a;
            }
        }
        self.mean_temp_k = g_temp / g_area;
        self.eq_pole_diff_k = if eq_area > 0.0 && pole_area > 0.0 {
            (eq_temp / eq_area - pole_temp / pole_area).max(0.0)
        } else {
            25.0
        };

        // Volatile phase state classification
        self.phase = if p_atm < 1e-4 {
            VolatilePhase::Airless
        } else if self.mean_temp_k > 1100.0 {
            VolatilePhase::MagmaOcean
        } else if self.mean_temp_k > 395.0 {
            VolatilePhase::RunawaySteam
        } else if self.mean_temp_k > 315.0 {
            VolatilePhase::Greenhouse
        } else if self.mean_temp_k < 252.0 || spec.water_inventory_m < 10.0 {
            VolatilePhase::Frozen
        } else {
            VolatilePhase::Temperate
        };

        // Rossby-number-scaled circulation (Held & Hou 1980; Kaspi & Showman 2015)
        let omega = 2.0 * PI / spec.rotation_period_s.abs().max(3600.0);
        let ro_t =
            (spec.gravity_m_s2 * 10_000.0 * (self.eq_pole_diff_k / self.mean_temp_k.max(100.0)))
                / (omega * omega * spec.radius_m * spec.radius_m).max(1.0);
        // Earth Ro_T ~ 0.025 -> Hadley edge ~30 deg; slow rotator Venus -> ~80 deg; fast rotator -> ~15 deg
        self.hadley_lat_rad =
            (1.65 * ro_t.sqrt()).clamp(14.0_f64.to_radians(), 82.0_f64.to_radians());

        let wind_scale = if p_atm < 1e-4 { 0.0 } else { 1.0 };
        for i in 0..n {
            let lat = mesh.lat[i];
            let alat = lat.abs();
            let h = self.hadley_lat_rad;
            // Zonal wind profile: tropical easterlies (trades), mid-latitude westerlies, polar easterlies
            let u_zonal = if alat < h {
                -9.5 * (PI * alat / h).sin()
            } else if alat < (h + 0.5 * (0.5 * PI - h)) {
                let f = (alat - h) / (0.5 * (0.5 * PI - h)).max(0.1);
                13.5 * (PI * f).sin()
            } else {
                let f = (alat - (h + 0.5 * (0.5 * PI - h))) / (0.5 * (0.5 * PI - h)).max(0.1);
                -5.5 * (PI * f).sin()
            };
            // Meridional convergence into ITCZ / divergence at subtropical high
            let v_merid = if alat < h {
                -lat.signum() * 3.2 * (PI * alat / h).sin()
            } else {
                lat.signum() * 1.8 * (2.0 * alat).sin().abs()
            };
            // Land-sea thermal gradient (monsoon deflection)
            let g_t = mesh.grad_scalar(&self.temp_mean_k, i, spec.radius_m);
            let mon_e = dot3(g_t, mesh.east[i]) * 2.0e5;
            let mon_n = dot3(g_t, mesh.north[i]) * 2.0e5;

            self.wind_east_m_s[i] = ((u_zonal + mon_e).clamp(-30.0, 30.0) * wind_scale) as f32;
            self.wind_north_m_s[i] = ((v_merid + mon_n).clamp(-20.0, 20.0) * wind_scale) as f32;
        }

        // 2D moisture advection + Smith-Barstad orographic rain + rain shadows!
        if !self.phase.has_liquid_water() {
            self.precip_m_yr.fill(0.01);
            self.runoff_m_yr.fill(0.0);
        } else {
            let mut q_moist = vec![0.0f32; n];
            // Seed initial specific humidity over oceans via Clausius-Clapeyron
            for i in 0..n {
                let t = self.temp_mean_k[i] as f64;
                let es = (17.67 * (t - 273.15) / (t - 29.65).max(50.0)).exp(); // relative to 273 K
                if surface.elevation_m[i] <= 0.0 && t > 270.0 {
                    q_moist[i] = (1.6 * es).clamp(0.05, 8.0) as f32;
                } else {
                    q_moist[i] = (0.35 * es).clamp(0.02, 2.5) as f32;
                }
            }

            // Advect moisture downwind for 16 passes, depositing orographic + convective rain
            let mut precip_acc = vec![0.0f32; n];
            let mut q_next = vec![0.0f32; n];
            for _step in 0..16 {
                for i in 0..n {
                    let ue = self.wind_east_m_s[i] as f64;
                    let vn = self.wind_north_m_s[i] as f64;
                    let wind3 = [
                        ue * mesh.east[i][0] + vn * mesh.north[i][0],
                        ue * mesh.east[i][1] + vn * mesh.north[i][1],
                        ue * mesh.east[i][2] + vn * mesh.north[i][2],
                    ];

                    // Semi-Lagrangian upwind moisture gather from neighbors blowing INTO cell i
                    let mut q_in = 0.0;
                    let mut w_in = 0.0;
                    for k in 0..4 {
                        let nb = mesh.nbr4[i][k];
                        // `edge_dir` points i -> nb; wind blowing from nb to i has dot(wind, edge_dir) < 0
                        let inflow = (-dot3(wind3, mesh.edge_dir[i][k])).max(0.0);
                        if inflow > 0.0 {
                            q_in += inflow * q_moist[nb] as f64;
                            w_in += inflow;
                        }
                    }
                    let q_adv = if w_in > 0.1 {
                        0.45 * q_moist[i] as f64 + 0.55 * (q_in / w_in)
                    } else {
                        q_moist[i] as f64
                    };

                    // Orographic upslope lifting (Smith & Barstad 2004): w_oro = wind . grad(z)
                    let g_z = mesh.grad_scalar(&surface.elevation_m, i, spec.radius_m);
                    let w_oro = dot3(wind3, g_z);
                    let oro_boost = if w_oro > 0.0 {
                        (w_oro * 32.0).min(1.6)
                    } else {
                        // Leeward adiabatic warming -> rain shadow suppression!
                        (w_oro * 14.0).max(-0.55)
                    };

                    // ITCZ convective uplift near equator & mid-latitude storm track; subtropical subsidence
                    let alat = mesh.lat[i].abs();
                    let h = self.hadley_lat_rad;
                    let hadley_factor = if alat < 0.35 * h {
                        1.45 // ITCZ rain belt
                    } else if alat > 0.72 * h && alat < 1.25 * h {
                        0.38 // subtropical desert belt (~20-35 deg)
                    } else if alat < 1.85 * h {
                        1.05 // mid-latitude storm track
                    } else {
                        0.45 // polar high
                    };

                    let rain_frac = (0.14 * hadley_factor + 0.22 * oro_boost).clamp(0.02, 0.75);
                    let rain = q_adv * rain_frac;
                    precip_acc[i] += rain as f32;

                    let mut q_rem = (q_adv - rain).max(0.02);
                    // Ocean evaporation recharges marine boundary layer
                    if surface.elevation_m[i] <= 0.0 && self.temp_mean_k[i] > 271.0 {
                        let t = self.temp_mean_k[i] as f64;
                        let es = (17.67 * (t - 273.15) / (t - 29.65).max(50.0)).exp();
                        let q_sat = (1.6 * es).clamp(0.08, 7.5);
                        q_rem = 0.45 * q_rem + 0.55 * q_sat;
                    }
                    q_next[i] = q_rem as f32;
                }
                std::mem::swap(&mut q_moist, &mut q_next);
            }

            // Convert accumulated dimensionless flux into physical m/yr (global Earth mean ~1.0 m/yr)
            for i in 0..n {
                let p_yr = (precip_acc[i] as f64 * 0.22).clamp(0.02, 5.5);
                let pet = (0.045 * (self.temp_mean_k[i] as f64 - 268.0).max(0.0)).clamp(0.05, 2.4);
                // Budyko runoff curve
                let runoff = (p_yr - (p_yr * pet) / (p_yr * p_yr + pet * pet).sqrt()).max(0.0);
                self.precip_m_yr[i] = p_yr as f32;
                self.runoff_m_yr[i] = runoff as f32;
            }
        }

        // Carbonate-silicate weathering thermostat (Walker et al. 1981) gently stabilizes Earth-like CO2
        if self.phase.has_liquid_water() && dt_myr > 0.0 {
            let weather_rate = ((self.mean_temp_k - 273.15) / 15.0).clamp(0.2, 3.0);
            let outgas = 1.0;
            let d_ln_co2 = (outgas - weather_rate) * (dt_myr / 120.0);
            self.pco2_bar = (self.pco2_bar * d_ln_co2.exp()).clamp(5.0e-5, 0.05);
        }

        // Classify Koppen-Geiger zones
        for i in 0..n {
            if surface.elevation_m[i] <= 0.0 && self.phase.has_liquid_water() {
                self.koppen[i] = KoppenClass::Ocean as u8;
                continue;
            }
            if !self.phase.has_liquid_water() {
                self.koppen[i] = if self.temp_mean_k[i] < 240.0 && spec.water_inventory_m > 10.0 {
                    KoppenClass::IceCap as u8
                } else {
                    KoppenClass::BarrenExotic as u8
                };
                continue;
            }
            let tm = self.temp_mean_k[i] - 273.15;
            let ts = self.temp_summer_k[i] - 273.15;
            let tw = self.temp_winter_k[i] - 273.15;
            let p = self.precip_m_yr[i];
            let k = if ts < 0.0 {
                KoppenClass::IceCap
            } else if ts < 10.0 {
                KoppenClass::Tundra
            } else if p < 0.25 {
                KoppenClass::AridDesert
            } else if p < 0.50 {
                KoppenClass::SemiAridSteppe
            } else if tw >= 18.0 {
                if p >= 1.5 {
                    KoppenClass::TropicalRainforest
                } else {
                    KoppenClass::TropicalSavanna
                }
            } else if tw >= 0.0 {
                if p < 0.75 && ts > 21.0 {
                    KoppenClass::Mediterranean
                } else {
                    KoppenClass::TemperateOceanic
                }
            } else if tm < 2.0 {
                KoppenClass::SubarcticTaiga
            } else {
                KoppenClass::Continental
            };
            self.koppen[i] = k as u8;
        }
    }
}
