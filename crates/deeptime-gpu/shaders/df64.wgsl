// SPDX-License-Identifier: MPL-2.0
// Double-float (`df64`) prelude: a value is the unevaluated sum `hi + lo` of two f32 with
// |lo| <= ulp(hi) / 2, giving about 48 significand bits on every WebGPU adapter without
// `SHADER_F64`. Error-free transforms after Knuth (two_sum), Dekker (split, two_prod) and
// the accurate double-double addition of Hida, Li and Bailey (QD library).
//
// `src/df64.rs` mirrors every function here operation for operation; the host reference
// tests depend on the two staying in lockstep.
//
// Optimization barrier: shader compilers treat WGSL float math as reassociable and apply
// algebraic identities such as `(a + b) - a -> b` and `t - (t - a) -> a`, which silently
// collapses df64 to f32 accuracy (observed on Mesa RADV and lavapipe 26.1, including when the
// barrier was a multiply by a uniform 1.0, which float reassociation and FMA fusion see
// through inside loops). Each intermediate an error-free transform relies on therefore passes
// through `guard`, an integer XOR with a runtime zero mask that the including module supplies
// via `fn df64_mask() -> u32` (read from a uniform the compiler cannot fold). No float rewrite
// crosses an integer operation, and XOR with zero returns the value bit for bit.
// Contraction of the remaining products into fused multiply-adds stays harmless: every product
// of 12-bit halves is exact.

alias Real = vec2<f32>;

fn guard(v: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(v) ^ df64_mask());
}

fn r_zero() -> Real {
    return vec2<f32>(0.0, 0.0);
}

// Knuth two_sum: s + e == a + b exactly.
fn two_sum(a: f32, b: f32) -> vec2<f32> {
    let s = guard(a + b);
    let bb = guard(s - a);
    let e = (a - guard(s - bb)) + (b - bb);
    return vec2<f32>(s, e);
}

// Requires |a| >= |b|.
fn quick_two_sum(a: f32, b: f32) -> vec2<f32> {
    let s = guard(a + b);
    let e = b - guard(s - a);
    return vec2<f32>(s, e);
}

// Dekker split of a 24-bit significand into two 12-bit halves (4097 = 2^12 + 1).
fn split(a: f32) -> vec2<f32> {
    let t = guard(4097.0 * a);
    let hi = guard(t - guard(t - a));
    return vec2<f32>(hi, a - hi);
}

// Dekker two_prod: p + e == a * b exactly. Every partial product of 12-bit halves is exact
// in f32, so an implementation that contracts these into fused multiply-adds is still exact.
fn two_prod(a: f32, b: f32) -> vec2<f32> {
    let p = guard(a * b);
    let sa = split(a);
    let sb = split(b);
    let e = ((sa.x * sb.x - p) + sa.x * sb.y + sa.y * sb.x) + sa.y * sb.y;
    return vec2<f32>(p, e);
}

fn r_add(a: Real, b: Real) -> Real {
    let s = two_sum(a.x, b.x);
    let t = two_sum(a.y, b.y);
    let u = quick_two_sum(s.x, s.y + t.x);
    return quick_two_sum(u.x, u.y + t.y);
}

fn r_neg(a: Real) -> Real {
    return vec2<f32>(-a.x, -a.y);
}

fn r_mul(a: Real, b: Real) -> Real {
    let p = two_prod(a.x, b.x);
    let e = p.y + (a.x * b.y + a.y * b.x);
    return quick_two_sum(p.x, e);
}

fn r_from_pair(v: vec2<f32>) -> Real {
    return v;
}

fn r_to_pair(a: Real) -> vec2<f32> {
    return a;
}
