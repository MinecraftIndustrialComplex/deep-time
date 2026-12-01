// SPDX-License-Identifier: MPL-2.0
//! M0a Gate #8, cross-process: the walking-skeleton run is produced, interrupted, resumed,
//! packed, served and inspected by separate processes, and every reader agrees.
//!
//! * The real `deeptime-cli` binary builds epoch 1, is "killed" on both sides of the manifest
//!   publication (stray temp files, orphaned blobs and a retained-but-unpublished epoch
//!   reference), and still opens epoch 1 cold in a fresh process.
//! * `--resume` commits epoch 2 and ends bit-for-bit equal to an uninterrupted run.
//! * `pack-client` exports the slim bundle in a child process; both pins verify.
//! * Studio (`StudioV3Server` over real TCP) and `deeptime-cli v3 inspect` agree with
//!   `MaterialEvaluator` on `/probe`, and Studio's `/slice` DTVA v2 equals the evaluator's own
//!   chunk, at 64k (80 sections) and 2,097,152 (191 sections), at epoch 1 (ore present) and
//!   epoch 2 (ore tombstoned).
//! * `bench --json` reports measured stage timings and a finite RSS.
//!
//! Stores live on `/dev/shm` when available: the container fsyncs every blob, which is
//! irrelevant to what is asserted here.

use deeptime_format::v3::ContainerStore;
use deeptime_format::v3::dtva::DtvaReader;
use deeptime_model::{ProjectionKind, Realization, VerticalBudget};
use deeptime_studio::v3::wire;
use deeptime_studio::v3::{
    StudioServerConfig, StudioStoreConfig, StudioStoreService, StudioV3Server,
};
use deeptime_synth::v3::{MaterialEvaluator, WorldProjection, two_age_specimen};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const CLI: &str = env!("CARGO_BIN_EXE_deeptime-cli");
const RUN: &str = "two-age";

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let shm = Path::new("/dev/shm");
        let base = if shm.is_dir() {
            shm.to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let dir = base.join(format!(
            "dt-cli-gate8-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs the real binary; success must exit 0 with one JSON document on stdout.
fn cli(args: &[&str]) -> Value {
    let out = Command::new(CLI).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "deeptime-cli {args:?} failed: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "deeptime-cli {args:?} printed invalid JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

/// Runs the real binary expecting a clean failure: exit 2 and a JSON `error` on stderr.
fn cli_fails(args: &[&str]) -> String {
    let out = Command::new(CLI).args(args).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "deeptime-cli {args:?}");
    assert!(out.stdout.is_empty(), "failures print nothing on stdout");
    let v: Value = serde_json::from_slice(&out.stderr).unwrap();
    v["error"].as_str().unwrap().to_string()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn planet_hex(epoch: u64) -> String {
    two_age_specimen(epoch)
        .unwrap()
        .compute_planet_id()
        .0
        .to_hex()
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

fn http_get(addr: SocketAddr, target: &str) -> Resp {
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        sock,
        "GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw).unwrap();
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

fn http_json(addr: SocketAddr, target: &str) -> Value {
    let r = http_get(addr, target);
    assert_eq!(
        r.status,
        200,
        "{target}: {}",
        String::from_utf8_lossy(&r.body)
    );
    serde_json::from_slice(&r.body).unwrap()
}

fn evaluator(epoch: u64, circ: i64, vertical: VerticalBudget) -> MaterialEvaluator {
    let model = Arc::new(two_age_specimen(epoch).unwrap());
    let mut realization = Realization::orbis_mega(circ);
    realization.projection = ProjectionKind::CubeCrossNet;
    realization.vertical = vertical;
    let projection = WorldProjection::new(realization, model.body_params.radius_m).unwrap();
    MaterialEvaluator::new(model, projection).unwrap()
}

/// Every file under `dir`, relative, sorted.
fn files(dir: &Path) -> BTreeSet<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                walk(root, &e.path(), out);
            } else {
                out.insert(e.path().strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

/// Both sides of the manifest publication of epoch 2, left behind as a killed writer would.
///
/// Before the publication: a half-written `manifest.json.tmp`, a half-written blob temp file,
/// and the complete epoch-2 blobs that were durable but not yet referenced by any root.
/// After the old root was retained: `epochs/epoch_1.json` already holds the epoch-1 root while
/// the published root is still epoch 1.
fn simulate_interrupted_epoch_2(run: &Path, reference: &Path) {
    fs::write(
        run.join("manifest.json.tmp"),
        b"{\"format_version\": 3, \"prof",
    )
    .unwrap();
    let blob_dir = run.join("blobs").join("ff");
    fs::create_dir_all(&blob_dir).unwrap();
    fs::write(
        blob_dir.join(format!("{}.blob.tmp", "f".repeat(64))),
        b"DTB3\x10\x00\x00",
    )
    .unwrap();
    let have = files(run);
    let mut orphans = 0;
    for rel in files(reference) {
        if rel.starts_with("blobs") && !have.contains(&rel) {
            let dest = run.join(&rel);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::copy(reference.join(&rel), dest).unwrap();
            orphans += 1;
        }
    }
    assert!(orphans > 0, "epoch 2 must have blobs of its own");
    fs::create_dir_all(run.join("epochs")).unwrap();
    fs::copy(
        run.join("manifest.json"),
        run.join("epochs").join("epoch_1.json"),
    )
    .unwrap();
}

#[test]
fn gate8_interrupt_resume_pack_serve_inspect_and_bench_across_processes() {
    let t0 = Instant::now();
    let scratch = Scratch::new("main");
    let root = scratch.0.join("runs"); // Studio's runs_root
    let reference_root = scratch.0.join("reference");
    let client_dir = scratch.0.join("client");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&reference_root).unwrap();
    let run = root.join(RUN);
    let reference = reference_root.join(RUN);
    let (id1, id2) = (planet_hex(1), planet_hex(2));
    assert_ne!(id1, id2);

    // The uninterrupted two-epoch run everything is compared with.
    let r = cli(&["v3", "fixture-run", "--store", p(&reference)]);
    assert_eq!((s(&r["planet_id"]), r["epoch"].as_u64()), (&*id2, Some(2)));
    let reference_run_id = s(&r["run_id"]).to_string();

    // 1. Epoch 1 only: committed epoch and its checkpoint.
    let r = cli(&["v3", "fixture-run", "--store", p(&run), "--stop-after", "1"]);
    assert_eq!(s(&r["planet_id"]), id1);
    assert_eq!(r["epoch"], 1);
    assert_eq!(r["committed_epochs"], serde_json::json!([1]));
    assert!(r["checkpoints"]["1"].is_string());
    assert_eq!(s(&r["store_path"]), p(&run));
    assert_eq!(s(&r["run_id"]), reference_run_id);

    // 2. Killed mid-epoch-2, on both sides of the publication. Epoch 1 still opens cleanly in
    // a fresh process, with and without naming the epoch.
    simulate_interrupted_epoch_2(&run, &reference);
    for epoch_args in [&[][..], &["--epoch", "1"][..]] {
        let mut args = vec!["v3", "inspect", "--store", p(&run)];
        args.extend_from_slice(epoch_args);
        let r = cli(&args);
        assert_eq!(s(&r["planet_id"]), id1);
        assert_eq!(r["epoch"], 1);
        assert_eq!(r["profile"], "run");
        assert_eq!(s(&r["catalog_digest"]).len(), 64);
        assert!(r["field_count"].as_u64().unwrap() > 0);
    }
    // Epoch 2 was never published, so it cannot be opened.
    let err = cli_fails(&["v3", "inspect", "--store", p(&run), "--epoch", "2"]);
    assert!(err.contains("unpublished epoch"), "{err}");
    // Starting over without --resume must refuse rather than overwrite the store.
    let err = cli_fails(&["v3", "fixture-run", "--store", p(&run)]);
    assert!(err.contains("--resume"), "{err}");

    // 3. Resume commits epoch 2 and matches the uninterrupted run bit for bit.
    let r = cli(&["v3", "fixture-run", "--store", p(&run), "--resume"]);
    assert_eq!(s(&r["planet_id"]), id2);
    assert_eq!(r["epoch"], 2);
    assert_eq!(r["resumed"], true);
    assert_eq!(r["resumed_from_epoch"], 1);
    assert_eq!(r["committed_epochs"], serde_json::json!([2]));
    assert!(!run.join("manifest.json.tmp").exists());
    for rel in ["manifest.json", "epochs/epoch_1.json"] {
        assert_eq!(
            fs::read(run.join(rel)).unwrap(),
            fs::read(reference.join(rel)).unwrap(),
            "{rel} differs from the uninterrupted run"
        );
    }
    // Resuming a finished run is a no-op, not an error and not a rewrite.
    let r = cli(&["v3", "fixture-run", "--store", p(&run), "--resume"]);
    assert_eq!(s(&r["planet_id"]), id2);
    assert_eq!(r["committed_epochs"], serde_json::json!([]));
    // Both historical epochs read back in a fresh process.
    let r = cli(&["v3", "inspect", "--store", p(&run), "--epoch", "1"]);
    assert_eq!(s(&r["planet_id"]), id1);

    // 4. Slim client bundle from a child process.
    let r = cli(&[
        "v3",
        "pack-client",
        "--store",
        p(&run),
        "--out",
        p(&client_dir),
    ]);
    assert_eq!(s(&r["source_planet_id"]), id2);
    let client_id = s(&r["client_planet_id"]).to_string();
    assert_ne!(client_id, id2, "a projection is a different artifact");
    assert_eq!(r["column_parity"]["checked"], true);
    // The fixture publishes only synthesis fields, so the planes are all kept; the saving is the
    // event table, the epoch history and the checkpoints.
    assert!(r["field_count"].as_u64() <= r["source_field_count"].as_u64());
    assert!(r["client_size_bytes"].as_u64() < r["source_store_size_bytes"].as_u64());
    let store = ContainerStore::open(&client_dir).unwrap();
    assert_eq!(
        store.source_planet_id().unwrap().unwrap().0.to_hex(),
        id2,
        "source pin"
    );
    let model = store
        .load_planet_client(
            two_age_specimen(2).unwrap().compute_planet_id(),
            deeptime_model::PlanetId(deeptime_model::ContentHash::from_hex(&client_id).unwrap()),
        )
        .unwrap();
    assert_eq!(
        model.compute_planet_id().0.to_hex(),
        client_id,
        "client pin"
    );
    let r = cli(&["v3", "inspect", "--store", p(&client_dir)]);
    assert_eq!(s(&r["planet_id"]), client_id);
    assert_eq!(s(&r["source_planet_id"]), id2);
    assert_eq!(r["profile"], "planet-client");
    // The client store refuses to be packed again (no run or planet to project).
    let err = cli_fails(&[
        "v3",
        "pack-client",
        "--store",
        p(&client_dir),
        "--out",
        p(&scratch.0.join("client2")),
    ]);
    assert!(err.contains("run or planet"), "{err}");

    // 5. Studio over real HTTP, `inspect` in child processes, and the evaluator all agree.
    let service =
        Arc::new(StudioStoreService::new(StudioStoreConfig::new(&root, 512 << 20)).unwrap());
    let server = StudioV3Server::start(StudioServerConfig::loopback(0), service).unwrap();
    let addr = server.local_addr();
    assert!(addr.ip().is_loopback());
    let mut slices = Vec::new();
    for (sections, circ, vertical) in [
        (80u32, 65_536i64, VerticalBudget::tall_80()),
        (191, 2_097_152, VerticalBudget::orbis_radial_191()),
    ] {
        let side = circ / 4;
        let (bx, bz) = (side / 2, side + side / 2);
        let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
        let mut per_epoch = Vec::new();
        for epoch in [1u64, 2] {
            let (bxs, bzs, circs, secs, eps) = (
                bx.to_string(),
                bz.to_string(),
                circ.to_string(),
                sections.to_string(),
                epoch.to_string(),
            );
            let inspected = cli(&[
                "v3",
                "inspect",
                "--store",
                p(&run),
                "--epoch",
                &eps,
                "--bx",
                &bxs,
                "--bz",
                &bzs,
                "--proj",
                "cross_net",
                "--circ",
                &circs,
                "--sections",
                &secs,
            ]);
            let probe = http_json(
                addr,
                &format!(
                    "/api/v3/runs/{RUN}/epochs/{epoch}/probe?bx={bx}&bz={bz}&proj=cube&circ={circ}&sections={sections}"
                ),
            );
            let ev = evaluator(epoch, circ, vertical);
            let base = ev.evaluate_base_column(bx, bz).unwrap();

            // Studio and the CLI report the same pin and the same column, value for value.
            assert_eq!(probe["view"], inspected["view"], "{sections}/{epoch}");
            assert_eq!(s(&inspected["view"]["planet_id"]), planet_hex(epoch));
            assert_eq!(
                s(&inspected["view"]["realization_id"]),
                ev.view().realization_id.0.to_hex()
            );
            assert_eq!(probe["realization"]["sections"], sections);
            assert_eq!(inspected["realization"]["sections"], sections);
            assert_eq!(probe["interior"], inspected["interior"]);
            assert_eq!(probe["epoch"], inspected["epoch"]);
            let (pc, ic) = (&probe["column"], &inspected["column"]);
            for key in [
                "dir_unit",
                "cell",
                "elevation_m",
                "surface_y",
                "ocean_floor_y",
                "moho_y",
                "cmb_y",
                "icb_y",
                "fluid",
                "surface_temp_k",
                "dip_offset_m",
                "extension_heat_flux_w_m2",
                "extension_density_offset_kg_m3",
            ] {
                assert_eq!(pc[key], ic[key], "column.{key} at {sections}/{epoch}");
            }
            assert_eq!(pc["surface_material"]["id"], ic["surface_material_id"]);

            // ... and both equal the evaluator.
            assert_eq!(ic["elevation_m"].as_f64(), Some(base.elevation_m));
            assert_eq!(ic["surface_y"], base.surface_y);
            assert_eq!(ic["ocean_floor_y"], base.ocean_floor_y);
            assert_eq!(ic["moho_y"], base.moho_y);
            assert_eq!(ic["cmb_y"], base.cmb_y);
            assert_eq!(ic["icb_y"], base.icb_y);
            assert_eq!(ic["cell"], base.cell);
            assert_eq!(
                serde_json::from_value::<deeptime_model::InteriorProfile>(
                    inspected["interior"].clone()
                )
                .unwrap(),
                base.interior
            );

            // The ore is realized at epoch 1 and tombstoned at epoch 2, in all three views.
            match epoch {
                1 => {
                    let ore = base.ore.expect("epoch 1 realizes the ore");
                    assert!(ore.grade > 0.5);
                    assert_eq!(pc["ore"]["stable_id"], ic["ore"]["stable_id"]);
                    assert_eq!(pc["ore"]["grade"], ic["ore"]["grade"]);
                    assert_eq!(
                        s(&ic["ore"]["stable_id"]),
                        format!("{:016x}", ore.stable_id.0)
                    );
                    assert_eq!(pc["ore"]["top_depth_m"], ic["ore"]["top_depth_m"]);
                    assert_eq!(pc["ore"]["bottom_depth_m"], ic["ore"]["bottom_depth_m"]);
                }
                _ => {
                    assert!(base.ore.is_none(), "epoch 2 tombstones the ore");
                    assert!(pc["ore"].is_null() && ic["ore"].is_null());
                }
            }
            assert_eq!(pc["contact"].is_null(), ic["contact"].is_null());
            if !ic["contact"].is_null() {
                assert_eq!(pc["contact"]["stable_id"], ic["contact"]["stable_id"]);
                assert_eq!(pc["contact"]["top_depth_m"], ic["contact"]["top_depth_m"]);
            }

            // Studio's slice is the evaluator's own chunk, framed as DTVA v2.
            let slice = http_get(
                addr,
                &format!(
                    "/api/v3/runs/{RUN}/epochs/{epoch}/slice?cx={cx}&cz={cz}&proj=cube&circ={circ}&sections={sections}"
                ),
            );
            assert_eq!(
                slice.status,
                200,
                "{}",
                String::from_utf8_lossy(&slice.body)
            );
            assert_eq!(
                slice.header("content-type"),
                Some("application/octet-stream")
            );
            assert_eq!(
                slice.header("x-deeptime-section-count"),
                Some(secs.as_str())
            );
            assert_eq!(
                slice.header("x-deeptime-planet-id"),
                Some(planet_hex(epoch).as_str())
            );
            let chunk = ev.compile_chunk_sections(cx, cz, None).unwrap();
            assert_eq!(slice.body, wire::encode_chunk(&chunk).unwrap());
            let mut reader = DtvaReader::new(slice.body.as_slice()).unwrap();
            assert_eq!(reader.pin(), ev.view());
            assert_eq!(reader.section_count(), u64::from(sections));
            let mut seen = 0;
            while reader.next_borrowed_section().unwrap().is_some() {
                seen += 1;
            }
            assert_eq!(seen, sections);
            per_epoch.push(slice.body);
        }
        // The two epochs are different worlds in this column.
        assert_ne!(per_epoch[0], per_epoch[1], "{sections} sections");
        slices.push(per_epoch);
    }
    assert_eq!(slices.len(), 2);
    server.shutdown();

    // 6. The bench ledger, in its own process.
    let r = cli(&["v3", "bench", "--face-res", "16", "--json"]);
    assert_eq!(r["schema"], "deeptime-bench-v1");
    assert_eq!(r["face_res"], 16);
    let stages = r["stages"].as_array().unwrap();
    for stage in [
        "kernel.mesh_build",
        "kernel.spd_laplacian",
        "kernel.spd_viscous_sheet",
        "kernel.spd_bending",
        "kernel.flexure_deflection_solve",
        "kernel.engine2_transport",
        "runtime.carrier_advection",
        "live.step_1_day",
        "live.orbis_cubemap_export",
        "synth.64k.compile_chunk_sections",
        "synth.64k.query_surface_bounds",
        "synth.2m.compile_chunk_sections",
        "synth.2m.query_surface_bounds",
    ] {
        assert!(
            stages.iter().any(|x| x["stage"] == stage),
            "bench has no stage {stage}"
        );
    }
    for st in stages {
        let name = st["stage"].as_str().unwrap();
        assert!(st["wall_ns"].as_u64().unwrap() > 0, "{name} wall_ns");
        assert!(st["wall_ms"].as_f64().unwrap() > 0.0, "{name} wall_ms");
        assert!(st["alloc_total_bytes"].as_u64().is_some(), "{name} alloc");
        assert!(st["rss_kb"].as_u64().unwrap() > 0, "{name} rss");
    }
    if cfg!(target_os = "linux") {
        let (rss, hwm) = (
            r["process_vm_rss_kb"].as_f64().unwrap(),
            r["process_vm_hwm_kb"].as_f64().unwrap(),
        );
        assert!(
            rss.is_finite() && rss > 0.0 && hwm >= rss,
            "rss {rss} hwm {hwm}"
        );
        assert_eq!(r["rss_source"], "/proc/self/status");
    }
    let cubemap = stages
        .iter()
        .find(|x| x["stage"] == "live.orbis_cubemap_export")
        .unwrap();
    assert!(cubemap["detail"]["cubemap_bytes"].as_u64().unwrap() > 30_000);
    assert!(
        t0.elapsed() < Duration::from_secs(4),
        "gate 8 took {:?}",
        t0.elapsed()
    );
}

#[test]
fn cli_failures_are_clean_json_errors() {
    let scratch = Scratch::new("errors");
    let dir = scratch.0.join("empty");
    // No store, bad flags, wrong values: exit 2 with a JSON error, never a panic.
    assert!(cli_fails(&["v3", "nope"]).contains("unknown v3 subcommand"));
    assert!(cli_fails(&["v3", "fixture-run"]).contains("--store"));
    assert!(
        cli_fails(&["v3", "fixture-run", "--store", p(&dir), "--bogus"])
            .contains("unknown argument")
    );
    assert!(
        cli_fails(&["v3", "fixture-run", "--store", p(&dir), "--stop-after", "3"])
            .contains("--stop-after")
    );
    assert!(
        cli_fails(&["v3", "fixture-run", "--store", p(&dir), "--resume"]).contains("manifest.json")
    );
    assert!(cli_fails(&["v3", "inspect", "--store", p(&dir)]).contains("manifest.json"));
    assert!(cli_fails(&["v3", "bench", "--face-res", "7"]).contains("kernel resolution"));
    // A partial probe is refused rather than guessed.
    cli(&["v3", "fixture-run", "--store", p(&dir), "--stop-after", "1"]);
    let err = cli_fails(&["v3", "inspect", "--store", p(&dir), "--bx", "1"]);
    assert!(err.contains("--bz"), "{err}");
    let err = cli_fails(&[
        "v3",
        "inspect",
        "--store",
        p(&dir),
        "--bx",
        "1",
        "--bz",
        "1",
        "--proj",
        "cross_net",
        "--circ",
        "65536",
        "--sections",
        "81",
    ]);
    assert!(err.contains("sections"), "{err}");
    // A planet-client bundle has no epochs to select.
    let client = scratch.0.join("client");
    cli(&["v3", "pack-client", "--store", p(&dir), "--out", p(&client)]);
    let err = cli_fails(&["v3", "inspect", "--store", p(&client), "--epoch", "1"]);
    assert!(err.contains("run profile"), "{err}");
    // The destination of an export must be empty.
    let err = cli_fails(&["v3", "pack-client", "--store", p(&dir), "--out", p(&client)]);
    assert!(err.contains("empty destination"), "{err}");
}
