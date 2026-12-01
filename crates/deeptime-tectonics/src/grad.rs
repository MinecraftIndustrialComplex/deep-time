// SPDX-License-Identifier: MPL-2.0
//! Weighted least-squares cell gradients on the cubed sphere.
//!
//! The thin-sheet operator lives in `deeptime-kernel`; the tectonics stage additionally needs
//! per-cell velocity gradients (strain rate, boundary normals, relative plate motion) and scalar
//! gradients (buoyancy contrast, mantle temperature anomaly). Each cell fits a linear field to its
//! fixed-width stencil in the log-map tangent plane (weights `1 / |d|^2`). Rigid rotations give
//! an antisymmetric velocity gradient to second order, so they carry no strain.

use deeptime_kernel::mesh::{CubedSphere, dot3, geodesic_angle, norm3, scale3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Precomputed least-squares gradient weights of one mesh.
#[derive(Clone, Debug)]
pub struct GradientOperator {
    /// Per cell: `(neighbor, [w_east, w_north])` so that `grad f(c) = sum w (f_s - f_c)` (1/m).
    rows: Vec<Vec<(u32, [f64; 2])>>,
    /// Per cell: `(neighbor, unit tangent offset (east, north), distance m)`.
    offsets: Vec<Vec<(u32, [f64; 2], f64)>>,
}

impl GradientOperator {
    pub fn new(mesh: &CubedSphere) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        let r = mesh.radius_m();
        let mut rows = Vec::with_capacity(n);
        let mut offsets = Vec::with_capacity(n);
        for c in 0..n {
            let pc = mesh.pos[c];
            let (e, no) = (mesh.east[c], mesh.north[c]);
            let mut d_list = Vec::with_capacity(8);
            let mut off = Vec::with_capacity(8);
            for &s in &mesh.stencil_of(c)[1..] {
                let ps = mesh.pos[s as usize];
                let ang = geodesic_angle(pc, ps);
                let t = sub3(ps, scale3(pc, dot3(ps, pc)));
                let tn = norm3(t);
                if !(tn > 0.0 && ang > 0.0) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "gradient operator: coincident stencil cells {c} and {s}"
                    )));
                }
                let u = [dot3(t, e) / tn, dot3(t, no) / tn];
                let dist = r * ang;
                d_list.push((s, [dist * u[0], dist * u[1]]));
                off.push((s, u, dist));
            }
            let mut m = [[0.0f64; 2]; 2];
            for (_, d) in &d_list {
                let w = 1.0 / (d[0] * d[0] + d[1] * d[1]);
                m[0][0] += w * d[0] * d[0];
                m[0][1] += w * d[0] * d[1];
                m[1][1] += w * d[1] * d[1];
            }
            m[1][0] = m[0][1];
            let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
            if !(det > 0.0 && det.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "gradient operator: degenerate stencil geometry at cell {c}"
                )));
            }
            let inv = [
                [m[1][1] / det, -m[0][1] / det],
                [-m[1][0] / det, m[0][0] / det],
            ];
            let row = d_list
                .iter()
                .map(|(s, d)| {
                    let w = 1.0 / (d[0] * d[0] + d[1] * d[1]);
                    (
                        *s,
                        [
                            w * (inv[0][0] * d[0] + inv[0][1] * d[1]),
                            w * (inv[1][0] * d[0] + inv[1][1] * d[1]),
                        ],
                    )
                })
                .collect();
            rows.push(row);
            offsets.push(off);
        }
        Ok(Self { rows, offsets })
    }

    /// Stencil neighbors of `c` with their unit tangent direction `(east, north)` at `c` and
    /// geodesic distance (m).
    pub fn neighbors(&self, c: usize) -> &[(u32, [f64; 2], f64)] {
        &self.offsets[c]
    }

    /// Gradient `(east, north)` of a cell scalar field (field units per m).
    pub fn scalar_gradient(&self, f: &[f64]) -> DeepTimeResult<Vec<[f64; 2]>> {
        if f.len() != self.rows.len() {
            return Err(DeepTimeError::invalid_config(format!(
                "scalar_gradient: {} values for {} cells",
                f.len(),
                self.rows.len()
            )));
        }
        Ok(self
            .rows
            .iter()
            .enumerate()
            .map(|(c, row)| {
                let mut g = [0.0; 2];
                for (s, w) in row {
                    let df = f[*s as usize] - f[c];
                    g[0] += w[0] * df;
                    g[1] += w[1] * df;
                }
                g
            })
            .collect())
    }

    /// Velocity gradient `L[a][b] = d v_a / d x_b` (1/s) in each cell's `(east, north)` frame,
    /// from local-component velocity dofs `[v_e0, v_n0, v_e1, ...]`.
    pub fn velocity_gradient(
        &self,
        mesh: &CubedSphere,
        v: &[f64],
    ) -> DeepTimeResult<Vec<[[f64; 2]; 2]>> {
        let n = self.rows.len();
        if v.len() != 2 * n || mesh.cell_count() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "velocity_gradient: {} dofs for {n} cells",
                v.len()
            )));
        }
        Ok(self
            .rows
            .iter()
            .enumerate()
            .map(|(c, row)| {
                let (e, no) = (mesh.east[c], mesh.north[c]);
                let vc = [v[2 * c], v[2 * c + 1]];
                let mut l = [[0.0; 2]; 2];
                for (s, w) in row {
                    let s = *s as usize;
                    let v3 = mesh.tangent_to_3d(s, [v[2 * s], v[2 * s + 1]]);
                    let du = [dot3(v3, e) - vc[0], dot3(v3, no) - vc[1]];
                    for a in 0..2 {
                        l[a][0] += w[0] * du[a];
                        l[a][1] += w[1] * du[a];
                    }
                }
                l
            })
            .collect())
    }
}

/// Symmetric strain-rate tensor `(e11, e22, e12)` of a velocity gradient.
#[inline]
pub fn strain_of(l: &[[f64; 2]; 2]) -> [f64; 3] {
    [l[0][0], l[1][1], 0.5 * (l[0][1] + l[1][0])]
}

/// Second invariant `sqrt(0.5 e:e)` including the out-of-plane component `e33 = -(e11 + e22)`
/// of an incompressible thin sheet (s^-1).
#[inline]
pub fn strain_invariant(e: &[f64; 3]) -> f64 {
    let tr = e[0] + e[1];
    (0.5 * (e[0] * e[0] + e[1] * e[1] + 2.0 * e[2] * e[2] + tr * tr)).sqrt()
}

/// Eigen-decomposition of a symmetric 2x2 tensor `(a11, a22, a12)`: `(lambda_min, lambda_max,
/// unit eigenvector of lambda_max)`.
pub fn sym_eigen(a: &[f64; 3]) -> (f64, f64, [f64; 2]) {
    let mean = 0.5 * (a[0] + a[1]);
    let half = 0.5 * (a[0] - a[1]);
    let rad = (half * half + a[2] * a[2]).sqrt();
    let theta = 0.5 * a[2].atan2(half);
    (mean - rad, mean + rad, [theta.cos(), theta.sin()])
}
