// SPDX-License-Identifier: MPL-2.0
//! The one pure `ColumnModel`: explicit column inputs in, every derived column quantity out.
//!
//! Conventions:
//! - Depth `z` is measured downward from the local solid surface. Ice and water sit above it.
//! - Layer densities are reference densities at the local mantle potential temperature. Thermal
//!   contraction `rho alpha (T_m - T(z))` is integrated through the whole conductive boundary
//!   layer, crust included, so a crust-free column reproduces half-space cooling subsidence.
//! - The column load relative to hot reference mantle is
//!   `q = g (rho_i H_i + rho_w d_w + sum_crust rho t + integral rho alpha (T_m - T) dz)` and the
//!   Airy elevation above the free-mantle datum is `h_A = T_s - q / (rho_m g)`, with `T_s` the
//!   solid (sediment plus crust) thickness. Flexure then gives `h_mean = T_s - w + h_dyn`, with
//!   `w = q / (rho_m g)` in the Airy limit and `h_dyn` strictly outside this model.

use deeptime_model::{
    DeepTimeError, DeepTimeResult, InteriorProfile, MaterialLawCoupling, PlanetSpec,
};
use std::collections::{BTreeMap, BTreeSet};

const GAS_CONSTANT: f64 = 8.314_462_618;
const SECONDS_PER_MYR: f64 = 3.155_76e13;
/// Vertical integration step (m).
const DZ: f64 = 200.0;

/// Power-law creep `edot = A sigma^n exp(-Q / (R T))` with `A` in `MPa^-n s^-1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlowLaw {
    pub a_mpa_n_s: f64,
    pub n: f64,
    pub q_j_mol: f64,
}

impl FlowLaw {
    /// Wet quartzite (Gleason & Tullis 1995).
    pub const WET_QUARTZITE: Self = Self {
        a_mpa_n_s: 1.1e-4,
        n: 4.0,
        q_j_mol: 223e3,
    };
    /// Dry Maryland diabase (Mackwell et al. 1998).
    pub const DRY_DIABASE: Self = Self {
        a_mpa_n_s: 8.0,
        n: 4.7,
        q_j_mol: 485e3,
    };
    /// Dry olivine dislocation creep (Hirth & Kohlstedt 2003).
    pub const DRY_OLIVINE: Self = Self {
        a_mpa_n_s: 1.1e5,
        n: 3.5,
        q_j_mol: 530e3,
    };

    /// Differential stress (Pa) sustaining `strain_rate` at temperature `t_k`. The value is kept
    /// finite by saturating at `e^30` MPa (about 1e19 Pa), far above any brittle strength, so
    /// it never decides the envelope.
    pub fn stress_pa(&self, strain_rate: f64, t_k: f64) -> f64 {
        let ln_mpa =
            ((strain_rate / self.a_mpa_n_s).ln() + self.q_j_mol / (GAS_CONSTANT * t_k)) / self.n;
        ln_mpa.min(30.0).exp() * 1e6
    }
}

/// Explicit physical parameters of the column model (SI units).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnParams {
    pub gravity_m_s2: f64,
    pub planet_radius_m: f64,
    pub core_radius_frac: f64,
    pub inner_core_radius_frac: f64,
    pub mantle_density_kg_m3: f64,
    pub felsic_density_kg_m3: f64,
    pub mafic_density_kg_m3: f64,
    pub sediment_density_kg_m3: f64,
    pub ice_density_kg_m3: f64,
    pub water_density_kg_m3: f64,
    pub thermal_expansion_per_k: f64,
    pub thermal_diffusivity_m2_s: f64,
    pub thermal_conductivity_w_m_k: f64,
    pub surface_temp_k: f64,
    pub mantle_potential_temp_k: f64,
    /// Plate-model saturation: the conductive layer stops thickening beyond this age.
    pub thermal_saturation_age_myr: f64,
    pub felsic_heat_production_w_m3: f64,
    pub youngs_modulus_pa: f64,
    pub poisson_ratio: f64,
    /// Brittle strength `f_b * P_lithostatic` (Byerlee with hydrostatic pore pressure).
    pub brittle_coefficient: f64,
    pub reference_strain_rate_s: f64,
    /// Envelope stress above which a depth interval counts as mechanically competent.
    pub competence_threshold_pa: f64,
    /// Depth below the free-mantle datum at which `Gamma` is integrated (below every thermal
    /// boundary layer).
    pub compensation_depth_m: f64,
    pub sediment_flow_law: FlowLaw,
    pub felsic_flow_law: FlowLaw,
    pub mafic_flow_law: FlowLaw,
    pub mantle_flow_law: FlowLaw,
}

impl ColumnParams {
    /// Silicate-planet parameters: planet-specific values come from `spec`; the remaining
    /// values are cited laboratory/geophysical constants for silicate lithosphere.
    pub fn silicate_from_spec(spec: &PlanetSpec, surface_temp_k: f64) -> DeepTimeResult<Self> {
        spec.validate()?;
        let p = Self {
            gravity_m_s2: spec.gravity_m_s2,
            planet_radius_m: spec.radius_m,
            core_radius_frac: spec.core_radius_frac,
            inner_core_radius_frac: spec.inner_core_radius_frac,
            mantle_density_kg_m3: spec.mantle_density_kg_m3,
            felsic_density_kg_m3: spec.felsic_density_kg_m3,
            mafic_density_kg_m3: spec.mafic_density_kg_m3,
            sediment_density_kg_m3: 2_400.0,
            ice_density_kg_m3: 917.0,
            water_density_kg_m3: 1_030.0,
            thermal_expansion_per_k: 3.0e-5,
            thermal_diffusivity_m2_s: 1.0e-6,
            thermal_conductivity_w_m_k: 3.0,
            surface_temp_k,
            mantle_potential_temp_k: spec.initial_mantle_temp_k,
            thermal_saturation_age_myr: 120.0,
            felsic_heat_production_w_m3: 0.8e-6 * spec.radiogenic_heat_scale,
            youngs_modulus_pa: 7.0e10,
            poisson_ratio: 0.25,
            brittle_coefficient: 0.65,
            reference_strain_rate_s: 1.0e-15,
            competence_threshold_pa: 10.0e6,
            compensation_depth_m: 400_000.0,
            sediment_flow_law: FlowLaw::WET_QUARTZITE,
            felsic_flow_law: FlowLaw::WET_QUARTZITE,
            mafic_flow_law: FlowLaw::DRY_DIABASE,
            mantle_flow_law: FlowLaw::DRY_OLIVINE,
        };
        p.validate()?;
        Ok(p)
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let positive = [
            ("gravity_m_s2", self.gravity_m_s2),
            ("planet_radius_m", self.planet_radius_m),
            ("mantle_density_kg_m3", self.mantle_density_kg_m3),
            ("felsic_density_kg_m3", self.felsic_density_kg_m3),
            ("mafic_density_kg_m3", self.mafic_density_kg_m3),
            ("sediment_density_kg_m3", self.sediment_density_kg_m3),
            ("ice_density_kg_m3", self.ice_density_kg_m3),
            ("water_density_kg_m3", self.water_density_kg_m3),
            ("thermal_diffusivity_m2_s", self.thermal_diffusivity_m2_s),
            (
                "thermal_conductivity_w_m_k",
                self.thermal_conductivity_w_m_k,
            ),
            ("surface_temp_k", self.surface_temp_k),
            ("mantle_potential_temp_k", self.mantle_potential_temp_k),
            (
                "thermal_saturation_age_myr",
                self.thermal_saturation_age_myr,
            ),
            ("youngs_modulus_pa", self.youngs_modulus_pa),
            ("brittle_coefficient", self.brittle_coefficient),
            ("reference_strain_rate_s", self.reference_strain_rate_s),
            ("competence_threshold_pa", self.competence_threshold_pa),
            ("compensation_depth_m", self.compensation_depth_m),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "ColumnParams.{name} must be finite > 0, got {v}"
                )));
            }
        }
        let non_negative = [
            ("thermal_expansion_per_k", self.thermal_expansion_per_k),
            (
                "felsic_heat_production_w_m3",
                self.felsic_heat_production_w_m3,
            ),
        ];
        for (name, v) in non_negative {
            if !(v.is_finite() && v >= 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "ColumnParams.{name} must be finite >= 0, got {v}"
                )));
            }
        }
        if !(self.poisson_ratio > -1.0 && self.poisson_ratio < 0.5) {
            return Err(DeepTimeError::invalid_config(
                "ColumnParams.poisson_ratio out of range",
            ));
        }
        if self.mantle_potential_temp_k <= self.surface_temp_k {
            return Err(DeepTimeError::invalid_config(
                "ColumnParams: mantle potential temperature must exceed surface temperature",
            ));
        }
        Ok(())
    }

    /// Flexural rigidity `E Te^3 / (12 (1 - nu^2))` (N m).
    pub fn rigidity_from_te(&self, te_m: f64) -> f64 {
        self.youngs_modulus_pa * te_m.powi(3) / (12.0 * (1.0 - self.poisson_ratio.powi(2)))
    }
}

/// Explicit inputs of one column. Every value is required; there are no implied defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnInput {
    pub sediment_thickness_m: f64,
    pub felsic_thickness_m: f64,
    pub mafic_thickness_m: f64,
    /// Thermal age of the conductive lithosphere (Myr).
    pub thermal_age_myr: f64,
    /// Local mantle potential-temperature anomaly (K).
    pub mantle_delta_t_k: f64,
    pub ice_thickness_m: f64,
    pub water_depth_m: f64,
    /// Values of the extension/fantasy channels this model has couplings for. Must match the
    /// coupling set exactly.
    pub extension_channels: BTreeMap<String, f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnLayerKind {
    Ice,
    Water,
    Sediment,
    FelsicCrust,
    MaficCrust,
    LithosphericMantle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DensityLayer {
    pub kind: ColumnLayerKind,
    /// Depth below the solid surface (negative above it).
    pub top_depth_m: f64,
    pub bottom_depth_m: f64,
    /// Mean in-situ density including thermal contraction.
    pub density_kg_m3: f64,
}

/// Surface-process modifiers produced by extension-channel couplings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceLawModifiers {
    pub erodibility_mult: f64,
    pub albedo_offset: f64,
    pub critical_slope_offset: f64,
    pub weathering_mult: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnOutput {
    pub density_profile: Vec<DensityLayer>,
    /// Column load relative to hot reference mantle (Pa).
    pub load_q_pa: f64,
    /// Sediment plus crust thickness `T_s` (m).
    pub solid_thickness_m: f64,
    /// Airy elevation above the free-mantle datum (m).
    pub airy_elev_m: f64,
    /// Depth-integrated lithostatic pressure from the solid surface to the compensation depth
    /// (N/m); horizontal differences drive the thin sheet.
    pub gpe_gamma: f64,
    /// Depth-integrated yield-envelope strength (N/m).
    pub integrated_strength_n_m: f64,
    /// Effective elastic thickness from decoupled competent layers (m).
    pub te_m: f64,
    pub flexural_rigidity_n_m: f64,
    pub surface_heat_flow_w_m2: f64,
    pub interior_profile: InteriorProfile,
    pub surface_law: SurfaceLawModifiers,
}

/// The single pure column model (D-11 material-law couplings included).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnModel {
    params: ColumnParams,
    couplings: Vec<MaterialLawCoupling>,
}

struct Geotherm {
    t_s: f64,
    t_m: f64,
    two_sqrt_kt: f64,
    felsic_top: f64,
    felsic_bot: f64,
    heat_a: f64,
    extra_flux: f64,
    k: f64,
}

impl Geotherm {
    fn temp(&self, z: f64) -> f64 {
        let base = if self.two_sqrt_kt > 0.0 {
            self.t_s + (self.t_m - self.t_s) * erf(z / self.two_sqrt_kt)
        } else if z > 0.0 {
            self.t_m
        } else {
            self.t_s
        };
        let zf = (z - self.felsic_top).clamp(0.0, self.felsic_bot - self.felsic_top);
        let df = self.felsic_bot - self.felsic_top;
        let rad = self.heat_a / self.k * (zf * df - 0.5 * zf * zf);
        let extra = self.extra_flux * z / self.k;
        (base + rad + extra).min(self.t_m)
    }
}

impl ColumnModel {
    pub fn new(params: ColumnParams, couplings: Vec<MaterialLawCoupling>) -> DeepTimeResult<Self> {
        params.validate()?;
        let mut seen = BTreeSet::new();
        for c in &couplings {
            if !seen.insert(c.channel_field.clone()) {
                return Err(DeepTimeError::catalog_validation(format!(
                    "duplicate material-law coupling for channel '{}'",
                    c.channel_field
                )));
            }
            let vals = [
                c.density_offset_kg_m3,
                c.heat_flux_w_m2,
                c.erodibility_mult,
                c.albedo_offset,
                c.critical_slope_offset,
                c.weathering_mult,
            ];
            if vals.iter().any(|v| !v.is_finite()) || c.erodibility_mult <= 0.0 {
                return Err(DeepTimeError::catalog_validation(format!(
                    "material-law coupling '{}' has non-finite or non-positive multipliers",
                    c.channel_field
                )));
            }
            if c.weathering_mult <= 0.0 {
                return Err(DeepTimeError::catalog_validation(format!(
                    "material-law coupling '{}' has weathering_mult <= 0",
                    c.channel_field
                )));
            }
        }
        Ok(Self { params, couplings })
    }

    pub fn params(&self) -> &ColumnParams {
        &self.params
    }

    pub fn couplings(&self) -> &[MaterialLawCoupling] {
        &self.couplings
    }

    /// Evaluates one column. Pure: identical inputs give bit-identical outputs.
    pub fn evaluate(&self, input: &ColumnInput) -> DeepTimeResult<ColumnOutput> {
        let p = &self.params;
        let fields = [
            ("sediment_thickness_m", input.sediment_thickness_m),
            ("felsic_thickness_m", input.felsic_thickness_m),
            ("mafic_thickness_m", input.mafic_thickness_m),
            ("thermal_age_myr", input.thermal_age_myr),
            ("ice_thickness_m", input.ice_thickness_m),
            ("water_depth_m", input.water_depth_m),
        ];
        for (name, v) in fields {
            if !(v.is_finite() && v >= 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "ColumnInput.{name} must be finite >= 0, got {v}"
                )));
            }
        }
        if !input.mantle_delta_t_k.is_finite() {
            return Err(DeepTimeError::invalid_config(
                "ColumnInput.mantle_delta_t_k must be finite",
            ));
        }

        // Material-law couplings (D-11): exact channel set, no silent zeros.
        for name in input.extension_channels.keys() {
            if !self.couplings.iter().any(|c| &c.channel_field == name) {
                return Err(DeepTimeError::unknown_field(name));
            }
        }
        let mut density_offset = 0.0;
        let mut extra_flux = 0.0;
        let mut law = SurfaceLawModifiers {
            erodibility_mult: 1.0,
            albedo_offset: 0.0,
            critical_slope_offset: 0.0,
            weathering_mult: 1.0,
        };
        for c in &self.couplings {
            let v = *input
                .extension_channels
                .get(&c.channel_field)
                .ok_or_else(|| DeepTimeError::unknown_field(&c.channel_field))?;
            if !v.is_finite() {
                return Err(DeepTimeError::invalid_config(format!(
                    "extension channel '{}' value is not finite",
                    c.channel_field
                )));
            }
            density_offset += c.density_offset_kg_m3 * v;
            extra_flux += c.heat_flux_w_m2 * v;
            law.erodibility_mult *= c.erodibility_mult.powf(v);
            law.albedo_offset += c.albedo_offset * v;
            law.critical_slope_offset += c.critical_slope_offset * v;
            law.weathering_mult *= c.weathering_mult.powf(v);
        }

        let rho_sed = p.sediment_density_kg_m3 + density_offset;
        let rho_f = p.felsic_density_kg_m3 + density_offset;
        let rho_mf = p.mafic_density_kg_m3 + density_offset;
        if rho_sed <= 0.0 || rho_f <= 0.0 || rho_mf <= 0.0 {
            return Err(DeepTimeError::invalid_config(
                "extension-channel density offset makes a crustal density non-positive",
            ));
        }
        let t_m = p.mantle_potential_temp_k + input.mantle_delta_t_k;
        if t_m <= p.surface_temp_k {
            return Err(DeepTimeError::invalid_config(format!(
                "local mantle temperature {t_m} K is not above surface temperature"
            )));
        }

        let z_sed = input.sediment_thickness_m;
        let z_f = z_sed + input.felsic_thickness_m;
        let z_moho = z_f + input.mafic_thickness_m;
        let solid_thickness_m = z_moho;
        let age_s = input.thermal_age_myr.min(p.thermal_saturation_age_myr) * SECONDS_PER_MYR;
        let geo = Geotherm {
            t_s: p.surface_temp_k,
            t_m,
            two_sqrt_kt: 2.0 * (p.thermal_diffusivity_m2_s * age_s).sqrt(),
            felsic_top: z_sed,
            felsic_bot: z_f,
            heat_a: p.felsic_heat_production_w_m3,
            extra_flux,
            k: p.thermal_conductivity_w_m_k,
        };
        let layer_of = |z: f64| -> (ColumnLayerKind, f64, FlowLaw) {
            if z < z_sed {
                (ColumnLayerKind::Sediment, rho_sed, p.sediment_flow_law)
            } else if z < z_f {
                (ColumnLayerKind::FelsicCrust, rho_f, p.felsic_flow_law)
            } else if z < z_moho {
                (ColumnLayerKind::MaficCrust, rho_mf, p.mafic_flow_law)
            } else {
                (
                    ColumnLayerKind::LithosphericMantle,
                    p.mantle_density_kg_m3,
                    p.mantle_flow_law,
                )
            }
        };

        // Integration depth: below the thermal layer (erf(3) = 1 - 2e-5) and the Moho.
        let z_thermal = 3.0 * geo.two_sqrt_kt;
        let z_bottom = z_moho.max(z_thermal) + DZ;
        let steps = (z_bottom / DZ).ceil() as usize;
        let g = p.gravity_m_s2;
        let alpha = p.thermal_expansion_per_k;
        let p_top = g
            * (p.ice_density_kg_m3 * input.ice_thickness_m
                + p.water_density_kg_m3 * input.water_depth_m);

        let mut thermal_mass = 0.0;
        let mut pressure = p_top;
        let mut strength = 0.0;
        let mut competent: Vec<f64> = Vec::new();
        let mut run = 0.0;
        let mut lab_depth = None;
        let t_lab = p.surface_temp_k + 0.9 * (t_m - p.surface_temp_k);
        // Mean density accumulators per layer kind for the profile.
        let mut layer_mass: BTreeMap<u8, (f64, f64, f64, f64)> = BTreeMap::new();
        for s in 0..steps {
            let z0 = s as f64 * DZ;
            let z1 = z0 + DZ;
            let zm = 0.5 * (z0 + z1);
            let t = geo.temp(zm);
            let (kind, rho0, law) = layer_of(zm);
            let rho = rho0 * (1.0 + alpha * (t_m - t));
            thermal_mass += rho0 * alpha * (t_m - t) * DZ;
            let p_mid = pressure + rho * g * 0.5 * DZ;
            pressure += rho * g * DZ;
            if lab_depth.is_none() && t >= t_lab && zm >= z_moho {
                lab_depth = Some(zm);
            }
            let in_lithosphere = lab_depth.is_none() || zm < z_moho;
            if in_lithosphere {
                let brittle = p.brittle_coefficient * (p_mid - p_top);
                let ductile = law.stress_pa(p.reference_strain_rate_s, t);
                let sigma = brittle.min(ductile);
                strength += sigma * DZ;
                if sigma >= p.competence_threshold_pa {
                    run += DZ;
                } else if run > 0.0 {
                    competent.push(run);
                    run = 0.0;
                }
            }
            if kind != ColumnLayerKind::LithosphericMantle || zm < lab_depth.unwrap_or(f64::MAX) {
                let e = layer_mass.entry(kind as u8).or_insert((z0, z0, 0.0, 0.0));
                e.1 = z1;
                e.2 += rho * DZ;
                e.3 += DZ;
            }
        }
        if run > 0.0 {
            competent.push(run);
        }
        let lab_depth_m = lab_depth.unwrap_or(z_bottom).max(z_moho);

        let load_q_pa = g
            * (p.ice_density_kg_m3 * input.ice_thickness_m
                + p.water_density_kg_m3 * input.water_depth_m
                + rho_sed * input.sediment_thickness_m
                + rho_f * input.felsic_thickness_m
                + rho_mf * input.mafic_thickness_m
                + thermal_mass);
        let airy_elev_m = solid_thickness_m - load_q_pa / (p.mantle_density_kg_m3 * g);

        // Gamma: integral of lithostatic pressure from the solid surface down to the
        // compensation depth below the datum; below the integrated profile the mantle is at T_m.
        let z_comp = airy_elev_m + p.compensation_depth_m;
        if z_comp <= z_bottom {
            return Err(DeepTimeError::invalid_config(format!(
                "compensation depth {} m is above the column base ({z_bottom} m below surface)",
                p.compensation_depth_m
            )));
        }
        let mut gamma = 0.0;
        let mut pz = p_top;
        for s in 0..steps {
            let zm = (s as f64 + 0.5) * DZ;
            let (_, rho0, _) = layer_of(zm);
            let rho = rho0 * (1.0 + alpha * (t_m - geo.temp(zm)));
            gamma += (pz + 0.5 * rho * g * DZ) * DZ;
            pz += rho * g * DZ;
        }
        let rest = z_comp - steps as f64 * DZ;
        gamma += pz * rest + 0.5 * p.mantle_density_kg_m3 * g * rest * rest;

        let te_m = competent.iter().map(|h| h.powi(3)).sum::<f64>().cbrt();
        let flexural_rigidity_n_m = p.rigidity_from_te(te_m);
        let surface_heat_flow_w_m2 =
            p.thermal_conductivity_w_m_k * (geo.temp(DZ) - geo.temp(0.0)) / DZ;

        let mut density_profile = Vec::new();
        if input.ice_thickness_m > 0.0 {
            density_profile.push(DensityLayer {
                kind: ColumnLayerKind::Ice,
                top_depth_m: -(input.ice_thickness_m + input.water_depth_m),
                bottom_depth_m: -input.water_depth_m,
                density_kg_m3: p.ice_density_kg_m3,
            });
        }
        if input.water_depth_m > 0.0 {
            density_profile.push(DensityLayer {
                kind: ColumnLayerKind::Water,
                top_depth_m: -input.water_depth_m,
                bottom_depth_m: 0.0,
                density_kg_m3: p.water_density_kg_m3,
            });
        }
        let order = [
            ColumnLayerKind::Sediment,
            ColumnLayerKind::FelsicCrust,
            ColumnLayerKind::MaficCrust,
            ColumnLayerKind::LithosphericMantle,
        ];
        for kind in order {
            if let Some(&(top, _, mass, thick)) = layer_mass.get(&(kind as u8)) {
                let bottom = if kind == ColumnLayerKind::LithosphericMantle {
                    lab_depth_m
                } else {
                    top + thick
                };
                if bottom > top {
                    density_profile.push(DensityLayer {
                        kind,
                        top_depth_m: top,
                        bottom_depth_m: bottom,
                        density_kg_m3: mass / thick,
                    });
                }
            }
        }

        let r = p.planet_radius_m;
        let interior_profile = InteriorProfile {
            moho_depth_m: z_moho as f32,
            lab_depth_m: lab_depth_m as f32,
            cmb_depth_m: (r * (1.0 - p.core_radius_frac)) as f32,
            icb_depth_m: (r * (1.0 - p.inner_core_radius_frac)) as f32,
            surface_heat_flow_w_m2: surface_heat_flow_w_m2 as f32,
            surface_gravity_m_s2: g as f32,
            surface_temp_k: p.surface_temp_k as f32,
            mantle_temp_k: t_m as f32,
        };

        Ok(ColumnOutput {
            density_profile,
            load_q_pa,
            solid_thickness_m,
            airy_elev_m,
            gpe_gamma: gamma,
            integrated_strength_n_m: strength,
            te_m,
            flexural_rigidity_n_m,
            surface_heat_flow_w_m2,
            interior_profile,
            surface_law: law,
        })
    }
}

/// Error function: Maclaurin series for `|x| < 2.5`, the Laplace continued fraction for
/// `erfc` on `2.5 <= |x| <= 6`, and exactly 1 beyond (where `erfc < 2e-17`).
pub fn erf(x: f64) -> f64 {
    let ax = x.abs();
    let v = if ax < 2.5 {
        // erf(x) = 2/sqrt(pi) * sum (-1)^n x^(2n+1) / (n! (2n+1))
        let x2 = ax * ax;
        let mut term = ax;
        let mut sum = ax;
        // Converges in at most ~60 terms for |x| < 2.5.
        for n in 1..=80 {
            let nf = n as f64;
            term *= -x2 / nf;
            let add = term / (2.0 * nf + 1.0);
            sum += add;
            if add.abs() <= 1e-17 * sum.abs() {
                break;
            }
        }
        sum * std::f64::consts::FRAC_2_SQRT_PI
    } else if ax > 6.0 {
        1.0
    } else {
        // erfc(x) = exp(-x^2)/sqrt(pi) * 1/(x + 1/2/(x + 1/(x + 3/2/(x + ...)))) (Lentz-free).
        let mut f = ax;
        for k in (1..60).rev() {
            f = ax + (k as f64 * 0.5) / f;
        }
        1.0 - (-ax * ax).exp() / (std::f64::consts::PI.sqrt() * f)
    };
    if x < 0.0 { -v } else { v }
}
