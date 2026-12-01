// SPDX-License-Identifier: MPL-2.0
//! `deeptime-cli v3 ...`: store-mediated v3 subcommands.
//!
//! * `fixture-run`: builds or resumes the two-age walking-skeleton run store. It honors the
//!   `--store <dir>` convention of `deeptime_studio::v3::ChildRunLauncher`.
//! * `inspect`: opens a container cold (no simulation) and probes an exact column.
//! * `pack-client`: exports a slim Orbis `PlanetClient` bundle.
//! * `bisect`: first divergent `(epoch, stage, field)` of two `StateHashLedger` files.
//! * `bench`: per-stage wall time, allocation and RSS ledger (M0b Gate #7), optionally with
//!   real GPU SPD solves (`--compute gpu`, needs `--features gpu`, M7).
//! * `run`: a coupled V3 planet run (`deeptime_core::v3::CoupledEngine`), fresh or `--resume`d.
//! * `fork`: an independent lineage branch from a checkpoint of a coupled run.
//! * `scorecard`: cold `EarthScorecard` and provenance of a coupled run store (no simulation).
//! * `serve`: starts the loopback-first Studio v3 HTTP server over a `runs_root` directory (D-10).
//! * `experiment`: deterministic multi-run experiment manifest schema, runner, and A/B diff report.
//! * `select-seed`: external offline D-02 Natural Wonders seed-selection wrapper.
//! * `audit`: cold gameplay audit of one snapshot (deposits, erosion, strata, water, biomes).
//!
//! Every subcommand prints one JSON document to stdout and exits 0. A failure prints
//! `{"error": "..."}` (with optional `"details"`) to stderr and exits 2. Nothing is retried or
//! defaulted silently.

pub mod alloc;
mod args;
mod audit;
mod bench;
mod bisect;
mod coupled;
mod experiment;
mod fixture;
mod fork;
mod inspect;
mod pack;
mod progress;
mod run;
mod scorecard;
mod select_seed;
mod serve;
mod spec_json;
#[cfg(test)]
mod tests;

use deeptime_format::v3::ContainerProfile;
use deeptime_model::{DeepTimeError, PlanetId};
use serde_json::Value;
use std::fmt;
use std::fs;
use std::path::Path;

/// Exit status of a failed subcommand (usage errors and runtime failures alike).
const EXIT_FAILURE: i32 = 2;

#[derive(Debug)]
pub struct CliError {
    message: String,
    details: Option<Value>,
}

impl CliError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            details: None,
        }
    }

    pub fn with_details(msg: impl Into<String>, details: Value) -> Self {
        Self {
            message: msg.into(),
            details: Some(details),
        }
    }

    /// Adds `key` to the details object (creating it).
    pub fn with_extra(mut self, key: &str, value: Value) -> Self {
        let mut details = match self.details.take() {
            Some(Value::Object(m)) => m,
            Some(other) => {
                let mut m = serde_json::Map::new();
                m.insert("details".to_string(), other);
                m
            }
            None => serde_json::Map::new(),
        };
        details.insert(key.to_string(), value);
        self.details = Some(Value::Object(details));
        self
    }

    fn to_json(&self) -> Value {
        match &self.details {
            Some(details) => serde_json::json!({
                "error": self.message,
                "details": details,
            }),
            None => serde_json::json!({ "error": self.message }),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<DeepTimeError> for CliError {
    fn from(e: DeepTimeError) -> Self {
        Self::new(e.to_string())
    }
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        Self::new(format!("I/O error: {e}"))
    }
}

impl From<serde_json::Error> for CliError {
    fn from(e: serde_json::Error) -> Self {
        Self::new(format!("JSON error: {e}"))
    }
}

pub type CliResult<T> = Result<T, CliError>;

const USAGE: &str = "\
Deep Time v3 subcommands:
  deeptime-cli v3 fixture-run --store <dir> [--stop-after <1|2>] [--resume]
  deeptime-cli v3 inspect     --store <dir> [--epoch <u64>] [--bx <i64> --bz <i64> --proj cross_net|strip|cyl --circ <i64> [--sections 80|191]]
  deeptime-cli v3 pack-client --store <dir> --out <dir>
  deeptime-cli v3 bisect      --ledger-a <path.json> --ledger-b <path.json>
  deeptime-cli v3 bench       [--face-res 16] [--json] [--compute cpu|gpu] [--gpu-adapter high-performance|low-power|software]
  deeptime-cli v3 run         --preset <earthlike|marslike|venuslike|europa_ice|aether_fantasy> --store <dir> [--seed 42] [--face-res 16] [--duration-myr 50] [--dt-myr 5] [--finisher-steps 3] [--threads <n>] [--stop-after <epoch>] [--spec-json <file|{json}>]
  deeptime-cli v3 run         --store <dir> --resume [--stop-after <epoch>] [--threads <n>]
  deeptime-cli v3 fork        --from-store <dir> --epoch <u64> --out-store|--store <dir> [--seed <u64>] [--co2-ppm <f64>] [--duration-myr <f64>] [--solar-constant-scale <f64>] [--threads <n>]
  deeptime-cli v3 audit       --store <dir> [--epoch <u64>] [--section deposits|erosion|strata|water|biomes[,...]] [--circ 65536] [--json]
  deeptime-cli v3 scorecard   --store <dir> [--epoch <u64>]
  deeptime-cli v3 serve       --runs-root <dir> [--bind 127.0.0.1] [--port 8643] [--max-cache-mb 512] [--tile-cache-mb 64] [--log-dir <dir>] [--read-only] [--allow-non-loopback] [--once-check]
  deeptime-cli v3 experiment  --manifest <file.json> [--out-dir <dir>]
  deeptime-cli v3 select-seed --require <wonder_class>[,...] --seed-start <u64> --max-seeds <usize> --out-store <dir> [--runner fixture-wonders|coupled-preset] [--profile planet|run] [--preset <name> [--face-res 16] [--duration-myr 50]]";

/// Runs one v3 subcommand and returns the process exit code.
pub fn run(args: &[String]) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return EXIT_FAILURE;
    };
    let result = match cmd.as_str() {
        "fixture-run" => fixture::run(rest).map(Output::Json),
        "inspect" => inspect::run(rest).map(Output::Json),
        "pack-client" => pack::run(rest).map(Output::Json),
        "bisect" => bisect::run(rest).map(Output::Json),
        "bench" => bench::run(rest),
        "run" => run::run(rest).map(Output::Json),
        "fork" => fork::run(rest).map(Output::Json),
        "scorecard" => scorecard::run(rest).map(Output::Json),
        "serve" => serve::run(rest),
        "experiment" => experiment::run(rest).map(Output::Json),
        "select-seed" => select_seed::run(rest).map(Output::Json),
        "audit" => audit::run(rest),
        other => Err(CliError::new(format!(
            "unknown v3 subcommand '{other}'\n{USAGE}"
        ))),
    };
    match result {
        Ok(Output::Json(value)) => print_json(&value),
        Ok(Output::Text(text)) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{}", e.to_json());
            EXIT_FAILURE
        }
    }
}

enum Output {
    Json(Value),
    Text(String),
}

fn print_json(value: &Value) -> i32 {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{}", serde_json::json!({ "error": e.to_string() }));
            EXIT_FAILURE
        }
    }
}

/// Serializes through text so every number takes exactly the form the library's own `Serialize`
/// output has. `Value::from(f32)` widens to `f64` and would print `0.8500000238418579` where
/// Studio's response prints `0.85`. A macro rather than a function because the CLI does not
/// depend on `serde` directly (it cannot name the `Serialize` bound).
macro_rules! to_json {
    ($value:expr) => {
        serde_json::from_slice::<serde_json::Value>(&serde_json::to_vec($value)?)?
    };
}
pub(crate) use to_json;

/// The fields of `manifest.json` the CLI needs before choosing how to load a container.
pub(crate) struct ManifestPeek {
    pub profile: ContainerProfile,
    pub planet_id: PlanetId,
}

pub(crate) fn peek_manifest(store: &Path) -> CliResult<ManifestPeek> {
    let path = store.join("manifest.json");
    let bytes = fs::read(&path)
        .map_err(|e| CliError::new(format!("cannot read {}: {e}", path.display())))?;
    let v: Value = serde_json::from_slice(&bytes)?;
    let field = |name: &str| {
        v.get(name)
            .ok_or_else(|| CliError::new(format!("{} has no '{name}'", path.display())))
    };
    let profile: ContainerProfile = serde_json::from_value(field("profile")?.clone())?;
    let planet_id: PlanetId = serde_json::from_value(field("planet_id")?.clone())?;
    Ok(ManifestPeek { profile, planet_id })
}
