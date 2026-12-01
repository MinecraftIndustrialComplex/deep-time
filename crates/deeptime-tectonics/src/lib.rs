// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 tectonics physics stage crate (M1, Decision D-01).
//!
//! - `provider`: the `TectonicProvider` seam, the shared `TectonicState` / `BoundaryState`
//!   contract, the single `classify_boundaries` authority, persistent segment tracking for the
//!   `EventLog`, and the Euler-pole `KinematicFixture`.
//! - `solver`: the continuum viscoplastic thin sheet (Picard on the kernel's SPD viscous
//!   operator) with slip-based crack-band damage.
//! - `slab`: the mantle-frame slab state `S(x)`, its nucleation, feed, sinking and break-off,
//!   slab pull, megathrust weakening, arc/back-arc triggers and the cold mantle sink flux.
//! - `trench`: the Stern-Scholl trench sediment and subduction-erosion ledger.
//! - `model`: the coupled `TectonicModel` provider.
//! - `regime`: mobile / episodic / stagnant lid diagnosis from the same equations.
//! - `plates`: plate identity of the sheet (rigid interiors between boundary zones, least-squares
//!   Euler vectors, persistent labels), a diagnostic that never feeds back into the solve.

pub mod benchmark;
pub mod grad;
pub mod model;
pub mod plates;
pub mod provider;
pub mod regime;
pub mod slab;
pub mod solver;
pub mod trench;

pub use benchmark::{
    CM_PER_YR_TO_M_S, EARTH_RADIUS_M, EarthPlate, NnrMorvel56Report, PlateComparison,
    classify_earth_plate, nnr_morvel56_reference_dofs, project_no_net_rotation,
    run_nnr_morvel56_benchmark,
};
pub use grad::{GradientOperator, strain_invariant, strain_of, sym_eigen};
pub use model::{TectonicModel, slab_forcing, slab_forcing_with_divergence};
pub use plates::{PlateMotion, PlatePartition, PlateTracker, partition_plates};
pub use provider::{
    BoundaryClass, BoundaryParams, BoundarySegment, BoundaryState, BoundaryTracker, EulerPlate,
    KinematicFixture, StrainFields, TectonicProvider, TectonicState, classify_boundaries,
};
pub use regime::{
    LidRegime, RegimeProbeParams, RegimeReport, RegimeSample, failure_ratios, probe_lid_regime,
};
pub use slab::{
    SECONDS_PER_MYR, SlabForcing, SlabOutputs, SlabParams, SlabState, SlabStepReport,
    half_space_mass_deficit,
};
pub use solver::{
    ColumnFields, DamageParams, ForceReport, SheetColumns, SheetForces, SheetParams, SheetSolution,
    damage_step, gpe_force, mantle_flow_filter, net_rotation, plastic_dissipation_per_length,
    sheet_forces, solve_sheet, solve_sheet_with_executor, weakness_of, yield_strengths,
};
pub use trench::{
    AU_M3_S, TrenchLedger, TrenchParams, TrenchReservoir, TrenchSegmentInput, TrenchStepReport,
    km3_per_km_myr, trench_inputs_from_boundaries,
};

#[cfg(test)]
mod tests;
