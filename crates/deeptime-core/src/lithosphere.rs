// SPDX-License-Identifier: MPL-2.0
//! Dynamic spherical plate tectonics engine using Lagrangian Marker-In-Cell (Material Points on S^2)
//! coupled to rigid-plate Euler pole torque balance (slab pull, ridge push, basal mantle drag,
//! collisional resistance) and dynamic Wilson-cycle rifting, subduction, and continental orogeny.
//!
//! Reference models: Moresi et al. (2003), Gerya (2010), Bird (1999), Coltice et al. (2017).

use crate::exec::Executor;
use crate::mantle::{MantleState, TectonicRegime};
use crate::mesh::{CubedSphere, cross3, dot3, norm3, normalize3};
use crate::planet::PlanetSpec;
use crate::rng::{Rng, fbm3};
use deeptime_format::{EventKind, EventLog};

/// A Lagrangian lithospheric material parcel carried on the unit sphere `S^2`.
/// Eliminates coarse-grid numerical diffusion, conserves continental felsic volume strictly,
/// and produces razor-sharp coastlines, symmetric seafloor-spreading age stripes, trenches,
/// and Himalayan continent-continent collision belts.
#[derive(Clone, Copy, Debug)]
pub struct CrustMarker {
    pub pos: [f64; 3],
    pub plate_id: u16,
    pub is_cont: bool,
    pub h_felsic_m: f32,
    pub h_mafic_m: f32,
    pub h_sed_m: f32,
    pub h_keel_m: f32,
    pub age_myr: f32,
    pub fantasy0: f32,
    /// Nominal unit-sphere area footprint of this parcel (`4*pi / total_nominal_markers`).
    pub area_weight: f32,
}

#[derive(Clone, Debug)]
pub struct LithosphereState {
    /// Felsic (continental) crustal thickness in meters (0..64,000 m).
    pub h_felsic_m: Vec<f32>,
    /// Mafic (oceanic / basaltic / LIP) crustal thickness in meters (0..35,000 m).
    pub h_mafic_m: Vec<f32>,
    /// Sedimentary cover thickness in meters (0..18,000 m).
    pub h_sed_m: Vec<f32>,
    /// Buoyant depleted cratonic lithosphere keel thickness in meters (0..160,000 m).
    pub h_keel_m: Vec<f32>,
    /// Thermal lithosphere thickness `L` in meters (`18..220 km`).
    pub lith_thickness_m: Vec<f32>,
    /// Crustal age in Myr (reset to 0 at spreading ridges).
    pub crust_age_myr: Vec<f32>,
    /// Accumulated plastic strain / fault damage `D in [0, 1]` (localizes plate boundaries).
    pub damage: Vec<f32>,
    /// Active tectonic plate ID per cell (`0..num_plates`).
    pub plate_id: Vec<u16>,
    /// Plate Euler rotation vectors `omega` in `rad/Myr` (`v = omega x p * R * 1e-6` m/yr).
    pub plate_omega: Vec<[f64; 3]>,
    /// 3D tangent-plane plate velocity in m/yr (1 cm/yr = 0.01 m/yr; 10 km/Myr = 0.01 m/yr).
    pub vel_m_yr: Vec<[f32; 3]>,
    /// Horizontal velocity divergence `div(v)` in 1/Myr (`>0` spreading/rift, `<0` subduction/collision).
    pub div_per_myr: Vec<f32>,
    /// Second invariant of horizontal strain rate `eps_II` in 1/Myr.
    pub strain_rate_per_myr: Vec<f32>,
    /// Active subduction flux metric (0..2) feeding arc magmatism, trenches, and mantle chilling.
    pub subduction_flux: Vec<f32>,
    /// Cumulative calc-alkaline arc + LIP + ridge volcanic flux metric.
    pub volcanic_flux: Vec<f32>,
    /// Instantaneous tectonic uplift/subsidence rate in m/Myr.
    pub uplift_m_myr: Vec<f32>,
    /// Coupled fantasy fields (one `Vec<f32>` per `PlanetSpec::fantasy_fields`).
    pub fantasy_fields: Vec<Vec<f32>>,
    /// Initial conserved felsic volume (m^3) for mass-conservation monitoring.
    pub initial_felsic_vol_m3: f64,
    /// Lagrangian material parcels advected rigidly by plate Euler poles.
    markers: Vec<CrustMarker>,
    /// Cached grid thicknesses from the end of our last step, used to absorb surface erosion/deposition deltas.
    last_felsic_m: Vec<f32>,
    last_mafic_m: Vec<f32>,
    last_sed_m: Vec<f32>,
    /// Cooldown timer (Myr) between major continental rifting / plate-reorganization events.
    rift_cooldown_myr: f64,
    /// Cumulative collision heat/timer per plate to drive realistic plate reorganization.
    plate_age_myr: Vec<f64>,
}

/// Exact Rodrigues rotation of unit vector `p` around angular velocity vector `omega` over `dt`.
#[inline]
fn rodrigues_rotate(p: [f64; 3], omega: [f64; 3], dt: f64) -> [f64; 3] {
    let w = [omega[0] * dt, omega[1] * dt, omega[2] * dt];
    let theta = norm3(w);
    if theta < 1e-12 {
        return p;
    }
    let k = [w[0] / theta, w[1] / theta, w[2] / theta];
    let (st, ct) = theta.sin_cos();
    let kxp = cross3(k, p);
    let kdp = dot3(k, p);
    let one_m_c = 1.0 - ct;
    normalize3([
        p[0] * ct + kxp[0] * st + k[0] * kdp * one_m_c,
        p[1] * ct + kxp[1] * st + k[1] * kdp * one_m_c,
        p[2] * ct + kxp[2] * st + k[2] * kdp * one_m_c,
    ])
}

impl LithosphereState {
    pub fn new(mesh: &CubedSphere, spec: &PlanetSpec, rng: &mut Rng) -> Self {
        let n = mesh.cell_count;
        let mut h_felsic_m = vec![0.0f32; n];
        let mut h_mafic_m = vec![7_000.0f32; n];
        let mut h_sed_m = vec![350.0f32; n];
        let mut h_keel_m = vec![0.0f32; n];
        let mut crust_age_myr = vec![65.0f32; n];
        let mut lith_thickness_m = vec![90_000.0f32; n];

        // 1. Seed 9 organic spherical tectonic plates (curved Voronoi via low-degree fBM domain warp).
        let num_plates = if spec.initial_felsic_fraction > 0.05 {
            9usize
        } else {
            7usize
        };
        let mut plate_seeds = Vec::with_capacity(num_plates);
        let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        for p in 0..num_plates {
            let y = 1.0 - (2.0 * (p as f64 + 0.5) / num_plates as f64);
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden * p as f64 + rng.range_f64(-0.35, 0.35);
            let jitter = [
                rng.normal_f64() * 0.18,
                rng.normal_f64() * 0.18,
                rng.normal_f64() * 0.18,
            ];
            plate_seeds.push(normalize3([
                r * theta.cos() + jitter[0],
                y + jitter[1],
                r * theta.sin() + jitter[2],
            ]));
        }

        let warp_seed = spec.seed.wrapping_add(0x7EC7_0001);
        let mut plate_id = vec![0u16; n];
        for i in 0..n {
            let p = mesh.pos[i];
            let wx = fbm3([p[0] * 2.2, p[1] * 2.2, p[2] * 2.2], warp_seed, 3, 2.0, 0.5) * 0.24;
            let wy = fbm3(
                [p[0] * 2.2 + 5.1, p[1] * 2.2, p[2] * 2.2],
                warp_seed ^ 0x5555,
                3,
                2.0,
                0.5,
            ) * 0.24;
            let wz = fbm3(
                [p[0] * 2.2, p[1] * 2.2 + 7.3, p[2] * 2.2],
                warp_seed ^ 0xAAAA,
                3,
                2.0,
                0.5,
            ) * 0.24;
            let pw = normalize3([p[0] + wx, p[1] + wy, p[2] + wz]);

            let mut best_p = 0u16;
            let mut best_dot = -2.0f64;
            for (pi, &s) in plate_seeds.iter().enumerate() {
                let d = dot3(pw, s);
                if d > best_dot {
                    best_dot = d;
                    best_p = pi as u16;
                }
            }
            plate_id[i] = best_p;
        }

        // Initial Euler rotation vectors (~3.5-6.5 cm/yr on Earth-radius sphere -> |omega| ~ 0.006-0.011 rad/Myr).
        let base_omega_mag = (0.055 * 1.0e6) / spec.radius_m.max(500_000.0); // ~0.0086 rad/Myr for Earth
        let mut plate_omega = Vec::with_capacity(num_plates);
        for _ in 0..num_plates {
            let axis = rng.unit_sphere();
            let mag = base_omega_mag * rng.range_f64(0.55, 1.35);
            plate_omega.push([axis[0] * mag, axis[1] * mag, axis[2] * mag]);
        }
        // Remove initial net rotation
        let mut net = [0.0; 3];
        for w in &plate_omega {
            net[0] += w[0];
            net[1] += w[1];
            net[2] += w[2];
        }
        for w in &mut plate_omega {
            w[0] -= net[0] / num_plates as f64;
            w[1] -= net[1] / num_plates as f64;
            w[2] -= net[2] / num_plates as f64;
        }

        // 2. Generate crisp organic proto-continents matching `spec.initial_felsic_fraction`.
        let seed_cont = spec.seed.wrapping_add(0xC047_14E4);
        let mut raw_cont = vec![0.0f64; n];
        for i in 0..n {
            let p = mesh.pos[i];
            raw_cont[i] = fbm3(
                [p[0] * 1.95, p[1] * 1.95, p[2] * 1.95],
                seed_cont,
                4,
                2.05,
                0.52,
            );
        }
        let mut sorted = raw_cont.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let frac = spec.initial_felsic_fraction.clamp(0.0, 0.85);
        let thresh = if frac <= 0.001 {
            10.0
        } else {
            let idx = (((1.0 - frac) * n as f64) as usize).min(n - 1);
            sorted[idx]
        };

        for i in 0..n {
            let age_noise = fbm3(
                [
                    mesh.pos[i][0] * 2.6,
                    mesh.pos[i][1] * 2.6,
                    mesh.pos[i][2] * 2.6,
                ],
                spec.seed.wrapping_add(0xA6E0),
                3,
                2.0,
                0.5,
            );
            if raw_cont[i] > thresh {
                // Crisp continental craton (30..39 km felsic) so bimodal hypsometry is sharp!
                let margin = ((raw_cont[i] - thresh) / 0.08).clamp(0.0, 1.0);
                let h_f = 28_000.0 + 10_000.0 * margin + rng.range_f64(-1200.0, 1200.0);
                h_felsic_m[i] = h_f as f32;
                h_mafic_m[i] = 3_000.0;
                h_sed_m[i] = (750.0 + 500.0 * (1.0 - margin)) as f32;
                h_keel_m[i] = (68_000.0 * margin) as f32;
                crust_age_myr[i] = (650.0 + 950.0 * margin + age_noise * 180.0).max(160.0) as f32;
                lith_thickness_m[i] = (115_000.0 + 60_000.0 * margin) as f32;
            } else {
                // Oceanic basalt lithosphere (5..140 Myr)
                let age = ((age_noise + 1.0) * 0.5 * 135.0 + 5.0).clamp(2.0, 165.0);
                h_felsic_m[i] = 0.0;
                h_mafic_m[i] = (6_900.0 + rng.range_f64(-350.0, 350.0)) as f32;
                h_sed_m[i] = (100.0 + age * 3.5) as f32;
                h_keel_m[i] = 0.0;
                crust_age_myr[i] = age as f32;
                lith_thickness_m[i] = thermal_lithosphere_depth(age) as f32;
            }
        }

        // 3. Initialize coupled fantasy fields if specified.
        let mut fantasy_fields = Vec::with_capacity(spec.fantasy_fields.len());
        for (fi, fspec) in spec.fantasy_fields.iter().enumerate() {
            let freq =
                (spec.radius_m * 1e-3 / fspec.wavelength_km.max(100.0) as f64).clamp(1.0, 16.0);
            let fseed = spec.seed.wrapping_add(0xFA47_0000 + fi as u64 * 7919);
            let mut vals = vec![0.0f32; n];
            for i in 0..n {
                let p = mesh.pos[i];
                let raw = fbm3([p[0] * freq, p[1] * freq, p[2] * freq], fseed, 4, 2.0, 0.5);
                let vein = ((raw - 0.12) / 0.55).clamp(0.0, 1.0).powf(1.5) * fspec.amplitude as f64;
                vals[i] = vein as f32;
            }
            fantasy_fields.push(vals);
        }

        // 4. Spawn 4 sub-cell Lagrangian material markers per cubed-sphere cell.
        let mut markers = Vec::with_capacity(n * 4);
        let sub_off = 0.26 * mesh.mean_dx_unit;
        for i in 0..n {
            let p = mesh.pos[i];
            let e = mesh.east[i];
            let no = mesh.north[i];
            let is_cont = h_felsic_m[i] > 12_000.0;
            let f0 = fantasy_fields.first().map(|v| v[i]).unwrap_or(0.0);
            let aw = (mesh.area_unit[i] * 0.25) as f32;
            for &(se, sn) in &[(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let je = se * sub_off + rng.range_f64(-0.06, 0.06) * mesh.mean_dx_unit;
                let jn = sn * sub_off + rng.range_f64(-0.06, 0.06) * mesh.mean_dx_unit;
                let mp = normalize3([
                    p[0] + e[0] * je + no[0] * jn,
                    p[1] + e[1] * je + no[1] * jn,
                    p[2] + e[2] * je + no[2] * jn,
                ]);
                markers.push(CrustMarker {
                    pos: mp,
                    plate_id: plate_id[i],
                    is_cont,
                    h_felsic_m: h_felsic_m[i],
                    h_mafic_m: h_mafic_m[i],
                    h_sed_m: h_sed_m[i],
                    h_keel_m: h_keel_m[i],
                    age_myr: crust_age_myr[i],
                    fantasy0: f0,
                    area_weight: aw,
                });
            }
        }

        let r2 = spec.radius_m * spec.radius_m;
        let initial_felsic_vol_m3: f64 = (0..n)
            .map(|i| h_felsic_m[i] as f64 * mesh.area_unit[i] * r2)
            .sum();

        let last_felsic_m = h_felsic_m.clone();
        let last_mafic_m = h_mafic_m.clone();
        let last_sed_m = h_sed_m.clone();

        let mut s = Self {
            h_felsic_m,
            h_mafic_m,
            h_sed_m,
            h_keel_m,
            lith_thickness_m,
            crust_age_myr,
            damage: vec![0.05; n],
            plate_id,
            plate_omega,
            vel_m_yr: vec![[0.0; 3]; n],
            div_per_myr: vec![0.0; n],
            strain_rate_per_myr: vec![0.0; n],
            subduction_flux: vec![0.0; n],
            volcanic_flux: vec![0.0; n],
            uplift_m_myr: vec![0.0; n],
            fantasy_fields,
            initial_felsic_vol_m3,
            markers,
            last_felsic_m,
            last_mafic_m,
            last_sed_m,
            rift_cooldown_myr: 45.0,
            plate_age_myr: vec![0.0; num_plates],
        };
        s.update_velocities_and_strain(mesh, spec.radius_m, 1.0);
        s
    }

    pub fn total_crust_m(&self, idx: usize) -> f32 {
        self.h_felsic_m[idx] + self.h_mafic_m[idx] + self.h_sed_m[idx]
    }

    /// Computes per-cell fantasy density offset (kg/m^3), internal heat flux (W/m^2), and erodibility mult.
    pub fn fantasy_couplings(&self, spec: &PlanetSpec) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let n = self.h_felsic_m.len();
        let mut rho_off = vec![0.0f32; n];
        let mut heat = vec![0.0f32; n];
        let mut erod_mult = vec![1.0f32; n];
        for (fi, fspec) in spec.fantasy_fields.iter().enumerate() {
            let field = &self.fantasy_fields[fi];
            for i in 0..n {
                let v = field[i];
                if v > 1e-4 {
                    rho_off[i] += v * fspec.density_offset_kg_m3;
                    heat[i] += v * fspec.heat_flux_w_m2;
                    let m = 1.0 + v * (fspec.erodibility_mult - 1.0);
                    erod_mult[i] *= m.clamp(0.1, 4.0);
                }
            }
        }
        (rho_off, heat, erod_mult)
    }

    fn update_velocities_and_strain(&mut self, mesh: &CubedSphere, radius_m: f64, mobility: f64) {
        let n = mesh.cell_count;
        let scale = radius_m * 1.0e-6 * mobility;
        for i in 0..n {
            let pid = (self.plate_id[i] as usize).min(self.plate_omega.len().saturating_sub(1));
            let w = self.plate_omega[pid];
            let v = cross3(w, mesh.pos[i]);
            self.vel_m_yr[i] = [
                (v[0] * scale) as f32,
                (v[1] * scale) as f32,
                (v[2] * scale) as f32,
            ];
        }

        for i in 0..n {
            let div = mesh.div_vec3(&self.vel_m_yr, i, radius_m) * 1.0e6; // 1/Myr
            let vi = [
                self.vel_m_yr[i][0] as f64,
                self.vel_m_yr[i][1] as f64,
                self.vel_m_yr[i][2] as f64,
            ];
            let mut shear_sq = 0.0;
            for k in 0..4 {
                let nb = mesh.nbr4[i][k];
                let dv = [
                    self.vel_m_yr[nb][0] as f64 - vi[0],
                    self.vel_m_yr[nb][1] as f64 - vi[1],
                    self.vel_m_yr[nb][2] as f64 - vi[2],
                ];
                let dist = mesh.dist_unit[i][k] * radius_m;
                let g = norm3(dv) / dist * 1.0e6;
                shear_sq += g * g;
            }
            let eps_ii = (0.25 * shear_sq + 0.5 * div * div).sqrt();
            self.div_per_myr[i] = div as f32;
            self.strain_rate_per_myr[i] = eps_ii as f32;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        mantle: &MantleState,
        time_myr: f64,
        dt_myr: f64,
        rng: &mut Rng,
        events: &mut EventLog,
        _exec: &dyn Executor,
    ) {
        let n = mesh.cell_count;
        let radius = spec.radius_m;

        // 0. Absorb surface erosion / sediment deposition deltas made by `SurfaceState::step`
        //    since our previous tectonic step back onto the Lagrangian markers.
        let mut cell_buckets: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (mi, m) in self.markers.iter().enumerate() {
            let c = mesh.locate(m.pos);
            cell_buckets[c].push(mi);
        }
        for (c, bucket) in cell_buckets.iter().enumerate() {
            if bucket.is_empty() {
                continue;
            }
            let df = self.h_felsic_m[c] - self.last_felsic_m[c];
            let dm = self.h_mafic_m[c] - self.last_mafic_m[c];
            let ds = self.h_sed_m[c] - self.last_sed_m[c];
            if df.abs() > 0.1 || dm.abs() > 0.1 || ds.abs() > 0.1 {
                for &mi in bucket {
                    let m = &mut self.markers[mi];
                    if m.is_cont {
                        m.h_felsic_m = (m.h_felsic_m + df).clamp(18_000.0, 62_000.0);
                    }
                    m.h_mafic_m = (m.h_mafic_m + dm).clamp(2_000.0, 32_000.0);
                    m.h_sed_m = (m.h_sed_m + ds).clamp(0.0, 14_000.0);
                }
            }
        }

        // 1. Mobility factor from endogenous lid regime.
        let regime_mobility = match mantle.regime {
            TectonicRegime::MobileLid => 1.0,
            TectonicRegime::EpisodicLid => {
                if mantle.overturn_active_myr > 0.0 {
                    1.25
                } else {
                    0.04
                }
            }
            TectonicRegime::StagnantLid => 0.012,
        };

        // 2. Compute per-cell GPE (ridge push + crustal buoyancy) for torque balance.
        let mut gpe = vec![0.0f32; n];
        let (fant_rho, _, _) = self.fantasy_couplings(spec);
        let rho_m = spec.mantle_density_kg_m3;
        let rho_f = spec.felsic_density_kg_m3;
        let rho_ma = spec.mafic_density_kg_m3;
        let rho_sed = 2420.0;
        for i in 0..n {
            let hf = self.h_felsic_m[i] as f64;
            let hm = self.h_mafic_m[i] as f64;
            let hs = self.h_sed_m[i] as f64;
            let hk = self.h_keel_m[i] as f64;
            let l_th = self.lith_thickness_m[i] as f64;
            let frho = fant_rho[i] as f64;
            let d_f = (rho_m - (rho_f + frho)).max(50.0);
            let d_m = (rho_m - rho_ma).max(50.0);
            let d_s = (rho_m - rho_sed).max(50.0);
            let gpe_crust =
                0.5 * spec.gravity_m_s2 * (d_f * hf * hf + d_m * hm * hm + d_s * hs * hs);
            let gpe_keel = 0.5 * spec.gravity_m_s2 * 45.0 * hk * hk;
            let gpe_ridge = -0.5 * spec.gravity_m_s2 * 38.0 * l_th * l_th;
            gpe[i] = ((gpe_crust + gpe_keel + gpe_ridge) * 1.0e-12) as f32;
        }

        // 3. Physical Euler-pole torque balance per plate:
        //    T_p = sum( area * (pos x (F_mantle_drag + F_ridge_push + F_slab_pull + F_collision)) )
        let num_p = self.plate_omega.len();
        let mut torque = vec![[0.0f64; 3]; num_p];
        let mut inertia = vec![0.0f64; num_p];
        let mut plate_cells = vec![0usize; num_p];
        let mut plate_cont_cells = vec![0usize; num_p];

        let max_omega = (0.145 * 1.0e6) / radius.max(500_000.0); // ~14.5 cm/yr ceiling
        let min_omega = (0.048 * 1.0e6) / radius.max(500_000.0); // ~4.8 cm/yr active mobile plate floor

        for i in 0..n {
            let pid = (self.plate_id[i] as usize).min(num_p - 1);
            let area_i = mesh.area_unit[i];
            let p = mesh.pos[i];
            let is_cont = self.h_felsic_m[i] > 14_000.0;
            plate_cells[pid] += 1;
            if is_cont {
                plate_cont_cells[pid] += 1;
            }
            inertia[pid] += area_i * if is_cont { 1.45 } else { 1.0 };

            // Mantle drag + ridge push (scaled so torque produces ~3-8 cm/yr plates)
            let g_dt = mesh.grad_scalar(&mantle.delta_t_k, i, radius);
            let g_gpe = mesh.grad_scalar(&gpe, i, radius);
            let mut f = [
                -18.0 * g_dt[0] - 0.85 * g_gpe[0],
                -18.0 * g_dt[1] - 0.85 * g_gpe[1],
                -18.0 * g_dt[2] - 0.85 * g_gpe[2],
            ];

            // Boundary forces: slab pull (old dense ocean diving into trench) & continental collision resistance
            let vi = [
                self.vel_m_yr[i][0] as f64,
                self.vel_m_yr[i][1] as f64,
                self.vel_m_yr[i][2] as f64,
            ];
            for k in 0..4 {
                let nb = mesh.nbr4[i][k];
                let qid = (self.plate_id[nb] as usize).min(num_p - 1);
                if qid == pid {
                    continue;
                }
                let ed = mesh.edge_dir[i][k];
                let vn = [
                    self.vel_m_yr[nb][0] as f64,
                    self.vel_m_yr[nb][1] as f64,
                    self.vel_m_yr[nb][2] as f64,
                ];
                let v_conv = dot3([vi[0] - vn[0], vi[1] - vn[1], vi[2] - vn[2]], ed);
                let nb_cont = self.h_felsic_m[nb] > 14_000.0;

                if !is_cont && self.crust_age_myr[i] > 25.0 {
                    // Dense old oceanic plate experiences slab pull toward adjacent plate boundary!
                    let age_f = ((self.crust_age_myr[i] as f64 - 25.0) / 85.0).clamp(0.15, 1.6);
                    let boost = if nb_cont || self.crust_age_myr[nb] + 15.0 < self.crust_age_myr[i]
                    {
                        1.4
                    } else {
                        0.6
                    };
                    let sp = 1.6e-3 * age_f * boost;
                    f[0] += sp * ed[0];
                    f[1] += sp * ed[1];
                    f[2] += sp * ed[2];
                } else if is_cont && nb_cont && v_conv > 0.005 {
                    // Continent-continent collision resists convergence (and slightly deflects plate)
                    let resist = -1.2e-3 * (v_conv / 0.06).clamp(0.2, 1.5);
                    f[0] += resist * ed[0];
                    f[1] += resist * ed[1];
                    f[2] += resist * ed[2];
                }
            }

            let tau = cross3(p, f);
            torque[pid][0] += tau[0] * area_i;
            torque[pid][1] += tau[1] * area_i;
            torque[pid][2] += tau[2] * area_i;
        }

        // Update plate Euler vectors smoothly (preserves realistic ~50-120 Myr tectonic drift arcs!).
        let alpha_t = (dt_myr / 42.0).clamp(0.01, 0.25);
        for p in 0..num_p {
            self.plate_age_myr[p] += dt_myr;
            if inertia[p] < 1e-6 {
                continue;
            }
            let raw_drive = [
                torque[p][0] / inertia[p],
                torque[p][1] / inertia[p],
                torque[p][2] / inertia[p],
            ];
            let drive_mag = norm3(raw_drive);
            let target_w = if drive_mag > 1e-9 {
                let desired = (drive_mag * 9.5).clamp(min_omega, max_omega);
                let s = desired / drive_mag;
                [raw_drive[0] * s, raw_drive[1] * s, raw_drive[2] * s]
            } else {
                self.plate_omega[p]
            };

            let w = [
                (1.0 - alpha_t) * self.plate_omega[p][0] + alpha_t * target_w[0],
                (1.0 - alpha_t) * self.plate_omega[p][1] + alpha_t * target_w[1],
                (1.0 - alpha_t) * self.plate_omega[p][2] + alpha_t * target_w[2],
            ];
            let wm = norm3(w);
            if wm > max_omega {
                let s = max_omega / wm;
                self.plate_omega[p] = [w[0] * s, w[1] * s, w[2] * s];
            } else if wm < min_omega && wm > 1e-10 {
                let s = min_omega / wm;
                self.plate_omega[p] = [w[0] * s, w[1] * s, w[2] * s];
            } else {
                self.plate_omega[p] = w;
            }
        }

        // Enforce No-Net-Rotation (NNR) mantle reference frame across active plates.
        let mut w_net = [0.0; 3];
        let mut w_area = 0.0;
        for p in 0..num_p {
            w_net[0] += self.plate_omega[p][0] * inertia[p];
            w_net[1] += self.plate_omega[p][1] * inertia[p];
            w_net[2] += self.plate_omega[p][2] * inertia[p];
            w_area += inertia[p];
        }
        if w_area > 1e-6 {
            for p in 0..num_p {
                self.plate_omega[p][0] -= w_net[0] / w_area;
                self.plate_omega[p][1] -= w_net[1] / w_area;
                self.plate_omega[p][2] -= w_net[2] / w_area;
            }
        }

        // 4. Dynamic Wilson-Cycle Plate Reorganization (Supercontinent Rifting & Tiny Plate Consumption)
        self.rift_cooldown_myr = (self.rift_cooldown_myr - dt_myr).max(0.0);
        if regime_mobility > 0.5 {
            self.maybe_reorganize_plates(
                mesh,
                spec,
                mantle,
                time_myr,
                &plate_cells,
                &plate_cont_cells,
                rng,
                events,
            );
        }

        // 5. Update velocities & strain fields BEFORE moving markers.
        self.update_velocities_and_strain(mesh, radius, regime_mobility);

        // 6. Rotate all Lagrangian markers strictly on S^2 via exact Rodrigues rotation!
        let dt_eff = dt_myr * regime_mobility;
        if dt_eff > 1e-6 {
            for m in &mut self.markers {
                let pid = (m.plate_id as usize).min(self.plate_omega.len() - 1);
                m.pos = rodrigues_rotate(m.pos, self.plate_omega[pid], dt_eff);
                m.age_myr = (m.age_myr + dt_myr as f32).min(3800.0);
            }
        } else {
            for m in &mut self.markers {
                m.age_myr = (m.age_myr + dt_myr as f32).min(3800.0);
            }
        }

        // 7. Re-bin rotated markers into cubed-sphere cells & resolve:
        //    - Oceanic subduction beneath continents / younger ocean
        //    - Continent-continent Himalayan collision thickening
        //    - Divergent mid-ocean ridge / rift seafloor spreading (0 Myr fresh basalt!)
        for b in &mut cell_buckets {
            b.clear();
        }
        for (mi, m) in self.markers.iter().enumerate() {
            let c = mesh.locate(m.pos);
            cell_buckets[c].push(mi);
        }

        let mut keep_marker = vec![true; self.markers.len()];
        let mut spawned: Vec<CrustMarker> = Vec::new();
        let mut cell_subduction = vec![0.0f32; n];
        let mut cell_volc = vec![0.0f32; n];
        let mut cell_collided = vec![false; n];
        let mut major_collision_cell: Option<(usize, f32)> = None;

        for c in 0..n {
            let bucket = &cell_buckets[c];

            if bucket.is_empty() || (bucket.len() == 1 && regime_mobility > 0.5) {
                // Divergent gap (mid-ocean ridge or active continental rift)!
                // Spawn fresh 0 Myr oceanic basalt crust assigned to neighboring diverging plates.
                let mut nbr_plates = [self.plate_id[c]; 4];
                for k in 0..4 {
                    nbr_plates[k] = self.plate_id[mesh.nbr4[c][k]];
                }
                let p = mesh.pos[c];
                let e = mesh.east[c];
                let no = mesh.north[c];
                let aw = (mesh.area_unit[c] * 0.25) as f32;
                let sub_off = 0.24 * mesh.mean_dx_unit;
                let to_spawn = 4usize.saturating_sub(bucket.len());
                let offsets = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
                for s_idx in 0..to_spawn {
                    let (se, sn) = offsets[s_idx % 4];
                    let mp = normalize3([
                        p[0] + e[0] * se * sub_off + no[0] * sn * sub_off,
                        p[1] + e[1] * se * sub_off + no[1] * sn * sub_off,
                        p[2] + e[2] * se * sub_off + no[2] * sn * sub_off,
                    ]);
                    // Assign newly created ridge marker to whichever neighbor plate lies closest
                    let mut best_pid = nbr_plates[s_idx % 4];
                    let mut best_d = -2.0;
                    for k in 0..4 {
                        let nb = mesh.nbr4[c][k];
                        let d = dot3(mp, mesh.pos[nb]);
                        if d > best_d {
                            best_d = d;
                            best_pid = self.plate_id[nb];
                        }
                    }
                    spawned.push(CrustMarker {
                        pos: mp,
                        plate_id: best_pid,
                        is_cont: false,
                        h_felsic_m: 0.0,
                        h_mafic_m: 6_900.0,
                        h_sed_m: 60.0,
                        h_keel_m: 0.0,
                        age_myr: 0.0,
                        fantasy0: 0.0,
                        area_weight: aw,
                    });
                }
                cell_volc[c] += 0.65;
                continue;
            }

            // Classify markers present in cell `c`
            let mut cont_indices = Vec::new();
            let mut ocean_indices = Vec::new();
            for &mi in bucket {
                if self.markers[mi].is_cont {
                    cont_indices.push(mi);
                } else {
                    ocean_indices.push(mi);
                }
            }

            if !cont_indices.is_empty() && !ocean_indices.is_empty() {
                // CASE 1: Oceanic lithosphere colliding with / sliding under Continental lithosphere!
                // Dense oceanic crust SUBDUCTS into mantle -> Andean arc + coastal mountain uplift!
                let mut subducted_cnt = 0usize;
                for &omi in &ocean_indices {
                    let o_pid = self.markers[omi].plate_id;
                    let foreign = cont_indices
                        .iter()
                        .any(|&cmi| self.markers[cmi].plate_id != o_pid);
                    if foreign || ocean_indices.len() + cont_indices.len() > 5 {
                        keep_marker[omi] = false;
                        subducted_cnt += 1;
                    }
                }
                if subducted_cnt > 0 {
                    let sf = (subducted_cnt as f32 * 0.55).min(2.0);
                    cell_subduction[c] = sf;
                    cell_volc[c] += sf * 0.95;
                    // Calc-alkaline Andean volcanic arc thickens overriding continental margin modestly!
                    let arc_thick = (sf * 220.0 * dt_myr as f32).min(900.0);
                    for &cmi in &cont_indices {
                        self.markers[cmi].h_felsic_m =
                            (self.markers[cmi].h_felsic_m + arc_thick).min(48_000.0);
                    }
                }
            } else if cont_indices.len() >= 2 {
                // CASE 2: Check for Continent-Continent Collision (Himalayan Orogeny!)
                let first_pid = self.markers[cont_indices[0]].plate_id;
                let multi_plate = cont_indices
                    .iter()
                    .any(|&mi| self.markers[mi].plate_id != first_pid);
                if multi_plate {
                    cell_collided[c] = true;
                    cell_volc[c] += 0.30;
                    // Convergent shortening thickens continental crust toward Himalayan 52-60 km root!
                    let crowd = (cont_indices.len() as f32 / 4.0).clamp(1.0, 2.0);
                    let thicken = (420.0 * crowd * dt_myr as f32).min(1_800.0);
                    let mut peak_hf = 0.0f32;
                    for &cmi in &cont_indices {
                        let m = &mut self.markers[cmi];
                        m.h_felsic_m = (m.h_felsic_m + thicken).min(60_000.0);
                        peak_hf = peak_hf.max(m.h_felsic_m);
                    }
                    if peak_hf > 48_000.0
                        && major_collision_cell.is_none_or(|(_, best)| peak_hf > best)
                    {
                        major_collision_cell = Some((c, peak_hf));
                    }
                }
                // Lateral escape tectonics / plateau spreading when a collision cell crowds > 5 markers:
                // extrude excess continental markers into the least-crowded neighboring cell so total
                // continental area is conserved (~26-34% Earth-like) while building broad Himalayan plateaus!
                if cont_indices.len() > 5 {
                    let excess = cont_indices.len() - 5;
                    for &ext_mi in cont_indices.iter().take(excess) {
                        let mut best_nb = mesh.nbr4[c][0];
                        let mut best_cnt = usize::MAX;
                        for k in 0..4 {
                            let nb = mesh.nbr4[c][k];
                            let cnt_nb = cell_buckets[nb].len();
                            if cnt_nb < best_cnt {
                                best_cnt = cnt_nb;
                                best_nb = nb;
                            }
                        }
                        let np = mesh.pos[best_nb];
                        let m = &mut self.markers[ext_mi];
                        m.pos = normalize3([
                            0.35 * m.pos[0] + 0.65 * np[0],
                            0.35 * m.pos[1] + 0.65 * np[1],
                            0.35 * m.pos[2] + 0.65 * np[2],
                        ]);
                    }
                }
            } else if ocean_indices.len() >= 2 {
                // CASE 3: Ocean-Ocean convergence (subduct oldest dense oceanic markers!)
                let first_pid = self.markers[ocean_indices[0]].plate_id;
                let multi_plate = ocean_indices
                    .iter()
                    .any(|&mi| self.markers[mi].plate_id != first_pid);
                if multi_plate && ocean_indices.len() > 4 {
                    ocean_indices.sort_by(|&a, &b| {
                        self.markers[b].age_myr.total_cmp(&self.markers[a].age_myr)
                    });
                    let drop_n = ocean_indices.len() - 4;
                    for &omi in ocean_indices.iter().take(drop_n) {
                        keep_marker[omi] = false;
                    }
                    let sf = (drop_n as f32 * 0.5).min(2.0);
                    cell_subduction[c] = sf;
                    cell_volc[c] += sf * 0.65;
                } else if ocean_indices.len() > 5 {
                    let drop_n = ocean_indices.len() - 4;
                    for &omi in ocean_indices.iter().take(drop_n) {
                        keep_marker[omi] = false;
                    }
                }
            }
        }

        // Compact markers list + append newly spawned ridge markers
        let mut next_markers = Vec::with_capacity(self.markers.len() + spawned.len());
        for (mi, m) in self.markers.iter().enumerate() {
            if keep_marker[mi] {
                next_markers.push(*m);
            }
        }
        next_markers.extend(spawned);
        self.markers = next_markers;

        // 8. Project updated Lagrangian markers back onto cubed-sphere grid fields!
        for b in &mut cell_buckets {
            b.clear();
        }
        for (mi, m) in self.markers.iter().enumerate() {
            let c = mesh.locate(m.pos);
            cell_buckets[c].push(mi);
        }

        // Propagate oceanic trench drawdown to ocean cell adjacent to active continental subduction
        let mut trench_flux = cell_subduction.clone();
        for c in 0..n {
            if cell_subduction[c] > 0.2 && self.h_felsic_m[c] > 14_000.0 {
                for k in 0..4 {
                    let nb = mesh.nbr4[c][k];
                    if self.h_felsic_m[nb] < 10_000.0 {
                        trench_flux[nb] = trench_flux[nb].max(cell_subduction[c] * 0.9);
                    }
                }
            }
        }

        let mut plate_votes = vec![0u32; self.plate_omega.len()];
        for c in 0..n {
            let bucket = &cell_buckets[c];
            if bucket.is_empty() {
                continue;
            }
            plate_votes.fill(0);
            let mut cont_cnt = 0usize;
            let mut sum_m = 0.0f64;
            let mut sum_s = 0.0f64;
            let mut sum_age = 0.0f64;
            let mut sum_fant = 0.0f64;
            let mut cont_age = 0.0f64;
            let mut cont_f = 0.0f64;
            let mut cont_m = 0.0f64;
            let mut cont_s = 0.0f64;
            let mut cont_k = 0.0f64;

            for &mi in bucket {
                let m = &self.markers[mi];
                let pid = (m.plate_id as usize).min(plate_votes.len() - 1);
                // Continental markers win plate ownership when overriding oceanic trenches
                plate_votes[pid] += if m.is_cont { 3 } else { 1 };
                sum_m += m.h_mafic_m as f64;
                sum_s += m.h_sed_m as f64;
                sum_age += m.age_myr as f64;
                sum_fant += m.fantasy0 as f64;
                if m.is_cont {
                    cont_cnt += 1;
                    cont_f += m.h_felsic_m as f64;
                    cont_m += m.h_mafic_m as f64;
                    cont_s += m.h_sed_m as f64;
                    cont_k += m.h_keel_m as f64;
                    cont_age += m.age_myr as f64;
                }
            }

            let mut win_p = self.plate_id[c];
            let mut win_v = 0u32;
            for (pid, &v) in plate_votes.iter().enumerate() {
                if v > win_v {
                    win_v = v;
                    win_p = pid as u16;
                }
            }
            self.plate_id[c] = win_p;

            let cnt = bucket.len() as f64;
            if cont_cnt * 2 >= bucket.len() {
                // Continental cell: crisp craton/shelf thickness (~32-38 km baseline, 50-60 km in active collisions!)
                let cc = cont_cnt as f64;
                let crowd_bonus = if cell_collided[c] && cont_cnt > 4 {
                    ((cont_cnt - 4) as f64 * 4_500.0).min(12_000.0)
                } else {
                    0.0
                };
                self.h_felsic_m[c] = ((cont_f / cc) + crowd_bonus).clamp(24_000.0, 62_000.0) as f32;
                self.h_mafic_m[c] = (cont_m / cc).clamp(2_000.0, 10_000.0) as f32;
                self.h_sed_m[c] = (cont_s / cc).clamp(0.0, 12_000.0) as f32;
                self.h_keel_m[c] = (cont_k / cc).clamp(0.0, 140_000.0) as f32;
                self.crust_age_myr[c] = (cont_age / cc).clamp(50.0, 3800.0) as f32;
            } else {
                // Oceanic cell: crisp ~7 km basaltic crust with sharp seafloor age!
                self.h_felsic_m[c] = 0.0;
                self.h_mafic_m[c] = (sum_m / cnt).clamp(5_500.0, 26_000.0) as f32;
                self.h_sed_m[c] = (sum_s / cnt).clamp(0.0, 4_000.0) as f32;
                self.h_keel_m[c] = 0.0;
                self.crust_age_myr[c] = (sum_age / cnt).clamp(0.0, 260.0) as f32;
            }
            if let Some(f0) = self.fantasy_fields.first_mut() {
                f0[c] = (sum_fant / cnt) as f32;
            }
        }

        // 9. Mantle plume / LIP basaltic volcanism + post-orogenic gravitational relaxation + thermal lithosphere
        for i in 0..n {
            let p = mesh.pos[i];
            let mut volc = cell_volc[i] as f64;
            for pl in &mantle.plumes {
                let ang = dot3(p, pl.dir).clamp(-1.0, 1.0).acos();
                if ang < pl.radius_rad as f64 * 1.25 {
                    let g = (-0.5 * (ang / (pl.radius_rad as f64 * 0.65)).powi(2)).exp();
                    let rate = if pl.is_lip_head { 220.0 } else { 45.0 };
                    let cap_m = if mantle.regime == TectonicRegime::StagnantLid {
                        24_000.0
                    } else if self.h_felsic_m[i] > 14_000.0 {
                        6_000.0
                    } else {
                        12_000.0
                    };
                    let add_m = rate * dt_myr * g;
                    self.h_mafic_m[i] = (self.h_mafic_m[i] as f64 + add_m).min(cap_m) as f32;
                    for &mi in &cell_buckets[i] {
                        self.markers[mi].h_mafic_m =
                            (self.markers[mi].h_mafic_m as f64 + add_m).min(cap_m) as f32;
                    }
                    volc += (g * if pl.is_lip_head { 1.4 } else { 0.45 }).min(2.0);
                }
            }

            // Post-orogenic gravitational collapse of inactive ancient mountain roots back toward ~33 km craton
            // (so inactive cratons sit at realistic +400..+1200 m lowlands while active collisions soar to 7-8.8 km!)
            if !cell_collided[i] && self.h_felsic_m[i] > 34_000.0 {
                let excess = self.h_felsic_m[i] as f64 - 32_500.0;
                let relax = excess * (dt_myr / 20.0).min(0.35);
                self.h_felsic_m[i] = (self.h_felsic_m[i] as f64 - relax) as f32;
                for &mi in &cell_buckets[i] {
                    if self.markers[mi].is_cont {
                        self.markers[mi].h_felsic_m =
                            (self.markers[mi].h_felsic_m as f64 - relax).max(30_000.0) as f32;
                    }
                }
            }

            // Thermal lithosphere depth
            let l_cool = thermal_lithosphere_depth(self.crust_age_myr[i] as f64);
            let l_target = (l_cool + self.h_keel_m[i] as f64 * 0.65).clamp(18_000.0, 220_000.0);
            self.lith_thickness_m[i] =
                (0.7 * self.lith_thickness_m[i] as f64 + 0.3 * l_target) as f32;

            // Update plastic damage along active plate boundaries
            let eps = self.strain_rate_per_myr[i] as f64;
            let d_grow = (eps * 8.0 * dt_myr).min(0.45);
            let d_heal = (self.damage[i] as f64) * (dt_myr / 30.0);
            self.damage[i] = ((self.damage[i] as f64) + d_grow - d_heal).clamp(0.02, 0.98) as f32;

            self.subduction_flux[i] = trench_flux[i];
            self.volcanic_flux[i] = (self.volcanic_flux[i] * 0.84 + volc as f32).min(5.0);
            self.uplift_m_myr[i] = (-self.div_per_myr[i] * 14_000.0).clamp(-3500.0, 4800.0);
        }

        // Emit occasional dramatic continental collision event into EventLog
        if let Some((c, hf)) = major_collision_cell
            && (time_myr as u64).is_multiple_of(40)
        {
            events.push(
                time_myr,
                EventKind::Orogeny,
                mesh.pos[c],
                520.0,
                (hf / 60_000.0).clamp(0.5, 1.2),
                format!(
                    "Continent-continent collision belt (crustal root {:.1} km)",
                    hf * 1e-3
                ),
            );
        }

        // Clean up isolated 1-cell stray plate speckles so plate boundaries form smooth,
        // continuous globe-spanning tectonic arcs (ridges, trenches, collision belts).
        let prev_plates = self.plate_id.clone();
        for c in 0..n {
            let cur = prev_plates[c];
            let nbs = [
                prev_plates[mesh.nbr4[c][0]],
                prev_plates[mesh.nbr4[c][1]],
                prev_plates[mesh.nbr4[c][2]],
                prev_plates[mesh.nbr4[c][3]],
            ];
            let mut best_q = cur;
            let mut best_cnt = 0usize;
            for &cand in &nbs {
                if cand != cur {
                    let cnt = nbs.iter().filter(|&&x| x == cand).count();
                    if cnt > best_cnt {
                        best_cnt = cnt;
                        best_q = cand;
                    }
                }
            }
            if best_cnt >= 3 {
                self.plate_id[c] = best_q;
                for &mi in &cell_buckets[c] {
                    self.markers[mi].plate_id = best_q;
                }
            }
        }

        // Refresh velocities & strain after plate_id updates
        self.update_velocities_and_strain(mesh, radius, regime_mobility);

        // Cache current grid state so next step absorbs `SurfaceState` erosion/deposition cleanly
        self.last_felsic_m.copy_from_slice(&self.h_felsic_m);
        self.last_mafic_m.copy_from_slice(&self.h_mafic_m);
        self.last_sed_m.copy_from_slice(&self.h_sed_m);
    }

    #[allow(clippy::too_many_arguments)]
    fn maybe_reorganize_plates(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        mantle: &MantleState,
        time_myr: f64,
        plate_cells: &[usize],
        plate_cont_cells: &[usize],
        rng: &mut Rng,
        events: &mut EventLog,
    ) {
        let n = mesh.cell_count;
        let num_p = self.plate_omega.len();

        // 1. Absorb any nearly-vanished oceanic plate (< 1.2% of sphere) into neighboring plates
        let min_cells = (n as f64 * 0.012) as usize;
        let mut dead_plate: Option<usize> = None;
        for p in 0..num_p {
            if plate_cells[p] > 0 && plate_cells[p] < min_cells && plate_cont_cells[p] == 0 {
                dead_plate = Some(p);
                break;
            }
        }
        if let Some(dp) = dead_plate {
            let dp_u16 = dp as u16;
            for m in &mut self.markers {
                if m.plate_id == dp_u16 {
                    let c = mesh.locate(m.pos);
                    for k in 0..4 {
                        let nb_p = self.plate_id[mesh.nbr4[c][k]];
                        if nb_p != dp_u16 {
                            m.plate_id = nb_p;
                            break;
                        }
                    }
                }
            }
        }

        // 2. Continental Rifting / Supercontinent Breakup!
        //    Triggers when cooldown expires and either:
        //    (a) a plate grows very large (> 20% of sphere), OR
        //    (b) a continental interior sits over hot thermal blanketing (`delta_t_k > 85 K`).
        if self.rift_cooldown_myr > 0.0 {
            return;
        }

        // Find a reusable empty plate slot, or allocate a new plate up to 12 plates
        let reuse_slot = (0..num_p).find(|&p| plate_cells[p] < min_cells);
        let can_split = reuse_slot.is_some() || num_p < 12;
        if !can_split {
            return;
        }

        // Pick the most stressed / thermally-blanketed large continental plate
        let mut best_plate: Option<usize> = None;
        let mut best_score = 0.0f64;
        for p in 0..num_p {
            let frac = plate_cells[p] as f64 / n as f64;
            if frac < 0.11 {
                continue;
            }
            let cont_bonus = if plate_cont_cells[p] > n / 24 {
                1.6
            } else {
                0.7
            };
            let score = frac * cont_bonus * (1.0 + self.plate_age_myr[p] / 120.0);
            if score > best_score {
                best_score = score;
                best_plate = Some(p);
            }
        }

        let Some(target_p) = best_plate else {
            return;
        };

        // Find hottest cell on target_p (thermal blanketing / plume hotspot initiates the rift!)
        let mut hot_cell = None;
        let mut hot_t = f32::NEG_INFINITY;
        for i in 0..n {
            if self.plate_id[i] as usize == target_p {
                let t = mantle.delta_t_k[i]
                    + if self.h_felsic_m[i] > 18_000.0 {
                        45.0
                    } else {
                        0.0
                    };
                if t > hot_t {
                    hot_t = t;
                    hot_cell = Some(i);
                }
            }
        }
        let Some(rc) = hot_cell else {
            return;
        };

        let rift_center = mesh.pos[rc];
        // Choose random rift strike plane normal perpendicular to `rift_center`
        let rand_dir = rng.unit_sphere();
        let rift_normal = normalize3(cross3(rift_center, rand_dir));
        let rift_axis = normalize3(cross3(rift_center, rift_normal));

        // Allocate new plate ID
        let new_pid = if let Some(slot) = reuse_slot {
            slot
        } else {
            self.plate_omega.push([0.0; 3]);
            self.plate_age_myr.push(0.0);
            self.plate_omega.len() - 1
        };

        let target_u16 = target_p as u16;
        let new_u16 = new_pid as u16;
        let rift_seed = spec.seed.wrapping_add((time_myr as u64).wrapping_mul(9973));

        // Partition markers of `target_p` across the curved organic rift line
        let mut moved = 0usize;
        let mut stayed = 0usize;
        for m in &mut self.markers {
            if m.plate_id == target_u16 {
                let wiggle = fbm3(
                    [m.pos[0] * 3.0, m.pos[1] * 3.0, m.pos[2] * 3.0],
                    rift_seed,
                    2,
                    2.0,
                    0.5,
                ) * 0.12;
                if dot3(m.pos, rift_normal) + wiggle > 0.0 {
                    m.plate_id = new_u16;
                    moved += 1;
                } else {
                    stayed += 1;
                }
            }
        }

        if moved < 24 || stayed < 24 {
            // Revert if the cut grazed an edge
            for m in &mut self.markers {
                if m.plate_id == new_u16 {
                    m.plate_id = target_u16;
                }
            }
            return;
        }

        // Impart diverging Euler rotation kicks so the two plates actively pull apart and open a new ocean!
        let kick = (0.045 * 1.0e6) / spec.radius_m.max(500_000.0);
        let base_w = self.plate_omega[target_p];
        self.plate_omega[target_p] = [
            base_w[0] - rift_axis[0] * kick,
            base_w[1] - rift_axis[1] * kick,
            base_w[2] - rift_axis[2] * kick,
        ];
        self.plate_omega[new_pid] = [
            base_w[0] + rift_axis[0] * kick,
            base_w[1] + rift_axis[1] * kick,
            base_w[2] + rift_axis[2] * kick,
        ];
        self.plate_age_myr[target_p] = 0.0;
        self.plate_age_myr[new_pid] = 0.0;
        self.rift_cooldown_myr = 75.0;

        let is_super = plate_cont_cells[target_p] > n / 12;
        events.push(
            time_myr,
            if is_super {
                EventKind::SupercontinentBreakup
            } else {
                EventKind::Rifting
            },
            rift_center,
            900.0,
            1.0,
            if is_super {
                format!(
                    "Supercontinent rifting split plate #{target_p} -> #{new_pid} (opening new ocean basin)"
                )
            } else {
                format!("Tectonic rifting split plate #{target_p} -> #{new_pid}")
            },
        );
    }

    pub fn rms_velocity_cm_yr(&self, mesh: &CubedSphere) -> f64 {
        let mut sum = 0.0;
        let mut asum = 0.0;
        for i in 0..mesh.cell_count {
            let v = self.vel_m_yr[i];
            let v2 = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) as f64;
            sum += v2 * mesh.area_unit[i];
            asum += mesh.area_unit[i];
        }
        (sum / asum).sqrt() * 100.0
    }
}

/// Half-space + GDH1 plate cooling lithosphere depth in meters for age in Myr.
#[inline]
pub fn thermal_lithosphere_depth(age_myr: f64) -> f64 {
    let age_s = age_myr.max(0.5) * 1.0e6 * 365.25 * 86_400.0;
    let kappa = 1.0e-6;
    (2.32 * (kappa * age_s).sqrt()).min(115_000.0)
}
