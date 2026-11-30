// SPDX-License-Identifier: MPL-2.0
//! Data-driven mineral systems engine (McCuaig et al. 2010; Skirrow et al. 2019) using public-domain
//! USGS grade-tonnage distributions (`data/earthlike/deposits.json`) + causal EventLog provenance
//! and spatial SiteRegistry generation.

use crate::climate::ClimateState;
use crate::lithosphere::LithosphereState;
use crate::mesh::{CubedSphere, dot3};
use crate::planet::{LithologyCatalog, PlanetSpec};
use crate::rng::Rng;
use crate::surface::SurfaceState;
use deeptime_format::{EventKind, EventLog, GeoSite, SiteKind, SiteRegistry};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
struct RawDepositFile {
    deposits: Vec<RawDepositDef>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawDepositDef {
    id: String,
    #[serde(default)]
    sizing: Option<RawSizing>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawSizing {
    #[serde(default)]
    tonnage_mt: Option<RawQuantiles>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawQuantiles {
    p50: f32,
}

/// Evaluates mineral systems from the final planetary history and populates `SiteRegistry` and `EventLog`.
pub fn populate_mineral_systems(
    mesh: &CubedSphere,
    spec: &PlanetSpec,
    lith: &LithosphereState,
    surface: &SurfaceState,
    climate: &ClimateState,
    catalog: &LithologyCatalog,
    rng: &mut Rng,
    events: &mut EventLog,
    sites: &mut SiteRegistry,
) {
    // Load median USGS tonnages from embedded `data/earthlike/deposits.json`
    let raw_json = include_str!("../../../data/earthlike/deposits.json");
    let parsed: RawDepositFile =
        serde_json::from_str(raw_json).expect("embedded earthlike deposits.json must parse");

    let median_mt = |key: &str, fallback: f32| -> f32 {
        parsed
            .deposits
            .iter()
            .find(|d| d.id.ends_with(key))
            .and_then(|d| d.sizing.as_ref())
            .and_then(|s| s.tonnage_mt.as_ref())
            .map(|q| q.p50)
            .unwrap_or(fallback)
    };

    let n = mesh.cell_count;
    let mut candidates: Vec<(usize, &str, f32, f32, f32, SiteKind)> = Vec::new();

    for i in 0..n {
        let elev = surface.elevation_m[i];
        if elev < -150.0 && spec.water_inventory_m > 10.0 {
            continue;
        }
        let rock_id = surface.surface_rock_id[i];
        let rock = catalog.get(rock_id);
        let hf = lith.h_felsic_m[i];
        let hs = lith.h_sed_m[i];
        let age = lith.crust_age_myr[i];

        // 1. Porphyry Cu-Mo-Au: active/recent calc-alkaline subduction arc + thick felsic crust
        if lith.volcanic_flux[i] > 0.35 && hf > 24_000.0 && elev > 300.0 {
            let score = lith.volcanic_flux[i] * (hf / 45_000.0);
            if score > 0.45 {
                candidates.push((
                    i,
                    "porphyry_cu_mo_au",
                    score,
                    median_mt("porphyry_cu_mo_au", 280.0),
                    0.52,
                    SiteKind::Deposit,
                ));
            }
        }

        // 2. Banded Iron Formation (BIF Fe): ancient cratonic keel + old basement (>900 Myr)
        if lith.h_keel_m[i] > 45_000.0 && age > 900.0 {
            let score = (lith.h_keel_m[i] / 80_000.0) * (age / 1200.0);
            if score > 0.75 {
                candidates.push((
                    i,
                    "bif_fe",
                    score,
                    median_mt("bif_fe", 170.0),
                    54.0,
                    SiteKind::Deposit,
                ));
            }
        }

        // 3. Coal Seam Field: humid lowland sedimentary basin with coal facies
        if (rock.id == "coal" || (hs > 1200.0 && climate.precip_m_yr[i] > 1.2 && elev < 500.0))
            && climate.phase.has_liquid_water()
        {
            let score = (hs / 2500.0) * climate.precip_m_yr[i];
            if score > 0.85 {
                candidates.push((
                    i,
                    "coal_seam",
                    score,
                    median_mt("coal_seam", 12000.0),
                    82.0,
                    SiteKind::Deposit,
                ));
            }
        }

        // 4. Petroleum Trap: deep marine/foreland sedimentary basin (>2.5 km burial)
        if hs > 2600.0 && elev > -200.0 && elev < 900.0 && climate.phase.has_liquid_water() {
            let score = (hs / 4000.0).min(2.0);
            if score > 0.70 {
                candidates.push((
                    i,
                    "petroleum_trap",
                    score,
                    median_mt("petroleum_trap", 120.0),
                    35.0,
                    SiteKind::Deposit,
                ));
            }
        }

        // 5. MVT / SEDEX Zn-Pb: carbonate/shale foreland margin next to orogen
        if (rock.id == "limestone" || rock.id == "shale" || rock.id == "sandstone")
            && hs > 1500.0
            && lith.strain_rate_per_myr[i] > 0.005
        {
            let score = (hs / 3000.0) * (1.0 + lith.strain_rate_per_myr[i] * 25.0);
            if score > 0.80 {
                candidates.push((
                    i,
                    "mvt_zn_pb",
                    score,
                    median_mt("mvt_zn_pb", 14.0),
                    6.5,
                    SiteKind::Deposit,
                ));
            }
        }

        // 6. Placer Au: high-discharge river draining an eroding orogen
        if surface.discharge_m3_s[i] > 2500.0
            && surface.erosion_m_myr[i] < 20.0
            && elev > 10.0
            && elev < 700.0
        {
            let score = (surface.discharge_m3_s[i].ln() / 12.0) * (hf / 35_000.0);
            if score > 0.55 {
                candidates.push((
                    i,
                    "placer_au",
                    score,
                    median_mt("placer_au", 18.0),
                    1.8,
                    SiteKind::Deposit,
                ));
            }
        }

        // 7. Impact Ni-Cu-PGE (Sudbury-type): large cratering anomaly
        if surface.crater_density[i] > 0.65 {
            candidates.push((
                i,
                "impact_ni_cu_pge",
                surface.crater_density[i],
                median_mt("impact_ni_cu_pge", 140.0),
                2.1,
                SiteKind::Deposit,
            ));
        }

        // 8. Coupled Fantasy Mineral Nodes (e.g. Aether Crystal Veins)
        for (fi, fspec) in spec.fantasy_fields.iter().enumerate() {
            let v = lith.fantasy_fields[fi][i];
            if v > 0.18 {
                candidates.push((
                    i,
                    fspec.id.as_str(),
                    v * 8.0,
                    50.0,
                    v * 100.0,
                    SiteKind::FantasyNode,
                ));
            }
        }
    }

    // Sort by prospectivity score descending and thin spatially (Poisson-disk on sphere)
    candidates.sort_by(|a, b| b.2.total_cmp(&a.2));
    let min_sep_rad = 0.085; // ~540 km minimum spacing per class on Earth
    let mut placed_by_class: Vec<(String, [f64; 3])> = Vec::new();
    let max_sites = 96;

    for (cell, class_id, score, base_mt, base_grade, kind) in candidates {
        if sites.sites().len() >= max_sites {
            break;
        }
        let dir = mesh.pos[cell];
        let too_close = placed_by_class
            .iter()
            .any(|(cid, p)| cid == class_id && dot3(*p, dir).clamp(-1.0, 1.0).acos() < min_sep_rad);
        if too_close {
            continue;
        }
        placed_by_class.push((class_id.to_string(), dir));

        let log_jitter = (rng.normal_f64() * 0.45).exp() as f32;
        let tonnage = (base_mt * log_jitter * score.clamp(0.5, 2.0)).max(1.0);
        let grade = (base_grade * rng.range_f64(0.7, 1.4) as f32).max(0.05);
        let host_rock = catalog.get(surface.surface_rock_id[cell]).id.clone();

        let ev_id = events.push(
            spec.duration_myr * rng.range_f64(0.15, 0.95),
            EventKind::Mineralization,
            dir,
            25.0,
            score,
            format!("{class_id} formed in {host_rock} ({tonnage:.1} Mt)"),
        );

        sites.add(GeoSite {
            id: 0,
            kind,
            class_id: class_id.to_string(),
            name: format!(
                "{} #{}",
                class_id.replace('_', " "),
                sites.sites().len() + 1
            ),
            dir,
            elevation_m: surface.elevation_m[cell],
            depth_m: rng.range_f64(40.0, 420.0) as f32,
            radius_km: (6.0 + tonnage.ln().max(1.0) * 2.5),
            tonnage_mt: tonnage,
            grade,
            formed_myr: spec.duration_myr * 0.5,
            host_rock,
            cause_event_ids: vec![ev_id],
        });
    }
}
