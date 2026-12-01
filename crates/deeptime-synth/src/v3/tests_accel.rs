// SPDX-License-Identifier: MPL-2.0
//! Reference parity and geometry checks for the compiled path.

use super::math::{angle_between, cross3, unit3};
use super::projection::y_to_elev_m;
use super::*;
use deeptime_live::{LiveGridSpec, LiveOverlaySnapshot, TracerClass, TracerLayer};
use deeptime_model::{
    AnchoredHeader, FieldBuffer, ProjectionKind, ReadModel, Realization, StableId, VerticalBudget,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn set_elevation(model: &mut ReadModel, height_m: f32) {
    let id = model
        .field_catalog
        .get_by_name("surface.elevation_m")
        .unwrap()
        .id;
    let FieldBuffer::F32(values) = &mut model.fields.get_mut(&id).unwrap().buffer else {
        panic!("test fixture elevation must be F32");
    };
    values.fill(height_m);
}

fn timed_chunk(
    eval: &MaterialEvaluator,
    cx: i64,
    cz: i64,
) -> (CompiledChunk, CompiledChunk, Duration, Duration) {
    let reference = || eval.compile_chunk_sections(cx, cz, None).unwrap();
    let accelerated = || {
        ChunkGeologyProgram::compile_chunk(eval, cx, cz)
            .unwrap()
            .execute(None)
            .unwrap()
    };
    let (expected, got) = (reference(), accelerated());
    let mut timings = [(Duration::ZERO, Duration::ZERO); 5];
    let measure = |run: &dyn Fn() -> CompiledChunk| {
        let start = Instant::now();
        let result = std::hint::black_box(run());
        let elapsed = start.elapsed();
        drop(result);
        elapsed
    };
    for (i, (slow, fast)) in timings.iter_mut().enumerate() {
        if i % 2 == 0 {
            *slow = measure(&reference);
            *fast = measure(&accelerated);
        } else {
            *fast = measure(&accelerated);
            *slow = measure(&reference);
        }
    }
    let mut slow = timings.map(|(slow, _)| slow);
    let mut fast = timings.map(|(_, fast)| fast);
    slow.sort_unstable();
    fast.sort_unstable();
    (expected, got, slow[2], fast[2])
}

fn compare_chunk(reference: &CompiledChunk, accelerated: &CompiledChunk, section_count: usize) {
    assert_eq!(reference.sections.len(), section_count);
    assert_eq!(accelerated.sections.len(), section_count);
    let mut n_voxels = 0;
    for y in reference.min_y..reference.min_y + 16 * section_count as i32 {
        for z in 0..16 {
            for x in 0..16 {
                let expected = reference.voxel(x, y, z).unwrap();
                let actual = accelerated.voxel(x, y, z).unwrap();
                assert!(
                    expected.same_block(&actual)
                        && expected.temperature_k.to_bits() == actual.temperature_k.to_bits(),
                    "voxel mismatch at ({x}, {y}, {z}): {expected:?} vs {actual:?}"
                );
                n_voxels += 1;
            }
        }
    }
    assert_eq!(n_voxels, section_count * 4096);
    // Also compares section classification, range metadata, pins and summary heights.
    assert_eq!(reference, accelerated);
}

#[test]
fn gate_six_dense_overlap_reference_parity() {
    for (circumference, vertical, section_count) in [
        (65_536, VerticalBudget::tall_80(), 80),
        (2_097_152, VerticalBudget::orbis_radial_191(), 191),
    ] {
        let mut model = two_age_specimen(2).unwrap();
        set_elevation(&mut model, 970.0);
        model.anchored_headers.clear();
        model.anchored_payloads.clear();
        let mut r = Realization::orbis_mega(circumference);
        r.vertical = vertical;
        r.so3_orientation = [0.0, 0.6, 0.0, 0.8];
        r.scale_policy.faults.min_footprint_units = 0.01;
        let radius = model.body_params.radius_m;
        let p = WorldProjection::new(r, radius).unwrap();
        let s = p.face_size();
        let (bx, bz) = (s - 16, s + s / 2);
        let corner = p.block_to_sphere(bx + 15, bz + 15).unwrap();
        let next_face = p.block_to_sphere(s, bz + 8).unwrap();
        let samples = |x0| {
            (0..16)
                .flat_map(|z| (0..16).map(move |x| (x, z)))
                .map(|(x, z)| p.block_to_sphere(x0 + x, bz + z).unwrap())
                .collect::<Vec<_>>()
        };
        let west = samples(bx);
        let east = samples(s);
        let corner_radius = 0.3 * angle_between(corner.dir_unit, west[254].dir_unit) * radius;
        for i in 0..200 {
            let id = StableId(i + 1);
            let (kind_id, payload) = match i % 3 {
                0 => (
                    ANCHORED_KIND_INTRUSIVE_CONTACT,
                    json!({
                        "top_depth_m": if i == 0 { 0.0 } else { 5_000.0 },
                        "material": if i == 0 { "deeptime:granite" } else { "deeptime:basalt" }
                    }),
                ),
                1 => (
                    ANCHORED_KIND_DIP_DOMAIN,
                    json!({"dip_deg": 0.15, "azimuth_deg": i as f64}),
                ),
                _ => (
                    ANCHORED_KIND_ORE_DEPOSIT,
                    json!({"top_depth_m": 70.0,
                    "bottom_depth_m": 245.0, "grade": 1.0 - 0.002 * i as f64, "material": "deeptime:skarn"}),
                ),
            };
            let (pos_unit, footprint_radius_m) = if i == 0 {
                (corner.dir_unit, corner_radius)
            } else {
                let u = next_face.u_face + (i % 7) as f64 / s as f64;
                let v = next_face.v_face + (i % 11) as f64 / s as f64;
                (
                    p.face_uv_to_dir(next_face.face, u, v),
                    (42.0 + i as f64 / 10.0) * p.meters_per_unit_nominal(),
                )
            };
            model.anchored_headers.push(AnchoredHeader {
                stable_id: id,
                kind_id,
                pos_unit,
                tangent_east: unit3(cross3([0.0, 1.0, 0.0], pos_unit)),
                birth_time_s: 0.0,
                death_time_s: (i > 0 && i % 17 == 0).then_some(model.sim_time_s),
                footprint_radius_m,
                host_carrier_id: StableId(10_000 + i),
                era: model.era.clone(),
            });
            model.anchored_payloads.insert(id, payload);
        }

        let bvh = FaceSpatialBvh::build(&model.anchored_headers, &p).unwrap();
        for (points, is_west) in [(&west, true), (&east, false)] {
            let face = points[0].face;
            let signed = |fraction: f64| 2.0 * fraction - 1.0;
            let a = &points[0];
            let b = &points[255];
            let hit_indices = bvh.query_aabb(
                face,
                signed(a.u_face),
                signed(b.u_face),
                signed(a.v_face),
                signed(b.v_face),
            );
            let mut true_hits = 0;
            for (ix, h) in model.anchored_headers.iter().enumerate() {
                let count = points
                    .iter()
                    .filter(|q| {
                        angle_between(q.dir_unit, h.pos_unit) * radius < h.footprint_radius_m
                    })
                    .count();
                if ix == 0 {
                    assert_eq!(count, usize::from(is_west), "corner-only footprint");
                } else {
                    assert!(count > 0, "feature {ix} must cross the face edge");
                }
                if count != 0 {
                    true_hits += 1;
                    assert!(
                        hit_indices.binary_search(&ix).is_ok(),
                        "missed {ix} at {circumference}"
                    );
                }
            }
            assert_eq!(true_hits, if is_west { 200 } else { 199 });
        }

        let eval = MaterialEvaluator::new(Arc::new(model), p).unwrap();
        assert_eq!(
            eval.evaluate_base_column(bx + 15, bz + 15)
                .unwrap()
                .contact
                .unwrap()
                .stable_id,
            StableId(1)
        );
        assert_ne!(
            eval.evaluate_base_column(bx + 14, bz + 15)
                .unwrap()
                .contact
                .unwrap()
                .stable_id,
            StableId(1)
        );
        let (expected, got, reference, accelerated) = timed_chunk(&eval, bx / 16, bz / 16);
        println!("Gate #6 {circumference}: reference {reference:?}; accelerated {accelerated:?}");
        compare_chunk(&expected, &got, section_count);
    }
}

#[test]
fn spatial_hierarchy_prunes_unrelated_landmarks_and_honors_height() {
    let projection = WorldProjection::new(Realization::orbis_mega(2_097_152), 6_371_000.0).unwrap();
    let supports = (0..4096).map(|index| {
        let u = (index % 64) as f64 / 64.0 + 0.5 / 64.0;
        let v = (index / 64) as f64 / 64.0 + 0.5 / 64.0;
        DisplacedSupport {
            index,
            center_unit: projection.face_uv_to_dir(4, u, v),
            angular_radius: 1e-4,
            y_min: 200 + index as i32,
            y_max: 209 + index as i32,
        }
    });
    let bvh = FaceSpatialBvh::from_displaced_supports(&projection, supports).unwrap();
    assert_eq!(bvh.query_aabb(4, -0.985, -0.984, -0.985, -0.984), vec![0]);
    assert_eq!(
        bvh.query_volume(4, [-0.985; 2], [-0.984; 2], [209, 209]),
        vec![0]
    );
    assert!(
        bvh.query_volume(4, [-0.985; 2], [-0.984; 2], [210, 1000])
            .is_empty()
    );
    assert!(bvh.query_aabb(3, -1.0, 1.0, -1.0, 1.0).is_empty());
}

#[test]
fn ordinary_strata_water_and_live_overlay_reference_parity() {
    let model = Arc::new(two_age_specimen(1).unwrap());
    let radius = model.body_params.radius_m;
    let mut r = Realization::orbis_mega(65_536);
    r.projection = ProjectionKind::Cylindrical;
    r.vertical = VerticalBudget::tall_80();
    let p = WorldProjection::new(r, radius).unwrap();
    let eval = MaterialEvaluator::new(model, p).unwrap();
    let (expected, got, reference, accelerated) = timed_chunk(&eval, 512, 0);
    println!("Stratified chunk: reference {reference:?}; accelerated {accelerated:?}");
    compare_chunk(&expected, &got, 80);

    let grid = LiveGridSpec::new(16).unwrap();
    let n = grid.cell_count();
    let live = LiveOverlaySnapshot {
        planet_id: eval.view().planet_id,
        planet_radius_m: radius,
        elapsed_days: 7,
        applied_cmd_seq: 0,
        solar_flux_mult: vec![1.0; n],
        aerosol_optical_depth: vec![0.0; n],
        magma_glow: vec![0.0; n],
        magma_pulses: Vec::new(),
        overlay_epoch: 7,
        grid,
        snow_depth_m: vec![30.0; n],
        sea_ice_m: vec![65.0; n],
        temp_k: vec![260.0; n],
        tracers: vec![TracerLayer {
            name: "test".to_string(),
            class: TracerClass::Fallout,
            airborne_kg_m2: vec![0.0; n],
            deposited_kg_m2: vec![1.0; n],
        }],
    };
    for (cx, cz) in [(0, 0), (-1, 0), (512, 0)] {
        let program = ChunkGeologyProgram::compile_chunk(&eval, cx, cz).unwrap();
        let expected = eval.compile_chunk_sections(cx, cz, Some(&live)).unwrap();
        compare_chunk(&expected, &program.execute(Some(&live)).unwrap(), 80);
        let expected = eval.compile_chunk_sections(cx, cz, None).unwrap();
        compare_chunk(&expected, &program.execute(None).unwrap(), 80);
    }
}

#[test]
fn certified_sdf_overhang_pool_and_karst_stay_inside_support() {
    let mut model = two_age_specimen(1).unwrap();
    model.spec.ocean_water_mass_kg = 0.0;
    let mut r = Realization::orbis_mega(65_536);
    r.vertical = VerticalBudget::tall_80();
    set_elevation(&mut model, y_to_elev_m(&r.vertical, 216.0) as f32);
    let p = WorldProjection::new(r, model.body_params.radius_m).unwrap();
    let (x, z) = (p.face_size() / 2, p.face_size() * 3 / 2);
    let rock = model.material_catalog.resolve("limestone").unwrap();
    let eval = MaterialEvaluator::new(Arc::new(model), p).unwrap();
    let (x0, z0) = (x as f64, z as f64);
    let reference = eval.compile_chunk_sections(x / 16, z / 16, None).unwrap();
    let floor = f64::from(reference.ocean_floor_y[5 + 16 * 5]);
    let addition = SdfModifier::waterfall_overhang(
        StableId(30),
        [x0 + 4.0, floor + 8.5, z0 + 5.5],
        [4.0, 2.0, 3.0],
        rock,
    )
    .unwrap();
    let pool = SdfModifier::plunge_pool(
        StableId(10),
        [x0 + 5.5, floor + 0.5, z0 + 5.5],
        [3.0, 5.0, 3.0],
        floor - 1.0,
    )
    .unwrap();
    let cave = SdfModifier::karst_void(
        StableId(20),
        [x0 + 11.5, floor - 111.5, z0 + 10.5],
        [4.0, 2.0, 2.0],
    )
    .unwrap();
    let tower = SdfModifier::karst_tower(
        StableId(40),
        [x0 + 11.5, floor + 3.5, z0 + 11.5],
        [2.0, 7.0, 2.0],
        rock,
    )
    .unwrap();
    let tube = SdfModifier::lava_tube(
        StableId(50),
        [x0 + 2.5, floor - 130.5, z0 + 12.5],
        [x0 + 13.5, floor - 130.5, z0 + 12.5],
        2.0,
        Some(VerticalWarp::new(123, 1.0, 8.0).unwrap()),
    )
    .unwrap();
    let terrace = SdfModifier::canyon_terraces(
        StableId(60),
        SdfBox::new(
            [x0 + 10.0, floor - 108.0, z0 + 1.0],
            [x0 + 16.0, floor - 100.0, z0 + 4.0],
        )
        .unwrap(),
        4,
    )
    .unwrap();
    let cross_cut =
        SdfModifier::karst_void(StableId(5), [x0 + 6.5, floor + 8.5, z0 + 5.5], [0.75; 3]).unwrap();
    let all = [pool, cave, addition, tower, tube, terrace, cross_cut];
    let execute = |modifiers| {
        let sdf = SdfModifiers::new(modifiers).unwrap();
        let options = ChunkGeologyOptions {
            mesoscale: None,
            sdf: Some(&sdf),
        };
        ChunkGeologyProgram::compile_chunk_with_options(&eval, x / 16, z / 16, &options)
            .unwrap()
            .execute(None)
            .unwrap()
    };
    let modified = execute(all.to_vec());
    assert_eq!(modified, execute(all.into_iter().rev().collect()));
    let f = floor as i32;
    assert_eq!(
        modified.voxel(5, f + 8, 5).unwrap().kind,
        VoxelKind::Bedrock
    );
    assert_eq!(modified.voxel(5, f + 2, 5).unwrap().kind, VoxelKind::Air);
    assert_eq!(modified.voxel(5, f - 2, 5).unwrap().kind, VoxelKind::Water);
    let cut_lip = modified.voxel(6, f + 8, 5).unwrap();
    assert_eq!(cut_lip.kind, VoxelKind::Air);
    assert!(
        cut_lip.is_cave,
        "carves run after additions even with a lower stable ID"
    );
    let karst = modified.voxel(11, f - 112, 10).unwrap();
    assert_eq!(karst.kind, VoxelKind::Air);
    assert!(karst.is_cave);
    assert_ne!(
        reference.voxel(11, f - 112, 10).unwrap().kind,
        VoxelKind::Air
    );
    assert_ne!(
        modified.voxel(11, f - 115, 10).unwrap().kind,
        VoxelKind::Air
    );
    assert_eq!(
        modified.voxel(11, f + 9, 11).unwrap().formation_id,
        StableId(40)
    );
    assert!(modified.voxel(6, f - 131, 12).unwrap().is_cave);
    assert!(modified.voxel(12, f - 102, 2).unwrap().is_cave);
    assert!(modified.surface_y[5 + 16 * 5] > reference.surface_y[5 + 16 * 5]);

    for y in reference.min_y..=1023 {
        for z in 0..16 {
            for x in 0..16 {
                let p = [x0 + x as f64 + 0.5, f64::from(y) + 0.5, z0 + z as f64 + 0.5];
                if all.iter().all(|m| !m.bounds().contains(p)) {
                    assert_eq!(
                        reference.voxel(x, y, z),
                        modified.voxel(x, y, z),
                        "unintended edit at ({x}, {y}, {z})"
                    );
                }
            }
        }
    }
}

#[test]
fn mesoscale_is_continuous_at_chunk_border_and_cube_face_edge() {
    let model = two_age_specimen(1).unwrap();
    let p = WorldProjection::new(
        Realization::orbis_mega(2_097_152),
        model.body_params.radius_m,
    )
    .unwrap();
    let refinement = MesoscaleRefinement::new(&p, 321, 36_000.0).unwrap();
    let sample = |_| {
        Ok(MesoscaleInputs {
            slope: [0.07, 0.0, -0.1],
            relief_depth_m: 320.0,
            dissected_fraction: 0.38,
            competence: 1.6,
        })
    };
    let terrain = |d| {
        refinement
            .elevation_offset_m(d, sample(d).unwrap())
            .unwrap()
    };
    let s = p.face_size();
    let z = s + s / 2;
    let h = |x| terrain(p.block_to_sphere(x, z).unwrap().dir_unit);
    let step = h(2_000_000) - h(1_999_999);
    let before = h(1_999_999) - h(1_999_998);
    let after = h(2_000_001) - h(2_000_000);
    assert!(step.abs() < 1.0);
    assert!((step - (before + after) * 0.5).abs() < 0.05);
    assert_ne!(h(2_000_000).to_bits(), h(2_000_001).to_bits());
    // The exact face edge is reached from both charts, and the offsets agree
    // to floating point accuracy. A finite derivative bounds nearby changes.
    let (west, east) = (p.face_uv_to_dir(4, 1.0, 0.5), p.face_uv_to_dir(0, 0.0, 0.5));
    assert!((terrain(west) - terrain(east)).abs() < 1e-9);
    assert!(
        (terrain(p.face_uv_to_dir(4, 1.0 - 1e-10, 0.5)) - terrain(p.face_uv_to_dir(0, 1e-10, 0.5)))
            .abs()
            < 1e-3
    );

    let eval = MaterialEvaluator::new(Arc::new(model), p.clone()).unwrap();
    let opts = ChunkGeologyOptions {
        mesoscale: Some((&refinement, &sample)),
        sdf: None,
    };
    for cx in [2_000_000 / 16 - 1, 2_000_000 / 16] {
        let chunk = ChunkGeologyProgram::compile_chunk_with_options(&eval, cx, z / 16, &opts)
            .unwrap()
            .execute(None)
            .unwrap();
        for x in 0..16 {
            let bx = cx * 16 + x as i64;
            let base = eval.evaluate_base_column(bx, z).unwrap();
            let budget = eval.projection().vertical();
            let height = elev_m_to_y(budget, base.elevation_m + h(bx))
                .floor()
                .clamp(f64::from(budget.min_y), f64::from(budget.max_y))
                as i32;
            assert_eq!(chunk.ocean_floor_y[x], height);
        }
    }
}

#[test]
fn folded_multishell_chunk_matches_reference() {
    let model = Arc::new(non_silicate_ice_specimen().unwrap());
    let mut r = Realization::orbis_mega(65_536);
    r.vertical.depth_mode = deeptime_model::DepthMode::MultiShell;
    let mut p = WorldProjection::new(r, model.body_params.radius_m).unwrap();
    p.set_seam_band_width(32).unwrap();
    let s = p.face_size();
    let cx = (s + 32) / 16;
    let cz = (s - 16) / 16;
    let eval = MaterialEvaluator::new(model, p).unwrap();
    let reference = eval.compile_chunk_sections(cx, cz, None).unwrap();
    let program = ChunkGeologyProgram::compile_chunk(&eval, cx, cz).unwrap();
    compare_chunk(&reference, &program.execute(None).unwrap(), 191);
}
