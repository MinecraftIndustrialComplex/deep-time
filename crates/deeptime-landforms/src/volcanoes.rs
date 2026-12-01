// SPDX-License-Identifier: MPL-2.0
//! Volcanoes, hotspot chains and LIP columnar basalts (science spec 04, Regime A).
//!
//! The registry stores each edifice ONLY as a height `H_ed` above its own basement. It never
//! carries a subsidence integral: thermal subsidence and flexure already live in the grid
//! elevation fields, so the summit is `z_basement(grid) + H_ed - E` (fix of V1 double sinking).
//! The edifice load enters the lithosphere as a SIGNED sub-grid Kelvin moat: positive while
//! building (moat plus peripheral arch), negative while eroding (rebound plus reversed arch).

use crate::common::{
    G_EARTH, KIND_VOLCANO, Landform, Placement, Site, bisect, finite, invalid, kei, non_negative,
    positive, smoothstep, truncated_lognormal,
};
use deeptime_kernel::column::erf;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const YEAR_PER_MYR: f64 = 1.0e6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolcanoKind {
    ArcStratovolcano,
    Shield,
    Caldera,
    CinderField,
    LipFloodBasalt,
}

/// Seamount state machine: `Active -> Dormant -> SubaerialEroding -> Planed -> Guyot -> Drowned`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdificeState {
    Active,
    Dormant,
    SubaerialEroding,
    Planed,
    Guyot,
    Drowned,
}

/// Maximum shield or edifice height above its own base: `9 km * (g_E / g)`.
pub fn max_edifice_height_m(gravity_m_s2: f64) -> DeepTimeResult<f64> {
    positive("gravity", gravity_m_s2)?;
    Ok(9_000.0 * G_EARTH / gravity_m_s2)
}

/// Grosse et al. 2014 composite-volcano height (m): lognormal (mean 1.13 km, s.d. 0.55 km,
/// median 1.02 km) truncated to `[0.17, 4.6] km`, the upper cap scaled by `g_E / g`.
pub fn sample_stratovolcano_height_m(p: &Placement) -> DeepTimeResult<f64> {
    let rng = p.stream("volcano.height")?;
    let sigma = (1.0 + (0.55f64 / 1.13).powi(2)).ln().sqrt();
    let mu = 1130.0f64.ln() - sigma * sigma / 2.0;
    truncated_lognormal(
        &rng,
        0,
        mu.exp(),
        sigma,
        170.0,
        4_600.0 * G_EARTH / p.gravity_m_s2,
    )
}

/// Cone flank profile `z = H (1 - rho)^p`, `rho = r / R_b`.
pub fn cone_height_m(h: f64, rho: f64, p: f64) -> f64 {
    if rho >= 1.0 {
        0.0
    } else {
        h * (1.0 - rho.max(0.0)).powf(p)
    }
}

/// Exact volume of `z = H (1 - rho)^p` over radius `R`: `2 pi H R^2 / ((p + 1)(p + 2))`.
pub fn cone_volume_m3(h: f64, r: f64, p: f64) -> f64 {
    2.0 * PI * h * r * r / ((p + 1.0) * (p + 2.0))
}

/// Exact volume of the shield `z = H (1 - rho^2)^1.5`: `pi R^2 H / 2.5`.
pub fn shield_volume_m3(h: f64, r: f64) -> f64 {
    PI * r * r * h / 2.5
}

/// O'Hara et al. 2024 eroded share of cone volume (percent) at age `t_yr`.
pub fn eroded_percent(t_yr: f64) -> DeepTimeResult<f64> {
    positive("edifice age (yr)", t_yr)?;
    Ok((5.36 * t_yr.log10() - 1.56).clamp(5.0, 40.0))
}

/// Log-mean age of first and last activity (years since); active cones use 1 kyr as last.
pub fn edifice_age_yr(since_first_yr: f64, since_last_yr: f64) -> DeepTimeResult<f64> {
    positive("time since first activity", since_first_yr)?;
    positive("time since last activity", since_last_yr)?;
    if since_last_yr > since_first_yr {
        return Err(invalid("last activity cannot predate first activity"));
    }
    Ok(10f64.powf(0.5 * (since_first_yr.log10() + since_last_yr.log10())))
}

/// O'Hara radial gully morphology and its solved amplitude.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GullyState {
    pub eroded_fraction: f64,
    pub basin_count: f64,
    pub width_angle_deg: f64,
    pub profile_exponent_q: f64,
    /// Fraction of height above which the summit is never gullied (0.70).
    pub ungullied_height_fraction: f64,
    /// Peak gully depth `A(t)` solved so that `integral(depth dA) = f_er V_cone`.
    pub amplitude_m: f64,
    pub age_yr: f64,
}

impl GullyState {
    /// Maturity from edifice age; `edifice_height`, `base_radius` and `profile_p` give `V_cone`.
    pub fn at_age(age_yr: f64, h: f64, r_b: f64, p: f64) -> DeepTimeResult<Self> {
        let f = eroded_percent(age_yr)? / 100.0;
        // Young (5 %) to old (35 % and beyond) interpolation of the morphology parameters.
        let m = ((f * 100.0 - 5.0) / 30.0).clamp(0.0, 1.0);
        let n = 16.0 - 8.0 * m;
        let q = 1.5 - 0.8 * m;
        let width = (20.0 + 30.0 * ((f * 100.0 - 10.0) / 25.0).clamp(0.0, 1.0)).clamp(20.0, 50.0);
        let target = f * cone_volume_m3(h, r_b, p);
        // Mean of c_N over azimuth is 1 / (q + 1) exactly; the radial window is integrated.
        let iw = gully_window_integral(p);
        let a = target * (q + 1.0) / (2.0 * PI * r_b * r_b * iw);
        finite("gully amplitude", a)?;
        Ok(Self {
            eroded_fraction: f,
            basin_count: n,
            width_angle_deg: width,
            profile_exponent_q: q,
            ungullied_height_fraction: 0.70,
            amplitude_m: a,
            age_yr,
        })
    }

    /// `depth(rho, theta) = A w(rho) c_N(theta)` with `w = smoothstep(0.70, 0.55, z / H)`.
    pub fn depth_m(&self, rho: f64, theta: f64, p: f64) -> f64 {
        let w = gully_window(rho, p);
        let u = (self.basin_count * theta / (2.0 * PI)).fract();
        let c = (1.0 - (2.0 * u - 1.0).abs()).powf(self.profile_exponent_q);
        self.amplitude_m * w * c
    }
}

fn gully_window(rho: f64, p: f64) -> f64 {
    smoothstep(0.70, 0.55, (1.0 - rho).max(0.0).powf(p))
}

/// `integral_0^1 w(rho) rho d rho` by composite Simpson (fixed 512 panels).
fn gully_window_integral(p: f64) -> f64 {
    let n = 512;
    let h = 1.0 / n as f64;
    let f = |x: f64| gully_window(x, p) * x;
    let mut s = f(0.0) + f(1.0);
    for i in 1..n {
        s += f(i as f64 * h) * if i % 2 == 1 { 4.0 } else { 2.0 };
    }
    s * h / 3.0
}

/// Flexure of a thin elastic plate over fluid under an axisymmetric load. Positive `load_n` is
/// a construction load (deflection positive down); negative is erosional unloading. The sign of
/// the whole response, including the peripheral arch, follows the sign of the load.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoatLoad {
    pub load_n: f64,
    pub flexural_parameter_m: f64,
    pub rigidity_n_m: f64,
}

impl MoatLoad {
    pub fn from_plate(
        load_n: f64,
        elastic_thickness_m: f64,
        youngs_pa: f64,
        poisson: f64,
        restoring_delta_rho: f64,
        gravity_m_s2: f64,
    ) -> DeepTimeResult<Self> {
        finite("moat load", load_n)?;
        positive("elastic thickness", elastic_thickness_m)?;
        positive("Young modulus", youngs_pa)?;
        positive("restoring density contrast", restoring_delta_rho)?;
        positive("gravity", gravity_m_s2)?;
        if !(0.0..0.5).contains(&poisson) {
            return Err(invalid("Poisson ratio must be in [0, 0.5)"));
        }
        let d = youngs_pa * elastic_thickness_m.powi(3) / (12.0 * (1.0 - poisson * poisson));
        let alpha = (d / (restoring_delta_rho * gravity_m_s2)).powf(0.25);
        Ok(Self {
            load_n,
            flexural_parameter_m: alpha,
            rigidity_n_m: d,
        })
    }

    /// Deflection (m, positive down) at radius `r`: `-(P alpha^2 / (2 pi D)) kei(r / alpha)`.
    /// Negative values are the uplifted peripheral arch (for a positive load).
    pub fn deflection_m(&self, r_m: f64) -> f64 {
        let a = self.flexural_parameter_m;
        -(self.load_n * a * a / (2.0 * PI * self.rigidity_n_m)) * kei((r_m / a).max(0.0))
    }

    /// Centre value `P alpha^2 / (8 D)`.
    pub fn central_deflection_m(&self) -> f64 {
        self.load_n * self.flexural_parameter_m.powi(2) / (8.0 * self.rigidity_n_m)
    }

    /// Radius where a positive load's depression crosses zero and the arch begins
    /// (first zero of `kei`, about `3.9 alpha`), found numerically.
    pub fn moat_radius_m(&self) -> DeepTimeResult<f64> {
        let x = bisect(kei, 2.0, 6.0)?;
        Ok(x * self.flexural_parameter_m)
    }

    /// Signed load increment for a mass change `dm_kg` of the edifice (negative when eroding).
    pub fn increment(&self, dm_kg: f64, gravity_m_s2: f64) -> DeepTimeResult<Self> {
        finite("mass change", dm_kg)?;
        Ok(Self {
            load_n: dm_kg * gravity_m_s2,
            ..*self
        })
    }
}

/// Lava-tube propensity and the beam stability cap `w_max = sqrt(2 sigma_t t_r / (rho g))`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LavaTube {
    /// 0 (aa or steep ground) to 1 (sustained gentle pahoehoe).
    pub propensity: f64,
    pub effusion_m3_s: f64,
    pub ground_slope_deg: f64,
    pub max_width_m: f64,
    pub roof_thickness_m: f64,
    /// Roof thickness below which a skylight opens: `rho g w^2 / (2 sigma_t)`.
    pub skylight_roof_m: f64,
}

pub fn lava_tube_max_width_m(
    tensile_pa: f64,
    roof_m: f64,
    density: f64,
    gravity_m_s2: f64,
) -> DeepTimeResult<f64> {
    positive("tensile strength", tensile_pa)?;
    positive("roof thickness", roof_m)?;
    positive("density", density)?;
    positive("gravity", gravity_m_s2)?;
    Ok((2.0 * tensile_pa * roof_m / (density * gravity_m_s2)).sqrt())
}

impl LavaTube {
    pub fn new(effusion_m3_s: f64, slope_deg: f64, gravity_m_s2: f64) -> DeepTimeResult<Self> {
        non_negative("effusion", effusion_m3_s)?;
        non_negative("slope", slope_deg)?;
        let (sigma_t, roof, rho) = (2.0e6, 5.0, 2_800.0);
        let w = lava_tube_max_width_m(sigma_t, roof, rho, gravity_m_s2)?;
        // Aa transition between 5 and 10 m^3/s; pahoehoe tubes want gentle ground (2 to 10 deg).
        let supply = 1.0 - smoothstep(5.0, 10.0, effusion_m3_s);
        let ground = smoothstep(14.0, 8.0, slope_deg);
        Ok(Self {
            propensity: supply * ground * smoothstep(0.0, 0.5, effusion_m3_s),
            effusion_m3_s,
            ground_slope_deg: slope_deg,
            max_width_m: w,
            roof_thickness_m: roof,
            skylight_roof_m: rho * gravity_m_s2 * w * w / (2.0 * sigma_t),
        })
    }
}

/// Stefan-problem root `lambda` of `sqrt(pi) lambda exp(lambda^2) erf(lambda) = St`.
pub fn stefan_lambda(stefan_number: f64) -> DeepTimeResult<f64> {
    positive("Stefan number", stefan_number)?;
    let f = |l: f64| PI.sqrt() * l * (l * l).exp() * erf(l) - stefan_number;
    bisect(f, 1e-9, 3.0)
}

/// Field calibration multiplying the raw Peclet scale so colonnade columns land at 0.3 to 2 m.
pub const COLUMN_WIDTH_FIELD_CALIBRATION: f64 = 0.1;
/// Basalt thermal diffusivity (m^2/s).
pub const BASALT_KAPPA: f64 = 7.0e-7;
/// Goehring and Morris Peclet scale for column width.
pub const COLUMN_PECLET: f64 = 0.3;

/// Cooling-joint texture of one flow unit (Giant's Causeway, Columbia River, Studlagil).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColumnarBasalt {
    pub flow_thickness_m: f64,
    pub colonnade_thickness_m: f64,
    pub entablature_thickness_m: f64,
    pub water_cooled: bool,
    pub stefan_lambda: f64,
    /// Time for the front to reach the colonnade mid-depth (years).
    pub solidification_time_yr: f64,
    pub mean_column_width_m: f64,
    pub tallest_column_m: f64,
    /// Joint plane thickness `0.02 a` (m).
    pub joint_thickness_m: f64,
    pub mean_polygon_sides: f64,
}

impl ColumnarBasalt {
    pub fn new(
        flow_thickness_m: f64,
        water_cooled: bool,
        stefan_number: f64,
    ) -> DeepTimeResult<Self> {
        positive("flow thickness", flow_thickness_m)?;
        let lambda = stefan_lambda(stefan_number)?;
        // Chaotic water-cooled entablature caps the flow above the colonnade (half the unit).
        let entab = if water_cooled {
            0.5 * flow_thickness_m
        } else {
            0.0
        };
        let colonnade = flow_thickness_m - entab;
        let mid = 0.5 * colonnade;
        // x = 2 lambda sqrt(kappa t): invert for t, then a = Pe sqrt(kappa t) / lambda.
        let sqrt_kt = mid / (2.0 * lambda);
        let t_s = sqrt_kt * sqrt_kt / BASALT_KAPPA;
        let width = COLUMN_WIDTH_FIELD_CALIBRATION * COLUMN_PECLET * sqrt_kt / lambda;
        Ok(Self {
            flow_thickness_m,
            colonnade_thickness_m: colonnade,
            entablature_thickness_m: entab,
            water_cooled,
            stefan_lambda: lambda,
            solidification_time_yr: t_s / crate::common::YEAR_S,
            mean_column_width_m: width,
            tallest_column_m: colonnade,
            joint_thickness_m: 0.02 * width,
            mean_polygon_sides: 5.7,
        })
    }

    /// Column width at depth `x` below the cooling surface (grows with depth).
    pub fn width_at_depth_m(&self, x_m: f64) -> f64 {
        COLUMN_WIDTH_FIELD_CALIBRATION * COLUMN_PECLET * x_m / (2.0 * self.stefan_lambda.powi(2))
    }
}

/// Pile of LIP flow units separated by thin weak interbeds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LipPile {
    pub flow_units_m: Vec<f64>,
    pub interbed_thickness_m: f64,
    pub total_thickness_m: f64,
    pub area_m2: f64,
    pub volume_m3: f64,
}

/// A tracked volcanic edifice or province (one `Anchored` row).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VolcanoEdifice {
    pub site: Site,
    pub kind: VolcanoKind,
    pub state: EdificeState,
    /// Height above its OWN basement (never a subsidence integral).
    pub height_above_basement_m: f64,
    pub target_height_m: f64,
    pub base_radius_m: f64,
    /// Cone flank exponent `p` of `z = H (1 - rho)^p`; 0 marks the shield profile `(1 - rho^2)^1.5`.
    pub profile_exponent: f64,
    /// Basement elevation recorded at birth, for reference only.
    pub birth_basement_elevation_m: f64,
    /// Latest grid basement elevation handed in (reference, never integrated here).
    pub basement_elevation_m: f64,
    pub magma_supply_m3_s: f64,
    pub since_first_activity_yr: f64,
    pub since_last_activity_yr: f64,
    pub gully: GullyState,
    pub lava_tube: Option<LavaTube>,
    pub columnar: Option<ColumnarBasalt>,
    pub lip: Option<LipPile>,
    pub caldera_diameter_m: Option<f64>,
    pub moat: MoatLoad,
    pub edifice_density_kg_m3: f64,
    pub gravity_m_s2: f64,
}

/// Plate flexure parameters used to turn an edifice load into its Kelvin moat.
#[derive(Clone, Copy, Debug)]
pub struct PlateParams {
    pub elastic_thickness_m: f64,
    pub youngs_pa: f64,
    pub poisson: f64,
    pub restoring_delta_rho: f64,
}

impl PlateParams {
    /// `T_e = 30 km`, `E = 70 GPa`, `nu = 0.25`, `Delta rho = 2270` (alpha about 52 km).
    pub fn hawaii() -> Self {
        Self {
            elastic_thickness_m: 30_000.0,
            youngs_pa: 70.0e9,
            poisson: 0.25,
            restoring_delta_rho: 2_270.0,
        }
    }
}

impl VolcanoEdifice {
    fn volume(&self) -> f64 {
        match self.kind {
            VolcanoKind::Shield => {
                shield_volume_m3(self.height_above_basement_m, self.base_radius_m)
            }
            _ => cone_volume_m3(
                self.height_above_basement_m,
                self.base_radius_m,
                self.profile_exponent,
            ),
        }
    }

    pub fn volume_m3(&self) -> f64 {
        self.volume()
    }

    /// Current edifice mass net of eroded share.
    pub fn mass_kg(&self) -> f64 {
        self.volume() * self.edifice_density_kg_m3 * (1.0 - self.gully.eroded_fraction)
    }

    fn refresh_moat(&mut self, plate: &PlateParams) -> DeepTimeResult<()> {
        self.moat = MoatLoad::from_plate(
            self.mass_kg() * self.gravity_m_s2,
            plate.elastic_thickness_m,
            plate.youngs_pa,
            plate.poisson,
            plate.restoring_delta_rho,
            self.gravity_m_s2,
        )?;
        Ok(())
    }

    /// Emplaces an arc stratovolcano with a Grosse-sampled height and `H / W_b` lognormal ratio.
    pub fn arc_stratovolcano(
        p: &Placement,
        plate: &PlateParams,
        birth_basement_elevation_m: f64,
        age_since_first_yr: f64,
    ) -> DeepTimeResult<Self> {
        let h = sample_stratovolcano_height_m(p)?;
        let rng = p.stream("volcano.ratio")?;
        // Median H/W_b 0.13, 5th to 95th percentile 0.07 to 0.22 => sigma_ln about 0.36.
        let ratio = truncated_lognormal(&rng, 0, 0.13, 0.36, 0.02, 0.30)?;
        let r_b = 0.5 * h / ratio;
        Self::assemble(
            p,
            plate,
            VolcanoKind::ArcStratovolcano,
            h,
            h,
            r_b,
            1.5,
            birth_basement_elevation_m,
            age_since_first_yr,
            1_000.0f64.min(age_since_first_yr),
            0.0,
        )
    }

    /// Emplaces a hotspot shield: `H_target` follows the `g`-aware cap, `R_sh = 40 km (H/6.5 km)^0.8`.
    pub fn hotspot_shield(
        p: &Placement,
        plate: &PlateParams,
        plume_strength: f64,
        birth_basement_elevation_m: f64,
        age_since_first_yr: f64,
        age_since_last_yr: f64,
        height_now_m: f64,
    ) -> DeepTimeResult<Self> {
        if !(0.0..=1.0).contains(&plume_strength) {
            return Err(invalid("plume strength must be in [0, 1]"));
        }
        positive("shield height", height_now_m)?;
        let target = max_edifice_height_m(p.gravity_m_s2)? * plume_strength;
        positive("shield target height", target)?;
        if height_now_m > target {
            return Err(invalid("shield height exceeds its g-aware cap"));
        }
        let r_sh = 40_000.0 * (target / 6_500.0).powf(0.8);
        Self::assemble(
            p,
            plate,
            VolcanoKind::Shield,
            height_now_m,
            target,
            r_sh,
            0.0,
            birth_basement_elevation_m,
            age_since_first_yr,
            age_since_last_yr,
            1.0,
        )
    }

    /// Cinder cone field: many small cones, low edifice, high lava-tube propensity not assumed.
    pub fn cinder_field(
        p: &Placement,
        plate: &PlateParams,
        birth_basement_elevation_m: f64,
        age_since_first_yr: f64,
    ) -> DeepTimeResult<Self> {
        let rng = p.stream("volcano.cinder")?;
        let h = 60.0 + 240.0 * rng.f64(0);
        let r_b = h / 0.3;
        Self::assemble(
            p,
            plate,
            VolcanoKind::CinderField,
            h,
            h,
            r_b,
            1.5,
            birth_basement_elevation_m,
            age_since_first_yr,
            age_since_first_yr.min(1.0e3 * 10.0),
            0.5,
        )
    }

    /// Collapse caldera on a silicic centre: `D_cal <= 0.6 W_b` for a cone.
    pub fn caldera(
        p: &Placement,
        plate: &PlateParams,
        birth_basement_elevation_m: f64,
        age_since_first_yr: f64,
    ) -> DeepTimeResult<Self> {
        let mut v =
            Self::arc_stratovolcano(p, plate, birth_basement_elevation_m, age_since_first_yr)?;
        let rng = p.stream("volcano.caldera")?;
        let wb = 2.0 * v.base_radius_m;
        // D_cal <= 0.6 W_b for a cone (and <= 85 km); the 3 km spec floor yields to small cones.
        let hi = (0.6 * wb).min(85_000.0);
        let lo = 3_000.0f64.min(0.3 * wb);
        let d = truncated_lognormal(&rng, 0, 10_000.0f64.min(0.8 * hi), 0.7, lo, hi)?;
        v.kind = VolcanoKind::Caldera;
        v.caldera_diameter_m = Some(d);
        // Collapse removes the summit: depth d_cal = min(0.5 H, 400 m + 0.05 R_cal).
        let d_cal = (0.5 * v.height_above_basement_m).min(400.0 + 0.05 * 0.5 * d);
        v.height_above_basement_m -= d_cal;
        v.target_height_m = v.height_above_basement_m;
        v.state = EdificeState::Dormant;
        v.refresh_moat(plate)?;
        Ok(v)
    }

    /// Large igneous province: flow units 20 to 100 m with weak interbeds, columnar top unit.
    pub fn lip_flood_basalt(
        p: &Placement,
        plate: &PlateParams,
        area_m2: f64,
        n_flows: usize,
        water_cooled_top: bool,
        birth_basement_elevation_m: f64,
        age_since_first_yr: f64,
    ) -> DeepTimeResult<Self> {
        positive("LIP area", area_m2)?;
        if area_m2 < 1.0e11 {
            return Err(invalid("a LIP covers at least 0.1 Mkm^2"));
        }
        if n_flows == 0 {
            return Err(invalid("a LIP needs at least one flow unit"));
        }
        let rng = p.stream("volcano.lip")?;
        let units: Vec<f64> = (0..n_flows)
            .map(|i| 20.0 + 80.0 * rng.f64(i as u64))
            .collect();
        let total: f64 = units.iter().sum();
        let r_b = (area_m2 / PI).sqrt();
        let interbed = 0.5;
        let pile = LipPile {
            interbed_thickness_m: interbed,
            total_thickness_m: total + interbed * n_flows as f64,
            area_m2,
            volume_m3: area_m2 * total,
            flow_units_m: units,
        };
        if pile.volume_m3 < 1.0e14 {
            return Err(invalid("a LIP erupts at least 0.1 Mkm^3 of basalt"));
        }
        let top = *pile
            .flow_units_m
            .last()
            .ok_or_else(|| invalid("empty LIP pile"))?;
        let columnar = ColumnarBasalt::new(top, water_cooled_top, 0.33)?;
        let mut v = Self::assemble(
            p,
            plate,
            VolcanoKind::LipFloodBasalt,
            pile.total_thickness_m,
            pile.total_thickness_m,
            r_b,
            1.0,
            birth_basement_elevation_m,
            age_since_first_yr,
            age_since_first_yr * 0.5,
            1.0,
        )?;
        v.columnar = Some(columnar);
        v.lip = Some(pile);
        v.refresh_moat(plate)?;
        Ok(v)
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        p: &Placement,
        plate: &PlateParams,
        kind: VolcanoKind,
        h: f64,
        target: f64,
        r_b: f64,
        profile_p: f64,
        birth_basement_elevation_m: f64,
        since_first: f64,
        since_last: f64,
        effusion_m3_s: f64,
    ) -> DeepTimeResult<Self> {
        positive("edifice height", h)?;
        positive("base radius", r_b)?;
        finite("birth basement", birth_basement_elevation_m)?;
        let site = p.site("landforms.volcano", r_b)?;
        let p_gully = if profile_p > 0.0 { profile_p } else { 1.5 };
        let age = edifice_age_yr(since_first.max(since_last), since_last.max(1.0))?;
        let gully = GullyState::at_age(age, h, r_b, p_gully)?;
        let basaltic = matches!(
            kind,
            VolcanoKind::Shield | VolcanoKind::LipFloodBasalt | VolcanoKind::CinderField
        );
        let slope_deg = (1.5 * h / r_b).atan().to_degrees();
        let lava_tube = if basaltic {
            Some(LavaTube::new(
                effusion_m3_s.max(0.0),
                slope_deg,
                p.gravity_m_s2,
            )?)
        } else {
            None
        };
        let state = if since_last <= 1.0e4 {
            EdificeState::Active
        } else {
            EdificeState::Dormant
        };
        let mut v = Self {
            site,
            kind,
            state,
            height_above_basement_m: h,
            target_height_m: target,
            base_radius_m: r_b,
            profile_exponent: profile_p,
            birth_basement_elevation_m,
            basement_elevation_m: birth_basement_elevation_m,
            magma_supply_m3_s: effusion_m3_s,
            since_first_activity_yr: since_first,
            since_last_activity_yr: since_last,
            gully,
            lava_tube,
            columnar: None,
            lip: None,
            caldera_diameter_m: None,
            moat: MoatLoad {
                load_n: 0.0,
                flexural_parameter_m: 1.0,
                rigidity_n_m: 1.0,
            },
            edifice_density_kg_m3: 2_800.0,
            gravity_m_s2: p.gravity_m_s2,
        };
        if basaltic && kind != VolcanoKind::CinderField {
            let thick = (0.25 * h).clamp(20.0, 100.0);
            v.columnar = Some(ColumnarBasalt::new(thick, false, 0.33)?);
        }
        v.refresh_moat(plate)?;
        Ok(v)
    }

    /// Ends eruptive activity (supply cut off): the edifice goes dormant and starts aging.
    pub fn quiesce(&mut self) {
        self.state = EdificeState::Dormant;
        self.magma_supply_m3_s = 0.0;
        self.since_last_activity_yr = self.since_last_activity_yr.max(1.0e4 + 1.0);
    }

    /// Summit elevation from the grid basement plus own height minus uniform erosion lowering
    /// `E = f_er H` (self-similar scaling of the cone at fixed base).
    pub fn summit_elevation_m(&self, basement_elevation_m: f64) -> f64 {
        basement_elevation_m + self.height_above_basement_m * (1.0 - self.gully.eroded_fraction)
    }

    /// Advances one step. The basement elevation comes from the grid fields; nothing here
    /// integrates subsidence. Fails if a dead edifice summit sinks faster than basement lowering
    /// plus erosion (the double-sinking guard).
    pub fn step(
        &mut self,
        dt_yr: f64,
        basement_elevation_m: f64,
        sea_level_m: f64,
        photic_depth_m: f64,
        plate: &PlateParams,
    ) -> DeepTimeResult<MoatLoad> {
        non_negative("dt", dt_yr)?;
        finite("basement", basement_elevation_m)?;
        finite("sea level", sea_level_m)?;
        positive("photic depth", photic_depth_m)?;
        let prev_summit = self.summit_elevation_m(self.basement_elevation_m);
        let prev_mass = self.mass_kg();
        let prev_eroded = self.gully.eroded_fraction;
        let prev_basement = self.basement_elevation_m;
        let active = self.state == EdificeState::Active;
        if active {
            // dH/dt = (H_target - H) / tau_g with tau_g = 1 Myr (shield growth law).
            let tau = YEAR_PER_MYR;
            self.height_above_basement_m +=
                (self.target_height_m - self.height_above_basement_m) * (dt_yr / tau).min(1.0);
            self.since_last_activity_yr = self.since_last_activity_yr.min(1.0e3);
        } else {
            self.since_last_activity_yr += dt_yr;
        }
        self.since_first_activity_yr += dt_yr;
        let age = edifice_age_yr(
            self.since_first_activity_yr
                .max(self.since_last_activity_yr),
            self.since_last_activity_yr.max(1.0),
        )?;
        let p = if self.profile_exponent > 0.0 {
            self.profile_exponent
        } else {
            1.5
        };
        self.gully = GullyState::at_age(age, self.height_above_basement_m, self.base_radius_m, p)?;
        self.basement_elevation_m = basement_elevation_m;
        let summit = self.summit_elevation_m(basement_elevation_m);
        if !active {
            let eroded_lowering =
                (self.gully.eroded_fraction - prev_eroded).max(0.0) * self.height_above_basement_m;
            let allowed = (prev_basement - basement_elevation_m).abs() + eroded_lowering;
            if prev_summit - summit > allowed + 1e-6 {
                return Err(DeepTimeError::numerical_divergence(
                    "volcanoes",
                    0,
                    "dead edifice summit sank by more than basement lowering plus erosion",
                ));
            }
        }
        self.state = classify_state(
            self.state,
            summit,
            sea_level_m,
            photic_depth_m,
            self.since_last_activity_yr,
        );
        self.refresh_moat(plate)?;
        let dm = self.mass_kg() - prev_mass;
        self.moat.increment(dm, self.gravity_m_s2)
    }
}

/// Deterministic seamount state classification. Active stays active until quiescence; after
/// that the summit elevation relative to sea level and the photic depth decide.
pub fn classify_state(
    prev: EdificeState,
    summit_m: f64,
    sea_level_m: f64,
    photic_depth_m: f64,
    since_last_yr: f64,
) -> EdificeState {
    let rel = summit_m - sea_level_m;
    if prev == EdificeState::Active && since_last_yr <= 1.0e4 {
        return EdificeState::Active;
    }
    if rel > 20.0 {
        if since_last_yr < 5.0e5 {
            EdificeState::Dormant
        } else {
            EdificeState::SubaerialEroding
        }
    } else if rel >= -20.0 {
        EdificeState::Planed
    } else if rel >= -photic_depth_m {
        EdificeState::Guyot
    } else {
        EdificeState::Drowned
    }
}

impl Landform for VolcanoEdifice {
    const KIND: deeptime_model::AnchoredKindId = KIND_VOLCANO;
    const SLUG: &'static str = "landforms.volcano";
    fn site(&self) -> &Site {
        &self.site
    }
}
