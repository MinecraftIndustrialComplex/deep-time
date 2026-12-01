// SPDX-License-Identifier: MPL-2.0
use crate::{finite, nonnegative, point, positive, require};
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialCatalog, MaterialId};
use deeptime_noddy::{DetachmentRamp, IntervalValidity, Window};
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Detachment {
    pub base_m: f64,
    pub thickness_m: f64,
}
impl Detachment {
    fn ramp(self, dz: f64) -> DeepTimeResult<DetachmentRamp> {
        DetachmentRamp::new(self.base_m, self.thickness_m, dz)
            .map_err(DeepTimeError::invalid_config)
    }
    pub fn classify_interval(self, bottom_m: f64, top_m: f64) -> DeepTimeResult<IntervalValidity> {
        require(
            bottom_m.is_finite() && top_m.is_finite() && bottom_m <= top_m,
            "invalid detachment interval",
        )?;
        Ok(self.ramp(0.)?.classify_z_interval(bottom_m, top_m))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoldEvent {
    pub layer: MaterialId,
    pub matrix: MaterialId,
    pub thickness_m: f64,
    pub initial_amplitude_m: f64,
    pub shortening_fraction: f64,
    pub centre_m: [f64; 2],
    pub axis_azimuth_deg: f64,
    pub half_length_m: f64,
    pub half_width_m: f64,
    pub detachment: Detachment,
}

#[derive(Clone, Debug)]
pub struct FoldGeometry {
    pub dominant_wavelength_m: f64,
    pub wavelength_m: f64,
    pub amplitude_m: f64,
    window: Window,
    detachment: Detachment,
}

impl FoldEvent {
    pub fn compile(self, catalog: &MaterialCatalog) -> DeepTimeResult<FoldGeometry> {
        positive(self.thickness_m, "invalid competent layer thickness")?;
        positive(self.initial_amplitude_m, "invalid seed amplitude")?;
        require(
            (0.0..1.).contains(&self.shortening_fraction),
            "shortening must be in [0,1)",
        )?;
        point([self.centre_m[0], self.centre_m[1], self.axis_azimuth_deg])?;
        positive(self.half_length_m, "invalid fold train half length")?;
        positive(self.half_width_m, "invalid fold train half width")?;
        let ratio = f64::from(catalog.get(self.layer)?.competence)
            / f64::from(catalog.get(self.matrix)?.competence);
        require(
            ratio > 1. && ratio.is_finite(),
            "buckling requires a more competent layer than its matrix",
        )?;
        let scale = (ratio / 6.).cbrt();
        let l0 = TAU * self.thickness_m * scale;
        positive(l0, "nonfinite Biot wavelength")?;
        let l = l0 * (1. - self.shortening_fraction);
        positive(l, "invalid shortened wavelength")?;
        let alpha = 4. * scale * scale;
        // Schmalholz and Mancktelow (2016), eqs. 28 and 29. Solve for log(A/L)
        // to avoid overflowing the small-amplitude exponential. Arc-length
        // feedback reduces amplification as the limbs steepen.
        let r0 = self.initial_amplitude_m / l0;
        positive(r0, "seed amplitude/wavelength ratio outside numeric range")?;
        let log_r0 = r0.ln();
        // log(1 + (pi*r)^2), evaluated without forming r^2.
        let log_arc = |log_r: f64| {
            let x = 2. * (PI.ln() + log_r);
            x.max(0.) + (-x.abs()).exp().ln_1p()
        };
        let s0 = log_arc(log_r0);
        let strain = -(-self.shortening_fraction).ln_1p();
        let rhs = (2. + alpha) * strain;
        let mut low = log_r0;
        // Since r >= r0, both terms in eq. 29 are nonnegative. Either
        // inverse term provides an upper bound on log(r).
        let mut high = (low + rhs).min((s0 + rhs / alpha) * 0.5 - PI.ln());
        for _ in 0..80 {
            let mid = (low + high) * 0.5;
            if mid - log_r0 + alpha * (log_arc(mid) - s0) < rhs {
                low = mid;
            } else {
                high = mid;
            }
        }
        let a = if self.shortening_fraction == 0. {
            self.initial_amplitude_m
        } else {
            l * ((low + high) * 0.5).exp()
        };
        positive(a, "invalid finite-amplitude fold")?;
        // Never clip the amplitude to make an uninvertible input pass.
        self.detachment.ramp(a)?;
        self.detachment.ramp(-a)?;
        Ok(FoldGeometry {
            dominant_wavelength_m: l0,
            wavelength_m: l,
            amplitude_m: a,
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
    pub fn max_limb_dip_rad(&self) -> f64 {
        (TAU * self.amplitude_m / self.wavelength_m).atan()
    }
    fn ramp(&self, p: [f64; 3]) -> DeepTimeResult<DetachmentRamp> {
        point(p)?;
        let cross = (p[0] - self.window.centre[0]) * self.window.across[0]
            + (p[1] - self.window.centre[1]) * self.window.across[1];
        let phase = TAU * (cross / self.wavelength_m);
        self.detachment
            .ramp(self.window.weight(p) * self.amplitude_m * phase.sin())
    }
    pub fn undo(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        point([p[0], p[1], self.ramp(p)?.undo_z(p[2])])
    }
    pub fn forward(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        point([p[0], p[1], self.ramp(p)?.forward_z(p[2])])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum FaultKind {
    Reverse,
    Normal,
    ListricNormal { basal_heave_m: f64 },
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

#[derive(Clone, Copy, Debug)]
pub struct FaultGeometry {
    origin: [f64; 3],
    across: [f64; 2],
    sin_dip: f64,
    cos_dip: f64,
    basal_heave: f64,
    throw: [f64; 3],
    ramp: DetachmentRamp,
}

impl FaultEvent {
    pub fn compile(self) -> DeepTimeResult<FaultGeometry> {
        point(self.origin_m)?;
        finite(self.strike_rad, "invalid fault strike")?;
        require(
            (0.0..=FRAC_PI_2).contains(&self.dip_rad),
            "invalid fault dip",
        )?;
        finite(self.slip_m, "invalid fault slip")?;
        let (s, c) = self.strike_rad.sin_cos();
        // Cardinal end points are exact so a vertical plane stays vertical.
        let (sd, cd) = if self.dip_rad == FRAC_PI_2 {
            (1., 0.)
        } else {
            self.dip_rad.sin_cos()
        };
        let across = [c, -s];
        let mut bend = 0.;
        let throw = match self.kind {
            FaultKind::StrikeSlip => [s * self.slip_m, c * self.slip_m, 0.],
            kind => {
                let slip = match kind {
                    FaultKind::Reverse => {
                        nonnegative(self.slip_m, "reverse slip magnitude must be nonnegative")?;
                        -self.slip_m
                    }
                    FaultKind::Normal | FaultKind::ListricNormal { .. } => {
                        nonnegative(self.slip_m, "normal slip magnitude must be nonnegative")?;
                        if let FaultKind::ListricNormal { basal_heave_m } = kind {
                            positive(basal_heave_m, "invalid listric bend")?;
                            bend = basal_heave_m;
                        }
                        self.slip_m
                    }
                    _ => self.slip_m,
                };
                [across[0] * cd * slip, across[1] * cd * slip, -sd * slip]
            }
        };
        let ramp = self.detachment.ramp(throw[2])?;
        Ok(FaultGeometry {
            origin: self.origin_m,
            across,
            sin_dip: sd,
            cos_dip: cd,
            basal_heave: bend,
            throw,
            ramp,
        })
    }
}
impl FaultGeometry {
    pub fn throw_vector_m(&self) -> [f64; 3] {
        self.throw
    }
    // Straighten a curved normal fault by a horizontal shear b(z), then
    // conjugate the planar slip map by the inverse shear. The signed plane
    // distance is invariant under slip, so both maps select the same block.
    fn bend(&self, z: f64) -> f64 {
        self.basal_heave * (1. - self.ramp.amplitude_factor(z))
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
        if side < 0. {
            return Ok(p);
        }
        let (z, weight) = if undo {
            let z = self.ramp.undo_z(p[2]);
            (z, -self.ramp.amplitude_factor(z))
        } else {
            (self.ramp.forward_z(p[2]), self.ramp.amplitude_factor(p[2]))
        };
        let db = self.bend(z) - bend;
        point([
            p[0] + weight * self.throw[0] + db * self.across[0],
            p[1] + weight * self.throw[1] + db * self.across[1],
            z,
        ])
    }
    pub fn forward(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        self.map(p, false)
    }
    pub fn undo(&self, p: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
        self.map(p, true)
    }
}
