// SPDX-License-Identifier: MPL-2.0
//! Continuum viscoplastic thin sheet (D-01) with slip-based crack-band damage.
//!
//! Momentum balance (spec 01 section 2.5, `lambda_r = 1` everywhere):
//!
//! ```text
//! div_s( 2 eta_bar (eps + tr(eps) P) ) - c_b v  =  grad_s Gamma - f_slab - c_b v_b
//! eta_bar = clamp( min( eta_ductile, S_y f(D) / (2 eps_II) ), eta_min, eta_max )
//! S_y     = tau_y * L_lith, lowered toward the megathrust line strength where a slab hangs
//! ```
//!
//! The operator is the kernel's dual-mesh SPD energy (`assemble_viscous_sheet`) with positive
//! basal drag and the optional semi-implicit thickness term; the effective viscosity is found by
//! log-space under-relaxed Picard iteration. Area creation and destruction happen at the trench
//! through the weak megathrust and the slab sink, not through an oceanic `lambda_r` discount.
//!
//! Damage is slip-based crack-band damage, `dD/dt = (1 - D) eps_p dx / D_c - D / tau_heal`
//! (slip across a band of one cell width `dx`, so grid independent, with thermal healing),
//! integrated exactly over each step. Strength weakens as `f(D) = 1 - (1 - f_min) min(D, 1)`. The slip is frictional:
//! `eps_p` is the plastic part of the strain rate (`SheetSolution::plastic_strain_rate_s`), so
//! the ductile creep of plate interiors builds no faults and damage localizes on the yielding
//! bands that become plate boundaries.
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::grad::GradientOperator;
use crate::provider::StrainFields;
use crate::slab::{SECONDS_PER_MYR, SlabParams, SlabState};
use deeptime_kernel::column::{ColumnInput, ColumnModel};
use deeptime_kernel::mesh::{CubedSphere, cross3, scale3};
use deeptime_kernel::solver::{
    LinearSolver, Preconditioner, PreconditionerKind, SolveReport, SolverConfig, SpdMatrix,
    assemble_scalar_laplacian, assemble_viscous_sheet, gpe_force_rhs,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::{CancelToken, Executor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const STAGE: &str = "tectonics.sheet";

/// Slip-based crack-band damage parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DamageParams {
    /// Critical slip `D_c` that fully weakens a band (m).
    pub critical_slip_m: f64,
    /// Thermal healing time (s); 10 to 100 Myr per spec 01 section 2.6.
    pub heal_time_s: f64,
    /// Strength factor of a fully damaged band.
    pub min_strength_factor: f64,
}

impl Default for DamageParams {
    fn default() -> Self {
        Self {
            critical_slip_m: 100_000.0,
            heal_time_s: 50.0 * SECONDS_PER_MYR,
            min_strength_factor: 0.05,
        }
    }
}

impl DamageParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let ok = self.critical_slip_m.is_finite()
            && self.critical_slip_m > 0.0
            && self.heal_time_s.is_finite()
            && self.heal_time_s > 0.0
            && self.min_strength_factor > 0.0
            && self.min_strength_factor <= 1.0;
        if ok {
            Ok(())
        } else {
            Err(DeepTimeError::invalid_config(format!(
                "invalid DamageParams {self:?}"
            )))
        }
    }

    /// Strength factor `f(D)` in `[f_min, 1]`.
    pub fn strength_factor(&self, d: f64) -> f64 {
        1.0 - (1.0 - self.min_strength_factor) * d.clamp(0.0, 1.0)
    }
}

/// Advances slip damage over `dt_s` with slip strain rates `eps_ii_s`.
///
/// Damage is the weakened fraction of the band: each critical slip `D_c` destroys the same
/// fraction of the remaining intact strength while thermal healing restores it, so
///
/// ```text
/// dD/dt = (1 - D) r - D / tau_heal,   r = eps_p dx / D_c
/// ```
///
/// with `eps_p dx` the slip rate across a band one cell `dx` wide (grid independent). At the
/// slip rate of the step this is linear in `D` and is integrated exactly:
/// `D(dt) = D* + (D0 - D*) exp(-(r + 1 / tau_heal) dt)` with the steady damage
/// `D* = r / (r + 1 / tau_heal)`. `D` stays in `[0, 1]`, a band that keeps slipping holds the
/// damage its slip rate sustains (independent of the step length), and a band that stops
/// slipping heals as `exp(-t / tau_heal)`. (Saturating over the step and then healing over the
/// whole step instead capped an actively slipping band at `exp(-dt / tau_heal)`, about 0.9 at
/// 5 Myr steps, which left every plate boundary several times stronger than its slip sustains.)
///
/// Pass the frictional slip rate `SheetSolution::plastic_strain_rate_s` (as `TectonicModel`
/// does): ductile creep is not fault slip, and feeding the total `eps_II` damages slowly creeping
/// plate interiors everywhere instead of localizing plate boundaries.
pub fn damage_step(
    mesh: &CubedSphere,
    damage: &mut [f64],
    eps_ii_s: &[f64],
    params: &DamageParams,
    dt_s: f64,
) -> DeepTimeResult<()> {
    params.validate()?;
    let n = mesh.cell_count();
    if damage.len() != n || eps_ii_s.len() != n {
        return Err(DeepTimeError::invalid_config(
            "damage_step: field lengths do not match the mesh",
        ));
    }
    if !(dt_s.is_finite() && dt_s > 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "damage_step: dt must be finite > 0, got {dt_s}"
        )));
    }
    let heal_rate = 1.0 / params.heal_time_s;
    for c in 0..n {
        if !(0.0..=1.0).contains(&damage[c]) {
            return Err(DeepTimeError::numerical_divergence(
                "tectonics.damage",
                0,
                format!("damage at cell {c} is {} outside [0, 1]", damage[c]),
            ));
        }
        let r = eps_ii_s[c].max(0.0) * mesh.cell_spacing_m(c) / params.critical_slip_m;
        let rate = r + heal_rate;
        let steady = r / rate;
        let d = steady + (damage[c] - steady) * (-rate * dt_s).exp();
        if !(d.is_finite() && (0.0..=1.0).contains(&d)) {
            return Err(DeepTimeError::numerical_divergence(
                "tectonics.damage",
                0,
                format!("damage at cell {c} became {d}"),
            ));
        }
        damage[c] = d;
    }
    Ok(())
}

/// Plastic dissipation of a deforming band per unit boundary length (W/m):
/// `sum_c 2 S_y,c f(D_c) eps_II,c area_c / length_m`, the stress power `sigma : eps` of the
/// sheet at `eta_bar = S / (2 eps_II)` (`4 eta_bar eps_II^2` with the out-of-plane strain).
pub fn plastic_dissipation_per_length(
    mesh: &CubedSphere,
    yield_line_strength_n_m: &[f64],
    damage: &[f64],
    eps_ii_s: &[f64],
    params: &DamageParams,
    length_m: f64,
) -> f64 {
    (0..mesh.cell_count())
        .map(|c| {
            2.0 * yield_line_strength_n_m[c]
                * params.strength_factor(damage[c])
                * eps_ii_s[c]
                * mesh.area_m2[c]
        })
        .sum::<f64>()
        / length_m
}

/// Rheology, forcing and numerics of the sheet solve.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetParams {
    /// Effective lithosphere yield stress `tau_y` (Pa), e.g. `PlanetSpec::yield_stress_pa`.
    pub yield_stress_pa: f64,
    pub eta_bar_min_pa_s_m: f64,
    pub eta_bar_max_pa_s_m: f64,
    /// Strain rate at which the column envelope strength sets the ductile viscosity (s^-1).
    pub reference_strain_rate_s: f64,
    /// Strain-rate floor in the plastic viscosity (s^-1).
    pub strain_rate_floor_s: f64,
    /// Basal drag `c_b = eta_asthenosphere / h_channel` (Pa s/m), `> 0`.
    pub basal_drag_pa_s_m: f64,
    /// Mantle basal flow `v_b = -beta grad(delta_T_m)` coefficient (m^2 s^-1 K^-1).
    ///
    /// Buoyancy-driven channel flow of the shell under the plates,
    /// `beta = alpha rho_m g D^3 / (12 eta_a)`: with `D` = 300 km and an asthenosphere of
    /// `eta_a` about `2.3e19` Pa s, `beta` is about `9.5e-5`, so a 100 K anomaly varying over
    /// 2,500 km drives a basal flow of about 12 cm/yr before the low-pass of
    /// [`SheetParams::mantle_flow_filter_length_m`].
    pub mantle_flow_m2_s_k: f64,
    /// Megathrust trench line strength (N/m), about `1e12`.
    pub megathrust_strength_n_m: f64,
    /// Length `L` of the Helmholtz low-pass on the mantle anomaly that drives the basal flow
    /// ([`mantle_flow_filter`], m). The flow then answers an anomaly of wavenumber `k` as
    /// `beta k / (1 + L^2 k^2)`, the shape of the Stokes response of a convecting layer: it peaks
    /// at the wavelength `2 pi L`, so about 1,000 km puts the strongest flow at whole-mantle
    /// convection scales (about 6,300 km, degree 6), while the narrow cold anomaly of a slab
    /// draws only a broad, weak inflow instead of a grid-scale jet.
    pub mantle_flow_filter_length_m: f64,
    /// Time step of the semi-implicit thickness term (s); `0` for an instantaneous solve.
    pub semi_implicit_dt_s: f64,
    pub picard_max_iters: usize,
    /// Relative velocity change at which Picard stops.
    pub picard_rel_tol: f64,
    /// Log-space under-relaxation of the viscosity update in `(0, 1]`.
    pub picard_relaxation: f64,
    pub preconditioner: PreconditionerKind,
    pub linear_rel_tol: f64,
    pub linear_max_iters: usize,
    pub damage: DamageParams,
    pub slab: SlabParams,
}

impl SheetParams {
    /// Earth-calibrated defaults with the planet's yield stress.
    ///
    /// Calibrated against the NNR-MORVEL56 present-day benchmark (prescribed slabs and damaged
    /// boundaries) and the coupled self-organization test (no slab, no damage and no prescribed
    /// kinematics at the start): mantle basal flow of about 5 cm/yr per 100 K anomaly, and a
    /// 10 km critical slip so a plastic shear band weakens fully after about 10 km of fault slip.
    pub fn earth_like(yield_stress_pa: f64) -> Self {
        Self {
            yield_stress_pa,
            eta_bar_min_pa_s_m: 1.0e25,
            eta_bar_max_pa_s_m: 1.0e29,
            reference_strain_rate_s: 1.0e-15,
            strain_rate_floor_s: 1.0e-21,
            basal_drag_pa_s_m: 5.0e14,
            mantle_flow_m2_s_k: 9.5e-5,
            megathrust_strength_n_m: 1.0e12,
            mantle_flow_filter_length_m: 1_000_000.0,
            semi_implicit_dt_s: 0.0,
            picard_max_iters: 60,
            picard_rel_tol: 2.0e-3,
            picard_relaxation: 0.6,
            preconditioner: PreconditionerKind::CoarseGridGalerkin,
            linear_rel_tol: 1.0e-8,
            linear_max_iters: 4_000,
            damage: DamageParams {
                critical_slip_m: 60_000.0,
                min_strength_factor: 0.05,
                heal_time_s: 50.0 * SECONDS_PER_MYR,
            },
            slab: SlabParams::default(),
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            ("yield_stress_pa", self.yield_stress_pa),
            ("eta_bar_min_pa_s_m", self.eta_bar_min_pa_s_m),
            ("eta_bar_max_pa_s_m", self.eta_bar_max_pa_s_m),
            ("reference_strain_rate_s", self.reference_strain_rate_s),
            ("strain_rate_floor_s", self.strain_rate_floor_s),
            ("basal_drag_pa_s_m", self.basal_drag_pa_s_m),
            ("megathrust_strength_n_m", self.megathrust_strength_n_m),
            ("picard_rel_tol", self.picard_rel_tol),
            ("picard_relaxation", self.picard_relaxation),
            ("linear_rel_tol", self.linear_rel_tol),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "SheetParams.{name} must be finite > 0, got {v}"
                )));
            }
        }
        if self.eta_bar_min_pa_s_m >= self.eta_bar_max_pa_s_m
            || self.picard_relaxation > 1.0
            || self.picard_max_iters == 0
            || self.linear_max_iters == 0
            || !(self.semi_implicit_dt_s.is_finite() && self.semi_implicit_dt_s >= 0.0)
            || !self.mantle_flow_m2_s_k.is_finite()
            || !(self.mantle_flow_filter_length_m.is_finite()
                && self.mantle_flow_filter_length_m >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "inconsistent SheetParams {self:?}"
            )));
        }
        self.damage.validate()?;
        self.slab.validate()
    }
}

/// Explicit per-cell column state of the sheet (mantle frame at this epoch).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SheetColumns {
    pub sediment_thickness_m: Vec<f64>,
    pub felsic_thickness_m: Vec<f64>,
    pub mafic_thickness_m: Vec<f64>,
    pub thermal_age_myr: Vec<f64>,
    pub mantle_delta_t_k: Vec<f64>,
}

impl SheetColumns {
    pub fn len(&self) -> usize {
        self.felsic_thickness_m.len()
    }

    pub fn is_empty(&self) -> bool {
        self.felsic_thickness_m.is_empty()
    }

    fn validate(&self, n: usize) -> DeepTimeResult<()> {
        let fields = [
            ("sediment_thickness_m", &self.sediment_thickness_m),
            ("felsic_thickness_m", &self.felsic_thickness_m),
            ("mafic_thickness_m", &self.mafic_thickness_m),
            ("thermal_age_myr", &self.thermal_age_myr),
            ("mantle_delta_t_k", &self.mantle_delta_t_k),
        ];
        for (name, v) in fields {
            if v.len() != n {
                return Err(DeepTimeError::invalid_config(format!(
                    "SheetColumns.{name} has {} entries for {n} cells",
                    v.len()
                )));
            }
        }
        Ok(())
    }
}

/// Column-derived fields the sheet needs, evaluated through the one `ColumnModel`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColumnFields {
    pub gamma_n_m: Vec<f64>,
    /// Depth-integrated yield-envelope strength at the model's reference strain rate (N/m).
    pub envelope_strength_n_m: Vec<f64>,
    /// Thermal lithosphere thickness (LAB depth, m).
    pub lithosphere_thickness_m: Vec<f64>,
    /// Net mass deficit relative to mantle (kg/m^2): positive sinks, negative floats.
    pub net_deficit_kg_m2: Vec<f64>,
    /// Thermal (conductive boundary layer) mass deficit (kg/m^2).
    pub thermal_deficit_kg_m2: Vec<f64>,
    pub water_depth_m: Vec<f64>,
    pub felsic_thickness_m: Vec<f64>,
    /// `rho_c g (1 - rho_c / rho_m) H_c^2` (Pa m^2... per second of step: Pa s m per s).
    pub thickness_stiffness_pa_m: Vec<f64>,
    pub mantle_delta_t_k: Vec<f64>,
    pub gravity_m_s2: f64,
    /// Number of distinct columns actually evaluated.
    pub unique_columns: usize,
}

impl ColumnFields {
    /// Evaluates every column with isostatic water loading to `sea_level_m` (height above the
    /// model's free-mantle datum). Identical columns are evaluated once.
    pub fn evaluate(
        model: &ColumnModel,
        cols: &SheetColumns,
        sea_level_m: f64,
    ) -> DeepTimeResult<Self> {
        let n = cols.len();
        cols.validate(n)?;
        if !sea_level_m.is_finite() {
            return Err(DeepTimeError::invalid_config("sea_level_m must be finite"));
        }
        let p = model.params();
        let g = p.gravity_m_s2;
        let water_factor = 1.0 - p.water_density_kg_m3 / p.mantle_density_kg_m3;
        type Key = [u64; 5];
        type Value = (f64, f64, f64, f64, f64, f64);
        let mut cache: BTreeMap<Key, Value> = BTreeMap::new();
        let mut out = Self {
            gamma_n_m: Vec::with_capacity(n),
            envelope_strength_n_m: Vec::with_capacity(n),
            lithosphere_thickness_m: Vec::with_capacity(n),
            net_deficit_kg_m2: Vec::with_capacity(n),
            thermal_deficit_kg_m2: Vec::with_capacity(n),
            water_depth_m: Vec::with_capacity(n),
            felsic_thickness_m: cols.felsic_thickness_m.clone(),
            thickness_stiffness_pa_m: Vec::with_capacity(n),
            mantle_delta_t_k: cols.mantle_delta_t_k.clone(),
            gravity_m_s2: g,
            unique_columns: 0,
        };
        for c in 0..n {
            let base = ColumnInput {
                sediment_thickness_m: cols.sediment_thickness_m[c],
                felsic_thickness_m: cols.felsic_thickness_m[c],
                mafic_thickness_m: cols.mafic_thickness_m[c],
                thermal_age_myr: cols.thermal_age_myr[c],
                mantle_delta_t_k: cols.mantle_delta_t_k[c],
                ice_thickness_m: 0.0,
                water_depth_m: 0.0,
                extension_channels: BTreeMap::new(),
            };
            let key = [
                base.sediment_thickness_m.to_bits(),
                base.felsic_thickness_m.to_bits(),
                base.mafic_thickness_m.to_bits(),
                base.thermal_age_myr.to_bits(),
                base.mantle_delta_t_k.to_bits(),
            ];
            let val = match cache.get(&key) {
                Some(v) => *v,
                None => {
                    let dry = model
                        .evaluate(&base)
                        .map_err(|e| e.with_context(STAGE, 0))?;
                    let depth = ((sea_level_m - dry.airy_elev_m) / water_factor).max(0.0);
                    let wet = if depth > 0.0 {
                        let mut input = base.clone();
                        input.water_depth_m = depth;
                        model
                            .evaluate(&input)
                            .map_err(|e| e.with_context(STAGE, 0))?
                    } else {
                        dry
                    };
                    let q_over_g = wet.load_q_pa / g;
                    let net = q_over_g
                        - p.water_density_kg_m3 * depth
                        - p.mantle_density_kg_m3 * wet.solid_thickness_m;
                    let crust = p.sediment_density_kg_m3 * base.sediment_thickness_m
                        + p.felsic_density_kg_m3 * base.felsic_thickness_m
                        + p.mafic_density_kg_m3 * base.mafic_thickness_m;
                    let thermal = q_over_g - p.water_density_kg_m3 * depth - crust;
                    let v = (
                        wet.gpe_gamma,
                        wet.integrated_strength_n_m,
                        f64::from(wet.interior_profile.lab_depth_m),
                        net,
                        thermal,
                        depth,
                    );
                    cache.insert(key, v);
                    v
                }
            };
            out.gamma_n_m.push(val.0);
            out.envelope_strength_n_m.push(val.1);
            out.lithosphere_thickness_m.push(val.2);
            out.net_deficit_kg_m2.push(val.3);
            out.thermal_deficit_kg_m2.push(val.4);
            out.water_depth_m.push(val.5);
            let rho_c = p.felsic_density_kg_m3;
            let h = cols.sediment_thickness_m[c]
                + cols.felsic_thickness_m[c]
                + cols.mafic_thickness_m[c];
            out.thickness_stiffness_pa_m
                .push(rho_c * g * (1.0 - rho_c / p.mantle_density_kg_m3) * h * h);
        }
        out.unique_columns = cache.len();
        Ok(out)
    }

    pub fn len(&self) -> usize {
        self.gamma_n_m.len()
    }

    pub fn is_empty(&self) -> bool {
        self.gamma_n_m.is_empty()
    }

    /// Unsupported edge load of cell `c` (kg/m^2): the part of its thermal mass deficit that is
    /// not carried by an equally dense neighbour,
    /// `min( dm'_thermal(c), max_s (dm_net(c) - dm_net(s)) )` over the stencil neighbours `s`.
    ///
    /// Negative buoyancy can only bend a hinge down where the lithosphere has a free edge against
    /// more buoyant lithosphere (a passive continental margin, a young/old age offset, a thick
    /// crust boundary). Inside a smoothly cooling plate every column hangs between neighbours of
    /// almost the same density, so its weight is carried isostatically as a continuous plate and
    /// only the small cell-to-cell step is free to sink. At a sharp margin the step exceeds the
    /// column's own thermal deficit and the full slab weight is free.
    pub fn edge_load_kg_m2(&self, grad: &GradientOperator, c: usize) -> f64 {
        let net = &self.net_deficit_kg_m2;
        let step = grad
            .neighbors(c)
            .iter()
            .map(|&(s, _, _)| net[c] - net[s as usize])
            .fold(0.0f64, f64::max);
        step.min(self.thermal_deficit_kg_m2[c].max(0.0))
    }

    /// Stress-plus-buoyancy nucleation drive of `S(x)` at cell `c` (N/m):
    /// `g edge_load L_lith + compressive line stress` for columns that sink (net deficit `> 0`,
    /// i.e. ocean floor past the crustal-buoyancy crossover), and zero for buoyant columns. The
    /// pull of a nucleating slab is its unsupported thermal mass deficit
    /// ([`Self::edge_load_kg_m2`]), as in the slab-pull law (spec 01 section 2.7): the basaltic
    /// crust converts to eclogite on descent and stops resisting.
    pub fn nucleation_drive_n_m(
        &self,
        grad: &GradientOperator,
        c: usize,
        compressive_n_m: f64,
    ) -> f64 {
        if self.net_deficit_kg_m2[c] > 0.0 {
            self.gravity_m_s2 * self.edge_load_kg_m2(grad, c) * self.lithosphere_thickness_m[c]
                + compressive_n_m
        } else {
            0.0
        }
    }
}

/// Mechanical power of each driving and resisting term (W), `F . v` over the sphere.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ForceReport {
    pub gpe_power_w: f64,
    pub slab_pull_power_w: f64,
    pub mantle_traction_power_w: f64,
    pub basal_drag_dissipation_w: f64,
}

/// One converged sheet solve.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetSolution {
    /// Mantle-frame velocity dofs `(east, north)` per cell (m/s).
    pub v: Vec<f64>,
    pub strain: StrainFields,
    /// Viscosity of the final linear solve (Pa s m).
    pub eta_bar: Vec<f64>,
    /// Deviatoric line stress `2 eta_bar (eps + tr(eps) P)` as `(s11, s22, s12)` (N/m).
    pub line_stress_n_m: Vec<[f64; 3]>,
    /// Most compressive principal line stress magnitude (N/m, >= 0).
    pub compressive_stress_n_m: Vec<f64>,
    /// Effective yield line strength (damage and megathrust applied, N/m).
    pub yield_strength_n_m: Vec<f64>,
    /// Undamaged lithosphere yield line strength `tau_y L` (N/m).
    pub intact_yield_n_m: Vec<f64>,
    /// Cells where the plastic branch sets the viscosity.
    pub yielding: Vec<bool>,
    /// Plastic (frictional) part of the strain rate (s^-1): the total `eps_II` less the creep
    /// `sigma_II / (2 eta_ductile)` at the line stress of the solve,
    /// `eps_II (1 - eta_bar / eta_ductile)`. Zero where ductile creep carries the deformation.
    pub plastic_strain_rate_s: Vec<f64>,
    pub picard_iters: usize,
    pub picard_rel_change: f64,
    pub linear_iters: usize,
    pub forces: ForceReport,
    /// Net rotation of the mantle-frame velocity (rad/s).
    pub net_rotation_rad_s: [f64; 3],
}

impl SheetSolution {
    pub fn speed_m_s(&self, c: usize) -> f64 {
        self.v[2 * c].hypot(self.v[2 * c + 1])
    }

    /// Area-weighted RMS speed (m/s).
    pub fn rms_speed_m_s(&self, mesh: &CubedSphere) -> f64 {
        let (mut s, mut a) = (0.0, 0.0);
        for c in 0..mesh.cell_count() {
            let sp = self.speed_m_s(c);
            s += mesh.area_m2[c] * sp * sp;
            a += mesh.area_m2[c];
        }
        (s / a).sqrt()
    }
}

/// Net rotation `3 / (8 pi R^4) sum area (r x v)` of local-dof velocities (rad/s).
pub fn net_rotation(mesh: &CubedSphere, v: &[f64]) -> [f64; 3] {
    let r = mesh.radius_m();
    let mut acc = [0.0; 3];
    for c in 0..mesh.cell_count() {
        let v3 = mesh.tangent_to_3d(c, [v[2 * c], v[2 * c + 1]]);
        let m = cross3(scale3(mesh.pos[c], r), v3);
        for k in 0..3 {
            acc[k] += mesh.area_m2[c] * m[k];
        }
    }
    let f = 3.0 / (8.0 * std::f64::consts::PI * r.powi(4));
    [acc[0] * f, acc[1] * f, acc[2] * f]
}

/// Effective yield line strengths: `(effective, intact)`.
pub fn yield_strengths(
    mesh: &CubedSphere,
    params: &SheetParams,
    fields: &ColumnFields,
    damage: &[f64],
    slab: &SlabState,
) -> (Vec<f64>, Vec<f64>) {
    let n = mesh.cell_count();
    let mut eff = Vec::with_capacity(n);
    let mut intact = Vec::with_capacity(n);
    for c in 0..n {
        let s0 = params.yield_stress_pa * fields.lithosphere_thickness_m[c];
        let mut s = s0 * params.damage.strength_factor(damage[c]);
        let w = slab.presence(mesh, &params.slab, c);
        if s > params.megathrust_strength_n_m {
            s -= w * (s - params.megathrust_strength_n_m);
        }
        eff.push(s);
        intact.push(s0);
    }
    (eff, intact)
}

/// Fractional loss of yield strength `1 - S_y,eff / S_y,intact` per cell, in `[0, 1)`.
pub fn weakness_of(yield_eff: &[f64], yield_intact: &[f64]) -> Vec<f64> {
    yield_eff
        .iter()
        .zip(yield_intact)
        .map(|(e, i)| {
            if *i > 0.0 {
                (1.0 - e / i).clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// GPE force of the sheet in its difference form (N, kernel dof layout):
/// `F_c = (D^T Gamma)_c - Gamma_c (D^T 1)_c`.
///
/// Only lateral GPE differences push the lithosphere, so the force of a uniform `Gamma` must
/// vanish. The kernel's `gpe_force_rhs` (`D^T Gamma`, the exact adjoint of the cell divergence)
/// does not annihilate constants at the cube edges and corners, where the planar dual
/// triangles do not close the divergence theorem on the sphere: its column sums `D^T 1` are of
/// order `1e-3 h` there. Applied to the absolute depth-integrated GPE (about `2.6e15` N/m on
/// Earth, a level with no physical meaning) that defect is a spurious force of several times
/// the real ridge push at every corner cell (median error 49 % at `N = 8`, up to 7x at
/// `N = 16`) which drives grid-scale microplates there. Subtracting each cell's own level
/// removes it exactly for constant `Gamma` and leaves a first-order-accurate gradient force
/// (median error 0.5 % at `N = 16`, at most 12 % at the corners, for linear `Gamma`).
pub fn gpe_force(mesh: &CubedSphere, gamma_n_m: &[f64]) -> DeepTimeResult<Vec<f64>> {
    let n = mesh.cell_count();
    let mut f = gpe_force_rhs(mesh, gamma_n_m)?;
    let closure = gpe_force_rhs(mesh, &vec![1.0; n])?;
    for c in 0..n {
        f[2 * c] -= gamma_n_m[c] * closure[2 * c];
        f[2 * c + 1] -= gamma_n_m[c] * closure[2 * c + 1];
    }
    Ok(f)
}

/// Helmholtz low-pass `(1 - L^2 lap) dT_f = dT` of the mantle anomaly that drives the basal
/// flow `v_b = -beta grad(dT_f)`.
///
/// A buoyancy anomaly drives mantle flow through the viscous Stokes response of the mantle
/// beneath the plates, which spreads every anomaly over the depth of the flowing layer: an
/// anomaly much narrower than that depth (a slab's cold sheet, a plume stem) drives a flow that
/// scales with its width squared, not one that grows with its sharpness as the raw gradient
/// does. Applying `-beta grad` to the unfiltered grid-scale anomaly dragged the few cells next
/// to every slab at tens of cm/yr. The filter keeps the planform-scale flow (wavelengths well
/// above `L`) and removes the grid-scale spikes; `L = 0` disables it.
pub fn mantle_flow_filter(
    mesh: &CubedSphere,
    delta_t_k: &[f64],
    length_m: f64,
) -> DeepTimeResult<Vec<f64>> {
    let n = mesh.cell_count();
    if delta_t_k.len() != n {
        return Err(DeepTimeError::invalid_config(
            "mantle_flow_filter: anomaly does not match the mesh",
        ));
    }
    if !(length_m.is_finite() && length_m >= 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "mantle flow filter length must be finite >= 0, got {length_m}"
        )));
    }
    if length_m == 0.0 {
        return Ok(delta_t_k.to_vec());
    }
    let lap = assemble_scalar_laplacian(mesh, &vec![length_m * length_m; n])?;
    let area_ref = mesh.area_m2.iter().sum::<f64>() / n as f64;
    let mut a = lap.csr().clone();
    a.vals.iter_mut().for_each(|v| *v /= area_ref);
    for (i, area) in mesh.area_m2.iter().enumerate() {
        a.add(i, i as u32, area / area_ref)?;
    }
    let a = SpdMatrix::new(a, None)?;
    let rhs: Vec<f64> = (0..n)
        .map(|i| mesh.area_m2[i] * delta_t_k[i] / area_ref)
        .collect();
    let solver = LinearSolver::new(SolverConfig::new(STAGE, PreconditionerKind::Jacobi));
    let (x, _) = solver.solve(&a, &rhs, Some(delta_t_k))?;
    Ok(x)
}

/// The three body forces of the sheet in kernel dof layout (N), and the slab resistance.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetForces {
    /// GPE force ([`gpe_force`]).
    pub gpe: Vec<f64>,
    /// Slab pull on the subducting plates at rest ([`SlabState::pull_rhs_through`]).
    pub slab: Vec<f64>,
    /// Basal mantle traction `-c_b beta grad(delta_T_m) area`.
    pub mantle: Vec<f64>,
    /// Slab resistance drag per unit area of every cell (Pa s/m): `|F_pull,c| / (v_term A_c)`
    /// on the plate cells a slab pulls, so the transmitted pull `F (1 - v / v_term)` falls to
    /// zero as the plate approaches the slab's terminal descent speed.
    pub slab_drag_pa_s_m: Vec<f64>,
}

impl SheetForces {
    /// `gpe + slab + mantle`.
    pub fn total(&self) -> Vec<f64> {
        (0..self.gpe.len())
            .map(|i| self.gpe[i] + self.slab[i] + self.mantle[i])
            .collect()
    }
}

/// Body forces of the sheet at the given column fields, damage and slab state.
pub fn sheet_forces(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    params: &SheetParams,
    fields: &ColumnFields,
    damage: &[f64],
    slab: &SlabState,
) -> DeepTimeResult<SheetForces> {
    let n = mesh.cell_count();
    let (yield_eff, yield_intact) = yield_strengths(mesh, params, fields, damage, slab);
    let weakness = weakness_of(&yield_eff, &yield_intact);
    let gpe = gpe_force(mesh, &fields.gamma_n_m)?;
    let slab_f = slab.pull_rhs_through(mesh, grad, &params.slab, fields.gravity_m_s2, &weakness)?;
    let slab_drag_pa_s_m = (0..n)
        .map(|c| {
            slab_f[2 * c].hypot(slab_f[2 * c + 1])
                / (params.slab.terminal_speed_m_s * mesh.area_m2[c])
        })
        .collect();
    let mut mantle = vec![0.0; 2 * n];
    if params.mantle_flow_m2_s_k != 0.0 {
        let filtered = mantle_flow_filter(
            mesh,
            &fields.mantle_delta_t_k,
            params.mantle_flow_filter_length_m,
        )?;
        let gt = grad.scalar_gradient(&filtered)?;
        for c in 0..n {
            let s = -params.mantle_flow_m2_s_k * params.basal_drag_pa_s_m * mesh.area_m2[c];
            mantle[2 * c] = s * gt[c][0];
            mantle[2 * c + 1] = s * gt[c][1];
        }
    }
    Ok(SheetForces {
        gpe,
        slab: slab_f,
        mantle,
        slab_drag_pa_s_m,
    })
}

fn check_finite(name: &str, v: &[f64], iter: usize) -> DeepTimeResult<()> {
    if let Some(i) = v.iter().position(|x| !x.is_finite()) {
        return Err(DeepTimeError::numerical_divergence(
            STAGE,
            0,
            format!("{name}[{i}] is not finite at Picard iteration {iter}"),
        ));
    }
    Ok(())
}

/// Linear back end of the Picard loop: where preconditioners are built and PCG runs.
trait SheetLinear {
    fn check(&self) -> DeepTimeResult<()>;
    fn build(&self, kind: PreconditionerKind, a: &SpdMatrix) -> DeepTimeResult<Preconditioner>;
    fn solve(
        &self,
        solver: &LinearSolver,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: &[f64],
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)>;
}

/// The caller's current Rayon pool, never cancelled (`solve_sheet`).
struct CurrentPool;

impl SheetLinear for CurrentPool {
    fn check(&self) -> DeepTimeResult<()> {
        Ok(())
    }

    fn build(&self, kind: PreconditionerKind, a: &SpdMatrix) -> DeepTimeResult<Preconditioner> {
        Preconditioner::build(kind, a)
    }

    fn solve(
        &self,
        solver: &LinearSolver,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: &[f64],
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        solver.solve_with(a, pc, b, Some(x0))
    }
}

/// An explicit executor with cooperative cancellation (`solve_sheet_with_executor`).
struct OnExecutor<'a, E: Executor> {
    exec: &'a E,
    cancel: &'a CancelToken,
}

impl<E: Executor> SheetLinear for OnExecutor<'_, E> {
    fn check(&self) -> DeepTimeResult<()> {
        self.cancel.check()
    }

    fn build(&self, kind: PreconditionerKind, a: &SpdMatrix) -> DeepTimeResult<Preconditioner> {
        Preconditioner::build_on_executor(kind, a, self.exec, self.cancel)
    }

    fn solve(
        &self,
        solver: &LinearSolver,
        a: &SpdMatrix,
        pc: &Preconditioner,
        b: &[f64],
        x0: &[f64],
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        solver.solve_with_executor(a, pc, b, Some(x0), self.exec, self.cancel)
    }
}

/// Solves the viscoplastic sheet by Picard iteration on the caller's current Rayon pool.
///
/// Identical to [`solve_sheet_with_executor`] (bit for bit, for any executor) without
/// cancellation.
#[allow(clippy::too_many_arguments)]
pub fn solve_sheet(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    params: &SheetParams,
    fields: &ColumnFields,
    damage: &[f64],
    slab: &SlabState,
    v0: Option<&[f64]>,
) -> DeepTimeResult<SheetSolution> {
    solve_sheet_impl(mesh, grad, params, fields, damage, slab, v0, &CurrentPool)
}

/// Solves the viscoplastic sheet by Picard iteration, running every preconditioner build and PCG
/// kernel on `exec` and honouring `cancel` before each Picard iteration and inside every linear
/// solve. The kernel's fixed chunking makes the result bit-identical for every executor.
///
/// Inexact Picard: iterations whose viscosity is still moving are solved to
/// `max(linear_rel_tol, 0.1 picard_rel_tol)`, a tenth of the Picard tolerance, so the linear
/// error never masks the Picard change; once the velocity change falls below `picard_rel_tol`
/// the iterate is re-solved to the full `linear_rel_tol`, and only a full-tolerance iterate that
/// meets `picard_rel_tol` is accepted. The multigrid hierarchy is built once from the first
/// operator and reused as the preconditioner of the later operators (any SPD preconditioner
/// keeps PCG exact to its tolerance), and rebuilt from the current operator for the
/// full-tolerance solves.
///
/// D-04: NaN or infinite values, a diverging Picard sequence (the velocity increment grows to
/// `1e3` times the first increment) or exhausting `picard_max_iters` return
/// `ErrorCode::NumericalDivergence`; nothing is accepted silently.
#[allow(clippy::too_many_arguments)]
pub fn solve_sheet_with_executor<E: Executor>(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    params: &SheetParams,
    fields: &ColumnFields,
    damage: &[f64],
    slab: &SlabState,
    v0: Option<&[f64]>,
    exec: &E,
    cancel: &CancelToken,
) -> DeepTimeResult<SheetSolution> {
    solve_sheet_impl(
        mesh,
        grad,
        params,
        fields,
        damage,
        slab,
        v0,
        &OnExecutor { exec, cancel },
    )
}

#[allow(clippy::too_many_arguments)]
fn solve_sheet_impl<L: SheetLinear>(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    params: &SheetParams,
    fields: &ColumnFields,
    damage: &[f64],
    slab: &SlabState,
    v0: Option<&[f64]>,
    linear: &L,
) -> DeepTimeResult<SheetSolution> {
    params.validate()?;
    linear.check()?;
    let n = mesh.cell_count();
    if fields.len() != n || damage.len() != n || slab.s_kg_m2.len() != n {
        return Err(DeepTimeError::invalid_config(
            "solve_sheet: field lengths do not match the mesh",
        ));
    }
    check_finite("damage", damage, 0)?;
    let (yield_eff, yield_intact) = yield_strengths(mesh, params, fields, damage, slab);
    let eta_ductile: Vec<f64> = fields
        .envelope_strength_n_m
        .iter()
        .map(|s| {
            (s / (2.0 * params.reference_strain_rate_s))
                .clamp(params.eta_bar_min_pa_s_m, params.eta_bar_max_pa_s_m)
        })
        .collect();
    let k_thick: Vec<f64> = fields
        .thickness_stiffness_pa_m
        .iter()
        .map(|k| k * params.semi_implicit_dt_s)
        .collect();

    // Fixed right-hand side: GPE, slab pull, mantle traction; slab resistance joins the drag.
    let forces = sheet_forces(mesh, grad, params, fields, damage, slab)?;
    let rhs = forces.total();
    let SheetForces {
        gpe: f_gpe,
        slab: f_slab,
        mantle: f_mantle,
        slab_drag_pa_s_m,
    } = forces;
    let drag: Vec<f64> = slab_drag_pa_s_m
        .iter()
        .map(|d| params.basal_drag_pa_s_m + d)
        .collect();
    check_finite("rhs", &rhs, 0)?;

    let plastic = |eps: f64, c: usize| yield_eff[c] / (2.0 * eps.max(params.strain_rate_floor_s));
    let target_eta = |strain: &StrainFields| -> Vec<f64> {
        (0..n)
            .map(|c| {
                eta_ductile[c]
                    .min(plastic(strain.eps_ii_s[c], c))
                    .clamp(params.eta_bar_min_pa_s_m, params.eta_bar_max_pa_s_m)
            })
            .collect()
    };

    let solver_at = |rel_tol: f64| {
        let mut cfg = SolverConfig::new(STAGE, params.preconditioner);
        cfg.rel_tol = rel_tol;
        cfg.max_iters = params.linear_max_iters;
        LinearSolver::new(cfg)
    };
    let full_tol = params.linear_rel_tol;
    let loose_tol = full_tol.max(0.1 * params.picard_rel_tol);
    let full = solver_at(full_tol);
    let loose = solver_at(loose_tol);

    let mut v = match v0 {
        Some(g) if g.len() == 2 * n => g.to_vec(),
        Some(g) => {
            return Err(DeepTimeError::invalid_config(format!(
                "solve_sheet: initial velocity has {} dofs for {} cells",
                g.len(),
                n
            )));
        }
        None => vec![0.0; 2 * n],
    };
    check_finite("v0", &v, 0)?;
    let mut eta = if v0.is_some() {
        target_eta(&StrainFields::compute(mesh, grad, &v)?)
    } else {
        eta_ductile.clone()
    };
    let mut linear_iters = 0;
    let mut first_change: Option<f64> = None;
    let mut rel_change;
    let mut iters = 0;
    let omega = params.picard_relaxation;
    let mut strain;
    // Preconditioner of the loose solves, built from the first operator and reused.
    let mut reused_pc: Option<Preconditioner> = None;
    // Whether the next solve runs at the full linear tolerance.
    let mut finishing = loose_tol <= full_tol;
    loop {
        linear.check()?;
        iters += 1;
        let a = assemble_viscous_sheet(mesh, &eta, &drag, &k_thick)?;
        let solved_full = finishing;
        let (v_new, rep) = if solved_full {
            let pc = linear
                .build(params.preconditioner, &a)
                .map_err(|e| e.with_context(STAGE, iters as u64))?;
            linear.solve(&full, &a, &pc, &rhs, &v)
        } else {
            let pc = match reused_pc.take() {
                Some(pc) => pc,
                None => linear
                    .build(params.preconditioner, &a)
                    .map_err(|e| e.with_context(STAGE, iters as u64))?,
            };
            let solved = linear.solve(&loose, &a, &pc, &rhs, &v);
            reused_pc = Some(pc);
            solved
        }
        .map_err(|e| e.with_context(STAGE, iters as u64))?;
        linear_iters += rep.iters;
        check_finite("velocity", &v_new, iters)?;
        let dn: f64 = v_new
            .iter()
            .zip(&v)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f64>()
            .sqrt();
        let vn: f64 = v_new.iter().map(|a| a * a).sum::<f64>().sqrt();
        rel_change = if vn > 0.0 { dn / vn } else { 0.0 };
        let first = *first_change.get_or_insert(dn.max(f64::MIN_POSITIVE));
        if iters > 3 && dn > 1e3 * first {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!(
                    "Picard diverging: velocity increment {dn:e} at iteration {iters} vs first \
                     {first:e}"
                ),
            ));
        }
        v = v_new;
        strain = StrainFields::compute(mesh, grad, &v)?;
        if rel_change <= params.picard_rel_tol && iters > 1 {
            if solved_full {
                break;
            }
            finishing = true;
        }
        if iters >= params.picard_max_iters {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!(
                    "Picard did not converge: {iters} iterations, relative velocity change \
                     {rel_change:e} > {:e}",
                    params.picard_rel_tol
                ),
            ));
        }
        let target = target_eta(&strain);
        for c in 0..n {
            eta[c] = ((1.0 - omega) * eta[c].ln() + omega * target[c].ln()).exp();
        }
        check_finite("eta_bar", &eta, iters)?;
    }

    let mut line_stress = Vec::with_capacity(n);
    let mut compressive = Vec::with_capacity(n);
    let mut yielding = Vec::with_capacity(n);
    let mut plastic_rate = Vec::with_capacity(n);
    for c in 0..n {
        let e = strain.strain[c];
        let tr = e[0] + e[1];
        let s = [
            2.0 * eta[c] * (e[0] + tr),
            2.0 * eta[c] * (e[1] + tr),
            2.0 * eta[c] * e[2],
        ];
        let (smin, _, _) = crate::grad::sym_eigen(&s);
        line_stress.push(s);
        compressive.push((-smin).max(0.0));
        let eps = strain.eps_ii_s[c];
        let creep = eta_ductile[c];
        yielding.push(plastic(eps, c) < creep);
        plastic_rate.push(eps * (1.0 - eta[c] / creep).clamp(0.0, 1.0));
    }
    let dotv = |f: &[f64]| f.iter().zip(&v).map(|(a, b)| a * b).sum::<f64>();
    let forces = ForceReport {
        gpe_power_w: dotv(&f_gpe),
        slab_pull_power_w: dotv(&f_slab),
        mantle_traction_power_w: dotv(&f_mantle),
        basal_drag_dissipation_w: (0..n)
            .map(|c| {
                params.basal_drag_pa_s_m
                    * mesh.area_m2[c]
                    * (v[2 * c] * v[2 * c] + v[2 * c + 1] * v[2 * c + 1])
            })
            .sum(),
    };
    let net_rotation_rad_s = net_rotation(mesh, &v);
    Ok(SheetSolution {
        v,
        strain,
        eta_bar: eta,
        line_stress_n_m: line_stress,
        compressive_stress_n_m: compressive,
        yield_strength_n_m: yield_eff,
        intact_yield_n_m: yield_intact,
        yielding,
        plastic_strain_rate_s: plastic_rate,
        picard_iters: iters,
        picard_rel_change: rel_change,
        linear_iters,
        forces,
        net_rotation_rad_s,
    })
}
