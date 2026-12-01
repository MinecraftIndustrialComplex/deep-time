// SPDX-License-Identifier: MPL-2.0
//! Mantle-frame slab state `S(x)` (D-01).
//!
//! `S` is the negatively buoyant slab mass hanging below each mantle-frame cell (kg/m^2 of cell
//! area). It evolves as
//!
//! ```text
//! dS/dt = F - S (max(v_free, v_conv) / l_um + b / tau_breakoff)
//! F     = dm'(entering) * v_conv * l_c / A_c * phi_ocean * w_sub      (thermal deficit inflow)
//! w_sub = max(w_established, w_fail)
//! w_fail = clamp(drive / yield - 1, 0, 1) * contrast
//! ```
//!
//! with `l_um` the slab length that hangs in the upper mantle and `v_free = l_um / tau_sink` the
//! free sinking speed. A slab descends at the faster of its free sinking speed and the rate at
//! which the plate feeds it (a slab cannot descend slower than it is pushed in), so a fed slab is
//! a conveyor whose upper-mantle mass saturates at `dm' l_um` (the mass that pulls): slab pull
//! is bounded by the length of slab the upper mantle can hold, not by how fast the plate already
//! moves, and the pull and convergence feedback has a finite plate speed.
//!
//! `l_c` is the trench length attributed to the cell, `A_c` its area, `phi_ocean` a ramp on the
//! entering column's net negative buoyancy, `b` a ramp on its positive buoyancy (continental
//! crust arriving: break-off), and `w_established = S / (S + m_seed / h)` with `h` the cell
//! spacing.
//!
//! A slab gains mass only by consuming lithosphere that actually converges into its trench
//! (`v_conv > 0`): the converging plate subducts where a slab already hangs (`w_established`) or
//! where the margin fails under its unsupported edge load plus compression (`w_fail`, the
//! subduction initiation criterion; no hazard draws). A margin that fails without converging
//! adds nothing, and the slab of a trench that stops converging sinks away, so a slab never
//! pulls on a margin that is not subducting. The slab pulls the subducting plate with
//! `eff * g * S` per unit area (applied to the plate behind its weak trench), keeps its trench
//! weak through the megathrust strength, and hands its sinking mass to the mantle as a cold sink
//! flux.
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::grad::GradientOperator;
use deeptime_kernel::mesh::{CubedSphere, add3, dot3, norm3, scale3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};

pub const SECONDS_PER_MYR: f64 = 3.155_76e13;

/// Largest number of trench-zone cells a slab pull crosses on its way to the subducting plate
/// (see [`SlabState::pull_rhs`]).
pub const PULL_TRANSMISSION_HOPS: usize = 3;

/// Physical parameters of the slab state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlabParams {
    /// Residence time of slab mass in the upper mantle once its trench stops feeding it (s),
    /// `l_um / v_free`. An attached slab descends with its plate (a conveyor at
    /// `max(v_free, v_conv)`), so it keeps its upper-mantle length at any convergence above
    /// `v_free` and drains only when its trench stalls. 100 Myr (`v_free` about 0.7 cm/yr): a
    /// slab of a slowly converging trench still hangs to 660 km and pulls (it rolls back rather
    /// than thinning), while a detached or starved slab sinks out over the 10s of Myr its trench
    /// takes to die.
    pub tau_sink_s: f64,
    /// Slab length hanging in the upper mantle (m): the 660 km transition depth along the slab
    /// dip. A slab fed faster than `l_um / tau_sink` descends at the feed rate.
    #[serde(default = "default_upper_mantle_slab_length_m")]
    pub upper_mantle_slab_length_m: f64,
    /// Break-off e-folding time once buoyant material enters the trench (s).
    pub tau_breakoff_s: f64,
    /// Slab line density at which a trench counts as half established (kg/m): a stub of about
    /// 150 km of 50 Myr lithosphere.
    pub nucleation_seed_kg_m: f64,
    /// Net mass-deficit scale over which the oceanic feed switches on (kg/m^2).
    pub feed_buoyancy_scale_kg_m2: f64,
    /// Positive-buoyancy scale over which break-off switches on (kg/m^2).
    pub breakoff_buoyancy_scale_kg_m2: f64,
    /// Across-cell buoyancy contrast at which a failing margin subducts at the full rate
    /// (kg/m^2).
    pub nucleation_contrast_scale_kg_m2: f64,
    /// Fraction of slab weight transmitted to a plate at rest as pull (Conrad &
    /// Lithgow-Bertelloni 2002 window 0.1 to 1; 0.36 with the 12 cm/yr terminal speed
    /// reproduces the NNR-MORVEL56 speeds of the slab-pulled plates).
    pub pull_efficiency: f64,
    /// Terminal descent speed of an attached slab (m/s): the convergence rate at which the
    /// mantle's viscous resistance to the slab's descent takes up its whole transmitted weight
    /// (Conrad & Hager 1999). The pull a slab transmits to its plate falls linearly from
    /// `pull_efficiency g S` at rest to zero at this rate, so slab-driven plates have a finite
    /// speed however small they are.
    #[serde(default = "default_terminal_speed_m_s")]
    pub terminal_speed_m_s: f64,
    /// Fraction of slab weight that draws the overriding plate toward the trench (slab suction:
    /// the mantle flow a sinking slab drives drags both plates toward it, Conrad &
    /// Lithgow-Bertelloni 2002). Pull and suction are an internal force pair of the plate and
    /// slab system.
    #[serde(default = "default_suction_efficiency")]
    pub suction_efficiency: f64,
    /// Arc front distance from the trench (m), where the slab reaches about 110 km depth.
    pub arc_distance_m: f64,
    /// Back-arc reach behind the arc front (m).
    pub backarc_reach_m: f64,
}

fn default_upper_mantle_slab_length_m() -> f64 {
    660_000.0
}

fn default_suction_efficiency() -> f64 {
    0.05
}

fn default_terminal_speed_m_s() -> f64 {
    12.0 * 0.01 / 3.155_76e7
}

impl Default for SlabParams {
    fn default() -> Self {
        Self {
            tau_sink_s: 100.0 * SECONDS_PER_MYR,
            upper_mantle_slab_length_m: default_upper_mantle_slab_length_m(),
            tau_breakoff_s: 2.0 * SECONDS_PER_MYR,
            nucleation_seed_kg_m: 9.0e11,
            feed_buoyancy_scale_kg_m2: 1.0e6,
            breakoff_buoyancy_scale_kg_m2: 1.0e6,
            nucleation_contrast_scale_kg_m2: 5.0e6,
            pull_efficiency: 0.36,
            terminal_speed_m_s: default_terminal_speed_m_s(),
            suction_efficiency: default_suction_efficiency(),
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
            ("terminal_speed_m_s", self.terminal_speed_m_s),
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
        if !(self.suction_efficiency.is_finite() && self.suction_efficiency >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "SlabParams.suction_efficiency must be finite >= 0, got {}",
                self.suction_efficiency
            )));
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

    /// Share `min(S / S_seed, 1)` of the lithosphere converging into cell `c` that goes down an
    /// existing slab: a trench whose slab holds at least one seed line density consumes all of
    /// its converging oceanic lithosphere (the plate has nowhere else to go), a thinner remnant
    /// only its share.
    pub fn subducting_weight(&self, mesh: &CubedSphere, params: &SlabParams, c: usize) -> f64 {
        let est = params.established_kg_m2(mesh.cell_spacing_m(c));
        (self.s_kg_m2[c] / est).min(1.0)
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

    /// Subduction-initiation weight `w_fail = clamp(drive / yield - 1, 0, 1) * contrast` in
    /// `[0, 1]` of the margin at cell `c`: the share of the lithosphere converging into a cell
    /// without a slab that fails and starts to subduct. Zero without a lateral buoyancy contrast
    /// (no polarity to subduct with).
    pub fn failure_weight(f: &SlabForcing, c: usize) -> f64 {
        if norm3(f.nucleation_dir[c]) == 0.0 {
            return 0.0;
        }
        let excess = (f.nucleation_drive_n_m[c] / f.yield_strength_n_m[c] - 1.0).clamp(0.0, 1.0);
        excess * f.nucleation_contrast[c].clamp(0.0, 1.0)
    }

    /// Advances `S` by `dt_s` with the exact exponential integrator of the linear decay at
    /// frozen sources, updates polarity, and returns the mass ledger of the step.
    ///
    /// The thermal-deficit inflow `dm' v_conv l_c / A_c phi_ocean` of converging lithosphere
    /// enters the slab with weight `w_sub = max(w_established, w_fail)`. The part carried by an
    /// established slab is booked as fed, the part a failing margin adds beyond it as nucleated.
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
            let inflow = if norm3(f.feed_dir[c]) > 0.0 {
                f.entering_thermal_deficit_kg_m2[c].max(0.0) * conv * f.trench_length_m[c] / a
                    * phi_ocean
            } else {
                0.0
            };
            let w_est = self.subducting_weight(mesh, params, c);
            let w_sub = w_est.max(Self::failure_weight(f, c));
            let feed = inflow * w_est;
            let nuc = inflow * (w_sub - w_est);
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
            // Polarity: mass-weighted blend of the surviving slab and the entering material.
            let p = mesh.pos[c];
            let mut dir = scale3(self.polarity_dir[c], s0 * decay);
            dir = add3(dir, scale3(f.feed_dir[c], src * dt_s));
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

    /// Slab-pull force in kernel dof layout (N): `eff * g * S * area` along the polarity, applied
    /// to the subducting plate behind the trench.
    ///
    /// The slab hangs from the edge of the subducting plate and pulls it through the slab, not
    /// through the megathrust: the trench zone (every cell that carries a slab of this polarity)
    /// is the weak plate boundary between the subducting and the overriding plate (damage plus
    /// megathrust weakening), so a pull loaded onto it would mostly shear the trench cells past
    /// their neighbours instead of moving the plate whose lithosphere sinks. The pull of a slab
    /// cell therefore travels upstream (against its polarity) through the trench zone and loads
    /// the first plate cells behind it: at each hop it is spread over the stencil neighbours on
    /// the subducting side (weights `max(-u . polarity, 0)`), each neighbour keeps the share
    /// `1 - w` and passes on `w = min(S / S_seed, 1)` when it carries a slab of the same polarity
    /// itself, and whatever is still in transit after [`PULL_TRANSMISSION_HOPS`] hops loads the
    /// last cells reached. A slab cell without any subducting-side neighbour keeps its own pull.
    /// The sheet solve uses [`Self::pull_rhs_through`], which also passes the pull through
    /// damaged plate-boundary cells.
    pub fn pull_rhs(
        &self,
        mesh: &CubedSphere,
        grad: &GradientOperator,
        params: &SlabParams,
        gravity_m_s2: f64,
    ) -> DeepTimeResult<Vec<f64>> {
        let n = mesh.cell_count();
        self.pull_rhs_through(mesh, grad, params, gravity_m_s2, &vec![0.0; n])
    }

    /// As [`Self::pull_rhs`], with the pull also travelling through weakened plate-boundary
    /// cells: a cell passes on `max(w, weakness)` of what reaches it, where `weakness` in
    /// `[0, 1)` is its fractional loss of yield strength (damage and megathrust weakening), so
    /// the pull loads the intact subducting plate rather than the faults around the trench.
    pub fn pull_rhs_through(
        &self,
        mesh: &CubedSphere,
        grad: &GradientOperator,
        params: &SlabParams,
        gravity_m_s2: f64,
        weakness: &[f64],
    ) -> DeepTimeResult<Vec<f64>> {
        let n = mesh.cell_count();
        self.validate(n)?;
        if weakness.len() != n {
            return Err(DeepTimeError::invalid_config(
                "pull_rhs_through: weakness does not match the mesh",
            ));
        }
        let mut rhs = vec![0.0; 2 * n];
        // Pass-through share of each cell for a pull of polarity `p`.
        let pass = |j: usize, p: [f64; 3]| -> f64 {
            let slab = if dot3(self.polarity_dir[j], p) > 0.0 {
                self.subducting_weight(mesh, params, j)
            } else {
                0.0
            };
            slab.max(weakness[j].clamp(0.0, 1.0))
        };
        let mut frontier: Vec<(usize, f64)> = Vec::new();
        let mut next: Vec<(usize, f64)> = Vec::new();
        for c in 0..n {
            let s = self.s_kg_m2[c];
            let p = self.polarity_dir[c];
            if s <= 0.0 || norm3(p) == 0.0 {
                continue;
            }
            let weight = gravity_m_s2 * s * mesh.area_m2[c];
            // Pull: along the polarity, loaded upstream on the subducting plate. Suction: against
            // the polarity, loaded downstream on the overriding plate.
            for (eff, side) in [
                (params.pull_efficiency, -1.0),
                (-params.suction_efficiency, 1.0),
            ] {
                if eff == 0.0 {
                    continue;
                }
                let force = scale3(p, eff * weight);
                let mut put = |cell: usize, share: f64| {
                    let t = mesh.tangent_from_3d(cell, scale3(force, share));
                    rhs[2 * cell] += t[0];
                    rhs[2 * cell + 1] += t[1];
                };
                frontier.clear();
                frontier.push((c, 1.0));
                for hop in 0..=PULL_TRANSMISSION_HOPS {
                    next.clear();
                    for &(cell, share) in &frontier {
                        let pl = mesh.tangent_from_3d(cell, p);
                        let nbrs = grad.neighbors(cell);
                        let wsum: f64 = nbrs
                            .iter()
                            .map(|(_, u, _)| (side * (u[0] * pl[0] + u[1] * pl[1])).max(0.0))
                            .sum();
                        if wsum <= 0.0 || hop == PULL_TRANSMISSION_HOPS {
                            put(cell, share);
                            continue;
                        }
                        for (j, u, _) in nbrs {
                            let w = (side * (u[0] * pl[0] + u[1] * pl[1])).max(0.0);
                            if w <= 0.0 {
                                continue;
                            }
                            let j = *j as usize;
                            let sj = share * w / wsum;
                            let through = pass(j, p);
                            put(j, sj * (1.0 - through));
                            if through > 0.0 {
                                next.push((j, sj * through));
                            }
                        }
                    }
                    if next.is_empty() {
                        break;
                    }
                    std::mem::swap(&mut frontier, &mut next);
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
