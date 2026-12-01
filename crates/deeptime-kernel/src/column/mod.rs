// SPDX-License-Identifier: MPL-2.0
//! Kernel column subsystem (M0b): the one pure `ColumnModel` and material-frame deflection
//! flexure `(D_op + K) dw = dq` with `h_mean = T_s - w + h_dyn`.

mod flexure;
mod model;

pub use flexure::{FlexureSolver, mean_elevation};
pub use model::{
    ColumnInput, ColumnLayerKind, ColumnModel, ColumnOutput, ColumnParams, DensityLayer, FlowLaw,
    SurfaceLawModifiers, erf,
};

#[cfg(test)]
mod kelvin;
#[cfg(test)]
mod tests;
