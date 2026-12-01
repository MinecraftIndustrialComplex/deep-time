// SPDX-License-Identifier: MPL-2.0
use crate::{finite, point, positive, require};
use deeptime_kernel::mesh::{
    CubedSphere, add3, cross3, dot3, face_xi_eta_to_dir, norm3, scale3, sub3, try_normalize3,
};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};

/// Gnomonic chart fixed to a feature. Both sides of a cube edge project through
/// the same Cartesian unit direction. The chart covers the open near hemisphere.
#[derive(Clone, Copy, Debug)]
pub struct TangentFrame {
    origin: [f64; 3],
    east: [f64; 3],
    north: [f64; 3],
    radius_m: f64,
}

fn unit(v: [f64; 3]) -> DeepTimeResult<()> {
    require(
        (norm3(v) - 1.).abs() < 1e-12,
        "expected a finite unit vector",
    )
}

impl TangentFrame {
    pub fn new(mesh: &CubedSphere, origin: [f64; 3], east: [f64; 3]) -> DeepTimeResult<Self> {
        unit(origin)?;
        unit(east)?;
        require(
            dot3(origin, east).abs() < 1e-12,
            "feature east must be tangent",
        )?;
        Ok(Self {
            origin,
            east,
            north: cross3(origin, east),
            radius_m: mesh.radius_m(),
        })
    }

    pub fn project(&self, dir: [f64; 3], elevation_m: f64) -> DeepTimeResult<[f64; 3]> {
        unit(dir)?;
        let cosine = dot3(self.origin, dir);
        require(cosine > 0., "direction outside feature tangent chart")?;
        let delta = sub3(dir, self.origin);
        point([
            dot3(delta, self.east) * self.radius_m / cosine,
            dot3(delta, self.north) * self.radius_m / cosine,
            elevation_m,
        ])
    }

    pub fn project_face(
        &self,
        face: u32,
        xi: f64,
        eta: f64,
        elevation_m: f64,
    ) -> DeepTimeResult<[f64; 3]> {
        require(
            face < 6 && (-1.0..=1.).contains(&xi) && (-1.0..=1.).contains(&eta),
            "cube face or coordinate out of bounds",
        )?;
        self.project(face_xi_eta_to_dir(face, xi, eta), elevation_m)
    }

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
    pub elevation_m: f64,
    pub gradient: [f64; 2],
}
impl Surface {
    pub(crate) fn validate(self) -> DeepTimeResult<()> {
        point([self.elevation_m, self.gradient[0], self.gradient[1]])?;
        Ok(())
    }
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
    pub strike_rad: f64,
    pub dip_rad: f64,
}
impl BodyFrame {
    pub(crate) fn validate(self) -> DeepTimeResult<()> {
        point(self.centre_m)?;
        finite(self.strike_rad, "nonfinite strike")?;
        finite(self.dip_rad, "nonfinite dip")?;
        Ok(())
    }
    pub(crate) fn local(self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        let [x, y, z] = sub3(p, self.centre_m);
        let (s, c) = self.strike_rad.sin_cos();
        let (sd, cd) = self.dip_rad.sin_cos();
        let across = -s * x + c * y;
        point([c * x + s * y, cd * across + sd * z, -sd * across + cd * z])
    }
}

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
                    count > 0 && spacing_m.is_finite() && spacing_m > 2. * half_extents_m[2],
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
        for v in sizes {
            positive(v, "invalid intrusion half-axis")?;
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
            Self::Laccolith { axes_m } if p[2] < 0. => {
                ellipsoid_distance([p[0], p[1], 0.], axes_m)?.hypot(p[2])
            }
            Self::Laccolith { axes_m } => ellipsoid_distance(p, axes_m)?,
            Self::Sill { half_extents_m } => box_distance(p, half_extents_m),
            Self::DikeSwarm {
                half_extents_m,
                spacing_m,
                count,
            } => {
                let mid = f64::from(count - 1) * 0.5;
                let k = (p[2] / spacing_m + mid).round().clamp(0., 2. * mid);
                box_distance([p[0], p[1], p[2] - (k - mid) * spacing_m], half_extents_m)
            }
            Self::VolcanicNeck {
                radius_m,
                half_height_m,
            } => (p[0].hypot(p[1]) - radius_m)
                .max(0.)
                .hypot((p[2].abs() - half_height_m).max(0.)),
        };
        finite(distance, "nonfinite intrusion distance")?;
        Ok((distance > 0.).then_some(distance))
    }
}

fn box_distance(p: [f64; 3], a: [f64; 3]) -> f64 {
    (p[0].abs() - a[0])
        .max(0.)
        .hypot((p[1].abs() - a[1]).max(0.))
        .hypot((p[2].abs() - a[2]).max(0.))
}

// Closest point on an ellipsoid satisfies q_i = a_i^2 p_i / (a_i^2 + t).
fn ellipsoid_distance(p: [f64; 3], a: [f64; 3]) -> DeepTimeResult<f64> {
    let scaled = std::array::from_fn(|i| p[i] / a[i]);
    if norm3(scaled) <= 1. {
        return Ok(0.);
    }
    let ap: [f64; 3] = std::array::from_fn(|i| a[i] * p[i]);
    let mut hi = finite(norm3(ap), "ellipsoid dimensions exceed numeric range")?;
    let mut lo = 0.;
    for _ in 0..64 {
        let mid = lo + (hi - lo) * 0.5;
        let surface: [f64; 3] = std::array::from_fn(|i| ap[i] / (a[i] * a[i] + mid));
        if dot3(surface, surface) > 1. {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(norm3(std::array::from_fn(|i| {
        p[i] * (hi / (a[i] * a[i] + hi))
    })))
}
