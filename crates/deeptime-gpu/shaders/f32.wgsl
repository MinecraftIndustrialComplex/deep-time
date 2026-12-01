// SPDX-License-Identifier: MPL-2.0
// Plain f32 prelude for the explicit `GpuPrecisionMode::F32Fast` mode. Same interface as
// `df64.wgsl`; uniform scalars arrive as (hi, lo) pairs and only `hi` is used.

alias Real = f32;

fn r_zero() -> Real {
    return 0.0;
}

fn r_add(a: Real, b: Real) -> Real {
    return a + b;
}

fn r_neg(a: Real) -> Real {
    return -a;
}

fn r_mul(a: Real, b: Real) -> Real {
    return a * b;
}

fn r_from_pair(v: vec2<f32>) -> Real {
    return v.x;
}

fn r_to_pair(a: Real) -> vec2<f32> {
    return vec2<f32>(a, 0.0);
}
