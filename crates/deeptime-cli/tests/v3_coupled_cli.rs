// SPDX-License-Identifier: MPL-2.0
//! Cross-process integration tests for the coupled V3 engine subcommands of `deeptime-cli`:
//! `v3 run` (fresh, interrupt/resume, failure bundles), `v3 fork`, `v3 scorecard`,
//! `v3 experiment` with `coupled_preset`, `v3 select-seed --preset`, and the strict D-04
//! behavior of `v3 bench --compute gpu` in both the default and the `--features gpu` build.
//!
//! Runs use `face_res = 8` and 5 Myr epochs so each coupled planet takes about a second.

use deeptime_core::v3::RunStore;
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_physics::minerals::views::WonderRegistry;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
            "dt-cli-w44-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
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

fn exec(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(CLI);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn ok_json(args: &[&str], out: Output) -> Value {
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

fn fail_json(args: &[&str], out: Output) -> Value {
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
        "a failed command must print nothing on stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let val: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|e| {
        panic!(
            "stderr of failed deeptime-cli {args:?} is not JSON ({e}): {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert!(val["error"].is_string(), "missing error string: {val}");
    val
}

fn cli_ok(args: &[&str]) -> Value {
    ok_json(args, exec(args, &[]))
}

fn cli_fail(args: &[&str]) -> Value {
    fail_json(args, exec(args, &[]))
}

fn err_contains(v: &Value, needle: &str) {
    assert!(
        v["error"].as_str().unwrap().contains(needle),
        "expected error containing '{needle}', got {v}"
    );
}

fn small_run<'a>(preset: &'a str, store: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "v3",
        "run",
        "--preset",
        preset,
        "--store",
        store,
        "--face-res",
        "8",
        "--duration-myr",
        "10",
    ];
    args.extend_from_slice(extra);
    args
}

fn assert_completed_run(v: &Value, preset: &str, final_epoch: u64) {
    assert_eq!(v["command"], "run");
    assert_eq!(v["preset"], preset);
    assert_eq!(v["completed"], true);
    assert_eq!(v["final_epoch"], final_epoch);
    assert_eq!(v["epoch"], final_epoch);
    assert_eq!(v["planet_id"].as_str().unwrap().len(), 64);
    assert_eq!(v["run_id"].as_str().unwrap().len(), 64);
    assert_eq!(v["scorecard"]["metrics"].as_array().unwrap().len(), 19);
    assert_eq!(v["scorecard"]["summary"]["metrics"], 19);
    assert_eq!(v["scorecard"]["planet_id"], v["planet_id"]);
    assert_eq!(
        v["conservation"]["all_passed"], true,
        "{}",
        v["conservation"]
    );
    assert!(v["conservation"]["records"].as_u64().unwrap() > 0);
    assert!(v["wall_ms"].as_f64().unwrap() > 0.0);
    let last = v["milestones"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["epoch"], final_epoch);
    assert_eq!(last["planet_id"], v["planet_id"]);
}

/// Earthlike: a fresh run, an interrupted + resumed run with different thread counts, and a
/// cold scorecard of the resumed store all agree bit-exactly (D-07).
#[test]
fn v3_run_earthlike_interrupt_resume_and_cold_scorecard() {
    let s = Scratch::new("earth");
    let (a, b) = (s.path("a"), s.path("b"));

    let full_args = small_run(
        "earthlike",
        p(&a),
        &["--seed", "2026", "--finisher-steps", "2", "--threads", "1"],
    );
    let full = cli_ok(&full_args);
    assert_completed_run(&full, "earthlike", 4);
    assert_eq!(full["epochs"], json!([1, 2, 3, 4]));
    assert_eq!(full["resumed_from"], Value::Null);
    assert_eq!(full["recipe"]["seed"], 2026);
    assert_eq!(full["recipe"]["finisher_steps"], 2);
    assert_eq!(full["lid_regime"], "mobile");
    assert_eq!(full["live"]["planet_id"], full["planet_id"]);
    let eras: Vec<&str> = full["milestones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["era"].as_str().unwrap())
        .collect();
    assert_eq!(
        eras,
        [
            "deep_time",
            "deep_time",
            "recent_finisher",
            "recent_finisher"
        ]
    );

    // The published root reloads cold and matches the reported planet.
    let model = ContainerStore::open(&a)
        .unwrap()
        .load_read_model(ContainerProfile::Run)
        .unwrap();
    assert_eq!(model.compute_planet_id().0.to_hex(), full["planet_id"]);

    // Interrupt after epoch 1, then resume in two more invocations.
    let first = cli_ok(&small_run(
        "earthlike",
        p(&b),
        &[
            "--seed",
            "2026",
            "--finisher-steps",
            "2",
            "--threads",
            "2",
            "--stop-after",
            "1",
        ],
    ));
    assert_eq!(first["completed"], false);
    assert_eq!(first["epochs"], json!([1]));
    assert_eq!(first["scorecard"], Value::Null);
    assert_eq!(first["planet_id"], full["milestones"][0]["planet_id"]);

    let mismatch = cli_fail(&["v3", "run", "--store", p(&b), "--resume", "--seed", "7"]);
    err_contains(&mismatch, "--seed 7 (stored 2026)");
    let bad_stop = cli_fail(&[
        "v3",
        "run",
        "--store",
        p(&b),
        "--resume",
        "--stop-after",
        "1",
    ]);
    err_contains(&bad_stop, "--stop-after 1 must lie strictly between");

    let second = cli_ok(&[
        "v3",
        "run",
        "--store",
        p(&b),
        "--resume",
        "--stop-after",
        "3",
        "--preset",
        "earthlike",
    ]);
    assert_eq!(second["resumed_from"], 1);
    assert_eq!(second["epochs"], json!([2, 3]));
    assert_eq!(second["completed"], false);

    let resumed = cli_ok(&["v3", "run", "--store", p(&b), "--resume", "--threads", "3"]);
    assert_completed_run(&resumed, "earthlike", 4);
    assert_eq!(resumed["resumed_from"], 3);
    assert_eq!(resumed["epochs"], json!([4]));
    assert_eq!(resumed["run_id"], full["run_id"]);
    assert_eq!(resumed["planet_id"], full["planet_id"]);
    assert_eq!(resumed["milestones"], full["milestones"]);
    assert_eq!(resumed["hash_ledger_entries"], full["hash_ledger_entries"]);
    assert_eq!(resumed["scorecard"], full["scorecard"]);
    assert_eq!(resumed["conservation"], full["conservation"]);

    // A completed run is never resumed or overwritten.
    err_contains(
        &cli_fail(&["v3", "run", "--store", p(&b), "--resume"]),
        "already holds a completed run",
    );
    err_contains(
        &cli_fail(&small_run("earthlike", p(&b), &[])),
        "pass --resume to continue it",
    );
    err_contains(
        &cli_fail(&small_run(
            "earthlike",
            p(&s.path("c")),
            &["--stop-after", "5"],
        )),
        "must lie strictly between",
    );
    err_contains(
        &cli_fail(&["v3", "run", "--store", p(&s.path("nothing")), "--resume"]),
        "is not a coupled run store",
    );
    err_contains(
        &cli_fail(&["v3", "run", "--store", p(&s.path("x"))]),
        "missing required flag --preset",
    );
    err_contains(
        &cli_fail(&small_run("krypton", p(&s.path("k")), &[])),
        "unknown planetary preset 'krypton'",
    );

    // Cold scorecard (no simulation) equals the scorecard the run printed.
    let card = cli_ok(&["v3", "scorecard", "--store", p(&b)]);
    assert_eq!(card["command"], "scorecard");
    assert_eq!(card["epoch"], 4);
    assert_eq!(card["planet_id"], full["planet_id"]);
    assert_eq!(card["scorecard"], full["scorecard"]);
    assert_eq!(card["conservation"], full["conservation"]);
    assert_eq!(card["live"], full["live"]);
    let prov = &card["provenance"];
    assert_eq!(prov["run_id"], full["run_id"]);
    assert_eq!(prov["preset"], "earthlike");
    assert_eq!(prov["seed"], 2026);
    assert_eq!(prov["report_is_final"], true);
    assert_eq!(prov["fork_parent"], Value::Null);
    assert_eq!(prov["era"], "recent_finisher");
    assert_eq!(prov["checkpoint_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(prov["failure_bundles"], json!([]));

    // An earlier milestone scores against the run state at that epoch.
    let early = cli_ok(&["v3", "scorecard", "--store", p(&b), "--epoch", "2"]);
    assert_eq!(early["epoch"], 2);
    assert_eq!(early["planet_id"], full["milestones"][1]["planet_id"]);
    assert_eq!(early["provenance"]["report_is_final"], false);
    assert_eq!(early["provenance"]["era"], "deep_time");
    let missing = cli_fail(&["v3", "scorecard", "--store", p(&b), "--epoch", "9"]);
    err_contains(&missing, "no run report for epoch 9");
    assert_eq!(missing["details"]["available_epochs"], json!([1, 2, 3, 4]));
}

/// Marslike runs end to end as an explicitly finisher-free recipe and differs from Earth.
#[test]
fn v3_run_marslike_and_failure_bundles() {
    let s = Scratch::new("mars");
    let mars = cli_ok(&small_run(
        "marslike",
        p(&s.path("mars")),
        &["--finisher-steps", "0", "--threads", "2"],
    ));
    assert_completed_run(&mars, "marslike", 2);
    assert_eq!(
        mars["recipe"]["eras"],
        json!([{ "kind": "deep_time" }, { "kind": "live_dynamics" }])
    );
    assert_eq!(mars["finisher"], Value::Null);
    assert!(mars["live"].is_object());
    let earth = cli_ok(&small_run(
        "earthlike",
        p(&s.path("earth")),
        &["--finisher-steps", "0"],
    ));
    assert_completed_run(&earth, "earthlike", 2);
    assert_ne!(mars["planet_id"], earth["planet_id"]);
    assert_ne!(mars["co2_ppm"], earth["co2_ppm"]);
    let card = cli_ok(&["v3", "scorecard", "--store", p(&s.path("mars"))]);
    assert_eq!(card["scorecard"], mars["scorecard"]);
    assert_eq!(card["scorecard"]["preset"], "marslike");

    // An invalid recipe fails inside the engine, which persists a loadable failure bundle.
    let bad = s.path("bad");
    let err = cli_fail(&[
        "v3",
        "run",
        "--preset",
        "earthlike",
        "--store",
        p(&bad),
        "--face-res",
        "12",
    ]);
    err_contains(&err, "face_res 12");
    assert_eq!(err["details"]["code"], "InvalidConfig");
    let bundle_path = err["details"]["failure_bundle_path"].as_str().unwrap();
    let store = RunStore::create(&bad).unwrap();
    assert_eq!(store.failure_bundles().unwrap().len(), 1);
    let bundle = store.read_failure(bundle_path).unwrap();
    assert!(bundle.header.error_message.contains("face_res"));
    assert_eq!(bundle.header.last_accepted_epoch, 0);
}

/// Fork at epoch 1 with a new seed and CO2: new run identity with lineage, a deterministic
/// divergent planet, and a scorecard that records the fork parent.
#[test]
fn v3_fork_branches_from_checkpoint_deterministically() {
    let s = Scratch::new("fork");
    let src = s.path("src");
    let source = cli_ok(&small_run("earthlike", p(&src), &["--seed", "5"]));
    assert_completed_run(&source, "earthlike", 5);

    let fork_args = |out: &Path| {
        vec![
            "v3".to_string(),
            "fork".into(),
            "--from-store".into(),
            p(&src).into(),
            "--epoch".into(),
            "1".into(),
            "--out-store".into(),
            p(out).into(),
            "--seed".into(),
            "6".into(),
            "--co2-ppm".into(),
            "800".into(),
            "--threads".into(),
            "2".into(),
        ]
    };
    let run_fork = |out: &Path| {
        let args = fork_args(out);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        cli_ok(&refs)
    };
    let f1 = run_fork(&s.path("f1"));
    let f2 = run_fork(&s.path("f2"));
    assert_eq!(f1["command"], "fork");
    assert_eq!(f1["source_run_id"], source["run_id"]);
    assert_eq!(f1["fork_epoch"], 1);
    assert_ne!(f1["fork_run_id"], source["run_id"]);
    assert_eq!(f1["recipe"]["seed"], 6);
    assert_eq!(f1["recipe"]["co2_override_ppm"], 800.0);
    assert_eq!(f1["overrides"]["co2_ppm"], 800.0);
    assert_eq!(f1["epochs"], json!([2, 3, 4, 5]));
    assert_eq!(f1["final_epoch"], 5);
    assert_eq!(f1["milestones"][0], source["milestones"][0]);
    assert_ne!(f1["final_planet_id"], source["planet_id"]);
    assert_eq!(f1["scorecard"]["metrics"].as_array().unwrap().len(), 19);
    assert_eq!(f1["conservation"]["all_passed"], true);
    // D-07: the same fork twice is bit-identical.
    assert_eq!(f1["fork_run_id"], f2["fork_run_id"]);
    assert_eq!(f1["final_planet_id"], f2["final_planet_id"]);
    assert_eq!(f1["scorecard"], f2["scorecard"]);

    let card = cli_ok(&["v3", "scorecard", "--store", p(&s.path("f1"))]);
    assert_eq!(card["planet_id"], f1["final_planet_id"]);
    assert_eq!(card["provenance"]["run_id"], f1["fork_run_id"]);
    let parent = &card["provenance"]["fork_parent"];
    assert_eq!(parent["run_id"], source["run_id"]);
    assert_eq!(parent["epoch"], 1);
    assert_eq!(parent["checkpoint_sha256"], f1["source_checkpoint_sha256"]);
    // The source store was only read.
    let src_card = cli_ok(&["v3", "scorecard", "--store", p(&src)]);
    assert_eq!(src_card["planet_id"], source["planet_id"]);

    let no_epoch = cli_fail(&[
        "v3",
        "fork",
        "--from-store",
        p(&src),
        "--epoch",
        "42",
        "--out-store",
        p(&s.path("f3")),
    ]);
    err_contains(&no_epoch, "has no checkpoint at epoch 42");
    assert!(no_epoch["details"]["available_epochs"].is_array());
    let taken = cli_fail(&[
        "v3",
        "fork",
        "--from-store",
        p(&src),
        "--epoch",
        "1",
        "--out-store",
        p(&s.path("f1")),
    ]);
    err_contains(&taken, "already holds a run");
}

/// Multi-preset, multi-seed coupled experiment with A/B diffs through Studio.
#[test]
fn v3_experiment_coupled_preset_runs_and_diffs() {
    let s = Scratch::new("exp");
    let manifest = s.path("coupled.json");
    let coupled = |preset: &str, finisher: f64| {
        json!({
            "type": "coupled_preset",
            "preset": preset,
            "face_res": 8,
            "duration_myr": 10.0,
            "finisher_duration_myr": finisher,
        })
    };
    fs::write(
        &manifest,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "name": "coupled-ab",
            "runs": [
                { "id": "earth-a", "seed": 1, "kind": coupled("earthlike", 0.04) },
                { "id": "earth-b", "seed": 2, "kind": coupled("earthlike", 0.04) },
                { "id": "mars", "seed": 1, "kind": coupled("marslike", 0.0) },
            ],
            "diffs": [
                { "label": "seed", "run_a": "earth-a", "epoch_a": 4, "run_b": "earth-b", "epoch_b": 4, "field": "surface.elevation_m" },
                { "label": "preset", "run_a": "earth-a", "epoch_a": 2, "run_b": "mars", "epoch_b": 2, "field": "surface.elevation_m" },
            ],
        }))
        .unwrap(),
    )
    .unwrap();
    let out_dir = s.path("out");
    let rep = cli_ok(&[
        "v3",
        "experiment",
        "--manifest",
        p(&manifest),
        "--out-dir",
        p(&out_dir),
    ]);
    assert_eq!(rep["run_count"], 3);
    assert_eq!(rep["diff_count"], 2);
    let runs = rep["runs"].as_array().unwrap();
    for (run, preset, epochs) in [
        (&runs[0], "earthlike", json!([1, 2, 3, 4])),
        (&runs[1], "earthlike", json!([1, 2, 3, 4])),
        (&runs[2], "marslike", json!([1, 2])),
    ] {
        assert_eq!(run["type"], "coupled_preset");
        assert_eq!(run["preset"], preset);
        assert_eq!(run["epochs"], epochs);
        assert_eq!(run["scorecard"]["metrics"].as_array().unwrap().len(), 19);
        assert_eq!(run["conservation"]["all_passed"], true);
        assert!(run["live"].is_object());
        // Each run store is a real container whose root is the reported planet.
        let store = PathBuf::from(run["store_path"].as_str().unwrap());
        let model = ContainerStore::open(&store)
            .unwrap()
            .load_read_model(ContainerProfile::Run)
            .unwrap();
        assert_eq!(model.compute_planet_id().0.to_hex(), run["planet_id"]);
        // and its cold scorecard matches the experiment record.
        let card = cli_ok(&["v3", "scorecard", "--store", p(&store)]);
        assert_eq!(card["scorecard"], run["scorecard"]);
    }
    assert_eq!(
        runs[2]["recipe"]["eras"],
        json!([{ "kind": "deep_time" }, { "kind": "live_dynamics" }])
    );
    assert_ne!(runs[0]["planet_id"], runs[1]["planet_id"]);
    for d in rep["diffs"].as_array().unwrap() {
        assert_eq!(d["field"], "surface.elevation_m");
        let c = &d["continuous"];
        assert!(c["changed_cells"].as_u64().unwrap() > 0, "{d}");
        assert_eq!(c["non_finite_cells"], 0, "{d}");
    }
    assert!(out_dir.join("summary.json").is_file());
}

/// D-02 seed selection over real coupled planets, reproducible through `v3 run`.
#[test]
fn v3_select_seed_preset_screens_coupled_planets() {
    let s = Scratch::new("select");
    let probe = cli_ok(&small_run(
        "earthlike",
        p(&s.path("probe")),
        &["--seed", "42"],
    ));
    let present = probe["scorecard"]["wonder_classes_present"]
        .as_u64()
        .unwrap();
    assert!(present > 0, "{}", probe["wonder_kinds"]);
    // Pick one class the probe planet actually grew, in the CLI's snake_case form.
    let kind = probe["wonder_kinds"][0].as_str().unwrap();
    let slug: String = kind
        .chars()
        .enumerate()
        .flat_map(|(i, c)| {
            let lower = c.to_ascii_lowercase();
            if c.is_ascii_uppercase() && i > 0 {
                vec!['_', lower]
            } else {
                vec![lower]
            }
        })
        .collect();

    let out = s.path("selected");
    let sel = cli_ok(&[
        "v3",
        "select-seed",
        "--preset",
        "earthlike",
        "--face-res",
        "8",
        "--duration-myr",
        "10",
        "--require",
        &slug,
        "--seed-start",
        "42",
        "--max-seeds",
        "1",
        "--out-store",
        p(&out),
        "--profile",
        "run",
    ]);
    assert_eq!(sel["runner"], "coupled-preset");
    assert_eq!(sel["preset"], "earthlike");
    assert_eq!(sel["selected_seed"], 42);
    assert_eq!(sel["seeds_evaluated"], 1);
    assert_eq!(sel["recipe"]["face_res"], 8);
    assert_eq!(sel["planet_id"], probe["planet_id"]);
    assert!(
        sel["replay_command"]
            .as_str()
            .unwrap()
            .contains("v3 run --preset earthlike --seed 42 --face-res 8 --duration-myr 10")
    );
    let meta: Value =
        serde_json::from_slice(&fs::read(out.join("d02_selection.json")).unwrap()).unwrap();
    assert_eq!(meta["preset"], "earthlike");
    assert_eq!(meta["planet_id"], sel["planet_id"]);
    let model = ContainerStore::open(&out)
        .unwrap()
        .load_read_model(ContainerProfile::Run)
        .unwrap();
    let classes: Vec<String> = WonderRegistry::from_read_model(&model)
        .unwrap()
        .wonders
        .iter()
        .map(|w| format!("{:?}", w.kind))
        .collect();
    assert!(classes.iter().any(|c| c == kind), "{classes:?}");

    // Explicit budget exhaustion, no fallback.
    let none = cli_fail(&[
        "v3",
        "select-seed",
        "--preset",
        "marslike",
        "--face-res",
        "8",
        "--duration-myr",
        "5",
        "--require",
        "coral_atoll",
        "--seed-start",
        "1",
        "--max-seeds",
        "1",
        "--out-store",
        p(&s.path("none")),
    ]);
    err_contains(&none, "no seed in 1..=1");
    assert_eq!(none["details"]["preset"], "marslike");
    assert!(!s.path("none").join("manifest.json").exists());

    let base = [
        "v3",
        "select-seed",
        "--require",
        "fjord",
        "--seed-start",
        "0",
        "--max-seeds",
        "1",
        "--out-store",
    ];
    let with = |extra: &[&str]| {
        let out = s.path("conflict");
        let mut args: Vec<String> = base.iter().map(|x| x.to_string()).collect();
        args.push(p(&out).to_string());
        args.extend(extra.iter().map(|x| x.to_string()));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        cli_fail(&refs)
    };
    err_contains(
        &with(&["--preset", "earthlike", "--runner", "fixture-wonders"]),
        "conflicts with --runner fixture-wonders",
    );
    err_contains(
        &with(&["--face-res", "8"]),
        "apply only to coupled screening",
    );
}

/// `--compute gpu` never falls back to the CPU: an explicit exit-2 JSON error without the
/// `gpu` feature, and with it either a real adapter solve or an explicit `GpuDeviceError`.
#[test]
fn v3_bench_compute_flag_is_strict() {
    let cpu = cli_ok(&["v3", "bench", "--face-res", "8", "--json"]);
    assert_eq!(cpu["compute"], "cpu");
    assert_eq!(cpu["gpu"], Value::Null);
    err_contains(
        &cli_fail(&["v3", "bench", "--compute", "tpu", "--json"]),
        "unknown --compute 'tpu'",
    );
    err_contains(
        &cli_fail(&["v3", "bench", "--gpu-adapter", "software", "--json"]),
        "--gpu-adapter applies only to --compute gpu",
    );
    err_contains(
        &cli_fail(&["v3", "bench", "--compute", "gpu", "--gpu-adapter", "fast"]),
        "unknown --gpu-adapter 'fast'",
    );
    gpu_build_checks();
}

#[cfg(not(feature = "gpu"))]
fn gpu_build_checks() {
    for adapter in ["high-performance", "software"] {
        let err = cli_fail(&[
            "v3",
            "bench",
            "--compute",
            "gpu",
            "--gpu-adapter",
            adapter,
            "--json",
        ]);
        err_contains(&err, "--features gpu");
        err_contains(&err, "D-04");
        assert_eq!(err["details"]["gpu_feature_enabled"], false);
        assert_eq!(err["details"]["gpu_adapter"], adapter);
    }
}

#[cfg(feature = "gpu")]
fn gpu_build_checks() {
    // No Vulkan driver visible: an explicit device error, never a CPU solve.
    let args = [
        "v3",
        "bench",
        "--face-res",
        "8",
        "--compute",
        "gpu",
        "--json",
    ];
    let hidden = [
        ("VK_ICD_FILENAMES", "/nonexistent/deeptime-no-icd.json"),
        ("VK_DRIVER_FILES", "/nonexistent/deeptime-no-icd.json"),
    ];
    let err = fail_json(&args, exec(&args, &hidden));
    assert_eq!(err["details"]["code"], "GpuDeviceError", "{err}");
    assert_eq!(err["details"]["cpu_fallback"], false);
    err_contains(&err, "D-04");

    // Whatever this host has: a real hardware adapter solve, or the explicit error.
    let require = std::env::var("DEEPTIME_REQUIRE_GPU").is_ok_and(|v| v == "1");
    let out = exec(&args, &[]);
    if out.status.success() {
        let rep = ok_json(&args, out);
        assert_eq!(rep["compute"], "gpu");
        let gpu = &rep["gpu"];
        assert_eq!(gpu["cpu_fallback"], false);
        assert_ne!(gpu["device_type"], "Cpu", "{gpu}");
        for solve in gpu["solves"].as_array().unwrap() {
            assert!(
                solve["gpu_rel_residual"].as_f64().unwrap() <= 1e-10,
                "{solve}"
            );
            assert!(solve["rel_diff_vs_cpu"].as_f64().unwrap() < 1e-8, "{solve}");
        }
        let stages: Vec<&str> = rep["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["stage"].as_str().unwrap())
            .collect();
        for stage in [
            "gpu.context_request",
            "gpu.pcg_laplacian",
            "gpu.pcg_viscous_sheet",
            "kernel.cpu_jacobi_pcg_laplacian",
        ] {
            assert!(stages.contains(&stage), "missing {stage}: {stages:?}");
        }
        eprintln!("GPU bench on {}", gpu["adapter"]);
    } else {
        let err = fail_json(&args, out);
        assert_eq!(err["details"]["code"], "GpuDeviceError", "{err}");
        assert!(!require, "DEEPTIME_REQUIRE_GPU=1 but no adapter: {err}");
    }
}
