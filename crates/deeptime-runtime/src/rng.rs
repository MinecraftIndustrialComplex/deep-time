// SPDX-License-Identifier: MPL-2.0
//! Philox4x64-10 with random access to each stream, entity, epoch and draw.
use crate::{DeepTimeError, DeepTimeResult};
use deeptime_model::Sha256;

#[derive(Clone, Copy)]
pub struct Philox4x64 {
    key: [u64; 2],
    canonical_key: u64,
    epoch: u64,
}

impl Philox4x64 {
    pub fn new(world_seed: u64, stream_tag: &str, canonical_key: u64, epoch: u64) -> Self {
        let mut h = Sha256::new();
        h.update_str("deeptime:philox4x64:v1");
        h.update_u64(world_seed);
        h.update_str(stream_tag);
        let bytes = h.finalize().0;
        let key =
            std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|j| bytes[i * 8 + j])));
        Self {
            key,
            canonical_key,
            epoch,
        }
    }
    pub fn block(mut c: [u64; 4], mut k: [u64; 2]) -> [u64; 4] {
        for _ in 0..10 {
            let a = u128::from(c[0]) * 0xd2e7470ee14c6c93u128;
            let b = u128::from(c[2]) * 0xca5a826395121157u128;
            c = [
                (b >> 64) as u64 ^ c[1] ^ k[0],
                b as u64,
                (a >> 64) as u64 ^ c[3] ^ k[1],
                a as u64,
            ];
            k[0] = k[0].wrapping_add(0x9e3779b97f4a7c15);
            k[1] = k[1].wrapping_add(0xbb67ae8584caa73b);
        }
        c
    }
    pub fn u64(&self, draw: u64) -> u64 {
        Self::block([self.canonical_key, self.epoch, draw / 4, 0], self.key)[(draw % 4) as usize]
    }
    pub fn f64(&self, draw: u64) -> f64 {
        uniform(self.u64(draw))
    }
    pub fn standard_normal(&self, draw: u64) -> f64 {
        let [radius, angle, ..] = Self::block([self.canonical_key, self.epoch, draw, 1], self.key);
        (-2.0 * (-uniform(radius)).ln_1p()).sqrt() * (std::f64::consts::TAU * uniform(angle)).cos()
    }
}
fn uniform(bits: u64) -> f64 {
    (bits >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

/// Cartesian unit-sphere lattice at a fixed 2^-24 spacing, independent of cube face or mesh N.
pub fn spatial_key(unit_pos: [f64; 3]) -> DeepTimeResult<u64> {
    let norm2: f64 = unit_pos.iter().map(|x| x * x).sum();
    if !norm2.is_finite() || (norm2 - 1.0).abs() > 1e-10 {
        return Err(DeepTimeError::invalid_config(
            "spatial key requires a unit position",
        ));
    }
    let mut h = Sha256::new();
    h.update_str("deeptime:unit-lattice:24:v1");
    for x in unit_pos {
        h.update_i64((x * 16777216.0).round() as i64);
    }
    let bytes = h.finalize().0;
    Ok(u64::from_le_bytes(std::array::from_fn(|i| bytes[i])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CancelToken, Executor, RayonExecutor};
    #[test]
    fn random123_known_answer() {
        // Random123 tests/kat_vectors, philox4x64 10 with zero key and counter.
        assert_eq!(
            Philox4x64::block([0; 4], [0; 2]),
            [
                0x16554d9eca36314c,
                0xdb20fe9d672d0fdc,
                0xd7e772cee186176b,
                0x7e68b68aec7ba23b
            ]
        );
    }
    #[test]
    fn stream_isolation_and_thread_count() {
        let a = Philox4x64::new(42, "mantle", 23, 3);
        let b = Philox4x64::new(42, "rift", 23, 3);
        let sample = |workers, extra| {
            RayonExecutor::new(workers)
                .unwrap()
                .par_map(1024, 8, &CancelToken::default(), &|i| {
                    if extra {
                        std::hint::black_box(b.u64(i as u64));
                    }
                    Ok((
                        a.u64(i as u64),
                        a.f64(i as u64).to_bits(),
                        a.standard_normal(i as u64).to_bits(),
                    ))
                })
                .unwrap()
        };
        assert_ne!(a.u64(0), b.u64(0));
        assert_eq!(sample(1, false), sample(8, true));
    }
    #[test]
    fn physical_key_at_shared_mesh_vertices() {
        let vertex = |n: u32| {
            let p = [
                1.0,
                f64::from(n / 4) / f64::from(n),
                f64::from(n / 8) / f64::from(n),
            ];
            let r = p.iter().map(|x| x * x).sum::<f64>().sqrt();
            p.map(|x| x / r)
        };
        assert_eq!(
            spatial_key(vertex(64)).unwrap(),
            spatial_key(vertex(128)).unwrap()
        );
        assert!(spatial_key([0.; 3]).is_err());
    }
}
