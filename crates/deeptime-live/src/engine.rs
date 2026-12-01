// SPDX-License-Identifier: MPL-2.0
//! `LiveDynamicsEngine`: daily seasonal snow / sea-ice thermodynamics, stratospheric aerosol
//! forcing, magma thermal pulses, and CFL-substepped conservative donor-cell tracer transport
//! across the cubed-sphere seams.
//!
//! All state is `f64` internally (exact checkpoint round-trip, tight mass closure); published
//! snapshots are `f32`. One simulated day is one thermodynamic step; tracer transport substeps
//! so that the exact donor-cell Courant number `cfl = dt * sum(outward Q) / area` of every cell
//! stays `<= MAX_COURANT` (Astra review P2).

use crate::overlay::{
    ColumnOverlay, ColumnTracer, LiveAction, LiveBaseline, LiveCommand, LiveGridSpec,
    LiveOverlaySnapshot, LiveTopology, MagmaPulse, STEFAN_BOLTZMANN, TracerClass, TracerLayer,
    TracerSpec, WindSource, angle_between, dot, glow_from_flux, norm,
};
use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetId};
use std::f64::consts::PI;
use std::sync::Arc;

/// Maximum donor-cell Courant number per transport substep.
pub const MAX_COURANT: f64 = 0.45;
/// Seconds per simulated day.
pub const DAY_S: f64 = 86_400.0;
/// Upper bound on transport substeps per day; beyond this the baseline wind is rejected.
pub const MAX_SUBSTEPS_PER_DAY: u32 = 1_000_000;
/// Relative tracer mass-closure tolerance enforced after every step.
pub const CONSERVATION_TOL: f64 = 1e-9;

/// Seasonal temperature gain per unit of daily-mean-insolation anomaly (K per `S/S0`).
const SEASONAL_GAIN_K: f64 = 75.0;
/// Ocean damping of the seasonal swing (large heat capacity).
const OCEAN_SEASONAL_DAMPING: f64 = 0.35;
const LAND_TAU_DAYS: f64 = 10.0;
const OCEAN_TAU_DAYS: f64 = 40.0;
/// Freezing point of seawater (K) and of snow (K).
const T_SEAICE_K: f64 = 271.35;
const T_SNOW_K: f64 = 273.15;
// Semtner zero-layer ice constants.
const K_ICE: f64 = 2.03;
const K_SNOW: f64 = 0.31;
const RHO_ICE: f64 = 917.0;
const L_FUSION: f64 = 3.34e5;
const ICE_MAX_M: f64 = 6.0;
const SNOW_MAX_M: f64 = 12.0;
const SNOW_PER_LIQUID: f64 = 8.0;
const SNOW_MELT_M_PER_K_DAY: f64 = 0.028;
const ICE_MELT_M_PER_K_DAY: f64 = 0.01;
// Toon / Robock aerosol scaling (see crate docs).
const TAU_PER_TG: f64 = 0.012;
const TAU_ADD_MAX: f64 = 4.0;
const TAU_MAX: f64 = 5.0;
const AEROSOL_EXTINCTION: f64 = 0.55;
const SOLAR_MULT_MAX: f64 = 20.0;
/// Pulses whose flux decayed below this (W/m^2) are dropped (visually and thermally nil).
const PULSE_PRUNE_W_M2: f64 = 1e-3;

/// Per-step diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepStats {
    /// Transport substeps used for the last day.
    pub substeps: u32,
    /// Max cell Courant number over the whole day (`dt_day * max out-rate`), before substepping.
    pub max_daily_cfl: f64,
    /// Max cell Courant number per substep (`<= MAX_COURANT`).
    pub max_substep_cfl: f64,
}

/// Mass-closure ledger of one tracer (kg).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TracerInventory {
    pub released_kg: f64,
    pub airborne_kg: f64,
    pub deposited_kg: f64,
    pub decayed_kg: f64,
}

impl TracerInventory {
    /// `|airborne + deposited + decayed - released| / max(released, 1 kg)`.
    pub fn relative_residual(&self) -> f64 {
        let gap = self.airborne_kg + self.deposited_kg + self.decayed_kg - self.released_kg;
        gap.abs() / self.released_kg.max(1.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TracerState {
    pub spec: TracerSpec,
    /// Airborne mass per cell (kg).
    pub air: Vec<f64>,
    /// Deposited (ground) mass per cell (kg).
    pub dep: Vec<f64>,
    pub released: f64,
    pub decayed: f64,
}

/// Isolated live overlay solver (see module docs).
#[derive(Debug)]
pub struct LiveDynamicsEngine {
    pub(crate) baseline: LiveBaseline,
    pub(crate) topo: Arc<LiveTopology>,
    pub(crate) tracers: Vec<TracerState>,
    pub(crate) temp_k: Vec<f64>,
    pub(crate) snow_m: Vec<f64>,
    pub(crate) ice_m: Vec<f64>,
    pub(crate) aerosol_tau: f64,
    pub(crate) aerosol_decay_days: f64,
    pub(crate) solar_mult: f64,
    pub(crate) pulses: Vec<MagmaPulse>,
    pub(crate) pending: Vec<LiveCommand>,
    pub(crate) overlay_epoch: u64,
    pub(crate) elapsed_days: u64,
    pub(crate) accepted_seq: u64,
    // derived from the baseline (rebuilt on load, never serialized)
    pub(crate) area_m2: Vec<f64>,
    pub(crate) annual_insol: Vec<f64>,
    pub(crate) edge_q: Vec<f64>,
    pub(crate) out_rate: Vec<f64>,
    pub(crate) last_stats: StepStats,
}

/// Daily-mean top-of-atmosphere insolation as a fraction of the solar constant.
fn insolation_factor(lat: f64, decl: f64) -> f64 {
    let x = -lat.tan() * decl.tan();
    let h0 = if x >= 1.0 {
        0.0
    } else if x <= -1.0 {
        PI
    } else {
        x.acos()
    };
    (h0 * lat.sin() * decl.sin() + lat.cos() * decl.cos() * h0.sin()) / PI
}

impl LiveDynamicsEngine {
    /// Builds an engine over `baseline` with an initial tracer registry. The baseline is copied
    /// (it is tiny); no `ReadModel` is ever referenced.
    pub fn new(baseline: LiveBaseline, tracers: Vec<TracerSpec>) -> DeepTimeResult<Self> {
        baseline.validate()?;
        let topo = Arc::new(LiveTopology::build(baseline.grid)?);
        let n = baseline.grid.cell_count();
        let mut eng = Self {
            baseline,
            topo,
            tracers: Vec::new(),
            temp_k: vec![0.0; n],
            snow_m: vec![0.0; n],
            ice_m: vec![0.0; n],
            aerosol_tau: 0.0,
            aerosol_decay_days: 365.25,
            solar_mult: 1.0,
            pulses: Vec::new(),
            pending: Vec::new(),
            overlay_epoch: 0,
            elapsed_days: 0,
            accepted_seq: 0,
            area_m2: Vec::new(),
            annual_insol: Vec::new(),
            edge_q: Vec::new(),
            out_rate: Vec::new(),
            last_stats: StepStats::default(),
        };
        for t in tracers {
            eng.register_tracer(t)?;
        }
        eng.derive()?;
        eng.initialize_state();
        Ok(eng)
    }

    /// Rebuilds the tables that are pure functions of the baseline.
    pub(crate) fn derive(&mut self) -> DeepTimeResult<()> {
        let b = &self.baseline;
        let topo = &self.topo;
        let n = b.grid.cell_count();
        self.area_m2 = topo.area_m2(b.planet_radius_m);

        // annual-mean insolation per cell (64 samples of the orbit)
        let samples = 64;
        let mut annual = vec![0.0; n];
        for s in 0..samples {
            let phase = 2.0 * PI * (s as f64 + 0.5) / samples as f64;
            let decl = (b.obliquity_rad.sin() * phase.sin()).asin();
            for (a, &lat) in annual.iter_mut().zip(&topo.lat_rad) {
                *a += insolation_factor(lat, decl) / samples as f64;
            }
        }
        self.annual_insol = annual;

        // face-and-seam-resolved edge fluxes Q (m^2/s), positive a -> b
        let wind3 = |c: usize| -> [f64; 3] {
            let (u, v) = (b.wind_east_m_s[c] as f64, b.wind_north_m_s[c] as f64);
            let (e, nn) = (topo.east[c], topo.north[c]);
            [
                u * e[0] + v * nn[0],
                u * e[1] + v * nn[1],
                u * e[2] + v * nn[2],
            ]
        };
        let mut q = Vec::with_capacity(topo.edges.len());
        let mut out_q = vec![0.0f64; n];
        for e in &topo.edges {
            let (wa, wb) = (wind3(e.a as usize), wind3(e.b as usize));
            let um = [
                0.5 * (wa[0] + wb[0]),
                0.5 * (wa[1] + wb[1]),
                0.5 * (wa[2] + wb[2]),
            ];
            let flux = dot(um, e.normal) * e.length_unit * b.planet_radius_m;
            if flux >= 0.0 {
                out_q[e.a as usize] += flux;
            } else {
                out_q[e.b as usize] -= flux;
            }
            q.push(flux);
        }
        self.out_rate = out_q
            .iter()
            .zip(&self.area_m2)
            .map(|(o, a)| o / a)
            .collect();
        self.edge_q = q;
        Ok(())
    }

    fn initialize_state(&mut self) {
        let b = &self.baseline;
        let decl0 = 0.0; // day 0 is the vernal equinox
        for i in 0..b.grid.cell_count() {
            let land = b.land_frac[i] >= 0.5;
            let seasonal = self.seasonal_offset_k(i, decl0, land);
            let t = (b.mean_temp_k[i] as f64 + seasonal).clamp(3.0, 5000.0);
            self.temp_k[i] = t;
            if land {
                self.snow_m[i] = ((T_SNOW_K - t) / 15.0).clamp(0.0, 1.0) * 1.5;
            } else {
                self.ice_m[i] = ((T_SEAICE_K - t) / 10.0).clamp(0.0, 1.0) * 2.5;
            }
        }
    }

    fn seasonal_offset_k(&self, i: usize, decl: f64, land: bool) -> f64 {
        let f = insolation_factor(self.topo.lat_rad[i], decl);
        let anomaly = f - self.annual_insol[i];
        SEASONAL_GAIN_K * anomaly * if land { 1.0 } else { OCEAN_SEASONAL_DAMPING }
    }

    // ----- accessors ---------------------------------------------------------------------

    pub fn baseline(&self) -> &LiveBaseline {
        &self.baseline
    }

    pub fn planet_id(&self) -> PlanetId {
        self.baseline.planet_id
    }

    pub fn grid(&self) -> LiveGridSpec {
        self.baseline.grid
    }

    pub fn overlay_epoch(&self) -> u64 {
        self.overlay_epoch
    }

    pub fn elapsed_days(&self) -> u64 {
        self.elapsed_days
    }

    /// Highest accepted (contiguous) command sequence number.
    pub fn accepted_cmd_seq(&self) -> u64 {
        self.accepted_seq
    }

    /// Highest `s` such that every command with `seq <= s` has taken effect.
    pub fn applied_cmd_seq(&self) -> u64 {
        self.pending
            .iter()
            .map(|c| c.seq)
            .min()
            .map_or(self.accepted_seq, |m| m - 1)
    }

    pub fn last_step_stats(&self) -> StepStats {
        self.last_stats
    }

    pub fn wind_source(&self) -> WindSource {
        self.baseline.wind_source
    }

    pub fn tracer_names(&self) -> Vec<&str> {
        self.tracers.iter().map(|t| t.spec.name.as_str()).collect()
    }

    // ----- tracers -----------------------------------------------------------------------

    /// Registers a tracer. Re-registering an identical spec is a no-op; registering a different
    /// spec under an existing name is an explicit `InvalidConfig`.
    pub fn register_tracer(&mut self, spec: TracerSpec) -> DeepTimeResult<()> {
        spec.validate()?;
        if let Some(existing) = self.tracers.iter().find(|t| t.spec.name == spec.name) {
            return if existing.spec == spec {
                Ok(())
            } else {
                Err(DeepTimeError::invalid_config(format!(
                    "tracer '{}' is already registered with different parameters",
                    spec.name
                )))
            };
        }
        let n = self.baseline.grid.cell_count();
        self.tracers.push(TracerState {
            spec,
            air: vec![0.0; n],
            dep: vec![0.0; n],
            released: 0.0,
            decayed: 0.0,
        });
        Ok(())
    }

    fn tracer_index(&self, name: &str) -> DeepTimeResult<usize> {
        self.tracers
            .iter()
            .position(|t| t.spec.name == name)
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!(
                    "unknown tracer '{name}' (registered: {:?}); register it with register_tracer first",
                    self.tracer_names()
                ))
            })
    }

    /// Mass inventory of a registered tracer (explicit error for unknown names).
    pub fn tracer_inventory(&self, name: &str) -> DeepTimeResult<TracerInventory> {
        let t = &self.tracers[self.tracer_index(name)?];
        Ok(TracerInventory {
            released_kg: t.released,
            airborne_kg: t.air.iter().sum(),
            deposited_kg: t.dep.iter().sum(),
            decayed_kg: t.decayed,
        })
    }

    // ----- commands ----------------------------------------------------------------------

    fn check_unit_pos(pos: [f64; 3], what: &str) -> DeepTimeResult<()> {
        if pos.iter().any(|c| !c.is_finite()) || (norm(pos) - 1.0).abs() > 1e-6 {
            return Err(DeepTimeError::invalid_config(format!(
                "{what}: pos_unit must be a finite unit vector"
            )));
        }
        Ok(())
    }

    fn validate_action(&self, action: &LiveAction) -> DeepTimeResult<()> {
        match action {
            LiveAction::SolarFluxMultiplier { factor } => {
                if !factor.is_finite() || *factor <= 0.0 || *factor as f64 > SOLAR_MULT_MAX {
                    return Err(DeepTimeError::invalid_config(format!(
                        "solar flux factor must be in (0, {SOLAR_MULT_MAX}], got {factor}"
                    )));
                }
            }
            LiveAction::StratosphericAerosol { mass_tg, tau_days } => {
                if !mass_tg.is_finite()
                    || *mass_tg < 0.0
                    || !tau_days.is_finite()
                    || *tau_days <= 0.0
                {
                    return Err(DeepTimeError::invalid_config(
                        "aerosol mass_tg must be >= 0 and tau_days > 0 (finite)",
                    ));
                }
            }
            LiveAction::PointRelease {
                pos_unit,
                tracer,
                mass_kg,
            } => {
                Self::check_unit_pos(*pos_unit, "point release")?;
                if !mass_kg.is_finite() || *mass_kg <= 0.0 {
                    return Err(DeepTimeError::invalid_config(
                        "point release mass_kg must be finite and > 0",
                    ));
                }
                self.tracer_index(tracer)?;
            }
            LiveAction::MagmaThermalPulse {
                pos_unit,
                radius_m,
                heat_w_m2,
                decay_days,
            } => {
                Self::check_unit_pos(*pos_unit, "magma pulse")?;
                if !radius_m.is_finite()
                    || *radius_m <= 0.0
                    || !heat_w_m2.is_finite()
                    || *heat_w_m2 <= 0.0
                    || !decay_days.is_finite()
                    || *decay_days <= 0.0
                {
                    return Err(DeepTimeError::invalid_config(
                        "magma pulse radius_m, heat_w_m2 and decay_days must be finite and > 0",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Accepts a sequenced command.
    ///
    /// * `seq <= accepted` : already delivered, **documented no-op** (idempotent redelivery; the
    ///   payload of a redelivered `seq` is not compared).
    /// * `seq == accepted + 1` : validated and queued; it takes effect at the start of the day
    ///   `effective_day` (during `step_days`).
    /// * `seq > accepted + 1` (gap/out of order), invalid payload, unknown tracer, or an
    ///   `effective_day` in the past : `InvalidConfig`, and no state changes.
    pub fn apply_command(&mut self, cmd: LiveCommand) -> DeepTimeResult<()> {
        if cmd.seq == 0 {
            return Err(DeepTimeError::invalid_config(
                "command seq must be >= 1 (0 is reserved for 'none applied')",
            ));
        }
        if cmd.seq <= self.accepted_seq {
            return Ok(());
        }
        if cmd.seq != self.accepted_seq + 1 {
            return Err(DeepTimeError::invalid_config(format!(
                "out-of-order command seq {} (expected {})",
                cmd.seq,
                self.accepted_seq + 1
            )));
        }
        if cmd.effective_day < self.elapsed_days {
            return Err(DeepTimeError::invalid_config(format!(
                "command seq {} effective_day {} is before elapsed day {}",
                cmd.seq, cmd.effective_day, self.elapsed_days
            )));
        }
        self.validate_action(&cmd.action)?;
        self.accepted_seq = cmd.seq;
        self.pending.push(cmd);
        Ok(())
    }

    fn apply_due_commands(&mut self) -> DeepTimeResult<()> {
        let day = self.elapsed_days;
        let mut due: Vec<LiveCommand> = Vec::new();
        self.pending.retain(|c| {
            if c.effective_day <= day {
                due.push(c.clone());
                false
            } else {
                true
            }
        });
        due.sort_by_key(|c| c.seq);
        for c in due {
            self.apply_action(&c.action)?;
        }
        Ok(())
    }

    fn apply_action(&mut self, action: &LiveAction) -> DeepTimeResult<()> {
        match action {
            LiveAction::SolarFluxMultiplier { factor } => self.solar_mult = *factor as f64,
            LiveAction::StratosphericAerosol { mass_tg, tau_days } => {
                let add = (*mass_tg as f64 * TAU_PER_TG).min(TAU_ADD_MAX);
                let total = (self.aerosol_tau + add).min(TAU_MAX);
                if total > 0.0 {
                    // optical-depth-weighted e-folding time of the mixed burden
                    self.aerosol_decay_days = (self.aerosol_tau * self.aerosol_decay_days
                        + add * *tau_days as f64)
                        / (self.aerosol_tau + add);
                }
                self.aerosol_tau = total;
            }
            LiveAction::PointRelease {
                pos_unit,
                tracer,
                mass_kg,
            } => self.release(*pos_unit, tracer, *mass_kg)?,
            LiveAction::MagmaThermalPulse {
                pos_unit,
                radius_m,
                heat_w_m2,
                decay_days,
            } => self.pulses.push(MagmaPulse {
                pos_unit: *pos_unit,
                radius_m: *radius_m,
                heat_w_m2: *heat_w_m2 as f64,
                decay_days: *decay_days as f64,
                start_day: self.elapsed_days,
            }),
        }
        Ok(())
    }

    /// Distributes `mass_kg` over cells with an area-normalized Gaussian of one cell width, so
    /// the release is mass-exact.
    fn release(&mut self, pos: [f64; 3], tracer: &str, mass_kg: f64) -> DeepTimeResult<()> {
        let ti = self.tracer_index(tracer)?;
        let sigma = FRAC_PI_2_F64 / self.baseline.grid.n_d() as f64;
        let mut w = vec![0.0f64; self.area_m2.len()];
        let mut wsum = 0.0;
        for (i, c) in self.topo.center.iter().enumerate() {
            let d = angle_between(*c, pos);
            if d < 3.0 * sigma {
                let g = (-0.5 * (d / sigma).powi(2)).exp() * self.area_m2[i];
                w[i] = g;
                wsum += g;
            }
        }
        if wsum <= 0.0 {
            return Err(DeepTimeError::numerical_divergence(
                "live.release",
                self.overlay_epoch,
                "release footprint has zero weight",
            ));
        }
        let t = &mut self.tracers[ti];
        for (a, g) in t.air.iter_mut().zip(&w) {
            *a += mass_kg * g / wsum;
        }
        t.released += mass_kg;
        Ok(())
    }

    // ----- stepping ----------------------------------------------------------------------

    /// Advances `days` simulated days (one thermodynamic step and one substepped transport
    /// integration per day) and publishes the resulting immutable snapshot. `days == 0` just
    /// publishes the current state.
    pub fn step_days(&mut self, days: u32) -> DeepTimeResult<Arc<LiveOverlaySnapshot>> {
        for _ in 0..days {
            self.step_one_day()?;
        }
        Ok(Arc::new(self.snapshot()))
    }

    fn step_one_day(&mut self) -> DeepTimeResult<()> {
        self.apply_due_commands()?;
        self.update_thermo();
        self.advect_tracers()?;
        self.aerosol_tau *= (-1.0 / self.aerosol_decay_days).exp();
        self.elapsed_days += 1;
        self.overlay_epoch += 1;
        let day = self.elapsed_days;
        self.pulses.retain(|p| {
            p.heat_w_m2 * (-(day.saturating_sub(p.start_day) as f64) / p.decay_days).exp()
                >= PULSE_PRUNE_W_M2
        });
        Ok(())
    }

    /// Surface heat flux (W/m^2) into each cell from active magma pulses on `day`.
    fn magma_flux_per_cell(&self, day: u64) -> Vec<f64> {
        let mut q = vec![0.0f64; self.area_m2.len()];
        let r = self.baseline.planet_radius_m;
        for p in &self.pulses {
            let host = self.baseline.grid.locate(p.pos_unit);
            for (i, c) in self.topo.center.iter().enumerate() {
                let mut w = p.flux_at(angle_between(*c, p.pos_unit), r, day);
                if i == host {
                    // sub-cell pulse: its footprint power spread over the host cell's area
                    let share = (PI * p.radius_m * p.radius_m / self.area_m2[i]).min(1.0);
                    w = w.max(p.flux_at(0.0, r, day) * share);
                }
                q[i] += w;
            }
        }
        q
    }

    fn update_thermo(&mut self) {
        let b = &self.baseline;
        let day = self.elapsed_days;
        let doy = (day as f64) % b.orbital_period_days;
        let decl = (b.obliquity_rad.sin() * (2.0 * PI * doy / b.orbital_period_days).sin()).asin();
        let s_eff = self.solar_mult * (-AEROSOL_EXTINCTION * self.aerosol_tau).exp();
        let rad = s_eff.powf(0.25);
        let magma = if self.pulses.is_empty() {
            Vec::new()
        } else {
            self.magma_flux_per_cell(day)
        };
        let a_land = 1.0 - (-1.0 / LAND_TAU_DAYS).exp();
        let a_ocean = 1.0 - (-1.0 / OCEAN_TAU_DAYS).exp();

        for i in 0..b.grid.cell_count() {
            let land = b.land_frac[i] >= 0.5;
            let seasonal = self.seasonal_offset_k(i, decl, land);
            let mut target = (b.mean_temp_k[i] as f64 + seasonal) * rad;
            if let Some(&q) = magma.get(i)
                && q > 0.0
            {
                target = (target.powi(4) + q / STEFAN_BOLTZMANN).powf(0.25);
            }
            let alpha = if land { a_land } else { a_ocean };
            let t = (self.temp_k[i] + (target - self.temp_k[i]) * alpha).clamp(3.0, 5000.0);
            self.temp_k[i] = t;

            if land {
                if t < T_SNOW_K {
                    let add = b.precip_m_s[i] as f64 * DAY_S * SNOW_PER_LIQUID;
                    self.snow_m[i] = (self.snow_m[i] + add).min(SNOW_MAX_M);
                } else {
                    self.snow_m[i] =
                        (self.snow_m[i] - SNOW_MELT_M_PER_K_DAY * (t - T_SNOW_K)).max(0.0);
                }
            } else if t < T_SEAICE_K {
                // Semtner zero-layer conductive growth through ice (open water: 5 cm frazil seed)
                let h_eff = self.ice_m[i].max(0.05) + (K_ICE / K_SNOW) * self.snow_m[i];
                let growth = DAY_S * K_ICE * (T_SEAICE_K - t) / (RHO_ICE * L_FUSION * h_eff);
                self.ice_m[i] = (self.ice_m[i] + growth).min(ICE_MAX_M);
            } else {
                self.ice_m[i] = (self.ice_m[i] - ICE_MELT_M_PER_K_DAY * (t - T_SEAICE_K)).max(0.0);
            }
        }
    }

    fn advect_tracers(&mut self) -> DeepTimeResult<()> {
        let max_rate = self.out_rate.iter().cloned().fold(0.0f64, f64::max);
        let daily_cfl = DAY_S * max_rate;
        let need = (daily_cfl / MAX_COURANT).ceil().max(1.0);
        if !need.is_finite() || need > MAX_SUBSTEPS_PER_DAY as f64 {
            return Err(DeepTimeError::budget_exceeded(format!(
                "tracer transport needs {need} substeps/day (daily CFL {daily_cfl:.3e}) which exceeds {MAX_SUBSTEPS_PER_DAY}"
            )));
        }
        let nsub = need as u32;
        let dt_s = DAY_S / nsub as f64;
        let dt_day = 1.0 / nsub as f64;
        self.last_stats = StepStats {
            substeps: nsub,
            max_daily_cfl: daily_cfl,
            max_substep_cfl: dt_s * max_rate,
        };
        if self.tracers.is_empty() {
            return Ok(());
        }

        let n = self.area_m2.len();
        let topo = Arc::clone(&self.topo);
        let precip_m_day: Vec<f64> = self
            .baseline
            .precip_m_s
            .iter()
            .map(|&p| p as f64 * DAY_S)
            .collect();
        let mut delta = vec![0.0f64; n];
        for t in &mut self.tracers {
            let spec = &t.spec;
            let decay_mult = if spec.half_life_days > 0.0 {
                (-std::f64::consts::LN_2 * dt_day / spec.half_life_days).exp()
            } else {
                1.0
            };
            let sink_frac: Vec<f64> = precip_m_day
                .iter()
                .map(|&rain| {
                    1.0 - (-(spec.dry_dep_per_day + spec.wet_washout_per_m * rain) * dt_day).exp()
                })
                .collect();
            for _ in 0..nsub {
                delta.iter_mut().for_each(|d| *d = 0.0);
                for (e, &q) in topo.edges.iter().zip(&self.edge_q) {
                    let (a, b) = (e.a as usize, e.b as usize);
                    // donor-cell mass transfer in kg: Q [m^2/s] * dt [s] * c_donor [kg/m^2]
                    let moved = if q >= 0.0 {
                        q * dt_s * t.air[a] / self.area_m2[a]
                    } else {
                        q * dt_s * t.air[b] / self.area_m2[b]
                    };
                    delta[a] -= moved;
                    delta[b] += moved;
                }
                for i in 0..n {
                    let air = t.air[i] + delta[i];
                    let dep_add = air * sink_frac[i];
                    let mut air = air - dep_add;
                    let mut dep = t.dep[i] + dep_add;
                    if decay_mult != 1.0 {
                        t.decayed += (air + dep) * (1.0 - decay_mult);
                        air *= decay_mult;
                        dep *= decay_mult;
                    }
                    t.air[i] = air;
                    t.dep[i] = dep;
                }
            }
        }
        for t in &self.tracers {
            let inv = TracerInventory {
                released_kg: t.released,
                airborne_kg: t.air.iter().sum(),
                deposited_kg: t.dep.iter().sum(),
                decayed_kg: t.decayed,
            };
            let res = inv.relative_residual();
            if res.is_nan() || res > CONSERVATION_TOL {
                return Err(DeepTimeError::conservation_violation(
                    "live.tracer_transport",
                    self.overlay_epoch,
                    format!(
                        "tracer '{}' mass closure residual {res:.3e} exceeds {CONSERVATION_TOL:.1e}",
                        t.spec.name
                    ),
                ));
            }
        }
        Ok(())
    }

    // ----- snapshot ----------------------------------------------------------------------

    /// Builds the immutable snapshot of the current state.
    pub fn snapshot(&self) -> LiveOverlaySnapshot {
        let n = self.area_m2.len();
        let to32 = |v: &Vec<f64>| -> Vec<f32> { v.iter().map(|&x| x as f32).collect() };
        let q = if self.pulses.is_empty() {
            vec![0.0; n]
        } else {
            self.magma_flux_per_cell(self.elapsed_days)
        };
        let tracers = self
            .tracers
            .iter()
            .map(|t| TracerLayer {
                name: t.spec.name.clone(),
                class: t.spec.class,
                airborne_kg_m2: t
                    .air
                    .iter()
                    .zip(&self.area_m2)
                    .map(|(m, a)| (m / a) as f32)
                    .collect(),
                deposited_kg_m2: t
                    .dep
                    .iter()
                    .zip(&self.area_m2)
                    .map(|(m, a)| (m / a) as f32)
                    .collect(),
            })
            .collect();
        LiveOverlaySnapshot {
            grid: self.baseline.grid,
            planet_id: self.baseline.planet_id,
            planet_radius_m: self.baseline.planet_radius_m,
            overlay_epoch: self.overlay_epoch,
            elapsed_days: self.elapsed_days,
            applied_cmd_seq: self.applied_cmd_seq(),
            temp_k: to32(&self.temp_k),
            snow_depth_m: to32(&self.snow_m),
            sea_ice_m: to32(&self.ice_m),
            solar_flux_mult: vec![self.solar_mult as f32; n],
            aerosol_optical_depth: vec![self.aerosol_tau as f32; n],
            magma_glow: q.iter().map(|&f| glow_from_flux(f) as f32).collect(),
            tracers,
            magma_pulses: self.pulses.clone(),
        }
    }
}

const FRAC_PI_2_F64: f64 = std::f64::consts::FRAC_PI_2;

/// Idempotent target-state query: the overlay state of the column under `unit_dir` computed
/// purely from `snap` (nearest live cell, plus exact sub-cell magma). Chunk catch-up applies
/// this target state directly, so no historical diffs are ever replayed and querying twice, or
/// from any number of chunks, gives identical answers.
pub fn query_column(
    snap: &LiveOverlaySnapshot,
    unit_dir: [f64; 3],
) -> DeepTimeResult<ColumnOverlay> {
    if unit_dir.iter().any(|c| !c.is_finite()) || norm(unit_dir) < 1e-12 {
        return Err(DeepTimeError::invalid_config(
            "query_column: direction must be finite and non-zero",
        ));
    }
    let cell = snap.grid.locate(unit_dir);
    let dir = [
        unit_dir[0] / norm(unit_dir),
        unit_dir[1] / norm(unit_dir),
        unit_dir[2] / norm(unit_dir),
    ];
    let mut glow = snap.magma_glow[cell] as f64;
    if !snap.magma_pulses.is_empty() {
        let q: f64 = snap
            .magma_pulses
            .iter()
            .map(|p| {
                p.flux_at(
                    angle_between(dir, p.pos_unit),
                    snap.planet_radius_m,
                    snap.elapsed_days,
                )
            })
            .sum();
        glow = glow.max(glow_from_flux(q));
    }
    Ok(ColumnOverlay {
        cell: cell as u32,
        planet_id: snap.planet_id,
        overlay_epoch: snap.overlay_epoch,
        elapsed_days: snap.elapsed_days,
        snow_depth_m: snap.snow_depth_m[cell],
        sea_ice_m: snap.sea_ice_m[cell],
        temp_k: snap.temp_k[cell],
        magma_glow: glow as f32,
        aerosol_optical_depth: snap.aerosol_optical_depth[cell],
        solar_flux_mult: snap.solar_flux_mult[cell],
        tracers: snap
            .tracers
            .iter()
            .map(|t| ColumnTracer {
                name: t.name.clone(),
                class: t.class,
                airborne_kg_m2: t.airborne_kg_m2[cell],
                deposited_kg_m2: t.deposited_kg_m2[cell],
            })
            .collect(),
    })
}

impl TracerClass {
    pub(crate) fn to_u8(self) -> u8 {
        match self {
            Self::Fallout => 0,
            Self::Ash => 1,
            Self::Other => 2,
        }
    }

    pub(crate) fn from_u8(v: u8) -> DeepTimeResult<Self> {
        match v {
            0 => Ok(Self::Fallout),
            1 => Ok(Self::Ash),
            2 => Ok(Self::Other),
            _ => Err(DeepTimeError::corrupt_archive(format!(
                "unknown tracer class tag {v}"
            ))),
        }
    }
}
