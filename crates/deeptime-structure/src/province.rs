// SPDX-License-Identifier: MPL-2.0
use crate::{nonnegative, positive, require};
use deeptime_model::{DeepTimeError, DeepTimeResult, ProvinceGraph, StableId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One million Julian years in seconds.
const MYR_S: f64 = 31_557_600.0e6;

// Thresholds from science chapter 06, section 2.12.
/// Large igneous province: cumulative flood-basalt thickness (m).
const LIP_MIN_THICKNESS_M: f64 = 300.0;
/// Large igneous province: areal extent, 0.1 Mkm^2 (Bryan and Ernst 2008).
const LIP_MIN_AREA_M2: f64 = 1e11;
/// Large igneous province: longest main igneous pulse (Myr).
const LIP_MAX_PULSE_MYR: f64 = 5.0;
/// Orogen: thickened crust (m).
const OROGEN_MIN_CRUST_M: f64 = 45_000.0;
/// Orogen: shortening within this many Myr still counts.
const OROGEN_MAX_AGE_MYR: f64 = 250.0;
/// Extended crust: recent stretching window (Myr) and stretch ratio.
const EXTENSION_MAX_AGE_MYR: f64 = 100.0;
const EXTENSION_MIN_STRETCH: f64 = 1.3;
/// Extended crust: thinned crust (m).
const EXTENDED_MAX_CRUST_M: f64 = 25_000.0;
/// Sedimentary cover for a platform (m) and a basin (m).
const PLATFORM_MIN_COVER_M: f64 = 200.0;
const BASIN_MIN_COVER_M: f64 = 3000.0;
/// Shield: last tectonothermal event at least 1 Gyr ago.
const SHIELD_MIN_AGE_MYR: f64 = 1000.0;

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
/// Plate-boundary context of a province at the classification time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlateSetting {
    Interior,
    SubductionUpperPlate,
    AccretionaryFront,
    ContinentalMargin,
}

/// Time-stamped state variables of one province, in SI units.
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
        let large_igneous_pulse = self.setting == PlateSetting::Interior
            && self.flood_basalt_thickness_m >= LIP_MIN_THICKNESS_M
            && self.flood_basalt_area_m2 >= LIP_MIN_AREA_M2
            && self.volcanic_pulse_duration_s > 0.0
            && self.volcanic_pulse_duration_s <= LIP_MAX_PULSE_MYR * MYR_S;
        let orogenic = self.crust_thickness_m > OROGEN_MIN_CRUST_M
            || (age_myr <= OROGEN_MAX_AGE_MYR && self.shortening > 0.0);
        let extended = (age_myr <= EXTENSION_MAX_AGE_MYR
            && self.stretch_ratio > EXTENSION_MIN_STRETCH)
            || self.crust_thickness_m < EXTENDED_MAX_CRUST_M;
        // Ordered from the most specific active setting to the stable default.
        Ok(
            if self.setting == PlateSetting::AccretionaryFront && self.shortening > 0.0 {
                P::AccretionaryWedge
            } else if self.setting == PlateSetting::SubductionUpperPlate
                && self.arc_volcanic_thickness_m > 0.0
            {
                P::MagmaticArc
            } else if large_igneous_pulse {
                P::IgneousProvince
            } else if self.oceanic_basement {
                P::OceanicCrust
            } else if orogenic {
                P::Orogen
            } else if self.setting == PlateSetting::ContinentalMargin
                && self.sediment_m >= PLATFORM_MIN_COVER_M
            {
                P::PassiveMargin
            } else if extended {
                P::ExtendedCrust
            } else if self.sediment_m >= BASIN_MIN_COVER_M {
                P::Basin
            } else if self.sediment_m >= PLATFORM_MIN_COVER_M {
                P::Platform
            } else if age_myr >= SHIELD_MIN_AGE_MYR {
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
