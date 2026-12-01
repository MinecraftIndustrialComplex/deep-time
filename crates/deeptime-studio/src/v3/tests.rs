// SPDX-License-Identifier: MPL-2.0
//! v3 Studio integration tests over real TCP. Fixtures are the deterministic two-age specimen
//! saved into a temporary v3 run store; no simulation runs.

use super::api::*;
use super::launcher::{ChildRunLauncher, ChildRunLauncherConfig, ChildRunStatus};
use super::server::{StudioServerConfig, StudioV3Server};
use super::store::{
    StudioStoreConfig, StudioStoreService, estimate_read_model_bytes, validate_run_id,
};
use super::wire;
use deeptime_format::v3::dtva::{DtvaReader, Encoding};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{
    AdvectionRule, ContentHash, DenseFieldPlane, DiffSemantics, ErrorCode, FailureBundleHeader,
    FieldBuffer, FieldDType, FieldDesc, FieldId, FrameClass, ProjectionKind, ReadModel,
    Realization, RunId, SplitMergeRule, VerticalBudget,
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
            e.response_type == "DTVA v2" || names.contains(e.response_type.as_str()),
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
