// SPDX-License-Identifier: MPL-2.0
//! Local 3D solids and voids with certified support in the canonical block lattice.

use super::evaluator::{VoxelKind, VoxelMaterial};
use super::math::{add3, dot3, norm3, scale3, sub3, value_noise3};
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialId, StableId};

/// Closed bounds in realized units, in `[x, y, z]` order. Voxels sample at their centres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SdfBox {
    min: [f64; 3],
    max: [f64; 3],
}

impl SdfBox {
    pub fn new(min: [f64; 3], max: [f64; 3]) -> DeepTimeResult<Self> {
        if (0..3).all(|i| min[i].is_finite() && max[i].is_finite() && min[i] < max[i]) {
            Ok(Self { min, max })
        } else {
            Err(DeepTimeError::invalid_config("invalid SDF box bounds"))
        }
    }

    pub fn min(self) -> [f64; 3] {
        self.min
    }

    pub fn max(self) -> [f64; 3] {
        self.max
    }

    pub fn contains(self, point: [f64; 3]) -> bool {
        (0..3).all(|i| self.min[i] <= point[i] && point[i] <= self.max[i])
    }

    pub(super) fn intersects_column(self, x: f64, z: f64, y: [f64; 2]) -> bool {
        self.min[0] <= x
            && x <= self.max[0]
            && self.min[2] <= z
            && z <= self.max[2]
            && self.min[1] <= y[1]
            && y[0] <= self.max[1]
    }
}

/// A vertical warp by bounded value noise. The support includes the entire amplitude.
#[derive(Clone, Copy, Debug)]
pub struct VerticalWarp {
    seed: u64,
    amplitude: f64,
    wavelength: f64,
}

impl VerticalWarp {
    pub fn new(seed: u64, amplitude: f64, wavelength: f64) -> DeepTimeResult<Self> {
        if !amplitude.is_finite() || amplitude < 0.0 || !wavelength.is_finite() || wavelength < 1.0
        {
            return Err(DeepTimeError::invalid_config("invalid SDF vertical warp"));
        }
        Ok(Self {
            seed,
            amplitude,
            wavelength,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Ellipsoid {
        center: [f64; 3],
        radii: [f64; 3],
    },
    Capsule {
        start: [f64; 3],
        axis: [f64; 3],
        length_sq: f64,
        radius: f64,
    },
    Terraces {
        bounds: SdfBox,
        steps: u32,
    },
}

impl Shape {
    fn contains(self, p: [f64; 3]) -> bool {
        match self {
            Shape::Ellipsoid { center, radii } => {
                let q = sub3(p, center);
                let q = std::array::from_fn(|i| q[i] / radii[i]);
                dot3(q, q) <= 1.0
            }
            Shape::Capsule {
                start,
                axis,
                length_sq,
                radius,
            } => {
                let q = sub3(p, start);
                let t = (dot3(q, axis) / length_sq).clamp(0.0, 1.0);
                norm3(sub3(q, scale3(axis, t))) <= radius
            }
            Shape::Terraces { bounds, steps } => {
                // Each carved step has a vertical cliff and a flat bench. The deepest
                // cut follows the centre line along the local Z axis.
                let across = (p[0] - bounds.min[0]) / (bounds.max[0] - bounds.min[0]);
                let inward = (1.0 - (2.0 * across - 1.0).abs()).clamp(0.0, 1.0);
                let steps = f64::from(steps);
                let cut = (inward * steps).ceil() / steps;
                let bench = bounds.max[1] - cut * (bounds.max[1] - bounds.min[1]);
                p[1] > bench
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Add(MaterialId),
    Carve { water_top: Option<f64> },
}

/// One hard union or difference. Use a waterfall lip and plunge pool together, or
/// assemble a karst site from tower, horizontal cave, and cenote modifiers.
#[derive(Clone, Copy, Debug)]
pub struct SdfModifier {
    id: StableId,
    bounds: SdfBox,
    shape: Shape,
    warp: Option<VerticalWarp>,
    operation: Operation,
}

impl SdfModifier {
    fn ellipsoid(
        id: StableId,
        center: [f64; 3],
        radii: [f64; 3],
        operation: Operation,
    ) -> DeepTimeResult<Self> {
        if radii.iter().any(|r| !r.is_finite() || *r <= 0.0) {
            return Err(DeepTimeError::invalid_config("invalid SDF ellipsoid radii"));
        }
        let min = sub3(center, radii).map(f64::next_down);
        let max = add3(center, radii).map(f64::next_up);
        Ok(Self {
            id,
            bounds: SdfBox::new(min, max)?,
            shape: Shape::Ellipsoid { center, radii },
            warp: None,
            operation,
        })
    }

    pub fn waterfall_overhang(
        id: StableId,
        center: [f64; 3],
        radii: [f64; 3],
        rock: MaterialId,
    ) -> DeepTimeResult<Self> {
        Self::ellipsoid(id, center, radii, Operation::Add(rock))
    }

    pub fn plunge_pool(
        id: StableId,
        center: [f64; 3],
        radii: [f64; 3],
        water_top: f64,
    ) -> DeepTimeResult<Self> {
        if !water_top.is_finite() {
            return Err(DeepTimeError::invalid_config(
                "invalid plunge pool water height",
            ));
        }
        Self::ellipsoid(
            id,
            center,
            radii,
            Operation::Carve {
                water_top: Some(water_top),
            },
        )
    }

    pub fn karst_tower(
        id: StableId,
        center: [f64; 3],
        radii: [f64; 3],
        rock: MaterialId,
    ) -> DeepTimeResult<Self> {
        Self::ellipsoid(id, center, radii, Operation::Add(rock))
    }

    /// Use a long horizontal axis for a cave or a long vertical axis for a cenote.
    pub fn karst_void(id: StableId, center: [f64; 3], radii: [f64; 3]) -> DeepTimeResult<Self> {
        Self::ellipsoid(id, center, radii, Operation::Carve { water_top: None })
    }

    pub fn lava_tube(
        id: StableId,
        start: [f64; 3],
        end: [f64; 3],
        radius: f64,
        warp: Option<VerticalWarp>,
    ) -> DeepTimeResult<Self> {
        let axis = sub3(end, start);
        let length_sq = dot3(axis, axis);
        if !length_sq.is_finite() || length_sq <= 0.0 || !radius.is_finite() || radius <= 0.0 {
            return Err(DeepTimeError::invalid_config("invalid SDF lava tube"));
        }
        let mut reach = [radius; 3];
        if let Some(w) = warp {
            reach[1] = (radius + w.amplitude).next_up();
        }
        let min = std::array::from_fn(|i| (start[i].min(end[i]) - reach[i]).next_down());
        let max = std::array::from_fn(|i| (start[i].max(end[i]) + reach[i]).next_up());
        let bounds = SdfBox::new(min, max)?;
        if let Some(warp) = warp
            && [0, 2]
                .into_iter()
                .any(|i| (max[i] - min[i]) / warp.wavelength > (1u64 << 52) as f64)
        {
            return Err(DeepTimeError::invalid_config(
                "lava tube exceeds the warp coordinate range",
            ));
        }
        Ok(Self {
            id,
            bounds,
            shape: Shape::Capsule {
                start,
                axis,
                length_sq,
                radius,
            },
            warp,
            operation: Operation::Carve { water_top: None },
        })
    }

    pub fn canyon_terraces(id: StableId, bounds: SdfBox, steps: u32) -> DeepTimeResult<Self> {
        if steps == 0 || (0..3).any(|i| !(bounds.max[i] - bounds.min[i]).is_finite()) {
            return Err(DeepTimeError::invalid_config("invalid SDF canyon terraces"));
        }
        Ok(Self {
            id,
            bounds,
            shape: Shape::Terraces { bounds, steps },
            warp: None,
            operation: Operation::Carve { water_top: None },
        })
    }

    pub fn bounds(self) -> SdfBox {
        self.bounds
    }

    pub fn id(self) -> StableId {
        self.id
    }

    fn contains(self, mut p: [f64; 3]) -> bool {
        if !self.bounds.contains(p) {
            return false;
        }
        if let Some(w) = self.warp {
            let q = scale3(sub3(p, self.bounds.min), 1.0 / w.wavelength);
            p[1] -= w.amplitude * value_noise3(w.seed, [q[0], 0.0, q[2]]);
        }
        self.shape.contains(p)
    }
}

/// Validated immutable modifier order. Hard additions run before hard carves, each in
/// ascending stable ID order. Overlapping later carves specify the final fluid state.
#[derive(Debug)]
pub struct SdfModifiers {
    ordered: Vec<SdfModifier>,
}

impl SdfModifiers {
    pub fn new(mut modifiers: Vec<SdfModifier>) -> DeepTimeResult<Self> {
        modifiers.sort_unstable_by_key(|m| m.id);
        if modifiers.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(DeepTimeError::invalid_config(
                "duplicate SDF modifier stable ID",
            ));
        }
        modifiers.sort_by_key(|m| matches!(m.operation, Operation::Carve { .. }));
        Ok(Self { ordered: modifiers })
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &SdfModifier> {
        self.ordered.iter()
    }
}

impl SdfModifier {
    pub(super) fn material(self) -> Option<MaterialId> {
        match self.operation {
            Operation::Add(rock) => Some(rock),
            Operation::Carve { .. } => None,
        }
    }

    pub(super) fn apply(
        self,
        p: [f64; 3],
        base: VoxelMaterial,
        rock_kind: Option<VoxelKind>,
    ) -> VoxelMaterial {
        if !self.contains(p) {
            return base;
        }
        let mut v = VoxelMaterial::air(base.temperature_k);
        match self.operation {
            Operation::Add(rock)
                if matches!(
                    base.kind,
                    VoxelKind::Air | VoxelKind::Water | VoxelKind::Snow
                ) || (base.kind == VoxelKind::Ice && base.material_id.is_none()) =>
            {
                v.kind = rock_kind.expect("addition has a validated rock kind");
                v.formation_id = self.id;
                v.material_id = Some(rock);
                v
            }
            Operation::Add(_) => base,
            Operation::Carve { water_top } if water_top.is_some_and(|top| p[1] <= top) => {
                v.kind = VoxelKind::Water;
                v
            }
            Operation::Carve { .. } if base.kind == VoxelKind::Air => base,
            Operation::Carve { .. } => {
                v.is_cave = !matches!(base.kind, VoxelKind::Water | VoxelKind::Snow)
                    && (base.kind != VoxelKind::Ice || base.material_id.is_some());
                v
            }
        }
    }
}
