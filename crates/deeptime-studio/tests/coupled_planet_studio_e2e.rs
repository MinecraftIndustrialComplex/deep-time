// SPDX-License-Identifier: MPL-2.0
//! Wave 4-5 (M7) end-to-end real coupled Earthlike planet verification through `StudioV3Server`.
//!
//! Runs a real coupled `deeptime-core::v3` Earthlike planet into a temp `runs_root`, starts
//! `StudioV3Server` on loopback port 0, and verifies over real HTTP/1.1 TCP:
//! - `/api/v3/runs` and `/summary` discover the coupled planet with exact `PlanetId`
//! - Multiple stored field planes (`/plane?field=...`) serve finite values matching `ReadModel`
//! - `/locate` + `/probe` + `/slice` (`DTVA` v2 at 191 sections) return valid geological columns,
//!   strata, `InteriorProfile`, and voxel slices matching `MaterialEvaluator`
//! - `/api/v3/diff` computes exact temporal continuous and categorical diffs across real epochs
//! - Zero CORS headers on every response (including rejected methods and foreign `Origin` header)

use deeptime_core::v3::{CoupledEngine, PresetKind, RayonExecutor, RunRecipe, RunStore};
use deeptime_format::v3::ContainerProfile;
use deeptime_format::v3::dtva::{DtvaReader, Encoding};
use deeptime_model::{
    FieldBuffer, NoopObserver, ProjectionKind, ReadModel, Realization, VerticalBudget,
};
use deeptime_studio::v3::api::{
    CELL_ORDER, DiffResponse, EpochSummary, LocateResponse, PlaneResponse, ProbeResponse,
    RunsResponse,
};
use deeptime_studio::v3::{
    StudioServerConfig, StudioStoreConfig, StudioStoreService, StudioV3Server, wire,
};
use deeptime_synth::v3::{MaterialEvaluator, SectionContent, WorldProjection};
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const RUN_NAME: &str = "earth-coupled";
const CIRC_2M: i64 = 2_097_152;
const SECTIONS_191: u32 = 191;

struct StudioHarness {
    root: PathBuf,
    server: Option<StudioV3Server>,
}

impl StudioHarness {
    fn new(tag: &str) -> (Self, PathBuf) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let shm = PathBuf::from("/dev/shm");
        let base = if shm.is_dir() {
            shm
        } else {
            std::env::temp_dir()
        };
        let root = base.join("deeptime-studio-m7-e2e").join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if root.exists() {
            fs::remove_dir_all(&root).expect("clear old studio root");
        }
        fs::create_dir_all(&root).expect("create studio root");
        (
            Self {
                root: root.clone(),
                server: None,
            },
            root,
        )
    }

    fn start(&mut self) -> SocketAddr {
        let svc = Arc::new(
            StudioStoreService::new(StudioStoreConfig::new(&self.root, 512 * 1024 * 1024))
                .expect("create studio store service"),
        );
        let server = StudioV3Server::start(StudioServerConfig::loopback(0), svc)
            .expect("start StudioV3Server on loopback port 0");
        let addr = server.local_addr();
        assert!(addr.ip().is_loopback(), "server must bind loopback");
        self.server = Some(server);
        addr
    }
}

impl Drop for StudioHarness {
    fn drop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Sends one raw HTTP/1.1 request with a hostile `Origin` header and enforces zero CORS headers.
fn http_request(addr: SocketAddr, method: &str, target: &str) -> HttpResp {
    let mut stream = TcpStream::connect(addr).expect("connect to StudioV3Server");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("set socket timeout");
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\n\
         Connection: close\r\n\r\n"
    )
    .expect("write HTTP request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read HTTP response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header terminator");
    let head = String::from_utf8(raw[..split].to_vec()).expect("UTF-8 HTTP headers");
    let body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .expect("status line")
        .split(' ')
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let headers: Vec<(String, String)> = lines
        .map(|l| {
            let (k, v) = l.split_once(':').expect("header colon");
            (k.trim().to_ascii_lowercase(), v.trim().to_string())
        })
        .collect();
    let content_len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .expect("content-length header")
        .1
        .parse()
        .expect("numeric content-length");
    assert_eq!(content_len, body.len(), "{method} {target} content-length");

    // Zero CORS headers and no reflected origin on every response.
    for (k, v) in &headers {
        assert!(
            !k.starts_with("access-control-"),
            "{method} {target} emitted forbidden CORS header {k}: {v}"
        );
        assert!(
            !v.contains("evil.example"),
            "{method} {target} reflected foreign Origin in {k}: {v}"
        );
    }
    assert_eq!(
        headers
            .iter()
            .find(|(k, _)| k == "x-content-type-options")
            .map(|(_, v)| v.as_str()),
        Some("nosniff"),
        "{method} {target} missing nosniff"
    );

    HttpResp {
        status,
        headers,
        body,
    }
}

fn get_json<T: DeserializeOwned>(addr: SocketAddr, target: &str) -> T {
    let r = http_request(addr, "GET", target);
    assert_eq!(
        r.status,
        200,
        "GET {target} returned {}: {}",
        r.status,
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        r.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    serde_json::from_slice(&r.body).expect("deserialize JSON response")
}

fn raw_values_f64(buf: &FieldBuffer) -> Vec<f64> {
    match buf {
        FieldBuffer::F32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        FieldBuffer::F64(v) => v.clone(),
        FieldBuffer::U16(v) => v.iter().map(|&x| f64::from(x)).collect(),
        FieldBuffer::U32(v) => v.iter().map(|&x| f64::from(x)).collect(),
    }
}

fn lat_lon_deg(dir: [f64; 3]) -> (f64, f64) {
    (
        dir[1].clamp(-1.0, 1.0).asin().to_degrees(),
        dir[0].atan2(dir[2]).to_degrees(),
    )
}

fn find_land_and_ocean_blocks(eval: &MaterialEvaluator) -> ((i64, i64), (i64, i64)) {
    let s = eval.projection().face_size();
    let step = (s / 16).max(16);
    let mut land = None;
    let mut ocean = None;
    'scan: for col in 0..4 {
        let mut dz = step / 2;
        while dz < s {
            let mut dx = step / 2;
            while dx < s {
                let bx = col * s + dx;
                let bz = s + dz;
                let sample = eval.evaluate_base_column(bx, bz).expect("base column");
                if land.is_none() && sample.fluid.is_none() && sample.elevation_m > 50.0 {
                    land = Some((bx, bz));
                }
                if ocean.is_none()
                    && sample.fluid.is_some()
                    && sample.surface_y > sample.ocean_floor_y
                {
                    ocean = Some((bx, bz));
                }
                if land.is_some() && ocean.is_some() {
                    break 'scan;
                }
                dx += step;
            }
            dz += step;
        }
    }
    (
        land.expect("coupled planet must have a land block"),
        ocean.expect("coupled planet must have an ocean block"),
    )
}

#[test]
fn coupled_earthlike_studio_v3_http_e2e() {
    let t0 = Instant::now();
    let (mut harness, runs_root) = StudioHarness::new("coupled-earth");

    // 1. Run a real coupled Earthlike planet directly into `<runs_root>/earth-coupled`.
    let store = RunStore::create(runs_root.join(RUN_NAME)).expect("create coupled run store");
    let mut recipe = RunRecipe::new(PresetKind::Earthlike, 2026, 8, 10.0);
    recipe.finisher_steps = 2;
    let mut eng = CoupledEngine::new(
        recipe,
        RayonExecutor::new(4).expect("rayon pool"),
        Arc::new(NoopObserver),
        Some(store),
    )
    .expect("init coupled engine");
    let report = eng.run_to_completion().expect("run coupled Earthlike");
    let model: Arc<ReadModel> = Arc::new(eng.last_read_model().expect("final read model").clone());
    let final_epoch = report.final_epoch;
    let expected_planet_hex = report.final_planet_id.0.to_hex();
    assert_eq!(final_epoch, 4);
    assert!(report.conservation.records.iter().all(|r| r.passed));
    drop(eng);

    // 2. Start StudioV3Server on loopback port 0.
    let addr = harness.start();

    // Verify read-only method enforcement and zero CORS on mutating/preflight verbs.
    for method in ["POST", "OPTIONS", "DELETE"] {
        let r = http_request(addr, method, "/api/v3/runs");
        assert_eq!(r.status, 405, "{method} /api/v3/runs");
        assert_eq!(r.header("allow"), Some("GET"));
    }

    // 3. `/api/v3/runs` and `/summary` discover the real coupled planet with exact PlanetId.
    let runs: RunsResponse = get_json(addr, "/api/v3/runs");
    assert!(
        runs.rejected.is_empty(),
        "unexpected rejected dirs: {:?}",
        runs.rejected
    );
    assert_eq!(runs.runs.len(), 1);
    let entry = &runs.runs[0];
    assert_eq!(entry.run_id, RUN_NAME);
    assert_eq!(entry.profile, ContainerProfile::Run);
    assert_eq!(entry.latest_epoch, final_epoch);
    assert_eq!(entry.epochs, vec![1, 2, 3, 4]);
    assert_eq!(entry.latest_planet_id, expected_planet_hex);

    let summary: EpochSummary = get_json(
        addr,
        &format!("/api/v3/runs/{RUN_NAME}/epochs/{final_epoch}/summary"),
    );
    assert_eq!(summary.planet_id, expected_planet_hex);
    assert_eq!(summary.epoch, final_epoch);
    assert_eq!(summary.face_res, 8);
    assert_eq!(summary.cell_count, model.cell_count());
    assert!(summary.event_count > 0);
    assert!(summary.province_count >= 2);

    // 4. Multiple stored field planes (`/plane?field=...`) serve finite values matching ReadModel.
    let checked_fields = [
        "surface.elevation_m",
        "carrier.vol_felsic_m3",
        "climate.mean_temp_k",
        "climate.precip_m_s",
        "climate.koppen_class",
        "mantle.slab_state_kg_m2",
        "mantle.h_dyn_m",
        "interior.heat_flow_w_m2",
        "hydrology.ocean_frac",
        "structure.province_class",
    ];
    for field in checked_fields {
        let plane: PlaneResponse = get_json(
            addr,
            &format!("/api/v3/runs/{RUN_NAME}/epochs/{final_epoch}/plane?field={field}"),
        );
        let desc = model
            .field_catalog
            .get_by_name(field)
            .unwrap_or_else(|e| panic!("missing field {field}: {e}"));
        let expected = raw_values_f64(&model.fields[&desc.id].buffer);
        assert_eq!(plane.field, field);
        assert_eq!(plane.field_id, desc.id.0);
        assert_eq!(plane.epoch, final_epoch);
        assert_eq!(plane.face_res, model.face_res);
        assert_eq!(plane.cell_count, model.cell_count());
        assert_eq!(plane.cell_order, CELL_ORDER);
        assert_eq!(plane.non_finite_cells, 0, "{field} had non-finite cells");
        let got: Vec<f64> = plane
            .values
            .iter()
            .map(|v| v.unwrap_or_else(|| panic!("{field} contained null cell")))
            .collect();
        assert_eq!(got, expected, "plane mismatch for {field}");
        let want_min = expected.iter().copied().fold(f64::INFINITY, f64::min);
        let want_max = expected.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert_eq!((plane.min, plane.max), (Some(want_min), Some(want_max)));
        if field == "surface.elevation_m" {
            assert!(
                want_min < -500.0 && want_max > 200.0,
                "elevation range too flat: {want_min}..{want_max}"
            );
        }
        if field == "climate.koppen_class" {
            let distinct: BTreeSet<u64> = got.iter().map(|v| *v as u64).collect();
            assert!(
                distinct.len() >= 3,
                "expected >= 3 Koppen classes, got {distinct:?}"
            );
        }
    }

    // 5. `/locate` + `/probe` + `/slice` (DTVA v2 at 191 sections) matching MaterialEvaluator.
    let mut realization = Realization::orbis_mega(CIRC_2M);
    realization.projection = ProjectionKind::CubeCrossNet;
    realization.vertical = VerticalBudget::orbis_radial_191();
    let proj =
        WorldProjection::new(realization, model.body_params.radius_m).expect("2M projection");
    let eval = MaterialEvaluator::new(Arc::clone(&model), proj.clone()).expect("evaluator");
    let (land_block, ocean_block) = find_land_and_ocean_blocks(&eval);

    for (label, (bx, bz)) in [("land", land_block), ("ocean", ocean_block)] {
        let pt = proj.block_to_sphere(bx, bz).expect("block to sphere");
        let (lat, lon) = lat_lon_deg(pt.dir_unit);

        let loc: LocateResponse = get_json(
            addr,
            &format!(
                "/api/v3/runs/{RUN_NAME}/epochs/{final_epoch}/locate?lat={lat}&lon={lon}&proj=cube&circ={CIRC_2M}"
            ),
        );
        assert_eq!((loc.bx, loc.bz), (bx, bz), "{label} locate block mismatch");
        assert_eq!((loc.cx, loc.cz), (bx.div_euclid(16), bz.div_euclid(16)));
        assert_eq!(loc.projection, ProjectionKind::CubeCrossNet);
        assert_eq!(loc.face, pt.face);
        assert!(
            loc.offset_m < 1.0,
            "{label} locate offset {} m",
            loc.offset_m
        );

        let probe: ProbeResponse = get_json(
            addr,
            &format!(
                "/api/v3/runs/{RUN_NAME}/epochs/{final_epoch}/probe?bx={}&bz={}&proj=cube&circ={CIRC_2M}&sections={SECTIONS_191}",
                loc.bx, loc.bz
            ),
        );
        let base = eval.evaluate_base_column(bx, bz).expect("base column");
        assert_eq!(probe.view.planet_id, expected_planet_hex);
        assert_eq!(
            probe.view.realization_id,
            eval.view().realization_id.0.to_hex()
        );
        assert_eq!(probe.view.base_epoch, final_epoch);
        assert_eq!(probe.realization.sections, SECTIONS_191);
        assert_eq!(
            probe.realization.min_y,
            VerticalBudget::orbis_radial_191().min_y
        );
        assert_eq!(
            probe.realization.max_y,
            VerticalBudget::orbis_radial_191().max_y
        );
        assert_eq!(probe.column.cell, loc.cell);
        assert_eq!(probe.column.cell, base.cell);
        assert_eq!(probe.column.elevation_m, base.elevation_m);
        assert_eq!(probe.column.surface_y, base.surface_y);
        assert_eq!(probe.column.ocean_floor_y, base.ocean_floor_y);
        assert_eq!(probe.column.moho_y, base.moho_y);
        assert_eq!(probe.column.cmb_y, base.cmb_y);
        assert_eq!(probe.column.icb_y, base.icb_y);
        assert_eq!(
            probe.column.surface_material.key,
            model
                .material_catalog
                .get(base.surface_material)
                .unwrap()
                .key
        );
        assert_eq!(probe.interior, base.interior);
        assert_eq!(probe.interior_samples.len(), 6);
        assert!(
            !model.strata[base.cell as usize].units.is_empty(),
            "{label} probed cell has empty strata stack"
        );
        if label == "ocean" {
            assert!(probe.column.fluid.is_some());
            assert!(probe.column.surface_y > probe.column.ocean_floor_y);
        } else {
            assert!(probe.column.fluid.is_none());
        }

        // `/slice`: DTVA v2 binary stream at 191 sections verified against MaterialEvaluator.
        let slice_resp = http_request(
            addr,
            "GET",
            &format!(
                "/api/v3/runs/{RUN_NAME}/epochs/{final_epoch}/slice?cx={}&cz={}&proj=cube&circ={CIRC_2M}&sections={SECTIONS_191}",
                loc.cx, loc.cz
            ),
        );
        assert_eq!(
            slice_resp.status,
            200,
            "{label} slice failed: {}",
            String::from_utf8_lossy(&slice_resp.body)
        );
        assert_eq!(
            slice_resp.header("content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(slice_resp.header("x-deeptime-section-count"), Some("191"));
        assert_eq!(
            slice_resp.header("x-deeptime-planet-id"),
            Some(expected_planet_hex.as_str())
        );

        let chunk = eval
            .compile_chunk_sections(loc.cx, loc.cz, None)
            .expect("compile expected chunk");
        assert_eq!(chunk.sections.len(), SECTIONS_191 as usize);
        assert_eq!(
            slice_resp.body,
            wire::encode_chunk(&chunk).expect("encode expected DTVA"),
            "{label} DTVA wire stream mismatch"
        );

        let mut reader = DtvaReader::new(slice_resp.body.as_slice()).expect("parse DTVA v2");
        assert_eq!(reader.pin(), eval.view());
        assert_eq!(reader.section_count(), u64::from(SECTIONS_191));
        let (mut empty, mut uniform, mut mixed, mut sec_idx) = (0usize, 0usize, 0usize, 0usize);
        while let Some(sec) = reader.next_borrowed_section().expect("read DTVA section") {
            let cs = &chunk.sections[sec_idx];
            assert_eq!(sec.coords, [loc.cx, i64::from(cs.y_base / 16), loc.cz]);
            match &cs.content {
                SectionContent::EmptyAir => {
                    assert_eq!(sec.encoding(), Encoding::Empty);
                    assert!(sec.voxel(0).is_none());
                    empty += 1;
                }
                SectionContent::SingleValue(_) => {
                    assert_eq!(sec.encoding(), Encoding::Uniform);
                    uniform += 1;
                    let want = wire::wire_voxel(&chunk.voxel(0, cs.y_base, 0).unwrap()).unwrap();
                    assert_eq!(sec.voxel(0), Some(want));
                    assert_eq!(sec.voxel(4095), Some(want));
                }
                SectionContent::Mixed(_) => {
                    assert!(matches!(
                        sec.encoding(),
                        Encoding::Paletted | Encoding::Dense
                    ));
                    mixed += 1;
                    for ly in 0..16 {
                        for z in 0..16 {
                            for x in 0..16 {
                                let want =
                                    wire::wire_voxel(&chunk.voxel(x, cs.y_base + ly, z).unwrap())
                                        .unwrap();
                                assert_eq!(
                                    sec.voxel(x + 16 * (z + 16 * ly as usize)),
                                    Some(want),
                                    "{label} DTVA voxel mismatch at sec={sec_idx} ({x},{ly},{z})"
                                );
                            }
                        }
                    }
                }
            }
            sec_idx += 1;
        }
        assert_eq!(sec_idx, SECTIONS_191 as usize);
        assert!(
            empty > 0 && uniform > 0 && mixed > 0,
            "{label} expected Empty/Uniform/Mixed sections: empty={empty} uniform={uniform} mixed={mixed}"
        );

        // Spot-check independent per-voxel evaluator path at key depths against the DTVA stream.
        let lx = bx.rem_euclid(16) as usize;
        let lz = bz.rem_euclid(16) as usize;
        let min_y = VerticalBudget::orbis_radial_191().min_y;
        for y in [
            base.surface_y + 2,
            base.surface_y,
            base.ocean_floor_y,
            base.moho_y,
            min_y,
        ] {
            let want =
                wire::wire_voxel(&eval.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap())
                    .unwrap();
            let rel = (y - min_y) as usize;
            let mut rd = DtvaReader::new(slice_resp.body.as_slice()).unwrap();
            let mut target_sec = None;
            for _ in 0..=rel / 16 {
                target_sec = rd.next_borrowed_section().unwrap();
            }
            let got_mat = target_sec
                .unwrap()
                .voxel(lx + 16 * (lz + 16 * (rel % 16)))
                .map_or(wire::WIRE_AIR, |v| v.material_id.0);
            assert_eq!(
                got_mat, want.material_id.0,
                "{label} y={y} DTVA vs per-voxel"
            );
        }
        eprintln!(
            "Studio V3 E2E OK [{label} ({bx},{bz}) 191-sec DTVA]: {} bytes, empty={empty} uniform={uniform} mixed={mixed}",
            slice_resp.body.len()
        );
    }

    // 6. Temporal A/B diff across real coupled epochs (epoch 1 vs final_epoch).
    let elev_diff: DiffResponse = get_json(
        addr,
        &format!(
            "/api/v3/diff?run_a={RUN_NAME}&epoch_a=1&run_b={RUN_NAME}&epoch_b={final_epoch}&field=surface.elevation_m"
        ),
    );
    assert!(elev_diff.delta_time_s > 0.0);
    let cont = elev_diff.continuous.expect("continuous elevation diff");
    assert_eq!(cont.non_finite_cells, 0);
    assert!(cont.changed_cells > 0);

    let rock_diff: DiffResponse = get_json(
        addr,
        &format!(
            "/api/v3/diff?run_a={RUN_NAME}&epoch_a=1&run_b={RUN_NAME}&epoch_b={final_epoch}&field=surface.rock_id"
        ),
    );
    assert!(rock_diff.categorical.is_some());

    eprintln!(
        "Studio V3 real coupled planet E2E verified in {:.2}s (0 CORS headers across all requests).",
        t0.elapsed().as_secs_f64()
    );
}
