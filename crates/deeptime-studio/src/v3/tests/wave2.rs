// SPDX-License-Identifier: MPL-2.0
//! Wave 2A wiring of the Wave 1 exports into Studio v3: plate identity and motion, the routed
//! river network, rich mineral bodies cut in 3D by the section, the deposit census, the
//! land-cover palette and the probe's structural history.
//!
//! The fixture is the geology run (two-age epoch 2 plus the coupled producers' kinds) with the
//! Wave 1 planes, a Wave 1B mineral body payload, structural record payloads as
//! `deeptime-core` writes them, and two `mineral.deposit_census` events.

use super::*;
use deeptime_physics::climate::satellite::LandCoverClass;
use deeptime_physics::minerals::census::{DepositCensus, KindCensus};
use deeptime_synth::v3::ANCHORED_KIND_INTRUSIVE_CONTACT;
use std::collections::BTreeMap;

const WAVE2: &str = "wave2";
const RICH_ID: StableId = StableId(0x0bad_f00d_0000_0010);
const RICH_DIR: [f64; 3] = [0.02, 0.0, 1.0];
const CENSUS_1: StableId = StableId(0x0c0e_5500_0000_0001);
const CENSUS_2: StableId = StableId(0x0c0e_5500_0000_0002);
/// Metres per second of one centimetre per year.
const CM_YR: f64 = 1.0 / (100.0 * 3.155_76e7);
/// Body of the rich deposit: semi-axes, strike, dip and depth of its base.
const RX: f64 = 1_500.0;
const RY: f64 = 400.0;
const RZ: f64 = 800.0;
const DIP_DEG: f64 = 70.0;
const BOTTOM: f64 = 3_000.0;
/// Intrusive contact roof, floor, horizontal semi-axes and aureole half width.
const ROOF: f64 = 300.0;
const FLOOR: f64 = 4_300.0;
const AXES: [f64; 3] = [5_000.0, 4_000.0, 2_000.0];
const AUREOLE: f64 = 800.0;

/// Cells of the fixture planes the assertions refer to.
struct Wave2Cells {
    lake: usize,
    frozen: usize,
    salt: usize,
    marine_evaporite: usize,
}

fn as_buffer(dtype: FieldDType, v: &[f64]) -> FieldBuffer {
    match dtype {
        FieldDType::F32 => FieldBuffer::F32(v.iter().map(|x| *x as f32).collect()),
        FieldDType::F64 => FieldBuffer::F64(v.to_vec()),
        FieldDType::U16 => FieldBuffer::U16(v.iter().map(|x| *x as u16).collect()),
        FieldDType::U32 => FieldBuffer::U32(v.iter().map(|x| *x as u32).collect()),
        other => panic!("the wave2 fixture stores no {other:?} plane"),
    }
}

/// Stores `values` as plane `name`, registering it (with the core export's id, dtype and unit)
/// when the specimen's catalog lacks it.
fn put_plane(m: &mut ReadModel, id: u32, name: &str, dtype: FieldDType, unit: &str, v: &[f64]) {
    let (fid, dtype) = match m.field_catalog.get_by_name(name) {
        Ok(d) => (d.id, d.dtype),
        Err(_) => {
            let categorical =
                matches!(dtype, FieldDType::U16 | FieldDType::U32) || unit == "cell_index";
            let fid = m
                .field_catalog
                .register(FieldDesc {
                    id: FieldId(id),
                    name: name.to_string(),
                    dtype,
                    si_unit: unit.to_string(),
                    frame: FrameClass::Derived,
                    advection: AdvectionRule::None,
                    split_merge: SplitMergeRule::NotApplicable,
                    diff: if categorical {
                        DiffSemantics::CategoricalExact
                    } else {
                        DiffSemantics::ContinuousSubtract
                    },
                    owner_stage: name.split('.').next().unwrap().to_string(),
                })
                .unwrap();
            (fid, dtype)
        }
    };
    m.fields.insert(
        fid,
        DenseFieldPlane {
            field_id: fid,
            face_res: m.face_res,
            buffer: as_buffer(dtype, v),
        },
    );
}

fn plane_f64(m: &ReadModel, name: &str) -> Vec<f64> {
    let d = m.field_catalog.get_by_name(name).unwrap();
    let p = &m.fields[&d.id].buffer;
    (0..m.cell_count())
        .map(|i| match p {
            FieldBuffer::F32(v) => f64::from(v[i]),
            FieldBuffer::F64(v) => v[i],
            FieldBuffer::U16(v) => f64::from(v[i]),
            FieldBuffer::U32(v) => f64::from(v[i]),
        })
        .collect()
}

fn kind_census(formed: u64, alive: u64, eroded: u64, remaining_t: f64) -> KindCensus {
    KindCensus {
        formed,
        formed_this_epoch: 1,
        alive,
        exposed: alive.min(1),
        buried: alive.saturating_sub(1),
        eroded,
        host_removed: 0,
        subducted: formed - alive - eroded,
        consumed: 0,
        ended_unrecorded: 0,
        children: 0,
        permissive_cells: 40,
        original_t: 2.0 * remaining_t,
        remaining_t,
        mean_favourability: 0.12,
    }
}

fn census_payload(epoch: u64, t: f64, porphyry: KindCensus) -> Value {
    let mut kinds = BTreeMap::new();
    kinds.insert("bif".to_string(), KindCensus::default());
    kinds.insert("porphyry_cu_au".to_string(), porphyry.clone());
    serde_json::to_value(DepositCensus {
        epoch,
        sim_time_s: t,
        kinds,
        totals: porphyry,
    })
    .unwrap()
}

/// The geology model plus the Wave 1 planes, records and census events.
fn wave2_model() -> (ReadModel, Wave2Cells) {
    let (mut m, _, _) = geology_model();
    m.run_id = RunId(ContentHash::of_bytes(b"studio-test:wave2"));
    let n = m.face_res as usize;
    let cells = m.cell_count();
    let face = |c: usize| c / (n * n);
    let ij = |c: usize| ((c % (n * n)) % n, (c % (n * n)) / n);
    // Plates by face: faces 0..2 move east at 5 cm/yr, faces 3..5 north at 3 cm/yr.
    let plate: Vec<f64> = (0..cells).map(|c| face(c) as f64).collect();
    let ve: Vec<f64> = (0..cells)
        .map(|c| if face(c) < 3 { 5.0 * CM_YR } else { 0.0 })
        .collect();
    let vn: Vec<f64> = (0..cells)
        .map(|c| if face(c) < 3 { 0.0 } else { 3.0 * CM_YR })
        .collect();
    put_plane(
        &mut m,
        109,
        "tectonics.plate_id",
        FieldDType::U16,
        "label",
        &plate,
    );
    put_plane(
        &mut m,
        110,
        "tectonics.velocity_east_m_s",
        FieldDType::F32,
        "m/s",
        &ve,
    );
    put_plane(
        &mut m,
        111,
        "tectonics.velocity_north_m_s",
        FieldDType::F32,
        "m/s",
        &vn,
    );
    // Drainage on the +Z face: every cell drains one column east; the last column is a sink.
    let mut down = vec![-1.0; cells];
    let mut q = vec![0.0; cells];
    for c in (0..cells).filter(|c| face(*c) == 4) {
        let (i, _) = ij(c);
        if i + 1 < n {
            down[c] = (c + 1) as f64;
            q[c] = 100.0 * (i + 1) as f64;
        }
    }
    put_plane(
        &mut m,
        112,
        "hydrology.downstream_cell",
        FieldDType::F64,
        "cell_index",
        &down,
    );
    put_plane(
        &mut m,
        9120,
        "hydrology.discharge_m3_s",
        FieldDType::F32,
        "m^3/s",
        &q,
    );
    let elev = plane_f64(&m, "surface.elevation_m");
    let mut temp = plane_f64(&m, "climate.mean_temp_k");
    let lake_cell = (4 * n + 2) * n + 2;
    let frozen = (4 * n + 3) * n + 2;
    let salt = (0..cells)
        .find(|c| elev[*c] >= 0.0 && face(*c) != 4)
        .expect("a land cell off the drainage face");
    let marine_evaporite = (0..cells).find(|c| elev[*c] < 0.0).expect("an ocean cell");
    let mut lake = vec![0.0; cells];
    lake[lake_cell] = 45.0;
    lake[frozen] = 12.0;
    temp[lake_cell] = 290.0;
    temp[frozen] = 250.0;
    let mut evaporite = vec![0.0; cells];
    evaporite[salt] = 6.0;
    evaporite[marine_evaporite] = 9.0;
    put_plane(
        &mut m,
        9121,
        "hydrology.lake_depth_m",
        FieldDType::F32,
        "m",
        &lake,
    );
    put_plane(
        &mut m,
        107,
        "hydrology.evaporite_m",
        FieldDType::F32,
        "m",
        &evaporite,
    );
    put_plane(
        &mut m,
        9122,
        "climate.mean_temp_k",
        FieldDType::F32,
        "K",
        &temp,
    );
    let cover: Vec<f64> = (0..cells).map(|c| (c % 18) as f64).collect();
    put_plane(
        &mut m,
        116,
        "climate.land_cover_class",
        FieldDType::U16,
        "code",
        &cover,
    );
    let fold: Vec<f64> = (0..cells).map(|c| 20.0 * (c % 7) as f64).collect();
    let throw: Vec<f64> = (0..cells).map(|c| 10.0 * (c % 5) as f64).collect();
    let events: Vec<f64> = (0..cells).map(|c| (c % 4) as f64).collect();
    put_plane(
        &mut m,
        113,
        "structure.fold_amplitude_m",
        FieldDType::F32,
        "m",
        &fold,
    );
    put_plane(
        &mut m,
        114,
        "structure.fault_throw_m",
        FieldDType::F32,
        "m",
        &throw,
    );
    put_plane(
        &mut m,
        115,
        "structure.deformation_events",
        FieldDType::F32,
        "1",
        &events,
    );

    // A Wave 1B mineral body: commodity, grade, products, scorecard, zoned 3D body, depths.
    let t = m.anchored_headers[0]
        .birth_time_s
        .min(m.sim_time_s - 1.0e13);
    let unit = |v: [f64; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        [v[0] / l, v[1] / l, v[2] / l]
    };
    m.anchored_headers.push(AnchoredHeader {
        stable_id: RICH_ID,
        kind_id: AnchoredKindId(0x0005_0001),
        pos_unit: unit(RICH_DIR),
        tangent_east: [1.0, 0.0, 0.0],
        birth_time_s: t,
        death_time_s: None,
        footprint_radius_m: 2_000.0,
        host_carrier_id: StableId(7),
        era: SimEra::DeepTime,
    });
    m.anchored_payloads.insert(
        RICH_ID,
        serde_json::json!({
            "kind": "porphyry_cu_au",
            "deposit_kind": "porphyry_cu_au",
            "deposit_type": "deeptime:porphyry_cu_mo_au",
            "original_tonnage_kg": 6.2e9,
            "remaining_tonnage_kg": 3.1e9,
            "irreversible_eroded_kg": 3.1e9,
            "primary_commodity": "c:copper",
            "grade": 0.0062,
            "ore_tonnage_t": 5.0e8,
            "ore_density_t_m3": 2.7,
            "products": [
                { "commodity": "c:copper", "grade": 0.0062, "grade_reported": 0.62,
                  "grade_reported_unit": "percent", "tonnage_t": 3.1e6, "role": "primary",
                  "grade_basis": "USGS porphyry Cu model percentiles" },
                { "commodity": "c:gold", "grade": 2.0e-7, "grade_reported": 0.2,
                  "grade_reported_unit": "g/t", "tonnage_t": 100.0, "role": "coproduct",
                  "grade_basis": "USGS porphyry Cu model percentiles" },
            ],
            "scores": { "favourability": 0.12, "source": 0.9, "driver": 0.8, "pathway": 0.7,
                        "trap": 0.5, "host": 0.6, "clock": 0.9, "limiting": "trap" },
            "body": {
                "shape": "porphyry_stock", "source_shape": "stock", "rx_m": RX, "ry_m": RY,
                "rz_m": RZ, "yaw_deg": 0.0, "dip_deg": DIP_DEG, "volume_m3": 2.0e9,
                "rock_key": "deeptime:granodiorite",
                "zones": [
                    { "name": "potassic_core", "rock_key": "deeptime:granodiorite",
                      "commodity": "c:copper", "radius_frac": 0.45, "inner_frac": 0.0,
                      "position": "radial", "grade_mult": 1.3 },
                    { "name": "phyllic", "rock_key": "deeptime:granodiorite",
                      "commodity": "c:copper", "radius_frac": 0.75, "inner_frac": 0.45,
                      "position": "radial", "grade_mult": 0.8 },
                    { "name": "propylitic_halo", "rock_key": "deeptime:greenstone",
                      "commodity": null, "radius_frac": 1.0, "inner_frac": 0.75,
                      "position": "radial", "grade_mult": 0.0 },
                    { "name": "leached_cap", "rock_key": "deeptime:gossan",
                      "commodity": null, "radius_frac": 0.2, "inner_frac": 0.0,
                      "position": "vertical", "grade_mult": 0.0 },
                    { "name": "gossan", "rock_key": "deeptime:ironstone",
                      "commodity": "c:iron", "radius_frac": 1.0, "inner_frac": 0.0,
                      "position": "cap", "grade_mult": 0.5, "thickness_m": 40.0 },
                ],
            },
            "top_depth_m": BOTTOM - 2.0 * RZ,
            "bottom_depth_m": BOTTOM,
            "provenance": {
                "source_event": TRENCH_EVENT.0,
                "energy_driver": TRENCH_EVENT.0,
                "pathway_structure": 99,
                "trap_formation": 5,
                "preservation_note": "wave2 rich body",
            },
        }),
    );
    // Structural records as deeptime-core writes them.
    for h in &m.anchored_headers {
        let Some(Value::Object(p)) = m.anchored_payloads.get_mut(&h.stable_id) else {
            continue;
        };
        if h.kind_id == ANCHORED_KIND_INTRUSIVE_CONTACT {
            p.insert("top_depth_m".into(), ROOF.into());
            p.insert("bottom_depth_m".into(), FLOOR.into());
            p.insert("axes_m".into(), serde_json::json!(AXES));
            p.insert("aureole_half_width_m".into(), AUREOLE.into());
            p.insert("shape".into(), "stock".into());
            p.insert("exposed".into(), false.into());
            p.insert("formation_event".into(), TRENCH_EVENT.0.into());
        } else if h.kind_id == AnchoredKindId(0x0001_0002) {
            p.insert("formation_event".into(), TRENCH_EVENT.0.into());
            p.insert("fold_amplitude_m".into(), 350.0.into());
        }
    }
    // Census history: epoch 1, then epoch 2.
    let t2 = m.sim_time_s;
    let t1 = t2 - 5.0 * 3.155_76e13;
    for (id, epoch, at, c) in [
        (CENSUS_1, 1, t1, kind_census(1, 1, 0, 2_500.0)),
        (CENSUS_2, 2, t2, kind_census(4, 2, 1, 5_000.0)),
    ] {
        m.events.push(CausalEvent {
            stable_id: id,
            kind: "mineral.deposit_census".to_string(),
            era: SimEra::DeepTime,
            epoch,
            sim_time_s: at,
            pos_unit: None,
            causes: Vec::new(),
            payload: census_payload(epoch, at, c),
        });
    }
    (
        m,
        Wave2Cells {
            lake: lake_cell,
            frozen,
            salt,
            marine_evaporite,
        },
    )
}

fn save_wave2(env: &Env) -> (ReadModel, Wave2Cells) {
    let (m, cells) = wave2_model();
    ContainerStore::create(env.root.join(WAVE2))
        .unwrap()
        .save_read_model(ContainerProfile::Run, &m)
        .unwrap();
    (m, cells)
}

fn feature(s: &SectionResponse, id: StableId) -> &SectionFeatureDto {
    s.features
        .iter()
        .find(|f| f.stable_id == hex_id(id))
        .unwrap_or_else(|| panic!("feature {} not on the section", hex_id(id)))
}

fn zone<'a>(f: &'a SectionFeatureDto, name: &str) -> &'a SectionZoneDto {
    f.zones
        .iter()
        .find(|z| z.name == name)
        .unwrap_or_else(|| panic!("zone {name} missing: {:?}", f.zones))
}

/// (min along, max along, min depth, max depth) of an outline.
fn extent(pts: &[[f64; 2]]) -> (f64, f64, f64, f64) {
    pts.iter().fold(
        (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ),
        |(a, b, c, d), p| (a.min(p[0]), b.max(p[0]), c.min(p[1]), d.max(p[1])),
    )
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn lat_lon(d: [f64; 3]) -> (f64, f64) {
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    (
        (d[1] / l).asin().to_degrees(),
        d[0].atan2(d[2]).to_degrees(),
    )
}

#[test]
fn schema_publishes_the_census_and_the_wave2_types() {
    let s = schema();
    let e = s
        .endpoints
        .iter()
        .find(|e| e.path == "/api/v3/runs/{run_id}/epochs/{epoch}/census")
        .expect("census endpoint");
    assert_eq!(
        (e.method.as_str(), e.response_type.as_str()),
        ("GET", "CensusResponse")
    );
    assert!(e.query.is_empty());
    for ty in [
        "CensusResponse",
        "CensusKindDto",
        "CensusPointDto",
        "SectionZoneDto",
        "StructureHistoryDto",
        "StructureRecordDto",
    ] {
        assert!(s.types.iter().any(|t| t.name == ty), "{ty}");
    }
    let field = |ty: &str, f: &str| {
        s.types
            .iter()
            .find(|t| t.name == ty)
            .unwrap()
            .fields
            .iter()
            .find(|x| x.name == f)
            .map(|x| x.ty.clone())
    };
    assert_eq!(
        field("ProbeResponse", "structure").unwrap(),
        "StructureHistoryDto"
    );
    assert_eq!(
        field("SectionFeatureDto", "zones").unwrap(),
        "Vec<SectionZoneDto>"
    );
    assert_eq!(field("SectionZoneDto", "outline").unwrap(), "Vec<[f64;2]>");
}

#[test]
fn census_endpoint_reads_the_latest_census_event_and_its_history() {
    let env = Env::new("wave2-census");
    save_wave2(&env);
    save_geology(&env);
    let (c, raw): (CensusResponse, Value) =
        env.json(&format!("/api/v3/runs/{WAVE2}/epochs/2/census"));
    assert_keys::<CensusResponse>(&raw);
    assert_keys::<CensusKindDto>(&raw["kinds"][0]);
    assert_keys::<CensusPointDto>(&raw["history"][0]);
    assert_eq!(c.census_event.as_deref(), Some(hex_id(CENSUS_2).as_str()));
    assert_eq!(c.census_epoch, Some(2));
    assert_eq!(
        c.kinds.iter().map(|k| k.kind.as_str()).collect::<Vec<_>>(),
        ["bif", "porphyry_cu_au"]
    );
    let p = c.kinds.iter().find(|k| k.kind == "porphyry_cu_au").unwrap();
    assert_eq!(
        (p.formed, p.alive, p.eroded, p.subducted, p.permissive_cells),
        (4, 2, 1, 1, 40)
    );
    assert_eq!((p.exposed, p.buried), (1, 1));
    assert!(close(p.remaining_t, 5_000.0, 1e-9) && close(p.original_t, 10_000.0, 1e-9));
    let totals = c.totals.as_ref().unwrap();
    assert_eq!((totals.kind.as_str(), totals.alive), ("total", 2));
    assert_eq!(
        c.history
            .iter()
            .map(|h| (h.epoch, h.formed, h.alive))
            .collect::<Vec<_>>(),
        [(1, 1, 1), (2, 4, 2)]
    );
    // A log with no census says so instead of inventing one.
    let (none, _): (CensusResponse, Value) =
        env.json(&format!("/api/v3/runs/{GEOLOGY}/epochs/2/census"));
    assert_eq!(none.census_event, None);
    assert!(none.kinds.is_empty() && none.totals.is_none() && none.history.is_empty());
    env.error(&format!("/api/v3/runs/{WAVE2}/epochs/2/census?x=1"), 400);
    // A malformed census payload is an explicit archive error, never skipped.
    let (mut bad, _) = wave2_model();
    bad.run_id = RunId(ContentHash::of_bytes(b"studio-test:wave2-bad"));
    bad.events
        .iter_mut()
        .find(|e| e.stable_id == CENSUS_2)
        .unwrap()
        .payload = serde_json::json!({ "epoch": "two" });
    ContainerStore::create(env.root.join("wave2-bad"))
        .unwrap()
        .save_read_model(ContainerProfile::Run, &bad)
        .unwrap();
    let e = env.error("/api/v3/runs/wave2-bad/epochs/2/census", 500);
    assert!(
        e.error.message.contains("malformed payload"),
        "{}",
        e.error.message
    );
}

#[test]
fn section_cuts_mineral_bodies_contacts_and_dip_domains_in_3d() {
    let env = Env::new("wave2-section");
    let (m, _) = save_wave2(&env);
    let r = m.body_params.radius_m;
    let (_, lon_c) = lat_lon(RICH_DIR);
    // Along the equator, through the body's centre and along its strike (yaw 0 = east).
    let (s, raw): (SectionResponse, Value) = env.json(&format!(
        "/api/v3/runs/{WAVE2}/epochs/2/section?lat0=0&lon0=-4&lat1=0&lon1=4&n=64"
    ));
    let fi = raw["features"]
        .as_array()
        .unwrap()
        .iter()
        .position(|f| f["stable_id"] == hex_id(RICH_ID))
        .unwrap();
    assert_keys::<SectionFeatureDto>(&raw["features"][fi]);
    assert_keys::<SectionZoneDto>(&raw["features"][fi]["zones"][0]);
    let f = feature(&s, RICH_ID);
    assert_eq!(f.primary_commodity.as_deref(), Some("c:copper"));
    assert_eq!(
        f.zones.iter().map(|z| z.name.as_str()).collect::<Vec<_>>(),
        [
            "body",
            "potassic_core",
            "phyllic",
            "propylitic_halo",
            "leached_cap",
            "gossan"
        ]
    );
    assert!(f.off_line_m < 1e-6);
    assert_eq!(
        (f.top_depth_m, f.bottom_depth_m),
        (Some(BOTTOM - 2.0 * RZ), Some(BOTTOM))
    );
    let along_c = (lon_c + 4.0).to_radians() * r;
    let centre = BOTTOM - RZ;
    // The cut through the strike axis: semi-axis RX along the line; vertically the tilted
    // ellipsoid's chord, 1 / sqrt(sin^2 psi / RY^2 + cos^2 psi / RZ^2), psi = dip - 90 deg.
    let psi = (DIP_DEG - 90.0).to_radians();
    let vsemi = 1.0 / (psi.sin().powi(2) / (RY * RY) + psi.cos().powi(2) / (RZ * RZ)).sqrt();
    let body = zone(f, "body");
    assert_eq!(body.outline.len(), OUTLINE_VERTICES);
    let (a0, a1, d0, d1) = extent(&body.outline);
    assert!(
        close(a0, along_c - RX, 1e-3) && close(a1, along_c + RX, 1e-3),
        "{a0} {a1}"
    );
    assert!(
        close(d0, centre - vsemi, 1e-3) && close(d1, centre + vsemi, 1e-3),
        "{d0} {d1}"
    );
    assert_eq!(body.commodity.as_deref(), Some("c:copper"));
    assert_eq!(body.rock_key.as_deref(), Some("deeptime:granodiorite"));
    // Radial shells are the cut scaled about the centre; a shell carries its inner hole.
    let core = zone(f, "potassic_core");
    assert!(core.inner.is_empty());
    let (c0, c1, _, _) = extent(&core.outline);
    assert!(close(c1 - along_c, 0.45 * RX, 1e-3) && close(along_c - c0, 0.45 * RX, 1e-3));
    let phyllic = zone(f, "phyllic");
    assert!(close(extent(&phyllic.outline).1 - along_c, 0.75 * RX, 1e-3));
    assert!(close(extent(&phyllic.inner).1 - along_c, 0.45 * RX, 1e-3));
    // A vertical zone is the body clipped to its band of the body height from the top.
    let leached = zone(f, "leached_cap");
    let (_, _, l0, l1) = extent(&leached.outline);
    let top = centre - RZ;
    assert!(!leached.outline.is_empty());
    assert!(
        l0 >= top - 1e-6 && l1 <= top + 0.2 * 2.0 * RZ + 1e-6,
        "{l0} {l1}"
    );
    assert!(close(l0, centre - vsemi, 1e-3));
    // A cap is a layer of its thickness on the body top, as wide as the body's cut.
    let gossan = zone(f, "gossan");
    let (g0, g1, gd0, gd1) = extent(&gossan.outline);
    assert!(close(g0, along_c - RX, 1e-3) && close(g1, along_c + RX, 1e-3));
    assert!(close(gd0, top - 40.0, 1e-9) && close(gd1, top, 1e-9));
    assert_eq!(gossan.commodity.as_deref(), Some("c:iron"));
    // The lens-only body of the geology fixture keeps its lens and has no 3D zones.
    assert!(feature(&s, MINERAL_ID).zones.is_empty());
    assert!(feature(&s, MINERAL_ID).top_depth_m.is_some());
    // The specimen's dip domain dips north: no apparent dip on an east-west cut.
    let dip = s.features.iter().find(|f| f.kind == "dip_domain").unwrap();
    assert!(dip.apparent_dip_deg.unwrap().abs() < 1e-6);

    // Across strike (a meridian): the tilted cut leans, deepening toward the across side.
    let (s, _): (SectionResponse, Value) = env.json(&format!(
        "/api/v3/runs/{WAVE2}/epochs/2/section?lat0=-3&lon0={lon_c}&lat1=3&lon1={lon_c}&n=32"
    ));
    let f = feature(&s, RICH_ID);
    let along_c = 3f64.to_radians() * r;
    let body = &zone(f, "body").outline;
    let half_w = ((RY * psi.cos()).powi(2) + (RZ * psi.sin()).powi(2)).sqrt();
    let half_h = ((RY * psi.sin()).powi(2) + (RZ * psi.cos()).powi(2)).sqrt();
    let (a0, a1, d0, d1) = extent(body);
    assert!(
        ((a1 - a0) / (2.0 * half_w) - 1.0).abs() < 0.01,
        "{}",
        a1 - a0
    );
    assert!(
        ((d1 - d0) / (2.0 * half_h) - 1.0).abs() < 0.01,
        "{}",
        d1 - d0
    );
    let deepest = body.iter().max_by(|x, y| x[1].total_cmp(&y[1])).unwrap();
    assert!(
        deepest[0] > along_c,
        "dips toward +across (north): {deepest:?} vs {along_c}"
    );
    // The specimen dip domain (25 deg toward north) shows its full dip along a meridian.
    let (s, _): (SectionResponse, Value) = env.json(&format!(
        "/api/v3/runs/{WAVE2}/epochs/2/section?lat0=-3&lon0=0&lat1=5&lon1=0&n=16"
    ));
    let dip = s.features.iter().find(|f| f.kind == "dip_domain").unwrap();
    assert!(close(dip.apparent_dip_deg.unwrap(), 25.0, 1e-6));

    // The intrusive contact through its centre: aureole, then the pluton from roof to floor.
    let contact = m
        .anchored_headers
        .iter()
        .find(|h| h.kind_id == ANCHORED_KIND_INTRUSIVE_CONTACT)
        .unwrap();
    let (lat_k, lon_k) = lat_lon(contact.pos_unit);
    let (s, _): (SectionResponse, Value) = env.json(&format!(
        "/api/v3/runs/{WAVE2}/epochs/2/section?lat0={}&lon0={lon_k}&lat1={}&lon1={lon_k}&n=32",
        lat_k - 3.0,
        lat_k + 3.0
    ));
    let f = feature(&s, contact.stable_id);
    assert_eq!(
        f.zones.iter().map(|z| z.name.as_str()).collect::<Vec<_>>(),
        ["aureole", "pluton"]
    );
    assert_eq!((f.top_depth_m, f.bottom_depth_m), (Some(ROOF), Some(FLOOR)));
    let along_c = 3f64.to_radians() * r;
    let pluton = zone(f, "pluton");
    assert_eq!(pluton.rock_key.as_deref(), Some("deeptime:granite"));
    let (a0, a1, d0, d1) = extent(&pluton.outline);
    assert!(close(a0, along_c - AXES[1], 1e-2) && close(a1, along_c + AXES[1], 1e-2));
    assert!(close(d0, ROOF, 1e-6) && close(d1, FLOOR, 1e-6), "{d0} {d1}");
    let (b0, b1, e0, e1) = extent(&zone(f, "aureole").outline);
    assert!(close(b1 - a1, AUREOLE, 1e-2) && close(a0 - b0, AUREOLE, 1e-2));
    // The aureole reaches above the roof and is clipped at the surface.
    assert!(close(e0, 0.0, 1e-9) && close(e1, FLOOR + AUREOLE, 1e-6));
}

#[test]
fn probe_reports_the_structural_history_of_its_column() {
    let env = Env::new("wave2-probe");
    let (m, _) = save_wave2(&env);
    let (bx, bz) = ore_block(65_536);
    let (p, raw): (ProbeResponse, Value) = env.json(&format!(
        "/api/v3/runs/{WAVE2}/epochs/2/probe?bx={bx}&bz={bz}&proj=cube&circ=65536&sections=191"
    ));
    assert_keys::<ProbeResponse>(&raw);
    assert_keys::<StructureHistoryDto>(&raw["structure"]);
    let st = &p.structure;
    assert_eq!(st.cell, p.column.cell);
    let c = st.cell as usize;
    assert_eq!(st.fold_amplitude_m, Some(20.0 * (c % 7) as f64));
    assert_eq!(st.fault_throw_m, Some(10.0 * (c % 5) as f64));
    assert_eq!(st.deformation_events, Some((c % 4) as f64));
    // The specimen's dip domain (400 km footprint, 2.9 deg away) covers the column; its
    // contact (60 km footprint) does not.
    assert_eq!(st.records.len(), 1, "{:?}", st.records);
    let rec = &st.records[0];
    assert_keys::<StructureRecordDto>(&raw["structure"]["records"][0]);
    assert_eq!(
        (rec.kind.as_str(), rec.status.as_str()),
        ("dip_domain", "alive")
    );
    assert_eq!((rec.dip_deg, rec.azimuth_deg), (Some(25.0), Some(90.0)));
    assert_eq!(
        rec.formation_event.as_deref(),
        Some(hex_id(TRENCH_EVENT).as_str())
    );
    assert!(rec.distance_m < rec.footprint_radius_m);
    // A snapshot without the structure planes says so with nulls.
    save_geology(&env);
    let (g, _): (ProbeResponse, Value) = env.json(&format!(
        "/api/v3/runs/{GEOLOGY}/epochs/2/probe?bx={bx}&bz={bz}&proj=cube&circ=65536&sections=191"
    ));
    assert_eq!(
        (
            g.structure.fold_amplitude_m,
            g.structure.fault_throw_m,
            g.structure.deformation_events
        ),
        (None, None, None)
    );
    let _ = m;
}

#[test]
fn anchored_endpoint_passes_rich_mineral_payloads_through() {
    let env = Env::new("wave2-anchored");
    save_wave2(&env);
    let (a, _): (AnchoredResponse, Value) =
        env.json(&format!("/api/v3/runs/{WAVE2}/epochs/2/anchored"));
    let r = a
        .records
        .iter()
        .find(|r| r.stable_id == hex_id(RICH_ID))
        .unwrap();
    assert_eq!(r.kind, "mineral_body");
    assert_eq!(r.payload["primary_commodity"], "c:copper");
    assert_eq!(r.payload["scores"]["limiting"], "trap");
    assert_eq!(r.payload["body"]["zones"].as_array().unwrap().len(), 5);
    assert!(
        r.links
            .iter()
            .any(|l| l.role == "source_event" && l.stable_id == hex_id(TRENCH_EVENT))
    );
}

/// Node harness of the Wave 2A panels and overlays on the wave2 fixture: palettes, plate
/// motion arrows, the river network, rich site cards, the census panel, 3D bodies in the
/// section view and the probe's structural history.
const WAVE2_HARNESS: &str = r##"
class FakeNode {
  constructor(tag) {
    this.tagName = tag; this.children = []; this.attrs = {}; this.dataset = {}; this.style = {};
    this.listeners = {}; this.className = ""; this.ownText = ""; this.hidden = false;
    this.clientWidth = 400; this.clientHeight = 300; this.width = 0; this.height = 0;
  }
  appendChild(c) { this.children.push(c); return c; }
  replaceChildren(...c) { this.children = [...c]; }
  setAttribute(k, v) { this.attrs[k] = v; }
  addEventListener(t, f) { (this.listeners[t] ||= []).push(f); }
  querySelector() { return null; }
  getContext() { return recCtx; }
  getBoundingClientRect() { return { left: 0, top: 0, width: 400, height: 300 }; }
  get textContent() { return this.ownText + this.children.map((c) => c.textContent).join(" "); }
  set textContent(v) { this.children = []; this.ownText = String(v); }
}
const ctxCalls = [];
const recCtx = new Proxy({}, {
  get(t, k) {
    if (k === "createImageData") return (w, h) => ({ data: new Uint8ClampedArray(w * h * 4) });
    if (k === "createRadialGradient" || k === "createLinearGradient") return () => ({ addColorStop() {} });
    return (...args) => ctxCalls.push([k, ...args]);
  },
  set(t, k, v) { ctxCalls.push([`=${String(k)}`, v]); return true; },
});
globalThis.Node = FakeNode;
globalThis.document = {
  createElement: (t) => new FakeNode(t),
  createTextNode: (t) => { const n = new FakeNode("#text"); n.ownText = String(t); return n; },
};
globalThis.ResizeObserver = class { observe() {} };
globalThis.requestAnimationFrame = () => 0;
globalThis.window = { devicePixelRatio: 1 };

const { ApiClient } = await import("./api_client.js");
const L = await import("./legends.js");
const P = await import("./plates.js");
const R = await import("./rivers.js");
const S = await import("./sites.js");
const C = await import("./census.js");
const X = await import("./section_view.js");
const V = await import("./slicer_view.js");
const { Viewport } = await import("./viewport.js");
const { planeCell } = await import("./sphere.js");

const [base, run, factsPath] = process.argv.slice(2);
const { readFileSync } = await import("node:fs");
const facts = JSON.parse(readFileSync(factsPath, "utf8"));
const api = new ApiClient(base);
await api.bootstrap();
const out = {};
const summary = await api.summary(run, 2);
const n = summary.face_res;
const plane = async (f) => (await api.plane(run, 2, f)).values;

// Palettes: plate identity and the 18 land-cover classes.
const pp = L.paletteFor("tectonics.plate_id");
out.plateLabels = [pp.label(3), pp.label(0), pp.name];
out.plateDistinct = new Set([...Array(24).keys()].map((k) => pp.rgb(k).join(","))).size;
const lc = L.paletteFor("climate.land_cover_class");
out.landCover = [...Array(18).keys()].map((k) => [lc.label(k), lc.rgb(k)]);
out.landCoverName = [L.landCoverName(2), L.landCoverName(17), L.landCoverName(18), L.landCoverName(NaN)];
// Categorical plate ids are never blended, even with Smooth on, and the pointer names them.
const plateIds = await plane("tectonics.plate_id");
const canvas = new FakeNode("canvas");
canvas.clientWidth = 200; canvas.clientHeight = 200;
canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 200, height: 200 });
const vp = new Viewport(canvas, canvas, {});
vp.setMode("equirect");
vp.setSmooth(true);
vp.setSource({ values: plateIds, faceRes: n, key: "plates", unit: "label", kind: "categorical", palette: pp });
const hit = vp.probeAt(100, 100);
out.vpPlate = [vp.padded === null, hit.text, [...vp.cellRgb.slice(hit.cell * 3, hit.cell * 3 + 3)].join(",") === pp.rgb(plateIds[hit.cell]).join(",")];

// Plate motion arrows.
const east = await plane("tectonics.velocity_east_m_s");
const north = await plane("tectonics.velocity_north_m_s");
const samples = P.velocitySamples(east, north, n, 10);
const speeds = new Set(samples.map((s) => Math.round(s.cmYr * 1000) / 1000));
out.motion = [samples.length > 300, [...speeds].sort((a, b) => a - b), P.arrowSpacingDeg(0.5, 1), P.arrowSpacingDeg(1e3, 1)];
const eqProj = (d) => {
  const lat = Math.asin(d[1]); const lon = Math.atan2(d[0], d[2]);
  return [400 + (lon / Math.PI) * 400, 200 - (lat / Math.PI) * 400];
};
const eqView = { px: 1, degPerUnit: 180 / 400, project: eqProj, polyline() {} };
const eastward = samples.find((s) => s.cmYr > 4 && Math.abs(Math.asin(s.dir[1])) < 0.2);
const northward = samples.find((s) => s.cmYr > 2 && s.cmYr < 4 && Math.abs(Math.asin(s.dir[1])) < 0.6);
const se = P.arrowSegment(eastward, eqView, 2);
const sn = P.arrowSegment(northward, eqView, 2);
out.arrows = [se[2] > se[0], Math.abs(se[3] - se[1]) < 1e-6, Math.abs(Math.hypot(se[2] - se[0], se[3] - se[1]) - 2 * eastward.cmYr) < 1e-6,
  sn[3] < sn[1], Math.abs(sn[2] - sn[0]) < 1e-6];
const mo = new P.PlateMotionOverlay();
mo.on = true;
mo.setData({ east, north, faceRes: n });
mo.draw(recCtx, eqView);
out.motionDrawn = [mo.drawn > 20 && mo.drawn === P.velocitySamples(east, north, n, 30).length, mo.scale.stepDeg, Math.round(mo.scale.refPx)];

// River network, lakes, frozen lakes and salt flats.
const down = await plane("hydrology.downstream_cell");
const q = await plane("hydrology.discharge_m3_s");
const g = R.riverGraph(down, q, n);
out.rivers = [g.from.length, g.qMin, g.qMax, g.sinks.length, g.q[g.order[0]] <= g.q[g.order[g.order.length - 1]]];
out.ramp = [R.dischargeRamp(g.qMin, g.qMin, g.qMax), R.dischargeRamp(g.qMax, g.qMin, g.qMax), R.dischargeRamp(NaN, 1, 2)];
const lake = await plane("hydrology.lake_depth_m");
const evap = await plane("hydrology.evaporite_m");
const temp = await plane("climate.mean_temp_k");
const elev = await plane("surface.elevation_m");
const water = R.waterClasses(lake, evap, temp, elev, n);
out.water = [water[facts.lake], water[facts.frozen], water[facts.salt], water[facts.marine_evaporite]];
const ro = new R.RiversOverlay();
ro.on = true;
ro.setData({ downstream: down, discharge: q, lake, evaporite: evap, temp, elevation: elev, faceRes: n });
const front = { px: 1, degPerUnit: 90 / 400, project: (d) => (d[2] > 0.2 ? [400 + 400 * d[0], 400 - 400 * d[1]] : null), polyline() {} };
ro.draw(recCtx, front);
out.riversDrawn = ro.drawnLinks;
out.riverStats = ro.stats();
out.describe = [ro.describe(facts.lake), ro.describe(facts.frozen), ro.describe(facts.salt), ro.describe(facts.river)];
out.outline = R.cellOutline(n, facts.lake, 0.2).length;

// Rich site card and hover.
const anchored = await api.anchored(run, 2);
const events = await api.events(run, 2);
const byId = new Map(events.events.map((e) => [e.stable_id, e]));
const rich = anchored.records.find((r) => r.stable_id === facts.rich);
const sites = new S.SitesOverlay();
sites.setData(anchored);
const card = S.siteCard(rich, { eventsById: byId, sitesById: sites.byId, simTimeS: summary.sim_time_s, onEvent() {}, onSite() {}, onLookAt() {}, onSection() {} }).textContent;
out.card = ["Commodity and grade", "copper", "0.62 %", "Products (2)", "0.2 g/t", "Mineral system scorecard", "Limiting factor", "trap",
  "Body", "potassic core", "3.10 Mt", "Boundary born / trench", "1400 m to 3000 m below the surface"].map((k) => [k, card.includes(k)]);
out.hover = S.hoverText(rich, summary.sim_time_s);
out.grades = [S.gradeText({ grade_reported: 1.5, grade_reported_unit: "percent" }), S.gradeText({ grade_reported: 3, grade_reported_unit: "g/t" }),
  S.gradeText({ grade: 1, grade_reported: 1, grade_reported_unit: "mass_fraction" }), S.gradeText({ grade: 0.004 }), S.commodityName("c:crude_oil")];
out.symbols = ["supergene_cu_blanket", "impact_diamond", "impact_hydrothermal_cu_zn_au", "impact_basin_u"].map((k) => S.symbolOf(`mineral:${k}`).label);

// Census panel.
const census = await api.census(run, 2);
const cRoot = new FakeNode("div");
let solo = null;
const panel = new C.CensusPanel(cRoot, { onKind: (k) => { solo = k; } });
ctxCalls.length = 0;
panel.setData(census);
const cText = cRoot.textContent;
out.census = [cText.includes("Deposit census"), cText.includes("Porphyry Cu-Au"), cText.includes("All kinds"), cText.includes("kinds never formed (1 hidden)"),
  ctxCalls.some((c) => c[0] === "lineTo"), C.censusRows(census).map((r) => r.kind), C.censusLabel("porphyry_cu_au")];
const findBtn = (node) => node.tagName === "button" && node.listeners.click ? node : node.children.map(findBtn).find(Boolean);
findBtn(cRoot).listeners.click[0]();
out.censusSolo = solo;
const empty = new FakeNode("div");
new C.CensusPanel(empty).setData({ ...census, census_event: null, kinds: [], totals: null, history: [] });
out.censusEmpty = empty.textContent.includes("No mineral.deposit_census event");

// 3D bodies in the section view.
const section = await api.section(run, 2, { lat0: 0, lon0: -4, lat1: 0, lon1: 4, n: 64 });
const feat = section.features.find((f) => f.stable_id === facts.rich);
const secRoot = new FakeNode("div");
const sv = new X.SectionView(secRoot, { onTool() {}, onClear() {}, onExpand() {} });
sv.range = "strata";
sv.setData(section);
out.section = [feat.zones.map((z) => z.name), sv.drawnZones.length, sv.bodyScaleX > 1 && sv.bodyScaleY >= 1, sv.meta.textContent.includes("3D bodies cut by the section plane"),
  X.zoneKeys(section).map((k) => k[0])];
const core = sv.drawnZones.find((z) => z.zone.name === "potassic_core");
const cx = core.outer.reduce((a, p) => a + p[0], 0) / core.outer.length;
const cy = core.outer.reduce((a, p) => a + p[1], 0) / core.outer.length;
sv.hover({ clientX: cx, clientY: cy });
out.sectionHover = sv.read.textContent;
out.zoneRgb = [X.zoneRgb({ name: "gossan" }), X.zoneRgb({ name: "potassic_core", commodity: "c:copper" }), X.zoneRgb({ name: "x", position: "aureole" })];
out.inPolygon = [X.inPolygon([[0, 0], [2, 0], [2, 2], [0, 2]], 1, 1), X.inPolygon([[0, 0], [2, 0], [2, 2], [0, 2]], 3, 1)];

// Structural history in the probe inspector.
const probe = await api.probe(run, 2, { bx: facts.bx, bz: facts.bz, proj: "cube", circ: 65536, sections: 191 });
const st = V.structureSection(probe.structure, probe.sim_time_s).textContent;
out.structure = [st.includes("Structural history"), st.includes("dip domain"), st.includes("dips 25.0 deg toward 90.0 deg"), st.includes("fold amplitude (summed)"),
  probe.structure.records.length];
console.log(JSON.stringify(out));
"##;

#[test]
fn js_wave2_overlays_cards_census_sections_and_palettes() {
    // Wiring that holds even where node is missing.
    let html = ui::INDEX.body;
    for id in [
        "id=\"opt-rivers\"",
        "id=\"opt-motion\"",
        "id=\"motion-note\"",
        "id=\"rivers-legend\"",
        "id=\"rivers-note\"",
        "id=\"tab-census\"",
        "data-tab=\"census\"",
    ] {
        assert!(html.contains(id), "index.html lacks {id}");
    }
    for asset in ["rivers.js", "census.js"] {
        assert!(ui::find(asset).is_some(), "{asset} not served");
    }
    let app = ui::find("app.js").unwrap().body;
    for want in [
        "p.set(\"rivers\", \"1\")",
        "p.set(\"pv\", \"0\")",
        "k === \"h\"",
        "k === \"v\"",
        "new RiversOverlay()",
        "new PlateMotionOverlay()",
        "new CensusPanel(",
        "this.api.census(",
        "looks like ${name}",
        "setFieldLayers(summary)",
        "PLATE_VELOCITY",
        "RIVER_PLANES",
    ] {
        assert!(app.contains(want), "app.js lacks {want}");
    }

    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS wave2 harness skipped");
        return;
    };
    let env = Env::new("js-wave2");
    let (m, cells) = save_wave2(&env);
    let dir = temp_root("js-wave2");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("wave2.mjs"), WAVE2_HARNESS).unwrap();
    let n = m.face_res as usize;
    let river = (4 * n + 5) * n + 5;
    let (bx, bz) = ore_block(65_536);
    let facts = serde_json::json!({
        "lake": cells.lake, "frozen": cells.frozen, "salt": cells.salt,
        "marine_evaporite": cells.marine_evaporite, "river": river,
        "rich": hex_id(RICH_ID), "bx": bx, "bz": bz,
    });
    fs::write(dir.join("facts.json"), facts.to_string()).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("wave2.mjs")
        .arg(format!("http://{}", env.addr()))
        .arg(WAVE2)
        .arg("facts.json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "wave2 harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    eprintln!("wave2 harness: {got}");
    let f = |v: &Value| v.as_f64().unwrap();

    assert_eq!(
        got["plateLabels"],
        serde_json::json!(["Plate #3", "Plate #0", "plate identity"])
    );
    assert_eq!(got["plateDistinct"], 24);
    // The JS land-cover table is exactly deeptime-climate's LandCoverClass (names and v1 colours).
    let want: Vec<Value> = LandCoverClass::ALL
        .iter()
        .map(|c| serde_json::json!([c.name(), c.legend_rgb()]))
        .collect();
    assert_eq!(got["landCover"], Value::Array(want));
    assert_eq!(
        got["landCoverName"],
        serde_json::json!(["Boreal forest", "Deep ocean", null, null])
    );
    let vp = got["vpPlate"].as_array().unwrap();
    assert_eq!(
        vp[0], true,
        "categorical plate ids are never padded for bicubic"
    );
    assert!(vp[1].as_str().unwrap().starts_with("Plate #"));
    assert_eq!(vp[2], true);

    let motion = got["motion"].as_array().unwrap();
    assert_eq!(motion[0], true);
    assert_eq!(motion[1], serde_json::json!([3, 5]));
    assert_eq!((f(&motion[2]), f(&motion[3])), (30.0, 30.0));
    assert_eq!(
        got["arrows"],
        serde_json::json!([true, true, true, true, true])
    );
    let md = got["motionDrawn"].as_array().unwrap();
    assert_eq!(md[0], true);
    assert_eq!(f(&md[1]), 30.0);

    let rv = got["rivers"].as_array().unwrap();
    assert_eq!(rv[0], n * (n - 1));
    assert_eq!((f(&rv[1]), f(&rv[2])), (100.0, 100.0 * (n - 1) as f64));
    assert_eq!(rv[3], n, "one sink per row");
    assert_eq!(rv[4], true);
    assert_eq!(got["ramp"], serde_json::json!([0, 1, 0.5]));
    assert_eq!(got["water"], serde_json::json!([1, 2, 3, 0]));
    assert!(got["riversDrawn"].as_u64().unwrap() > 100);
    assert_eq!(got["riverStats"]["lakes"], 1);
    assert_eq!(got["riverStats"]["frozen"], 1);
    assert_eq!(got["riverStats"]["salt"], 1);
    let d = got["describe"].as_array().unwrap();
    assert!(
        d[0].as_str().unwrap().starts_with("lake 45.0 m deep"),
        "{}",
        d[0]
    );
    assert!(
        d[1].as_str().unwrap().starts_with("frozen lake"),
        "{}",
        d[1]
    );
    assert!(d[2].as_str().unwrap().starts_with("salt flat"), "{}", d[2]);
    assert_eq!(
        d[3].as_str().unwrap(),
        format!("river 600.0 m^3/s to cell {}", river + 1)
    );
    assert_eq!(got["outline"], 5);

    for item in got["card"].as_array().unwrap() {
        assert_eq!(item[1], true, "site card lacks {}", item[0]);
    }
    assert!(got["hover"].as_str().unwrap().contains("copper 0.62 %"));
    assert_eq!(
        got["grades"],
        serde_json::json!([
            "1.5 %",
            "3 g/t",
            "bulk (the ore is the commodity)",
            "0.4 % by mass",
            "crude oil"
        ])
    );
    assert_eq!(
        got["symbols"],
        serde_json::json!([
            "Supergene Cu blanket",
            "Impact diamond",
            "Impact hydrothermal Cu-Zn-Au",
            "Impact basin uranium"
        ])
    );

    let c = got["census"].as_array().unwrap();
    assert_eq!(&c[..5], &[true, true, true, true, true].map(Value::Bool));
    assert_eq!(c[5], serde_json::json!(["porphyry_cu_au", "bif"]));
    assert_eq!(c[6], "Porphyry Cu-Au");
    assert_eq!(got["censusSolo"], "porphyry_cu_au");
    assert_eq!(got["censusEmpty"], true);

    let s = got["section"].as_array().unwrap();
    assert_eq!(
        s[0],
        serde_json::json!([
            "body",
            "potassic_core",
            "phyllic",
            "propylitic_halo",
            "leached_cap",
            "gossan"
        ])
    );
    assert!(s[1].as_u64().unwrap() >= 6);
    assert_eq!(
        (s[2].clone(), s[3].clone()),
        (Value::Bool(true), Value::Bool(true))
    );
    for z in ["potassic core", "phyllic", "propylitic halo", "gossan"] {
        assert!(
            s[4].as_array().unwrap().iter().any(|x| x == z),
            "legend lacks {z}"
        );
    }
    assert!(
        got["sectionHover"]
            .as_str()
            .unwrap()
            .contains("potassic core (radial)  copper"),
        "{}",
        got["sectionHover"]
    );
    assert_eq!(got["zoneRgb"][0], serde_json::json!([160, 82, 45]));
    assert_eq!(got["zoneRgb"][1], serde_json::json!([217, 130, 43]));
    assert_eq!(got["zoneRgb"][2], serde_json::json!([255, 176, 112]));
    assert_eq!(got["inPolygon"], serde_json::json!([true, false]));
    assert_eq!(
        got["structure"],
        serde_json::json!([true, true, true, true, 1])
    );
    let _ = fs::remove_dir_all(&dir);
}
