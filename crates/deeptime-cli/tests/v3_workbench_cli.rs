// SPDX-License-Identifier: MPL-2.0
//! Cross-process integration tests for `deeptime-cli v3 serve`, `experiment`, and `select-seed`.
//!
//! Exercises real child processes of `deeptime-cli`, real loopback TCP sockets (`StudioV3Server`),
//! strict serde experiment manifests with Studio A/B diffs, and Decision D-02 offline wonder seed
//! selection verified independently through `ContainerStore` and `WonderRegistry::from_read_model`.

use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_physics::minerals::views::{WonderKind, WonderRegistry};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const CLI: &str = env!("CARGO_BIN_EXE_deeptime-cli");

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
            "dt-cli-w4-{tag}-{}-{}",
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

fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn cli_ok(args: &[&str]) -> Value {
    let out = Command::new(CLI).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "deeptime-cli {args:?} failed: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "deeptime-cli {args:?} emitted invalid JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn cli_fail_json(args: &[&str]) -> Value {
    let out = Command::new(CLI).args(args).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 for deeptime-cli {args:?}, got {:?}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "failed command must print nothing on stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let val: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|e| {
        panic!(
            "stderr was not valid JSON ({e}): {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert!(val["error"].is_string(), "missing error string: {val}");
    val
}

#[test]
fn v3_serve_once_check_and_loopback_safety() {
    let scratch = Scratch::new("serve");
    let runs_root = scratch.0.join("runs");
    fs::create_dir_all(&runs_root).unwrap();
    let run_dir = runs_root.join("alpha-run");
    let created = cli_ok(&["v3", "fixture-run", "--store", p(&run_dir)]);
    let expected_planet_id = created["planet_id"].as_str().unwrap().to_string();

    // 1. Default loopback bind with --port 0 --once-check discovers runs and checks Studio API.
    let served = cli_ok(&[
        "v3",
        "serve",
        "--runs-root",
        p(&runs_root),
        "--port",
        "0",
        "--max-cache-mb",
        "256",
        "--once-check",
    ]);
    assert_eq!(served["command"], "serve");
    assert!(
        served["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    assert_eq!(served["allow_non_loopback"], false);
    assert_eq!(served["max_cache_mb"], 256);
    assert_eq!(served["once_check"], true);
    assert_eq!(served["runs_root"], p(&runs_root));
    let runs = served["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["run_id"], "alpha-run");
    assert_eq!(runs[0]["latest_epoch"], 2);
    assert_eq!(runs[0]["latest_planet_id"], expected_planet_id);
    assert_eq!(served["health_check"]["runs_status"], 200);
    assert_eq!(served["health_check"]["runs_reported"], 1);
    assert_eq!(served["health_check"]["layers_status"], 200);
    assert_eq!(served["health_check"]["layer_count"], 58);
    assert_eq!(served["health_check"]["cors_headers_absent"], true);

    // 2. Decision D-10: non-loopback bind is refused unless --allow-non-loopback is passed.
    let refused = cli_fail_json(&[
        "v3",
        "serve",
        "--runs-root",
        p(&runs_root),
        "--bind",
        "0.0.0.0",
        "--port",
        "0",
        "--once-check",
    ]);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("--allow-non-loopback"),
        "{refused}"
    );

    // 3. Explicit --allow-non-loopback succeeds and verifies via loopback probe.
    let allowed = cli_ok(&[
        "v3",
        "serve",
        "--runs-root",
        p(&runs_root),
        "--bind",
        "0.0.0.0",
        "--port",
        "0",
        "--allow-non-loopback",
        "--once-check",
    ]);
    assert_eq!(allowed["allow_non_loopback"], true);
    assert_eq!(allowed["health_check"]["runs_status"], 200);
    assert_eq!(allowed["health_check"]["runs_reported"], 1);

    // 4. Invalid inputs fail with exit 2 and JSON error.
    let missing = cli_fail_json(&[
        "v3",
        "serve",
        "--runs-root",
        p(&scratch.0.join("missing")),
        "--port",
        "0",
        "--once-check",
    ]);
    assert!(
        missing["error"].as_str().unwrap().contains("runs_root"),
        "{missing}"
    );
    let zero_cache = cli_fail_json(&[
        "v3",
        "serve",
        "--runs-root",
        p(&runs_root),
        "--max-cache-mb",
        "0",
        "--once-check",
    ]);
    assert!(
        zero_cache["error"]
            .as_str()
            .unwrap()
            .contains("--max-cache-mb"),
        "{zero_cache}"
    );
}

#[test]
fn v3_experiment_runs_manifest_diffs_and_serves_output_containers() {
    let scratch = Scratch::new("experiment");
    let manifest_path = scratch.0.join("manifest.json");
    let out_dir_a = scratch.0.join("out-a");
    let out_dir_b = scratch.0.join("out-b");

    let manifest = json!({
        "schema_version": 1,
        "name": "wave4-walking-skeleton-sweep",
        "description": "Two-age erosion plus fantasy/ice fixtures and benchmark ledger",
        "runs": [
            {
                "id": "two-age",
                "seed": 42,
                "kind": { "type": "fixture_two_age", "stop_after": 2 },
                "parameters": { "case": "reference" }
            },
            {
                "id": "fantasy-aether",
                "seed": 101,
                "kind": { "type": "fixture_fantasy" }
            },
            {
                "id": "europa-ice",
                "seed": 202,
                "kind": { "type": "fixture_non_silicate_ice" }
            },
            {
                "id": "bench-n16",
                "seed": 0,
                "kind": { "type": "benchmark", "face_res": 16 }
            }
        ],
        "diffs": [
            {
                "label": "erosion-epoch1-to-epoch2",
                "run_a": "two-age",
                "epoch_a": 1,
                "run_b": "two-age",
                "epoch_b": 2,
                "field": "surface.elevation_m"
            },
            {
                "label": "rock-epoch1-to-epoch2",
                "run_a": "two-age",
                "epoch_a": 1,
                "run_b": "two-age",
                "epoch_b": 2,
                "field": "surface.rock_id"
            },
            {
                "label": "two-age-vs-fantasy-elev",
                "run_a": "two-age",
                "epoch_a": 1,
                "run_b": "fantasy-aether",
                "epoch_b": 1,
                "field": "surface.elevation_m"
            }
        ]
    });
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // Run persisted into out-a.
    let rep_a = cli_ok(&[
        "v3",
        "experiment",
        "--manifest",
        p(&manifest_path),
        "--out-dir",
        p(&out_dir_a),
    ]);
    assert_eq!(rep_a["command"], "experiment");
    assert_eq!(rep_a["schema"], "deeptime-experiment-report-v1");
    assert_eq!(rep_a["persisted"], true);
    assert_eq!(rep_a["run_count"], 4);
    assert_eq!(rep_a["diff_count"], 3);

    // Persisted summary.json matches stdout JSON.
    let summary_disk: Value =
        serde_json::from_slice(&fs::read(out_dir_a.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary_disk, rep_a);

    // Diff results reflect real physical erosion and exact categorical comparison.
    let diffs = rep_a["diffs"].as_array().unwrap();
    assert_eq!(diffs[0]["label"], "erosion-epoch1-to-epoch2");
    assert_eq!(diffs[0]["semantics"], "continuous_subtract");
    assert!(diffs[0]["continuous"]["changed_cells"].as_u64().unwrap() > 0);
    assert!(diffs[0]["continuous"]["min"].as_f64().unwrap() < 0.0);
    assert_eq!(diffs[1]["label"], "rock-epoch1-to-epoch2");
    assert_eq!(diffs[1]["semantics"], "categorical_exact");
    assert!(diffs[1]["categorical"]["mismatch_count"].is_u64());
    assert_eq!(diffs[2]["label"], "two-age-vs-fantasy-elev");
    assert_eq!(diffs[2]["continuous"]["changed_cells"].as_u64().unwrap(), 0);

    // Produced runs directory is directly discoverable and servable by `v3 serve`.
    let served = cli_ok(&[
        "v3",
        "serve",
        "--runs-root",
        p(&out_dir_a.join("runs")),
        "--port",
        "0",
        "--once-check",
    ]);
    assert_eq!(served["health_check"]["runs_reported"], 3);

    // Determinism: running the same manifest into out-b matches manifest hash, planet IDs, diffs.
    let rep_b = cli_ok(&[
        "v3",
        "experiment",
        "--manifest",
        p(&manifest_path),
        "--out-dir",
        p(&out_dir_b),
    ]);
    assert_eq!(rep_a["manifest_sha256"], rep_b["manifest_sha256"]);
    for i in 0..3 {
        assert_eq!(rep_a["runs"][i]["planet_id"], rep_b["runs"][i]["planet_id"]);
        assert_eq!(rep_a["diffs"][i], rep_b["diffs"][i]);
    }

    // Ephemeral execution without --out-dir succeeds without persisting.
    let ephemeral = cli_ok(&["v3", "experiment", "--manifest", p(&manifest_path)]);
    assert_eq!(ephemeral["persisted"], false);
    assert!(ephemeral["out_dir"].is_null());
    assert_eq!(ephemeral["diff_count"], 3);

    // Refuses overwriting existing experiment containers.
    let overwrite = cli_fail_json(&[
        "v3",
        "experiment",
        "--manifest",
        p(&manifest_path),
        "--out-dir",
        p(&out_dir_a),
    ]);
    assert!(
        overwrite["error"]
            .as_str()
            .unwrap()
            .contains("already contains a container"),
        "{overwrite}"
    );

    // An invalid coupled recipe fails explicitly before any run starts (D-04).
    let coupled_path = scratch.0.join("coupled.json");
    fs::write(
        &coupled_path,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "name": "coupled-invalid",
            "runs": [{
                "id": "earth-01",
                "seed": 42,
                "kind": { "type": "coupled_preset", "preset": "earthlike", "face_res": 12 }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let coupled_out = scratch.0.join("coupled-out");
    let coupled_err = cli_fail_json(&[
        "v3",
        "experiment",
        "--manifest",
        p(&coupled_path),
        "--out-dir",
        p(&coupled_out),
    ]);
    assert!(
        coupled_err["error"]
            .as_str()
            .unwrap()
            .contains("run 'earth-01': coupled_preset: [InvalidConfig] face_res 12"),
        "{coupled_err}"
    );
    assert!(!coupled_out.exists(), "validation must precede any output");

    // Strict serde validation rejects unknown manifest fields.
    let bad_path = scratch.0.join("bad.json");
    fs::write(
        &bad_path,
        b"{\"schema_version\":1,\"name\":\"bad\",\"runs\":[],\"unexpected\":123}",
    )
    .unwrap();
    let bad_err = cli_fail_json(&["v3", "experiment", "--manifest", p(&bad_path)]);
    assert!(
        bad_err["error"].as_str().unwrap().contains("unknown field"),
        "{bad_err}"
    );
}

#[test]
fn v3_select_seed_finds_matching_wonders_and_respects_d02_d04_budget() {
    let scratch = Scratch::new("select-seed");
    let out_store = scratch.0.join("selected-world");
    let out_store_repeat = scratch.0.join("selected-world-repeat");
    let client_out = scratch.0.join("selected-client");

    // 1. Deterministic offline selection for two required wonder classes.
    let res = cli_ok(&[
        "v3",
        "select-seed",
        "--require",
        "fjord,scablands",
        "--seed-start",
        "10",
        "--max-seeds",
        "64",
        "--out-store",
        p(&out_store),
    ]);
    assert_eq!(res["command"], "select-seed");
    assert_eq!(res["profile"], "planet");
    assert_eq!(res["required_classes"], json!(["fjord", "scablands"]));
    let selected_seed = res["selected_seed"].as_u64().unwrap();
    let seeds_evaluated = res["seeds_evaluated"].as_u64().unwrap();
    assert!((10..74).contains(&selected_seed));
    assert_eq!(selected_seed, 10 + seeds_evaluated - 1);
    assert_eq!(
        res["selection_policy"]["policy"],
        "d02_external_offline_seed_selection"
    );

    // Independently open the saved container and verify via Tier-1 WonderRegistry!
    let store = ContainerStore::open(&out_store).unwrap();
    let model = store.load_read_model(ContainerProfile::Planet).unwrap();
    assert_eq!(
        model.compute_planet_id().0.to_hex(),
        res["planet_id"].as_str().unwrap()
    );
    let registry = WonderRegistry::from_read_model(&model).unwrap();
    let kinds: BTreeSet<&'static str> = registry
        .wonders
        .iter()
        .map(|w| match w.kind {
            WonderKind::GrandCanyon => "grand_canyon",
            WonderKind::NiagaraWaterfall => "niagara_waterfall",
            WonderKind::Tepui => "tepui",
            WonderKind::TowerKarst => "tower_karst",
            WonderKind::GraniteMonolith => "granite_monolith",
            WonderKind::SandstonePillars => "sandstone_pillars",
            WonderKind::ColumnarBasalt => "columnar_basalt",
            WonderKind::Fjord => "fjord",
            WonderKind::Scablands => "scablands",
            WonderKind::CoralAtoll => "coral_atoll",
            WonderKind::SaltFlat => "salt_flat",
            WonderKind::TravertineTerrace => "travertine_terrace",
        })
        .collect();
    assert!(kinds.contains("fjord"), "missing fjord in {kinds:?}");
    assert!(
        kinds.contains("scablands"),
        "missing scablands in {kinds:?}"
    );

    // Selection provenance sidecar labels the container per Decision D-02.
    let meta: Value =
        serde_json::from_slice(&fs::read(out_store.join("d02_selection.json")).unwrap()).unwrap();
    assert_eq!(meta, res["selection_policy"]);

    // Container opens cleanly in `v3 inspect` and packs cleanly via `v3 pack-client`.
    let inspected = cli_ok(&["v3", "inspect", "--store", p(&out_store)]);
    assert_eq!(inspected["planet_id"], res["planet_id"]);
    let packed = cli_ok(&[
        "v3",
        "pack-client",
        "--store",
        p(&out_store),
        "--out",
        p(&client_out),
    ]);
    assert_eq!(packed["source_planet_id"], res["planet_id"]);
    assert_eq!(packed["column_parity"]["checked"], true);

    // Determinism: identical arguments pick the exact same seed and PlanetId.
    let res2 = cli_ok(&[
        "v3",
        "select-seed",
        "--require",
        "scablands,Fjord",
        "--seed-start",
        "10",
        "--max-seeds",
        "64",
        "--out-store",
        p(&out_store_repeat),
    ]);
    assert_eq!(res2["selected_seed"], res["selected_seed"]);
    assert_eq!(res2["planet_id"], res["planet_id"]);

    // 2. Budget exhaustion returns explicit exit-2 JSON error and writes NO container (D-02/D-04).
    let exhausted_dir = scratch.0.join("no-match");
    let miss = cli_fail_json(&[
        "v3",
        "select-seed",
        "--require",
        "grand_canyon,niagara_waterfall,tepui,tower_karst,granite_monolith,sandstone_pillars,\
         columnar_basalt,fjord,scablands,coral_atoll,salt_flat,travertine_terrace",
        "--seed-start",
        "0",
        "--max-seeds",
        "2",
        "--out-store",
        p(&exhausted_dir),
    ]);
    assert!(
        miss["error"].as_str().unwrap().contains("no seed in 0..=1"),
        "{miss}"
    );
    assert_eq!(miss["details"]["seeds_evaluated"], 2);
    assert_eq!(miss["details"]["max_seeds"], 2);
    assert_eq!(
        miss["details"]["policy"],
        "d02_external_offline_seed_selection"
    );
    assert!(!exhausted_dir.join("manifest.json").exists());

    // 3. Invalid arguments fail cleanly with exit 2.
    let bad_class = cli_fail_json(&[
        "v3",
        "select-seed",
        "--require",
        "atlantis",
        "--seed-start",
        "0",
        "--max-seeds",
        "4",
        "--out-store",
        p(&scratch.0.join("bad-class")),
    ]);
    assert!(
        bad_class["error"]
            .as_str()
            .unwrap()
            .contains("unknown wonder class"),
        "{bad_class}"
    );
    let zero_budget = cli_fail_json(&[
        "v3",
        "select-seed",
        "--require",
        "fjord",
        "--seed-start",
        "0",
        "--max-seeds",
        "0",
        "--out-store",
        p(&scratch.0.join("zero-budget")),
    ]);
    assert!(
        zero_budget["error"]
            .as_str()
            .unwrap()
            .contains("--max-seeds"),
        "{zero_budget}"
    );
    let coupled_runner = cli_fail_json(&[
        "v3",
        "select-seed",
        "--require",
        "fjord",
        "--seed-start",
        "0",
        "--max-seeds",
        "4",
        "--out-store",
        p(&scratch.0.join("coupled-runner")),
        "--runner",
        "coupled-preset",
    ]);
    assert!(
        coupled_runner["error"]
            .as_str()
            .unwrap()
            .contains("--runner coupled-preset requires --preset"),
        "{coupled_runner}"
    );
}

#[test]
fn help_text_lists_all_v3_subcommands() {
    let top = Command::new(CLI).output().unwrap();
    assert!(top.status.success());
    let top_out = String::from_utf8_lossy(&top.stdout);
    for cmd in [
        "serve",
        "experiment",
        "select-seed",
        "v3 run",
        "v3 fork",
        "v3 scorecard",
        "--compute cpu|gpu",
    ] {
        assert!(
            top_out.contains(cmd),
            "top-level help missing '{cmd}': {top_out}"
        );
    }

    let v3_help = Command::new(CLI).arg("v3").output().unwrap();
    assert_eq!(v3_help.status.code(), Some(2));
    let v3_err = String::from_utf8_lossy(&v3_help.stderr);
    for cmd in [
        "serve",
        "experiment",
        "select-seed",
        "v3 run",
        "v3 fork",
        "v3 scorecard",
        "--compute cpu|gpu",
    ] {
        assert!(v3_err.contains(cmd), "v3 usage missing '{cmd}': {v3_err}");
    }
}
