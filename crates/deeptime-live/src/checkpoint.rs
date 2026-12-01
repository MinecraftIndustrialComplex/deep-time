// SPDX-License-Identifier: MPL-2.0
//! Compact binary checkpoint of a `LiveDynamicsEngine` (`to_bytes` / `from_bytes`).
//!
//! Layout (little endian): magic `DTLC`, `u32` version, payload, trailing FNV-1a-64 checksum of
//! everything before it. The checkpoint is self-contained (it embeds the tiny baseline) and
//! restores `overlay_epoch`, `elapsed_days`, the command sequence, pending commands, active
//! magma pulses, the tracer registry with full mass ledgers, and every field bit-exactly, so
//! `step(10)` equals `step(5) -> save -> load -> step(5)`.

use crate::engine::{LiveDynamicsEngine, StepStats, TracerState};
use crate::overlay::{
    LiveAction, LiveBaseline, LiveCommand, LiveGridSpec, LiveTopology, MagmaPulse, TracerClass,
    TracerSpec, WindSource,
};
use deeptime_model::{ContentHash, DeepTimeError, DeepTimeResult, PlanetId};
use std::sync::Arc;

const MAGIC: [u8; 4] = *b"DTLC";
const VERSION: u32 = 1;

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn v3(&mut self, v: [f64; 3]) {
        v.iter().for_each(|&c| self.f64(c));
    }
    fn f32s(&mut self, v: &[f32]) {
        v.iter().for_each(|&x| self.f32(x));
    }
    fn f64s(&mut self, v: &[f64]) {
        v.iter().for_each(|&x| self.f64(x));
    }
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> DeepTimeResult<&'a [u8]> {
        let end = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| DeepTimeError::corrupt_archive("live checkpoint truncated"))?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> DeepTimeResult<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> DeepTimeResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> DeepTimeResult<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> DeepTimeResult<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> DeepTimeResult<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str(&mut self) -> DeepTimeResult<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| DeepTimeError::corrupt_archive("live checkpoint has invalid utf-8"))
    }
    fn v3(&mut self) -> DeepTimeResult<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    fn f32s(&mut self, n: usize) -> DeepTimeResult<Vec<f32>> {
        (0..n).map(|_| self.f32()).collect()
    }
    fn f64s(&mut self, n: usize) -> DeepTimeResult<Vec<f64>> {
        (0..n).map(|_| self.f64()).collect()
    }
}

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl LiveDynamicsEngine {
    /// Serializes the complete engine state.
    pub fn to_bytes(&self) -> Vec<u8> {
        let b = &self.baseline;
        let mut w = W(Vec::with_capacity(1 << 20));
        w.0.extend_from_slice(&MAGIC);
        w.u32(VERSION);
        w.u32(b.grid.n_d());
        w.0.extend_from_slice(&b.planet_id.0.0);
        w.f64(b.planet_radius_m);
        w.f64(b.obliquity_rad);
        w.f64(b.orbital_period_days);
        w.u8(match b.wind_source {
            WindSource::ReadModelFields => 0,
            WindSource::ZonalClimatology => 1,
        });
        for arr in [
            &b.elevation_m,
            &b.mean_temp_k,
            &b.precip_m_s,
            &b.wind_east_m_s,
            &b.wind_north_m_s,
            &b.land_frac,
        ] {
            w.f32s(arr);
        }
        w.u64(self.overlay_epoch);
        w.u64(self.elapsed_days);
        w.u64(self.accepted_seq);
        w.f64(self.aerosol_tau);
        w.f64(self.aerosol_decay_days);
        w.f64(self.solar_mult);
        w.f64s(&self.temp_k);
        w.f64s(&self.snow_m);
        w.f64s(&self.ice_m);

        w.u32(self.tracers.len() as u32);
        for t in &self.tracers {
            w.str(&t.spec.name);
            w.u8(t.spec.class.to_u8());
            w.f64(t.spec.half_life_days);
            w.f64(t.spec.dry_dep_per_day);
            w.f64(t.spec.wet_washout_per_m);
            w.f64(t.released);
            w.f64(t.decayed);
            w.f64s(&t.air);
            w.f64s(&t.dep);
        }

        w.u32(self.pulses.len() as u32);
        for p in &self.pulses {
            w.v3(p.pos_unit);
            w.f64(p.radius_m);
            w.f64(p.heat_w_m2);
            w.f64(p.decay_days);
            w.u64(p.start_day);
        }

        w.u32(self.pending.len() as u32);
        for c in &self.pending {
            w.u64(c.seq);
            w.u64(c.effective_day);
            w.str(&c.origin);
            match &c.action {
                LiveAction::SolarFluxMultiplier { factor } => {
                    w.u8(0);
                    w.f32(*factor);
                }
                LiveAction::StratosphericAerosol { mass_tg, tau_days } => {
                    w.u8(1);
                    w.f32(*mass_tg);
                    w.f32(*tau_days);
                }
                LiveAction::PointRelease {
                    pos_unit,
                    tracer,
                    mass_kg,
                } => {
                    w.u8(2);
                    w.v3(*pos_unit);
                    w.str(tracer);
                    w.f64(*mass_kg);
                }
                LiveAction::MagmaThermalPulse {
                    pos_unit,
                    radius_m,
                    heat_w_m2,
                    decay_days,
                } => {
                    w.u8(3);
                    w.v3(*pos_unit);
                    w.f64(*radius_m);
                    w.f32(*heat_w_m2);
                    w.f32(*decay_days);
                }
            }
        }
        let sum = fnv1a64(&w.0);
        w.u64(sum);
        w.0
    }

    /// Restores an engine from [`Self::to_bytes`]; any corruption is an explicit error.
    pub fn from_bytes(bytes: &[u8]) -> DeepTimeResult<Self> {
        if bytes.len() < 16 {
            return Err(DeepTimeError::corrupt_archive("live checkpoint too short"));
        }
        let (body, tail) = bytes.split_at(bytes.len() - 8);
        if fnv1a64(body) != u64::from_le_bytes(tail.try_into().unwrap()) {
            return Err(DeepTimeError::corrupt_archive(
                "live checkpoint checksum mismatch",
            ));
        }
        let mut r = R { b: body, p: 0 };
        if r.take(4)? != MAGIC {
            return Err(DeepTimeError::corrupt_archive("not a live checkpoint"));
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(DeepTimeError::unsupported_version(format!(
                "live checkpoint version {version}, supported {VERSION}"
            )));
        }
        let grid = LiveGridSpec::new(r.u32()?)?;
        let n = grid.cell_count();
        let mut id = [0u8; 32];
        id.copy_from_slice(r.take(32)?);
        let planet_radius_m = r.f64()?;
        let obliquity_rad = r.f64()?;
        let orbital_period_days = r.f64()?;
        let wind_source = match r.u8()? {
            0 => WindSource::ReadModelFields,
            1 => WindSource::ZonalClimatology,
            v => {
                return Err(DeepTimeError::corrupt_archive(format!(
                    "unknown wind source tag {v}"
                )));
            }
        };
        let baseline = LiveBaseline {
            grid,
            planet_id: PlanetId(ContentHash(id)),
            planet_radius_m,
            obliquity_rad,
            orbital_period_days,
            elevation_m: r.f32s(n)?,
            mean_temp_k: r.f32s(n)?,
            precip_m_s: r.f32s(n)?,
            wind_east_m_s: r.f32s(n)?,
            wind_north_m_s: r.f32s(n)?,
            land_frac: r.f32s(n)?,
            wind_source,
        };
        baseline.validate()?;
        let overlay_epoch = r.u64()?;
        let elapsed_days = r.u64()?;
        let accepted_seq = r.u64()?;
        let aerosol_tau = r.f64()?;
        let aerosol_decay_days = r.f64()?;
        let solar_mult = r.f64()?;
        let temp_k = r.f64s(n)?;
        let snow_m = r.f64s(n)?;
        let ice_m = r.f64s(n)?;

        let mut tracers = Vec::new();
        for _ in 0..r.u32()? {
            let spec = TracerSpec {
                name: r.str()?,
                class: TracerClass::from_u8(r.u8()?)?,
                half_life_days: r.f64()?,
                dry_dep_per_day: r.f64()?,
                wet_washout_per_m: r.f64()?,
            };
            spec.validate()?;
            tracers.push(TracerState {
                spec,
                released: r.f64()?,
                decayed: r.f64()?,
                air: r.f64s(n)?,
                dep: r.f64s(n)?,
            });
        }
        let mut pulses = Vec::new();
        for _ in 0..r.u32()? {
            pulses.push(MagmaPulse {
                pos_unit: r.v3()?,
                radius_m: r.f64()?,
                heat_w_m2: r.f64()?,
                decay_days: r.f64()?,
                start_day: r.u64()?,
            });
        }
        let mut pending = Vec::new();
        for _ in 0..r.u32()? {
            let seq = r.u64()?;
            let effective_day = r.u64()?;
            let origin = r.str()?;
            let action = match r.u8()? {
                0 => LiveAction::SolarFluxMultiplier { factor: r.f32()? },
                1 => LiveAction::StratosphericAerosol {
                    mass_tg: r.f32()?,
                    tau_days: r.f32()?,
                },
                2 => LiveAction::PointRelease {
                    pos_unit: r.v3()?,
                    tracer: r.str()?,
                    mass_kg: r.f64()?,
                },
                3 => LiveAction::MagmaThermalPulse {
                    pos_unit: r.v3()?,
                    radius_m: r.f64()?,
                    heat_w_m2: r.f32()?,
                    decay_days: r.f32()?,
                },
                v => {
                    return Err(DeepTimeError::corrupt_archive(format!(
                        "unknown command tag {v}"
                    )));
                }
            };
            pending.push(LiveCommand {
                seq,
                effective_day,
                origin,
                action,
            });
        }
        if r.p != body.len() {
            return Err(DeepTimeError::corrupt_archive(
                "live checkpoint has trailing bytes",
            ));
        }

        let topo = Arc::new(LiveTopology::build(grid)?);
        let mut eng = LiveDynamicsEngine {
            baseline,
            topo,
            tracers,
            temp_k,
            snow_m,
            ice_m,
            aerosol_tau,
            aerosol_decay_days,
            solar_mult,
            pulses,
            pending,
            overlay_epoch,
            elapsed_days,
            accepted_seq,
            area_m2: Vec::new(),
            annual_insol: Vec::new(),
            edge_q: Vec::new(),
            out_rate: Vec::new(),
            last_stats: StepStats::default(),
        };
        eng.derive()?;
        Ok(eng)
    }
}
