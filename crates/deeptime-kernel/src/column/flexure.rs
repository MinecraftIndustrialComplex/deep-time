// SPDX-License-Identifier: MPL-2.0
//! Material-frame deflection flexure: `(D_op + K) dw = dq`.
//!
//! Callers form the load increment `dq` and the solid-thickness increment `dT_s` per column in
//! the material frame (per carrier, then onto cells), so plate motion alone produces no load.
//! The surface follows `h_mean = T_s - w + h_dyn`, with the dynamic topography `h_dyn` strictly
//! outside both Airy and flexure. With `D = 0` the solve reduces to Airy, `dw = dq / K`.

use crate::mesh::CubedSphere;
use crate::solver::{
    DEFAULT_BENDING_STAB_CS, LinearSolver, PreconditionerKind, SolveReport, SolverConfig,
    assemble_bending_operator,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};

#[derive(Clone, Debug)]
pub struct FlexureSolver {
    /// Bending fit-residual stabilization `c_s`.
    pub stab_cs: f64,
    pub config: SolverConfig,
}

impl Default for FlexureSolver {
    fn default() -> Self {
        Self::new()
    }
}

impl FlexureSolver {
    pub fn new() -> Self {
        Self {
            stab_cs: DEFAULT_BENDING_STAB_CS,
            config: SolverConfig::new("flexure", PreconditionerKind::CoarseGridGalerkin),
        }
    }

    /// Solves `(D_op + K) dw = dq` for the deflection increment `dw` (m, positive down).
    ///
    /// - `d_rigidity`: flexural rigidity per cell (N m), `>= 0`.
    /// - `k_restore`: restoring stiffness `(rho_m - rho_infill) g` per cell (Pa/m), `> 0`.
    /// - `dq_pa`: load increment per cell (Pa).
    pub fn solve_deflection_increment(
        &self,
        mesh: &CubedSphere,
        d_rigidity: &[f64],
        k_restore: &[f64],
        dq_pa: &[f64],
    ) -> DeepTimeResult<Vec<f64>> {
        self.solve_with_report(mesh, d_rigidity, k_restore, dq_pa)
            .map(|(w, _)| w)
    }

    /// As `solve_deflection_increment`, also returning the solver report.
    pub fn solve_with_report(
        &self,
        mesh: &CubedSphere,
        d_rigidity: &[f64],
        k_restore: &[f64],
        dq_pa: &[f64],
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let n = mesh.cell_count();
        if dq_pa.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "flexure: {} load values for {n} cells",
                dq_pa.len()
            )));
        }
        if let Some(i) = k_restore.iter().position(|k| !(k.is_finite() && *k > 0.0)) {
            return Err(DeepTimeError::invalid_config(format!(
                "flexure: restoring stiffness must be finite > 0 (cell {i} = {})",
                k_restore.get(i).copied().unwrap_or(f64::NAN)
            )));
        }
        if let Some(i) = dq_pa.iter().position(|q| !q.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "flexure: non-finite load increment at cell {i}"
            )));
        }
        let a = assemble_bending_operator(mesh, d_rigidity, k_restore, self.stab_cs)?;
        let rhs: Vec<f64> = dq_pa
            .iter()
            .zip(&mesh.area_m2)
            .map(|(q, a)| q * a)
            .collect();
        LinearSolver::new(self.config.clone()).solve(&a, &rhs, None)
    }
}

/// `h_mean = T_s - w + h_dyn` per cell.
pub fn mean_elevation(
    solid_thickness_m: &[f64],
    deflection_m: &[f64],
    h_dyn_m: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    if solid_thickness_m.len() != deflection_m.len() || deflection_m.len() != h_dyn_m.len() {
        return Err(DeepTimeError::invalid_config(
            "mean_elevation: input lengths differ",
        ));
    }
    Ok(solid_thickness_m
        .iter()
        .zip(deflection_m)
        .zip(h_dyn_m)
        .map(|((t, w), d)| t - w + d)
        .collect())
}
