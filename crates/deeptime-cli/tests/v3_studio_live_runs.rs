// SPDX-License-Identifier: MPL-2.0
//! Cross-process test of interactive Studio run launching (D-04, D-10).
//!
//! Starts a real `deeptime-cli v3 serve` process, launches a real coupled run through
//! `POST /api/v3/jobs` (so `serve` spawns `deeptime-cli v3 run` as an isolated child), and watches
//! the planet grow over loopback HTTP: `committed_epochs` in `/api/v3/jobs` and the epoch list in
//! `/api/v3/runs` advance while the child is still running, every published epoch serves a dense
//! plane, and `runs_root` ends up holding only the run store (child logs live in `--log-dir`).

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const CLI: &str = env!("CARGO_BIN_EXE_deeptime-cli");
const RUN: &str = "live-earth";
const EPOCHS: u64 = 10;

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
            "dt-cli-live-{tag}-{}-{}",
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

/// A running `v3 serve` process, killed on drop.
struct Serve {
    child: Child,
    addr: SocketAddr,
    report: Value,
}

impl Serve {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(CLI)
            .args(["v3", "serve", "--port", "0"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        // The startup report is one pretty-printed JSON document ending in a lone "}".
        let mut doc = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        loop {
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "serve exited: {doc}");
            doc.push_str(&line);
            if line.trim_end() == "}" {
                break;
            }
        }
        let report: Value = serde_json::from_str(&doc).unwrap();
        let addr: SocketAddr = report["bind"].as_str().unwrap().parse().unwrap();
        Self {
            child,
            addr,
            report,
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn http(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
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
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    (status, headers, raw[split + 4..].to_vec())
}

fn get_json(addr: SocketAddr, target: &str) -> Value {
    let host = format!("127.0.0.1:{}", addr.port());
    let (status, headers, body) = http(addr, "GET", target, &[("Host", host)], b"");
    assert_eq!(status, 200, "{target}: {}", String::from_utf8_lossy(&body));
    assert!(
        headers
            .iter()
            .all(|(k, _)| !k.starts_with("access-control-"))
    );
    serde_json::from_slice(&body).unwrap()
}

fn post_json(addr: SocketAddr, target: &str, origin: &str, body: Option<&Value>) -> (u16, Value) {
    let host = format!("127.0.0.1:{}", addr.port());
    let body = body.map_or_else(Vec::new, |b| serde_json::to_vec(b).unwrap());
    let (status, headers, resp) = http(
        addr,
        "POST",
        target,
        &[
            ("Host", host),
            ("Origin", origin.to_string()),
            ("Content-Type", "application/json".to_string()),
        ],
        &body,
    );
    assert!(
        headers
            .iter()
            .all(|(k, _)| !k.starts_with("access-control-"))
    );
    (status, serde_json::from_slice(&resp).unwrap())
}

fn run_listing(runs: &Value) -> Option<Value> {
    runs["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["run_id"] == RUN)
        .cloned()
}

#[test]
fn v3_serve_launches_a_real_child_run_and_epochs_grow_live() {
    let scratch = Scratch::new("serve-jobs");
    let runs_root = scratch.0.join("runs");
    let log_dir = scratch.0.join("logs");
    fs::create_dir_all(&runs_root).unwrap();
    let serve = Serve::start(&[
        "--runs-root",
        runs_root.to_str().unwrap(),
        "--log-dir",
        log_dir.to_str().unwrap(),
    ]);
    assert!(serve.addr.ip().is_loopback());
    assert_eq!(serve.report["launcher"]["enabled"], true);
    assert_eq!(
        serve.report["launcher"]["log_dir"],
        log_dir.to_str().unwrap()
    );
    let addr = serve.addr;
    let own = format!("http://127.0.0.1:{}", addr.port());
    assert_eq!(
        get_json(addr, "/api/v3/jobs"),
        json!({ "enabled": true, "jobs": [] })
    );

    let req = json!({
        "run_id": RUN,
        "preset": "earthlike",
        "seed": 7,
        "face_res": 8,
        "duration_myr": 10.0,
        "dt_myr": 1.0,
        "finisher_steps": 0,
        "threads": 2,
    });
    // A cross-site page cannot start a run.
    let (status, err) = post_json(addr, "/api/v3/jobs", "https://evil.example", Some(&req));
    assert_eq!(status, 403, "{err}");
    assert!(!runs_root.join(RUN).exists());

    let started = Instant::now();
    let (status, job) = post_json(addr, "/api/v3/jobs", &own, Some(&req));
    assert_eq!(status, 202, "{job}");
    assert_eq!(job["status"], "running");
    assert_eq!(job["expected_epochs"], EPOCHS);
    let job_id = job["job_id"].as_u64().unwrap();

    // Watch the planet grow: progress must never step back, and it must be observed between
    // the first and last epoch while the child is still running.
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut seen_running: BTreeSet<u64> = BTreeSet::new();
    let mut last = 0u64;
    let finished = loop {
        assert!(Instant::now() < deadline, "run did not finish in time");
        let jobs = get_json(addr, "/api/v3/jobs");
        let j = jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job_id"] == job_id)
            .unwrap()
            .clone();
        let committed = j["committed_epochs"].as_u64().unwrap();
        assert!(
            committed >= last,
            "progress went back {last} -> {committed}"
        );
        last = committed;
        if j["status"] != "running" {
            break j;
        }
        let runs = get_json(addr, "/api/v3/runs");
        if let Some(r) = run_listing(&runs) {
            let latest = r["latest_epoch"].as_u64().unwrap();
            assert!(latest <= EPOCHS);
            if latest > 0 && latest < EPOCHS {
                seen_running.insert(latest);
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    };
    let wall = started.elapsed();
    assert_eq!(
        finished["status"], "completed",
        "child failed: {}",
        finished["error_tail"]
    );
    assert_eq!(finished["exit_code"], 0);
    assert_eq!(finished["committed_epochs"], EPOCHS);
    assert!(
        !seen_running.is_empty(),
        "no intermediate epoch was observed while the run was growing (wall {wall:?})"
    );
    eprintln!(
        "live run: {EPOCHS} epochs in {wall:?}; intermediate epochs observed live: {seen_running:?}"
    );

    // Every epoch is published and readable.
    let runs = get_json(addr, "/api/v3/runs");
    assert_eq!(
        runs["rejected"],
        json!([]),
        "runs_root holds only run stores"
    );
    let r = run_listing(&runs).unwrap();
    assert_eq!(r["latest_epoch"], EPOCHS);
    let epochs: Vec<u64> = serde_json::from_value(r["epochs"].clone()).unwrap();
    for e in 1..=EPOCHS {
        assert!(epochs.contains(&e), "epoch {e} missing from {epochs:?}");
    }
    let mut times = Vec::new();
    for e in [1, EPOCHS / 2, EPOCHS] {
        let s = get_json(addr, &format!("/api/v3/runs/{RUN}/epochs/{e}/summary"));
        assert_eq!(s["face_res"], 8);
        times.push(s["sim_time_s"].as_f64().unwrap());
        let p = get_json(
            addr,
            &format!("/api/v3/runs/{RUN}/epochs/{e}/plane?field=surface.elevation_m"),
        );
        assert_eq!(p["cell_count"], 6 * 8 * 8);
    }
    assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");

    // The store holds only what the child writes; logs live in --log-dir.
    let entries: Vec<String> = fs::read_dir(&runs_root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, [RUN]);
    assert!(fs::read_dir(&log_dir).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".stderr.log")
    }));

    // A finished run's store cannot be launched over, and cancelling it reports its real end.
    let (status, err) = post_json(addr, "/api/v3/jobs", &own, Some(&req));
    assert_eq!(status, 400, "{err}");
    let (status, again) = post_json(addr, &format!("/api/v3/jobs/{job_id}/cancel"), &own, None);
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["status"], "completed");
}

#[test]
fn v3_serve_once_check_reports_launcher_state_and_read_only_mode() {
    let scratch = Scratch::new("serve-modes");
    let runs_root = scratch.0.join("runs");
    fs::create_dir_all(&runs_root).unwrap();
    let root = runs_root.to_str().unwrap();
    let run = |extra: &[&str]| -> Value {
        let out = Command::new(CLI)
            .args([
                "v3",
                "serve",
                "--runs-root",
                root,
                "--port",
                "0",
                "--once-check",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let interactive = run(&[]);
    assert_eq!(interactive["launcher"]["enabled"], true);
    assert_eq!(interactive["health_check"]["jobs_enabled"], true);
    assert_eq!(interactive["health_check"]["cors_headers_absent"], true);
    let read_only = run(&["--read-only"]);
    assert_eq!(read_only["launcher"]["enabled"], false);
    assert_eq!(read_only["launcher"]["log_dir"], Value::Null);
    assert_eq!(read_only["health_check"]["jobs_enabled"], false);
    assert_eq!(fs::read_dir(&runs_root).unwrap().count(), 0);

    let out = Command::new(CLI)
        .args([
            "v3",
            "serve",
            "--runs-root",
            root,
            "--read-only",
            "--log-dir",
            "/tmp/x",
            "--once-check",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
