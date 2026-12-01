// SPDX-License-Identifier: MPL-2.0
//! Conservative restriction between any two supported face resolutions.
//!
//! Equal-angle cells are axis-aligned rectangles in `(xi, eta)` and constant-`xi` / constant-`eta`
//! lines are great circles, so the overlap of a fine and a coarse cell is itself a great-circle
//! quadrilateral with an exact spherical-excess area. This works for nested pairs (`64 -> 32`,
//! `128 -> 32`, `48 -> 16`) and for non-nested pairs (`64 -> 48`, `96 -> 64`) alike.

use super::geometry::face_rect_area_unit;
use super::topology::{CubedSphere, KERNEL_FACE_RES};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Result of a conservative restriction.
#[derive(Clone, Debug)]
pub struct Restriction {
    pub coarse_res: u32,
    /// Area-weighted mean of the fine values over each coarse cell.
    pub values: Vec<f64>,
    /// Coarse-cell areas (m^2) as sums of the exact overlap pieces, so
    /// `sum(values * coarse_area_m2) == sum(fine_vals * fine_area_m2)` up to summation rounding.
    pub coarse_area_m2: Vec<f64>,
}

impl CubedSphere {
    /// Restricts per-area (intensive) `fine_vals` on this mesh to face resolution `coarse_n`,
    /// preserving the area integral.
    pub fn restrict_conservative(
        &self,
        coarse_n: u32,
        fine_vals: &[f64],
    ) -> DeepTimeResult<Restriction> {
        let nf = self.face_res();
        if !KERNEL_FACE_RES.contains(&coarse_n) {
            return Err(DeepTimeError::invalid_config(format!(
                "restrict_conservative: unsupported coarse face_res {coarse_n}"
            )));
        }
        if coarse_n > nf {
            return Err(DeepTimeError::invalid_config(format!(
                "restrict_conservative: coarse face_res {coarse_n} exceeds fine face_res {nf}"
            )));
        }
        if fine_vals.len() != self.cell_count() {
            return Err(DeepTimeError::invalid_config(format!(
                "restrict_conservative: {} values for {} cells",
                fine_vals.len(),
                self.cell_count()
            )));
        }
        if let Some(bad) = fine_vals.iter().position(|v| !v.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "restrict_conservative: non-finite value at fine cell {bad}"
            )));
        }
        let nc = coarse_n;
        let r2 = self.radius_m() * self.radius_m();
        let coarse_count = 6 * (nc as usize) * (nc as usize);
        let mut integral = vec![0.0f64; coarse_count];
        let mut area = vec![0.0f64; coarse_count];

        // 1D overlap pieces of fine interval `i` with coarse intervals, as
        // (coarse index, lo, hi, whole_cell) in xi units. Integer arithmetic decides containment.
        let pieces_1d = |i: u32| -> Vec<(u32, f64, f64, bool)> {
            let (nf64, nc64) = (nf as u64, nc as u64);
            let lo_c = (i as u64 * nc64) / nf64;
            let hi_c = ((i as u64 + 1) * nc64 - 1) / nf64;
            let xi_f0 = -1.0 + 2.0 * i as f64 / nf as f64;
            let xi_f1 = -1.0 + 2.0 * (i + 1) as f64 / nf as f64;
            if lo_c == hi_c {
                return vec![(lo_c as u32, xi_f0, xi_f1, true)];
            }
            (lo_c..=hi_c)
                .map(|c| {
                    let xi_c0 = -1.0 + 2.0 * c as f64 / nc as f64;
                    let xi_c1 = -1.0 + 2.0 * (c + 1) as f64 / nc as f64;
                    (c as u32, xi_f0.max(xi_c0), xi_f1.min(xi_c1), false)
                })
                .collect()
        };
        let pieces: Vec<Vec<(u32, f64, f64, bool)>> = (0..nf).map(pieces_1d).collect();

        for face in 0..6u32 {
            for j in 0..nf {
                for i in 0..nf {
                    let fine = self.cell_index(face, i, j) as usize;
                    let v = fine_vals[fine];
                    for &(ci, x0, x1, wx) in &pieces[i as usize] {
                        for &(cj, y0, y1, wy) in &pieces[j as usize] {
                            let a = if wx && wy {
                                self.area_m2[fine]
                            } else {
                                face_rect_area_unit(face, x0, x1, y0, y1) * r2
                            };
                            let coarse = (face * nc * nc + cj * nc + ci) as usize;
                            integral[coarse] += a * v;
                            area[coarse] += a;
                        }
                    }
                }
            }
        }
        let values = integral
            .iter()
            .zip(&area)
            .map(|(m, a)| m / a)
            .collect::<Vec<_>>();
        Ok(Restriction {
            coarse_res: nc,
            values,
            coarse_area_m2: area,
        })
    }
}
