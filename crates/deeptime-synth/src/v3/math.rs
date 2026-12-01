// SPDX-License-Identifier: MPL-2.0
//! Cross-platform bit-exact pure-Rust math for the synthesis path (Decision D-07).
//!
//! Every function here is built only from IEEE 754 operations that are correctly rounded on
//! every conforming platform (`+ - * /`, `sqrt`, `floor`, `round`, comparisons) evaluated in a
//! fixed order. Rust never contracts `a * b + c` into an FMA on its own, and nothing here calls
//! the platform `libm` (`sin`, `cos`, `tan`, `atan`, `exp`, ...), so the server chunk compiler
//! and the client Planetarium produce the same bits on x86_64, aarch64, and wasm.
//!
//! The trigonometric kernels are the classic fdlibm minimax polynomials (public domain, Sun
//! Microsystems 1993) with Cody-Waite argument reduction. Arguments are restricted to
//! `|x| <= TRIG_ARG_LIMIT`; beyond it the three-part reduction would lose bits, so the
//! functions return NaN there instead of a silently inaccurate value.

// The fdlibm coefficients below are the published decimal expansions; each parses to exactly the
// intended double, so the extra digits are documentation, not lost precision.
#![allow(clippy::excessive_precision)]

use std::f64::consts::{FRAC_2_PI, FRAC_PI_2, FRAC_PI_4, PI};

/// Largest argument magnitude accepted by [`sin`], [`cos`], and [`tan`] (just below `2^20 * pi/2`).
pub const TRIG_ARG_LIMIT: f64 = 1_647_099.0;

// Cody-Waite split of pi/2: PIO2_1 has 33 significant bits, so `n * PIO2_1` is exact for
// `|n| < 2^20`.
const PIO2_1: f64 = 1.570_796_326_734_125_614_17e0;
const PIO2_2: f64 = 6.077_100_506_303_965_976_6e-11;
const PIO2_3: f64 = 2.022_266_248_711_166_455_8e-21;

const S1: f64 = -1.666_666_666_666_663_243_48e-1;
const S2: f64 = 8.333_333_333_322_489_461_24e-3;
const S3: f64 = -1.984_126_982_985_794_931_34e-4;
const S4: f64 = 2.755_731_370_707_006_767_89e-6;
const S5: f64 = -2.505_076_025_340_686_341_95e-8;
const S6: f64 = 1.589_690_995_211_550_102_21e-10;

const C1: f64 = 4.166_666_666_666_660_190_37e-2;
const C2: f64 = -1.388_888_888_887_410_957_49e-3;
const C3: f64 = 2.480_158_728_947_672_941_78e-5;
const C4: f64 = -2.755_731_435_139_066_330_35e-7;
const C5: f64 = 2.087_572_321_298_174_827_9e-9;
const C6: f64 = -1.135_964_755_778_819_482_65e-11;

const ATAN_HI: [f64; 4] = [
    4.636_476_090_008_060_935_15e-1,
    FRAC_PI_4,
    9.827_937_232_473_290_540_82e-1,
    FRAC_PI_2,
];
const ATAN_LO: [f64; 4] = [
    2.269_877_745_296_168_709_24e-17,
    3.061_616_997_868_383_017_93e-17,
    1.390_331_103_123_099_845_16e-17,
    6.123_233_995_736_766_035_87e-17,
];
const AT: [f64; 11] = [
    3.333_333_333_333_293_180_27e-1,
    -1.999_999_999_987_648_324_76e-1,
    1.428_571_427_250_346_637_11e-1,
    -1.111_111_040_546_235_578_8e-1,
    9.090_887_133_436_506_561_96e-2,
    -7.691_876_205_044_829_994_95e-2,
    6.661_073_137_387_531_206_69e-2,
    -5.833_570_133_790_573_486_45e-2,
    4.976_877_994_615_932_360_17e-2,
    -3.653_157_274_421_691_552_7e-2,
    1.628_582_011_536_578_236_23e-2,
];
const PI_LO: f64 = 1.224_646_799_147_353_177_2e-16;

/// fdlibm `__kernel_sin` on `[-pi/4, pi/4]`.
#[inline]
fn k_sin(x: f64) -> f64 {
    let z = x * x;
    let r = S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)));
    x + x * z * (S1 + z * r)
}

/// fdlibm `__kernel_cos` on `[-pi/4, pi/4]`.
#[inline]
fn k_cos(x: f64) -> f64 {
    let z = x * x;
    let r = z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))));
    let hz = 0.5 * z;
    let w = 1.0 - hz;
    w + (((1.0 - w) - hz) + z * r)
}

/// Reduces `x` to `r in [-pi/4, pi/4]` with `x = n * pi/2 + r`; returns `(n mod 4, r)`.
#[inline]
fn reduce(x: f64) -> Option<(u8, f64)> {
    if !x.is_finite() || x.abs() > TRIG_ARG_LIMIT {
        return None;
    }
    if x.abs() <= FRAC_PI_4 {
        return Some((0, x));
    }
    let n = (x * FRAC_2_PI).round();
    let r = ((x - n * PIO2_1) - n * PIO2_2) - n * PIO2_3;
    Some(((n as i64).rem_euclid(4) as u8, r))
}

/// Bit-exact sine (`|x| <= TRIG_ARG_LIMIT`, otherwise NaN).
pub fn sin(x: f64) -> f64 {
    match reduce(x) {
        None => f64::NAN,
        Some((0, r)) => k_sin(r),
        Some((1, r)) => k_cos(r),
        Some((2, r)) => -k_sin(r),
        Some((_, r)) => -k_cos(r),
    }
}

/// Bit-exact cosine (`|x| <= TRIG_ARG_LIMIT`, otherwise NaN).
pub fn cos(x: f64) -> f64 {
    match reduce(x) {
        None => f64::NAN,
        Some((0, r)) => k_cos(r),
        Some((1, r)) => -k_sin(r),
        Some((2, r)) => -k_cos(r),
        Some((_, r)) => k_sin(r),
    }
}

/// Bit-exact `(sin x, cos x)` sharing one argument reduction.
pub fn sin_cos(x: f64) -> (f64, f64) {
    match reduce(x) {
        None => (f64::NAN, f64::NAN),
        Some((q, r)) => {
            let (s, c) = (k_sin(r), k_cos(r));
            match q {
                0 => (s, c),
                1 => (c, -s),
                2 => (-s, -c),
                _ => (-c, s),
            }
        }
    }
}

/// Bit-exact tangent (`|x| <= TRIG_ARG_LIMIT`, otherwise NaN).
pub fn tan(x: f64) -> f64 {
    let (s, c) = sin_cos(x);
    s / c
}

/// Bit-exact arctangent (fdlibm `s_atan`), result in `[-pi/2, pi/2]`.
pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let neg = x < 0.0;
    let ax = x.abs();
    if ax >= 7.378_697_629_483_821e19 {
        let r = ATAN_HI[3] + ATAN_LO[3];
        return if neg { -r } else { r };
    }
    let (id, t) = if ax < 0.4375 {
        if ax < 7.450_580_596_923_828e-9 {
            return x;
        }
        (None, x)
    } else if ax < 1.1875 {
        if ax < 0.6875 {
            (Some(0), (2.0 * ax - 1.0) / (2.0 + ax))
        } else {
            (Some(1), (ax - 1.0) / (ax + 1.0))
        }
    } else if ax < 2.4375 {
        (Some(2), (ax - 1.5) / (1.0 + 1.5 * ax))
    } else {
        (Some(3), -1.0 / ax)
    };
    let z = t * t;
    let w = z * z;
    let s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
    let s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
    match id {
        None => t - t * (s1 + s2),
        Some(i) => {
            let r = ATAN_HI[i] - ((t * (s1 + s2) - ATAN_LO[i]) - t);
            if neg { -r } else { r }
        }
    }
}

/// Bit-exact two-argument arctangent in `(-pi, pi]`.
pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if y == 0.0 {
        return if x.is_sign_negative() {
            if y.is_sign_negative() { -PI } else { PI }
        } else {
            y
        };
    }
    if x == 0.0 {
        return if y > 0.0 { FRAC_PI_2 } else { -FRAC_PI_2 };
    }
    let z = atan((y / x).abs());
    if x > 0.0 {
        if y > 0.0 { z } else { -z }
    } else {
        let r = PI - (z - PI_LO);
        if y > 0.0 { r } else { -r }
    }
}

/// Bit-exact arcsine for `x in [-1, 1]` (NaN outside).
pub fn asin(x: f64) -> f64 {
    if !(-1.0..=1.0).contains(&x) {
        return f64::NAN;
    }
    atan2(x, ((1.0 - x) * (1.0 + x)).sqrt())
}

/// Bit-exact arccosine for `x in [-1, 1]` (NaN outside).
pub fn acos(x: f64) -> f64 {
    if !(-1.0..=1.0).contains(&x) {
        return f64::NAN;
    }
    atan2(((1.0 - x) * (1.0 + x)).sqrt(), x)
}

// ---------------------------------------------------------------------------------------------
// Small vector helpers (fixed evaluation order, no FMA)
// ---------------------------------------------------------------------------------------------

#[inline]
pub fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
pub fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Normalizes `a`; the caller guarantees `a != 0`.
#[inline]
pub fn unit3(a: [f64; 3]) -> [f64; 3] {
    scale3(a, 1.0 / norm3(a))
}

/// Great-circle angle between two unit vectors (stable for tiny and near-antipodal angles).
#[inline]
pub fn angle_between(a: [f64; 3], b: [f64; 3]) -> f64 {
    atan2(norm3(cross3(a, b)), dot3(a, b))
}

/// Row-major 3x3 rotation matrix of the unit quaternion `[x, y, z, w]`.
pub fn quat_to_matrix(q: [f64; 4]) -> [[f64; 3]; 3] {
    let [x, y, z, w] = q;
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

#[inline]
pub fn mat_vec(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [dot3(m[0], v), dot3(m[1], v), dot3(m[2], v)]
}

/// `m^T v` (the inverse rotation for an orthonormal `m`).
#[inline]
pub fn mat_t_vec(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

// ---------------------------------------------------------------------------------------------
// Deterministic hashing and lattice value noise
// ---------------------------------------------------------------------------------------------

/// SplitMix64 finalizer (Steele, Lea & Flood 2014).
#[inline]
pub fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Keyed hash of an integer lattice point.
#[inline]
pub fn lattice_hash(seed: u64, ix: i64, iy: i64, iz: i64) -> u64 {
    let mut h = splitmix64(seed ^ 0xD6E8_FEB8_6659_FD93);
    h = splitmix64(h ^ ix as u64);
    h = splitmix64(h ^ (iy as u64).rotate_left(21));
    splitmix64(h ^ (iz as u64).rotate_left(42))
}

/// Maps a hash to a lattice value in `[-1, 1]` (53-bit exact).
#[inline]
fn hash_to_signed_unit(h: u64) -> f64 {
    (h >> 11) as f64 * (2.0 / 9_007_199_254_740_992.0) - 1.0
}

#[inline]
fn quintic_fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Bit-exact 3D lattice value noise in `[-1, 1]` with C2 quintic interpolation.
pub fn value_noise3(seed: u64, p: [f64; 3]) -> f64 {
    let fx = p[0].floor();
    let fy = p[1].floor();
    let fz = p[2].floor();
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let tx = quintic_fade(p[0] - fx);
    let ty = quintic_fade(p[1] - fy);
    let tz = quintic_fade(p[2] - fz);
    let v = |dx: i64, dy: i64, dz: i64| {
        hash_to_signed_unit(lattice_hash(seed, ix + dx, iy + dy, iz + dz))
    };
    let x00 = lerp(v(0, 0, 0), v(1, 0, 0), tx);
    let x10 = lerp(v(0, 1, 0), v(1, 1, 0), tx);
    let x01 = lerp(v(0, 0, 1), v(1, 0, 1), tx);
    let x11 = lerp(v(0, 1, 1), v(1, 1, 1), tx);
    let y0 = lerp(x00, x10, ty);
    let y1 = lerp(x01, x11, ty);
    lerp(y0, y1, tz).clamp(-1.0, 1.0)
}

/// Normalized fractal sum of [`value_noise3`] octaves (lacunarity 2, gain 0.5), in `[-1, 1]`.
pub fn fbm3(seed: u64, p: [f64; 3], octaves: u32) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = 1.0;
    for o in 0..octaves.max(1) {
        let s = splitmix64(seed.wrapping_add(o as u64));
        sum += amp * value_noise3(s, scale3(p, freq));
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    (sum / norm).clamp(-1.0, 1.0)
}

/// Integer floor division (`i64`, exact for every input).
#[inline]
pub fn floor_div(a: i64, b: i64) -> i64 {
    a.div_euclid(b)
}

// ---------------------------------------------------------------------------------------------
// Logarithm, exponential and power (fdlibm `e_log.c` / `e_exp.c`, public domain, Sun 1993)
// ---------------------------------------------------------------------------------------------

const LN2_HI: f64 = 6.931_471_803_691_238_164_90e-1;
const LN2_LO: f64 = 1.908_214_929_270_587_700_02e-10;
const INV_LN2: f64 = std::f64::consts::LOG2_E;
const LG1: f64 = 6.666_666_666_666_735_130e-1;
const LG2: f64 = 3.999_999_999_940_941_908e-1;
const LG3: f64 = 2.857_142_874_366_239_149e-1;
const LG4: f64 = 2.222_219_843_214_978_396e-1;
const LG5: f64 = 1.818_357_216_161_805_012e-1;
const LG6: f64 = 1.531_383_769_920_937_332e-1;
const LG7: f64 = 1.479_819_860_511_658_591e-1;
const EP1: f64 = 1.666_666_666_666_660_190_37e-1;
const EP2: f64 = -2.777_777_777_701_559_338_42e-3;
const EP3: f64 = 6.613_756_321_437_934_361_17e-5;
const EP4: f64 = -1.653_390_220_546_525_153_90e-6;
const EP5: f64 = 4.138_136_797_057_238_460_39e-8;

/// Natural logarithm built only from correctly rounded IEEE operations (fdlibm `__ieee754_log`).
/// `ln(0) = -inf`, negative arguments and NaN give NaN, `ln(inf) = inf`.
pub fn ln(x: f64) -> f64 {
    let mut bits = x.to_bits();
    let mut hx = (bits >> 32) as u32;
    let mut k: i32 = 0;
    let mut x = x;
    if hx < 0x0010_0000 || hx >> 31 != 0 {
        if bits << 1 == 0 {
            return f64::NEG_INFINITY;
        }
        if hx >> 31 != 0 {
            return f64::NAN;
        }
        // Subnormal: scale up by 2^54.
        k -= 54;
        x *= 18_014_398_509_481_984.0;
        bits = x.to_bits();
        hx = (bits >> 32) as u32;
    } else if hx >= 0x7ff0_0000 {
        return x;
    } else if hx == 0x3ff0_0000 && bits << 32 == 0 {
        return 0.0;
    }
    // Reduce x into [sqrt(2)/2, sqrt(2)].
    hx = hx.wrapping_add(0x3ff0_0000 - 0x3fe6_a09e);
    k += (hx >> 20) as i32 - 0x3ff;
    hx = (hx & 0x000f_ffff) + 0x3fe6_a09e;
    let x = f64::from_bits((u64::from(hx) << 32) | (bits & 0xffff_ffff));
    let f = x - 1.0;
    let hfsq = 0.5 * f * f;
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    let r = t2 + t1;
    let dk = f64::from(k);
    s * (hfsq + r) + dk * LN2_LO - hfsq + f + dk * LN2_HI
}

/// `y * 2^k` by exact power-of-two multiplications.
fn scalbn(mut y: f64, mut k: i32) -> f64 {
    let pow2 = |e: i32| f64::from_bits(((0x3ff + e) as u64) << 52);
    while k > 1023 {
        y *= pow2(1023);
        k -= 1023;
    }
    while k < -1022 {
        // Two steps keep intermediate results normal as long as possible.
        y *= pow2(-1022);
        k += 1022;
    }
    y * pow2(k)
}

/// Exponential built only from correctly rounded IEEE operations (fdlibm `__ieee754_exp`).
pub fn exp(x: f64) -> f64 {
    let hx_full = (x.to_bits() >> 32) as u32;
    let sign = (hx_full >> 31) as i32;
    let hx = hx_full & 0x7fff_ffff;
    if hx >= 0x4086_232b {
        if x.is_nan() {
            return x;
        }
        if x > 709.782_712_893_383_973_096 {
            return f64::INFINITY;
        }
        if x < -745.133_219_101_941_108_42 {
            return 0.0;
        }
    }
    let (hi, lo, k);
    let mut x = x;
    if hx > 0x3fd6_2e42 {
        k = if hx >= 0x3ff0_a2b2 {
            (INV_LN2 * x + if sign == 0 { 0.5 } else { -0.5 }) as i32
        } else {
            1 - sign - sign
        };
        hi = x - f64::from(k) * LN2_HI;
        lo = f64::from(k) * LN2_LO;
        x = hi - lo;
    } else if hx > 0x3e30_0000 {
        k = 0;
        hi = x;
        lo = 0.0;
    } else {
        return 1.0 + x;
    }
    let xx = x * x;
    let c = x - xx * (EP1 + xx * (EP2 + xx * (EP3 + xx * (EP4 + xx * EP5))));
    let y = 1.0 + (x * c / (2.0 - c) - lo + hi);
    if k == 0 { y } else { scalbn(y, k) }
}

/// `x^y` for `x > 0` as `exp(y ln x)`; `0^y = 0` for `y > 0`. Negative `x` gives NaN.
pub fn powf(x: f64, y: f64) -> f64 {
    if x == 0.0 && y > 0.0 {
        return 0.0;
    }
    exp(y * ln(x))
}

/// Base-10 logarithm (`ln(x) / ln(10)`).
pub fn log10(x: f64) -> f64 {
    ln(x) * std::f64::consts::LOG10_E
}

/// Hermite smoothstep from `e0` to `e1` (rising or falling), clamped to `[0, 1]`.
#[inline]
pub fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Ridged multifractal of [`value_noise3`] octaves in `[0, 1]` (Musgrave 1994): each octave's
/// ridge `(1 - |n|)^2` is weighted by the previous octave's ridge, so ridgelines stay sharp and
/// valleys stay smooth. `sharpness >= 1` raises each ridge to a higher power (glacial horns).
pub fn ridged3(seed: u64, p: [f64; 3], octaves: u32, sharpness: f64) -> f64 {
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut weight = 1.0;
    for o in 0..octaves.max(1) {
        let s = splitmix64(seed.wrapping_add(0x51D6_E000 + o as u64));
        let n = value_noise3(s, scale3(p, freq));
        let r = 1.0 - n.abs();
        let mut ridge = r * r;
        if sharpness > 1.0 {
            // Blend toward the fourth power for knife-edge aretes.
            let t = (sharpness - 1.0).min(1.0);
            ridge += (ridge * ridge - ridge) * t;
        }
        let v = ridge * weight;
        sum += amp * v;
        norm += amp;
        weight = (ridge * 1.6).clamp(0.0, 1.0);
        amp *= 0.5;
        freq *= 2.0;
    }
    (sum / norm).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<f64> {
        let mut v = Vec::new();
        let mut s = 0x1234_5678u64;
        for _ in 0..4000 {
            s = splitmix64(s);
            v.push(((s >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 80.0);
        }
        v.extend([0.0, -0.0, FRAC_PI_4, FRAC_PI_2, PI, -PI, 1e-9, 3.0e5]);
        v
    }

    #[test]
    fn sin_cos_pythagorean_identity_and_reference_accuracy() {
        for x in samples() {
            let (s, c) = sin_cos(x);
            assert_eq!(s.to_bits(), sin(x).to_bits());
            assert_eq!(c.to_bits(), cos(x).to_bits());
            assert!((s * s + c * c - 1.0).abs() < 1e-12, "x={x}");
            // Reference comparison only (tests may use the platform libm).
            assert!((s - x.sin()).abs() < 1e-12, "sin x={x}");
            assert!((c - x.cos()).abs() < 1e-12, "cos x={x}");
            if c.abs() > 1e-3 {
                assert!((tan(x) - x.tan()).abs() < 1e-12 * (1.0 + x.tan().abs()).powi(2));
            }
        }
        assert_eq!(sin(0.0), 0.0);
        assert!((sin(PI / 6.0) - 0.5).abs() < 1e-15);
        assert!((cos(PI / 3.0) - 0.5).abs() < 1e-15);
        assert!(sin(TRIG_ARG_LIMIT * 2.0).is_nan());
        assert!(cos(f64::INFINITY).is_nan());
    }

    #[test]
    fn atan2_quadrants_and_inverse_identities() {
        assert!((atan2(1.0, 1.0) - FRAC_PI_4).abs() < 1e-15);
        assert!((atan2(1.0, -1.0) - 3.0 * FRAC_PI_4).abs() < 1e-15);
        assert!((atan2(-1.0, -1.0) + 3.0 * FRAC_PI_4).abs() < 1e-15);
        assert!((atan2(-1.0, 1.0) + FRAC_PI_4).abs() < 1e-15);
        assert_eq!(atan2(0.0, -1.0), PI);
        assert_eq!(atan2(-0.0, -1.0), -PI);
        assert_eq!(atan2(2.0, 0.0), FRAC_PI_2);
        for x in samples() {
            let a = x / 7.0;
            if a.abs() < FRAC_PI_2 - 1e-3 {
                assert!((atan(tan(a)) - a).abs() < 1e-12, "a={a}");
            }
            assert!((atan(x) - x.atan()).abs() < 1e-12);
            let y = x * 0.37 - 1.0;
            assert!((atan2(y, x) - y.atan2(x)).abs() < 1e-12, "y={y} x={x}");
            let u = (x / 40.0).clamp(-1.0, 1.0);
            assert!((sin(asin(u)) - u).abs() < 1e-12);
            assert!((cos(acos(u)) - u).abs() < 1e-12);
            assert!((asin(u) - u.asin()).abs() < 1e-12);
        }
        assert!(asin(1.5).is_nan());
    }

    #[test]
    fn noise_is_bounded_and_bit_exact_repeatable() {
        let mut checksum = 0u64;
        for i in 0..2000 {
            let p = [
                i as f64 * 0.137,
                -(i as f64) * 0.071,
                3.5 + i as f64 * 0.013,
            ];
            let a = value_noise3(42, p);
            let b = value_noise3(42, p);
            assert_eq!(a.to_bits(), b.to_bits());
            assert!((-1.0..=1.0).contains(&a));
            let f = fbm3(7, p, 4);
            assert!((-1.0..=1.0).contains(&f));
            checksum = checksum
                .wrapping_mul(31)
                .wrapping_add(a.to_bits() ^ f.to_bits());
        }
        // Lattice corners reproduce the hashed value exactly (fade(0) = 0).
        let h = hash_to_signed_unit(lattice_hash(9, 3, -4, 5));
        assert_eq!(value_noise3(9, [3.0, -4.0, 5.0]).to_bits(), h.to_bits());
        assert_ne!(checksum, 0);
        assert_ne!(
            value_noise3(1, [0.5, 0.5, 0.5]),
            value_noise3(2, [0.5, 0.5, 0.5])
        );
    }

    #[test]
    fn ln_exp_pow_match_the_platform_reference() {
        let mut s = 0xA11CE_u64;
        for _ in 0..20_000 {
            s = splitmix64(s);
            let u = (s >> 11) as f64 / (1u64 << 53) as f64;
            // Logarithmically spread positive arguments from 1e-300 to 1e300.
            let x = 10f64.powf(-300.0 + 600.0 * u);
            let l = ln(x);
            // Reference comparison only (tests may use the platform libm).
            assert!(
                (l - x.ln()).abs() <= 4.5e-16 * x.ln().abs().max(1.0),
                "ln {x}"
            );
            let y = (u - 0.5) * 1_400.0;
            let e = exp(y);
            let r = y.exp();
            assert!((e - r).abs() <= 4e-16 * r + 1e-321, "exp {y}: {e} vs {r}");
            let b = 0.5 + 9.5 * u;
            assert!((powf(b, 0.4) - b.powf(0.4)).abs() <= 1e-15 * b.powf(0.4));
        }
        assert_eq!(ln(1.0), 0.0);
        assert_eq!(exp(0.0), 1.0);
        assert!(ln(-1.0).is_nan());
        assert_eq!(ln(0.0), f64::NEG_INFINITY);
        assert_eq!(exp(1_000.0), f64::INFINITY);
        assert_eq!(exp(-1_000.0), 0.0);
        assert_eq!(powf(0.0, 0.3), 0.0);
        assert!((log10(1_000.0) - 3.0).abs() < 1e-15);
        assert!((ln(5e-324) - 5e-324f64.ln()).abs() < 1e-12);
        for p in [[0.3, 1.7, -2.2], [10.5, -3.25, 0.125]] {
            let r = ridged3(5, p, 4, 1.5);
            assert!((0.0..=1.0).contains(&r));
            assert_eq!(r.to_bits(), ridged3(5, p, 4, 1.5).to_bits());
        }
    }

    #[test]
    fn quaternion_matrix_is_orthonormal() {
        let h = (0.5f64).sqrt();
        let m = quat_to_matrix([h, 0.0, 0.0, h]);
        let v = mat_vec(&m, [0.0, 1.0, 0.0]);
        assert!((v[2] - 1.0).abs() < 1e-15);
        let back = mat_t_vec(&m, v);
        assert!((back[1] - 1.0).abs() < 1e-15);
    }
}
