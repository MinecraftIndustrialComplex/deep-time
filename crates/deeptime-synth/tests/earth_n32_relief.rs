// SPDX-License-Identifier: MPL-2.0
//! Relief sanity of a real coupled-engine archive under a small cube-net world.
//!
//! The archive is the `earth-n32` run (face resolution 32, 500 anchored landforms, ice sheets up
//! to 5 km thick). The realization is the one a 512-block-face Minecraft planet uses: one block
//! is about 19.5 km across and 38 m tall, so every horizontal feature is squeezed about 500 times
//! harder than its relief. That is where landform stacking, slope-widened footprints and the
//! ice-sheet margin used to produce flat-topped towers clipped at the top of the budget and
//! one-block ice walls on the coast.
//!
//! Ignored by default because it needs the archive. Run it with
//! `DEEPTIME_EARTH_N32_ARCHIVE=<store dir> cargo test --release -p deeptime-synth \
//!  --test earth_n32_relief -- --ignored --nocapture`.

use deeptime_format::v3::ContainerStore;
use deeptime_model::{ReadModel, Realization};
use deeptime_synth::v3::{
    BaseColumnSample, InlandWater, MaterialEvaluator, WorldProjection, elev_m_to_y,
    projection::net_tile_face,
};
use std::sync::Arc;

const ARCHIVE_ENV: &str = "DEEPTIME_EARTH_N32_ARCHIVE";
const FACE: i64 = 512;
const LEVEL_HEIGHT: i32 = 384;
const SEA_LEVEL_Y: i32 = 127;

/// The level-fitted realization of a `FACE`-block-face planet with `bands` radial bands of
/// `LEVEL_HEIGHT` blocks: peaks to 9,200 m and trenches to 7,200 m fitted inside band 0.
fn realization(bands: i32, wonders_min_footprint: f64) -> Realization {
    let above = f64::from((LEVEL_HEIGHT - 1 - SEA_LEVEL_Y).max(32));
    let below = f64::from(SEA_LEVEL_Y.max(32));
    let rule = |isotropic: bool, footprint: f64, dip: f64| {
        serde_json::json!({
            "isotropic_in_realized_units": isotropic,
            "min_footprint_units": footprint,
            "max_apparent_dip_exaggeration": dip,
        })
    };
    serde_json::from_value(serde_json::json!({
        "realization_version": 1,
        "projection": "cube_cross_net",
        "circumference_units": 4 * FACE,
        "so3_orientation": [0.0, 0.0, 0.0, 1.0],
        "vertical": {
            "min_y": -(bands - 1) * LEVEL_HEIGHT,
            "max_y": LEVEL_HEIGHT - 1,
            "sea_level_y": SEA_LEVEL_Y,
            "land_m_per_unit": (9_200.0 / (above - 16.0).max(16.0)).max(10.5),
            "ocean_m_per_unit": (7_200.0 / (below - 16.0).max(16.0)).max(30.0),
            "depth_mode": "single_radial_column",
        },
        "scale_policy": {
            "wonders": rule(true, wonders_min_footprint, 4.0),
            "strata_dips": rule(false, 1.0, 3.0),
            "faults": rule(false, 2.0, 3.0),
            "channels": rule(true, 8.0, 2.0),
            "caves": rule(true, 4.0, 1.5),
        },
        "max_lod_level": 14,
    }))
    .expect("realization JSON")
}

fn load_model() -> Arc<ReadModel> {
    let dir = std::env::var_os(ARCHIVE_ENV)
        .unwrap_or_else(|| panic!("{ARCHIVE_ENV} must name the earth-n32 store directory"));
    let dir = std::path::PathBuf::from(dir);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest.json"))
            .expect("manifest JSON");
    let epoch = manifest["epoch"].as_u64().expect("manifest epoch");
    Arc::new(
        ContainerStore::open(&dir)
            .expect("open store")
            .load_read_model(epoch)
            .expect("load read model"),
    )
}

/// What one column shows from above.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Top {
    Ocean,
    Land,
    Glacier,
    InlandWater,
}

#[derive(Clone, Copy)]
struct Column {
    surface_y: i32,
    solid_y: i32,
    /// Realized height of the smooth macro surface (the interpolated published elevation).
    macro_y: f32,
    top: Top,
}

/// The steepest 4-neighbour step of one class and where it is.
#[derive(Clone, Copy, Default)]
struct Step {
    blocks: i32,
    face: usize,
    at: (i64, i64),
}

impl Step {
    fn see(&mut self, blocks: i32, face: usize, at: (i64, i64)) {
        if blocks > self.blocks {
            *self = Self { blocks, face, at };
        }
    }
}

struct Survey {
    /// `surface_y` of every column, sorted.
    surface: Vec<i32>,
    /// `surface_y` of every column that is not open ocean, sorted.
    land: Vec<i32>,
    /// Columns whose top or solid floor sits on the top voxel of the budget.
    clamped: usize,
    highest: (i32, usize, (i64, i64), BaseColumnSample),
    /// Steepest step between any two neighbours.
    any_step: Step,
    /// Steepest step between an open-ocean column and a column that is not.
    coast_step: Step,
    /// Steepest step between a glacier column and a column that is not.
    ice_margin_step: Step,
    /// Steepest step of the solid floor between two non-ocean columns.
    solid_step: Step,
    /// Steepest step of the smooth macro surface itself (the published relief at this scale).
    macro_step: Step,
    /// Largest amount by which a shoreline or ice-margin step exceeds the macro surface's own
    /// step between the same two columns: what ice, landforms and lakes add at a margin.
    margin_excess: Step,
    /// Neighbour pairs stepping more than 16 and more than 32 blocks.
    steps_over_16: usize,
    steps_over_32: usize,
    /// Columns topped by glacier ice and by inland water.
    glacier: usize,
    inland_water: usize,
    /// Chunks whose columns leave `query_surface_bounds` of the chunk's own face patch.
    outside_bounds: usize,
    /// Widest `query_surface_bounds` envelope of a chunk (blocks).
    widest_bounds: f32,
}

fn percentile(sorted: &[i32], p: f64) -> i32 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// Evaluates every column of all six faces and the steps between in-face neighbours.
fn survey(eval: &MaterialEvaluator) -> Survey {
    let proj = eval.projection();
    let vb = proj.vertical();
    let max_y = vb.max_y;
    let cap = 17.0 * proj.max_block_angle_rad();
    let tiles: Vec<(usize, i64, i64)> = (0..3)
        .flat_map(|row| (0..4).map(move |col| (col, row)))
        .filter_map(|(col, row)| net_tile_face(col, row).map(|f| (f as usize, col, row)))
        .collect();
    assert_eq!(tiles.len(), 6);
    type Highest = (i32, (i64, i64), BaseColumnSample);
    type Bounds = (usize, f32);
    let faces: Vec<(usize, Vec<Column>, Highest, Bounds)> = std::thread::scope(|scope| {
        let handles: Vec<_> = tiles
            .iter()
            .map(|&(face, col, row)| {
                scope.spawn(move || {
                    let (x0, z0) = (col * FACE, row * FACE);
                    let mut grid = vec![
                        Column {
                            surface_y: 0,
                            solid_y: 0,
                            macro_y: 0.0,
                            top: Top::Land,
                        };
                        (FACE * FACE) as usize
                    ];
                    let mut highest: Option<Highest> = None;
                    let (mut outside_bounds, mut widest_bounds) = (0usize, 0f32);
                    for cz in 0..FACE / 16 {
                        for cx in 0..FACE / 16 {
                            let centre = proj
                                .block_to_sphere(x0 + 16 * cx + 8, z0 + 16 * cz + 8)
                                .expect("chunk centre");
                            let candidates = eval.feature_candidates_in_cap(centre.dir_unit, cap);
                            // The chunk's face patch and the surface range inside it.
                            let (mut u, mut v) = ([f64::MAX, f64::MIN], [f64::MAX, f64::MIN]);
                            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
                            for lz in 0..16 {
                                for lx in 0..16 {
                                    let (x, z) = (16 * cx + lx, 16 * cz + lz);
                                    let base = eval
                                        .evaluate_base_column_among(x0 + x, z0 + z, &candidates)
                                        .expect("column");
                                    let point =
                                        proj.block_to_sphere(x0 + x, z0 + z).expect("block");
                                    assert_eq!(point.face, centre.face);
                                    u = [u[0].min(point.u_face), u[1].max(point.u_face)];
                                    v = [v[0].min(point.v_face), v[1].max(point.v_face)];
                                    lo = lo.min(base.surface_y);
                                    hi = hi.max(base.surface_y);
                                    let top = if base.fluid.is_some() {
                                        Top::Ocean
                                    } else {
                                        match base.inland {
                                            Some(InlandWater::Glacier) => Top::Glacier,
                                            Some(_) => Top::InlandWater,
                                            None => Top::Land,
                                        }
                                    };
                                    grid[(z * FACE + x) as usize] = Column {
                                        surface_y: base.surface_y,
                                        solid_y: base.ocean_floor_y,
                                        macro_y: elev_m_to_y(vb, base.macro_elevation_m) as f32,
                                        top,
                                    };
                                    if highest.is_none_or(|h| base.surface_y > h.0) {
                                        highest = Some((base.surface_y, (x, z), base));
                                    }
                                }
                            }
                            let (min_y, max_y) = eval
                                .query_surface_bounds(centre.face, u[0], u[1], v[0], v[1])
                                .expect("surface bounds");
                            if (lo as f32) < min_y || (hi as f32) > max_y {
                                outside_bounds += 1;
                            }
                            widest_bounds = widest_bounds.max(max_y - min_y);
                        }
                    }
                    (
                        face,
                        grid,
                        highest.expect("face has columns"),
                        (outside_bounds, widest_bounds),
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("face survey"))
            .collect()
    });

    let mut out = Survey {
        surface: Vec::new(),
        land: Vec::new(),
        clamped: 0,
        highest: (faces[0].2.0, faces[0].0, faces[0].2.1, faces[0].2.2),
        any_step: Step::default(),
        coast_step: Step::default(),
        ice_margin_step: Step::default(),
        solid_step: Step::default(),
        macro_step: Step::default(),
        margin_excess: Step::default(),
        steps_over_16: 0,
        steps_over_32: 0,
        glacier: 0,
        inland_water: 0,
        outside_bounds: 0,
        widest_bounds: 0.0,
    };
    for (face, grid, highest, bounds) in &faces {
        if highest.0 > out.highest.0 {
            out.highest = (highest.0, *face, highest.1, highest.2);
        }
        out.outside_bounds += bounds.0;
        out.widest_bounds = out.widest_bounds.max(bounds.1);
        for z in 0..FACE {
            for x in 0..FACE {
                let i = (z * FACE + x) as usize;
                let c = grid[i];
                out.surface.push(c.surface_y);
                if c.top != Top::Ocean {
                    out.land.push(c.surface_y);
                }
                out.glacier += usize::from(c.top == Top::Glacier);
                out.inland_water += usize::from(c.top == Top::InlandWater);
                if c.surface_y >= max_y || c.solid_y >= max_y {
                    out.clamped += 1;
                }
                for (nx, nz) in [(x + 1, z), (x, z + 1)] {
                    if nx >= FACE || nz >= FACE {
                        continue;
                    }
                    let n = grid[(nz * FACE + nx) as usize];
                    let step = (c.surface_y - n.surface_y).abs();
                    out.any_step.see(step, *face, (x, z));
                    out.steps_over_16 += usize::from(step > 16);
                    out.steps_over_32 += usize::from(step > 32);
                    // Ocean columns show the sea surface, so compare tops no lower than it.
                    let sea = (vb.sea_level_y - 1) as f32;
                    let macro_step = (c.macro_y.max(sea) - n.macro_y.max(sea)).abs().ceil() as i32;
                    out.macro_step.see(macro_step, *face, (x, z));
                    let coast = (c.top == Top::Ocean) != (n.top == Top::Ocean);
                    let ice_margin = (c.top == Top::Glacier) != (n.top == Top::Glacier);
                    if coast {
                        out.coast_step.see(step, *face, (x, z));
                    }
                    if ice_margin {
                        out.ice_margin_step.see(step, *face, (x, z));
                    }
                    if coast || ice_margin {
                        out.margin_excess.see(step - macro_step, *face, (x, z));
                    }
                    if c.top != Top::Ocean && n.top != Top::Ocean {
                        out.solid_step
                            .see((c.solid_y - n.solid_y).abs(), *face, (x, z));
                    }
                }
            }
        }
    }
    out.surface.sort_unstable();
    out.land.sort_unstable();
    out
}

fn report(label: &str, s: &Survey) {
    let dist = |v: &[i32]| {
        format!(
            "min {} p50 {} p95 {} p99 {} max {}",
            v[0],
            percentile(v, 0.50),
            percentile(v, 0.95),
            percentile(v, 0.99),
            v[v.len() - 1]
        )
    };
    let step = |name: &str, st: &Step| {
        format!(
            "{name} {} blocks (face {} x {} z {})",
            st.blocks, st.face, st.at.0, st.at.1
        )
    };
    println!(
        "EARTH_N32 {label}: columns {} land {} (glacier {}, inland water {})",
        s.surface.len(),
        s.land.len(),
        s.glacier,
        s.inland_water
    );
    println!(
        "EARTH_N32 {label}: surface_y all columns: {}",
        dist(&s.surface)
    );
    println!(
        "EARTH_N32 {label}: surface_y land columns: {}",
        dist(&s.land)
    );
    println!(
        "EARTH_N32 {label}: clamped at max_y {}  steps >16 {}  steps >32 {}",
        s.clamped, s.steps_over_16, s.steps_over_32
    );
    println!(
        "EARTH_N32 {label}: {} | {} | {} | {}",
        step("max step", &s.any_step),
        step("max coast step", &s.coast_step),
        step("max ice margin step", &s.ice_margin_step),
        step("max solid step", &s.solid_step)
    );
    println!(
        "EARTH_N32 {label}: {} | {}",
        step("max macro surface step", &s.macro_step),
        step("max margin step beyond the macro surface", &s.margin_excess)
    );
    println!(
        "EARTH_N32 {label}: chunks outside query_surface_bounds {} (widest envelope {} blocks)",
        s.outside_bounds, s.widest_bounds
    );
    let (y, face, at, base) = &s.highest;
    println!(
        "EARTH_N32 {label}: highest column y {y} face {face} at {at:?}: elevation {:.0} m, macro {:.0} m, solid y {}, inland {:?}, cap {:?}",
        base.elevation_m,
        base.macro_elevation_m,
        base.ocean_floor_y,
        base.inland,
        base.cap.map(|c| c.thickness_m.round()),
    );
}

/// Tallest realized top the planet may show. The budget puts 9,200 m at `y = 367`; nothing on
/// this Earth-like run (bed to 5,066 m, 4 km ice domes, edifices) belongs within 17 blocks of it.
const MAX_SURFACE_Y: i32 = 350;
/// Steepest allowed step across a shoreline or an ice margin. The published relief alone steps
/// up to 17 blocks per block here (a 3 km highland cell beside a 3 km deep ocean cell is 16
/// blocks away), so this is not a walkable slope; it is the bound that the old margins broke with
/// ice walls, water towers and stacked edifices 113 to 213 blocks tall.
const MAX_MARGIN_STEP: i32 = 40;
/// Most that ice, landforms and lakes may add to a shoreline or ice-margin step on top of the
/// macro surface's own step between the same two columns.
const MAX_MARGIN_EXCESS: i32 = 20;

#[test]
#[ignore = "needs DEEPTIME_EARTH_N32_ARCHIVE (the earth-n32 store)"]
fn earth_n32_relief_stays_inside_the_budget_with_smooth_margins() {
    let model = load_model();
    let mut failures = Vec::new();
    for footprint in [16.0, 48.0] {
        let projection =
            WorldProjection::new(realization(2, footprint), model.body_params.radius_m)
                .expect("projection");
        let eval = MaterialEvaluator::new(Arc::clone(&model), projection).expect("evaluator");
        let s = survey(&eval);
        let label = format!("[min_footprint {footprint}]");
        report(&label, &s);
        let mut check = |ok: bool, what: String| {
            if !ok {
                failures.push(format!("{label} {what}"));
            }
        };
        let top = s.surface[s.surface.len() - 1];
        check(
            s.clamped == 0,
            format!("{} columns clamped at max_y", s.clamped),
        );
        check(
            s.outside_bounds == 0,
            format!(
                "{} chunks leave their query_surface_bounds envelope",
                s.outside_bounds
            ),
        );
        check(
            top < MAX_SURFACE_Y,
            format!("highest surface y {top} is not below {MAX_SURFACE_Y}"),
        );
        check(
            s.coast_step.blocks <= MAX_MARGIN_STEP,
            format!("coast step of {} blocks", s.coast_step.blocks),
        );
        check(
            s.ice_margin_step.blocks <= MAX_MARGIN_STEP,
            format!("ice margin step of {} blocks", s.ice_margin_step.blocks),
        );
        check(
            s.margin_excess.blocks <= MAX_MARGIN_EXCESS,
            format!(
                "margin step {} blocks beyond the macro surface",
                s.margin_excess.blocks
            ),
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

/// Prints the columns around one face position, for looking at a step the survey reports:
/// `DEEPTIME_EARTH_N32_PROBE=<face>,<x>,<z>[,<min_footprint>]`.
#[test]
#[ignore = "needs DEEPTIME_EARTH_N32_ARCHIVE and DEEPTIME_EARTH_N32_PROBE"]
fn earth_n32_probe_columns() {
    let spec = std::env::var("DEEPTIME_EARTH_N32_PROBE").expect("DEEPTIME_EARTH_N32_PROBE");
    let parts: Vec<f64> = spec
        .split(',')
        .map(|p| p.trim().parse().expect("number"))
        .collect();
    let (face, x, z) = (parts[0] as u8, parts[1] as i64, parts[2] as i64);
    let footprint = parts.get(3).copied().unwrap_or(48.0);
    let model = load_model();
    let projection = WorldProjection::new(realization(2, footprint), model.body_params.radius_m)
        .expect("projection");
    let eval = MaterialEvaluator::new(model, projection).expect("evaluator");
    let (col, row) = (0..3)
        .flat_map(|row| (0..4).map(move |col| (col, row)))
        .find(|&(col, row)| net_tile_face(col, row) == Some(face))
        .expect("face tile");
    println!("PROBE face {face} around x {x} z {z} (rows are z, surface_y / solid_y / kind)");
    for dz in -6..=6 {
        let mut line = format!("PROBE z {:4}:", z + dz);
        for dx in -6..=6 {
            let (px, pz) = ((x + dx).clamp(0, FACE - 1), (z + dz).clamp(0, FACE - 1));
            let b = eval
                .evaluate_base_column(col * FACE + px, row * FACE + pz)
                .expect("column");
            let kind = if b.fluid.is_some() {
                'o'
            } else {
                match b.inland {
                    Some(InlandWater::Glacier) => 'g',
                    Some(_) => 'w',
                    None => 'l',
                }
            };
            line += &format!(" {:3}/{:3}{kind}", b.surface_y, b.ocean_floor_y);
        }
        println!("{line}");
    }
    for dx in -6..=6 {
        let px = (x + dx).clamp(0, FACE - 1);
        let b = eval
            .evaluate_base_column(col * FACE + px, row * FACE + z)
            .expect("column");
        println!(
            "PROBE x {px}: elevation {:.0} m macro {:.0} m shift {:.0} m surface {} solid {} fill {} inland {:?} cap {:?} temp {:.1} K",
            b.elevation_m,
            b.macro_elevation_m,
            b.strata_shift_m,
            b.surface_y,
            b.ocean_floor_y,
            b.fill_top_y,
            b.inland,
            b.cap.map(|c| c.thickness_m.round()),
            b.surface_temp_k
        );
    }
    // The same along z, in net coordinates, so the transect may leave the face.
    for dz in -8..=8 {
        let (gx, gz) = (col * FACE + x, row * FACE + z + dz);
        match eval.evaluate_base_column(gx, gz) {
            Ok(b) => println!(
                "PROBE z {}: elevation {:.0} m macro {:.0} m shift {:.0} m surface {} solid {} cell {}",
                z + dz,
                b.elevation_m,
                b.macro_elevation_m,
                b.strata_shift_m,
                b.surface_y,
                b.ocean_floor_y,
                b.cell
            ),
            Err(e) => println!("PROBE z {}: {e}", z + dz),
        }
    }
}
