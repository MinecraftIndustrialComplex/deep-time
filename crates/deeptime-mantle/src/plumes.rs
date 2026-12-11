// SPDX-License-Identifier: MPL-2.0
//! Discrete CMB mantle plumes and Large Igneous Provinces (docs/science/01 §2.12).
//!
//! Plumes are objects, not a field. Nucleation is a keyed Philox4x64 draw per cell
//! (`stream "mantle.plume.nucleate"`, canonical key = mesh-independent lattice key of the cell
//! center, epoch = accepted epoch), so the result is identical for any thread count and mesh
//! iteration order. The hazard is
//!
//! ```text
//! E[births] = N_target dt / tau_life,   N_target = f_cmb Q_cmb / Q_plume
//! p_cell    = E[births] w_cell A_cell / sum(w A),   w = exp(anomaly / theta_hot)
//! ```
//!
//! so plumes are born preferentially at hot CMB anomalies and the population follows the CMB
//! heat flow of the 1D model. A plume is stationary or drifts slowly in the mantle frame (a
//! rigid rotation about a keyed axis), ascends for `ascent_time`, erupts its head as a Large
//! Igneous Province over a 1 to 5 Myr burst, and then feeds a low-flux hotspot tail until death.
//! Births, LIP eruptions and deaths are emitted as namespaced `CausalEvent`s.

use crate::thermal_1d::MYR_S;
use deeptime_kernel::mesh::{
    CubedSphere, add3, cross3, dot3, geodesic_angle, norm3, scale3, try_normalize3,
};
use deeptime_model::{CausalEvent, DeepTimeError, DeepTimeResult, SimEra, StableId};
use deeptime_runtime::{CancelToken, Executor, Philox4x64, spatial_key};
use serde::{Deserialize, Serialize};

const NUCLEATE_STREAM: &str = "mantle.plume.nucleate";

// Draw indices of the nucleation stream (one keyed block per cell and epoch).
const DRAW_HAZARD: u64 = 0;
const DRAW_JITTER_X: u64 = 1;
const DRAW_JITTER_Y: u64 = 2;
const DRAW_LIFETIME: u64 = 3;
const DRAW_EXCESS_T: u64 = 4;
const DRAW_HEAD_RADIUS: u64 = 5;
const DRAW_ASCENT: u64 = 6;
const DRAW_LIP_VOLUME: u64 = 7;
const DRAW_BURST: u64 = 8;
const DRAW_TAIL_FLUX: u64 = 9;
const DRAW_DRIFT_SPEED: u64 = 10;
const DRAW_BIRTH_OFFSET: u64 = 11;
const DRAW_AXIS_X: u64 = 12;
const DRAW_AXIS_Y: u64 = 13;
const DRAW_AXIS_Z: u64 = 14;

pub const EVENT_PLUME_BIRTH: &str = "mantle.plume_birth";
pub const EVENT_LIP_ERUPTION: &str = "mantle.lip_eruption";
pub const EVENT_PLUME_DEATH: &str = "mantle.plume_death";

/// Plume population parameters. Ranges are `[min, max]` and sampled uniformly by keyed draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlumeParams {
    /// Fraction of the CMB heat flow carried by plumes.
    pub cmb_heat_fraction: f64,
    /// Mean heat flux of one plume (W), Sleep (1990) order.
    pub mean_plume_heat_w: f64,
    pub lifetime_s: [f64; 2],
    pub excess_temperature_k: [f64; 2],
    pub head_radius_m: [f64; 2],
    pub ascent_time_s: [f64; 2],
    /// LIP igneous volume (m^3); the Bryan & Ernst threshold is 1e14 m^3 (0.1 Mkm^3).
    pub lip_volume_m3: [f64; 2],
    /// Burst duration (s), 1 to 5 Myr.
    pub burst_duration_s: [f64; 2],
    /// Hotspot tail magma flux (m^3/s).
    pub tail_volume_flux_m3_s: [f64; 2],
    /// Mantle-frame plume drift speed (m/s).
    pub drift_speed_m_s: [f64; 2],
    /// Temperature scale of the hot-anomaly nucleation weight (K).
    pub hot_anomaly_scale_k: f64,
    /// Swell amplitude of the tail relative to the head.
    pub tail_swell_fraction: f64,
}

impl PlumeParams {
    pub fn earth_like() -> Self {
        Self {
            // Sleep (1990) and Courtillot et al. (2003): Earth sustains ~15-35 active mantle
            // plumes carrying ~40-45% of CMB heat flux, with deep-mantle lifetimes of 120-240 Myr
            // and Hawaiian-scale tail fluxes up to ~4 m^3/s extrusive lava.
            cmb_heat_fraction: 0.45,
            mean_plume_heat_w: 0.16e12,
            lifetime_s: [120.0 * MYR_S, 240.0 * MYR_S],
            excess_temperature_k: [150.0, 300.0],
            head_radius_m: [500.0e3, 1_000.0e3],
            ascent_time_s: [20.0 * MYR_S, 40.0 * MYR_S],
            lip_volume_m3: [2.0e14, 3.0e15],
            burst_duration_s: [MYR_S, 5.0 * MYR_S],
            tail_volume_flux_m3_s: [0.5, 4.0],
            drift_speed_m_s: [0.0, 1.0e-2 / 3.155_76e7],
            hot_anomaly_scale_k: 100.0,
            tail_swell_fraction: 0.45,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let ranges = [
            ("lifetime_s", self.lifetime_s, true),
            ("excess_temperature_k", self.excess_temperature_k, true),
            ("head_radius_m", self.head_radius_m, true),
            ("ascent_time_s", self.ascent_time_s, true),
            ("lip_volume_m3", self.lip_volume_m3, true),
            ("burst_duration_s", self.burst_duration_s, true),
            ("tail_volume_flux_m3_s", self.tail_volume_flux_m3_s, true),
            ("drift_speed_m_s", self.drift_speed_m_s, false),
        ];
        for (name, r, strict) in ranges {
            let lo_ok = if strict { r[0] > 0.0 } else { r[0] >= 0.0 };
            if !(r[0].is_finite() && r[1].is_finite() && lo_ok && r[1] >= r[0]) {
                return Err(DeepTimeError::invalid_config(format!(
                    "plume range {name} = {r:?} must be finite, ordered and positive"
                )));
            }
        }
        if self.lifetime_s[0] <= self.ascent_time_s[1] + self.burst_duration_s[1] {
            return Err(DeepTimeError::invalid_config(
                "plume lifetime must exceed ascent time plus burst duration",
            ));
        }
        for (name, v) in [
            ("mean_plume_heat_w", self.mean_plume_heat_w),
            ("hot_anomaly_scale_k", self.hot_anomaly_scale_k),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "plume param {name} must be finite and > 0, got {v}"
                )));
            }
        }
        if !(0.0..=1.0).contains(&self.cmb_heat_fraction)
            || !(0.0..=1.0).contains(&self.tail_swell_fraction)
        {
            return Err(DeepTimeError::invalid_config(
                "cmb_heat_fraction and tail_swell_fraction must lie in [0, 1]",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlumePhase {
    /// Head still rising from the CMB.
    Ascending,
    /// Head emplacing the LIP.
    HeadBurst,
    /// Hotspot tail.
    Tail,
}

/// One active plume. The position is in the mantle frame (unit sphere).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MantlePlume {
    pub id: StableId,
    pub pos_unit: [f64; 3],
    pub birth_time_s: f64,
    pub lifetime_s: f64,
    pub ascent_time_s: f64,
    pub head_radius_m: f64,
    pub delta_t_plume_k: f64,
    pub lip_volume_m3: f64,
    pub burst_duration_s: f64,
    pub tail_volume_flux_m3_s: f64,
    pub drift_axis: [f64; 3],
    pub drift_rate_rad_s: f64,
    pub lip_erupted: bool,
}

impl MantlePlume {
    pub fn phase_at(&self, time_s: f64) -> PlumePhase {
        let age = time_s - self.birth_time_s;
        if age < self.ascent_time_s {
            PlumePhase::Ascending
        } else if age < self.ascent_time_s + self.burst_duration_s {
            PlumePhase::HeadBurst
        } else {
            PlumePhase::Tail
        }
    }
}

/// Serializable plume state (checkpointed with the run).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlumePopulation {
    pub plumes: Vec<MantlePlume>,
    pub total_born: u64,
    pub total_died: u64,
    pub total_lips: u64,
}

/// Surface expression of one plume at an instant, for landforms and tectonics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlumeSurfaceFlux {
    pub id: StableId,
    pub pos_unit: [f64; 3],
    pub phase: PlumePhase,
    pub head_radius_m: f64,
    pub delta_t_plume_k: f64,
    /// Mafic magma emplacement rate (m^3/s): LIP burst rate or tail flux, 0 while ascending.
    pub magma_flux_m3_s: f64,
}

/// Inputs of one plume epoch.
#[derive(Clone, Copy, Debug)]
pub struct PlumeStep<'a> {
    pub epoch: u64,
    pub t_start_s: f64,
    pub dt_s: f64,
    /// Core-mantle boundary heat flow from the 1D model (W).
    pub q_cmb_w: f64,
    /// Hot CMB thermal anomaly per cell (K), e.g. the shell `delta_t_k`.
    pub cmb_anomaly_k: &'a [f64],
}

/// Immutable nucleation engine bound to a mesh and a world seed.
#[derive(Clone, Debug)]
pub struct PlumeEngine {
    params: PlumeParams,
    world_seed: u64,
    cell_keys: Vec<u64>,
}

fn lerp(range: [f64; 2], u: f64) -> f64 {
    range[0] + u * (range[1] - range[0])
}

fn rotate_about(p: [f64; 3], axis: [f64; 3], angle: f64) -> [f64; 3] {
    let (s, c) = angle.sin_cos();
    let rotated = add3(
        add3(scale3(p, c), scale3(cross3(axis, p), s)),
        scale3(axis, dot3(axis, p) * (1.0 - c)),
    );
    // A rotation preserves the norm, so this only removes round-off drift.
    scale3(rotated, 1.0 / norm3(rotated))
}

impl PlumeEngine {
    pub fn new(mesh: &CubedSphere, world_seed: u64, params: PlumeParams) -> DeepTimeResult<Self> {
        params.validate()?;
        let cell_keys = mesh
            .pos
            .iter()
            .map(|&p| spatial_key(p))
            .collect::<DeepTimeResult<Vec<_>>>()?;
        Ok(Self {
            params,
            world_seed,
            cell_keys,
        })
    }

    pub fn params(&self) -> &PlumeParams {
        &self.params
    }

    /// Seeds the equilibrium steady-state plume population at epoch 0 from the CMB heat flow
    /// `q_cmb_w` and thermal anomaly field `cmb_anomaly_k`.
    ///
    /// A mature planet already hosts active hotspot tails and rising heads at `t = 0`, rather than
    /// starting empty and waiting 20-40 Myr for the first plume to ascend. Ages are distributed
    /// across `[0, lifetime_s)` with keyed deterministic draws so the steady-state mix of
    /// ascending heads, bursts, and active tails is immediately present.
    pub fn initial_population(
        &self,
        mesh: &CubedSphere,
        q_cmb_w: f64,
        cmb_anomaly_k: &[f64],
    ) -> DeepTimeResult<PlumePopulation> {
        let n = mesh.cell_count();
        if cmb_anomaly_k.len() != n || self.cell_keys.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "initial plume population: cmb_anomaly_k has {} values, engine {} keys, mesh {n} cells",
                cmb_anomaly_k.len(),
                self.cell_keys.len()
            )));
        }
        if !(q_cmb_w.is_finite() && q_cmb_w >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "initial plume population needs finite q_cmb_w >= 0",
            ));
        }
        let p = &self.params;
        let n_target = p.cmb_heat_fraction * q_cmb_w / p.mean_plume_heat_w;
        if !(n_target.is_finite() && n_target > 0.0) {
            return Ok(PlumePopulation::default());
        }
        let a_max = cmb_anomaly_k
            .iter()
            .fold(f64::NEG_INFINITY, |m, &a| m.max(a));
        let weights: Vec<f64> = cmb_anomaly_k
            .iter()
            .zip(&mesh.area_m2)
            .map(|(&a, &area)| area * ((a - a_max) / p.hot_anomaly_scale_k).exp())
            .collect();
        let norm: f64 = weights.iter().sum();
        if !(norm.is_finite() && norm > 0.0) {
            return Ok(PlumePopulation::default());
        }
        let target_count = (n_target.round() as usize).min(n);
        // Keyed weighted sampling without replacement (Efraimidis-Spirakis priority keys) so
        // plumes are distributed across hot CMB upwellings deterministically at any resolution.
        let mut ranked: Vec<(f64, usize)> = (0..n)
            .filter_map(|c| {
                let w = weights[c] / norm;
                if w <= 0.0 {
                    return None;
                }
                let rng = Philox4x64::new(
                    self.world_seed,
                    "mantle.plume.init",
                    self.cell_keys[c],
                    0,
                );
                let u = rng.f64(DRAW_HAZARD).clamp(1e-15, 1.0 - 1e-15);
                let key = -u.ln() / w;
                Some((key, c))
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

        let mut pop = PlumePopulation::default();
        // Enforce a gentle angular spacing (~12 deg) between initial plumes so multiple tails do
        // not stack on the exact same cell at t = 0.
        let min_cos = (12.0_f64.to_radians()).cos();
        for &(_, c) in &ranked {
            if pop.plumes.len() >= target_count {
                break;
            }
            if pop
                .plumes
                .iter()
                .any(|existing| dot3(existing.pos_unit, mesh.pos[c]) > min_cos)
            {
                continue;
            }
            let rng = Philox4x64::new(self.world_seed, "mantle.plume.init", self.cell_keys[c], 1);
            let ang = mesh.cell_spacing_m(c) / mesh.radius_m();
            let jitter = add3(
                scale3(mesh.east[c], (rng.f64(DRAW_JITTER_X) - 0.5) * ang),
                scale3(mesh.north[c], (rng.f64(DRAW_JITTER_Y) - 0.5) * ang),
            );
            let pos_unit = try_normalize3(add3(mesh.pos[c], jitter)).unwrap_or(mesh.pos[c]);
            let axis = try_normalize3([
                rng.standard_normal(DRAW_AXIS_X),
                rng.standard_normal(DRAW_AXIS_Y),
                rng.standard_normal(DRAW_AXIS_Z),
            ])
            .unwrap_or([0.0, 1.0, 0.0]);
            let lifetime_s = lerp(p.lifetime_s, rng.f64(DRAW_LIFETIME));
            let ascent_time_s = lerp(p.ascent_time_s, rng.f64(DRAW_ASCENT));
            let burst_duration_s = lerp(p.burst_duration_s, rng.f64(DRAW_BURST));
            // Sample an existing age across [0.05, 0.85] of lifetime so most initial plumes are
            // mature active hotspot tails while some are still ascending.
            let age_frac = 0.05 + 0.80 * rng.f64(DRAW_BIRTH_OFFSET);
            let age_s = age_frac * lifetime_s;
            let lip_erupted = age_s >= ascent_time_s;
            let plume = MantlePlume {
                id: StableId::derive_u64("mantle.plume.init", self.world_seed, 0, self.cell_keys[c]),
                pos_unit,
                birth_time_s: -age_s,
                lifetime_s,
                ascent_time_s,
                head_radius_m: lerp(p.head_radius_m, rng.f64(DRAW_HEAD_RADIUS)),
                delta_t_plume_k: lerp(p.excess_temperature_k, rng.f64(DRAW_EXCESS_T)),
                lip_volume_m3: lerp(p.lip_volume_m3, rng.f64(DRAW_LIP_VOLUME)),
                burst_duration_s,
                tail_volume_flux_m3_s: lerp(p.tail_volume_flux_m3_s, rng.f64(DRAW_TAIL_FLUX)),
                drift_axis: axis,
                drift_rate_rad_s: lerp(p.drift_speed_m_s, rng.f64(DRAW_DRIFT_SPEED))
                    / mesh.radius_m(),
                lip_erupted,
            };
            pop.total_born += 1;
            if lip_erupted {
                pop.total_lips += 1;
            }
            pop.plumes.push(plume);
        }
        Ok(pop)
    }

    /// Advances the population over `[t_start, t_start + dt]`: drift, LIP arrivals, deaths, then
    /// nucleation. Returns the causal events in deterministic order.
    pub fn step<E: Executor>(
        &self,
        pop: &mut PlumePopulation,
        mesh: &CubedSphere,
        exec: &E,
        cancel: &CancelToken,
        input: &PlumeStep<'_>,
    ) -> DeepTimeResult<Vec<CausalEvent>> {
        let n = mesh.cell_count();
        if input.cmb_anomaly_k.len() != n || self.cell_keys.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "plume step: cmb_anomaly_k has {} values, engine {} keys, mesh {n} cells",
                input.cmb_anomaly_k.len(),
                self.cell_keys.len()
            )));
        }
        if !(input.dt_s.is_finite()
            && input.dt_s > 0.0
            && input.t_start_s.is_finite()
            && input.q_cmb_w.is_finite()
            && input.q_cmb_w >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "plume step needs finite t_start, dt > 0 and q_cmb >= 0",
            ));
        }
        if let Some(i) = input.cmb_anomaly_k.iter().position(|a| !a.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "cmb_anomaly_k[{i}] is not finite"
            )));
        }
        let t_end = input.t_start_s + input.dt_s;
        let mut events = Vec::new();
        self.advance_existing(pop, input, t_end, &mut events);
        self.nucleate(pop, mesh, exec, cancel, input, &mut events)?;
        Ok(events)
    }

    fn event(
        &self,
        kind: &str,
        plume: &MantlePlume,
        epoch: u64,
        sim_time_s: f64,
        payload: serde_json::Value,
    ) -> CausalEvent {
        let mut key = plume.id.0.to_le_bytes().to_vec();
        key.extend_from_slice(kind.as_bytes());
        CausalEvent {
            stable_id: StableId::derive(kind, self.world_seed, epoch, &key),
            kind: kind.to_string(),
            era: SimEra::DeepTime,
            epoch,
            sim_time_s,
            pos_unit: Some(plume.pos_unit),
            causes: if kind == EVENT_PLUME_BIRTH {
                Vec::new()
            } else {
                vec![plume.id]
            },
            payload,
        }
    }

    fn advance_existing(
        &self,
        pop: &mut PlumePopulation,
        input: &PlumeStep<'_>,
        t_end: f64,
        events: &mut Vec<CausalEvent>,
    ) {
        let mut survivors = Vec::with_capacity(pop.plumes.len());
        for mut plume in std::mem::take(&mut pop.plumes) {
            plume.pos_unit = rotate_about(
                plume.pos_unit,
                plume.drift_axis,
                plume.drift_rate_rad_s * input.dt_s,
            );
            let arrival = plume.birth_time_s + plume.ascent_time_s;
            if !plume.lip_erupted && arrival <= t_end {
                plume.lip_erupted = true;
                pop.total_lips += 1;
                events.push(self.event(
                    EVENT_LIP_ERUPTION,
                    &plume,
                    input.epoch,
                    arrival,
                    serde_json::json!({
                        "volume_m3": plume.lip_volume_m3,
                        "burst_duration_s": plume.burst_duration_s,
                        "head_radius_m": plume.head_radius_m,
                        "delta_t_plume_k": plume.delta_t_plume_k,
                    }),
                ));
            }
            let death = plume.birth_time_s + plume.lifetime_s;
            if death <= t_end {
                pop.total_died += 1;
                events.push(self.event(
                    EVENT_PLUME_DEATH,
                    &plume,
                    input.epoch,
                    death,
                    serde_json::json!({ "age_s": plume.lifetime_s }),
                ));
            } else {
                survivors.push(plume);
            }
        }
        pop.plumes = survivors;
    }

    fn nucleate<E: Executor>(
        &self,
        pop: &mut PlumePopulation,
        mesh: &CubedSphere,
        exec: &E,
        cancel: &CancelToken,
        input: &PlumeStep<'_>,
        events: &mut Vec<CausalEvent>,
    ) -> DeepTimeResult<()> {
        let p = &self.params;
        let mean_life = 0.5 * (p.lifetime_s[0] + p.lifetime_s[1]);
        let n_target = p.cmb_heat_fraction * input.q_cmb_w / p.mean_plume_heat_w;
        let expected = n_target * input.dt_s / mean_life;
        if expected == 0.0 {
            return Ok(());
        }
        let a_max = input
            .cmb_anomaly_k
            .iter()
            .fold(f64::NEG_INFINITY, |m, &a| m.max(a));
        let weights: Vec<f64> = input
            .cmb_anomaly_k
            .iter()
            .zip(&mesh.area_m2)
            .map(|(&a, &area)| area * ((a - a_max) / p.hot_anomaly_scale_k).exp())
            .collect();
        let norm: f64 = weights.iter().sum();
        let nucleation = |c: usize| {
            Philox4x64::new(
                self.world_seed,
                NUCLEATE_STREAM,
                self.cell_keys[c],
                input.epoch,
            )
        };
        let hit = exec.par_map(mesh.cell_count(), 256, cancel, &|c| {
            let prob = expected * weights[c] / norm;
            if prob > 1.0 {
                return Err(DeepTimeError::invalid_config(format!(
                    "plume nucleation probability {prob} > 1 at cell {c}: dt too large for the hazard"
                )));
            }
            Ok(nucleation(c).f64(DRAW_HAZARD) < prob)
        })?;
        for c in hit.iter().enumerate().filter_map(|(c, &h)| h.then_some(c)) {
            let rng = nucleation(c);
            let ang = mesh.cell_spacing_m(c) / mesh.radius_m();
            let jitter = add3(
                scale3(mesh.east[c], (rng.f64(DRAW_JITTER_X) - 0.5) * ang),
                scale3(mesh.north[c], (rng.f64(DRAW_JITTER_Y) - 0.5) * ang),
            );
            let pos_unit = try_normalize3(add3(mesh.pos[c], jitter)).ok_or_else(|| {
                DeepTimeError::numerical_divergence(
                    "mantle.plumes",
                    input.epoch,
                    "degenerate plume position",
                )
            })?;
            let axis = try_normalize3([
                rng.standard_normal(DRAW_AXIS_X),
                rng.standard_normal(DRAW_AXIS_Y),
                rng.standard_normal(DRAW_AXIS_Z),
            ])
            .ok_or_else(|| {
                DeepTimeError::numerical_divergence(
                    "mantle.plumes",
                    input.epoch,
                    "degenerate drift axis",
                )
            })?;
            let plume = MantlePlume {
                id: StableId::derive_u64(
                    "mantle.plume",
                    self.world_seed,
                    input.epoch,
                    self.cell_keys[c],
                ),
                pos_unit,
                birth_time_s: input.t_start_s + rng.f64(DRAW_BIRTH_OFFSET) * input.dt_s,
                lifetime_s: lerp(p.lifetime_s, rng.f64(DRAW_LIFETIME)),
                ascent_time_s: lerp(p.ascent_time_s, rng.f64(DRAW_ASCENT)),
                head_radius_m: lerp(p.head_radius_m, rng.f64(DRAW_HEAD_RADIUS)),
                delta_t_plume_k: lerp(p.excess_temperature_k, rng.f64(DRAW_EXCESS_T)),
                lip_volume_m3: lerp(p.lip_volume_m3, rng.f64(DRAW_LIP_VOLUME)),
                burst_duration_s: lerp(p.burst_duration_s, rng.f64(DRAW_BURST)),
                tail_volume_flux_m3_s: lerp(p.tail_volume_flux_m3_s, rng.f64(DRAW_TAIL_FLUX)),
                drift_axis: axis,
                drift_rate_rad_s: lerp(p.drift_speed_m_s, rng.f64(DRAW_DRIFT_SPEED))
                    / mesh.radius_m(),
                lip_erupted: false,
            };
            events.push(self.event(
                EVENT_PLUME_BIRTH,
                &plume,
                input.epoch,
                plume.birth_time_s,
                serde_json::json!({
                    "delta_t_plume_k": plume.delta_t_plume_k,
                    "lifetime_s": plume.lifetime_s,
                    "ascent_time_s": plume.ascent_time_s,
                    "source_cell": c,
                }),
            ));
            pop.total_born += 1;
            pop.plumes.push(plume);
        }
        Ok(())
    }
}

impl PlumePopulation {
    /// Surface expression of every plume at `time_s`.
    pub fn surface_expression(&self, time_s: f64) -> Vec<PlumeSurfaceFlux> {
        self.plumes
            .iter()
            .map(|p| {
                let phase = p.phase_at(time_s);
                PlumeSurfaceFlux {
                    id: p.id,
                    pos_unit: p.pos_unit,
                    phase,
                    head_radius_m: p.head_radius_m,
                    delta_t_plume_k: p.delta_t_plume_k,
                    magma_flux_m3_s: match phase {
                        PlumePhase::Ascending => 0.0,
                        PlumePhase::HeadBurst => p.lip_volume_m3 / p.burst_duration_s,
                        PlumePhase::Tail => p.tail_volume_flux_m3_s,
                    },
                }
            })
            .collect()
    }

    /// Plume swell temperature anomaly (K) per cell: a Gaussian of the head radius with the
    /// excess temperature once the head has arrived, reduced to `tail_swell_fraction` in the tail.
    pub fn swell_anomaly_k(
        &self,
        mesh: &CubedSphere,
        params: &PlumeParams,
        time_s: f64,
    ) -> Vec<f64> {
        let mut out = vec![0.0; mesh.cell_count()];
        for p in &self.plumes {
            let amplitude = match p.phase_at(time_s) {
                PlumePhase::Ascending => continue,
                PlumePhase::HeadBurst => p.delta_t_plume_k,
                PlumePhase::Tail => params.tail_swell_fraction * p.delta_t_plume_k,
            };
            for (c, o) in out.iter_mut().enumerate() {
                let d = geodesic_angle(mesh.pos[c], p.pos_unit) * mesh.radius_m() / p.head_radius_m;
                *o += amplitude * (-d * d).exp();
            }
        }
        out
    }
}
