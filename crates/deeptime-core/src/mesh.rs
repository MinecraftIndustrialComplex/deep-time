// SPDX-License-Identifier: MPL-2.0
//! Equal-angle gnomonic cubed-sphere finite-volume mesh.
//!
//! 6 faces (`+X, -X, +Y, -Y, +Z, -Z`), each an `N x N` grid (`6 * N^2` cells).
//! Cell areas are exact spherical quadrilateral excesses summing to `4 * pi` on the unit sphere.
//! Aligns 1:1 with future inflated-cube spherical world shells `(face, u, v, r)`.

use std::f64::consts::{FRAC_PI_4, PI};

#[inline]
pub fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
pub fn normalize3(a: [f64; 3]) -> [f64; 3] {
    let n = norm3(a);
    if n > 0.0 {
        [a[0] / n, a[1] / n, a[2] / n]
    } else {
        [1.0, 0.0, 0.0]
    }
}

/// Exact solid angle of spherical triangle `(a, b, c)` (unit vectors), Van Oosterom & Strackee 1983.
fn spherical_tri_area(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let num = dot3(a, cross3(b, c)).abs();
    let den = 1.0 + dot3(a, b) + dot3(b, c) + dot3(c, a);
    2.0 * num.atan2(den)
}

/// Maps `(face, xi, eta)` with `xi, eta in [-1, 1]` (equal-angle cubed-sphere) to unit sphere.
#[inline]
pub fn face_xi_eta_to_dir(face: usize, xi: f64, eta: f64) -> [f64; 3] {
    let x = (xi * FRAC_PI_4).tan();
    let y = (eta * FRAC_PI_4).tan();
    let raw = match face {
        0 => [1.0, y, -x],  // +X
        1 => [-1.0, y, x],  // -X
        2 => [x, 1.0, -y],  // +Y (north pole)
        3 => [x, -1.0, y],  // -Y (south pole)
        4 => [x, y, 1.0],   // +Z
        _ => [-x, y, -1.0], // -Z
    };
    normalize3(raw)
}

/// Maps unit sphere vector `dir` to `(face, xi, eta)` with `xi, eta in [-1, 1]`.
#[inline]
pub fn dir_to_face_xi_eta(dir: [f64; 3]) -> (usize, f64, f64) {
    let ax = dir[0].abs();
    let ay = dir[1].abs();
    let az = dir[2].abs();
    let (face, x, y) = if ax >= ay && ax >= az {
        if dir[0] >= 0.0 {
            (0, -dir[2] / dir[0], dir[1] / dir[0])
        } else {
            (1, dir[2] / (-dir[0]), dir[1] / (-dir[0]))
        }
    } else if ay >= ax && ay >= az {
        if dir[1] >= 0.0 {
            (2, dir[0] / dir[1], -dir[2] / dir[1])
        } else {
            (3, dir[0] / (-dir[1]), dir[2] / (-dir[1]))
        }
    } else if dir[2] >= 0.0 {
        (4, dir[0] / dir[2], dir[1] / dir[2])
    } else {
        (5, -dir[0] / (-dir[2]), dir[1] / (-dir[2]))
    };
    let xi = (x.atan() / FRAC_PI_4).clamp(-1.0, 1.0);
    let eta = (y.atan() / FRAC_PI_4).clamp(-1.0, 1.0);
    (face, xi, eta)
}

#[derive(Clone, Debug)]
pub struct CubedSphere {
    pub face_res: usize,
    pub cell_count: usize,
    /// Unit normal vectors (cell centers on unit sphere).
    pub pos: Vec<[f64; 3]>,
    /// Local unit east tangent vector.
    pub east: Vec<[f64; 3]>,
    /// Local unit north tangent vector.
    pub north: Vec<[f64; 3]>,
    /// Geocentric latitude in radians `[-pi/2, pi/2]`.
    pub lat: Vec<f64>,
    /// Longitude in radians `[-pi, pi]`.
    pub lon: Vec<f64>,
    /// Exact spherical area on the unit sphere (sums to `4 * pi`).
    pub area_unit: Vec<f64>,
    /// 4 cardinal neighbors `[+xi, -xi, +eta, -eta]` seamlessly crossing cube face edges.
    pub nbr4: Vec<[usize; 4]>,
    /// 8 neighbors (4 cardinal + 4 diagonal; duplicates deduplicated at the 8 cube corners).
    pub nbr8: Vec<[usize; 8]>,
    /// Number of unique neighbors in `nbr8[i]` (7 at the 8 cube corners, 8 everywhere else).
    pub nbr8_len: Vec<u8>,
    /// Shared face edge length on the unit sphere for each of the 4 cardinal neighbors.
    pub edge_len_unit: Vec<[f64; 4]>,
    /// Great-circle center-to-center distance on unit sphere to each cardinal neighbor.
    pub dist_unit: Vec<[f64; 4]>,
    /// Unit tangent vector from cell `i` toward each cardinal neighbor `k`.
    pub edge_dir: Vec<[[f64; 3]; 4]>,
    /// Mean cell spacing on unit sphere `sqrt(4*pi / cell_count)`.
    pub mean_dx_unit: f64,
}

impl CubedSphere {
    pub fn new(face_res: usize) -> Self {
        assert!(face_res >= 4, "cubed-sphere face_res must be >= 4");
        let n = face_res;
        let cell_count = 6 * n * n;
        let d = 2.0 / n as f64;

        let mut pos = Vec::with_capacity(cell_count);
        let mut east = Vec::with_capacity(cell_count);
        let mut north = Vec::with_capacity(cell_count);
        let mut lat = Vec::with_capacity(cell_count);
        let mut lon = Vec::with_capacity(cell_count);
        let mut area_unit = Vec::with_capacity(cell_count);

        for face in 0..6 {
            for j in 0..n {
                let eta0 = -1.0 + j as f64 * d;
                let eta1 = eta0 + d;
                let eta_c = 0.5 * (eta0 + eta1);
                for i in 0..n {
                    let xi0 = -1.0 + i as f64 * d;
                    let xi1 = xi0 + d;
                    let xi_c = 0.5 * (xi0 + xi1);

                    let p = face_xi_eta_to_dir(face, xi_c, eta_c);
                    let p00 = face_xi_eta_to_dir(face, xi0, eta0);
                    let p10 = face_xi_eta_to_dir(face, xi1, eta0);
                    let p11 = face_xi_eta_to_dir(face, xi1, eta1);
                    let p01 = face_xi_eta_to_dir(face, xi0, eta1);
                    let area =
                        spherical_tri_area(p00, p10, p11) + spherical_tri_area(p00, p11, p01);

                    let la = p[1].clamp(-1.0, 1.0).asin();
                    let lo = p[2].atan2(p[0]);

                    // Local east/north orthonormal tangent basis (handle exact pole gracefully).
                    let mut e = [-p[2], 0.0, p[0]];
                    if norm3(e) < 1e-10 {
                        e = [1.0, 0.0, 0.0];
                    } else {
                        e = normalize3(e);
                    }
                    let no = normalize3(cross3(p, e));
                    // Ensure `no` points toward +Y (north): if dot(no, [0,1,0]) < 0 flip sign
                    let no = if no[1] < 0.0 {
                        [-no[0], -no[1], -no[2]]
                    } else {
                        no
                    };
                    // Re-orthogonalize east = north x p (right-handed: east x north = p)
                    let e = normalize3(cross3(no, p));

                    pos.push(p);
                    east.push(e);
                    north.push(no);
                    lat.push(la);
                    lon.push(lo);
                    area_unit.push(area);
                }
            }
        }

        let mut mesh = Self {
            face_res: n,
            cell_count,
            pos,
            east,
            north,
            lat,
            lon,
            area_unit,
            nbr4: vec![[0; 4]; cell_count],
            nbr8: vec![[0; 8]; cell_count],
            nbr8_len: vec![0; cell_count],
            edge_len_unit: vec![[0.0; 4]; cell_count],
            dist_unit: vec![[0.0; 4]; cell_count],
            edge_dir: vec![[[0.0; 3]; 4]; cell_count],
            mean_dx_unit: (4.0 * PI / cell_count as f64).sqrt(),
        };

        // Precompute exact cross-face neighbor topology via geometric step & locate.
        let card_offsets: [(f64, f64); 4] = [(d, 0.0), (-d, 0.0), (0.0, d), (0.0, -d)];
        let diag_offsets: [(f64, f64); 4] = [(d, d), (-d, d), (d, -d), (-d, -d)];

        for face in 0..6 {
            for j in 0..n {
                let eta0 = -1.0 + j as f64 * d;
                let eta1 = eta0 + d;
                let eta_c = 0.5 * (eta0 + eta1);
                for i in 0..n {
                    let xi0 = -1.0 + i as f64 * d;
                    let xi1 = xi0 + d;
                    let xi_c = 0.5 * (xi0 + xi1);
                    let idx = mesh.cell_index(face, i, j);
                    let p = mesh.pos[idx];

                    let p00 = face_xi_eta_to_dir(face, xi0, eta0);
                    let p10 = face_xi_eta_to_dir(face, xi1, eta0);
                    let p11 = face_xi_eta_to_dir(face, xi1, eta1);
                    let p01 = face_xi_eta_to_dir(face, xi0, eta1);
                    let edge_lens = [
                        dot3(p10, p11).clamp(-1.0, 1.0).acos(), // +xi edge
                        dot3(p00, p01).clamp(-1.0, 1.0).acos(), // -xi edge
                        dot3(p01, p11).clamp(-1.0, 1.0).acos(), // +eta edge
                        dot3(p00, p10).clamp(-1.0, 1.0).acos(), // -eta edge
                    ];

                    let mut list8 = [0usize; 8];
                    let mut count8 = 0usize;

                    for k in 0..4 {
                        let (dxi, deta) = card_offsets[k];
                        let q = face_xi_eta_to_dir(face, xi_c + dxi, eta_c + deta);
                        let nb = mesh.locate(q);
                        mesh.nbr4[idx][k] = nb;
                        mesh.edge_len_unit[idx][k] = edge_lens[k];

                        let pn = mesh.pos[nb];
                        let dist = dot3(p, pn).clamp(-1.0, 1.0).acos().max(1e-9);
                        mesh.dist_unit[idx][k] = dist;

                        // Unit tangent vector from p toward pn
                        let dp = dot3(p, pn);
                        let t = [pn[0] - dp * p[0], pn[1] - dp * p[1], pn[2] - dp * p[2]];
                        mesh.edge_dir[idx][k] = normalize3(t);

                        list8[count8] = nb;
                        count8 += 1;
                    }

                    for &(dxi, deta) in &diag_offsets {
                        let q = face_xi_eta_to_dir(face, xi_c + dxi, eta_c + deta);
                        let nb = mesh.locate(q);
                        if nb != idx && !list8[..count8].contains(&nb) {
                            list8[count8] = nb;
                            count8 += 1;
                        }
                    }

                    mesh.nbr8[idx] = list8;
                    mesh.nbr8_len[idx] = count8 as u8;
                }
            }
        }

        mesh
    }

    #[inline]
    pub fn cell_index(&self, face: usize, i: usize, j: usize) -> usize {
        (face * self.face_res + j) * self.face_res + i
    }

    #[inline]
    pub fn index_to_fij(&self, idx: usize) -> (usize, usize, usize) {
        let f_size = self.face_res * self.face_res;
        let face = idx / f_size;
        let rem = idx % f_size;
        let j = rem / self.face_res;
        let i = rem % self.face_res;
        (face, i, j)
    }

    /// O(1) lookup from any unit vector on S^2 to its containing cell index.
    #[inline]
    pub fn locate(&self, dir: [f64; 3]) -> usize {
        let (face, xi, eta) = dir_to_face_xi_eta(dir);
        let n = self.face_res;
        let i = (((xi + 1.0) * 0.5 * n as f64).floor() as isize).clamp(0, n as isize - 1) as usize;
        let j = (((eta + 1.0) * 0.5 * n as f64).floor() as isize).clamp(0, n as isize - 1) as usize;
        self.cell_index(face, i, j)
    }

    /// Seamless C0 bilinear interpolation across cube faces using 4-corner stencil.
    pub fn sample_f32(&self, field: &[f32], dir: [f64; 3]) -> f32 {
        let dir = normalize3(dir);
        let (face, xi, eta) = dir_to_face_xi_eta(dir);
        let n = self.face_res as f64;
        let fx = (xi + 1.0) * 0.5 * n - 0.5;
        let fy = (eta + 1.0) * 0.5 * n - 0.5;
        let i0 = fx.floor() as isize;
        let j0 = fy.floor() as isize;
        let tx = (fx - i0 as f64).clamp(0.0, 1.0);
        let ty = (fy - j0 as f64).clamp(0.0, 1.0);

        let d = 2.0 / n;
        let lookup = |ii: isize, jj: isize| -> usize {
            if ii >= 0 && ii < self.face_res as isize && jj >= 0 && jj < self.face_res as isize {
                self.cell_index(face, ii as usize, jj as usize)
            } else {
                let xic = -1.0 + (ii as f64 + 0.5) * d;
                let etac = -1.0 + (jj as f64 + 0.5) * d;
                self.locate(face_xi_eta_to_dir(face, xic, etac))
            }
        };

        let v00 = field[lookup(i0, j0)] as f64;
        let v10 = field[lookup(i0 + 1, j0)] as f64;
        let v01 = field[lookup(i0, j0 + 1)] as f64;
        let v11 = field[lookup(i0 + 1, j0 + 1)] as f64;

        let a = v00 + (v10 - v00) * tx;
        let b = v01 + (v11 - v01) * tx;
        (a + (b - a) * ty) as f32
    }

    /// Computes tangent-plane 3D gradient of a scalar field at cell `idx` (units: `field / radius_m`).
    #[inline]
    pub fn grad_scalar(&self, field: &[f32], idx: usize, radius_m: f64) -> [f64; 3] {
        let f0 = field[idx] as f64;
        let mut g = [0.0; 3];
        let mut wsum = 0.0;
        for k in 0..4 {
            let nb = self.nbr4[idx][k];
            let df = field[nb] as f64 - f0;
            let dist = self.dist_unit[idx][k] * radius_m;
            let ed = self.edge_dir[idx][k];
            let slope = df / dist;
            g[0] += slope * ed[0];
            g[1] += slope * ed[1];
            g[2] += slope * ed[2];
            wsum += 0.5;
        }
        // Two orthogonal axes -> divide by 2.0 (wsum == 2.0)
        let inv = 1.0 / wsum;
        [g[0] * inv, g[1] * inv, g[2] * inv]
    }

    /// Computes conservative finite-volume divergence of a tangent vector field `v` (units: `v / radius_m`).
    #[inline]
    pub fn div_vec3(&self, v: &[[f32; 3]], idx: usize, radius_m: f64) -> f64 {
        let v0 = [v[idx][0] as f64, v[idx][1] as f64, v[idx][2] as f64];
        let mut flux = 0.0;
        for k in 0..4 {
            let nb = self.nbr4[idx][k];
            let vn = [v[nb][0] as f64, v[nb][1] as f64, v[nb][2] as f64];
            let vmid = [
                0.5 * (v0[0] + vn[0]),
                0.5 * (v0[1] + vn[1]),
                0.5 * (v0[2] + vn[2]),
            ];
            flux += dot3(vmid, self.edge_dir[idx][k]) * self.edge_len_unit[idx][k];
        }
        flux / (self.area_unit[idx] * radius_m)
    }

    /// Computes conservative FV Laplacian `div(grad(f))` (units: `field / radius_m^2`).
    #[inline]
    pub fn laplacian_scalar(&self, field: &[f32], idx: usize, radius_m: f64) -> f64 {
        let f0 = field[idx] as f64;
        let mut flux = 0.0;
        for k in 0..4 {
            let nb = self.nbr4[idx][k];
            let df = field[nb] as f64 - f0;
            flux += (df / self.dist_unit[idx][k]) * self.edge_len_unit[idx][k];
        }
        flux / (self.area_unit[idx] * radius_m * radius_m)
    }

    /// 2x2 area-weighted multigrid coarsening (requires even `face_res >= 8`).
    pub fn coarsen_scalar(&self, coarse: &CubedSphere, fine_field: &[f32]) -> Vec<f32> {
        assert_eq!(self.face_res, coarse.face_res * 2);
        let mut out = vec![0.0f32; coarse.cell_count];
        for face in 0..6 {
            for cj in 0..coarse.face_res {
                for ci in 0..coarse.face_res {
                    let mut sum = 0.0;
                    let mut asum = 0.0;
                    for dj in 0..2 {
                        for di in 0..2 {
                            let fi = self.cell_index(face, ci * 2 + di, cj * 2 + dj);
                            let a = self.area_unit[fi];
                            sum += fine_field[fi] as f64 * a;
                            asum += a;
                        }
                    }
                    out[coarse.cell_index(face, ci, cj)] = (sum / asum) as f32;
                }
            }
        }
        out
    }

    /// Resamples any scalar field onto a target cubed-sphere mesh of arbitrary resolution.
    pub fn resample_to(&self, target: &CubedSphere, field: &[f32]) -> Vec<f32> {
        target
            .pos
            .iter()
            .map(|&p| self.sample_f32(field, p))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_spherical_area_conservation_and_symmetry() {
        let mesh = CubedSphere::new(16);
        assert_eq!(mesh.cell_count, 6 * 16 * 16);
        let total_area: f64 = mesh.area_unit.iter().sum();
        let expected = 4.0 * PI;
        assert!(
            (total_area - expected).abs() < 1e-11,
            "area sum {total_area} != 4*pi ({expected})"
        );

        // Verify every cardinal neighbor points back to us!
        for i in 0..mesh.cell_count {
            for k in 0..4 {
                let nb = mesh.nbr4[i][k];
                assert_ne!(nb, i);
                assert!(
                    mesh.nbr4[nb].contains(&i),
                    "asymmetric neighbor between {i} and {nb}"
                );
            }
        }

        // Verify constant field has zero gradient and zero Laplacian
        let constant = vec![42.0f32; mesh.cell_count];
        for i in 0..mesh.cell_count {
            let g = mesh.grad_scalar(&constant, i, 6_371_000.0);
            assert!(norm3(g) < 1e-12);
            assert!(mesh.laplacian_scalar(&constant, i, 6_371_000.0).abs() < 1e-12);
        }
    }
}
