// SPDX-License-Identifier: MPL-2.0
//! `v3 select-seed`: external offline Natural Wonders seed-selection wrapper (Decisions D-02, D-04).
//!
//! Strictly external to the simulator: the simulation itself never steers physics or guarantees
//! wonders. When a user explicitly invokes `select-seed` with required wonder classes and an
//! explicit `--max-seeds` budget, this wrapper deterministically evaluates candidate seeds
//! `seed_start .. seed_start + max_seeds`, inspects each candidate's `ReadModel` exclusively
//! through `deeptime_physics::minerals::WonderRegistry::from_read_model`, writes the first
//! matching container to `--out-store` along with an explicit `d02_selection.json` provenance
//! sidecar so it can never contaminate scientific emergence ensembles, and exits with code 2 and
//! a JSON error if no seed satisfies all required classes within `--max-seeds`.
//!
//! Two candidate runners exist. The default `fixture-wonders` runner is a fast deterministic
//! specimen with seed-sampled landform observations. `--preset <name>` (or `--runner
//! coupled-preset` with `--preset`) screens real coupled planets: each candidate seed runs
//! `deeptime_core::v3::CoupledEngine` to completion with exactly the recipe `v3 run --preset
//! <name> --seed <seed> --face-res <N> --duration-myr <D>` would use, so the selected planet is
//! reproducible from the printed `replay_command`. A candidate whose run fails stops the search
//! with that error (never skipped silently).

use super::args::Args;
use super::coupled::{self, RecipeFlags};
use super::{CliError, CliResult, to_json};
use deeptime_core::v3::{CoupledEngine, PresetKind, RunRecipe};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{
    AnchoredHeader, AnchoredKindId, CausalEvent, ContentHash, NoopObserver, ReadModel, RunId,
    SimEra, StableId,
};
use deeptime_physics::minerals::views::{
    LandformMetrics, LandformObservation, WonderKind, WonderRegistry,
};
use deeptime_synth::v3::math::{splitmix64, unit3};
use deeptime_synth::v3::two_age_specimen;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const POLICY_TAG: &str = "d02_external_offline_seed_selection";
const ENSEMBLE_WARNING: &str = "Selected offline via Decision D-02 wonder criteria; \
    exclude from unbiased physical emergence frequency ensembles.";
/// Anchored record kind for landform/wonder observations (aligned with `deeptime-core::v3`).
const KIND_WONDER: AnchoredKindId = AnchoredKindId(104);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CandidateRunner {
    /// Deterministic cubed-sphere specimen paired with seed-sampled physical `LandformMetrics`
    /// observations evaluated through `WonderRegistry::from_read_model`.
    FixtureWonders,
    /// Full coupled V3 engine run per candidate seed (`--preset`).
    CoupledPreset,
}

impl CandidateRunner {
    fn parse(raw: &str) -> CliResult<Self> {
        match raw {
            "fixture-wonders" | "fixture_wonders" => Ok(Self::FixtureWonders),
            "coupled-preset" | "coupled_preset" => Ok(Self::CoupledPreset),
            other => Err(CliError::new(format!(
                "unknown --runner '{other}' (expected fixture-wonders or coupled-preset)"
            ))),
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::FixtureWonders => "fixture-wonders",
            Self::CoupledPreset => "coupled-preset",
        }
    }
}

const ALL_WONDER_SLUGS: [&str; 12] = [
    "grand_canyon",
    "niagara_waterfall",
    "tepui",
    "tower_karst",
    "granite_monolith",
    "sandstone_pillars",
    "columnar_basalt",
    "fjord",
    "scablands",
    "coral_atoll",
    "salt_flat",
    "travertine_terrace",
];

fn parse_wonder_kind(token: &str) -> CliResult<WonderKind> {
    let norm = token.trim().to_ascii_lowercase().replace('-', "_");
    match norm.as_str() {
        "grand_canyon" | "grandcanyon" => Ok(WonderKind::GrandCanyon),
        "niagara_waterfall" | "niagarawaterfall" | "waterfall" => Ok(WonderKind::NiagaraWaterfall),
        "tepui" => Ok(WonderKind::Tepui),
        "tower_karst" | "towerkarst" => Ok(WonderKind::TowerKarst),
        "granite_monolith" | "granitemonolith" => Ok(WonderKind::GraniteMonolith),
        "sandstone_pillars" | "sandstonepillars" => Ok(WonderKind::SandstonePillars),
        "columnar_basalt" | "columnarbasalt" => Ok(WonderKind::ColumnarBasalt),
        "fjord" => Ok(WonderKind::Fjord),
        "scablands" => Ok(WonderKind::Scablands),
        "coral_atoll" | "coralatoll" => Ok(WonderKind::CoralAtoll),
        "salt_flat" | "saltflat" | "salar" => Ok(WonderKind::SaltFlat),
        "travertine_terrace" | "travertineterrace" => Ok(WonderKind::TravertineTerrace),
        _ => Err(CliError::new(format!(
            "unknown wonder class '{token}' (expected one of: {})",
            ALL_WONDER_SLUGS.join(", ")
        ))),
    }
}

fn wonder_slug(kind: WonderKind) -> &'static str {
    match kind {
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
    }
}

fn parse_required_classes(raw: &str) -> CliResult<Vec<WonderKind>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "--require must be a non-empty comma-separated list of wonder classes",
            ));
        }
        let kind = parse_wonder_kind(trimmed)?;
        let slug = wonder_slug(kind);
        if seen.insert(slug) {
            out.push(kind);
        }
    }
    if out.is_empty() {
        return Err(CliError::new(
            "--require must specify at least one wonder class",
        ));
    }
    out.sort_by_key(|k| wonder_slug(*k));
    Ok(out)
}

fn parse_profile(raw: Option<&str>) -> CliResult<ContainerProfile> {
    match raw.unwrap_or("planet") {
        "planet" => Ok(ContainerProfile::Planet),
        "run" => Ok(ContainerProfile::Run),
        other => Err(CliError::new(format!(
            "invalid --profile '{other}' (expected planet or run)"
        ))),
    }
}

pub fn run(raw: &[String]) -> CliResult<Value> {
    let started = Instant::now();
    let a = Args::parse(
        raw,
        &[
            "--require",
            "--seed-start",
            "--max-seeds",
            "--out-store",
            "--runner",
            "--profile",
            "--preset",
            "--face-res",
            "--duration-myr",
        ],
        &[],
    )?;

    let required = parse_required_classes(a.require("--require")?)?;
    let seed_start: u64 = a.parse_req("--seed-start")?;
    let max_seeds: usize = a.parse_req("--max-seeds")?;
    if max_seeds == 0 {
        return Err(CliError::new("--max-seeds must be >= 1"));
    }
    let last_offset =
        u64::try_from(max_seeds - 1).map_err(|_| CliError::new("--max-seeds exceeds u64 range"))?;
    let seed_end_inclusive = seed_start.checked_add(last_offset).ok_or_else(|| {
        CliError::new(format!(
            "seed range {seed_start}..+{max_seeds} overflows u64"
        ))
    })?;
    let out_store = PathBuf::from(a.require("--out-store")?);
    let preset = a.get("--preset").map(PresetKind::from_name).transpose()?;
    let runner = match (
        a.get("--runner").map(CandidateRunner::parse).transpose()?,
        preset,
    ) {
        (Some(CandidateRunner::FixtureWonders), Some(_)) => {
            return Err(CliError::new(
                "--preset screens coupled planets and conflicts with --runner fixture-wonders",
            ));
        }
        (Some(CandidateRunner::CoupledPreset), None) => {
            return Err(CliError::new(
                "--runner coupled-preset requires --preset <earthlike|marslike|venuslike|\
                 europa_ice|aether_fantasy>",
            ));
        }
        (_, Some(_)) => CandidateRunner::CoupledPreset,
        (r, None) => r.unwrap_or(CandidateRunner::FixtureWonders),
    };
    let coupled_flags = RecipeFlags {
        face_res: a.parse_opt("--face-res")?,
        duration_myr: a.parse_opt("--duration-myr")?,
        ..RecipeFlags::default()
    };
    if preset.is_none()
        && (coupled_flags.face_res.is_some() || coupled_flags.duration_myr.is_some())
    {
        return Err(CliError::new(
            "--face-res and --duration-myr apply only to coupled screening (--preset)",
        ));
    }
    let profile = parse_profile(a.get("--profile"))?;
    if out_store.join("manifest.json").try_exists()? {
        return Err(CliError::new(format!(
            "{} already contains a container; pass a fresh --out-store path",
            out_store.display()
        )));
    }

    let required_slugs: Vec<&'static str> = required.iter().map(|k| wonder_slug(*k)).collect();
    let mut observed_union: BTreeSet<&'static str> = BTreeSet::new();

    for offset in 0..max_seeds {
        let seed = seed_start + offset as u64;
        let (model, recipe) = match preset {
            Some(p) => {
                let (m, r) = coupled_candidate(p, &coupled_flags, seed)?;
                (m, Some(r))
            }
            None => (build_seeded_wonder_candidate(seed)?, None),
        };
        let registry = WonderRegistry::from_read_model(&model)?;
        let present: BTreeSet<&'static str> = registry
            .wonders
            .iter()
            .map(|w| wonder_slug(w.kind))
            .collect();
        observed_union.extend(present.iter().copied());

        if required_slugs.iter().all(|req| present.contains(req)) {
            let store = ContainerStore::create(&out_store)?;
            let planet_id = store.save_read_model(profile, &model)?;
            let seeds_evaluated = offset + 1;
            let wall_ms = started.elapsed().as_secs_f64() * 1000.0;

            let matched_wonders: Vec<Value> = registry
                .wonders
                .iter()
                .filter(|w| required_slugs.contains(&wonder_slug(w.kind)))
                .map(|w| {
                    json!({
                        "class": wonder_slug(w.kind),
                        "stable_id": format!("{:016x}", w.stable_id.0),
                        "anchor_id": format!("{:016x}", w.anchor_id.0),
                        "pos_unit": w.pos_unit,
                        "footprint_radius_m": w.footprint_radius_m,
                        "causal_event_count": w.causal_events.len(),
                    })
                })
                .collect();
            let all_wonder_classes: Vec<&'static str> = present.into_iter().collect();

            let replay_command = recipe.as_ref().map(|r| {
                format!(
                    "deeptime-cli v3 run --preset {} --seed {} --face-res {} --duration-myr {} \
                     --store <dir>",
                    r.preset.name(),
                    r.seed,
                    r.face_res,
                    r.duration_myr
                )
            });
            let recipe_json = match &recipe {
                Some(r) => to_json!(r),
                None => Value::Null,
            };
            let selection_policy = json!({
                "policy": POLICY_TAG,
                "runner": runner.slug(),
                "preset": preset.map(PresetKind::name),
                "recipe": recipe_json,
                "replay_command": replay_command,
                "required_classes": required_slugs,
                "seed_start": seed_start,
                "max_seeds": max_seeds,
                "seeds_evaluated": seeds_evaluated,
                "selected_seed": seed,
                "planet_id": planet_id.0.to_hex(),
                "scientific_ensemble_warning": ENSEMBLE_WARNING,
            });
            let metadata_path = out_store.join("d02_selection.json");
            let metadata_tmp = out_store.join("d02_selection.json.tmp");
            fs::write(&metadata_tmp, serde_json::to_vec_pretty(&selection_policy)?)?;
            fs::rename(&metadata_tmp, &metadata_path)?;

            return Ok(json!({
                "command": "select-seed",
                "runner": runner.slug(),
                "preset": preset.map(PresetKind::name),
                "recipe": recipe_json,
                "replay_command": replay_command,
                "profile": to_json!(&profile),
                "out_store": out_store.display().to_string(),
                "selection_metadata_path": metadata_path.display().to_string(),
                "selected_seed": seed,
                "seeds_evaluated": seeds_evaluated,
                "seed_start": seed_start,
                "max_seeds": max_seeds,
                "run_id": model.run_id.0.to_hex(),
                "planet_id": planet_id.0.to_hex(),
                "epoch": model.epoch,
                "required_classes": required_slugs,
                "all_wonder_classes": all_wonder_classes,
                "matched_wonders": matched_wonders,
                "selection_policy": selection_policy,
                "wall_ms": wall_ms,
            }));
        }
    }

    let observed_vec: Vec<&'static str> = observed_union.into_iter().collect();
    Err(CliError::with_details(
        format!(
            "no seed in {seed_start}..={seed_end_inclusive} (budget {max_seeds}) satisfied \
             required wonder classes [{}]",
            required_slugs.join(", ")
        ),
        json!({
            "policy": POLICY_TAG,
            "runner": runner.slug(),
            "preset": preset.map(PresetKind::name),
            "seed_start": seed_start,
            "seed_end_inclusive": seed_end_inclusive,
            "max_seeds": max_seeds,
            "seeds_evaluated": max_seeds,
            "required_classes": required_slugs,
            "observed_classes_union": observed_vec,
        }),
    ))
}

/// Runs one coupled candidate planet to completion (storeless) and returns its final model.
fn coupled_candidate(
    preset: PresetKind,
    flags: &RecipeFlags,
    seed: u64,
) -> CliResult<(ReadModel, RunRecipe)> {
    let recipe = RecipeFlags {
        seed: Some(seed),
        ..flags.clone()
    }
    .recipe(preset)?;
    let fail = |e: deeptime_model::DeepTimeError| {
        let mut err = coupled::engine_error(e);
        err.message = format!("candidate seed {seed} ({}): {}", preset.name(), err.message);
        err
    };
    let mut engine = CoupledEngine::new(
        recipe.clone(),
        coupled::executor(None)?,
        Arc::new(NoopObserver),
        None,
    )
    .map_err(fail)?;
    let driven = coupled::drive(&mut engine, None).map_err(fail)?;
    let model = driven.final_model.ok_or_else(|| {
        CliError::new(format!(
            "candidate seed {seed} completed without a final read model"
        ))
    })?;
    Ok((model, recipe))
}

/// Pure deterministic mapping `seed -> ReadModel` with physical `LandformObservation` records
/// across all 12 physical processes. Individual observations sample both sub-threshold and
/// qualifying physical values from `seed` so `WonderRegistry::from_read_model` classifies natural
/// emergence with zero steering.
fn build_seeded_wonder_candidate(seed: u64) -> CliResult<ReadModel> {
    let mut model = two_age_specimen(1)?;
    let run_tag = format!("deeptime:v3:candidate:fixture-wonders:seed:{seed}");
    model.run_id = RunId(ContentHash::of_bytes(run_tag.as_bytes()));
    let sim_time_s = model.sim_time_s;

    for process_idx in 0u64..12 {
        let h0 = splitmix64(seed ^ process_idx.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let h1 = splitmix64(h0 ^ 0xBF58_476D_1CE4_E5B9);
        let h2 = splitmix64(h1 ^ 0x94D0_49BB_1331_11EB);
        let u_a = unit_f64(h0);
        let u_b = unit_f64(h1);
        let pos = sample_unit_sphere(h1, h2);
        let tangent = tangent_east(pos);

        // Each physical process samples realistic measurements straddling its physical
        // classification threshold in `deeptime_physics::minerals::LandformMetrics::classify`.
        let (event_kind, footprint_m, metrics) = match process_idx {
            0 => (
                "hydrology.canyon_incised",
                25_000.0,
                LandformMetrics::LayeredRiverIncision {
                    depth_m: 200.0 + 1_300.0 * u_a,
                    discharge_m3_s: 20.0 + 220.0 * u_b,
                },
            ),
            1 => (
                "hydrology.waterfall_formed",
                8_000.0,
                LandformMetrics::CaprockKnickpoint {
                    drop_m: 8.0 + 42.0 * u_a,
                    discharge_m3_s: 20.0 + 220.0 * u_b,
                },
            ),
            2 => {
                let relief = 100.0 + 380.0 * u_a;
                let width = relief * (0.4 + 1.2 * u_b);
                (
                    "hydrology.tepui_isolated",
                    18_000.0,
                    LandformMetrics::ResistantPlateau {
                        relief_m: relief,
                        summit_width_m: width,
                    },
                )
            }
            3 => {
                let width = 15.0 + 30.0 * u_b;
                let height = 10.0 + 50.0 * u_a;
                (
                    "landforms.karst_tower",
                    12_000.0,
                    LandformMetrics::CarbonateDissolution {
                        tower_height_m: height,
                        tower_width_m: width,
                    },
                )
            }
            4 => (
                "landforms.granite_exhumed",
                10_000.0,
                LandformMetrics::GraniteExhumation {
                    exposed_height_m: 30.0 + 130.0 * u_a,
                    exposed_area_m2: 2_000.0 + 20_000.0 * u_b,
                },
            ),
            5 => {
                let width = 10.0 + 18.0 * u_b;
                let height = 12.0 + 48.0 * u_a;
                (
                    "landforms.sandstone_pillars",
                    9_000.0,
                    LandformMetrics::JointedSandstoneErosion {
                        pillar_height_m: height,
                        pillar_width_m: width,
                    },
                )
            }
            6 => {
                let spacing = 0.5 + 1.2 * u_b;
                let height = 1.0 + 6.0 * u_a;
                (
                    "landforms.basalt_columns",
                    7_000.0,
                    LandformMetrics::BasaltCooling {
                        column_height_m: height,
                        column_spacing_m: spacing,
                    },
                )
            }
            7 => (
                "hydrology.fjord_drowned",
                35_000.0,
                LandformMetrics::DrownedGlacialTrough {
                    water_depth_m: 15.0 + 85.0 * u_a,
                    trough_length_m: 300.0 + 1_800.0 * u_b,
                },
            ),
            8 => (
                "hydrology.megaflood",
                45_000.0,
                LandformMetrics::OutburstScour {
                    scoured_area_m2: 2.0e5 + 2.0e6 * u_a,
                    peak_discharge_m3_s: 2.0e4 + 2.0e5 * u_b,
                },
            ),
            9 => (
                "landforms.coral_atoll",
                14_000.0,
                LandformMetrics::AnnularReefGrowth {
                    lagoon_depth_m: 0.3 + 2.2 * u_a,
                    reef_ring_fraction: 0.25 + 0.74 * u_b,
                },
            ),
            10 => (
                "hydrology.salt_flat_precipitated",
                30_000.0,
                LandformMetrics::PlayaEvaporation {
                    salt_area_m2: 2.0e5 + 2.0e6 * u_a,
                    salt_thickness_m: 0.002 + 0.025 * u_b,
                },
            ),
            _ => (
                "hydrology.travertine_terrace",
                5_000.0,
                LandformMetrics::SpringCarbonateGrowth {
                    terrace_area_m2: 20.0 + 200.0 * u_a,
                    rim_height_m: 0.01 + 0.10 * u_b,
                },
            ),
        };

        let event_id = StableId::derive_u64("candidate:wonder_event", seed, 1, process_idx);
        let anchor_id = StableId::derive_u64("candidate:wonder_anchor", seed, 1, process_idx);
        let carrier_id = StableId::derive_u64("candidate:carrier", seed, 1, process_idx);
        let obs = LandformObservation {
            formation_event: event_id,
            metrics,
        };

        model.events.push(CausalEvent {
            stable_id: event_id,
            kind: event_kind.to_string(),
            era: SimEra::DeepTime,
            epoch: model.epoch,
            sim_time_s: sim_time_s - (12 - process_idx) as f64 * 1.0e12,
            pos_unit: Some(pos),
            causes: Vec::new(),
            payload: json!({ "seed": seed, "process_index": process_idx }),
        });
        model.anchored_headers.push(AnchoredHeader {
            stable_id: anchor_id,
            kind_id: KIND_WONDER,
            pos_unit: pos,
            tangent_east: tangent,
            birth_time_s: sim_time_s - (12 - process_idx) as f64 * 1.0e12,
            death_time_s: None,
            footprint_radius_m: footprint_m,
            host_carrier_id: carrier_id,
            era: SimEra::DeepTime,
        });
        model.anchored_payloads.insert(
            anchor_id,
            json!({
                "landform_observation": obs,
            }),
        );
    }

    Ok(model)
}

fn unit_f64(bits: u64) -> f64 {
    (bits >> 11) as f64 / (1u64 << 53) as f64
}

fn sample_unit_sphere(h1: u64, h2: u64) -> [f64; 3] {
    let z = -1.0 + 2.0 * unit_f64(h1);
    let r = (1.0 - z * z).max(0.0).sqrt();
    let phi = std::f64::consts::TAU * unit_f64(h2);
    unit3([r * phi.cos(), z, r * phi.sin()])
}

fn tangent_east(pos: [f64; 3]) -> [f64; 3] {
    let raw = [pos[2], 0.0, -pos[0]];
    if raw[0] * raw[0] + raw[2] * raw[2] > 1e-12 {
        unit3(raw)
    } else {
        [1.0, 0.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wonder_classes_and_rejects_unknown() {
        let list = parse_required_classes("Fjord, scablands, grand_canyon, fjord").unwrap();
        assert_eq!(
            list,
            vec![
                WonderKind::Fjord,
                WonderKind::GrandCanyon,
                WonderKind::Scablands
            ]
        );
        assert!(parse_required_classes("").is_err());
        assert!(parse_required_classes("atlantis").is_err());
    }

    #[test]
    fn candidate_builder_is_deterministic_and_classifies_via_wonder_registry() {
        let m1 = build_seeded_wonder_candidate(42).unwrap();
        let m2 = build_seeded_wonder_candidate(42).unwrap();
        assert_eq!(m1.compute_planet_id(), m2.compute_planet_id());
        let w1 = WonderRegistry::from_read_model(&m1).unwrap();
        let w2 = WonderRegistry::from_read_model(&m2).unwrap();
        assert_eq!(w1, w2);

        // Across 64 seeds every one of the 12 WonderKind classes emerges naturally at least once.
        let mut union = BTreeSet::new();
        for seed in 0..64 {
            let m = build_seeded_wonder_candidate(seed).unwrap();
            let reg = WonderRegistry::from_read_model(&m).unwrap();
            for w in reg.wonders {
                union.insert(wonder_slug(w.kind));
            }
        }
        assert_eq!(union.len(), ALL_WONDER_SLUGS.len());
    }
}
