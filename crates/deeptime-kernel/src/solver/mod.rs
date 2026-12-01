// SPDX-License-Identifier: MPL-2.0
//! Kernel solver subsystem (M0b): the two sound solver engines.
//!
//! - **Engine 1** (`assembly`, `sparse`, `pcg`): dual-mesh SPD energy factory (scalar Laplacian,
//!   viscous thin sheet with basal drag and semi-implicit thickness stabilization,
//!   residual-stabilized bending) and the deterministic `LinearSolver`.
//! - **Engine 2** (`transport`): conservative ordered-sweep transport on oriented primal edges
//!   with vertex-streamfunction fluxes and per-connected-basin Neumann closure.

mod assembly;
mod dense;
mod par;
mod pcg;
mod sparse;
mod transport;

pub use assembly::{
    DEFAULT_BENDING_STAB_CS, PLATE_POISSON_RATIO, assemble_bending_operator,
    assemble_scalar_laplacian, assemble_viscous_sheet, body_force_rhs, cell_divergence_integral,
    divergence_matrix, gpe_force_rhs, rigid_rotation_field,
};
pub use dense::DenseCholesky;
pub use pcg::{
    LinearSolver, MgHierarchy, Preconditioner, PreconditionerKind, SolveReport, SolverConfig,
};
pub use sparse::{CsrMatrix, DofKind, DofLayout, REDUCE_CHUNK, SpdMatrix, axpy, dot, norm2};
pub use transport::{
    NO_BASIN, NeumannSolution, TransportStepReport, WetBasins, advect_diffuse_step,
    basin_source_totals, cell_net_outflow, connected_wet_basins, edge_fluxes_from_streamfunction,
    edge_metric_weights, per_basin_upwelling_closure, solve_basin_neumann,
};

#[cfg(test)]
mod alloc_tests;
#[cfg(test)]
mod executor_tests;
#[cfg(test)]
mod tests;
