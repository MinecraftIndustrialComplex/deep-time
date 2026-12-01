// SPDX-License-Identifier: MPL-2.0
//! Bake-time ocean alignment. The quaternion maps Orbis net directions into planet directions.

use crate::views::WonderRegistry;
use crate::{nonnegative, positive, require};
use deeptime_kernel::mesh::{
    CubedSphere, add3, cross3, dot3, geodesic_angle, norm3, scale3, sub3, tangent_basis,
};
use deeptime_model::DeepTimeResult;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, TAU};

/// Radius of each cube-corner keep-out, in Orbis keep-out units.
pub const CORNER_KEEP_OUT: u32 = 2;
/// Identity quaternion in `[x, y, z, w]` order.
const IDENTITY: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
/// Objective cost of one wonder crossed by a seam or corner keep-out. Each land
/// fraction is at most one, so one wonder outweighs any land improvement.
const WONDER_OVERLAP_COST: f64 = 3.0;
/// Seam samples per simulation cell along each glued edge.
const SEAM_SAMPLES_PER_CELL: u32 = 2;
/// Ring samples around each corner keep-out centre.
const CORNER_RING_SAMPLES: u32 = 8;
/// Halton bases for the three Shoemake uniform-rotation coordinates.
const HALTON_BASES: [u32; 3] = [2, 3, 5];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeamMetrics {
    pub seam_land_fraction: f64,
    pub corner_land_fraction: f64,
    pub wonders_overlapped: usize,
}

impl SeamMetrics {
    /// Each land term ranges from zero to one. One intersected wonder costs three,
    /// so avoiding a wonder takes precedence over an improvement in land fractions.
    pub fn objective(self) -> f64 {
        self.seam_land_fraction
            + self.corner_land_fraction
            + WONDER_OVERLAP_COST * self.wonders_overlapped as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrientationResult {
    pub so3_orientation: [f64; 4],
    pub before: SeamMetrics,
    pub after: SeamMetrics,
}

/// Rotate `p` by the unit quaternion `q = [x, y, z, w]`:
/// `p' = p + w t + v x t` with `v = (x, y, z)` and `t = 2 v x p`.
fn rotate(q: [f64; 4], p: [f64; 3]) -> [f64; 3] {
    let v = [q[0], q[1], q[2]];
    let t = scale3(cross3(v, p), 2.0);
    add3(p, add3(scale3(t, q[3]), cross3(v, t)))
}

/// Normalize a nonzero vector. Only applied to fixed cube geometry.
fn unit(v: [f64; 3]) -> [f64; 3] {
    scale3(v, 1.0 / norm3(v))
}

/// Great-circle arc from `start` to `end` (less than half a turn).
struct Arc {
    start: [f64; 3],
    end: [f64; 3],
    normal: [f64; 3],
    tangent: [f64; 3],
    angle: f64,
}

impl Arc {
    fn new(a: [f64; 3], b: [f64; 3]) -> Self {
        let start = unit(a);
        let end = unit(b);
        let normal = unit(cross3(start, end));
        Self {
            start,
            end,
            normal,
            tangent: cross3(normal, start),
            angle: geodesic_angle(start, end),
        }
    }

    /// Point `angle` radians along the arc from `start`.
    fn point(&self, angle: f64) -> [f64; 3] {
        let (s, c) = angle.sin_cos();
        add3(scale3(self.start, c), scale3(self.tangent, s))
    }

    /// Whether a spherical cap of angular `radius` around `center` touches the arc:
    /// nearest endpoint, or the perpendicular foot when it falls inside the arc.
    fn intersects(&self, center: [f64; 3], radius: f64) -> bool {
        if geodesic_angle(center, self.start).min(geodesic_angle(center, self.end)) <= radius {
            return true;
        }
        let t = dot3(center, self.tangent).atan2(dot3(center, self.start));
        if (0.0..=self.angle).contains(&t) {
            let projection = sub3(center, scale3(self.normal, dot3(center, self.normal)));
            dot3(center, self.normal).abs().atan2(norm3(projection)) <= radius
        } else {
            false
        }
    }
}

/// The seven cube edges that are cut on the `4s x 3s` cross-net (see
/// `deeptime-synth` projection): belt row `+Z +X -Z -X` with both polar caps
/// attached to `+Z`. The other five edges are continuous on the sheet.
fn glued_arcs() -> Vec<Arc> {
    // Belt wrap (-X,+Z). The other three equatorial joins are contiguous.
    let mut arcs = vec![Arc::new([-1.0, -1.0, 1.0], [-1.0, 1.0, 1.0])];
    for y in [-1.0, 1.0] {
        // Both polar caps join +Z on the sheet. Their +X, -Z and -X edges are glued.
        for x in [-1.0, 1.0] {
            arcs.push(Arc::new([x, y, -1.0], [x, y, 1.0]));
        }
        arcs.push(Arc::new([-1.0, y, -1.0], [1.0, y, -1.0]));
    }
    arcs
}

/// Fixed sample geometry of the cross-net in net coordinates.
struct Net {
    arcs: Vec<Arc>,
    seam_points: Vec<[f64; 3]>,
    corners: Vec<[f64; 3]>,
    corner_points: Vec<[f64; 3]>,
    keep_out_rad: f64,
}

impl Net {
    fn new(n: u32, face_size_in_keep_out_units: u32) -> DeepTimeResult<Self> {
        let arcs = glued_arcs();
        // Midpoint samples along each equal-length spherical edge.
        let samples = SEAM_SAMPLES_PER_CELL * n;
        let mut seam_points = Vec::new();
        for arc in &arcs {
            for i in 0..samples {
                seam_points.push(arc.point(arc.angle * (i as f64 + 0.5) / samples as f64));
            }
        }
        // Model each keep-out as a spherical cap with two equiangular face units of radius.
        let keep_out_rad = FRAC_PI_2 * CORNER_KEEP_OUT as f64 / face_size_in_keep_out_units as f64;
        let mut corners = Vec::new();
        let mut corner_points = Vec::new();
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for z in [-1.0, 1.0] {
                    let center = unit([x, y, z]);
                    corners.push(center);
                    corner_points.push(center);
                    let (east, north) = tangent_basis(center)?;
                    // The ring at radius r / sqrt(2) splits a small cap into equal areas.
                    let ring = keep_out_rad * (0.5_f64).sqrt();
                    for i in 0..CORNER_RING_SAMPLES {
                        let (s, c) = (TAU * i as f64 / CORNER_RING_SAMPLES as f64).sin_cos();
                        let tangent = add3(scale3(east, c), scale3(north, s));
                        corner_points.push(add3(
                            scale3(center, ring.cos()),
                            scale3(tangent, ring.sin()),
                        ));
                    }
                }
            }
        }
        Ok(Self {
            arcs,
            seam_points,
            corners,
            corner_points,
            keep_out_rad,
        })
    }

    /// Land under the seams and corners, and wonders they cross, for net-to-planet `q`.
    fn metrics(
        &self,
        q: [f64; 4],
        mesh: &CubedSphere,
        land: &[f64],
        wonders: &WonderRegistry,
    ) -> DeepTimeResult<SeamMetrics> {
        let overlap = |points: &[[f64; 3]]| -> DeepTimeResult<f64> {
            let mut land_sum = 0.0;
            for &net in points {
                land_sum += land[mesh.locate(rotate(q, net))? as usize];
            }
            Ok(land_sum / points.len() as f64)
        };
        let inverse = [-q[0], -q[1], -q[2], q[3]];
        let wonders_overlapped = wonders
            .wonders
            .iter()
            .filter(|w| {
                let center = rotate(inverse, w.pos_unit);
                let r = w.footprint_radius_m / mesh.radius_m();
                self.corners
                    .iter()
                    .any(|&c| geodesic_angle(center, c) <= self.keep_out_rad + r)
                    || self.arcs.iter().any(|arc| arc.intersects(center, r))
            })
            .count();
        Ok(SeamMetrics {
            seam_land_fraction: overlap(&self.seam_points)?,
            corner_land_fraction: overlap(&self.corner_points)?,
            wonders_overlapped,
        })
    }
}

/// Van der Corput radical inverse of `index` in `base`, in `[0, 1)`.
fn radical_inverse(mut index: u32, base: u32) -> f64 {
    let mut value = 0.0;
    let mut weight = 1.0 / base as f64;
    while index > 0 {
        value += (index % base) as f64 * weight;
        index /= base;
        weight /= base as f64;
    }
    value
}

/// Search identity and a nested Halton sequence mapped uniformly onto unit quaternions.
/// Land fraction is indexed by planet mesh cell. The face size must be expressed in
/// the same units as Orbis's corner exclusion. Exact score ties keep the earlier rotation.
pub fn optimize_orientation(
    mesh: &CubedSphere,
    land_fraction: &[f64],
    wonders: &WonderRegistry,
    face_size_in_keep_out_units: u32,
    candidates: u32,
) -> DeepTimeResult<OrientationResult> {
    require(
        candidates > 0 && face_size_in_keep_out_units > 2 * CORNER_KEEP_OUT,
        "invalid orientation search budget or face size",
    )?;
    require(
        land_fraction.len() == mesh.cell_count()
            && land_fraction.iter().all(|v| (0.0..=1.0).contains(v)),
        "invalid land fraction plane",
    )?;
    positive(mesh.radius_m(), "invalid planet radius")?;
    for w in &wonders.wonders {
        require(
            (norm3(w.pos_unit) - 1.0).abs() < 1e-9,
            "invalid wonder position",
        )?;
        nonnegative(w.footprint_radius_m, "invalid wonder radius")?;
        require(
            w.footprint_radius_m / mesh.radius_m() <= std::f64::consts::PI,
            "wonder radius exceeds sphere",
        )?;
    }
    let net = Net::new(mesh.face_res(), face_size_in_keep_out_units)?;
    let before = net.metrics(IDENTITY, mesh, land_fraction, wonders)?;
    let mut result = OrientationResult {
        so3_orientation: IDENTITY,
        before,
        after: before,
    };
    let [base_u, base_a, base_b] = HALTON_BASES;
    for i in 1..=candidates {
        // Shoemake (1992) uniform rotation from three unit-interval coordinates.
        let u = radical_inverse(i, base_u);
        let (s1, c1) = (TAU * radical_inverse(i, base_a)).sin_cos();
        let (s2, c2) = (TAU * radical_inverse(i, base_b)).sin_cos();
        let q = [
            (1.0 - u).sqrt() * s1,
            (1.0 - u).sqrt() * c1,
            u.sqrt() * s2,
            u.sqrt() * c2,
        ];
        let norm = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        let q = q.map(|x| x / norm);
        let metrics = net.metrics(q, mesh, land_fraction, wonders)?;
        if metrics.objective() < result.after.objective() {
            result.after = metrics;
            result.so3_orientation = q;
        }
        if result.after.objective() == 0.0 {
            break;
        }
    }
    Ok(result)
}
