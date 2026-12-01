// SPDX-License-Identifier: MPL-2.0
use crate::{finite, nonnegative, positive, require};
use deeptime_kernel::column::{ColumnOutput, erf};
use deeptime_model::{DeepTimeError, DeepTimeResult, MaterialCatalog, MaterialId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalSheet {
    pub half_width_m: f64,
    pub magma_k: f64,
    pub country_k: f64,
    pub diffusivity_m2_s: f64,
    /// Enthalpy of crystallization divided by specific heat, in kelvin.
    pub latent_heat_over_cp_k: f64,
}

impl ThermalSheet {
    pub fn validate(self) -> DeepTimeResult<()> {
        positive(self.half_width_m, "invalid thermal half width")?;
        positive(self.country_k, "invalid country rock temperature")?;
        positive(self.magma_k, "invalid magma temperature")?;
        require(
            self.magma_k > self.country_k,
            "magma must be hotter than the host",
        )?;
        positive(self.diffusivity_m2_s, "invalid thermal diffusivity")?;
        nonnegative(self.latent_heat_over_cp_k, "invalid latent heat correction")
    }

    /// Jaeger sheet solution in host rock. The value on the contact at t=0
    /// is the t -> 0+ interface temperature for equal thermal properties.
    pub fn temperature(self, distance_m: f64, elapsed_s: f64) -> DeepTimeResult<f64> {
        self.validate()?;
        nonnegative(distance_m, "invalid distance outside margin")?;
        nonnegative(elapsed_s, "invalid contact elapsed time")?;
        let fraction = if elapsed_s == 0. {
            if distance_m == 0. { 0.5 } else { 0. }
        } else {
            let diffusion = 2. * self.diffusivity_m2_s.sqrt() * elapsed_s.sqrt();
            positive(diffusion, "invalid sheet diffusion length")?;
            let u = distance_m / diffusion;
            let span = 2. * self.half_width_m / diffusion;
            if u > 27. {
                0.
            } else if span * (1. + u) < 1e-5 {
                // Midpoint integral avoids subtracting indistinguishable erf
                // values for distant thin sheets. Error is O((span*(1+u))^2).
                let mid = u + 0.5 * span;
                span * (-mid * mid).exp() / std::f64::consts::PI.sqrt()
            } else {
                0.5 * (erf(u + span) - erf(u))
            }
        };
        finite(
            self.country_k
                + fraction * (self.magma_k - self.country_k + self.latent_heat_over_cp_k),
            "invalid Jaeger temperature",
        )
    }

    /// Exact stationary point of the error-function difference at x=a+d.
    pub fn peak_time_s(self, distance_m: f64) -> DeepTimeResult<f64> {
        self.validate()?;
        nonnegative(distance_m, "invalid distance outside margin")?;
        if distance_m == 0. {
            return Ok(0.);
        }
        let a = self.half_width_m;
        finite(
            (a / self.diffusivity_m2_s) * (a + distance_m) / (2. * a / distance_m).ln_1p(),
            "invalid Jaeger peak time",
        )
    }
    pub fn peak_temperature(self, distance_m: f64) -> DeepTimeResult<f64> {
        self.temperature(distance_m, self.peak_time_s(distance_m)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactPulse {
    pub emplacement_s: f64,
    pub margin_distance_m: f64,
    pub sheet: ThermalSheet,
}

/// Paired observations. Pressure and temperature always belong to one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressureTemperature {
    pub pressure_pa: f64,
    pub temperature_k: f64,
}
impl PressureTemperature {
    fn validate(self) -> DeepTimeResult<()> {
        nonnegative(self.pressure_pa, "invalid lithostatic pressure")?;
        positive(self.temperature_k, "invalid metamorphic temperature")
    }
    /// Integrate ColumnModel's mean in-situ densities, including ice and
    /// water loads. Use the published linear conductive lithosphere geotherm.
    pub fn from_column(column: &ColumnOutput, depth_m: f64) -> DeepTimeResult<Self> {
        nonnegative(depth_m, "invalid burial depth")?;
        let profile = column.interior_profile;
        let g = f64::from(profile.surface_gravity_m_s2);
        positive(g, "invalid column gravity")?;
        let lab = f64::from(profile.lab_depth_m);
        positive(lab, "invalid column LAB")?;
        require(
            depth_m <= lab,
            "burial exceeds published lithospheric geotherm",
        )?;
        let mut mass = 0.;
        let mut end = column
            .density_profile
            .first()
            .ok_or_else(|| DeepTimeError::invalid_config("empty density profile"))?
            .top_depth_m;
        require(end <= 0., "missing surface overburden")?;
        for layer in &column.density_profile {
            require(
                layer.top_depth_m == end
                    && layer.bottom_depth_m.is_finite()
                    && layer.bottom_depth_m > end,
                "unordered or incomplete density profile",
            )?;
            positive(layer.density_kg_m3, "invalid overburden density")?;
            let thickness = depth_m.min(layer.bottom_depth_m) - end;
            if thickness > 0. {
                mass += thickness * layer.density_kg_m3;
            }
            end = layer.bottom_depth_m;
        }
        require(end >= depth_m, "density profile ends above burial depth")?;
        let surface = f64::from(profile.surface_temp_k);
        let mantle = f64::from(profile.mantle_temp_k);
        positive(surface, "invalid column surface temperature")?;
        positive(mantle, "invalid column mantle temperature")?;
        let pt = Self {
            pressure_pa: mass * g,
            temperature_k: surface + (mantle - surface) * (depth_m / lab),
        };
        pt.validate()?;
        Ok(pt)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protolith {
    Pelitic,
    Mafic,
    Carbonate,
    QuartzoFeldspathic,
    Ultramafic,
}

/// Requires an explicit compositional interpretation of each queried catalog material.
pub struct ProtolithTable(BTreeMap<MaterialId, Protolith>);
impl ProtolithTable {
    pub fn new(
        catalog: &MaterialCatalog,
        entries: impl IntoIterator<Item = (MaterialId, Protolith)>,
    ) -> DeepTimeResult<Self> {
        let mut map = BTreeMap::new();
        for (id, class) in entries {
            catalog.get(id)?;
            require(
                map.insert(id, class).is_none(),
                "duplicate protolith for material",
            )?;
        }
        Ok(Self(map))
    }
    pub fn get(&self, id: MaterialId) -> DeepTimeResult<Protolith> {
        self.0.get(&id).copied().ok_or_else(|| {
            DeepTimeError::unknown_material(&format!("no protolith registered for {id:?}"))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HornfelsZone {
    SpottedSlate,
    AlbiteEpidote,
    Hornblende,
    Pyroxene,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facies {
    Diagenetic,
    Zeolite,
    PrehnitePumpellyite,
    Blueschist,
    Eclogite,
    Greenschist,
    Amphibolite,
    Granulite,
    Hornfels(HornfelsZone),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetamorphicRock {
    Protolith,
    Slate,
    Phyllite,
    Schist,
    Gneiss,
    Quartzite,
    Marble,
    Skarn,
    Greenstone,
    Amphibolite,
    Granulite,
    Blueschist,
    Eclogite,
    Hornfels,
    SpottedSlate,
    Metaperidotite,
    Migmatite,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Assemblage {
    pub attained_pt: PressureTemperature,
    pub facies: Facies,
    pub rock: MetamorphicRock,
    pub partial_melt: bool,
}

/// Approximate textbook facies envelopes from the structure science chapter.
/// Wet felsic, mafic and ultramafic solidi are compositional approximations;
/// carbonate decarbonation and skarn formation do not imply silicate anatexis.
pub fn classify(
    pt: PressureTemperature,
    protolith: Protolith,
    contact: bool,
) -> DeepTimeResult<Assemblage> {
    use Facies as F;
    use MetamorphicRock as R;
    use Protolith as P;
    pt.validate()?;
    let p = pt.pressure_pa * 1e-9;
    let t = pt.temperature_k - 273.15;
    let facies = if t >= 400. && p >= 0.8 + 0.0009 * t {
        F::Eclogite
    } else if (150.0..500.).contains(&t) && p >= 0.35 + 0.002 * (t - 150.) {
        F::Blueschist
    } else if contact && p < 0.3 && t >= 200. {
        F::Hornfels(if t < 250. {
            HornfelsZone::SpottedSlate
        } else if t < 500. {
            HornfelsZone::AlbiteEpidote
        } else if t < 650. {
            HornfelsZone::Hornblende
        } else {
            HornfelsZone::Pyroxene
        })
    } else if t < 100. {
        F::Diagenetic
    } else if t < 230. {
        F::Zeolite
    } else if t < 330. {
        F::PrehnitePumpellyite
    } else if t < 530. {
        F::Greenschist
    } else if t < 780. {
        F::Amphibolite
    } else {
        F::Granulite
    };
    let partial_melt = match protolith {
        P::Pelitic | P::QuartzoFeldspathic => t >= 650. + 60. * p,
        P::Mafic => t >= 900. + 80. * p,
        P::Ultramafic => t >= 1100. + 110. * p,
        P::Carbonate => false,
    };
    let rock = match (facies, protolith) {
        (_, P::Pelitic | P::QuartzoFeldspathic) if partial_melt => R::Migmatite,
        (F::Hornfels(_), P::Carbonate) if t >= 400. => R::Skarn,
        (F::Hornfels(_), P::Carbonate) => R::Marble,
        (F::Hornfels(HornfelsZone::SpottedSlate), P::Pelitic) => R::SpottedSlate,
        (F::Hornfels(_), P::QuartzoFeldspathic) => R::Quartzite,
        (F::Hornfels(_), _) => R::Hornfels,
        (F::Diagenetic | F::Zeolite, _) => R::Protolith,
        (_, P::Carbonate) => R::Marble,
        (_, P::QuartzoFeldspathic) => R::Quartzite,
        (_, P::Ultramafic) => R::Metaperidotite,
        (F::Blueschist, P::Mafic) => R::Blueschist,
        (F::Eclogite, P::Mafic) => R::Eclogite,
        (F::Amphibolite, P::Mafic) => R::Amphibolite,
        (F::Granulite, P::Mafic) => R::Granulite,
        (_, P::Mafic) => R::Greenstone,
        (_, P::Pelitic) if t < 350. => R::Slate,
        (_, P::Pelitic) if t < 500. => R::Phyllite,
        (_, P::Pelitic) if t < 650. => R::Schist,
        (_, P::Pelitic) => R::Gneiss,
    };
    Ok(Assemblage {
        attained_pt: pt,
        facies,
        rock,
        partial_melt,
    })
}

pub struct BurialStep<'a> {
    pub time_s: f64,
    pub depth_m: f64,
    pub column: &'a ColumnOutput,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BurialObservation {
    pub time_s: f64,
    pub depth_m: f64,
    pub assemblage: Assemblage,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BurialHistory {
    observations: Vec<BurialObservation>,
}

impl BurialHistory {
    pub fn observations(&self) -> &[BurialObservation] {
        &self.observations
    }

    /// Includes the pressure, assemblage and age actually observed at peak T.
    pub fn peak_temperature(&self) -> Option<&BurialObservation> {
        self.observations.iter().max_by(|a, b| {
            a.assemblage
                .attained_pt
                .temperature_k
                .total_cmp(&b.assemblage.attained_pt.temperature_k)
        })
    }

    /// Includes the temperature, assemblage and age actually observed at peak P.
    pub fn peak_pressure(&self) -> Option<&BurialObservation> {
        self.observations.iter().max_by(|a, b| {
            a.assemblage
                .attained_pt
                .pressure_pa
                .total_cmp(&b.assemblage.attained_pt.pressure_pa)
        })
    }
}

/// Retain the actual assemblages through burial and exhumation. Thermal
/// anomalies superpose at the current time; peaks from different ages never do.
pub fn burial_path(
    steps: &[BurialStep<'_>],
    pulses: &[ContactPulse],
    protolith: Protolith,
) -> DeepTimeResult<BurialHistory> {
    let mut previous = None;
    let mut result = Vec::with_capacity(steps.len());
    for pulse in pulses {
        nonnegative(pulse.emplacement_s, "invalid emplacement time")?;
        nonnegative(pulse.margin_distance_m, "invalid host distance")?;
        pulse.sheet.validate()?;
    }
    for step in steps {
        nonnegative(step.time_s, "invalid burial time")?;
        require(
            previous.is_none_or(|t| t < step.time_s),
            "burial steps must increase in time",
        )?;
        previous = Some(step.time_s);
        let mut pt = PressureTemperature::from_column(step.column, step.depth_m)?;
        let regional_t = pt.temperature_k;
        for pulse in pulses {
            if step.time_s >= pulse.emplacement_s {
                let t = pulse
                    .sheet
                    .temperature(pulse.margin_distance_m, step.time_s - pulse.emplacement_s)?;
                pt.temperature_k += t - pulse.sheet.country_k;
            }
        }
        // Diagnose a contact overprint when the combined local thermal anomaly
        // crosses an aureole isograd above the regional temperature.
        let contact = [200., 250., 500., 650.]
            .iter()
            .any(|c| regional_t < 273.15 + c && pt.temperature_k >= 273.15 + c);
        result.push(BurialObservation {
            time_s: step.time_s,
            depth_m: step.depth_m,
            assemblage: classify(pt, protolith, contact)?,
        });
    }
    Ok(BurialHistory {
        observations: result,
    })
}
