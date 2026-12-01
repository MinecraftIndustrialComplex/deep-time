// SPDX-License-Identifier: MPL-2.0
//! In-process integration tests of the Wave 1D subcommand surface: `v3 run --spec-json` with
//! the overrides sidecar and the resume guards, `progress.json` telemetry, `v3 fork --store`
//! with `--solar-constant-scale`, and `v3 audit` in both output forms. Runs use `face_res = 8`
//! and 5 Myr epochs (two deep-time epochs) so each coupled planet takes a few seconds.

use super::{Output, audit, fork, run};
use deeptime_studio::v3::spec::{self, OVERRIDES_SIDECAR, PROGRESS_FILE, ProgressRecord};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
            "dt-cli-w1d-{tag}-{}-{}",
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

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn small(store: &Path, extra: &[&str]) -> Vec<String> {
    let mut a = args(&[
        "--preset",
        "earthlike",
        "--store",
        store.to_str().unwrap(),
        "--face-res",
        "8",
        "--duration-myr",
        "10",
        "--threads",
        "2",
    ]);
    a.extend(args(extra));
    a
}

fn progress(store: &Path) -> ProgressRecord {
    serde_json::from_slice(&fs::read(store.join(PROGRESS_FILE)).unwrap()).unwrap()
}

fn err_of(r: super::CliResult<Value>) -> String {
    match r {
        Ok(v) => panic!("expected an error, got {v}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn spec_json_overrides_reach_derived_slots_and_progress_tracks_the_run() {
    let s = Scratch::new("spec");
    let a = s.path("a");
    let out = run::run(&small(
        &a,
        &[
            "--finisher-steps",
            "0",
            "--spec-json",
            r#"{"gravity_m_s2": 10.0, "rotation_period_s": 80000, "solar_constant_scale": 1.01}"#,
        ],
    ))
    .unwrap();
    assert_eq!(out["completed"], true, "{out}");
    assert_eq!(out["recipe"]["solar_constant_scale"], 1.01);
    let applied = out["spec_overrides"].as_array().unwrap();
    let targets = |key: &str| -> Vec<String> {
        applied
            .iter()
            .find(|x| x["key"] == key)
            .unwrap_or_else(|| panic!("{key} not applied: {applied:?}"))["targets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect()
    };
    let g = targets("gravity_m_s2");
    for want in [
        "spec.gravity_m_s2",
        "bodies[*].gravity_m_s2",
        "column.gravity_m_s2",
        "hydrology.knickpoint_env.gravity_m_s2",
        "finisher.glacier.gravity_m_s2",
    ] {
        assert!(g.iter().any(|t| t == want), "{want} missing from {g:?}");
    }
    assert!(g.iter().any(|t| t.starts_with("shell")), "{g:?}");
    assert_eq!(
        targets("rotation_period_s"),
        ["bodies[*].rotation_period_s"]
    );
    assert_eq!(
        targets("solar_constant_scale"),
        ["recipe.solar_constant_scale"]
    );

    // The recipe carries the spec and body values (so the run resumes and forks as itself) and
    // the sidecar records the overrides.
    assert_eq!(
        out["recipe"]["spec_overrides"],
        serde_json::json!({ "gravity_m_s2": 10.0, "rotation_period_s": 80000.0 })
    );
    let side: Value =
        serde_json::from_slice(&fs::read(a.join(OVERRIDES_SIDECAR)).unwrap()).unwrap();
    assert_eq!(side["physical"], true);
    assert_eq!(side["resumable"], true);
    assert_eq!(side["overrides"]["gravity_m_s2"], 10.0);
    assert_eq!(
        spec::stored_physical_overrides(&a).unwrap(),
        ["gravity_m_s2", "rotation_period_s"]
    );

    // progress.json ends completed at the final epoch.
    let p = progress(&a);
    assert_eq!(
        (p.status.as_str(), p.stage.as_str()),
        ("completed", "completed")
    );
    assert_eq!((p.epoch, p.total_epochs, p.permille), (2, 2, 1000));
    assert_eq!(p.pid, std::process::id());
    assert_eq!(
        (p.preset.as_str(), p.face_res, p.finisher_steps),
        ("earthlike", 8, 0)
    );
    assert_eq!(p.run_id.as_deref(), out["run_id"].as_str());
    assert!(p.elapsed_s > 0.0 && p.eta_s.is_none(), "{p:?}");
    if cfg!(target_os = "linux") {
        assert!(p.peak_rss_bytes.unwrap() > 1_000_000, "{p:?}");
        assert!(p.rss_bytes.unwrap() <= p.peak_rss_bytes.unwrap());
    }
    assert_eq!(out["progress"]["status"], "completed");
    assert!(!a.join(format!("{PROGRESS_FILE}.tmp")).exists());

    // Typos, out-of-domain values and conflicting flags are refused before anything runs.
    for (doc, needle) in [
        (r#"{"gravity": 9.0}"#, "gravity"),
        (r#"{"eccentricity": 0.97}"#, "eccentricity"),
        (r#"{"co2_ppm": 500}"#, ""),
    ] {
        let store = s.path("bad");
        let mut a2 = small(&store, &["--spec-json", doc]);
        if doc.contains("co2_ppm") {
            // Marslike has no carbon cycle: a CO2 reset would be ignored, so it is an error.
            a2[1] = "marslike".to_string();
        }
        let e = err_of(run::run(&a2));
        assert!(e.contains(needle), "{doc}: {e}");
        assert!(!store.join("manifest.json").exists(), "{doc}: nothing ran");
    }
    let clash = err_of(run::run(&small(
        &s.path("clash"),
        &["--seed", "1", "--spec-json", r#"{"seed": 2}"#],
    )));
    assert!(clash.contains("--seed 1 disagrees"), "{clash}");
    let file = s.path("doc.json");
    fs::write(&file, r#"{"preset": "venuslike"}"#).unwrap();
    let preset_clash = err_of(run::run(&small(
        &s.path("pc"),
        &["--spec-json", file.to_str().unwrap()],
    )));
    assert!(preset_clash.contains("disagrees"), "{preset_clash}");
}

#[test]
fn resume_and_fork_follow_the_checkpointed_recipe_and_its_spec_overrides() {
    let s = Scratch::new("resume");
    // Spec and body overrides travel in the checkpointed recipe: a stopped run resumes
    // bit-identically to an uninterrupted one (D-07) and forks as the same planet.
    let phys_doc = r#"{"radius_m": 6.5e6, "rotation_period_s": 90000}"#;
    let whole = run::run(&small(&s.path("whole"), &["--spec-json", phys_doc])).unwrap();
    assert_eq!(whole["completed"], true, "{whole}");
    let phys = s.path("phys");
    let stopped = run::run(&small(
        &phys,
        &["--stop-after", "1", "--spec-json", phys_doc],
    ))
    .unwrap();
    assert_eq!(stopped["completed"], false);
    assert_eq!(
        stopped["recipe"]["spec_overrides"],
        serde_json::json!({ "radius_m": 6.5e6, "rotation_period_s": 90000.0 })
    );
    let p = progress(&phys);
    assert_eq!((p.status.as_str(), p.epoch), ("stopped", 1));
    // Restating different spec values is refused; restating the stored ones is accepted.
    let other = err_of(run::run(&args(&[
        "--store",
        phys.to_str().unwrap(),
        "--resume",
        "--spec-json",
        r#"{"radius_m": 6.4e6, "rotation_period_s": 90000}"#,
    ])));
    assert!(other.contains("disagree"), "{other}");
    let resumed = run::run(&args(&[
        "--store",
        phys.to_str().unwrap(),
        "--resume",
        "--threads",
        "2",
        "--spec-json",
        phys_doc,
    ]))
    .unwrap();
    assert_eq!(resumed["completed"], true, "{resumed}");
    assert_eq!(resumed["resumed_from"], 1);
    assert_eq!(resumed["run_id"], whole["run_id"]);
    assert_eq!(resumed["planet_id"], whole["planet_id"]);
    let pf = s.path("pf");
    let f = fork::run(&args(&[
        "--from-store",
        phys.to_str().unwrap(),
        "--epoch",
        "1",
        "--store",
        pf.to_str().unwrap(),
        "--seed",
        "43",
        "--threads",
        "2",
    ]))
    .unwrap();
    assert_eq!(
        f["recipe"]["spec_overrides"],
        stopped["recipe"]["spec_overrides"]
    );
    assert_eq!(f["recipe"]["seed"], 43);
    assert_ne!(f["fork_run_id"], whole["run_id"]);
    assert_eq!(progress(&pf).status, "completed");

    // A legacy store (spec overrides recorded by an older CLI, recipe without them) would
    // rebuild the preset planet, so resume and fork refuse it explicitly.
    let legacy = s.path("legacy");
    run::run(&small(&legacy, &["--stop-after", "1"])).unwrap();
    fs::create_dir_all(legacy.join(OVERRIDES_SIDECAR).parent().unwrap()).unwrap();
    fs::write(
        legacy.join(OVERRIDES_SIDECAR),
        r#"{"overrides": {"radius_m": 6.5e6}, "applied": [], "physical": true, "resumable": false}"#,
    )
    .unwrap();
    let e = err_of(run::run(&args(&[
        "--store",
        legacy.to_str().unwrap(),
        "--resume",
    ])));
    assert!(
        e.contains("spec/body overrides (radius_m) before run recipes carried them"),
        "{e}"
    );
    let e = err_of(fork::run(&args(&[
        "--from-store",
        legacy.to_str().unwrap(),
        "--epoch",
        "1",
        "--store",
        s.path("lf").to_str().unwrap(),
    ])));
    assert!(e.contains("before run recipes carried them"), "{e}");

    // Recipe-tier overrides live in the checkpointed recipe: resume continues them.
    let rec = s.path("rec");
    let doc = r#"{"solar_constant_scale": 1.02}"#;
    run::run(&small(&rec, &["--stop-after", "1", "--spec-json", doc])).unwrap();
    let side: Value =
        serde_json::from_slice(&fs::read(rec.join(OVERRIDES_SIDECAR)).unwrap()).unwrap();
    assert_eq!(
        (side["physical"].clone(), side["resumable"].clone()),
        (Value::Bool(false), Value::Bool(true))
    );
    let wrong = err_of(run::run(&args(&[
        "--store",
        rec.to_str().unwrap(),
        "--resume",
        "--spec-json",
        r#"{"solar_constant_scale": 1.5}"#,
    ])));
    assert!(wrong.contains("disagree"), "{wrong}");
    let phys_on_resume = err_of(run::run(&args(&[
        "--store",
        rec.to_str().unwrap(),
        "--resume",
        "--spec-json",
        r#"{"gravity_m_s2": 9.0}"#,
    ])));
    assert!(phys_on_resume.contains("disagree"), "{phys_on_resume}");
    let done = run::run(&args(&[
        "--store",
        rec.to_str().unwrap(),
        "--resume",
        "--threads",
        "2",
        "--spec-json",
        doc,
    ]))
    .unwrap();
    assert_eq!(done["completed"], true);
    assert_eq!(done["resumed_from"], 1);
    let p = progress(&rec);
    assert_eq!(
        (p.status.as_str(), p.start_epoch, p.permille),
        ("completed", 1, 1000)
    );
    assert_eq!(p.epoch, p.total_epochs);

    // Fork through the launcher contract (`--store`) with a solar override.
    let forked = s.path("forked");
    let f = fork::run(&args(&[
        "--from-store",
        rec.to_str().unwrap(),
        "--epoch",
        "1",
        "--store",
        forked.to_str().unwrap(),
        "--solar-constant-scale",
        "1.03",
        "--threads",
        "2",
    ]))
    .unwrap();
    assert_eq!(f["recipe"]["solar_constant_scale"], 1.03);
    assert_eq!(f["overrides"]["solar_constant_scale"], 1.03);
    let fp = progress(&forked);
    assert_eq!(
        (fp.command.as_str(), fp.status.as_str(), fp.start_epoch),
        ("fork", "completed", 1)
    );
    let both = err_of(fork::run(&args(&[
        "--from-store",
        rec.to_str().unwrap(),
        "--epoch",
        "1",
        "--store",
        s.path("x").to_str().unwrap(),
        "--out-store",
        s.path("y").to_str().unwrap(),
    ])));
    assert!(both.contains("not both"), "{both}");
}

#[test]
fn audit_reports_every_section_and_catches_the_ore_kind_mismatch() {
    let s = Scratch::new("audit");
    let store = s.path("planet");
    run::run(&small(&store, &[])).unwrap();
    let Output::Json(r) = audit::run(&args(&[store.to_str().unwrap(), "--json"])).unwrap() else {
        panic!("--json prints JSON");
    };
    for key in audit::SECTIONS {
        assert!(r[key].is_object(), "{key} missing: {r}");
    }
    assert_eq!(r["epoch"], 5);
    assert_eq!(r["area_source"], "carrier.area_m2");

    // Deposits: every alive mineral body is probed through MaterialEvaluator.
    let d = &r["deposits"];
    let mb = &d["mineral_bodies"];
    let ev = &d["evaluator"];
    assert_eq!(ev["mineral_bodies_probed"], mb["alive"]);
    assert_eq!(ev["renderable_ore_kind_id"], "0x00010001");
    assert_eq!(ev["mineral_body_kind_id"], "0x00050001");
    let alive = mb["alive"].as_u64().unwrap();
    let mismatch = ev["kind_mismatch"].as_bool().unwrap();
    let findings: Vec<String> = r["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect();
    if alive > 0 && ev["mineral_body_ore_voxels"] == 0 {
        assert!(mismatch);
        assert!(
            findings
                .iter()
                .any(|f| f.contains("0x00050001") && f.contains("0 ore voxels")),
            "{findings:?}"
        );
    } else {
        assert!(!mismatch);
    }
    let by_kind: u64 = mb["by_deposit_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v["alive"].as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, alive);

    // Erosion: hypsometry covers the planet; the land fraction lies in [0, 1].
    let e = &r["erosion"];
    let hyps: f64 = e["hypsometry_area_fraction"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["area_fraction"].as_f64().unwrap())
        .sum();
    assert!((hyps - 1.0).abs() < 1e-4, "{hyps}");
    let land = e["land_fraction"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&land));
    assert!(e["elevation_m"]["max"].as_f64().unwrap() > e["elevation_m"]["min"].as_f64().unwrap());

    // Strata, water and biomes.
    let st = &r["strata"];
    let cells: u64 = st["stack_depth_histogram"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["cells"].as_u64().unwrap())
        .sum();
    assert_eq!(cells, 384);
    assert!(st["distinct_rock_classes"].as_u64().unwrap() >= 1);
    let ocean = r["water"]["ocean_fraction"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&ocean));
    assert!(
        ((1.0 - ocean) - land).abs() < 1e-4,
        "ocean {ocean} land {land}"
    );
    let b = &r["biomes"];
    let share: f64 = b["classes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["area_fraction"].as_f64().unwrap())
        .sum();
    assert!((share - 1.0).abs() < 1e-4, "{share}");
    assert!(b["classes_present"].as_u64().unwrap() >= 2, "{b}");

    // Text form, section filter, epochs and argument errors.
    let Output::Text(t) = audit::run(&args(&["--store", store.to_str().unwrap()])).unwrap() else {
        panic!("text by default");
    };
    for want in [
        "[deposits]",
        "[erosion]",
        "[strata]",
        "[water]",
        "[biomes]",
        "findings:",
    ] {
        assert!(t.contains(want), "{want} missing:\n{t}");
    }
    let Output::Json(w) = audit::run(&args(&[
        store.to_str().unwrap(),
        "--epoch",
        "1",
        "--section",
        "water,biomes",
        "--json",
    ]))
    .unwrap() else {
        panic!("json");
    };
    assert_eq!(w["epoch"], 1);
    assert!(w["deposits"].is_null() && w["water"].is_object() && w["biomes"].is_object());
    let bad = |a: &[&str]| match audit::run(&args(a)) {
        Ok(_) => panic!("{a:?} accepted"),
        Err(e) => e.to_string(),
    };
    assert!(bad(&[store.to_str().unwrap(), "--section", "lava"]).contains("unknown --section"));
    assert!(bad(&[store.to_str().unwrap(), "--store", "x"]).contains("once"));
    assert!(bad(&[]).contains("missing run directory"));
    bad(&[store.to_str().unwrap(), "--epoch", "99"]);
}
