// SPDX-License-Identifier: MPL-2.0
//! Lid-regime diagnosis from the sheet itself (spec 01 section 2.3, trap T16).
//!
//! A lid fails where the stress-plus-buoyancy nucleation drive of `S(x)` (the unsupported edge
//! load of the column plus the compressive line stress) exceeds the intact lithosphere yield
//! strength at a lateral buoyancy contrast. The probe ages an otherwise
//! quiescent lid (no damage, no slab) through `probe_ages_myr`, solves the sheet at each age and
//! records the first age at which any cell fails:
//!
//! - **Mobile:** the lid fails while younger than `mobile_max_failure_age_myr`, so subduction
//!   restarts faster than the mean age of a plate-tectonic ocean floor.
//! - **Episodic:** the lid only fails once it has stagnated and thickened beyond that age, so
//!   resurfacing comes in bursts separated by long quiet intervals.
//! - **Stagnant:** the lid never fails, even at thermal saturation.
//!
//! The age boundary is a calibration constant of this V2 scaling (no published threshold exists,
//! spec 01 T16), checked against the acceptance test Earth mobile, Venus episodic, Mars stagnant.

use crate::grad::GradientOperator;
use crate::slab::SlabState;
use crate::solver::{ColumnFields, SheetColumns, SheetParams, solve_sheet};
use deeptime_kernel::column::ColumnModel;
use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LidRegime {
    Mobile,
    Episodic,
    Stagnant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegimeProbeParams {
    /// Ascending lid ages to probe (Myr).
    pub probe_ages_myr: Vec<f64>,
    /// Largest failure age still counted as mobile (Myr), a calibration constant.
    pub mobile_max_failure_age_myr: f64,
}

impl Default for RegimeProbeParams {
    fn default() -> Self {
        Self {
            probe_ages_myr: vec![10.0, 20.0, 30.0, 45.0, 60.0, 80.0, 100.0, 120.0],
            mobile_max_failure_age_myr: 60.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegimeSample {
    pub age_myr: f64,
    /// Largest `drive / intact yield` over cells with a lateral buoyancy contrast.
    pub max_failure_ratio: f64,
    pub failing_cells: usize,
    pub rms_speed_m_s: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegimeReport {
    pub regime: LidRegime,
    pub failure_age_myr: Option<f64>,
    pub samples: Vec<RegimeSample>,
}

/// Failure ratio `ColumnFields::nucleation_drive_n_m / (tau_y L)` per cell, zero where no lateral
/// buoyancy contrast exists (no polarity for a slab to nucleate with).
pub fn failure_ratios(
    grad: &GradientOperator,
    fields: &ColumnFields,
    compressive_stress_n_m: &[f64],
    intact_yield_n_m: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    let net_grad = grad.scalar_gradient(&fields.net_deficit_kg_m2)?;
    Ok((0..fields.len())
        .map(|c| {
            let gm = net_grad[c][0].hypot(net_grad[c][1]);
            if fields.net_deficit_kg_m2[c] > 0.0 && gm > 0.0 {
                fields.nucleation_drive_n_m(grad, c, compressive_stress_n_m[c])
                    / intact_yield_n_m[c]
            } else {
                0.0
            }
        })
        .collect())
}

/// Ages the lid through `probe.probe_ages_myr` (columns from `columns_at_age`) and classifies.
#[allow(clippy::too_many_arguments)]
pub fn probe_lid_regime(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    column_model: &ColumnModel,
    sea_level_m: f64,
    params: &SheetParams,
    columns_at_age: &dyn Fn(f64) -> SheetColumns,
    probe: &RegimeProbeParams,
) -> DeepTimeResult<RegimeReport> {
    if probe.probe_ages_myr.is_empty()
        || probe
            .probe_ages_myr
            .windows(2)
            .any(|w| w[1] <= w[0] || !w[0].is_finite() || !w[1].is_finite())
        || !(probe.mobile_max_failure_age_myr.is_finite() && probe.mobile_max_failure_age_myr > 0.0)
    {
        return Err(DeepTimeError::invalid_config(format!(
            "invalid RegimeProbeParams {probe:?}"
        )));
    }
    let n = mesh.cell_count();
    let damage = vec![0.0; n];
    let slab = SlabState::new(n);
    let mut samples = Vec::new();
    let mut failure_age = None;
    let mut v_prev: Option<Vec<f64>> = None;
    for &age in &probe.probe_ages_myr {
        let cols = columns_at_age(age);
        let fields = ColumnFields::evaluate(column_model, &cols, sea_level_m)?;
        let sol = solve_sheet(
            mesh,
            grad,
            params,
            &fields,
            &damage,
            &slab,
            v_prev.as_deref(),
        )?;
        let ratios = failure_ratios(
            grad,
            &fields,
            &sol.compressive_stress_n_m,
            &sol.intact_yield_n_m,
        )?;
        let max_ratio = ratios.iter().fold(0.0f64, |a, b| a.max(*b));
        let failing = ratios.iter().filter(|r| **r > 1.0).count();
        samples.push(RegimeSample {
            age_myr: age,
            max_failure_ratio: max_ratio,
            failing_cells: failing,
            rms_speed_m_s: sol.rms_speed_m_s(mesh),
        });
        v_prev = Some(sol.v);
        if failing > 0 {
            failure_age = Some(age);
            break;
        }
    }
    let regime = match failure_age {
        None => LidRegime::Stagnant,
        Some(a) if a <= probe.mobile_max_failure_age_myr => LidRegime::Mobile,
        Some(_) => LidRegime::Episodic,
    };
    Ok(RegimeReport {
        regime,
        failure_age_myr: failure_age,
        samples,
    })
}
