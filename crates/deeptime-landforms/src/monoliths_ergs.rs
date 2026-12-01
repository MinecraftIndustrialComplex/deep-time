// SPDX-License-Identifier: MPL-2.0
//! Exhumed granite exfoliation domes, jointed sandstone pillar fields and aeolian dune ergs
//! (science spec 04, Regimes D and E).

use crate::common::{
    G_EARTH, KIND_DUNE_ERG, KIND_GRANITE_DOME, KIND_PILLAR_FIELD, Landform, Placement, Site,
    finite, invalid, non_negative, positive,
};
use deeptime_model::DeepTimeResult;
use deeptime_runtime::Philox4x64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

// ---------------------------------------------------------------------------------------------
// Regime D: granite exfoliation domes
// ---------------------------------------------------------------------------------------------

/// `S_dome = clamp((s_j - 5 m) / 45 m, 0, 1) * 1[felsic >= 0.6] * 1[exhumed >= 3 km]`.
pub fn dome_susceptibility(
    felsic_fraction: f64,
    exhumation_depth_m: f64,
    joint_spacing_m: f64,
) -> DeepTimeResult<f64> {
    non_negative("felsic fraction", felsic_fraction)?;
    non_negative("exhumation depth", exhumation_depth_m)?;
    non_negative("joint spacing", joint_spacing_m)?;
    let felsic = if felsic_fraction >= 0.6 { 1.0 } else { 0.0 };
    let exhumed = if exhumation_depth_m >= 3_000.0 {
        1.0
    } else {
        0.0
    };
    Ok(((joint_spacing_m - 5.0) / 45.0).clamp(0.0, 1.0) * felsic * exhumed)
}

/// Sheeting-joint opening condition `sigma_par (k1 + k2) > rho g cos(alpha)` (compression > 0).
pub fn sheeting_opens(
    sigma_par_pa: f64,
    k1_per_m: f64,
    k2_per_m: f64,
    slope_rad: f64,
    density: f64,
) -> bool {
    sigma_par_pa * (k1_per_m + k2_per_m) > density * G_EARTH * slope_rad.cos()
}

/// Sheet thickness `t(z) = t0 + (t_inf - t0)(1 - exp(-z / z_s))`.
pub fn sheet_thickness_m(z_m: f64, t0: f64, t_inf: f64, z_s: f64) -> f64 {
    t0 + (t_inf - t0) * (1.0 - (-z_m / z_s).exp())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomeInputs {
    pub felsic_fraction: f64,
    pub exhumation_depth_m: f64,
    pub joint_spacing_m: f64,
    /// Dome semi-axes: plan radii `a`, `b` and height `c` (m).
    pub semi_axes_m: [f64; 3],
    /// Superellipsoid exponent of the cap (2 is an ellipsoid).
    pub shape_exponent: f64,
    pub surface_parallel_compression_pa: f64,
    /// Depth of the glaciated trough beside the dome (0 if unglaciated).
    pub trough_depth_m: f64,
    pub tributary_trough_depth_m: Option<f64>,
    pub master_joint_azimuth_rad: f64,
    pub rock_density: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraniteDome {
    pub site: Site,
    pub inputs: DomeInputs,
    pub susceptibility: f64,
    pub apex_curvatures_per_m: [f64; 2],
    pub sheeting_opens: bool,
    pub sheeting_depth_m: f64,
    pub sheet_thicknesses_m: Vec<f64>,
    pub wall_angle_deg: Option<f64>,
    pub wall_height_m: f64,
    pub talus_slope_deg: f64,
    pub hanging_valley_drop_m: Option<f64>,
}

impl GraniteDome {
    pub fn exfoliation(p: &Placement, inp: DomeInputs) -> DeepTimeResult<Self> {
        let [a, b, c] = inp.semi_axes_m;
        positive("dome a", a)?;
        positive("dome b", b)?;
        positive("dome c", c)?;
        positive("shape exponent", inp.shape_exponent)?;
        positive("rock density", inp.rock_density)?;
        non_negative("trough depth", inp.trough_depth_m)?;
        finite(
            "surface-parallel compression",
            inp.surface_parallel_compression_pa,
        )?;
        let s = dome_susceptibility(
            inp.felsic_fraction,
            inp.exhumation_depth_m,
            inp.joint_spacing_m,
        )?;
        if s <= 0.0 {
            return Err(invalid(
                "no dome forms: needs felsic >= 0.6, exhumation >= 3 km and joint spacing > 5 m",
            ));
        }
        // Principal curvatures at the apex of the cap: c / a^2 and c / b^2.
        let k = [c / (a * a), c / (b * b)];
        let opens = sheeting_opens(
            inp.surface_parallel_compression_pa,
            k[0],
            k[1],
            0.0,
            inp.rock_density,
        );
        // Broad domes carry sheeting deeper: 8 % of the geometric plan radius, 30 to 100 m.
        let depth = (0.08 * (a * b).sqrt()).clamp(30.0, 100.0);
        let mut sheets = Vec::new();
        if opens {
            let mut z = 0.0;
            while z < depth {
                let mid_guess = z;
                let t = sheet_thickness_m(mid_guess, 0.3, 10.0, 14.0);
                sheets.push(t);
                z += t;
            }
        }
        let wall = (inp.trough_depth_m >= 400.0 && inp.joint_spacing_m >= 20.0)
            .then(|| 80.0 + 10.0 * ((inp.joint_spacing_m - 20.0) / 30.0).clamp(0.0, 1.0));
        let hanging = inp
            .tributary_trough_depth_m
            .map(|trib| {
                non_negative("tributary trough depth", trib)?;
                if trib > inp.trough_depth_m {
                    return Err(invalid("a tributary cannot be deeper than its trunk"));
                }
                Ok(inp.trough_depth_m - trib)
            })
            .transpose()?;
        Ok(Self {
            site: p.site("landforms.granite_dome", a.max(b))?,
            inputs: inp,
            susceptibility: s,
            apex_curvatures_per_m: k,
            sheeting_opens: opens,
            sheeting_depth_m: depth,
            sheet_thicknesses_m: sheets,
            wall_angle_deg: wall,
            wall_height_m: if wall.is_some() {
                inp.trough_depth_m
            } else {
                0.0
            },
            talus_slope_deg: 35.0,
            hanging_valley_drop_m: hanging,
        })
    }

    /// Superellipsoid cap height `z = c (1 - |x/a|^n - |y/b|^n)^(1/n)` (0 outside the footprint).
    pub fn surface_height_m(&self, x_m: f64, y_m: f64) -> f64 {
        let [a, b, c] = self.inputs.semi_axes_m;
        let n = self.inputs.shape_exponent;
        let r = (x_m / a).abs().powf(n) + (y_m / b).abs().powf(n);
        if r >= 1.0 {
            0.0
        } else {
            c * (1.0 - r).powf(1.0 / n)
        }
    }

    /// Cumulative depth of the `k`-th sheet boundary below the surface.
    pub fn sheet_depth_m(&self, k: usize) -> Option<f64> {
        (k <= self.sheet_thicknesses_m.len()).then(|| self.sheet_thicknesses_m[..k].iter().sum())
    }
}

impl Landform for GraniteDome {
    const KIND: deeptime_model::AnchoredKindId = KIND_GRANITE_DOME;
    const SLUG: &'static str = "landforms.granite_dome";
    fn site(&self) -> &Site {
        &self.site
    }
}

// ---------------------------------------------------------------------------------------------
// Regime E.1: jointed quartz-sandstone pillar fields
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PillarInputs {
    pub quartz_sandstone: bool,
    pub thickness_m: f64,
    pub dip_deg: f64,
    pub precip_mm: f64,
    pub joint_spacing_m: [f64; 2],
    pub joint_azimuth_rad: f64,
    /// Wall retreat per side (m/yr), 30 to 84 mm/kyr at Wulingyuan.
    pub wall_erosion_m_yr: f64,
    /// River incision that opens relief to base level (m/yr).
    pub incision_m_yr: f64,
    pub relief_to_base_level_m: f64,
    pub cap_thickness_m: f64,
    pub lambda_max: f64,
    pub rock_density: f64,
    pub area_m2: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PillarState {
    /// Relief still limited by incision.
    Growing,
    /// Slenderness hit `lambda_max`: toppling and base notching cap the height.
    ToppleLimited,
    /// Joint widening consumed the pillar width.
    Consumed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PillarSample {
    pub x_m: f64,
    pub y_m: f64,
    pub half_width_m: f64,
    pub height_m: f64,
    pub cap_thickness_m: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PillarField {
    pub site: Site,
    pub inputs: PillarInputs,
    pub susceptibility: f64,
    pub age_yr: f64,
    pub pillar_width_m: f64,
    pub pillar_height_m: f64,
    pub slenderness: f64,
    pub base_stress_pa: f64,
    pub pillar_count: f64,
    pub state: PillarState,
}

/// `S_pil = 1[quartz sandstone, t >= 100 m, near flat] * clamp((P - 800) / 800, 0, 1) * Joint`.
pub fn pillar_susceptibility(i: &PillarInputs) -> f64 {
    let flat = i.dip_deg <= 5.0;
    let joints = i.joint_spacing_m.iter().all(|s| (10.0..=60.0).contains(s));
    if i.quartz_sandstone && i.thickness_m >= 100.0 && flat && joints {
        ((i.precip_mm - 800.0) / 800.0).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl PillarField {
    pub fn new(p: &Placement, inputs: PillarInputs, age_yr: f64) -> DeepTimeResult<Self> {
        non_negative("age", age_yr)?;
        non_negative("wall erosion", inputs.wall_erosion_m_yr)?;
        non_negative("incision", inputs.incision_m_yr)?;
        non_negative("relief to base level", inputs.relief_to_base_level_m)?;
        non_negative("cap thickness", inputs.cap_thickness_m)?;
        positive("lambda_max", inputs.lambda_max)?;
        positive("rock density", inputs.rock_density)?;
        positive("area", inputs.area_m2)?;
        let s = pillar_susceptibility(&inputs);
        if s <= 0.0 {
            return Err(invalid(
                "no pillar forest: needs flat quartz sandstone >= 100 m, P > 800 mm, joints 10 to 60 m",
            ));
        }
        let site = p.site("landforms.pillar_field", (inputs.area_m2 / PI).sqrt())?;
        let mut f = Self {
            site,
            inputs,
            susceptibility: s,
            age_yr: 0.0,
            pillar_width_m: 0.0,
            pillar_height_m: 0.0,
            slenderness: 0.0,
            base_stress_pa: 0.0,
            pillar_count: 0.0,
            state: PillarState::Growing,
        };
        f.advance(age_yr)?;
        Ok(f)
    }

    /// Advances age and recomputes `w = s_j - 2 e_j`, `h = min(t_ss, relief, lambda_max w)`.
    pub fn advance(&mut self, dt_yr: f64) -> DeepTimeResult<()> {
        non_negative("dt", dt_yr)?;
        self.age_yr += dt_yr;
        let i = &self.inputs;
        let s_min = i.joint_spacing_m[0].min(i.joint_spacing_m[1]);
        let w = s_min - 2.0 * i.wall_erosion_m_yr * self.age_yr;
        self.pillar_count = i.area_m2 / (i.joint_spacing_m[0] * i.joint_spacing_m[1]);
        if w <= 0.0 {
            self.pillar_width_m = 0.0;
            self.pillar_height_m = 0.0;
            self.slenderness = 0.0;
            self.base_stress_pa = 0.0;
            self.state = PillarState::Consumed;
            return Ok(());
        }
        let relief = (i.incision_m_yr * self.age_yr)
            .min(i.relief_to_base_level_m)
            .min(i.thickness_m);
        let cap = i.lambda_max * w;
        self.pillar_width_m = w;
        self.pillar_height_m = relief.min(cap);
        self.state = if relief > cap {
            PillarState::ToppleLimited
        } else {
            PillarState::Growing
        };
        self.slenderness = self.pillar_height_m / w;
        self.base_stress_pa = i.rock_density * G_EARTH * self.pillar_height_m;
        Ok(())
    }

    /// Up to `n` pillars on the jittered joint lattice (cell `s_j1 x s_j2`, jitter 0.15 cell).
    pub fn sample_pillars(&self, rng: &Philox4x64, n: usize) -> Vec<PillarSample> {
        let [s1, s2] = self.inputs.joint_spacing_m;
        let side = (n as f64).sqrt().ceil().max(1.0) as usize;
        let mut out = Vec::with_capacity(n);
        if self.state == PillarState::Consumed {
            return out;
        }
        for k in 0..n {
            let (ix, iy) = ((k % side) as f64, (k / side) as f64);
            let d = 4 * k as u64;
            let jx = (rng.f64(d) - 0.5) * 0.3;
            let jy = (rng.f64(d + 1) - 0.5) * 0.3;
            let hv = 1.0 + 0.15 * (rng.f64(d + 2) - 0.5);
            out.push(PillarSample {
                x_m: (ix + jx) * s1,
                y_m: (iy + jy) * s2,
                half_width_m: 0.5 * self.pillar_width_m,
                height_m: self.pillar_height_m * hv,
                cap_thickness_m: self.inputs.cap_thickness_m,
            });
        }
        out
    }
}

impl Landform for PillarField {
    const KIND: deeptime_model::AnchoredKindId = KIND_PILLAR_FIELD;
    const SLUG: &'static str = "landforms.pillar_field";
    fn site(&self) -> &Site {
        &self.site
    }
}

// ---------------------------------------------------------------------------------------------
// Regime E.2: aeolian dune ergs
// ---------------------------------------------------------------------------------------------

/// A wind bin in the record's local frame: mean flow vector (toward) and occurrence frequency.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindBin {
    pub east_m_s: f64,
    pub north_m_s: f64,
    pub frequency: f64,
}

impl WindBin {
    pub fn speed(&self) -> f64 {
        self.east_m_s.hypot(self.north_m_s)
    }
    /// Flow-toward azimuth, radians counter-clockwise from local east.
    pub fn direction_rad(&self) -> f64 {
        self.north_m_s.atan2(self.east_m_s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuneType {
    Barchan,
    Transverse,
    Linear,
    Oblique,
    Star,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErgStatus {
    Active,
    Partly,
    Stable,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SandParams {
    pub grain_diameter_m: f64,
    pub grain_density: f64,
    pub air_density: f64,
    pub gravity_m_s2: f64,
    /// Bagnold threshold coefficient `A`.
    pub bagnold_a: f64,
    /// Reference height of the wind record (m).
    pub wind_height_m: f64,
    /// Flux coefficient `C` of `q = C (rho_a / g) sqrt(d / D_ref) u*^3`.
    pub flux_c: f64,
    pub d_ref_m: f64,
    pub bulk_density: f64,
    /// Atmospheric boundary layer depth bounding giant dune wavelength (m).
    pub h_abl_m: f64,
    pub c_lambda: f64,
}

impl SandParams {
    /// 250 micron quartz sand in air at 10 m reference height.
    pub fn earth() -> Self {
        Self {
            grain_diameter_m: 250.0e-6,
            grain_density: 2_650.0,
            air_density: 1.2,
            gravity_m_s2: G_EARTH,
            bagnold_a: 0.1,
            wind_height_m: 10.0,
            flux_c: 1.8,
            d_ref_m: 250.0e-6,
            bulk_density: 1_600.0,
            h_abl_m: 2_000.0,
            c_lambda: 1.2,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        positive("grain diameter", self.grain_diameter_m)?;
        positive("grain density", self.grain_density)?;
        positive("air density", self.air_density)?;
        positive("gravity", self.gravity_m_s2)?;
        positive("Bagnold A", self.bagnold_a)?;
        positive("wind height", self.wind_height_m)?;
        positive("flux coefficient", self.flux_c)?;
        positive("D_ref", self.d_ref_m)?;
        positive("bulk density", self.bulk_density)?;
        positive("h_ABL", self.h_abl_m)?;
        positive("c_lambda", self.c_lambda)?;
        Ok(())
    }

    /// Threshold friction velocity `u*_t = A sqrt((rho_s - rho_a) g d / rho_a)` (m/s).
    /// Note: with `A = 0.1` this is 0.23 m/s for 250 micron quartz; the 0.18 m/s printed in the
    /// science spec corresponds to `A = 0.077`, so `A` is an explicit input here.
    pub fn threshold_friction_velocity(&self) -> f64 {
        self.bagnold_a
            * ((self.grain_density - self.air_density) * self.gravity_m_s2 * self.grain_diameter_m
                / self.air_density)
                .sqrt()
    }

    fn log_law(&self) -> f64 {
        (self.wind_height_m / (self.grain_diameter_m / 30.0)).ln()
    }

    /// Friction velocity from the reference wind speed (log law, `z0 = d / 30`).
    pub fn friction_velocity(&self, wind_m_s: f64) -> f64 {
        0.4 * wind_m_s / self.log_law()
    }

    pub fn threshold_wind_m_s(&self) -> f64 {
        self.threshold_friction_velocity() * self.log_law() / 0.4
    }

    /// Saturated mass flux (kg/m/s) for friction velocity `u*` above threshold, else 0.
    pub fn flux_kg_m_s(&self, u_star: f64) -> f64 {
        if u_star <= self.threshold_friction_velocity() {
            return 0.0;
        }
        self.flux_c
            * (self.air_density / self.gravity_m_s2)
            * (self.grain_diameter_m / self.d_ref_m).sqrt()
            * u_star.powi(3)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuneErg {
    pub site: Site,
    pub dune_type: DuneType,
    pub status: ErgStatus,
    /// Crest azimuth modulo pi (rad from local east), `None` for star dunes (no preferred axis).
    pub crest_azimuth_rad: Option<f64>,
    /// Resultant sand-flux direction (rad from local east, flow toward).
    pub resultant_direction_rad: f64,
    pub drift_potential: f64,
    pub resultant_drift_potential: f64,
    pub rdp_over_dp: f64,
    pub sand_availability: f64,
    pub sand_thickness_m: f64,
    pub wavelength_m: f64,
    pub height_m: f64,
    pub migration_m_yr: f64,
    pub mobility_index: f64,
    pub winds: Vec<WindBin>,
}

/// Floor on `P / PET` representing hyperarid conditions (avoids a division by zero in `M`).
pub const ARIDITY_FLOOR: f64 = 0.01;

/// Crest azimuth maximizing gross bedform-normal transport `sum q_i |sin(theta_i - theta)|`.
pub fn bed_instability_crest(flux: &[(f64, f64)]) -> f64 {
    let n = 360;
    let mut best = (0.0, f64::NEG_INFINITY);
    for k in 0..n {
        let th = PI * k as f64 / n as f64;
        let g: f64 = flux.iter().map(|&(q, a)| q * (a - th).sin().abs()).sum();
        if g > best.1 {
            best = (th, g);
        }
    }
    best.0
}

impl DuneErg {
    #[allow(clippy::too_many_arguments)]
    pub fn from_winds(
        p: &Placement,
        sand: &SandParams,
        winds: &[WindBin],
        sand_availability: f64,
        sand_thickness_m: f64,
        precip_over_pet: f64,
        pattern_wavelength_m: f64,
        area_m2: f64,
    ) -> DeepTimeResult<Self> {
        sand.validate()?;
        non_negative("sand thickness", sand_thickness_m)?;
        non_negative("P/PET", precip_over_pet)?;
        positive("pattern wavelength", pattern_wavelength_m)?;
        positive("erg area", area_m2)?;
        if !(0.0..=1.0).contains(&sand_availability) {
            return Err(invalid("sand availability must be in [0, 1]"));
        }
        if winds.is_empty() {
            return Err(invalid("an erg needs at least one wind bin"));
        }
        let total_f: f64 = winds.iter().map(|w| w.frequency).sum();
        if winds
            .iter()
            .any(|w| !(w.east_m_s.is_finite() && w.north_m_s.is_finite() && w.frequency >= 0.0))
            || (total_f - 1.0).abs() > 1e-6
        {
            return Err(invalid("wind bin frequencies must be finite and sum to 1"));
        }
        let ut = sand.threshold_wind_m_s();
        let (mut dp, mut rx, mut ry) = (0.0, 0.0, 0.0);
        let mut flux = Vec::with_capacity(winds.len());
        let (mut qx, mut qy) = (0.0, 0.0);
        let mut frac_above = 0.0;
        for w in winds {
            let u = w.speed();
            let a = w.direction_rad();
            if u > ut {
                let d = u * u * (u - ut) * w.frequency;
                dp += d;
                rx += d * a.cos();
                ry += d * a.sin();
                frac_above += w.frequency;
            }
            let q = sand.flux_kg_m_s(sand.friction_velocity(u)) * w.frequency;
            flux.push((q, a));
            qx += q * a.cos();
            qy += q * a.sin();
        }
        if dp <= 0.0 {
            return Err(invalid("no wind exceeds the transport threshold: no erg"));
        }
        let rdp = rx.hypot(ry);
        let ratio = rdp / dp;
        let resultant = ry.atan2(rx);
        let low_sand = sand_availability < 0.5;
        let dune_type = if ratio > 0.7 {
            if low_sand {
                DuneType::Barchan
            } else {
                DuneType::Transverse
            }
        } else if ratio >= 0.3 {
            if low_sand {
                DuneType::Linear
            } else {
                DuneType::Oblique
            }
        } else {
            DuneType::Star
        };
        let crest = match dune_type {
            DuneType::Barchan | DuneType::Transverse | DuneType::Oblique => {
                Some(bed_instability_crest(&flux))
            }
            DuneType::Linear => Some(resultant.rem_euclid(PI)),
            DuneType::Star => None,
        };
        let wavelength = pattern_wavelength_m.clamp(20.0, sand.c_lambda * sand.h_abl_m);
        let r_h = match dune_type {
            DuneType::Barchan | DuneType::Transverse => 0.1,
            DuneType::Linear => 0.08,
            DuneType::Oblique => 0.1,
            DuneType::Star => 0.12,
        };
        let height = r_h * wavelength;
        let q_res = qx.hypot(qy) * crate::common::YEAR_S;
        let migration = q_res / (sand.bulk_density * height);
        let mobility = 100.0 * frac_above / precip_over_pet.max(ARIDITY_FLOOR);
        let status = if mobility > 200.0 {
            ErgStatus::Active
        } else if mobility >= 50.0 {
            ErgStatus::Partly
        } else {
            ErgStatus::Stable
        };
        Ok(Self {
            site: p.site("landforms.dune_erg", (area_m2 / PI).sqrt())?,
            dune_type,
            status,
            crest_azimuth_rad: crest,
            resultant_direction_rad: resultant,
            drift_potential: dp,
            resultant_drift_potential: rdp,
            rdp_over_dp: ratio,
            sand_availability,
            sand_thickness_m,
            wavelength_m: wavelength,
            height_m: height,
            migration_m_yr: migration,
            mobility_index: mobility,
            winds: winds.to_vec(),
        })
    }
}

impl Landform for DuneErg {
    const KIND: deeptime_model::AnchoredKindId = KIND_DUNE_ERG;
    const SLUG: &'static str = "landforms.dune_erg";
    fn site(&self) -> &Site {
        &self.site
    }
}
