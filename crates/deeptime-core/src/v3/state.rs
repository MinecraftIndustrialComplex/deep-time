// SPDX-License-Identifier: MPL-2.0
//! The complete carried state of a coupled run.
//!
//! Every field that feeds the next accepted epoch lives here and is `Serialize + Deserialize`, so
//! a checkpoint is exactly this struct and resume is bit-identical (D-07). Immutable models
//! (`ThermalModel`, `ColumnModel`, the mesh, gradient operators) are rebuilt from the recipe and
//! never checkpointed.

use deeptime_model::{CausalEvent, ContentHash, DeepTimeResult, InteriorProfile, SimEra, StableId};
use deeptime_physics::climate::carbon::WeatheringLaw;
use deeptime_physics::climate::ocean::DeepOcean;
use deeptime_physics::hydrology::{
    EscarpmentFront, FinisherState, FreshwaterInventory, KnickpointStore, ReachNetwork,
};
use deeptime_physics::mantle::{MantleShell, PlumePopulation, ThermalDiagnostics, ThermalState1d};
use deeptime_physics::minerals::deposits::MineralBody;
use deeptime_physics::minerals::petroleum::{MigrationNetwork, OilKitchen};
use deeptime_physics::structure::DatedEvent;
use deeptime_physics::tectonics::{
    BoundaryClass, BoundarySegment, BoundaryState, PlatePartition, PlateTracker, SlabState,
    TrenchLedger,
};
use deeptime_runtime::{AnchoredStore, CarrierStore};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Mantle carried state: 1D thermal history, 2D buoyancy shell, and plume population.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MantleCarried {
    pub thermal: ThermalState1d,
    pub diag: ThermalDiagnostics,
    pub shell: MantleShell,
    pub plumes: PlumePopulation,
}

/// Checkpointable boundary-segment identity tracker (mirrors `tectonics::BoundaryTracker`
/// semantics with fully serializable previous-epoch state).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SegmentTracker {
    pub seed: u64,
    pub prev_segment_of_cell: Vec<u32>,
    pub prev_segments: Vec<BoundarySegment>,
}

fn class_code(c: BoundaryClass) -> u8 {
    match c {
        BoundaryClass::Interior => 0,
        BoundaryClass::Ridge => 1,
        BoundaryClass::Trench => 2,
        BoundaryClass::Transform => 3,
        BoundaryClass::CollisionOrogen => 4,
        BoundaryClass::Rift => 5,
    }
}

/// Stable numeric code of a boundary class (published in `tectonics.boundary_class`).
pub fn boundary_code(c: BoundaryClass) -> u16 {
    u16::from(class_code(c))
}

impl SegmentTracker {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            ..Self::default()
        }
    }

    /// Inherits the identity of the previous same-class segment with the largest cell overlap
    /// (each previous identity inherited at most once, ties to the earlier segment) and emits
    /// namespaced `tectonics.boundary_born.*` / `tectonics.boundary_ended.*` events, each placed
    /// at the segment's centroid ([`segment_centroid`] over the mesh cell centres `cell_pos`).
    pub fn assign(
        &mut self,
        state: &mut BoundaryState,
        cell_pos: &[[f64; 3]],
        era: &SimEra,
        epoch: u64,
        sim_time_s: f64,
    ) -> Vec<CausalEvent> {
        let mut claimed = vec![false; self.prev_segments.len()];
        let mut events = Vec::new();
        for seg in state.segments.iter_mut() {
            let mut overlap: BTreeMap<u32, usize> = BTreeMap::new();
            for &c in &seg.cells {
                if let Some(&p) = self.prev_segment_of_cell.get(c as usize)
                    && p != BoundaryState::NO_SEGMENT
                    && self.prev_segments[p as usize].class == seg.class
                {
                    *overlap.entry(p).or_insert(0) += 1;
                }
            }
            let parent = overlap
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(p, _)| *p);
            match parent {
                Some(p) if !claimed[p as usize] => {
                    claimed[p as usize] = true;
                    seg.id = self.prev_segments[p as usize].id;
                    seg.born_epoch = self.prev_segments[p as usize].born_epoch;
                }
                _ => {
                    let mut key = vec![class_code(seg.class)];
                    key.extend_from_slice(&seg.cells[0].to_le_bytes());
                    seg.id = StableId::derive("core.v3.boundary_segment", self.seed, epoch, &key);
                    seg.born_epoch = epoch;
                    let causes = parent
                        .map(|p| vec![self.prev_segments[p as usize].id])
                        .unwrap_or_default();
                    events.push(segment_event(
                        self.seed,
                        format!("tectonics.boundary_born.{}", seg.class.slug()),
                        seg,
                        cell_pos,
                        causes,
                        era,
                        epoch,
                        sim_time_s,
                    ));
                }
            }
        }
        for (k, prev) in self.prev_segments.iter().enumerate() {
            if !claimed[k] {
                events.push(segment_event(
                    self.seed,
                    format!("tectonics.boundary_ended.{}", prev.class.slug()),
                    prev,
                    cell_pos,
                    vec![prev.id],
                    era,
                    epoch,
                    sim_time_s,
                ));
            }
        }
        self.prev_segment_of_cell = state.segment_of_cell.clone();
        self.prev_segments = state.segments.clone();
        events
    }
}

/// Normalized centroid of a boundary segment: the unit mean of its member cell centres.
///
/// A segment whose member centres cancel out (a closed great-circle girdle, or an empty
/// segment) has no centroid; it is placed at its first member cell, so every boundary event
/// that names member cells has a position. `None` only for a segment without cells.
pub fn segment_centroid(cell_pos: &[[f64; 3]], cells: &[u32]) -> Option<[f64; 3]> {
    let first = cell_pos.get(*cells.first()? as usize).copied()?;
    let mut s = [0.0f64; 3];
    for &c in cells {
        let p = cell_pos.get(c as usize)?;
        s = [s[0] + p[0], s[1] + p[1], s[2] + p[2]];
    }
    let norm = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
    if norm > 1e-9 * cells.len() as f64 {
        Some([s[0] / norm, s[1] / norm, s[2] / norm])
    } else {
        Some(first)
    }
}

#[allow(clippy::too_many_arguments)]
fn segment_event(
    seed: u64,
    kind: String,
    seg: &BoundarySegment,
    cell_pos: &[[f64; 3]],
    causes: Vec<StableId>,
    era: &SimEra,
    epoch: u64,
    sim_time_s: f64,
) -> CausalEvent {
    let mut key = seg.id.0.to_le_bytes().to_vec();
    key.extend_from_slice(kind.as_bytes());
    CausalEvent {
        stable_id: StableId::derive("core.v3.tectonic_event", seed, epoch, &key),
        kind,
        era: era.clone(),
        epoch,
        sim_time_s,
        pos_unit: segment_centroid(cell_pos, &seg.cells),
        causes,
        payload: serde_json::json!({
            "segment": seg.id.0,
            "class": seg.class.slug(),
            "length_m": seg.length_m,
            "mean_convergence_m_s": seg.mean_convergence_m_s,
            "cells": seg.cells.len(),
            "member_cells": seg.cells,
        }),
    }
}

/// Tectonic carried state: the warm-start velocity and every previous-solve output the next
/// accepted step reads (strain, stresses, boundaries), plus slab, damage and trench ledgers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TectonicCarried {
    pub damage: Vec<f64>,
    pub slab: SlabState,
    pub v: Vec<f64>,
    pub eps_ii_s: Vec<f64>,
    /// Plastic (frictional slip) part of the strain rate of the last solve (s^-1); the damage
    /// law's slip rate.
    pub plastic_strain_rate_s: Vec<f64>,
    pub div_v_s: Vec<f64>,
    pub compressive_stress_n_m: Vec<f64>,
    pub intact_yield_n_m: Vec<f64>,
    pub boundaries: BoundaryState,
    pub tracker: SegmentTracker,
    pub trench: TrenchLedger,
    pub rms_speed_m_s: f64,
    pub arc_volcanic_line: Vec<f64>,
    pub last_arc_m3_s: f64,
    pub lithosphere_thickness_m: Vec<f64>,
    /// Plate identity of the last solve (rigid interiors between boundary zones, persistent
    /// labels, least-squares Euler vectors). Diagnostic only: nothing feeds it back into the
    /// sheet. Absent (empty) in checkpoints written before plate identity existed.
    #[serde(default)]
    pub plates: PlatePartition,
    #[serde(default)]
    pub plate_tracker: PlateTracker,
}

/// Per-cell surface and column state (cell-indexed, `6 N^2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceCarried {
    /// Carrier index occupying each cell after reconciliation.
    pub cell_carrier: Vec<u32>,
    /// Unloaded solid-surface height above the free-mantle datum (m).
    pub bed_m: Vec<f64>,
    /// Local Airy elevation of each column (m, free-mantle datum).
    pub airy_m: Vec<f64>,
    pub ice_m: Vec<f64>,
    pub ocean: Vec<bool>,
    pub water_depth_m: Vec<f64>,
    /// Solved sea level in the free-mantle datum (m).
    pub sea_level_m: f64,
    /// Sea level at epoch 0 (eustatic reference, m).
    pub initial_sea_level_m: f64,
    /// Published elevation above the preset datum (m).
    pub elevation_m: Vec<f64>,
    /// Published elevation at the previous accepted epoch (m).
    pub previous_elevation_m: Vec<f64>,
    pub heat_flow_w_m2: Vec<f64>,
    pub interior: Vec<InteriorProfile>,
    pub extension_values: Vec<f64>,
    pub albedo_offset: Vec<f64>,
}

/// Lossless JSON encoding for `Vec<f64>` fields that can hold physically valid non-finite values
/// (e.g., aridity `P / PET = +inf` on freezing polar cells where `PET == 0`). Finite values
/// serialize as standard JSON numbers, preserving bit-identical output for all finite states.
mod serde_nonfinite_f64_vec {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeSeq};

    #[derive(Serialize)]
    #[serde(untagged)]
    enum Out {
        Num(f64),
        Text(&'static str),
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum In {
        Num(f64),
        Text(String),
    }

    pub fn serialize<S>(values: &[f64], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for &v in values {
            let item = if v.is_finite() {
                Out::Num(v)
            } else if v.is_infinite() && v.is_sign_positive() {
                Out::Text("+inf")
            } else if v.is_infinite() {
                Out::Text("-inf")
            } else {
                Out::Text("nan")
            };
            seq.serialize_element(&item)?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<f64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<In>::deserialize(deserializer)?;
        let mut out = Vec::with_capacity(raw.len());
        for item in raw {
            match item {
                In::Num(v) => out.push(v),
                In::Text(s) => match s.as_str() {
                    "+inf" | "inf" => out.push(f64::INFINITY),
                    "-inf" => out.push(f64::NEG_INFINITY),
                    "nan" => out.push(f64::NAN),
                    other => {
                        return Err(de::Error::custom(format!(
                            "expected finite f64 or '+inf'/'-inf'/'nan', got '{other}'"
                        )));
                    }
                },
            }
        }
        Ok(out)
    }
}

/// Climate carried state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClimateCarried {
    pub t_land_k: Vec<f64>,
    pub t_ocean_air_k: Vec<f64>,
    pub t_slab_k: Vec<f64>,
    pub sea_ice_m: Vec<f64>,
    pub deep: DeepOcean,
    pub land_frac: Vec<f64>,
    pub land_albedo: Vec<f64>,
    pub surface_albedo: Vec<f64>,
    pub mean_temp_k: Vec<f64>,
    pub seasonal_amplitude_k: Vec<f64>,
    pub precip_m_s: Vec<f64>,
    pub runoff_m_s: Vec<f64>,
    pub pet_m_yr: Vec<f64>,
    #[serde(with = "serde_nonfinite_f64_vec")]
    pub aridity: Vec<f64>,
    pub koppen: Vec<u16>,
    pub glaciated: Vec<bool>,
    pub wind_east_m_s: Vec<f64>,
    pub wind_north_m_s: Vec<f64>,
    pub rgb: Vec<u32>,
    #[serde(default)]
    pub land_cover_class: Vec<u16>,
    pub global_mean_t_k: f64,
    pub hadley_extent_rad: f64,
    pub ebm_rel_error: f64,
}

/// Carbon-silicate cycle carried state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CarbonCarried {
    pub inventory_mol: f64,
    pub pco2_ppm: f64,
    pub zonal_t_k: Vec<f64>,
    pub zonal_equilibrated: bool,
    /// Weathering law with the kinetic constant calibrated at epoch 0.
    pub law: WeatheringLaw,
    /// Reference seafloor spreading rate (m^2/s) and epoch-0 arc activity used to scale
    /// degassing.
    pub reference_ridge_m2_s: f64,
    pub reference_arc_m3_s: f64,
    /// Share of the reference degassing carried by ridges (the rest by arcs), fixed at
    /// calibration: `ridge_fraction`, or `1` when no arc was active at epoch 0.
    pub ridge_share: f64,
    pub last_degassing_mol_yr: f64,
    pub last_silicate_mol_yr: f64,
}

/// Surface-water carried state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HydroCarried {
    pub inventory: FreshwaterInventory,
    pub previous_receiver: Option<Vec<u32>>,
    pub network: Option<ReachNetwork>,
    pub knickpoints: KnickpointStore,
    pub escarpments: Vec<EscarpmentFront>,
    pub discharge_m3_s: Vec<f64>,
    pub lake_depth_m: Vec<f64>,
    pub evaporite_m: Vec<f64>,
    pub incision_m: Vec<f64>,
    pub playa_cells: Vec<u32>,
    pub previous_sea_level_m: Option<f64>,
    pub fluvial_eroded_m3: f64,
    pub fluvial_closure_rel: f64,
    /// Sediment delivered to base cells (ocean, lakes, terminals) last epoch (m^3 per cell).
    pub sink_m3: Vec<f64>,
}

/// Chronological structural record of one carrier in its own local frame (z = 0 at the
/// original basement top; time in seconds of run clock).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CarrierStructure {
    pub records: Vec<DatedEvent>,
    pub top_z_m: f64,
    pub base_z_m: f64,
    pub eroded_m: f64,
}

/// One petroleum system (kitchen + trap network) hosted on a carrier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PetroleumSystem {
    pub host: StableId,
    pub kitchen: OilKitchen,
    pub network: MigrationNetwork,
    pub potential_kg: f64,
    pub last_time_s: f64,
    /// Burial depth of the source/trap horizon at kitchen birth (m).
    pub trap_burial_m: f64,
}

/// Cumulative rock-volume transfers across the carrier store boundary (m^3).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RockBudget {
    pub accreted_m3: f64,
    pub subducted_m3: f64,
    pub arc_m3: f64,
    pub fluvial_net_m3: f64,
    pub evaporite_m3: f64,
    pub volcanic_m3: f64,
    /// Trench sediment offscraped onto overriding continental margins (accretionary wedges).
    pub accretionary_wedge_m3: f64,
}

/// The complete carried state of a coupled run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoupledState {
    /// Global accepted epoch (deep-time epochs, then finisher steps).
    pub epoch: u64,
    pub deep_epoch: u64,
    pub finisher_step: u64,
    pub era: SimEra,
    pub sim_time_s: f64,
    pub mantle: MantleCarried,
    pub tectonics: TectonicCarried,
    pub carriers: CarrierStore,
    pub anchored: AnchoredStore,
    pub surface: SurfaceCarried,
    pub climate: ClimateCarried,
    pub carbon: Option<CarbonCarried>,
    pub hydro: HydroCarried,
    pub structure: BTreeMap<StableId, CarrierStructure>,
    pub petroleum: Vec<PetroleumSystem>,
    pub deposits: Vec<MineralBody>,
    pub events: Vec<CausalEvent>,
    pub finisher: Option<FinisherState>,
    pub rock: RockBudget,
    /// Ids of carriers that host a feature of a given kind (`kind -> carrier ids`), so each
    /// carrier spawns at most one feature of that kind.
    pub feature_hosts: BTreeMap<String, Vec<StableId>>,
}

impl CoupledState {
    /// SHA-256 of the canonical JSON encoding of the whole carried state.
    pub fn state_hash(&self) -> DeepTimeResult<ContentHash> {
        Ok(ContentHash::of_bytes(&serde_json::to_vec(self)?))
    }

    pub fn has_feature(&self, kind: &str, host: StableId) -> bool {
        self.feature_hosts
            .get(kind)
            .is_some_and(|v| v.binary_search(&host).is_ok())
    }

    pub fn mark_feature(&mut self, kind: &str, host: StableId) {
        let v = self.feature_hosts.entry(kind.to_string()).or_default();
        if let Err(pos) = v.binary_search(&host) {
            v.insert(pos, host);
        }
    }
}

/// Digest of any serializable stage output (state-hash ledger entries).
pub fn digest<T: Serialize>(value: &T) -> DeepTimeResult<ContentHash> {
    Ok(ContentHash::of_bytes(&serde_json::to_vec(value)?))
}
