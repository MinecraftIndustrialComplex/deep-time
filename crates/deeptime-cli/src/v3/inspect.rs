// SPDX-License-Identifier: MPL-2.0
//! `v3 inspect`: open a container cold and probe an exact column. No simulation runs: the
//! container is decoded and `MaterialEvaluator` reads it, exactly as Studio and Orbis do.

use super::args::Args;
use super::{CliError, CliResult, peek_manifest, to_json};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{ProjectionKind, ReadModel, Realization, VerticalBudget};
use deeptime_synth::v3::{BaseColumnSample, MaterialEvaluator, VoxelKind, WorldProjection};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Studio's documented default for an omitted `sections` (the radial 191-section column).
const DEFAULT_SECTIONS: u32 = 191;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let a = Args::parse(
        raw,
        &[
            "--store",
            "--epoch",
            "--bx",
            "--bz",
            "--proj",
            "--circ",
            "--sections",
        ],
        &[],
    )?;
    let path = PathBuf::from(a.require("--store")?);
    let epoch: Option<u64> = a.parse_opt("--epoch")?;
    let model = Arc::new(load_model(&path, epoch)?);
    let manifest = peek_manifest(&path)?;
    let store = ContainerStore::open(&path)?;

    let mut out = json!({
        "command": "inspect",
        "store_path": path.display().to_string(),
        "profile": to_json!(&manifest.profile),
        "run_id": model.run_id.0.to_hex(),
        "planet_id": model.compute_planet_id().0.to_hex(),
        "epoch": model.epoch,
        "era": model.era.slug(),
        "sim_time_s": model.sim_time_s,
        "face_res": model.face_res,
        "catalog_digest": model.catalog_digest().0.to_hex(),
        "field_count": model.fields.len(),
        "anchored_count": model.anchored_headers.len(),
        "source_planet_id": store.source_planet_id()?.map(|id| id.0.to_hex()),
    });

    let probe_flags = ["--bx", "--bz", "--proj", "--circ", "--sections"];
    if probe_flags.iter().any(|f| a.get(f).is_some()) {
        let bx: i64 = a.parse_req("--bx")?;
        let bz: i64 = a.parse_req("--bz")?;
        let proj = parse_projection(a.require("--proj")?)?;
        let circ: i64 = a.parse_req("--circ")?;
        let sections: u32 = a.parse_opt("--sections")?.unwrap_or(DEFAULT_SECTIONS);
        let ev = evaluator(model.clone(), proj, circ, sections)?;
        let base = ev.evaluate_base_column(bx, bz)?;
        let view = ev.view();
        let vb = *ev.projection().vertical();
        out["realization"] = json!({
            "projection": to_json!(&proj),
            "circumference_units": circ,
            "sections": sections,
            "min_y": vb.min_y,
            "max_y": vb.max_y,
            "sea_level_y": vb.sea_level_y,
        });
        out["view"] = json!({
            "planet_id": view.planet_id.0.to_hex(),
            "realization_id": view.realization_id.0.to_hex(),
            "catalog_digest": view.catalog_digest.0.to_hex(),
            "base_epoch": view.base_epoch,
            "overlay_epoch": view.overlay_epoch,
        });
        out["bx"] = json!(bx);
        out["bz"] = json!(bz);
        out["column"] = column_json(&base)?;
        out["interior"] = to_json!(&base.interior);
    }
    Ok(out)
}

/// Opens `path` and loads the snapshot its profile calls for. `epoch` selects a retained
/// historical run epoch and is an error for any other profile (a snapshot has exactly one).
pub(super) fn load_model(path: &Path, epoch: Option<u64>) -> CliResult<ReadModel> {
    let manifest = peek_manifest(path)?;
    let store = ContainerStore::open(path)?;
    match (manifest.profile, epoch) {
        (ContainerProfile::Run, Some(e)) => Ok(store.load_read_model(e)?),
        (ContainerProfile::Run, None) => Ok(store.load_read_model(ContainerProfile::Run)?),
        (profile, Some(_)) => Err(CliError::new(format!(
            "--epoch applies to the run profile only; this container is {profile:?}"
        ))),
        (ContainerProfile::PlanetClient, None) => {
            let source = store
                .source_planet_id()?
                .ok_or_else(|| CliError::new("planet-client container has no source_planet_id"))?;
            let projection = manifest.planet_id;
            Ok(store.load_planet_client(source, projection)?)
        }
        (profile, None) => Ok(store.load_read_model(profile)?),
    }
}

pub(super) fn parse_projection(s: &str) -> CliResult<ProjectionKind> {
    match s {
        "cross_net" | "cube" | "cube_cross_net" => Ok(ProjectionKind::CubeCrossNet),
        "strip" | "equatorial_strip" => Ok(ProjectionKind::EquatorialStrip),
        "cyl" | "cylindrical" => Ok(ProjectionKind::Cylindrical),
        other => Err(CliError::new(format!(
            "unknown projection '{other}' (expected cross_net, strip or cyl)"
        ))),
    }
}

pub(super) fn vertical_for(sections: u32) -> CliResult<VerticalBudget> {
    match sections {
        80 => Ok(VerticalBudget::tall_80()),
        191 => Ok(VerticalBudget::orbis_radial_191()),
        other => Err(CliError::new(format!(
            "unsupported sections={other} (expected 80 or 191)"
        ))),
    }
}

/// Builds the evaluator Studio builds for the same `(proj, circ, sections)`.
pub(super) fn evaluator(
    model: Arc<ReadModel>,
    proj: ProjectionKind,
    circ: i64,
    sections: u32,
) -> CliResult<MaterialEvaluator> {
    let mut realization = Realization::orbis_mega(circ);
    realization.projection = proj;
    realization.vertical = vertical_for(sections)?;
    let projection = WorldProjection::new(realization, model.body_params.radius_m)?;
    Ok(MaterialEvaluator::new(model, projection)?)
}

/// Keys shared with Studio's `ColumnDto` carry the same values and spelling, so a test (or a
/// person) can diff the two responses directly.
fn column_json(base: &BaseColumnSample) -> CliResult<Value> {
    let fluid = match base.fluid {
        None => Value::Null,
        Some(VoxelKind::Water) => json!("water"),
        Some(VoxelKind::Ice) => json!("ice"),
        Some(other) => {
            return Err(CliError::new(format!("unexpected column fluid {other:?}")));
        }
    };
    let ore = match base.ore {
        None => Value::Null,
        Some(o) => json!({
            "stable_id": format!("{:016x}", o.stable_id.0),
            "grade": to_json!(&o.grade),
            "top_depth_m": o.top_depth_m,
            "bottom_depth_m": o.bottom_depth_m,
            "material_id": o.material.map(|m| m.0),
        }),
    };
    let contact = match base.contact {
        None => Value::Null,
        Some(c) => json!({
            "stable_id": format!("{:016x}", c.stable_id.0),
            "material_id": c.material.0,
            "top_depth_m": c.top_depth_m,
        }),
    };
    Ok(json!({
        "dir_unit": base.dir_unit,
        "cell": base.cell,
        "elevation_m": base.elevation_m,
        "surface_y": base.surface_y,
        "ocean_floor_y": base.ocean_floor_y,
        "surface_material_id": base.surface_material.0,
        "moho_y": base.moho_y,
        "cmb_y": base.cmb_y,
        "icb_y": base.icb_y,
        "fluid": fluid,
        "surface_temp_k": to_json!(&base.surface_temp_k),
        "dip_offset_m": base.dip_offset_m,
        "ore": ore,
        "contact": contact,
        "extension_heat_flux_w_m2": base.extension_heat_flux_w_m2,
        "extension_density_offset_kg_m3": base.extension_density_offset_kg_m3,
    }))
}
