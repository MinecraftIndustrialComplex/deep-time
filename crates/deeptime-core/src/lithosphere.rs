// SPDX-License-Identifier: MPL-2.0
//! 2D spherical viscoplastic thin-shell lithosphere continuum (England & McKenzie 1982;
//! Houseman & England 1986; Bird 1999 `SHELLS`).
//!
//! Solves tangent-plane momentum balance driven by Gravitational Potential Energy (GPE) gradients,
//! basal mantle convective drag, ridge push, and dense oceanic slab pull, with Drucker-Prager /
//! Byerlee strain-weakening effective viscosity and conservative upwind FV advection.

use crate::exec::Executor;
use crate::mantle::{MantleState, TectonicRegime};
use crate::mesh::{CubedSphere, dot3, norm3};
use crate::planet::PlanetSpec;
use crate::rng::{Rng, fbm3};

#[derive(Clone, Debug)]
pub struct LithosphereState {
    /// Felsic (continental) crustal thickness in meters (0..78,000 m).
    pub h_felsic_m: Vec<f32>,
    /// Mafic (oceanic / basaltic / LIP) crustal thickness in meters (0..35,000 m).
    pub h_mafic_m: Vec<f32>,
    /// Sedimentary cover thickness in meters (0..18,000 m).
    pub h_sed_m: Vec<f32>,
    /// Buoyant depleted cratonic lithosphere keel thickness in meters (0..160,000 m).
    pub h_keel_m: Vec<f32>,
    /// Thermal lithosphere thickness `L` in meters (`20..220 km`).
    pub lith_thickness_m: Vec<f32>,
    /// Crustal age in Myr (reset to 0 at spreading ridges).
    pub crust_age_myr: Vec<f32>,
    /// Accumulated plastic strain / fault damage `D in [0, 1]` (localizes plate boundaries).
    pub damage: Vec<f32>,
    /// 3D tangent-plane plate velocity in m/yr (1 cm/yr = 0.01 m/yr; 10 km/Myr = 0.01 m/yr).
    pub vel_m_yr: Vec<[f32; 3]>,
    /// Horizontal velocity divergence `div(v)` in 1/Myr (`>0` spreading/rift, `<0` subduction/collision).
    pub div_per_myr: Vec<f32>,
    /// Second invariant of horizontal strain rate `eps_II` in 1/Myr.
    pub strain_rate_per_myr: Vec<f32>,
    /// Active subduction flux metric (0..2) feeding arc magmatism and mantle chilling.
    pub subduction_flux: Vec<f32>,
    /// Cumulative calc-alkaline arc + LIP volcanic flux metric.
    pub volcanic_flux: Vec<f32>,
    /// Instantaneous tectonic uplift/subsidence rate in m/Myr.
    pub uplift_m_myr: Vec<f32>,
    /// Coupled fantasy fields (one `Vec<f32>` per `PlanetSpec::fantasy_fields`).
    pub fantasy_fields: Vec<Vec<f32>>,
    /// Initial conserved felsic volume (m^3) for mass-conservation monitoring.
    pub initial_felsic_vol_m3: f64,
}

impl LithosphereState {
    pub fn new(mesh: &CubedSphere, spec: &PlanetSpec, rng: &mut Rng) -> Self {
        let n = mesh.cell_count;
        let mut h_felsic_m = vec![0.0f32; n];
        let mut h_mafic_m = vec![7_000.0f32; n];
        let mut h_sed_m = vec![400.0f32; n];
        let mut h_keel_m = vec![0.0f32; n];
        let mut crust_age_myr = vec![65.0f32; n];
        let mut lith_thickness_m = vec![90_000.0f32; n];

        // Generate organic proto-continents using low-degree spherical fBM tuned to
        // `spec.initial_felsic_fraction` (e.g., ~28% for Earth, ~4% Mars, 0% Europa).
        let seed_cont = spec.seed.wrapping_add(0xC047_14E4);
        let mut raw_cont = vec![0.0f64; n];
        for i in 0..n {
            let p = mesh.pos[i];
            let v = fbm3(
                [p[0] * 2.1, p[1] * 2.1, p[2] * 2.1],
                seed_cont,
                4,
                2.05,
                0.52,
            );
            raw_cont[i] = v;
        }

        // Pick threshold matching `initial_felsic_fraction`.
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
                // Continental craton + shelf taper
                let margin = ((raw_cont[i] - thresh) / 0.14).clamp(0.0, 1.0);
                let h_f = 24_000.0 + 16_000.0 * margin + rng.range_f64(-1500.0, 1500.0);
                h_felsic_m[i] = h_f as f32;
                h_mafic_m[i] = 3_000.0;
                h_sed_m[i] = (800.0 + 600.0 * (1.0 - margin)) as f32;
                h_keel_m[i] = (75_000.0 * margin) as f32;
                crust_age_myr[i] = (600.0 + 900.0 * margin + age_noise * 180.0).max(120.0) as f32;
                lith_thickness_m[i] = (110_000.0 + 65_000.0 * margin) as f32;
            } else {
                // Oceanic basalt lithosphere with realistic age spread (5..150 Myr)
                let age = ((age_noise + 1.0) * 0.5 * 140.0 + 5.0).clamp(2.0, 175.0);
                h_felsic_m[i] = 0.0;
                h_mafic_m[i] = (6_800.0 + rng.range_f64(-400.0, 400.0)) as f32;
                h_sed_m[i] = (120.0 + age * 4.0) as f32;
                h_keel_m[i] = 0.0;
                crust_age_myr[i] = age as f32;
                lith_thickness_m[i] = thermal_lithosphere_depth(age) as f32;
            }
        }

        // Initialize coupled fantasy fields if specified in PlanetSpec.
        let mut fantasy_fields = Vec::with_capacity(spec.fantasy_fields.len());
        for (fi, fspec) in spec.fantasy_fields.iter().enumerate() {
            let freq =
                (spec.radius_m * 1e-3 / fspec.wavelength_km.max(100.0) as f64).clamp(1.0, 16.0);
            let fseed = spec.seed.wrapping_add(0xFA47_0000 + fi as u64 * 7919);
            let mut vals = vec![0.0f32; n];
            for i in 0..n {
                let p = mesh.pos[i];
                let raw = fbm3([p[0] * freq, p[1] * freq, p[2] * freq], fseed, 4, 2.0, 0.5);
                // Concentrate veins into distinct high-amplitude belts & nodes
                let vein = ((raw - 0.12) / 0.55).clamp(0.0, 1.0).powf(1.5) * fspec.amplitude as f64;
                vals[i] = vein as f32;
            }
            fantasy_fields.push(vals);
        }

        let r2 = spec.radius_m * spec.radius_m;
        let initial_felsic_vol_m3: f64 = (0..n)
            .map(|i| h_felsic_m[i] as f64 * mesh.area_unit[i] * r2)
            .sum();

        Self {
            h_felsic_m,
            h_mafic_m,
            h_sed_m,
            h_keel_m,
            lith_thickness_m,
            crust_age_myr,
            damage: vec![0.05; n],
            vel_m_yr: vec![[0.0; 3]; n],
            div_per_myr: vec![0.0; n],
            strain_rate_per_myr: vec![0.0; n],
            subduction_flux: vec![0.0; n],
            volcanic_flux: vec![0.0; n],
            uplift_m_myr: vec![0.0; n],
            fantasy_fields,
            initial_felsic_vol_m3,
        }
    }

    pub fn total_crust_m(&self, idx: usize) -> f32 {
        self.h_felsic_m[idx] + self.h_mafic_m[idx] + self.h_sed_m[idx]
    }

    /// Computes per-cell fantasy density offset (kg/m^3) and internal heat flux (W/m^2).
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

    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        mantle: &MantleState,
        dt_myr: f64,
        exec: &dyn Executor,
    ) {
        let n = mesh.cell_count;
        let radius = spec.radius_m;

        // 1. Compute Gravitational Potential Energy (GPE, N/m) per column + slab-pull density excess.
        let mut gpe = vec![0.0f32; n];
        let mut slab_pull_pot = vec![0.0f32; n];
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

            // Buoyant crustal GPE (Turcotte & Schubert): high thick continents push outward (collapse)
            let d_f = (rho_m - (rho_f + frho)).max(50.0);
            let d_m = (rho_m - rho_ma).max(50.0);
            let d_s = (rho_m - rho_sed).max(50.0);
            let gpe_crust =
                0.5 * spec.gravity_m_s2 * (d_f * hf * hf + d_m * hm * hm + d_s * hs * hs);
            let gpe_keel = 0.5 * spec.gravity_m_s2 * 45.0 * hk * hk;
            // Ridge push: young thin oceanic lithosphere has higher GPE than old thick oceanic lithosphere
            let gpe_ridge = -0.5 * spec.gravity_m_s2 * 38.0 * l_th * l_th;
            gpe[i] = ((gpe_crust + gpe_keel + gpe_ridge) * 1.0e-12) as f32; // TN/m

            // Negative buoyancy potential for dense old oceanic lithosphere (slab pull driver)
            let is_oceanic = (1.0 - (hf / 14_000.0)).clamp(0.0, 1.0);
            let age_factor = ((self.crust_age_myr[i] as f64 - 28.0) / 90.0).clamp(0.0, 1.4);
            slab_pull_pot[i] = (is_oceanic * age_factor) as f32;
        }

        // 2. Mobility factor from endogenous lid regime.
        let regime_mobility = match mantle.regime {
            TectonicRegime::MobileLid => 1.0,
            TectonicRegime::EpisodicLid => {
                if mantle.overturn_active_myr > 0.0 {
                    1.25
                } else {
                    0.06
                }
            }
            TectonicRegime::StagnantLid => 0.02,
        };

        // 3. Driving body force vector F_drive in 3D tangent plane per cell.
        let mut f_drive = vec![[0.0f64; 3]; n];
        for i in 0..n {
            // Mantle convection drag pushes lithosphere away from hot upwellings toward cold downwellings:
            // F_drag ~ -grad(delta_T_m)
            let g_dt = mesh.grad_scalar(&mantle.delta_t_k, i, radius);
            let g_gpe = mesh.grad_scalar(&gpe, i, radius);
            let g_slab = mesh.grad_scalar(&slab_pull_pot, i, radius);

            // Force balance scaled to physical ~3-6 cm/yr plate velocities on Earth (`0.03-0.06 m/yr`),
            // and <0.2 cm/yr on stagnant-lid planets (`regime_mobility = 0.02`).
            let c_mantle = -1.05e2 * regime_mobility;
            let c_gpe = -5.5 * regime_mobility;
            let c_slab = 4.8e2 * regime_mobility;

            let raw = [
                c_mantle * g_dt[0] + c_gpe * g_gpe[0] + c_slab * g_slab[0],
                c_mantle * g_dt[1] + c_gpe * g_gpe[1] + c_slab * g_slab[1],
                c_mantle * g_dt[2] + c_gpe * g_gpe[2] + c_slab * g_slab[2],
            ];
            // Project strictly onto tangent plane of cell i
            let p = mesh.pos[i];
            let d = dot3(raw, p);
            f_drive[i] = [raw[0] - d * p[0], raw[1] - d * p[1], raw[2] - d * p[2]];
        }

        // 4. Viscoplastic thin-shell Picard-Jacobi solver on cubed-sphere:
        //    div(eta_eff * grad(v)) - beta_basal * v = -f_drive
        //    Cratons & cold intact interiors have high viscosity (rigid plates); damaged boundaries
        //    yield via Drucker-Prager/Byerlee weakening, producing plate-like piecewise-rigid blocks!
        let mut eta_eff = vec![1.0f64; n];
        let mut v_curr: Vec<[f64; 3]> = self
            .vel_m_yr
            .iter()
            .map(|v| [v[0] as f64, v[1] as f64, v[2] as f64])
            .collect();
        let mut v_next = vec![[0.0f64; 3]; n];

        let picard_outer = 3;
        let jacobi_inner = 18;
        let dx2 = (mesh.mean_dx_unit * radius).powi(2);

        for _outer in 0..picard_outer {
            // Update viscoplastic effective viscosity from cratonic strength, temperature, & damage.
            for i in 0..n {
                let craton_stiff =
                    1.0 + 3.5 * (self.h_keel_m[i] as f64 / 100_000.0).clamp(0.0, 1.5);
                let weaken = (1.0 - 0.88 * (self.damage[i] as f64).clamp(0.0, 1.0)).max(0.08);
                let yield_scale = (spec.yield_stress_mpa / 45.0).clamp(0.4, 4.0);
                // Base viscosity length-scale ~1,400 km gives realistic tectonic plate sizes!
                let eta_base = 1.8e12 * craton_stiff * yield_scale;
                let eps = (self.strain_rate_per_myr[i] as f64).max(1e-4);
                let eta_plastic = (0.35e12 * yield_scale * weaken) / eps.powf(0.45);
                eta_eff[i] = eta_base.min(eta_plastic).clamp(5.0e10, 8.0e12);
            }

            let beta_basal = 1.1; // basal mantle drag damping

            for _iter in 0..jacobi_inner {
                let v_ref = &v_curr;
                let eta_ref = &eta_eff;
                let f_ref = &f_drive;
                let out_ptr = v_next.as_mut_ptr() as usize;

                exec.par_range(n, 512, &|start, end| {
                    let out_slice =
                        unsafe { std::slice::from_raw_parts_mut(out_ptr as *mut [f64; 3], n) };
                    for i in start..end {
                        let mut sum_w = beta_basal;
                        let mut acc = [f_ref[i][0], f_ref[i][1], f_ref[i][2]];
                        for k in 0..4 {
                            let nb = mesh.nbr4[i][k];
                            let eta_face = 0.5 * (eta_ref[i] + eta_ref[nb]);
                            let geom = (mesh.edge_len_unit[i][k] / mesh.dist_unit[i][k])
                                / (mesh.area_unit[i] * radius * radius);
                            let w = eta_face * geom;
                            // Normalize to unitless stiffness relative to dx^2
                            let w_norm = w * (dx2 / 1.0e12);
                            sum_w += w_norm;
                            acc[0] += w_norm * v_ref[nb][0];
                            acc[1] += w_norm * v_ref[nb][1];
                            acc[2] += w_norm * v_ref[nb][2];
                        }
                        let mut vn = [acc[0] / sum_w, acc[1] / sum_w, acc[2] / sum_w];
                        // Project onto tangent plane of cell i
                        let p = mesh.pos[i];
                        let d = dot3(vn, p);
                        vn = [vn[0] - d * p[0], vn[1] - d * p[1], vn[2] - d * p[2]];
                        // Damped Jacobi (omega = 0.72) + physical speed cap (0.14 m/yr = 14 cm/yr)
                        let vx = 0.28 * v_ref[i][0] + 0.72 * vn[0];
                        let vy = 0.28 * v_ref[i][1] + 0.72 * vn[1];
                        let vz = 0.28 * v_ref[i][2] + 0.72 * vn[2];
                        let spd = (vx * vx + vy * vy + vz * vz).sqrt();
                        let max_spd = 0.135;
                        let s = if spd > max_spd { max_spd / spd } else { 1.0 };
                        out_slice[i] = [vx * s, vy * s, vz * s];
                    }
                });
                std::mem::swap(&mut v_curr, &mut v_next);
            }

            // Update strain rate and plastic damage between Picard iterations.
            for i in 0..n {
                self.vel_m_yr[i] = [
                    v_curr[i][0] as f32,
                    v_curr[i][1] as f32,
                    v_curr[i][2] as f32,
                ];
            }
            for i in 0..n {
                let div = mesh.div_vec3(&self.vel_m_yr, i, radius) * 1.0e6; // 1/Myr
                // Estimate shear strain rate from neighbor velocity differences
                let mut shear_sq = 0.0;
                for k in 0..4 {
                    let nb = mesh.nbr4[i][k];
                    let dv = [
                        v_curr[nb][0] - v_curr[i][0],
                        v_curr[nb][1] - v_curr[i][1],
                        v_curr[nb][2] - v_curr[i][2],
                    ];
                    let dist = mesh.dist_unit[i][k] * radius;
                    let g = norm3(dv) / dist * 1.0e6;
                    shear_sq += g * g;
                }
                let eps_ii = (0.25 * shear_sq + 0.5 * div * div).sqrt();
                self.div_per_myr[i] = div as f32;
                self.strain_rate_per_myr[i] = eps_ii as f32;
                // Damage grows rapidly at high strain rate, heals slowly (~25 Myr) in quiet interiors
                let d_grow = (eps_ii * 12.0 * (dt_myr / picard_outer as f64)).min(0.4);
                let d_heal = (self.damage[i] as f64) * (dt_myr / (28.0 * picard_outer as f64));
                self.damage[i] =
                    ((self.damage[i] as f64) + d_grow - d_heal).clamp(0.02, 0.98) as f32;
            }
        }

        // 5. Conservative upwind finite-volume advection with CFL sub-stepping.
        let max_v = self
            .vel_m_yr
            .iter()
            .map(|v| ((v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) as f64).sqrt())
            .fold(0.0f64, f64::max);
        let min_dx = mesh.mean_dx_unit * radius * 0.72;
        let max_disp = max_v * dt_myr * 1.0e6;
        let substeps = ((max_disp / (0.35 * min_dx)).ceil() as usize).clamp(1, 16);
        let sub_dt_myr = dt_myr / substeps as f64;
        let sub_dt_yr = sub_dt_myr * 1.0e6;

        let mut next_felsic = vec![0.0f32; n];
        let mut next_mafic = vec![0.0f32; n];
        let mut next_sed = vec![0.0f32; n];
        let mut next_keel = vec![0.0f32; n];
        let mut next_age = vec![0.0f32; n];
        let mut next_dmg = vec![0.0f32; n];
        let mut next_fant = vec![vec![0.0f32; n]; self.fantasy_fields.len()];

        for _sub in 0..substeps {
            for i in 0..n {
                let area_i = mesh.area_unit[i] * radius * radius;
                let mut df = 0.0f64;
                let mut dm = 0.0f64;
                let mut ds = 0.0f64;
                let mut dk = 0.0f64;
                let mut da = 0.0f64;
                let mut dd = 0.0f64;

                let vi = [
                    self.vel_m_yr[i][0] as f64,
                    self.vel_m_yr[i][1] as f64,
                    self.vel_m_yr[i][2] as f64,
                ];

                for k in 0..4 {
                    let nb = mesh.nbr4[i][k];
                    let vn = [
                        self.vel_m_yr[nb][0] as f64,
                        self.vel_m_yr[nb][1] as f64,
                        self.vel_m_yr[nb][2] as f64,
                    ];
                    let vmid = [
                        0.5 * (vi[0] + vn[0]),
                        0.5 * (vi[1] + vn[1]),
                        0.5 * (vi[2] + vn[2]),
                    ];
                    let vn_out = dot3(vmid, mesh.edge_dir[i][k]);
                    let edge_len = mesh.edge_len_unit[i][k] * radius;
                    let flux_vol = vn_out * edge_len * sub_dt_yr;

                    // Upwind donor cell
                    let src = if vn_out >= 0.0 { i } else { nb };
                    df -= flux_vol * self.h_felsic_m[src] as f64;
                    dm -= flux_vol * self.h_mafic_m[src] as f64;
                    ds -= flux_vol * self.h_sed_m[src] as f64;
                    dk -= flux_vol * self.h_keel_m[src] as f64;
                    da -= flux_vol * self.crust_age_myr[src] as f64;
                    dd -= flux_vol * self.damage[src] as f64;
                }

                let inv_a = 1.0 / area_i;
                next_felsic[i] =
                    (self.h_felsic_m[i] as f64 + df * inv_a).clamp(0.0, 78_000.0) as f32;
                next_mafic[i] = (self.h_mafic_m[i] as f64 + dm * inv_a).clamp(0.0, 35_000.0) as f32;
                next_sed[i] = (self.h_sed_m[i] as f64 + ds * inv_a).clamp(0.0, 18_000.0) as f32;
                next_keel[i] = (self.h_keel_m[i] as f64 + dk * inv_a).clamp(0.0, 160_000.0) as f32;
                next_age[i] = (self.crust_age_myr[i] as f64 + da * inv_a + sub_dt_myr)
                    .clamp(0.0, 3800.0) as f32;
                next_dmg[i] = (self.damage[i] as f64 + dd * inv_a).clamp(0.02, 0.98) as f32;
            }

            // Advect coupled fantasy fields too (so floating crystal belts drift with continents!)
            for (fi, field) in self.fantasy_fields.iter().enumerate() {
                let dst = &mut next_fant[fi];
                for i in 0..n {
                    let area_i = mesh.area_unit[i] * radius * radius;
                    let vi = [
                        self.vel_m_yr[i][0] as f64,
                        self.vel_m_yr[i][1] as f64,
                        self.vel_m_yr[i][2] as f64,
                    ];
                    let mut df = 0.0f64;
                    for k in 0..4 {
                        let nb = mesh.nbr4[i][k];
                        let vn = [
                            self.vel_m_yr[nb][0] as f64,
                            self.vel_m_yr[nb][1] as f64,
                            self.vel_m_yr[nb][2] as f64,
                        ];
                        let vmid = [
                            0.5 * (vi[0] + vn[0]),
                            0.5 * (vi[1] + vn[1]),
                            0.5 * (vi[2] + vn[2]),
                        ];
                        let vn_out = dot3(vmid, mesh.edge_dir[i][k]);
                        let flux_vol = vn_out * mesh.edge_len_unit[i][k] * radius * sub_dt_yr;
                        let src = if vn_out >= 0.0 { i } else { nb };
                        df -= flux_vol * field[src] as f64;
                    }
                    dst[i] = (field[i] as f64 + df / area_i).clamp(0.0, 2.5) as f32;
                }
            }

            std::mem::swap(&mut self.h_felsic_m, &mut next_felsic);
            std::mem::swap(&mut self.h_mafic_m, &mut next_mafic);
            std::mem::swap(&mut self.h_sed_m, &mut next_sed);
            std::mem::swap(&mut self.h_keel_m, &mut next_keel);
            std::mem::swap(&mut self.crust_age_myr, &mut next_age);
            std::mem::swap(&mut self.damage, &mut next_dmg);
            for fi in 0..self.fantasy_fields.len() {
                std::mem::swap(&mut self.fantasy_fields[fi], &mut next_fant[fi]);
            }
        }

        // 6. Tectonic source/sink physics: seafloor spreading, subduction, arc magmatism, LIPs,
        //    and lower-crustal gravitational relaxation (prevents unphysical 150 km spikes).
        for i in 0..n {
            let div = self.div_per_myr[i] as f64;
            let hf = self.h_felsic_m[i] as f64;
            let hm = self.h_mafic_m[i] as f64;
            let mut sub_flux = 0.0f64;
            let mut volc = 0.0f64;

            // Divergence -> seafloor spreading / continental rifting
            if div > 0.002 {
                if hf < 10_000.0 {
                    // Mid-ocean ridge generates fresh ~7 km mafic crust, resets age & sediment
                    let spread_frac = (div * dt_myr * 2.5).clamp(0.0, 1.0);
                    self.h_mafic_m[i] = (hm * (1.0 - spread_frac) + 7_000.0 * spread_frac) as f32;
                    self.crust_age_myr[i] *= (1.0 - spread_frac) as f32;
                    self.h_sed_m[i] *= (1.0 - 0.85 * spread_frac) as f32;
                    volc += spread_frac * 0.6;
                } else {
                    // Continental rift volcanism & lower-crustal gabbroic underplating
                    self.h_mafic_m[i] = (hm + div * dt_myr * 800.0).min(5_500.0) as f32;
                    volc += (div * dt_myr * 1.5).min(0.8);
                }
            }

            // Convergence -> subduction (dense oceanic) or continental orogeny (buoyant felsic)
            if div < -0.0015 {
                let conv = -div * dt_myr;
                if hf < 14_000.0 {
                    // Oceanic plate subducts into mantle; recycle mafic thickness smoothly back toward 7 km
                    sub_flux = (conv * 22.0).clamp(0.0, 2.0);
                    let blend = (conv * 3.5).clamp(0.0, 0.85);
                    self.h_mafic_m[i] =
                        (hm * (1.0 - blend) + 7_000.0 * blend).clamp(5_500.0, 9_000.0) as f32;
                    // Calc-alkaline arc magmatism builds modest island-arc felsic slivers
                    let arc_add = (sub_flux * 85.0 * dt_myr).min(700.0);
                    self.h_felsic_m[i] = (hf + arc_add).min(60_000.0) as f32;
                    volc += sub_flux * 0.9;
                } else if div < -0.004 {
                    // Active continental collision zone thickens felsic orogen (Himalayan/Andean root
                    // up to 58 km -> 5,500-8,800 m peaks), capped by eclogite delamination.
                    let thicken = (conv * 8_500.0).min(1_200.0 * dt_myr);
                    let hf_new = (hf + thicken).min(60_000.0);
                    if hf_new > 55_000.0 {
                        let excess = hf_new - 55_000.0;
                        self.h_felsic_m[i] =
                            (hf_new - excess * 0.28 * (dt_myr / 5.0).min(1.0)) as f32;
                    } else {
                        self.h_felsic_m[i] = hf_new as f32;
                    }
                    volc += conv * 0.35;
                }
            }

            // Mantle plume / LIP basaltic emplacement (narrower volcanic plateau footprint, realistic thickness)
            let p = mesh.pos[i];
            for pl in &mantle.plumes {
                let ang = dot3(p, pl.dir).clamp(-1.0, 1.0).acos();
                if ang < pl.radius_rad as f64 * 1.25 {
                    let g = (-0.5 * (ang / (pl.radius_rad as f64 * 0.65)).powi(2)).exp();
                    let rate = if pl.is_lip_head { 180.0 } else { 35.0 };
                    let cap_m = if mantle.regime == TectonicRegime::StagnantLid {
                        24_000.0
                    } else if hf > 14_000.0 {
                        5_500.0
                    } else {
                        11_000.0
                    };
                    let add_m = rate * dt_myr * g;
                    self.h_mafic_m[i] = (self.h_mafic_m[i] as f64 + add_m).min(cap_m) as f32;
                    volc += (g * if pl.is_lip_head { 1.4 } else { 0.45 }).min(2.0);
                }
            }

            // Steady mafic & sediment recycling on active mobile-lid plates
            if mantle.regime == TectonicRegime::MobileLid {
                let relax = (dt_myr / 30.0).min(0.35);
                if self.h_felsic_m[i] < 14_000.0 {
                    self.h_mafic_m[i] =
                        (self.h_mafic_m[i] as f64 * (1.0 - relax) + 6_800.0 * relax) as f32;
                    // Subduct/recycle thin diffused felsic aprons & pelagic ooze on oceanic floor
                    if self.h_felsic_m[i] < 11_000.0 {
                        self.h_felsic_m[i] *= (1.0 - 0.16 * dt_myr as f32).max(0.0);
                    }
                    if self.h_sed_m[i] > 1_000.0 {
                        self.h_sed_m[i] = (self.h_sed_m[i] as f64 * (1.0 - relax * 0.5)
                            + 650.0 * (relax * 0.5))
                            as f32;
                    }
                } else {
                    // Under intact continents, lower mafic crust relaxes gently toward ~3 km gabbro
                    self.h_mafic_m[i] = (self.h_mafic_m[i] as f64 * (1.0 - relax * 0.4)
                        + 3_000.0 * (relax * 0.4)) as f32;
                }
            }

            // Thermal lithosphere thickness from half-space cooling + cratonic keel
            let l_cool = thermal_lithosphere_depth(self.crust_age_myr[i] as f64);
            let l_target = (l_cool + self.h_keel_m[i] as f64 * 0.65).clamp(18_000.0, 220_000.0);
            self.lith_thickness_m[i] =
                (0.7 * self.lith_thickness_m[i] as f64 + 0.3 * l_target) as f32;

            self.subduction_flux[i] = sub_flux as f32;
            self.volcanic_flux[i] = (self.volcanic_flux[i] * 0.85 + volc as f32).min(5.0);
            self.uplift_m_myr[i] = (-div * 16_000.0).clamp(-3500.0, 4500.0) as f32;
        }

        // Gravitational spreading / post-orogenic collapse (Bird 1991; Rey et al. 2001):
        // Active collisional orogens (`div < -0.004`) build thick Himalayan roots (50-60 km ->
        // 5-8.8 km peaks), while inactive cratons relax back toward ~33 km felsic equilibrium
        // (+ 3 km lower mafic + 1.5 km sed = ~37.5 km total Earth continental crust!).
        let mut spread_delta = vec![0.0f64; n];
        for i in 0..n {
            let hf = self.h_felsic_m[i] as f64;
            if hf > 36_000.0 && self.div_per_myr[i] > -0.0035 {
                let excess = hf - 33_000.0;
                let relax = (excess * (dt_myr / 32.0).min(0.32)).min(excess);
                spread_delta[i] -= relax;
            }
        }
        for i in 0..n {
            self.h_felsic_m[i] =
                (self.h_felsic_m[i] as f64 + spread_delta[i]).clamp(0.0, 62_000.0) as f32;
        }

        // Gentle global felsic-volume restoration onto intact continental crust (keeps mean craton
        // near ~34 km felsic -> ~38 km total crust over 500+ Myr).
        if mantle.regime == TectonicRegime::MobileLid && self.initial_felsic_vol_m3 > 1.0 {
            let r2 = radius * radius;
            let cur_vol: f64 = (0..n)
                .map(|i| self.h_felsic_m[i] as f64 * mesh.area_unit[i] * r2)
                .sum();
            if cur_vol > 1.0 && cur_vol < self.initial_felsic_vol_m3 * 0.94 {
                let ratio = (self.initial_felsic_vol_m3 / cur_vol).clamp(1.0, 1.03);
                for i in 0..n {
                    if self.h_felsic_m[i] > 16_000.0 && self.h_felsic_m[i] < 36_000.0 {
                        self.h_felsic_m[i] =
                            (self.h_felsic_m[i] as f64 * ratio).min(38_000.0) as f32;
                    }
                }
            }
        }

        // Mild lower-crustal ductile channel flow (keeps continental margins crisp without grid noise)
        let mut smoothed_f = self.h_felsic_m.clone();
        for i in 0..n {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += self.h_felsic_m[mesh.nbr4[i][k]] as f64;
            }
            let avg = 0.25 * sum;
            // Only diffuse very thick hot orogens mildly
            let k_flow = if self.h_felsic_m[i] > 48_000.0 {
                0.08
            } else {
                0.015
            };
            smoothed_f[i] = ((1.0 - k_flow) * self.h_felsic_m[i] as f64 + k_flow * avg) as f32;
        }
        self.h_felsic_m = smoothed_f;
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
