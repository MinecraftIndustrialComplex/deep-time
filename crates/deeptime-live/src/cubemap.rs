// SPDX-License-Identifier: MPL-2.0
//! Orbis Planetarium GPU cubemap snapshot exporter.
//!
//! Packs a `LiveOverlaySnapshot` into a fixed-header binary blob of five quantized `u8`
//! channels per cell (`snow`, `sea_ice`, `ash`, `fallout`, `magma_glow`), planar
//! channel-major and face-major so each channel uploads as a `6 x N_d x N_d` texture array.
//! At `N_d = 32` the payload is `6 * 32 * 32 * 5 = 30,720` bytes and the whole blob
//! `30,824` bytes (< 32 KB). Compression is reserved in the header (`compression = 0` is raw;
//! the LZ4 codec lives in `deeptime-format`, this crate stays dependency-light) and any other
//! value is rejected on decode, never ignored.
//!
//! Header (little endian, 104 bytes): `magic "DTCM"`, `u16 version`, `u16 n_d`,
//! `u16 channels (=5)`, `u16 compression (=0)`, `[u8;32] planet_id`, `u64 overlay_epoch`,
//! `u64 elapsed_days`, `u64 applied_cmd_seq`, `f32 aerosol_optical_depth`, `f32 solar_flux_mult`,
//! `[f32;5] channel_scale`, `u32 payload_len`, `u32 payload_fnv1a32`.
//!
//! Decoding a channel byte `q` gives `q / 255 * channel_scale`, so the round-trip error is at
//! most `channel_scale / 510`. `ash` and `fallout` are the airborne + deposited burden
//! (kg/m^2) of every tracer of the matching `TracerClass`; tracers of class `Other` are not
//! painted.

use crate::overlay::{LiveGridSpec, LiveOverlaySnapshot, TracerClass, norm};
use deeptime_model::{ContentHash, DeepTimeError, DeepTimeResult, PlanetId};

pub const CUBEMAP_MAGIC: [u8; 4] = *b"DTCM";
pub const CUBEMAP_VERSION: u16 = 1;
pub const CUBEMAP_CHANNELS: usize = 5;
pub const CUBEMAP_HEADER_BYTES: usize = 104;
/// Channel order in the payload.
pub const CHANNEL_NAMES: [&str; CUBEMAP_CHANNELS] =
    ["snow", "sea_ice", "ash", "fallout", "magma_glow"];

pub const CH_SNOW: usize = 0;
pub const CH_SEA_ICE: usize = 1;
pub const CH_ASH: usize = 2;
pub const CH_FALLOUT: usize = 3;
pub const CH_MAGMA_GLOW: usize = 4;

/// Parsed cubemap header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubemapHeader {
    pub n_d: u32,
    pub planet_id: PlanetId,
    pub overlay_epoch: u64,
    pub elapsed_days: u64,
    pub applied_cmd_seq: u64,
    pub aerosol_optical_depth: f32,
    pub solar_flux_mult: f32,
    pub channel_scale: [f32; CUBEMAP_CHANNELS],
}

/// A decoded, bounds-verified cubemap.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedCubemap {
    pub header: CubemapHeader,
    grid: LiveGridSpec,
    /// Channel-major quantized payload (`5 * 6 * N_d^2` bytes).
    payload: Vec<u8>,
}

fn fnv1a32(data: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn channel_values(snap: &LiveOverlaySnapshot) -> [Vec<f32>; CUBEMAP_CHANNELS] {
    let n = snap.grid.cell_count();
    let mut ash = vec![0.0f32; n];
    let mut fallout = vec![0.0f32; n];
    for t in &snap.tracers {
        let target = match t.class {
            TracerClass::Ash => &mut ash,
            TracerClass::Fallout => &mut fallout,
            TracerClass::Other => continue,
        };
        for ((o, a), d) in target
            .iter_mut()
            .zip(&t.airborne_kg_m2)
            .zip(&t.deposited_kg_m2)
        {
            *o += a + d;
        }
    }
    [
        snap.snow_depth_m.clone(),
        snap.sea_ice_m.clone(),
        ash,
        fallout,
        snap.magma_glow.clone(),
    ]
}

/// Exports `snap` as a cubemap blob (see module docs for the layout).
pub fn export_cubemap(snap: &LiveOverlaySnapshot) -> DeepTimeResult<Vec<u8>> {
    let n = snap.grid.cell_count();
    let channels = channel_values(snap);
    let mut scales = [0.0f32; CUBEMAP_CHANNELS];
    let mut payload = Vec::with_capacity(CUBEMAP_CHANNELS * n);
    for (c, vals) in channels.iter().enumerate() {
        if vals.len() != n || vals.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "cubemap channel '{}' must be {n} finite non-negative values",
                CHANNEL_NAMES[c]
            )));
        }
        let max = vals.iter().cloned().fold(0.0f32, f32::max);
        scales[c] = max;
        for &v in vals {
            let q = if max > 0.0 {
                (v / max * 255.0).round().clamp(0.0, 255.0) as u8
            } else {
                0
            };
            payload.push(q);
        }
    }
    let mut out = Vec::with_capacity(CUBEMAP_HEADER_BYTES + payload.len());
    out.extend_from_slice(&CUBEMAP_MAGIC);
    out.extend_from_slice(&CUBEMAP_VERSION.to_le_bytes());
    out.extend_from_slice(&(snap.grid.n_d() as u16).to_le_bytes());
    out.extend_from_slice(&(CUBEMAP_CHANNELS as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&snap.planet_id.0.0);
    out.extend_from_slice(&snap.overlay_epoch.to_le_bytes());
    out.extend_from_slice(&snap.elapsed_days.to_le_bytes());
    out.extend_from_slice(&snap.applied_cmd_seq.to_le_bytes());
    let aod = snap.aerosol_optical_depth.first().copied().unwrap_or(0.0);
    let mult = snap.solar_flux_mult.first().copied().unwrap_or(1.0);
    out.extend_from_slice(&aod.to_le_bytes());
    out.extend_from_slice(&mult.to_le_bytes());
    for s in scales {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&fnv1a32(&payload).to_le_bytes());
    debug_assert_eq!(out.len(), CUBEMAP_HEADER_BYTES);
    out.extend_from_slice(&payload);
    Ok(out)
}

fn le_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn le_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn le_f32(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

impl DecodedCubemap {
    /// Parses and fully verifies a blob: magic, version, resolution, channel count, compression
    /// flag, exact payload length, checksum, and finite non-negative scales.
    pub fn decode(blob: &[u8]) -> DeepTimeResult<Self> {
        if blob.len() < CUBEMAP_HEADER_BYTES || blob[0..4] != CUBEMAP_MAGIC {
            return Err(DeepTimeError::corrupt_archive("not a live cubemap blob"));
        }
        let version = le_u16(blob, 4);
        if version != CUBEMAP_VERSION {
            return Err(DeepTimeError::unsupported_version(format!(
                "cubemap version {version}, supported {CUBEMAP_VERSION}"
            )));
        }
        let grid = LiveGridSpec::new(le_u16(blob, 6) as u32)
            .map_err(|e| DeepTimeError::corrupt_archive(e.message))?;
        if le_u16(blob, 8) as usize != CUBEMAP_CHANNELS {
            return Err(DeepTimeError::corrupt_archive(
                "unexpected cubemap channel count",
            ));
        }
        let compression = le_u16(blob, 10);
        if compression != 0 {
            return Err(DeepTimeError::unsupported_version(format!(
                "cubemap compression {compression} is not supported (only 0 = raw)"
            )));
        }
        let mut id = [0u8; 32];
        id.copy_from_slice(&blob[12..44]);
        let mut channel_scale = [0.0f32; CUBEMAP_CHANNELS];
        for (c, s) in channel_scale.iter_mut().enumerate() {
            *s = le_f32(blob, 76 + 4 * c);
            if !s.is_finite() || *s < 0.0 {
                return Err(DeepTimeError::corrupt_archive(
                    "cubemap channel scale must be finite and >= 0",
                ));
            }
        }
        let expect = CUBEMAP_CHANNELS * grid.cell_count();
        let payload = &blob[CUBEMAP_HEADER_BYTES..];
        if le_u32(blob, 96) as usize != expect || payload.len() != expect {
            return Err(DeepTimeError::corrupt_archive(format!(
                "cubemap payload length {} does not match expected {expect}",
                payload.len()
            )));
        }
        if fnv1a32(payload) != le_u32(blob, 100) {
            return Err(DeepTimeError::corrupt_archive("cubemap checksum mismatch"));
        }
        Ok(Self {
            header: CubemapHeader {
                n_d: grid.n_d(),
                planet_id: PlanetId(ContentHash(id)),
                overlay_epoch: le_u64(blob, 44),
                elapsed_days: le_u64(blob, 52),
                applied_cmd_seq: le_u64(blob, 60),
                aerosol_optical_depth: le_f32(blob, 68),
                solar_flux_mult: le_f32(blob, 72),
                channel_scale,
            },
            grid,
            payload: payload.to_vec(),
        })
    }

    /// Raw quantized byte of `channel` at cell `(face, i, j)` (bounds-checked).
    pub fn raw(&self, channel: usize, face: usize, i: usize, j: usize) -> DeepTimeResult<u8> {
        let n = self.grid.n_d() as usize;
        if channel >= CUBEMAP_CHANNELS || face >= 6 || i >= n || j >= n {
            return Err(DeepTimeError::invalid_config(format!(
                "cubemap texel out of range (channel {channel}, face {face}, i {i}, j {j}, n_d {n})"
            )));
        }
        Ok(self.payload[channel * 6 * n * n + self.grid.cell_index(face, i, j)])
    }

    /// Dequantized physical value of `channel` at cell `(face, i, j)`.
    pub fn value(&self, channel: usize, face: usize, i: usize, j: usize) -> DeepTimeResult<f32> {
        let q = self.raw(channel, face, i, j)?;
        Ok(q as f32 / 255.0 * self.header.channel_scale[channel])
    }

    /// Dequantized value of `channel` under direction `dir` (nearest texel).
    pub fn value_at_dir(&self, channel: usize, dir: [f64; 3]) -> DeepTimeResult<f32> {
        if dir.iter().any(|c| !c.is_finite()) || norm(dir) < 1e-12 {
            return Err(DeepTimeError::invalid_config(
                "cubemap lookup direction must be finite and non-zero",
            ));
        }
        let (face, i, j) = self.grid.index_to_fij(self.grid.locate(dir));
        self.value(channel, face, i, j)
    }

    /// Upper bound of the dequantization error of `channel` (`scale / 510`).
    pub fn max_quantization_error(&self, channel: usize) -> f32 {
        self.header.channel_scale[channel] / 510.0
    }
}
