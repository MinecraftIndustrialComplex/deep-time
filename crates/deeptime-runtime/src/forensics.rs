// SPDX-License-Identifier: MPL-2.0
//! Per-stage state hash chain with divergence bisection, conservation budget
//! accounting, stage benchmarks and the runtime failure bundle.
use crate::{DeepTimeError, DeepTimeResult, scheduler::SimState};
use deeptime_model::{
    ConservationRecord, ContentHash, FailureBundleHeader, Sha256, SimEra, StageDigest,
};
use serde::{Deserialize, Serialize};

/// Ordered stage digests plus a running hash chain over them.
///
/// Invariant: `prefixes.len() == entries.len()` and `prefixes[i]` is the chain
/// hash of `entries[..=i]`. `record` maintains it and deserialization verifies
/// it, so a hand-edited or truncated ledger is rejected on load instead of
/// making `bisect_first_divergence` index out of range or report a false point.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "LedgerWire")]
pub struct StateHashLedger {
    entries: Vec<StageDigest>,
    // Prefix digests allow binary search even when later stage outputs reconverge.
    prefixes: Vec<ContentHash>,
}

/// Unverified wire form of `StateHashLedger`, with identical field names.
#[derive(Deserialize)]
struct LedgerWire {
    entries: Vec<StageDigest>,
    prefixes: Vec<ContentHash>,
}

impl TryFrom<LedgerWire> for StateHashLedger {
    type Error = DeepTimeError;
    fn try_from(wire: LedgerWire) -> DeepTimeResult<Self> {
        let ledger = Self {
            entries: wire.entries,
            prefixes: wire.prefixes,
        };
        ledger.validate()?;
        Ok(ledger)
    }
}

impl StateHashLedger {
    pub fn entries(&self) -> &[StageDigest] {
        &self.entries
    }
    pub fn record(&mut self, entry: StageDigest) {
        let previous = self.prefixes.last().copied().unwrap_or(ContentHash::ZERO);
        self.prefixes.push(chain_hash(previous, &entry));
        self.entries.push(entry);
    }
    pub(crate) fn validate(&self) -> DeepTimeResult<()> {
        let mut previous = ContentHash::ZERO;
        let consistent = self.entries.len() == self.prefixes.len()
            && self
                .entries
                .iter()
                .zip(&self.prefixes)
                .all(|(entry, &stored)| {
                    previous = chain_hash(previous, entry);
                    previous == stored
                });
        if !consistent {
            return Err(DeepTimeError::corrupt_archive(
                "invalid ledger prefix chain",
            ));
        }
        Ok(())
    }
}

fn chain_hash(previous: ContentHash, entry: &StageDigest) -> ContentHash {
    let mut h = Sha256::new();
    h.update_hash(previous);
    h.update_u64(entry.epoch);
    // Custom era names may coincide with the slugs of builtin eras.
    h.update_u32(u32::from(matches!(&entry.era, SimEra::Custom(_))));
    h.update_str(entry.era.slug());
    h.update_str(&entry.stage);
    h.update_str(&entry.field_name);
    h.update_hash(entry.output_hash);
    h.finalize()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DivergencePoint {
    pub epoch: u64,
    pub stage: String,
    pub field: String,
}

/// First entry at which two ledgers differ, or None when they are identical.
/// A ledger that is a strict prefix of the other diverges at the first extra
/// entry. Because each prefix hash covers every earlier entry, "prefixes
/// equal" is monotone and a binary search finds the boundary.
pub fn bisect_first_divergence(
    a: &StateHashLedger,
    b: &StateHashLedger,
) -> Option<DivergencePoint> {
    let mut lo = 0;
    let mut hi = a.prefixes.len().min(b.prefixes.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if a.prefixes[mid] == b.prefixes[mid] {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let d = a.entries.get(lo).or_else(|| b.entries.get(lo))?;
    Some(DivergencePoint {
        epoch: d.epoch,
        stage: d.stage.clone(),
        field: d.field_name.clone(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Budget {
    RockVolume,
    Water,
    Carbon,
    Energy,
    Area,
}
impl Budget {
    pub fn name(self) -> &'static str {
        match self {
            Self::RockVolume => "rock_vol",
            Self::Water => "water",
            Self::Carbon => "carbon",
            Self::Energy => "energy",
            Self::Area => "area",
        }
    }
    pub fn measure(self, state: &SimState) -> f64 {
        match self {
            Self::RockVolume => state.carriers.rock_volume(),
            Self::Water => state.water_kg,
            Self::Carbon => state.carbon_kg,
            Self::Energy => state.energy_j,
            Self::Area => state.carriers.area_m2.iter().sum(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BudgetRule {
    pub budget: Budget,
    pub tolerance_rel: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConservationLedger {
    pub records: Vec<ConservationRecord>,
}
impl ConservationLedger {
    pub fn measure(
        &mut self,
        epoch: u64,
        stage: &str,
        rule: &BudgetRule,
        before: f64,
        after: f64,
        expected_delta: f64,
    ) -> DeepTimeResult<()> {
        if !rule.tolerance_rel.is_finite()
            || rule.tolerance_rel < 0.
            || ![before, after, expected_delta]
                .iter()
                .all(|x| x.is_finite())
        {
            return Err(DeepTimeError::conservation_violation(
                stage,
                epoch,
                "nonfinite budget or invalid tolerance",
            ));
        }
        let residual_abs = ((after - before) - expected_delta).abs();
        // A zero inventory and zero transfer admit only exact closure.
        let scale = before.abs().max(expected_delta.abs()).max(after.abs());
        let residual_rel = if scale == 0. {
            0.
        } else {
            residual_abs / scale
        };
        if !residual_rel.is_finite() || !residual_abs.is_finite() {
            return Err(DeepTimeError::conservation_violation(
                stage,
                epoch,
                "budget residual overflow",
            ));
        }
        self.records.push(ConservationRecord {
            epoch,
            stage: stage.into(),
            budget_name: rule.budget.name().into(),
            before_si: before,
            after_si: after,
            expected_delta_si: expected_delta,
            residual_abs,
            residual_rel,
            tolerance_rel: rule.tolerance_rel,
            passed: residual_rel <= rule.tolerance_rel,
        });
        Ok(())
    }
    pub fn check_commit(&self) -> DeepTimeResult<()> {
        if let Some(r) = self.records.iter().find(|r| !r.passed) {
            return Err(DeepTimeError::conservation_violation(
                &r.stage,
                r.epoch,
                format!(
                    "{} residual {} exceeds {}",
                    r.budget_name, r.residual_rel, r.tolerance_rel
                ),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageBenchmark {
    pub epoch: u64,
    pub stage: String,
    pub wall_us: u64,
    pub tracked_allocated_bytes: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkLedger {
    pub records: Vec<StageBenchmark>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailureBundle {
    pub header: FailureBundleHeader,
    pub error: DeepTimeError,
    pub baseline_era: SimEra,
    pub baseline_time_s: f64,
    pub stage_inputs: SimState,
    /// Store IEEE bits so a diverging solver's NaN or infinity survives a JSON round trip.
    #[serde(with = "residual_bits")]
    pub residuals: Vec<f64>,
    pub conservation: Vec<ConservationRecord>,
}

mod residual_bits {
    use serde::{Deserialize, Deserializer, Serializer, ser::SerializeSeq};
    pub fn serialize<S: Serializer>(values: &[f64], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for v in values {
            seq.serialize_element(&v.to_bits())?;
        }
        seq.end()
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
        Ok(Vec::<u64>::deserialize(deserializer)?
            .into_iter()
            .map(f64::from_bits)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(outputs: &[&[u8]]) -> StateHashLedger {
        let mut ledger = StateHashLedger::default();
        for (i, output) in outputs.iter().enumerate() {
            ledger.record(StageDigest {
                epoch: i as u64,
                era: SimEra::DeepTime,
                stage: format!("stage{i}"),
                field_name: "out".into(),
                output_hash: ContentHash::of_bytes(output),
            });
        }
        ledger
    }

    #[test]
    fn deserializing_an_inconsistent_ledger_fails_instead_of_bisecting() {
        let valid = ledger(&[b"a", b"b", b"c"]);
        let json = serde_json::to_value(&valid).unwrap();
        let round_trip: StateHashLedger = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(round_trip, valid);

        // Before validation on load, a short prefix list made bisection index
        // out of range and panic.
        let mut truncated = json.clone();
        truncated["prefixes"].as_array_mut().unwrap().pop();
        let mut swapped = json;
        swapped["prefixes"][1] = swapped["prefixes"][0].clone();
        for bad in [truncated, swapped] {
            let err = serde_json::from_value::<StateHashLedger>(bad).unwrap_err();
            assert!(err.to_string().contains("prefix chain"), "{err}");
        }
    }

    #[test]
    fn bisect_reports_first_difference_or_first_extra_entry() {
        let base = ledger(&[b"a", b"b", b"c", b"d"]);
        assert_eq!(bisect_first_divergence(&base, &base), None);
        let changed = ledger(&[b"a", b"b", b"X", b"d"]);
        assert_eq!(bisect_first_divergence(&base, &changed).unwrap().epoch, 2);
        let prefix = ledger(&[b"a", b"b"]);
        assert_eq!(bisect_first_divergence(&base, &prefix).unwrap().epoch, 2);
        assert_eq!(bisect_first_divergence(&prefix, &base).unwrap().epoch, 2);
        let empty = StateHashLedger::default();
        assert_eq!(bisect_first_divergence(&empty, &base).unwrap().epoch, 0);
    }
}
