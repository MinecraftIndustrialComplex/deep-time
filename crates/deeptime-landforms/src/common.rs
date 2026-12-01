// SPDX-License-Identifier: MPL-2.0
//! Shared scaffolding for every discrete `Anchored` landform: kind ids, the validated `Site`
//! (the typed face of `AnchoredHeader`), keyed placement context, exact-conversion helpers and a
//! few numerical primitives (smoothstep, Kelvin `kei`).
//!
//! No landform ever falls back silently: invalid geometry or non-finite physics returns a typed
//! `DeepTimeError` (Decision D-04).

use deeptime_model::{
    AnchoredHeader, AnchoredKindId, DeepTimeError, DeepTimeResult, ReadModel, SimEra, StableId,
};
use deeptime_runtime::{AnchoredPayload, AnchoredRecord, AnchoredStore, Philox4x64, spatial_key};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;

pub type Vec3 = [f64; 3];

/// Earth surface gravity used as the reference of every `g`-scaling law in this crate.
pub const G_EARTH: f64 = 9.81;
/// Seconds per Julian year.
pub const YEAR_S: f64 = 31_557_600.0;

pub const KIND_VOLCANO: AnchoredKindId = AnchoredKindId(0x0002_0001);
pub const KIND_IMPACT_CRATER: AnchoredKindId = AnchoredKindId(0x0002_0002);
pub const KIND_KARST_FIELD: AnchoredKindId = AnchoredKindId(0x0002_0003);
pub const KIND_CENOTE: AnchoredKindId = AnchoredKindId(0x0002_0004);
pub const KIND_REEF_COMPLEX: AnchoredKindId = AnchoredKindId(0x0002_0005);
pub const KIND_GRANITE_DOME: AnchoredKindId = AnchoredKindId(0x0002_0006);
pub const KIND_PILLAR_FIELD: AnchoredKindId = AnchoredKindId(0x0002_0007);
pub const KIND_DUNE_ERG: AnchoredKindId = AnchoredKindId(0x0002_0008);

pub fn invalid(msg: impl Into<String>) -> DeepTimeError {
    DeepTimeError::invalid_config(msg)
}

pub fn diverged(msg: impl Into<String>) -> DeepTimeError {
    DeepTimeError::new(deeptime_model::ErrorCode::NumericalDivergence, msg)
}

/// Rejects NaN and infinities in a named physical input.
pub fn finite(name: &str, x: f64) -> DeepTimeResult<f64> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err(diverged(format!("{name} is not finite")))
    }
}

/// A finite, strictly positive physical input.
pub fn positive(name: &str, x: f64) -> DeepTimeResult<f64> {
    if x.is_finite() && x > 0.0 {
        Ok(x)
    } else {
        Err(invalid(format!("{name} must be finite and > 0, got {x}")))
    }
}

/// A finite, non-negative physical input.
pub fn non_negative(name: &str, x: f64) -> DeepTimeResult<f64> {
    if x.is_finite() && x >= 0.0 {
        Ok(x)
    } else {
        Err(invalid(format!("{name} must be finite and >= 0, got {x}")))
    }
}

/// Hermite smoothstep from `e0` to `e1`; works for both `e0 < e1` (rising) and `e0 > e1`
/// (falling, e.g. `smoothstep(0.70, 0.55, rho_h)` of the O'Hara gully window).
pub fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn norm(a: Vec3) -> f64 {
    dot(a, a).sqrt()
}

/// Unit east tangent at `p` by the crate convention `east = (-y, x, 0) / |.|`, which at the two
/// exact poles is defined as `+y` (longitude 0). This is a documented convention, not a fallback.
pub fn east_at(p: Vec3) -> DeepTimeResult<Vec3> {
    let n = norm(p);
    if !n.is_finite() || (n - 1.0).abs() > 1e-10 {
        return Err(invalid("east_at requires a unit position"));
    }
    let h = p[0].hypot(p[1]);
    if h < 1e-12 {
        Ok([0.0, 1.0, 0.0])
    } else {
        Ok([-p[1] / h, p[0] / h, 0.0])
    }
}

/// Local north tangent `p x east` (right-handed frame east, north, up).
pub fn north_at(p: Vec3, east: Vec3) -> Vec3 {
    cross(p, east)
}

/// Unit vector at longitude/latitude (radians).
pub fn unit_from_lon_lat(lon: f64, lat: f64) -> Vec3 {
    [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
}

/// Great-circle distance (m) on a sphere of radius `radius_m`.
pub fn great_circle_m(a: Vec3, b: Vec3, radius_m: f64) -> f64 {
    let c = cross(a, b);
    radius_m * norm(c).atan2(dot(a, b))
}

/// Keyed placement context shared by all landform constructors. Every record id and random draw
/// derives from `(seed, domain, epoch, position)`, never from vector order.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub seed: u64,
    pub epoch: u64,
    pub pos_unit: Vec3,
    pub birth_time_s: f64,
    pub host_carrier_id: StableId,
    pub gravity_m_s2: f64,
}

impl Placement {
    pub fn validate(&self) -> DeepTimeResult<()> {
        positive("gravity_m_s2", self.gravity_m_s2)?;
        finite("birth_time_s", self.birth_time_s)?;
        if self.host_carrier_id == StableId::ZERO {
            return Err(invalid("placement needs a non-zero host carrier id"));
        }
        east_at(self.pos_unit).map(|_| ())
    }

    pub fn stream(&self, domain: &str) -> DeepTimeResult<Philox4x64> {
        Ok(Philox4x64::new(
            self.seed,
            domain,
            spatial_key(self.pos_unit)?,
            self.epoch,
        ))
    }

    pub fn site(&self, domain: &str, footprint_radius_m: f64) -> DeepTimeResult<Site> {
        self.validate()?;
        non_negative("footprint_radius_m", footprint_radius_m)?;
        Ok(Site {
            stable_id: StableId::derive_u64(
                domain,
                self.seed,
                self.epoch,
                spatial_key(self.pos_unit)?,
            ),
            pos_unit: self.pos_unit,
            tangent_east: east_at(self.pos_unit)?,
            birth_time_s: self.birth_time_s,
            death_time_s: None,
            footprint_radius_m,
            host_carrier_id: self.host_carrier_id,
        })
    }
}

/// The typed face of `AnchoredHeader` carried by every landform record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Site {
    pub stable_id: StableId,
    pub pos_unit: Vec3,
    pub tangent_east: Vec3,
    pub birth_time_s: f64,
    pub death_time_s: Option<f64>,
    pub footprint_radius_m: f64,
    pub host_carrier_id: StableId,
}

impl Site {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let unit = |v: Vec3| (norm(v) - 1.0).abs() < 1e-10;
        if self.stable_id == StableId::ZERO
            || self.host_carrier_id == StableId::ZERO
            || !unit(self.pos_unit)
            || !unit(self.tangent_east)
            || dot(self.pos_unit, self.tangent_east).abs() > 1e-10
            || !self.birth_time_s.is_finite()
            || !self.footprint_radius_m.is_finite()
            || self.footprint_radius_m < 0.0
            || self
                .death_time_s
                .is_some_and(|d| !d.is_finite() || d < self.birth_time_s)
        {
            return Err(invalid(format!("invalid landform site {}", self.stable_id)));
        }
        Ok(())
    }

    pub fn header(&self, kind: AnchoredKindId, era: &SimEra) -> DeepTimeResult<AnchoredHeader> {
        self.validate()?;
        Ok(AnchoredHeader {
            stable_id: self.stable_id,
            kind_id: kind,
            pos_unit: self.pos_unit,
            tangent_east: self.tangent_east,
            birth_time_s: self.birth_time_s,
            death_time_s: self.death_time_s,
            footprint_radius_m: self.footprint_radius_m,
            host_carrier_id: self.host_carrier_id,
            era: era.clone(),
        })
    }
}

/// Clean conversion of a typed landform to the shared `AnchoredHeader` plus a typed JSON payload.
pub trait Landform: Serialize {
    const KIND: AnchoredKindId;
    /// Namespaced slug, e.g. `"landforms.volcano"`.
    const SLUG: &'static str;

    fn site(&self) -> &Site;

    fn header(&self, era: &SimEra) -> DeepTimeResult<AnchoredHeader> {
        self.site().header(Self::KIND, era)
    }

    fn payload_json(&self) -> DeepTimeResult<serde_json::Value> {
        serde_json::to_value(self)
            .map_err(|e| invalid(format!("{} payload does not serialize: {e}", Self::SLUG)))
    }

    fn to_anchored_record(&self, era: &SimEra) -> DeepTimeResult<AnchoredRecord> {
        Ok(AnchoredRecord {
            header: self.header(era)?,
            payload: AnchoredPayload::Json(self.payload_json()?),
        })
    }

    /// Appends this record to the runtime `AnchoredStore` kind table (transport/consumption is
    /// then owned by the single advection kernel).
    fn push_into_store(&self, store: &mut AnchoredStore, era: &SimEra) -> DeepTimeResult<()> {
        let rec = self.to_anchored_record(era)?;
        store.tables.entry(Self::KIND).or_default().push(rec);
        Ok(())
    }

    /// Appends the header and typed JSON payload to the `ReadModel` parts.
    fn push_into_read_model(&self, rm: &mut ReadModel, era: &SimEra) -> DeepTimeResult<()> {
        let h = self.header(era)?;
        if rm.anchored_payloads.contains_key(&h.stable_id) {
            return Err(invalid(format!("duplicate anchored id {}", h.stable_id)));
        }
        rm.anchored_payloads
            .insert(h.stable_id, self.payload_json()?);
        rm.anchored_headers.push(h);
        Ok(())
    }
}

/// Typed payload decode: the inverse of `Landform::payload_json`.
pub fn decode_payload<T: for<'de> Deserialize<'de>>(
    payload: &AnchoredPayload,
) -> DeepTimeResult<T> {
    match payload {
        AnchoredPayload::Json(v) => serde_json::from_value(v.clone())
            .map_err(|e| invalid(format!("landform payload decode failed: {e}"))),
        AnchoredPayload::Binary(_) => Err(invalid("landform payloads are typed JSON, got binary")),
    }
}

/// Collects typed payloads of one landform kind from a `ReadModel`-style payload map.
pub fn payloads_of_kind(
    headers: &[AnchoredHeader],
    payloads: &BTreeMap<StableId, serde_json::Value>,
    kind: AnchoredKindId,
) -> Vec<(StableId, serde_json::Value)> {
    headers
        .iter()
        .filter(|h| h.kind_id == kind)
        .filter_map(|h| payloads.get(&h.stable_id).map(|v| (h.stable_id, v.clone())))
        .collect()
}

/// Deterministic truncated lognormal draw by rejection over a counter-addressed Philox stream.
/// Exhausting the draw budget is an explicit error (no clamped fallback).
pub fn truncated_lognormal(
    rng: &Philox4x64,
    first_draw: u64,
    median: f64,
    sigma_ln: f64,
    lo: f64,
    hi: f64,
) -> DeepTimeResult<f64> {
    positive("lognormal median", median)?;
    positive("lognormal sigma", sigma_ln)?;
    if !(lo > 0.0 && hi > lo) {
        return Err(invalid("lognormal truncation needs 0 < lo < hi"));
    }
    for k in 0..256 {
        let x = median * (sigma_ln * rng.standard_normal(first_draw + k)).exp();
        if (lo..=hi).contains(&x) {
            return Ok(x);
        }
    }
    Err(invalid(
        "truncated lognormal exhausted its draw budget (window misses the distribution)",
    ))
}

const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

/// Kelvin function `kei(x)` for `x >= 0` (Abramowitz and Stegun 9.9.10 and 9.9.12 ascending
/// series; `|kei(x)| < 1e-6` beyond `x = 20`, returned as 0 there).
pub fn kei(x: f64) -> f64 {
    if x == 0.0 {
        return -PI / 4.0;
    }
    if x > 20.0 {
        return 0.0;
    }
    let y = x * x / 4.0;
    let (mut ber, mut bei, mut tail) = (0.0, 0.0, 0.0);
    let mut psi = -EULER_GAMMA;
    let mut fact_even = 1.0f64;
    let mut ypow_even = 1.0f64;
    for k in 0..200u32 {
        let sign = if k.is_multiple_of(2) { 1.0 } else { -1.0 };
        let n_odd = f64::from(2 * k + 1);
        let fact_odd = fact_even * n_odd;
        let ypow_odd = ypow_even * y;
        let psi_even_next = psi + 1.0 / n_odd;
        let t_ber = sign * ypow_even / (fact_even * fact_even);
        let t_bei = sign * ypow_odd / (fact_odd * fact_odd);
        ber += t_ber;
        bei += t_bei;
        tail += sign * psi_even_next * ypow_odd / (fact_odd * fact_odd);
        if k > 2 && t_ber.abs() < 1e-18 && t_bei.abs() < 1e-18 {
            break;
        }
        let n_even_next = f64::from(2 * k + 2);
        psi = psi_even_next + 1.0 / n_even_next;
        fact_even = fact_odd * n_even_next;
        ypow_even = ypow_odd * y;
    }
    -(x / 2.0).ln() * bei - PI / 4.0 * ber + tail
}

/// Bisection root of a continuous `f` on `[lo, hi]`; the bracket must change sign.
pub fn bisect(f: impl Fn(f64) -> f64, mut lo: f64, mut hi: f64) -> DeepTimeResult<f64> {
    let (mut flo, fhi) = (f(lo), f(hi));
    if !(flo.is_finite() && fhi.is_finite()) || flo * fhi > 0.0 {
        return Err(invalid("bisection bracket does not change sign"));
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        let fm = f(mid);
        if flo * fm <= 0.0 {
            hi = mid;
        } else {
            lo = mid;
            flo = fm;
        }
        if (hi - lo).abs() < 1e-13 * (1.0 + mid.abs()) {
            break;
        }
    }
    Ok(0.5 * (lo + hi))
}
