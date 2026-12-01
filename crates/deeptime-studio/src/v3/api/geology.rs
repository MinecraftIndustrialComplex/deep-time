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
        /// Mineral lens depth range below the solid surface of the record's own cell (m), from
        /// its host formation, offset and thickness; `null` for other kinds.
        pub top_depth_m: Option<f64>,
        pub bottom_depth_m: Option<f64>,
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
        let depths = m
            .anchored_payloads
            .get(&h.stable_id)
            .and_then(|pl| lens_depths(&m, plane_cell(m.face_res, p) as usize, pl));
        features.push(SectionFeatureDto {
            stable_id: sid(h.stable_id),
            kind,
            family: family.to_string(),
            status: status.to_string(),
            distance_m: along * r,
            off_line_m,
            top_depth_m: depths.map(|x| x.0),
            bottom_depth_m: depths.map(|x| x.1),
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
