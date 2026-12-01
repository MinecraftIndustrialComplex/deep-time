// SPDX-License-Identifier: MPL-2.0
//! Zoomable surface tile pyramid (gap 2.8 of `docs/reviews/v1-viewer-merge-and-backend-gaps.md`):
//! `GET /api/v3/runs/{run_id}/epochs/{epoch}/tiles/{layer}/{z}/{x}/{y}.png`.
//!
//! # Tiling
//! Plate carree in the OGC WorldCRS84Quad convention: zoom `z` (domain `0..=MAX_TILE_ZOOM`) has
//! `2^(z+1)` columns and `2^z` rows of [`TILE_SIZE`] x [`TILE_SIZE`] pixel tiles; column `x = 0`
//! starts at longitude -180 and runs east, row `y = 0` starts at latitude +90 and runs south, and
//! every tile spans `180 / 2^z` degrees in both directions. Pixels are sampled at their centres.
//!
//! # Sampling
//! Every pixel is one block column of a cylindrical realization (`Realization::orbis_mega` with
//! `ProjectionKind::Cylindrical`, the Orbis 191-section vertical budget) whose equatorial
//! circumference is [`TILE_CIRCUMFERENCE`] = `256 * 2^9` = 131,072 blocks. The cylinder maps block
//! `(bx, bz)` linearly to longitude and latitude, so at `z = MAX_TILE_ZOOM` one pixel is exactly
//! one block and at zoom `z` a pixel steps `2^(MAX_TILE_ZOOM - z)` blocks and reads the block at
//! its centre. Each block is the immutable base column of [`MaterialEvaluator`]: the macro
//! field, the process-conditioned relief amplification, landform reshaping (volcano cones,
//! crater bowls, caps), inland lakes, rivers, glaciers, snowcaps and playas, and the surface rock
//! material. The evaluator only skips anchored features whose support cannot reach a group of
//! up to 16 x 16 pixels (the chunk compiler's spatial index), which leaves every column
//! unchanged. The evaluator is built once per cached snapshot (see `StudioStoreService`).
//!
//! # Layers
//! * `terrain`: hypsometric tint of the solid surface on land (the Studio map's `HYPSO` stops,
//!   `ui/colormaps.js`), bathymetric tint at sea, lakes by depth, rivers, frozen water, glaciers,
//!   snowcaps and salt flats, all hillshaded from neighbouring samples (sun azimuth 315 deg,
//!   altitude 45 deg as `ui/raster.js`; vertical exaggeration `max(1, sqrt(metres per pixel /
//!   200 m))`, so continental relief still reads at low zoom).
//! * `rock`: the surface rock of every column in the v1 lithology palette ([`ROCK_COLOURS`],
//!   mirrored from `ui/legends.js` `LITHOLOGY` and `FAMILY_COLOURS`), hillshaded; ocean columns
//!   are dimmed toward deep blue so coasts read.
//! * `elevation`: the `HYPSO` tint of the solid surface elevation (m, sea level 0) with no
//!   shading and no water drawn (bathymetry under the sea and under lakes).
//! * `water`: water and ice classes on a dark neutral land: ocean by depth, sea ice, lakes by
//!   depth, frozen lakes, rivers, frozen rivers, glaciers, snow, cenotes and salt flats.
//!
//! Rendered tiles are cached by [`StudioStoreService`] (an LRU byte budget, see
//! `StudioStoreConfig::max_tile_cache_bytes`); the `X-DeepTime-Tile-Cache` response header says
//! `hit` or `miss`.

use super::*;
use crate::v3::store::TileKey;
use deeptime_synth::v3::{BaseColumnSample, InlandWater, y_to_elev_m};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

/// Pixels along each tile edge.
pub const TILE_SIZE: u32 = 256;
/// Largest zoom of the documented domain `0..=MAX_TILE_ZOOM` (one block per pixel).
pub const MAX_TILE_ZOOM: u32 = 8;
/// Circumference (blocks) of the cylindrical realization the tiles sample: `TILE_SIZE` columns
/// of pixels times the `2^(MAX_TILE_ZOOM + 1)` tile columns of the deepest zoom.
pub const TILE_CIRCUMFERENCE: i64 = (TILE_SIZE as i64) << (MAX_TILE_ZOOM + 1);
/// Layer names of the tile endpoint, in schema order.
pub const TILE_LAYERS: [&str; 4] = ["terrain", "rock", "elevation", "water"];
/// `Content-Type` of a tile.
pub const PNG: &str = "image/png";
/// Pixels per side of the groups that share one feature candidate query: 16 at fine zooms,
/// smaller where a pixel spans many blocks, so each query's cap stays a few degrees wide.
fn group_size(blocks_per_pixel: i64) -> usize {
    match blocks_per_pixel {
        s if s >= 64 => 4,
        s if s >= 16 => 8,
        _ => 16,
    }
}

/// Lithology colours per catalog material key without its namespace (`ui/legends.js`
/// `LITHOLOGY`; a test keeps the two tables equal).
pub const ROCK_COLOURS: &[(&str, &str)] = &[
    ("granite", "#f4a3b4"),
    ("granodiorite", "#e88aa0"),
    ("diorite", "#c9707f"),
    ("gabbro", "#8f3b4a"),
    ("anorthosite", "#f2d0d8"),
    ("peridotite", "#6b2a35"),
    ("basalt", "#4b4a5a"),
    ("andesite", "#7d7690"),
    ("rhyolite", "#b7a7c9"),
    ("obsidian", "#2a2433"),
    ("pumice", "#d8d2e0"),
    ("scoria", "#6a3c4a"),
    ("sandstone", "#e3c48c"),
    ("shale", "#8c7b63"),
    ("mudstone", "#a08d70"),
    ("conglomerate", "#c9a86b"),
    ("black_shale", "#3d362d"),
    ("red_bed", "#b5583a"),
    ("diamictite", "#7d4a6e"),
    ("limestone", "#8fb4d9"),
    ("dolostone", "#6f9cc4"),
    ("chalk", "#d6e6f5"),
    ("chert", "#9a8f7e"),
    ("travertine", "#e9dcb8"),
    ("coal", "#121212"),
    ("halite", "#ffffff"),
    ("gypsum", "#f2f2ee"),
    ("anhydrite", "#e6e6f0"),
    ("banded_iron_formation", "#a0382e"),
    ("ironstone", "#8a4b2c"),
    ("phosphorite", "#5f6b4a"),
    ("amphibolite", "#3e5e48"),
    ("blueschist", "#4a6a9a"),
    ("eclogite", "#2f6b52"),
    ("gneiss", "#8a9a8a"),
    ("greenstone", "#5f8a5a"),
    ("hornfels", "#4f5a52"),
    ("marble", "#e8eef0"),
    ("phyllite", "#7a8f7a"),
    ("quartzite", "#d8d8c8"),
    ("schist", "#9aa88a"),
    ("serpentinite", "#3f7a58"),
    ("skarn", "#9a7a3a"),
    ("slate", "#4c5560"),
    ("carbonatite", "#ff9e3d"),
    ("greisen", "#c0b0a0"),
    ("impact_breccia", "#c48f8f"),
    ("impact_melt", "#1f5a5a"),
    ("kimberlite", "#3a4a3a"),
    ("pegmatite", "#ffd0b0"),
    ("bauxite", "#c06a3a"),
    ("clay", "#b59a78"),
    ("gravel", "#a39a8a"),
    ("laterite", "#a84a2a"),
    ("loess", "#e0cc98"),
    ("mud", "#7a6a55"),
    ("sand", "#f0dca0"),
    ("saprolite", "#b07a50"),
    ("soil", "#6e5236"),
    ("till", "#9a8f80"),
];

/// Family fallback colours (`ui/legends.js` `FAMILY_COLOURS`).
pub const ROCK_FAMILY_COLOURS: &[(&str, &str)] = &[
    ("intrusive_igneous", "#e07a8e"),
    ("volcanic", "#6e6880"),
    ("clastic_sedimentary", "#c9a87a"),
    ("chemical_sedimentary", "#8fb4d9"),
    ("metamorphic", "#6f8f72"),
    ("special_host", "#ff9e3d"),
    ("unconsolidated", "#b08a60"),
    ("interior", "#6b5a6e"),
];

/// Colour of a material neither table names (`ui/legends.js` `materialRgb`).
pub const ROCK_UNKNOWN: &str = "#78787f";

/// Hypsometric tint stops `[elevation m, colour]` (`ui/colormaps.js` `HYPSO`): linear between
/// stops, with a hard break at 0 m.
pub const HYPSO: &[(f64, &str)] = &[
    (-11000.0, "#040d26"),
    (-6000.0, "#092b5e"),
    (-4500.0, "#134b8a"),
    (-2600.0, "#2472ad"),
    (-1200.0, "#4398c9"),
    (-200.0, "#79c2dc"),
    (-0.0001, "#bce4ee"),
    (0.0, "#2d6a40"),
    (150.0, "#528e46"),
    (500.0, "#8fb054"),
    (1000.0, "#c8b468"),
    (1800.0, "#b8844c"),
    (2800.0, "#8d7466"),
    (4200.0, "#d6d2ce"),
    (6000.0, "#f8fafc"),
];

/// One tile layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileLayer {
    Terrain,
    Rock,
    Elevation,
    Water,
}

impl TileLayer {
    pub fn parse(s: &str) -> ApiResult<Self> {
        match s {
            "terrain" => Ok(Self::Terrain),
            "rock" => Ok(Self::Rock),
            "elevation" => Ok(Self::Elevation),
            "water" => Ok(Self::Water),
            other => Err(ApiError::bad_request(format!(
                "unknown tile layer '{other}' (expected one of {})",
                TILE_LAYERS.join(", ")
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Terrain => "terrain",
            Self::Rock => "rock",
            Self::Elevation => "elevation",
            Self::Water => "water",
        }
    }

    /// Whether the layer is hillshaded (and so samples a one-pixel ring around the tile).
    fn shaded(self) -> bool {
        matches!(self, Self::Terrain | Self::Rock)
    }
}

/// A validated tile address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRequest {
    pub layer: TileLayer,
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

impl TileRequest {
    /// Tile columns of zoom `z`.
    pub fn columns(z: u32) -> u32 {
        2 << z
    }

    /// Tile rows of zoom `z`.
    pub fn rows(z: u32) -> u32 {
        1 << z
    }

    /// Blocks of the [`TILE_CIRCUMFERENCE`] cylinder per pixel.
    pub fn blocks_per_pixel(self) -> i64 {
        1 << (MAX_TILE_ZOOM - self.z)
    }

    /// Ground size of one pixel along a meridian (m) on a planet of `radius_m`.
    pub fn metres_per_pixel(self, radius_m: f64) -> f64 {
        std::f64::consts::TAU * radius_m * self.blocks_per_pixel() as f64
            / TILE_CIRCUMFERENCE as f64
    }
}

fn domain_u32(name: &str, s: &str, end: u32, domain: &str) -> ApiResult<u32> {
    let v: u32 = s.parse().map_err(|_| {
        ApiError::bad_request(format!("tile {name} '{s}' is not an unsigned integer"))
    })?;
    if v >= end {
        return Err(ApiError::bad_request(format!(
            "tile {name}={v} is outside its domain {domain}"
        )));
    }
    Ok(v)
}

/// Parses the `{layer}/{z}/{x}/{y}.png` path segments.
pub fn parse_tile_path(layer: &str, z: &str, x: &str, y_png: &str) -> ApiResult<TileRequest> {
    let Some(y) = y_png.strip_suffix(".png") else {
        return Err(ApiError {
            status: 404,
            error: DeepTimeError::invalid_config(format!(
                "no v3 endpoint at tile '{y_png}': tile paths end in {{y}}.png"
            )),
        });
    };
    let layer = TileLayer::parse(layer)?;
    let z = domain_u32("z", z, MAX_TILE_ZOOM + 1, &format!("0..={MAX_TILE_ZOOM}"))?;
    let cols = TileRequest::columns(z);
    let rows = TileRequest::rows(z);
    let x = domain_u32("x", x, cols, &format!("0..{cols} at z={z}"))?;
    let y = domain_u32("y", y, rows, &format!("0..{rows} at z={z}"))?;
    Ok(TileRequest { layer, z, x, y })
}

/// Path parameters of the tile endpoint with their domains (published in the schema).
pub fn tile_path_params() -> Vec<ParamDoc> {
    vec![
        p("run_id", "string", true, "run directory under runs_root"),
        p("epoch", "u64", true, "published epoch of the run"),
        p(
            "layer",
            "string",
            true,
            "terrain | rock | elevation | water (see the tiles module docs)",
        ),
        p(
            "z",
            "u32",
            true,
            "zoom, 0..=8; z = 8 is one block of the 131072-block cylinder per pixel",
        ),
        p(
            "x",
            "u32",
            true,
            "tile column, 0..2^(z+1), from longitude -180 eastward (WorldCRS84Quad)",
        ),
        p(
            "y",
            "u32",
            true,
            "tile row, 0..2^z, from latitude +90 southward; the path ends in {y}.png",
        ),
    ]
}

/// `GET .../tiles/{layer}/{z}/{x}/{y}.png`: a cached or freshly rendered PNG tile.
pub(super) fn tile(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    req: TileRequest,
    q: &Query,
) -> ApiResult<ApiResponse> {
    q.only(&[])?;
    let m = svc.snapshot(run_id, epoch)?;
    let planet_id = svc.snapshot_planet_id(run_id, epoch, &m)?;
    let key = TileKey {
        run_id: run_id.to_string(),
        epoch,
        planet_id: planet_id.clone(),
        layer: req.layer.name(),
        z: req.z,
        x: req.x,
        y: req.y,
    };
    let (png, hit) = match svc.cached_tile(&key)? {
        Some(png) => (png, true),
        None => {
            let ev = svc.tile_evaluator(run_id, epoch, &m, || tile_evaluator(&m))?;
            (svc.store_tile(key, render_tile_with(&ev, req)?)?, false)
        }
    };
    Ok(ApiResponse {
        status: 200,
        content_type: PNG,
        headers: vec![
            ("X-DeepTime-Planet-Id".to_string(), planet_id),
            (
                "X-DeepTime-Tile-Cache".to_string(),
                if hit { "hit" } else { "miss" }.to_string(),
            ),
            (
                "X-DeepTime-Metres-Per-Pixel".to_string(),
                format!("{}", req.metres_per_pixel(m.body_params.radius_m)),
            ),
        ],
        body: png.to_vec(),
    })
}

// ---------------------------------------------------------------------------------------------
// Sampling
// ---------------------------------------------------------------------------------------------

/// Surface class of one sampled column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Surface {
    Land,
    Ocean,
    SeaIce,
    Lake,
    FrozenLake,
    River,
    FrozenRiver,
    Glacier,
    Snow,
    Cenote,
    SaltFlat,
}

/// What the colouring reads from one column.
#[derive(Clone, Copy, Debug)]
struct Px {
    /// Solid surface (bed) elevation, m relative to sea level.
    elev: f32,
    surface: Surface,
    /// Water depth (m) of ocean and inland fills.
    depth: f32,
    material: u16,
}

const EMPTY: Px = Px {
    elev: 0.0,
    surface: Surface::Land,
    depth: 0.0,
    material: 0,
};

fn px_of(
    b: &BaseColumnSample,
    land_m_per_unit: f64,
    vb: &VerticalBudget,
    halite: Option<MaterialId>,
) -> Px {
    let elev = b.elevation_m as f32;
    let (surface, depth) = match b.fluid {
        Some(VoxelKind::Ice) => (Surface::SeaIce, (-b.elevation_m).max(0.0)),
        Some(_) => (Surface::Ocean, (-b.elevation_m).max(0.0)),
        None => {
            let fill = f64::from(b.fill_top_y - b.ocean_floor_y).max(0.0);
            let fill_m = if fill > 0.0 {
                y_to_elev_m(vb, f64::from(b.fill_top_y) + 1.0)
                    - y_to_elev_m(vb, f64::from(b.ocean_floor_y) + 1.0)
            } else {
                0.0
            };
            let frozen = b.fill_ice_voxels > 0;
            match b.inland {
                Some(InlandWater::Glacier) => (Surface::Glacier, fill_m),
                Some(InlandWater::Lake) if frozen => (Surface::FrozenLake, fill_m),
                Some(InlandWater::Lake) => (Surface::Lake, fill_m),
                Some(InlandWater::River) if frozen => (Surface::FrozenRiver, fill_m),
                Some(InlandWater::River) => (Surface::River, fill_m),
                Some(InlandWater::Cenote) => (Surface::Cenote, fill_m),
                None if b.snowcap_voxels > 0 => {
                    (Surface::Snow, f64::from(b.snowcap_voxels) * land_m_per_unit)
                }
                None if halite.is_some() && b.cap.is_some_and(|c| Some(c.material) == halite) => {
                    (Surface::SaltFlat, 0.0)
                }
                None => (Surface::Land, 0.0),
            }
        }
    };
    Px {
        elev,
        surface,
        depth: depth as f32,
        material: b.surface_material.0,
    }
}

/// One band of grid rows, taken by exactly one render thread.
type Band<'a> = std::sync::Mutex<Option<(usize, &'a mut [Px])>>;

/// Block `(bx, bz)` of the global pixel `(gx, gy)` of zoom `req.z`; rows past a pole clamp to
/// the polar row and columns wrap.
fn block_of(req: TileRequest, gx: i64, gy: i64) -> (i64, i64) {
    let s = req.blocks_per_pixel();
    let w = TILE_CIRCUMFERENCE;
    let height = i64::from(TileRequest::rows(req.z)) * i64::from(TILE_SIZE);
    let gy = gy.clamp(0, height - 1);
    let bx = (gx * s + s / 2 + w / 2).rem_euclid(w);
    let bz = gy * s + s / 2 - w / 4;
    (bx, bz)
}

/// Samples the tile's columns on an `n x n` grid (`n = TILE_SIZE + 2 ring`), row-major from the
/// north-west corner, in parallel over bands of [`group_size`] rows.
fn sample_grid(ev: &MaterialEvaluator, req: TileRequest, ring: usize) -> DeepTimeResult<Vec<Px>> {
    let n = TILE_SIZE as usize + 2 * ring;
    let gx0 = i64::from(req.x) * i64::from(TILE_SIZE) - ring as i64;
    let gy0 = i64::from(req.y) * i64::from(TILE_SIZE) - ring as i64;
    let s = req.blocks_per_pixel();
    let group = group_size(s);
    let block_angle = std::f64::consts::TAU / TILE_CIRCUMFERENCE as f64;
    // A group's farthest block centre is at most (group / 2 + 1 / 2) pixels from the group's
    // central block along each axis, so within (group + 1) s blocks of arc of it (along the
    // meridian, then along the parallel, which is never shorter than the great circle).
    let cap = ((group + 1) as f64 * s as f64 + 1.0) * block_angle;
    let vb = *ev.projection().vertical();
    let land = vb.land_m_per_unit;
    let halite = ev.model().material_catalog.resolve("halite").ok();
    let mut out = vec![EMPTY; n * n];
    let bands: Vec<(usize, &mut [Px])> = out.chunks_mut(group * n).enumerate().collect();
    let threads = std::thread::available_parallelism()
        .map_or(1, |p| p.get())
        .min(bands.len())
        .max(1);
    let next = AtomicUsize::new(0);
    let bands: Vec<Band<'_>> = bands
        .into_iter()
        .map(|b| std::sync::Mutex::new(Some(b)))
        .collect();
    let work = || -> DeepTimeResult<()> {
        loop {
            let k = next.fetch_add(1, AtomicOrdering::Relaxed);
            let Some(slot) = bands.get(k) else {
                return Ok(());
            };
            let Some((band, rows)) = slot
                .lock()
                .map_err(|_| DeepTimeError::executor_failure("tile band mutex poisoned"))?
                .take()
            else {
                continue;
            };
            let r0 = band * group;
            let band_rows = rows.len() / n;
            for c0 in (0..n).step_by(group) {
                let cols = group.min(n - c0);
                let (cbx, cbz) = block_of(
                    req,
                    gx0 + (c0 + cols / 2) as i64,
                    gy0 + (r0 + band_rows / 2) as i64,
                );
                let centre = ev.projection().block_to_sphere(cbx, cbz)?.dir_unit;
                let candidates = ev.feature_candidates_in_cap(centre, cap);
                for r in 0..band_rows {
                    for c in c0..c0 + cols {
                        let (bx, bz) = block_of(req, gx0 + c as i64, gy0 + (r0 + r) as i64);
                        let b = ev.evaluate_base_column_among(bx, bz, &candidates)?;
                        rows[r * n + c] = px_of(&b, land, &vb, halite);
                    }
                }
            }
        }
    };
    let work = &work;
    std::thread::scope(|scope| -> DeepTimeResult<()> {
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let mut first = Ok(());
        for h in handles {
            let r = h
                .join()
                .map_err(|_| DeepTimeError::executor_failure("tile render thread panicked"))?;
            if first.is_ok() {
                first = r;
            }
        }
        first
    })?;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Colouring
// ---------------------------------------------------------------------------------------------

/// `#rrggbb` to RGB.
pub fn hex_rgb(h: &str) -> [f64; 3] {
    let b = h.as_bytes();
    let v = |i: usize| -> f64 {
        let s = std::str::from_utf8(&b[i..i + 2]).unwrap_or("00");
        f64::from(u8::from_str_radix(s, 16).unwrap_or(0))
    };
    if b.len() == 7 && b[0] == b'#' {
        [v(1), v(3), v(5)]
    } else {
        [0.0; 3]
    }
}

/// [`HYPSO`] tint of an elevation (m).
pub fn hypsometric(elev: f64) -> [f64; 3] {
    let first = HYPSO[0];
    if elev <= first.0 {
        return hex_rgb(first.1);
    }
    for w in HYPSO.windows(2) {
        let ((e0, c0), (e1, c1)) = (w[0], w[1]);
        if elev <= e1 {
            let f = (elev - e0) / (e1 - e0);
            let (a, b) = (hex_rgb(c0), hex_rgb(c1));
            return [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * f);
        }
    }
    hex_rgb(HYPSO[HYPSO.len() - 1].1)
}

fn lerp3(a: [f64; 3], b: [f64; 3], f: f64) -> [f64; 3] {
    let f = f.clamp(0.0, 1.0);
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * f)
}

fn scale(c: [f64; 3], k: f64) -> [f64; 3] {
    c.map(|v| v * k)
}

/// Colour of a catalog material by its key and family (lithology, then family, then grey).
pub fn rock_rgb(key: &str, family: &str) -> [f64; 3] {
    let bare = key.rsplit(':').next().unwrap_or(key);
    let hex = ROCK_COLOURS
        .iter()
        .find(|(k, _)| *k == bare)
        .or_else(|| ROCK_FAMILY_COLOURS.iter().find(|(f, _)| *f == family))
        .map_or(ROCK_UNKNOWN, |(_, h)| *h);
    hex_rgb(hex)
}

const SUN_AZIMUTH_DEG: f64 = 315.0;
const SUN_ALTITUDE_DEG: f64 = 45.0;

/// `ui/raster.js` `hillshadeK`: brightness factor of a surface with east and north slopes
/// (rise over run), `strength` 0 (flat) to 1.
fn hillshade_k(se: f64, sn: f64, strength: f64) -> f64 {
    let (az, alt) = (SUN_AZIMUTH_DEG.to_radians(), SUN_ALTITUDE_DEG.to_radians());
    let (le, ln, lu) = (alt.cos() * az.sin(), alt.cos() * az.cos(), alt.sin());
    let len = (se * se + sn * sn + 1.0).sqrt();
    let lit = ((-se * le - sn * ln + lu) / len).max(0.0);
    (1.0 + strength * (lit / lu - 1.0)).clamp(0.25, 1.7)
}

fn is_sea(p: &Px) -> bool {
    matches!(p.surface, Surface::Ocean | Surface::SeaIce)
}

/// Hillshade factor of every tile pixel from the ringed grid (`n = TILE_SIZE + 2`).
fn shade(grid: &[Px], req: TileRequest, radius_m: f64, land: f64, sea: f64) -> Vec<f64> {
    let t = TILE_SIZE as usize;
    let n = t + 2;
    let px_m = req.metres_per_pixel(radius_m);
    let exaggeration = (px_m / 200.0).sqrt().max(1.0);
    let deg_per_px = 180.0 / f64::from(TileRequest::rows(req.z)) / f64::from(TILE_SIZE);
    let lat0 = 90.0 - f64::from(req.y) * 180.0 / f64::from(TileRequest::rows(req.z));
    let mut out = vec![1.0; t * t];
    for j in 0..t {
        let lat = (lat0 - (j as f64 + 0.5) * deg_per_px).to_radians();
        let dx = px_m * lat.cos().max(0.01);
        for i in 0..t {
            let c = &grid[(j + 1) * n + i + 1];
            let sea_px = is_sea(c);
            let side = |q: &Px| {
                let v = f64::from(q.elev);
                if sea_px { v.min(0.0) } else { v.max(0.0) }
            };
            let e = side(&grid[(j + 1) * n + i + 2]);
            let w = side(&grid[(j + 1) * n + i]);
            let nn = side(&grid[j * n + i + 1]);
            let s = side(&grid[(j + 2) * n + i + 1]);
            let se = (e - w) / (2.0 * dx) * exaggeration;
            let sn = (nn - s) / (2.0 * px_m) * exaggeration;
            out[j * t + i] = hillshade_k(se, sn, if sea_px { sea } else { land });
        }
    }
    out
}

fn depth_ramp(shallow: &str, deep: &str, depth: f64, full_m: f64) -> [f64; 3] {
    lerp3(hex_rgb(shallow), hex_rgb(deep), (depth / full_m).sqrt())
}

/// Colour of one pixel. `k` is the hillshade factor (1 for unshaded layers).
fn colour(layer: TileLayer, p: &Px, k: f64, rock: &[[f64; 3]]) -> [f64; 3] {
    let depth = f64::from(p.depth);
    let elev = f64::from(p.elev);
    match layer {
        TileLayer::Elevation => hypsometric(elev),
        TileLayer::Rock => {
            let c = rock
                .get(usize::from(p.material))
                .copied()
                .unwrap_or_else(|| hex_rgb(ROCK_UNKNOWN));
            let c = scale(c, k);
            if is_sea(p) {
                lerp3(c, hex_rgb("#0b1d3a"), 0.55)
            } else {
                c
            }
        }
        TileLayer::Terrain => match p.surface {
            Surface::Land => scale(hypsometric(elev.max(0.0)), k),
            Surface::Ocean => scale(hypsometric(elev.min(-0.001)), k),
            Surface::SeaIce => scale(hex_rgb("#dbe6ef"), k),
            Surface::Lake => depth_ramp("#5fa8c8", "#1f5a8c", depth, 200.0),
            Surface::FrozenLake | Surface::FrozenRiver => scale(hex_rgb("#cfe0ec"), k),
            Surface::River => hex_rgb("#3d8fd1"),
            Surface::Glacier => scale(hex_rgb("#dfeaf3"), k),
            Surface::Snow => scale(hex_rgb("#f2f5f9"), k),
            Surface::Cenote => hex_rgb("#1b4f7a"),
            Surface::SaltFlat => scale(hex_rgb("#e9e2d2"), k),
        },
        TileLayer::Water => match p.surface {
            Surface::Land => hex_rgb("#262b33"),
            Surface::Ocean => depth_ramp("#6fb6d9", "#0b2a5c", depth, 6000.0),
            Surface::SeaIce => hex_rgb("#e3ecf4"),
            Surface::Lake => depth_ramp("#58a6e0", "#1d57a0", depth, 200.0),
            Surface::FrozenLake => hex_rgb("#bcd6ea"),
            Surface::River => hex_rgb("#39b5ff"),
            Surface::FrozenRiver => hex_rgb("#a9cde6"),
            Surface::Glacier => hex_rgb("#f0f6fb"),
            Surface::Snow => hex_rgb("#c9d3dc"),
            Surface::Cenote => hex_rgb("#0f3d6e"),
            Surface::SaltFlat => hex_rgb("#efe6d8"),
        },
    }
}

/// The evaluator tiles sample: the snapshot under the [`TILE_CIRCUMFERENCE`] cylinder with the
/// Orbis 191-section vertical budget.
pub fn tile_evaluator(model: &Arc<ReadModel>) -> DeepTimeResult<MaterialEvaluator> {
    let mut realization = Realization::orbis_mega(TILE_CIRCUMFERENCE);
    realization.projection = ProjectionKind::Cylindrical;
    realization.vertical = VerticalBudget::orbis_radial_191();
    let proj = WorldProjection::new(realization, model.body_params.radius_m)?;
    MaterialEvaluator::new(model.clone(), proj)
}

/// Renders one tile to PNG bytes with a fresh [`tile_evaluator`].
pub fn render_tile(model: &Arc<ReadModel>, req: TileRequest) -> DeepTimeResult<Vec<u8>> {
    render_tile_with(&tile_evaluator(model)?, req)
}

/// Renders one tile to PNG bytes with an evaluator from [`tile_evaluator`].
pub fn render_tile_with(ev: &MaterialEvaluator, req: TileRequest) -> DeepTimeResult<Vec<u8>> {
    let model = ev.model();
    let ring = usize::from(req.layer.shaded());
    let grid = sample_grid(ev, req, ring)?;
    let t = TILE_SIZE as usize;
    let n = t + 2 * ring;
    let radius_m = model.body_params.radius_m;
    let shade = match req.layer {
        TileLayer::Terrain => Some(shade(&grid, req, radius_m, 0.85, 0.5)),
        TileLayer::Rock => Some(shade(&grid, req, radius_m, 0.6, 0.35)),
        _ => None,
    };
    let rock: Vec<[f64; 3]> = model
        .material_catalog
        .materials
        .iter()
        .map(|m| rock_rgb(&m.key, &m.family))
        .collect();
    let mut rgb = Vec::with_capacity(t * t * 3);
    for j in 0..t {
        for i in 0..t {
            let p = &grid[(j + ring) * n + i + ring];
            let k = shade.as_ref().map_or(1.0, |s| s[j * t + i]);
            for v in colour(req.layer, p, k, &rock) {
                rgb.push(v.round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    encode_png(&rgb, TILE_SIZE, TILE_SIZE)
}

fn encode_png(rgb: &[u8], w: u32, h: u32) -> DeepTimeResult<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| DeepTimeError::invalid_config(format!("png header: {e}")))?;
        writer
            .write_image_data(rgb)
            .map_err(|e| DeepTimeError::invalid_config(format!("png data: {e}")))?;
    }
    Ok(out)
}
