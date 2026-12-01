// SPDX-License-Identifier: MPL-2.0
//! Geological read endpoints merged from the v1 viewer (decisions in
//! `docs/reviews/v1-viewer-merge-and-backend-gaps.md`): the causal event log, every anchored
//! record (deposits, landforms, wonders), a great-circle cross-section through the strata and
//! interior, and the rock at a depth below the surface.
//!
//! Everything here reads one immutable snapshot (`ReadModel`) in true physical units. Unlike
//! the probe and the slice, nothing goes through a block realization, so a section or a depth
//! map describes the simulated planet itself, not one game projection of it.

use super::*;
use deeptime_model::AnchoredHeader;
use deeptime_physics::minerals::census::{DepositCensus, EVENT_DEPOSIT_CENSUS, KindCensus};

/// Anchored kind of engine mineral bodies (`deeptime_core::v3::export::KIND_ORE_DEPOSIT`).
const KIND_MINERAL_BODY: AnchoredKindId = deeptime_core::v3::export::KIND_ORE_DEPOSIT;

/// Default number of samples of a cross-section when the query omits `n`.
pub const DEFAULT_SECTION_SAMPLES: u32 = 256;
/// Largest `n` of the section parameter domain `2..=MAX_SECTION_SAMPLES` (v1 drew up to 2,048
/// columns per section; the domain is documented in the schema like every other parameter).
pub const MAX_SECTION_SAMPLES: u32 = 2048;

/// Payload keys whose integer values are `StableId`s of events, formations or other records.
/// They are republished as hex strings in `links`, because a JavaScript number cannot hold a
/// 64-bit id exactly.
pub const LINK_ROLES: &[&str] = &[
    "formation_event",
    "source_event",
    "energy_driver",
    "energy_event",
    "pathway_structure",
    "trap_formation",
    "parent_deposit_id",
    "host_formation_id",
];

/// Name and family of every anchored record kind the v3 producers emit. Families group the
/// v1 viewer's deposit and wonder pins: `mineral`, `landform`, `wonder` and `structure`.
pub fn anchored_kind(kind: AnchoredKindId) -> (String, &'static str) {
    use deeptime_core::v3::export::{
        KIND_CANYON, KIND_FJORD, KIND_ORE_DEPOSIT, KIND_SALT_FLAT, KIND_SCABLAND, KIND_TEPUI,
        KIND_TRAVERTINE, KIND_WATERFALL,
    };
    use deeptime_physics::landforms::common::{
        KIND_CENOTE, KIND_DUNE_ERG, KIND_GRANITE_DOME, KIND_IMPACT_CRATER, KIND_KARST_FIELD,
        KIND_PILLAR_FIELD, KIND_REEF_COMPLEX, KIND_VOLCANO,
    };
    let table: [(AnchoredKindId, &str, &'static str); 19] = [
        (ANCHORED_KIND_ORE_DEPOSIT, "ore_deposit", "mineral"),
        (ANCHORED_KIND_DIP_DOMAIN, "dip_domain", "structure"),
        (
            ANCHORED_KIND_INTRUSIVE_CONTACT,
            "intrusive_contact",
            "structure",
        ),
        (KIND_ORE_DEPOSIT, "mineral_body", "mineral"),
        (KIND_VOLCANO, "volcano", "landform"),
        (KIND_IMPACT_CRATER, "impact_crater", "landform"),
        (KIND_KARST_FIELD, "karst_field", "landform"),
        (KIND_CENOTE, "cenote", "landform"),
        (KIND_REEF_COMPLEX, "reef_complex", "landform"),
        (KIND_GRANITE_DOME, "granite_dome", "landform"),
        (KIND_PILLAR_FIELD, "pillar_field", "landform"),
        (KIND_DUNE_ERG, "dune_erg", "landform"),
        (KIND_CANYON, "canyon", "wonder"),
        (KIND_WATERFALL, "waterfall", "wonder"),
        (KIND_FJORD, "fjord", "wonder"),
        (KIND_SALT_FLAT, "salt_flat", "wonder"),
        (KIND_SCABLAND, "scabland", "wonder"),
        (KIND_TRAVERTINE, "travertine", "wonder"),
        (KIND_TEPUI, "tepui", "wonder"),
    ];
    match table.iter().find(|(k, _, _)| *k == kind) {
        Some((_, name, family)) => ((*name).to_string(), family),
        None => (format!("kind_0x{:08x}", kind.0), "other"),
    }
}

api_struct! {
    /// One causal event of a snapshot's log.
    pub struct EventRecordDto {
        pub stable_id: String,
        pub kind: String,
        /// First dot-separated segment of `kind` (`tectonics`, `mantle`, `landforms`, ...).
        pub domain: String,
        pub era: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        /// Geodetic position of the event, `null` for planet-wide events.
        pub lat_deg: Option<f64>,
        pub lon_deg: Option<f64>,
        /// Causes: ids of earlier events or of anchored records.
        pub causes: Vec<String>,
        /// Events of this snapshot that list this event among their causes.
        pub effects: Vec<String>,
        pub payload: Value,
    }
}

api_struct! {
    pub struct EventKindCount {
        pub kind: String,
        pub domain: String,
        pub count: u64,
    }
}

api_struct! {
    /// The whole causal event log of one snapshot, ordered by epoch, time and id.
    pub struct EventsResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub event_count: usize,
        pub kinds: Vec<EventKindCount>,
        pub events: Vec<EventRecordDto>,
    }
}

api_struct! {
    /// A `StableId` named in an anchored payload (see `LINK_ROLES`), as hex.
    pub struct AnchoredLinkDto {
        pub role: String,
        pub stable_id: String,
    }
}

api_struct! {
    /// One anchored record (deposit, landform, wonder or structure) at the snapshot time.
    pub struct AnchoredRecordDto {
        pub stable_id: String,
        pub kind_id: u32,
        pub kind: String,
        /// `mineral`, `landform`, `wonder`, `structure` or `other`.
        pub family: String,
        /// `"alive"`, `"tombstoned"` or `"unborn"` at the snapshot time.
        pub status: String,
        pub lat_deg: f64,
        pub lon_deg: f64,
        pub pos_unit: [f64; 3],
        /// Plane cell (see `CELL_ORDER`) under the record.
        pub cell: u32,
        pub birth_time_s: f64,
        pub death_time_s: Option<f64>,
        pub footprint_radius_m: f64,
        pub host_carrier_id: String,
        pub era: String,
        pub links: Vec<AnchoredLinkDto>,
        pub payload: Value,
    }
}

api_struct! {
    pub struct AnchoredResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub counts: Vec<AnchoredCount>,
        pub records: Vec<AnchoredRecordDto>,
    }
}

api_struct! {
    /// One surviving strata unit of a section column, top down.
    pub struct SectionUnitDto {
        pub material_id: u16,
        pub formation_id: String,
        /// Depth of the unit top below the local solid surface (m).
        pub top_depth_m: f64,
        /// Remaining (un-eroded) thickness (m).
        pub thickness_m: f64,
        pub deposited_thickness_m: f64,
        pub birth_time_s: f64,
        /// Simultaneous pressure and temperature recorded at a metamorphic facies transition.
        pub peak_p_pa: Option<f64>,
        pub peak_t_k: Option<f64>,
        pub thermal_maturity: f64,
    }
}

api_struct! {
    /// One sampled column of a cross-section.
    pub struct SectionColumnDto {
        /// Great-circle distance from point A (m).
        pub distance_m: f64,
        pub lat_deg: f64,
        pub lon_deg: f64,
        pub cell: u32,
        /// Solid surface relative to sea level (m) from `surface.elevation_m`; `null` when the
        /// snapshot does not store it.
        pub elevation_m: Option<f64>,
        pub lake_depth_m: Option<f64>,
        pub ice_thickness_m: Option<f64>,
        /// `tectonics.boundary_class` code under the column, `null` when not stored.
        pub boundary_class: Option<u32>,
        /// Interior interfaces, depth below the local solid surface (m).
        pub moho_depth_m: f64,
        pub lab_depth_m: f64,
        pub cmb_depth_m: f64,
        pub icb_depth_m: f64,
        pub heat_flow_w_m2: f64,
        pub units: Vec<SectionUnitDto>,
    }
}

api_struct! {
    /// An anchored record within reach of the section line.
    pub struct SectionFeatureDto {
        pub stable_id: String,
        pub kind: String,
        pub family: String,
        pub status: String,
        /// Distance along the line of the record's closest point (m).
        pub distance_m: f64,
        /// Great-circle distance of the record from the line (m).
        pub off_line_m: f64,
        /// Depth range below the solid surface of the record's own cell (m): a mineral body's
        /// `top_depth_m` / `bottom_depth_m` when its payload carries them, else its lens from
        /// the host formation, offset and thickness; an intrusive contact's roof and floor;
        /// `null` for other kinds.
        pub top_depth_m: Option<f64>,
        pub bottom_depth_m: Option<f64>,
        /// Mineral bodies: the payload's `primary_commodity` (catalog key, e.g. `c:copper`).
        pub primary_commodity: Option<String>,
        /// Dip domains: apparent dip of the bedding in the section plane (deg, positive when it
        /// deepens toward B).
        pub apparent_dip_deg: Option<f64>,
        /// The record's 3D body cut by the section plane: a mineral body with a `body` (the
        /// whole body, then its zones in payload order) or an intrusive contact (its aureole,
        /// then the pluton). Empty for other kinds and for lens-only payloads.
        pub zones: Vec<SectionZoneDto>,
    }
}

api_struct! {
    /// Geological cross-section along the shorter great-circle arc from A to B.
    pub struct SectionResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub radius_m: f64,
        pub face_res: u32,
        pub lat0_deg: f64,
        pub lon0_deg: f64,
        pub lat1_deg: f64,
        pub lon1_deg: f64,
        pub length_m: f64,
        pub n: u32,
        /// Catalog materials named by the units, by id.
        pub materials: Vec<MaterialSummary>,
        pub columns: Vec<SectionColumnDto>,
        /// Records whose footprint, or half a plane cell, reaches the line.
        pub features: Vec<SectionFeatureDto>,
    }
}

api_struct! {
    pub struct RockClassDto {
        /// Catalog material id, or a reserved DTVA code (`basement`, `mantle`, `outer_core`,
        /// `inner_core`) below the described stack.
        pub code: u16,
        pub key: String,
        pub family: String,
        pub cells: u64,
    }
}

api_struct! {
    /// Rock at `depth_m` below the local solid surface in every plane cell (see `CELL_ORDER`).
    pub struct RockAtDepthResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub depth_m: f64,
        pub face_res: u32,
        pub cell_count: usize,
        pub cell_order: String,
        pub classes: Vec<RockClassDto>,
        pub values: Vec<u16>,
    }
}

/// Domain of an event kind: its first dot-separated segment.
fn domain(kind: &str) -> String {
    kind.split('.').next().unwrap_or(kind).to_string()
}

fn lat_lon_of(p: [f64; 3]) -> Option<(f64, f64)> {
    unit(p).map(lat_lon_deg)
}

pub(super) fn events(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<EventsResponse> {
    q.only(&[])?;
    let m = svc.snapshot(run_id, epoch)?;
    let mut effects: BTreeMap<StableId, Vec<StableId>> = BTreeMap::new();
    for ev in &m.events {
        for c in &ev.causes {
            effects.entry(*c).or_default().push(ev.stable_id);
        }
    }
    let mut order: Vec<&deeptime_model::CausalEvent> = m.events.iter().collect();
    order.sort_by(|a, b| {
        a.epoch
            .cmp(&b.epoch)
            .then(a.sim_time_s.total_cmp(&b.sim_time_s))
            .then(a.stable_id.cmp(&b.stable_id))
    });
    let mut kinds: BTreeMap<&str, u64> = BTreeMap::new();
    let mut events = Vec::with_capacity(order.len());
    for ev in order {
        if ev.epoch > m.epoch {
            return Err(DeepTimeError::corrupt_archive(format!(
                "snapshot of epoch {} holds event {} from later epoch {}",
                m.epoch,
                sid(ev.stable_id),
                ev.epoch
            ))
            .into());
        }
        *kinds.entry(ev.kind.as_str()).or_default() += 1;
        let ll = ev.pos_unit.and_then(lat_lon_of);
        let mut fx: Vec<String> = effects
            .get(&ev.stable_id)
            .map(|v| v.iter().map(|id| sid(*id)).collect())
            .unwrap_or_default();
        fx.sort();
        fx.dedup();
        events.push(EventRecordDto {
            stable_id: sid(ev.stable_id),
            kind: ev.kind.clone(),
            domain: domain(&ev.kind),
            era: ev.era.slug().to_string(),
            epoch: ev.epoch,
            sim_time_s: ev.sim_time_s,
            lat_deg: ll.map(|x| x.0),
            lon_deg: ll.map(|x| x.1),
            causes: ev.causes.iter().map(|c| sid(*c)).collect(),
            effects: fx,
            payload: ev.payload.clone(),
        });
    }
    Ok(EventsResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        event_count: events.len(),
        kinds: kinds
            .into_iter()
            .map(|(k, count)| EventKindCount {
                kind: k.to_string(),
                domain: domain(k),
                count,
            })
            .collect(),
        events,
    })
}

/// Every `LINK_ROLES` key in a payload (nested objects included) whose value is a non-zero
/// unsigned integer, in document order.
pub fn payload_links(payload: &Value) -> Vec<AnchoredLinkDto> {
    fn walk(v: &Value, out: &mut Vec<AnchoredLinkDto>) {
        match v {
            Value::Object(map) => {
                for (k, x) in map {
                    if LINK_ROLES.contains(&k.as_str())
                        && let Some(id) = x.as_u64()
                        && id != 0
                    {
                        out.push(AnchoredLinkDto {
                            role: k.clone(),
                            stable_id: sid(StableId(id)),
                        });
                    } else {
                        walk(x, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(payload, &mut out);
    out
}

pub(super) fn anchored_counts(m: &ReadModel) -> Vec<AnchoredCount> {
    let mut counts: BTreeMap<AnchoredKindId, AnchoredCount> = BTreeMap::new();
    for h in &m.anchored_headers {
        let c = counts.entry(h.kind_id).or_insert_with(|| AnchoredCount {
            kind_id: h.kind_id.0,
            kind: kind_name(h.kind_id),
            alive: 0,
            tombstoned: 0,
            unborn: 0,
        });
        match life_status(h.birth_time_s, h.death_time_s, m.sim_time_s) {
            "unborn" => c.unborn += 1,
            "tombstoned" => c.tombstoned += 1,
            _ => c.alive += 1,
        }
    }
    counts.into_values().collect()
}

pub(super) fn anchored(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<AnchoredResponse> {
    q.only(&[])?;
    let m = svc.snapshot(run_id, epoch)?;
    let records = m
        .anchored_headers
        .iter()
        .map(|h| {
            let dir = unit(h.pos_unit).ok_or_else(|| {
                DeepTimeError::corrupt_archive(format!(
                    "anchored record {} has a zero or non-finite position",
                    sid(h.stable_id)
                ))
            })?;
            let (lat_deg, lon_deg) = lat_lon_deg(dir);
            let (kind, family) = anchored_kind(h.kind_id);
            let payload = m
                .anchored_payloads
                .get(&h.stable_id)
                .cloned()
                .unwrap_or(Value::Null);
            Ok(AnchoredRecordDto {
                stable_id: sid(h.stable_id),
                kind_id: h.kind_id.0,
                kind,
                family: family.to_string(),
                status: life_status(h.birth_time_s, h.death_time_s, m.sim_time_s).to_string(),
                lat_deg,
                lon_deg,
                pos_unit: dir,
                cell: plane_cell(m.face_res, dir),
                birth_time_s: h.birth_time_s,
                death_time_s: h.death_time_s,
                footprint_radius_m: h.footprint_radius_m,
                host_carrier_id: sid(h.host_carrier_id),
                era: h.era.slug().to_string(),
                links: payload_links(&payload),
                payload,
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(AnchoredResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        counts: anchored_counts(&m),
        records,
    })
}

/// Stored plane `name` as `f64` per cell, when the snapshot stores it on its own grid.
fn stored_plane(m: &ReadModel, name: &str) -> Option<Vec<f64>> {
    let desc = m.field_catalog.get_by_name(name).ok()?;
    let p = m.fields.get(&desc.id)?;
    let cells = m.cell_count();
    (p.face_res == m.face_res && p.buffer.len() == cells)
        .then(|| (0..cells).map(|i| raw_f64(&p.buffer, i)).collect())
}

fn finite(v: Option<&Vec<f64>>, cell: usize) -> Option<f64> {
    v.and_then(|p| p.get(cell).copied())
        .filter(|x| x.is_finite())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dir_of(lat_deg: f64, lon_deg: f64) -> [f64; 3] {
    let (lat, lon) = (lat_deg.to_radians(), lon_deg.to_radians());
    [lat.cos() * lon.sin(), lat.sin(), lat.cos() * lon.cos()]
}

fn geo_param(q: &Query, lat: &str, lon: &str) -> ApiResult<(f64, f64)> {
    let la: f64 = q.req(lat)?;
    let lo: f64 = q.req(lon)?;
    if !la.is_finite() || !(-90.0..=90.0).contains(&la) || !lo.is_finite() {
        return Err(ApiError::bad_request(format!(
            "{lat} must be finite in -90..90 and {lon} must be finite"
        )));
    }
    Ok((la, lo))
}

/// Surviving strata of a cell, top down, as section units.
fn units_of(m: &ReadModel, cell: usize) -> Vec<SectionUnitDto> {
    let Some(stack) = m.strata.get(cell) else {
        return Vec::new();
    };
    let limit = stack.truncation_index.min(stack.units.len());
    let mut top = 0.0;
    let mut out = Vec::new();
    for u in stack.units[..limit].iter().rev() {
        let t = f64::from(u.remaining_thickness_m);
        if t <= 0.0 {
            continue;
        }
        out.push(SectionUnitDto {
            material_id: u.material_id.0,
            formation_id: sid(u.formation_id),
            top_depth_m: top,
            thickness_m: t,
            deposited_thickness_m: f64::from(u.deposited_thickness_m),
            birth_time_s: u.birth_time_s,
            peak_p_pa: u.attained_pt.map(|(p, _)| f64::from(p)),
            peak_t_k: u.attained_pt.map(|(_, t)| f64::from(t)),
            thermal_maturity: f64::from(u.thermal_maturity),
        });
        top += t;
    }
    out
}

/// Depth range (top, bottom) below the solid surface of a mineral lens described by its payload
/// (`host_formation_id`, `offset_m` from the host unit base, `thickness_m`) in `cell`'s stack.
fn lens_depths(m: &ReadModel, cell: usize, payload: &Value) -> Option<(f64, f64)> {
    let host = StableId(payload.get("host_formation_id")?.as_u64()?);
    let offset = payload.get("offset_m")?.as_f64()?;
    let thickness = payload.get("thickness_m")?.as_f64()?;
    let stack = m.strata.get(cell)?;
    let limit = stack.truncation_index.min(stack.units.len());
    let mut top = 0.0;
    for u in stack.units[..limit].iter().rev() {
        let t = f64::from(u.remaining_thickness_m);
        if u.formation_id == host {
            let base = top + t;
            let lens_top = (base - offset - thickness).max(top);
            return Some((lens_top, (base - offset).max(lens_top)));
        }
        top += t.max(0.0);
    }
    None
}

pub(super) fn section(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<SectionResponse> {
    q.only(&["lat0", "lon0", "lat1", "lon1", "n"])?;
    let (lat0, lon0) = geo_param(q, "lat0", "lon0")?;
    let (lat1, lon1) = geo_param(q, "lat1", "lon1")?;
    let n: u32 = q.opt("n")?.unwrap_or(DEFAULT_SECTION_SAMPLES);
    if !(2..=MAX_SECTION_SAMPLES).contains(&n) {
        return Err(ApiError::bad_request(format!(
            "n={n} is outside its domain 2..={MAX_SECTION_SAMPLES}"
        )));
    }
    let a = dir_of(lat0, lon0);
    let b = dir_of(lat1, lon1);
    let axis = cross(a, b);
    let sin = dot(axis, axis).sqrt();
    let cos = dot(a, b);
    if sin < 1e-9 {
        return Err(ApiError::bad_request(if cos > 0.0 {
            "A and B coincide: a section needs two distinct points"
        } else {
            "A and B are antipodal: the great circle between them is not unique"
        }));
    }
    let m = svc.snapshot(run_id, epoch)?;
    let r = m.body_params.radius_m;
    let angle = sin.atan2(cos);
    let normal = [axis[0] / sin, axis[1] / sin, axis[2] / sin];
    let elev = stored_plane(&m, "surface.elevation_m");
    let lake = stored_plane(&m, "hydrology.lake_depth_m");
    let ice = stored_plane(&m, "hydrology.ice_thickness_m");
    let boundary = stored_plane(&m, "tectonics.boundary_class");
    let mut used: BTreeSet<u16> = BTreeSet::new();
    let mut columns = Vec::with_capacity(n as usize);
    for k in 0..n {
        let t = f64::from(k) / f64::from(n - 1);
        // Spherical linear interpolation along the arc.
        let (sa, sb) = (((1.0 - t) * angle).sin() / sin, (t * angle).sin() / sin);
        let d = [
            sa * a[0] + sb * b[0],
            sa * a[1] + sb * b[1],
            sa * a[2] + sb * b[2],
        ];
        let d = unit(d).unwrap_or(a);
        let cell = plane_cell(m.face_res, d);
        let ci = cell as usize;
        let (lat_deg, lon_deg) = lat_lon_deg(d);
        let interior = m.interior.get(ci).copied().ok_or_else(|| {
            DeepTimeError::corrupt_archive(format!("snapshot has no interior profile for {cell}"))
        })?;
        let units = units_of(&m, ci);
        used.extend(units.iter().map(|u| u.material_id));
        columns.push(SectionColumnDto {
            distance_m: t * angle * r,
            lat_deg,
            lon_deg,
            cell,
            elevation_m: finite(elev.as_ref(), ci),
            lake_depth_m: finite(lake.as_ref(), ci),
            ice_thickness_m: finite(ice.as_ref(), ci),
            boundary_class: finite(boundary.as_ref(), ci).map(|x| x as u32),
            moho_depth_m: f64::from(interior.moho_depth_m),
            lab_depth_m: f64::from(interior.lab_depth_m),
            cmb_depth_m: f64::from(interior.cmb_depth_m),
            icb_depth_m: f64::from(interior.icb_depth_m),
            heat_flow_w_m2: f64::from(interior.surface_heat_flow_w_m2),
            units,
        });
    }
    // Half the angular size of a plane cell, so a point feature in a sampled cell is shown.
    let half_cell_m = 0.5 * (std::f64::consts::FRAC_PI_2 / f64::from(m.face_res)) * r;
    let mut features = Vec::new();
    for h in &m.anchored_headers {
        let status = life_status(h.birth_time_s, h.death_time_s, m.sim_time_s);
        if status == "unborn" {
            continue;
        }
        let Some(p) = unit(h.pos_unit) else { continue };
        let off = dot(p, normal).clamp(-1.0, 1.0);
        let off_line_m = off.asin().abs() * r;
        // Projection onto the circle's plane, then its angle from A along the arc.
        let proj = [
            p[0] - off * normal[0],
            p[1] - off * normal[1],
            p[2] - off * normal[2],
        ];
        let Some(proj) = unit(proj) else { continue };
        let along = dot(cross(a, proj), normal).atan2(dot(a, proj));
        if off_line_m > h.footprint_radius_m.max(half_cell_m) || along < 0.0 || along > angle {
            continue;
        }
        let (kind, family) = anchored_kind(h.kind_id);
        let payload = m.anchored_payloads.get(&h.stable_id);
        let explicit = payload.and_then(|pl| {
            Some((
                opt_num(Some(pl), "top_depth_m")?,
                opt_num(Some(pl), "bottom_depth_m")?,
            ))
        });
        let depths = explicit.or_else(|| {
            payload.and_then(|pl| lens_depths(&m, plane_cell(m.face_res, p) as usize, pl))
        });
        let frame = CutFrame {
            t: unit(cross(normal, proj)).unwrap_or(normal),
            up: p,
            normal,
            off_m: off.asin() * r,
            along_m: along * r,
        };
        let (zones, apparent_dip_deg) = match (h.kind_id, payload) {
            (KIND_MINERAL_BODY, Some(pl)) => (mineral_zones(h, pl, &frame), None),
            (ANCHORED_KIND_INTRUSIVE_CONTACT, Some(pl)) => (contact_zones(h, pl, &frame), None),
            (ANCHORED_KIND_DIP_DOMAIN, Some(pl)) => (Vec::new(), apparent_dip_deg(h, pl, &frame)),
            _ => (Vec::new(), None),
        };
        features.push(SectionFeatureDto {
            stable_id: sid(h.stable_id),
            kind,
            family: family.to_string(),
            status: status.to_string(),
            distance_m: along * r,
            off_line_m,
            top_depth_m: depths.map(|x| x.0),
            bottom_depth_m: depths.map(|x| x.1),
            primary_commodity: if h.kind_id == KIND_MINERAL_BODY {
                opt_str(payload, "primary_commodity")
            } else {
                None
            },
            apparent_dip_deg,
            zones,
        });
    }
    features.sort_by(|x, y| {
        x.distance_m
            .total_cmp(&y.distance_m)
            .then(x.stable_id.cmp(&y.stable_id))
    });
    let materials = used
        .into_iter()
        .map(|id| material(&m, MaterialId(id)))
        .collect::<DeepTimeResult<Vec<_>>>()?;
    Ok(SectionResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        radius_m: r,
        face_res: m.face_res,
        lat0_deg: lat0,
        lon0_deg: lon0,
        lat1_deg: lat1,
        lon1_deg: lon1,
        length_m: angle * r,
        n,
        materials,
        columns,
        features,
    })
}

/// Rock code at `depth_m` below the solid surface of `cell`: the surviving strata unit's
/// material, then crystalline basement down to the Moho, then the interior layer.
fn rock_code(m: &ReadModel, cell: usize, depth_m: f64) -> u16 {
    if let Some(stack) = m.strata.get(cell) {
        let limit = stack.truncation_index.min(stack.units.len());
        let mut top = 0.0;
        for u in stack.units[..limit].iter().rev() {
            let t = f64::from(u.remaining_thickness_m);
            if t <= 0.0 {
                continue;
            }
            if depth_m < top + t {
                return u.material_id.0;
            }
            top += t;
        }
    }
    let Some(interior) = m.interior.get(cell) else {
        return wire::WIRE_BASEMENT;
    };
    match interior
        .sample_at_depth(depth_m, m.body_params.radius_m)
        .layer
    {
        InteriorLayerKind::Crust => wire::WIRE_BASEMENT,
        InteriorLayerKind::LithosphericMantle | InteriorLayerKind::AsthenosphericMantle => {
            wire::WIRE_MANTLE
        }
        InteriorLayerKind::OuterCoreLiquid => wire::WIRE_OUTER_CORE,
        InteriorLayerKind::InnerCoreSolid => wire::WIRE_INNER_CORE,
    }
}

pub(super) fn rock_at_depth(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<RockAtDepthResponse> {
    q.only(&["depth_m"])?;
    let depth_m: f64 = q.req("depth_m")?;
    if !depth_m.is_finite() || depth_m < 0.0 {
        return Err(ApiError::bad_request("depth_m must be finite and >= 0"));
    }
    let m = svc.snapshot(run_id, epoch)?;
    if m.strata.len() != m.cell_count() || m.interior.len() != m.cell_count() {
        return Err(DeepTimeError::corrupt_archive(format!(
            "snapshot has {} strata stacks and {} interior profiles for {} cells",
            m.strata.len(),
            m.interior.len(),
            m.cell_count()
        ))
        .into());
    }
    let values: Vec<u16> = (0..m.cell_count())
        .map(|c| rock_code(&m, c, depth_m))
        .collect();
    let mut counts: BTreeMap<u16, u64> = BTreeMap::new();
    for v in &values {
        *counts.entry(*v).or_default() += 1;
    }
    let classes = counts
        .into_iter()
        .map(|(code, cells)| {
            if let Some((_, name, _)) = wire::RESERVED_CODES.iter().find(|(c, _, _)| *c == code) {
                Ok(RockClassDto {
                    code,
                    key: (*name).to_string(),
                    family: "interior".to_string(),
                    cells,
                })
            } else {
                let s = material(&m, MaterialId(code))?;
                Ok(RockClassDto {
                    code,
                    key: s.key,
                    family: s.family,
                    cells,
                })
            }
        })
        .collect::<DeepTimeResult<Vec<_>>>()?;
    Ok(RockAtDepthResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        depth_m,
        face_res: m.face_res,
        cell_count: m.cell_count(),
        cell_order: CELL_ORDER.to_string(),
        classes,
        values,
    })
}

// ---------------------------------------------------------------------------------------------
// Deposit census (gap 2.4)
// ---------------------------------------------------------------------------------------------

api_struct! {
    /// Census of one deposit kind, or of all kinds (`kind = "total"`), read from one
    /// `mineral.deposit_census` event (`deeptime_minerals::census::KindCensus`). Tonnages are
    /// contained primary commodity in tonnes.
    pub struct CensusKindDto {
        /// Deposit kind (`DepositKind` snake case) or `total`.
        pub kind: String,
        /// Records born up to the census time.
        pub formed: u64,
        pub formed_this_epoch: u64,
        pub alive: u64,
        /// Alive with the top of the body at the surface.
        pub exposed: u64,
        /// Alive with the top of the body below the surface.
        pub buried: u64,
        pub eroded: u64,
        pub host_removed: u64,
        pub subducted: u64,
        pub consumed: u64,
        /// Ended without a recorded fate (records written before fates existed).
        pub ended_unrecorded: u64,
        /// Records with a parent body (placers, supergene blankets, gossans).
        pub children: u64,
        /// Cells where the kind's mineral system was evaluated in the census epoch.
        pub permissive_cells: u64,
        pub original_t: f64,
        /// Contained primary commodity of the alive records (t).
        pub remaining_t: f64,
        /// Mean mineral-system favourability of the alive records with a scorecard.
        pub mean_favourability: f64,
    }
}

api_struct! {
    /// Planet totals of one census event, for the census history chart.
    pub struct CensusPointDto {
        pub epoch: u64,
        pub sim_time_s: f64,
        pub formed: u64,
        pub alive: u64,
        pub remaining_t: f64,
    }
}

api_struct! {
    /// Per-type deposit census (v1 `report.js` deposits table): the latest
    /// `mineral.deposit_census` event at or before the snapshot epoch, and the planet totals of
    /// every census event in the log. `census_event` is `null` (and `kinds` empty) when the log
    /// holds no census, e.g. a planet whose crust runs no silicate mineral systems.
    pub struct CensusResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub census_event: Option<String>,
        pub census_epoch: Option<u64>,
        /// Every deposit kind of the census (including kinds with no record), in kind order.
        pub kinds: Vec<CensusKindDto>,
        pub totals: Option<CensusKindDto>,
        /// One point per census event in the log, by epoch.
        pub history: Vec<CensusPointDto>,
    }
}

fn census_kind(kind: &str, c: &KindCensus) -> CensusKindDto {
    CensusKindDto {
        kind: kind.to_string(),
        formed: c.formed,
        formed_this_epoch: c.formed_this_epoch,
        alive: c.alive,
        exposed: c.exposed,
        buried: c.buried,
        eroded: c.eroded,
        host_removed: c.host_removed,
        subducted: c.subducted,
        consumed: c.consumed,
        ended_unrecorded: c.ended_unrecorded,
        children: c.children,
        permissive_cells: c.permissive_cells,
        original_t: c.original_t,
        remaining_t: c.remaining_t,
        mean_favourability: c.mean_favourability,
    }
}

pub(super) fn census(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<CensusResponse> {
    q.only(&[])?;
    let m = svc.snapshot(run_id, epoch)?;
    let mut rows: Vec<(&deeptime_model::CausalEvent, DepositCensus)> = Vec::new();
    for ev in m.events.iter().filter(|e| e.kind == EVENT_DEPOSIT_CENSUS) {
        let c: DepositCensus = serde_json::from_value(ev.payload.clone()).map_err(|e| {
            DeepTimeError::corrupt_archive(format!(
                "census event {} has a malformed payload: {e}",
                sid(ev.stable_id)
            ))
        })?;
        rows.push((ev, c));
    }
    rows.sort_by(|a, b| {
        a.0.epoch
            .cmp(&b.0.epoch)
            .then(a.0.sim_time_s.total_cmp(&b.0.sim_time_s))
            .then(a.0.stable_id.cmp(&b.0.stable_id))
    });
    let history = rows
        .iter()
        .map(|(ev, c)| CensusPointDto {
            epoch: ev.epoch,
            sim_time_s: ev.sim_time_s,
            formed: c.totals.formed,
            alive: c.totals.alive,
            remaining_t: c.totals.remaining_t,
        })
        .collect();
    let latest = rows.iter().rev().find(|(ev, _)| ev.epoch <= m.epoch);
    Ok(CensusResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        census_event: latest.map(|(ev, _)| sid(ev.stable_id)),
        census_epoch: latest.map(|(ev, _)| ev.epoch),
        kinds: latest
            .map(|(_, c)| c.kinds.iter().map(|(k, v)| census_kind(k, v)).collect())
            .unwrap_or_default(),
        totals: latest.map(|(_, c)| census_kind("total", &c.totals)),
        history,
    })
}

// ---------------------------------------------------------------------------------------------
// 3D bodies in the section plane (gap 2.2)
// ---------------------------------------------------------------------------------------------

/// Vertices of every closed outline a section returns.
pub const OUTLINE_VERTICES: usize = 48;

api_struct! {
    /// One zone of a 3D body cut by the section's vertical plane.
    pub struct SectionZoneDto {
        /// Payload zone name (`potassic_core`, `phyllic`, `propylitic_halo`, `gossan`,
        /// `enrichment_blanket`, ...), or `body` (a whole mineral body), `pluton` or `aureole`
        /// (an intrusive contact and its thermal aureole).
        pub name: String,
        /// `radial` (shell between two fractions of the body radius), `vertical` (band between
        /// two fractions of the body height from its top), `cap` (layer of `thickness_m` on top
        /// of the body), `body`, `pluton` or `aureole`.
        pub position: String,
        pub rock_key: Option<String>,
        pub commodity: Option<String>,
        /// Closed outline in section coordinates, one `[distance_m along the line, depth_m below
        /// the local solid surface]` pair per vertex, clipped at the surface. Empty when the
        /// section plane misses the zone.
        pub outline: Vec<[f64; 2]>,
        /// Hole of a radial shell (its inner fraction), same coordinates; empty when solid.
        pub inner: Vec<[f64; 2]>,
    }
}

/// The section plane around one record: unit vectors in the planet frame and the record's
/// position relative to the plane.
struct CutFrame {
    /// Along-line tangent (toward B) at the record's projection onto the section circle.
    t: [f64; 3],
    /// Local up at the record.
    up: [f64; 3],
    /// Unit normal of the section plane (`a x b`).
    normal: [f64; 3],
    /// Signed distance of the record's anchor from the plane along `normal` (m).
    off_m: f64,
    /// Distance along the line of the record's projection (m).
    along_m: f64,
}

/// A parametric ellipsoid body: principal axes (unit vectors), semi-axes (m) and the depth of
/// its centre below the local solid surface (m). The section treats the body as small against
/// the planet, so it is cut by the plane through the local tangent frame.
struct Ellipsoid {
    axes: [[f64; 3]; 3],
    radii: [f64; 3],
    centre_depth_m: f64,
}

fn scale3(v: [f64; 3], k: f64) -> [f64; 3] {
    [v[0] * k, v[1] * k, v[2] * k]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Orthonormal east and north at unit `p` from a record's `tangent_east` (any east-like vector;
/// a degenerate one falls back to the geographic east of `p`).
fn east_north(p: [f64; 3], tangent_east: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let e = add3(tangent_east, scale3(p, -dot(tangent_east, p)));
    let e = unit(e)
        .or_else(|| unit(cross([0.0, 1.0, 0.0], p)))
        .unwrap_or([1.0, 0.0, 0.0]);
    (e, cross(p, e))
}

impl Ellipsoid {
    /// `x^T A y` of the ellipsoid's quadratic form (`x^T A x = 1` on the surface).
    fn form(&self, x: [f64; 3], y: [f64; 3]) -> f64 {
        (0..3)
            .map(|i| dot(x, self.axes[i]) * dot(y, self.axes[i]) / (self.radii[i] * self.radii[i]))
            .sum()
    }

    /// Outline of the ellipsoid scaled by `f` in the section plane (empty when the plane misses
    /// it). Points of the plane near the record are `along t + height up - off normal`, so the
    /// cut is the conic `w^T M w + 2 g.w + c <= f^2` in `w = (along, height)`.
    fn cut(&self, fr: &CutFrame, f: f64) -> Vec<[f64; 2]> {
        let off = scale3(fr.normal, -fr.off_m);
        let (m11, m12, m22) = (
            self.form(fr.t, fr.t),
            self.form(fr.t, fr.up),
            self.form(fr.up, fr.up),
        );
        let (g1, g2, c) = (
            self.form(fr.t, off),
            self.form(fr.up, off),
            self.form(off, off),
        );
        let det = m11 * m22 - m12 * m12;
        if !(det.is_finite() && det > 0.0 && f > 0.0) {
            return Vec::new();
        }
        let w0 = [-(m22 * g1 - m12 * g2) / det, -(m11 * g2 - m12 * g1) / det];
        let k = f * f - c - (g1 * w0[0] + g2 * w0[1]);
        if k.is_nan() || k <= 0.0 {
            return Vec::new();
        }
        let half_tr = 0.5 * (m11 + m22);
        let disc = (0.25 * (m11 - m22) * (m11 - m22) + m12 * m12).sqrt();
        let (l1, l2) = (half_tr + disc, half_tr - disc);
        if l2.is_nan() || l2 <= 0.0 {
            return Vec::new();
        }
        let theta = 0.5 * (2.0 * m12).atan2(m11 - m22);
        let (v1, v2) = ([theta.cos(), theta.sin()], [-theta.sin(), theta.cos()]);
        let (s1, s2) = ((k / l1).sqrt(), (k / l2).sqrt());
        (0..OUTLINE_VERTICES)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / OUTLINE_VERTICES as f64;
                let (ca, sa) = (a.cos(), a.sin());
                let along = w0[0] + s1 * ca * v1[0] + s2 * sa * v2[0];
                let height = w0[1] + s1 * ca * v1[1] + s2 * sa * v2[1];
                [fr.along_m + along, self.centre_depth_m - height]
            })
            .collect()
    }
}

/// Sutherland-Hodgman clip of a closed outline to the depth band `[d0, d1]`.
fn clip_depth(poly: &[[f64; 2]], d0: f64, d1: f64) -> Vec<[f64; 2]> {
    let clip = |input: Vec<[f64; 2]>, inside: &dyn Fn(f64) -> bool, edge: f64| {
        let mut out = Vec::with_capacity(input.len() + 2);
        for i in 0..input.len() {
            let (p, q) = (input[i], input[(i + 1) % input.len()]);
            let (pin, qin) = (inside(p[1]), inside(q[1]));
            if pin {
                out.push(p);
            }
            if pin != qin {
                let t = (edge - p[1]) / (q[1] - p[1]);
                out.push([p[0] + t * (q[0] - p[0]), edge]);
            }
        }
        out
    };
    if poly.is_empty() {
        return Vec::new();
    }
    let upper = clip(poly.to_vec(), &|d| d >= d0, d0);
    if upper.is_empty() || !d1.is_finite() {
        return upper;
    }
    clip(upper, &|d| d <= d1, d1)
}

fn opt_num(v: Option<&Value>, key: &str) -> Option<f64> {
    v.and_then(|x| x.get(key))
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
}

fn opt_str(v: Option<&Value>, key: &str) -> Option<String> {
    v.and_then(|x| x.get(key))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Zones of a Wave 1B mineral body payload (`body` with `rx_m`, `ry_m`, `rz_m`, `yaw_deg`,
/// `dip_deg`, `zones`; `bottom_depth_m`) cut by the section plane: the whole body first, then
/// every payload zone in order. The body is centred `rz_m` above `bottom_depth_m` (the core
/// export writes `top = max(centre - rz, 0)`, `bottom = centre + rz`); its strike lies at
/// `yaw_deg` from the record's east toward north, and its principal plane (strike and the
/// longer of the across and vertical axes) dips `dip_deg` toward the across side (strike + 90
/// deg), the side on which the synthesis evaluator deepens a vein.
fn mineral_zones(h: &AnchoredHeader, payload: &Value, fr: &CutFrame) -> Vec<SectionZoneDto> {
    let body = payload.get("body").filter(|b| b.is_object());
    let (Some(rx), Some(ry), Some(rz), Some(bottom)) = (
        opt_num(body, "rx_m"),
        opt_num(body, "ry_m"),
        opt_num(body, "rz_m"),
        opt_num(Some(payload), "bottom_depth_m"),
    ) else {
        return Vec::new();
    };
    if !(rx > 0.0 && ry > 0.0 && rz > 0.0) {
        return Vec::new();
    }
    let p = fr.up;
    let (e, n) = east_north(p, h.tangent_east);
    let yaw = opt_num(body, "yaw_deg").unwrap_or(0.0).to_radians();
    let dip = opt_num(body, "dip_deg").unwrap_or(0.0).to_radians();
    let strike = add3(scale3(e, yaw.cos()), scale3(n, yaw.sin()));
    let across = cross(p, strike);
    // Rotation about the strike axis that tilts the principal plane `dip` below horizontal,
    // deepening toward `across` (the evaluator's down-dip side): a flat body tilts its across
    // axis down by `dip`; a tall body leans its vertical axis back by `90 deg - dip`.
    let psi = if ry >= rz {
        dip
    } else {
        dip - std::f64::consts::FRAC_PI_2
    };
    let y_axis = add3(scale3(across, psi.cos()), scale3(p, -psi.sin()));
    let z_axis = add3(scale3(across, psi.sin()), scale3(p, psi.cos()));
    let centre = bottom - rz;
    let solid = Ellipsoid {
        axes: [strike, y_axis, z_axis],
        radii: [rx, ry, rz],
        centre_depth_m: centre,
    };
    let surface = |poly: Vec<[f64; 2]>| clip_depth(&poly, 0.0, f64::INFINITY);
    let whole = surface(solid.cut(fr, 1.0));
    let top = (centre - rz).max(0.0);
    let mut out = vec![SectionZoneDto {
        name: "body".to_string(),
        position: "body".to_string(),
        rock_key: opt_str(body, "rock_key"),
        commodity: opt_str(Some(payload), "primary_commodity"),
        outline: whole.clone(),
        inner: Vec::new(),
    }];
    for z in body
        .and_then(|b| b.get("zones"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let outer = opt_num(Some(z), "radius_frac").unwrap_or(1.0);
        let inner_f = opt_num(Some(z), "inner_frac").unwrap_or(0.0);
        let position = opt_str(Some(z), "position").unwrap_or_else(|| "radial".to_string());
        let (outline, inner) = match position.as_str() {
            "vertical" => {
                let height = 2.0 * rz;
                let d0 = centre - rz + inner_f * height;
                let d1 = centre - rz + outer * height;
                (clip_depth(&whole, d0, d1), Vec::new())
            }
            "cap" => match opt_num(Some(z), "thickness_m").filter(|t| *t > 0.0) {
                Some(t) if !whole.is_empty() => {
                    let lo = whole.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
                    let hi = whole.iter().map(|v| v[0]).fold(f64::NEG_INFINITY, f64::max);
                    let cap_top = (top - t).max(0.0);
                    let cap_bottom = cap_top + t;
                    (
                        vec![
                            [lo, cap_top],
                            [hi, cap_top],
                            [hi, cap_bottom],
                            [lo, cap_bottom],
                        ],
                        Vec::new(),
                    )
                }
                _ => (Vec::new(), Vec::new()),
            },
            _ => (
                surface(solid.cut(fr, outer)),
                if inner_f > 0.0 {
                    surface(solid.cut(fr, inner_f))
                } else {
                    Vec::new()
                },
            ),
        };
        out.push(SectionZoneDto {
            name: opt_str(Some(z), "name").unwrap_or_else(|| "zone".to_string()),
            position,
            rock_key: opt_str(Some(z), "rock_key"),
            commodity: opt_str(Some(z), "commodity"),
            outline,
            inner,
        });
    }
    out
}

/// An intrusive contact (`material`, `top_depth_m` roof, `bottom_depth_m` floor, `axes_m`
/// horizontal and vertical semi-axes, `aureole_half_width_m`) cut by the section plane: the
/// thermal aureole (the pluton inflated by the aureole half width), then the pluton, an
/// ellipsoid from roof to floor with its horizontal axes along the record's east and north.
fn contact_zones(h: &AnchoredHeader, payload: &Value, fr: &CutFrame) -> Vec<SectionZoneDto> {
    let (Some(top), Some(bottom)) = (
        opt_num(Some(payload), "top_depth_m"),
        opt_num(Some(payload), "bottom_depth_m"),
    ) else {
        return Vec::new();
    };
    let axes: Vec<f64> = payload
        .get("axes_m")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let rx = axes.first().copied().unwrap_or(h.footprint_radius_m);
    let ry = axes.get(1).copied().unwrap_or(rx);
    let rz = 0.5 * (bottom - top);
    if !(rx > 0.0 && ry > 0.0 && rz > 0.0) {
        return Vec::new();
    }
    let p = fr.up;
    let (e, n) = east_north(p, h.tangent_east);
    let centre = 0.5 * (top + bottom);
    let shape = |w: f64| Ellipsoid {
        axes: [e, n, p],
        radii: [rx + w, ry + w, rz + w],
        centre_depth_m: centre,
    };
    let material = opt_str(Some(payload), "material");
    let mut out = Vec::new();
    if let Some(w) = opt_num(Some(payload), "aureole_half_width_m").filter(|w| *w > 0.0) {
        out.push(SectionZoneDto {
            name: "aureole".to_string(),
            position: "aureole".to_string(),
            rock_key: None,
            commodity: None,
            outline: clip_depth(&shape(w).cut(fr, 1.0), 0.0, f64::INFINITY),
            inner: Vec::new(),
        });
    }
    out.push(SectionZoneDto {
        name: "pluton".to_string(),
        position: "pluton".to_string(),
        rock_key: material,
        commodity: None,
        outline: clip_depth(&shape(0.0).cut(fr, 1.0), 0.0, f64::INFINITY),
        inner: Vec::new(),
    });
    out
}

/// Apparent dip (deg, positive when the bedding deepens toward B) of a dip domain's `dip_deg`
/// toward `azimuth_deg` (from the record's east toward north) in the section plane.
fn apparent_dip_deg(h: &AnchoredHeader, payload: &Value, fr: &CutFrame) -> Option<f64> {
    let dip = opt_num(Some(payload), "dip_deg")?.to_radians();
    let az = opt_num(Some(payload), "azimuth_deg")
        .unwrap_or(0.0)
        .to_radians();
    let (e, n) = east_north(fr.up, h.tangent_east);
    let toward = add3(scale3(e, az.cos()), scale3(n, az.sin()));
    Some((dip.tan() * dot(toward, fr.t)).atan().to_degrees())
}

// ---------------------------------------------------------------------------------------------
// Per-column structural history (gap 2.12)
// ---------------------------------------------------------------------------------------------

api_struct! {
    /// A dip domain or intrusive contact whose footprint covers the probed column.
    pub struct StructureRecordDto {
        pub stable_id: String,
        /// `dip_domain` or `intrusive_contact`.
        pub kind: String,
        /// `"alive"` or `"tombstoned"` at the snapshot time.
        pub status: String,
        pub birth_time_s: f64,
        /// Great-circle distance from the column to the record's anchor (m).
        pub distance_m: f64,
        pub footprint_radius_m: f64,
        /// Dip domains: mean limb dip (deg) toward `azimuth_deg` (from the record's east toward
        /// north).
        pub dip_deg: Option<f64>,
        pub azimuth_deg: Option<f64>,
        /// Intrusive contacts: catalog material key, roof and floor below the solid surface (m)
        /// and body shape.
        pub material: Option<String>,
        pub top_depth_m: Option<f64>,
        pub bottom_depth_m: Option<f64>,
        pub shape: Option<String>,
        /// Hex id of the forming `structure.*` event, when the payload names one.
        pub formation_event: Option<String>,
    }
}

api_struct! {
    /// Structural history of the probed column: the `structure.fold_amplitude_m`,
    /// `structure.fault_throw_m` and `structure.deformation_events` planes at its cell (`null`
    /// when the snapshot stores no such plane) and the dip domains and intrusive contacts whose
    /// footprint covers it, nearest first.
    pub struct StructureHistoryDto {
        pub cell: u32,
        pub fold_amplitude_m: Option<f64>,
        pub fault_throw_m: Option<f64>,
        pub deformation_events: Option<f64>,
        pub records: Vec<StructureRecordDto>,
    }
}

/// Value of stored plane `name` at `cell`, when stored on the snapshot grid and finite.
fn plane_value(m: &ReadModel, name: &str, cell: usize) -> Option<f64> {
    let desc = m.field_catalog.get_by_name(name).ok()?;
    let p = m.fields.get(&desc.id)?;
    (p.face_res == m.face_res && cell < p.buffer.len())
        .then(|| raw_f64(&p.buffer, cell))
        .filter(|v| v.is_finite())
}

pub(super) fn structure_history(
    m: &ReadModel,
    dir: [f64; 3],
    cell: u32,
) -> DeepTimeResult<StructureHistoryDto> {
    let c = cell as usize;
    let r = m.body_params.radius_m;
    let mut records = Vec::new();
    for h in &m.anchored_headers {
        if h.kind_id != ANCHORED_KIND_DIP_DOMAIN && h.kind_id != ANCHORED_KIND_INTRUSIVE_CONTACT {
            continue;
        }
        let status = life_status(h.birth_time_s, h.death_time_s, m.sim_time_s);
        if status == "unborn" {
            continue;
        }
        let distance_m = great_circle_m(dir, h.pos_unit, r)?;
        if distance_m > h.footprint_radius_m {
            continue;
        }
        let pl = m.anchored_payloads.get(&h.stable_id);
        records.push(StructureRecordDto {
            stable_id: sid(h.stable_id),
            kind: kind_name(h.kind_id),
            status: status.to_string(),
            birth_time_s: h.birth_time_s,
            distance_m,
            footprint_radius_m: h.footprint_radius_m,
            dip_deg: opt_num(pl, "dip_deg"),
            azimuth_deg: opt_num(pl, "azimuth_deg"),
            material: opt_str(pl, "material"),
            top_depth_m: opt_num(pl, "top_depth_m"),
            bottom_depth_m: opt_num(pl, "bottom_depth_m"),
            shape: opt_str(pl, "shape"),
            formation_event: pl
                .and_then(|p| p.get("formation_event"))
                .and_then(Value::as_u64)
                .filter(|id| *id != 0)
                .map(|id| sid(StableId(id))),
        });
    }
    records.sort_by(|a, b| {
        a.distance_m
            .total_cmp(&b.distance_m)
            .then(a.stable_id.cmp(&b.stable_id))
    });
    Ok(StructureHistoryDto {
        cell,
        fold_amplitude_m: plane_value(m, "structure.fold_amplitude_m", c),
        fault_throw_m: plane_value(m, "structure.fault_throw_m", c),
        deformation_events: plane_value(m, "structure.deformation_events", c),
        records,
    })
}
