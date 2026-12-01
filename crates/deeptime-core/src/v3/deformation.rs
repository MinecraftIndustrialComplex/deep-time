// SPDX-License-Identifier: MPL-2.0
//! Structural history exports.
//!
//! - Per-carrier deformation summaries of the chronological structural records (finite fold
//!   amplitude, vertical fault throw, number of deformation events), published as the
//!   `structure.*` planes.
//! - Dip domains over folded belts and intrusive contacts over plutons, emitted as anchored
//!   records in the evaluator's vocabulary (`deeptime-synth` `ANCHORED_KIND_DIP_DOMAIN` and
//!   `ANCHORED_KIND_INTRUSIVE_CONTACT`, payload contract in `deeptime-synth/src/v3/evaluator.rs`):
//!   a dip domain carries `dip_deg` in `[0, 89)` and `azimuth_deg` (dip direction from the
//!   record's `tangent_east` toward north); a contact carries the catalog key `material` and
//!   `top_depth_m` below the local solid surface.
//!
//! Every record is caused: a dip domain by a `structure.fold_belt_formed` event, a contact by a
//! `structure.pluton_emplaced` event, both positioned at the host and caused by the boundary
//! segment under it, so "why here?" resolves for every structural record.

use super::context::EngineContext;
use super::state::{CarrierStructure, CoupledState};
use deeptime_kernel::mesh::{cross3, dot3};
use deeptime_model::{
    AnchoredHeader, AnchoredKindId, CausalEvent, DeepTimeError, DeepTimeResult, MaterialCatalog,
    SimEra, StableId,
};
use deeptime_physics::structure::{DatedEvent, IntrusionShape, StructuralEvent};
use deeptime_physics::tectonics::BoundaryState;
use deeptime_runtime::{AnchoredPayload, AnchoredRecord};

/// Dip domain anchored kind (same id as `deeptime-synth` `ANCHORED_KIND_DIP_DOMAIN`).
pub const KIND_DIP_DOMAIN: AnchoredKindId = AnchoredKindId(0x0001_0002);
/// Intrusive contact anchored kind (same id as `deeptime-synth`
/// `ANCHORED_KIND_INTRUSIVE_CONTACT`).
pub const KIND_INTRUSIVE_CONTACT: AnchoredKindId = AnchoredKindId(0x0001_0003);

/// Event kind of a dip domain's formation.
pub const EVENT_FOLD_BELT: &str = "structure.fold_belt_formed";
/// Event kind of an intrusive contact's formation.
pub const EVENT_PLUTON: &str = "structure.pluton_emplaced";

/// The steepest fold of a structural history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoldSummary {
    pub id: StableId,
    pub time_s: f64,
    /// Finite amplitude after shortening (m).
    pub amplitude_m: f64,
    /// Wavelength after shortening (m).
    pub wavelength_m: f64,
    /// Mean limb dip of the sinusoidal fold, `atan(4 A / L)` (rad): the mean of `|dz/dx|`.
    pub mean_limb_dip_rad: f64,
}

/// Deformation recorded in one carrier's structural history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeformationSummary {
    /// Sum of finite fold amplitudes (m).
    pub fold_amplitude_m: f64,
    /// Sum of the vertical components of every fault's throw (m, magnitudes).
    pub fault_throw_m: f64,
    /// Folds, faults, tilts and diapirs.
    pub events: u32,
    pub steepest_fold: Option<FoldSummary>,
}

/// Compiles every fold and fault of `records` with the catalog's competence contrasts.
pub fn deformation_summary(
    materials: &MaterialCatalog,
    records: &[DatedEvent],
) -> DeepTimeResult<DeformationSummary> {
    let mut out = DeformationSummary::default();
    for r in records {
        match r.event {
            StructuralEvent::Fold(f) => {
                let g = f.compile(materials)?;
                out.fold_amplitude_m += g.amplitude_m;
                out.events += 1;
                let dip = (4.0 * g.amplitude_m / g.wavelength_m).atan();
                if out.steepest_fold.is_none_or(|s| dip > s.mean_limb_dip_rad) {
                    out.steepest_fold = Some(FoldSummary {
                        id: r.id,
                        time_s: r.time_s,
                        amplitude_m: g.amplitude_m,
                        wavelength_m: g.wavelength_m,
                        mean_limb_dip_rad: dip,
                    });
                }
            }
            StructuralEvent::Fault(f) => {
                out.fault_throw_m += f.compile()?.throw_vector_m()[2].abs();
                out.events += 1;
            }
            StructuralEvent::Tilt { .. } | StructuralEvent::Diapir { .. } => out.events += 1,
            _ => {}
        }
    }
    Ok(out)
}

/// Deformation summary of every cell's carrier (cell `c` is carrier `c` after reconciliation).
pub fn deformation_planes(
    ctx: &EngineContext,
    st: &CoupledState,
) -> DeepTimeResult<Vec<DeformationSummary>> {
    (0..ctx.n())
        .map(|c| {
            let host = st.carriers.stable_id[c];
            match st.structure.get(&host) {
                Some(rec) => deformation_summary(&ctx.materials, &rec.records),
                None => Err(DeepTimeError::invalid_config(format!(
                    "carrier {host} has no structural record"
                ))),
            }
        })
        .collect()
}

fn segment_cause(b: &BoundaryState, c: usize) -> Vec<StableId> {
    match b.segment_of_cell.get(c) {
        Some(&s) if s != BoundaryState::NO_SEGMENT => vec![b.segments[s as usize].id],
        _ => Vec::new(),
    }
}

fn record_id(seed: u64, stream: &str, key: u64) -> StableId {
    StableId::derive_u64(stream, seed, 0, key)
}

#[allow(clippy::too_many_arguments)]
fn structure_event(
    ctx: &EngineContext,
    kind: &str,
    key: u64,
    era: &SimEra,
    epoch: u64,
    t: f64,
    pos: [f64; 3],
    causes: Vec<StableId>,
    payload: serde_json::Value,
) -> CausalEvent {
    CausalEvent {
        stable_id: StableId::derive_u64(kind, ctx.params.seed(), epoch, key),
        kind: kind.to_string(),
        era: era.clone(),
        epoch,
        sim_time_s: t,
        pos_unit: Some(pos),
        causes,
        payload,
    }
}

/// Dip direction (rad, from the carrier's `tangent_east` toward north) toward thicker crust:
/// fold-thrust belts dip toward their hinterland. `None` where the crust is flat.
fn hinterland_azimuth(
    ctx: &EngineContext,
    st: &CoupledState,
    gradient: &[[f64; 2]],
    c: usize,
) -> Option<f64> {
    let g3 = ctx.mesh.tangent_to_3d(c, gradient[c]);
    let pos = st.carriers.pos_unit[c];
    let east = st.carriers.tangent_east[c];
    let north = cross3(pos, east);
    let (ge, gn) = (dot3(g3, east), dot3(g3, north));
    (ge != 0.0 || gn != 0.0).then(|| gn.atan2(ge))
}

/// Roof and floor depths of an intrusion below the current solid surface of its carrier (m).
/// `None` once erosion has removed the whole body.
fn intrusion_depths(
    rec: &CarrierStructure,
    centre_z_m: f64,
    half_height_m: f64,
) -> Option<(f64, f64)> {
    let floor = rec.top_z_m - (centre_z_m - half_height_m);
    if floor <= 0.0 {
        return None;
    }
    let roof = (rec.top_z_m - (centre_z_m + half_height_m)).max(0.0);
    Some((roof, floor))
}

/// Half extents (m, along strike, across, vertical) and shape name of an intrusion body.
fn body_extent(shape: &IntrusionShape) -> ([f64; 3], &'static str) {
    match *shape {
        IntrusionShape::Batholith { axes_m } => (axes_m, "batholith"),
        IntrusionShape::Pluton { axes_m } => (axes_m, "pluton"),
        IntrusionShape::DikeSwarm { half_extents_m, .. } => (half_extents_m, "dike_swarm"),
        IntrusionShape::Sill { half_extents_m } => (half_extents_m, "sill"),
        IntrusionShape::Laccolith { axes_m } => (axes_m, "laccolith"),
        IntrusionShape::LayeredMafic { axes_m } => (axes_m, "layered_mafic"),
        IntrusionShape::VolcanicNeck {
            radius_m,
            half_height_m,
        } => ([radius_m, radius_m, half_height_m], "volcanic_neck"),
    }
}

fn index_of(rows: &[AnchoredRecord]) -> std::collections::BTreeMap<StableId, usize> {
    rows.iter()
        .enumerate()
        .map(|(i, r)| (r.header.stable_id, i))
        .collect()
}

/// Emits and updates dip domains and intrusive contacts for every live carrier.
///
/// - A carrier whose history holds a fold gets one dip domain: `dip_deg` is the mean limb dip
///   of its steepest fold, `azimuth_deg` points toward thicker crust (the hinterland) when the
///   domain forms and then rotates with the carrier. Later folds update the dip.
/// - Every intrusion in a carrier's history gets one contact whose roof depth follows the
///   carrier's burial and exhumation; a contact whose whole body has been eroded ends.
///
/// Returns the formation events of new records.
pub fn structure_records(
    ctx: &EngineContext,
    st: &mut CoupledState,
    era: &SimEra,
    epoch: u64,
    t1: f64,
) -> DeepTimeResult<Vec<CausalEvent>> {
    let n = ctx.n();
    let seed = ctx.params.seed();
    let crust: Vec<f64> = (0..n)
        .map(|c| {
            let (s, f, m) = super::geo::thicknesses(&st.carriers, c);
            s + f + m
        })
        .collect();
    let gradient = ctx.grad.scalar_gradient(&crust)?;
    let spacing = ctx.mesh.cell_spacing_m(0);
    let mut events = Vec::new();
    let mut dips: Vec<AnchoredRecord> = st
        .anchored
        .tables
        .remove(&KIND_DIP_DOMAIN)
        .unwrap_or_default();
    let mut contacts: Vec<AnchoredRecord> = st
        .anchored
        .tables
        .remove(&KIND_INTRUSIVE_CONTACT)
        .unwrap_or_default();
    let mut dip_index = index_of(&dips);
    let mut contact_index = index_of(&contacts);
    for c in 0..n {
        let host = st.carriers.stable_id[c];
        let Some(rec) = st.structure.get(&host) else {
            continue;
        };
        let summary = deformation_summary(&ctx.materials, &rec.records)?;
        let pos = st.carriers.pos_unit[c];
        let east = st.carriers.tangent_east[c];
        // ---- Dip domain.
        if let Some(fold) = summary.steepest_fold {
            let dip_deg = fold.mean_limb_dip_rad.to_degrees();
            if !(0.0..89.0).contains(&dip_deg) {
                return Err(DeepTimeError::numerical_divergence(
                    "structure.dip_domain",
                    epoch,
                    format!("carrier {host}: mean limb dip {dip_deg} deg outside [0, 89)"),
                ));
            }
            let id = record_id(seed, "core.v3.dip_domain", host.0);
            let metrics = serde_json::json!({
                "dip_deg": dip_deg,
                "fold_amplitude_m": summary.fold_amplitude_m,
                "fold_wavelength_m": fold.wavelength_m,
                "steepest_fold_amplitude_m": fold.amplitude_m,
                "fault_throw_m": summary.fault_throw_m,
                "deformation_events": summary.events,
            });
            match dip_index.get(&id).copied() {
                Some(i) => {
                    if let AnchoredPayload::Json(serde_json::Value::Object(map)) =
                        &mut dips[i].payload
                        && let serde_json::Value::Object(m) = metrics
                    {
                        map.extend(m);
                    }
                }
                None => {
                    let azimuth = hinterland_azimuth(ctx, st, &gradient, c);
                    let ev = structure_event(
                        ctx,
                        EVENT_FOLD_BELT,
                        host.0,
                        era,
                        epoch,
                        t1,
                        pos,
                        segment_cause(&st.tectonics.boundaries, c),
                        serde_json::json!({
                            "host": host.0,
                            "fold_amplitude_m": fold.amplitude_m,
                            "fold_wavelength_m": fold.wavelength_m,
                        }),
                    );
                    let mut payload = metrics;
                    if let serde_json::Value::Object(map) = &mut payload {
                        // A flat crust gives no hinterland: the domain then dips east of its
                        // own frame, which only fixes a convention for a symmetric fold train.
                        map.insert(
                            "azimuth_deg".into(),
                            azimuth.unwrap_or(0.0).to_degrees().rem_euclid(360.0).into(),
                        );
                        map.insert(
                            "dip_direction_from".into(),
                            if azimuth.is_some() {
                                "hinterland".into()
                            } else {
                                "flat_crust".into()
                            },
                        );
                        map.insert("formation_event".into(), ev.stable_id.0.into());
                        map.insert("structural_record".into(), fold.id.0.into());
                    }
                    dips.push(AnchoredRecord {
                        header: AnchoredHeader {
                            stable_id: id,
                            kind_id: KIND_DIP_DOMAIN,
                            pos_unit: pos,
                            tangent_east: east,
                            birth_time_s: t1,
                            death_time_s: None,
                            footprint_radius_m: 0.5 * spacing,
                            host_carrier_id: host,
                            era: era.clone(),
                        },
                        payload: AnchoredPayload::Json(payload),
                    });
                    dip_index.insert(id, dips.len() - 1);
                    events.push(ev);
                }
            }
        }
        // ---- Intrusive contacts.
        for r in &rec.records {
            let StructuralEvent::Intrusion(intr) = &r.event else {
                continue;
            };
            let id = record_id(seed, "core.v3.intrusive_contact", r.id.0);
            let (axes, shape) = body_extent(&intr.shape);
            let depths = intrusion_depths(rec, intr.frame.centre_m[2], axes[2]);
            match contact_index.get(&id).copied() {
                Some(i) => {
                    let row = &mut contacts[i];
                    if row.header.death_time_s.is_some() {
                        continue;
                    }
                    match depths {
                        Some((roof, floor)) => {
                            if let AnchoredPayload::Json(serde_json::Value::Object(map)) =
                                &mut row.payload
                            {
                                map.insert("top_depth_m".into(), roof.into());
                                map.insert("bottom_depth_m".into(), floor.into());
                                map.insert("exposed".into(), (roof == 0.0).into());
                            }
                        }
                        None => row.header.death_time_s = Some(t1.max(row.header.birth_time_s)),
                    }
                }
                None => {
                    let Some((roof, floor)) = depths else {
                        continue;
                    };
                    let material = &ctx.materials.get(intr.material)?.key;
                    let ev = structure_event(
                        ctx,
                        EVENT_PLUTON,
                        r.id.0,
                        era,
                        epoch,
                        t1,
                        pos,
                        segment_cause(&st.tectonics.boundaries, c),
                        serde_json::json!({
                            "host": host.0,
                            "material": material,
                            "shape": shape,
                        }),
                    );
                    contacts.push(AnchoredRecord {
                        header: AnchoredHeader {
                            stable_id: id,
                            kind_id: KIND_INTRUSIVE_CONTACT,
                            pos_unit: pos,
                            tangent_east: east,
                            birth_time_s: r.time_s.min(t1),
                            death_time_s: None,
                            footprint_radius_m: axes[0].max(axes[1]).max(1.0),
                            host_carrier_id: host,
                            era: era.clone(),
                        },
                        payload: AnchoredPayload::Json(serde_json::json!({
                            "material": material,
                            "top_depth_m": roof,
                            "bottom_depth_m": floor,
                            "exposed": roof == 0.0,
                            "shape": shape,
                            "axes_m": axes,
                            "aureole_half_width_m": intr.thermal.half_width_m,
                            "magma_k": intr.thermal.magma_k,
                            "structural_record": r.id.0,
                            "formation_event": ev.stable_id.0,
                        })),
                    });
                    contact_index.insert(id, contacts.len() - 1);
                    events.push(ev);
                }
            }
        }
    }
    if !dips.is_empty() {
        st.anchored.tables.insert(KIND_DIP_DOMAIN, dips);
    }
    if !contacts.is_empty() {
        st.anchored.tables.insert(KIND_INTRUSIVE_CONTACT, contacts);
    }
    Ok(events)
}
