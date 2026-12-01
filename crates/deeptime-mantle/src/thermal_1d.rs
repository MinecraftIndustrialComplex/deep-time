// SPDX-License-Identifier: MPL-2.0
//! 1D parameterized core-mantle thermal evolution with an endogenous tectonic lid regime.
//!
//! Energy balance (Stevenson, Spohn & Schubert 1983; Korenaga 2006, 2008; docs/science/01 §2.2):
//!
//! ```text
//! M_m c_m dT_m/dt   = H_rad(t) + H_tidal - Q_surf + Q_cmb
//! d/dt [M_c c_c T_cmb - L_g M_ic(T_cmb)] = -Q_cmb + H_core
//! H_rad(t) = M_m s sum_i h_i c_i exp(-lambda_i t),  i in {238U, 235U, 232Th, 40K}
//! ```
//!
//! The lid regime is an output, never an input: the convective stress
//! `sigma = c_sigma (eta kappa)^(1/3) (rho g alpha dT)^(2/3)` (Foley & Driscoll 2016) is compared
//! with the lithosphere yield stress of the `PlanetSpec`. The ratio `r = sigma / tau_yield`
//! selects `Mobile` (`r >= mobile_ratio_min`), `Stagnant` (`r <= episodic_ratio_min`) or
//! `Episodic`, where the surface heat loss is the time-averaged mix of the mobile and stagnant
//! branches with the mobile time fraction `(r - lo) / (hi - lo)` (Turcotte 1993 style).
//!
//! Both reservoirs are advanced with Heun's method whose averaged fluxes are applied to the
//! reservoir energies and to the ledger identically, and the core temperature is solved from its
//! energy (monotone in `T_cmb`), so the energy ledger closes to round-off by construction.

use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetBodyParams, PlanetSpec};
use serde::{Deserialize, Serialize};

/// One Myr in seconds (Julian year based, matches `RunConfig` time conversion).
pub const MYR_S: f64 = 3.155_76e13;
/// Julian year in seconds.
pub const YEAR_S: f64 = 3.155_76e7;
/// Universal gas constant (J mol^-1 K^-1).
pub const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618;

const STAGE: &str = "mantle.thermal_1d";

/// Tectonic lid regime (Moresi & Solomatov 1998; O'Neill et al. 2007; Foley & Driscoll 2016).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LidRegime {
    Mobile,
    Episodic,
    Stagnant,
}

impl LidRegime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mobile => "mobile",
            Self::Episodic => "episodic",
            Self::Stagnant => "stagnant",
        }
    }
}

/// One radiogenic heat source. `mantle_mass_fraction_at_start` is the isotope mass fraction of
/// the convecting mantle at simulation time zero, so a Hadean start simply supplies larger values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadiogenicIsotope {
    pub name: String,
    pub half_life_s: f64,
    /// Heat production per kg of pure isotope (W/kg).
    pub heat_w_per_kg: f64,
    pub mantle_mass_fraction_at_start: f64,
}

impl RadiogenicIsotope {
    /// Decay constant `ln 2 / t_half` (s^-1).
    pub fn decay_constant(&self) -> f64 {
        std::f64::consts::LN_2 / self.half_life_s
    }

    /// The four isotopes of the science spec (Turcotte & Schubert heat rates; half lives
    /// 4.468, 0.704, 14.05, 1.248 Gyr) at depleted-mantle abundances (U 12 ppb, Th/U 4,
    /// K/U 1e4), giving about 11 TW in an Earth-mass mantle at `t = 0`.
    pub fn earth_mantle_set() -> Vec<Self> {
        let iso = |name: &str, gyr: f64, heat: f64, fraction: f64| Self {
            name: name.to_string(),
            half_life_s: gyr * 1.0e9 * YEAR_S,
            heat_w_per_kg: heat,
            mantle_mass_fraction_at_start: fraction,
        };
        vec![
            iso("238U", 4.468, 9.46e-5, 1.2e-8 * 0.992_742),
            iso("235U", 0.704, 5.69e-4, 1.2e-8 * 0.007_204),
            iso("232Th", 14.05, 2.64e-5, 4.8e-8),
            iso("40K", 1.248, 2.92e-5, 120.0e-6 * 1.17e-4),
        ]
    }
}

/// Material and scaling parameters of the parameterized model. Values from
/// [`ThermalParams::earth_calibrated`] are silicate-mantle material constants calibrated so the
/// Earth run reproduces the present surface heat flow; planet identity (radius, gravity, core
/// size, start temperature, yield stress, heat scale) always comes from the `PlanetSpec`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalParams {
    pub isotopes: Vec<RadiogenicIsotope>,
    /// Mean-to-reference density ratio of the compressed mantle; multiplies
    /// `PlanetSpec::mantle_density_kg_m3` in the mantle mass (1.35 gives 4.0e24 kg for Earth).
    pub mantle_compression_factor: f64,
    pub core_density_kg_m3: f64,
    pub mantle_heat_capacity_j_kg_k: f64,
    pub core_heat_capacity_j_kg_k: f64,
    pub thermal_expansion_per_k: f64,
    pub thermal_diffusivity_m2_s: f64,
    pub upper_conductivity_w_m_k: f64,
    pub lower_conductivity_w_m_k: f64,
    pub critical_rayleigh: f64,
    /// Boundary-layer exponent `beta` in `Nu = (Ra / Ra_c)^beta`.
    pub boundary_layer_exponent: f64,
    /// Effective Arrhenius activation energy of the mantle viscosity (J/mol).
    pub activation_energy_j_mol: f64,
    pub ref_viscosity_pa_s: f64,
    pub ref_temperature_k: f64,
    /// Lower thermal boundary layer viscosity over the upper-mantle viscosity.
    pub cmb_viscosity_ratio: f64,
    /// Solomatov & Moresi stagnant-lid prefactor in `Nu = c theta^(-4/3) Ra^(1/3)`.
    pub stagnant_nusselt_prefactor: f64,
    /// Calibration prefactor `c_sigma` of the convective stress scaling.
    pub stress_prefactor: f64,
    /// Calibration constant (docs/science/01 §2.3): `sigma / tau_yield` at or above which the
    /// lid is mobile.
    pub mobile_ratio_min: f64,
    /// Calibration constant: `sigma / tau_yield` at or below which the lid is stagnant.
    pub episodic_ratio_min: f64,
    /// Initial `T_cmb` minus the mantle adiabat temperature at the CMB (K).
    pub initial_cmb_jump_k: f64,
    /// Core adiabat `T(x) = T_cmb (1 + a x)`, `x = 1 - (r / R_c)^2`.
    pub core_adiabat_coeff: f64,
    /// Core liquidus `T_L(x) = T_L,cmb (1 + b x)`; must exceed `core_adiabat_coeff`.
    pub core_liquidus_coeff: f64,
    /// Required (and only allowed) when the spec has no inner core at start.
    pub core_liquidus_cmb_k: Option<f64>,
    /// Latent plus gravitational energy released per kg of inner-core growth (J/kg).
    pub inner_core_energy_j_kg: f64,
    pub core_radiogenic_heat_w: f64,
    /// Fraction of `PlanetBodyParams::lunar_tidal_heat_w` dissipated in the solid mantle.
    pub tidal_mantle_fraction: f64,
    /// Numerical stability bound on one Heun substep (s).
    pub max_substep_s: f64,
}

impl ThermalParams {
    pub fn earth_calibrated() -> Self {
        Self {
            isotopes: RadiogenicIsotope::earth_mantle_set(),
            mantle_compression_factor: 1.35,
            core_density_kg_m3: 10_500.0,
            mantle_heat_capacity_j_kg_k: 1_200.0,
            core_heat_capacity_j_kg_k: 850.0,
            thermal_expansion_per_k: 3.0e-5,
            thermal_diffusivity_m2_s: 1.0e-6,
            upper_conductivity_w_m_k: 4.0,
            lower_conductivity_w_m_k: 10.0,
            critical_rayleigh: 660.0,
            boundary_layer_exponent: 1.0 / 3.0,
            activation_energy_j_mol: 2.0e5,
            ref_viscosity_pa_s: 0.72e21,
            ref_temperature_k: 1_650.0,
            cmb_viscosity_ratio: 10.0,
            stagnant_nusselt_prefactor: 0.67,
            stress_prefactor: 4.0,
            mobile_ratio_min: 1.0,
            episodic_ratio_min: 0.45,
            initial_cmb_jump_k: 650.0,
            core_adiabat_coeff: 0.35,
            core_liquidus_coeff: 0.45,
            core_liquidus_cmb_k: None,
            inner_core_energy_j_kg: 1.0e6,
            core_radiogenic_heat_w: 0.0,
            tidal_mantle_fraction: 0.1,
            max_substep_s: MYR_S,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            ("mantle_compression_factor", self.mantle_compression_factor),
            ("core_density_kg_m3", self.core_density_kg_m3),
            (
                "mantle_heat_capacity_j_kg_k",
                self.mantle_heat_capacity_j_kg_k,
            ),
            ("core_heat_capacity_j_kg_k", self.core_heat_capacity_j_kg_k),
            ("thermal_expansion_per_k", self.thermal_expansion_per_k),
            ("thermal_diffusivity_m2_s", self.thermal_diffusivity_m2_s),
            ("upper_conductivity_w_m_k", self.upper_conductivity_w_m_k),
            ("lower_conductivity_w_m_k", self.lower_conductivity_w_m_k),
            ("critical_rayleigh", self.critical_rayleigh),
            ("boundary_layer_exponent", self.boundary_layer_exponent),
            ("activation_energy_j_mol", self.activation_energy_j_mol),
            ("ref_viscosity_pa_s", self.ref_viscosity_pa_s),
            ("ref_temperature_k", self.ref_temperature_k),
            ("cmb_viscosity_ratio", self.cmb_viscosity_ratio),
            (
                "stagnant_nusselt_prefactor",
                self.stagnant_nusselt_prefactor,
            ),
            ("stress_prefactor", self.stress_prefactor),
            ("episodic_ratio_min", self.episodic_ratio_min),
            ("core_adiabat_coeff", self.core_adiabat_coeff),
            ("inner_core_energy_j_kg", self.inner_core_energy_j_kg),
            ("max_substep_s", self.max_substep_s),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "thermal param {name} must be finite and > 0, got {v}"
                )));
            }
        }
        if !(self.mobile_ratio_min.is_finite() && self.mobile_ratio_min > self.episodic_ratio_min) {
            return Err(DeepTimeError::invalid_config(
                "thermal params need mobile_ratio_min > episodic_ratio_min",
            ));
        }
        if !(self.core_liquidus_coeff.is_finite()
            && self.core_liquidus_coeff > self.core_adiabat_coeff)
        {
            return Err(DeepTimeError::invalid_config(
                "core liquidus must be steeper than the core adiabat (b > a)",
            ));
        }
        if !(self.initial_cmb_jump_k.is_finite() && self.initial_cmb_jump_k >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "initial_cmb_jump_k must be finite and >= 0",
            ));
        }
        if !(self.core_radiogenic_heat_w.is_finite() && self.core_radiogenic_heat_w >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "core_radiogenic_heat_w must be finite and >= 0",
            ));
        }
        if !(0.0..=1.0).contains(&self.tidal_mantle_fraction) {
            return Err(DeepTimeError::invalid_config(
                "tidal_mantle_fraction must lie in [0, 1]",
            ));
        }
        if self.isotopes.is_empty() {
            return Err(DeepTimeError::invalid_config(
                "thermal params need at least one radiogenic isotope",
            ));
        }
        for iso in &self.isotopes {
            let ok = iso.half_life_s.is_finite()
                && iso.half_life_s > 0.0
                && iso.heat_w_per_kg.is_finite()
                && iso.heat_w_per_kg >= 0.0
                && iso.mantle_mass_fraction_at_start.is_finite()
                && iso.mantle_mass_fraction_at_start >= 0.0;
            if !ok {
                return Err(DeepTimeError::invalid_config(format!(
                    "radiogenic isotope {} has invalid half life, heat rate or abundance",
                    iso.name
                )));
            }
        }
        Ok(())
    }
}

/// Per-step external forcing of the 1D model.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalForcing {
    pub t_surface_k: f64,
    pub lunar_tidal_heat_w: f64,
}

impl ThermalForcing {
    /// Takes the time-indexed tidal heating from `PlanetBodyParams(t)` (D-11).
    pub fn from_body(body: &PlanetBodyParams, t_surface_k: f64) -> Self {
        Self {
            t_surface_k,
            lunar_tidal_heat_w: body.lunar_tidal_heat_w,
        }
    }
}

/// Time integrals (J) of every external flux plus the initial total energy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EnergyLedger {
    pub initial_energy_j: f64,
    pub radiogenic_j: f64,
    pub tidal_j: f64,
    pub core_radiogenic_j: f64,
    pub surface_loss_j: f64,
    /// Net energy moved from core to mantle (internal transfer, cancels in the closure).
    pub cmb_transfer_j: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnergyClosure {
    pub residual_j: f64,
    pub gross_flux_j: f64,
    /// `|residual| / gross_flux`.
    pub relative: f64,
}

/// Evolving state of the 1D model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalState1d {
    pub time_s: f64,
    pub t_mantle_k: f64,
    pub t_cmb_k: f64,
    pub inner_core_radius_m: f64,
    pub lid_regime: LidRegime,
    pub mobile_fraction: f64,
    pub ledger: EnergyLedger,
}

impl ThermalDiagnostics {
    /// Overturn time of the mantle (s) when its mobile lid moves at rms plate speed
    /// `plate_speed_m_s`: the mantle depth `D` over the interior boundary-layer velocity plus
    /// the plate velocity, `D / (kappa Nu^2 / D + v_plate)`. Plates are the cold upper boundary
    /// layer of the convection, so a fast lid stirs the mantle faster; a stagnant lid leaves only
    /// the sluggish interior flow.
    pub fn overturn_time_with_plates_s(&self, plate_speed_m_s: f64) -> f64 {
        let depth = self.convective_velocity_m_s * self.convective_overturn_time_s;
        depth / (self.convective_velocity_m_s + plate_speed_m_s)
    }
}

/// Diagnostics of the fluxes at one state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalDiagnostics {
    pub viscosity_pa_s: f64,
    pub rayleigh: f64,
    pub nusselt_mobile: f64,
    pub nusselt_stagnant: f64,
    pub convective_stress_pa: f64,
    pub yield_stress_pa: f64,
    pub stress_ratio: f64,
    pub mobile_fraction: f64,
    pub lid_regime: LidRegime,
    pub q_surf_w: f64,
    pub q_cmb_w: f64,
    pub h_rad_w: f64,
    pub h_tidal_w: f64,
    pub surface_heat_flow_w_m2: f64,
    /// Mantle radiogenic production over surface heat loss.
    pub urey_ratio: f64,
    pub cmb_adiabat_k: f64,
    pub cmb_jump_k: f64,
    /// Convective overturn time `D^2 / (kappa Nu^2)` of the mantle (s): the mantle depth over
    /// the boundary-layer convective velocity `u = kappa Nu^2 / D`, with `Nu` the effective
    /// (lid-weighted) Nusselt number that carries the surface heat loss.
    pub convective_overturn_time_s: f64,
    /// Boundary-layer convective velocity `kappa Nu^2 / D` of the mantle interior (m/s).
    pub convective_velocity_m_s: f64,
}

#[derive(Clone, Copy)]
struct Fluxes {
    h_rad: f64,
    h_tidal: f64,
    h_core: f64,
    q_surf: f64,
    q_cmb: f64,
    diag: ThermalDiagnostics,
}

/// Immutable geometry and material model derived from a `PlanetSpec`.
#[derive(Clone, Debug)]
pub struct ThermalModel {
    params: ThermalParams,
    gravity_m_s2: f64,
    core_radius_m: f64,
    mantle_depth_m: f64,
    mantle_density_kg_m3: f64,
    yield_stress_pa: f64,
    heat_scale: f64,
    initial_mantle_temp_k: f64,
    initial_inner_core_radius_m: f64,
    mantle_mass_kg: f64,
    core_mass_kg: f64,
    surface_area_m2: f64,
    cmb_area_m2: f64,
    liquidus_cmb_k: f64,
}

impl ThermalModel {
    pub fn new(spec: &PlanetSpec, params: ThermalParams) -> DeepTimeResult<Self> {
        spec.validate()?;
        params.validate()?;
        if !(spec.initial_mantle_temp_k.is_finite() && spec.initial_mantle_temp_k > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "initial_mantle_temp_k must be finite and > 0",
            ));
        }
        if !(spec.yield_stress_pa.is_finite() && spec.yield_stress_pa > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "yield_stress_pa must be finite and > 0 for the lid regime",
            ));
        }
        if !(spec.radiogenic_heat_scale.is_finite() && spec.radiogenic_heat_scale >= 0.0) {
            return Err(DeepTimeError::invalid_config(
                "radiogenic_heat_scale must be finite and >= 0",
            ));
        }
        if spec.core_radius_frac <= 0.0 {
            return Err(DeepTimeError::invalid_config(
                "the thermal model needs a core (core_radius_frac > 0)",
            ));
        }
        let radius_m = spec.radius_m;
        let core_radius_m = spec.core_radius_frac * radius_m;
        let initial_inner_core_radius_m = spec.inner_core_radius_frac * radius_m;
        let four_thirds_pi = 4.0 / 3.0 * std::f64::consts::PI;
        let mantle_mass_kg = spec.mantle_density_kg_m3
            * params.mantle_compression_factor
            * four_thirds_pi
            * (radius_m.powi(3) - core_radius_m.powi(3));
        let core_mass_kg = params.core_density_kg_m3 * four_thirds_pi * core_radius_m.powi(3);
        let mut model = Self {
            params,
            gravity_m_s2: spec.gravity_m_s2,
            core_radius_m,
            mantle_depth_m: radius_m - core_radius_m,
            mantle_density_kg_m3: spec.mantle_density_kg_m3,
            yield_stress_pa: spec.yield_stress_pa,
            heat_scale: spec.radiogenic_heat_scale,
            initial_mantle_temp_k: spec.initial_mantle_temp_k,
            initial_inner_core_radius_m,
            mantle_mass_kg,
            core_mass_kg,
            surface_area_m2: 4.0 * std::f64::consts::PI * radius_m * radius_m,
            cmb_area_m2: 4.0 * std::f64::consts::PI * core_radius_m * core_radius_m,
            liquidus_cmb_k: 0.0,
        };
        let t_cmb0 =
            model.cmb_adiabat_k(model.initial_mantle_temp_k) + model.params.initial_cmb_jump_k;
        model.liquidus_cmb_k = match (
            model.params.core_liquidus_cmb_k,
            initial_inner_core_radius_m,
        ) {
            (Some(_), r) if r > 0.0 => {
                return Err(DeepTimeError::invalid_config(
                    "core_liquidus_cmb_k conflicts with a nonzero inner_core_radius_frac",
                ));
            }
            (Some(tl), _) if tl.is_finite() && tl > 0.0 => tl,
            (Some(tl), _) => {
                return Err(DeepTimeError::invalid_config(format!(
                    "core_liquidus_cmb_k must be finite and > 0, got {tl}"
                )));
            }
            (None, r) if r > 0.0 => {
                // The liquidus is fixed so the specified inner core is exactly at the freezing
                // intersection of the core adiabat and liquidus at the initial CMB temperature.
                let x0 = 1.0 - (r / core_radius_m).powi(2);
                let (a, b) = (
                    model.params.core_adiabat_coeff,
                    model.params.core_liquidus_coeff,
                );
                t_cmb0 * (1.0 + a * x0) / (1.0 + b * x0)
            }
            (None, _) => {
                return Err(DeepTimeError::invalid_config(
                    "no inner core at start: params.core_liquidus_cmb_k must be set explicitly",
                ));
            }
        };
        Ok(model)
    }

    pub fn params(&self) -> &ThermalParams {
        &self.params
    }

    pub fn mantle_mass_kg(&self) -> f64 {
        self.mantle_mass_kg
    }

    pub fn core_radius_m(&self) -> f64 {
        self.core_radius_m
    }

    /// Mantle adiabat temperature at the CMB for potential temperature `t_m` (K).
    pub fn cmb_adiabat_k(&self, t_m: f64) -> f64 {
        t_m * (self.params.thermal_expansion_per_k * self.gravity_m_s2 * self.mantle_depth_m
            / self.params.mantle_heat_capacity_j_kg_k)
            .exp()
    }

    pub fn viscosity_pa_s(&self, t_k: f64) -> f64 {
        let p = &self.params;
        p.ref_viscosity_pa_s
            * (p.activation_energy_j_mol / GAS_CONSTANT_J_MOL_K
                * (1.0 / t_k - 1.0 / p.ref_temperature_k))
                .exp()
    }

    /// Inner core radius at CMB temperature `t_cmb` from the adiabat/liquidus intersection.
    pub fn inner_core_radius_m(&self, t_cmb: f64) -> f64 {
        let (a, b) = (
            self.params.core_adiabat_coeff,
            self.params.core_liquidus_coeff,
        );
        let tl = self.liquidus_cmb_k;
        let h_center = tl * (1.0 + b) - t_cmb * (1.0 + a);
        if h_center <= 0.0 {
            return 0.0;
        }
        let h_cmb = tl - t_cmb;
        if h_cmb >= 0.0 {
            return self.core_radius_m;
        }
        let x_star = -h_cmb / (h_center - h_cmb);
        self.core_radius_m * (1.0 - x_star).sqrt()
    }

    fn inner_core_mass_kg(&self, t_cmb: f64) -> f64 {
        4.0 / 3.0
            * std::f64::consts::PI
            * self.params.core_density_kg_m3
            * self.inner_core_radius_m(t_cmb).powi(3)
    }

    fn core_energy_j(&self, t_cmb: f64) -> f64 {
        self.core_mass_kg * self.params.core_heat_capacity_j_kg_k * t_cmb
            - self.params.inner_core_energy_j_kg * self.inner_core_mass_kg(t_cmb)
    }

    fn mantle_energy_j(&self, t_m: f64) -> f64 {
        self.mantle_mass_kg * self.params.mantle_heat_capacity_j_kg_k * t_m
    }

    /// Total reservoir energy of mantle and core (J), used by the closure check.
    pub fn total_energy_j(&self, s: &ThermalState1d) -> f64 {
        self.mantle_energy_j(s.t_mantle_k) + self.core_energy_j(s.t_cmb_k)
    }

    pub fn initial_state(&self) -> DeepTimeResult<ThermalState1d> {
        let t_cmb = self.cmb_adiabat_k(self.initial_mantle_temp_k) + self.params.initial_cmb_jump_k;
        let inner = self.inner_core_radius_m(t_cmb);
        if self.initial_inner_core_radius_m > 0.0
            && (inner - self.initial_inner_core_radius_m).abs() > 1e-6 * self.core_radius_m
        {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!(
                    "initial inner core radius {inner} m inconsistent with spec {} m",
                    self.initial_inner_core_radius_m
                ),
            ));
        }
        let mut s = ThermalState1d {
            time_s: 0.0,
            t_mantle_k: self.initial_mantle_temp_k,
            t_cmb_k: t_cmb,
            inner_core_radius_m: inner,
            lid_regime: LidRegime::Stagnant,
            mobile_fraction: 0.0,
            ledger: EnergyLedger::default(),
        };
        s.ledger.initial_energy_j = self.total_energy_j(&s);
        Ok(s)
    }

    fn radiogenic_heat_w(&self, time_s: f64) -> f64 {
        self.mantle_mass_kg
            * self.heat_scale
            * self
                .params
                .isotopes
                .iter()
                .map(|i| {
                    i.heat_w_per_kg
                        * i.mantle_mass_fraction_at_start
                        * (-i.decay_constant() * time_s).exp()
                })
                .sum::<f64>()
    }

    fn evaluate(
        &self,
        t_m: f64,
        t_cmb: f64,
        time_s: f64,
        forcing: &ThermalForcing,
    ) -> DeepTimeResult<Fluxes> {
        let p = &self.params;
        let t_s = forcing.t_surface_k;
        if !(t_m.is_finite() && t_cmb.is_finite() && t_m > t_s) {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!("mantle temperature {t_m} K not above surface {t_s} K, or non-finite"),
            ));
        }
        let t_ad = self.cmb_adiabat_k(t_m);
        let jump = (t_cmb - t_ad).max(0.0);
        let d_total = (t_m - t_s) + jump;
        let eta = self.viscosity_pa_s(t_m);
        let buoyancy =
            self.mantle_density_kg_m3 * self.gravity_m_s2 * p.thermal_expansion_per_k * d_total;
        let ra = buoyancy * self.mantle_depth_m.powi(3) / (p.thermal_diffusivity_m2_s * eta);
        // Nu >= 1 is the conductive limit of a boundary layer, not a fallback.
        let nu_mobile = (ra / p.critical_rayleigh)
            .powf(p.boundary_layer_exponent)
            .max(1.0);
        let theta = p.activation_energy_j_mol * (t_m - t_s) / (GAS_CONSTANT_J_MOL_K * t_m * t_m);
        let nu_stagnant =
            (p.stagnant_nusselt_prefactor * theta.powf(-4.0 / 3.0) * ra.cbrt()).max(1.0);
        let stress = p.stress_prefactor
            * (eta * p.thermal_diffusivity_m2_s).cbrt()
            * buoyancy.powf(2.0 / 3.0);
        let ratio = stress / self.yield_stress_pa;
        let f_mobile = ((ratio - p.episodic_ratio_min)
            / (p.mobile_ratio_min - p.episodic_ratio_min))
            .clamp(0.0, 1.0);
        let regime = if ratio >= p.mobile_ratio_min {
            LidRegime::Mobile
        } else if ratio <= p.episodic_ratio_min {
            LidRegime::Stagnant
        } else {
            LidRegime::Episodic
        };
        let nu = f_mobile * nu_mobile + (1.0 - f_mobile) * nu_stagnant;
        let overturn_s =
            self.mantle_depth_m * self.mantle_depth_m / (p.thermal_diffusivity_m2_s * nu * nu);
        let q_surf = self.surface_area_m2 * p.upper_conductivity_w_m_k * (t_m - t_s)
            / self.mantle_depth_m
            * nu;
        // Q_cmb is positive only when the CMB is hotter than the mantle adiabat (docs §2.2).
        let q_cmb = if jump > 0.0 {
            let delta_c =
                (p.critical_rayleigh * p.thermal_diffusivity_m2_s * p.cmb_viscosity_ratio * eta
                    / (self.mantle_density_kg_m3
                        * self.gravity_m_s2
                        * p.thermal_expansion_per_k
                        * jump))
                    .cbrt();
            self.cmb_area_m2 * p.lower_conductivity_w_m_k * jump / delta_c
        } else {
            0.0
        };
        let h_rad = self.radiogenic_heat_w(time_s);
        let h_tidal = p.tidal_mantle_fraction * forcing.lunar_tidal_heat_w;
        Ok(Fluxes {
            h_rad,
            h_tidal,
            h_core: p.core_radiogenic_heat_w,
            q_surf,
            q_cmb,
            diag: ThermalDiagnostics {
                viscosity_pa_s: eta,
                rayleigh: ra,
                nusselt_mobile: nu_mobile,
                nusselt_stagnant: nu_stagnant,
                convective_stress_pa: stress,
                yield_stress_pa: self.yield_stress_pa,
                stress_ratio: ratio,
                mobile_fraction: f_mobile,
                lid_regime: regime,
                q_surf_w: q_surf,
                q_cmb_w: q_cmb,
                h_rad_w: h_rad,
                h_tidal_w: h_tidal,
                surface_heat_flow_w_m2: q_surf / self.surface_area_m2,
                urey_ratio: (h_rad + h_tidal) / q_surf,
                cmb_adiabat_k: t_ad,
                cmb_jump_k: jump,
                convective_overturn_time_s: overturn_s,
                convective_velocity_m_s: self.mantle_depth_m / overturn_s,
            },
        })
    }

    /// Fluxes and regime at the current state (no state change).
    pub fn diagnose(
        &self,
        s: &ThermalState1d,
        forcing: &ThermalForcing,
    ) -> DeepTimeResult<ThermalDiagnostics> {
        Ok(self
            .evaluate(s.t_mantle_k, s.t_cmb_k, s.time_s, forcing)?
            .diag)
    }

    /// Solves `E_core(T) = target` by fixed-count bisection (`E_core` is strictly increasing).
    fn solve_core_temperature(&self, target_j: f64, t_guess: f64) -> DeepTimeResult<f64> {
        let mut lo = 1.0;
        let mut hi = 4.0 * t_guess;
        if !(self.core_energy_j(lo) <= target_j && target_j <= self.core_energy_j(hi)) {
            return Err(DeepTimeError::numerical_divergence(
                STAGE,
                0,
                format!("core energy {target_j} J outside the bracket [{lo}, {hi}] K"),
            ));
        }
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if self.core_energy_j(mid) < target_j {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Ok(0.5 * (lo + hi))
    }

    fn apply(&self, t_m: f64, t_cmb: f64, f: &Fluxes, dt_s: f64) -> DeepTimeResult<(f64, f64)> {
        let mantle_net = f.h_rad + f.h_tidal - f.q_surf + f.q_cmb;
        let e_m = self.mantle_energy_j(t_m) + dt_s * mantle_net;
        let t_m_new = e_m / (self.mantle_mass_kg * self.params.mantle_heat_capacity_j_kg_k);
        let e_c = self.core_energy_j(t_cmb) + dt_s * (f.h_core - f.q_cmb);
        let t_cmb_new = self.solve_core_temperature(e_c, t_cmb)?;
        Ok((t_m_new, t_cmb_new))
    }

    fn substep(
        &self,
        s: &mut ThermalState1d,
        dt_s: f64,
        forcing: &ThermalForcing,
    ) -> DeepTimeResult<()> {
        let f0 = self.evaluate(s.t_mantle_k, s.t_cmb_k, s.time_s, forcing)?;
        let (tm1, tc1) = self.apply(s.t_mantle_k, s.t_cmb_k, &f0, dt_s)?;
        let f1 = self.evaluate(tm1, tc1, s.time_s + dt_s, forcing)?;
        let avg = |a: f64, b: f64| 0.5 * (a + b);
        let mean = Fluxes {
            h_rad: avg(f0.h_rad, f1.h_rad),
            h_tidal: avg(f0.h_tidal, f1.h_tidal),
            h_core: avg(f0.h_core, f1.h_core),
            q_surf: avg(f0.q_surf, f1.q_surf),
            q_cmb: avg(f0.q_cmb, f1.q_cmb),
            diag: f1.diag,
        };
        let (tm, tc) = self.apply(s.t_mantle_k, s.t_cmb_k, &mean, dt_s)?;
        s.t_mantle_k = tm;
        s.t_cmb_k = tc;
        s.time_s += dt_s;
        s.inner_core_radius_m = self.inner_core_radius_m(tc);
        s.ledger.radiogenic_j += mean.h_rad * dt_s;
        s.ledger.tidal_j += mean.h_tidal * dt_s;
        s.ledger.core_radiogenic_j += mean.h_core * dt_s;
        s.ledger.surface_loss_j += mean.q_surf * dt_s;
        s.ledger.cmb_transfer_j += mean.q_cmb * dt_s;
        Ok(())
    }

    /// Advances `dt_s` in Heun substeps no longer than `max_substep_s`, then refreshes the regime.
    pub fn advance(
        &self,
        s: &mut ThermalState1d,
        dt_s: f64,
        forcing: &ThermalForcing,
    ) -> DeepTimeResult<ThermalDiagnostics> {
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "thermal advance dt must be finite and > 0, got {dt_s}"
            )));
        }
        if !(forcing.t_surface_k.is_finite()
            && forcing.t_surface_k > 0.0
            && forcing.lunar_tidal_heat_w.is_finite()
            && forcing.lunar_tidal_heat_w >= 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "thermal forcing needs finite t_surface_k > 0 and tidal heat >= 0",
            ));
        }
        let n = (dt_s / self.params.max_substep_s).ceil().max(1.0) as usize;
        let h = dt_s / n as f64;
        for _ in 0..n {
            self.substep(s, h, forcing)?;
        }
        let diag = self.diagnose(s, forcing)?;
        s.lid_regime = diag.lid_regime;
        s.mobile_fraction = diag.mobile_fraction;
        Ok(diag)
    }

    /// Energy closure: change of reservoir energy minus the integrated external fluxes.
    pub fn energy_closure(&self, s: &ThermalState1d) -> EnergyClosure {
        let l = &s.ledger;
        let net = l.radiogenic_j + l.tidal_j + l.core_radiogenic_j - l.surface_loss_j;
        let residual_j = (self.total_energy_j(s) - l.initial_energy_j) - net;
        let gross_flux_j = l.radiogenic_j + l.tidal_j + l.core_radiogenic_j + l.surface_loss_j;
        EnergyClosure {
            residual_j,
            gross_flux_j,
            relative: residual_j.abs() / gross_flux_j.max(1.0),
        }
    }
}
