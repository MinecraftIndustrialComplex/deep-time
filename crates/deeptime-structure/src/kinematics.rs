// SPDX-License-Identifier: MPL-2.0
//! Folds and faults as invertible maps of the feature frame. Each event displaces
//! points above a weak detachment through a C1 [`DetachmentRamp`], so material below
//! the detachment never moves and both contacts stay smooth.

use crate::{all_finite, finite, nonnegative, point, positive, require};
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialCatalog, MaterialId};
use deeptime_noddy::{DetachmentRamp, IntervalValidity, Window};
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Weak horizon that decouples deformation. Displacement ramps from zero at
/// `base_m` to its full value at `base_m + thickness_m` in the restored frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Detachment {
    pub base_m: f64,
    pub thickness_m: f64,
}

impl Detachment {
    /// Ramp for a full-amplitude vertical displacement `dz`. Fails, rather than
    /// clipping, when `|dz|` would make the forward map non-monotone.
    fn ramp(self, dz: f64) -> DeepTimeResult<DetachmentRamp> {
        DetachmentRamp::new(self.base_m, self.thickness_m, dz)
            .map_err(DeepTimeError::invalid_config)
    }

    /// Classify a restored height interval against this detachment.
    pub fn classify_interval(self, bottom_m: f64, top_m: f64) -> DeepTimeResult<IntervalValidity> {
        require(
            bottom_m.is_finite() && top_m.is_finite() && bottom_m <= top_m,
            "invalid detachment interval",
        )?;
        Ok(self.ramp(0.0)?.classify_z_interval(bottom_m, top_m))
    }
}

/// Buckle fold train of one competent layer in a weaker matrix. Wavelength and
/// amplitude follow from the catalog competence contrast, never from a fixed value.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoldEvent {
    pub layer: MaterialId,
    pub matrix: MaterialId,
    pub thickness_m: f64,
    pub initial_amplitude_m: f64,
    /// Layer-parallel shortening `e` in `[0, 1)`; the stretch is `S = 1 / (1 - e)`.
    pub shortening_fraction: f64,
    pub centre_m: [f64; 2],
    pub axis_azimuth_deg: f64,
    pub half_length_m: f64,
    pub half_width_m: f64,
    pub detachment: Detachment,
}

/// Compiled fold: sinusoidal vertical displacement across the axis, tapered by
/// the fold-train window and ramped in at the detachment.
#[derive(Clone, Debug)]
pub struct FoldGeometry {
    /// Biot dominant wavelength before shortening.
    pub dominant_wavelength_m: f64,
    /// Wavelength after homogeneous shortening, `L0 (1 - e)`.
    pub wavelength_m: f64,
    /// Finite amplitude after shortening.
    pub amplitude_m: f64,
    window: Window,
    detachment: Detachment,
}

/// Bisection steps for `log(A/L)`. The bracket is at most a few hundred units wide
/// in log space, so 80 halvings resolve it to `f64` precision.
const AMPLITUDE_BISECTION_STEPS: usize = 80;

/// `log(1 + (pi r)^2)` from `log r`, evaluated without forming `r^2`, which can
/// overflow or underflow for extreme amplitude ratios.
fn log_arc_length_factor(log_ratio: f64) -> f64 {
    let x = 2.0 * (PI.ln() + log_ratio);
    x.max(0.0) + (-x.abs()).exp().ln_1p()
}

/// Solve Schmalholz and Mancktelow (2016) eq. 29 for the finite-amplitude ratio
/// `r = A / L` after stretch `S`:
///
/// `S^(2 + alpha) = (r / r0) * ((1 + (pi r)^2) / (1 + (pi r0)^2))^alpha`
///
/// The arc-length factor reduces amplification as limbs steepen. The equation is
/// solved for `log r` so the small-amplitude exponential cannot overflow.
fn finite_amplitude_log_ratio(log_r0: f64, alpha: f64, log_stretch: f64) -> f64 {
    let arc0 = log_arc_length_factor(log_r0);
    let rhs = (2.0 + alpha) * log_stretch;
    let mut low = log_r0;
    // Since r >= r0, both terms on the left are nonnegative, so inverting either
    // term on its own bounds log r from above.
    let mut high = (low + rhs).min((arc0 + rhs / alpha) * 0.5 - PI.ln());
    for _ in 0..AMPLITUDE_BISECTION_STEPS {
        let mid = (low + high) * 0.5;
        if mid - log_r0 + alpha * (log_arc_length_factor(mid) - arc0) < rhs {
            low = mid;
        } else {
            high = mid;
        }
    }
    (low + high) * 0.5
}

impl FoldEvent {
    /// Biot wavelength and finite amplitude from the catalog competence contrast.
    pub fn compile(self, catalog: &MaterialCatalog) -> DeepTimeResult<FoldGeometry> {
        positive(self.thickness_m, "invalid competent layer thickness")?;
        positive(self.initial_amplitude_m, "invalid seed amplitude")?;
        require(
            (0.0..1.0).contains(&self.shortening_fraction),
            "shortening must be in [0,1)",
        )?;
        all_finite(
            &[self.centre_m[0], self.centre_m[1], self.axis_azimuth_deg],
            "nonfinite fold centre or axis azimuth",
        )?;
        positive(self.half_length_m, "invalid fold train half length")?;
        positive(self.half_width_m, "invalid fold train half width")?;
        let contrast = f64::from(catalog.get(self.layer)?.competence)
            / f64::from(catalog.get(self.matrix)?.competence);
        require(
            contrast > 1.0 && contrast.is_finite(),
            "buckling requires a more competent layer than its matrix",
        )?;
        // Biot (1961); Schmalholz and Mancktelow (2016) eq. 13: L0 = 2 pi H (R / 6)^(1/3).
        let biot_scale = (contrast / 6.0).cbrt();
        let dominant_wavelength = TAU * self.thickness_m * biot_scale;
        positive(dominant_wavelength, "nonfinite Biot wavelength")?;
        let wavelength = dominant_wavelength * (1.0 - self.shortening_fraction);
        positive(wavelength, "invalid shortened wavelength")?;
        // Thin-plate growth rate at the dominant wavelength, normalized by the
        // shortening rate: alpha = 4 (R / 6)^(2/3) (SM2016 eq. 14 scaling R^(2/3)).
        let alpha = 4.0 * biot_scale * biot_scale;
        let seed_ratio = self.initial_amplitude_m / dominant_wavelength;
        positive(
            seed_ratio,
            "seed amplitude/wavelength ratio outside numeric range",
        )?;
        let amplitude = if self.shortening_fraction == 0.0 {
            // Exact: no shortening means no amplification.
            self.initial_amplitude_m
        } else {
            let log_stretch = -(-self.shortening_fraction).ln_1p();
            wavelength * finite_amplitude_log_ratio(seed_ratio.ln(), alpha, log_stretch).exp()
        };
        positive(amplitude, "invalid finite-amplitude fold")?;
        // Never clip the amplitude to make an uninvertible input pass.
        self.detachment.ramp(amplitude)?;
        self.detachment.ramp(-amplitude)?;
        Ok(FoldGeometry {
            dominant_wavelength_m: dominant_wavelength,
            wavelength_m: wavelength,
            amplitude_m: amplitude,
            window: Window::new(
                self.centre_m,
                self.axis_azimuth_deg,
                self.half_length_m,
                self.half_width_m,
            ),
            detachment: self.detachment,
        })
    }
}

impl FoldGeometry {
    /// Steepest limb of the untapered sine, `atan(2 pi A / L)`.
    pub fn max_limb_dip_rad(&self) -> f64 {
        (TAU * self.amplitude_m / self.wavelength_m).atan()
    }

    /// Column ramp at the horizontal position of `p`. Folding only moves points
    /// vertically, so the same column ramp serves both directions exactly.
    fn ramp(&self, p: [f64; 3]) -> DeepTimeResult<DetachmentRamp> {
        point(p)?;
        let across_axis = (p[0] - self.window.centre[0]) * self.window.across[0]
            + (p[1] - self.window.centre[1]) * self.window.across[1];
        let phase = TAU * (across_axis / self.wavelength_m);
        self.detachment
            .ramp(self.window.weight(p) * self.amplitude_m * phase.sin())
    }

    /// Restore a folded point to its pre-fold position.
    pub fn undo(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        point([p[0], p[1], self.ramp(p)?.undo_z(p[2])])
    }

    /// Fold a restored point.
    pub fn forward(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        point([p[0], p[1], self.ramp(p)?.forward_z(p[2])])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum FaultKind {
    Reverse,
    Normal,
    /// Normal fault whose trace steps outward by `basal_heave_m` through the
    /// detachment, giving a smooth listric profile.
    ListricNormal {
        basal_heave_m: f64,
    },
    StrikeSlip,
    Detachment,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaultEvent {
    pub kind: FaultKind,
    /// Point on the fault in the straightened feature frame.
    pub origin_m: [f64; 3],
    /// Clockwise from north. Positive dip is to the right of strike.
    pub strike_rad: f64,
    pub dip_rad: f64,
    /// Positive for down-dip normal motion, up-dip reverse motion. Signed
    /// along strike for strike-slip and down-dip for a detachment.
    pub slip_m: f64,
    pub detachment: Detachment,
}

/// Compiled fault. Points on the hanging-wall side (including the plane) move
/// by the throw vector scaled by the detachment ramp at their restored height.
#[derive(Clone, Copy, Debug)]
pub struct FaultGeometry {
    origin: [f64; 3],
    /// Horizontal unit vector toward the dip direction.
    across: [f64; 2],
    sin_dip: f64,
    cos_dip: f64,
    basal_heave: f64,
    throw: [f64; 3],
    ramp: DetachmentRamp,
}

impl FaultEvent {
    /// Validate the fault and resolve its full-amplitude throw vector.
    pub fn compile(self) -> DeepTimeResult<FaultGeometry> {
        point(self.origin_m)?;
        finite(self.strike_rad, "invalid fault strike")?;
        require(
            (0.0..=FRAC_PI_2).contains(&self.dip_rad),
            "invalid fault dip",
        )?;
        finite(self.slip_m, "invalid fault slip")?;
        let (sin_strike, cos_strike) = self.strike_rad.sin_cos();
        // Cardinal end points are exact so a vertical plane stays vertical.
        let (sin_dip, cos_dip) = if self.dip_rad == FRAC_PI_2 {
            (1.0, 0.0)
        } else {
            self.dip_rad.sin_cos()
        };
        let along = [sin_strike, cos_strike];
        let across = [cos_strike, -sin_strike];
        let mut basal_heave = 0.0;
        let down_dip_slip = match self.kind {
            FaultKind::StrikeSlip => None,
            FaultKind::Reverse => {
                nonnegative(self.slip_m, "reverse slip magnitude must be nonnegative")?;
                Some(-self.slip_m)
            }
            FaultKind::Normal => {
                nonnegative(self.slip_m, "normal slip magnitude must be nonnegative")?;
                Some(self.slip_m)
            }
            FaultKind::ListricNormal { basal_heave_m } => {
                nonnegative(self.slip_m, "normal slip magnitude must be nonnegative")?;
                positive(basal_heave_m, "invalid listric bend")?;
                basal_heave = basal_heave_m;
                Some(self.slip_m)
            }
            FaultKind::Detachment => Some(self.slip_m),
        };
        // Every throw lies in the fault plane, so slip never changes which side
        // of the plane a point is on.
        let throw = match down_dip_slip {
            None => [along[0] * self.slip_m, along[1] * self.slip_m, 0.0],
            Some(slip) => [
                across[0] * cos_dip * slip,
                across[1] * cos_dip * slip,
                -sin_dip * slip,
            ],
        };
        let ramp = self.detachment.ramp(throw[2])?;
        Ok(FaultGeometry {
            origin: self.origin_m,
            across,
            sin_dip,
            cos_dip,
            basal_heave,
            throw,
            ramp,
        })
    }
}

impl FaultGeometry {
    pub fn throw_vector_m(&self) -> [f64; 3] {
        self.throw
    }

    /// Horizontal offset of the fault trace at restored height `z`. A listric
    /// fault is straightened by this shear, slipped as a planar fault, then
    /// sheared back. The signed plane distance is invariant under slip, so the
    /// forward and inverse maps select the same block.
    fn bend(&self, z: f64) -> f64 {
        self.basal_heave * (1.0 - self.ramp.amplitude_factor(z))
    }

    fn map(&self, p: [f64; 3], undo: bool) -> DeepTimeResult<[f64; 3]> {
        point(p)?;
        let bend = self.bend(p[2]);
        let across = (p[0] - self.origin[0]) * self.across[0]
            + (p[1] - self.origin[1]) * self.across[1]
            - bend;
        let side = finite(
            across * self.sin_dip + (p[2] - self.origin[2]) * self.cos_dip,
            "nonfinite fault side",
        )?;
        if side < 0.0 {
            return Ok(p);
        }
        // The ramp factor is always taken at the restored height, so the
        // horizontal and vertical components stay on one slip line.
        let (z, weight) = if undo {
            let z = self.ramp.undo_z(p[2]);
            (z, -self.ramp.amplitude_factor(z))
        } else {
            (self.ramp.forward_z(p[2]), self.ramp.amplitude_factor(p[2]))
        };
        let bend_change = self.bend(z) - bend;
        point([
            p[0] + weight * self.throw[0] + bend_change * self.across[0],
            p[1] + weight * self.throw[1] + bend_change * self.across[1],
            z,
        ])
    }

    /// Displace a restored point.
    pub fn forward(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        self.map(p, false)
    }

    /// Restore a displaced point.
    pub fn undo(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        self.map(p, true)
    }
}
