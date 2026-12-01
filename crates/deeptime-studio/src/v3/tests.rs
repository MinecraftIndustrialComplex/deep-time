// SPDX-License-Identifier: MPL-2.0
//! v3 Studio integration tests over real TCP. Fixtures are the deterministic two-age specimen
//! saved into a temporary v3 run store; no simulation runs.

use super::api::*;
use super::launcher::{ChildRunLauncher, ChildRunLauncherConfig, ChildRunStatus};
use super::server::{StudioServerConfig, StudioV3Server};
use super::store::{
    StudioStoreConfig, StudioStoreService, estimate_read_model_bytes, validate_run_id,
};
use super::{ui, wire};
use deeptime_format::v3::dtva::{DtvaReader, Encoding, SECTION_VOLUME};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{
    AdvectionRule, AnchoredHeader, AnchoredKindId, CausalEvent, ContentHash, DenseFieldPlane,
    DiffSemantics, ErrorCode, FailureBundleHeader, FieldBuffer, FieldDType, FieldDesc, FieldId,
    FrameClass, ProjectionKind, ReadModel, Realization, RunId, SimEra, SplitMergeRule, StableId,
    VerticalBudget,
};
use deeptime_synth::v3::{MaterialEvaluator, SectionContent, WorldProjection, two_age_specimen};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

mod wave2;

const RUN: &str = "two-age";
const VARIANT: &str = "two-age-variant";
const NON_COMPARABLE_FIELD: &str = "studio_test.label_rgb";
const VARIANT_ROCK_CELLS: [usize; 7] = [0, 17, 300, 301, 777, 1024, 1535];
const REPLAY: &str = "deeptime-cli replay --store two-age --epoch 2 --stage tectonics";

fn temp_root(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Container saves fsync every blob. On Linux, tmpfs keeps that cost out of the test
    // budget; the stores and every assertion are identical on any filesystem.
    let shm = std::path::Path::new("/dev/shm");
    let base = if shm.is_dir() {
        shm.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!(
        "dt-studio-v3-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn failure_header() -> FailureBundleHeader {
    FailureBundleHeader {
        run_id: RunId(ContentHash::of_bytes(b"deeptime:fixture:two-age-specimen")),
        last_accepted_epoch: 1,
        failing_epoch: 2,
        failing_stage: "tectonics".to_string(),
        error_message: "NumericalDivergence: velocity residual 1e9".to_string(),
        baseline_hash: ContentHash::of_bytes(b"baseline"),
        offending_cells: vec![3, 14, 159],
        replay_command: REPLAY.to_string(),
    }
}

/// Epoch-1 specimen with a different run identity, seven altered surface rocks and one
/// non-comparable extension field.
fn variant_model() -> ReadModel {
    let mut m = two_age_specimen(1).unwrap();
    m.run_id = RunId(ContentHash::of_bytes(b"studio-test:variant"));
    let granite = m.material_catalog.resolve("granite").unwrap();
    let rock = m.field_catalog.get_by_name("surface.rock_id").unwrap().id;
    let FieldBuffer::U16(v) = &mut m.fields.get_mut(&rock).unwrap().buffer else {
        panic!("rock_id is U16");
    };
    for c in VARIANT_ROCK_CELLS {
        assert_ne!(v[c], granite.0);
        v[c] = granite.0;
    }
    let id = m
        .field_catalog
        .register(FieldDesc {
            id: FieldId(10_200),
            name: NON_COMPARABLE_FIELD.to_string(),
            dtype: FieldDType::U32,
            si_unit: "rgb".to_string(),
            frame: FrameClass::Derived,
            advection: AdvectionRule::None,
            split_merge: SplitMergeRule::NotApplicable,
            diff: DiffSemantics::NonComparable,
            owner_stage: "studio_test".to_string(),
        })
        .unwrap();
    let cells = m.cell_count();
    m.fields.insert(
        id,
        DenseFieldPlane {
            field_id: id,
            face_res: m.face_res,
            buffer: FieldBuffer::U32(vec![0x00ff_8800; cells]),
        },
    );
    m
}

struct Env {
    root: PathBuf,
    server: Option<StudioV3Server>,
    svc: Arc<StudioStoreService>,
}

impl Env {
    fn new(tag: &str) -> Self {
        let root = temp_root(tag);
        let store = ContainerStore::create(root.join(RUN)).unwrap();
        for epoch in [1, 2] {
            store
                .save_read_model(ContainerProfile::Run, &two_age_specimen(epoch).unwrap())
                .unwrap();
        }
        store
            .write_failure_bundle(
                &failure_header(),
                &serde_json::json!({ "residual": 1.0e9, "cells": [3, 14, 159] }),
            )
            .unwrap();
        ContainerStore::create(root.join(VARIANT))
            .unwrap()
            .save_read_model(ContainerProfile::Run, &variant_model())
            .unwrap();
        fs::create_dir(root.join("not-a-container")).unwrap();
        let svc = Arc::new(
            StudioStoreService::new(StudioStoreConfig::new(&root, 512 * 1024 * 1024)).unwrap(),
        );
        let server = StudioV3Server::start(StudioServerConfig::loopback(0), svc.clone()).unwrap();
        assert!(server.local_addr().ip().is_loopback());
        Self {
            root,
            server: Some(server),
            svc,
        }
    }

    fn addr(&self) -> SocketAddr {
        self.server.as_ref().unwrap().local_addr()
    }

    fn get(&self, target: &str) -> Resp {
        request(self.addr(), "GET", target)
    }

    fn json<T: DeserializeOwned>(&self, target: &str) -> (T, Value) {
        let r = self.get(target);
        assert_eq!(
            r.status,
            200,
            "{target}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(
            r.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        (
            serde_json::from_slice(&r.body).unwrap(),
            serde_json::from_slice(&r.body).unwrap(),
        )
    }

    fn error(&self, target: &str, status: u16) -> ErrorBody {
        let r = self.get(target);
        assert_eq!(
            r.status,
            status,
            "{target}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_keys::<ErrorBody>(&v);
        serde_json::from_value(v).unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// One raw HTTP/1.1 exchange. Every request carries a foreign `Origin` to prove the server
/// never reflects or grants it.
fn request(addr: SocketAddr, method: &str, target: &str) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\n\
         Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .map(|l| {
            let (k, v) = l.split_once(':').unwrap();
            (k.trim().to_ascii_lowercase(), v.trim().to_string())
        })
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .unwrap()
        .1
        .parse()
        .unwrap();
    assert_eq!(len, body.len());
    Resp {
        status,
        headers,
        body,
    }
}

/// The serialized object has exactly the fields the schema publishes for `T`.
fn assert_keys<T: ApiType>(v: &Value) {
    let got: BTreeSet<&str> = v
        .as_object()
        .unwrap_or_else(|| panic!("{} is not an object", T::NAME))
        .keys()
        .map(String::as_str)
        .collect();
    let want: BTreeSet<&str> = T::FIELDS.iter().map(|(k, _)| *k).collect();
    assert_eq!(got, want, "{} keys", T::NAME);
}

fn realization(proj: ProjectionKind, circ: i64, vertical: VerticalBudget) -> Realization {
    let mut r = Realization::orbis_mega(circ);
    r.projection = proj;
    r.vertical = vertical;
    r
}

fn evaluator(epoch: u64, circ: i64, vertical: VerticalBudget) -> MaterialEvaluator {
    let model = Arc::new(two_age_specimen(epoch).unwrap());
    let p = WorldProjection::new(
        realization(ProjectionKind::CubeCrossNet, circ, vertical),
        model.body_params.radius_m,
    )
    .unwrap();
    MaterialEvaluator::new(model, p).unwrap()
}

/// Net block at the centre of the +Z tile (the two-age ore site).
fn ore_block(circ: i64) -> (i64, i64) {
    let s = circ / 4;
    (s / 2, s + s / 2)
}

// ---------------------------------------------------------------------------------------------
// Network safety
// ---------------------------------------------------------------------------------------------

#[test]
fn loopback_server_never_grants_cors_and_is_read_only() {
    let env = Env::new("cors");
    for (method, target) in [
        ("GET", "/api/v3/layers"),
        ("GET", "/api/v3/runs"),
        ("GET", "/api/v3/nope"),
        ("POST", "/api/v3/runs"),
        ("OPTIONS", "/api/v3/runs"),
        ("DELETE", "/api/v3/runs/two-age"),
    ] {
        let r = request(env.addr(), method, target);
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.starts_with("access-control-")),
            "{method} {target} sent a CORS header: {:?}",
            r.headers
        );
        assert!(r.headers.iter().all(|(_, v)| !v.contains("evil.example")));
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        if method != "GET" {
            assert_eq!(r.status, 405);
            assert_eq!(r.header("allow"), Some("GET"));
        }
    }

    let err = StudioV3Server::start(
        StudioServerConfig {
            bind: "0.0.0.0:0".parse().unwrap(),
            allow_non_loopback: false,
        },
        env.svc.clone(),
    )
    .err()
    .expect("non-loopback bind must require the explicit opt-in");
    assert_eq!(err.code, ErrorCode::InvalidConfig);
}

// ---------------------------------------------------------------------------------------------
// Catalog, discovery, summaries
// ---------------------------------------------------------------------------------------------

#[test]
fn layers_endpoint_returns_the_canonical_58() {
    let env = Env::new("layers");
    let (resp, raw): (LayersResponse, Value) = env.json("/api/v3/layers");
    assert_keys::<LayersResponse>(&raw);
    assert_keys::<LayerDto>(&raw["layers"][0]);
    assert_eq!(resp.layer_count, 58);
    assert_eq!(resp.layers.len(), 58);
    let keys: BTreeSet<_> = resp.layers.iter().map(|l| l.key.as_str()).collect();
    assert_eq!(keys.len(), 58);
    let elev = resp.layers.iter().find(|l| l.key == "elevation_m").unwrap();
    assert_eq!(elev.si_unit, "m");
    assert_eq!(elev.diff, DiffSemantics::ContinuousSubtract);
    assert_eq!(elev.dependencies, vec!["surface.elevation_m".to_string()]);
    env.error("/api/v3/layers?extra=1", 400);
}

#[test]
fn runs_and_summaries_report_both_epochs_with_distinct_planets() {
    let env = Env::new("runs");
    let (runs, raw): (RunsResponse, Value) = env.json("/api/v3/runs");
    assert_keys::<RunsResponse>(&raw);
    assert_keys::<RunEntry>(&raw["runs"][0]);
    let ids: Vec<_> = runs.runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(ids, vec![RUN, VARIANT]);
    let run = &runs.runs[0];
    assert_eq!(run.profile, ContainerProfile::Run);
    assert_eq!(run.epochs, vec![1, 2]);
    assert_eq!(run.latest_epoch, 2);
    assert_eq!(runs.rejected.len(), 1);
    assert_eq!(runs.rejected[0].name, "not-a-container");
    assert!(runs.rejected[0].reason.contains("manifest.json"));

    let (s1, raw1): (EpochSummary, Value) = env.json("/api/v3/runs/two-age/epochs/1/summary");
    let (s2, _): (EpochSummary, Value) = env.json("/api/v3/runs/two-age/epochs/2/summary");
    assert_keys::<EpochSummary>(&raw1);
    assert_keys::<FieldSummary>(&raw1["fields"][0]);
    assert_keys::<AnchoredCount>(&raw1["anchored_counts"][0]);
    let p1 = two_age_specimen(1).unwrap().compute_planet_id();
    let p2 = two_age_specimen(2).unwrap().compute_planet_id();
    assert_ne!(p1, p2);
    assert_eq!(s1.planet_id, p1.0.to_hex());
    assert_eq!(s2.planet_id, p2.0.to_hex());
    assert_eq!(run.latest_planet_id, p2.0.to_hex());
    assert_eq!((s1.epoch, s2.epoch), (1, 2));
    assert_eq!(s1.era, "deep_time");
    assert_eq!(s1.face_res, 16);
    assert_eq!(s1.catalog_digest, s2.catalog_digest);
    assert!(s2.sim_time_s > s1.sim_time_s);
    let present: BTreeSet<_> = s1
        .fields
        .iter()
        .filter(|f| f.present)
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(
        present,
        BTreeSet::from([
            "surface.elevation_m",
            "surface.rock_id",
            "climate.mean_temp_k"
        ])
    );
    let ore = |s: &EpochSummary| {
        s.anchored_counts
            .iter()
            .find(|c| c.kind == "ore_deposit")
            .unwrap()
            .clone()
    };
    assert_eq!((ore(&s1).alive, ore(&s1).tombstoned), (1, 0));
    assert_eq!((ore(&s2).alive, ore(&s2).tombstoned), (0, 1));
    assert_eq!((s1.event_count, s2.event_count), (1, 2));

    let (entry, _): (RunEntry, Value) = env.json("/api/v3/runs/two-age");
    assert_eq!(&entry, run);
    env.error("/api/v3/runs/two-age/epochs/3/summary", 404);
    env.error("/api/v3/runs/two-age/epochs/x/summary", 400);
    env.error("/api/v3/runs/no-such-run/epochs/1/summary", 404);
}

// ---------------------------------------------------------------------------------------------
// Historical probe
// ---------------------------------------------------------------------------------------------

#[test]
fn historical_probe_pins_each_epoch_and_shows_the_tombstoned_ore() {
    let env = Env::new("probe");
    let circ = 65_536;
    let (bx, bz) = ore_block(circ);
    let probe = |epoch: u64| -> (ProbeResponse, Value) {
        env.json(&format!(
            "/api/v3/runs/two-age/epochs/{epoch}/probe?bx={bx}&bz={bz}&proj=cube&circ={circ}&sections=80"
        ))
    };
    let (a, raw) = probe(1);
    let (b, _) = probe(2);
    assert_keys::<ProbeResponse>(&raw);
    assert_keys::<ColumnDto>(&raw["column"]);
    assert_keys::<ProvenanceDto>(&raw["provenance"]);
    assert_keys::<AnchoredDto>(&raw["provenance"]["anchored"][0]);
    assert_keys::<EventDto>(&raw["provenance"]["events"][0]);
    assert_keys::<ViewDto>(&raw["view"]);
    assert_keys::<RealizationDto>(&raw["realization"]);
    assert_keys::<OreDto>(&raw["column"]["ore"]);

    let p1 = two_age_specimen(1).unwrap().compute_planet_id().0.to_hex();
    let p2 = two_age_specimen(2).unwrap().compute_planet_id().0.to_hex();
    assert_eq!(a.view.planet_id, p1);
    assert_eq!(b.view.planet_id, p2);
    assert_eq!((a.view.base_epoch, b.view.base_epoch), (1, 2));
    assert_eq!((a.epoch, b.epoch), (1, 2));
    assert_eq!(a.realization.sections, 80);

    // The column equals the evaluator's own base column at that epoch.
    for (resp, epoch) in [(&a, 1), (&b, 2)] {
        let ev = evaluator(epoch, circ, VerticalBudget::tall_80());
        let base = ev.evaluate_base_column(bx, bz).unwrap();
        assert_eq!(
            resp.view.realization_id,
            ev.view().realization_id.0.to_hex()
        );
        assert_eq!(resp.column.elevation_m, base.elevation_m);
        assert_eq!(resp.column.surface_y, base.surface_y);
        assert_eq!(resp.column.moho_y, base.moho_y);
        assert_eq!(resp.interior, base.interior);
        assert_eq!(resp.interior_samples.len(), 6);
        assert!(resp.provenance.events.iter().all(|e| e.epoch <= epoch));
        assert_eq!(resp.provenance.epoch, epoch);
        assert_eq!(resp.provenance.radius_m, DEFAULT_PROBE_RADIUS_M);
    }

    // Epoch 1: the deposit is live in the column and in the provenance.
    let ore1 = a.column.ore.as_ref().expect("ore present at epoch 1");
    assert!(ore1.grade > 0.5);
    assert_eq!(ore1.material.as_ref().unwrap().key, "deeptime:skarn");
    let rec = |r: &ProbeResponse| {
        r.provenance
            .anchored
            .iter()
            .find(|x| x.kind == "ore_deposit")
            .unwrap()
            .clone()
    };
    assert_eq!(rec(&a).status, "alive");
    assert_eq!(rec(&a).death_time_s, None);
    let kinds = |r: &ProbeResponse| -> Vec<String> {
        r.provenance.events.iter().map(|e| e.kind.clone()).collect()
    };
    assert_eq!(kinds(&a), vec!["mineral.skarn".to_string()]);

    // Epoch 2: the same record is tombstoned and no longer realized.
    assert!(b.column.ore.is_none());
    assert_eq!(rec(&b).stable_id, rec(&a).stable_id);
    assert_eq!(rec(&b).status, "tombstoned");
    assert!(rec(&b).death_time_s.is_some());
    assert_eq!(
        kinds(&b),
        vec![
            "mineral.skarn".to_string(),
            "mineral.ore_eroded".to_string()
        ]
    );
    let eroded = b
        .provenance
        .events
        .iter()
        .find(|e| e.kind == "mineral.ore_eroded")
        .unwrap();
    assert_eq!(eroded.causes, vec![rec(&b).stable_id]);

    // Explicit rejections.
    let base = format!("/api/v3/runs/two-age/epochs/1/probe?bx={bx}&bz={bz}&circ={circ}");
    env.error(&format!("{base}&proj=mercator"), 400);
    env.error(&format!("{base}&proj=cube&sections=96"), 400);
    env.error(&format!("{base}&proj=cube&typo=1"), 400);
    env.error(&format!("{base}&proj=cube&bx=1"), 400);
    env.error(
        &format!("/api/v3/runs/two-age/epochs/1/probe?bz={bz}&proj=cube&circ={circ}"),
        400,
    );
    // A cross-net void block is an explicit error, never a substituted column.
    env.error(
        &format!(
            "/api/v3/runs/two-age/epochs/1/probe?bx={}&bz={}&proj=cube&circ={circ}",
            circ / 4 + circ / 8,
            circ / 8
        ),
        400,
    );
}

// ---------------------------------------------------------------------------------------------
// Dual 3D Slicer DTVA stream
// ---------------------------------------------------------------------------------------------

#[test]
fn slice_streams_dtva_v2_matching_the_evaluator_at_80_and_191_sections() {
    let env = Env::new("slice");
    for (sections, circ, vertical) in [
        (80u32, 65_536i64, VerticalBudget::tall_80()),
        (191, 2_097_152, VerticalBudget::orbis_radial_191()),
    ] {
        let (bx, bz) = ore_block(circ);
        let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
        let r = env.get(&format!(
            "/api/v3/runs/two-age/epochs/1/slice?cx={cx}&cz={cz}&proj=cube&circ={circ}&sections={sections}"
        ));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(r.header("content-type"), Some("application/octet-stream"));
        assert_eq!(
            r.header("x-deeptime-section-count"),
            Some(sections.to_string().as_str())
        );

        let ev = evaluator(1, circ, vertical);
        let chunk = ev.compile_chunk_sections(cx, cz, None).unwrap();
        assert_eq!(chunk.sections.len(), sections as usize);
        // The server's bytes are exactly the encoding of the evaluator's chunk.
        assert_eq!(r.body, wire::encode_chunk(&chunk).unwrap());

        let mut reader = DtvaReader::new(r.body.as_slice()).unwrap();
        assert_eq!(reader.pin(), ev.view());
        assert_eq!(reader.section_count(), sections as u64);
        let (mut mixed, mut empty, mut idx) = (0, 0, 0);
        while let Some(sec) = reader.next_borrowed_section().unwrap() {
            let cs = &chunk.sections[idx];
            assert_eq!(sec.coords, [cx, i64::from(cs.y_base / 16), cz]);
            match &cs.content {
                SectionContent::EmptyAir => {
                    assert_eq!(sec.encoding(), Encoding::Empty);
                    assert!(sec.voxel(0).is_none());
                    empty += 1;
                }
                content => {
                    if matches!(content, SectionContent::Mixed(_)) {
                        mixed += 1;
                    }
                    for ly in 0..16 {
                        for z in 0..16 {
                            for x in 0..16 {
                                let want =
                                    wire::wire_voxel(&chunk.voxel(x, cs.y_base + ly, z).unwrap())
                                        .unwrap();
                                assert_eq!(sec.voxel(x + 16 * (z + 16 * ly as usize)), Some(want));
                            }
                        }
                    }
                }
            }
            idx += 1;
        }
        assert_eq!(idx, sections as usize);
        assert!(mixed > 0 && empty > 0, "mixed={mixed} empty={empty}");

        // Independent per-voxel path (no chunk compiler) through the ore column.
        let (lx, lz) = (bx.rem_euclid(16) as usize, bz.rem_euclid(16) as usize);
        let base = ev.evaluate_base_column(bx, bz).unwrap();
        let ore_y = base.ocean_floor_y - 3;
        let reader_body = r.body.clone();
        for y in [
            base.surface_y + 2,
            base.surface_y,
            ore_y,
            base.moho_y,
            vertical.min_y,
        ] {
            let want = wire::wire_voxel(&ev.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap())
                .unwrap();
            let rel = (y - vertical.min_y) as usize;
            let mut rd = DtvaReader::new(reader_body.as_slice()).unwrap();
            let mut sec = None;
            for _ in 0..=rel / 16 {
                sec = rd.next_borrowed_section().unwrap();
            }
            let got = sec
                .unwrap()
                .voxel(lx + 16 * (lz + 16 * (rel % 16)))
                .map(|v| v.material_id.0);
            assert_eq!(got.unwrap_or(wire::WIRE_AIR), want.material_id.0, "y={y}");
        }
        let ore_voxel = ev.evaluate_voxel_with_overlay(bx, ore_y, bz, None).unwrap();
        assert!(
            ore_voxel.ore_grade > 0.5,
            "ore realized in the slice column"
        );
    }
    env.error(
        "/api/v3/runs/two-age/epochs/1/slice?cx=0&cz=0&proj=cube&circ=65536",
        400,
    );
}

// ---------------------------------------------------------------------------------------------
// A/B diff
// ---------------------------------------------------------------------------------------------

#[test]
fn diff_respects_semantics_and_rejects_invalid_fields() {
    let env = Env::new("diff");
    let e1 = two_age_specimen(1).unwrap();
    let e2 = two_age_specimen(2).unwrap();

    // Explicit-age numeric diff on elevation.
    let (d, raw): (DiffResponse, Value) = env.json(
        "/api/v3/diff?run_a=two-age&epoch_a=1&run_b=two-age&epoch_b=2&field=surface.elevation_m",
    );
    assert_keys::<DiffResponse>(&raw);
    assert_keys::<ContinuousDiff>(&raw["continuous"]);
    assert_keys::<DiffSide>(&raw["a"]);
    assert_eq!(d.semantics, DiffSemantics::ContinuousSubtract);
    assert!(d.categorical.is_none());
    assert_eq!(d.delta_time_s, e2.sim_time_s - e1.sim_time_s);
    assert!(d.delta_time_s > 0.0);
    assert_eq!(d.cell_count, e1.cell_count());
    let id = e1
        .field_catalog
        .get_by_name("surface.elevation_m")
        .unwrap()
        .id;
    let (FieldBuffer::F32(va), FieldBuffer::F32(vb)) =
        (&e1.fields[&id].buffer, &e2.fields[&id].buffer)
    else {
        panic!("elevation is F32");
    };
    let c = d.continuous.unwrap();
    let want: Vec<f64> = va
        .iter()
        .zip(vb)
        .map(|(a, b)| f64::from(*b) - f64::from(*a))
        .collect();
    assert_eq!(c.values, want);
    assert!(c.min < 0.0, "erosion lowers land");
    assert!(c.changed_cells > 0);
    assert_eq!(c.non_finite_cells, 0);

    // Equal-time categorical diff on rock ids across two runs: exact mismatches only.
    let (r, raw): (DiffResponse, Value) = env.json(
        "/api/v3/diff?run_a=two-age&epoch_a=1&run_b=two-age-variant&epoch_b=1&field=surface.rock_id",
    );
    assert_keys::<CategoricalDiff>(&raw["categorical"]);
    assert_eq!(r.semantics, DiffSemantics::CategoricalExact);
    assert!(r.continuous.is_none());
    assert_eq!(r.delta_time_s, 0.0);
    let cat = r.categorical.unwrap();
    assert_eq!(cat.mismatch_count, VARIANT_ROCK_CELLS.len() as u64);
    let flagged: Vec<usize> = cat
        .mismatch_mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m == 1)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(flagged, VARIANT_ROCK_CELLS.to_vec());
    assert!(cat.mismatch_mask.iter().all(|m| *m <= 1));

    // Explicit rejections.
    let base = "/api/v3/diff?run_a=two-age&epoch_a=1&run_b=two-age&epoch_b=2";
    let e = env.error(&format!("{base}&field=surface.not_a_field"), 400);
    assert_eq!(e.error.code, "UnknownField");
    let e = env.error(&format!("{base}&field=carrier.age_s"), 400);
    assert_eq!(e.error.code, "UnknownField");
    assert!(e.error.message.contains("no stored plane"));
    env.error(base, 400);
    env.error(&format!("{base}&field=surface.rock_id&mode=lerp"), 400);
    let e = env.error(
        &format!(
            "/api/v3/diff?run_a=two-age-variant&epoch_a=1&run_b=two-age-variant&epoch_b=1\
             &field={NON_COMPARABLE_FIELD}"
        ),
        422,
    );
    assert!(e.error.message.contains("non_comparable"));
    env.error(
        "/api/v3/diff?run_a=two-age&epoch_a=1&run_b=two-age&epoch_b=9&field=surface.rock_id",
        404,
    );
}

// ---------------------------------------------------------------------------------------------
// Failure bundles and path traversal
// ---------------------------------------------------------------------------------------------

#[test]
fn failures_load_persisted_bundles_and_traversal_is_rejected() {
    let env = Env::new("failures");
    let (f, raw): (FailuresResponse, Value) = env.json("/api/v3/runs/two-age/failures");
    assert_keys::<FailuresResponse>(&raw);
    assert_keys::<FailureDto>(&raw["failures"][0]);
    assert_keys::<FailureHeaderDto>(&raw["failures"][0]["header"]);
    assert_eq!(f.failures.len(), 1);
    let b = &f.failures[0];
    let h = failure_header();
    assert_eq!(b.replay_command, REPLAY);
    assert_eq!(b.header.failing_stage, h.failing_stage);
    assert_eq!(b.header.failing_epoch, 2);
    assert_eq!(b.header.last_accepted_epoch, 1);
    assert_eq!(b.header.offending_cells, h.offending_cells);
    assert_eq!(b.header.run_identity, h.run_id.0.to_hex());
    assert_eq!(b.header.baseline_hash, h.baseline_hash.to_hex());
    assert_eq!(b.payload["residual"], 1.0e9);
    assert_eq!(b.bundle_id.len(), 64);

    let (empty, _): (FailuresResponse, Value) = env.json("/api/v3/runs/two-age-variant/failures");
    assert!(empty.failures.is_empty());

    for target in [
        "/api/v3/runs/../failures",
        "/api/v3/runs/..%2F..%2Fetc/failures",
        "/api/v3/runs/.hidden/failures",
        "/api/v3/runs/../epochs/1/summary",
        "/api/v3/runs/two-age%00/failures",
        "/api/v3/diff?run_a=../two-age&epoch_a=1&run_b=two-age&epoch_b=2&field=surface.rock_id",
    ] {
        let e = env.error(target, 400);
        assert_eq!(e.error.code, "InvalidConfig", "{target}");
    }
    env.error("/api/v3/runs/missing-run/failures", 404);
}

#[test]
fn run_id_validation_rejects_traversal_and_hidden_entries() {
    for ok in ["two-age", "run_01", "a.dtrun", "A-b_c.9"] {
        validate_run_id(ok).unwrap();
    }
    for bad in [
        "", ".", "..", "../x", "a/b", "a\\b", ".hidden", "a%2Fb", "a b", "a\0b", "é",
    ] {
        assert_eq!(
            validate_run_id(bad).unwrap_err().code,
            ErrorCode::InvalidConfig,
            "{bad:?}"
        );
    }
    assert!(validate_run_id(&"x".repeat(129)).is_err());
}

// ---------------------------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------------------------

#[test]
fn schema_endpoint_publishes_every_endpoint_and_type() {
    let env = Env::new("schema");
    let (s, raw): (ApiSchema, Value) = env.json("/api/v3/schema");
    assert_keys::<ApiSchema>(&raw);
    assert_keys::<EndpointDoc>(&raw["endpoints"][0]);
    assert_keys::<TypeDoc>(&raw["types"][0]);
    assert_eq!(s, schema());
    assert_eq!(s.api_version, API_VERSION);
    let paths: BTreeSet<_> = s.endpoints.iter().map(|e| e.path.as_str()).collect();
    for p in [
        "/api/v3/schema",
        "/api/v3/layers",
        "/api/v3/runs",
        "/api/v3/runs/{run_id}/epochs/{epoch}/summary",
        "/api/v3/runs/{run_id}/epochs/{epoch}/probe",
        "/api/v3/runs/{run_id}/epochs/{epoch}/slice",
        "/api/v3/diff",
        "/api/v3/runs/{run_id}/failures",
    ] {
        assert!(paths.contains(p), "{p}");
    }
    let names: BTreeSet<_> = s.types.iter().map(|t| t.name.as_str()).collect();
    for e in &s.endpoints {
        assert!(
            ["DTVA v2", "PNG 256x256"].contains(&e.response_type.as_str())
                || names.contains(e.response_type.as_str()),
            "{}",
            e.response_type
        );
    }
    let column = s.types.iter().find(|t| t.name == "ColumnDto").unwrap();
    let ore = column.fields.iter().find(|f| f.name == "ore").unwrap();
    assert_eq!(ore.ty, "Option<OreDto>");
    assert_eq!(s.voxel_wire_codes.len(), wire::RESERVED_CODES.len());
    assert!(
        s.voxel_wire_codes
            .iter()
            .all(|c| c.code >= wire::FIRST_RESERVED_CODE)
    );
}

// ---------------------------------------------------------------------------------------------
// Snapshot cache budget
// ---------------------------------------------------------------------------------------------

#[test]
fn snapshot_cache_evicts_unpinned_lru_and_rejects_pinned_overflow() {
    let root = temp_root("budget");
    let store = ContainerStore::create(root.join(RUN)).unwrap();
    for epoch in [1, 2] {
        store
            .save_read_model(ContainerProfile::Run, &two_age_specimen(epoch).unwrap())
            .unwrap();
    }
    let bytes = estimate_read_model_bytes(&two_age_specimen(1).unwrap());
    let svc = StudioStoreService::new(StudioStoreConfig::new(&root, bytes * 3 / 2)).unwrap();

    let pinned = svc.snapshot(RUN, 1).unwrap();
    assert!(Arc::ptr_eq(&pinned, &svc.snapshot(RUN, 1).unwrap()));
    let err = svc.snapshot(RUN, 2).unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceBudgetExceeded);
    let stats = svc.cache_stats().unwrap();
    assert_eq!((stats.entries, stats.pinned_bytes), (1, bytes));

    drop(pinned);
    let e2 = svc.snapshot(RUN, 2).unwrap();
    assert_eq!(e2.epoch, 2);
    let stats = svc.cache_stats().unwrap();
    assert_eq!(stats.entries, 1, "epoch 1 was evicted as unpinned LRU");
    assert!(stats.cached_bytes <= stats.max_cached_bytes);

    let tiny = StudioStoreService::new(StudioStoreConfig::new(&root, bytes / 2)).unwrap();
    assert_eq!(
        tiny.snapshot(RUN, 1).unwrap_err().code,
        ErrorCode::ResourceBudgetExceeded
    );
    assert_eq!(
        StudioStoreService::new(StudioStoreConfig::new(&root, 0))
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidConfig
    );
    fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------------------------
// Child-process runs
// ---------------------------------------------------------------------------------------------

#[test]
fn child_runs_are_isolated_processes_with_status_and_cancellation() {
    let root = temp_root("launcher");
    let runs_root = root.join("runs");
    fs::create_dir_all(&runs_root).unwrap();
    let launcher = ChildRunLauncher::new(ChildRunLauncherConfig {
        program: PathBuf::from("sh"),
        runs_root: runs_root.clone(),
        log_dir: root.join("logs"),
    })
    .unwrap();
    let sh = |script: &str| vec!["-c".to_string(), script.to_string(), "sh".to_string()];
    let wait = Duration::from_secs(10);

    // Exit code, with the store contract `--store <runs_root>/<run_id>` checked by the child.
    let ok = launcher
        .launch(
            "exit-run",
            &sh(r#"test "$1" = --store && test -d "$2" && echo started && exit 3"#),
        )
        .unwrap();
    assert_eq!(
        launcher.wait_timeout(ok, wait).unwrap(),
        ChildRunStatus::Exited { code: 3 }
    );
    let info = launcher
        .list()
        .unwrap()
        .into_iter()
        .find(|j| j.id == ok)
        .unwrap();
    assert_eq!(info.store_dir, runs_root.join("exit-run"));
    assert_eq!(fs::read_to_string(&info.stdout_log).unwrap(), "started\n");

    // A child killed from outside (as by the OOM killer) is a status, not a Studio crash.
    let oom = launcher.launch("oom-run", &sh("kill -9 $$")).unwrap();
    assert_eq!(
        launcher.wait_timeout(oom, wait).unwrap(),
        ChildRunStatus::Signaled { signal: 9 }
    );

    // Cancellation signals a running child.
    let long = launcher.launch("long-run", &sh("sleep 30")).unwrap();
    assert!(matches!(
        launcher.status(long).unwrap(),
        ChildRunStatus::Running { .. }
    ));
    assert_eq!(launcher.cancel(long).unwrap(), ChildRunStatus::Cancelled);
    assert_eq!(launcher.status(long).unwrap(), ChildRunStatus::Cancelled);
    // Cancelling a finished job reports its real end state.
    assert_eq!(
        launcher.cancel(ok).unwrap(),
        ChildRunStatus::Exited { code: 3 }
    );

    assert_eq!(
        launcher.launch("../escape", &sh("true")).unwrap_err().code,
        ErrorCode::InvalidConfig
    );
    fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------------------------
// Dense planes and geographic location
// ---------------------------------------------------------------------------------------------

#[test]
fn plane_endpoint_serves_stored_planes_exactly_and_is_published() {
    let env = Env::new("plane");
    let m = two_age_specimen(2).unwrap();
    for field in [
        "surface.elevation_m",
        "surface.rock_id",
        "climate.mean_temp_k",
    ] {
        let (p, raw): (PlaneResponse, Value) = env.json(&format!(
            "/api/v3/runs/two-age/epochs/2/plane?field={field}"
        ));
        assert_keys::<PlaneResponse>(&raw);
        let desc = m.field_catalog.get_by_name(field).unwrap();
        let buf = &m.fields[&desc.id].buffer;
        let want: Vec<f64> = (0..m.cell_count())
            .map(|i| match buf {
                FieldBuffer::F32(v) => f64::from(v[i]),
                FieldBuffer::F64(v) => v[i],
                FieldBuffer::U16(v) => f64::from(v[i]),
                FieldBuffer::U32(v) => f64::from(v[i]),
            })
            .collect();
        assert_eq!(p.field, field);
        assert_eq!(p.field_id, desc.id.0);
        assert_eq!(p.si_unit, desc.si_unit);
        assert_eq!(p.diff, desc.diff);
        assert_eq!((p.epoch, p.face_res), (2, m.face_res));
        assert_eq!(p.sim_time_s, m.sim_time_s);
        assert_eq!(p.cell_count, m.cell_count());
        assert_eq!(p.cell_order, CELL_ORDER);
        assert_eq!(p.non_finite_cells, 0);
        let got: Vec<f64> = p.values.iter().map(|v| v.unwrap()).collect();
        assert_eq!(got, want, "{field}");
        let min = want.iter().copied().fold(f64::INFINITY, f64::min);
        let max = want.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert_eq!((p.min, p.max), (Some(min), Some(max)));
    }
    let (p, _): (PlaneResponse, Value) =
        env.json("/api/v3/runs/two-age/epochs/1/plane?field=surface.rock_id");
    assert_eq!(p.dtype, "u16");
    assert_eq!(p.diff, DiffSemantics::CategoricalExact);
    // A non-comparable plane is still readable; only diffing it is undefined.
    let (nc, _): (PlaneResponse, Value) = env.json(&format!(
        "/api/v3/runs/two-age-variant/epochs/1/plane?field={NON_COMPARABLE_FIELD}"
    ));
    assert!(
        nc.values
            .iter()
            .all(|v| *v == Some(f64::from(0x00ff_8800u32)))
    );

    let base = "/api/v3/runs/two-age/epochs/1/plane";
    assert_eq!(
        env.error(&format!("{base}?field=surface.nope"), 400)
            .error
            .code,
        "UnknownField"
    );
    let e = env.error(&format!("{base}?field=carrier.age_s"), 400);
    assert!(
        e.error.message.contains("no stored plane"),
        "{}",
        e.error.message
    );
    env.error(base, 400);
    env.error(&format!("{base}?field=surface.rock_id&layer=x"), 400);
    env.error(
        "/api/v3/runs/two-age/epochs/7/plane?field=surface.rock_id",
        404,
    );
    env.error("/api/v3/runs/../epochs/1/plane?field=surface.rock_id", 400);

    let s = schema();
    let ep = s
        .endpoints
        .iter()
        .find(|e| e.path == "/api/v3/runs/{run_id}/epochs/{epoch}/plane")
        .expect("plane endpoint published");
    assert_eq!(ep.response_type, "PlaneResponse");
    assert_eq!(ep.query.len(), 1);
    assert!(ep.query[0].required && ep.query[0].name == "field");
    assert!(s.types.iter().any(|t| t.name == "PlaneResponse"));
    assert!(s.types.iter().any(|t| t.name == "LocateResponse"));
}

fn lat_lon(d: [f64; 3]) -> (f64, f64) {
    (d[1].asin().to_degrees(), d[0].atan2(d[2]).to_degrees())
}

#[test]
fn locate_inverts_every_projection_and_agrees_with_the_probe_column() {
    let env = Env::new("locate");
    let circ = 65_536i64;
    let m = two_age_specimen(1).unwrap();
    let s = circ / 4;
    for (proj, kind, blocks) in [
        (
            "cube",
            ProjectionKind::CubeCrossNet,
            vec![
                ore_block(circ),
                (s / 2, s / 2),
                (s / 2, 2 * s + s / 3),
                (s + 17, s + 1000),
                (3 * s + 5, 2 * s - 9),
                (4 * s - 1, s),
            ],
        ),
        (
            "strip",
            ProjectionKind::EquatorialStrip,
            vec![(0, 0), (s + 3, -s / 2 + 2), (3 * s, s / 2 - 1), (1234, 77)],
        ),
        (
            "cyl",
            ProjectionKind::Cylindrical,
            vec![
                (0, 0),
                (circ - 1, -circ / 4),
                (777, circ / 4 - 1),
                (circ / 2, -5),
            ],
        ),
    ] {
        let p = WorldProjection::new(
            realization(kind, circ, VerticalBudget::orbis_radial_191()),
            m.body_params.radius_m,
        )
        .unwrap();
        for (bx, bz) in blocks {
            let pt = p.block_to_sphere(bx, bz).unwrap();
            let (lat, lon) = lat_lon(pt.dir_unit);
            let (l, raw): (LocateResponse, Value) = env.json(&format!(
                "/api/v3/runs/two-age/epochs/1/locate?lat={lat}&lon={lon}&proj={proj}&circ={circ}"
            ));
            assert_keys::<LocateResponse>(&raw);
            assert_eq!((l.bx, l.bz), (bx, bz), "{proj} ({bx}, {bz})");
            assert_eq!((l.cx, l.cz), (bx.div_euclid(16), bz.div_euclid(16)));
            assert_eq!(l.projection, kind);
            assert_eq!(l.face, pt.face);
            assert!(l.offset_m < 1.0, "{proj} offset {}", l.offset_m);
            assert_eq!(l.cell, plane_cell(m.face_res, pt.dir_unit));
        }
    }

    // The located cell is the probe's own column cell.
    let (bx, bz) = ore_block(circ);
    let pt = WorldProjection::new(
        realization(
            ProjectionKind::CubeCrossNet,
            circ,
            VerticalBudget::tall_80(),
        ),
        m.body_params.radius_m,
    )
    .unwrap()
    .block_to_sphere(bx, bz)
    .unwrap();
    let (lat, lon) = lat_lon(pt.dir_unit);
    let (l, _): (LocateResponse, Value) = env.json(&format!(
        "/api/v3/runs/two-age/epochs/1/locate?lat={lat}&lon={lon}&proj=cube&circ={circ}"
    ));
    let (probe, _): (ProbeResponse, Value) = env.json(&format!(
        "/api/v3/runs/two-age/epochs/1/probe?bx={}&bz={}&proj=cube&circ={circ}&sections=80",
        l.bx, l.bz
    ));
    assert_eq!(probe.column.cell, l.cell);
    assert_eq!(probe.column.dir_unit, l.block_dir_unit);

    // An arbitrary point lands within one block of its block centre.
    let (l, _): (LocateResponse, Value) = env.json(&format!(
        "/api/v3/runs/two-age/epochs/1/locate?lat=12.5&lon=-71.25&proj=cube&circ={circ}"
    ));
    let block_m = std::f64::consts::TAU * m.body_params.radius_m / circ as f64;
    assert!(l.offset_m <= 2.0 * block_m, "offset {} m", l.offset_m);

    let base = format!("/api/v3/runs/two-age/epochs/1/locate?proj=cube&circ={circ}");
    env.error(&format!("{base}&lat=91&lon=0"), 400);
    env.error(&format!("{base}&lat=NaN&lon=0"), 400);
    env.error(&format!("{base}&lat=0"), 400);
    env.error(&format!("{base}&lat=0&lon=0&sections=80"), 400);
    let e = env.error(
        &format!("/api/v3/runs/two-age/epochs/1/locate?lat=89&lon=0&proj=strip&circ={circ}"),
        400,
    );
    assert!(
        e.error.message.contains("equatorial strip"),
        "{}",
        e.error.message
    );
}

// ---------------------------------------------------------------------------------------------
// Embedded workbench front end
// ---------------------------------------------------------------------------------------------

fn assert_ui_headers(r: &Resp, target: &str) {
    assert!(
        r.headers
            .iter()
            .all(|(k, _)| !k.starts_with("access-control-")),
        "{target} sent a CORS header: {:?}",
        r.headers
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        r.header("content-security-policy"),
        Some(ui::CONTENT_SECURITY_POLICY)
    );
    assert_eq!(r.header("x-frame-options"), Some("DENY"));
}

/// Relative ES-module imports of a script (`from "./x.js"` and `import "./x.js"`).
fn module_imports(js: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in ["from \"./", "import \"./"] {
        let mut rest = js;
        while let Some(i) = rest.find(marker) {
            rest = &rest[i + marker.len()..];
            let end = rest.find('"').unwrap();
            out.push(rest[..end].to_string());
            rest = &rest[end..];
        }
    }
    out
}

#[test]
fn workbench_shell_and_assets_are_served_offline_without_cors() {
    let env = Env::new("ui");
    for target in ["/", "/index.html"] {
        let r = env.get(target);
        assert_eq!(r.status, 200, "{target}");
        assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
        assert_ui_headers(&r, target);
        assert_eq!(r.body, ui::INDEX.body.as_bytes());
    }
    let html = ui::INDEX.body;
    assert!(html.contains("href=\"/ui/styles.css\""));
    assert!(html.contains("<script type=\"module\" src=\"/ui/app.js\"></script>"));

    let names: BTreeSet<&str> = ui::ASSETS.iter().map(|a| a.name).collect();
    for want in [
        "index.html",
        "styles.css",
        "app.js",
        "api_client.js",
        "dtva_decoder.js",
        "viewport.js",
        "slicer_view.js",
        "diff_and_failures.js",
        "raster.js",
        "planets.js",
        "plates.js",
    ] {
        assert!(names.contains(want), "{want} missing from the allowlist");
    }
    for asset in ui::ASSETS {
        let target = format!("/ui/{}", asset.name);
        let r = env.get(&target);
        assert_eq!(r.status, 200, "{target}");
        let want_type = match asset.name.rsplit('.').next().unwrap() {
            "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "html" => "text/html; charset=utf-8",
            other => panic!("unexpected asset extension {other}"),
        };
        assert_eq!(r.header("content-type"), Some(want_type), "{target}");
        assert_ui_headers(&r, &target);
        assert_eq!(r.body, asset.body.as_bytes(), "{target}");
        let body = asset.body;
        assert!(
            !body.contains("http://") && !body.contains("https://"),
            "{target} references an external URL"
        );
        assert!(
            !body.contains("//cdn") && !body.contains("@import"),
            "{target}"
        );
        assert!(
            !body.contains('\u{2014}') && !body.contains('\u{2013}'),
            "{target} contains an em or en dash"
        );
        assert!(
            body.contains("SPDX-License-Identifier: MPL-2.0"),
            "{target}"
        );
        // Every relative module import resolves inside the allowlist.
        for import in module_imports(body) {
            assert!(names.contains(import.as_str()), "{target} imports {import}");
        }
    }

    // The client only names endpoints the schema publishes.
    let client = ui::find("api_client.js").unwrap().body;
    let published: BTreeSet<String> = schema().endpoints.into_iter().map(|e| e.path).collect();
    let mut used = 0;
    let mut rest = client;
    while let Some(i) = rest.find("\"/api/v3/") {
        rest = &rest[i + 1..];
        let end = rest.find('"').unwrap();
        let path = &rest[..end];
        assert!(
            published.contains(path),
            "api_client.js calls unpublished {path}"
        );
        used += 1;
        rest = &rest[end..];
    }
    let mut all: Vec<&String> = published.iter().collect();
    all.retain(|p| !client.contains(&format!("\"{p}\"")));
    assert!(all.is_empty(), "endpoints without a client method: {all:?}");
    assert!(used >= published.len());

    // The decoder's reserved codes are exactly the wire codes.
    let dec = ui::find("dtva_decoder.js").unwrap().body;
    for (code, name, _) in wire::RESERVED_CODES {
        let line = format!("{}: 0x{code:04x},", name.to_uppercase());
        assert!(dec.contains(&line), "dtva_decoder.js lacks {line}");
    }
    assert!(dec.contains("export const FIRST_RESERVED_CODE = RESERVED.INNER_CORE;"));
    assert_eq!(wire::FIRST_RESERVED_CODE, wire::WIRE_INNER_CORE);

    // Only GET, and queries on assets are rejected rather than ignored.
    for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
        let r = request(env.addr(), method, "/");
        assert_eq!(r.status, 405, "{method} /");
    }
    env.error("/ui/app.js?v=2", 400);
}

#[test]
fn workbench_asset_paths_outside_the_allowlist_are_404() {
    let env = Env::new("ui-traversal");
    for target in [
        "/ui/../Cargo.toml",
        "/ui/..%2fCargo.toml",
        "/ui/%2e%2e/Cargo.toml",
        "/ui/%2e%2e%2fCargo.toml",
        "/ui/..",
        "/ui/",
        "/ui",
        "/ui/mod.rs",
        "/ui/APP.JS",
        "/ui/app.js/",
        "/ui/./app.js",
        "/ui/sub/app.js",
        "/ui/app.js%00",
        "/ui//etc/passwd",
        "/../Cargo.toml",
        "/index.htm",
        "/styles.css",
        "/src/v3/ui/app.js",
    ] {
        let r = env.get(target);
        assert_eq!(r.status, 404, "{target}");
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.starts_with("access-control-"))
        );
        assert_eq!(
            r.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        assert!(!String::from_utf8_lossy(&r.body).contains("[package]"));
    }
}

// ---------------------------------------------------------------------------------------------
// JavaScript DTVA v2 decoder
// ---------------------------------------------------------------------------------------------

fn find_node() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("node"))
        .find(|p| p.is_file())
}

/// SHA-256 hex over each voxel record re-encoded as its 15-byte DTVA word, in voxel order;
/// `"empty"` for an Empty section. The JS harness computes the same digest from its decode.
fn section_digest(sec: &deeptime_format::v3::dtva::Section<'_>) -> String {
    if sec.encoding() == Encoding::Empty {
        return "empty".to_string();
    }
    let mut bytes = Vec::with_capacity(SECTION_VOLUME * 15);
    for i in 0..SECTION_VOLUME {
        let v = sec.voxel(i).unwrap();
        bytes.extend_from_slice(&v.material_id.0.to_le_bytes());
        bytes.extend_from_slice(&v.ore_grade.to_le_bytes());
        bytes.push(u8::from(v.is_cave));
        bytes.extend_from_slice(&v.formation_id.0.to_le_bytes());
    }
    ContentHash::of_bytes(&bytes).to_hex()
}

const NODE_HARNESS: &str = r#"
import { readFileSync } from "node:fs";
import { decodeDtva, sha256, toHex, ENCODING_NAMES, DtvaError } from "./dtva_decoder.js";
import { planeCell } from "./sphere.js";
const [, , streamPath, dirsPath] = process.argv;
const bytes = new Uint8Array(readFileSync(streamPath));
const c = decodeDtva(bytes, { verify: true });
const sections = c.sections.map((s) => {
  if (s.encoding === 0) return { coords: s.coords, encoding: ENCODING_NAMES[s.encoding], digest: "empty" };
  const buf = new Uint8Array(4096 * 15);
  const dv = new DataView(buf.buffer);
  for (let i = 0; i < 4096; i++) {
    const v = s.voxel(i);
    dv.setUint16(i * 15, v.materialId, true);
    dv.setFloat32(i * 15 + 2, v.oreGrade, true);
    dv.setUint8(i * 15 + 6, v.isCave ? 1 : 0);
    dv.setBigUint64(i * 15 + 7, BigInt("0x" + v.formationId), true);
  }
  return { coords: s.coords, encoding: ENCODING_NAMES[s.encoding], digest: toHex(sha256(buf)) };
});
const corrupt = (at) => {
  const b = bytes.slice();
  b[at] ^= 1;
  try { decodeDtva(b); return "accepted"; } catch (e) { return e instanceof DtvaError ? e.message : "other:" + e.message; }
};
const dirs = JSON.parse(readFileSync(dirsPath, "utf8"));
console.log(JSON.stringify({
  version: c.version,
  pin: { ...c.pin, baseEpoch: Number(c.pin.baseEpoch), overlayEpoch: Number(c.pin.overlayEpoch) },
  sectionCount: c.sectionCount,
  minY: c.minY,
  maxY: c.maxY,
  tally: c.encodingTally,
  sections,
  abc: toHex(sha256(new TextEncoder().encode("abc"))),
  corruptHeader: corrupt(10),
  // First frame starts after the 126-byte header and 32-byte pin: flip a coordinate byte, then
  // the first payload byte (the bottom section is a Uniform core frame).
  corruptFrame: corrupt(126 + 32 + 3),
  corruptPayload: corrupt(126 + 32 + 33),
  corruptLength: corrupt(bytes.length - 32 - 8),
  truncated: (() => { try { decodeDtva(bytes.subarray(0, bytes.length - 1)); return "accepted"; } catch (e) { return e.message; } })(),
  cells: dirs.dirs.map((d) => planeCell(dirs.face_res, d)),
}));
"#;

#[test]
fn js_dtva_decoder_matches_the_rust_reader_bit_for_bit() {
    let node = find_node();
    let dir = temp_root("js-dtva");
    for name in ["dtva_decoder.js", "sphere.js"] {
        fs::write(dir.join(name), ui::find(name).unwrap().body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("harness.mjs"), NODE_HARNESS).unwrap();
    let m = two_age_specimen(1).unwrap();
    // Directions spread over every face plus exact face-boundary ties.
    let mut dirs: Vec<[f64; 3]> = vec![
        [1.0, 1.0, 0.0],
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [-1.0, -1.0, -1.0],
        [1.0, 1.0, 1.0],
        [0.0, 0.0, -1.0],
    ];
    for k in 0..200 {
        let t = k as f64 * 0.731;
        dirs.push([
            t.sin() * (1.3 * t).cos(),
            (0.7 * t).cos(),
            (2.1 * t).sin() + 0.1,
        ]);
    }
    let want_cells: Vec<u32> = dirs.iter().map(|d| plane_cell(m.face_res, *d)).collect();
    fs::write(
        dir.join("dirs.json"),
        serde_json::to_vec(&serde_json::json!({ "face_res": m.face_res, "dirs": dirs })).unwrap(),
    )
    .unwrap();

    for (circ, vertical) in [
        (65_536i64, VerticalBudget::tall_80()),
        (2_097_152, VerticalBudget::orbis_radial_191()),
    ] {
        let ev = evaluator(1, circ, vertical);
        let (bx, bz) = ore_block(circ);
        let chunk = ev
            .compile_chunk_sections(bx.div_euclid(16), bz.div_euclid(16), None)
            .unwrap();
        let stream = wire::encode_chunk(&chunk).unwrap();
        let mut reader = DtvaReader::new(stream.as_slice()).unwrap();
        let pin = reader.pin();
        let mut want = Vec::new();
        while let Some(sec) = reader.next_borrowed_section().unwrap() {
            let enc = match sec.encoding() {
                Encoding::Empty => "empty",
                Encoding::Uniform => "uniform",
                Encoding::Paletted => "paletted",
                Encoding::Dense => "dense",
            };
            want.push(serde_json::json!({
                "coords": sec.coords,
                "encoding": enc,
                "digest": section_digest(&sec),
            }));
        }
        assert_eq!(want.len(), vertical.section_count());
        let Some(node) = &node else {
            eprintln!("node not on PATH: JS decoder execution skipped (structural checks ran)");
            continue;
        };
        let path = dir.join(format!("stream-{circ}.dtva"));
        fs::write(&path, &stream).unwrap();
        let out = std::process::Command::new(node)
            .current_dir(&dir)
            .arg("harness.mjs")
            .arg(&path)
            .arg(dir.join("dirs.json"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "node harness failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got["version"], 2);
        assert_eq!(got["pin"]["planetId"], pin.planet_id.0.to_hex());
        assert_eq!(got["pin"]["realizationId"], pin.realization_id.0.to_hex());
        assert_eq!(got["pin"]["catalogDigest"], pin.catalog_digest.0.to_hex());
        assert_eq!(got["pin"]["baseEpoch"], pin.base_epoch);
        assert_eq!(got["pin"]["overlayEpoch"], pin.overlay_epoch);
        assert_eq!(got["sectionCount"], want.len());
        assert_eq!(got["minY"], vertical.min_y);
        assert_eq!(got["maxY"], vertical.max_y);
        assert_eq!(got["sections"], Value::Array(want));
        assert_eq!(
            got["abc"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(got["corruptHeader"], "DTVA header digest mismatch");
        for key in ["corruptFrame", "corruptPayload"] {
            assert_eq!(
                got[key], "DTVA section digest mismatch at ordinal 0",
                "{key}"
            );
        }
        // The top section is Empty air, so this byte is its payload length.
        assert_eq!(got["corruptLength"], "invalid DTVA tag or frame length");
        assert_ne!(got["truncated"], "accepted");
        let cells: Vec<u32> = serde_json::from_value(got["cells"].clone()).unwrap();
        assert_eq!(
            cells, want_cells,
            "JS planeCell differs from the API cell order"
        );
        let tally = &got["tally"];
        assert!(tally["paletted"].as_u64().unwrap() + tally["dense"].as_u64().unwrap() > 0);
        assert!(tally["empty"].as_u64().unwrap() > 0);
    }
    let _ = fs::remove_dir_all(&dir);
}

const CLIENT_HARNESS: &str = r#"
import { ApiClient, ApiError } from "./api_client.js";
const [, , base, circ, bx, bz, ysJson] = process.argv;
const api = new ApiClient(base);
const out = {};
const schema = await api.bootstrap();
out.api_version = schema.api_version;
out.layers = (await api.layers()).layer_count;
const runs = await api.runs();
out.runs = runs.runs.map((r) => r.run_id);
out.rejected = runs.rejected.map((r) => r.name);
const s = await api.summary("two-age", 1);
out.present = s.fields.filter((f) => f.present).map((f) => f.name).sort();
const p = await api.plane("two-age", 1, "surface.elevation_m");
out.plane = { n: p.values.length, isFloat64: p.values instanceof Float64Array, first: p.values[0], min: p.min };
const r = { proj: "cube", circ: Number(circ), sections: 80 };
const pr = await api.probe("two-age", 1, { bx: Number(bx), bz: Number(bz), ...r });
const loc = await api.locate("two-age", 1, { lat: Math.asin(pr.column.dir_unit[1]) * 180 / Math.PI,
  lon: Math.atan2(pr.column.dir_unit[0], pr.column.dir_unit[2]) * 180 / Math.PI, proj: "cube", circ: Number(circ) });
out.locate = [loc.bx, loc.bz, loc.cell, pr.column.cell];
const sl = await api.slice("two-age", 1, { cx: loc.cx, cz: loc.cz, ...r });
const lx = ((loc.bx % 16) + 16) % 16;
const lz = ((loc.bz % 16) + 16) % 16;
out.slice = { sections: sl.chunk.sectionCount, verified: sl.chunk.verified, minY: sl.chunk.minY,
  column: JSON.parse(ysJson).map((y) => { const v = sl.chunk.voxel(lx, y, lz); return [v.materialId, v.isCave, v.oreGrade]; }) };
const d = await api.diff({ run_a: "two-age", epoch_a: 1, run_b: "two-age-variant", epoch_b: 1, field: "surface.rock_id" });
out.diff = d.categorical.mismatch_count;
const f = await api.failures("two-age");
out.failures = f.failures.map((x) => x.header.failing_stage);
const refusal = async (fn) => { try { await fn(); return "accepted"; } catch (e) { return e instanceof ApiError ? [e.status, e.code] : String(e); } };
out.nonComparable = await refusal(() => api.diff({ run_a: "two-age-variant", epoch_a: 1, run_b: "two-age-variant", epoch_b: 1, field: "studio_test.label_rgb" }));
out.unknownParam = await refusal(() => api.json("/api/v3/runs/{run_id}/epochs/{epoch}/plane", { run_id: "two-age", epoch: 1 }, { field: "surface.rock_id", typo: 1 }));
out.missingParam = await refusal(() => api.json("/api/v3/diff", {}, { run_a: "two-age" }));
out.unpublished = await refusal(() => api.json("/api/v3/secret"));
out.missingPlane = await refusal(() => api.plane("two-age", 1, "carrier.age_s"));
out.jobs = await api.jobs();
out.launchReadOnly = await refusal(() => api.launchJob({ run_id: "x", preset: "earthlike", seed: 1, face_res: 8,
  duration_myr: 10, dt_myr: 5, finisher_steps: 0, threads: 1 }));
console.log(JSON.stringify(out));
"#;

#[test]
fn js_api_client_drives_every_endpoint_against_the_live_server() {
    let env = Env::new("js-client");
    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS client execution skipped");
        return;
    };
    let dir = temp_root("js-client");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("client.mjs"), CLIENT_HARNESS).unwrap();
    // Every module parses as an ES module.
    for a in ui::ASSETS.iter().filter(|a| a.name.ends_with(".js")) {
        let out = std::process::Command::new(&node)
            .current_dir(&dir)
            .args(["--check", a.name])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}: {}",
            a.name,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let circ = 65_536i64;
    let (bx, bz) = ore_block(circ);
    let ev = evaluator(1, circ, VerticalBudget::tall_80());
    let base = ev.evaluate_base_column(bx, bz).unwrap();
    let ys = [
        base.surface_y + 2,
        base.surface_y,
        base.ocean_floor_y,
        base.ocean_floor_y - 3,
        base.moho_y,
        VerticalBudget::tall_80().min_y,
    ];
    let want_column: Vec<(u16, bool, f64)> = ys
        .iter()
        .map(|&y| {
            let v = wire::wire_voxel(&ev.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap())
                .unwrap();
            (v.material_id.0, v.is_cave, f64::from(v.ore_grade))
        })
        .collect();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("client.mjs")
        .arg(format!("http://{}", env.addr()))
        .args([circ.to_string(), bx.to_string(), bz.to_string()])
        .arg(serde_json::to_string(&ys).unwrap())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "client harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    let m = two_age_specimen(1).unwrap();
    assert_eq!(got["api_version"], API_VERSION);
    assert_eq!(got["layers"], 58);
    assert_eq!(got["runs"], serde_json::json!([RUN, VARIANT]));
    assert_eq!(got["rejected"], serde_json::json!(["not-a-container"]));
    assert_eq!(
        got["present"],
        serde_json::json!([
            "climate.mean_temp_k",
            "surface.elevation_m",
            "surface.rock_id"
        ])
    );
    let elev = m
        .field_catalog
        .get_by_name("surface.elevation_m")
        .unwrap()
        .id;
    let FieldBuffer::F32(v) = &m.fields[&elev].buffer else {
        panic!("elevation is F32");
    };
    assert_eq!(got["plane"]["n"], m.cell_count());
    assert_eq!(got["plane"]["isFloat64"], true);
    assert_eq!(got["plane"]["first"], f64::from(v[0]));
    let loc: Vec<i64> = serde_json::from_value(got["locate"].clone()).unwrap();
    assert_eq!(&loc[..2], &[bx, bz]);
    assert_eq!(loc[2], loc[3], "locate cell equals the probe column cell");
    assert_eq!(got["slice"]["sections"], 80);
    assert_eq!(got["slice"]["verified"], true);
    assert_eq!(got["slice"]["minY"], VerticalBudget::tall_80().min_y);
    let column: Vec<(u16, bool, f64)> =
        serde_json::from_value(got["slice"]["column"].clone()).unwrap();
    assert_eq!(column, want_column);
    assert_eq!(column[0].0, wire::WIRE_AIR);
    assert!(column[3].2 > 0.5, "ore voxel");
    assert_eq!(got["diff"], VARIANT_ROCK_CELLS.len());
    assert_eq!(got["failures"], serde_json::json!(["tectonics"]));
    assert_eq!(
        got["nonComparable"],
        serde_json::json!([422, "InvalidConfig"])
    );
    assert_eq!(got["unknownParam"], serde_json::json!([0, "Contract"]));
    assert_eq!(got["missingParam"], serde_json::json!([0, "Contract"]));
    assert_eq!(got["unpublished"], serde_json::json!([0, "Contract"]));
    assert_eq!(
        got["missingPlane"],
        serde_json::json!([400, "UnknownField"])
    );
    assert_eq!(
        got["jobs"],
        serde_json::json!({ "enabled": false, "jobs": [] })
    );
    assert_eq!(got["launchReadOnly"][0], 405, "{}", got["launchReadOnly"]);
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// Interactive run launching (jobs API)
// ---------------------------------------------------------------------------------------------

/// Stand-in for `deeptime-cli`: records its argument list next to itself, fails like a
/// diverged engine for the `marslike` preset, and otherwise runs until cancelled.
const FAKE_CLI: &str = r#"#!/bin/sh
store=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--store" ]; then store="$a"; fi
  prev="$a"
done
printf '%s\n' "$@" > "$(dirname "$0")/args-$(basename "$store").txt"
case " $* " in
  *" marslike "*) echo "engine diverged: residual 1e9 at epoch 3" >&2; exit 2 ;;
esac
case " $* " in
  *" --resume "*|*" fork "*|*" --spec-json "*)
    printf '{"schema":"deeptime-progress-v1","pid":%s,"command":"run","status":"running","stage":"deep_time","epoch":2,"start_epoch":0,"total_epochs":5,"permille":400,"elapsed_s":3.5,"eta_s":12.5,"rss_bytes":1000000,"peak_rss_bytes":2000000,"run_id":null,"preset":"earthlike","seed":42,"face_res":8,"duration_myr":10.0,"dt_myr":5.0,"finisher_steps":3,"updated_unix_ms":1,"error":null}' "$$" > "$store/progress.json.tmp" && mv "$store/progress.json.tmp" "$store/progress.json" ;;
esac
exec sleep 30
"#;

/// One raw HTTP/1.1 exchange with explicit headers and body (no implicit `Origin`).
fn exchange(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nConnection: close\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|l| {
            let (k, v) = l.split_once(':').unwrap();
            (k.trim().to_ascii_lowercase(), v.trim().to_string())
        })
        .collect();
    Resp {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

struct JobsEnv {
    root: PathBuf,
    runs_root: PathBuf,
    bin_dir: PathBuf,
    server: Option<StudioV3Server>,
    read_only: Option<StudioV3Server>,
}

impl JobsEnv {
    fn new(tag: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root(tag);
        let runs_root = root.join("runs");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&runs_root).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let store = ContainerStore::create(runs_root.join(RUN)).unwrap();
        store
            .save_read_model(ContainerProfile::Run, &two_age_specimen(1).unwrap())
            .unwrap();
        let program = bin_dir.join("fake-deeptime-cli");
        fs::write(&program, FAKE_CLI).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let svc = Arc::new(
            StudioStoreService::new(StudioStoreConfig::new(&runs_root, 64 * 1024 * 1024)).unwrap(),
        );
        let launcher = Arc::new(
            ChildRunLauncher::new(ChildRunLauncherConfig {
                program,
                runs_root: runs_root.clone(),
                log_dir: root.join("logs"),
            })
            .unwrap(),
        );
        let server = StudioV3Server::start_with_launcher(
            StudioServerConfig::loopback(0),
            svc.clone(),
            launcher,
        )
        .unwrap();
        assert!(server.local_addr().ip().is_loopback());
        let read_only = StudioV3Server::start(StudioServerConfig::loopback(0), svc).unwrap();
        Self {
            root,
            runs_root,
            bin_dir,
            server: Some(server),
            read_only: Some(read_only),
        }
    }

    fn addr(&self) -> SocketAddr {
        self.server.as_ref().unwrap().local_addr()
    }

    fn same_origin(&self) -> Vec<(&'static str, String)> {
        let host = format!("127.0.0.1:{}", self.addr().port());
        vec![
            ("Host", host.clone()),
            ("Origin", format!("http://{host}")),
            ("Sec-Fetch-Site", "same-origin".to_string()),
            ("Content-Type", "application/json".to_string()),
        ]
    }

    fn post(&self, target: &str, body: &Value) -> Resp {
        let body = serde_json::to_vec(body).unwrap();
        let mut h = self.same_origin();
        h.push(("Content-Length", body.len().to_string()));
        exchange(self.addr(), "POST", target, &h, &body)
    }

    fn jobs(&self) -> JobsResponse {
        let r = request(self.addr(), "GET", "/api/v3/jobs");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_keys::<JobsResponse>(&v);
        for j in v["jobs"].as_array().unwrap() {
            assert_keys::<JobDto>(j);
        }
        serde_json::from_value(v).unwrap()
    }

    fn wait_status(&self, job_id: u64, status: &str) -> JobDto {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let job = self
                .jobs()
                .jobs
                .into_iter()
                .find(|j| j.job_id == job_id)
                .unwrap();
            if job.status == status || std::time::Instant::now() > deadline {
                assert_eq!(job.status, status, "{job:?}");
                return job;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for JobsEnv {
    fn drop(&mut self) {
        for s in [self.server.take(), self.read_only.take()]
            .into_iter()
            .flatten()
        {
            s.shutdown();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn launch_body(run_id: &str) -> Value {
    serde_json::json!({
        "run_id": run_id,
        "preset": "earthlike",
        "seed": 42,
        "face_res": 8,
        "duration_myr": 50.0,
        "dt_myr": 5.0,
        "finisher_steps": 3,
        "threads": 2,
    })
}

fn assert_no_cors(r: &Resp, what: &str) {
    assert!(
        r.headers
            .iter()
            .all(|(k, _)| !k.starts_with("access-control-")),
        "{what} sent a CORS header: {:?}",
        r.headers
    );
}

#[test]
fn jobs_api_launches_lists_and_cancels_isolated_children_same_origin_only() {
    let env = JobsEnv::new("jobs");
    assert_eq!(
        env.jobs(),
        JobsResponse {
            enabled: true,
            jobs: vec![]
        }
    );

    // Launch: 202 with the created job; the child gets exactly the `v3 run` contract.
    let r = env.post("/api/v3/jobs", &launch_body("live-earth"));
    assert_eq!(r.status, 202, "{}", String::from_utf8_lossy(&r.body));
    assert_no_cors(&r, "POST /api/v3/jobs");
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_keys::<JobDto>(&v);
    let job: JobDto = serde_json::from_value(v).unwrap();
    assert_eq!(
        (
            job.run_id.as_str(),
            job.status.as_str(),
            job.expected_epochs,
            job.committed_epochs
        ),
        ("live-earth", "running", 13, 0)
    );
    assert_eq!(
        (job.exit_code, job.signal, job.error_tail.clone()),
        (None, None, None)
    );
    assert_eq!(
        (job.preset.as_str(), job.seed, job.face_res, job.threads),
        ("earthlike", 42, 8, 2)
    );
    let args_file = env.bin_dir.join("args-live-earth.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !args_file.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let store = env.runs_root.join("live-earth");
    let mut want: Vec<String> = [
        "v3",
        "run",
        "--preset",
        "earthlike",
        "--seed",
        "42",
        "--face-res",
        "8",
        "--duration-myr",
        "50",
        "--dt-myr",
        "5",
        "--finisher-steps",
        "3",
        "--threads",
        "2",
        "--store",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    want.push(store.display().to_string());
    let got: Vec<String> = fs::read_to_string(&args_file)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(got, want);
    // Child logs never land inside runs_root.
    assert!(
        fs::read_dir(&store).unwrap().next().is_none(),
        "store holds only what the child writes"
    );
    let listed = env.jobs();
    assert_eq!(listed.jobs.len(), 1);
    assert_eq!(listed.jobs[0].status, "running");

    // A second job into the same run, or into an existing store, is refused.
    let dup = env.post("/api/v3/jobs", &launch_body("live-earth"));
    assert_eq!(dup.status, 400, "{}", String::from_utf8_lossy(&dup.body));
    let exists = env.post("/api/v3/jobs", &launch_body(RUN));
    assert_eq!(exists.status, 400);
    assert!(String::from_utf8_lossy(&exists.body).contains("manifest.json"));

    // Every field is validated strictly.
    let base = launch_body("v");
    let with = |k: &str, val: Value| {
        let mut b = base.clone();
        b[k] = val;
        b
    };
    let mut missing = base.clone();
    missing.as_object_mut().unwrap().remove("threads");
    let mut extra = base.clone();
    extra["typo_seed"] = Value::from(1);
    for (why, body) in [
        ("run id traversal", with("run_id", Value::from("../escape"))),
        ("hidden run id", with("run_id", Value::from(".hidden"))),
        ("preset", with("preset", Value::from("jupiterlike"))),
        ("face_res", with("face_res", Value::from(12))),
        ("face_res 48 not offered", with("face_res", Value::from(48))),
        ("duration 0", with("duration_myr", Value::from(0.0))),
        ("dt negative", with("dt_myr", Value::from(-5.0))),
        ("non-integer epochs", with("dt_myr", Value::from(7.0))),
        ("finisher", with("finisher_steps", Value::from(201))),
        ("threads 0", with("threads", Value::from(0))),
        ("threads 17", with("threads", Value::from(17))),
        ("seed negative", with("seed", Value::from(-1))),
        ("missing field", missing),
        ("unknown field", extra),
        ("not an object", Value::from(5)),
    ] {
        let r = env.post("/api/v3/jobs", &body);
        assert_eq!(r.status, 400, "{why}: {}", String::from_utf8_lossy(&r.body));
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_keys::<ErrorBody>(&v);
    }
    let mut h = env.same_origin();
    h.push(("Content-Length", "9".to_string()));
    assert_eq!(
        exchange(env.addr(), "POST", "/api/v3/jobs", &h, b"not json!").status,
        400
    );
    assert_eq!(
        env.jobs().jobs.len(),
        1,
        "no rejected request spawned a child"
    );
    assert!(
        !env.runs_root.join("v").exists(),
        "no rejected request created a store"
    );

    // Same-origin guard: foreign Origin, cross-site fetch metadata and DNS-rebinding Host.
    let port = env.addr().port();
    let body = serde_json::to_vec(&launch_body("csrf")).unwrap();
    let len = ("Content-Length", body.len().to_string());
    let ct = ("Content-Type", "application/json".to_string());
    let host = ("Host", format!("127.0.0.1:{port}"));
    for (why, headers) in [
        (
            "foreign origin",
            vec![host.clone(), ("Origin", "https://evil.example".to_string())],
        ),
        (
            "other port",
            vec![
                host.clone(),
                (
                    "Origin",
                    format!("http://127.0.0.1:{}", port.wrapping_add(1)),
                ),
            ],
        ),
        (
            "https origin",
            vec![
                host.clone(),
                ("Origin", format!("https://127.0.0.1:{port}")),
            ],
        ),
        (
            "null origin",
            vec![host.clone(), ("Origin", "null".to_string())],
        ),
        (
            "cross-site",
            vec![host.clone(), ("Sec-Fetch-Site", "cross-site".to_string())],
        ),
        (
            "same-site",
            vec![host.clone(), ("Sec-Fetch-Site", "same-site".to_string())],
        ),
        (
            "rebinding host",
            vec![
                ("Host", format!("evil.example:{port}")),
                ("Origin", format!("http://evil.example:{port}")),
            ],
        ),
        ("no host", vec![]),
    ] {
        let mut h = headers;
        h.push(ct.clone());
        h.push(len.clone());
        let r = exchange(env.addr(), "POST", "/api/v3/jobs", &h, &body);
        assert_eq!(r.status, 403, "{why}: {}", String::from_utf8_lossy(&r.body));
        assert_no_cors(&r, why);
        assert!(r.headers.iter().all(|(_, v)| !v.contains("evil.example")));
    }
    assert!(!env.runs_root.join("csrf").exists());
    // localhost spellings of the own origin are accepted.
    let mut h = vec![
        ("Host", format!("localhost:{port}")),
        ("Origin", format!("http://localhost:{port}")),
        ("Sec-Fetch-Site", "same-origin".to_string()),
        ct.clone(),
        len.clone(),
    ];
    let ok = exchange(env.addr(), "POST", "/api/v3/jobs", &h, &body);
    assert_eq!(ok.status, 202, "{}", String::from_utf8_lossy(&ok.body));
    let csrf_job: JobDto = serde_json::from_slice(&ok.body).unwrap();

    // Body bounds and media type.
    h = env.same_origin();
    h.push(("Content-Length", (16 * 1024 + 1).to_string()));
    assert_eq!(
        exchange(
            env.addr(),
            "POST",
            "/api/v3/jobs",
            &h,
            &[b' '; 16 * 1024 + 1]
        )
        .status,
        413
    );
    let mut h = env.same_origin();
    h.retain(|(k, _)| *k != "Content-Type");
    h.push(("Content-Type", "text/plain".to_string()));
    h.push(("Content-Length", body.len().to_string()));
    assert_eq!(
        exchange(env.addr(), "POST", "/api/v3/jobs", &h, &body).status,
        415
    );
    let mut h = env.same_origin();
    h.push(("Transfer-Encoding", "chunked".to_string()));
    assert_eq!(
        exchange(env.addr(), "POST", "/api/v3/jobs", &h, b"0\r\n\r\n").status,
        411
    );

    // Only the job endpoints accept POST; other methods stay 405.
    let r = env.post("/api/v3/runs", &Value::Null);
    assert_eq!(r.status, 405);
    for method in ["PUT", "DELETE", "OPTIONS", "PATCH"] {
        let r = request(env.addr(), method, "/api/v3/jobs");
        assert_eq!(r.status, 405, "{method}");
        assert_eq!(r.header("allow"), Some("GET, POST"));
        assert_no_cors(&r, method);
    }

    // Cancellation signals the child; unknown and malformed ids are refused.
    let r = env.post(&format!("/api/v3/jobs/{}/cancel", job.job_id), &Value::Null);
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let cancelled: JobDto = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(
        (cancelled.status.as_str(), cancelled.exit_code),
        ("cancelled", None)
    );
    let r = env.post(
        &format!("/api/v3/jobs/{}/cancel", csrf_job.job_id),
        &Value::Null,
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        env.post("/api/v3/jobs/999/cancel", &Value::Null).status,
        404
    );
    assert_eq!(
        env.post("/api/v3/jobs/abc/cancel", &Value::Null).status,
        400
    );
    let mut h = env.same_origin();
    h[1].1 = "https://evil.example".to_string();
    assert_eq!(
        exchange(env.addr(), "POST", "/api/v3/jobs/1/cancel", &h, b"").status,
        403
    );

    // A failing child is a job status with its diagnostics, not a Studio failure.
    let mut mars = launch_body("mars-fail");
    mars["preset"] = Value::from("marslike");
    let r = env.post("/api/v3/jobs", &mars);
    assert_eq!(r.status, 202);
    let failed_id = serde_json::from_slice::<JobDto>(&r.body).unwrap().job_id;
    let failed = env.wait_status(failed_id, "failed");
    assert_eq!(failed.exit_code, Some(2));
    assert!(
        failed
            .error_tail
            .as_deref()
            .unwrap_or("")
            .contains("engine diverged"),
        "{failed:?}"
    );
    // A cancelled run may be relaunched under a fresh id, and the old job list survives.
    let statuses: Vec<String> = env.jobs().jobs.into_iter().map(|j| j.status).collect();
    assert_eq!(statuses, ["cancelled", "cancelled", "failed"]);

    // The schema publishes the job endpoints and types.
    let s = schema();
    for (method, path, req) in [
        ("GET", "/api/v3/jobs", None),
        ("POST", "/api/v3/jobs", Some("LaunchJobRequest")),
        ("POST", "/api/v3/jobs/{job_id}/cancel", None),
    ] {
        let e = s
            .endpoints
            .iter()
            .find(|e| e.method == method && e.path == path)
            .unwrap_or_else(|| panic!("{method} {path} unpublished"));
        assert_eq!(e.request_type.as_deref(), req);
    }
    for t in ["JobDto", "JobsResponse", "LaunchJobRequest"] {
        assert!(s.types.iter().any(|x| x.name == t), "{t}");
    }

    // Without a launcher the same API is strictly read-only.
    let ro = env.read_only.as_ref().unwrap().local_addr();
    let r = request(ro, "GET", "/api/v3/jobs");
    assert_eq!(r.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.body).unwrap(),
        serde_json::json!({ "enabled": false, "jobs": [] })
    );
    let mut h = env.same_origin();
    h[0].1 = format!("127.0.0.1:{}", ro.port());
    h[1].1 = format!("http://127.0.0.1:{}", ro.port());
    h.push(("Content-Length", body.len().to_string()));
    let r = exchange(ro, "POST", "/api/v3/jobs", &h, &body);
    assert_eq!(r.status, 405);
    assert_eq!(r.header("allow"), Some("GET"));
    assert_no_cors(&r, "read-only POST");
    assert!(!env.runs_root.join("csrf-2").exists());
}

#[test]
fn launcher_reports_log_tails_and_cleans_up_after_a_failed_spawn() {
    let root = temp_root("launcher-extra");
    let runs_root = root.join("runs");
    fs::create_dir_all(&runs_root).unwrap();
    let missing = ChildRunLauncher::new(ChildRunLauncherConfig {
        program: root.join("no-such-binary"),
        runs_root: runs_root.clone(),
        log_dir: root.join("logs"),
    })
    .unwrap();
    let err = missing.launch("never", &[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::ExecutorFailure);
    assert!(
        !runs_root.join("never").exists(),
        "no empty store left behind"
    );

    let sh = ChildRunLauncher::new(ChildRunLauncherConfig {
        program: PathBuf::from("sh"),
        runs_root: runs_root.clone(),
        log_dir: root.join("logs"),
    })
    .unwrap();
    let script =
        "i=0; while [ $i -lt 400 ]; do echo line-$i; i=$((i+1)); done; echo last-words >&2; exit 4";
    let id = sh
        .launch(
            "tail-run",
            &["-c".to_string(), script.to_string(), "sh".to_string()],
        )
        .unwrap();
    assert_eq!(
        sh.wait_timeout(id, Duration::from_secs(10)).unwrap(),
        ChildRunStatus::Exited { code: 4 }
    );
    assert_eq!(sh.log_tail(id, 2048).unwrap(), "last-words");
    let quiet = sh
        .launch(
            "tail-out",
            &[
                "-c".to_string(),
                "i=0; while [ $i -lt 400 ]; do echo line-$i; i=$((i+1)); done".to_string(),
            ],
        )
        .unwrap();
    sh.wait_timeout(quiet, Duration::from_secs(10)).unwrap();
    let tail = sh.log_tail(quiet, 64).unwrap();
    assert!(tail.len() <= 64 && tail.ends_with("line-399"), "{tail:?}");
    let info = sh.info(quiet).unwrap();
    assert!(info.started_unix_s > 1_700_000_000);
    fs::remove_dir_all(&root).unwrap();
}

const JOBS_HARNESS: &str = r#"
import { ApiClient, ApiError } from "./api_client.js";
import { ageMyr, cachedLoad, eraLabel, LruCache } from "./time_player.js";
import { estimateRunSeconds, expectedEpochs, formatDuration, formatElapsed, QUICK_STARTS, slugRunId, validateLaunch } from "./run_launcher.js";
const [, , base] = process.argv;
const api = new ApiClient(base);
await api.bootstrap();
const out = {};
const refusal = async (fn) => { try { await fn(); return "accepted"; } catch (e) { return e instanceof ApiError ? [e.status, e.code] : String(e); } };
out.before = await api.jobs();
const req = { run_id: "js-run", preset: "earthlike", seed: 7, face_res: 8, duration_myr: 50, dt_myr: 5, finisher_steps: 3, threads: 2 };
out.clientCheck = validateLaunch(req);
out.expected = expectedEpochs(req);
const job = await api.launchJob(req);
out.launched = [job.status, job.run_id, job.expected_epochs];
out.listed = (await api.jobs()).jobs.map((j) => [j.run_id, j.status]);
out.cancelled = (await api.cancelJob(job.job_id)).status;
out.extraField = await refusal(() => api.launchJob({ ...req, extra: 1 }));
out.serverReject = await refusal(() => api.launchJob({ ...req, run_id: "js-run2", face_res: 12 }));
out.cancelWithBody = await refusal(() => api.json("/api/v3/jobs/{job_id}/cancel", { job_id: 1 }, {}, "POST", { x: 1 }));
out.unknownCancel = await refusal(() => api.cancelJob(999));
out.clientInvalid = [
  validateLaunch({ ...req, run_id: "../x" }) !== null,
  validateLaunch({ ...req, dt_myr: 7 }) !== null,
  validateLaunch({ ...req, threads: 9 }) !== null,
  validateLaunch({ ...req, finisher_steps: 131 }) !== null,
];
out.quick = QUICK_STARTS.map((q) => validateLaunch({ run_id: slugRunId({ ...q, seed: 3 }), preset: q.preset, seed: 3,
  face_res: q.face_res, duration_myr: q.duration_myr, dt_myr: 5, finisher_steps: 3, threads: 2 }));
const lru = new LruCache(2);
lru.set("a", 1); lru.set("b", 2); lru.get("a"); lru.set("c", 3);
out.lru = [...lru.map.keys()];
let loads = 0;
const cache = new LruCache(4);
await Promise.all([cachedLoad(cache, "k", async () => ++loads), cachedLoad(cache, "k", async () => ++loads)]);
await cachedLoad(cache, "bad", async () => { throw new Error("x"); }).catch(() => {});
await new Promise((r) => setTimeout(r, 0));
out.cached = [loads, cache.has("bad")];
out.age = ageMyr(3.15576e13 * 12.5);
out.era = [eraLabel("deep_time").text, eraLabel("recent_finisher").text];
out.est = [estimateRunSeconds(req), formatDuration(75), formatElapsed(1000, 1065 * 1000)];
console.log(JSON.stringify(out));
"#;

#[test]
fn js_api_client_launches_and_cancels_jobs_against_the_interactive_server() {
    let env = JobsEnv::new("js-jobs");
    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS jobs client execution skipped");
        return;
    };
    let dir = temp_root("js-jobs");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("jobs.mjs"), JOBS_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("jobs.mjs")
        .arg(format!("http://{}", env.addr()))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "jobs harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        got["before"],
        serde_json::json!({ "enabled": true, "jobs": [] })
    );
    assert_eq!(got["clientCheck"], Value::Null);
    assert_eq!(got["expected"], 13);
    assert_eq!(
        got["launched"],
        serde_json::json!(["running", "js-run", 13])
    );
    assert_eq!(got["listed"], serde_json::json!([["js-run", "running"]]));
    assert_eq!(got["cancelled"], "cancelled");
    assert_eq!(got["extraField"], serde_json::json!([0, "Contract"]));
    assert_eq!(
        got["serverReject"],
        serde_json::json!([400, "InvalidConfig"])
    );
    assert_eq!(got["cancelWithBody"], serde_json::json!([0, "Contract"]));
    assert_eq!(got["unknownCancel"][0], 404);
    assert_eq!(
        got["clientInvalid"],
        serde_json::json!([true, true, true, true])
    );
    assert!(
        got["quick"].as_array().unwrap().iter().all(Value::is_null),
        "{}",
        got["quick"]
    );
    assert_eq!(got["quick"].as_array().unwrap().len(), 7);
    assert_eq!(got["lru"], serde_json::json!(["a", "c"]));
    assert_eq!(got["cached"], serde_json::json!([1, false]));
    assert_eq!(got["age"], "12.50 Myr");
    assert_eq!(
        got["era"],
        serde_json::json!(["Deep Time", "Recent Finisher"])
    );
    assert_eq!(got["est"], serde_json::json!([7, "1m 15s", "1:05"]));
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// JavaScript map rendering: true colour, smooth sampling, hillshade
// ---------------------------------------------------------------------------------------------

const RENDER_HARNESS: &str = r#"
import { categorical, colorInto, colorOf, hypsometric, isRgb8, styleFor } from "./colormaps.js";
import { bilinear, cellDirs, faceXiEtaInto, ghostMap, hillshadeK, nearestCell, padPlane, reliefShade, terrainGradient } from "./raster.js";
import { cellCenterDir, dirToFaceXiEta, faceXiEtaToDir, planeCell } from "./sphere.js";
globalThis.ResizeObserver = class { observe() {} };
globalThis.requestAnimationFrame = () => 0;
const { Viewport } = await import("./viewport.js");
const out = {};

// Deterministic directions (xorshift) so the harness output is stable.
let seed = 0x9e3779b9;
const rnd = () => { seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0; return seed / 4294967296; };
const randDir = () => {
  const z = 2 * rnd() - 1;
  const t = 2 * Math.PI * rnd();
  const r = Math.sqrt(1 - z * z);
  return [r * Math.cos(t), r * Math.sin(t), z];
};

// rgb8 unpacking.
const triples = [[255, 0, 128], [12, 200, 7], [0, 0, 0], [255, 255, 255], [1, 2, 3], [128, 64, 32]];
const rgbStyle = styleFor({ key: "satellite_rgb climate.satellite_rgb", unit: "rgb8", kind: "rgb" });
out.rgbStyle = [rgbStyle.kind, styleFor({ unit: "rgb8" }).kind];
out.rgbDetect = [isRgb8({ si_unit: "rgb8" }), isRgb8({ field: "climate.satellite_rgb" }), isRgb8({ unit: "rgb8" }), isRgb8({ si_unit: "m", field: "surface.elevation_m" })];
out.rgb = triples.map(([r, g, b]) => colorOf(rgbStyle, (r << 16) | (g << 8) | b, 0, 0));
const buf = new Uint8ClampedArray(3);
out.rgbInto = triples.map(([r, g, b]) => { colorInto(rgbStyle, (r << 16) | (g << 8) | b, 0, 0, buf, 0); return [...buf]; });
out.rgbNoData = colorOf(rgbStyle, NaN, 0, 0);
out.hypso = [hypsometric(-11000), hypsometric(-0.0001), hypsometric(0), hypsometric(6000)].map((c) => c.map(Math.round));

// Allocation-free face lookup agrees with sphere.js.
let faceErr = 0;
const fxe = new Float64Array(3);
for (let k = 0; k < 4000; k++) {
  const d = randDir();
  const [f, xi, eta] = dirToFaceXiEta(d);
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  faceErr = Math.max(faceErr, f === fxe[0] ? Math.max(Math.abs(xi - fxe[1]), Math.abs(eta - fxe[2])) : 99);
  if (nearestCell(16, fxe[0], fxe[1], fxe[2]) !== planeCell(16, d)) faceErr = 99;
}
out.faceErr = faceErr;

// Ghost map: interior entries are the cell itself; ghost weights are a partition of unity on
// one neighbouring face, and each ghost direction lies just across the edge.
const n = 16;
const m = n + 2;
const gm = ghostMap(n);
const cellRad = Math.PI / 2 / n;
let interiorOk = true;
let weightErr = 0;
let ghostOneFace = true;
for (let f = 0; f < 6; f++) {
  for (let pj = 0; pj < m; pj++) {
    for (let pi = 0; pi < m; pi++) {
      const e = (f * m + pj) * m + pi;
      const i = pi - 1;
      const j = pj - 1;
      const w = gm.weights.subarray(e * 4, e * 4 + 4);
      weightErr = Math.max(weightErr, Math.abs(w[0] + w[1] + w[2] + w[3] - 1), ...[...w].map((x) => (x < 0 ? -x : 0)));
      if (i >= 0 && i < n && j >= 0 && j < n) {
        if (gm.cells[e * 4] !== (f * n + j) * n + i || w[0] !== 1) interiorOk = false;
        continue;
      }
      const faces = new Set([...gm.cells.subarray(e * 4, e * 4 + 4)].map((c) => Math.floor(c / (n * n))));
      if (faces.size !== 1 || faces.has(f)) ghostOneFace = false;
    }
  }
}
out.ghost = [interiorOk, weightErr < 1e-12, ghostOneFace];

// Bilinear: exact on a field linear in cell index, constant everywhere incl. edges and corners.
const lin = new Float64Array(6 * n * n);
for (let f = 0; f < 6; f++) for (let j = 0; j < n; j++) for (let i = 0; i < n; i++) lin[(f * n + j) * n + i] = 3 * i + 5 * j + 100 * f;
const linPad = padPlane(lin, n);
const at = (fx, fy) => [(fx + 0.5) * 2 / n - 1, (fy + 0.5) * 2 / n - 1];
out.linear = [bilinear(linPad, n, 4, ...at(2.25, 3.5)), bilinear(linPad, n, 4, ...at(7, 9)), bilinear(linPad, n, 1, ...at(10.75, 0.5))];
const flatPad = padPlane(new Float64Array(6 * n * n).fill(7), n);
let flatErr = 0;
for (let f = 0; f < 6; f++) for (const xi of [-1, -0.99, 0, 0.999, 1]) for (const eta of [-1, -0.97, 0.3, 1]) flatErr = Math.max(flatErr, Math.abs(bilinear(flatPad, n, f, xi, eta) - 7));
out.flatErr = flatErr;
const holes = new Float64Array(lin);
holes[(4 * n + 3) * n + 2] = NaN;
const holesPad = padPlane(holes, n);
out.nanNearest = bilinear(holesPad, n, 4, ...at(2.1, 2.9));
out.nanNeighbour = Number.isFinite(bilinear(holesPad, n, 4, ...at(1.4, 2.4)));

// Smooth global field: bilinear tracks it far better than nearest, across all face edges.
const axis = [0.3, 0.5, 0.81];
const al = Math.hypot(...axis);
const truth = (d) => (1000 * (d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2])) / al;
const field = new Float64Array(6 * n * n);
for (let c = 0; c < field.length; c++) field[c] = truth(cellCenterDir(n, c));
const fieldPad = padPlane(field, n);
let biErr = 0;
let nearErr = 0;
let edgeJump = 0;
for (let k = 0; k < 6000; k++) {
  const d = randDir();
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  biErr = Math.max(biErr, Math.abs(bilinear(fieldPad, n, fxe[0], fxe[1], fxe[2]) - truth(d)));
  nearErr = Math.max(nearErr, Math.abs(field[nearestCell(n, fxe[0], fxe[1], fxe[2])] - truth(d)));
}
for (let f = 0; f < 6; f++) {
  for (let s = 0; s < 40; s++) {
    const eta = -0.95 + 1.9 * (s / 39);
    // Two directions a hair inside face f and a hair across its +xi edge on the neighbour.
    const a = faceXiEtaToDir(f, 1 - 1e-7, eta);
    const b = faceXiEtaToDir(f, 1 + 1e-5, eta);
    faceXiEtaInto(a[0], a[1], a[2], fxe);
    const va = bilinear(fieldPad, n, fxe[0], fxe[1], fxe[2]);
    faceXiEtaInto(b[0], b[1], b[2], fxe);
    if (fxe[0] === f) edgeJump = 1e9;
    const vb = bilinear(fieldPad, n, fxe[0], fxe[1], fxe[2]);
    edgeJump = Math.max(edgeJump, Math.abs(va - vb));
  }
}
out.smooth = [biErr, nearErr, edgeJump];

// Hillshade gradient math.
out.hill = [hillshadeK(0, 0, 1), hillshadeK(0.8, -0.8, 1) > 1, hillshadeK(-0.8, 0.8, 1) < 1, hillshadeK(0.5, 0.5, 0)];
const dirs = cellDirs(n);
const plane = (fn) => { const p = new Float64Array(6 * n * n); for (let c = 0; c < p.length; c++) p[c] = fn([dirs[c * 3], dirs[c * 3 + 1], dirs[c * 3 + 2]]); return p; };
const centre = (4 * n + n / 2) * n + n / 2;
const east = plane((d) => 3000 + 2000 * d[0]);
const west = plane((d) => 3000 - 2000 * d[0]);
const north = plane((d) => 3000 + 2000 * d[1]);
const gE = terrainGradient(east, n);
const gN = terrainGradient(north, n);
out.gradE = [gE[centre * 2] / (2000 * cellRad), gE[centre * 2 + 1] / (2000 * cellRad)];
out.gradN = [gN[centre * 2] / (2000 * cellRad), gN[centre * 2 + 1] / (2000 * cellRad)];
out.shadeDir = [reliefShade(east, n)[centre] > 1, reliefShade(west, n)[centre] < 1, reliefShade(north, n)[centre] < 1];
const level = reliefShade(new Float64Array(6 * n * n).fill(500), n);
out.flatShade = Math.max(...level.map((k) => Math.abs(k - 1)));
const coast = plane((d) => (d[0] > 0 ? 100 : -4000));
const coastK = reliefShade(coast, n);
let landCoast = 0;
for (let c = 0; c < coast.length; c++) if (coast[c] > 0) landCoast = Math.max(landCoast, Math.abs(coastK[c] - 1));
out.landCoast = landCoast;
let edgeShade = 0;
const gEast = terrainGradient(east, n);
for (let c = 0; c < east.length; c++) edgeShade = Math.max(edgeShade, Math.hypot(gEast[c * 2], gEast[c * 2 + 1]) / (2000 * cellRad));
out.edgeShade = edgeShade;

// Viewport sampling: discrete planes are never blended, even with Smooth on.
const fakeCanvas = { addEventListener() {}, getContext: () => ({ clearRect() {}, fillRect() {}, putImageData() {}, createImageData: (w, h) => ({ data: new Uint8ClampedArray(w * h * 4) }) }), width: 64, height: 4 };
const vp = new Viewport(fakeCanvas, fakeCanvas, {});
vp.setMode("net");
const W = 192;
const H = 144;
const pixels = (opts) => {
  vp.setSmooth(opts.smooth);
  vp.setSource(opts.src);
  const d = new Uint8ClampedArray(W * H * 4);
  vp.rasterize(d, W, H, vp.layout(W, H), vp.basis());
  const set = new Set();
  for (let o = 0; o < d.length; o += 4) set.add(`${d[o]},${d[o + 1]},${d[o + 2]}`);
  return set;
};
const allowed = (colors) => new Set([...colors, "12,15,20", "20,24,31"]);
const subsetOf = (a, b) => [...a].every((x) => b.has(x));
const n8 = 8;
const codes = new Float64Array(6 * n8 * n8).map((_, c) => (c * 7) % 23);
const codeColors = allowed([...codes].map((v) => categorical(v).join(",")));
const steps8 = new Float64Array(6 * n8 * n8).map((_, c) => (c % 3) * 1500 - 1000);
const base = { faceRes: n8, unit: "1", key: "test", label: "t" };
const elevBase = { ...base, unit: "m", key: "elevation_m surface.elevation_m" };
const catSmooth = pixels({ smooth: true, src: { ...base, values: codes, kind: "categorical" } });
const maskSmooth = pixels({ smooth: true, src: { ...base, values: codes.map((v) => v & 1), kind: "mask", min: 0, max: 1 } });
const maskColors = allowed(["44,52,64", "255,138,30"]);
const angles = new Float64Array(6 * n8 * n8).map((_, c) => (c % 13) / 2 - 3);
const angSmooth = pixels({ smooth: true, src: { ...base, values: angles, kind: "angle", unit: "rad", min: -3.2, max: 3.2 } });
vp.setSource({ ...base, values: angles, kind: "angle", unit: "rad", min: -3.2, max: 3.2 });
const angColors = allowed([...angles].map((v) => colorOf(vp.style, v, -3.2, 3.2).join(",")));
const contSmooth = pixels({ smooth: true, src: { ...elevBase, values: steps8, kind: "continuous" } });
const contNearest = pixels({ smooth: false, src: { ...elevBase, values: steps8, kind: "continuous" } });
const contColors = allowed([...steps8].map((v) => hypsometric(v).map(Math.round).join(",")));
const packed = new Float64Array(6 * n8 * n8).map((_, c) => ((c * 37) % 256 << 16) | ((c * 11) % 256 << 8) | (c % 256));
const rgbNearest = pixels({ smooth: false, src: { ...base, values: packed, unit: "rgb8", kind: "rgb" } });
const rgbColors = allowed([...packed].map((v) => [(v >>> 16) & 255, (v >>> 8) & 255, v & 255].join(",")));
const rgbSmooth = pixels({ smooth: true, src: { ...base, values: packed, unit: "rgb8", kind: "rgb" } });
out.discrete = [subsetOf(catSmooth, codeColors), subsetOf(maskSmooth, maskColors), subsetOf(angSmooth, angColors), catSmooth.size > 10];
out.continuous = [subsetOf(contNearest, contColors), subsetOf(contSmooth, contColors), contSmooth.size > contNearest.size];
out.rgbView = [subsetOf(rgbNearest, rgbColors), subsetOf(rgbSmooth, rgbColors)];
vp.setSource({ ...elevBase, values: steps8, kind: "continuous", relief: { values: plane((d) => 3000 + 2000 * d[0]).subarray(0, 6 * n * n), faceRes: n, preset: "overlay" } });
out.reliefWired = vp.shade !== null && vp.shade.n === n;
console.log(JSON.stringify(out));
"#;

#[test]
fn js_map_renderer_unpacks_true_color_smooths_continuous_and_never_blends_discrete_planes() {
    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS render harness skipped");
        return;
    };
    let dir = temp_root("js-render");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("render.mjs"), RENDER_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("render.mjs")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "render harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    eprintln!("render harness: {got}");
    let f = |v: &Value| v.as_f64().unwrap();

    // rgb8 planes unpack exactly; they are never hashed into categorical colours.
    assert_eq!(got["rgbStyle"], serde_json::json!(["rgb", "rgb"]));
    assert_eq!(
        got["rgbDetect"],
        serde_json::json!([true, true, true, false])
    );
    let want = serde_json::json!([
        [255, 0, 128],
        [12, 200, 7],
        [0, 0, 0],
        [255, 255, 255],
        [1, 2, 3],
        [128, 64, 32]
    ]);
    assert_eq!(got["rgb"], want);
    assert_eq!(got["rgbInto"], want);
    assert_eq!(got["rgbNoData"], serde_json::json!([38, 42, 50]));
    assert_eq!(
        got["hypso"],
        serde_json::json!([[4, 13, 38], [188, 228, 238], [45, 106, 64], [248, 250, 252]])
    );

    // Allocation-free face lookup and the ghost ring match the projection.
    assert!(f(&got["faceErr"]) < 1e-12, "{}", got["faceErr"]);
    assert_eq!(got["ghost"], serde_json::json!([true, true, true]));

    // Bilinear interpolation.
    assert!(
        (f(&got["linear"][0]) - 424.25).abs() < 1e-9,
        "{}",
        got["linear"]
    );
    assert!((f(&got["linear"][1]) - (3.0 * 7.0 + 5.0 * 9.0 + 400.0)).abs() < 1e-9);
    assert!((f(&got["linear"][2]) - (3.0 * 10.75 + 5.0 * 0.5 + 100.0)).abs() < 1e-9);
    assert!(f(&got["flatErr"]) < 1e-9);
    assert_eq!(
        got["nanNearest"],
        Value::Null,
        "NaN nearest cell stays no data"
    );
    assert_eq!(got["nanNeighbour"], true);
    let (bi, near, jump) = (
        f(&got["smooth"][0]),
        f(&got["smooth"][1]),
        f(&got["smooth"][2]),
    );
    assert!(
        bi < 0.25 * near,
        "bilinear {bi} not much better than nearest {near}"
    );
    assert!(jump < 0.1 * near, "face-edge jump {jump} (nearest {near})");

    // Hillshade: flat is exactly 1, sun-facing slopes brighten, the gradient is metres per cell.
    assert_eq!(got["hill"], serde_json::json!([1, true, true, 1]));
    assert!((f(&got["gradE"][0]) - 1.0).abs() < 0.03, "{}", got["gradE"]);
    assert!(f(&got["gradE"][1]).abs() < 0.03, "{}", got["gradE"]);
    assert!(f(&got["gradN"][0]).abs() < 0.03, "{}", got["gradN"]);
    assert!((f(&got["gradN"][1]) - 1.0).abs() < 0.03, "{}", got["gradN"]);
    assert_eq!(got["shadeDir"], serde_json::json!([true, true, true]));
    assert!(f(&got["flatShade"]) < 1e-6);
    assert!(
        f(&got["landCoast"]) < 0.15,
        "coastline step shaded as a cliff: {}",
        got["landCoast"]
    );
    assert!(
        f(&got["edgeShade"]) < 1.1,
        "gradient spikes at face edges: {}",
        got["edgeShade"]
    );

    // Viewport: categorical, mask and angle pixels are always exact cell colours with Smooth on;
    // continuous and true colour blend only when Smooth is on.
    assert_eq!(got["discrete"], serde_json::json!([true, true, true, true]));
    assert_eq!(got["continuous"], serde_json::json!([true, false, true]));
    assert_eq!(got["rgbView"], serde_json::json!([true, false]));
    assert_eq!(got["reliefWired"], true);
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// JavaScript map rendering: bicubic, shoreline, planet limbs, plate boundary overlay
// ---------------------------------------------------------------------------------------------

const CUBIC_HARNESS: &str = r#"
import { colorOf, hypsometric, styleFor } from "./colormaps.js";
import { resolvePlanet, planetLook, PLANET_LOOKS } from "./planets.js";
import { neighbourTable, plateClassOf, plateGraph, PLATE_CLASSES } from "./plates.js";
import {
  bicubic, bicubicRgbInto, bilinear, cellDirs, CUBIC_RING, faceXiEtaInto, ghostMap, nearestCell, padPlane,
  padRgbBySide, shorelineGuide, shorelineRgbInto,
} from "./raster.js";
import { cellCenterDir, faceXiEtaToDir, planeCell } from "./sphere.js";
globalThis.ResizeObserver = class { observe() {} };
globalThis.requestAnimationFrame = () => 0;
globalThis.window = { devicePixelRatio: 1 };
const { Viewport } = await import("./viewport.js");
const out = {};

let seed = 0x2545f491;
const rnd = () => { seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0; return seed / 4294967296; };
const randDir = () => {
  const z = 2 * rnd() - 1;
  const t = 2 * Math.PI * rnd();
  const r = Math.sqrt(1 - z * z);
  return [r * Math.cos(t), r * Math.sin(t), z];
};
const fxe = new Float64Array(3);
const n = 16;
const cells = 6 * n * n;
const dirs = cellDirs(n);
const plane = (fn, nn = n) => {
  const dd = cellDirs(nn);
  const p = new Float64Array(6 * nn * nn);
  for (let c = 0; c < p.length; c++) p[c] = fn([dd[c * 3], dd[c * 3 + 1], dd[c * 3 + 2]]);
  return p;
};

// Ring-2 ghost map keeps the ring-1 invariants: interior entries are the cell, ghosts are a
// partition of unity read from one other face.
const m2 = n + 2 * CUBIC_RING;
const g2 = ghostMap(n, CUBIC_RING);
let ringOk = g2.weights.length === 6 * m2 * m2 * 4 && ghostMap(n) !== g2;
for (let e = 0; e < 6 * m2 * m2; e++) {
  const w = g2.weights.subarray(e * 4, e * 4 + 4);
  if (Math.abs(w[0] + w[1] + w[2] + w[3] - 1) > 1e-12 || [...w].some((x) => x < 0)) ringOk = false;
}
out.ring2 = ringOk;

// Bicubic is exact on fields linear in cell index and constant everywhere incl. edges/corners.
const lin = new Float64Array(cells);
for (let f = 0; f < 6; f++) for (let j = 0; j < n; j++) for (let i = 0; i < n; i++) lin[(f * n + j) * n + i] = 3 * i + 5 * j + 100 * f;
const lin2 = padPlane(lin, n, 1, CUBIC_RING);
const at = (fx, fy) => [(fx + 0.5) * 2 / n - 1, (fy + 0.5) * 2 / n - 1];
out.cubicLinear = [bicubic(lin2, n, 4, ...at(2.25, 3.5)), bicubic(lin2, n, 4, ...at(7, 9)), bicubic(lin2, n, 1, ...at(10.75, 1.5))];
const flat2 = padPlane(new Float64Array(cells).fill(7), n, 1, CUBIC_RING);
let flatErr = 0;
for (let f = 0; f < 6; f++) for (const xi of [-1, -0.99, 0, 0.999, 1]) for (const eta of [-1, -0.97, 0.3, 1]) flatErr = Math.max(flatErr, Math.abs(bicubic(flat2, n, f, xi, eta) - 7));
out.cubicFlat = flatErr;

// Smooth global field: bicubic beats bilinear, and both stay continuous across face edges.
const axis = [0.3, 0.5, 0.81];
const al = Math.hypot(...axis);
const truth = (d) => (1000 * Math.sin(2.2 * (d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]) / al));
const field = new Float64Array(cells);
for (let c = 0; c < cells; c++) field[c] = truth(cellCenterDir(n, c));
const f1 = padPlane(field, n);
const f2 = padPlane(field, n, 1, CUBIC_RING);
let biRms = 0;
let cuRms = 0;
const samples = 8000;
for (let k = 0; k < samples; k++) {
  const d = randDir();
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  const t = truth(d);
  biRms += (bilinear(f1, n, fxe[0], fxe[1], fxe[2]) - t) ** 2;
  cuRms += (bicubic(f2, n, fxe[0], fxe[1], fxe[2]) - t) ** 2;
}
biRms = Math.sqrt(biRms / samples);
cuRms = Math.sqrt(cuRms / samples);
let edgeJump = 0;
let biJump = 0;
for (let f = 0; f < 6; f++) {
  for (let s = 0; s < 40; s++) {
    const eta = -0.95 + 1.9 * (s / 39);
    const a = faceXiEtaToDir(f, 1 - 1e-7, eta);
    const b = faceXiEtaToDir(f, 1 + 1e-5, eta);
    faceXiEtaInto(a[0], a[1], a[2], fxe);
    const va = bicubic(f2, n, fxe[0], fxe[1], fxe[2]);
    faceXiEtaInto(b[0], b[1], b[2], fxe);
    if (fxe[0] === f) edgeJump = 1e9;
    edgeJump = Math.max(edgeJump, Math.abs(va - bicubic(f2, n, fxe[0], fxe[1], fxe[2])));
    faceXiEtaInto(a[0], a[1], a[2], fxe);
    const la = bilinear(f1, n, fxe[0], fxe[1], fxe[2]);
    faceXiEtaInto(b[0], b[1], b[2], fxe);
    biJump = Math.max(biJump, Math.abs(la - bilinear(f1, n, fxe[0], fxe[1], fxe[2])));
  }
}
// Slope continuity along a line on face 4: bilinear has a kink at every cell centre, bicubic
// is C1, so its largest step-to-step slope change is far smaller.
const kinks = (pad, fn) => {
  let prev = null;
  let worst = 0;
  const h = 1 / 2000;
  let last = fn(pad, n, 4, -0.6, 0.137);
  for (let k = 1; k <= 1200; k++) {
    const v = fn(pad, n, 4, -0.6 + k * h, 0.137);
    const slope = (v - last) / h;
    if (prev !== null) worst = Math.max(worst, Math.abs(slope - prev));
    prev = slope;
    last = v;
  }
  return worst;
};
out.cubicSmooth = [cuRms, biRms, edgeJump, kinks(f2, bicubic), kinks(f1, bilinear), biJump];

// Cliffs: no overshoot, no new extrema, never outside the four nearest cells.
const step = plane((d) => (d[0] + 0.3 * d[1] > 0.1 ? 2500 : -3800));
const step2 = padPlane(step, n, 1, CUBIC_RING);
let overshoot = 0;
for (let k = 0; k < 20000; k++) {
  const d = randDir();
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  const v = bicubic(step2, n, fxe[0], fxe[1], fxe[2]);
  overshoot = Math.max(overshoot, v - 2500, -3800 - v);
}
out.cubicOvershoot = overshoot;
// NaN: nearest no-data stays no data; a no-data tap further out falls back to finite bilinear.
const holes = new Float64Array(lin);
holes[(4 * n + 3) * n + 2] = NaN;
const holes2 = padPlane(holes, n, 1, CUBIC_RING);
out.cubicNan = [bicubic(holes2, n, 4, ...at(2.1, 2.9)), Number.isFinite(bicubic(holes2, n, 4, ...at(1.4, 2.4))), Number.isFinite(bicubic(holes2, n, 4, ...at(0.6, 1.6)))];

// RGB bicubic: exact on flat colour, clamped per channel.
const rgbFlat = padPlane(new Float64Array(cells * 3).map((_, k) => [40, 120, 200][k % 3]), n, 3, CUBIC_RING);
const px = new Float64Array(3);
let rgbFlatErr = 0;
for (let k = 0; k < 500; k++) {
  const d = randDir();
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  bicubicRgbInto(rgbFlat, n, fxe[0], fxe[1], fxe[2], px, 0);
  rgbFlatErr = Math.max(rgbFlatErr, Math.abs(px[0] - 40), Math.abs(px[1] - 120), Math.abs(px[2] - 200));
}
out.rgbFlat = rgbFlatErr;

// Shoreline: land cells brown, sea cells blue, on a tilted coast. With the guide every pixel is
// pure land or pure sea, and it is land exactly where the bicubic elevation is >= 0. Without
// it the coast blends into a muddy halo.
const LAND = [150, 112, 60];
const SEA = [18, 62, 140];
const coastElev = plane((d) => 1800 * (d[0] + 0.35 * d[1] - 0.12 * d[2]));
const coastRgb = new Float64Array(cells * 3);
for (let c = 0; c < cells; c++) coastRgb.set(coastElev[c] >= 0 ? LAND : SEA, c * 3);
const coastPadPlain = padPlane(coastRgb, n, 3, CUBIC_RING);
const guide = shorelineGuide(coastElev, n);
const coastPad = padRgbBySide(coastRgb, n, guide, coastElev);
const elevPad = padPlane(coastElev, n, 1, CUBIC_RING);
let pure = 0;
let sideErr = 0;
let muddyGuided = 0;
let muddyPlain = 0;
let coastal = 0;
const isPure = (p) => [LAND, SEA].some((q) => Math.abs(p[0] - q[0]) + Math.abs(p[1] - q[1]) + Math.abs(p[2] - q[2]) < 1e-9);
for (let k = 0; k < 30000; k++) {
  const d = randDir();
  faceXiEtaInto(d[0], d[1], d[2], fxe);
  const z = shorelineRgbInto(coastPad, guide, n, fxe[0], fxe[1], fxe[2], px, 0);
  const zz = bicubic(elevPad, n, fxe[0], fxe[1], fxe[2]);
  if (Math.abs(z - zz) > 1e-9) sideErr++;
  if (Math.abs(zz) < 400) coastal++;
  if (isPure(px)) pure++;
  else muddyGuided++;
  const want = zz >= 0 ? LAND : SEA;
  if (Math.abs(px[0] - want[0]) > 1e-9) sideErr++;
  bicubicRgbInto(coastPadPlain, n, fxe[0], fxe[1], fxe[2], px, 0);
  if (!isPure(px)) muddyPlain++;
}
out.shoreline = [muddyGuided, sideErr, muddyPlain > 200, coastal > 200];

// The shoreline contour is smooth: along the coast, the land/sea crossing found by bisection on
// the pixel decision moves continuously (no cell-sized jumps) across a whole face.
let worstJump = 0;
let prevCross = null;
for (let s = 0; s <= 400; s++) {
  const eta = -0.9 + 1.8 * (s / 400);
  // Face 0 (+X) is all land; take face 4 (+Z) where x crosses zero.
  let a = -1;
  let b = 1;
  const landAt = (xi) => shorelineRgbInto(coastPad, guide, n, 4, xi, eta, px, 0) >= 0;
  if (landAt(a) === landAt(b)) continue;
  for (let it = 0; it < 40; it++) {
    const c = 0.5 * (a + b);
    if (landAt(c) === landAt(a)) a = c;
    else b = c;
  }
  if (prevCross !== null) worstJump = Math.max(worstJump, Math.abs(a - prevCross));
  prevCross = a;
}
out.coastJump = worstJump * n; // in cells per step (400 steps over 1.8 face widths)

// Planet looks.
out.planets = [
  resolvePlanet({ preset: "marslike", runId: "earth-x" }),
  resolvePlanet({ runId: "venus-50myr-n8-s1-20261130-142501" }),
  resolvePlanet({ runId: "my_europa_ice_test" }),
  resolvePlanet({ runId: "aether-50myr-n8" }),
  resolvePlanet({ runId: "custom", fields: [{ name: "fantasy.aether_flux", present: true }] }),
  resolvePlanet({ runId: "custom", fields: [{ name: "interior.ice_shell_m", present: true }] }),
  resolvePlanet({ runId: "custom", fields: [{ name: "interior.ice_shell_m", present: false }] }),
  resolvePlanet({ runId: "marsupial" }),
  planetLook("pluto").label,
];

// Viewport: limb colour per world on the globe.
const ctxCalls = [];
const recCtx = new Proxy({}, {
  get(t, k) {
    if (k in t) return t[k];
    if (k === "createRadialGradient") return () => ({ addColorStop: (o, c) => ctxCalls.push(["stop", o, c]) });
    if (k === "createImageData") return (w, h) => ({ data: new Uint8ClampedArray(w * h * 4) });
    return (...args) => ctxCalls.push([k, ...args]);
  },
  set(t, k, v) { ctxCalls.push([`=${String(k)}`, v]); return true; },
});
const fakeCanvas = {
  addEventListener() {}, getContext: () => recCtx, width: 64, height: 4, clientWidth: 200, clientHeight: 200,
  getBoundingClientRect: () => ({ left: 0, top: 0, width: 200, height: 200 }),
};
const vp = new Viewport(fakeCanvas, fakeCanvas, {});
vp.setMode("globe");
vp.setAtmosphere(true);
const W = 200;
const H = 200;
const limb = {};
for (const key of Object.keys(PLANET_LOOKS)) {
  vp.setPlanet(key);
  vp.setSource({ values: new Float64Array(cells).fill(0.5), faceRes: n, unit: "1", key: "grey", label: "g", kind: "continuous", min: 0, max: 1 });
  const d = new Uint8ClampedArray(W * H * 4);
  const lay = vp.layout(W, H);
  vp.rasterize(d, W, H, lay, vp.basis());
  // Mean colour of a thin band just inside the rim (upper-left, lit side).
  let r = 0, g = 0, b = 0, cnt = 0;
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    const q = Math.hypot((x + 0.5 - lay.cx) / lay.r, (lay.cy - y - 0.5) / lay.r);
    if (q > 0.97 && q < 0.995) { const o = (y * W + x) * 4; r += d[o]; g += d[o + 1]; b += d[o + 2]; cnt++; }
  }
  limb[key] = [r / cnt, g / cnt, b / cnt].map(Math.round);
  ctxCalls.length = 0;
  vp.drawAtmosphere(recCtx, lay);
  limb[`${key}Halo`] = ctxCalls.filter((c) => c[0] === "stop").length === PLANET_LOOKS[key].halo.length
    && ctxCalls.filter((c) => c[0] === "stop")[0][2].startsWith(`rgba(${PLANET_LOOKS[key].halo[0][1]}, `);
}
out.limb = limb;

// Plate graph on synthetic boundaries: a ridge ring around a great circle (crossing four faces),
// a trench arc, and a lone transform cell. Links only join same-class neighbouring cells.
const nb = neighbourTable(n);
let nbOk = true;
const spacing = Math.PI / 2 / n;
for (let c = 0; c < cells && nbOk; c++) {
  for (let s = 0; s < 8; s++) {
    const o = nb[c * 8 + s];
    if (o < 0) continue;
    const dot = dirs[c * 3] * dirs[o * 3] + dirs[c * 3 + 1] * dirs[o * 3 + 1] + dirs[c * 3 + 2] * dirs[o * 3 + 2];
    if (Math.acos(Math.min(1, dot)) > 2.2 * spacing) nbOk = false;
  }
  // Orthogonal neighbours are mutual.
  for (let s = 0; s < 4; s++) {
    const o = nb[c * 8 + s];
    if (o < 0 || ![0, 1, 2, 3].some((t) => nb[o * 8 + t] === c)) nbOk = false;
  }
}
const ringAxis = [0.2, 0.9, 0.38];
const ra = Math.hypot(...ringAxis);
const boundary = new Float64Array(cells);
const speed = new Float64Array(cells);
for (let c = 0; c < cells; c++) {
  const d = [dirs[c * 3], dirs[c * 3 + 1], dirs[c * 3 + 2]];
  const h = (d[0] * ringAxis[0] + d[1] * ringAxis[1] + d[2] * ringAxis[2]) / ra;
  if (Math.abs(h) < 0.6 * spacing) boundary[c] = 1;
  else if (Math.abs(h - 0.6) < 0.6 * spacing && d[0] > 0.2) boundary[c] = 2;
  speed[c] = 1e-9 * (1 + d[0]);
}
const lone = planeCell(n, [0.1, -0.95, 0.25].map((v) => v / Math.hypot(0.1, -0.95, 0.25)));
for (const o of nb.subarray(lone * 8, lone * 8 + 8)) if (o >= 0) boundary[o] = 0;
boundary[lone] = 3;
boundary[0] = NaN;
const graph = plateGraph(boundary, n, speed);
let linkOk = true;
let crossFace = 0;
const parent = new Int32Array(graph.nodes.length).map((_, k) => k);
const find = (k) => { while (parent[k] !== k) { parent[k] = parent[parent[k]]; k = parent[k]; } return k; };
for (let s = 0; s < graph.links.length; s += 2) {
  const a = graph.links[s];
  const b = graph.links[s + 1];
  const ca = graph.nodes[a];
  const cb = graph.nodes[b];
  if (graph.cls[a] !== graph.cls[b]) linkOk = false;
  if (![...nb.subarray(ca * 8, ca * 8 + 8)].includes(cb)) linkOk = false;
  if (Math.floor(ca / (n * n)) !== Math.floor(cb / (n * n))) crossFace++;
  parent[find(a)] = find(b);
}
const ridgeRoots = new Set();
let ridgeNodes = 0;
for (let k = 0; k < graph.nodes.length; k++) if (PLATE_CLASSES[graph.cls[k]].key === "ridge") { ridgeRoots.add(find(k)); ridgeNodes++; }
// Thin lines: a ring of length L cells has roughly L links, not the ~2L of a filled staircase.
const ridgeLinks = (() => { let c = 0; for (let s = 0; s < graph.links.length; s += 2) if (PLATE_CLASSES[graph.cls[graph.links[s]]].key === "ridge") c++; return c; })();
const interiorNodes = [...graph.nodes].filter((c) => !(boundary[c] >= 1)).length;
const loneNode = [...graph.nodes].indexOf(lone);
out.plates = {
  nbOk, linkOk, crossFace: crossFace > 4, ridgeComponents: ridgeRoots.size,
  ridgeLinkRatio: ridgeLinks / ridgeNodes, interiorNodes, loneIsolated: [...graph.isolated].includes(loneNode),
  classes: [plateClassOf(0), plateClassOf(1), plateClassOf(5), plateClassOf(9), plateClassOf(NaN), plateClassOf(2.0000001)],
  grades: [...new Set(graph.grade)].sort(), cached: plateGraph(boundary, n, speed) === graph,
};

// Viewport overlay: Plates on draws class-coloured strokes; the raster beneath is unchanged.
vp.setMode("equirect");
vp.setPlanet("earth");
const elevSrc = { values: coastElev, faceRes: n, unit: "m", key: "elevation_m surface.elevation_m", label: "e", kind: "continuous" };
vp.setSource(elevSrc);
const lay2 = vp.layout(W, H);
const raster = () => { const d = new Uint8ClampedArray(W * H * 4); vp.rasterize(d, W, H, lay2, vp.basis()); return d; };
const before = raster();
let lastCalls = [];
const strokes = () => {
  ctxCalls.length = 0;
  vp.drawOverlay(recCtx, lay2, vp.basis(), 1);
  lastCalls = [...ctxCalls];
  return ctxCalls.filter((c) => c[0] === "=strokeStyle").map((c) => c[1]);
};
const off = strokes();
vp.setPlates({ boundary, speed, faceRes: n });
const after = raster();
const on = strokes();
const additive = lastCalls.some((c) => c[0] === "=globalCompositeOperation" && c[1] === "lighter");
const dashed = lastCalls.some((c) => c[0] === "setLineDash" && c[1].length > 0);
const has = (list, rgb) => list.some((s) => s.startsWith(`rgba(${rgb.join(", ")}, `));
const byKey = Object.fromEntries(PLATE_CLASSES.map((c) => [c.key, c.rgb]));
vp.setPlates(null);
const offAgain = strokes();
vp.setPlates({ boundary: new Float64Array(10), faceRes: n });
out.overlay = {
  rasterSame: before.every((v, k) => v === after[k]),
  off: has(off, byKey.ridge) || has(off, byKey.trench),
  on: [has(on, byKey.ridge), has(on, byKey.trench), has(on, byKey.transform)],
  offAgain: has(offAgain, byKey.ridge),
  glow: additive,
  riftDashOnlyWhenPresent: !dashed,
  badShapeIgnored: vp.plates === null,
};

// Viewport sampling with the shoreline guide: every pixel is pure land or pure sea.
vp.setPlates(null);
vp.setMode("net");
const packed = new Float64Array(cells).map((_, c) => {
  const [r, g, b] = coastElev[c] >= 0 ? LAND : SEA;
  return (r << 16) | (g << 8) | b;
});
const colours = (src, smooth) => {
  vp.setSmooth(smooth);
  vp.setSource(src);
  const d = raster();
  const set = new Set();
  for (let o = 0; o < d.length; o += 4) set.add(`${d[o]},${d[o + 1]},${d[o + 2]}`);
  return set;
};
const pureSet = new Set([LAND.join(","), SEA.join(","), "12,15,20", "20,24,31"]);
const satBase = { values: packed, faceRes: n, unit: "rgb8", key: "satellite_rgb climate.satellite_rgb", label: "s", kind: "rgb" };
const guided = colours({ ...satBase, shoreline: { values: coastElev, faceRes: n } }, true);
const unguided = colours(satBase, true);
const wrongRes = colours({ ...satBase, shoreline: { values: plane((d) => d[0], 8), faceRes: 8 } }, true);
out.viewShoreline = [[...guided].every((c) => pureSet.has(c)), [...unguided].some((c) => !pureSet.has(c)), [...wrongRes].some((c) => !pureSet.has(c))];

// Probe values are the stored cell exactly, whatever Smooth and the shoreline do.
vp.setMode("globe");
vp.setSmooth(true);
const probeVals = plane((d) => 1234.567 * d[0] - 77.25 * d[2]);
vp.setSource({ ...elevSrc, values: probeVals });
let probeOk = true;
for (let k = 0; k < 200; k++) {
  const x = 20 + rnd() * 160;
  const y = 20 + rnd() * 160;
  const info = vp.probeAt(x, y);
  if (!info) continue;
  if (info.value !== probeVals[info.cell] || info.cell !== planeCell(n, info.dir)) probeOk = false;
}
out.probeExact = probeOk;
console.log(JSON.stringify(out));
"#;

#[test]
fn js_map_renderer_bicubic_shoreline_planet_limbs_and_plate_overlay() {
    // The toggle, legend and planes are wired into the shell even where node is missing.
    let html = ui::INDEX.body;
    assert!(html.contains("id=\"opt-plates\" type=\"checkbox\""));
    assert!(html.contains("id=\"plates-legend\""));
    let app = ui::find("app.js").unwrap().body;
    for want in [
        "\"tectonics.boundary_class\"",
        "\"tectonics.speed_m_s\"",
        "setPlates(",
        "setPlanet(",
        "shoreline:",
        "p.set(\"plates\", \"1\")",
    ] {
        assert!(app.contains(want), "app.js lacks {want}");
    }
    let css = ui::find("styles.css").unwrap().body;
    for sw in [
        "sw-ridge",
        "sw-rift",
        "sw-trench",
        "sw-transform",
        "sw-collision",
    ] {
        assert!(css.contains(&format!(".{sw}")), "styles.css lacks {sw}");
    }

    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS bicubic/shoreline/plates harness skipped");
        return;
    };
    let dir = temp_root("js-cubic");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("cubic.mjs"), CUBIC_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("cubic.mjs")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cubic harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    eprintln!("cubic harness: {got}");
    let f = |v: &Value| v.as_f64().unwrap();

    // Bicubic: two-cell ghost ring, exact on linear and flat fields, edges and corners included.
    assert_eq!(got["ring2"], true);
    let lin = &got["cubicLinear"];
    assert!((f(&lin[0]) - 424.25).abs() < 1e-9, "{lin}");
    assert!(
        (f(&lin[1]) - (3.0 * 7.0 + 5.0 * 9.0 + 400.0)).abs() < 1e-9,
        "{lin}"
    );
    assert!(
        (f(&lin[2]) - (3.0 * 10.75 + 5.0 * 1.5 + 100.0)).abs() < 1e-9,
        "{lin}"
    );
    assert!(f(&got["cubicFlat"]) < 1e-9);

    // Smooth field: far more accurate than bilinear, continuous across face edges, and C1 (no
    // slope kinks at cell centres).
    let sm = &got["cubicSmooth"];
    let (cu, bi, jump, cu_kink, bi_kink, bi_jump) = (
        f(&sm[0]),
        f(&sm[1]),
        f(&sm[2]),
        f(&sm[3]),
        f(&sm[4]),
        f(&sm[5]),
    );
    assert!(cu < 0.3 * bi, "bicubic rms {cu} vs bilinear {bi}");
    assert!(
        jump <= bi_jump.max(1.0),
        "face-edge jump {jump} (bilinear {bi_jump})"
    );
    assert!(jump < 10.0, "face-edge jump {jump} on a 1000 m field");
    assert!(
        cu_kink < 0.2 * bi_kink,
        "slope kinks {cu_kink} vs bilinear {bi_kink}"
    );

    // Cliffs never ring past the data; no-data keeps a crisp edge.
    assert!(
        f(&got["cubicOvershoot"]) < 1e-6,
        "{}",
        got["cubicOvershoot"]
    );
    assert_eq!(got["cubicNan"], serde_json::json!([null, true, true]));
    assert!(f(&got["rgbFlat"]) < 1e-9);

    // Shoreline: with the elevation guide every sample is pure land or pure sea colour and
    // matches the sign of the bicubic elevation; without it the coast is a muddy blend. The
    // z = 0 contour moves smoothly (a small fraction of a cell per step).
    assert_eq!(got["shoreline"], serde_json::json!([0, 0, true, true]));
    assert!(
        f(&got["coastJump"]) < 0.25,
        "coast contour jumps {}",
        got["coastJump"]
    );
    assert_eq!(got["viewShoreline"], serde_json::json!([true, true, true]));

    // Probe readouts are the stored cell value bit for bit.
    assert_eq!(got["probeExact"], true);

    // Worlds: preset first, then run id token, then signature fields, else Earth.
    assert_eq!(
        got["planets"],
        serde_json::json!([
            "mars", "venus", "europa", "aether", "aether", "europa", "earth", "earth", "Earth"
        ])
    );
    let limb = &got["limb"];
    let c = |k: &str, i: usize| f(&limb[k][i]);
    for k in ["earth", "mars", "venus", "europa", "aether"] {
        assert_eq!(limb[format!("{k}Halo")], true, "{k} halo stops");
    }
    // Rust-orange Mars, golden-amber Venus, icy-cyan Europa, violet Aether against sapphire Earth.
    assert!(
        c("mars", 0) > c("earth", 0) && c("mars", 2) < c("earth", 2),
        "{limb}"
    );
    assert!(
        c("venus", 0) > c("mars", 0) && c("venus", 1) > c("mars", 1),
        "{limb}"
    );
    assert!(
        c("europa", 1) / c("europa", 2) > c("earth", 1) / c("earth", 2),
        "{limb}"
    );
    assert!(
        c("aether", 2) > c("aether", 1)
            && c("aether", 0) > c("earth", 0)
            && c("aether", 1) < c("earth", 1),
        "{limb}"
    );

    // Plate graph: neighbour table is local and mutual; links join same-class neighbours only,
    // cross cube edges, keep a ring as one thin connected line, and never include interior cells.
    let pl = &got["plates"];
    assert_eq!(pl["nbOk"], true);
    assert_eq!(pl["linkOk"], true);
    assert_eq!(pl["crossFace"], true);
    assert_eq!(pl["ridgeComponents"], 1, "{pl}");
    assert!(f(&pl["ridgeLinkRatio"]) < 1.3, "staircase links {pl}");
    assert_eq!(pl["interiorNodes"], 0);
    assert_eq!(pl["loneIsolated"], true);
    assert_eq!(pl["classes"], serde_json::json!([-1, 0, 1, -1, -1, 2]));
    assert_eq!(pl["grades"], serde_json::json!([0, 1, 2]));
    assert_eq!(pl["cached"], true);

    // Overlay: Plates on strokes class colours with an additive glow; off strokes none; the
    // raster beneath is identical either way; a malformed plane is ignored.
    let ov = &got["overlay"];
    assert_eq!(ov["rasterSame"], true);
    assert_eq!(ov["off"], false);
    assert_eq!(ov["on"], serde_json::json!([true, true, true]));
    assert_eq!(ov["offAgain"], false);
    assert_eq!(ov["glow"], true);
    assert_eq!(ov["riftDashOnlyWhenPresent"], true);
    assert_eq!(ov["badShapeIgnored"], true);
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// Merged v1 viewer features: events, anchored records, section, rock at depth
// ---------------------------------------------------------------------------------------------

const GEOLOGY: &str = "geology";
/// Event id above 2^53, so a lossy JavaScript number would not survive the round trip.
const TRENCH_EVENT: StableId = StableId(0xfedc_ba98_7654_3211);
const MINERAL_ID: StableId = StableId(0x0bad_f00d_0000_0001);
const VOLCANO_ID: StableId = StableId(0x0bad_f00d_0000_0002);
const ORE_DIR: [f64; 3] = [0.0, 0.0, 1.0];

/// Two-age epoch 2 plus records and events of the coupled producers' own kinds: a trench event
/// causing the skarn event, a mineral body (0x0005_0001) whose provenance names the trench, and
/// a volcano (0x0002_0001) whose landform observation names it as its formation event.
fn geology_model() -> (ReadModel, StableId, f64) {
    let mut m = two_age_specimen(2).unwrap();
    m.run_id = RunId(ContentHash::of_bytes(b"studio-test:geology"));
    let t = m.events[0].sim_time_s - 1.0e13;
    m.events.push(CausalEvent {
        stable_id: TRENCH_EVENT,
        kind: "tectonics.boundary_born.trench".to_string(),
        era: SimEra::DeepTime,
        epoch: 1,
        sim_time_s: t,
        pos_unit: Some([0.0, 0.05, 1.0]),
        causes: Vec::new(),
        payload: serde_json::json!({ "cells": 3 }),
    });
    m.events[0].causes.push(TRENCH_EVENT);
    let cell = plane_cell(m.face_res, ORE_DIR) as usize;
    let stack = &m.strata[cell];
    let k = stack.truncation_index.min(stack.units.len()) - 1;
    let host = stack.units[k].formation_id;
    let host_t = f64::from(stack.units[k].remaining_thickness_m);
    assert!(host_t > 6.0, "host unit too thin for the test lens");
    let header = |id: StableId, kind: u32, footprint: f64| AnchoredHeader {
        stable_id: id,
        kind_id: AnchoredKindId(kind),
        pos_unit: ORE_DIR,
        tangent_east: [1.0, 0.0, 0.0],
        birth_time_s: t,
        death_time_s: None,
        footprint_radius_m: footprint,
        host_carrier_id: StableId(7),
        era: SimEra::DeepTime,
    };
    m.anchored_headers
        .push(header(MINERAL_ID, 0x0005_0001, 1_000.0));
    m.anchored_payloads.insert(
        MINERAL_ID,
        serde_json::json!({
            "kind": "porphyry_cu_au",
            "host_formation_id": host.0,
            "offset_m": 2.0,
            "thickness_m": 3.0,
            "original_tonnage_kg": 4.0e11,
            "irreversible_eroded_kg": 0.0,
            "parent_deposit_id": null,
            "provenance": {
                "source_event": TRENCH_EVENT.0,
                "energy_driver": TRENCH_EVENT.0,
                "pathway_structure": 99,
                "trap_formation": host.0,
                "preservation_note": "studio test lens",
            },
        }),
    );
    m.anchored_headers
        .push(header(VOLCANO_ID, 0x0002_0001, 8_000.0));
    m.anchored_payloads.insert(
        VOLCANO_ID,
        serde_json::json!({
            "base_radius_m": 8000.0,
            "landform_observation": {
                "formation_event": TRENCH_EVENT.0,
                "metrics": { "height_m": 1500.0 },
            },
        }),
    );
    (m, host, host_t)
}

fn save_geology(env: &Env) -> ReadModel {
    let (m, _, _) = geology_model();
    ContainerStore::create(env.root.join(GEOLOGY))
        .unwrap()
        .save_read_model(ContainerProfile::Run, &m)
        .unwrap();
    m
}

fn hex_id(id: StableId) -> String {
    format!("{:016x}", id.0)
}

#[test]
fn anchored_kinds_name_every_producer_kind() {
    use deeptime_core::v3::export::{KIND_CANYON, KIND_ORE_DEPOSIT, KIND_TEPUI};
    use deeptime_physics::landforms::common::{KIND_DUNE_ERG, KIND_VOLCANO};
    assert_eq!(
        anchored_kind(KIND_ORE_DEPOSIT),
        ("mineral_body".to_string(), "mineral")
    );
    assert_eq!(
        anchored_kind(KIND_VOLCANO),
        ("volcano".to_string(), "landform")
    );
    assert_eq!(
        anchored_kind(KIND_DUNE_ERG),
        ("dune_erg".to_string(), "landform")
    );
    assert_eq!(anchored_kind(KIND_CANYON), ("canyon".to_string(), "wonder"));
    assert_eq!(anchored_kind(KIND_TEPUI), ("tepui".to_string(), "wonder"));
    assert_eq!(
        anchored_kind(AnchoredKindId(0x0001_0001)),
        ("ore_deposit".to_string(), "mineral")
    );
    assert_eq!(
        anchored_kind(AnchoredKindId(0x0009_0009)),
        ("kind_0x00090009".to_string(), "other")
    );
    let links = payload_links(&serde_json::json!({
        "kind": "x",
        "host_formation_id": 5,
        "provenance": { "source_event": TRENCH_EVENT.0, "pathway_structure": 0 },
        "landform_observation": { "formation_event": 17, "metrics": { "formation_event_count": 3 } },
    }));
    let got: Vec<(String, String)> = links.into_iter().map(|l| (l.role, l.stable_id)).collect();
    assert_eq!(
        got,
        vec![
            ("host_formation_id".to_string(), hex_id(StableId(5))),
            ("formation_event".to_string(), hex_id(StableId(17))),
            ("source_event".to_string(), hex_id(TRENCH_EVENT)),
        ]
    );
}

#[test]
fn events_endpoint_publishes_the_causal_log_with_exact_ids_and_effects() {
    let env = Env::new("events");
    let m = save_geology(&env);
    let (resp, raw): (EventsResponse, Value) =
        env.json(&format!("/api/v3/runs/{GEOLOGY}/epochs/2/events"));
    assert_keys::<EventsResponse>(&raw);
    assert_keys::<EventRecordDto>(&raw["events"][0]);
    assert_eq!(resp.epoch, 2);
    assert_eq!(resp.event_count, m.events.len());
    assert_eq!(resp.events.len(), 3);
    // Ordered by epoch, then time: the trench predates the skarn it caused.
    assert_eq!(resp.events[0].stable_id, hex_id(TRENCH_EVENT));
    assert!(
        resp.events
            .windows(2)
            .all(|w| (w[0].epoch, w[0].sim_time_s) <= (w[1].epoch, w[1].sim_time_s))
    );
    let trench = &resp.events[0];
    assert_eq!(trench.domain, "tectonics");
    let skarn = resp
        .events
        .iter()
        .find(|e| e.kind == "mineral.skarn")
        .unwrap();
    assert_eq!(trench.effects, vec![skarn.stable_id.clone()]);
    assert!(skarn.causes.contains(&hex_id(TRENCH_EVENT)));
    assert!(trench.lat_deg.unwrap() > 0.0 && trench.lon_deg.unwrap().abs() < 1e-9);
    let kinds: Vec<(&str, u64)> = resp
        .kinds
        .iter()
        .map(|k| (k.kind.as_str(), k.count))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("mineral.ore_eroded", 1),
            ("mineral.skarn", 1),
            ("tectonics.boundary_born.trench", 1)
        ]
    );
    // The epoch-1 snapshot of the plain run holds only its own event.
    let (one, _): (EventsResponse, Value) =
        env.json(&format!("/api/v3/runs/{RUN}/epochs/1/events"));
    assert_eq!(one.event_count, 1);
    env.error(&format!("/api/v3/runs/{GEOLOGY}/epochs/2/events?x=1"), 400);
    env.error(&format!("/api/v3/runs/{GEOLOGY}/epochs/9/events"), 404);
}

#[test]
fn anchored_endpoint_names_kinds_links_provenance_and_reports_status() {
    let env = Env::new("anchored");
    save_geology(&env);
    let (resp, raw): (AnchoredResponse, Value) =
        env.json(&format!("/api/v3/runs/{GEOLOGY}/epochs/2/anchored"));
    assert_keys::<AnchoredResponse>(&raw);
    assert_keys::<AnchoredRecordDto>(&raw["records"][0]);
    let by_kind = |k: &str| resp.records.iter().find(|r| r.kind == k).unwrap();
    // The fixture ore is tombstoned at epoch 2; the new records are alive.
    assert_eq!(by_kind("ore_deposit").status, "tombstoned");
    assert_eq!(by_kind("ore_deposit").family, "mineral");
    assert_eq!(by_kind("dip_domain").family, "structure");
    let mineral = by_kind("mineral_body");
    assert_eq!(mineral.stable_id, hex_id(MINERAL_ID));
    assert_eq!(mineral.status, "alive");
    assert_eq!(mineral.cell, plane_cell(16, ORE_DIR));
    assert!(mineral.lat_deg.abs() < 1e-9 && mineral.lon_deg.abs() < 1e-9);
    let roles: Vec<(&str, &str)> = mineral
        .links
        .iter()
        .map(|l| (l.role.as_str(), l.stable_id.as_str()))
        .collect();
    assert!(roles.contains(&("source_event", hex_id(TRENCH_EVENT).as_str())));
    assert!(roles.contains(&("energy_driver", hex_id(TRENCH_EVENT).as_str())));
    let volcano = by_kind("volcano");
    assert_eq!(volcano.family, "landform");
    assert_eq!(volcano.links[0].role, "formation_event");
    assert_eq!(volcano.links[0].stable_id, hex_id(TRENCH_EVENT));
    // The summary uses the same names (no more kind_0x... for producer kinds).
    let (summary, _): (EpochSummary, Value) =
        env.json(&format!("/api/v3/runs/{GEOLOGY}/epochs/2/summary"));
    let names: Vec<&str> = summary
        .anchored_counts
        .iter()
        .map(|c| c.kind.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "ore_deposit",
            "dip_domain",
            "intrusive_contact",
            "volcano",
            "mineral_body"
        ]
    );
    assert_eq!(resp.counts, summary.anchored_counts);
    assert!(summary.radius_m > 6.0e6 && summary.radius_m < 6.5e6);
}

#[test]
fn section_cuts_strata_interior_and_lenses_along_the_great_circle() {
    let env = Env::new("section");
    let m = save_geology(&env);
    let (_, host, host_t) = geology_model();
    let target =
        format!("/api/v3/runs/{GEOLOGY}/epochs/2/section?lat0=-3&lon0=-4&lat1=3&lon1=4&n=33");
    let (s, raw): (SectionResponse, Value) = env.json(&target);
    assert_keys::<SectionResponse>(&raw);
    assert_keys::<SectionColumnDto>(&raw["columns"][0]);
    assert_eq!(s.n, 33);
    assert_eq!(s.columns.len(), 33);
    let r = m.body_params.radius_m;
    assert_eq!(s.radius_m, r);
    // Endpoints and the arc length of the shorter great circle.
    let a = [(-3f64).to_radians(), (-4f64).to_radians()];
    let b = [3f64.to_radians(), 4f64.to_radians()];
    let cosd = a[0].sin() * b[0].sin() + a[0].cos() * b[0].cos() * (b[1] - a[1]).cos();
    assert!((s.length_m - cosd.acos() * r).abs() < 1.0, "{}", s.length_m);
    assert!((s.columns[0].lat_deg + 3.0).abs() < 1e-9);
    assert!((s.columns[32].lon_deg - 4.0).abs() < 1e-9);
    assert!((s.columns[32].distance_m - s.length_m).abs() < 1e-6);
    let elev_id = m
        .field_catalog
        .get_by_name("surface.elevation_m")
        .unwrap()
        .id;
    let FieldBuffer::F32(elev) = &m.fields[&elev_id].buffer else {
        panic!("elevation is F32");
    };
    let mut ids = BTreeSet::new();
    for c in &s.columns {
        assert_eq!(c.elevation_m, Some(f64::from(elev[c.cell as usize])));
        assert_eq!(
            c.moho_depth_m,
            f64::from(m.interior[c.cell as usize].moho_depth_m)
        );
        // Units are top down and contiguous, and match the cell's surviving stack.
        let stack = &m.strata[c.cell as usize];
        let want: Vec<u16> = stack.units[..stack.truncation_index.min(stack.units.len())]
            .iter()
            .rev()
            .filter(|u| u.remaining_thickness_m > 0.0)
            .map(|u| u.material_id.0)
            .collect();
        let got: Vec<u16> = c.units.iter().map(|u| u.material_id).collect();
        assert_eq!(got, want);
        let mut top = 0.0;
        for u in &c.units {
            assert!((u.top_depth_m - top).abs() < 1e-9);
            top += u.thickness_m;
            ids.insert(u.material_id);
        }
    }
    let listed: BTreeSet<u16> = s.materials.iter().map(|x| x.id).collect();
    assert_eq!(listed, ids);
    // The mineral lens sits in its host unit: offset 2 m and thickness 3 m above the unit base.
    let lens = s
        .features
        .iter()
        .find(|f| f.kind == "mineral_body")
        .unwrap();
    let col = &s.columns[16];
    assert_eq!(col.cell, plane_cell(m.face_res, ORE_DIR));
    let unit = col
        .units
        .iter()
        .find(|u| u.formation_id == hex_id(host))
        .unwrap();
    assert_eq!(unit.thickness_m, host_t);
    let base = unit.top_depth_m + unit.thickness_m;
    assert!((lens.top_depth_m.unwrap() - (base - 5.0)).abs() < 1e-9);
    assert!((lens.bottom_depth_m.unwrap() - (base - 2.0)).abs() < 1e-9);
    assert!(lens.off_line_m < 1.0);
    assert!((lens.distance_m - 0.5 * s.length_m).abs() < 1.0);
    assert!(s.features.iter().any(|f| f.kind == "volcano"));
    assert!(s.features.iter().all(|f| f.status != "unborn"));
    // Domains and refusals.
    let base_q = format!("/api/v3/runs/{GEOLOGY}/epochs/2/section");
    for bad in [
        "?lat0=1&lon0=2&lat1=1&lon1=2",
        "?lat0=10&lon0=20&lat1=-10&lon1=-160",
        "?lat0=0&lon0=0&lat1=1&lon1=1&n=1",
        "?lat0=0&lon0=0&lat1=1&lon1=1&n=2049",
        "?lat0=91&lon0=0&lat1=1&lon1=1",
        "?lat0=0&lon0=0&lat1=1",
        "?lat0=0&lon0=0&lat1=1&lon1=1&depth=3",
    ] {
        env.error(&format!("{base_q}{bad}"), 400);
    }
    let (short, _): (SectionResponse, Value) =
        env.json(&format!("{base_q}?lat0=0&lon0=0&lat1=0&lon1=1"));
    assert_eq!(short.n, DEFAULT_SECTION_SAMPLES);
}

#[test]
fn rock_at_depth_walks_strata_then_basement_then_the_interior() {
    let env = Env::new("rock");
    let m = save_geology(&env);
    let get = |d: &str| -> RockAtDepthResponse {
        let (r, raw): (RockAtDepthResponse, Value) = env.json(&format!(
            "/api/v3/runs/{GEOLOGY}/epochs/2/rock_at_depth?depth_m={d}"
        ));
        assert_keys::<RockAtDepthResponse>(&raw);
        r
    };
    let top = get("0");
    assert_eq!(top.values.len(), m.cell_count());
    assert_eq!(top.cell_order, CELL_ORDER);
    for (c, v) in top.values.iter().enumerate() {
        let want = m.strata[c]
            .top_material()
            .map_or(wire::WIRE_BASEMENT, |id| id.0);
        assert_eq!(*v, want, "cell {c}");
    }
    let total: u64 = top.classes.iter().map(|k| k.cells).sum();
    assert_eq!(total, m.cell_count() as u64);
    assert!(
        top.classes
            .iter()
            .all(|k| k.key.starts_with("deeptime:") || k.family == "interior")
    );
    // Below the deepest Moho (and the deepest strata) every cell is mantle; at 4,000 km, core.
    let moho_max = m
        .interior
        .iter()
        .map(|i| f64::from(i.moho_depth_m))
        .fold(0.0, f64::max);
    let strata_max = m
        .strata
        .iter()
        .map(|s| s.total_remaining_thickness_m())
        .fold(0.0, f64::max);
    assert!(
        strata_max < moho_max,
        "fixture strata {strata_max} m reach the Moho"
    );
    let deep = get(&format!("{}", moho_max + 1000.0));
    assert!(deep.values.iter().all(|v| *v == wire::WIRE_MANTLE));
    assert_eq!(deep.classes.len(), 1);
    assert_eq!(deep.classes[0].key, "mantle");
    let core = get("4000000");
    assert!(
        core.values
            .iter()
            .all(|v| *v == wire::WIRE_OUTER_CORE || *v == wire::WIRE_INNER_CORE)
    );
    assert_eq!(core.classes[0].family, "interior");
    for bad in ["-1", "nan", "inf"] {
        env.error(
            &format!("/api/v3/runs/{GEOLOGY}/epochs/2/rock_at_depth?depth_m={bad}"),
            400,
        );
    }
    env.error(
        &format!("/api/v3/runs/{GEOLOGY}/epochs/2/rock_at_depth"),
        400,
    );
}

#[test]
fn schema_publishes_the_merged_v1_endpoints() {
    let s = schema();
    for (path, ty) in [
        (
            "/api/v3/runs/{run_id}/epochs/{epoch}/events",
            "EventsResponse",
        ),
        (
            "/api/v3/runs/{run_id}/epochs/{epoch}/anchored",
            "AnchoredResponse",
        ),
        (
            "/api/v3/runs/{run_id}/epochs/{epoch}/section",
            "SectionResponse",
        ),
        (
            "/api/v3/runs/{run_id}/epochs/{epoch}/rock_at_depth",
            "RockAtDepthResponse",
        ),
    ] {
        let e = s.endpoints.iter().find(|e| e.path == path).unwrap();
        assert_eq!(e.method, "GET");
        assert_eq!(e.response_type, ty);
        assert!(s.types.iter().any(|t| t.name == ty), "{ty}");
    }
    let sec = s
        .endpoints
        .iter()
        .find(|e| e.path.ends_with("/section"))
        .unwrap();
    let names: Vec<&str> = sec.query.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(names, ["lat0", "lon0", "lat1", "lon1", "n"]);
    assert!(!sec.query[4].required);
    let summary = s.types.iter().find(|t| t.name == "EpochSummary").unwrap();
    assert!(summary.fields.iter().any(|f| f.name == "radius_m"));
}

/// Node harness of the merged v1 features: the client calls the four new endpoints against the
/// live server, then the pure helpers and the DOM-built panels run on a minimal fake DOM.
const MERGED_HARNESS: &str = r##"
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
const E = await import("./events.js");
const S = await import("./sites.js");
const X = await import("./section_view.js");
const { Viewport } = await import("./viewport.js");
const { categorical } = await import("./colormaps.js");

const [base, run] = process.argv.slice(2);
const api = new ApiClient(base);
await api.bootstrap();
const out = {};
const summary = await api.summary(run, 2);
const events = await api.events(run, 2);
const anchored = await api.anchored(run, 2);
const section = await api.section(run, 2, { lat0: -3, lon0: -4, lat1: 3, lon1: 4, n: 33 });
const rock = await api.rockAtDepth(run, 2, 0);
out.counts = [events.event_count, anchored.records.length, section.columns.length, rock.values.length];
const byId = new Map(events.events.map((e) => [e.stable_id, e]));
const trench = events.events.find((e) => e.kind === "tectonics.boundary_born.trench");
const skarn = events.events.find((e) => e.kind === "mineral.skarn");
out.trench = trench.stable_id;

// Cause chain, histogram, markers, names and colours.
out.chain = E.causeChain(byId, skarn.stable_id, 4).map((r) => [r.id === trench.stable_id ? "trench" : r.event ? r.event.kind : "record", r.depth]);
const hist = E.epochHistogram(events.events, [1, 2]);
out.hist = [[...hist.counts.get(1).entries()].sort(), [...hist.counts.get(2).entries()].sort(), hist.max];
const marks = E.eventMarks(events.events, 2, { selected: trench.stable_id });
out.marks = marks.map((m) => [m.fresh, m.selected, Math.round(m.alpha * 100)]).sort();
out.marksHidden = E.eventMarks(events.events, 2, { hidden: new Set(["mineral"]) }).length;
out.names = [E.prettyKind("tectonics.boundary_born.ridge"), E.kindColour("tectonics.boundary_ended.ridge"), E.domainOf("mantle.plume_birth"), E.latLonText(null, null)];

// Panels on the fake DOM: the event card and the site card with Why here.
const pane = new FakeNode("div");
const panel = new E.EventsPanel(pane, { onSelect() {}, onSite() {}, onLookAt() {}, onJump() {}, onFilter() {}, onShowMap() {}, siteName: () => null });
panel.setData(events, 2);
const card = panel.eventCard(skarn.stable_id).textContent;
out.eventCard = [card.includes("Caused by (2)"), card.includes("Boundary born / trench"), pane.textContent.includes("3 of 3 events up to epoch 2")];

const sites = new S.SitesOverlay();
sites.setData(anchored);
const mineral = anchored.records.find((r) => r.kind === "mineral_body");
const volcano = anchored.records.find((r) => r.kind === "volcano");
out.symbol = [S.symbolKey(mineral), S.symbolOf(S.symbolKey(mineral)).shape, S.symbolOf("kind_0x00090009").shape, S.tonnageText(S.tonnes(mineral))];
out.visible = [sites.visible().length];
sites.showDead = true;
out.visible.push(sites.visible().length);
sites.showDead = false;
out.legend = sites.legend().map((g) => [g.group, g.rows.map((r) => r.label)]);
const siteText = S.siteCard(mineral, {
  eventsById: byId, sitesById: sites.byId, simTimeS: summary.sim_time_s,
  onEvent() {}, onSite() {}, onLookAt() {}, onSection() {},
}).textContent;
out.siteCard = [siteText.includes("Why here?"), siteText.includes("Boundary born / trench"), siteText.includes("400 Mt"), siteText.includes("studio test lens")];
out.volcanoWhy = S.siteCard(volcano, { eventsById: byId, sitesById: sites.byId, simTimeS: summary.sim_time_s, onEvent() {}, onSite() {}, onLookAt() {}, onSection() {} }).textContent.includes("Boundary born / trench");
out.hover = S.hoverText(mineral, summary.sim_time_s);
const legendRoot = new FakeNode("div");
S.renderSitesLegend(legendRoot, sites, () => {});
out.legendText = legendRoot.textContent.includes("Porphyry Cu-Au");
// Drawing and hit tests with a flat projection of the front hemisphere.
sites.on = true;
const view = { px: 1, radiusM: summary.radius_m, project: (d) => (d[2] > 0 ? [100 + 400 * d[0], 100 - 400 * d[1]] : null), polyline() {} };
sites.draw(recCtx, view);
out.hit = [sites.hit(100, 100) === mineral.stable_id, sites.hit(300, 300)];
sites.toggle(S.symbolKey(mineral), true);
out.solo = sites.visible().map((r) => r.kind);
sites.hidden = new Set();
const p = [0.6, 0.0, 0.8];
const q = S.offsetDir(p, 0.1, 1.0);
out.offset = Math.acos(p[0] * q[0] + p[1] * q[1] + p[2] * q[2]);

// Section helpers and the section view.
const gc = X.greatCircle(-3, -4, 3, 4, 8);
const a0 = E.dirOf(-3, -4);
const b1 = E.dirOf(3, 4);
out.gc = [gc.length, Math.max(...gc.map((d) => Math.abs(Math.hypot(...d) - 1))), Math.hypot(gc[0][0] - a0[0], gc[0][1] - a0[1], gc[0][2] - a0[2]), Math.hypot(gc[8][0] - b1[0], gc[8][1] - b1[1], gc[8][2] - b1[2])];
const col = section.columns[16];
const surf = col.elevation_m;
const sb = X.strataBottom(col);
out.layers = [
  X.materialAt(col, surf + 10, section.radius_m).what,
  X.materialAt(col, surf - 0.5, section.radius_m).unit.material_id === col.units[0].material_id,
  X.materialAt(col, surf - sb - 1, section.radius_m).what,
  X.materialAt(col, surf - col.moho_depth_m - 1, section.radius_m).what,
  X.materialAt(col, -section.radius_m * 0.9, section.radius_m).what,
];
out.surfaceIsSea = surf < 0;
const secRoot = new FakeNode("div");
const sv = new X.SectionView(secRoot, { onTool() {}, onClear() {}, onExpand() {} });
ctxCalls.length = 0;
sv.setData(section);
out.sectionDraw = [ctxCalls.some((c) => c[0] === "putImageData"), sv.meta.textContent.includes("stretched"), secRoot.textContent.includes("features near the line")];
sv.hover({ clientX: 200, clientY: 150 });
out.sectionHover = sv.read.textContent.includes("km");
for (const r of Object.keys(X.RANGES)) { sv.range = r; sv.draw(); }

// Named palettes.
const kop = L.paletteFor("climate.koppen_class");
const prov = L.paletteFor("structure.province_class");
const bnd = L.paletteFor("tectonics.boundary_class");
const rp = L.rockPalette(summary.materials);
out.palettes = [kop.label(14), kop.rgb(14), kop.label(30), prov.label(3), bnd.label(2), bnd.label(0), rp.label(0xfffa), L.materialName("deeptime:black_shale"), L.paletteFor("surface.elevation_m")];
out.rows = L.categoryRows(Float64Array.from([1, 1, 2, NaN]), kop).map((r) => [r.code, r.cells, r.label]);
const graniteId = summary.materials.find((m) => m.key === "deeptime:granite").id;
out.granite = rp.rgb(graniteId);
out.rockLabels = rock.classes.every((c) => rp.label(c.code) !== null);

// Viewport: the palette replaces hashed colours and names the class under the pointer;
// overlays get the projection and the CSS-pixel scale.
const fakeCanvas = new FakeNode("canvas");
fakeCanvas.clientWidth = 200;
fakeCanvas.clientHeight = 200;
fakeCanvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 200, height: 200 });
const vp = new Viewport(fakeCanvas, fakeCanvas, {});
vp.setMode("equirect");
const n = summary.face_res;
const codes = new Float64Array(6 * n * n).fill(14);
vp.setSource({ values: codes, faceRes: n, key: "koppen", unit: "1", kind: "categorical", palette: kop });
out.vpRgb = [...vp.cellRgb.slice(0, 3)];
const info = vp.probeAt(100, 100);
out.vpText = info.text;
out.vpXY = [info.x, info.y];
vp.setSource({ values: codes, faceRes: n, key: "koppen", unit: "1", kind: "categorical" });
out.vpHashed = [...vp.cellRgb.slice(0, 3)].join(",") === categorical(14).join(",");
const seen = [];
vp.addOverlay({ draw(ctx, v) { seen.push([v.px, typeof v.project, typeof v.polyline, v.mode]); v.polyline([E.dirOf(0, 0), E.dirOf(0, 10)]); } });
const lay = vp.layout(200, 200);
vp.drawOverlay(recCtx, lay, vp.basis(), 2);
out.overlay = seen;
vp.frame = { lay, B: vp.basis(), step: 2, dpr: 1 };
const sc = vp.screenOf(E.dirOf(0, 0));
const dp = vp.dirToPixel(E.dirOf(0, 0), lay, vp.basis());
out.screenOf = [sc[0] === dp[0] * 2, sc[1] === dp[1] * 2];
console.log(JSON.stringify(out));
"##;

#[test]
fn js_merged_v1_features_drive_the_new_endpoints_and_panels() {
    // Wiring that holds even where node is missing.
    let html = ui::INDEX.body;
    for id in [
        "id=\"opt-events\"",
        "id=\"opt-sites\"",
        "id=\"tool-mode\"",
        "id=\"rock-depth\"",
        "id=\"tp-hist\"",
        "id=\"tab-section\"",
        "id=\"tab-events\"",
        "id=\"tab-run\"",
        "id=\"help-modal\"",
        "id=\"cat-legend\"",
        "id=\"sites-legend\"",
        "id=\"map-tip\"",
    ] {
        assert!(html.contains(id), "index.html lacks {id}");
    }
    let app = ui::find("app.js").unwrap().body;
    for want in [
        "p.set(\"events\", \"1\")",
        "p.set(\"sites\", \"1\")",
        "p.set(\"sec\",",
        "p.set(\"depth\",",
        "this.api.events(",
        "this.api.anchored(",
        "this.api.section(",
        "this.api.rockAtDepth(",
        "paletteFor(",
        "SHORTCUTS",
    ] {
        assert!(app.contains(want), "app.js lacks {want}");
    }

    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS merged-feature harness skipped");
        return;
    };
    let env = Env::new("js-merged");
    save_geology(&env);
    let dir = temp_root("js-merged");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("merged.mjs"), MERGED_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("merged.mjs")
        .arg(format!("http://{}", env.addr()))
        .arg(GEOLOGY)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "merged harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    eprintln!("merged harness: {got}");
    let (m, _, _) = geology_model();
    let f = |v: &Value| v.as_f64().unwrap();

    assert_eq!(got["counts"], serde_json::json!([3, 5, 33, m.cell_count()]));
    // 64-bit ids survive the browser exactly.
    assert_eq!(got["trench"], hex_id(TRENCH_EVENT));
    assert_eq!(
        got["chain"],
        serde_json::json!([["mineral.skarn", 0], ["record", 1], ["trench", 1]])
    );
    assert_eq!(
        got["hist"],
        serde_json::json!([[["mineral", 1], ["tectonics", 1]], [["mineral", 1]], 2])
    );
    assert_eq!(
        got["marks"],
        serde_json::json!([[false, false, 92], [false, true, 100], [true, false, 100]])
    );
    assert_eq!(got["marksHidden"], 1);
    assert_eq!(
        got["names"],
        serde_json::json!(["Boundary born / ridge", "#8a8f98", "mantle", "planet-wide"])
    );
    assert_eq!(got["eventCard"], serde_json::json!([true, true, true]));
    assert_eq!(
        got["symbol"],
        serde_json::json!(["mineral:porphyry_cu_au", "tri", "circle", "400 Mt"])
    );
    // The tombstoned fixture ore is hidden until "ended" is ticked.
    assert_eq!(got["visible"], serde_json::json!([4, 5]));
    assert_eq!(
        got["legend"],
        serde_json::json!([
            ["Minerals", ["Porphyry Cu-Au"]],
            ["Landforms", ["Volcano"]],
            ["Structure", ["Dip domain", "Intrusive contact"]]
        ])
    );
    assert_eq!(got["siteCard"], serde_json::json!([true, true, true, true]));
    assert_eq!(got["volcanoWhy"], true);
    assert!(got["hover"].as_str().unwrap().contains("Porphyry Cu-Au"));
    assert_eq!(got["legendText"], true);
    assert_eq!(got["hit"], serde_json::json!([true, null]));
    assert_eq!(got["solo"], serde_json::json!(["mineral_body"]));
    assert!((f(&got["offset"]) - 0.1).abs() < 1e-12);
    let gc = &got["gc"];
    assert_eq!(gc[0], 9);
    assert!(f(&gc[1]) < 1e-12 && f(&gc[2]) < 1e-12 && f(&gc[3]) < 1e-12);
    let layers = &got["layers"];
    let above = if got["surfaceIsSea"] == true {
        "sea"
    } else {
        "air"
    };
    assert_eq!(layers[0], above);
    assert_eq!(layers[1], true);
    assert_eq!(layers[2], "crystalline basement");
    assert_eq!(layers[3], "lithospheric mantle");
    assert_eq!(layers[4], "inner core");
    assert_eq!(got["sectionDraw"], serde_json::json!([true, true, true]));
    assert_eq!(got["sectionHover"], true);
    assert_eq!(
        got["palettes"],
        serde_json::json!([
            "Cfb",
            [100, 255, 80],
            "Ocean",
            "Orogen",
            "Trench",
            "Plate interior",
            "Mantle",
            "black shale",
            null
        ])
    );
    assert_eq!(got["rows"], serde_json::json!([[1, 2, "Am"], [2, 1, "Aw"]]));
    assert_eq!(got["granite"], serde_json::json!([244, 163, 180]));
    assert_eq!(got["rockLabels"], true);
    assert_eq!(got["vpRgb"], serde_json::json!([100, 255, 80]));
    assert_eq!(got["vpText"], "Cfb (code 14)");
    assert_eq!(got["vpXY"], serde_json::json!([100, 100]));
    assert_eq!(got["vpHashed"], true);
    assert_eq!(
        got["overlay"],
        serde_json::json!([[0.5, "function", "function", "equirect"]])
    );
    assert_eq!(got["screenOf"], serde_json::json!([true, true]));
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// Run editor (gaps 2.13 to 2.15): catalog, estimate, DT2 share codes, resume, continue, fork,
// live progress
// ---------------------------------------------------------------------------------------------

/// A real coupled run store (earthlike, N = 8, 2 deep-time epochs + 3 finisher steps) stopped
/// after epoch 2, so it holds checkpoints 0, 1 and 2 and no completed-run report.
fn coupled_store(dir: &std::path::Path) {
    coupled_store_with(dir, None);
}

/// [`coupled_store`] of a planet with spec and body overrides carried by its recipe.
fn coupled_store_with(
    dir: &std::path::Path,
    spec_overrides: Option<std::collections::BTreeMap<String, f64>>,
) {
    use deeptime_core::v3::{CoupledEngine, PresetKind, RayonExecutor, RunRecipe, RunStore};
    let mut recipe = RunRecipe::new(PresetKind::Earthlike, 42, 8, 10.0);
    recipe.spec_overrides = spec_overrides;
    let mut engine = CoupledEngine::new(
        recipe,
        RayonExecutor::new(2).unwrap(),
        Arc::new(deeptime_model::NoopObserver),
        Some(RunStore::create(dir).unwrap()),
    )
    .unwrap();
    assert!(engine.run_until(Some(2)).unwrap().is_none());
    let epochs = RunStore::create(dir).unwrap().checkpoint_epochs().unwrap();
    assert_eq!(epochs, [0, 1, 2]);
}

impl JobsEnv {
    fn args_of(&self, run: &str) -> Vec<String> {
        let file = self.bin_dir.join(format!("args-{run}.txt"));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !file.is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn accepted(&self, target: &str, body: &Value) -> JobDto {
        let r = self.post(target, body);
        assert_eq!(
            r.status,
            202,
            "{target}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_keys::<JobDto>(&v);
        serde_json::from_value(v).unwrap()
    }

    fn refused(&self, target: &str, body: &Value, status: u16, needle: &str) {
        let r = self.post(target, body);
        let text = String::from_utf8_lossy(&r.body).to_string();
        assert_eq!(r.status, status, "{target} {body}: {text}");
        assert!(
            text.contains(needle),
            "{target} {body}: '{needle}' not in {text}"
        );
    }

    fn job(&self, id: u64) -> JobDto {
        let r = request(self.addr(), "GET", &format!("/api/v3/jobs/{id}"));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_keys::<JobDto>(&v);
        serde_json::from_value(v).unwrap()
    }

    fn cancel_all(&self) {
        for j in self.jobs().jobs.iter().filter(|j| j.status == "running") {
            let r = self.post(&format!("/api/v3/jobs/{}/cancel", j.job_id), &Value::Null);
            assert_eq!(r.status, 200);
        }
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn editor_catalog_estimate_and_dt2_share_codes_round_trip() {
    use serde_json::json;
    let env = JobsEnv::new("editor");
    // The catalog is a pure GET (served read-only too) covering every override key.
    let r = request(env.addr(), "GET", "/api/v3/editor");
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_keys::<EditorCatalog>(&v);
    let cat: EditorCatalog = serde_json::from_value(v).unwrap();
    let keys: Vec<&str> = cat.params.iter().map(|p| p.key.as_str()).collect();
    let fields: Vec<&str> = SpecOverrides::FIELDS.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        keys, fields,
        "every SpecOverrides key has exactly one catalog entry"
    );
    assert_eq!(cat.categories.len(), 4);
    assert_eq!(cat.presets.len(), 5);
    let earth = cat
        .presets
        .iter()
        .find(|p| p.preset == "earthlike")
        .unwrap();
    assert_eq!(earth.values["radius_m"], json!(6_371_000.0));
    assert_eq!(earth.values["gravity_m_s2"], json!(9.80665));
    assert!(earth.carbon_cycle && !earth.values.contains_key("co2_ppm"));
    let europa = cat
        .presets
        .iter()
        .find(|p| p.preset == "europa_ice")
        .unwrap();
    assert!(!europa.carbon_cycle);
    for p in &cat.presets {
        assert_eq!(
            p.values.len(),
            keys.len() - 1,
            "{}: every key but co2_ppm",
            p.preset
        );
    }
    let spec_keys = cat.params.iter().filter(|p| p.tier == "spec").count();
    assert_eq!(spec_keys, 14, "all 14 PlanetSpec physics values");
    let ro = env.read_only.as_ref().unwrap().local_addr();
    assert_eq!(request(ro, "GET", "/api/v3/editor").status, 200);

    // Estimate: exact grid geometry plus the calibrated cost.
    let est_body = |face_res: u32| {
        json!({ "preset": "earthlike", "face_res": face_res, "duration_myr": 50.0, "dt_myr": 5.0,
                "finisher_steps": 3, "threads": 2 })
    };
    let r = env.post("/api/v3/estimate", &est_body(16));
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_keys::<EstimateResponse>(&v);
    let e: EstimateResponse = serde_json::from_value(v).unwrap();
    assert_eq!(
        (e.cells, e.deep_time_epochs, e.expected_epochs),
        (1536, 10, 13)
    );
    let mean = (4.0 * std::f64::consts::PI * 6_371_000f64.powi(2) / 1536.0).sqrt() / 1000.0;
    assert!(
        (e.cell_spacing_km - mean).abs() < 1e-9,
        "{}",
        e.cell_spacing_km
    );
    assert!((e.face_center_spacing_km - 6371.0 * std::f64::consts::PI / 32.0).abs() < 1e-9);
    assert!((e.sec_per_epoch - 2.4).abs() < 1e-9 && (e.total_seconds - 2.4 * 14.0).abs() < 1e-6);
    assert!(
        e.bench_rss_bytes > 3_000_000 && e.bench_rss_bytes < 17_600_000,
        "{}",
        e.bench_rss_bytes
    );
    // The coupled-run calibration reproduces the measured 13-epoch N=16 peak.
    assert!(
        (e.peak_rss_bytes as f64 - 94_949_376.0).abs() < 2.0,
        "{}",
        e.peak_rss_bytes
    );
    assert!(e.calibration.contains("BENCHMARKS.md"));
    // N = 64 is a measured point (13 epochs: 797.78 MB, 68 s per deep-time epoch), not an
    // extrapolation; N = 128 extends it with the grounded N = 32 to 64 slopes.
    let n64: EstimateResponse =
        serde_json::from_slice(&env.post("/api/v3/estimate", &est_body(64)).body).unwrap();
    assert!(
        (n64.peak_rss_bytes as f64 - 797_782_016.0).abs() < 2.0,
        "{}",
        n64.peak_rss_bytes
    );
    assert!((n64.sec_per_epoch - 68.0).abs() < 1e-9);
    assert!(n64.calibration.contains("N=8, 16, 32, 64"));
    let big: EstimateResponse =
        serde_json::from_slice(&env.post("/api/v3/estimate", &est_body(128)).body).unwrap();
    assert_eq!(big.bench_rss_bytes, 190_500_000);
    assert!(big.peak_rss_bytes > n64.peak_rss_bytes);
    assert!((big.sec_per_epoch / n64.sec_per_epoch - 68.0 / 10.5).abs() < 1e-9);
    let mut small = est_body(16);
    small["spec_overrides"] = json!({ "radius_m": 3_185_500.0 });
    let half: EstimateResponse =
        serde_json::from_slice(&env.post("/api/v3/estimate", &small).body).unwrap();
    assert!((half.cell_spacing_km - mean / 2.0).abs() < 1e-9);
    for (why, body) in [
        ("face_res", est_body(12)),
        (
            "epochs",
            json!({ "preset": "earthlike", "face_res": 16, "duration_myr": 50.0, "dt_myr": 7.0, "finisher_steps": 3, "threads": 2 }),
        ),
        (
            "preset",
            json!({ "preset": "pluto", "face_res": 16, "duration_myr": 50.0, "dt_myr": 5.0, "finisher_steps": 3, "threads": 2 }),
        ),
        (
            "override",
            json!({ "preset": "earthlike", "face_res": 16, "duration_myr": 50.0, "dt_myr": 5.0, "finisher_steps": 3, "threads": 2, "spec_overrides": { "radius": 1.0 } }),
        ),
        ("missing", json!({ "preset": "earthlike", "face_res": 16 })),
    ] {
        let r = env.post("/api/v3/estimate", &body);
        assert_eq!(r.status, 400, "{why}: {}", String::from_utf8_lossy(&r.body));
    }

    // DT2 share codes: defaults dropped, deterministic, round trip, checksum, canonical form.
    let spec = json!({
        "preset": "earthlike", "seed": 7, "face_res": 16, "duration_myr": 100.0, "dt_myr": 5.0,
        "finisher_steps": 3,
        "spec_overrides": { "gravity_m_s2": 9.80665, "radius_m": 7.0e6, "solar_constant_scale": 1.05, "live_dynamics": false },
    });
    let r = env.post("/api/v3/share-code/encode", &spec);
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_keys::<ShareCodeResponse>(&v);
    let enc: ShareCodeResponse = serde_json::from_value(v).unwrap();
    assert!(enc.code.starts_with("DT2."), "{}", enc.code);
    assert_eq!(enc.dropped_defaults, ["gravity_m_s2"]);
    let o = enc.spec.spec_overrides.clone().unwrap();
    assert_eq!(
        (
            o.gravity_m_s2,
            o.radius_m,
            o.solar_constant_scale,
            o.live_dynamics
        ),
        (None, Some(7.0e6), Some(1.05), Some(false))
    );
    let again: ShareCodeResponse =
        serde_json::from_slice(&env.post("/api/v3/share-code/encode", &spec).body).unwrap();
    assert_eq!(again.code, enc.code, "deterministic");
    let r = env.post("/api/v3/share-code/decode", &json!({ "code": enc.code }));
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let dec: ShareCodeResponse = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(dec.spec, enc.spec);
    let re: ShareCodeResponse = serde_json::from_slice(
        &env.post(
            "/api/v3/share-code/encode",
            &serde_json::to_value(&dec.spec).unwrap(),
        )
        .body,
    )
    .unwrap();
    assert_eq!(re.code, enc.code, "decode then encode is the identity");
    let plain = json!({ "preset": "venuslike", "seed": 1, "face_res": 8, "duration_myr": 50.0, "dt_myr": 5.0, "finisher_steps": 0 });
    let p: ShareCodeResponse =
        serde_json::from_slice(&env.post("/api/v3/share-code/encode", &plain).body).unwrap();
    assert_eq!(p.spec.spec_overrides, None);
    let mid = enc.code.len() / 2;
    let swap = if &enc.code[mid..=mid] == "A" {
        "B"
    } else {
        "A"
    };
    let tampered = format!("{}{swap}{}", &enc.code[..mid], &enc.code[mid + 1..]);
    for (why, code) in [
        ("tampered", tampered),
        ("prefix", enc.code.replacen("DT2.", "DT1.", 1)),
        ("truncated", enc.code[..enc.code.len() - 3].to_string()),
        ("alphabet", format!("{}+", enc.code)),
    ] {
        let r = env.post("/api/v3/share-code/decode", &json!({ "code": code }));
        assert_eq!(r.status, 400, "{why}: {}", String::from_utf8_lossy(&r.body));
    }
    let mut bad = spec.clone();
    bad["spec_overrides"]["eccentricity"] = json!(1.0);
    assert_eq!(env.post("/api/v3/share-code/encode", &bad).status, 400);
    let mut co2 = plain.clone();
    co2["spec_overrides"] = json!({ "co2_ppm": 400.0 });
    let r = env.post("/api/v3/share-code/encode", &co2);
    assert_eq!(r.status, 400, "venuslike has no carbon cycle");

    // Pure POSTs still need an interactive, same-origin server.
    let body = serde_json::to_vec(&est_body(16)).unwrap();
    let mut h = env.same_origin();
    h[0].1 = format!("127.0.0.1:{}", ro.port());
    h[1].1 = format!("http://127.0.0.1:{}", ro.port());
    h.push(("Content-Length", body.len().to_string()));
    assert_eq!(
        exchange(ro, "POST", "/api/v3/estimate", &h, &body).status,
        405
    );
    let mut h = vec![
        ("Host", format!("127.0.0.1:{}", env.addr().port())),
        ("Origin", "https://evil.example".to_string()),
        ("Content-Type", "application/json".to_string()),
    ];
    h.push(("Content-Length", body.len().to_string()));
    assert_eq!(
        exchange(env.addr(), "POST", "/api/v3/estimate", &h, &body).status,
        403
    );

    let s = schema();
    for (method, path, req) in [
        ("GET", "/api/v3/editor", None),
        ("GET", "/api/v3/jobs/{job_id}", None),
        ("POST", "/api/v3/estimate", Some("EstimateRequest")),
        ("POST", "/api/v3/share-code/encode", Some("ShareCodeSpec")),
        (
            "POST",
            "/api/v3/share-code/decode",
            Some("ShareCodeDecodeRequest"),
        ),
        ("POST", "/api/v3/jobs/resume", Some("ResumeJobRequest")),
        ("POST", "/api/v3/jobs/fork", Some("ForkJobRequest")),
    ] {
        let e = s
            .endpoints
            .iter()
            .find(|e| e.method == method && e.path == path)
            .unwrap_or_else(|| panic!("{method} {path} unpublished"));
        assert_eq!(e.request_type.as_deref(), req);
    }
    for t in [
        "SpecOverrides",
        "EditorCatalog",
        "EstimateResponse",
        "ShareCodeResponse",
        "ResumeJobRequest",
        "ForkJobRequest",
    ] {
        assert!(s.types.iter().any(|x| x.name == t), "{t}");
    }
}

#[test]
fn jobs_resume_continue_and_fork_spawn_the_cli_contracts_and_report_live_progress() {
    use serde_json::json;
    let env = JobsEnv::new("resume-fork");
    let src = env.runs_root.join("coupled");
    coupled_store(&src);
    let srcs = src.display().to_string();
    let store = |run: &str| env.runs_root.join(run).display().to_string();

    // Resume in place: `v3 run --resume`, the recipe read from the latest checkpoint.
    let job = env.accepted(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "coupled", "threads": 2 }),
    );
    assert_eq!(
        (job.kind.as_str(), job.run_id.as_str(), job.expected_epochs),
        ("resume", "coupled", 5)
    );
    assert_eq!(
        (
            job.preset.as_str(),
            job.seed,
            job.face_res,
            job.duration_myr
        ),
        ("earthlike", 42, 8, 10.0)
    );
    assert_eq!((job.source_run_id.clone(), job.fork_epoch), (None, None));
    let mut want = strings(&["v3", "run", "--resume", "--threads", "2", "--store"]);
    want.push(srcs.clone());
    assert_eq!(env.args_of("coupled"), want);
    // Live progress comes from the child's progress.json (only when its pid matches).
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut live = env.job(job.job_id);
    while live.stage.is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        live = env.job(job.job_id);
    }
    assert_eq!(live.stage.as_deref(), Some("deep_time"), "{live:?}");
    assert_eq!(
        (live.permille, live.eta_s, live.peak_rss_bytes),
        (Some(400), Some(12.5), Some(2_000_000))
    );
    assert_eq!(
        (live.elapsed_s, live.progress_error.clone()),
        (Some(3.5), None)
    );
    env.refused(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "coupled", "threads": 2 }),
        400,
        "already has a running job",
    );
    assert_eq!(
        env.post(&format!("/api/v3/jobs/{}/cancel", job.job_id), &Value::Null)
            .status,
        200
    );
    // A record from another process is not this job's.
    let stale = env.job(job.job_id);
    let mut rec: Value =
        serde_json::from_slice(&fs::read(src.join("progress.json")).unwrap()).unwrap();
    rec["pid"] = json!(1);
    fs::write(src.join("progress.json"), serde_json::to_vec(&rec).unwrap()).unwrap();
    assert_eq!(env.job(job.job_id).stage, None, "{stale:?}");
    fs::write(src.join("progress.json"), b"{ not json").unwrap();
    assert!(env.job(job.job_id).progress_error.is_some());
    fs::remove_file(src.join("progress.json")).unwrap();

    // Continue: a longer lineage branch forked from the last deep-time checkpoint.
    let cont = env.accepted(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "coupled", "threads": 2, "extend_myr": 10.0, "new_run_id": "coupled-cont" }),
    );
    assert_eq!(
        (cont.kind.as_str(), cont.run_id.as_str()),
        ("continue", "coupled-cont")
    );
    assert_eq!(
        (cont.source_run_id.as_deref(), cont.fork_epoch),
        (Some("coupled"), Some(2))
    );
    assert_eq!((cont.duration_myr, cont.expected_epochs), (20.0, 7));
    let mut want = strings(&["v3", "fork", "--from-store"]);
    want.push(srcs.clone());
    want.extend(strings(&[
        "--epoch",
        "2",
        "--duration-myr",
        "20",
        "--threads",
        "2",
        "--store",
    ]));
    want.push(store("coupled-cont"));
    assert_eq!(env.args_of("coupled-cont"), want);
    for (body, needle) in [
        (
            json!({ "run_id": "coupled", "threads": 2, "extend_myr": 10.0 }),
            "new_run_id",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "extend_myr": 5.0, "target_duration_myr": 20.0, "new_run_id": "c2" }),
            "not both",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "target_duration_myr": 10.0, "new_run_id": "c2" }),
            "must exceed",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "target_duration_myr": 12.0, "new_run_id": "c2" }),
            "integer number of epochs",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "extend_myr": -5.0, "new_run_id": "c2" }),
            "extend_myr",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "extend_myr": 5.0, "new_run_id": "coupled" }),
            "differ",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "new_run_id": "c2" }),
            "only used with",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "extend_myr": 5.0, "new_run_id": "coupled-cont" }),
            "already",
        ),
        (json!({ "run_id": "coupled", "threads": 0 }), "threads"),
        (
            json!({ "run_id": "coupled" }),
            "missing required field 'threads'",
        ),
        (
            json!({ "run_id": "coupled", "threads": 2, "extend": 5 }),
            "unknown field 'extend'",
        ),
        (
            json!({ "run_id": RUN, "threads": 2 }),
            "not a coupled run store",
        ),
        (
            json!({ "run_id": "nothing-here", "threads": 2 }),
            "not a coupled run store",
        ),
        (json!({ "run_id": "../escape", "threads": 2 }), "run"),
    ] {
        env.refused("/api/v3/jobs/resume", &body, 400, needle);
    }

    // Fork from any checkpoint with the recipe-carried overrides.
    let fork = env.accepted(
        "/api/v3/jobs/fork",
        &json!({ "source_run_id": "coupled", "run_id": "coupled-fork", "epoch": 1, "threads": 2,
                 "seed": 7, "co2_ppm": 600.0, "solar_constant_scale": 0.98 }),
    );
    assert_eq!(
        (fork.kind.as_str(), fork.seed, fork.fork_epoch),
        ("fork", 7, Some(1))
    );
    assert_eq!(fork.source_run_id.as_deref(), Some("coupled"));
    let mut want = strings(&["v3", "fork", "--from-store"]);
    want.push(srcs.clone());
    want.extend(strings(&[
        "--epoch",
        "1",
        "--seed",
        "7",
        "--solar-constant-scale",
        "0.98",
        "--co2-ppm",
        "600",
        "--threads",
        "2",
        "--store",
    ]));
    want.push(store("coupled-fork"));
    assert_eq!(env.args_of("coupled-fork"), want);
    let longer = env.accepted(
        "/api/v3/jobs/fork",
        &json!({ "source_run_id": "coupled", "run_id": "coupled-fork2", "epoch": 2, "threads": 1, "duration_myr": 30.0 }),
    );
    assert_eq!((longer.duration_myr, longer.expected_epochs), (30.0, 9));
    let fork_body = |run: &str, epoch: u64| json!({ "source_run_id": "coupled", "run_id": run, "epoch": epoch, "threads": 2 });
    for (body, needle) in [
        (fork_body("f9", 9), "no checkpoint at epoch 9"),
        (fork_body("coupled", 1), "differ"),
        (fork_body(RUN, 1), "already exists"),
        (fork_body("coupled-fork", 1), "already has a running job"),
        (
            json!({ "source_run_id": RUN, "run_id": "f", "epoch": 1, "threads": 2 }),
            "not a coupled run store",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "epoch": 2, "threads": 2, "duration_myr": 5.0 }),
            "ends before",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "epoch": 1, "threads": 2, "duration_myr": 12.0 }),
            "integer number of epochs",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "epoch": 1, "threads": 2, "solar_constant_scale": 0.0 }),
            "solar_constant_scale",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "epoch": 1, "threads": 2, "co2_ppm": -1.0 }),
            "co2_ppm",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "threads": 2 }),
            "missing required field 'epoch'",
        ),
        (
            json!({ "source_run_id": "coupled", "run_id": "f", "epoch": 1, "threads": 2, "spec_overrides": {} }),
            "unknown field",
        ),
    ] {
        env.refused("/api/v3/jobs/fork", &body, 400, needle);
    }

    // A completed run continues only as a branch; a legacy store (spec/body overrides recorded
    // in the sidecar, a checkpointed recipe without them) is refused for resume and fork.
    env.cancel_all();
    fs::create_dir_all(src.join("cli_reports")).unwrap();
    fs::write(src.join("cli_reports/final.json"), b"{}").unwrap();
    env.refused(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "coupled", "threads": 2 }),
        400,
        "already completed",
    );
    fs::write(
        src.join("cli_reports/spec_overrides.json"),
        serde_json::to_vec(
            &json!({ "overrides": { "gravity_m_s2": 11.0, "co2_ppm": null }, "physical": true }),
        )
        .unwrap(),
    )
    .unwrap();
    env.refused(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "coupled", "threads": 2, "extend_myr": 5.0, "new_run_id": "c3" }),
        400,
        "spec/body overrides (gravity_m_s2)",
    );
    env.refused(
        "/api/v3/jobs/fork",
        &fork_body("f3", 1),
        400,
        "spec/body overrides",
    );

    // A store whose recipe carries its spec and body overrides resumes, continues and forks: the
    // jobs report the carried values and the CLI rebuilds the same planet from the recipe.
    let tuned_src = env.runs_root.join("overridden");
    coupled_store_with(
        &tuned_src,
        Some(std::collections::BTreeMap::from([
            ("radius_m".to_string(), 6.5e6),
            ("rotation_period_s".to_string(), 90_000.0),
        ])),
    );
    fs::create_dir_all(tuned_src.join("cli_reports")).unwrap();
    fs::write(
        tuned_src.join("cli_reports/spec_overrides.json"),
        serde_json::to_vec(
            &json!({ "overrides": { "radius_m": 6.5e6, "rotation_period_s": 90000.0 }, "physical": true, "resumable": true }),
        )
        .unwrap(),
    )
    .unwrap();
    let carried = |j: &JobDto| {
        let o = j
            .spec_overrides
            .clone()
            .expect("carried overrides reported");
        (o.radius_m, o.rotation_period_s, o.gravity_m_s2)
    };
    let want_ov = (Some(6.5e6), Some(90_000.0), None);
    let resumed = env.accepted(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "overridden", "threads": 2 }),
    );
    assert_eq!(
        (
            resumed.kind.as_str(),
            resumed.expected_epochs,
            carried(&resumed)
        ),
        ("resume", 5, want_ov)
    );
    let cont = env.accepted(
        "/api/v3/jobs/resume",
        &json!({ "run_id": "overridden", "threads": 2, "extend_myr": 5.0, "new_run_id": "overridden-cont" }),
    );
    assert_eq!((cont.kind.as_str(), carried(&cont)), ("continue", want_ov));
    let forked = env.accepted(
        "/api/v3/jobs/fork",
        &json!({ "source_run_id": "overridden", "run_id": "overridden-fork", "epoch": 1, "threads": 2, "seed": 9 }),
    );
    assert_eq!(
        (forked.kind.as_str(), forked.seed, carried(&forked)),
        ("fork", 9, want_ov)
    );
    assert_eq!(
        env.args_of("overridden-fork")[..4],
        strings(&[
            "v3",
            "fork",
            "--from-store",
            tuned_src.display().to_string().as_str()
        ])[..]
    );
    env.cancel_all();

    // Launch with overrides: validated by building the exact tuple, passed as --spec-json.
    let mut launch = launch_body("tuned");
    launch["spec_overrides"] =
        json!({ "gravity_m_s2": 10.5, "obliquity_rad": 0.3, "solar_constant_scale": 1.02 });
    let tuned = env.accepted("/api/v3/jobs", &launch);
    let o = tuned.spec_overrides.clone().unwrap();
    assert_eq!(
        (
            o.gravity_m_s2,
            o.obliquity_rad,
            o.solar_constant_scale,
            o.radius_m
        ),
        (Some(10.5), Some(0.3), Some(1.02), None)
    );
    let got = env.args_of("tuned");
    let k = got
        .iter()
        .position(|a| a == "--spec-json")
        .expect("--spec-json passed");
    let doc: SpecOverrides = serde_json::from_str(&got[k + 1]).unwrap();
    assert_eq!(doc, o);
    assert_eq!(got.last().unwrap(), &store("tuned"));
    let mut none = launch_body("plain-null");
    none["spec_overrides"] = Value::Null;
    let plain = env.accepted("/api/v3/jobs", &none);
    assert_eq!(plain.spec_overrides, None);
    assert!(
        !env.args_of("plain-null")
            .contains(&"--spec-json".to_string())
    );
    for (ov, needle) in [
        (json!({ "radius_m": -1.0 }), "radius_m"),
        (json!({ "gravity": 9.0 }), "unknown field"),
        (json!({ "inner_core_radius_frac": 0.9 }), "core"),
        (json!({ "eccentricity": 0.95 }), "eccentricity"),
        (json!({ "finisher_step_yr": 100.0 }), "finisher_step_yr"),
    ] {
        let mut b = launch_body("bad-ov");
        b["spec_overrides"] = ov.clone();
        env.refused("/api/v3/jobs", &b, 400, needle);
    }
    let mut mars = launch_body("mars-co2");
    mars["preset"] = json!("marslike");
    mars["spec_overrides"] = json!({ "co2_ppm": 500.0 });
    env.refused("/api/v3/jobs", &mars, 400, "carbon cycle");
    assert!(!env.runs_root.join("bad-ov").exists() && !env.runs_root.join("mars-co2").exists());

    // Single-job reads.
    assert_eq!(request(env.addr(), "GET", "/api/v3/jobs/999").status, 404);
    assert_eq!(request(env.addr(), "GET", "/api/v3/jobs/abc").status, 400);
    let ro = env.read_only.as_ref().unwrap().local_addr();
    assert_eq!(request(ro, "GET", "/api/v3/jobs/1").status, 404);
    env.cancel_all();
}

const EDITOR_HARNESS: &str = r#"
import { ApiClient, ApiError } from "./api_client.js";
import { branchRunId, checkParam, entriesFrom, estimatePhrase, formatBytes, fromDisplay, hasPhysicalOverrides, jobPhrase, jobProgress, overridesFrom, runActionsPanel, toDisplay, validateContinue, validateFork } from "./run_launcher.js";
const [, , base] = process.argv;
const api = new ApiClient(base);
await api.bootstrap();
const out = {};
const refusal = async (fn) => { try { await fn(); return "accepted"; } catch (e) { return e instanceof ApiError ? [e.status, e.code] : String(e); } };
const cat = await api.editor();
out.catalog = [cat.categories.length, cat.params.length, cat.presets.length, typeof runActionsPanel];
const rot = cat.params.find((p) => p.key === "rotation_period_s");
out.display = [rot.display_unit, toDisplay(rot, 86400), fromDisplay(rot, 24)];
const obl = cat.params.find((p) => p.key === "obliquity_rad");
out.obliquity = [checkParam(obl, 4) !== null, checkParam(obl, 0.4)];
const ov = overridesFrom(cat, { rotation_period_s: "20", radius_m: "", solar_constant_scale: "1.1", live_dynamics: false });
out.overrides = ov;
out.badOverride = overridesFrom(cat, { eccentricity: "0.99" }).error;
out.entries = entriesFrom(cat, ov.overrides);
out.physical = [hasPhysicalOverrides(cat, ov.overrides), hasPhysicalOverrides(cat, { solar_constant_scale: 1.1 })];
const est = await api.estimate({ preset: "earthlike", face_res: 16, duration_myr: 50, dt_myr: 5, finisher_steps: 3, threads: 2 });
out.estimate = [est.cells, est.expected_epochs, Math.round(est.cell_spacing_km)];
out.estimatePhrase = estimatePhrase(est);
const spec = { preset: "earthlike", seed: 11, face_res: 8, duration_myr: 50, dt_myr: 5, finisher_steps: 3, spec_overrides: ov.overrides };
const enc = await api.shareEncode(spec);
const dec = await api.shareDecode(enc.code);
out.share = [enc.code.startsWith("DT2."), JSON.stringify(dec.spec) === JSON.stringify(enc.spec), (await api.shareEncode(dec.spec)).code === enc.code];
out.shareBad = await refusal(() => api.shareDecode(enc.code.slice(0, -3) + "AAA"));
const resumed = await api.resumeJob({ run_id: "coupled", threads: 2 });
out.resume = [resumed.kind, resumed.expected_epochs, resumed.status];
const one = await api.job(resumed.job_id);
out.oneJob = [one.job_id === resumed.job_id, "stage" in one, "peak_rss_bytes" in one];
await api.cancelJob(resumed.job_id);
const forked = await api.forkJob({ source_run_id: "coupled", run_id: "js-fork", epoch: 1, threads: 2, seed: 3 });
out.fork = [forked.kind, forked.fork_epoch, forked.seed, forked.source_run_id];
out.forkTypo = await refusal(() => api.forkJob({ source_run_id: "coupled", run_id: "js-fork2", epoch: 1, threads: 2, typo: 1 }));
out.forkMissing = await refusal(() => api.forkJob({ source_run_id: "coupled", run_id: "js-fork3", threads: 2 }));
out.forkServer = await refusal(() => api.forkJob({ source_run_id: "coupled", run_id: "js-fork4", epoch: 77, threads: 2 }));
const cont = await api.resumeJob({ run_id: "coupled", threads: 2, extend_myr: 5, new_run_id: "js-cont" });
out.cont = [cont.kind, cont.source_run_id, cont.fork_epoch, cont.duration_myr];
const launched = await api.launchJob({ run_id: "js-tuned", preset: "earthlike", seed: 1, face_res: 8, duration_myr: 50, dt_myr: 5, finisher_steps: 3, threads: 2, spec_overrides: ov.overrides });
out.launched = [launched.kind, launched.spec_overrides.rotation_period_s, launched.spec_overrides.radius_m];
for (const j of (await api.jobs()).jobs) if (j.status === "running") await api.cancelJob(j.job_id);
out.progress = jobProgress({ status: "running", committed_epochs: 2, expected_epochs: 5, permille: 400, stage: "deep_time", eta_s: 75, peak_rss_bytes: 18e6 });
out.progressEpochs = jobProgress({ status: "running", committed_epochs: 1, expected_epochs: 4, permille: null, stage: null, eta_s: null, peak_rss_bytes: null });
out.phrase = jobPhrase({ kind: "continue", status: "running", run_id: "r", committed_epochs: 2, expected_epochs: 5, permille: 400, stage: "deep_time", eta_s: 75, peak_rss_bytes: 18e6, started_unix_s: 1000 }, 1065 * 1000);
out.validate = [
  validateContinue({ run_id: "a", new_run_id: "a", extend_myr: 5, threads: 2 }) !== null,
  validateContinue({ run_id: "a", new_run_id: "b", extend_myr: 5, threads: 2 }),
  validateFork({ source_run_id: "a", run_id: "b", epoch: 1, threads: 2 }),
  validateFork({ source_run_id: "a", run_id: "b", epoch: -1, threads: 2 }) !== null,
  validateFork({ source_run_id: "a", run_id: "b", epoch: 1, threads: 2, co2_ppm: 0 }) !== null,
];
out.branch = branchRunId("x".repeat(200), "cont", new Date(2026, 0, 2, 3, 4, 5));
out.bytes = [formatBytes(712e3), formatBytes(18e6), formatBytes(1.2e9)];
console.log(JSON.stringify(out));
"#;

#[test]
fn js_editor_estimate_share_codes_resume_and_fork_drive_the_interactive_server() {
    // Wiring that holds even where node is missing.
    let html = ui::INDEX.body;
    for id in ["id=\"run-continue\"", "id=\"run-fork\"", "id=\"new-run\""] {
        assert!(html.contains(id), "index.html lacks {id}");
    }
    let asset = |name: &str| ui::find(name).unwrap().body.to_string();
    let app = asset("app.js");
    assert!(
        app.contains("runActionsPanel(")
            && app.contains("jobProgress(")
            && app.contains("openRunAction(")
    );
    let launcher = asset("run_launcher.js");
    for needle in [
        "api.editor()",
        "api.estimate(",
        "api.shareEncode(",
        "api.shareDecode(",
        "api.resumeJob(",
        "api.forkJob(",
    ] {
        assert!(launcher.contains(needle), "run_launcher.js lacks {needle}");
    }
    let env = JobsEnv::new("js-editor");
    coupled_store(&env.runs_root.join("coupled"));
    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS editor harness skipped");
        return;
    };
    let dir = temp_root("js-editor");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("editor.mjs"), EDITOR_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("editor.mjs")
        .arg(format!("http://{}", env.addr()))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "editor harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    use serde_json::json;
    let n = SpecOverrides::FIELDS.len();
    assert_eq!(got["catalog"], json!([4, n, 5, "function"]));
    assert_eq!(got["display"], json!(["h", 24, 86400]));
    assert_eq!(got["obliquity"], json!([true, null]));
    assert_eq!(
        got["overrides"],
        json!({ "overrides": { "rotation_period_s": 72000, "solar_constant_scale": 1.1, "live_dynamics": false }, "error": null })
    );
    assert!(
        got["badOverride"]
            .as_str()
            .unwrap()
            .contains("Orbital eccentricity"),
        "{}",
        got["badOverride"]
    );
    assert_eq!(
        got["entries"],
        json!({ "rotation_period_s": 20, "solar_constant_scale": 1.1, "live_dynamics": false })
    );
    assert_eq!(got["physical"], json!([true, false]));
    assert_eq!(got["estimate"][0], 1536);
    assert_eq!(got["estimate"][1], 13);
    assert!(
        got["estimatePhrase"]
            .as_str()
            .unwrap()
            .starts_with("N=16: 1,536 cells"),
        "{}",
        got["estimatePhrase"]
    );
    assert_eq!(got["share"], json!([true, true, true]));
    assert_eq!(got["shareBad"], json!([400, "InvalidConfig"]));
    assert_eq!(got["resume"], json!(["resume", 5, "running"]));
    assert_eq!(got["oneJob"], json!([true, true, true]));
    assert_eq!(got["fork"], json!(["fork", 1, 3, "coupled"]));
    assert_eq!(got["forkTypo"], json!([0, "Contract"]));
    assert_eq!(got["forkMissing"], json!([0, "Contract"]));
    assert_eq!(got["forkServer"], json!([400, "InvalidConfig"]));
    assert_eq!(got["cont"], json!(["continue", "coupled", 2, 15]));
    assert_eq!(got["launched"], json!(["launch", 72000, null]));
    assert_eq!(
        got["progress"],
        json!({ "pct": 40, "stage": "deep_time", "detail": "deep time, ETA 1m 15s, peak RAM 18.0 MB" })
    );
    assert_eq!(
        got["progressEpochs"],
        json!({ "pct": 25, "stage": null, "detail": "" })
    );
    assert_eq!(
        got["phrase"],
        "Running continue r: epoch 2 / 5 (1:05, deep time, ETA 1m 15s, peak RAM 18.0 MB)"
    );
    assert_eq!(got["validate"], json!([true, null, null, true, true]));
    let branch = got["branch"].as_str().unwrap();
    assert!(
        branch.len() == 128 && branch.ends_with("-cont-20260102-030405"),
        "{branch}"
    );
    assert_eq!(got["bytes"], json!(["712 KB", "18.0 MB", "1.20 GB"]));
    let _ = fs::remove_dir_all(&dir);
}

mod tiles;
