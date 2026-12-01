// SPDX-License-Identifier: MPL-2.0
//! Small worlds: a cube face 512 blocks wide on an Earth-sized planet, where one block spans
//! about 19.5 km across but 38 m up. Every horizontal feature is squeezed 500 times harder than
//! its relief, so anything that turns on within a macro cell (an ice sheet at the shore, a lake
//! above its neighbours, a landform widened to stay walkable) has to be bounded in realized
//! blocks, or it stands as a wall, a tower of water, or a cone that buries a tenth of a face.

use super::evaluator::*;
use super::fixtures::*;
use super::landforms::KIND_VOLCANO;
use super::landscape::{InlandWater, SynthesisConfig};
use super::math::unit3;
use super::projection::{WorldProjection, net_tile_face};
use deeptime_model::{DepthMode, FieldBuffer, ReadModel, Realization, VerticalBudget};
use std::sync::Arc;

const FACE: i64 = 512;

/// Two 384-block bands with the sea at 127: 9,200 m of relief under the top, as the game fits it.
fn small_budget() -> VerticalBudget {
    VerticalBudget {
        min_y: -384,
        max_y: 383,
        sea_level_y: 127,
        land_m_per_unit: 9_200.0 / 240.0,
        ocean_m_per_unit: 7_200.0 / 111.0,
        depth_mode: DepthMode::SingleRadialColumn,
    }
}

fn small_world(model: &ReadModel, wonders_min_footprint: f64) -> WorldProjection {
    let mut r = Realization::orbis_mega(4 * FACE);
    r.vertical = small_budget();
    r.scale_policy.wonders.min_footprint_units = wonders_min_footprint;
    WorldProjection::new(r, model.body_params.radius_m).unwrap()
}

fn parity(eval: &MaterialEvaluator, cx: i64, cz: i64) {
    let fast = eval.compile_chunk_sections(cx, cz, None).unwrap();
    let reference = eval.compile_chunk_sections_reference(cx, cz, None).unwrap();
    assert_eq!(fast, reference, "Gate #6 mismatch at chunk ({cx}, {cz})");
}

#[test]
fn small_world_volcano_is_lowered_to_a_local_cone() {
    let mut model = process_specimen().unwrap();
    // The volcano alone, so the bed's shift from the macro surface is its offset.
    model.anchored_headers.retain(|h| h.kind_id == KIND_VOLCANO);
    assert_eq!(model.anchored_headers.len(), 1);
    let model = Arc::new(model);
    let p = small_world(&model, 16.0);
    let land_m = p.vertical().land_m_per_unit;
    let eval =
        MaterialEvaluator::with_config(model.clone(), p.clone(), SynthesisConfig::LEGACY).unwrap();
    let (cx, cz) = p.dir_to_block(unit3(PROCESS_VOLCANO_DIR));

    // The record is a 2,160 m cone 20 km across: one block wide and 56 blocks tall here. Kept
    // walkable at full height it would need a 52-block radius. The support may widen to a
    // sixty-fourth of the circumference (32 blocks), and the cone is lowered to fit it.
    let widest = FACE as f64 / 16.0;
    let (mut peak, mut reach2) = (0.0f64, 0i64);
    for dz in -80..=80 {
        for dx in -80..=80 {
            let b = eval.evaluate_base_column(cx + dx, cz + dz).unwrap();
            let raise = b.strata_shift_m / land_m;
            peak = peak.max(raise);
            if raise.abs() > 1e-9 {
                reach2 = reach2.max(dx * dx + dz * dz);
            }
            assert!(b.surface_y < p.vertical().max_y);
        }
    }
    let reach = (reach2 as f64).sqrt();
    assert!(
        reach > 0.6 * widest && reach <= 1.05 * widest,
        "the cone reaches {reach} blocks, the widest support is {widest}"
    );
    // Flank slope 1.2 over the cone's own radius (the support less its 10 percent apron).
    let fitted = 1.2 * widest / 1.1;
    assert!(
        peak > 0.6 * fitted && peak <= fitted + 0.5,
        "the cone stands {peak} blocks, the fitted height is {fitted}"
    );
    parity(&eval, cx.div_euclid(16), cz.div_euclid(16));
    // The full configuration compiles the same chunk bit for bit as well.
    let full = MaterialEvaluator::new(model, p).unwrap();
    parity(&full, cx.div_euclid(16), cz.div_euclid(16));
}

/// Every in-face neighbour pair `(a, b)` along the rows `z = 4 (mod 8)` of all six faces.
fn row_pairs(eval: &MaterialEvaluator, mut see: impl FnMut(&BaseColumnSample, &BaseColumnSample)) {
    for row in 0..3 {
        for col in 0..4 {
            if net_tile_face(col, row).is_none() {
                continue;
            }
            for z in (4..FACE).step_by(8) {
                let mut last: Option<BaseColumnSample> = None;
                for x in 0..FACE {
                    let b = eval
                        .evaluate_base_column(col * FACE + x, row * FACE + z)
                        .unwrap();
                    if let Some(a) = &last {
                        see(a, &b);
                    }
                    last = Some(b);
                }
            }
        }
    }
}

#[test]
fn small_world_ice_sheet_meets_the_sea_without_a_wall() {
    // Two kilometres of published ice on every cell, so every shore is an ice margin.
    let mut model = process_specimen().unwrap();
    let ice = model
        .field_catalog
        .get_by_name("hydrology.ice_thickness_m")
        .unwrap()
        .id;
    match &mut model.fields.get_mut(&ice).unwrap().buffer {
        FieldBuffer::F32(v) => v.fill(2_000.0),
        _ => unreachable!("fixture ice thickness is F32"),
    }
    let model = Arc::new(model);
    let p = small_world(&model, 16.0);
    let eval = MaterialEvaluator::new(model, p).unwrap();
    let ice_voxels = |b: &BaseColumnSample| {
        if b.inland == Some(InlandWater::Glacier) {
            b.fill_top_y - b.ocean_floor_y
        } else {
            0
        }
    };
    // Published, the sheet is 52 voxels thick on the first block of land.
    let (mut shores, mut wall, mut thickest) = (0, 0, 0);
    let mut shore_chunk = None;
    row_pairs(&eval, |a, b| {
        thickest = thickest.max(ice_voxels(a)).max(ice_voxels(b));
        for (ice, sea) in [(a, b), (b, a)] {
            if ice.inland == Some(InlandWater::Glacier) && sea.fluid.is_some() {
                shores += 1;
                wall = wall.max(ice_voxels(ice));
                shore_chunk.get_or_insert(ice.canonical_xz);
            }
        }
    });
    assert!(shores > 20, "only {shores} ice shores sampled");
    assert!(
        wall <= 3,
        "ice stands {wall} voxels thick on the shore ({shores} shores sampled)"
    );
    assert!(
        thickest >= 50,
        "inland ice keeps its published thickness: thickest {thickest} voxels"
    );
    let [x, z] = shore_chunk.expect("an ice shore");
    parity(&eval, (x as i64).div_euclid(16), (z as i64).div_euclid(16));
}

/// The process specimen with its lake cell lifted `lift_m` above its published elevation.
fn perched_lake(lift_m: f32) -> ReadModel {
    let mut model = process_specimen().unwrap();
    let id = |name: &str| model.field_catalog.get_by_name(name).unwrap().id;
    let (lake, elevation) = (id("hydrology.lake_depth_m"), id("surface.elevation_m"));
    let cell = match &model.fields[&lake].buffer {
        FieldBuffer::F32(v) => v.iter().position(|&d| d > 1.0).expect("lake cell"),
        _ => unreachable!("fixture lake depth is F32"),
    };
    match &mut model.fields.get_mut(&elevation).unwrap().buffer {
        FieldBuffer::F32(v) => v[cell] += lift_m,
        _ => unreachable!("fixture elevation is F32"),
    }
    model
}

/// Lake columns and the steepest step between neighbours in a window around the lake cell.
fn lake_window(eval: &MaterialEvaluator, half: i64) -> (usize, i32) {
    let (cx, cz) = eval.projection().dir_to_block(unit3(PROCESS_LAKE_DIR));
    let (mut lakes, mut step) = (0, 0);
    for dz in -half..=half {
        let mut last: Option<i32> = None;
        for dx in -half..=half {
            let b = eval.evaluate_base_column(cx + dx, cz + dz).unwrap();
            lakes += usize::from(b.inland == Some(InlandWater::Lake));
            if let Some(y) = last {
                step = step.max((b.surface_y - y).abs());
            }
            last = Some(b.surface_y);
        }
    }
    (lakes, step)
}

#[test]
fn small_world_drops_a_lake_it_cannot_contain_and_keeps_one_it_can() {
    // In place, the lake sits in gentle ground: a berm a few voxels tall holds it.
    let model = Arc::new(perched_lake(0.0));
    let p = small_world(&model, 16.0);
    let eval = MaterialEvaluator::new(model, p).unwrap();
    let (lakes, _) = lake_window(&eval, 24);
    assert!(lakes > 0, "the contained lake is realized");

    // Lifted 3 km above its neighbours, the same lake would need a 1.5 km berm across six
    // blocks: a tower of water. On the small world it is not realized, and the ground shows
    // nothing steeper than the lifted cell's own flank (3 km over a 32-block cell).
    let model = Arc::new(perched_lake(3_000.0));
    let p = small_world(&model, 16.0);
    let eval = MaterialEvaluator::new(model.clone(), p).unwrap();
    let (lakes, step) = lake_window(&eval, 40);
    assert_eq!(lakes, 0, "the perched lake is not realized");
    assert!(
        step <= 12,
        "steepest step around the lifted cell: {step} blocks"
    );

    // A large world holds the same perched lake behind a berm kilometres wide.
    let mut r = Realization::orbis_mega(2_097_152);
    r.vertical = VerticalBudget::orbis_radial_191();
    let p = WorldProjection::new(r, model.body_params.radius_m).unwrap();
    let eval = MaterialEvaluator::new(model, p.clone()).unwrap();
    let (cx, cz) = p.dir_to_block(unit3(PROCESS_LAKE_DIR));
    let mut lakes = 0;
    for dz in -20..=20 {
        for dx in -20..=20 {
            let b = eval
                .evaluate_base_column(cx + 1_500 * dx, cz + 1_500 * dz)
                .unwrap();
            lakes += usize::from(b.inland == Some(InlandWater::Lake));
        }
    }
    assert!(lakes > 0, "the large world keeps the perched lake");
}

#[test]
fn compiled_chunk_columns_equal_the_point_columns() {
    let model = Arc::new(process_specimen().unwrap());
    let mut big = Realization::orbis_mega(2_097_152);
    big.vertical = VerticalBudget::orbis_radial_191();
    for p in [
        small_world(&model, 48.0),
        WorldProjection::new(big, model.body_params.radius_m).unwrap(),
    ] {
        let eval = MaterialEvaluator::new(model.clone(), p.clone()).unwrap();
        for dir in [PROCESS_VOLCANO_DIR, PROCESS_LAKE_DIR, PROCESS_SALT_FLAT_DIR] {
            let (bx, bz) = p.dir_to_block(unit3(dir));
            let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
            let (chunk, columns) = eval.compile_chunk_with_columns(cx, cz, None).unwrap();
            assert_eq!(chunk, eval.compile_chunk_sections(cx, cz, None).unwrap());
            assert_eq!(columns.len(), 256);
            for (i, column) in columns.iter().enumerate() {
                let (x, z) = (16 * cx + (i % 16) as i64, 16 * cz + (i / 16) as i64);
                assert_eq!(
                    *column,
                    eval.evaluate_base_column(x, z).unwrap(),
                    "column {i} of chunk ({cx}, {cz})"
                );
            }
        }
    }
}
