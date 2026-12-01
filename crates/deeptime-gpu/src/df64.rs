// SPDX-License-Identifier: MPL-2.0
//! Host mirror of the WGSL double-float prelude (`shaders/df64.wgsl`).
//!
//! A [`Df64`] is the unevaluated sum `hi + lo` of two `f32`, about 48 significand bits. Every
//! operation here repeats the WGSL source operation for operation in strict IEEE `f32` (Rust
//! never contracts or reassociates floating point), so the host reference solver in the tests
//! reproduces what a conforming adapter computes. The WGSL `guard` optimization barrier is an
//! integer XOR with zero, the bitwise identity, so it has no host counterpart.

/// Double-float value `hi + lo` with `|lo| <= ulp(hi) / 2`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Df64 {
    pub hi: f32,
    pub lo: f32,
}

/// Knuth two_sum: `s + e == a + b` exactly.
#[inline]
pub fn two_sum(a: f32, b: f32) -> (f32, f32) {
    let s = a + b;
    let bb = s - a;
    let e = (a - (s - bb)) + (b - bb);
    (s, e)
}

/// Fast two_sum, requires `|a| >= |b|`.
#[inline]
pub fn quick_two_sum(a: f32, b: f32) -> (f32, f32) {
    let s = a + b;
    let e = b - (s - a);
    (s, e)
}

/// Dekker split into two 12-bit halves (`4097 = 2^12 + 1`).
#[inline]
pub fn split(a: f32) -> (f32, f32) {
    let t = 4097.0 * a;
    let hi = t - (t - a);
    (hi, a - hi)
}

/// Dekker two_prod: `p + e == a * b` exactly (barring overflow).
#[inline]
pub fn two_prod(a: f32, b: f32) -> (f32, f32) {
    let p = a * b;
    let (ah, al) = split(a);
    let (bh, bl) = split(b);
    let e = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
    (p, e)
}

impl Df64 {
    pub const ZERO: Self = Self { hi: 0.0, lo: 0.0 };

    /// Nearest double-float to `v` (hi is `v` rounded to f32, lo the rounded remainder).
    #[inline]
    pub fn from_f64(v: f64) -> Self {
        let hi = v as f32;
        let lo = (v - f64::from(hi)) as f32;
        Self { hi, lo }
    }

    #[inline]
    pub fn to_f64(self) -> f64 {
        f64::from(self.hi) + f64::from(self.lo)
    }

    #[inline]
    pub fn from_pair(v: [f32; 2]) -> Self {
        Self { hi: v[0], lo: v[1] }
    }

    #[inline]
    pub fn to_pair(self) -> [f32; 2] {
        [self.hi, self.lo]
    }

    /// Mirrors WGSL `r_add` (accurate double-double addition).
    #[inline]
    #[allow(clippy::should_implement_trait)] // Named after the WGSL function it mirrors.
    pub fn add(self, b: Self) -> Self {
        let (s, se) = two_sum(self.hi, b.hi);
        let (t, te) = two_sum(self.lo, b.lo);
        let (u, ue) = quick_two_sum(s, se + t);
        let (hi, lo) = quick_two_sum(u, ue + te);
        Self { hi, lo }
    }

    /// Mirrors WGSL `r_neg`.
    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn neg(self) -> Self {
        Self {
            hi: -self.hi,
            lo: -self.lo,
        }
    }

    /// Mirrors WGSL `r_mul`.
    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn mul(self, b: Self) -> Self {
        let (p, pe) = two_prod(self.hi, b.hi);
        let e = pe + (self.hi * b.lo + self.lo * b.hi);
        let (hi, lo) = quick_two_sum(p, e);
        Self { hi, lo }
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.hi.is_finite() && self.lo.is_finite()
    }
}
