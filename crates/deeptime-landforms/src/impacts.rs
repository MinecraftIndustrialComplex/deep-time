// SPDX-License-Identifier: MPL-2.0
//! Collins, Melosh and Marcus (2005) impact cratering (science spec 04, Regime B).
//!
//! Gravity-scaled transient cavity, simple to complex transition `D_c = 3.2 km (g_E / g)^beta`,
//! rim, central peak or peak ring, ejecta blanket, melt sheet, breccia lens, atmospheric
//! screening and water-depth effects. Craters keep a state machine
//! `Fresh -> Degraded -> Buried -> Exhumed -> Roots` (plus `Subducted`, `Flooded`).

use crate::common::{
    G_EARTH, KIND_IMPACT_CRATER, Landform, Placement, Site, finite, invalid, non_negative, positive,
};
use deeptime_model::DeepTimeResult;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Projectile {
    pub diameter_m: f64,
    pub density_kg_m3: f64,
    pub velocity_m_s: f64,
    pub angle_rad: f64,
}

impl Projectile {
    /// Default stony projectile: `rho_i = 3000`, `v = 20 km/s`, `theta = 45 deg`.
    pub fn stony(diameter_m: f64) -> Self {
        Self {
            diameter_m,
            density_kg_m3: 3_000.0,
            velocity_m_s: 20_000.0,
            angle_rad: 45.0f64.to_radians(),
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        positive("projectile diameter", self.diameter_m)?;
        positive("projectile density", self.density_kg_m3)?;
        positive("projectile velocity", self.velocity_m_s)?;
        if !(self.angle_rad > 0.0 && self.angle_rad <= PI / 2.0) {
            return Err(invalid("impact angle must be in (0, pi/2]"));
        }
        Ok(())
    }

    pub fn mass_kg(&self) -> f64 {
        self.density_kg_m3 * PI / 6.0 * self.diameter_m.powi(3)
    }

    pub fn energy_j(&self) -> f64 {
        0.5 * self.mass_kg() * self.velocity_m_s.powi(2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lithology {
    Generic,
    Sedimentary,
    Crystalline,
}

impl Lithology {
    /// Earth simple-to-complex transition diameter (m): 3.2 km generic, 2 km sedimentary,
    /// 4 km crystalline (Grieve 1987).
    pub fn transition_earth_m(self) -> f64 {
        match self {
            Self::Generic => 3_200.0,
            Self::Sedimentary => 2_000.0,
            Self::Crystalline => 4_000.0,
        }
    }
}

/// Target body and atmosphere/ocean cover at the impact site.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImpactTarget {
    pub gravity_m_s2: f64,
    pub density_kg_m3: f64,
    pub lithology: Lithology,
    /// Surface atmospheric pressure (Pa); 0 for an airless body.
    pub surface_pressure_pa: f64,
    pub water_depth_m: f64,
    /// Transition exponent `beta` of `D_c = D_c0 (g_E / g)^beta`.
    pub transition_beta: f64,
    /// Peak-ring onset on Earth (m) and its gravity exponent (free parameters, spec B.2).
    pub peak_ring_onset_earth_m: f64,
    pub peak_ring_exponent: f64,
}

impl ImpactTarget {
    pub fn new(gravity_m_s2: f64, surface_pressure_pa: f64) -> Self {
        Self {
            gravity_m_s2,
            density_kg_m3: 2_700.0,
            lithology: Lithology::Generic,
            surface_pressure_pa,
            water_depth_m: 0.0,
            transition_beta: 1.0,
            peak_ring_onset_earth_m: 70_000.0,
            peak_ring_exponent: 0.5,
        }
    }

    pub fn earth() -> Self {
        Self::new(G_EARTH, 101_325.0)
    }

    pub fn moon() -> Self {
        Self::new(1.62, 0.0)
    }

    pub fn mars() -> Self {
        Self::new(3.71, 610.0)
    }

    pub fn venus() -> Self {
        Self::new(8.87, 9.2e6)
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        positive("gravity", self.gravity_m_s2)?;
        positive("target density", self.density_kg_m3)?;
        non_negative("surface pressure", self.surface_pressure_pa)?;
        non_negative("water depth", self.water_depth_m)?;
        positive("transition beta", self.transition_beta)?;
        positive("peak ring onset", self.peak_ring_onset_earth_m)?;
        non_negative("peak ring exponent", self.peak_ring_exponent)?;
        Ok(())
    }

    /// `D_c = D_c0 (g_E / g)^beta`.
    pub fn simple_complex_transition_m(&self) -> f64 {
        self.lithology.transition_earth_m()
            * (G_EARTH / self.gravity_m_s2).powf(self.transition_beta)
    }

    /// Peak-ring onset diameter `D_pr(g)`.
    pub fn peak_ring_onset_m(&self) -> f64 {
        self.peak_ring_onset_earth_m * (G_EARTH / self.gravity_m_s2).powf(self.peak_ring_exponent)
    }

    /// Atmospheric screening threshold (m): the smallest stony projectile that reaches the
    /// ground. Design relation calibrated to Earth (about 100 m, Bland and Artemieva 2006) and
    /// Venus (observed minimum crater of order 3 km), scaling as the atmospheric column mass
    /// `P / g` to the exponent 0.4 and inversely with projectile density. 0 on airless bodies.
    pub fn screening_diameter_m(&self, projectile_density: f64) -> f64 {
        if self.surface_pressure_pa <= 0.0 {
            return 0.0;
        }
        let column_ratio = (self.surface_pressure_pa / self.gravity_m_s2) / (101_325.0 / G_EARTH);
        100.0 * column_ratio.powf(0.4) * (3_000.0 / projectile_density)
    }
}

/// Transient crater diameter (m), Collins et al. 2005 eq. 21.
pub fn transient_diameter_m(proj: &Projectile, target: &ImpactTarget, v_m_s: f64) -> f64 {
    1.161
        * (proj.density_kg_m3 / target.density_kg_m3).cbrt()
        * proj.diameter_m.powf(0.78)
        * v_m_s.powf(0.44)
        * target.gravity_m_s2.powf(-0.22)
        * proj.angle_rad.sin().cbrt()
}

/// Impact melt volume (m^3), eq. 30: `8.9e-12 E sin(theta)`.
pub fn melt_volume_m3(energy_j: f64, angle_rad: f64) -> f64 {
    8.9e-12 * energy_j * angle_rad.sin()
}

/// Ejecta thickness (m) at range `r` from the centre, eq. 47: `D_tc^4 / (112 r^3)`.
pub fn ejecta_thickness_m(d_tc_m: f64, r_m: f64) -> f64 {
    d_tc_m.powi(4) / (112.0 * r_m.powi(3))
}

/// Range at which ejecta thickness falls to `thickness_m`.
pub fn ejecta_range_for_thickness_m(d_tc_m: f64, thickness_m: f64) -> f64 {
    (d_tc_m.powi(4) / (112.0 * thickness_m)).cbrt()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraterMorphology {
    Simple,
    ComplexCentralPeak,
    PeakRing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraterState {
    Fresh,
    Degraded,
    Buried,
    Exhumed,
    Roots,
    Subducted,
    Flooded,
}

/// Outcome of an impact attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ImpactOutcome {
    /// The projectile was stopped by the atmosphere: no crater, only an airburst budget.
    Screened {
        screening_diameter_m: f64,
        airburst_energy_j: f64,
    },
    /// Deep water: no crater at all (`R_w >= 8`).
    WaterSwallowed {
        water_ratio: f64,
    },
    /// A dry-complex crater under `R_w > 3.5` leaves only a resurge feature.
    ResurgeOnly {
        water_ratio: f64,
        transient_diameter_m: f64,
    },
    Crater(Box<ImpactCrater>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImpactCrater {
    pub site: Site,
    pub projectile: Projectile,
    pub gravity_m_s2: f64,
    pub morphology: CraterMorphology,
    pub state: CraterState,
    pub impact_velocity_m_s: f64,
    pub transient_diameter_m: f64,
    pub final_diameter_m: f64,
    pub transition_diameter_m: f64,
    pub transient_depth_m: f64,
    pub final_depth_m: f64,
    pub rim_height_m: f64,
    pub central_peak_diameter_m: Option<f64>,
    pub peak_ring_diameter_m: Option<f64>,
    pub ejecta_continuous_radius_m: f64,
    pub breccia_volume_m3: f64,
    pub melt_volume_m3: f64,
    pub melt_sheet_thickness_m: f64,
    pub water_depth_m: f64,
    pub relief_fraction: f64,
    pub cover_thickness_m: f64,
    pub was_buried: bool,
    pub age_s: f64,
}

/// Fresh craters have kept at least 75 % of their original relief.
pub const FRESH_RELIEF: f64 = 0.75;

impl ImpactCrater {
    /// Excavates a crater (or reports why none forms) per Collins et al. 2005.
    pub fn strike(
        p: &Placement,
        proj: Projectile,
        target: &ImpactTarget,
    ) -> DeepTimeResult<ImpactOutcome> {
        proj.validate()?;
        target.validate()?;
        p.validate()?;
        let d_screen = target.screening_diameter_m(proj.density_kg_m3);
        if proj.diameter_m < d_screen {
            return Ok(ImpactOutcome::Screened {
                screening_diameter_m: d_screen,
                airburst_energy_j: proj.energy_j(),
            });
        }
        // Drag-only deceleration through the column for projectiles that survive entry.
        let v = if target.surface_pressure_pa > 0.0 {
            let cd = 0.7;
            proj.velocity_m_s
                * (-3.0 * cd * target.surface_pressure_pa
                    / (4.0
                        * target.gravity_m_s2
                        * proj.density_kg_m3
                        * proj.diameter_m
                        * proj.angle_rad.sin()))
                .exp()
        } else {
            proj.velocity_m_s
        };
        let d_tc = transient_diameter_m(&proj, target, v);
        finite("transient diameter", d_tc)?;
        let d_c = target.simple_complex_transition_m();
        let simple = 1.25 * d_tc <= d_c;
        let mut d = if simple {
            1.25 * d_tc
        } else {
            1.17 * d_tc.powf(1.13) / d_c.powf(0.13)
        };
        // Water cover (Davison and Collins 2007): R_w = d_w / L.
        let rw = target.water_depth_m / proj.diameter_m;
        if rw >= 8.0 {
            return Ok(ImpactOutcome::WaterSwallowed { water_ratio: rw });
        }
        if !simple && rw > 3.5 {
            return Ok(ImpactOutcome::ResurgeOnly {
                water_ratio: rw,
                transient_diameter_m: d_tc,
            });
        }
        d *= 1.0 - 0.14 * rw;
        let d_pr = target.peak_ring_onset_m();
        let morphology = if simple {
            CraterMorphology::Simple
        } else if d >= d_pr {
            CraterMorphology::PeakRing
        } else {
            CraterMorphology::ComplexCentralPeak
        };
        let d_km = d / 1_000.0;
        let transient_depth = d_tc / (2.0 * 2.0f64.sqrt());
        let final_depth = if simple {
            d / 4.7
        } else {
            400.0 * d_km.powf(0.3)
        };
        // Eq. 48 gives the simple rim; it is evaluated for complex craters as an upper bound.
        let rim = 0.07 * d_tc.powi(4) / d.powi(3);
        let e = proj.energy_j();
        let v_m = melt_volume_m3(e, proj.angle_rad);
        let site = p.site("landforms.impact", d)?;
        let crater = ImpactCrater {
            site,
            projectile: proj,
            gravity_m_s2: target.gravity_m_s2,
            morphology,
            state: CraterState::Fresh,
            impact_velocity_m_s: v,
            transient_diameter_m: d_tc,
            final_diameter_m: d,
            transition_diameter_m: d_c,
            transient_depth_m: transient_depth,
            final_depth_m: final_depth,
            rim_height_m: rim,
            central_peak_diameter_m: (morphology == CraterMorphology::ComplexCentralPeak)
                .then_some(0.22 * d),
            peak_ring_diameter_m: (morphology == CraterMorphology::PeakRing).then_some(0.5 * d),
            ejecta_continuous_radius_m: ejecta_range_for_thickness_m(d_tc, 1.0).max(0.5 * d),
            breccia_volume_m3: 0.032 * d.powi(3),
            melt_volume_m3: v_m,
            melt_sheet_thickness_m: 4.0 * v_m / (PI * d_tc * d_tc),
            water_depth_m: target.water_depth_m,
            relief_fraction: 1.0,
            cover_thickness_m: 0.0,
            was_buried: false,
            age_s: 0.0,
        };
        Ok(ImpactOutcome::Crater(Box::new(crater)))
    }

    /// Relief e-folding time `tau = D^2 / (pi^2 kappa)` for hillslope diffusivity `kappa` (m^2/yr).
    pub fn relief_efold_yr(&self, kappa_m2_yr: f64) -> DeepTimeResult<f64> {
        positive("diffusivity", kappa_m2_yr)?;
        Ok(self.final_diameter_m.powi(2) / (PI * PI * kappa_m2_yr))
    }

    /// Advances diffusive degradation and burial/exhumation bookkeeping.
    /// `cover_thickness_m` is the overlying sediment or flow cover after this step.
    pub fn evolve(
        &mut self,
        dt_yr: f64,
        kappa_m2_yr: f64,
        cover_thickness_m: f64,
    ) -> DeepTimeResult<()> {
        non_negative("dt", dt_yr)?;
        non_negative("cover thickness", cover_thickness_m)?;
        if matches!(self.state, CraterState::Subducted) {
            return Err(invalid("a subducted crater cannot evolve"));
        }
        let tau = self.relief_efold_yr(kappa_m2_yr)?;
        self.relief_fraction *= (-dt_yr / tau).exp();
        self.age_s += dt_yr * crate::common::YEAR_S;
        let buried_now = cover_thickness_m >= self.final_depth_m;
        self.was_buried |= buried_now;
        self.cover_thickness_m = cover_thickness_m;
        self.state = if self.state == CraterState::Flooded {
            CraterState::Flooded
        } else if buried_now {
            CraterState::Buried
        } else if self.relief_fraction < 0.02 {
            CraterState::Roots
        } else if self.was_buried {
            CraterState::Exhumed
        } else if self.relief_fraction >= FRESH_RELIEF {
            CraterState::Fresh
        } else {
            CraterState::Degraded
        };
        Ok(())
    }

    pub fn set_flooded(&mut self, flooded: bool) {
        if flooded {
            self.state = CraterState::Flooded;
        } else if self.state == CraterState::Flooded {
            self.state = CraterState::Degraded;
        }
    }

    /// Marks the crater consumed by subduction at `time_s` (records stay for history).
    pub fn mark_subducted(&mut self, time_s: f64) -> DeepTimeResult<()> {
        finite("subduction time", time_s)?;
        if time_s < self.site.birth_time_s {
            return Err(invalid("subduction predates the impact"));
        }
        self.state = CraterState::Subducted;
        self.site.death_time_s = Some(time_s);
        Ok(())
    }

    /// Visible relief (m): `d * relief_fraction`, zero when buried.
    pub fn visible_relief_m(&self) -> f64 {
        if self.state == CraterState::Buried {
            0.0
        } else {
            self.final_depth_m * self.relief_fraction
        }
    }

    /// Cenote-ring rim-fault weakness multiplier source: the rim radius of the buried crater.
    pub fn rim_radius_m(&self) -> f64 {
        0.5 * self.final_diameter_m
    }
}

impl Landform for ImpactCrater {
    const KIND: deeptime_model::AnchoredKindId = KIND_IMPACT_CRATER;
    const SLUG: &'static str = "landforms.impact_crater";
    fn site(&self) -> &Site {
        &self.site
    }
}
