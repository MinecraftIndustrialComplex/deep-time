// SPDX-License-Identifier: MPL-2.0
//! Clean separation of `PlanetSpec` (SI physics), `PlanetBodyParams` (epoch-evolving body/orbit
//! parameters, D-11), `RunConfig` (numerics & eras, D-12), and `Realization` (projection,
//! `VerticalBudget`, `ScalePolicy`, and `SO(3)` orientation, D-03/D-07/D-13).

use crate::error::{DeepTimeError, DeepTimeResult};
use crate::hash::Sha256;
use crate::ids::{RealizationId, SimEra};
use serde::{Deserialize, Serialize};

/// Supported cubed-sphere face resolutions (`N = 2^k * m`, covering rapid dev `32/64`,
/// standard `128`, and offline mega-world bakes `256/512`, Decision D-12).
pub const SUPPORTED_FACE_RES: [u32; 7] = [32, 48, 64, 96, 128, 256, 512];

/// Pure physical planetary specification in strict SI units (zero numerics, zero game units).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanetSpec {
    pub preset_name: String,
    pub radius_m: f64,
    pub gravity_m_s2: f64,
    pub core_radius_frac: f64,
    pub inner_core_radius_frac: f64,
    pub initial_mantle_temp_k: f64,
    pub radiogenic_heat_scale: f64,
    pub yield_stress_pa: f64,
    pub initial_felsic_fraction: f64,
    pub mantle_density_kg_m3: f64,
    pub felsic_density_kg_m3: f64,
    pub mafic_density_kg_m3: f64,
    pub ocean_water_mass_kg: f64,
    pub initial_co2_pa: f64,
    pub initial_o2_pa: f64,
    /// Named extension/fantasy fields coupled through `MaterialCatalog` material laws.
    #[serde(default)]
    pub extension_channels: Vec<ExtensionChannelSpec>,
}

/// Specification for an optional coupled extension or fantasy field (exercised from M0/M2, D-09).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionChannelSpec {
    pub field_name: String,
    pub wavelength_m: f64,
    pub amplitude: f64,
    pub density_offset_kg_m3: f64,
    pub heat_flux_w_m2: f64,
    pub erodibility_mult: f64,
    pub albedo_offset: f64,
}

impl PlanetSpec {
    pub fn earthlike() -> Self {
        Self {
            preset_name: "earthlike".to_string(),
            radius_m: 6_371_000.0,
            gravity_m_s2: 9.80665,
            core_radius_frac: 0.546,
            inner_core_radius_frac: 0.192,
            initial_mantle_temp_k: 1_650.0,
            radiogenic_heat_scale: 1.0,
            yield_stress_pa: 45.0e6,
            initial_felsic_fraction: 0.30,
            mantle_density_kg_m3: 3_300.0,
            felsic_density_kg_m3: 2_750.0,
            mafic_density_kg_m3: 2_950.0,
            ocean_water_mass_kg: 1.38e21,
            initial_co2_pa: 40.0,
            initial_o2_pa: 21_200.0,
            extension_channels: Vec::new(),
        }
    }

    pub fn airless_silicate() -> Self {
        let mut s = Self::earthlike();
        s.preset_name = "airless_silicate".to_string();
        s.radius_m = 1_737_400.0;
        s.gravity_m_s2 = 1.62;
        s.core_radius_frac = 0.20;
        s.inner_core_radius_frac = 0.08;
        s.yield_stress_pa = 180.0e6;
        s.initial_felsic_fraction = 0.0;
        s.ocean_water_mass_kg = 0.0;
        s.initial_co2_pa = 0.0;
        s.initial_o2_pa = 0.0;
        s
    }

    pub fn ice_world_non_silicate() -> Self {
        Self {
            preset_name: "europa_ice".to_string(),
            radius_m: 1_560_800.0,
            gravity_m_s2: 1.315,
            core_radius_frac: 0.45,
            inner_core_radius_frac: 0.20,
            initial_mantle_temp_k: 270.0,
            radiogenic_heat_scale: 0.15,
            yield_stress_pa: 1.5e6,
            initial_felsic_fraction: 0.0,
            mantle_density_kg_m3: 1_000.0,
            felsic_density_kg_m3: 917.0,
            mafic_density_kg_m3: 917.0,
            ocean_water_mass_kg: 3.0e21,
            initial_co2_pa: 0.0,
            initial_o2_pa: 0.0,
            extension_channels: Vec::new(),
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !self.radius_m.is_finite() || self.radius_m <= 0.0 {
            return Err(DeepTimeError::invalid_config("radius_m must be finite > 0"));
        }
        if !self.gravity_m_s2.is_finite() || self.gravity_m_s2 <= 0.0 {
            return Err(DeepTimeError::invalid_config(
                "gravity_m_s2 must be finite > 0",
            ));
        }
        if !(0.0..1.0).contains(&self.core_radius_frac)
            || !(0.0..=self.core_radius_frac).contains(&self.inner_core_radius_frac)
        {
            return Err(DeepTimeError::invalid_config(
                "core/inner-core radius fractions out of bounds",
            ));
        }
        if !(0.0..=1.0).contains(&self.initial_felsic_fraction) {
            return Err(DeepTimeError::invalid_config(
                "initial_felsic_fraction must lie in [0, 1]",
            ));
        }
        if self.mantle_density_kg_m3 <= 0.0
            || self.felsic_density_kg_m3 <= 0.0
            || self.mafic_density_kg_m3 <= 0.0
        {
            return Err(DeepTimeError::invalid_config("densities must be > 0"));
        }
        Ok(())
    }
}

/// Time-evolving planetary orbital and bulk parameters per epoch (Decision D-11).
///
/// Keeping these per-epoch instead of immutable startup constants allows future Hadean accretion,
/// tidal despinning (6-hour early days), faint young Sun, or giant-impact eras without changing
/// core interfaces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanetBodyParams {
    pub sim_time_s: f64,
    pub radius_m: f64,
    pub gravity_m_s2: f64,
    pub rotation_period_s: f64,
    pub orbital_period_s: f64,
    pub obliquity_rad: f64,
    pub eccentricity: f64,
    pub solar_constant_w_m2: f64,
    pub lunar_tidal_heat_w: f64,
    pub volatile_water_mass_kg: f64,
}

impl PlanetBodyParams {
    pub fn earth_present(spec: &PlanetSpec) -> Self {
        Self {
            sim_time_s: 0.0,
            radius_m: spec.radius_m,
            gravity_m_s2: spec.gravity_m_s2,
            rotation_period_s: 86_164.090_5,
            orbital_period_s: 31_558_149.76,
            obliquity_rad: 23.439_f64.to_radians(),
            eccentricity: 0.0167,
            solar_constant_w_m2: 1_361.0,
            lunar_tidal_heat_w: 3.7e12,
            volatile_water_mass_kg: spec.ocean_water_mass_kg,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolverChoice {
    GalerkinMgPcg,
    SparseCholeskyPrecond,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeBackend {
    Cpu,
    /// Explicit Tier 1/2 `wgpu` solver backend (never auto-falls back to CPU, D-04/D-10).
    Gpu,
}

/// Numerical and orchestration configuration for a simulation run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunConfig {
    pub seed: u64,
    /// Cubed-sphere face resolution (`32, 48, 64, 96, 128, 256, 512`; dev allows `8, 16` in tests).
    pub face_res: u32,
    pub duration_myr: f64,
    pub dt_myr: f64,
    pub finisher_duration_myr: f64,
    pub finisher_dt_kyr: f64,
    pub checkpoint_every_epochs: u64,
    pub keyframe_every_epochs: u64,
    pub solver: SolverChoice,
    pub backend: ComputeBackend,
    pub eras: Vec<SimEra>,
    /// Decision D-02: defaults strictly to `false` (pure emergence, zero guarantees).
    /// Setting `true` is handled only by an external offline seed-selection wrapper, never in-run.
    #[serde(default)]
    pub offline_wonders_guarantee: bool,
}

impl RunConfig {
    pub fn dev_fast(seed: u64) -> Self {
        Self {
            seed,
            face_res: 64,
            duration_myr: 500.0,
            dt_myr: 2.0,
            finisher_duration_myr: 2.0,
            finisher_dt_kyr: 10.0,
            checkpoint_every_epochs: 25,
            keyframe_every_epochs: 10,
            solver: SolverChoice::GalerkinMgPcg,
            backend: ComputeBackend::Cpu,
            eras: vec![SimEra::DeepTime, SimEra::RecentFinisher],
            offline_wonders_guarantee: false,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let valid_n = self.face_res >= 8
            && (self.face_res.is_power_of_two() || SUPPORTED_FACE_RES.contains(&self.face_res));
        if !valid_n {
            return Err(DeepTimeError::invalid_config(format!(
                "unsupported face_res {}; expected 8, 16, or one of {:?}",
                self.face_res, SUPPORTED_FACE_RES
            )));
        }
        if !self.duration_myr.is_finite() || self.duration_myr < 0.0 {
            return Err(DeepTimeError::invalid_config("duration_myr must be >= 0"));
        }
        if !self.dt_myr.is_finite() || self.dt_myr <= 0.0 {
            return Err(DeepTimeError::invalid_config("dt_myr must be > 0"));
        }
        if !self.finisher_dt_kyr.is_finite() || self.finisher_dt_kyr <= 0.0 {
            return Err(DeepTimeError::invalid_config("finisher_dt_kyr must be > 0"));
        }
        if self.eras.is_empty() {
            return Err(DeepTimeError::invalid_config(
                "RunConfig.eras must contain at least one SimEra",
            ));
        }
        Ok(())
    }
}

/// First-class spherical-to-world projections (Decisions D-03, D-12, D-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionKind {
    /// Orbis primary `4s x 3s` cubed-sphere cross-net (eliminates 5 of 12 seams natively).
    CubeCrossNet,
    /// Orbis Era 1 equatorial belt / O'Neill cylinder 1-strip `X`-wrap.
    EquatorialStrip,
    /// Corrected `W x W/2` equirectangular cylindrical wrap (isotropic at equator).
    Cylindrical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepthMode {
    /// Single continuous radial-column level (e.g., Orbis `-2032..+1023`, 191 sections).
    SingleRadialColumn,
    /// Multi-shell discrete levels (`S0` 1:1 crust+mantle, `S1` 2:1 outer core, `S2` 4:1 inner core).
    MultiShell,
}

/// Parameterized vertical mapping (zero hardcoded Minecraft 80-section assumptions, D-13).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerticalBudget {
    pub min_y: i32,
    pub max_y: i32,
    pub sea_level_y: i32,
    pub land_m_per_unit: f64,
    pub ocean_m_per_unit: f64,
    pub depth_mode: DepthMode,
}

impl VerticalBudget {
    /// Orbis single tall radial-column level (`y = -2032..+1023`, 191 sections, sea level 128).
    pub fn orbis_radial_191() -> Self {
        Self {
            min_y: -2032,
            max_y: 1023,
            sea_level_y: 128,
            land_m_per_unit: 10.5,
            ocean_m_per_unit: 30.0,
            depth_mode: DepthMode::SingleRadialColumn,
        }
    }

    /// Standard 80-section tall world (`y = -256..+1023`, sea level 128).
    pub fn tall_80() -> Self {
        Self {
            min_y: -256,
            max_y: 1023,
            sea_level_y: 128,
            land_m_per_unit: 10.5,
            ocean_m_per_unit: 30.0,
            depth_mode: DepthMode::SingleRadialColumn,
        }
    }

    pub fn section_count(&self) -> usize {
        ((self.max_y - self.min_y + 1) / 16).max(1) as usize
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.max_y <= self.min_y || (self.max_y - self.min_y + 1) % 16 != 0 {
            return Err(DeepTimeError::invalid_config(
                "VerticalBudget height must be a positive multiple of 16",
            ));
        }
        if self.sea_level_y <= self.min_y || self.sea_level_y >= self.max_y {
            return Err(DeepTimeError::invalid_config(
                "sea_level_y must lie strictly inside (min_y, max_y)",
            ));
        }
        if self.land_m_per_unit <= 0.0 || self.ocean_m_per_unit <= 0.0 {
            return Err(DeepTimeError::invalid_config("vertical scales must be > 0"));
        }
        Ok(())
    }
}

/// How one geometric class maps physical SI dimensions into realized coordinates (Decision D-03).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeometryScaleRule {
    /// If true, evaluate feature shape isotropically in realized horizontal units via the
    /// projection Jacobian (prevents polar oval stretching on cylindrical worlds).
    pub isotropic_in_realized_units: bool,
    /// Minimum realized horizontal footprint width (units/blocks) so fine wonders stay playable.
    pub min_footprint_units: f64,
    /// Maximum vertical exaggeration factor applied to dips/slopes (`1.0` = true SI angle).
    pub max_apparent_dip_exaggeration: f64,
}

/// Total `ScalePolicy` governing EVERY geometric class inside a pinned `Realization` (D-03).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScalePolicy {
    pub wonders: GeometryScaleRule,
    pub strata_dips: GeometryScaleRule,
    pub faults: GeometryScaleRule,
    pub channels: GeometryScaleRule,
    pub caves: GeometryScaleRule,
}

impl Default for ScalePolicy {
    fn default() -> Self {
        Self {
            wonders: GeometryScaleRule {
                isotropic_in_realized_units: true,
                min_footprint_units: 48.0,
                max_apparent_dip_exaggeration: 4.0,
            },
            strata_dips: GeometryScaleRule {
                isotropic_in_realized_units: false,
                min_footprint_units: 1.0,
                max_apparent_dip_exaggeration: 3.0,
            },
            faults: GeometryScaleRule {
                isotropic_in_realized_units: false,
                min_footprint_units: 2.0,
                max_apparent_dip_exaggeration: 3.0,
            },
            channels: GeometryScaleRule {
                isotropic_in_realized_units: true,
                min_footprint_units: 8.0,
                max_apparent_dip_exaggeration: 2.0,
            },
            caves: GeometryScaleRule {
                isotropic_in_realized_units: true,
                min_footprint_units: 4.0,
                max_apparent_dip_exaggeration: 1.5,
            },
        }
    }
}

/// Complete consumer realization pinned in every world save (Decisions D-03, D-07, D-12, D-13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Realization {
    pub realization_version: u32,
    pub projection: ProjectionKind,
    /// Full planetary equatorial circumference in realized units/blocks (`i64` supports `2M+`!).
    pub circumference_units: i64,
    /// Unit quaternion `[x, y, z, w]` rotating the cubed-sphere into ocean-aligned seam orientation.
    pub so3_orientation: [f64; 4],
    pub vertical: VerticalBudget,
    pub scale_policy: ScalePolicy,
    /// Maximum LOD level supported (default `14` covers 1 block up to 16,384-block orbital tiles).
    pub max_lod_level: u8,
}

impl Realization {
    pub const CURRENT_VERSION: u32 = 1;

    pub fn orbis_mega(circumference_units: i64) -> Self {
        Self {
            realization_version: Self::CURRENT_VERSION,
            projection: ProjectionKind::CubeCrossNet,
            circumference_units,
            so3_orientation: [0.0, 0.0, 0.0, 1.0],
            vertical: VerticalBudget::orbis_radial_191(),
            scale_policy: ScalePolicy::default(),
            max_lod_level: 14,
        }
    }

    pub fn cylindrical_dev(circumference_units: i64) -> Self {
        Self {
            realization_version: Self::CURRENT_VERSION,
            projection: ProjectionKind::Cylindrical,
            circumference_units,
            so3_orientation: [0.0, 0.0, 0.0, 1.0],
            vertical: VerticalBudget::tall_80(),
            scale_policy: ScalePolicy::default(),
            max_lod_level: 14,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.circumference_units < 1024 {
            return Err(DeepTimeError::invalid_config(
                "circumference_units must be >= 1024",
            ));
        }
        let q = self.so3_orientation;
        let norm2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
        if !norm2.is_finite() || (norm2 - 1.0).abs() > 1e-6 {
            return Err(DeepTimeError::invalid_config(
                "so3_orientation must be a finite unit quaternion",
            ));
        }
        self.vertical.validate()?;
        Ok(())
    }

    pub fn id(&self) -> RealizationId {
        let mut h = Sha256::new();
        h.update_str("deeptime:realization:v1");
        h.update_u32(self.realization_version);
        h.update_u32(match self.projection {
            ProjectionKind::CubeCrossNet => 1,
            ProjectionKind::EquatorialStrip => 2,
            ProjectionKind::Cylindrical => 3,
        });
        h.update_i64(self.circumference_units);
        for c in self.so3_orientation {
            h.update_f64(c);
        }
        h.update_i64(self.vertical.min_y as i64);
        h.update_i64(self.vertical.max_y as i64);
        h.update_i64(self.vertical.sea_level_y as i64);
        h.update_f64(self.vertical.land_m_per_unit);
        h.update_f64(self.vertical.ocean_m_per_unit);
        h.update_u32(match self.vertical.depth_mode {
            DepthMode::SingleRadialColumn => 1,
            DepthMode::MultiShell => 2,
        });
        for r in [
            self.scale_policy.wonders,
            self.scale_policy.strata_dips,
            self.scale_policy.faults,
            self.scale_policy.channels,
            self.scale_policy.caves,
        ] {
            h.update_u32(u32::from(r.isotropic_in_realized_units));
            h.update_f64(r.min_footprint_units);
            h.update_f64(r.max_apparent_dip_exaggeration);
        }
        h.update_u32(self.max_lod_level as u32);
        RealizationId(h.finalize())
    }
}
