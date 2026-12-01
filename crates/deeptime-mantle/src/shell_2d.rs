// SPDX-License-Identifier: MPL-2.0
//! 2D convective mantle buoyancy shell on the cubed sphere and Hoggard-scaled dynamic
//! topography (docs/science/01 §2.12).
//!
//! `delta_t_k` is the depth-averaged mantle temperature anomaly over the shell depth `D_eff`
//! (zero area-weighted mean). It evolves by implicit-Euler
//!
//! ```text
//! (1 + dt / tau) dT - dt kappa_e lap(dT) = dT_old + dt [ q_ref psi(h_felsic) / (rho c D_eff)
//!                                                       - S(x) dT_slab h_s / (D_eff tau_slab)
//!                                                       + swell(x) / tau ]
//! ```
//!
//! where `1 / tau = pi^2 kappa / D_eff^2 + 1 / tau_ov` is the relaxation rate of a lateral
//! anomaly: conduction across the shell plus convective overturn, which mixes a buoyancy
//! anomaly back into the ambient mantle on the overturn time `tau_ov = D_m^2 / (kappa Nu^2)` of
//! the convecting mantle (supplied each step by the 1D thermal model), `psi` is
//! the continental insulation fraction (thermal blanketing, which warms sub-continental mantle
//! over 50 to 150 Myr and drives supercontinent breakup), `S(x)` is the dimensionless slab
//! occupancy written by tectonics, and `swell` is the optional plume swell target. The diffusion
//! operator is the kernel's dual-mesh SPD scalar Laplacian, solved by deterministic PCG.
//!
//! Dynamic topography lives strictly outside Airy isostasy and flexure:
//! `h_dyn = C_dyn alpha rho_m / (rho_m - rho_w) D_eff dT`, projected to zero area-weighted mean.

use deeptime_kernel::mesh::{CubedSphere, dot3};
use deeptime_kernel::solver::{
    LinearSolver, PreconditionerKind, SolveReport, SolverConfig, SpdMatrix,
    assemble_scalar_laplacian,
};
use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetSpec};
use deeptime_runtime::Philox4x64;
use serde::{Deserialize, Serialize};

const STAGE: &str = "mantle.shell_2d";
/// Keyed stream of the convective seed planform.
const CONVECTIVE_SEED_STREAM: &str = "mantle.shell_2d.convective_seed";
/// Spherical-harmonic degrees of the convective seed (whole-mantle planform scales).
const CONVECTIVE_SEED_DEGREES: std::ops::RangeInclusive<u32> = 2..=5;
/// Keyed zonal-harmonic axes summed per degree.
const CONVECTIVE_SEED_AXES_PER_DEGREE: u64 = 3;
/// Keyed stream of the spin axes and periods of the evolving convective planform.
const CONVECTIVE_PLANFORM_STREAM: &str = "mantle.shell_2d.convective_planform";

/// Legendre polynomial `P_l(x)` by the Bonnet recurrence.
fn legendre(l: u32, x: f64) -> f64 {
    let (mut p0, mut p1) = (1.0, x);
    if l == 0 {
        return p0;
    }
    for k in 1..l {
        let k = f64::from(k);
        let p2 = ((2.0 * k + 1.0) * x * p1 - k * p0) / (k + 1.0);
        p0 = p1;
        p1 = p2;
    }
    p1
}

/// Parameters of the buoyancy shell. [`ShellParams::from_spec`] takes gravity, mantle density
/// and ocean presence from the planet; the rest are physical shell constants.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellParams {
    pub gravity_m_s2: f64,
    pub mantle_density_kg_m3: f64,
    /// `rho_w` in the dynamic-topography load (0 on an airless world).
    pub water_density_kg_m3: f64,
    pub thermal_expansion_per_k: f64,
    pub mantle_heat_capacity_j_kg_k: f64,
    pub thermal_diffusivity_m2_s: f64,
    /// Effective depth of the buoyancy shell (m).
    pub shell_depth_m: f64,
    /// Viscous-flow compensation factor `C_dyn`, 0.1 to 0.3 at 1,000 to 3,000 km wavelengths.
    pub dynamic_compensation: f64,
    /// Eddy diffusivity of the smoothed global flow (m^2/s).
    pub eddy_diffusivity_m2_s: f64,
    /// Maximum fraction of the reference mantle heat flux blocked under thick felsic crust.
    pub blanket_max_fraction: f64,
    /// Felsic thickness giving half of the maximum blanketing (m).
    pub blanket_half_thickness_m: f64,
    /// Mean cold anomaly of a subducting slab relative to ambient mantle (K).
    pub slab_cold_anomaly_k: f64,
    pub slab_thickness_m: f64,
    /// Slab sinking speed through the shell (m/s).
    pub slab_sink_speed_m_s: f64,
    /// Basal traction coupling `epsilon` of the buoyancy pressure gradient (weak, order 0.01).
    pub traction_coupling: f64,
}

impl ShellParams {
    pub fn from_spec(spec: &PlanetSpec) -> DeepTimeResult<Self> {
        spec.validate()?;
        let p = Self {
            gravity_m_s2: spec.gravity_m_s2,
            mantle_density_kg_m3: spec.mantle_density_kg_m3,
            water_density_kg_m3: if spec.ocean_water_mass_kg > 0.0 {
                1_000.0
            } else {
                0.0
            },
            thermal_expansion_per_k: 3.0e-5,
            mantle_heat_capacity_j_kg_k: 1_200.0,
            thermal_diffusivity_m2_s: 1.0e-6,
            shell_depth_m: 300.0e3,
            dynamic_compensation: 0.3,
            eddy_diffusivity_m2_s: 3.0e-4,
            blanket_max_fraction: 0.75,
            blanket_half_thickness_m: 10.0e3,
            slab_cold_anomaly_k: 600.0,
            slab_thickness_m: 100.0e3,
            slab_sink_speed_m_s: 4.7e-10,
            traction_coupling: 0.01,
        };
        p.validate()?;
        Ok(p)
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            ("gravity_m_s2", self.gravity_m_s2),
            ("mantle_density_kg_m3", self.mantle_density_kg_m3),
            ("thermal_expansion_per_k", self.thermal_expansion_per_k),
            (
                "mantle_heat_capacity_j_kg_k",
                self.mantle_heat_capacity_j_kg_k,
            ),
            ("thermal_diffusivity_m2_s", self.thermal_diffusivity_m2_s),
            ("shell_depth_m", self.shell_depth_m),
            ("dynamic_compensation", self.dynamic_compensation),
            ("eddy_diffusivity_m2_s", self.eddy_diffusivity_m2_s),
            ("blanket_half_thickness_m", self.blanket_half_thickness_m),
            ("slab_cold_anomaly_k", self.slab_cold_anomaly_k),
            ("slab_thickness_m", self.slab_thickness_m),
            ("slab_sink_speed_m_s", self.slab_sink_speed_m_s),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "shell param {name} must be finite and > 0, got {v}"
                )));
            }
        }
        if !(0.0..=1.0).contains(&self.blanket_max_fraction) {
            return Err(DeepTimeError::invalid_config(
                "blanket_max_fraction must lie in [0, 1]",
            ));
        }
        if !(self.traction_coupling.is_finite() && self.traction_coupling >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "traction_coupling must be finite and >= 0",
            ));
        }
        if !(self.water_density_kg_m3.is_finite()
            && (0.0..self.mantle_density_kg_m3).contains(&self.water_density_kg_m3))
        {
            return Err(DeepTimeError::invalid_config(
                "water_density_kg_m3 must lie in [0, mantle density)",
            ));
        }
        Ok(())
    }

    /// Conductive relaxation time `D^2 / (pi^2 kappa)` of an anomaly across the shell (s).
    pub fn relaxation_time_s(&self) -> f64 {
        self.shell_depth_m * self.shell_depth_m
            / (std::f64::consts::PI.powi(2) * self.thermal_diffusivity_m2_s)
    }

    /// Effective relaxation time of a lateral anomaly (s): conduction across the shell and
    /// convective overturn `tau_ov` act in parallel, `1 / tau = 1 / tau_cond + 1 / tau_ov`.
    pub fn effective_relaxation_time_s(&self, overturn_time_s: f64) -> f64 {
        1.0 / (1.0 / self.relaxation_time_s() + 1.0 / overturn_time_s)
    }

    /// Dynamic topography per kelvin of shell anomaly (m/K).
    pub fn topography_gain_m_per_k(&self) -> f64 {
        self.dynamic_compensation * self.thermal_expansion_per_k * self.mantle_density_kg_m3
            / (self.mantle_density_kg_m3 - self.water_density_kg_m3)
            * self.shell_depth_m
    }

    /// Continental insulation fraction `psi(h)` for felsic thickness `h` (m).
    pub fn blanket_fraction(&self, h_felsic_m: f64) -> f64 {
        self.blanket_max_fraction * h_felsic_m / (h_felsic_m + self.blanket_half_thickness_m)
    }
}

/// Per-step forcing fields (one value per cell).
#[derive(Clone, Copy, Debug)]
pub struct ShellForcing<'a> {
    /// Reference mantle surface heat flux (W/m^2), e.g. the 1D model's `surface_heat_flow`.
    pub q_reference_w_m2: f64,
    pub h_felsic_m: &'a [f64],
    /// Dimensionless slab occupancy `S(x)` in `[0, 1]`.
    pub slab_state: &'a [f64],
    /// Optional plume swell target temperature anomaly (K).
    pub plume_swell_k: Option<&'a [f64]>,
    /// Convective overturn time of the mantle (s), e.g. the 1D model's
    /// `convective_overturn_time_s`. Infinite for a non-convecting mantle.
    pub convective_overturn_time_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellStepReport {
    pub solve: SolveReport,
    /// Area-weighted mean removed from the solution to hold the zero-mean conservation (K).
    pub removed_mean_k: f64,
}

/// Evolving 2D shell state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MantleShell {
    pub params: ShellParams,
    pub time_s: f64,
    /// Depth-averaged temperature anomaly (K), zero area-weighted mean.
    pub delta_t_k: Vec<f64>,
    /// Dynamic topography (m), zero area-weighted mean, outside Airy and flexure.
    pub h_dyn_m: Vec<f64>,
}

fn check_len(name: &str, len: usize, n: usize) -> DeepTimeResult<()> {
    if len == n {
        Ok(())
    } else {
        Err(DeepTimeError::invalid_config(format!(
            "{name} has {len} values for {n} cells"
        )))
    }
}

/// Area-weighted mean of `field` over the mesh.
pub fn area_mean(mesh: &CubedSphere, field: &[f64]) -> f64 {
    let total: f64 = mesh.area_m2.iter().sum();
    mesh.area_m2
        .iter()
        .zip(field)
        .map(|(a, f)| a * f)
        .sum::<f64>()
        / total
}

fn remove_area_mean(mesh: &CubedSphere, field: &mut [f64]) -> f64 {
    let mean = area_mean(mesh, field);
    field.iter_mut().for_each(|f| *f -= mean);
    mean
}

impl MantleShell {
    pub fn new(mesh: &CubedSphere, params: ShellParams) -> DeepTimeResult<Self> {
        params.validate()?;
        let n = mesh.cell_count();
        Ok(Self {
            params,
            time_s: 0.0,
            delta_t_k: vec![0.0; n],
            h_dyn_m: vec![0.0; n],
        })
    }

    /// The keyed large-scale convective planform of the mantle at `time_s` (K, zero area mean,
    /// area-weighted RMS `rms_anomaly_k`).
    ///
    /// The planform is the keyed sum of zonal harmonics of [`Self::with_convective_seed`], with
    /// every mode's symmetry axis turning about a keyed axis of its own at the rate
    /// `2 pi / (p_k reorganization_time_s)` (`p_k` keyed in `[0.5, 1.5]`): a vigorously
    /// convecting mantle keeps a statistically steady lateral anomaly whose up- and downwellings
    /// migrate and reorganize on the overturn time instead of freezing in place. At
    /// `time_s = 0` it is exactly the seed planform.
    pub fn convective_planform(
        mesh: &CubedSphere,
        seed: u64,
        rms_anomaly_k: f64,
        time_s: f64,
        reorganization_time_s: f64,
    ) -> DeepTimeResult<Vec<f64>> {
        if !(rms_anomaly_k.is_finite() && rms_anomaly_k >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "convective planform rms_anomaly_k must be finite and >= 0, got {rms_anomaly_k}"
            )));
        }
        if !(time_s.is_finite() && reorganization_time_s.is_finite() && reorganization_time_s > 0.0)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "convective planform needs finite time and a positive reorganization time, got \
                 {time_s} s and {reorganization_time_s} s"
            )));
        }
        let mut field = vec![0.0; mesh.cell_count()];
        if rms_anomaly_k == 0.0 {
            return Ok(field);
        }
        let unit = |v: [f64; 3], what: &str| -> DeepTimeResult<[f64; 3]> {
            let norm = dot3(v, v).sqrt();
            if !(norm.is_finite() && norm > 0.0) {
                return Err(DeepTimeError::numerical_divergence(
                    STAGE,
                    0,
                    format!("degenerate convective planform {what}"),
                ));
            }
            Ok([v[0] / norm, v[1] / norm, v[2] / norm])
        };
        for l in CONVECTIVE_SEED_DEGREES {
            let rng = Philox4x64::new(seed, CONVECTIVE_SEED_STREAM, l as u64, 0);
            let spin = Philox4x64::new(seed, CONVECTIVE_PLANFORM_STREAM, l as u64, 0);
            for k in 0..CONVECTIVE_SEED_AXES_PER_DEGREE {
                let d = 4 * k;
                let axis = unit(
                    [
                        rng.standard_normal(d),
                        rng.standard_normal(d + 1),
                        rng.standard_normal(d + 2),
                    ],
                    "axis",
                )?;
                let amp = rng.standard_normal(d + 3) / l as f64;
                // Rodrigues rotation of the mode axis about its keyed spin axis.
                let w = unit(
                    [
                        spin.standard_normal(d),
                        spin.standard_normal(d + 1),
                        spin.standard_normal(d + 2),
                    ],
                    "spin axis",
                )?;
                let period = reorganization_time_s * (0.5 + spin.f64(d + 3));
                let angle = std::f64::consts::TAU * time_s / period;
                let (sa, ca) = angle.sin_cos();
                let wxa = [
                    w[1] * axis[2] - w[2] * axis[1],
                    w[2] * axis[0] - w[0] * axis[2],
                    w[0] * axis[1] - w[1] * axis[0],
                ];
                let wa = dot3(w, axis);
                let rot = [
                    axis[0] * ca + wxa[0] * sa + w[0] * wa * (1.0 - ca),
                    axis[1] * ca + wxa[1] * sa + w[1] * wa * (1.0 - ca),
                    axis[2] * ca + wxa[2] * sa + w[2] * wa * (1.0 - ca),
                ];
                for (f, p) in field.iter_mut().zip(&mesh.pos) {
                    *f += amp * legendre(l, dot3(rot, *p));
                }
            }
        }
        remove_area_mean(mesh, &mut field);
        let rms = area_mean(mesh, &field.iter().map(|t| t * t).collect::<Vec<_>>()).sqrt();
        if !(rms.is_finite() && rms > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!("convective planform has degenerate RMS {rms}"),
            ));
        }
        let scale = rms_anomaly_k / rms;
        Ok(field.into_iter().map(|t| t * scale).collect())
    }

    /// A shell that starts from a large-scale convective planform instead of a quiescent mantle.
    ///
    /// `delta_t_k` is a keyed sum of zonal spherical harmonics `a P_l(u . x)` of degrees
    /// `l = 2..=5` about keyed axes `u` (each one an exact degree-`l` harmonic), with a red
    /// `1 / l` amplitude spectrum, projected to zero area-weighted mean and scaled to the
    /// area-weighted RMS `rms_anomaly_k`. `h_dyn_m` is refreshed from it, so dynamic topography and
    /// basal traction gradients are live from the first epoch. The pattern depends only on `seed`
    /// and cell positions (never on thread count). `MantleShell::new` is unchanged.
    pub fn with_convective_seed(
        mesh: &CubedSphere,
        params: ShellParams,
        seed: u64,
        rms_anomaly_k: f64,
    ) -> DeepTimeResult<Self> {
        if !(rms_anomaly_k.is_finite() && rms_anomaly_k >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "convective seed rms_anomaly_k must be finite and >= 0, got {rms_anomaly_k}"
            )));
        }
        let mut shell = Self::new(mesh, params)?;
        if rms_anomaly_k == 0.0 {
            return Ok(shell);
        }
        let mut field = vec![0.0; mesh.cell_count()];
        for l in CONVECTIVE_SEED_DEGREES {
            let rng = Philox4x64::new(seed, CONVECTIVE_SEED_STREAM, l as u64, 0);
            for k in 0..CONVECTIVE_SEED_AXES_PER_DEGREE {
                let d = 4 * k;
                let axis = [
                    rng.standard_normal(d),
                    rng.standard_normal(d + 1),
                    rng.standard_normal(d + 2),
                ];
                let norm = dot3(axis, axis).sqrt();
                if !(norm.is_finite() && norm > 0.0) {
                    return Err(DeepTimeError::numerical_divergence(
                        STAGE,
                        0,
                        format!("degenerate convective seed axis for degree {l}"),
                    ));
                }
                let axis = [axis[0] / norm, axis[1] / norm, axis[2] / norm];
                let amp = rng.standard_normal(d + 3) / l as f64;
                for (f, p) in field.iter_mut().zip(&mesh.pos) {
                    *f += amp * legendre(l, dot3(axis, *p));
                }
            }
        }
        remove_area_mean(mesh, &mut field);
        let rms = area_mean(mesh, &field.iter().map(|t| t * t).collect::<Vec<_>>()).sqrt();
        if !(rms.is_finite() && rms > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!("convective seed has degenerate RMS {rms}"),
            ));
        }
        let scale = rms_anomaly_k / rms;
        shell.delta_t_k = field.into_iter().map(|t| t * scale).collect();
        shell.refresh_dynamic_topography(mesh)?;
        Ok(shell)
    }

    fn operator(&self, mesh: &CubedSphere, dt_s: f64, tau_s: f64) -> DeepTimeResult<SpdMatrix> {
        let n = mesh.cell_count();
        let lap = assemble_scalar_laplacian(mesh, &vec![self.params.eddy_diffusivity_m2_s; n])?;
        let area_ref = mesh.area_m2.iter().sum::<f64>() / n as f64;
        let mut a = lap.csr().clone();
        a.vals.iter_mut().for_each(|v| *v *= dt_s / area_ref);
        let relax = 1.0 + dt_s / tau_s;
        for (i, area) in mesh.area_m2.iter().enumerate() {
            a.add(i, i as u32, area * relax / area_ref)?;
        }
        SpdMatrix::new(a, None)
    }

    /// Advances the anomaly by `dt_s` and refreshes `h_dyn_m`.
    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        dt_s: f64,
        forcing: &ShellForcing<'_>,
    ) -> DeepTimeResult<ShellStepReport> {
        let n = mesh.cell_count();
        check_len("delta_t_k", self.delta_t_k.len(), n)?;
        check_len("h_felsic_m", forcing.h_felsic_m.len(), n)?;
        check_len("slab_state", forcing.slab_state.len(), n)?;
        if let Some(swell) = forcing.plume_swell_k {
            check_len("plume_swell_k", swell.len(), n)?;
        }
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "shell dt must be finite and > 0, got {dt_s}"
            )));
        }
        if !(forcing.convective_overturn_time_s > 0.0
            && !forcing.convective_overturn_time_s.is_nan())
        {
            return Err(DeepTimeError::invalid_config(format!(
                "convective_overturn_time_s must be > 0 (infinite for no overturn), got {}",
                forcing.convective_overturn_time_s
            )));
        }
        if !(forcing.q_reference_w_m2.is_finite() && forcing.q_reference_w_m2 >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "q_reference_w_m2 must be finite and >= 0",
            ));
        }
        let p = &self.params;
        let blanket_scale = forcing.q_reference_w_m2
            / (p.mantle_density_kg_m3 * p.mantle_heat_capacity_j_kg_k * p.shell_depth_m);
        let slab_rate = p.slab_cold_anomaly_k * p.slab_thickness_m * p.slab_sink_speed_m_s
            / (p.shell_depth_m * p.shell_depth_m);
        let tau = p.effective_relaxation_time_s(forcing.convective_overturn_time_s);
        let mut rhs = Vec::with_capacity(n);
        for i in 0..n {
            let h = forcing.h_felsic_m[i];
            let s = forcing.slab_state[i];
            if !(h.is_finite() && h >= 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "h_felsic_m[{i}] = {h} must be finite and >= 0"
                )));
            }
            if !(s.is_finite() && (0.0..=1.0).contains(&s)) {
                return Err(DeepTimeError::invalid_config(format!(
                    "slab_state[{i}] = {s} must lie in [0, 1]"
                )));
            }
            let mut src = blanket_scale * p.blanket_fraction(h) - slab_rate * s;
            if let Some(swell) = forcing.plume_swell_k {
                src += swell[i] / tau;
            }
            rhs.push(mesh.area_m2[i] * (self.delta_t_k[i] + dt_s * src));
        }
        let area_ref = mesh.area_m2.iter().sum::<f64>() / n as f64;
        rhs.iter_mut().for_each(|v| *v /= area_ref);
        let a = self.operator(mesh, dt_s, tau)?;
        let solver = LinearSolver::new(SolverConfig::new(STAGE, PreconditionerKind::Jacobi));
        let (mut x, report) = solver.solve(&a, &rhs, Some(&self.delta_t_k))?;
        let removed = remove_area_mean(mesh, &mut x);
        self.delta_t_k = x;
        self.time_s += dt_s;
        self.refresh_dynamic_topography(mesh)?;
        Ok(ShellStepReport {
            solve: report,
            removed_mean_k: removed,
        })
    }

    /// Recomputes `h_dyn_m` from `delta_t_k` (zero-mean projection included).
    pub fn refresh_dynamic_topography(&mut self, mesh: &CubedSphere) -> DeepTimeResult<()> {
        check_len("delta_t_k", self.delta_t_k.len(), mesh.cell_count())?;
        let gain = self.params.topography_gain_m_per_k();
        self.h_dyn_m = self.delta_t_k.iter().map(|t| gain * t).collect();
        remove_area_mean(mesh, &mut self.h_dyn_m);
        Ok(())
    }

    /// Basal mantle drag traction proxy `-eps rho g alpha D^2 grad(dT)` as `(east, north)`
    /// components (Pa) per cell, ready for `body_force_rhs`.
    pub fn basal_traction_pa(&self, mesh: &CubedSphere) -> DeepTimeResult<Vec<[f64; 2]>> {
        let p = &self.params;
        let scale = -p.traction_coupling
            * p.mantle_density_kg_m3
            * p.gravity_m_s2
            * p.thermal_expansion_per_k
            * p.shell_depth_m
            * p.shell_depth_m;
        Ok(tangent_gradient(mesh, &self.delta_t_k)?
            .into_iter()
            .map(|g| [scale * g[0], scale * g[1]])
            .collect())
    }
}

/// Least-squares surface gradient of a cell field as `(east, north)` components per unit length,
/// fitted over each cell's 9 (or 8) point stencil in the local tangent plane.
pub fn tangent_gradient(mesh: &CubedSphere, field: &[f64]) -> DeepTimeResult<Vec<[f64; 2]>> {
    let n = mesh.cell_count();
    check_len("field", field.len(), n)?;
    let r = mesh.radius_m();
    let mut out = Vec::with_capacity(n);
    for c in 0..n {
        let (mut sxx, mut sxy, mut syy, mut bx, mut by) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            let d = [
                mesh.pos[j][0] - mesh.pos[c][0],
                mesh.pos[j][1] - mesh.pos[c][1],
                mesh.pos[j][2] - mesh.pos[c][2],
            ];
            let (dx, dy) = (r * dot3(d, mesh.east[c]), r * dot3(d, mesh.north[c]));
            let df = field[j] - field[c];
            sxx += dx * dx;
            sxy += dx * dy;
            syy += dy * dy;
            bx += dx * df;
            by += dy * df;
        }
        let det = sxx * syy - sxy * sxy;
        if !(det.is_finite() && det > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!("degenerate gradient stencil at cell {c}"),
            ));
        }
        out.push([(syy * bx - sxy * by) / det, (sxx * by - sxy * bx) / det]);
    }
    Ok(out)
}
