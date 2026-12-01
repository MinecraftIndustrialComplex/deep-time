// SPDX-License-Identifier: MPL-2.0
//! `CubedSphere`: the one native spherical mesh, with its primal grid (cells, shared vertices,
//! oriented edges) and its dual mesh (cell centers as dual vertices, dual quads at the
//! `6 N^2 - 6` four-cell vertices and dual triangles at the 8 cube corners), plus fixed-width
//! cell stencil tables (9 entries interior, 8 at the 24 corner-adjacent cells).

use super::geometry::{
    cross3, dir_to_face_xi_eta, dot3, face_lattice_key, face_xi_eta_to_dir, geodesic_angle,
    lat_lon, lattice_key_to_dir, parallel_transport, spherical_quad_area, tangent_basis,
    try_normalize3,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::collections::HashMap;

/// Every face resolution the kernel mesh supports (`N = 2^k * m`).
pub const KERNEL_FACE_RES: [u32; 9] = [8, 16, 32, 48, 64, 96, 128, 256, 512];

/// Width of the fixed cell stencil tables.
pub const STENCIL_WIDTH: usize = 9;

/// One dual element: the cells meeting at one primal vertex, in counter-clockwise order seen
/// from outside the sphere. `len` is 4 (dual quad) or 3 (dual triangle at a cube corner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DualElement {
    pub cells: [u32; 4],
    pub len: u8,
}

impl DualElement {
    #[inline]
    pub fn cells(&self) -> &[u32] {
        &self.cells[..self.len as usize]
    }
}

/// One primal edge between two cells. Positive flux runs from `cells[0]` to `cells[1]`, and
/// `verts` is ordered as `cells[0]` traverses its boundary counter-clockwise, so a vertex
/// streamfunction `psi` gives the edge flux `psi[verts[1]] - psi[verts[0]]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub cells: [u32; 2],
    pub verts: [u32; 2],
    /// Great-circle length of the shared edge (m).
    pub length_m: f64,
    /// Great-circle distance between the two cell centers (m).
    pub center_dist_m: f64,
}

/// Equal-angle gnomonic cubed-sphere mesh at true planetary radius.
///
/// Cell index layout is `face * N^2 + j * N + i` (`u32`).
#[derive(Clone, Debug)]
pub struct CubedSphere {
    face_res: u32,
    radius_m: f64,
    /// Unit cell-center directions.
    pub pos: Vec<[f64; 3]>,
    /// Local unit east vector per cell (right-handed ENU, see `geometry`).
    pub east: Vec<[f64; 3]>,
    /// Local unit north vector per cell.
    pub north: Vec<[f64; 3]>,
    /// Exact spherical-excess cell area (m^2), summing to `4 pi R^2`.
    pub area_m2: Vec<f64>,
    /// Unit directions of the `6 N^2 + 2` shared primal vertices.
    pub vertices: Vec<[f64; 3]>,
    /// Counter-clockwise primal corner vertices of each cell.
    pub cell_vertices: Vec<[u32; 4]>,
    /// Dual element of each primal vertex (indexed like `vertices`).
    pub dual: Vec<DualElement>,
    /// Fixed-width stencil: self first, then the other cells sharing a vertex, ascending.
    /// Unused trailing slots repeat the cell's own index.
    pub stencil: Vec<[u32; STENCIL_WIDTH]>,
    /// Number of valid stencil entries (9 interior, 8 at corner-adjacent cells).
    pub stencil_len: Vec<u8>,
    /// Oriented primal edges (`12 N^2`).
    pub edges: Vec<Edge>,
    /// The 4 edges of each cell in counter-clockwise order starting at the `-eta` side.
    pub cell_edges: Vec<[u32; 4]>,
    /// `+1.0` when the cell is `cells[0]` of the edge (outward flux positive), else `-1.0`.
    pub cell_edge_sign: Vec<[f64; 4]>,
}

impl CubedSphere {
    /// Builds the mesh for a supported `face_res` at `radius_m`.
    pub fn new(face_res: u32, radius_m: f64) -> DeepTimeResult<Self> {
        if !KERNEL_FACE_RES.contains(&face_res) {
            return Err(DeepTimeError::invalid_config(format!(
                "unsupported kernel face_res {face_res}; expected one of {KERNEL_FACE_RES:?}"
            )));
        }
        if !radius_m.is_finite() || radius_m <= 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "mesh radius_m must be finite and > 0, got {radius_m}"
            )));
        }
        let n = face_res as usize;
        let ni = n as i64;
        let cell_count = 6 * n * n;
        let r2 = radius_m * radius_m;

        // Primal vertices identified through integer cube-lattice keys (zero tolerance).
        let mut vertex_of_key: HashMap<[i64; 3], u32> = HashMap::with_capacity(cell_count + 2);
        let mut vertices: Vec<[f64; 3]> = Vec::with_capacity(cell_count + 2);
        let mut cell_vertices = Vec::with_capacity(cell_count);
        let mut pos = Vec::with_capacity(cell_count);
        let mut east = Vec::with_capacity(cell_count);
        let mut north = Vec::with_capacity(cell_count);
        let mut area_m2 = Vec::with_capacity(cell_count);

        for face in 0..6u32 {
            for j in 0..n {
                for i in 0..n {
                    let mut corner_ids = [0u32; 4];
                    let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
                    for (k, &(ci, cj)) in corners.iter().enumerate() {
                        let a = 2 * ci as i64 - ni;
                        let b = 2 * cj as i64 - ni;
                        let key = face_lattice_key(face, a, b, ni);
                        let id = *vertex_of_key.entry(key).or_insert_with(|| {
                            vertices.push(lattice_key_to_dir(key, ni));
                            (vertices.len() - 1) as u32
                        });
                        corner_ids[k] = id;
                    }
                    let a = 2 * i as i64 + 1 - ni;
                    let b = 2 * j as i64 + 1 - ni;
                    let p = lattice_key_to_dir(face_lattice_key(face, a, b, ni), ni);
                    let (e, no) = tangent_basis(p)?;
                    let cv = corner_ids.map(|v| vertices[v as usize]);
                    pos.push(p);
                    east.push(e);
                    north.push(no);
                    area_m2.push(spherical_quad_area(cv[0], cv[1], cv[2], cv[3]) * r2);
                    cell_vertices.push(corner_ids);
                }
            }
        }
        if vertices.len() != cell_count + 2 {
            return Err(DeepTimeError::invalid_config(format!(
                "cubed-sphere vertex count {} != 6N^2+2 = {}",
                vertices.len(),
                cell_count + 2
            )));
        }

        // Vertex -> incident cells (4, or 3 at the 8 cube corners).
        let mut incident = vec![([0u32; 4], 0u8); vertices.len()];
        for (c, cv) in cell_vertices.iter().enumerate() {
            for &v in cv {
                let slot = &mut incident[v as usize];
                if slot.1 >= 4 {
                    return Err(DeepTimeError::invalid_config(
                        "primal vertex with more than 4 incident cells",
                    ));
                }
                slot.0[slot.1 as usize] = c as u32;
                slot.1 += 1;
            }
        }
        let mut dual = Vec::with_capacity(vertices.len());
        for (v, &(cells, len)) in incident.iter().enumerate() {
            if !(3..=4).contains(&len) {
                return Err(DeepTimeError::invalid_config(format!(
                    "primal vertex {v} has {len} incident cells"
                )));
            }
            dual.push(order_ccw(vertices[v], &cells[..len as usize], &pos, len)?);
        }

        // Fixed-width stencils: union of the dual elements at the 4 corners.
        let mut stencil = Vec::with_capacity(cell_count);
        let mut stencil_len = Vec::with_capacity(cell_count);
        for (c, cv) in cell_vertices.iter().enumerate() {
            let mut members: Vec<u32> = Vec::with_capacity(16);
            for &v in cv {
                members.extend_from_slice(dual[v as usize].cells());
            }
            members.sort_unstable();
            members.dedup();
            members.retain(|&m| m != c as u32);
            let len = members.len() + 1;
            if len != 9 && len != 8 {
                return Err(DeepTimeError::invalid_config(format!(
                    "cell {c} stencil has {len} entries (expected 9 or 8)"
                )));
            }
            let mut row = [c as u32; STENCIL_WIDTH];
            row[1..len].copy_from_slice(&members);
            stencil.push(row);
            stencil_len.push(len as u8);
        }

        // Oriented primal edges.
        let mut edge_of_pair: HashMap<(u32, u32), u32> = HashMap::with_capacity(2 * cell_count);
        let mut edges: Vec<Edge> = Vec::with_capacity(2 * cell_count);
        let mut cell_edges = vec![[0u32; 4]; cell_count];
        let mut cell_edge_sign = vec![[0.0f64; 4]; cell_count];
        for c in 0..cell_count {
            let cv = cell_vertices[c];
            for k in 0..4 {
                let v0 = cv[k];
                let v1 = cv[(k + 1) % 4];
                let pair = (v0.min(v1), v0.max(v1));
                if let Some(&e) = edge_of_pair.get(&pair) {
                    let edge = &mut edges[e as usize];
                    if edge.cells[1] != u32::MAX {
                        return Err(DeepTimeError::invalid_config(
                            "primal edge shared by more than two cells",
                        ));
                    }
                    edge.cells[1] = c as u32;
                    cell_edges[c][k] = e;
                    cell_edge_sign[c][k] = -1.0;
                } else {
                    let e = edges.len() as u32;
                    edge_of_pair.insert(pair, e);
                    edges.push(Edge {
                        cells: [c as u32, u32::MAX],
                        verts: [v0, v1],
                        length_m: geodesic_angle(vertices[v0 as usize], vertices[v1 as usize])
                            * radius_m,
                        center_dist_m: 0.0,
                    });
                    cell_edges[c][k] = e;
                    cell_edge_sign[c][k] = 1.0;
                }
            }
        }
        for (e, edge) in edges.iter_mut().enumerate() {
            if edge.cells[1] == u32::MAX {
                return Err(DeepTimeError::invalid_config(format!(
                    "primal edge {e} has only one cell (mesh not closed)"
                )));
            }
            edge.center_dist_m =
                geodesic_angle(pos[edge.cells[0] as usize], pos[edge.cells[1] as usize]) * radius_m;
        }
        if edges.len() != 2 * cell_count {
            return Err(DeepTimeError::invalid_config(format!(
                "edge count {} != 12N^2",
                edges.len()
            )));
        }

        Ok(Self {
            face_res,
            radius_m,
            pos,
            east,
            north,
            area_m2,
            vertices,
            cell_vertices,
            dual,
            stencil,
            stencil_len,
            edges,
            cell_edges,
            cell_edge_sign,
        })
    }

    #[inline]
    pub fn face_res(&self) -> u32 {
        self.face_res
    }

    #[inline]
    pub fn radius_m(&self) -> f64 {
        self.radius_m
    }

    #[inline]
    pub fn cell_count(&self) -> usize {
        self.pos.len()
    }

    /// Valid stencil entries of `cell` (self first).
    #[inline]
    pub fn stencil_of(&self, cell: usize) -> &[u32] {
        &self.stencil[cell][..self.stencil_len[cell] as usize]
    }

    /// Mean cell spacing `sqrt(area)` of `cell` (m).
    #[inline]
    pub fn cell_spacing_m(&self, cell: usize) -> f64 {
        self.area_m2[cell].sqrt()
    }

    /// `(face, i, j)` of a cell index.
    #[inline]
    pub fn cell_fij(&self, cell: u32) -> (u32, u32, u32) {
        let n = self.face_res;
        (cell / (n * n), cell % n, (cell / n) % n)
    }

    /// Cell index of `(face, i, j)`.
    #[inline]
    pub fn cell_index(&self, face: u32, i: u32, j: u32) -> u32 {
        let n = self.face_res;
        face * n * n + j * n + i
    }

    /// The cell whose closed equal-angle rectangle contains `dir` (normalized internally).
    pub fn locate(&self, dir: [f64; 3]) -> DeepTimeResult<u32> {
        let unit = try_normalize3(dir).ok_or_else(|| {
            DeepTimeError::invalid_config(format!("locate: invalid direction {dir:?}"))
        })?;
        let (face, xi, eta) = dir_to_face_xi_eta(unit);
        let n = self.face_res;
        let to_idx = |t: f64| -> u32 { (((t + 1.0) * 0.5 * n as f64).floor() as u32).min(n - 1) };
        Ok(self.cell_index(face, to_idx(xi), to_idx(eta)))
    }

    /// Geocentric `(lat, lon)` of a cell center.
    pub fn cell_lat_lon(&self, cell: u32) -> (f64, f64) {
        lat_lon(self.pos[cell as usize])
    }

    /// 3D vector of local `(east, north)` components at `cell`.
    #[inline]
    pub fn tangent_to_3d(&self, cell: usize, v: [f64; 2]) -> [f64; 3] {
        let e = self.east[cell];
        let n = self.north[cell];
        [
            v[0] * e[0] + v[1] * n[0],
            v[0] * e[1] + v[1] * n[1],
            v[0] * e[2] + v[1] * n[2],
        ]
    }

    /// Local `(east, north)` components at `cell` of a 3D vector (tangent part only).
    #[inline]
    pub fn tangent_from_3d(&self, cell: usize, v: [f64; 3]) -> [f64; 2] {
        [dot3(v, self.east[cell]), dot3(v, self.north[cell])]
    }

    /// Parallel-transports local tangent components `v` from cell `from` to cell `to` along the
    /// connecting great circle. Errors for antipodal cell pairs.
    pub fn transport_tangent(&self, from: u32, to: u32, v: [f64; 2]) -> DeepTimeResult<[f64; 2]> {
        let (f, t) = (from as usize, to as usize);
        if f >= self.cell_count() || t >= self.cell_count() {
            return Err(DeepTimeError::invalid_config(format!(
                "transport_tangent: cell index out of range ({from}, {to})"
            )));
        }
        let v3 = self.tangent_to_3d(f, v);
        let moved = parallel_transport(self.pos[f], self.pos[t], v3)?;
        Ok(self.tangent_from_3d(t, moved))
    }
}

/// Sorts the cells around primal vertex `v` counter-clockwise as seen from outside.
fn order_ccw(v: [f64; 3], cells: &[u32], pos: &[[f64; 3]], len: u8) -> DeepTimeResult<DualElement> {
    let helper = if v[0].abs() <= v[1].abs() && v[0].abs() <= v[2].abs() {
        [1.0, 0.0, 0.0]
    } else if v[1].abs() <= v[2].abs() {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let t1 = try_normalize3(cross3(helper, v))
        .ok_or_else(|| DeepTimeError::invalid_config("degenerate vertex tangent frame"))?;
    let t2 = cross3(v, t1);
    let mut keyed: Vec<(f64, u32)> = cells
        .iter()
        .map(|&c| {
            let p = pos[c as usize];
            (dot3(p, t2).atan2(dot3(p, t1)), c)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Rotate so the smallest cell index comes first (orientation-preserving, deterministic).
    let start = keyed
        .iter()
        .enumerate()
        .min_by_key(|(_, k)| k.1)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let mut out = [0u32; 4];
    for k in 0..len as usize {
        out[k] = keyed[(start + k) % len as usize].1;
    }
    Ok(DualElement { cells: out, len })
}

/// Unit-sphere center of equal-angle cell `(face, i, j)` at resolution `n` (any `n >= 1`).
pub fn cell_center_dir(n: u32, face: u32, i: u32, j: u32) -> [f64; 3] {
    let d = 2.0 / n as f64;
    face_xi_eta_to_dir(
        face,
        -1.0 + (i as f64 + 0.5) * d,
        -1.0 + (j as f64 + 0.5) * d,
    )
}
