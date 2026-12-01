// SPDX-License-Identifier: MPL-2.0
//! `v3 audit <store> [--epoch N] [--section ...] [--circ C] [--json]`: the v1 gameplay audit
//! suite (`deposit-audit`, `erosion-audit`, `strata-check`, the water checks and the biome
//! census) ported to the v2 `ReadModel` and `MaterialEvaluator`, as one fast cold read of one
//! snapshot (no simulation).
//!
//! Sections:
//! * `deposits`: anchored records by kind (alive, tombstoned, unborn); mineral bodies by deposit
//!   kind (alive, buried under overburden, eroded, consumed) with tonnage; and whether
//!   `MaterialEvaluator` synthesizes ore voxels for them: every alive deposit's column is
//!   evaluated on a cube cross-net realization, and a deposit kind the evaluator does not render
//!   is reported as an explicit finding.
//! * `erosion`: area-weighted hypsometry (ocean floor and 0/1/2/3/4+ km land bands), elevation
//!   extremes and percentiles, land fraction, sediment and crust budget.
//! * `strata`: surviving stack depth distribution, distinct rock classes, metamorphic share,
//!   neighbour continuity of top units and formations.
//! * `water`: ocean fraction, sea-level datum and eustatic change, lakes (elevated ones apart),
//!   river discharge distribution, ice cover and volume, evaporites.
//! * `biomes`: Koppen-Geiger area shares over the 31 classes, by group and on land.
//!
//! Areas are the published `carrier.area_m2` cell areas when present (exact), else the exact
//! area of each equiangular cubed-sphere cell. `findings` lists objective defects only (for
//! example deposits that cannot render); the audit applies no pass or fail thresholds.

use super::args::Args;
use super::inspect::{evaluator, load_model};
use super::{CliError, CliResult, Output, coupled};
use deeptime_core::v3::export::koppen_from_code;
use deeptime_model::{AnchoredHeader, FieldBuffer, MaterialId, ProjectionKind, ReadModel};
use deeptime_physics::minerals::deposits::MINERAL_BODY_KIND;
use deeptime_studio::v3::api::{anchored_kind, plane_cell};
use deeptime_synth::v3::projection::net_tile_face;
use deeptime_synth::v3::{ANCHORED_KIND_ORE_DEPOSIT, MaterialEvaluator};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::FRAC_PI_4;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Every section, in report order.
pub const SECTIONS: [&str; 5] = ["deposits", "erosion", "strata", "water", "biomes"];
/// Default realization circumference of the ore-synthesis probe (Studio's default `circ`).
const DEFAULT_CIRC: i64 = 65_536;
/// Sections of the probe column (the Orbis radial 191-section column).
const PROBE_SECTIONS: u32 = 191;
/// Hypsometry band edges above the datum (m).
const LAND_BANDS_M: [f64; 4] = [1_000.0, 2_000.0, 3_000.0, 4_000.0];
/// Depth margin (m) around an ore lens scanned for ore voxels.
const ORE_SCAN_MARGIN_M: f64 = 100.0;
/// Discharge thresholds counted in the water section (m^3/s).
const DISCHARGE_STEPS: [f64; 3] = [100.0, 1_000.0, 10_000.0];

pub fn run(raw: &[String]) -> CliResult<Output> {
    let started = Instant::now();
    let (positional, rest) = match raw.first() {
        Some(s) if !s.starts_with("--") => (Some(s.clone()), &raw[1..]),
        _ => (None, raw),
    };
    let a = Args::parse(
        rest,
        &["--store", "--epoch", "--section", "--circ"],
        &["--json"],
    )?;
    let path = match (positional, a.get("--store")) {
        (Some(p), None) => PathBuf::from(p),
        (None, Some(p)) => PathBuf::from(p),
        (Some(_), Some(_)) => {
            return Err(CliError::new(
                "give the run directory once: positionally or with --store",
            ));
        }
        (None, None) => {
            return Err(CliError::new(
                "missing run directory (v3 audit <run-dir> or --store <dir>)",
            ));
        }
    };
    let sections: Vec<&str> = match a.get("--section") {
        None => SECTIONS.to_vec(),
        Some(list) => {
            let mut out = Vec::new();
            for s in list.split(',').map(str::trim) {
                let known = SECTIONS.iter().find(|k| **k == s).ok_or_else(|| {
                    CliError::new(format!(
                        "unknown --section '{s}' (expected {})",
                        SECTIONS.join(", ")
                    ))
                })?;
                if !out.contains(known) {
                    out.push(*known);
                }
            }
            out
        }
    };
    let circ: i64 = a.parse_opt("--circ")?.unwrap_or(DEFAULT_CIRC);
    let epoch: Option<u64> = a.parse_opt("--epoch")?;
    let model = Arc::new(load_model(&path, epoch)?);
    let grid = Grid::new(&model)?;

    let mut report = json!({
        "command": "audit",
        "store": path.display().to_string(),
        "run_id": model.run_id.0.to_hex(),
        "planet_id": model.compute_planet_id().0.to_hex(),
        "preset": model.spec.preset_name,
        "epoch": model.epoch,
        "era": model.era.slug(),
        "sim_time_s": model.sim_time_s,
        "face_res": model.face_res,
        "cells": model.cell_count(),
        "radius_m": model.body_params.radius_m,
        "area_source": grid.area_source,
        "sections": sections,
    });
    let mut findings: Vec<String> = Vec::new();
    for s in &sections {
        let v = match *s {
            "deposits" => deposits(&model, &grid, circ, &mut findings)?,
            "erosion" => erosion(&model, &grid)?,
            "strata" => strata(&model, &grid, &mut findings)?,
            "water" => water(&model, &grid, &path)?,
            "biomes" => biomes(&model, &grid)?,
            _ => unreachable!("sections are validated above"),
        };
        report[*s] = v;
    }
    report["findings"] = json!(findings);
    report["wall_ms"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    if a.flag("--json") {
        Ok(Output::Json(report))
    } else {
        Ok(Output::Text(text_report(&report)))
    }
}

// ---------------------------------------------------------------------------------------------
// Grid geometry and plane access
// ---------------------------------------------------------------------------------------------

struct Grid {
    area_m2: Vec<f64>,
    total_m2: f64,
    area_source: &'static str,
}

/// `F(x, y) = atan(x y / sqrt(1 + x^2 + y^2))`: the solid angle of the gnomonic rectangle
/// `[0, x] x [0, y]` on the unit sphere's tangent plane.
fn gnomonic_f(x: f64, y: f64) -> f64 {
    (x * y / (1.0 + x * x + y * y).sqrt()).atan()
}

/// Exact solid angle of equiangular cell `(i, j)` on an `n x n` face.
fn cell_solid_angle(n: u32, i: u32, j: u32) -> f64 {
    let step = 2.0 * FRAC_PI_4 / f64::from(n);
    let t = |k: u32| (-FRAC_PI_4 + f64::from(k) * step).tan();
    let (x0, x1, y0, y1) = (t(i), t(i + 1), t(j), t(j + 1));
    gnomonic_f(x1, y1) - gnomonic_f(x0, y1) - gnomonic_f(x1, y0) + gnomonic_f(x0, y0)
}

impl Grid {
    fn new(m: &ReadModel) -> CliResult<Self> {
        let cells = m.cell_count();
        if let Some(FieldBuffer::F64(a)) = plane(m, "carrier.area_m2")
            && a.len() == cells
            && a.iter().all(|x| x.is_finite() && *x > 0.0)
        {
            let total = a.iter().sum();
            return Ok(Self {
                area_m2: a.clone(),
                total_m2: total,
                area_source: "carrier.area_m2",
            });
        }
        let n = m.face_res;
        let r2 = m.body_params.radius_m * m.body_params.radius_m;
        let mut area = Vec::with_capacity(cells);
        for _face in 0..6 {
            for j in 0..n {
                for i in 0..n {
                    area.push(r2 * cell_solid_angle(n, i, j));
                }
            }
        }
        let total = area.iter().sum();
        Ok(Self {
            area_m2: area,
            total_m2: total,
            area_source: "equiangular cubed-sphere geometry",
        })
    }

    fn frac(&self, area: f64) -> f64 {
        area / self.total_m2
    }
}

fn plane<'a>(m: &'a ReadModel, name: &str) -> Option<&'a FieldBuffer> {
    let id = m.field_catalog.get_by_name(name).ok()?.id;
    m.fields.get(&id).map(|p| &p.buffer)
}

fn values(m: &ReadModel, name: &str) -> Option<Vec<f64>> {
    let b = plane(m, name)?;
    let n = m.cell_count();
    let v: Vec<f64> = match b {
        FieldBuffer::F32(v) => v.iter().map(|x| f64::from(*x)).collect(),
        FieldBuffer::F64(v) => v.clone(),
        FieldBuffer::U16(v) => v.iter().map(|x| f64::from(*x)).collect(),
        FieldBuffer::U32(v) => v.iter().map(|x| f64::from(*x)).collect(),
    };
    (v.len() == n).then_some(v)
}

fn require(m: &ReadModel, name: &str) -> CliResult<Vec<f64>> {
    values(m, name).ok_or_else(|| {
        CliError::new(format!(
            "snapshot has no dense '{name}' plane of {} cells",
            m.cell_count()
        ))
    })
}

/// Area-weighted quantiles of `(value, area)` pairs (non-finite values skipped).
fn quantiles(mut pairs: Vec<(f64, f64)>, qs: &[f64]) -> Vec<Option<f64>> {
    pairs.retain(|(v, a)| v.is_finite() && *a > 0.0);
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = pairs.iter().map(|p| p.1).sum();
    qs.iter()
        .map(|q| {
            if pairs.is_empty() {
                return None;
            }
            let target = q * total;
            let mut acc = 0.0;
            for (v, a) in &pairs {
                acc += a;
                if acc >= target {
                    return Some(*v);
                }
            }
            pairs.last().map(|p| p.0)
        })
        .collect()
}

fn pct_json(pairs: Vec<(f64, f64)>) -> Value {
    let qs = [0.05, 0.25, 0.5, 0.75, 0.95];
    let v = quantiles(pairs, &qs);
    json!({ "p5": v[0], "p25": v[1], "p50": v[2], "p75": v[3], "p95": v[4] })
}

fn round(x: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    // `+ 0.0` turns the -0.0 of an empty float sum into 0.0.
    (x * k).round() / k + 0.0
}

fn hex_kind(k: u32) -> String {
    format!("0x{k:08x}")
}

// ---------------------------------------------------------------------------------------------
// deposits
// ---------------------------------------------------------------------------------------------

fn status(h: &AnchoredHeader, t: f64) -> &'static str {
    if h.birth_time_s > t {
        "unborn"
    } else if h.death_time_s.is_some_and(|d| d <= t) {
        "tombstoned"
    } else {
        "alive"
    }
}

/// Net block of a planet-frame direction on the cube cross-net (Studio's `locate`).
fn net_block(ev: &MaterialEvaluator, dir: [f64; 3]) -> CliResult<(i64, i64)> {
    let proj = ev.projection();
    let s = proj.face_size();
    let (face, u, v) = proj.dir_to_face_uv(dir);
    let (col, row) = (0..4)
        .flat_map(|c| (0..3).map(move |r| (c, r)))
        .find(|&(c, r)| net_tile_face(c, r) == Some(face))
        .ok_or_else(|| CliError::new(format!("net face {face} has no cross-net tile")))?;
    let local = |t: f64| ((t * s as f64).floor() as i64).clamp(0, s - 1);
    Ok((col * s + local(u), row * s + local(v)))
}

#[derive(Default)]
struct KindTally {
    alive: u64,
    buried: u64,
    eroded: u64,
    consumed: u64,
    unborn: u64,
    original_kg: f64,
    remaining_alive_kg: f64,
    tonnages: Vec<f64>,
}

fn deposits(
    m: &Arc<ReadModel>,
    grid: &Grid,
    circ: i64,
    findings: &mut Vec<String>,
) -> CliResult<Value> {
    let t = m.sim_time_s;
    // Every anchored kind.
    let mut by_kind: BTreeMap<u32, (String, &'static str, [u64; 3])> = BTreeMap::new();
    for h in &m.anchored_headers {
        let e = by_kind.entry(h.kind_id.0).or_insert_with(|| {
            let (name, family) = anchored_kind(h.kind_id);
            (name, family, [0; 3])
        });
        let k = match status(h, t) {
            "alive" => 0,
            "tombstoned" => 1,
            _ => 2,
        };
        e.2[k] += 1;
    }
    let kinds: Vec<Value> = by_kind
        .iter()
        .map(|(id, (name, family, c))| {
            json!({
                "kind_id": hex_kind(*id),
                "kind": name,
                "family": family,
                "alive": c[0],
                "tombstoned": c[1],
                "unborn": c[2],
            })
        })
        .collect();

    // Mineral bodies by deposit kind.
    let mut tally: BTreeMap<String, KindTally> = BTreeMap::new();
    let mut alive_bodies: Vec<&AnchoredHeader> = Vec::new();
    let mut depths: Vec<(f64, f64)> = Vec::new();
    let mut host_missing = 0u64;
    let mut payload_problems = 0u64;
    for h in m
        .anchored_headers
        .iter()
        .filter(|h| h.kind_id == MINERAL_BODY_KIND)
    {
        let Some(p) = m.anchored_payloads.get(&h.stable_id) else {
            payload_problems += 1;
            continue;
        };
        let kind = p
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let original = p
            .get("original_tonnage_kg")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        let eroded = p
            .get("irreversible_eroded_kg")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        if !original.is_finite() || !eroded.is_finite() {
            payload_problems += 1;
        }
        let e = tally.entry(kind).or_default();
        match status(h, t) {
            "alive" => {
                e.alive += 1;
                e.original_kg += original;
                e.remaining_alive_kg += original - eroded;
                e.tonnages.push(original);
                alive_bodies.push(h);
                // Overburden above the host formation at the deposit's cell.
                let cell = plane_cell(m.face_res, h.pos_unit) as usize;
                let host = p.get("host_formation_id").and_then(Value::as_u64);
                let offset = p.get("offset_m").and_then(Value::as_f64).unwrap_or(0.0);
                let thick = p.get("thickness_m").and_then(Value::as_f64).unwrap_or(0.0);
                match (host, m.strata.get(cell)) {
                    (Some(host), Some(stack)) => {
                        let live = stack.truncation_index.min(stack.units.len());
                        let units = &stack.units[..live];
                        match units.iter().position(|u| u.formation_id.0 == host) {
                            Some(k) => {
                                let over: f64 = units[k + 1..]
                                    .iter()
                                    .map(|u| f64::from(u.remaining_thickness_m))
                                    .sum();
                                let host_rem = f64::from(units[k].remaining_thickness_m);
                                let depth = over + (host_rem - offset - thick).max(0.0);
                                if over > 0.0 {
                                    e.buried += 1;
                                }
                                depths.push((depth, 1.0));
                            }
                            None => host_missing += 1,
                        }
                    }
                    _ => host_missing += 1,
                }
            }
            "tombstoned" => {
                if eroded > 0.0 {
                    e.eroded += 1;
                } else {
                    e.consumed += 1;
                }
                e.original_kg += original;
            }
            _ => e.unborn += 1,
        }
    }
    let mineral: Map<String, Value> = tally
        .iter()
        .map(|(k, v)| {
            let q = quantiles(
                v.tonnages.iter().map(|x| (*x, 1.0)).collect(),
                &[0.0, 0.5, 1.0],
            );
            (
                k.clone(),
                json!({
                    "alive": v.alive,
                    "alive_buried": v.buried,
                    "eroded": v.eroded,
                    "consumed": v.consumed,
                    "unborn": v.unborn,
                    "original_tonnage_kg": v.original_kg,
                    "remaining_alive_tonnage_kg": v.remaining_alive_kg,
                    "alive_tonnage_kg": { "min": q[0], "median": q[1], "max": q[2] },
                }),
            )
        })
        .collect();
    let totals = tally.values().fold([0u64; 5], |mut a, v| {
        a[0] += v.alive;
        a[1] += v.buried;
        a[2] += v.eroded;
        a[3] += v.consumed;
        a[4] += v.unborn;
        a
    });

    // Does the evaluator synthesize ore voxels for them?
    let renderable: Vec<&AnchoredHeader> = m
        .anchored_headers
        .iter()
        .filter(|h| h.kind_id == ANCHORED_KIND_ORE_DEPOSIT && status(h, t) == "alive")
        .collect();
    let ev = evaluator(
        m.clone(),
        ProjectionKind::CubeCrossNet,
        circ,
        PROBE_SECTIONS,
    )?;
    let probe = |hs: &[&AnchoredHeader]| -> CliResult<(u64, u64, u64)> {
        let (mut any, mut own, mut voxels) = (0u64, 0u64, 0u64);
        for h in hs {
            let (bx, bz) = net_block(&ev, h.pos_unit)?;
            let col = ev.evaluate_base_column(bx, bz)?;
            if let Some(o) = col.ore {
                any += 1;
                if o.stable_id == h.stable_id {
                    own += 1;
                }
                // Count the voxels the evaluator really fills with ore, walking down from the
                // solid surface through the lens depth window (plus a margin).
                let min_y = ev.projection().vertical().min_y;
                let mut y = col.ocean_floor_y;
                while y >= min_y {
                    let d = col.radial.depth_below_surface_m(f64::from(y) + 0.5);
                    if d > o.bottom_depth_m + ORE_SCAN_MARGIN_M {
                        break;
                    }
                    if d >= o.top_depth_m - ORE_SCAN_MARGIN_M
                        && ev.evaluate_voxel_with_overlay(bx, y, bz, None)?.ore_grade > 0.0
                    {
                        voxels += 1;
                    }
                    y -= 1;
                }
            }
        }
        Ok((any, own, voxels))
    };
    let (mb_any, mb_own, mb_voxels) = probe(&alive_bodies)?;
    let (rc_any, rc_own, rc_voxels) = probe(&renderable)?;
    let kinds_differ = MINERAL_BODY_KIND != ANCHORED_KIND_ORE_DEPOSIT;
    let mismatch = !alive_bodies.is_empty() && mb_voxels == 0 && kinds_differ;
    if !alive_bodies.is_empty() && mb_voxels == 0 && !kinds_differ {
        findings.push(format!(
            "deposits: {} alive mineral bodies produce 0 ore voxels",
            alive_bodies.len()
        ));
    }
    if mismatch {
        findings.push(format!(
            "deposits: {} alive mineral bodies (anchored kind {}) produce 0 ore voxels: \
             MaterialEvaluator synthesizes ore only for anchored kind {} \
             (ANCHORED_KIND_ORE_DEPOSIT), so no coupled-run deposit renders in the world",
            alive_bodies.len(),
            hex_kind(MINERAL_BODY_KIND.0),
            hex_kind(ANCHORED_KIND_ORE_DEPOSIT.0)
        ));
    }
    if host_missing > 0 {
        findings.push(format!(
            "deposits: {host_missing} alive mineral bodies have no surviving host formation in \
             the strata stack of the cell under their anchor (the stack the evaluator reads)"
        ));
    }
    if payload_problems > 0 {
        findings.push(format!(
            "deposits: {payload_problems} mineral bodies lack a payload or finite tonnage"
        ));
    }
    let area_density = if grid.total_m2 > 0.0 {
        totals[0] as f64 / (grid.total_m2 / 1.0e12)
    } else {
        0.0
    };
    Ok(json!({
        "anchored_total": m.anchored_headers.len(),
        "kinds": kinds,
        "mineral_bodies": {
            "kind_id": hex_kind(MINERAL_BODY_KIND.0),
            "alive": totals[0],
            "alive_buried": totals[1],
            "eroded": totals[2],
            "consumed": totals[3],
            "unborn": totals[4],
            "alive_per_million_km2": round(area_density, 3),
            "alive_depth_to_top_m": pct_json(depths),
            "host_formation_missing": host_missing,
            "by_deposit_kind": mineral,
        },
        "evaluator": {
            "projection": "cube_cross_net",
            "circumference_units": circ,
            "sections": PROBE_SECTIONS,
            "renderable_ore_kind_id": hex_kind(ANCHORED_KIND_ORE_DEPOSIT.0),
            "mineral_body_kind_id": hex_kind(MINERAL_BODY_KIND.0),
            "mineral_bodies_probed": alive_bodies.len(),
            "mineral_body_columns_with_ore": mb_any,
            "mineral_body_columns_with_own_ore": mb_own,
            "mineral_body_ore_voxels": mb_voxels,
            "renderable_ore_records": renderable.len(),
            "renderable_columns_with_ore": rc_any,
            "renderable_columns_with_own_ore": rc_own,
            "renderable_ore_voxels": rc_voxels,
            "kind_mismatch": mismatch,
        },
    }))
}

// ---------------------------------------------------------------------------------------------
// erosion
// ---------------------------------------------------------------------------------------------

fn erosion(m: &ReadModel, grid: &Grid) -> CliResult<Value> {
    let elev = require(m, "surface.elevation_m")?;
    let ocean = values(m, "hydrology.ocean_frac");
    let a = &grid.area_m2;
    let land_w: Vec<f64> = (0..elev.len())
        .map(|c| match &ocean {
            Some(o) => a[c] * (1.0 - o[c].clamp(0.0, 1.0)),
            None => {
                if elev[c] > 0.0 {
                    a[c]
                } else {
                    0.0
                }
            }
        })
        .collect();
    let land_area: f64 = land_w.iter().sum();
    let mut bands = [0.0f64; 6];
    for c in 0..elev.len() {
        let e = elev[c];
        let k = if e < 0.0 {
            0
        } else {
            1 + LAND_BANDS_M.iter().filter(|edge| e >= **edge).count()
        };
        bands[k] += a[c];
    }
    let band_names = [
        "below 0 km",
        "0-1 km",
        "1-2 km",
        "2-3 km",
        "3-4 km",
        "4+ km",
    ];
    let hypsometry: Vec<Value> = band_names
        .iter()
        .zip(bands)
        .map(|(n, b)| json!({ "band": n, "area_fraction": round(grid.frac(b), 6) }))
        .collect();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut mean = 0.0;
    for c in 0..elev.len() {
        lo = lo.min(elev[c]);
        hi = hi.max(elev[c]);
        mean += elev[c] * a[c];
    }
    mean /= grid.total_m2;
    let strata_vol: f64 = m
        .strata
        .iter()
        .enumerate()
        .map(|(c, s)| s.total_remaining_thickness_m() * a.get(c).copied().unwrap_or(0.0))
        .sum();
    let sum_plane = |name: &str| values(m, name).map(|v| v.iter().sum::<f64>());
    let moho = values(m, "interior.moho_depth_m");
    let crust_mean = moho
        .as_ref()
        .map(|v| v.iter().zip(a).map(|(x, w)| x * w).sum::<f64>() / grid.total_m2);
    let incision = values(m, "carrier.incised_depth_m");
    Ok(json!({
        "elevation_m": {
            "min": lo,
            "max": hi,
            "mean": mean,
            "relief": hi - lo,
            "percentiles": pct_json(elev.iter().copied().zip(a.iter().copied()).collect()),
            "land_percentiles": pct_json(elev.iter().copied().zip(land_w.iter().copied()).collect()),
        },
        "land_fraction": round(grid.frac(land_area), 6),
        "land_fraction_source": if ocean.is_some() { "hydrology.ocean_frac" } else { "elevation > 0" },
        "hypsometry_area_fraction": hypsometry,
        "budget": {
            "strata_sediment_m3": strata_vol,
            "strata_mean_thickness_m": strata_vol / grid.total_m2,
            "carrier_sediment_m3": sum_plane("carrier.vol_sed_m3"),
            "carrier_felsic_m3": sum_plane("carrier.vol_felsic_m3"),
            "carrier_mafic_m3": sum_plane("carrier.vol_mafic_m3"),
            "mean_crust_thickness_m": crust_mean,
            "mean_incised_depth_m": incision
                .map(|v| v.iter().zip(a).map(|(x, w)| x * w).sum::<f64>() / grid.total_m2),
        },
    }))
}

// ---------------------------------------------------------------------------------------------
// strata
// ---------------------------------------------------------------------------------------------

fn neighbours(n: u32) -> impl Iterator<Item = (usize, usize)> {
    let n = n as usize;
    (0..6).flat_map(move |f| {
        (0..n).flat_map(move |j| {
            (0..n).flat_map(move |i| {
                let c = (f * n + j) * n + i;
                let right = (i + 1 < n).then_some((c, c + 1));
                let up = (j + 1 < n).then_some((c, c + n));
                right.into_iter().chain(up)
            })
        })
    })
}

fn strata(m: &ReadModel, grid: &Grid, findings: &mut Vec<String>) -> CliResult<Value> {
    let cells = m.cell_count();
    if m.strata.len() != cells {
        return Err(CliError::new(format!(
            "strata holds {} stacks for {cells} cells",
            m.strata.len()
        )));
    }
    let edges = [0usize, 1, 2, 3, 4, 5, 10, 20];
    let mut hist = vec![0u64; edges.len()];
    let mut materials: BTreeMap<u16, (u64, f64)> = BTreeMap::new();
    let (mut units_total, mut meta_pt, mut meta_family) = (0u64, 0u64, 0u64);
    let (mut thick_total, mut thick_meta) = (0.0f64, 0.0f64);
    let mut depth_pairs = Vec::with_capacity(cells);
    let mut thick_pairs = Vec::with_capacity(cells);
    let family = |id: MaterialId| -> &str {
        m.material_catalog
            .materials
            .get(id.0 as usize)
            .map_or("unknown", |d| d.family.as_str())
    };
    for (c, s) in m.strata.iter().enumerate() {
        let live = s.truncation_index.min(s.units.len());
        let k = edges.iter().rposition(|e| live >= *e).unwrap_or(0);
        hist[k] += 1;
        depth_pairs.push((live as f64, grid.area_m2[c]));
        thick_pairs.push((s.total_remaining_thickness_m(), grid.area_m2[c]));
        for u in &s.units[..live] {
            let th = f64::from(u.remaining_thickness_m);
            units_total += 1;
            thick_total += th;
            let e = materials.entry(u.material_id.0).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += th * grid.area_m2[c];
            if u.attained_pt.is_some() {
                meta_pt += 1;
            }
            if family(u.material_id) == "metamorphic" {
                meta_family += 1;
                thick_meta += th;
            }
        }
    }
    let labels = ["0", "1", "2", "3", "4", "5-9", "10-19", "20+"];
    let depth_hist: Vec<Value> = labels
        .iter()
        .zip(&hist)
        .map(|(l, n)| json!({ "units": l, "cells": n }))
        .collect();
    let rock_classes: Vec<Value> = materials
        .iter()
        .map(|(id, (n, vol))| {
            let d = m.material_catalog.materials.get(*id as usize);
            json!({
                "material_id": id,
                "key": d.map(|d| d.key.clone()),
                "family": d.map(|d| d.family.clone()),
                "units": n,
                "volume_m3": vol,
            })
        })
        .collect();
    let families: BTreeSet<&str> = materials.keys().map(|id| family(MaterialId(*id))).collect();
    // Continuity between face neighbours.
    let (mut pairs, mut same_top, mut shared_formation) = (0u64, 0u64, 0u64);
    for (a, b) in neighbours(m.face_res) {
        let (sa, sb) = (&m.strata[a], &m.strata[b]);
        pairs += 1;
        if sa.top_material().is_some() && sa.top_material() == sb.top_material() {
            same_top += 1;
        }
        let fa: BTreeSet<u64> = sa.units[..sa.truncation_index.min(sa.units.len())]
            .iter()
            .map(|u| u.formation_id.0)
            .collect();
        if sb.units[..sb.truncation_index.min(sb.units.len())]
            .iter()
            .any(|u| fa.contains(&u.formation_id.0))
        {
            shared_formation += 1;
        }
    }
    let ratio = |x: u64, n: u64| {
        if n == 0 {
            0.0
        } else {
            round(x as f64 / n as f64, 6)
        }
    };
    if pairs > 0 && shared_formation == 0 {
        findings.push(format!(
            "strata: none of {pairs} neighbouring cell pairs share a formation id (formations do \
             not continue laterally between cells)"
        ));
    }
    let rock_surface: BTreeSet<u64> = match plane(m, "surface.rock_id") {
        Some(FieldBuffer::U16(v)) => v.iter().map(|x| u64::from(*x)).collect(),
        _ => BTreeSet::new(),
    };
    Ok(json!({
        "stack_depth_histogram": depth_hist,
        "stack_depth_units": pct_json(depth_pairs),
        "stack_thickness_m": pct_json(thick_pairs),
        "surviving_units": units_total,
        "distinct_rock_classes": materials.len(),
        "distinct_families": families,
        "distinct_surface_rocks": rock_surface.len(),
        "rock_classes": rock_classes,
        "metamorphic": {
            "units_with_attained_pt": meta_pt,
            "units_metamorphic_family": meta_family,
            "share_by_units": ratio(meta_family, units_total),
            "share_by_thickness": if thick_total > 0.0 { round(thick_meta / thick_total, 6) } else { 0.0 },
        },
        "continuity": {
            "neighbour_pairs": pairs,
            "same_top_material": ratio(same_top, pairs),
            "shared_formation": ratio(shared_formation, pairs),
            "scope": "neighbours within a cube face",
        },
    }))
}

// ---------------------------------------------------------------------------------------------
// water
// ---------------------------------------------------------------------------------------------

fn water(m: &ReadModel, grid: &Grid, store: &std::path::Path) -> CliResult<Value> {
    let a = &grid.area_m2;
    let elev = require(m, "surface.elevation_m")?;
    let ocean = values(m, "hydrology.ocean_frac");
    let lake = values(m, "hydrology.lake_depth_m");
    let q = values(m, "hydrology.discharge_m3_s");
    let ice = values(m, "hydrology.ice_thickness_m");
    let evap = values(m, "hydrology.evaporite_m");
    let ocean_of = |c: usize| ocean.as_ref().map_or(0.0, |o| o[c].clamp(0.0, 1.0));
    let ocean_area: f64 = (0..a.len()).map(|c| a[c] * ocean_of(c)).sum();
    let (mut lakes, mut elevated, mut lake_area, mut elevated_area, mut lake_max) =
        (0u64, 0u64, 0.0f64, 0.0f64, 0.0f64);
    if let Some(l) = &lake {
        for c in 0..a.len() {
            if l[c] > 0.0 && ocean_of(c) < 0.5 {
                lakes += 1;
                lake_area += a[c];
                lake_max = lake_max.max(l[c]);
                if elev[c] + l[c] > 0.0 {
                    elevated += 1;
                    elevated_area += a[c];
                }
            }
        }
    }
    let land: Vec<usize> = (0..a.len()).filter(|c| ocean_of(*c) < 0.5).collect();
    let discharge = q.as_ref().map(|q| {
        let pairs: Vec<(f64, f64)> = land.iter().map(|c| (q[*c], 1.0)).collect();
        let v = quantiles(pairs, &[0.5, 0.9, 0.99, 1.0]);
        let mut counts = Map::new();
        for s in DISCHARGE_STEPS {
            counts.insert(
                format!("cells_ge_{s}"),
                json!(land.iter().filter(|c| q[**c] >= s).count()),
            );
        }
        json!({ "land_cells": land.len(), "p50": v[0], "p90": v[1], "p99": v[2], "max": v[3], "counts": counts })
    });
    let ice_json = ice.as_ref().map(|i| {
        let covered: f64 = (0..a.len()).filter(|c| i[*c] > 0.0).map(|c| a[c]).sum();
        let vol: f64 = (0..a.len()).map(|c| a[c] * i[c].max(0.0)).sum();
        let max = i.iter().copied().fold(0.0f64, f64::max);
        json!({ "area_fraction": round(grid.frac(covered), 6), "volume_m3": vol, "max_thickness_m": max })
    });
    let evap_area = evap
        .as_ref()
        .map(|e| grid.frac((0..a.len()).filter(|c| e[*c] > 0.0).map(|c| a[c]).sum()));
    let sea_level = coupled::load_report(store, Some(m.epoch))
        .ok()
        .map(|r| r.report.sea_level_m);
    Ok(json!({
        "ocean_fraction": round(grid.frac(ocean_area), 6),
        "ocean_fraction_source": if ocean.is_some() { "hydrology.ocean_frac" } else { "none (no ocean plane)" },
        "sea_level": {
            "datum": "surface.elevation_m is relative to the preset datum (sea level on ocean worlds)",
            "eustatic_change_m": sea_level,
        },
        "lakes": {
            "cells": lakes,
            "area_km2": lake_area / 1.0e6,
            "elevated_cells": elevated,
            "elevated_area_km2": elevated_area / 1.0e6,
            "max_depth_m": lake_max,
        },
        "discharge_m3_s": discharge,
        "ice": ice_json,
        "evaporite_area_fraction": evap_area.map(|x| round(x, 6)),
    }))
}

// ---------------------------------------------------------------------------------------------
// biomes
// ---------------------------------------------------------------------------------------------

fn biomes(m: &ReadModel, grid: &Grid) -> CliResult<Value> {
    let codes = match plane(m, "climate.koppen_class") {
        Some(FieldBuffer::U16(v)) if v.len() == m.cell_count() => v,
        _ => {
            return Err(CliError::new(
                "snapshot has no dense U16 'climate.koppen_class' plane",
            ));
        }
    };
    let mut by_class: BTreeMap<String, (u16, char, f64)> = BTreeMap::new();
    for (c, code) in codes.iter().enumerate() {
        let k = koppen_from_code(*code)?;
        let e = by_class
            .entry(format!("{k:?}"))
            .or_insert((*code, k.group(), 0.0));
        e.2 += grid.area_m2[c];
    }
    let land_total: f64 = by_class
        .values()
        .filter(|(_, g, _)| *g != 'O')
        .map(|v| v.2)
        .sum();
    let mut groups: BTreeMap<String, f64> = BTreeMap::new();
    let classes: Vec<Value> = by_class
        .iter()
        .map(|(name, (code, g, area))| {
            *groups.entry(g.to_string()).or_insert(0.0) += *area;
            json!({
                "class": name,
                "code": code,
                "group": g.to_string(),
                "area_fraction": round(grid.frac(*area), 6),
                "land_fraction": if *g == 'O' || land_total <= 0.0 { Value::Null } else { json!(round(area / land_total, 6)) },
            })
        })
        .collect();
    let group_json: Map<String, Value> = groups
        .into_iter()
        .map(|(g, a)| (g, json!(round(grid.frac(a), 6))))
        .collect();
    let land_classes = by_class.values().filter(|(_, g, _)| *g != 'O').count();
    Ok(json!({
        "classes_present": by_class.len(),
        "land_classes_present": land_classes,
        "class_count": 31,
        "groups_area_fraction": group_json,
        "classes": classes,
    }))
}

// ---------------------------------------------------------------------------------------------
// text form
// ---------------------------------------------------------------------------------------------

fn fmt_num(v: &Value) -> String {
    match v {
        Value::Null => "-".to_string(),
        Value::Number(n) => match n.as_f64().map(|x| x + 0.0) {
            Some(x) if x.fract() == 0.0 && x.abs() < 1e15 => format!("{x:.0}"),
            Some(x) if x.abs() >= 1e6 || (x != 0.0 && x.abs() < 1e-3) => format!("{x:.3e}"),
            Some(x) => format!("{x:.3}"),
            None => n.to_string(),
        },
        other => other.to_string(),
    }
}

fn text_report(r: &Value) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Deep Time audit: {} epoch {} ({}), preset {}, N={} ({} cells), radius {} km",
        r["store"].as_str().unwrap_or("?"),
        r["epoch"],
        r["era"].as_str().unwrap_or("?"),
        r["preset"].as_str().unwrap_or("?"),
        r["face_res"],
        r["cells"],
        fmt_num(&json!(r["radius_m"].as_f64().unwrap_or(0.0) / 1000.0)),
    );
    if let Some(d) = r.get("deposits") {
        let mb = &d["mineral_bodies"];
        let ev = &d["evaluator"];
        let _ = writeln!(s, "\n[deposits] {} anchored records", d["anchored_total"]);
        for k in d["kinds"].as_array().into_iter().flatten() {
            let _ = writeln!(
                s,
                "  {:<22} {:<9} alive {:>4}  tombstoned {:>4}  unborn {:>3}",
                k["kind"].as_str().unwrap_or("?"),
                k["family"].as_str().unwrap_or("?"),
                k["alive"],
                k["tombstoned"],
                k["unborn"]
            );
        }
        let _ = writeln!(
            s,
            "  mineral bodies: alive {} (buried {}), eroded {}, consumed {}",
            mb["alive"], mb["alive_buried"], mb["eroded"], mb["consumed"]
        );
        if let Some(by) = mb["by_deposit_kind"].as_object() {
            for (k, v) in by {
                let _ = writeln!(
                    s,
                    "    {:<20} alive {:>3}  eroded {:>3}  consumed {:>3}  alive tonnage {} kg",
                    k,
                    v["alive"],
                    v["eroded"],
                    v["consumed"],
                    fmt_num(&v["remaining_alive_tonnage_kg"])
                );
            }
        }
        let _ = writeln!(
            s,
            "  evaluator: {} mineral bodies probed -> {} columns with their ore ({} ore voxels); {} renderable {} records",
            ev["mineral_bodies_probed"],
            ev["mineral_body_columns_with_own_ore"],
            ev["mineral_body_ore_voxels"],
            ev["renderable_ore_records"],
            ev["renderable_ore_kind_id"].as_str().unwrap_or("?"),
        );
    }
    if let Some(e) = r.get("erosion") {
        let el = &e["elevation_m"];
        let _ = writeln!(
            s,
            "\n[erosion] elevation min {} m, max {} m, mean {} m; land fraction {}",
            fmt_num(&el["min"]),
            fmt_num(&el["max"]),
            fmt_num(&el["mean"]),
            fmt_num(&e["land_fraction"])
        );
        let p = &el["percentiles"];
        let _ = writeln!(
            s,
            "  percentiles p5 {} p25 {} p50 {} p75 {} p95 {} m",
            fmt_num(&p["p5"]),
            fmt_num(&p["p25"]),
            fmt_num(&p["p50"]),
            fmt_num(&p["p75"]),
            fmt_num(&p["p95"])
        );
        if let Some(h) = e["hypsometry_area_fraction"].as_array() {
            let parts: Vec<String> = h
                .iter()
                .map(|b| {
                    format!(
                        "{} {}",
                        b["band"].as_str().unwrap_or("?"),
                        fmt_num(&b["area_fraction"])
                    )
                })
                .collect();
            let _ = writeln!(s, "  hypsometry: {}", parts.join(", "));
        }
        let b = &e["budget"];
        let _ = writeln!(
            s,
            "  budget: strata sediment {} m3 (mean {} m), carrier sed {} / felsic {} / mafic {} m3, mean crust {} m",
            fmt_num(&b["strata_sediment_m3"]),
            fmt_num(&b["strata_mean_thickness_m"]),
            fmt_num(&b["carrier_sediment_m3"]),
            fmt_num(&b["carrier_felsic_m3"]),
            fmt_num(&b["carrier_mafic_m3"]),
            fmt_num(&b["mean_crust_thickness_m"])
        );
    }
    if let Some(t) = r.get("strata") {
        let _ = writeln!(
            s,
            "\n[strata] {} surviving units, {} rock classes, metamorphic share {} (units) {} (thickness)",
            t["surviving_units"],
            t["distinct_rock_classes"],
            fmt_num(&t["metamorphic"]["share_by_units"]),
            fmt_num(&t["metamorphic"]["share_by_thickness"])
        );
        if let Some(h) = t["stack_depth_histogram"].as_array() {
            let parts: Vec<String> = h
                .iter()
                .map(|b| format!("{}:{}", b["units"].as_str().unwrap_or("?"), b["cells"]))
                .collect();
            let _ = writeln!(
                s,
                "  stack depth histogram (units:cells): {}",
                parts.join(" ")
            );
        }
        let _ = writeln!(
            s,
            "  continuity: same top material {}, shared formation {} over {} neighbour pairs",
            fmt_num(&t["continuity"]["same_top_material"]),
            fmt_num(&t["continuity"]["shared_formation"]),
            t["continuity"]["neighbour_pairs"]
        );
    }
    if let Some(w) = r.get("water") {
        let l = &w["lakes"];
        let _ = writeln!(
            s,
            "\n[water] ocean fraction {}, eustatic change {} m",
            fmt_num(&w["ocean_fraction"]),
            fmt_num(&w["sea_level"]["eustatic_change_m"])
        );
        let _ = writeln!(
            s,
            "  lakes: {} cells ({} km2), elevated {} cells, max depth {} m",
            l["cells"],
            fmt_num(&l["area_km2"]),
            l["elevated_cells"],
            fmt_num(&l["max_depth_m"])
        );
        let q = &w["discharge_m3_s"];
        if !q.is_null() {
            let _ = writeln!(
                s,
                "  discharge on land: p50 {} p90 {} p99 {} max {} m3/s",
                fmt_num(&q["p50"]),
                fmt_num(&q["p90"]),
                fmt_num(&q["p99"]),
                fmt_num(&q["max"])
            );
        }
        let i = &w["ice"];
        if !i.is_null() {
            let _ = writeln!(
                s,
                "  ice: area fraction {}, volume {} m3, max {} m",
                fmt_num(&i["area_fraction"]),
                fmt_num(&i["volume_m3"]),
                fmt_num(&i["max_thickness_m"])
            );
        }
    }
    if let Some(b) = r.get("biomes") {
        let _ = writeln!(
            s,
            "\n[biomes] {} of 31 Koppen classes present ({} on land)",
            b["classes_present"], b["land_classes_present"]
        );
        for c in b["classes"].as_array().into_iter().flatten() {
            let _ = writeln!(
                s,
                "  {:<6} group {}  area {}  land {}",
                c["class"].as_str().unwrap_or("?"),
                c["group"].as_str().unwrap_or("?"),
                fmt_num(&c["area_fraction"]),
                fmt_num(&c["land_fraction"])
            );
        }
    }
    let findings = r["findings"].as_array().cloned().unwrap_or_default();
    let _ = writeln!(s, "\nfindings: {}", findings.len());
    for f in findings {
        let _ = writeln!(s, "  - {}", f.as_str().unwrap_or("?"));
    }
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equiangular_cell_solid_angles_tile_the_sphere() {
        for n in [1u32, 2, 8, 16] {
            let mut total = 0.0;
            for j in 0..n {
                for i in 0..n {
                    total += cell_solid_angle(n, i, j);
                }
            }
            let sphere = 4.0 * std::f64::consts::PI;
            assert!(
                (6.0 * total - sphere).abs() < 1e-9,
                "n {n}: {}",
                6.0 * total
            );
        }
    }

    #[test]
    fn area_weighted_quantiles() {
        let q = quantiles(vec![(1.0, 1.0), (2.0, 1.0), (3.0, 2.0)], &[0.25, 0.5, 1.0]);
        assert_eq!(q, vec![Some(1.0), Some(2.0), Some(3.0)]);
        assert_eq!(quantiles(vec![], &[0.5]), vec![None]);
    }
}
