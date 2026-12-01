// SPDX-License-Identifier: MPL-2.0
//! Darwinian coral reefs and atolls (science spec 04, Regime G; Toomey, Ashton and Perron 2013).
//!
//! A 1-D radial island carries a volcanic basement and a reef thickness per cell. Reef growth is
//! the Bosscher-Schlager light law `G(z) = G_max tanh(I_0 exp(-k z) / I_k)` at water depth `z`
//! below sea level, scaled by a thermal habitat window, with production decaying from the
//! outermost reef margin into the restricted interior (the usual carbonate-platform "bucket"). Subsidence comes from the grid (never integrated by the
//! volcano registry), sea level oscillates on kyr steps, exposed reef dissolves at the karst
//! `D_k` (Purdy-Winterer lagoons) and exposed volcanic rock erodes. Fringing, barrier and atoll
//! morphologies are CLASSIFIED from the evolving profile, never prescribed.

use crate::common::{
    KIND_REEF_COMPLEX, Landform, Placement, Site, finite, invalid, non_negative, positive,
    smoothstep,
};
use deeptime_model::DeepTimeResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReefParams {
    pub g_max_m_yr: f64,
    /// Surface light over saturation light `I_0 / I_k`.
    pub i0_over_ik: f64,
    /// Light attenuation coefficient (1/m), 0.04 clear to 0.5 turbid.
    pub k_per_m: f64,
    /// Production multiplier deep in the lagoon interior (restricted, turbid back-reef water).
    pub back_reef_factor: f64,
    /// Distance from the outermost reef margin over which production decays to the interior
    /// value (windward margin growth versus restricted interior, m).
    pub margin_decay_m: f64,
    /// A cell is a crest when its top is within this distance below sea level (m).
    pub crest_tolerance_m: f64,
    pub lagoon_depth_threshold_m: f64,
    pub min_reef_thickness_m: f64,
    /// Subaerial erosion of exposed volcanic basement (m/yr).
    pub island_erosion_m_yr: f64,
    /// Supply-limited carbonate sediment infill of the lagoon interior (m/yr, depth independent).
    /// Once interior reef production gives up, the lagoon deepens at `subsidence - infill`.
    pub lagoon_infill_m_yr: f64,
    /// Dissolution of exposed reef limestone (m/yr); the `D_k` of the karst solver.
    pub karst_dk_m_yr: f64,
    pub max_substep_yr: f64,
}

impl ReefParams {
    /// `G_m = 8 mm/yr`, `I_0 / I_k = 8`, `k = 0.1 /m`, `D_k = 50 m/Myr`.
    pub fn tropical() -> Self {
        Self {
            g_max_m_yr: 0.008,
            i0_over_ik: 8.0,
            k_per_m: 0.1,
            back_reef_factor: 0.15,
            margin_decay_m: 500.0,
            crest_tolerance_m: 5.0,
            lagoon_depth_threshold_m: 5.0,
            min_reef_thickness_m: 2.0,
            island_erosion_m_yr: 1.0e-4,
            lagoon_infill_m_yr: 2.5e-4,
            karst_dk_m_yr: 5.0e-5,
            max_substep_yr: 500.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        positive("G_max", self.g_max_m_yr)?;
        positive("I0/Ik", self.i0_over_ik)?;
        positive("light attenuation", self.k_per_m)?;
        positive("back-reef factor", self.back_reef_factor)?;
        positive("margin decay length", self.margin_decay_m)?;
        non_negative("crest tolerance", self.crest_tolerance_m)?;
        non_negative("lagoon threshold", self.lagoon_depth_threshold_m)?;
        non_negative("minimum reef thickness", self.min_reef_thickness_m)?;
        non_negative("island erosion", self.island_erosion_m_yr)?;
        non_negative("lagoon infill", self.lagoon_infill_m_yr)?;
        non_negative("karst D_k", self.karst_dk_m_yr)?;
        positive("max substep", self.max_substep_yr)?;
        Ok(())
    }

    /// `G(z)` in m/yr at water depth `z` (zero when the surface is exposed).
    pub fn growth_m_yr(&self, depth_m: f64) -> f64 {
        if depth_m < 0.0 {
            return 0.0;
        }
        self.g_max_m_yr * (self.i0_over_ik * (-self.k_per_m * depth_m).exp()).tanh()
    }

    /// Depth where production falls to 1 % of `G_max` (the photic floor, m).
    pub fn photic_depth_m(&self) -> f64 {
        (self.i0_over_ik / 0.01f64.atanh()).ln() / self.k_per_m
    }
}

/// Thermal habitat window `f_T = smoothstep(18, 23, SST_min) (1 - smoothstep(30.5, 33, SST_max))`.
pub fn thermal_factor(sst_min_c: f64, sst_max_c: f64) -> f64 {
    smoothstep(18.0, 23.0, sst_min_c) * (1.0 - smoothstep(30.5, 33.0, sst_max_c))
}

/// Prescribed glacial sea-level cycle with cosine easing, `h = 0` at the interglacial highstand:
/// plateau (phase 0 to 0.15 and 0.95 to 1), slow fall to `-amplitude` (0.15 to 0.85), fast rise
/// (0.85 to 0.95). With a 100 kyr period this is a 20 kyr highstand, 70 kyr fall, 10 kyr rise.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlacialSeaLevel {
    pub period_yr: f64,
    pub amplitude_m: f64,
}

impl GlacialSeaLevel {
    pub fn toomey(period_yr: f64, amplitude_m: f64) -> DeepTimeResult<Self> {
        positive("period", period_yr)?;
        non_negative("amplitude", amplitude_m)?;
        Ok(Self {
            period_yr,
            amplitude_m,
        })
    }

    pub fn level_m(&self, t_yr: f64) -> f64 {
        let ease = |x: f64| 0.5 * (1.0 - (std::f64::consts::PI * x).cos());
        let phase = (t_yr / self.period_yr).rem_euclid(1.0);
        let depth = if phase < 0.15 || phase >= 0.95 {
            0.0
        } else if phase < 0.85 {
            ease((phase - 0.15) / 0.70)
        } else {
            1.0 - ease((phase - 0.85) / 0.10)
        };
        -self.amplitude_m * depth
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReefMorphology {
    /// Island present, no reef yet.
    NoReef,
    Fringing,
    Barrier,
    Atoll,
    /// Reef rim and interior filled to the crest: no lagoon, no island.
    Platform,
    /// Reef exists but no part of it reaches the crest zone: given up (guyot).
    Drowned,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReefReport {
    pub morphology: ReefMorphology,
    pub rim_radius_m: f64,
    pub lagoon_inner_radius_m: f64,
    pub lagoon_outer_radius_m: f64,
    pub lagoon_width_m: f64,
    pub lagoon_depth_m: f64,
    /// Highest volcanic basement relative to sea level (m); negative once fully drowned.
    pub island_summit_m: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageObservation {
    pub time_yr: f64,
    pub sea_level_m: f64,
    pub morphology: ReefMorphology,
    pub lagoon_width_m: f64,
    pub island_summit_m: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReefComplex {
    pub site: Site,
    pub params: ReefParams,
    pub dr_m: f64,
    /// Volcanic basement elevation per radial cell (m, relative to the present datum).
    pub basement_m: Vec<f64>,
    /// Reef limestone thickness per radial cell (m).
    pub reef_m: Vec<f64>,
    pub subsidence_m_yr: f64,
    pub age_yr: f64,
    /// Morphology at every observed highstand, appended only when it changes.
    pub history: Vec<StageObservation>,
}

impl ReefComplex {
    /// Volcanic shield island on the seafloor: `z = (S + D)(1 - rho^2)^1.5 - D`, sized so that
    /// the shoreline sits at `shoreline_radius_m` (`S` summit elevation, `D` seafloor depth).
    pub fn on_shield_island(
        p: &Placement,
        params: ReefParams,
        summit_m: f64,
        seafloor_depth_m: f64,
        shoreline_radius_m: f64,
        dr_m: f64,
        n_cells: usize,
    ) -> DeepTimeResult<Self> {
        params.validate()?;
        positive("island summit", summit_m)?;
        positive("seafloor depth", seafloor_depth_m)?;
        positive("shoreline radius", shoreline_radius_m)?;
        positive("radial spacing", dr_m)?;
        if n_cells < 8 || (n_cells as f64) * dr_m < 2.0 * shoreline_radius_m {
            return Err(invalid(
                "radial grid must reach at least twice the shoreline radius",
            ));
        }
        let ratio = seafloor_depth_m / (summit_m + seafloor_depth_m);
        let rho_s = (1.0 - ratio.powf(2.0 / 3.0)).sqrt();
        let big_r = shoreline_radius_m / rho_s;
        let basement: Vec<f64> = (0..n_cells)
            .map(|i| {
                let rho = (i as f64 + 0.5) * dr_m / big_r;
                if rho >= 1.0 {
                    -seafloor_depth_m
                } else {
                    (summit_m + seafloor_depth_m) * (1.0 - rho * rho).powf(1.5) - seafloor_depth_m
                }
            })
            .collect();
        Ok(Self {
            site: p.site("landforms.reef", n_cells as f64 * dr_m)?,
            params,
            dr_m,
            reef_m: vec![0.0; n_cells],
            basement_m: basement,
            subsidence_m_yr: 0.0,
            age_yr: 0.0,
            history: Vec::new(),
        })
    }

    fn bed(&self, i: usize) -> f64 {
        self.basement_m[i] + self.reef_m[i]
    }

    /// Advances `dt_yr`. Sea level moves linearly from `sl_start_m` to `sl_end_m`; `subsidence`
    /// (m/yr, positive down) is the grid thermal plus flexural basement lowering.
    pub fn step(
        &mut self,
        dt_yr: f64,
        subsidence_m_yr: f64,
        sl_start_m: f64,
        sl_end_m: f64,
        thermal: f64,
    ) -> DeepTimeResult<()> {
        non_negative("dt", dt_yr)?;
        finite("subsidence", subsidence_m_yr)?;
        finite("sea level start", sl_start_m)?;
        finite("sea level end", sl_end_m)?;
        if !(0.0..=1.0).contains(&thermal) {
            return Err(invalid("thermal factor must be in [0, 1]"));
        }
        self.subsidence_m_yr = subsidence_m_yr;
        let n_sub = (dt_yr / self.params.max_substep_yr).ceil().max(1.0) as usize;
        let h_dt = dt_yr / n_sub as f64;
        let n = self.basement_m.len();
        let pr = self.params;
        for s in 0..n_sub {
            let f = (s as f64 + 0.5) / n_sub as f64;
            let h = sl_start_m + f * (sl_end_m - sl_start_m);
            let outer = (0..n)
                .rev()
                .find(|&i| self.reef_m[i] >= pr.min_reef_thickness_m);
            for i in (0..n).rev() {
                self.basement_m[i] -= subsidence_m_yr * h_dt;
                let bed = self.bed(i);
                let z = h - bed;
                if z >= 0.0 {
                    let x = outer.map_or(0.0, |o| (o as f64 - i as f64).max(0.0) * self.dr_m);
                    let factor = pr.back_reef_factor
                        + (1.0 - pr.back_reef_factor) * (-x / pr.margin_decay_m).exp();
                    let infill = if x > 0.0 { pr.lagoon_infill_m_yr } else { 0.0 };
                    let grow = (pr.growth_m_yr(z) * thermal * factor + infill) * h_dt;
                    self.reef_m[i] += grow.min(z);
                } else if self.reef_m[i] > 0.0 {
                    self.reef_m[i] = (self.reef_m[i] - pr.karst_dk_m_yr * h_dt).max(0.0);
                } else {
                    self.basement_m[i] =
                        (self.basement_m[i] - pr.island_erosion_m_yr * h_dt).max(h);
                }
            }
        }
        self.age_yr += dt_yr;
        Ok(())
    }

    /// Classifies the current profile at sea level `h_m`.
    pub fn classify(&self, h_m: f64) -> ReefReport {
        let pr = &self.params;
        let n = self.basement_m.len();
        let r_of = |i: usize| (i as f64 + 0.5) * self.dr_m;
        let summit = self
            .basement_m
            .iter()
            .fold(f64::NEG_INFINITY, |a, &b| a.max(b))
            - h_m;
        let rim = (0..n).rev().find(|&i| {
            self.reef_m[i] >= pr.min_reef_thickness_m && self.bed(i) >= h_m - pr.crest_tolerance_m
        });
        let report = |morphology, rim_r, inner, outer, depth| ReefReport {
            morphology,
            rim_radius_m: rim_r,
            lagoon_inner_radius_m: inner,
            lagoon_outer_radius_m: outer,
            lagoon_width_m: outer - inner,
            lagoon_depth_m: depth,
            island_summit_m: summit,
        };
        let Some(rim) = rim else {
            let any_reef = self.reef_m.iter().any(|&r| r >= pr.min_reef_thickness_m);
            let m = if any_reef {
                ReefMorphology::Drowned
            } else {
                ReefMorphology::NoReef
            };
            return report(m, 0.0, 0.0, 0.0, 0.0);
        };
        let threshold = h_m - pr.lagoon_depth_threshold_m;
        let (mut inner, mut outer, mut depth) = (0.0f64, 0.0f64, 0.0f64);
        if let Some(j) = (0..=rim).rev().find(|&i| self.bed(i) < threshold) {
            outer = r_of(j) + 0.5 * self.dr_m;
            let mut k = j;
            while k > 0 && self.bed(k - 1) < threshold {
                k -= 1;
            }
            inner = if k == 0 {
                0.0
            } else {
                r_of(k) - 0.5 * self.dr_m
            };
            depth = (k..=j).map(|i| h_m - self.bed(i)).fold(0.0, f64::max);
        }
        let width = outer - inner;
        let morphology = if summit > 0.0 {
            if width < 300.0 {
                ReefMorphology::Fringing
            } else {
                ReefMorphology::Barrier
            }
        } else if width >= 300.0 {
            ReefMorphology::Atoll
        } else {
            ReefMorphology::Platform
        };
        report(morphology, r_of(rim), inner, outer, depth)
    }

    /// Records the morphology at a highstand observation when it differs from the last one.
    pub fn observe(&mut self, sea_level_m: f64) -> ReefReport {
        let rep = self.classify(sea_level_m);
        if self
            .history
            .last()
            .is_none_or(|o| o.morphology != rep.morphology)
        {
            self.history.push(StageObservation {
                time_yr: self.age_yr,
                sea_level_m,
                morphology: rep.morphology,
                lagoon_width_m: rep.lagoon_width_m,
                island_summit_m: rep.island_summit_m,
            });
        }
        rep
    }
}

impl Landform for ReefComplex {
    const KIND: deeptime_model::AnchoredKindId = KIND_REEF_COMPLEX;
    const SLUG: &'static str = "landforms.reef_complex";
    fn site(&self) -> &Site {
        &self.site
    }
}
