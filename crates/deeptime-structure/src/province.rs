// SPDX-License-Identifier: MPL-2.0
use crate::{nonnegative, positive, require};
use deeptime_model::{DeepTimeError, DeepTimeResult, ProvinceGraph, StableId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MYR_S: f64 = 31_557_600.0e6;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum StructuralProvince {
    Shield,
    Platform,
    Orogen,
    Basin,
    ExtendedCrust,
    IgneousProvince,
    OceanicCrust,
    AccretionaryWedge,
    PassiveMargin,
    MagmaticArc,
    ContinentalBasement,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlateSetting {
    Interior,
    SubductionUpperPlate,
    AccretionaryFront,
    ContinentalMargin,
}

#[derive(Clone, Copy, Debug)]
pub struct ProvinceEvidence {
    pub oceanic_basement: bool,
    pub setting: PlateSetting,
    pub crust_thickness_m: f64,
    pub sediment_m: f64,
    pub time_since_tectonothermal_event_s: f64,
    /// Cumulative fractional shortening; extension is the stretch ratio.
    pub shortening: f64,
    pub stretch_ratio: f64,
    pub arc_volcanic_thickness_m: f64,
    pub flood_basalt_thickness_m: f64,
    pub flood_basalt_area_m2: f64,
    pub volcanic_pulse_duration_s: f64,
}

impl ProvinceEvidence {
    /// Empirical structural map classes from science chapter 06 section 2.12.
    /// Observations distinguish arc magma, an accreting prism, and large
    /// intraplate basalt pulses even at the same crustal thickness.
    pub fn classify(self) -> DeepTimeResult<StructuralProvince> {
        use StructuralProvince as P;
        positive(self.crust_thickness_m, "invalid crust thickness")?;
        for v in [
            self.sediment_m,
            self.time_since_tectonothermal_event_s,
            self.arc_volcanic_thickness_m,
            self.flood_basalt_thickness_m,
            self.flood_basalt_area_m2,
            self.volcanic_pulse_duration_s,
        ] {
            nonnegative(v, "nonfinite or negative province observation")?;
        }
        require(
            (0.0..1.).contains(&self.shortening),
            "invalid shortening fraction",
        )?;
        require(
            self.stretch_ratio.is_finite() && self.stretch_ratio >= 1.,
            "invalid extension stretch ratio",
        )?;
        require(
            self.sediment_m <= self.crust_thickness_m,
            "sediment exceeds crust thickness",
        )?;
        let age_myr = self.time_since_tectonothermal_event_s / MYR_S;
        Ok(
            if self.setting == PlateSetting::AccretionaryFront && self.shortening > 0. {
                P::AccretionaryWedge
            } else if self.setting == PlateSetting::SubductionUpperPlate
                && self.arc_volcanic_thickness_m > 0.
            {
                P::MagmaticArc
            } else if self.setting == PlateSetting::Interior
                && self.flood_basalt_thickness_m >= 300.
                && self.flood_basalt_area_m2 >= 1e11
                && self.volcanic_pulse_duration_s > 0.
                && self.volcanic_pulse_duration_s <= 5. * MYR_S
            {
                P::IgneousProvince
            } else if self.oceanic_basement {
                P::OceanicCrust
            } else if self.crust_thickness_m > 45_000. || (age_myr <= 250. && self.shortening > 0.)
            {
                P::Orogen
            } else if self.setting == PlateSetting::ContinentalMargin && self.sediment_m >= 200. {
                P::PassiveMargin
            } else if (age_myr <= 100. && self.stretch_ratio > 1.3)
                || self.crust_thickness_m < 25_000.
            {
                P::ExtendedCrust
            } else if self.sediment_m >= 3000. {
                P::Basin
            } else if self.sediment_m >= 200. {
                P::Platform
            } else if age_myr >= 1000. {
                P::Shield
            } else {
                P::ContinentalBasement
            },
        )
    }
}

/// ProvinceGraph has no structural-class field. Export a stable-id keyed
/// companion table with exactly one classification per graph node.
pub fn classify_graph(
    graph: &ProvinceGraph,
    evidence: &BTreeMap<StableId, ProvinceEvidence>,
) -> DeepTimeResult<BTreeMap<StableId, StructuralProvince>> {
    require(
        graph.nodes.len() == evidence.len(),
        "province graph/evidence counts differ",
    )?;
    let mut result = BTreeMap::new();
    for node in &graph.nodes {
        let obs = evidence
            .get(&node.stable_id)
            .ok_or_else(|| DeepTimeError::invalid_config("missing structural province evidence"))?;
        require(
            result.insert(node.stable_id, obs.classify()?).is_none(),
            "duplicate province graph node",
        )?;
    }
    Ok(result)
}
