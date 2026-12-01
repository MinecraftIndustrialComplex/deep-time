// SPDX-License-Identifier: MPL-2.0
//! Flat, per-face indices of conservative realized feature supports.

use super::math::{atan, dot3, norm3, scale3, unit3};
use super::projection::{FACES, WorldProjection};
use deeptime_model::{AnchoredHeader, DeepTimeError, DeepTimeResult};
use std::f64::consts::FRAC_PI_4;

const NONE: u32 = u32::MAX;
const PAD: f64 = 1e-12;

/// Conservative image of a feature in its current frame. Radius includes any lateral
/// displacement or realized scale expansion. Heights are inclusive realized voxel indices.
#[derive(Clone, Copy, Debug)]
pub struct DisplacedSupport {
    pub index: usize,
    pub center_unit: [f64; 3],
    pub angular_radius: f64,
    pub y_min: i32,
    pub y_max: i32,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct Bounds {
    min: [f64; 2],
    max: [f64; 2],
    y_min: i32,
    y_max: i32,
}

impl Bounds {
    fn union(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].max(other.max[i])),
            y_min: self.y_min.min(other.y_min),
            y_max: self.y_max.max(other.y_max),
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.y_min <= other.y_max
            && other.y_min <= self.y_max
            && (0..2).all(|i| self.min[i] <= other.max[i] && other.min[i] <= self.max[i])
    }
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct BvhNode {
    bounds: Bounds,
    left_or_index: u32,
    right: u32,
}

/// Six balanced binary BVHs using fixed-layout nodes and indices into one contiguous array.
/// Queries are output-sensitive and tree depth depends on indexed support count.
#[derive(Debug)]
pub struct FaceSpatialBvh {
    roots: [u32; 6],
    nodes: Vec<BvhNode>,
}

impl FaceSpatialBvh {
    /// Indexes the physical footprints of every header, including historical records. Use
    /// [Self::from_displaced_supports] when the query applies a scale or displacement transform.
    pub fn build(headers: &[AnchoredHeader], projection: &WorldProjection) -> DeepTimeResult<Self> {
        let budget = projection.vertical();
        Self::from_displaced_supports(
            projection,
            headers
                .iter()
                .enumerate()
                .map(|(index, header)| DisplacedSupport {
                    index,
                    center_unit: header.pos_unit,
                    angular_radius: header.footprint_radius_m / projection.planet_radius_m(),
                    y_min: budget.min_y,
                    y_max: budget.max_y,
                }),
        )
    }

    /// Builds from conservative supports in the planet frame. Multiple supports may share
    /// an index, for example when a displaced record has disconnected pieces.
    pub fn from_displaced_supports(
        projection: &WorldProjection,
        supports: impl IntoIterator<Item = DisplacedSupport>,
    ) -> DeepTimeResult<Self> {
        let mut faces: [Vec<BvhNode>; 6] = std::array::from_fn(|_| Vec::new());
        for support in supports {
            let length = norm3(support.center_unit);
            if !length.is_finite()
                || length < 1e-12
                || support.angular_radius.is_nan()
                || support.angular_radius < 0.0
                || support.y_min > support.y_max
            {
                return Err(DeepTimeError::invalid_config(format!(
                    "invalid displaced support at index {}",
                    support.index
                )));
            }
            let index = checked_index(support.index)?;
            let center = projection.planet_to_net(unit3(support.center_unit));
            for (face, leaves) in faces.iter_mut().enumerate() {
                if let Some(bounds) = project_cap(
                    face,
                    center,
                    support.angular_radius,
                    [support.y_min, support.y_max],
                ) {
                    leaves.push(BvhNode {
                        bounds,
                        left_or_index: index,
                        right: NONE,
                    });
                }
            }
        }

        let mut tree = Self {
            roots: [NONE; 6],
            nodes: Vec::new(),
        };
        for (face, leaves) in faces.iter_mut().enumerate() {
            if !leaves.is_empty() {
                tree.roots[face] = tree.build_subtree(leaves)?;
            }
        }
        Ok(tree)
    }

    fn build_subtree(&mut self, leaves: &mut [BvhNode]) -> DeepTimeResult<u32> {
        let index = checked_index(self.nodes.len())?;
        let mut node = leaves[0];
        for leaf in &leaves[1..] {
            node.bounds = node.bounds.union(leaf.bounds);
        }
        self.nodes.push(node);
        if leaves.len() > 1 {
            let width = |axis: usize| node.bounds.max[axis] - node.bounds.min[axis];
            let axis = usize::from(width(1) > width(0));
            let mid = leaves.len() / 2;
            let center_twice = |n: &BvhNode| n.bounds.min[axis] + n.bounds.max[axis];
            leaves.select_nth_unstable_by(mid, |a, b| {
                center_twice(a)
                    .total_cmp(&center_twice(b))
                    .then(a.left_or_index.cmp(&b.left_or_index))
            });
            let (left, right) = leaves.split_at_mut(mid);
            node.left_or_index = self.build_subtree(left)?;
            node.right = self.build_subtree(right)?;
            self.nodes[index as usize] = node;
        }
        Ok(index)
    }

    /// Query inclusive face bounds in signed equiangular tile coordinates. Both axes
    /// increase with the corresponding cross-net coordinate. Results are sorted and unique.
    pub fn query_aabb(
        &self,
        face: u8,
        u_min: f64,
        u_max: f64,
        v_min: f64,
        v_max: f64,
    ) -> Vec<usize> {
        self.query_volume(face, [u_min, v_min], [u_max, v_max], [i32::MIN, i32::MAX])
    }

    /// As in [Self::query_aabb], with an inclusive vertical voxel interval.
    pub fn query_volume(&self, face: u8, min: [f64; 2], max: [f64; 2], y: [i32; 2]) -> Vec<usize> {
        assert!(face < 6 && (0..2).all(|i| min[i] <= max[i]) && y[0] <= y[1]);
        let mut hits = Vec::new();
        self.append_hits(face, min, max, y, &mut hits);
        hits.sort_unstable();
        hits.dedup();
        hits
    }

    pub(super) fn append_hits(
        &self,
        face: u8,
        min: [f64; 2],
        max: [f64; 2],
        y: [i32; 2],
        hits: &mut Vec<usize>,
    ) {
        let root = self.roots[face as usize];
        if root != NONE {
            self.visit(
                root,
                Bounds {
                    min,
                    max,
                    y_min: y[0],
                    y_max: y[1],
                },
                hits,
            );
        }
    }

    pub(super) fn append_cap_hits(
        &self,
        projection: &WorldProjection,
        center: [f64; 3],
        angular_radius: f64,
        y: [i32; 2],
        hits: &mut Vec<usize>,
    ) {
        let center = projection.planet_to_net(center);
        for (face, &root) in self.roots.iter().enumerate() {
            if root != NONE
                && let Some(bounds) = project_cap(face, center, angular_radius, y)
            {
                self.visit(root, bounds, hits);
            }
        }
    }

    fn visit(&self, index: u32, query: Bounds, hits: &mut Vec<usize>) {
        let node = &self.nodes[index as usize];
        if node.bounds.intersects(query) {
            if node.right == NONE {
                hits.push(node.left_or_index as usize);
            } else {
                self.visit(node.left_or_index, query, hits);
                self.visit(node.right, query, hits);
            }
        }
    }
}

fn checked_index(index: usize) -> DeepTimeResult<u32> {
    u32::try_from(index)
        .ok()
        .filter(|&i| i != NONE)
        .ok_or_else(|| {
            DeepTimeError::invalid_config("displaced support BVH exceeds its u32 index space")
        })
}

fn project_cap(face: usize, center: [f64; 3], angular_radius: f64, y: [i32; 2]) -> Option<Bounds> {
    // Each Cartesian component moves by at most the chord length, itself bounded by arc
    // length. On a dominant cube face the positive normal component is at least 1/sqrt(3).
    // Bound the ratios by interval division before the monotone equiangular conversion.
    let frame = FACES[face];
    let delta = angular_radius.min(2.0) + PAD;
    let normal = dot3(center, frame.center);
    let hi = normal + delta;
    let lo = (normal - delta).max(0.577_350_269_189_625_7 - PAD);
    if lo > hi {
        return None;
    }
    let extent = |axis| {
        let x = dot3(center, axis);
        let a = x - delta;
        let b = x + delta;
        let min = (a / lo).min(a / hi);
        let max = (b / lo).max(b / hi);
        [atan(min) / FRAC_PI_4 - PAD, atan(max) / FRAC_PI_4 + PAD]
    };
    let [u_min, u_max] = extent(frame.e);
    let [v_min, v_max] = extent(scale3(frame.n, -1.0));
    if u_min > 1.0 || u_max < -1.0 || v_min > 1.0 || v_max < -1.0 {
        return None;
    }
    Some(Bounds {
        min: [u_min.max(-1.0), v_min.max(-1.0)],
        max: [u_max.min(1.0), v_max.min(1.0)],
        y_min: y[0],
        y_max: y[1],
    })
}
