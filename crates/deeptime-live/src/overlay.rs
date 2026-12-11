// SPDX-License-Identifier: MPL-2.0
//! Isolated live-overlay data model: coarse cubed-sphere topology with exact areas, the tiny
//! read-only `LiveBaseline` restricted from a `ReadModel`, sequenced `LiveCommand`s, tracer
//! registry types, and the immutable clone-cheap `LiveOverlaySnapshot`.
//!
//! Nothing in this module holds, borrows, or clones a `ReadModel` after construction (Decision
//! D-08): `LiveBaseline::from_read_model` copies a few coarse `f32` arrays and the planet pin.

use deeptime_model::{
    DeepTimeError, DeepTimeResult, DenseFieldPlane, FieldBuffer, PlanetId, ReadModel,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// Coarse live resolutions supported by the overlay solver.
pub const SUPPORTED_N_D: [u32; 2] = [16, 32];
/// Default coarse live resolution (6 * 32 * 32 = 6144 cells).
pub const DEFAULT_N_D: u32 = 32;
/// Stefan-Boltzmann constant (W m^-2 K^-4).
pub const STEFAN_BOLTZMANN: f64 = 5.670_374_419e-8;
/// Sea level used to split land from ocean when restricting elevation (m).
pub const SEA_LEVEL_M: f32 = 0.0;
/// Largest wind speed accepted in a baseline (m/s); rejects corrupt inputs explicitly.
pub const MAX_WIND_M_S: f64 = 400.0;

// ---------------------------------------------------------------------------------------------
// Cubed-sphere geometry (face convention identical to `deeptime-core::mesh`)
// ---------------------------------------------------------------------------------------------

/// Unnormalized direction of face coordinates `(xi, eta)` (equiangular, `|xi|,|eta| <= 1` inside
/// the face; values slightly beyond 1 give directions across the cube edge).
#[inline]
fn face_dir_unnorm(face: usize, xi: f64, eta: f64) -> [f64; 3] {
    let x = (xi * FRAC_PI_4).tan();
    let y = (eta * FRAC_PI_4).tan();
    match face {
        0 => [1.0, y, -x],
        1 => [-1.0, y, x],
        2 => [x, 1.0, -y],
        3 => [x, -1.0, y],
        4 => [x, y, 1.0],
        _ => [-x, y, -1.0],
    }
}

/// Maps a (not necessarily unit) direction to `(face, xi, eta)` with `xi, eta in [-1, 1]`.
#[inline]
pub fn dir_to_face_xi_eta(d: [f64; 3]) -> (usize, f64, f64) {
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    let (face, x, y) = if ax >= ay && ax >= az {
        if d[0] >= 0.0 {
            (0, -d[2] / d[0], d[1] / d[0])
        } else {
            (1, d[2] / (-d[0]), d[1] / (-d[0]))
        }
    } else if ay >= ax && ay >= az {
        if d[1] >= 0.0 {
            (2, d[0] / d[1], -d[2] / d[1])
        } else {
            (3, d[0] / (-d[1]), d[2] / (-d[1]))
        }
    } else if d[2] >= 0.0 {
        (4, d[0] / d[2], d[1] / d[2])
    } else {
        (5, -d[0] / (-d[2]), d[1] / (-d[2]))
    };
    (
        face,
        (x.atan() / FRAC_PI_4).clamp(-1.0, 1.0),
        (y.atan() / FRAC_PI_4).clamp(-1.0, 1.0),
    )
}

#[inline]
pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub(crate) fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

#[inline]
pub(crate) fn unit(a: [f64; 3]) -> [f64; 3] {
    let n = norm(a);
    [a[0] / n, a[1] / n, a[2] / n]
}

/// Great-circle angle between two unit vectors (stable for tiny and near-antipodal angles).
#[inline]
pub(crate) fn angle_between(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(cross(a, b)).atan2(dot(a, b))
}

/// Local `(east, north)` unit tangent vectors at unit position `r` using the global `+Y` spin axis
/// (right-handed: `east x north = r`). Cell centers of even-`N` cubed spheres never sit on a pole,
/// so the pole degeneracy is unreachable for grid cells.
pub(crate) fn tangent_basis(r: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let east_raw = cross([0.0, 1.0, 0.0], r);
    let east = if norm(east_raw) < 1e-12 {
        [0.0, 0.0, -1.0]
    } else {
        unit(east_raw)
    };
    let north = cross(r, east);
    (east, north)
}

/// Exact area on the unit sphere of the quadrilateral with great-circle edges `v00 v10 v11 v01`
/// (two Van Oosterom-Strackee spherical triangles).
fn quad_area_unit(v00: [f64; 3], v10: [f64; 3], v11: [f64; 3], v01: [f64; 3]) -> f64 {
    fn tri(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
        let num = dot(a, cross(b, c)).abs();
        let den = 1.0 + dot(a, b) + dot(b, c) + dot(c, a);
        2.0 * num.atan2(den)
    }
    tri(v00, v10, v11) + tri(v00, v11, v01)
}

/// Coarse live cubed-sphere resolution (`N_d`) with face/cell indexing
/// `index = (face * N + j) * N + i` (same as `deeptime-core`, so `ReadModel` planes align).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LiveGridSpec {
    n_d: u32,
}

impl Default for LiveGridSpec {
    fn default() -> Self {
        Self { n_d: DEFAULT_N_D }
    }
}

impl LiveGridSpec {
    /// Validates `n_d` against [`SUPPORTED_N_D`] (16 or 32); anything else is an explicit error.
    pub fn new(n_d: u32) -> DeepTimeResult<Self> {
        if SUPPORTED_N_D.contains(&n_d) {
            Ok(Self { n_d })
        } else {
            Err(DeepTimeError::invalid_config(format!(
                "live grid N_d must be one of {SUPPORTED_N_D:?}, got {n_d}"
            )))
        }
    }

    #[inline]
    pub fn n_d(&self) -> u32 {
        self.n_d
    }

    #[inline]
    pub fn cell_count(&self) -> usize {
        6 * (self.n_d as usize) * (self.n_d as usize)
    }

    #[inline]
    pub fn cell_index(&self, face: usize, i: usize, j: usize) -> usize {
        (face * self.n_d as usize + j) * self.n_d as usize + i
    }

    #[inline]
    pub fn index_to_fij(&self, idx: usize) -> (usize, usize, usize) {
        let n = self.n_d as usize;
        (idx / (n * n), (idx % (n * n)) % n, (idx % (n * n)) / n)
    }

    /// O(1) cell containing the (not necessarily unit, but nonzero) direction `dir`.
    #[inline]
    pub fn locate(&self, dir: [f64; 3]) -> usize {
        let (face, xi, eta) = dir_to_face_xi_eta(dir);
        let n = self.n_d as f64;
        let hi = self.n_d as isize - 1;
        let i = (((xi + 1.0) * 0.5 * n).floor() as isize).clamp(0, hi) as usize;
        let j = (((eta + 1.0) * 0.5 * n).floor() as isize).clamp(0, hi) as usize;
        self.cell_index(face, i, j)
    }

    /// Face-coordinate bounds `(xi0, xi1, eta0, eta1)` of a cell.
    fn bounds(&self, i: usize, j: usize) -> (f64, f64, f64, f64) {
        let d = 2.0 / self.n_d as f64;
        (
            -1.0 + i as f64 * d,
            -1.0 + (i + 1) as f64 * d,
            -1.0 + j as f64 * d,
            -1.0 + (j + 1) as f64 * d,
        )
    }

    pub fn center_dir(&self, face: usize, i: usize, j: usize) -> [f64; 3] {
        let (x0, x1, e0, e1) = self.bounds(i, j);
        unit(face_dir_unnorm(face, 0.5 * (x0 + x1), 0.5 * (e0 + e1)))
    }

    /// Exact unit-sphere area of a cell of an arbitrary `n`-per-face equiangular grid.
    pub(crate) fn cell_area_unit_for(n: u32, face: usize, i: usize, j: usize) -> f64 {
        let d = 2.0 / n as f64;
        let (x0, x1) = (-1.0 + i as f64 * d, -1.0 + (i + 1) as f64 * d);
        let (e0, e1) = (-1.0 + j as f64 * d, -1.0 + (j + 1) as f64 * d);
        quad_area_unit(
            unit(face_dir_unnorm(face, x0, e0)),
            unit(face_dir_unnorm(face, x1, e0)),
            unit(face_dir_unnorm(face, x1, e1)),
            unit(face_dir_unnorm(face, x0, e1)),
        )
    }
}

/// Shared edge between two cells with a direction-resolved unit normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveEdge {
    pub a: u32,
    pub b: u32,
    /// Great-circle edge length on the unit sphere (multiply by the planet radius for meters).
    pub length_unit: f64,
    /// Unit tangent at the edge midpoint, perpendicular to the edge, pointing from `a` to `b`.
    pub normal: [f64; 3],
}

/// Exact topology of the live grid: centers, tangent bases, exact areas, and the `12 N_d^2`
/// unique shared edges across which tracer flux is exchanged (including cube seams).
#[derive(Clone, Debug)]
pub struct LiveTopology {
    pub spec: LiveGridSpec,
    pub center: Vec<[f64; 3]>,
    pub east: Vec<[f64; 3]>,
    pub north: Vec<[f64; 3]>,
    pub lat_rad: Vec<f64>,
    pub area_unit: Vec<f64>,
    pub edges: Vec<LiveEdge>,
}

impl LiveTopology {
    pub fn build(spec: LiveGridSpec) -> DeepTimeResult<Self> {
        let n = spec.n_d() as usize;
        let cells = spec.cell_count();
        let mut center = Vec::with_capacity(cells);
        let mut east = Vec::with_capacity(cells);
        let mut north = Vec::with_capacity(cells);
        let mut lat_rad = Vec::with_capacity(cells);
        let mut area_unit = Vec::with_capacity(cells);
        let mut edges = Vec::with_capacity(12 * n * n);
        let mut degree = vec![0u8; cells];
        let eps = 1e-6;

        for face in 0..6 {
            for j in 0..n {
                for i in 0..n {
                    let c = spec.center_dir(face, i, j);
                    let (e, nn) = tangent_basis(c);
                    center.push(c);
                    east.push(e);
                    north.push(nn);
                    lat_rad.push(c[1].clamp(-1.0, 1.0).asin());
                    area_unit.push(LiveGridSpec::cell_area_unit_for(spec.n_d(), face, i, j));
                }
            }
        }

        for face in 0..6 {
            for j in 0..n {
                for i in 0..n {
                    let idx = spec.cell_index(face, i, j);
                    let (x0, x1, e0, e1) = spec.bounds(i, j);
                    let (xc, ec) = (0.5 * (x0 + x1), 0.5 * (e0 + e1));
                    let corner = |x: f64, e: f64| unit(face_dir_unnorm(face, x, e));
                    // side: endpoints of the shared edge and a probe just across it
                    let sides: [([f64; 3], [f64; 3], f64, f64); 4] = [
                        (corner(x0, e0), corner(x0, e1), x0 - eps, ec),
                        (corner(x1, e0), corner(x1, e1), x1 + eps, ec),
                        (corner(x0, e0), corner(x1, e0), xc, e0 - eps),
                        (corner(x0, e1), corner(x1, e1), xc, e1 + eps),
                    ];
                    for (v1, v2, px, pe) in sides {
                        let nb = spec.locate(face_dir_unnorm(face, px, pe));
                        if nb == idx {
                            return Err(DeepTimeError::invalid_config(format!(
                                "live topology: cell {idx} resolved to itself across an edge"
                            )));
                        }
                        degree[idx] += 1;
                        if idx > nb {
                            continue;
                        }
                        let m = unit([v1[0] + v2[0], v1[1] + v2[1], v1[2] + v2[2]]);
                        let t = unit([v2[0] - v1[0], v2[1] - v1[1], v2[2] - v1[2]]);
                        let mut nrm = unit(cross(m, t));
                        let toward = [
                            center[nb][0] - center[idx][0],
                            center[nb][1] - center[idx][1],
                            center[nb][2] - center[idx][2],
                        ];
                        if dot(nrm, toward) < 0.0 {
                            nrm = [-nrm[0], -nrm[1], -nrm[2]];
                        }
                        edges.push(LiveEdge {
                            a: idx as u32,
                            b: nb as u32,
                            length_unit: angle_between(v1, v2),
                            normal: nrm,
                        });
                    }
                }
            }
        }

        if edges.len() != 12 * n * n || degree.iter().any(|&d| d != 4) {
            return Err(DeepTimeError::invalid_config(format!(
                "live topology is not a closed 4-neighbor cubed sphere (edges={}, expected {})",
                edges.len(),
                12 * n * n
            )));
        }
        Ok(Self {
            spec,
            center,
            east,
            north,
            lat_rad,
            area_unit,
            edges,
        })
    }

    /// Exact total unit-sphere area (`4 pi` to rounding).
    pub fn total_area_unit(&self) -> f64 {
        self.area_unit.iter().sum()
    }

    /// Cell area in m^2 on a planet of radius `radius_m`.
    pub fn area_m2(&self, radius_m: f64) -> Vec<f64> {
        self.area_unit
            .iter()
            .map(|a| a * radius_m * radius_m)
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Baseline
// ---------------------------------------------------------------------------------------------

/// Where the baseline wind field came from (never silently invented).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindSource {
    /// `climate.wind_east_m_s` / `climate.wind_north_m_s` planes in the `ReadModel`.
    ReadModelFields,
    /// The `ReadModel` publishes no wind planes, so a documented zonal-mean climatology
    /// (trades, westerlies, polar easterlies) is used instead.
    ZonalClimatology,
}

/// Documented zonal-mean surface wind `(east, north)` in m/s at latitude `lat_rad`.
pub fn zonal_climatology_wind(lat_rad: f64) -> (f64, f64) {
    let east = -8.0 * (3.0 * lat_rad).cos();
    let north = -1.2 * (2.0 * lat_rad).sin();
    (east, north)
}

/// Tiny read-only baseline restricted from a `ReadModel` onto the live grid. It never holds or
/// clones the `ReadModel`; it is a few `6 N_d^2` `f32` arrays (~150 KB at `N_d = 32`).
#[derive(Clone, Debug, PartialEq)]
pub struct LiveBaseline {
    pub grid: LiveGridSpec,
    pub planet_id: PlanetId,
    pub planet_radius_m: f64,
    pub obliquity_rad: f64,
    pub orbital_period_days: f64,
    pub elevation_m: Vec<f32>,
    pub mean_temp_k: Vec<f32>,
    pub precip_m_s: Vec<f32>,
    pub wind_east_m_s: Vec<f32>,
    pub wind_north_m_s: Vec<f32>,
    pub land_frac: Vec<f32>,
    pub wind_source: WindSource,
}

impl LiveBaseline {
    /// Strict validation of every array and scalar.
    pub fn validate(&self) -> DeepTimeResult<()> {
        let n = self.grid.cell_count();
        let arrays: [(&str, &Vec<f32>); 6] = [
            ("elevation_m", &self.elevation_m),
            ("mean_temp_k", &self.mean_temp_k),
            ("precip_m_s", &self.precip_m_s),
            ("wind_east_m_s", &self.wind_east_m_s),
            ("wind_north_m_s", &self.wind_north_m_s),
            ("land_frac", &self.land_frac),
        ];
        for (name, v) in arrays {
            if v.len() != n {
                return Err(DeepTimeError::invalid_config(format!(
                    "baseline '{name}' has {} cells, expected {n}",
                    v.len()
                )));
            }
            if v.iter().any(|x| !x.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "baseline '{name}' contains non-finite values"
                )));
            }
        }
        if !(self.planet_radius_m.is_finite() && self.planet_radius_m > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "baseline planet_radius_m must be finite and > 0",
            ));
        }
        if !self.obliquity_rad.is_finite() || self.obliquity_rad.abs() > FRAC_PI_2 {
            return Err(DeepTimeError::invalid_config(
                "baseline obliquity_rad must be finite and within +-pi/2",
            ));
        }
        if !(self.orbital_period_days.is_finite() && self.orbital_period_days >= 1.0) {
            return Err(DeepTimeError::invalid_config(
                "baseline orbital_period_days must be finite and >= 1",
            ));
        }
        if self
            .mean_temp_k
            .iter()
            .any(|&t| !(1.0..=2000.0).contains(&t))
        {
            return Err(DeepTimeError::invalid_config(
                "baseline mean_temp_k must lie in [1, 2000] K",
            ));
        }
        if self.precip_m_s.iter().any(|&p| p < 0.0) {
            return Err(DeepTimeError::invalid_config(
                "baseline precip_m_s must be >= 0",
            ));
        }
        if self.land_frac.iter().any(|&f| !(0.0..=1.0).contains(&f)) {
            return Err(DeepTimeError::invalid_config(
                "baseline land_frac must lie in [0, 1]",
            ));
        }
        let wind_bad = |v: &Vec<f32>| v.iter().any(|&w| (w as f64).abs() > MAX_WIND_M_S);
        if wind_bad(&self.wind_east_m_s) || wind_bad(&self.wind_north_m_s) {
            return Err(DeepTimeError::invalid_config(format!(
                "baseline wind exceeds {MAX_WIND_M_S} m/s"
            )));
        }
        Ok(())
    }

    /// Deterministic analytic Earth-like baseline (continents from a smooth spherical-harmonic
    /// pattern, meridional temperature profile, ITCZ precipitation, zonal climatology winds).
    /// For tools, demos, and tests that have no published planet.
    pub fn idealized_earthlike(grid: LiveGridSpec, planet_id: PlanetId) -> DeepTimeResult<Self> {
        let topo = LiveTopology::build(grid)?;
        let n = grid.cell_count();
        let mut b = Self {
            grid,
            planet_id,
            planet_radius_m: 6_371_000.0,
            obliquity_rad: 23.439_f64.to_radians(),
            orbital_period_days: 365.25,
            elevation_m: vec![0.0; n],
            mean_temp_k: vec![0.0; n],
            precip_m_s: vec![0.0; n],
            wind_east_m_s: vec![0.0; n],
            wind_north_m_s: vec![0.0; n],
            land_frac: vec![0.0; n],
            wind_source: WindSource::ZonalClimatology,
        };
        for i in 0..n {
            let c = topo.center[i];
            let lat = topo.lat_rad[i];
            let pattern = (2.1 * c[0] + 0.7).sin() * (1.7 * c[1]).cos() * (1.3 * c[2] + 0.4).cos();
            let land = pattern > 0.1;
            b.elevation_m[i] = if land {
                (300.0 + 2500.0 * pattern.max(0.0)) as f32
            } else {
                -3500.0
            };
            b.land_frac[i] = if land { 1.0 } else { 0.0 };
            b.mean_temp_k[i] = (301.0 - 52.0 * lat.sin().powi(2)) as f32;
            let itcz = (-(lat / 0.18).powi(2)).exp();
            b.precip_m_s[i] = ((1.2 + 2.0 * itcz) / (365.25 * 86_400.0)) as f32;
            let (u, v) = zonal_climatology_wind(lat);
            b.wind_east_m_s[i] = u as f32;
            b.wind_north_m_s[i] = v as f32;
        }
        b.validate()?;
        Ok(b)
    }

    /// Conservatively restricts a published `ReadModel` onto the coarse live grid by exact
    /// fine-cell-area weighting. Required planes: `surface.elevation_m`, `climate.mean_temp_k`,
    /// `climate.precip_m_s` (missing => `UnknownField`, never a fabricated value). Wind comes from
    /// `climate.wind_east_m_s`/`climate.wind_north_m_s` when both planes are present in
    /// `rm.fields`, otherwise from the documented zonal climatology (recorded in `wind_source`),
    /// which allows slim `planet-client` packs that keep the full `field_catalog` while stripping
    /// non-synthesis planes.
    ///
    /// `planet_id` is passed in (the content hash is expensive; callers already hold it).
    pub fn from_read_model(
        rm: &ReadModel,
        planet_id: PlanetId,
        grid: LiveGridSpec,
    ) -> DeepTimeResult<Self> {
        let topo = LiveTopology::build(grid)?;
        let cells = grid.cell_count();
        let mut cache: BTreeMap<u32, Restriction> = BTreeMap::new();

        fn plane<'a>(rm: &'a ReadModel, name: &str) -> DeepTimeResult<&'a DenseFieldPlane> {
            let id = rm.field_catalog.get_by_name(name)?.id;
            let plane = rm
                .fields
                .get(&id)
                .ok_or_else(|| DeepTimeError::unknown_field(name))?;
            let res = plane.face_res;
            if res == 0 || plane.buffer.len() != 6 * (res as usize) * (res as usize) {
                return Err(DeepTimeError::invalid_config(format!(
                    "field '{name}' buffer length {} does not match 6 * {res}^2",
                    plane.buffer.len()
                )));
            }
            Ok(plane)
        }
        let mut restrict = |name: &str| -> DeepTimeResult<Vec<f64>> {
            let p = plane(rm, name)?;
            cache
                .entry(p.face_res)
                .or_insert_with(|| Restriction::build(p.face_res, &grid))
                .mean(&p.buffer, name)
        };

        let elev = restrict("surface.elevation_m")?;
        let temp = restrict("climate.mean_temp_k")?;
        let precip = restrict("climate.precip_m_s")?;
        let land = {
            let p = plane(rm, "surface.elevation_m")?;
            cache
                .entry(p.face_res)
                .or_insert_with(|| Restriction::build(p.face_res, &grid))
                .land_fraction(&p.buffer)
        };

        let has_plane = |name: &str| {
            rm.field_catalog
                .get_by_name(name)
                .ok()
                .is_some_and(|d| rm.fields.contains_key(&d.id))
        };
        let have_e = has_plane("climate.wind_east_m_s");
        let have_n = has_plane("climate.wind_north_m_s");
        let (we, wn, wind_source) = match (have_e, have_n) {
            (true, true) => {
                let pe = plane(rm, "climate.wind_east_m_s")?;
                let pn = plane(rm, "climate.wind_north_m_s")?;
                if pe.face_res != pn.face_res {
                    return Err(DeepTimeError::invalid_config(
                        "wind east/north planes have different resolutions",
                    ));
                }
                let (we, wn) = cache
                    .entry(pe.face_res)
                    .or_insert_with(|| Restriction::build(pe.face_res, &grid))
                    .wind(pe.face_res, &pe.buffer, &pn.buffer, &topo)?;
                (we, wn, WindSource::ReadModelFields)
            }
            (false, false) => {
                let mut we = vec![0.0; cells];
                let mut wn = vec![0.0; cells];
                for i in 0..cells {
                    let (u, v) = zonal_climatology_wind(topo.lat_rad[i]);
                    we[i] = u;
                    wn[i] = v;
                }
                (we, wn, WindSource::ZonalClimatology)
            }
            _ => {
                return Err(DeepTimeError::invalid_config(
                    "read model publishes only one of climate.wind_east_m_s / climate.wind_north_m_s",
                ));
            }
        };

        let to_f32 = |v: Vec<f64>| -> Vec<f32> { v.into_iter().map(|x| x as f32).collect() };
        let baseline = Self {
            grid,
            planet_id,
            planet_radius_m: rm.body_params.radius_m,
            obliquity_rad: rm.body_params.obliquity_rad,
            orbital_period_days: rm.body_params.orbital_period_s / 86_400.0,
            elevation_m: to_f32(elev),
            mean_temp_k: to_f32(temp),
            precip_m_s: to_f32(precip),
            wind_east_m_s: to_f32(we),
            wind_north_m_s: to_f32(wn),
            land_frac: to_f32(land),
            wind_source,
        };
        baseline.validate()?;
        Ok(baseline)
    }
}

/// Area-weighted restriction (when `res >= grid.n_d`) or piecewise-constant upsampling (when
/// `res < grid.n_d`) mapping a `ReadModel` plane of resolution `res` onto `grid`.
struct Restriction {
    /// `(src_cell, dst_cell, weight)` entries.
    links: Vec<(u32, u32, f64)>,
    wsum: Vec<f64>,
}

impl Restriction {
    fn build(res: u32, grid: &LiveGridSpec) -> Self {
        let r = res as usize;
        let mut wsum = vec![0.0; grid.cell_count()];
        let mut links = Vec::new();
        if res >= grid.n_d {
            links.reserve(6 * r * r);
            let d = 2.0 / res as f64;
            for face in 0..6 {
                for j in 0..r {
                    for i in 0..r {
                        let idx = (face * r + j) * r + i;
                        let xi = -1.0 + (i as f64 + 0.5) * d;
                        let eta = -1.0 + (j as f64 + 0.5) * d;
                        let c = grid.locate(face_dir_unnorm(face, xi, eta));
                        let w = LiveGridSpec::cell_area_unit_for(res, face, i, j);
                        links.push((idx as u32, c as u32, w));
                        wsum[c] += w;
                    }
                }
            }
        } else {
            let gn = grid.n_d as usize;
            links.reserve(grid.cell_count());
            let d = 2.0 / grid.n_d as f64;
            let rf = res as f64;
            for face in 0..6 {
                for j in 0..gn {
                    for i in 0..gn {
                        let c = (face * gn + j) * gn + i;
                        let xi = -1.0 + (i as f64 + 0.5) * d;
                        let eta = -1.0 + (j as f64 + 0.5) * d;
                        let si = (((xi + 1.0) * 0.5 * rf).floor() as isize)
                            .clamp(0, res as isize - 1) as usize;
                        let sj = (((eta + 1.0) * 0.5 * rf).floor() as isize)
                            .clamp(0, res as isize - 1) as usize;
                        let idx = (face * r + sj) * r + si;
                        links.push((idx as u32, c as u32, 1.0));
                        wsum[c] = 1.0;
                    }
                }
            }
        }
        Self { links, wsum }
    }

    fn value(buf: &FieldBuffer, idx: usize) -> f64 {
        match buf {
            FieldBuffer::F32(v) => v[idx] as f64,
            FieldBuffer::F64(v) => v[idx],
            FieldBuffer::U16(v) => v[idx] as f64,
            FieldBuffer::U32(v) => v[idx] as f64,
        }
    }

    /// Area-weighted coarse mean (or nearest-enclosing upsample when `res < grid.n_d`).
    fn mean(&self, buf: &FieldBuffer, name: &str) -> DeepTimeResult<Vec<f64>> {
        let mut acc = vec![0.0; self.wsum.len()];
        for &(src, dst, w) in &self.links {
            let idx = src as usize;
            let v = Self::value(buf, idx);
            if !v.is_finite() {
                return Err(DeepTimeError::invalid_config(format!(
                    "field '{name}' has a non-finite value at fine cell {idx}"
                )));
            }
            acc[dst as usize] += v * w;
        }
        for (a, &w) in acc.iter_mut().zip(&self.wsum) {
            if w <= 0.0 {
                return Err(DeepTimeError::invalid_config(format!(
                    "field '{name}' fine grid is too coarse to cover every live cell"
                )));
            }
            *a /= w;
        }
        Ok(acc)
    }

    /// Restricts a tangent wind in 3D (so face-local east/north frames never get averaged
    /// across incompatible bases), then projects onto each coarse cell's east/north.
    fn wind(
        &self,
        res: u32,
        east: &FieldBuffer,
        north: &FieldBuffer,
        topo: &LiveTopology,
    ) -> DeepTimeResult<(Vec<f64>, Vec<f64>)> {
        let r = res as usize;
        let d = 2.0 / res as f64;
        let mut acc = vec![[0.0f64; 3]; self.wsum.len()];
        for &(src, dst, w) in &self.links {
            let idx = src as usize;
            let (face, i, j) = (idx / (r * r), (idx % (r * r)) % r, (idx % (r * r)) / r);
            let dir = unit(face_dir_unnorm(
                face,
                -1.0 + (i as f64 + 0.5) * d,
                -1.0 + (j as f64 + 0.5) * d,
            ));
            let (e, n) = tangent_basis(dir);
            let (u, v) = (Self::value(east, idx), Self::value(north, idx));
            if !(u.is_finite() && v.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "wind has a non-finite value at fine cell {idx}"
                )));
            }
            for k in 0..3 {
                acc[dst as usize][k] += (u * e[k] + v * n[k]) * w;
            }
        }
        let mut we = Vec::with_capacity(acc.len());
        let mut wn = Vec::with_capacity(acc.len());
        for (c, (a, &w)) in acc.iter().zip(&self.wsum).enumerate() {
            let v = [a[0] / w, a[1] / w, a[2] / w];
            we.push(dot(v, topo.east[c]));
            wn.push(dot(v, topo.north[c]));
        }
        Ok((we, wn))
    }

    fn land_fraction(&self, buf: &FieldBuffer) -> Vec<f64> {
        let mut acc = vec![0.0; self.wsum.len()];
        for &(src, dst, w) in &self.links {
            if Self::value(buf, src as usize) > SEA_LEVEL_M as f64 {
                acc[dst as usize] += w;
            }
        }
        for (a, &w) in acc.iter_mut().zip(&self.wsum) {
            *a = (*a / w).clamp(0.0, 1.0);
        }
        acc
    }
}

// ---------------------------------------------------------------------------------------------
// Tracers
// ---------------------------------------------------------------------------------------------

/// Which cubemap channel a tracer feeds (explicit, never inferred from its name).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TracerClass {
    Fallout,
    Ash,
    /// Tracked, conserved, and queryable, but not painted into the Planetarium cubemap.
    Other,
}

/// A registered advected tracer. Unknown names are an explicit `InvalidConfig` (D-04).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TracerSpec {
    pub name: String,
    pub class: TracerClass,
    /// Decay half-life in days (`0` = stable).
    pub half_life_days: f64,
    /// Dry settling rate (1/day).
    pub dry_dep_per_day: f64,
    /// Precipitation washout coefficient (per meter of rain).
    pub wet_washout_per_m: f64,
}

impl TracerSpec {
    pub fn fallout_cs137() -> Self {
        Self {
            name: "fallout_cs137".into(),
            class: TracerClass::Fallout,
            half_life_days: 30.17 * 365.25,
            dry_dep_per_day: 0.08,
            wet_washout_per_m: 12.0,
        }
    }

    pub fn volcanic_ash() -> Self {
        Self {
            name: "volcanic_ash".into(),
            class: TracerClass::Ash,
            half_life_days: 0.0,
            dry_dep_per_day: 0.28,
            wet_washout_per_m: 18.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.name.is_empty()
            || self
                .name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(DeepTimeError::invalid_config(
                "tracer name must be non-empty without whitespace or control characters",
            ));
        }
        for (what, v) in [
            ("half_life_days", self.half_life_days),
            ("dry_dep_per_day", self.dry_dep_per_day),
            ("wet_washout_per_m", self.wet_washout_per_m),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(DeepTimeError::invalid_config(format!(
                    "tracer '{}' {what} must be finite and >= 0",
                    self.name
                )));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------------

/// External forcing carried by a [`LiveCommand`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveAction {
    /// Sets the global incoming-flux multiplier (Dyson shade < 1, mirror > 1). Persists.
    SolarFluxMultiplier { factor: f32 },
    /// Injects stratospheric aerosol (`mass_tg` teragrams of soot/sulfate) clearing with an
    /// e-folding time of `tau_days`.
    StratosphericAerosol { mass_tg: f32, tau_days: f32 },
    /// Instantaneous point release of `mass_kg` of a REGISTERED tracer.
    PointRelease {
        pos_unit: [f64; 3],
        tracer: String,
        mass_kg: f64,
    },
    /// Localized surface thermal pulse decaying with e-folding `decay_days`.
    MagmaThermalPulse {
        pos_unit: [f64; 3],
        radius_m: f64,
        heat_w_m2: f32,
        decay_days: f32,
    },
}

/// A sequenced external input. `seq` is contiguous from 1; `effective_day` is the elapsed
/// simulation day at whose start the command takes effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveCommand {
    pub seq: u64,
    pub effective_day: u64,
    pub origin: String,
    pub action: LiveAction,
}

impl LiveCommand {
    pub fn new(
        seq: u64,
        effective_day: u64,
        origin: impl Into<String>,
        action: LiveAction,
    ) -> Self {
        Self {
            seq,
            effective_day,
            origin: origin.into(),
            action,
        }
    }
}

/// An active magma thermal pulse (tiny; carried in snapshots for sub-cell column queries).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagmaPulse {
    pub pos_unit: [f64; 3],
    pub radius_m: f64,
    pub heat_w_m2: f64,
    pub decay_days: f64,
    pub start_day: u64,
}

impl MagmaPulse {
    /// Surface heat flux (W/m^2) at angular distance `dist_rad` on a planet of `radius_m`, at
    /// elapsed day `day` (full inside the radius, linear taper to zero at 1.5 radii).
    pub fn flux_at(&self, dist_rad: f64, planet_radius_m: f64, day: u64) -> f64 {
        let age = day.saturating_sub(self.start_day) as f64;
        let decay = (-age / self.decay_days).exp();
        let d = dist_rad * planet_radius_m;
        let profile = if d <= self.radius_m {
            1.0
        } else if d < 1.5 * self.radius_m {
            1.0 - (d - self.radius_m) / (0.5 * self.radius_m)
        } else {
            0.0
        };
        self.heat_w_m2 * decay * profile
    }
}

/// Visual glow proxy in `[0, 1)` from radiated surface heat flux (W/m^2).
#[inline]
pub fn glow_from_flux(q_w_m2: f64) -> f64 {
    1.0 - (-q_w_m2.max(0.0) / 500.0).exp()
}

// ---------------------------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------------------------

/// Per-tracer layer in a snapshot (kg/m^2).
#[derive(Clone, Debug, PartialEq)]
pub struct TracerLayer {
    pub name: String,
    pub class: TracerClass,
    pub airborne_kg_m2: Vec<f32>,
    pub deposited_kg_m2: Vec<f32>,
}

/// Immutable published overlay for one simulated day. Share it as `Arc<LiveOverlaySnapshot>`;
/// it is a few hundred KB, tagged with its pin `(planet_id, overlay_epoch, elapsed_days,
/// applied_cmd_seq)`.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveOverlaySnapshot {
    pub grid: LiveGridSpec,
    pub planet_id: PlanetId,
    pub planet_radius_m: f64,
    pub overlay_epoch: u64,
    pub elapsed_days: u64,
    /// Highest `s` such that every command with `seq <= s` has taken effect in this snapshot.
    pub applied_cmd_seq: u64,
    pub temp_k: Vec<f32>,
    pub snow_depth_m: Vec<f32>,
    pub sea_ice_m: Vec<f32>,
    pub solar_flux_mult: Vec<f32>,
    pub aerosol_optical_depth: Vec<f32>,
    /// Glow proxy in `[0, 1)` (see [`glow_from_flux`]).
    pub magma_glow: Vec<f32>,
    pub tracers: Vec<TracerLayer>,
    /// Active magma pulses (sub-cell detail for column queries).
    pub magma_pulses: Vec<MagmaPulse>,
}

impl LiveOverlaySnapshot {
    /// Approximate heap footprint in bytes of the per-cell payload.
    pub fn approx_bytes(&self) -> usize {
        let per_cell_fields = 6 + 2 * self.tracers.len();
        per_cell_fields * self.grid.cell_count() * std::mem::size_of::<f32>()
            + self.magma_pulses.len() * std::mem::size_of::<MagmaPulse>()
    }

    pub fn tracer(&self, name: &str) -> DeepTimeResult<&TracerLayer> {
        self.tracers.iter().find(|t| t.name == name).ok_or_else(|| {
            DeepTimeError::invalid_config(format!("snapshot has no tracer named '{name}'"))
        })
    }
}

/// Idempotent target-state answer for one direction (see `engine::query_column`).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnOverlay {
    pub cell: u32,
    pub planet_id: PlanetId,
    pub overlay_epoch: u64,
    pub elapsed_days: u64,
    pub snow_depth_m: f32,
    pub sea_ice_m: f32,
    pub temp_k: f32,
    pub magma_glow: f32,
    pub aerosol_optical_depth: f32,
    pub solar_flux_mult: f32,
    pub tracers: Vec<ColumnTracer>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnTracer {
    pub name: String,
    pub class: TracerClass,
    pub airborne_kg_m2: f32,
    pub deposited_kg_m2: f32,
}

impl ColumnOverlay {
    /// Total ground deposition (kg/m^2) of all `Fallout`-class tracers.
    pub fn fallout_deposition_kg_m2(&self) -> f32 {
        self.tracers
            .iter()
            .filter(|t| t.class == TracerClass::Fallout)
            .map(|t| t.deposited_kg_m2)
            .sum()
    }
}
