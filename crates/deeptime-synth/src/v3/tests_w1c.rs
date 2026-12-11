// SPDX-License-Identifier: MPL-2.0
//! Wave 1C: zoned mineral bodies, inland water and ice, landform geometry, process-conditioned
//! relief and lithology-aware caves on the deterministic process specimen, each proven
//! bit-exact between the interval chunk compiler and the point-by-point reference (Gate #6).

use super::evaluator::*;
use super::fixtures::*;
use super::landscape::{InlandWater, SynthesisConfig, synthesis_field_names};
use super::math::splitmix64;
use super::minerals::OreCommodity;
use super::projection::WorldProjection;
use deeptime_live::{LiveGridSpec, LiveOverlaySnapshot, TracerClass, TracerLayer};
use deeptime_model::{ReadModel, Realization, VerticalBudget};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};

fn specimen() -> Arc<ReadModel> {
    static M: OnceLock<Arc<ReadModel>> = OnceLock::new();
    M.get_or_init(|| Arc::new(process_specimen().expect("process specimen builds")))
        .clone()
}

fn projection(circ: i64, vb: VerticalBudget) -> WorldProjection {
    let mut r = Realization::orbis_mega(circ);
    r.vertical = vb;
    WorldProjection::new(r, specimen().body_params.radius_m).unwrap()
}

fn eval_2m() -> MaterialEvaluator {
    MaterialEvaluator::new(
        specimen(),
        projection(2_097_152, VerticalBudget::orbis_radial_191()),
    )
    .unwrap()
}

fn chunk_of(p: &WorldProjection, dir: [f64; 3]) -> (i64, i64) {
    let (bx, bz) = p.dir_to_block(super::math::unit3(dir));
    (bx.div_euclid(16), bz.div_euclid(16))
}

fn overlay(model: &ReadModel) -> LiveOverlaySnapshot {
    let grid = LiveGridSpec::new(16).unwrap();
    let n = grid.cell_count();
    LiveOverlaySnapshot {
        grid,
        planet_id: model.compute_planet_id(),
        planet_radius_m: model.body_params.radius_m,
        overlay_epoch: 3,
        elapsed_days: 30,
        applied_cmd_seq: 3,
        temp_k: vec![262.0; n],
        snow_depth_m: vec![0.4; n],
        sea_ice_m: vec![0.6; n],
        solar_flux_mult: vec![1.0; n],
        aerosol_optical_depth: vec![0.0; n],
        magma_glow: vec![0.0; n],
        tracers: vec![TracerLayer {
            name: "cs137".to_string(),
            class: TracerClass::Fallout,
            airborne_kg_m2: vec![0.0; n],
            deposited_kg_m2: vec![0.002; n],
        }],
        magma_pulses: Vec::new(),
    }
}

/// Compiled chunk, proven equal to the reference (packing, temperatures, every voxel).
fn parity(
    eval: &MaterialEvaluator,
    cx: i64,
    cz: i64,
    ov: Option<&LiveOverlaySnapshot>,
) -> CompiledChunk {
    let fast = eval.compile_chunk_sections(cx, cz, ov).unwrap();
    let reference = eval.compile_chunk_sections_reference(cx, cz, ov).unwrap();
    assert_eq!(fast, reference, "Gate #6 mismatch at chunk ({cx}, {cz})");
    fast
}

#[test]
fn process_planes_switch_the_full_synthesis_on() {
    assert_eq!(
        SynthesisConfig::for_model(&specimen()),
        SynthesisConfig::FULL
    );
    assert_eq!(
        SynthesisConfig::for_model(&two_age_specimen(1).unwrap()),
        SynthesisConfig::LEGACY
    );
    let names = synthesis_field_names(&specimen());
    for n in [
        "surface.elevation_m",
        "hydrology.discharge_m3_s",
        "hydrology.lake_depth_m",
        "tectonics.boundary_class",
        "climate.koppen_class",
    ] {
        assert!(names.iter().any(|x| x == n), "{n} missing from {names:?}");
    }
}

#[test]
fn mineral_bodies_render_zoned_ore_of_several_commodities_bit_exactly() {
    let eval = eval_2m();
    let p = eval.projection().clone();
    let mut by_commodity: BTreeMap<Option<OreCommodity>, usize> = BTreeMap::new();
    let mut dithered = 0;
    for dir in [
        PROCESS_PORPHYRY_DIR,
        PROCESS_BIF_DIR,
        PROCESS_GOLD_DIR,
        PROCESS_COAL_DIR,
    ] {
        let (cx, cz) = chunk_of(&p, dir);
        let base = eval.evaluate_base_column(cx * 16 + 8, cz * 16 + 8).unwrap();
        assert!(
            base.ore.is_some_and(|o| o.zones.is_some()),
            "{dir:?}: {base:?}"
        );
        let chunk = parity(&eval, cx, cz, None);
        for y in chunk.min_y..chunk.min_y + 16 * chunk.sections.len() as i32 {
            for z in 0..16 {
                for x in 0..16 {
                    let v = chunk.voxel(x, y, z).unwrap();
                    if v.ore_grade > 0.0 {
                        *by_commodity.entry(v.ore_commodity).or_default() += 1;
                        assert_eq!(v.kind, VoxelKind::Bedrock);
                    }
                }
            }
        }
        // Halo draws keep only part of their voxels: some host voxels inside the envelope stay
        // barren, so not every voxel of the zoned envelope is ore.
        let o = base.ore.unwrap();
        let z = o.zones.unwrap();
        if z.halo.0 <= z.halo.1 {
            dithered += 1;
        }
    }
    eprintln!("ore voxels by commodity: {by_commodity:?}");
    for c in [
        OreCommodity::Copper,
        OreCommodity::Iron,
        OreCommodity::Gold,
        OreCommodity::Coal,
    ] {
        assert!(
            by_commodity.get(&Some(c)).copied().unwrap_or(0) > 0,
            "{c:?}"
        );
    }
    assert!(dithered > 0);
    // 64k world too (smaller blocks, wider realized footprints).
    let e64 =
        MaterialEvaluator::new(specimen(), projection(65_536, VerticalBudget::tall_80())).unwrap();
    let (cx, cz) = chunk_of(e64.projection(), PROCESS_PORPHYRY_DIR);
    parity(&e64, cx, cz, None);
}

#[test]
fn lakes_glaciers_rivers_and_playas_fill_compiled_chunks_bit_exactly() {
    let eval = eval_2m();
    let p = eval.projection().clone();
    let ov = overlay(&specimen());
    let mut found: BTreeMap<&str, usize> = BTreeMap::new();
    let count_fill = |chunk: &CompiledChunk, kind: VoxelKind| {
        let mut n = 0;
        for z in 0..16 {
            for x in 0..16 {
                let floor = chunk.ocean_floor_y[x + 16 * z];
                for y in floor + 1..=chunk.surface_y[x + 16 * z] {
                    let v = chunk.voxel(x, y, z).unwrap();
                    if v.kind == kind && v.material_id.is_none() {
                        n += 1;
                    }
                }
            }
        }
        n
    };

    // Lake: the lake cell centre carries the full lake.
    let (cx, cz) = chunk_of(&p, PROCESS_LAKE_DIR);
    let mut lake_chunk = None;
    'search: for dz in -40..=40 {
        for dx in -40..=40 {
            let b = eval
                .evaluate_base_column((cx + dx) * 16 + 8, (cz + dz) * 16 + 8)
                .unwrap();
            if b.inland == Some(InlandWater::Lake) {
                lake_chunk = Some((cx + dx, cz + dz));
                break 'search;
            }
        }
    }
    let (lx, lz) = lake_chunk.expect("a lake column near the lake cell");
    let c = parity(&eval, lx, lz, None);
    parity(&eval, lx, lz, Some(&ov));
    let water = count_fill(&c, VoxelKind::Water) + count_fill(&c, VoxelKind::Ice);
    assert!(water > 0, "lake chunk holds water");
    found.insert("lake", water);

    // Glacier: polar ice sheet on land.
    // Glacier: the ice cap of the high ridge.
    let (gx0, gz0) = chunk_of(&p, [0.35, 0.45, 1.0]);
    let mut glacier = None;
    'ice: for dz in -30..=30 {
        for dx in -30..=30 {
            let b = eval
                .evaluate_base_column((gx0 + 7 * dx) * 16 + 8, (gz0 + 7 * dz) * 16 + 8)
                .unwrap();
            if b.inland == Some(InlandWater::Glacier) {
                glacier = Some((gx0 + 7 * dx, gz0 + 7 * dz));
                break 'ice;
            }
        }
    }
    let (gx, gz) = glacier.expect("a glacier column on the ridge ice cap");
    let c = parity(&eval, gx, gz, Some(&ov));
    let ice = count_fill(&c, VoxelKind::Ice);
    assert!(ice > 0);
    found.insert("glacier_ice", ice);

    // River: walk east from the wettest land until a channel crosses.
    let (bx0, bz0) = p.dir_to_block(super::math::unit3([0.1, -0.2, 1.0]));
    let mut river = None;
    for k in 0..60_000 {
        let (bx, bz) = (bx0 + k, bz0 + (k / 7));
        let b = eval.evaluate_base_column(bx, bz).unwrap();
        if b.inland == Some(InlandWater::River) {
            river = Some((bx.div_euclid(16), bz.div_euclid(16)));
            break;
        }
    }
    let (rx, rz) = river.expect("a river channel near the wettest land");
    let c = parity(&eval, rx, rz, None);
    parity(&eval, rx, rz, Some(&ov));
    let water = count_fill(&c, VoxelKind::Water) + count_fill(&c, VoxelKind::Ice);
    assert!(water > 0);
    found.insert("river", water);

    // Playa / salt flat: halite cap at the surface.
    let (sx, sz) = chunk_of(&p, PROCESS_SALT_FLAT_DIR);
    let c = parity(&eval, sx, sz, None);
    let halite = specimen().material_catalog.resolve("halite").unwrap();
    let mut salt = 0;
    for z in 0..16 {
        for x in 0..16 {
            let v = c.voxel(x, c.ocean_floor_y[x + 16 * z], z).unwrap();
            salt += usize::from(v.material_id == Some(halite));
        }
    }
    assert!(salt > 0, "salt flat surface is halite");
    found.insert("salt_flat_columns", salt);
    eprintln!("inland water: {found:?}");
}

#[test]
fn volcano_crater_karst_and_canyon_geometry_is_bit_exact() {
    let eval = eval_2m();
    let p = eval.projection().clone();
    let catalog = &specimen().material_catalog;
    let basalt = catalog.resolve("basalt").unwrap();

    let (vx, vz) = p.dir_to_block(super::math::unit3(PROCESS_VOLCANO_DIR));
    let summit = eval.evaluate_base_column(vx, vz).unwrap();
    assert!(
        summit.strata_shift_m > 1_000.0,
        "volcano raises the summit: {}",
        summit.strata_shift_m
    );
    assert_eq!(summit.cap.map(|c| c.material), Some(basalt));
    let c = parity(&eval, vx.div_euclid(16), vz.div_euclid(16), None);
    let top = c.voxel(8, c.ocean_floor_y[8 + 16 * 8], 8).unwrap();
    assert_eq!(top.material_id, Some(basalt));
    // Flank chunk halfway down the cone.
    let flank = [
        PROCESS_VOLCANO_DIR[0] + 0.0012,
        PROCESS_VOLCANO_DIR[1],
        PROCESS_VOLCANO_DIR[2],
    ];
    let (fx, fz) = chunk_of(&p, flank);
    parity(&eval, fx, fz, None);

    let (kx, kz) = p.dir_to_block(super::math::unit3(PROCESS_CRATER_DIR));
    let floor = eval.evaluate_base_column(kx, kz).unwrap();
    assert!(
        floor.strata_shift_m < -100.0,
        "crater floor is excavated: {}",
        floor.strata_shift_m
    );
    parity(&eval, kx.div_euclid(16), kz.div_euclid(16), None);

    for dir in [PROCESS_KARST_DIR, PROCESS_CANYON_DIR] {
        let (cx, cz) = chunk_of(&p, dir);
        parity(&eval, cx, cz, None);
    }
    let (kx, kz) = p.dir_to_block(super::math::unit3(PROCESS_KARST_DIR));
    assert!(eval.evaluate_base_column(kx, kz).unwrap().cave_bias > 0.5);
}

#[test]
fn landform_voids_carve_lava_tubes_and_karst_caves_bit_exactly() {
    let eval = eval_2m();
    let voids = eval.landform_sdf();
    assert!(
        !voids.is_empty(),
        "volcano and karst records yield subsurface voids"
    );
    let mut carved = 0;
    for m in voids {
        let (lo, hi) = (m.bounds().min(), m.bounds().max());
        let (bx, bz) = (
            (0.5 * (lo[0] + hi[0])) as i64,
            (0.5 * (lo[2] + hi[2])) as i64,
        );
        let c = parity(&eval, bx.div_euclid(16), bz.div_euclid(16), None);
        for y in c.min_y..c.min_y + 16 * c.sections.len() as i32 {
            for z in 0..16 {
                for x in 0..16 {
                    let v = c.voxel(x, y, z).unwrap();
                    if v.is_cave && v.formation_id == deeptime_model::StableId(0) {
                        carved += 1;
                        assert!(y <= c.ocean_floor_y[x + 16 * z] - SDF_VOID_COVER);
                    }
                }
            }
        }
    }
    eprintln!("{} landform voids carved {carved} voxels", voids.len());
    assert!(carved > 0);
}

#[test]
fn amplified_alpine_relief_exceeds_the_legacy_surface() {
    let model = specimen();
    let p = projection(2_097_152, VerticalBudget::orbis_radial_191());
    let full = MaterialEvaluator::new(model.clone(), p.clone()).unwrap();
    let legacy = MaterialEvaluator::with_config(model, p.clone(), SynthesisConfig::LEGACY).unwrap();
    let (bx, bz) = p.dir_to_block(super::math::unit3([0.35, 0.45, 1.0]));
    let range = |e: &MaterialEvaluator| {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for k in 0..64 {
            for j in 0..8 {
                let v = e
                    .evaluate_base_column(bx + 40 * k, bz + 40 * j)
                    .unwrap()
                    .elevation_m;
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        hi - lo
    };
    let (a, l) = (range(&full), range(&legacy));
    eprintln!("alpine relief over 2.5 km: amplified {a:.0} m, legacy {l:.0} m");
    assert!(a > 1.5 * l, "amplified {a} vs legacy {l}");
    let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
    parity(&full, cx, cz, Some(&overlay(&specimen())));
}

#[test]
fn surface_bounds_enclose_amplified_landform_and_water_columns() {
    let eval = eval_2m();
    let p = eval.projection().clone();
    let s = p.face_size();
    let mut rng = 0x5EED_u64;
    // Face 4 is the +Z tile (column 0, row 1) of the cross net.
    for (u0, u1, v0, v1) in [
        (0.3, 0.7, 0.2, 0.6),
        (0.0, 1.0, 0.0, 1.0),
        (0.5, 0.56, 0.3, 0.36),
    ] {
        let (lo, hi) = eval.query_surface_bounds(4, u0, u1, v0, v1).unwrap();
        for _ in 0..600 {
            rng = splitmix64(rng);
            let lx = (u0 * s as f64) as i64 + (rng % (((u1 - u0) * s as f64) as u64).max(1)) as i64;
            let lz = (v0 * s as f64) as i64
                + ((rng >> 32) % (((v1 - v0) * s as f64) as u64).max(1)) as i64;
            let b = eval.evaluate_base_column(lx, s + lz).unwrap();
            assert!(
                (b.surface_y as f32) >= lo && (b.surface_y as f32) <= hi,
                "surface {} outside ({lo}, {hi})",
                b.surface_y
            );
        }
    }
}

#[test]
fn dense_chunk_sweep_stays_bit_exact_with_and_without_overlay() {
    let eval = eval_2m();
    let p = eval.projection().clone();
    let ov = overlay(&specimen());
    let mut kinds = HashSet::new();
    for dir in [
        PROCESS_VOLCANO_DIR,
        PROCESS_PORPHYRY_DIR,
        PROCESS_CRATER_DIR,
        PROCESS_KARST_DIR,
        [0.35, 0.45, 1.0],
        [0.6, 0.1, 1.0],
    ] {
        let (cx, cz) = chunk_of(&p, dir);
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (-1, -1), (37, -11)] {
            for ov in [None, Some(&ov)] {
                let c = parity(&eval, cx + dx, cz + dz, ov);
                for s in &c.sections {
                    kinds.insert(std::mem::discriminant(&s.content));
                }
            }
        }
    }
    assert_eq!(
        kinds.len(),
        3,
        "EmptyAir, SingleValue and Mixed all exercised"
    );
}

#[test]
fn overlapping_volcanoes_combine_by_envelope_not_sum() {
    let mut model = (*specimen()).clone();
    // Duplicate the existing volcano record at the same centre so two 2,400 m cones overlap 100%.
    let mut dup = model
        .anchored_headers
        .iter()
        .find(|r| r.kind_id == deeptime_model::AnchoredKindId(0x0002_0001))
        .expect("specimen contains a volcano")
        .clone();
    let payload = model
        .anchored_payloads
        .get(&dup.stable_id)
        .expect("volcano payload")
        .clone();
    dup.stable_id = deeptime_model::StableId(dup.stable_id.0 ^ 0xBEEF);
    model.anchored_payloads.insert(dup.stable_id, payload);
    model.anchored_headers.push(dup);

    let p = projection(2_097_152, VerticalBudget::orbis_radial_191());
    let single = MaterialEvaluator::new(specimen(), p.clone()).unwrap();
    let doubled = MaterialEvaluator::new(std::sync::Arc::new(model), p.clone()).unwrap();
    let (bx, bz) = p.dir_to_block(super::math::unit3(PROCESS_VOLCANO_DIR));
    let s_col = single.evaluate_base_column(bx, bz).unwrap();
    let d_col = doubled.evaluate_base_column(bx, bz).unwrap();
    assert!(
        (d_col.elevation_m - s_col.elevation_m).abs() < 1e-6,
        "overlapping identical volcanoes must merge by envelope, not stack: single={}, doubled={}",
        s_col.elevation_m,
        d_col.elevation_m
    );
    let (lo, hi) = doubled.query_surface_bounds(4, 0.0, 1.0, 0.0, 1.0).unwrap();
    assert!(
        (d_col.surface_y as f32) >= lo && (d_col.surface_y as f32) <= hi,
        "surface {} outside envelope ({lo}, {hi})",
        d_col.surface_y
    );
    parity(&doubled, bx.div_euclid(16), bz.div_euclid(16), None);
}

#[test]
fn nyquist_band_limit_silences_coarse_world_noise_and_keeps_ore_local() {
    // At face_size = 512 (circumference = 2048, ~19.5 km/block), 20 km detail noise and
    // 14-28 km alpine waves fall below the 4-block Nyquist floor and must vanish completely.
    let p_small = projection(2_048, VerticalBudget::tall_80());
    let eval_small = MaterialEvaluator::new(specimen(), p_small.clone()).unwrap();
    let (bx, bz) = p_small.dir_to_block(super::math::unit3([0.35, 0.45, 1.0]));
    let col = eval_small.evaluate_base_column(bx, bz).unwrap();
    // Macro elevation equals bilinear field with zero aliased detail jitter.
    let raw = eval_small.elevation_at_dir(col.dir_unit);
    assert!(
        (col.macro_elevation_m - raw).abs() < 1e-9,
        "coarse world detail must match band-limited elevation_at_dir"
    );
    // Ore deposits stay localized on coarse worlds instead of inflating to 48-block carpets.
    let (ox, oz) = p_small.dir_to_block(super::math::unit3(PROCESS_PORPHYRY_DIR));
    let center = eval_small.evaluate_base_column(ox, oz).unwrap();
    let far = eval_small.evaluate_base_column(ox + 20, oz).unwrap();
    assert!(center.ore.is_some(), "ore body must still exist at its site");
    assert!(
        far.ore.is_none() || far.ore.unwrap().stable_id != center.ore.unwrap().stable_id,
        "ore body must not inflate past 20 blocks radius on a 512-face world"
    );
    parity(&eval_small, bx.div_euclid(16), bz.div_euclid(16), None);
}

#[test]
fn routed_rivers_are_bank_contained_with_zero_floating_hillside_water() {
    // Playable 16k circumference (face_size = 4096) with tall overworld vertical budget.
    let mut vb = VerticalBudget::tall_80();
    vb.min_y = -256;
    vb.max_y = 767;
    vb.sea_level_y = 319;
    vb.land_m_per_unit = 14.88;
    vb.ocean_m_per_unit = 30.0;
    let p_16k = projection(16_384, vb);
    let eval_16k = MaterialEvaluator::new(specimen(), p_16k.clone()).unwrap();
    let (bx0, bz0) = p_16k.dir_to_block(super::math::unit3([0.1, -0.2, 1.0]));
    let mut checked_rivers = 0usize;
    for dz in -120..=120 {
        for dx in -120..=120 {
            let b = eval_16k.evaluate_base_column(bx0 + dx * 3, bz0 + dz * 3).unwrap();
            if b.inland == Some(InlandWater::River) {
                checked_rivers += 1;
                // Water surface must sit strictly incised below the smooth valley floor.
                let water_m =
                    super::projection::y_to_elev_m(p_16k.vertical(), b.fill_top_y as f64 + 0.5);
                assert!(
                    water_m <= b.macro_elevation_m + p_16k.vertical().land_m_per_unit,
                    "floating hillside river at ({}, {}): water={water_m:.1} macro={:.1}",
                    bx0 + dx * 3,
                    bz0 + dz * 3,
                    b.macro_elevation_m
                );
                // Adjacent block along X must not jump >2 blocks in water level.
                let nb = eval_16k
                    .evaluate_base_column(bx0 + dx * 3 + 1, bz0 + dz * 3)
                    .unwrap();
                if nb.inland == Some(InlandWater::River) {
                    assert!(
                        (b.fill_top_y - nb.fill_top_y).abs() <= 2,
                        "river water step too steep: {} vs {}",
                        b.fill_top_y,
                        nb.fill_top_y
                    );
                }
            }
        }
    }
    assert!(
        checked_rivers > 0,
        "expected routed river columns on 16k Earth wet basin"
    );
    parity(&eval_16k, bx0.div_euclid(16), bz0.div_euclid(16), None);
}
