// SPDX-License-Identifier: MPL-2.0
//! `v3 pack-client`: export a slim Orbis `PlanetClient` bundle from a run or planet container.

use super::args::Args;
use super::inspect::{evaluator, load_model};
use super::{CliError, CliResult, peek_manifest};
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{ContentHash, FieldId, ProjectionKind, ReadModel};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Field names the v3 evaluator and the live baseline read. `surface.elevation_m` is required;
/// the others are shipped when the planet publishes them.
const REQUIRED_FIELD: &str = "surface.elevation_m";
const OPTIONAL_FIELDS: [&str; 2] = ["surface.rock_id", "climate.mean_temp_k"];

/// Realization used for the post-export parity check (Orbis Mega, 64k blocks around).
const PARITY_CIRC: i64 = 65_536;
const PARITY_SECTIONS: u32 = 80;

pub fn run(raw: &[String]) -> CliResult<Value> {
    let a = Args::parse(raw, &["--store", "--out"], &[])?;
    let store_path = PathBuf::from(a.require("--store")?);
    let out_path = PathBuf::from(a.require("--out")?);

    let manifest = peek_manifest(&store_path)?;
    if !matches!(
        manifest.profile,
        ContainerProfile::Run | ContainerProfile::Planet
    ) {
        return Err(CliError::new(format!(
            "pack-client needs a run or planet container, this one is {:?}",
            manifest.profile
        )));
    }
    let source = Arc::new(load_model(&store_path, None)?);
    let source_id = source.compute_planet_id();
    let (field_ids, field_names) = synth_fields(&source)?;

    let client_store = ContainerStore::create(&out_path)?;
    let client_id = client_store.export_planet_client(&source, &field_ids)?;

    // Verify both pins from a fresh handle: the recorded source and the projection.
    let reopened = ContainerStore::open(&out_path)?;
    if reopened.source_planet_id()? != Some(source_id) {
        return Err(CliError::new(
            "exported client records the wrong source_planet_id",
        ));
    }
    let client = Arc::new(reopened.load_planet_client(source_id, client_id)?);
    if client.compute_planet_id() != client_id {
        return Err(CliError::new(
            "loaded client does not hash to its client_planet_id",
        ));
    }
    let parity = column_parity(&source, &client)?;

    let manifest_bytes = fs::read(out_path.join("manifest.json"))?;
    let client_bytes = dir_size(&out_path)?;
    let source_bytes = dir_size(&store_path)?;
    Ok(json!({
        "command": "pack-client",
        "source_planet_id": source_id.0.to_hex(),
        "client_planet_id": client_id.0.to_hex(),
        "source_epoch": source.epoch,
        "out_path": out_path.display().to_string(),
        "client_size_bytes": client_bytes,
        "source_store_size_bytes": source_bytes,
        "manifest_sha256": ContentHash::of_bytes(&manifest_bytes).to_hex(),
        "field_count": client.fields.len(),
        "source_field_count": source.fields.len(),
        "synth_fields": field_names,
        "column_parity": parity,
    }))
}

fn synth_fields(model: &ReadModel) -> CliResult<(Vec<FieldId>, Vec<String>)> {
    let mut names = vec![REQUIRED_FIELD.to_string()];
    for name in OPTIONAL_FIELDS {
        if let Ok(desc) = model.field_catalog.get_by_name(name)
            && model.fields.contains_key(&desc.id)
        {
            names.push(name.to_string());
        }
    }
    for channel in &model.spec.extension_channels {
        if !names.contains(&channel.field_name) {
            names.push(channel.field_name.clone());
        }
    }
    let mut ids = Vec::with_capacity(names.len());
    for name in &names {
        let id = model.field_catalog.get_by_name(name)?.id;
        if !model.fields.contains_key(&id) {
            return Err(CliError::new(format!(
                "source planet does not publish required field '{name}'"
            )));
        }
        ids.push(id);
    }
    Ok((ids, names))
}

/// The client must synthesize the same column as the full planet. Compares the ore-site block
/// of the 64k cube cross-net realization (the centre of the +Z tile).
fn column_parity(source: &Arc<ReadModel>, client: &Arc<ReadModel>) -> CliResult<Value> {
    let s = PARITY_CIRC / 4;
    let (bx, bz) = (s / 2, s + s / 2);
    let full = evaluator(
        source.clone(),
        ProjectionKind::CubeCrossNet,
        PARITY_CIRC,
        PARITY_SECTIONS,
    )?
    .evaluate_base_column(bx, bz)?;
    let slim = evaluator(
        client.clone(),
        ProjectionKind::CubeCrossNet,
        PARITY_CIRC,
        PARITY_SECTIONS,
    )?
    .evaluate_base_column(bx, bz)?;
    if full != slim {
        return Err(CliError::new(format!(
            "client column differs from the full planet at block ({bx}, {bz})"
        )));
    }
    Ok(json!({
        "checked": true,
        "bx": bx,
        "bz": bz,
        "surface_y": full.surface_y,
    }))
}

fn dir_size(path: &Path) -> CliResult<u64> {
    let mut total = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total += if meta.is_dir() {
            dir_size(&entry.path())?
        } else {
            meta.len()
        };
    }
    Ok(total)
}
