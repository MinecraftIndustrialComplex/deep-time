// SPDX-License-Identifier: MPL-2.0
//! `HydroGrid`: the hydrology view of the kernel `CubedSphere`: cell areas, unit positions and the
//! fixed-width 8-neighbour adjacency (7 at the 24 corner-adjacent cells) with geodesic
//! center-to-center distances. Face seams are ordinary neighbours here, so every routing,
//! erosion and transport rule is seam-free by construction.

use deeptime_kernel::mesh::{CubedSphere, geodesic_angle};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Sentinel for "no cell" (outlet, pit, unset receiver).
pub const NO_CELL: u32 = u32::MAX;

/// Maximum neighbour count of a cubed-sphere cell (stencil width minus self).
pub const MAX_NEIGHBORS: usize = 8;

/// Hydrology adjacency over the native mesh.
#[derive(Clone, Debug)]
pub struct HydroGrid {
    pub radius_m: f64,
    pub face_res: u32,
    /// Unit cell-center directions.
    pub pos: Vec<[f64; 3]>,
    /// Exact spherical cell areas (m^2).
    pub area_m2: Vec<f64>,
    /// Neighbour cell indices; unused trailing slots hold `NO_CELL`.
    pub nbr: Vec<[u32; MAX_NEIGHBORS]>,
    /// Number of valid neighbours (8, or 7 at corner-adjacent cells).
    pub nbr_len: Vec<u8>,
    /// Geodesic center-to-center distance to each neighbour (m).
    pub nbr_dist_m: Vec<[f64; MAX_NEIGHBORS]>,
    /// Primal edges `(cell_a, cell_b, edge_length_m, center_distance_m)` for conservative fluxes.
    pub edges: Vec<(u32, u32, f64, f64)>,
}

impl HydroGrid {
    /// Builds the hydrology adjacency from the kernel mesh stencil tables.
    pub fn from_mesh(mesh: &CubedSphere) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        let mut nbr = vec![[NO_CELL; MAX_NEIGHBORS]; n];
        let mut nbr_len = vec![0u8; n];
        let mut nbr_dist_m = vec![[0.0; MAX_NEIGHBORS]; n];
        for c in 0..n {
            let st = mesh.stencil_of(c);
            let others = &st[1..];
            if others.len() > MAX_NEIGHBORS {
                return Err(DeepTimeError::invalid_config(format!(
                    "cell {c} has {} neighbours (max {MAX_NEIGHBORS})",
                    others.len()
                )));
            }
            for (k, &o) in others.iter().enumerate() {
                nbr[c][k] = o;
                nbr_dist_m[c][k] =
                    geodesic_angle(mesh.pos[c], mesh.pos[o as usize]) * mesh.radius_m();
            }
            nbr_len[c] = others.len() as u8;
        }
        let edges = mesh
            .edges
            .iter()
            .map(|e| (e.cells[0], e.cells[1], e.length_m, e.center_dist_m))
            .collect();
        Ok(Self {
            edges,
            radius_m: mesh.radius_m(),
            face_res: mesh.face_res(),
            pos: mesh.pos.clone(),
            area_m2: mesh.area_m2.clone(),
            nbr,
            nbr_len,
            nbr_dist_m,
        })
    }

    #[inline]
    pub fn cell_count(&self) -> usize {
        self.pos.len()
    }

    /// Valid neighbours of `c` with their center distances.
    #[inline]
    pub fn neighbors(&self, c: usize) -> impl Iterator<Item = (u32, f64)> + '_ {
        let len = self.nbr_len[c] as usize;
        self.nbr[c][..len]
            .iter()
            .copied()
            .zip(self.nbr_dist_m[c][..len].iter().copied())
    }

    /// Center distance between neighbouring cells `a` and `b`, or an error when not adjacent.
    pub fn link_length_m(&self, a: u32, b: u32) -> DeepTimeResult<f64> {
        self.neighbors(a as usize)
            .find(|&(o, _)| o == b)
            .map(|(_, d)| d)
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!("cells {a} and {b} are not neighbours"))
            })
    }

    /// Cube face of a cell.
    #[inline]
    pub fn face_of(&self, c: u32) -> u32 {
        c / (self.face_res * self.face_res)
    }

    /// Validates that a per-cell field has the grid length and finite values.
    pub fn check_field(&self, name: &str, v: &[f64]) -> DeepTimeResult<()> {
        if v.len() != self.cell_count() {
            return Err(DeepTimeError::invalid_config(format!(
                "{name}: length {} != cell count {}",
                v.len(),
                self.cell_count()
            )));
        }
        if let Some(i) = v.iter().position(|x| !x.is_finite()) {
            return Err(DeepTimeError::new(
                deeptime_model::ErrorCode::NumericalDivergence,
                format!("{name}[{i}] is not finite"),
            ));
        }
        Ok(())
    }
}

/// Great-circle interpolation between unit vectors `a` and `b` at fraction `t` in `[0, 1]`.
pub fn slerp(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    let omega = geodesic_angle(a, b);
    if omega == 0.0 {
        return a;
    }
    let s = omega.sin();
    let wa = ((1.0 - t) * omega).sin() / s;
    let wb = (t * omega).sin() / s;
    [
        wa * a[0] + wb * b[0],
        wa * a[1] + wb * b[1],
        wa * a[2] + wb * b[2],
    ]
}

/// Neumaier-compensated sum (exact-to-rounding totals for conservation ledgers).
pub fn kahan_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut sum = 0.0f64;
    let mut c = 0.0f64;
    for v in values {
        let t = sum + v;
        if sum.abs() >= v.abs() {
            c += (sum - t) + v;
        } else {
            c += (v - t) + sum;
        }
        sum = t;
    }
    sum + c
}
