// SPDX-License-Identifier: MPL-2.0
use crate::{all_finite, finite, point, positive, require};
use deeptime_kernel::mesh::{
    CubedSphere, add3, cross3, dot3, face_xi_eta_to_dir, norm3, scale3, sub3, try_normalize3,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};

/// Gnomonic chart fixed to a feature. Both sides of a cube edge project through
/// the same Cartesian unit direction, so a feature that straddles a cube seam has
/// one continuous local frame. The chart covers the open near hemisphere.
/// Projected coordinates are east and north metres on the tangent plane at the
/// planet radius, plus the elevation passed through unchanged.
#[derive(Clone, Copy, Debug)]
pub struct TangentFrame {
    origin: [f64; 3],
    east: [f64; 3],
    north: [f64; 3],
    radius_m: f64,
}

/// Tolerance on `|v| - 1` for vectors the caller promises are normalized.
const UNIT_TOLERANCE: f64 = 1e-12;

fn require_unit(v: [f64; 3]) -> DeepTimeResult<()> {
    require(
        (norm3(v) - 1.0).abs() < UNIT_TOLERANCE,
        "expected a finite unit vector",
    )
}

impl TangentFrame {
    /// Chart centred on the unit direction `origin`, with `east` a unit tangent there.
    /// North completes the right-handed frame `east x north = up`.
    pub fn new(mesh: &CubedSphere, origin: [f64; 3], east: [f64; 3]) -> DeepTimeResult<Self> {
        require_unit(origin)?;
        require_unit(east)?;
        require(
            dot3(origin, east).abs() < UNIT_TOLERANCE,
            "feature east must be tangent",
        )?;
        Ok(Self {
            origin,
            east,
            north: cross3(origin, east),
            radius_m: mesh.radius_m(),
        })
    }

    /// Gnomonic projection of a unit direction into the feature frame.
    pub fn project(&self, dir: [f64; 3], elevation_m: f64) -> DeepTimeResult<[f64; 3]> {
        require_unit(dir)?;
        let cosine = dot3(self.origin, dir);
        require(cosine > 0., "direction outside feature tangent chart")?;
        let delta = sub3(dir, self.origin);
        point([
            dot3(delta, self.east) * self.radius_m / cosine,
            dot3(delta, self.north) * self.radius_m / cosine,
            elevation_m,
        ])
    }

    /// Project an equiangular cube-face coordinate. Both faces sharing an edge
    /// return the same feature-frame point for the same planet direction.
    pub fn project_face(
        &self,
        face: u32,
        xi: f64,
        eta: f64,
        elevation_m: f64,
    ) -> DeepTimeResult<[f64; 3]> {
        require(
            face < 6 && (-1.0..=1.0).contains(&xi) && (-1.0..=1.0).contains(&eta),
            "cube face or coordinate out of bounds",
        )?;
        self.project(face_xi_eta_to_dir(face, xi, eta), elevation_m)
    }

    /// Inverse of [`Self::project`]: unit direction and elevation.
    pub fn unproject(&self, p: [f64; 3]) -> DeepTimeResult<([f64; 3], f64)> {
        point(p)?;
        let raw = add3(
            self.origin,
            add3(
                scale3(self.east, p[0] / self.radius_m),
                scale3(self.north, p[1] / self.radius_m),
            ),
        );
        let dir = try_normalize3(raw)
            .ok_or_else(|| DeepTimeError::invalid_config("invalid inverse tangent projection"))?;
        Ok((dir, p[2]))
    }
}

/// Plane expressed in the local feature frame. Points exactly on an erosional
/// surface belong to the younger side. Bed intervals include their lower face.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    /// Elevation at the feature origin.
    pub elevation_m: f64,
    /// Dimensionless east and north slopes (metres of rise per metre).
    pub gradient: [f64; 2],
}

impl Surface {
    pub(crate) fn validate(self) -> DeepTimeResult<()> {
        all_finite(
            &[self.elevation_m, self.gradient[0], self.gradient[1]],
            "nonfinite surface elevation or gradient",
        )
    }

    /// Surface elevation below the horizontal position of `p`.
    pub fn height(self, p: [f64; 3]) -> DeepTimeResult<f64> {
        point(p)?;
        finite(
            self.elevation_m + self.gradient[0] * p[0] + self.gradient[1] * p[1],
            "nonfinite plane elevation",
        )
    }
}

/// Body-local coordinates. Azimuth rotates in the local horizontal plane;
/// dip rotates around the first (strike) axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyFrame {
    pub centre_m: [f64; 3],
    /// Rotation of the first body axis from east toward north.
    pub strike_rad: f64,
    /// Rotation of the second and third body axes about the first.
    pub dip_rad: f64,
}

impl BodyFrame {
    pub(crate) fn validate(self) -> DeepTimeResult<()> {
        point(self.centre_m)?;
        finite(self.strike_rad, "nonfinite strike")?;
        finite(self.dip_rad, "nonfinite dip")?;
        Ok(())
    }
    /// Feature-frame point expressed in body axes (along strike, across, normal).
    pub(crate) fn local(self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        let [x, y, z] = sub3(p, self.centre_m);
        let (sin_strike, cos_strike) = self.strike_rad.sin_cos();
        let (sin_dip, cos_dip) = self.dip_rad.sin_cos();
        let along = cos_strike * x + sin_strike * y;
        let across = -sin_strike * x + cos_strike * y;
        point([
            along,
            cos_dip * across + sin_dip * z,
            -sin_dip * across + cos_dip * z,
        ])
    }
}

/// Igneous body geometry in [`BodyFrame`] axes. Every size is a half extent.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum IntrusionShape {
    Batholith {
        axes_m: [f64; 3],
    },
    Pluton {
        axes_m: [f64; 3],
    },
    /// Finite parallel blades, spacing measured along the body normal.
    DikeSwarm {
        half_extents_m: [f64; 3],
        spacing_m: f64,
        count: u32,
    },
    Sill {
        half_extents_m: [f64; 3],
    },
    /// Upper half of an ellipsoid with a planar floor.
    Laccolith {
        axes_m: [f64; 3],
    },
    LayeredMafic {
        axes_m: [f64; 3],
    },
    /// Vertical cylinder along the body normal with flat ends.
    VolcanicNeck {
        radius_m: f64,
        half_height_m: f64,
    },
}

impl IntrusionShape {
    pub(crate) fn validate(self) -> DeepTimeResult<()> {
        let sizes = match self {
            Self::Batholith { axes_m }
            | Self::Pluton { axes_m }
            | Self::LayeredMafic { axes_m }
            | Self::Laccolith { axes_m } => axes_m,
            Self::DikeSwarm {
                half_extents_m,
                spacing_m,
                count,
            } => {
                require(
                    count > 0 && spacing_m.is_finite() && spacing_m > 2.0 * half_extents_m[2],
                    "dike swarm needs separated blades and positive count",
                )?;
                half_extents_m
            }
            Self::Sill { half_extents_m } => half_extents_m,
            Self::VolcanicNeck {
                radius_m,
                half_height_m,
            } => [radius_m, radius_m, half_height_m],
        };
        for size in sizes {
            positive(size, "invalid intrusion half-axis")?;
        }
        Ok(())
    }

    /// None denotes igneous material (including the contact). Some(d) is
    /// shortest Euclidean distance to the margin in metres, in the host.
    pub fn host_distance(self, p: [f64; 3]) -> DeepTimeResult<Option<f64>> {
        self.validate()?;
        point(p)?;
        let distance = match self {
            Self::Batholith { axes_m }
            | Self::Pluton { axes_m }
            | Self::LayeredMafic { axes_m } => ellipsoid_distance(p, axes_m)?,
            // Below the floor the nearest body point lies on the floor ellipse disk.
            Self::Laccolith { axes_m } if p[2] < 0.0 => {
                ellipsoid_distance([p[0], p[1], 0.0], axes_m)?.hypot(p[2])
            }
            Self::Laccolith { axes_m } => ellipsoid_distance(p, axes_m)?,
            Self::Sill { half_extents_m } => box_distance(p, half_extents_m),
            Self::DikeSwarm {
                half_extents_m,
                spacing_m,
                count,
            } => {
                // Blades are centred symmetrically about the body origin. The blade
                // with the nearest centre along the normal is also the nearest box.
                let middle = f64::from(count - 1) * 0.5;
                let blade = (p[2] / spacing_m + middle).round().clamp(0.0, 2.0 * middle);
                let blade_centre = (blade - middle) * spacing_m;
                box_distance([p[0], p[1], p[2] - blade_centre], half_extents_m)
            }
            Self::VolcanicNeck {
                radius_m,
                half_height_m,
            } => (p[0].hypot(p[1]) - radius_m)
                .max(0.0)
                .hypot((p[2].abs() - half_height_m).max(0.0)),
        };
        finite(distance, "nonfinite intrusion distance")?;
        Ok((distance > 0.0).then_some(distance))
    }
}

/// Euclidean distance from `p` to an axis-aligned box with the given half extents.
fn box_distance(p: [f64; 3], half_extents: [f64; 3]) -> f64 {
    (p[0].abs() - half_extents[0])
        .max(0.0)
        .hypot((p[1].abs() - half_extents[1]).max(0.0))
        .hypot((p[2].abs() - half_extents[2]).max(0.0))
}

/// Bisection steps for the ellipsoid Lagrange multiplier. Each halves the bracket,
/// so 64 steps reach the resolution of `f64` for any bracket width.
const ELLIPSOID_BISECTION_STEPS: usize = 64;

/// Euclidean distance from `p` to a solid ellipsoid with semi-axes `axes`.
///
/// The closest surface point satisfies `q_i = a_i^2 p_i / (a_i^2 + t)` for the
/// multiplier `t >= 0` that puts `q` on the surface. `t = |a * p|` is always an
/// upper bound because each term of the surface equation is then at most
/// `(a_i p_i / t)^2`.
fn ellipsoid_distance(p: [f64; 3], axes: [f64; 3]) -> DeepTimeResult<f64> {
    let scaled = std::array::from_fn(|i| p[i] / axes[i]);
    if norm3(scaled) <= 1.0 {
        return Ok(0.0);
    }
    let weighted: [f64; 3] = std::array::from_fn(|i| axes[i] * p[i]);
    let mut high = finite(norm3(weighted), "ellipsoid dimensions exceed numeric range")?;
    let mut low = 0.0;
    for _ in 0..ELLIPSOID_BISECTION_STEPS {
        let mid = low + (high - low) * 0.5;
        let surface: [f64; 3] = std::array::from_fn(|i| weighted[i] / (axes[i] * axes[i] + mid));
        if dot3(surface, surface) > 1.0 {
            low = mid;
        } else {
            high = mid;
        }
    }
    Ok(norm3(std::array::from_fn(|i| {
        p[i] * (high / (axes[i] * axes[i] + high))
    })))
}
