// SPDX-License-Identifier: MPL-2.0
//! Plummer-Busenberg carbonate karst, tower karst and cenotes (science spec 04, Regime C).
//!
//! Dissolution has its OWN carbon ledger (`DissolutionLedger`): CO2 consumed by calcite
//! dissolution is booked against the carbonate pool and is never mixed into the silicate
//! weathering budget, so silicate carbon is never double-spent.

use crate::common::{
    G_EARTH, KIND_CENOTE, KIND_KARST_FIELD, Landform, Placement, Site, finite, invalid,
    non_negative, positive, smoothstep,
};
use deeptime_model::DeepTimeResult;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Calcite molar mass (kg/mol) and density (kg/m^3).
pub const CALCITE_MOLAR_MASS: f64 = 0.100_09;
pub const CALCITE_DENSITY: f64 = 2_700.0;

/// `log10 K_c`, `log10 K_1`, `log10 K_2`, `log10 K_H` of Plummer and Busenberg 1982.
pub fn log_k_calcite(t_k: f64) -> f64 {
    -171.9065 - 0.077993 * t_k + 2839.319 / t_k + 71.595 * t_k.log10()
}
pub fn log_k1(t_k: f64) -> f64 {
    -356.3094 - 0.06091964 * t_k + 21834.37 / t_k + 126.8339 * t_k.log10() - 1684915.0 / (t_k * t_k)
}
pub fn log_k2(t_k: f64) -> f64 {
    -107.8871 - 0.03252849 * t_k + 5151.79 / t_k + 38.92561 * t_k.log10() - 563713.9 / (t_k * t_k)
}
pub fn log_kh(t_k: f64) -> f64 {
    108.3865 + 0.01985076 * t_k - 6919.53 / t_k - 40.45154 * t_k.log10() + 669365.0 / (t_k * t_k)
}

fn davies_log_gamma(z: f64, ionic: f64, t_c: f64) -> f64 {
    let a = 0.4883 + 8.074e-4 * t_c;
    let s = ionic.sqrt();
    -a * z * z * (s / (1.0 + s) - 0.3 * ionic)
}

/// Open-system calcite equilibrium concentration `c_eq` (mmol/L) at `t_c` degC and soil `P_CO2`
/// (atm): `c^3 = K_c K_1 K_H P / (4 K_2 gamma_Ca gamma_HCO3^2)` with Davies activity iteration.
pub fn calcite_equilibrium_mmol_l(t_c: f64, pco2_atm: f64) -> DeepTimeResult<f64> {
    finite("temperature", t_c)?;
    positive("P_CO2", pco2_atm)?;
    if !(-1.0..=80.0).contains(&t_c) {
        return Err(invalid(format!(
            "temperature {t_c} degC outside the fitted range"
        )));
    }
    let tk = t_c + 273.15;
    let k = 10f64.powf(log_k_calcite(tk) + log_k1(tk) + log_kh(tk) - log_k2(tk));
    let (mut g_ca, mut g_hco3) = (1.0, 1.0);
    let mut c = 0.0;
    for _ in 0..200 {
        let next = (k * pco2_atm / (4.0 * g_ca * g_hco3 * g_hco3)).cbrt();
        let ionic = 3.0 * next;
        g_ca = 10f64.powf(davies_log_gamma(2.0, ionic, t_c));
        g_hco3 = 10f64.powf(davies_log_gamma(1.0, ionic, t_c));
        if (next - c).abs() < 1e-15 {
            c = next;
            break;
        }
        c = next;
    }
    finite("c_eq", c)?;
    Ok(c * 1_000.0)
}

/// Brook, Folkoff and Box (1983) soil `P_CO2` (atm) from actual evapotranspiration (mm/yr).
pub fn soil_pco2_atm(aet_mm: f64) -> DeepTimeResult<f64> {
    non_negative("AET", aet_mm)?;
    Ok(10f64.powf(-3.47 + 2.09 * (1.0 - (-0.00172 * aet_mm).exp())))
}

/// Solute-budget surface lowering `D_k = f_sat Q c_eq M_c / rho` (m/yr); `q_m_yr` runoff.
pub fn denudation_m_yr(q_m_yr: f64, c_eq_mmol_l: f64, f_sat: f64) -> DeepTimeResult<f64> {
    non_negative("runoff", q_m_yr)?;
    non_negative("c_eq", c_eq_mmol_l)?;
    if !(0.0..=1.0).contains(&f_sat) {
        return Err(invalid("f_sat must be in [0, 1]"));
    }
    Ok(f_sat * q_m_yr * c_eq_mmol_l * CALCITE_MOLAR_MASS / CALCITE_DENSITY)
}

/// Dreybrodt wall retreat rate (m/yr) at relative saturation `c / c_eq` (mol-based kinetics).
pub fn dreybrodt_retreat_m_yr(c_over_ceq: f64) -> DeepTimeResult<f64> {
    if !(0.0..=1.0).contains(&c_over_ceq) {
        return Err(invalid("saturation ratio must be in [0, 1]"));
    }
    let k1 = 4.0e-11; // mol cm^-2 s^-1
    let cs = 0.9;
    let f = if c_over_ceq <= cs {
        k1 * (1.0 - c_over_ceq)
    } else {
        k1 / (1.0 - cs).powi(3) * (1.0 - c_over_ceq).powi(4)
    };
    // mol cm^-2 s^-1 -> m/yr: times M (g/mol) / rho (g/cm^3) = cm/s, then * 0.01 * seconds/yr.
    Ok(f * 100.09 / 2.7 * 0.01 * crate::common::YEAR_S)
}

/// Separate carbonate dissolution ledger (never the silicate ledger).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DissolutionLedger {
    pub calcite_dissolved_mol: f64,
    /// `CaCO3 + CO2 + H2O -> Ca2+ + 2 HCO3-`: one mole of CO2 per mole of calcite.
    pub co2_consumed_mol: f64,
    pub bicarbonate_exported_mol: f64,
}

impl DissolutionLedger {
    /// Pool tag carried into the climate stage so it books this flux apart from silicates.
    pub const POOL: &'static str = "carbonate_dissolution";

    pub fn add_calcite_mol(&mut self, mol: f64) -> DeepTimeResult<()> {
        non_negative("dissolved calcite", mol)?;
        self.calcite_dissolved_mol += mol;
        self.co2_consumed_mol += mol;
        self.bicarbonate_exported_mol += 2.0 * mol;
        Ok(())
    }

    pub fn closes(&self) -> bool {
        let scale = self.calcite_dissolved_mol.max(1.0);
        (self.co2_consumed_mol - self.calcite_dissolved_mol).abs() <= 1e-12 * scale
            && (self.bicarbonate_exported_mol - 2.0 * self.calcite_dissolved_mol).abs()
                <= 1e-12 * scale
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KarstClass {
    /// C1 isolated fenglin towers on a corrosion plain.
    TowerKarst,
    /// C2 fengcong cockpit and cone karst under continuing uplift.
    CockpitKarst,
    /// C3 doline and uvala karst.
    DolineKarst,
    /// C4 limestone pavement after deglaciation.
    Pavement,
    /// Soluble carbonate with runoff but no named landform class (explicit, not a fallback).
    MinorSolution,
    /// `Q < 50 mm`, carbonate fraction below 0.3, or ice cover.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct KarstForcing {
    pub precip_mm: f64,
    pub aet_mm: f64,
    pub temp_c: f64,
    pub carbonate_fraction: f64,
    pub thickness_m: f64,
    pub uplift_m_myr: f64,
    pub ice_covered: bool,
    pub recently_deglaciated: bool,
    /// Lithology multiplier `f_lith` (1 for pure calcite, below 1 with dolomite).
    pub f_lith: f64,
    pub f_sat: f64,
}

impl KarstForcing {
    pub fn validate(&self) -> DeepTimeResult<()> {
        non_negative("precipitation", self.precip_mm)?;
        non_negative("AET", self.aet_mm)?;
        finite("temperature", self.temp_c)?;
        non_negative("carbonate thickness", self.thickness_m)?;
        if !(0.0..=1.0).contains(&self.carbonate_fraction)
            || !(0.0..=1.0).contains(&self.f_lith)
            || !(0.6..=1.0).contains(&self.f_sat)
        {
            return Err(invalid(
                "karst forcing fractions out of range (f_sat in [0.6, 1])",
            ));
        }
        Ok(())
    }

    pub fn runoff_mm(&self) -> f64 {
        (self.precip_mm - self.aet_mm).max(0.0)
    }

    pub fn classify(&self) -> KarstClass {
        let q = self.runoff_mm();
        // Ice cover or frozen ground (mean annual temperature below 0 degC, permafrost) leaves
        // no liquid groundwater to dissolve carbonate.
        if q < 50.0 || self.carbonate_fraction < 0.3 || self.ice_covered || self.temp_c < 0.0 {
            return KarstClass::None;
        }
        if self.precip_mm > 1_300.0 && q > 700.0 && self.temp_c > 15.0 && self.thickness_m >= 200.0
        {
            return if self.uplift_m_myr <= 50.0 {
                KarstClass::TowerKarst
            } else {
                KarstClass::CockpitKarst
            };
        }
        if self.recently_deglaciated && self.temp_c < 15.0 {
            return KarstClass::Pavement;
        }
        if (600.0..1_500.0).contains(&self.precip_mm)
            && (5.0..15.0).contains(&self.temp_c)
            && self.thickness_m >= 50.0
        {
            return KarstClass::DolineKarst;
        }
        KarstClass::MinorSolution
    }
}

/// Water-table stillstand histogram: cave horizons locked to integrated lowstand time weighted
/// by dissolution capacity (`w_k ~ duration_k D_k`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaveLevels {
    pub bin_m: f64,
    pub sigma_z_m: f64,
    /// Bin index (`round(z / bin_m)`) to accumulated weight `yr * m/yr`.
    pub bins: BTreeMap<i64, f64>,
}

impl CaveLevels {
    pub fn new(bin_m: f64, sigma_z_m: f64) -> DeepTimeResult<Self> {
        positive("bin width", bin_m)?;
        positive("sigma_z", sigma_z_m)?;
        Ok(Self {
            bin_m,
            sigma_z_m,
            bins: BTreeMap::new(),
        })
    }

    /// Registers `dt_yr` spent with the water table at `z_m` while dissolving at `dk_m_yr`.
    pub fn register(&mut self, z_m: f64, dt_yr: f64, dk_m_yr: f64) -> DeepTimeResult<()> {
        finite("water table elevation", z_m)?;
        non_negative("dt", dt_yr)?;
        non_negative("D_k", dk_m_yr)?;
        let k = (z_m / self.bin_m).round() as i64;
        *self.bins.entry(k).or_insert(0.0) += dt_yr * dk_m_yr;
        Ok(())
    }

    /// `rho_cave(z) = sum_k w_k exp(-(z - z_k)^2 / (2 sigma_z^2))`.
    pub fn density(&self, z_m: f64) -> f64 {
        self.bins
            .iter()
            .map(|(&k, &w)| {
                let zk = k as f64 * self.bin_m;
                w * (-(z_m - zk).powi(2) / (2.0 * self.sigma_z_m.powi(2))).exp()
            })
            .sum()
    }

    /// Local maxima of the smoothed density, strongest first, as `(elevation_m, density)`.
    pub fn dominant_levels(&self, max_levels: usize) -> Vec<(f64, f64)> {
        let keys: Vec<i64> = self.bins.keys().copied().collect();
        let (Some(&lo), Some(&hi)) = (keys.first(), keys.last()) else {
            return Vec::new();
        };
        let samples: Vec<(f64, f64)> = (lo..=hi)
            .map(|k| {
                let z = k as f64 * self.bin_m;
                (z, self.density(z))
            })
            .collect();
        let mut peaks = Vec::new();
        for i in 0..samples.len() {
            let left = if i == 0 {
                f64::NEG_INFINITY
            } else {
                samples[i - 1].1
            };
            let right = samples.get(i + 1).map_or(f64::NEG_INFINITY, |s| s.1);
            if samples[i].1 > left && samples[i].1 >= right {
                peaks.push(samples[i]);
            }
        }
        peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
        peaks.truncate(max_levels);
        peaks
    }
}

/// Purdy-Winterer atoll lagoon deepening: `sum D_k t_exposed` (m) from lowstand dissolution.
pub fn lagoon_dissolution_depth_m(dk_m_myr: f64, exposure_myr: f64) -> DeepTimeResult<f64> {
    non_negative("D_k", dk_m_myr)?;
    non_negative("exposure", exposure_myr)?;
    Ok(dk_m_myr * exposure_myr)
}

/// A named karst terrain (tower field, cockpit field, doline field...) riding its host carrier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KarstField {
    pub site: Site,
    pub class: KarstClass,
    pub forcing: KarstForcing,
    pub area_m2: f64,
    pub soil_pco2_atm: f64,
    pub c_eq_mmol_l: f64,
    pub dk_m_myr: f64,
    pub integrated_lowering_m: f64,
    pub carbonate_remaining_m: f64,
    pub tower_target_height_m: f64,
    pub tower_relief_m: f64,
    pub tower_width_m: f64,
    /// Ratio of base-level to top corrosion `kappa_b` (3 to 10).
    pub kappa_b: f64,
    /// Relief to width ceiling (Ha Long: up to about 6).
    pub max_aspect: f64,
    pub caves: CaveLevels,
    pub ledger: DissolutionLedger,
    pub age_yr: f64,
}

impl KarstField {
    pub fn new(
        p: &Placement,
        forcing: KarstForcing,
        area_m2: f64,
        tower_target_height_m: f64,
        tower_width_m: f64,
    ) -> DeepTimeResult<Self> {
        forcing.validate()?;
        positive("karst area", area_m2)?;
        non_negative("tower target height", tower_target_height_m)?;
        positive("tower width", tower_width_m)?;
        let site = p.site("landforms.karst", (area_m2 / std::f64::consts::PI).sqrt())?;
        Ok(Self {
            site,
            class: forcing.classify(),
            forcing,
            area_m2,
            soil_pco2_atm: 0.0,
            c_eq_mmol_l: 0.0,
            dk_m_myr: 0.0,
            integrated_lowering_m: 0.0,
            carbonate_remaining_m: forcing.thickness_m,
            tower_target_height_m,
            tower_relief_m: 0.0,
            tower_width_m,
            kappa_b: 4.0,
            max_aspect: 6.0,
            caves: CaveLevels::new(2.0, 10.0)?,
            ledger: DissolutionLedger::default(),
            age_yr: 0.0,
        })
    }

    /// Towers count as mature once `M >= 1.5 h_tower` (spec C.4).
    pub fn is_mature_tower(&self) -> bool {
        matches!(
            self.class,
            KarstClass::TowerKarst | KarstClass::CockpitKarst
        ) && self.tower_relief_m > 0.0
            && self.integrated_lowering_m >= 1.5 * self.tower_relief_m
            && self.tower_relief_m >= 0.9 * self.tower_target_height_m.min(self.relief_cap_m())
    }

    fn relief_cap_m(&self) -> f64 {
        (self.max_aspect * self.tower_width_m).min(self.carbonate_remaining_m)
    }

    /// One step of dissolution, tower relief growth and cave-level registration.
    /// `sea_level_m` is the water-table datum for this step (coastal base level).
    pub fn step(
        &mut self,
        dt_yr: f64,
        forcing: KarstForcing,
        sea_level_m: f64,
    ) -> DeepTimeResult<()> {
        non_negative("dt", dt_yr)?;
        forcing.validate()?;
        finite("sea level", sea_level_m)?;
        self.forcing = forcing;
        self.class = forcing.classify();
        let q = forcing.runoff_mm() / 1_000.0;
        self.soil_pco2_atm = soil_pco2_atm(forcing.aet_mm)?;
        // Dormant fields (no liquid groundwater) hold no dissolved calcite; the equilibrium fit
        // only covers liquid water.
        self.c_eq_mmol_l = if self.class == KarstClass::None {
            0.0
        } else {
            calcite_equilibrium_mmol_l(forcing.temp_c, self.soil_pco2_atm)?
        };
        let active = self.class != KarstClass::None && self.carbonate_remaining_m > 0.0;
        let dk = if active {
            denudation_m_yr(q, self.c_eq_mmol_l, forcing.f_sat)? * forcing.f_lith
        } else {
            0.0
        };
        self.dk_m_myr = dk * 1.0e6;
        let lowering = (dk * dt_yr).min(self.carbonate_remaining_m);
        self.integrated_lowering_m += lowering;
        self.carbonate_remaining_m -= lowering;
        // Moles dissolved: volume * rho / M, booked to the carbonate ledger only.
        self.ledger
            .add_calcite_mol(lowering * self.area_m2 * CALCITE_DENSITY / CALCITE_MOLAR_MASS)?;
        if matches!(
            self.class,
            KarstClass::TowerKarst | KarstClass::CockpitKarst
        ) {
            let growth = (self.kappa_b - 1.0) * lowering;
            let cap = self
                .tower_target_height_m
                .min(self.relief_cap_m())
                .min(self.integrated_lowering_m / 1.5);
            self.tower_relief_m = (self.tower_relief_m + growth).min(cap);
        }
        if active {
            self.caves.register(sea_level_m, dt_yr, dk)?;
        }
        self.age_yr += dt_yr;
        Ok(())
    }
}

impl Landform for KarstField {
    const KIND: deeptime_model::AnchoredKindId = KIND_KARST_FIELD;
    const SLUG: &'static str = "landforms.karst_field";
    fn site(&self) -> &Site {
        &self.site
    }
}

/// Critical roof thickness `t_r < rho g w^2 / (2 sigma_t)` below which a void roof fails.
pub fn collapse_critical_roof_m(
    density: f64,
    gravity_m_s2: f64,
    span_m: f64,
    tensile_pa: f64,
) -> DeepTimeResult<f64> {
    positive("density", density)?;
    positive("gravity", gravity_m_s2)?;
    positive("span", span_m)?;
    positive("tensile strength", tensile_pa)?;
    Ok(density * gravity_m_s2 * span_m * span_m / (2.0 * tensile_pa))
}

/// Chicxulub-style rim-fault weakness multiplier `1 + 4 exp(-(r - R_rim)^2 / (2 (8 km)^2))`.
pub fn ring_collapse_multiplier(r_m: f64, rim_radius_m: f64) -> f64 {
    1.0 + 4.0 * (-(r_m - rim_radius_m).powi(2) / (2.0 * 8_000.0f64.powi(2))).exp()
}

/// Mixing-corrosion widening factor inside `z_halo +- 20 m` (1 outside, up to 2 at the halocline).
pub fn mixing_zone_widening(z_m: f64, z_halo_m: f64) -> f64 {
    1.0 + smoothstep(20.0, 10.0, (z_m - z_halo_m).abs())
}

/// A dissolution void under a carbonate platform.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CollapseVoid {
    pub width_m: f64,
    pub void_height_m: f64,
    pub roof_thickness_m: f64,
    pub rock_density: f64,
    pub tensile_pa: f64,
    /// Elevation of the void top below the platform surface datum (for the cave-level link).
    pub level_elevation_m: f64,
}

/// Site conditions for cenote formation (C6).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CenoteEnvironment {
    pub precip_mm: f64,
    pub has_surface_rivers: bool,
    pub young_porous_platform: bool,
    pub coast_distance_m: f64,
    /// Distance to a buried impact rim centre, if any, and that rim radius.
    pub impact_rim: Option<(f64, f64)>,
    pub halocline_elevation_m: f64,
}

/// A collapsed void with surface expression.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cenote {
    pub site: Site,
    pub width_m: f64,
    pub depth_m: f64,
    pub roof_critical_m: f64,
    pub ring_multiplier: f64,
    pub collapse_probability: f64,
    pub in_mixing_zone: bool,
    pub level_elevation_m: f64,
}

/// Mean time scale of the collapse hazard for an unstable roof (years, design).
pub const COLLAPSE_TAU_YR: f64 = 50_000.0;

impl Cenote {
    /// Returns `None` when the site is not cenote country or the roof is stable (`t_r >= t_crit`)
    /// or the keyed hazard draw for this step does not fire. All branches are deterministic.
    pub fn try_form(
        p: &Placement,
        void: &CollapseVoid,
        env: &CenoteEnvironment,
        dt_yr: f64,
    ) -> DeepTimeResult<Option<Self>> {
        positive("void width", void.width_m)?;
        positive("void height", void.void_height_m)?;
        non_negative("roof thickness", void.roof_thickness_m)?;
        non_negative("dt", dt_yr)?;
        finite("precipitation", env.precip_mm)?;
        non_negative("coast distance", env.coast_distance_m)?;
        let country = (500.0..1_500.0).contains(&env.precip_mm)
            && !env.has_surface_rivers
            && env.young_porous_platform
            && env.coast_distance_m <= 100_000.0;
        if !country {
            return Ok(None);
        }
        let t_crit = collapse_critical_roof_m(
            void.rock_density,
            p.gravity_m_s2,
            void.width_m,
            void.tensile_pa,
        )?;
        if void.roof_thickness_m >= t_crit {
            return Ok(None);
        }
        let ring = env
            .impact_rim
            .map_or(1.0, |(r, rim)| ring_collapse_multiplier(r, rim));
        let prob = 1.0 - (-ring * dt_yr / COLLAPSE_TAU_YR).exp();
        let draw = p.stream("karst.cenote")?.f64(0);
        if draw >= prob {
            return Ok(None);
        }
        let width = void.width_m;
        Ok(Some(Self {
            site: p.site("landforms.cenote", 0.5 * width)?,
            width_m: width,
            depth_m: void.roof_thickness_m + void.void_height_m,
            roof_critical_m: t_crit,
            ring_multiplier: ring,
            collapse_probability: prob,
            in_mixing_zone: (void.level_elevation_m - env.halocline_elevation_m).abs() <= 20.0,
            level_elevation_m: void.level_elevation_m,
        }))
    }
}

impl Landform for Cenote {
    const KIND: deeptime_model::AnchoredKindId = KIND_CENOTE;
    const SLUG: &'static str = "landforms.cenote";
    fn site(&self) -> &Site {
        &self.site
    }
}

/// Convenience: Earth-gravity critical roof for a void (used by fixtures and descriptors).
pub fn earth_critical_roof_m(width_m: f64, density: f64, tensile_pa: f64) -> DeepTimeResult<f64> {
    collapse_critical_roof_m(density, G_EARTH, width_m, tensile_pa)
}
