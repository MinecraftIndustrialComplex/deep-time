// SPDX-License-Identifier: MPL-2.0
//! Stern-Scholl trench sediment and subduction-erosion ledger (spec 01 section 2.11).
//!
//! Per tracked trench segment `i` (length `l`, convergence `v`, trench fill thickness `h_t`):
//!
//! ```text
//! G       = sigma((v - v_e) / w_v) * sigma((h_e - h_t) / w_h)      erosive gate (Clift & Vannucchi 2004)
//! Q_conv  = l v h_t                                                 sediment conveyed into the margin
//! Q_ss    = Q_conv (f_acc + (1 - f_acc) G)                          sediment subduction
//! Q_acc   = Q_conv - Q_ss                                           accretionary prism growth
//! Q_se    = l e G                                                   subduction erosion (prism first, then forearc crust)
//! Q_arc   = l m_arc w_slab                                          juvenile arc crust
//! ```
//!
//! Every transfer subtracts exactly the volume it adds elsewhere, so solid rock volume closes
//! to rounding: `sum(reservoirs) + subducted = initial + delivered + arc_added`. Transfers are
//! supply limited (nothing subducts that is not there) and the step reports when a limit acted.

use deeptime_model::{DeepTimeError, DeepTimeResult, StableId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::provider::{BoundaryClass, BoundaryState};
use crate::slab::SECONDS_PER_MYR;

/// One Stern-Scholl addition unit: 1 km^3/yr in m^3/s.
pub const AU_M3_S: f64 = 1.0e9 / (SECONDS_PER_MYR * 1e-6);

/// Converts a per-length rate in km^3 per km per Myr to m^2/s.
pub fn km3_per_km_myr(rate: f64) -> f64 {
    rate * 1.0e9 / 1.0e3 / SECONDS_PER_MYR
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrenchParams {
    /// Width of the trench fill (m).
    pub trench_width_m: f64,
    /// Forearc erosion rate at a fully erosive margin (m^2/s); about 35 km^3/km/Myr.
    pub erosion_rate_m2_s: f64,
    /// Arc crust production at an established slab (m^2/s); about 58 km^3/km/Myr.
    pub arc_rate_m2_s: f64,
    /// Erosive-gate convergence midpoint and logistic width (m/s); 60 mm/yr.
    pub erosive_speed_m_s: f64,
    pub speed_width_m_s: f64,
    /// Erosive-gate trench-fill midpoint and logistic width (m); 1 km.
    pub erosive_fill_m: f64,
    pub fill_width_m: f64,
    /// Fraction of conveyed sediment that subducts at a fully accretionary margin.
    pub accretionary_subduction_fraction: f64,
}

impl Default for TrenchParams {
    fn default() -> Self {
        let mm_yr = 1e-3 / (SECONDS_PER_MYR * 1e-6);
        Self {
            trench_width_m: 50_000.0,
            erosion_rate_m2_s: km3_per_km_myr(35.0),
            arc_rate_m2_s: km3_per_km_myr(58.0),
            erosive_speed_m_s: 60.0 * mm_yr,
            speed_width_m_s: 10.0 * mm_yr,
            erosive_fill_m: 1_000.0,
            fill_width_m: 250.0,
            accretionary_subduction_fraction: 0.5,
        }
    }
}

impl TrenchParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            self.trench_width_m,
            self.erosion_rate_m2_s,
            self.arc_rate_m2_s,
            self.erosive_speed_m_s,
            self.speed_width_m_s,
            self.erosive_fill_m,
            self.fill_width_m,
        ];
        let ok = positive.iter().all(|v| v.is_finite() && *v > 0.0)
            && (0.0..=1.0).contains(&self.accretionary_subduction_fraction);
        if ok {
            Ok(())
        } else {
            Err(DeepTimeError::invalid_config(format!(
                "invalid TrenchParams {self:?}"
            )))
        }
    }

    /// Smooth erosive gate `G` in `(0, 1)`.
    pub fn erosive_gate(&self, convergence_m_s: f64, fill_m: f64) -> f64 {
        let sig = |x: f64| 1.0 / (1.0 + (-x).exp());
        sig((convergence_m_s - self.erosive_speed_m_s) / self.speed_width_m_s)
            * sig((self.erosive_fill_m - fill_m) / self.fill_width_m)
    }
}

/// Solid-rock reservoirs of one trench segment (m^3).
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct TrenchReservoir {
    pub trench_sediment_m3: f64,
    pub prism_m3: f64,
    /// Forearc plus arc crust of the overriding margin available to erosion.
    pub overriding_crust_m3: f64,
}

impl TrenchReservoir {
    fn total(&self) -> f64 {
        self.trench_sediment_m3 + self.prism_m3 + self.overriding_crust_m3
    }
}

/// Forcing of one segment for one step.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrenchSegmentInput {
    pub id: StableId,
    pub length_m: f64,
    pub convergence_m_s: f64,
    /// Sediment delivered to the trench by surface processes (solid m^3/s).
    pub sediment_delivery_m3_s: f64,
    /// Established-slab weight in `[0, 1]` (arc production switch).
    pub slab_weight: f64,
}

/// Mean volume rates of one step (m^3/s).
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct TrenchStepReport {
    pub delivered_m3_s: f64,
    pub sediment_subducted_m3_s: f64,
    pub accreted_m3_s: f64,
    pub erosion_m3_s: f64,
    pub arc_m3_s: f64,
    /// A transfer was cut to the available volume in at least one segment.
    pub supply_limited: bool,
}

/// The persistent ledger, keyed by trench segment `StableId`.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct TrenchLedger {
    pub reservoirs: BTreeMap<u64, TrenchReservoir>,
    pub subducted_sediment_m3: f64,
    pub subducted_crust_m3: f64,
    pub initial_m3: f64,
    pub delivered_m3: f64,
    pub arc_added_m3: f64,
}

impl TrenchLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a segment with pre-existing reservoirs (counted as initial volume).
    pub fn insert_segment(&mut self, id: StableId, r: TrenchReservoir) -> DeepTimeResult<()> {
        let vals = [r.trench_sediment_m3, r.prism_m3, r.overriding_crust_m3];
        if vals.iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
            return Err(DeepTimeError::invalid_config(format!(
                "trench reservoir must be finite >= 0: {r:?}"
            )));
        }
        if self.reservoirs.insert(id.0, r).is_some() {
            return Err(DeepTimeError::invalid_config(format!(
                "trench segment {} registered twice",
                id.0
            )));
        }
        self.initial_m3 += r.total();
        Ok(())
    }

    /// All solid rock the ledger holds, including what went down the trench (m^3).
    pub fn total_solid_m3(&self) -> f64 {
        self.reservoirs
            .values()
            .map(TrenchReservoir::total)
            .sum::<f64>()
            + self.subducted_sediment_m3
            + self.subducted_crust_m3
    }

    /// `initial + delivered + arc_added` (m^3).
    pub fn expected_total_m3(&self) -> f64 {
        self.initial_m3 + self.delivered_m3 + self.arc_added_m3
    }

    pub fn relative_residual(&self) -> f64 {
        let e = self.expected_total_m3();
        (self.total_solid_m3() - e).abs() / e.abs().max(f64::MIN_POSITIVE)
    }

    /// Advances every listed segment by `dt_s`. Unknown segments start with empty reservoirs.
    pub fn step(
        &mut self,
        params: &TrenchParams,
        inputs: &[TrenchSegmentInput],
        dt_s: f64,
    ) -> DeepTimeResult<TrenchStepReport> {
        params.validate()?;
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "trench ledger dt must be finite > 0, got {dt_s}"
            )));
        }
        let mut rep = TrenchStepReport::default();
        for inp in inputs {
            let vals = [
                inp.length_m,
                inp.convergence_m_s,
                inp.sediment_delivery_m3_s,
                inp.slab_weight,
            ];
            if vals.iter().any(|v| !v.is_finite())
                || inp.length_m < 0.0
                || inp.sediment_delivery_m3_s < 0.0
                || !(0.0..=1.0).contains(&inp.slab_weight)
            {
                return Err(DeepTimeError::invalid_config(format!(
                    "invalid trench segment input {inp:?}"
                )));
            }
            let r = self.reservoirs.entry(inp.id.0).or_default();
            // 1. Delivery from surface processes.
            let delivered = inp.sediment_delivery_m3_s * dt_s;
            r.trench_sediment_m3 += delivered;
            self.delivered_m3 += delivered;
            rep.delivered_m3_s += delivered / dt_s;
            let v = inp.convergence_m_s.max(0.0);
            let fill = if inp.length_m > 0.0 {
                r.trench_sediment_m3 / (inp.length_m * params.trench_width_m)
            } else {
                0.0
            };
            let gate = if v > 0.0 {
                params.erosive_gate(v, fill)
            } else {
                0.0
            };
            // 2. Sediment conveyed into the margin, partitioned into subduction and accretion.
            let demand = inp.length_m * v * fill * dt_s;
            let conveyed = demand.min(r.trench_sediment_m3);
            rep.supply_limited |= conveyed < demand;
            let f_sub = params.accretionary_subduction_fraction
                + (1.0 - params.accretionary_subduction_fraction) * gate;
            let subducted = conveyed * f_sub;
            let accreted = conveyed - subducted;
            r.trench_sediment_m3 -= conveyed;
            r.prism_m3 += accreted;
            self.subducted_sediment_m3 += subducted;
            rep.sediment_subducted_m3_s += subducted / dt_s;
            rep.accreted_m3_s += accreted / dt_s;
            // 3. Subduction erosion: prism first, then overriding crust.
            let erosion_demand = inp.length_m * params.erosion_rate_m2_s * gate * dt_s;
            let from_prism = erosion_demand.min(r.prism_m3);
            let from_crust = (erosion_demand - from_prism).min(r.overriding_crust_m3);
            rep.supply_limited |= from_prism + from_crust < erosion_demand;
            r.prism_m3 -= from_prism;
            r.overriding_crust_m3 -= from_crust;
            self.subducted_crust_m3 += from_prism + from_crust;
            rep.erosion_m3_s += (from_prism + from_crust) / dt_s;
            // 4. Juvenile arc crust from slab melting.
            let arc = inp.length_m * params.arc_rate_m2_s * inp.slab_weight * dt_s;
            r.overriding_crust_m3 += arc;
            self.arc_added_m3 += arc;
            rep.arc_m3_s += arc / dt_s;
        }
        Ok(rep)
    }
}

/// Trench-segment inputs from a classified `BoundaryState`: one input per tracked `Trench`
/// segment with its length, mean convergence, mean established-slab weight and the summed
/// per-cell sediment delivery (`delivery_m3_s` indexed by cell).
pub fn trench_inputs_from_boundaries(
    boundaries: &BoundaryState,
    slab_weight_of_cell: &[f64],
    delivery_m3_s: &[f64],
) -> DeepTimeResult<Vec<TrenchSegmentInput>> {
    let n = boundaries.class.len();
    if slab_weight_of_cell.len() != n || delivery_m3_s.len() != n {
        return Err(DeepTimeError::invalid_config(
            "trench_inputs_from_boundaries: field lengths do not match",
        ));
    }
    Ok(boundaries
        .segments
        .iter()
        .filter(|s| s.class == BoundaryClass::Trench)
        .map(|s| {
            let w: f64 = s
                .cells
                .iter()
                .map(|&c| slab_weight_of_cell[c as usize])
                .sum::<f64>()
                / s.cells.len() as f64;
            TrenchSegmentInput {
                id: s.id,
                length_m: s.length_m,
                convergence_m_s: s.mean_convergence_m_s,
                sediment_delivery_m3_s: s.cells.iter().map(|&c| delivery_m3_s[c as usize]).sum(),
                slab_weight: w.clamp(0.0, 1.0),
            }
        })
        .collect())
}
