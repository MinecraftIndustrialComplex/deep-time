// SPDX-License-Identifier: MPL-2.0
//! Mantle-frame slab state `S(x)` (D-01).
//!
//! `S` is the negatively buoyant slab mass hanging below each mantle-frame cell (kg/m^2 of cell
//! area). It evolves as
//!
//! ```text
//! dS/dt = F_feed - S (max(v_free, v_conv) / l_um + b / tau_breakoff) + N_nucleation
//! F_feed = dm'(entering) * v_conv * l_c / A_c * phi_ocean * w_established   (thermal deficit inflow)
//! N      = (m_seed / h) / tau_nuc * clamp(drive / yield - 1, 0, 1) * contrast * (1 - w_established)
//! ```
//!
//! with `l_um` the slab length that hangs in the upper mantle and `v_free = l_um / tau_sink` the
//! free sinking speed. A slab descends at the faster of its free sinking speed and the rate at
//! which the plate feeds it (a slab cannot descend slower than it is pushed in), so a fed slab is
//! a conveyor whose upper-mantle mass saturates at `dm' l_um` (the mass that pulls): slab pull
//! is bounded by the length of slab the upper mantle can hold, not by how fast the plate already
//! moves, and the pull and convergence feedback has a finite plate speed.
//!
//! with `h` the cell spacing, `l_c` the trench length attributed to the cell, `A_c` its area,
//! `phi_ocean` a ramp on the entering column's net negative
//! buoyancy, `b` a ramp on its positive buoyancy (continental crust arriving: break-off), and
//! `w_established = S / (S + m_seed / h)` (a slab is fed only where it already hangs). Nucleation
//! is a continuous stress-plus-buoyancy criterion: no hazard draws. The slab pulls the
//! subducting plate with `eff * g * S` per unit area, keeps its trench weak through the
//! megathrust strength, and hands its sinking mass to the mantle as a cold sink flux.
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::grad::GradientOperator;
use deeptime_kernel::mesh::{CubedSphere, add3, dot3, norm3, scale3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};

pub const SECONDS_PER_MYR: f64 = 3.155_76e13;

/// Physical parameters of the slab state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlabParams {
    /// Upper-mantle residence time of slab mass sinking freely (s); `l_um / v_sink` (660 km at
    /// 6 cm/yr is about 11 Myr).
    pub tau_sink_s: f64,
    /// Slab length hanging in the upper mantle (m): the 660 km transition depth along the slab
    /// dip. A slab fed faster than `l_um / tau_sink` descends at the feed rate.
    #[serde(default = "default_upper_mantle_slab_length_m")]
    pub upper_mantle_slab_length_m: f64,
    /// Break-off e-folding time once buoyant material enters the trench (s).
    pub tau_breakoff_s: f64,
    /// Slab line density created by one nucleation (kg/m): a stub of about 150 km of 50 Myr
    /// lithosphere.
    pub nucleation_seed_kg_m: f64,
    /// Nucleation time scale (s).
    pub nucleation_time_s: f64,
    /// Net mass-deficit scale over which the oceanic feed switches on (kg/m^2).
    pub feed_buoyancy_scale_kg_m2: f64,
    /// Positive-buoyancy scale over which break-off switches on (kg/m^2).
    pub breakoff_buoyancy_scale_kg_m2: f64,
    /// Across-cell buoyancy contrast at which nucleation reaches full rate (kg/m^2).
    pub nucleation_contrast_scale_kg_m2: f64,
    /// Fraction of slab weight transmitted to the plate as pull (Conrad & Lithgow-Bertelloni
    /// 2002 window 0.1 to 1, calibrated).
    pub pull_efficiency: f64,
    /// Arc front distance from the trench (m), where the slab reaches about 110 km depth.
    pub arc_distance_m: f64,
    /// Back-arc reach behind the arc front (m).
    pub backarc_reach_m: f64,
}

fn default_upper_mantle_slab_length_m() -> f64 {
    660_000.0
}

impl Default for SlabParams {
    fn default() -> Self {
        Self {
            tau_sink_s: 10.0 * SECONDS_PER_MYR,
            upper_mantle_slab_length_m: default_upper_mantle_slab_length_m(),
            tau_breakoff_s: 2.0 * SECONDS_PER_MYR,
            nucleation_seed_kg_m: 9.0e11,
            nucleation_time_s: 2.0 * SECONDS_PER_MYR,
            feed_buoyancy_scale_kg_m2: 1.0e6,
            breakoff_buoyancy_scale_kg_m2: 1.0e6,
            nucleation_contrast_scale_kg_m2: 5.0e6,
            pull_efficiency: 0.15,
            arc_distance_m: 200_000.0,
            backarc_reach_m: 600_000.0,
        }
    }
}

impl SlabParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            ("tau_sink_s", self.tau_sink_s),
            (
                "upper_mantle_slab_length_m",
                self.upper_mantle_slab_length_m,
            ),
            ("tau_breakoff_s", self.tau_breakoff_s),
            ("nucleation_seed_kg_m", self.nucleation_seed_kg_m),
            ("nucleation_time_s", self.nucleation_time_s),
            ("feed_buoyancy_scale_kg_m2", self.feed_buoyancy_scale_kg_m2),
            (
                "breakoff_buoyancy_scale_kg_m2",
                self.breakoff_buoyancy_scale_kg_m2,
            ),
            (
                "nucleation_contrast_scale_kg_m2",
                self.nucleation_contrast_scale_kg_m2,
            ),
            ("pull_efficiency", self.pull_efficiency),
            ("arc_distance_m", self.arc_distance_m),
            ("backarc_reach_m", self.backarc_reach_m),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "SlabParams.{name} must be finite > 0, got {v}"
                )));
            }
        }
        Ok(())
    }

    /// Slab line density (kg/m^2 at cell spacing `h_m`) at which a slab is half established.
    pub fn established_kg_m2(&self, h_m: f64) -> f64 {
        self.nucleation_seed_kg_m / h_m
    }

    /// Upper-mantle loss rate of slab mass (1/s) at convergence `v_conv_m_s`:
    /// `max(v_free, v_conv) / l_um` with `v_free = l_um / tau_sink`.
    pub fn sink_rate_per_s(&self, v_conv_m_s: f64) -> f64 {
        let l = self.upper_mantle_slab_length_m;
        (l / self.tau_sink_s).max(v_conv_m_s) / l
    }
}

/// Half-space thermal mass deficit `rho alpha (T_m - T_s) 2 sqrt(kappa t / pi)` (kg/m^2).
pub fn half_space_mass_deficit(rho_alpha_dt_kg_m3: f64, kappa_m2_s: f64, age_s: f64) -> f64 {
    rho_alpha_dt_kg_m3 * 2.0 * (kappa_m2_s * age_s.max(0.0) / std::f64::consts::PI).sqrt()
}

/// Per-cell forcing of one slab step (all vectors indexed by mesh cell).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SlabForcing {
    /// Normal convergence rate into the trench (m/s); only positive values feed.
    pub convergence_m_s: Vec<f64>,
    /// Along-strike trench length attributed to the cell (m); the inflow `dm' v l` is spread
    /// over the cell area so a trench band several cells wide is fed once.
    pub trench_length_m: Vec<f64>,
    /// Unit tangent direction (3D) in which the subducting plate enters; zero when none.
    pub feed_dir: Vec<[f64; 3]>,
    /// Thermal mass deficit of the entering lithosphere (kg/m^2).
    pub entering_thermal_deficit_kg_m2: Vec<f64>,
    /// Net mass deficit of the entering column relative to mantle (kg/m^2); negative when
    /// buoyant (continental crust arriving).
    pub entering_net_deficit_kg_m2: Vec<f64>,
    /// Stress-plus-buoyancy nucleation drive (N/m).
    pub nucleation_drive_n_m: Vec<f64>,
    /// Lithosphere yield line strength resisting nucleation (N/m).
    pub yield_strength_n_m: Vec<f64>,
    /// Unit tangent polarity (3D, toward the buoyant side) of a nucleating slab; zero when no
    /// lateral buoyancy contrast exists.
    pub nucleation_dir: Vec<[f64; 3]>,
    /// Lateral buoyancy contrast weight in `[0, 1]`.
    pub nucleation_contrast: Vec<f64>,
}

impl SlabForcing {
    /// A forcing with nothing entering, nothing nucleating and every column neutral.
    pub fn quiescent(n: usize) -> Self {
        Self {
            convergence_m_s: vec![0.0; n],
            trench_length_m: vec![0.0; n],
            feed_dir: vec![[0.0; 3]; n],
            entering_thermal_deficit_kg_m2: vec![0.0; n],
            entering_net_deficit_kg_m2: vec![0.0; n],
            nucleation_drive_n_m: vec![0.0; n],
            yield_strength_n_m: vec![1.0; n],
            nucleation_dir: vec![[0.0; 3]; n],
            nucleation_contrast: vec![0.0; n],
        }
    }

    fn validate(&self, n: usize) -> DeepTimeResult<()> {
        let scalars: [(&str, &Vec<f64>); 7] = [
            ("convergence_m_s", &self.convergence_m_s),
            ("trench_length_m", &self.trench_length_m),
            (
                "entering_thermal_deficit_kg_m2",
                &self.entering_thermal_deficit_kg_m2,
            ),
            (
                "entering_net_deficit_kg_m2",
                &self.entering_net_deficit_kg_m2,
            ),
            ("nucleation_drive_n_m", &self.nucleation_drive_n_m),
            ("yield_strength_n_m", &self.yield_strength_n_m),
            ("nucleation_contrast", &self.nucleation_contrast),
        ];
        for (name, v) in scalars {
            if v.len() != n {
                return Err(DeepTimeError::invalid_config(format!(
                    "SlabForcing.{name} has {} entries for {n} cells",
                    v.len()
                )));
            }
            if let Some(i) = v.iter().position(|x| !x.is_finite()) {
                return Err(DeepTimeError::numerical_divergence(
                    "tectonics.slab",
                    0,
                    format!("SlabForcing.{name}[{i}] is not finite"),
                ));
            }
        }
        if self.feed_dir.len() != n || self.nucleation_dir.len() != n {
            return Err(DeepTimeError::invalid_config(
                "SlabForcing direction fields do not match the mesh",
            ));
        }
        if let Some(i) = self.trench_length_m.iter().position(|l| *l < 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "SlabForcing.trench_length_m[{i}] must be >= 0"
            )));
        }
        if let Some(i) = self.yield_strength_n_m.iter().position(|y| *y <= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "SlabForcing.yield_strength_n_m[{i}] must be > 0"
            )));
        }
        Ok(())
    }
}

/// Mass bookkeeping of one slab step (kg, area integrated).
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SlabStepReport {
    pub mass_before_kg: f64,
    pub mass_after_kg: f64,
    pub fed_kg: f64,
    pub nucleated_kg: f64,
    /// Slab mass handed to the mantle (sinking plus break-off).
    pub sunk_kg: f64,
    pub nucleating_cells: usize,
}

impl SlabStepReport {
    /// `before + fed + nucleated - sunk - after`, relative to the largest term.
    pub fn relative_residual(&self) -> f64 {
        let r = self.mass_before_kg + self.fed_kg + self.nucleated_kg
            - self.sunk_kg
            - self.mass_after_kg;
        let scale = self
            .mass_before_kg
            .abs()
            .max(self.mass_after_kg.abs())
            .max(self.fed_kg + self.nucleated_kg)
            .max(self.sunk_kg)
            .max(f64::MIN_POSITIVE);
        r.abs() / scale
    }
}

/// Slab-derived outputs for the arc, back-arc and mantle stages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlabOutputs {
    /// Arc volcanic line intensity per cell (sum of established-slab weights mapped onto it).
    pub arc_volcanic_line: Vec<f64>,
    /// Back-arc heating trigger intensity per cell.
    pub backarc_heat_trigger: Vec<f64>,
    /// Cold slab mass flux into the mantle (kg m^-2 s^-1) over the last step.
    pub cold_sink_kg_m2_s: Vec<f64>,
}

/// The mantle-frame slab state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlabState {
    pub s_kg_m2: Vec<f64>,
    /// Unit tangent subduction polarity (3D), from the subducting toward the overriding plate;
    /// zero where `S = 0`.
    pub polarity_dir: Vec<[f64; 3]>,
    /// Sink rate of the last step (kg m^-2 s^-1).
    pub sink_rate_kg_m2_s: Vec<f64>,
}

impl SlabState {
    pub fn new(n: usize) -> Self {
        Self {
            s_kg_m2: vec![0.0; n],
            polarity_dir: vec![[0.0; 3]; n],
            sink_rate_kg_m2_s: vec![0.0; n],
        }
    }

    pub fn total_mass_kg(&self, mesh: &CubedSphere) -> f64 {
        self.s_kg_m2
            .iter()
            .zip(&mesh.area_m2)
            .map(|(s, a)| s * a)
            .sum()
    }

    /// Established-slab weight `S / (S + S_seed)` in `[0, 1)`.
    pub fn presence(&self, mesh: &CubedSphere, params: &SlabParams, c: usize) -> f64 {
        let s = self.s_kg_m2[c];
        let est = params.established_kg_m2(mesh.cell_spacing_m(c));
        s / (s + est)
    }

    /// `S`-weighted polarity over the stencil of `c` projected into `c`'s tangent plane (unit, or
    /// zero when no slab hangs nearby) and the stencil maximum of `S`.
    pub fn polarity_at(&self, mesh: &CubedSphere, c: usize) -> ([f64; 3], f64) {
        let mut acc = [0.0; 3];
        let mut s_max: f64 = 0.0;
        for &s in mesh.stencil_of(c) {
            let s = s as usize;
            let w = self.s_kg_m2[s];
            s_max = s_max.max(w);
            if w > 0.0 {
                acc = add3(acc, scale3(self.polarity_dir[s], w));
            }
        }
        let p = mesh.pos[c];
        let t = sub3(acc, scale3(p, dot3(acc, p)));
        let nt = norm3(t);
        if nt > 0.0 {
            (scale3(t, 1.0 / nt), s_max)
        } else {
            ([0.0; 3], s_max)
        }
    }

    fn validate(&self, n: usize) -> DeepTimeResult<()> {
        if self.s_kg_m2.len() != n
            || self.polarity_dir.len() != n
            || self.sink_rate_kg_m2_s.len() != n
        {
            return Err(DeepTimeError::invalid_config(
                "SlabState does not match the mesh",
            ));
        }
        if let Some(i) = self
            .s_kg_m2
            .iter()
            .position(|s| !(s.is_finite() && *s >= 0.0))
        {
            return Err(DeepTimeError::numerical_divergence(
                "tectonics.slab",
                0,
                format!("S[{i}] = {} is not finite and >= 0", self.s_kg_m2[i]),
            ));
        }
        Ok(())
    }

    /// Nucleation rate (kg m^-2 s^-1) at cell `c` for the given forcing.
    /// Nucleation fades as `1 - w_established`: it starts slabs, the feed then sustains them.
    pub fn nucleation_rate(
        &self,
        mesh: &CubedSphere,
        params: &SlabParams,
        f: &SlabForcing,
        c: usize,
    ) -> f64 {
        if norm3(f.nucleation_dir[c]) == 0.0 {
            return 0.0;
        }
        let excess = (f.nucleation_drive_n_m[c] / f.yield_strength_n_m[c] - 1.0).clamp(0.0, 1.0);
        let contrast = f.nucleation_contrast[c].clamp(0.0, 1.0);
        params.established_kg_m2(mesh.cell_spacing_m(c)) / params.nucleation_time_s
            * excess
            * contrast
            * (1.0 - self.presence(mesh, params, c))
    }

    /// Advances `S` by `dt_s` with the exact exponential integrator of the linear decay at
    /// frozen sources, updates polarity, and returns the mass ledger of the step.
    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        params: &SlabParams,
        f: &SlabForcing,
        dt_s: f64,
    ) -> DeepTimeResult<SlabStepReport> {
        params.validate()?;
        let n = mesh.cell_count();
        self.validate(n)?;
        f.validate(n)?;
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "slab step dt must be finite > 0, got {dt_s}"
            )));
        }
        let mut rep = SlabStepReport {
            mass_before_kg: self.total_mass_kg(mesh),
            ..Default::default()
        };
        for c in 0..n {
            let a = mesh.area_m2[c];
            let s0 = self.s_kg_m2[c];
            let net = f.entering_net_deficit_kg_m2[c];
            let phi_ocean = (net / params.feed_buoyancy_scale_kg_m2).clamp(0.0, 1.0);
            let b = (-net / params.breakoff_buoyancy_scale_kg_m2).clamp(0.0, 1.0);
            let conv = f.convergence_m_s[c].max(0.0);
            let w_est = self.presence(mesh, params, c);
            let feed = f.entering_thermal_deficit_kg_m2[c].max(0.0) * conv * f.trench_length_m[c]
                / a
                * phi_ocean
                * w_est;
            let feed = if norm3(f.feed_dir[c]) > 0.0 {
                feed
            } else {
                0.0
            };
            let nuc = self.nucleation_rate(mesh, params, f, c);
            if nuc > 0.0 {
                rep.nucleating_cells += 1;
            }
            let lambda = params.sink_rate_per_s(conv) + b / params.tau_breakoff_s;
            let decay = (-lambda * dt_s).exp();
            let src = feed + nuc;
            let s1 = s0 * decay + src * (1.0 - decay) / lambda;
            if !(s1.is_finite() && s1 >= 0.0) {
                return Err(DeepTimeError::numerical_divergence(
                    "tectonics.slab",
                    0,
                    format!("S at cell {c} became {s1}"),
                ));
            }
            let fed = feed * dt_s * a;
            let nucleated = nuc * dt_s * a;
            let sunk = s0 * a + fed + nucleated - s1 * a;
            rep.fed_kg += fed;
            rep.nucleated_kg += nucleated;
            rep.sunk_kg += sunk;
            self.sink_rate_kg_m2_s[c] = sunk / (a * dt_s);
            // Polarity: mass-weighted blend of surviving slab and new material directions.
            let p = mesh.pos[c];
            let mut dir = scale3(self.polarity_dir[c], s0 * decay);
            dir = add3(dir, scale3(f.feed_dir[c], feed * dt_s));
            dir = add3(dir, scale3(f.nucleation_dir[c], nuc * dt_s));
            let t = sub3(dir, scale3(p, dot3(dir, p)));
            let nt = norm3(t);
            self.polarity_dir[c] = if s1 > 0.0 && nt > 0.0 {
                scale3(t, 1.0 / nt)
            } else {
                [0.0; 3]
            };
            self.s_kg_m2[c] = s1;
        }
        rep.mass_after_kg = self.total_mass_kg(mesh);
        Ok(rep)
    }

    /// Slab-pull force in kernel dof layout (N): `eff * g * S * area` along the polarity, half
    /// at the slab cell and half spread over its subducting-side stencil neighbours.
    pub fn pull_rhs(
        &self,
        mesh: &CubedSphere,
        grad: &GradientOperator,
        params: &SlabParams,
        gravity_m_s2: f64,
    ) -> DeepTimeResult<Vec<f64>> {
        let n = mesh.cell_count();
        self.validate(n)?;
        let mut rhs = vec![0.0; 2 * n];
        for c in 0..n {
            let s = self.s_kg_m2[c];
            let p = self.polarity_dir[c];
            if s <= 0.0 || norm3(p) == 0.0 {
                continue;
            }
            let force = scale3(
                p,
                params.pull_efficiency * gravity_m_s2 * s * mesh.area_m2[c],
            );
            let pl = mesh.tangent_from_3d(c, p);
            let nbrs = grad.neighbors(c);
            let weights: Vec<f64> = nbrs
                .iter()
                .map(|(_, u, _)| (-(u[0] * pl[0] + u[1] * pl[1])).max(0.0))
                .collect();
            let wsum: f64 = weights.iter().sum();
            let self_share = if wsum > 0.0 { 0.5 } else { 1.0 };
            let mut put = |cell: usize, share: f64| {
                let t = mesh.tangent_from_3d(cell, scale3(force, share));
                rhs[2 * cell] += t[0];
                rhs[2 * cell + 1] += t[1];
            };
            put(c, self_share);
            if wsum > 0.0 {
                for ((s, _, _), w) in nbrs.iter().zip(&weights) {
                    if *w > 0.0 {
                        put(*s as usize, 0.5 * w / wsum);
                    }
                }
            }
        }
        Ok(rhs)
    }

    /// Arc volcanic line, back-arc heating trigger and cold mantle sink flux.
    pub fn outputs(&self, mesh: &CubedSphere, params: &SlabParams) -> DeepTimeResult<SlabOutputs> {
        params.validate()?;
        let n = mesh.cell_count();
        self.validate(n)?;
        let r = mesh.radius_m();
        let mut arc = vec![0.0; n];
        let mut backarc = vec![0.0; n];
        let step_along = |c: usize, dist: f64| -> DeepTimeResult<u32> {
            let th = dist / r;
            let p = mesh.pos[c];
            let q = add3(scale3(p, th.cos()), scale3(self.polarity_dir[c], th.sin()));
            mesh.locate(q)
        };
        for c in 0..n {
            if self.s_kg_m2[c] <= 0.0 || norm3(self.polarity_dir[c]) == 0.0 {
                continue;
            }
            let w = self.presence(mesh, params, c);
            arc[step_along(c, params.arc_distance_m)? as usize] += w;
            let h = mesh.cell_spacing_m(c);
            let samples = ((params.backarc_reach_m / (0.5 * h)).ceil() as usize).max(1);
            let mut hit: Vec<u32> = Vec::with_capacity(samples);
            for k in 1..=samples {
                let d = params.arc_distance_m + params.backarc_reach_m * k as f64 / samples as f64;
                let cell = step_along(c, d)?;
                if !hit.contains(&cell) {
                    hit.push(cell);
                }
            }
            for cell in hit {
                backarc[cell as usize] += w;
            }
        }
        Ok(SlabOutputs {
            arc_volcanic_line: arc,
            backarc_heat_trigger: backarc,
            cold_sink_kg_m2_s: self.sink_rate_kg_m2_s.clone(),
        })
    }
}
