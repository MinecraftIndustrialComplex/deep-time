// SPDX-License-Identifier: MPL-2.0
//! Events of finite extent: Deep Time's addition to the port, not part of Noddy.
//!
//! Noddy models a cube a few kilometres across, so its folds are endless trains and its planar
//! faults endless planes. On a planet a structure has to end. A [`Windowed`] event is one of the
//! ported events whose displacement is scaled by a weight that depends on the horizontal position
//! only and falls smoothly to zero at the edge of a rectangle laid along the structure:
//!
//! `p₀ = p + w(p) · (undo(p) − p)`
//!
//! The weight is a polynomial ([`bump`]), so it needs no table and no library function, and it is
//! exactly zero outside the window, so a structure can be found by its bounding box.
//!
//! Two shapes matter to the world generator (plan §8.5, P2-01):
//! - a **fold train**: an upright sine fold (vertical axial plane, horizontal axis) under a window
//!   a few wavelengths across and several long, an en-echelon bundle of doubly plunging anticlines
//!   and synclines;
//! - a **fault segment**: a translation fault whose slip is greatest at the middle of its trace,
//!   dies out towards its tips ([`Window::half_along`]) and with distance from the trace
//!   ([`Window::half_across`]): a normal fault then drops a tilted block (a half-graben with a
//!   rollover), a thrust lifts a ramp. Only the hanging wall moves, so on the foot-wall side of
//!   the trace the weight matters only for the wedge of hanging wall above the plane.
//!
//! Because the weight does not depend on height, both displace every point of a vertical column
//! by the same vector on each side of the fault plane: a column of the deformed world is a few
//! intervals, each a shifted copy of a column of the undeformed one. The generator's column rule
//! relies on that.
//!
//! A [`DetachmentRamp`] adds a vertical envelope at a weak bed. Only intervals that intersect
//! its transition need a height-dependent inverse.

use crate::V3;
use crate::events::{Event, Step};
use crate::taste::Sequence;

/// The window's profile: `(1 − t²)²` for |t| < 1, 0 outside. 1 at the centre, value and slope 0
/// at the edge.
#[inline]
pub fn bump(t: f64) -> f64 {
    // ledger: DEF-039, DEF-070
    if t > -1.0 && t < 1.0 {
        let u = 1.0 - t * t;
        u * u
    } else {
        0.0
    }
}

/// How a restored height interval intersects a detachment envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntervalValidity {
    BelowDetachmentUnmodified,
    InsideRampNeedsRefinement,
    AboveDetachmentFullAmplitude,
}

/// A smooth detachment envelope for one column's vertical displacement.
///
/// The transition starts at `z_d` and reaches full amplitude at `z_d + t_w`. The maximum
/// envelope slope is `1.5 / t_w`, so limiting the magnitude of `dz_0` to less than two-thirds
/// of `t_w` makes the forward map strictly increasing for either sign of displacement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetachmentRamp {
    z_d: f64,
    t_w: f64,
    dz_0: f64,
    ramp_top: f64,
    deformed_top: f64,
}

impl DetachmentRamp {
    /// Creates a ramp with a finite base height, positive finite thickness, and signed
    /// full-amplitude displacement satisfying `abs(dz_0) < (2 / 3) * t_w`.
    pub fn new(z_d: f64, t_w: f64, dz_0: f64) -> Result<Self, String> {
        if !z_d.is_finite() {
            return Err("detachment base height must be finite".into());
        }
        if !t_w.is_finite() || t_w <= 0.0 {
            return Err("detachment ramp thickness must be positive and finite".into());
        }
        if !dz_0.is_finite() || dz_0.abs() >= t_w * (2.0 / 3.0) {
            return Err(
                "detachment displacement magnitude must be less than 2/3 of thickness".into(),
            );
        }

        let ramp_top = z_d + t_w;
        let deformed_top = ramp_top + dz_0;
        if !ramp_top.is_finite()
            || !deformed_top.is_finite()
            || ramp_top <= z_d
            || deformed_top <= z_d
        {
            return Err(
                "detachment ramp contacts must be finite and distinct in both frames".into(),
            );
        }

        Ok(Self {
            z_d,
            t_w,
            dz_0,
            ramp_top,
            deformed_top,
        })
    }

    /// The fraction of full amplitude at restored height `z`. Use the same factor for lateral
    /// displacement, evaluated at the restored height returned by [`Self::undo_z`].
    #[inline]
    pub fn amplitude_factor(&self, z: f64) -> f64 {
        if z <= self.z_d {
            0.0
        } else if z >= self.ramp_top {
            1.0
        } else {
            let u = (z - self.z_d) / self.t_w;
            u * u * (3.0 - 2.0 * u)
        }
    }

    /// Applies the displacement at restored height `z`.
    #[inline]
    pub fn forward_z(&self, z: f64) -> f64 {
        self.dz_0.mul_add(self.amplitude_factor(z), z)
    }

    /// Restores a displaced height. Outside the displaced ramp, the inverse is a translation
    /// or the identity. Inside, solve the monotone cubic to floating-point precision.
    pub fn undo_z(&self, z_prime: f64) -> f64 {
        if z_prime <= self.z_d || self.dz_0 == 0.0 || z_prime.is_nan() {
            return z_prime;
        }
        if z_prime == self.deformed_top {
            return self.ramp_top;
        }
        if z_prime > self.deformed_top {
            return z_prime - self.dz_0;
        }

        // With x = 2u - 1, the normalized height measured from the displaced midpoint is
        // linear*x + cubic*x^3. Solve for |x| by symmetry. Centering avoids subtracting two
        // large terms in the residual when compression makes the midpoint slope small.
        let midpoint = self.z_d + (0.5 * self.t_w);
        let displaced_midpoint = self.dz_0.mul_add(0.5, midpoint);
        let target = 2.0 * ((z_prime - displaced_midpoint) / self.t_w);
        let magnitude = target.abs();
        let ratio = self.dz_0 / self.t_w;
        let linear = 1.5f64.mul_add(ratio, 1.0);
        let cubic = -0.5 * ratio;

        let mut lower = 0.0;
        let mut upper = 1.0;
        // For compression both terms are positive. Invert each term on its own to bound
        // the root from above, even when the cubic term dominates near the invertibility limit.
        // For expansion the linear estimate starts below the root on the concave branch.
        let mut x = magnitude / linear;
        if cubic > 0.0 {
            x = x.min((magnitude / cubic).cbrt());
        }
        x = x.min(upper);
        for _ in 0..8 {
            let squared = x * x;
            let residual = x * (linear + cubic * squared) - magnitude;
            if residual == 0.0 {
                break;
            }
            if residual > 0.0 {
                upper = x;
            } else {
                lower = x;
            }
            let next = x - residual / (linear + 3.0 * cubic * squared);
            if next == x {
                break;
            }
            x = if (lower..=upper).contains(&next) {
                next
            } else {
                (lower + upper) * 0.5
            };
        }

        let u = 0.5 + 0.5 * x.copysign(target);
        self.t_w.mul_add(u, self.z_d)
    }

    /// Classifies a closed interval in the restored frame. Intervals that cross either contact
    /// require refinement, while an interval ending at the base or starting at the top stays
    /// in its constant-amplitude regime.
    ///
    /// # Panics
    /// Panics if the bounds are reversed or either is NaN.
    #[inline]
    pub fn classify_z_interval(&self, z_min: f64, z_max: f64) -> IntervalValidity {
        assert!(z_min <= z_max, "detachment interval bounds must be ordered");
        if z_max <= self.z_d {
            IntervalValidity::BelowDetachmentUnmodified
        } else if z_min >= self.ramp_top {
            IntervalValidity::AboveDetachmentFullAmplitude
        } else {
            IntervalValidity::InsideRampNeedsRefinement
        }
    }
}

/// A rectangle on the map, laid along a structure, with a smooth weight inside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// The centre, (x, y) = (east, north).
    pub centre: [f64; 2],
    /// Unit vector along the structure (a fold's axis, a fault's strike).
    pub along: [f64; 2],
    /// Unit vector across it. For a fault: pointing down the dip, to the hanging-wall side.
    pub across: [f64; 2],
    /// Half the window's length along the structure.
    pub half_along: f64,
    /// Half its width.
    pub half_across: f64,
}

impl Window {
    /// A window centred on `centre` whose long axis points `azimuth_deg` clockwise from north;
    /// `across` is 90° clockwise from it.
    pub fn new(centre: [f64; 2], azimuth_deg: f64, half_along: f64, half_across: f64) -> Window {
        let a = azimuth_deg.to_radians();
        let along = [a.sin(), a.cos()];
        Window {
            centre,
            along,
            across: [along[1], -along[0]],
            half_along,
            half_across,
        }
    }

    /// The weight at a point (its height does not matter).
    #[inline]
    pub fn weight(&self, p: V3) -> f64 {
        let (dx, dy) = (p[0] - self.centre[0], p[1] - self.centre[1]);
        let a = dx * self.along[0] + dy * self.along[1];
        let wa = bump(a / self.half_along);
        if wa == 0.0 {
            return 0.0;
        }
        let b = dx * self.across[0] + dy * self.across[1];
        wa * bump(b / self.half_across)
    }

    /// Half the side of the square about the centre that holds every point of non-zero weight.
    pub fn reach(&self) -> f64 {
        self.half_along.hypot(self.half_across)
    }
}

/// One of the ported events under a [`Window`].
#[derive(Clone, Debug, PartialEq)]
pub struct Windowed {
    pub inner: Box<Event>,
    pub window: Window,
}

impl Windowed {
    pub fn new(inner: Event, window: Window) -> Windowed {
        Windowed {
            inner: Box::new(inner),
            window,
        }
    }

    pub fn undo(&self, p: V3, place: usize, previous_igneous: bool, seq: &mut Sequence) -> Step {
        let w = self.window.weight(p);
        if w == 0.0 {
            return Step::Moved(p);
        }
        match self.inner.undo(p, place, previous_igneous, seq) {
            Step::Moved(q) => Step::Moved([
                p[0] + w * (q[0] - p[0]),
                p[1] + w * (q[1] - p[1]),
                p[2] + w * (q[2] - p[2]),
            ]),
            Step::Stop => Step::Stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Fault, Fold, Movement, Unconformity};
    use crate::history::{History, Rock, Stratigraphy};
    use crate::profile::Profile;

    #[test]
    fn detachment_rejects_invalid_thickness_and_displacement() {
        for thickness in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(DetachmentRamp::new(0.0, thickness, 0.0).is_err());
        }
        for displacement in [-4.0, -2.0, 2.0, 4.0, f64::NAN, f64::INFINITY] {
            assert!(DetachmentRamp::new(0.0, 3.0, displacement).is_err());
        }
        assert!(DetachmentRamp::new(f64::NAN, 3.0, 0.0).is_err());
        assert!(DetachmentRamp::new(f64::MAX, f64::MAX, 0.0).is_err());
        assert!(DetachmentRamp::new(1.0, f64::MIN_POSITIVE, 0.0).is_err());
        assert!(DetachmentRamp::new(0.0, 3.0, (-2.0f64).next_up()).is_ok());
        assert!(DetachmentRamp::new(0.0, 3.0, 2.0f64.next_down()).is_ok());
    }

    #[test]
    fn detachment_is_monotone_and_covers_both_frames() {
        for displacement in [-7.8, 0.0, 7.8] {
            let ramp = DetachmentRamp::new(-7.25, 12.0, displacement).unwrap();
            let mut previous_forward = f64::NEG_INFINITY;
            let mut previous_restored = f64::NEG_INFINITY;
            for i in 0..=4096 {
                let z = -16.0 + f64::from(i) / 128.0;
                let z_prime = ramp.forward_z(z);
                let restored = ramp.undo_z(z);
                assert!(previous_forward < z_prime);
                assert!(previous_restored < restored);
                assert!(
                    (ramp.undo_z(z_prime) - z).abs() < 1e-12,
                    "{z} at {displacement}"
                );
                assert!(
                    (ramp.forward_z(restored) - z).abs() < 1e-12,
                    "{z} at {displacement}"
                );
                previous_forward = z_prime;
                previous_restored = restored;
            }
            assert_eq!(ramp.forward_z(-7.25), -7.25);
            assert_eq!(ramp.undo_z(-7.25), -7.25);
            assert_eq!(ramp.forward_z(4.75), 4.75 + displacement);
            assert_eq!(ramp.undo_z(4.75 + displacement), 4.75);
        }
    }

    #[test]
    fn detachment_inverts_near_the_compression_limit() {
        let ramp = DetachmentRamp::new(0.0, 3.0, (-2.0f64).next_up()).unwrap();
        let midpoint = ramp.forward_z(1.5);
        assert_eq!(ramp.undo_z(midpoint), 1.5);
        for offset in [1e-15, 1e-12, 1e-9, 1e-6, 1e-3, 0.1] {
            for sign in [-1.0, 1.0] {
                let z_prime = midpoint + sign * offset;
                let restored = ramp.undo_z(z_prime);
                assert_eq!((restored - 1.5).signum(), sign);
                assert!((ramp.forward_z(restored) - z_prime).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn detachment_factors_and_intervals_meet_at_both_contacts() {
        use IntervalValidity::*;

        let ramp = DetachmentRamp::new(-2.0, 4.0, -2.5).unwrap();
        for (z, factor) in [
            (-3.0, 0.0),
            (-2.0, 0.0),
            (-1.0, 0.15625),
            (0.0, 0.5),
            (1.0, 0.84375),
            (2.0, 1.0),
            (3.0, 1.0),
        ] {
            assert_eq!(ramp.amplitude_factor(z), factor);
        }
        for (bottom, top, validity) in [
            (-4.0, -3.0, BelowDetachmentUnmodified),
            (-4.0, -2.0, BelowDetachmentUnmodified),
            (-2.0, -2.0, BelowDetachmentUnmodified),
            (-3.0, -1.0, InsideRampNeedsRefinement),
            (-2.0, 2.0, InsideRampNeedsRefinement),
            (-1.0, 1.0, InsideRampNeedsRefinement),
            (1.0, 3.0, InsideRampNeedsRefinement),
            (-3.0, 3.0, InsideRampNeedsRefinement),
            (2.0, 2.0, AboveDetachmentFullAmplitude),
            (2.0, 4.0, AboveDetachmentFullAmplitude),
            (3.0, 4.0, AboveDetachmentFullAmplitude),
        ] {
            assert_eq!(ramp.classify_z_interval(bottom, top), validity);
        }
    }

    #[test]
    fn unconformity_claims_young_cover_before_the_older_detachment_fold_is_undone() {
        let fold = Fold::new(
            [0.0; 3],
            90.0,
            90.0,
            0.0,
            4.0,
            2.5,
            0.0,
            false,
            Profile::Sine,
        );
        let window = Window::new([1.0, 0.0], 0.0, 4.0, 2.0);
        let ramp_at = |p: V3| {
            let [x, y, _] = p;
            let dz = window.weight(p) * fold.displacement(x, y);
            DetachmentRamp::new(0.0, 6.0, dz).unwrap()
        };

        let mut younger = History::new(Stratigraphy::new(&[4.0]));
        let cover = younger.push_unconformity(
            Unconformity::new([0.0, 0.0, 10.0], 0.0, 0.0),
            Stratigraphy::single(),
        );
        let restore = |p| {
            let mut restored = younger.restore(p);
            if restored.stopped_at.is_none() {
                restored.point[2] = ramp_at(restored.point).undo_z(restored.point[2]);
            }
            (restored.point, younger.rock_of(&restored))
        };

        let basement = [1.0, 0.0, -1.0];
        assert_eq!(
            restore(basement),
            (basement, Rock::Layer { event: 0, layer: 0 })
        );
        let pre_cut = [1.0, 0.0, 3.5];
        let (mut folded, rock) = restore([
            pre_cut[0],
            pre_cut[1],
            ramp_at(pre_cut).forward_z(pre_cut[2]),
        ]);
        assert!((folded[2] - pre_cut[2]).abs() < 1e-12);
        folded[2] = ramp_at(folded).forward_z(folded[2]);
        assert!(folded[2] > 4.0);
        assert_eq!(rock, Rock::Layer { event: 0, layer: 0 });

        let young = [1.0, 0.0, 10.5];
        assert!(ramp_at(young).undo_z(young[2]) < 10.0);
        assert_eq!(
            restore(young),
            (
                young,
                Rock::Layer {
                    event: cover,
                    layer: 0
                }
            )
        );
    }

    #[test]
    fn the_bump_is_smooth_and_compact() {
        assert_eq!(bump(0.0), 1.0);
        assert_eq!(bump(1.0), 0.0);
        assert_eq!(bump(-1.0), 0.0);
        assert_eq!(bump(7.0), 0.0);
        assert!(bump(0.999) < 1e-5);
        // Monotone on each side.
        let mut last = 1.0;
        for k in 1..=100 {
            let v = bump(f64::from(k) / 100.0);
            assert!(v <= last);
            assert_eq!(v, bump(-f64::from(k) / 100.0));
            last = v;
        }
    }

    #[test]
    fn a_window_follows_its_azimuth() {
        // Long axis north-east.
        let w = Window::new([100.0, 50.0], 45.0, 400.0, 100.0);
        let s = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(w.weight([100.0, 50.0, 9.0]), 1.0);
        assert!(w.weight([100.0 + 300.0 * s, 50.0 + 300.0 * s, 0.0]) > 0.0);
        assert_eq!(w.weight([100.0 + 400.0 * s, 50.0 + 400.0 * s, 0.0]), 0.0);
        assert_eq!(w.weight([100.0 + 150.0 * s, 50.0 - 150.0 * s, 0.0]), 0.0);
        assert!(w.weight([100.0 + 50.0 * s, 50.0 - 50.0 * s, 0.0]) > 0.0);
        // Height never matters.
        assert_eq!(
            w.weight([130.0, 60.0, -500.0]),
            w.weight([130.0, 60.0, 500.0])
        );
        assert!((w.reach() - 400.0f64.hypot(100.0)).abs() < 1e-12);
    }

    #[test]
    fn a_windowed_fold_is_the_fold_at_its_centre_and_nothing_outside() {
        let fold = Fold::new(
            [0.0; 3],
            90.0,
            90.0,
            0.0,
            200.0,
            30.0,
            0.0,
            false,
            Profile::Sine,
        );
        // Axis north-south, window 3 wavelengths wide and 1,000 long, centred on a crest.
        let window = Window::new([50.0, 0.0], 0.0, 500.0, 300.0);
        let e = Windowed::new(Event::Fold(fold.clone()), window);
        let mut seq = Sequence::new();
        let p = [50.0, 0.0, 10.0];
        let (Step::Moved(a), Step::Moved(b)) = (e.undo(p, 1, false, &mut seq), fold.undo(p)) else {
            unreachable!()
        };
        assert_eq!(a, b);
        assert!(
            (a[2] - (10.0 - 30.0)).abs() < 1e-9,
            "a crest: restored 30 lower"
        );
        // Outside: untouched, exactly.
        for q in [
            [400.0, 0.0, 10.0],
            [50.0, 600.0, 10.0],
            [-260.0, -10.0, 3.0],
        ] {
            assert_eq!(e.undo(q, 1, false, &mut seq), Step::Moved(q));
        }
        // Inside: purely vertical, between nothing and the whole fold.
        let q = [90.0, 250.0, 0.0];
        let (Step::Moved(a), Step::Moved(b)) = (e.undo(q, 1, false, &mut seq), fold.undo(q)) else {
            unreachable!()
        };
        assert!(a[0] == q[0] && a[1] == q[1]);
        assert!(a[2].abs() < b[2].abs() && a[2] * b[2] > 0.0);
    }

    #[test]
    fn a_windowed_fault_dies_out_at_its_tips_and_behind_its_trace() {
        // Striking north, dipping 60° east, normal, 20 of slip at the centre.
        let fault = Fault::translation([0.0; 3], 90.0, 60.0, 90.0, 20.0, Movement::HangingWall);
        // Trace 600 long; the slip reaches 250 into the hanging wall.
        let window = Window::new([0.0, 0.0], 0.0, 300.0, 250.0);
        assert_eq!(window.across, [1.0, -0.0]);
        let e = Windowed::new(Event::Fault(fault), window);
        let moved = |p: [f64; 3]| {
            let mut seq = Sequence::new();
            match e.undo(p, 1, false, &mut seq) {
                Step::Moved(q) => ((q[0] - p[0]).hypot(q[2] - p[2]), seq.get(1)),
                Step::Stop => unreachable!(),
            }
        };
        // Hanging wall at the trace's middle: the whole slip.
        let (d, code) = moved([1.0, 0.0, 0.0]);
        assert!(
            (d - 20.0 * bump(1.0 / 250.0)).abs() < 1e-9 && code == 2,
            "{d}"
        );
        // Foot wall: nothing, whatever the weight.
        assert_eq!(moved([-50.0, 0.0, -10.0]), (0.0, 0));
        // Hanging wall above the plane but west of the trace (high up): it moves too.
        let (d, code) = moved([-10.0, 0.0, 100.0]);
        assert!((d - 20.0 * bump(10.0 / 250.0)).abs() < 1e-9 && code == 2);
        // Towards a tip: less. Past it: none.
        let (d, _) = moved([1.0, 200.0, 0.0]);
        assert!(d > 1.0 && d < 10.0, "{d}");
        assert_eq!(moved([1.0, 300.0, 0.0]).0, 0.0);
        // Behind the trace: less, then none (the block is tilted, not dropped whole).
        let (near, _) = moved([50.0, 0.0, 0.0]);
        let (far, _) = moved([200.0, 0.0, 0.0]);
        assert!(near > far && far > 0.0);
        assert_eq!(moved([250.0, 0.0, 0.0]).0, 0.0);
    }
}
