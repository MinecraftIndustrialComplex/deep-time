// SPDX-License-Identifier: MPL-2.0
//! Deterministic PRNG (SplitMix64) and 3D spherical gradient/value fBM noise.

#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Uniform in `[lo, hi)`.
    #[inline]
    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    /// Approximate standard normal via Box-Muller.
    pub fn normal_f64(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    /// Uniform random unit vector on S^2.
    pub fn unit_sphere(&mut self) -> [f64; 3] {
        let z = self.range_f64(-1.0, 1.0);
        let phi = self.range_f64(0.0, std::f64::consts::TAU);
        let r = (1.0 - z * z).max(0.0).sqrt();
        [r * phi.cos(), z, r * phi.sin()]
    }
}

#[inline]
fn hash3(x: i32, y: i32, z: i32, seed: u64) -> f64 {
    let mut h = (x as i64 as u64).wrapping_mul(0x9E37_79B1_85EB_CA87)
        ^ (y as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as i64 as u64).wrapping_mul(0x1656_67B1_9E37_79F9)
        ^ seed.wrapping_mul(0x27D4_EB2F_1656_67C5);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    ((h >> 11) as f64) * (2.0 / ((1u64 << 53) as f64)) - 1.0
}

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Smooth 3D value noise in `[-1, 1]`.
pub fn value_noise3(p: [f64; 3], seed: u64) -> f64 {
    let x0 = p[0].floor() as i32;
    let y0 = p[1].floor() as i32;
    let z0 = p[2].floor() as i32;
    let fx = fade(p[0] - x0 as f64);
    let fy = fade(p[1] - y0 as f64);
    let fz = fade(p[2] - z0 as f64);

    let c000 = hash3(x0, y0, z0, seed);
    let c100 = hash3(x0 + 1, y0, z0, seed);
    let c010 = hash3(x0, y0 + 1, z0, seed);
    let c110 = hash3(x0 + 1, y0 + 1, z0, seed);
    let c001 = hash3(x0, y0, z0 + 1, seed);
    let c101 = hash3(x0 + 1, y0, z0 + 1, seed);
    let c011 = hash3(x0, y0 + 1, z0 + 1, seed);
    let c111 = hash3(x0 + 1, y0 + 1, z0 + 1, seed);

    let x00 = lerp(c000, c100, fx);
    let x10 = lerp(c010, c110, fx);
    let x01 = lerp(c001, c101, fx);
    let x11 = lerp(c011, c111, fx);
    let y0v = lerp(x00, x10, fy);
    let y1v = lerp(x01, x11, fy);
    lerp(y0v, y1v, fz)
}

/// 3D fBM evaluated on the unit sphere (or scaled 3D coordinates), approximately in `[-1, 1]`.
pub fn fbm3(p: [f64; 3], seed: u64, octaves: u32, lacunarity: f64, gain: f64) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = 1.0;
    for o in 0..octaves {
        sum += amp
            * value_noise3(
                [p[0] * freq, p[1] * freq, p[2] * freq],
                seed.wrapping_add((o as u64).wrapping_mul(0x517C_C1B7_2722_0A95)),
            );
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

/// Ridged multifractal 3D noise in `[0, 1]` for alpine peaks and ridges.
pub fn ridged_fbm3(p: [f64; 3], seed: u64, octaves: u32, lacunarity: f64, gain: f64) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = 1.0;
    let mut weight = 1.0;
    for o in 0..octaves {
        let n = value_noise3(
            [p[0] * freq, p[1] * freq, p[2] * freq],
            seed.wrapping_add((o as u64).wrapping_mul(0x94D0_49BB_1331_11EB)),
        );
        let r = (1.0 - n.abs()).powi(2) * weight;
        weight = (r * 1.8).clamp(0.15, 1.0);
        sum += amp * r;
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}
