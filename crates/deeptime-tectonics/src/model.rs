// SPDX-License-Identifier: MPL-2.0
//! `TectonicModel`: the coupled continuum provider (sheet solve, boundary classification, slip
//! damage, slab state) behind the `TectonicProvider` seam.
//!
//! Operator splitting per `advance(dt)` (spec 01 T19, tectonic part): (1) damage (from the
//! plastic slip rate) and `S(x)` are advanced over `dt` with the strain rates, stresses and
//! boundaries of the current epoch; (2) the
//! sheet is re-solved (warm-started) at the new state; (3) boundaries are re-classified and
//! segment identities tracked. Column state is held fixed in the mantle frame here: its
//! advection, aging and the crustal ledger belong to the marker stage.
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::grad::GradientOperator;
use crate::provider::{
    BoundaryClass, BoundaryParams, BoundaryState, BoundaryTracker, TectonicProvider, TectonicState,
    classify_boundaries,
};
use crate::slab::{SlabForcing, SlabState, SlabStepReport};
use crate::solver::{
    ColumnFields, SheetColumns, SheetParams, SheetSolution, damage_step, solve_sheet,
};
use deeptime_kernel::column::ColumnModel;
use deeptime_kernel::mesh::{CubedSphere, dot3, norm3, scale3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Builds the slab forcing from the classified boundaries and the sheet stresses.
///
/// - Convergence feeds only convergent boundary cells (`Trench`, `CollisionOrogen`), with the
///   boundary's normal convergence rate and along-strike length.
/// - The subduction direction of a cell is its slab polarity; a cell without a slab subducts
///   toward its nucleation direction (down the net-deficit gradient, toward the buoyant side),
///   and without either it takes the denser boundary side. The entering column is the stencil
///   neighbour most opposed to that direction (upstream on the subducting side), or the cell
///   itself away from boundaries.
/// - Nucleation drive is `ColumnFields::nucleation_drive_n_m` (the unsupported edge load of the
///   column plus the compressive line stress, so a smoothly cooling ocean floor whose columns
///   hang between equally dense neighbours does not fail, while a passive margin or a sharp age
///   offset does), with contrast weight `clamp(|grad dm_net| h / scale, 0, 1)`.
#[allow(clippy::too_many_arguments)]
pub fn slab_forcing(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    boundaries: &BoundaryState,
    fields: &ColumnFields,
    compressive_stress_n_m: &[f64],
    yield_strength_n_m: &[f64],
    slab: &SlabState,
    contrast_scale_kg_m2: f64,
) -> DeepTimeResult<SlabForcing> {
    slab_forcing_with_divergence(
        mesh,
        grad,
        boundaries,
        fields,
        compressive_stress_n_m,
        yield_strength_n_m,
        slab,
        None,
        contrast_scale_kg_m2,
    )
}

/// As [`slab_forcing`], but with the convergence measured by the continuum velocity divergence
/// `div_v_s` (s^-1) when it is given: a cell whose lithosphere converges (`div_v_s[c] < 0`)
/// consumes plate area at the rate `-div_v_s[c] A_c`, so its convergence is `-div_v_s[c] h` over
/// the trench length `A_c / h` (the divergence theorem, `v_conv l_c / A_c = -div_v_s[c]`).
/// This is the exact kinematic consumption rate of the sheet, whether or not the convergent band
/// is sharp enough for the boundary classifier's median-ratio cutoff, and it is the same
/// operator that updates the column thickness.
#[allow(clippy::too_many_arguments)]
pub fn slab_forcing_with_divergence(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    boundaries: &BoundaryState,
    fields: &ColumnFields,
    compressive_stress_n_m: &[f64],
    yield_strength_n_m: &[f64],
    slab: &SlabState,
    div_v_s: Option<&[f64]>,
    contrast_scale_kg_m2: f64,
) -> DeepTimeResult<SlabForcing> {
    let n = mesh.cell_count();
    if boundaries.class.len() != n
        || fields.len() != n
        || compressive_stress_n_m.len() != n
        || yield_strength_n_m.len() != n
        || slab.s_kg_m2.len() != n
        || div_v_s.is_some_and(|d| d.len() != n)
    {
        return Err(DeepTimeError::invalid_config(
            "slab_forcing: field lengths do not match the mesh",
        ));
    }
    let net = &fields.net_deficit_kg_m2;
    let net_grad = grad.scalar_gradient(net)?;
    let mut f = SlabForcing::quiescent(n);
    for c in 0..n {
        let h = mesh.cell_spacing_m(c);
        f.nucleation_drive_n_m[c] = fields.nucleation_drive_n_m(grad, c, compressive_stress_n_m[c]);
        f.yield_strength_n_m[c] = yield_strength_n_m[c];
        let gl = net_grad[c];
        let gm = gl[0].hypot(gl[1]);
        if net[c] > 0.0 && gm > 0.0 {
            f.nucleation_dir[c] = mesh.tangent_to_3d(c, [-gl[0] / gm, -gl[1] / gm]);
            f.nucleation_contrast[c] = (gm * h / contrast_scale_kg_m2).clamp(0.0, 1.0);
        }
        let class = boundaries.class[c];
        let convergent = matches!(
            class,
            BoundaryClass::Trench | BoundaryClass::CollisionOrogen
        ) && boundaries.convergence_m_s[c] > 0.0;
        // Convergence rate and trench length of the lithosphere consumed in the cell.
        let (v_conv, l_c) = match div_v_s {
            Some(div) => {
                if div[c].is_finite() && div[c] < 0.0 {
                    (-div[c] * h, mesh.area_m2[c] / h)
                } else {
                    (0.0, 0.0)
                }
            }
            None if convergent => (boundaries.convergence_m_s[c], boundaries.line_length_m[c]),
            None => (0.0, 0.0),
        };
        // Subduction direction: the slab polarity, else the nucleation direction.
        let pol = slab.polarity_dir[c];
        let dir = if norm3(pol) > 0.0 {
            pol
        } else {
            f.nucleation_dir[c]
        };
        let mut entering = c;
        let mut feed_dir = [0.0; 3];
        if norm3(dir) > 0.0 {
            let pl = mesh.tangent_from_3d(c, dir);
            let mut best = (0.0, c);
            for &(s, u, _) in grad.neighbors(c) {
                let a = -(u[0] * pl[0] + u[1] * pl[1]);
                if a > best.0 {
                    best = (a, s as usize);
                }
            }
            entering = best.1;
            feed_dir = dir;
        } else if convergent {
            let [sm, sp] = boundaries.side_cells[c];
            let (sub, over) = if net[sm as usize] >= net[sp as usize] {
                (sm as usize, sp as usize)
            } else {
                (sp as usize, sm as usize)
            };
            entering = sub;
            let d = sub3(mesh.pos[over], mesh.pos[sub]);
            let p = mesh.pos[c];
            let t = sub3(d, scale3(p, dot3(d, p)));
            let nt = norm3(t);
            if nt > 0.0 {
                feed_dir = scale3(t, 1.0 / nt);
            }
        }
        if v_conv > 0.0 && norm3(feed_dir) > 0.0 {
            f.convergence_m_s[c] = v_conv;
            f.trench_length_m[c] = l_c;
            f.feed_dir[c] = feed_dir;
        }
        f.entering_thermal_deficit_kg_m2[c] = fields.thermal_deficit_kg_m2[entering];
        f.entering_net_deficit_kg_m2[c] = net[entering];
    }
    Ok(f)
}

/// The coupled continuum tectonic provider.
#[derive(Clone, Debug)]
pub struct TectonicModel {
    mesh: CubedSphere,
    grad: GradientOperator,
    column_model: ColumnModel,
    sea_level_m: f64,
    params: SheetParams,
    boundary_params: BoundaryParams,
    columns: SheetColumns,
    fields: ColumnFields,
    damage: Vec<f64>,
    slab: SlabState,
    solution: SheetSolution,
    tracker: BoundaryTracker,
    state: TectonicState,
    last_slab_report: SlabStepReport,
}

impl TectonicModel {
    /// Builds the model and performs the epoch-0 solve and classification.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mesh: CubedSphere,
        column_model: ColumnModel,
        sea_level_m: f64,
        params: SheetParams,
        boundary_params: BoundaryParams,
        columns: SheetColumns,
        damage: Vec<f64>,
        slab: SlabState,
        seed: u64,
    ) -> DeepTimeResult<Self> {
        params.validate()?;
        boundary_params.validate()?;
        let n = mesh.cell_count();
        if columns.len() != n || damage.len() != n || slab.s_kg_m2.len() != n {
            return Err(DeepTimeError::invalid_config(
                "TectonicModel: per-cell inputs do not match the mesh",
            ));
        }
        let grad = GradientOperator::new(&mesh)?;
        let fields = ColumnFields::evaluate(&column_model, &columns, sea_level_m)?;
        let solution = solve_sheet(&mesh, &grad, &params, &fields, &damage, &slab, None)?;
        let mut tracker = BoundaryTracker::new(seed);
        let mut boundaries = classify_boundaries(
            &mesh,
            &grad,
            &solution.v,
            &solution.strain,
            &fields.felsic_thickness_m,
            &slab,
            &boundary_params,
        )?;
        let events = tracker.assign(&mut boundaries, 0, 0.0);
        let state = make_state(0, 0.0, &solution, boundaries, events);
        state.validate(&mesh)?;
        Ok(Self {
            mesh,
            grad,
            column_model,
            sea_level_m,
            params,
            boundary_params,
            columns,
            fields,
            damage,
            slab,
            solution,
            tracker,
            state,
            last_slab_report: SlabStepReport::default(),
        })
    }

    pub fn solution(&self) -> &SheetSolution {
        &self.solution
    }

    pub fn fields(&self) -> &ColumnFields {
        &self.fields
    }

    pub fn damage(&self) -> &[f64] {
        &self.damage
    }

    pub fn slab(&self) -> &SlabState {
        &self.slab
    }

    pub fn params(&self) -> &SheetParams {
        &self.params
    }

    pub fn gradient(&self) -> &GradientOperator {
        &self.grad
    }

    pub fn columns(&self) -> &SheetColumns {
        &self.columns
    }

    pub fn last_slab_report(&self) -> &SlabStepReport {
        &self.last_slab_report
    }

    /// Replaces the column state (from the marker stage) and re-evaluates column fields; the
    /// next `advance` solves against it.
    pub fn set_columns(&mut self, columns: SheetColumns) -> DeepTimeResult<()> {
        if columns.len() != self.mesh.cell_count() {
            return Err(DeepTimeError::invalid_config(
                "set_columns: column count does not match the mesh",
            ));
        }
        self.fields = ColumnFields::evaluate(&self.column_model, &columns, self.sea_level_m)?;
        self.columns = columns;
        Ok(())
    }
}

fn make_state(
    epoch: u64,
    t: f64,
    sol: &SheetSolution,
    boundaries: BoundaryState,
    events: Vec<deeptime_model::CausalEvent>,
) -> TectonicState {
    TectonicState {
        epoch,
        sim_time_s: t,
        v_east_m_s: sol.v.iter().step_by(2).copied().collect(),
        v_north_m_s: sol.v.iter().skip(1).step_by(2).copied().collect(),
        div_v_s: sol.strain.div_v_s.clone(),
        eps_ii_s: sol.strain.eps_ii_s.clone(),
        boundaries,
        events,
    }
}

impl TectonicProvider for TectonicModel {
    fn mesh(&self) -> &CubedSphere {
        &self.mesh
    }

    fn state(&self) -> &TectonicState {
        &self.state
    }

    fn advance(&mut self, dt_s: f64) -> DeepTimeResult<&TectonicState> {
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "TectonicModel::advance: dt must be finite > 0, got {dt_s}"
            )));
        }
        let epoch = self.state.epoch + 1;
        let forcing = slab_forcing_with_divergence(
            &self.mesh,
            &self.grad,
            &self.state.boundaries,
            &self.fields,
            &self.solution.compressive_stress_n_m,
            &self.solution.intact_yield_n_m,
            &self.slab,
            Some(&self.solution.strain.div_v_s),
            self.params.slab.nucleation_contrast_scale_kg_m2,
        )?;
        damage_step(
            &self.mesh,
            &mut self.damage,
            &self.solution.plastic_strain_rate_s,
            &self.params.damage,
            dt_s,
        )
        .map_err(|e| e.with_context("tectonics.damage", epoch))?;
        self.last_slab_report = self
            .slab
            .step(&self.mesh, &self.params.slab, &forcing, dt_s)
            .map_err(|e| e.with_context("tectonics.slab", epoch))?;
        let prev_v = self.solution.v.clone();
        self.solution = solve_sheet(
            &self.mesh,
            &self.grad,
            &self.params,
            &self.fields,
            &self.damage,
            &self.slab,
            Some(&prev_v),
        )
        .map_err(|e| e.with_context("tectonics.sheet", epoch))?;
        let mut boundaries = classify_boundaries(
            &self.mesh,
            &self.grad,
            &self.solution.v,
            &self.solution.strain,
            &self.fields.felsic_thickness_m,
            &self.slab,
            &self.boundary_params,
        )?;
        let t = self.state.sim_time_s + dt_s;
        let events = self.tracker.assign(&mut boundaries, epoch, t);
        self.state = make_state(epoch, t, &self.solution, boundaries, events);
        self.state.validate(&self.mesh)?;
        Ok(&self.state)
    }
}
