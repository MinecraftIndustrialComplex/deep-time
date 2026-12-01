// SPDX-License-Identifier: MPL-2.0
//! Cross-module v3 tests: mega-world precision, seam continuity, isometry equivariance,
//! cylindrical isotropy, 80/191-section chunk compilation, base/overlay separation, LOD
//! envelopes, and fixture planets.

use super::evaluator::*;
use super::fixtures::*;
use super::lod::sample_lod_cell;
use super::math::{angle_between, splitmix64};
use super::projection::*;
use deeptime_live::{LiveGridSpec, LiveOverlaySnapshot, TracerClass, TracerLayer};
use deeptime_model::{
    ErrorCode, InteriorLayerKind, PlanetId, ProjectionKind, ReadModel, Realization, VerticalBudget,
};
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

const EARTH_R: f64 = 6_371_000.0;

fn two_age(epoch: u64) -> Arc<ReadModel> {
    static E1: OnceLock<Arc<ReadModel>> = OnceLock::new();
    static E2: OnceLock<Arc<ReadModel>> = OnceLock::new();
    let cell = if epoch == 1 { &E1 } else { &E2 };
    cell.get_or_init(|| Arc::new(two_age_specimen(epoch).expect("fixture builds")))
        .clone()
}

fn realization(kind: ProjectionKind, c: i64, vb: VerticalBudget) -> Realization {
    let mut r = Realization::orbis_mega(c);
    r.projection = kind;
    r.vertical = vb;
    r
}

fn evaluator(model: Arc<ReadModel>, r: Realization, band: i64) -> MaterialEvaluator {
    let mut p = WorldProjection::new(r, model.body_params.radius_m).unwrap();
    if band > 0 {
        p.set_seam_band_width(band).unwrap();
    }
    MaterialEvaluator::new(model, p).unwrap()
}

fn orbis(c: i64, band: i64) -> MaterialEvaluator {
    evaluator(two_age(1), Realization::orbis_mega(c), band)
}

/// Net block at the centre of the +Z tile (the two-age ore site).
fn ore_block(s: i64) -> (i64, i64) {
    (s / 2, s + s / 2)
}

// ---------------------------------------------------------------------------------------------
// Mega-world precision, seams, and isometry equivariance
// ---------------------------------------------------------------------------------------------

#[test]
fn cube_net_i64_f64_precision_at_64k_and_2m_blocks() {
    for c in [65_536i64, 2_097_152] {
        let ev = orbis(c, 0);
        let p = ev.projection();
        let s = p.face_size();
        let (bx0, bz) = if c > 1_000_000 {
            (2_000_000, s + s / 2 + 3)
        } else {
            (3 * s + 7_000, s + s / 2 + 3)
        };
        let step = std::f64::consts::FRAC_PI_2 / s as f64;
        let mut prev_dir = None;
        let mut prev_ang: Option<f64> = None;
        let mut elevs = Vec::new();
        for bx in bx0 - 3..bx0 + 4 {
            let pt = p.block_to_sphere(bx, bz).unwrap();
            if let Some(d) = prev_dir {
                let a = angle_between(d, pt.dir_unit);
                assert!(a > 0.5 * step && a < 1.01 * step, "c={c} bx={bx}: {a}");
                if let Some(pa) = prev_ang {
                    // Smooth: consecutive steps agree to ~1e-6 relative (no striping).
                    assert!((a - pa).abs() < 1e-6 * pa, "c={c} bx={bx}: {a} vs {pa}");
                }
                prev_ang = Some(a);
            }
            prev_dir = Some(pt.dir_unit);
            elevs.push(ev.evaluate_base_column(bx, bz).unwrap().elevation_m);
        }
        let distinct: BTreeSet<u64> = elevs.iter().map(|e| e.to_bits()).collect();
        assert_eq!(
            distinct.len(),
            elevs.len(),
            "every block has its own elevation"
        );
        for w in elevs.windows(2) {
            assert!((w[1] - w[0]).abs() < 5.0, "c={c}: elevation jump {w:?}");
        }
    }
}

#[test]
fn glued_seams_are_continuous_at_64k_and_2m() {
    for c in [65_536i64, 2_097_152] {
        let ev = orbis(c, 64);
        let p = ev.projection();
        let s = p.face_size();
        let step = std::f64::consts::FRAC_PI_2 / s as f64;
        let pairs = [
            ((s + 40, s), (s + 40, s - 1)),
            ((s - 1, 40), (s, 40)),
            ((2 * s + 40, s), (2 * s + 40, s - 1)),
            ((3 * s + 40, s), (3 * s + 40, s - 1)),
            ((0, 40), (-1, 40)),
            ((s + 40, 2 * s - 1), (s + 40, 2 * s)),
            ((2 * s + 40, 2 * s - 1), (2 * s + 40, 2 * s)),
            ((3 * s + 40, 2 * s - 1), (3 * s + 40, 2 * s)),
            ((s - 1, 2 * s + 40), (s, 2 * s + 40)),
            ((4 * s - 1, s + 9), (4 * s, s + 9)),
        ];
        for (a, b) in pairs {
            let ca = ev.evaluate_base_column(a.0, a.1).unwrap();
            let cb = ev.evaluate_base_column(b.0, b.1).unwrap();
            let ang = angle_between(ca.dir_unit, cb.dir_unit);
            assert!(ang < 1.01 * step && ang > 0.5 * step, "c={c} {a:?}/{b:?}");
            assert!(
                (ca.elevation_m - cb.elevation_m).abs() < 25.0,
                "c={c} {a:?}/{b:?}"
            );
        }
        // Outside the band the void is an explicit error.
        let err = ev.evaluate_base_column(2 * s + s / 2, s / 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidConfig);
        assert!(ev.evaluate_base_column(5, 3 * s).is_err());
    }
}

#[test]
fn seam_band_synthesis_is_isometry_equivariant() {
    let ev = orbis(65_536, 48);
    let p = ev.projection();
    let s = p.face_size();
    let mut seen = BTreeSet::new();
    let probes = [
        (s + 30, s - 3),     // north tile 1, +Y content
        (s + 2, 20),         // north tile 1, +X content
        (2 * s + 77, s - 9), // north tile 2, half turn
        (3 * s + 500, s - 5),
        (4 * s - 2, 900),
        (s + 30, 2 * s + 2), // south mirrors
        (s + 4, 3 * s - 30),
        (2 * s + 9, 2 * s + 40),
        (3 * s + 11, 2 * s + 1),
        (-5, s + 100), // pure wrap
    ];
    for (bx, bz) in probes {
        let pv = p.block_to_sphere(bx, bz).unwrap();
        let pc = p.block_to_sphere(pv.canonical_bx, pv.canonical_bz).unwrap();
        assert_eq!(pc.isometry, CellIsometry::translation(0, 0));
        assert_eq!(
            pv.isometry.apply(bx, bz),
            (pv.canonical_bx, pv.canonical_bz)
        );
        seen.insert(pv.isometry.turn.degrees());
        // Same direction, bit for bit; the metric rotates with the lattice.
        assert_eq!(pv.dir_unit, pc.dir_unit);
        let l = pv.isometry.turn.matrix();
        for (jv, jc) in pv.jacobian_m_per_unit.iter().zip(&pc.jacobian_m_per_unit) {
            for (k, got) in jv.iter().enumerate() {
                let want = jc[0] * l[0][k] as f64 + jc[1] * l[1][k] as f64;
                assert_eq!(*got, want);
            }
        }
        // Synthesis: base column and voxels identical bit for bit.
        let bv = ev.evaluate_base_column(bx, bz).unwrap();
        let bc = ev
            .evaluate_base_column(pv.canonical_bx, pv.canonical_bz)
            .unwrap();
        assert_eq!(bv, bc, "band block ({bx}, {bz})");
        for y in [
            bc.surface_y + 3,
            bc.surface_y,
            bc.surface_y - 7,
            bc.moho_y,
            -1000,
        ] {
            assert_eq!(
                ev.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap(),
                ev.evaluate_voxel_with_overlay(pv.canonical_bx, y, pv.canonical_bz, None)
                    .unwrap()
            );
        }
    }
    assert_eq!(seen, BTreeSet::from([0, 90, 180, 270]));

    // A whole band chunk equals its canonical columns.
    let chunk = ev
        .compile_chunk_sections((s + 32) / 16, (s - 16) / 16, None)
        .unwrap();
    for lz in (0..16).step_by(5) {
        for lx in (0..16).step_by(5) {
            let (bx, bz) = (s + 32 + lx as i64, s - 16 + lz as i64);
            let cell = p.canonicalize(bx, bz).unwrap();
            let base = ev
                .evaluate_base_column(cell.canonical_bx, cell.canonical_bz)
                .unwrap();
            assert_eq!(chunk.ocean_floor_y[lx + 16 * lz], base.ocean_floor_y);
            let y = base.ocean_floor_y - 2;
            let want = ev
                .evaluate_voxel_with_overlay(cell.canonical_bx, y, cell.canonical_bz, None)
                .unwrap();
            assert_eq!(chunk.voxel(lx, y, lz).unwrap(), want);
        }
    }
}

#[test]
fn equatorial_strip_wraps_by_translation_and_matches_the_belt() {
    let model = two_age(1);
    let c = 65_536;
    let strip = WorldProjection::new(
        realization(
            ProjectionKind::EquatorialStrip,
            c,
            VerticalBudget::orbis_radial_191(),
        ),
        EARTH_R,
    )
    .unwrap();
    let net = WorldProjection::new(Realization::orbis_mega(c), EARTH_R).unwrap();
    let s = strip.face_size();
    assert_eq!(strip.z_range(), (-s / 2, s / 2));
    for (bx, bz) in [(0, 0), (12_345, -s / 2), (c - 1, s / 2 - 1), (40_000, 17)] {
        let a = strip.block_to_sphere(bx, bz).unwrap();
        let b = net.block_to_sphere(bx, bz + 3 * s / 2).unwrap();
        assert_eq!(a.dir_unit, b.dir_unit);
        let w = strip.block_to_sphere(bx + 3 * c, bz).unwrap();
        assert_eq!(w.dir_unit, a.dir_unit);
        assert_eq!(w.isometry.turn, QuarterTurn::R0);
    }
    assert!(strip.block_to_sphere(0, s / 2).is_err());
    let ev = MaterialEvaluator::new(model, strip).unwrap();
    ev.compile_chunk_sections(3, -2, None).unwrap();
}

#[test]
fn cylindrical_w_by_half_w_is_isotropic_at_the_equator() {
    let w = 65_536i64;
    let p = WorldProjection::new(
        realization(ProjectionKind::Cylindrical, w, VerticalBudget::tall_80()),
        EARTH_R,
    )
    .unwrap();
    assert_eq!(p.z_range(), (-w / 4, w / 4));
    let unit_m = 2.0 * std::f64::consts::PI * EARTH_R / w as f64;
    let eq = p.block_to_sphere(1234, 0).unwrap().jacobian_m_per_unit;
    assert!((eq[0][0] / eq[1][1]).abs() - 1.0 < 1e-6);
    assert!(((eq[0][0] / eq[1][1]).abs() - 1.0).abs() < 1e-6);
    assert!(eq[0][1].abs() < 1e-9 * unit_m && eq[1][0].abs() < 1e-9 * unit_m);
    // 60 degrees north: lat = (10922.5 / 65536) * 2 pi.
    let bz = -10_923;
    let lat = (10_922.5 / w as f64) * 2.0 * std::f64::consts::PI;
    let j = p.block_to_sphere(77, bz).unwrap().jacobian_m_per_unit;
    let stretch = (j[1][1] / j[0][0]).abs();
    assert!(
        (stretch - 2.0).abs() < 1e-3,
        "east-west map stretch {stretch}"
    );
    assert!((j[0][0].abs() - unit_m * lat.cos()).abs() < 1e-9 * unit_m);
    assert!((j[1][1].abs() - unit_m).abs() < 1e-9 * unit_m);
    // Full turn in x, half turn in z.
    let a = p.block_to_sphere(0, 0).unwrap().dir_unit;
    let b = p.block_to_sphere(w / 2, 0).unwrap().dir_unit;
    assert!((angle_between(a, b) - std::f64::consts::PI).abs() < 1e-3);
    let north = p.block_to_sphere(0, -w / 4).unwrap().dir_unit;
    assert!(north[1] > 0.99999);
}

// ---------------------------------------------------------------------------------------------
// Chunk compiler over 80 and 191 sections
// ---------------------------------------------------------------------------------------------

fn kind_rank(k: VoxelKind) -> u8 {
    match k {
        VoxelKind::Air | VoxelKind::Snow | VoxelKind::Water => 0,
        VoxelKind::Ice | VoxelKind::Bedrock => 1,
        VoxelKind::Mantle => 2,
        VoxelKind::OuterCoreLiquid => 3,
        VoxelKind::InnerCoreSolid => 4,
    }
}

fn check_deep_chunk(vb: VerticalBudget, expected_sections: usize) {
    let c = 65_536;
    let ev = evaluator(
        two_age(1),
        realization(ProjectionKind::CubeCrossNet, c, vb),
        0,
    );
    let (bx, bz) = ore_block(c / 4);
    let chunk = ev.compile_chunk_sections(bx / 16, bz / 16, None).unwrap();
    assert_eq!(chunk.sections.len(), expected_sections);
    assert_eq!(chunk.min_y, vb.min_y);
    let top = chunk.sections.last().unwrap();
    assert_eq!(top.content, SectionContent::EmptyAir);
    let single = |k: VoxelKind| {
        chunk
            .sections
            .iter()
            .any(|s| matches!(&s.content, SectionContent::SingleValue(v) if v.kind == k))
    };
    assert!(single(VoxelKind::InnerCoreSolid), "inner core section");
    assert!(single(VoxelKind::OuterCoreLiquid), "outer core section");
    assert!(single(VoxelKind::Mantle), "mantle section");
    assert!(
        chunk
            .sections
            .iter()
            .any(|s| matches!(s.content, SectionContent::Mixed(_))),
        "surface section is mixed"
    );
    assert!(matches!(
        &chunk.sections[0].content,
        SectionContent::SingleValue(v) if v.kind == VoxelKind::InnerCoreSolid
    ));
    // Every column descends crust -> mantle -> outer core -> inner core in order.
    for (lx, lz) in [(0usize, 0usize), (7, 11), (15, 15)] {
        let mut rank = 0;
        let mut kinds = BTreeSet::new();
        for y in (vb.min_y..=vb.max_y).rev() {
            let v = chunk.voxel(lx, y, lz).unwrap();
            let r = kind_rank(v.kind);
            assert!(r >= rank || v.is_cave, "kind order at y={y}: {:?}", v.kind);
            rank = rank.max(r);
            kinds.insert(r);
        }
        assert_eq!(kinds, BTreeSet::from([0, 1, 2, 3, 4]));
    }
    // Reported interfaces agree with the voxel layers.
    let base = ev.evaluate_base_column(bx, bz).unwrap();
    assert!(base.moho_y < base.ocean_floor_y && base.cmb_y < base.moho_y);
    assert!(base.icb_y < base.cmb_y && base.icb_y > vb.min_y);
    use InteriorLayerKind as L;
    assert_eq!(ev.layer_at(&base, base.moho_y + 2), L::Crust);
    assert_eq!(ev.layer_at(&base, base.moho_y - 1), L::LithosphericMantle);
    assert_eq!(ev.layer_at(&base, base.cmb_y + 2), L::AsthenosphericMantle);
    assert_eq!(ev.layer_at(&base, base.cmb_y - 1), L::OuterCoreLiquid);
    assert_eq!(ev.layer_at(&base, base.icb_y + 2), L::OuterCoreLiquid);
    assert_eq!(ev.layer_at(&base, base.icb_y - 1), L::InnerCoreSolid);
    // Deterministic recompilation.
    assert_eq!(
        chunk,
        ev.compile_chunk_sections(bx / 16, bz / 16, None).unwrap()
    );
}

#[test]
fn compile_chunk_sections_80_section_budget() {
    check_deep_chunk(VerticalBudget::tall_80(), 80);
}

#[test]
fn compile_chunk_sections_191_section_orbis_budget() {
    check_deep_chunk(VerticalBudget::orbis_radial_191(), 191);
}

#[test]
fn multishell_budget_compiles_shell_zero_down_to_the_cmb() {
    let mut vb = VerticalBudget::tall_80();
    vb.depth_mode = deeptime_model::DepthMode::MultiShell;
    let ev = evaluator(
        two_age(1),
        realization(ProjectionKind::CubeCrossNet, 65_536, vb),
        0,
    );
    let (bx, bz) = ore_block(16_384);
    let chunk = ev.compile_chunk_sections(bx / 16, bz / 16, None).unwrap();
    let bottom = chunk.voxel(3, vb.min_y, 3).unwrap();
    assert_eq!(bottom.kind, VoxelKind::Mantle);
    assert!(chunk
        .sections
        .iter()
        .all(|s| !matches!(&s.content, SectionContent::SingleValue(v) if v.kind == VoxelKind::OuterCoreLiquid)));
}

// ---------------------------------------------------------------------------------------------
// Base vs overlay
// ---------------------------------------------------------------------------------------------

fn snapshot(
    planet_id: PlanetId,
    epoch: u64,
    snow: f32,
    ice: f32,
    fallout: f32,
) -> LiveOverlaySnapshot {
    let grid = LiveGridSpec::new(16).unwrap();
    let n = grid.cell_count();
    LiveOverlaySnapshot {
        grid,
        planet_id,
        planet_radius_m: EARTH_R,
        overlay_epoch: epoch,
        elapsed_days: 10 * epoch,
        applied_cmd_seq: epoch,
        temp_k: vec![265.0; n],
        snow_depth_m: vec![snow; n],
        sea_ice_m: vec![ice; n],
        solar_flux_mult: vec![1.0; n],
        aerosol_optical_depth: vec![0.0; n],
        magma_glow: vec![0.0; n],
        tracers: vec![TracerLayer {
            name: "cs137".to_string(),
            class: TracerClass::Fallout,
            airborne_kg_m2: vec![0.0; n],
            deposited_kg_m2: vec![fallout; n],
        }],
        magma_pulses: Vec::new(),
    }
}

#[test]
fn live_overlay_never_alters_base_columns_or_the_read_model() {
    let model = two_age(1);
    let id_before = model.compute_planet_id();
    let ev = evaluator(model.clone(), Realization::orbis_mega(65_536), 0);
    let pid = ev.view().planet_id;
    let quiet = snapshot(pid, 1, 0.0, 0.0, 0.0);
    let storm = snapshot(pid, 2, 2.4, 1.0, 5.0);
    let (bx, bz) = ore_block(16_384);
    let base = ev.evaluate_base_column(bx, bz).unwrap();
    let a = ev
        .evaluate_column_with_overlay(bx, bz, Some(&quiet))
        .unwrap();
    let b = ev
        .evaluate_column_with_overlay(bx, bz, Some(&storm))
        .unwrap();
    assert_eq!(a.base, base);
    assert_eq!(b.base, base);
    assert!(base.fluid.is_none(), "ore site is land");
    assert_eq!(a.surface_y, base.surface_y);
    assert_eq!(b.snow_voxels, 1);
    assert_eq!(b.surface_y, base.surface_y + 1);
    let snow = ev
        .evaluate_voxel_with_overlay(bx, base.surface_y + 1, bz, Some(&storm))
        .unwrap();
    assert_eq!(snow.kind, VoxelKind::Snow);
    assert_eq!(snow.fallout_kg_m2, 5.0);
    assert_eq!(
        ev.evaluate_voxel_with_overlay(bx, base.surface_y + 1, bz, None)
            .unwrap()
            .kind,
        VoxelKind::Air
    );
    // Sea ice caps an ocean column without moving its surface.
    let s = 16_384;
    let ocean = (0..4 * s)
        .step_by(997)
        .map(|x| (x, s + s / 2))
        .find(|&(x, z)| ev.evaluate_base_column(x, z).unwrap().fluid.is_some())
        .expect("fixture has ocean on the belt");
    let oc = ev
        .evaluate_column_with_overlay(ocean.0, ocean.1, Some(&storm))
        .unwrap();
    assert_eq!(oc.surface_y, oc.base.surface_y);
    assert_eq!(oc.sea_ice_voxels, 1);
    let sea_top = VerticalBudget::orbis_radial_191().sea_level_y - 1;
    let ice = ev
        .evaluate_voxel_with_overlay(ocean.0, sea_top, ocean.1, Some(&storm))
        .unwrap();
    assert_eq!(ice.kind, VoxelKind::Ice);
    let water = ev
        .evaluate_voxel_with_overlay(ocean.0, sea_top, ocean.1, Some(&quiet))
        .unwrap();
    assert_eq!(water.kind, VoxelKind::Water);
    // Pins and the ReadModel hash are untouched.
    assert_eq!(model.compute_planet_id(), id_before);
    assert_eq!(ev.view().overlay_epoch, 0);
    let chunk = ev
        .compile_chunk_sections(bx / 16, bz / 16, Some(&storm))
        .unwrap();
    assert_eq!(chunk.view.overlay_epoch, 2);
    assert_eq!(chunk.view.planet_id, id_before);
    // An overlay of another planet is rejected, never silently composed.
    let foreign = snapshot(two_age(2).compute_planet_id(), 1, 0.0, 0.0, 0.0);
    assert!(
        ev.evaluate_column_with_overlay(bx, bz, Some(&foreign))
            .is_err()
    );
    assert!(ev.compile_chunk_sections(0, 0, Some(&foreign)).is_err());
}

// ---------------------------------------------------------------------------------------------
// LOD and supercruise bounds
// ---------------------------------------------------------------------------------------------

#[test]
fn lod_levels_stay_within_their_declared_envelopes() {
    for c in [65_536i64, 2_097_152] {
        let ev = orbis(c, 0);
        let s = c / 4;
        let (bx, bz) = ore_block(s);
        let mut rng = 0xC0FFEEu64 ^ c as u64;
        for level in [0u8, 2, 4, 8, 12, 14] {
            let lod = sample_lod_cell(&ev, level, bx + 3, bz - 5, None).unwrap();
            assert_eq!(lod.stride, 1 << level);
            assert!(lod.envelope_min_y <= lod.surface_y as f32);
            assert!(lod.envelope_max_y >= lod.surface_y as f32);
            let samples = if level == 0 { 1 } else { 48 };
            for _ in 0..samples {
                rng = splitmix64(rng);
                let dx = (rng % lod.stride as u64) as i64;
                let dz = ((rng >> 32) % lod.stride as u64) as i64;
                let (x, z) = (lod.origin_bx + dx, lod.origin_bz + dz);
                let Ok(col) = ev.evaluate_base_column(x, z) else {
                    continue;
                };
                let h = col.surface_y as f32;
                assert!(
                    h >= lod.envelope_min_y && h <= lod.envelope_max_y,
                    "c={c} L{level} block ({x}, {z}) y={h} outside {:?}",
                    (lod.envelope_min_y, lod.envelope_max_y)
                );
                assert!((lod.surface_y as f32 - h).abs() <= lod.error_bound());
            }
        }
        assert!(sample_lod_cell(&ev, 15, bx, bz, None).is_err());
    }
}

#[test]
fn query_surface_bounds_encloses_every_level0_sample() {
    let ev = orbis(65_536, 0);
    let s = 16_384i64;
    let p = ev.projection();
    let mut rng = 0xB0B5u64;
    for (face, u0, u1, v0, v1) in [
        (4u8, 0.40, 0.60, 0.40, 0.60),
        (4, 0.0, 1.0, 0.0, 1.0),
        (0, 0.0, 0.05, 0.9, 1.0),
        (2, 0.3, 0.31, 0.7, 0.72),
    ] {
        let (lo, hi) = ev.query_surface_bounds(face, u0, u1, v0, v1).unwrap();
        assert!(lo <= hi);
        let (col, row) = match face {
            4 => (0, 1),
            0 => (1, 1),
            _ => (0, 0),
        };
        let mut hits = 0;
        for _ in 0..400 {
            rng = splitmix64(rng);
            let lx = (rng % s as u64) as i64;
            let lz = ((rng >> 32) % s as u64) as i64;
            let (u, v) = ((lx as f64 + 0.5) / s as f64, (lz as f64 + 0.5) / s as f64);
            if u < u0 || u > u1 || v < v0 || v > v1 {
                continue;
            }
            hits += 1;
            let pt = p.block_to_sphere(col * s + lx, row * s + lz).unwrap();
            assert_eq!(pt.face, face);
            let y = ev
                .evaluate_base_column(col * s + lx, row * s + lz)
                .unwrap()
                .surface_y as f32;
            assert!(
                y >= lo && y <= hi,
                "face {face} block y={y} outside ({lo}, {hi})"
            );
        }
        if u1 - u0 > 0.1 {
            assert!(hits > 0);
        }
    }
    assert!(ev.query_surface_bounds(6, 0.0, 1.0, 0.0, 1.0).is_err());
    assert!(ev.query_surface_bounds(1, 0.6, 0.5, 0.0, 1.0).is_err());
}

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

#[test]
fn two_age_specimen_epochs_are_distinct_and_geologically_consistent() {
    let e1 = two_age(1);
    let e2 = two_age(2);
    assert_ne!(e1.compute_planet_id(), e2.compute_planet_id());
    assert_eq!(
        e1.compute_planet_id(),
        two_age_specimen(1).unwrap().compute_planet_id()
    );
    assert!(two_age_specimen(3).is_err());
    let r = Realization::orbis_mega(65_536);
    let ev1 = evaluator(e1.clone(), r.clone(), 0);
    let ev2 = evaluator(e2.clone(), r, 0);
    assert_ne!(ev1.view(), ev2.view());
    assert_eq!(ev1.view().base_epoch, 1);
    let (bx, bz) = ore_block(16_384);

    // Active ore at epoch 1, tombstoned (record kept) at epoch 2.
    let b1 = ev1.evaluate_base_column(bx, bz).unwrap();
    let b2 = ev2.evaluate_base_column(bx, bz).unwrap();
    let ore = b1.ore.expect("epoch-1 ore site is active");
    assert!(ore.grade > 0.8);
    assert!(b2.ore.is_none());
    let tomb = e2
        .anchored_headers
        .iter()
        .find(|h| h.stable_id == ore.stable_id)
        .expect("tombstone record survives");
    assert!(tomb.death_time_s.is_some_and(|t| t <= e2.sim_time_s));
    let skarn = e1.material_catalog.resolve("skarn").unwrap();
    let y = b1.ocean_floor_y - 3;
    let v1 = ev1.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap();
    let v2 = ev2.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap();
    assert!(v1.is_cave || (v1.material_id == Some(skarn) && v1.ore_grade > 0.8));
    assert!(v2.ore_grade == 0.0 && v2.material_id != Some(skarn));
    assert!(e2.events.iter().any(|e| e.kind == "mineral.ore_eroded"));

    // Erosion lowered the land.
    assert!(b2.elevation_m < b1.elevation_m);

    // The intrusive contact moved: some block is granite at depth in one epoch only.
    let granite = e1.material_catalog.resolve("granite").unwrap();
    // The contacts sit ~0.02 rad (~208 blocks) north of the ore row, 0.06 / 0.08 rad east.
    let probe = |ev: &MaterialEvaluator, x: i64| {
        let b = ev.evaluate_base_column(x, bz - 208).unwrap();
        b.contact.is_some_and(|c| c.material == granite)
    };
    let hits1 = (bx..bx + 1_100)
        .step_by(10)
        .filter(|&x| probe(&ev1, x))
        .count();
    assert!(
        hits1 > 0,
        "epoch-1 contact footprint is crossed by the probe row"
    );
    let moved = (bx..bx + 1_100)
        .step_by(10)
        .any(|x| probe(&ev1, x) != probe(&ev2, x));
    assert!(moved, "contact footprint must differ between epochs");

    // Dipping strata: the dip domain offsets bed boundaries along its azimuth.
    let west = ev1.evaluate_base_column(bx - 200, bz).unwrap();
    let east = ev1.evaluate_base_column(bx + 200, bz).unwrap();
    assert!(west.dip_offset_m != 0.0 && east.dip_offset_m != 0.0);
    assert!((west.dip_offset_m - east.dip_offset_m).abs() > 1.0);

    // Continental vs oceanic interiors.
    let s = 16_384;
    let ocean = (0..4 * s)
        .step_by(997)
        .map(|x| ev1.evaluate_base_column(x, s + s / 2).unwrap())
        .find(|b| b.fluid.is_some())
        .unwrap();
    assert!(ocean.interior.moho_depth_m < 10_000.0);
    assert!(b1.interior.moho_depth_m > 30_000.0);
}

#[test]
fn fantasy_channel_specimen_couples_through_the_material_catalog() {
    let model = Arc::new(fantasy_channel_specimen().unwrap());
    assert_eq!(model.spec.extension_channels.len(), 1);
    model.field_catalog.get_by_name(AETHER_FIELD).unwrap();
    let ev = evaluator(model.clone(), Realization::orbis_mega(65_536), 0);
    let (bx, bz) = ore_block(16_384);
    let base = ev.evaluate_base_column(bx, bz).unwrap();
    assert!(base.extension_heat_flux_w_m2 > 0.0);
    assert!(base.extension_density_offset_kg_m3 < 0.0);
    let crystal = model.material_catalog.resolve("aether_crystal").unwrap();
    let y = base.ocean_floor_y - 2;
    let v = ev.evaluate_voxel_with_overlay(bx, y, bz, None).unwrap();
    assert!(v.is_cave || v.material_id == Some(crystal));
    // Removing the coupling is an explicit catalog error, never a silent skip.
    let mut broken = (*model).clone();
    broken.material_catalog.couplings.clear();
    let p = WorldProjection::new(Realization::orbis_mega(65_536), EARTH_R).unwrap();
    let err = MaterialEvaluator::new(Arc::new(broken), p).err().unwrap();
    assert_eq!(err.code, ErrorCode::CatalogValidation);
    assert_ne!(model.compute_planet_id(), two_age(1).compute_planet_id());
}

#[test]
fn non_silicate_ice_specimen_is_ice_all_the_way_down_the_shell() {
    let model = Arc::new(non_silicate_ice_specimen().unwrap());
    assert_eq!(model.spec.preset_name, "europa_ice");
    let r = model.body_params.radius_m;
    // Radius mismatch is rejected.
    let wrong = WorldProjection::new(Realization::orbis_mega(65_536), EARTH_R).unwrap();
    assert!(MaterialEvaluator::new(model.clone(), wrong).is_err());
    let ev = evaluator(model.clone(), Realization::orbis_mega(65_536), 0);
    assert!((ev.projection().planet_radius_m() - r).abs() < 1e-9);
    let s = 16_384;
    let water_ice = model.material_catalog.resolve("water_ice").unwrap();
    let mut saw_ice_rock = false;
    let mut saw_frozen_sea = false;
    for x in (0..4 * s).step_by(1_531) {
        let b = ev.evaluate_base_column(x, s + s / 2).unwrap();
        if b.fluid == Some(VoxelKind::Ice) {
            saw_frozen_sea = true;
        }
        assert_ne!(b.fluid, Some(VoxelKind::Water), "102 K seas are frozen");
        let y = b.radial.y_at_depth(5_000.0).floor() as i32;
        let v = ev
            .evaluate_voxel_with_overlay(x, y, s + s / 2, None)
            .unwrap();
        if v.kind == VoxelKind::Ice && v.material_id == Some(water_ice) {
            saw_ice_rock = true;
        }
    }
    assert!(saw_ice_rock);
    assert!(saw_frozen_sea);
    let (bx, bz) = ore_block(s);
    let chunk = ev.compile_chunk_sections(bx / 16, bz / 16, None).unwrap();
    assert_eq!(chunk.sections.len(), 191);
    assert!(chunk.sections.iter().any(|sec| matches!(
        &sec.content,
        SectionContent::SingleValue(v) if v.kind == VoxelKind::OuterCoreLiquid
    )));
}
