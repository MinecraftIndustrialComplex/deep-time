// SPDX-License-Identifier: MPL-2.0
//! Material-cohort thermal history and time-ordered migration on an inverted seal horizon.

use crate::{fraction, nonnegative, positive, require};
use deeptime_model::{DeepTimeResult, StableId};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, BinaryHeap},
};

/// Number of parallel first-order EASY%Ro reactions.
const EASY_RO_CHANNELS: usize = 20;

/// Sweeney and Burnham (1990), table 1: stoichiometric weight of each reaction.
/// Also tabulated by Peace et al. (2015), table 3. The weights sum to 0.85; the
/// unreactive residual is deliberate. Renormalization changes the Ro calibration.
const WEIGHTS: [f64; EASY_RO_CHANNELS] = [
    0.03, 0.03, 0.04, 0.04, 0.05, 0.05, 0.06, 0.04, 0.04, 0.07, 0.06, 0.06, 0.06, 0.05, 0.05, 0.04,
    0.03, 0.02, 0.02, 0.01,
];

/// Sweeney and Burnham (1990), table 1: activation energies, 34 to 72 kcal/mol in 2 kcal steps.
const ACTIVATION_KCAL_MOL: [f64; EASY_RO_CHANNELS] = [
    34.0, 36.0, 38.0, 40.0, 42.0, 44.0, 46.0, 48.0, 50.0, 52.0, 54.0, 56.0, 58.0, 60.0, 62.0, 64.0,
    66.0, 68.0, 70.0, 72.0,
];

/// Common Arrhenius pre-exponential factor of every reaction (1/s).
const FREQUENCY_FACTOR_S_INV: f64 = 1.0e13;

/// Thermochemical calorie.
const JOULES_PER_KCAL: f64 = 4184.0;

/// Molar gas constant, J/(mol K), CODATA 2018 exact value.
const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;

/// `Ro = exp(RO_INTERCEPT + RO_SLOPE * F)` with `F` the weighted fraction reacted.
const RO_INTERCEPT: f64 = -1.6;
const RO_SLOPE: f64 = 3.7;

/// Oil window (Tissot and Welte 1984): generation starts at 0.55 %Ro and is
/// complete at 1.30 %Ro.
const OIL_WINDOW_START_RO_PCT: f64 = 0.55;
const OIL_WINDOW_END_RO_PCT: f64 = 1.30;

/// Fraction of each reaction's starting material still present. This array travels
/// with the source unit and can resume exactly across checkpoint boundaries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EasyRo {
    unreacted: [f64; EASY_RO_CHANNELS],
}

impl Default for EasyRo {
    fn default() -> Self {
        Self {
            unreacted: [1.0; EASY_RO_CHANNELS],
        }
    }
}

impl EasyRo {
    /// Exact isothermal first-order update for the accepted thermal interval:
    /// each channel decays by `exp(-A exp(-E / (R T)) dt)`.
    pub fn advance(&mut self, temperature_k: f64, dt_s: f64) -> DeepTimeResult<f64> {
        positive(temperature_k, "source temperature must be positive K")?;
        nonnegative(dt_s, "negative or nonfinite residence duration")?;
        for (remaining, activation_kcal_mol) in self.unreacted.iter_mut().zip(ACTIVATION_KCAL_MOL) {
            let energy_j_mol = activation_kcal_mol * JOULES_PER_KCAL;
            let rate_s_inv = FREQUENCY_FACTOR_S_INV
                * (-energy_j_mol / (GAS_CONSTANT_J_MOL_K * temperature_k)).exp();
            *remaining *= (-rate_s_inv * dt_s).exp();
        }
        Ok(self.reflectance_pct())
    }

    /// Vitrinite reflectance in percent, 0.20 when fresh and 4.69 when fully reacted.
    pub fn reflectance_pct(&self) -> f64 {
        let reacted: f64 = WEIGHTS
            .iter()
            .zip(self.unreacted)
            .map(|(weight, remaining)| weight * (1.0 - remaining))
            .sum();
        (RO_INTERCEPT + RO_SLOPE * reacted).exp()
    }
}

/// One temperature per piecewise-constant interval, each lasting its own dt in seconds.
pub fn integrate_easy_ro(temp_history_k: &[f64], dt_s: &[f64]) -> DeepTimeResult<f64> {
    require(
        !temp_history_k.is_empty() && temp_history_k.len() == dt_s.len(),
        "thermal history shape mismatch or empty",
    )?;
    let mut cohort = EasyRo::default();
    for (&temperature_k, &duration_s) in temp_history_k.iter().zip(dt_s) {
        cohort.advance(temperature_k, duration_s)?;
    }
    Ok(cohort.reflectance_pct())
}

/// First-order petroleum yield proxy: cumulative generation grows through the oil
/// window (0.55 to 1.30 %Ro). Vitrinite kinetics and kerogen oil yield are separate.
/// Mass is conserved: `potential = ungenerated + retained + total expelled`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OilKitchen {
    pub maturity: EasyRo,
    potential_kg: f64,
    expulsion_efficiency: f64,
    generated_kg: f64,
}

impl OilKitchen {
    pub fn new(potential_kg: f64, expulsion_efficiency: f64) -> DeepTimeResult<Self> {
        nonnegative(potential_kg, "invalid source potential")?;
        fraction(expulsion_efficiency, "invalid expulsion efficiency")?;
        Ok(Self {
            maturity: EasyRo::default(),
            potential_kg,
            expulsion_efficiency,
            generated_kg: 0.0,
        })
    }
    /// Source potential not yet converted.
    pub fn ungenerated_kg(&self) -> f64 {
        self.potential_kg - self.generated_kg
    }

    /// Generated petroleum still held in the source rock.
    pub fn retained_kg(&self) -> f64 {
        self.generated_kg * (1.0 - self.expulsion_efficiency)
    }

    /// Mature the source over one isothermal interval and return the mass
    /// newly expelled. Cumulative generation never decreases; a maturity state
    /// that would reduce it (for example a rewound `maturity`) is an error and
    /// leaves the kitchen unchanged.
    pub fn advance(&mut self, temp_k: f64, dt_s: f64) -> DeepTimeResult<f64> {
        let mut maturity = self.maturity.clone();
        let ro = maturity.advance(temp_k, dt_s)?;
        let window = OIL_WINDOW_END_RO_PCT - OIL_WINDOW_START_RO_PCT;
        let generated =
            self.potential_kg * ((ro - OIL_WINDOW_START_RO_PCT) / window).clamp(0.0, 1.0);
        require(
            generated >= self.generated_kg,
            "kitchen maturity regressed below its generated mass",
        )?;
        let expelled = (generated - self.generated_kg) * self.expulsion_efficiency;
        self.maturity = maturity;
        self.generated_kg = generated;
        Ok(expelled)
    }
}

/// Sub-grid closure with an effective mean plan area (integrated closure volume
/// divided by crest-to-spill height). Elevations increase upward, including below sea level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StructuralTrap {
    pub id: StableId,
    pub formed_time_s: f64,
    pub crest_m: f64,
    pub spill_m: f64,
    pub mean_area_m2: f64,
    pub porosity: f64,
    pub net_to_gross: f64,
    pub water_saturation: f64,
    pub fluid_density_kg_m3: f64,
    pub breach_time_s: Option<f64>,
}

impl StructuralTrap {
    pub fn capacity_kg(&self) -> DeepTimeResult<f64> {
        require(
            self.id != StableId::ZERO && self.formed_time_s.is_finite(),
            "invalid trap id or age",
        )?;
        require(
            self.crest_m.is_finite() && self.spill_m.is_finite() && self.crest_m >= self.spill_m,
            "invalid crest or spill elevation",
        )?;
        if let Some(breach) = self.breach_time_s {
            require(
                breach.is_finite() && breach >= self.formed_time_s,
                "breach predates trap",
            )?;
        }
        nonnegative(
            (self.crest_m - self.spill_m)
                * nonnegative(self.mean_area_m2, "invalid closure area")?
                * fraction(self.porosity, "invalid reservoir porosity")?
                * fraction(self.net_to_gross, "invalid net to gross")?
                * (1.0 - fraction(self.water_saturation, "invalid water saturation")?)
                * positive(self.fluid_density_kg_m3, "invalid fluid density")?,
            "trap capacity overflow",
        )
    }
}

/// Highest connecting carrier-bed saddle between a pair of sub-grid structures.
/// `traps` index the trap list given to [`MigrationNetwork::from_horizon`].
#[derive(Clone, Copy, Debug)]
pub struct HorizonSaddle {
    pub traps: [usize; 2],
    pub elevation_m: f64,
}

/// Priority-flood queue entry: highest spill level first, then lowest index.
#[derive(Clone, Copy)]
struct FloodFront {
    elevation: f64,
    cell: usize,
}
impl PartialEq for FloodFront {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for FloodFront {}
impl Ord for FloodFront {
    fn cmp(&self, other: &Self) -> Ordering {
        self.elevation
            .total_cmp(&other.elevation)
            .then_with(|| other.cell.cmp(&self.cell))
    }
}
impl PartialOrd for FloodFront {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Fill-and-spill network. Every expelled kilogram ends in exactly one of
/// `filled_kg`, `leaked_kg` (through a breached seal) or `escaped_kg` (past an outlet).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MigrationNetwork {
    traps: Vec<StructuralTrap>,
    capacities_kg: Vec<f64>,
    receiver: Vec<Option<usize>>,
    filled_kg: Vec<f64>,
    leaked_kg: f64,
    escaped_kg: f64,
    last_time_s: Option<f64>,
}

impl MigrationNetwork {
    /// Priority flood of the inverted carrier horizon: maximize the lowest saddle on
    /// a route to an open outlet. Each receiver has already left the heap, even on a
    /// flat, so spill routing terminates. Sub-grid capacity is independent of cell area.
    pub fn from_horizon(
        traps: Vec<StructuralTrap>,
        saddles: &[HorizonSaddle],
        outlets: &[usize],
    ) -> DeepTimeResult<Self> {
        let n = traps.len();
        require(
            !outlets.is_empty(),
            "carrier horizon needs an explicit outlet",
        )?;
        let mut ids = BTreeSet::new();
        let mut capacities_kg = Vec::with_capacity(n);
        for t in &traps {
            require(ids.insert(t.id), "duplicate trap identity")?;
            capacities_kg.push(t.capacity_kg()?);
        }
        let mut links = vec![Vec::new(); n];
        for &HorizonSaddle {
            traps: [a, b],
            elevation_m,
        } in saddles
        {
            require(a < n && b < n && a != b, "invalid horizon adjacency")?;
            require(
                elevation_m.is_finite() && elevation_m <= traps[a].crest_m.min(traps[b].crest_m),
                "horizon saddle above adjacent crest",
            )?;
            links[a].push((b, elevation_m));
            links[b].push((a, elevation_m));
        }
        let mut queue = BinaryHeap::new();
        let mut level = vec![f64::NEG_INFINITY; n];
        let mut receiver = vec![None; n];
        for &cell in outlets {
            require(cell < n, "invalid carrier outlet")?;
            level[cell] = traps[cell].crest_m;
            queue.push(FloodFront {
                elevation: level[cell],
                cell,
            });
        }
        while let Some(FloodFront { cell, elevation }) = queue.pop() {
            if level[cell] != elevation {
                continue;
            }
            for &(neighbor, saddle) in &links[cell] {
                let pass = elevation.min(saddle);
                if pass > level[neighbor] {
                    level[neighbor] = pass;
                    receiver[neighbor] = Some(cell);
                    queue.push(FloodFront {
                        elevation: pass,
                        cell: neighbor,
                    });
                }
            }
        }
        require(
            level.iter().all(|v| v.is_finite()),
            "carrier component lacks an outlet",
        )?;
        Ok(Self {
            traps,
            capacities_kg,
            receiver,
            filled_kg: vec![0.0; n],
            escaped_kg: 0.0,
            leaked_kg: 0.0,
            last_time_s: None,
        })
    }

    /// Accumulation currently held in each trap.
    pub fn filled_kg(&self) -> &[f64] {
        &self.filled_kg
    }

    /// Mass lost through breached seals.
    pub fn leaked_kg(&self) -> f64 {
        self.leaked_kg
    }

    /// Mass that spilled past an open outlet.
    pub fn escaped_kg(&self) -> f64 {
        self.escaped_kg
    }

    /// Move a discrete expelled pulse, releasing earlier inventory at every newly
    /// breached seal, even when its kitchen is inactive. Time is forward simulation time.
    pub fn migrate(
        &mut self,
        first_trap: usize,
        mut pulse_kg: f64,
        time_s: f64,
    ) -> DeepTimeResult<()> {
        nonnegative(pulse_kg, "invalid charge mass")?;
        require(
            first_trap < self.traps.len()
                && time_s.is_finite()
                && self.last_time_s.is_none_or(|t| t <= time_s),
            "invalid entry trap or migration time",
        )?;
        // Check before mutation so an unrepresentable mass budget leaves the network intact.
        nonnegative(
            self.leaked_kg + self.escaped_kg + self.filled_kg.iter().sum::<f64>() + pulse_kg,
            "network mass overflow",
        )?;
        for (trap, filled) in self.traps.iter().zip(&mut self.filled_kg) {
            if trap.breach_time_s.is_some_and(|t| t <= time_s) {
                self.leaked_kg += std::mem::take(filled);
            }
        }
        self.last_time_s = Some(time_s);
        let mut next = Some(first_trap);
        while let Some(i) = next {
            let trap = &self.traps[i];
            if trap.breach_time_s.is_some_and(|t| t <= time_s) {
                self.leaked_kg += pulse_kg;
                return Ok(());
            }
            if trap.formed_time_s <= time_s {
                let retained = pulse_kg.min(self.capacities_kg[i] - self.filled_kg[i]);
                self.filled_kg[i] += retained;
                pulse_kg -= retained;
                if pulse_kg == 0.0 {
                    return Ok(());
                }
            }
            next = self.receiver[i];
        }
        self.escaped_kg += pulse_kg;
        Ok(())
    }

    /// Charge over an isothermal source interval, splitting exactly at structural
    /// births and seal breaches. A trap born at the endpoint receives only later oil.
    pub fn charge_interval(
        &mut self,
        kitchen: &mut OilKitchen,
        entry: usize,
        temp_k: f64,
        start_s: f64,
        end_s: f64,
    ) -> DeepTimeResult<()> {
        positive(temp_k, "invalid source temperature")?;
        nonnegative(end_s - start_s, "invalid kitchen interval")?;
        require(
            entry < self.traps.len() && self.last_time_s.is_none_or(|t| t <= start_s),
            "invalid source entry or interval order",
        )?;
        nonnegative(
            self.leaked_kg
                + self.escaped_kg
                + self.filled_kg.iter().sum::<f64>()
                + kitchen.ungenerated_kg(),
            "kitchen charge exceeds representable budget",
        )?;
        let mut times = vec![start_s, end_s];
        for trap in &self.traps {
            for t in [Some(trap.formed_time_s), trap.breach_time_s]
                .into_iter()
                .flatten()
            {
                if start_s < t && t < end_s {
                    times.push(t);
                }
            }
        }
        times.sort_by(f64::total_cmp);
        times.dedup();
        for pair in times.windows(2) {
            let expelled = kitchen.advance(temp_k, pair[1] - pair[0])?;
            self.migrate(entry, expelled, pair[0])?;
        }
        self.migrate(entry, 0.0, end_s)
    }
}
