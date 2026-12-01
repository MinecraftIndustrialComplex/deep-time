// SPDX-License-Identifier: MPL-2.0
//! `v3 bisect`: first divergent `(epoch, stage, field)` of two serialized `StateHashLedger`s.

use super::args::Args;
use super::{CliError, CliResult};
use deeptime_runtime::{StateHashLedger, bisect_first_divergence};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let a = Args::parse(raw, &["--ledger-a", "--ledger-b"], &[])?;
    let (path_a, path_b) = (a.require("--ledger-a")?, a.require("--ledger-b")?);
    let (ledger_a, ledger_b) = (load(path_a.as_ref())?, load(path_b.as_ref())?);
    let divergence = bisect_first_divergence(&ledger_a, &ledger_b);
    Ok(json!({
        "command": "bisect",
        "ledger_a": { "path": path_a, "entries": ledger_a.entries().len() },
        "ledger_b": { "path": path_b, "entries": ledger_b.entries().len() },
        "identical": divergence.is_none(),
        "first_divergence": divergence.map(|d| json!({
            "epoch": d.epoch,
            "stage": d.stage,
            "field": d.field,
        })),
    }))
}

/// Loads a ledger and rebuilds its prefix chain from the entries. A hand-edited or truncated
/// file whose stored chain disagrees would otherwise make the bisection index out of range or
/// report a point that is not a real divergence.
fn load(path: &Path) -> CliResult<StateHashLedger> {
    let bytes = fs::read(path)
        .map_err(|e| CliError::new(format!("cannot read ledger {}: {e}", path.display())))?;
    let ledger: StateHashLedger = serde_json::from_slice(&bytes)
        .map_err(|e| CliError::new(format!("{} is not a StateHashLedger: {e}", path.display())))?;
    let mut rebuilt = StateHashLedger::default();
    for entry in ledger.entries() {
        rebuilt.record(entry.clone());
    }
    if rebuilt != ledger {
        return Err(CliError::new(format!(
            "ledger {} has an invalid prefix chain",
            path.display()
        )));
    }
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deeptime_model::{ContentHash, SimEra, StageDigest};

    fn digest(epoch: u64, stage: &str, tag: &[u8]) -> StageDigest {
        StageDigest {
            epoch,
            era: SimEra::DeepTime,
            stage: stage.into(),
            field_name: format!("{stage}.out"),
            output_hash: ContentHash::of_bytes(tag),
        }
    }

    fn ledger(tags: &[&[u8]]) -> StateHashLedger {
        let mut l = StateHashLedger::default();
        for (i, tag) in tags.iter().enumerate() {
            l.record(digest(
                1 + i as u64 / 2,
                ["tectonics", "erosion"][i % 2],
                tag,
            ));
        }
        l
    }

    fn write(dir: &Path, name: &str, l: &StateHashLedger) -> String {
        let p = dir.join(name);
        fs::write(&p, serde_json::to_vec(l).unwrap()).unwrap();
        p.display().to_string()
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let shm = Path::new("/dev/shm");
        let base = if shm.is_dir() {
            shm.to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let dir = base.join(format!("dt-cli-bisect-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reports_identical_and_first_divergence() {
        let dir = scratch("div");
        let a = write(&dir, "a.json", &ledger(&[b"0", b"1", b"2", b"3"]));
        let same = write(&dir, "same.json", &ledger(&[b"0", b"1", b"2", b"3"]));
        let b = write(&dir, "b.json", &ledger(&[b"0", b"1", b"X", b"3"]));
        let run = |x: &str, y: &str| {
            run(&["--ledger-a".into(), x.into(), "--ledger-b".into(), y.into()]).unwrap()
        };
        let r = run(&a, &same);
        assert_eq!(r["identical"], true);
        assert!(r["first_divergence"].is_null());
        let r = run(&a, &b);
        assert_eq!(r["identical"], false);
        assert_eq!(r["first_divergence"]["epoch"], 2);
        assert_eq!(r["first_divergence"]["stage"], "tectonics");
        assert_eq!(r["first_divergence"]["field"], "tectonics.out");
        // A shorter ledger diverges where it stops.
        let short = write(&dir, "short.json", &ledger(&[b"0", b"1"]));
        let r = run(&a, &short);
        assert_eq!(r["first_divergence"]["epoch"], 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_unreadable_and_tampered_ledgers() {
        let dir = scratch("bad");
        let good = write(&dir, "good.json", &ledger(&[b"0", b"1"]));
        let mut v: Value = serde_json::from_slice(&fs::read(&good).unwrap()).unwrap();
        v["prefixes"][1] = v["prefixes"][0].clone();
        let tampered = dir.join("tampered.json");
        fs::write(&tampered, serde_json::to_vec(&v).unwrap()).unwrap();
        let args =
            |a: &str, b: &str| vec!["--ledger-a".into(), a.into(), "--ledger-b".into(), b.into()];
        let err = run(&args(&good, tampered.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("prefix chain"), "{err}");
        let err = run(&args(&good, dir.join("missing.json").to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("cannot read"), "{err}");
        fs::write(dir.join("junk.json"), b"{}").unwrap();
        assert!(run(&args(&good, dir.join("junk.json").to_str().unwrap())).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
