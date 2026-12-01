// SPDX-License-Identifier: MPL-2.0
//! Deep Time V2 hydrology physics stage crate (M2).
//!
//! - [`water_budget`]: the single freshwater owner and the flotation-corrected glacio-eustatic
//!   sea-level solve against a frozen unloaded baseline (zero double-loading).
//! - [`routing`]: Priority-Flood, the sill/depression hierarchy, Fill-Spill-Merge water-balance
//!   lakes, playas and evaporites, antecedent routing and the shared `(D, phi_c)` relief closure.
//! - [`fluvial`]: sub-stepped implicit FastScape + Yuan stream power, nonlinear hillslope creep and
//!   branching river / delta / meander / braid / fan descriptors.
//! - [`knickpoints`]: multi-link `f64` knickpoint fronts and anchored `f64` escarpment fronts.
//! - [`cryo_finisher`]: glaciers, fjords, outburst megafloods and the Recent-Epoch kyr Finisher.

pub mod cryo_finisher;
pub mod fluvial;
pub mod grid;
pub mod knickpoints;
pub mod routing;
pub mod water_budget;

pub use cryo_finisher::*;
pub use fluvial::*;
pub use grid::*;
pub use knickpoints::*;
pub use routing::*;
pub use water_budget::*;

pub(crate) mod serde_nonfinite_f64 {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if value.is_finite() {
            serializer.serialize_f64(*value)
        } else if value.is_infinite() && value.is_sign_positive() {
            serializer.serialize_str("+inf")
        } else if value.is_infinite() {
            serializer.serialize_str("-inf")
        } else {
            serializer.serialize_str("nan")
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<f64, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Num(f64),
            Text(String),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Num(v) => Ok(v),
            Repr::Text(s) => match s.as_str() {
                "+inf" | "inf" => Ok(f64::INFINITY),
                "-inf" => Ok(f64::NEG_INFINITY),
                "nan" => Ok(f64::NAN),
                other => Err(de::Error::custom(format!(
                    "expected finite f64 or '+inf'/'-inf'/'nan', got '{other}'"
                ))),
            },
        }
    }
}

#[cfg(test)]
mod tests;
