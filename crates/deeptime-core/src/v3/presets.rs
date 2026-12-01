// SPDX-License-Identifier: MPL-2.0
//! Data-driven planetary presets for the coupled V3 engine.
//!
//! A preset is pure data: a `PlanetSpec`, an epoch schedule of `PlanetBodyParams(t)`, the
//! material and field catalogs, and the `CoupledParams` every stage reads. Nothing in the engine
//! branches on the preset name; every regime difference (lid style, climate scheme, crust
//! layering, surface water) comes from these explicit parameters. Unknown preset names and
//! invalid recipes are explicit `InvalidConfig` errors (D-04).

use deeptime_kernel::column::{ColumnParams, FlowLaw};
use deeptime_model::{
    AdvectionRule, DeepTimeError, DeepTimeResult, DiffSemantics, ExtensionChannelSpec,
    FieldCatalog, FieldDType, FieldDesc, FieldId, FrameClass, MaterialCatalog, MaterialDef,
    MaterialLawCoupling, PlanetBodyParams, PlanetSpec, SimEra, SplitMergeRule,
};
use deeptime_physics::climate::carbon::{
    CarbonReservoir, CarbonStepConfig, WeatheringLaw, ZonalEbmParams,
};
use deeptime_physics::climate::circulation::CirculationParams;
use deeptime_physics::climate::ebm::EbmParams;
use deeptime_physics::climate::orbit::gough_luminosity;
use deeptime_physics::climate::topography_sweep::SweepParams;
use deeptime_physics::hydrology::{
    GlacierParams, KnickpointEnv, MegafloodParams, OrbitalCycle, PrescribedMilankovitch,
    RetreatLaw, RoutingParams, StreamPowerParams, WaterDensities,
};
use deeptime_physics::landforms::impacts::ImpactTarget;
use deeptime_physics::landforms::monoliths_ergs::SandParams;
use deeptime_physics::landforms::reefs::ReefParams;
use deeptime_physics::landforms::volcanoes::PlateParams;
use deeptime_physics::mantle::{MYR_S, PlumeParams, ShellParams, ThermalParams};
use deeptime_physics::tectonics::{BoundaryParams, SheetParams, TrenchParams};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Seconds per Julian year.
pub const YEAR_S: f64 = 31_557_600.0;
/// Present solar luminosity (W).
pub const SOLAR_LUMINOSITY_W: f64 = 3.828e26;
/// Present solar age (yr).
pub const SOLAR_AGE_YR: f64 = 4.57e9;
/// Field id of the registered aether fantasy extension channel.
pub const FIELD_AETHER_FLUX: FieldId = FieldId(10_001);
/// Name of the registered aether fantasy extension channel.
pub const AETHER_CHANNEL: &str = "fantasy.aether_flux";

/// The five shipped planetary presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Earthlike,
    Marslike,
    Venuslike,
    EuropaIce,
    AetherFantasy,
}

impl PresetKind {
    pub const ALL: [Self; 5] = [
        Self::Earthlike,
        Self::Marslike,
        Self::Venuslike,
        Self::EuropaIce,
        Self::AetherFantasy,
    ];

    /// Parses a preset name. Unknown names are an explicit error, never a default (D-04).
    pub fn from_name(name: &str) -> DeepTimeResult<Self> {
        match name {
            "earthlike" => Ok(Self::Earthlike),
            "marslike" => Ok(Self::Marslike),
            "venuslike" => Ok(Self::Venuslike),
            "europa_ice" => Ok(Self::EuropaIce),
            "aether_fantasy" => Ok(Self::AetherFantasy),
            other => Err(DeepTimeError::invalid_config(format!(
                "unknown planetary preset '{other}'; expected one of earthlike, marslike, \
                 venuslike, europa_ice, aether_fantasy"
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Earthlike => "earthlike",
            Self::Marslike => "marslike",
            Self::Venuslike => "venuslike",
            Self::EuropaIce => "europa_ice",
            Self::AetherFantasy => "aether_fantasy",
        }
    }
}

/// Climate formulation declared by the preset (never switched automatically, D-04).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClimateScheme {
    /// 2D seasonal EBM backbone + per-basin gyres + Walin overturning + topography sweep +
    /// Koppen + reflectance-coupled satellite composite.
    TwoTierEbm,
    /// Gray radiative-equilibrium surface temperature with an Eddington greenhouse factor and
    /// meridional redistribution set by the Hadley-cell extent. Used for bodies whose
    /// atmospheres fall outside the Earth-calibrated OLR closure (thin CO2, 92 bar CO2, airless).
    GrayRadiative {
        bond_albedo: f64,
        optical_depth: f64,
    },
}

/// Datum of the published `surface.elevation_m` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElevationDatum {
    /// Height above the solved eustatic sea level (worlds with surface oceans).
    SeaLevel,
    /// Height above the area-mean solid surface (dry worlds and ice shells).
    MeanSurface,
}

/// Crust layering used to build the initial material-frame strata of every carrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrustScheme {
    /// Penrose oceanic and three-layer continental silicate crust (`deeptime-structure`).
    SilicatePenrose,
    /// Single-material ice shell over a subsurface ocean (non-silicate bodies).
    IceShell,
}

/// Material keys the engine resolves against the preset's own catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CrustMaterials {
    pub pelagic_sediment: String,
    pub pillow_basalt: String,
    pub sheeted_dikes: String,
    pub gabbro: String,
    pub mantle_peridotite: String,
    pub supracrustal_cover: String,
    pub upper_basement: String,
    pub middle_crust: String,
    pub lower_crust: String,
    pub marine_carbonate: String,
    pub marine_mud: String,
    pub terrestrial_clastic: String,
    pub quartz_sandstone: String,
    pub organic_shale: String,
    pub evaporite: String,
    pub coal: String,
    pub glacial: String,
    pub arc_volcanic: String,
    pub arc_pluton: String,
    pub flood_basalt: String,
    pub impact_breccia: String,
}

impl CrustMaterials {
    fn silicate() -> Self {
        Self {
            pelagic_sediment: "deeptime:mudstone".into(),
            pillow_basalt: "deeptime:basalt".into(),
            sheeted_dikes: "deeptime:basalt".into(),
            gabbro: "deeptime:gabbro".into(),
            mantle_peridotite: "deeptime:peridotite".into(),
            supracrustal_cover: "deeptime:sandstone".into(),
            upper_basement: "deeptime:granite".into(),
            middle_crust: "deeptime:amphibolite".into(),
            lower_crust: "deeptime:gabbro".into(),
            marine_carbonate: "deeptime:limestone".into(),
            marine_mud: "deeptime:shale".into(),
            terrestrial_clastic: "deeptime:sandstone".into(),
            quartz_sandstone: "deeptime:sandstone".into(),
            organic_shale: "deeptime:black_shale".into(),
            evaporite: "deeptime:halite".into(),
            coal: "deeptime:coal".into(),
            glacial: "deeptime:till".into(),
            arc_volcanic: "deeptime:andesite".into(),
            arc_pluton: "deeptime:granodiorite".into(),
            flood_basalt: "deeptime:basalt".into(),
            impact_breccia: "deeptime:impact_breccia".into(),
        }
    }

    fn icy() -> Self {
        let ice = || "deeptime:water_ice".to_string();
        Self {
            pelagic_sediment: "deeptime:ice_regolith".into(),
            pillow_basalt: ice(),
            sheeted_dikes: ice(),
            gabbro: ice(),
            mantle_peridotite: "deeptime:brine_slush".into(),
            supracrustal_cover: "deeptime:ice_regolith".into(),
            upper_basement: ice(),
            middle_crust: ice(),
            lower_crust: ice(),
            marine_carbonate: "deeptime:salt_hydrate".into(),
            marine_mud: "deeptime:ice_regolith".into(),
            terrestrial_clastic: "deeptime:ice_regolith".into(),
            quartz_sandstone: "deeptime:ice_regolith".into(),
            organic_shale: "deeptime:ice_regolith".into(),
            evaporite: "deeptime:salt_hydrate".into(),
            coal: "deeptime:ice_regolith".into(),
            glacial: "deeptime:ice_regolith".into(),
            arc_volcanic: "deeptime:brine_slush".into(),
            arc_pluton: ice(),
            flood_basalt: "deeptime:brine_slush".into(),
            impact_breccia: "deeptime:impact_ice_breccia".into(),
        }
    }
}

/// Initial crust and continent configuration (thicknesses in metres, ages in Myr).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CrustInit {
    pub scheme: CrustScheme,
    pub continental_felsic_m: f64,
    pub continental_mafic_m: f64,
    pub continental_sediment_m: f64,
    pub oceanic_mafic_m: f64,
    pub oceanic_sediment_m: f64,
    /// Number of keyed continental caps covering `PlanetSpec.initial_felsic_fraction`.
    pub continent_caps: u32,
    pub continental_age_myr: f64,
    pub oceanic_age_myr: [f64; 2],
    /// Felsic thickness above which a carrier counts as continental (buoyant, unsubductable).
    pub continental_threshold_m: f64,
    /// Geodesic spacing (rad) of the oceanic plates of the initial plate network of a planet
    /// whose lid starts mobile: oceanic plate seeds are added by farthest-point sampling until
    /// every ocean cell lies within this angle of a seed or craton (0.7 rad is about 4,500 km
    /// on Earth).
    #[serde(default = "default_plate_spacing_rad")]
    pub plate_spacing_rad: f64,
}

fn default_plate_spacing_rad() -> f64 {
    0.7
}

/// Climate configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClimateConfig {
    pub scheme: ClimateScheme,
    pub surface_pressure_pa: f64,
    /// Atmospheric CO2 mole fraction in ppm (initial value; evolves when `carbon` is set).
    pub co2_ppm: f64,
    pub initial_surface_temp_k: f64,
    pub ebm: EbmParams,
    pub sweep: SweepParams,
    pub circulation: CirculationParams,
    pub ebm_years_per_epoch: u32,
    pub deep_ocean_heat_capacity_j_k: f64,
    pub initial_land_albedo: f64,
    /// Stellar semi-major axis (m); luminosity comes from the body schedule.
    pub semi_major_axis_m: f64,
    /// Areal biosphere cover in [0, 1] used by the satellite composite.
    pub bio_cover: f64,
}

/// Carbon-silicate cycle configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CarbonConfig {
    pub reservoir: CarbonReservoir,
    pub law: WeatheringLaw,
    pub zonal: ZonalEbmParams,
    pub step: CarbonStepConfig,
    pub zonal_bands: usize,
    /// Present-day reference degassing calibrated to balance weathering at epoch 0 (mol/yr).
    pub reference_degassing_mol_yr: f64,
    /// Seafloor spreading rate at which ridge degassing equals its share of the reference, as
    /// the fraction of the planet surface created per Myr (present Earth: about 3.4 km^2/yr of
    /// new ocean floor over 5.1e8 km^2, 0.0067 per Myr).
    pub reference_spreading_per_myr: f64,
    pub ridge_fraction: f64,
    /// CO2 released per cubic metre of erupted flood basalt (mol/m^3).
    pub lip_co2_mol_m3: f64,
    pub cation_mol_m3: f64,
}

/// Surface hydrology configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HydrologyConfig {
    /// Liquid surface water mass in the freshwater inventory (kg). Subsurface oceans are not
    /// surface water.
    pub surface_water_kg: f64,
    pub densities: WaterDensities,
    pub routing: RoutingParams,
    pub stream_power: StreamPowerParams,
    pub solute_kg_m3: f64,
    pub datum: ElevationDatum,
    /// Perfectly plastic basal yield stress for macro-era ice caps (Nye 1952), Pa.
    pub ice_yield_stress_pa: f64,
    /// Base-level fall that spawns knickpoints at river mouths (m).
    pub knickpoint_spawn_drop_m: f64,
    pub knickpoint_law: RetreatLaw,
    pub knickpoint_env: KnickpointEnv,
}

/// Recent-epoch kyr finisher configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinisherTemplate {
    pub glacier: GlacierParams,
    pub stream_power: StreamPowerParams,
    pub megaflood: MegafloodParams,
    pub forcing: PrescribedMilankovitch,
    pub fjord_min_erosion_m: f64,
    pub waterfall_law: RetreatLaw,
}

/// Landform configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LandformConfig {
    pub impact_target: ImpactTarget,
    /// Craters per square metre per Myr with impactor diameter above `impactor_diameter_m[0]`.
    pub impact_rate_per_m2_myr: f64,
    pub impactor_diameter_m: [f64; 2],
    pub crater_kappa_m2_yr: f64,
    pub plate_elastic_thickness_m: f64,
    pub plate_youngs_pa: f64,
    pub plate_poisson: f64,
    pub plate_restoring_delta_rho: f64,
    pub sand: SandParams,
    pub reef: ReefParams,
    pub max_new_per_kind_per_epoch: usize,
}

impl LandformConfig {
    pub fn plate(&self) -> PlateParams {
        PlateParams {
            elastic_thickness_m: self.plate_elastic_thickness_m,
            youngs_pa: self.plate_youngs_pa,
            poisson: self.plate_poisson,
            restoring_delta_rho: self.plate_restoring_delta_rho,
        }
    }
}

/// Atmospheric oxygen and mineral-system configuration. Every mineral system whose physics
/// yields mass forms its deposit (one per system and host); there is no per-epoch count cap
/// (D-02 pure emergence, D-04 no caps). Ice-shell crusts run no silicate mineral systems.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MineralConfig {
    pub oxygen_pa: f64,
    /// Generative petroleum potential per square metre of kitchen (kg/m^2).
    pub organic_potential_kg_m2: f64,
    /// Areal extent of one source-rock kitchen (m^2).
    pub kitchen_area_m2: f64,
}

/// Registered fantasy/extension channel coupled through material laws (D-09, D-11).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionConfig {
    pub field_id: FieldId,
    pub channel: ExtensionChannelSpec,
}

/// Every numerical and physical parameter the coupled engine reads.
#[derive(Clone, Debug)]
pub struct CoupledParams {
    pub recipe: RunRecipe,
    pub thermal: ThermalParams,
    pub shell: ShellParams,
    pub plumes: PlumeParams,
    pub sheet: SheetParams,
    pub boundary: BoundaryParams,
    pub trench: TrenchParams,
    /// Column params shared by the thin sheet (no couplings) and surface isostasy (couplings).
    pub column: ColumnParams,
    pub crust: CrustInit,
    pub materials: CrustMaterials,
    pub climate: ClimateConfig,
    pub carbon: Option<CarbonConfig>,
    pub hydrology: HydrologyConfig,
    pub finisher: FinisherTemplate,
    pub landforms: LandformConfig,
    pub minerals: MineralConfig,
    pub extension: Option<ExtensionConfig>,
    pub live_grid_n: u32,
}

impl CoupledParams {
    pub fn seed(&self) -> u64 {
        self.recipe.seed
    }

    pub fn face_res(&self) -> u32 {
        self.recipe.face_res
    }

    pub fn dt_s(&self) -> f64 {
        self.recipe.dt_myr * MYR_S
    }

    pub fn deep_time_epochs(&self) -> u64 {
        self.recipe.deep_time_epochs()
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        self.recipe.validate()?;
        self.thermal.validate()?;
        self.shell.validate()?;
        self.plumes.validate()?;
        self.sheet.validate()?;
        self.boundary.validate()?;
        self.trench.validate()?;
        self.column.validate()?;
        self.climate.ebm.validate()?;
        self.hydrology.densities.validate()?;
        self.hydrology.routing.validate()?;
        self.hydrology.stream_power.validate()?;
        self.finisher.stream_power.validate()?;
        self.landforms.impact_target.validate()?;
        self.landforms.sand.validate()?;
        self.landforms.reef.validate()?;
        if let Some(c) = &self.carbon {
            c.reservoir.validate()?;
            if c.zonal_bands < 4 || !(0.0..=1.0).contains(&c.ridge_fraction) {
                return Err(DeepTimeError::invalid_config(
                    "carbon config needs >= 4 zonal bands and ridge_fraction in [0, 1]",
                ));
            }
            if !(c.reference_spreading_per_myr.is_finite() && c.reference_spreading_per_myr > 0.0) {
                return Err(DeepTimeError::invalid_config(
                    "carbon config needs a finite positive reference_spreading_per_myr",
                ));
            }
        }
        let positive = [
            (
                "surface_pressure_pa",
                self.climate.surface_pressure_pa,
                true,
            ),
            ("co2_ppm", self.climate.co2_ppm, true),
            (
                "initial_surface_temp_k",
                self.climate.initial_surface_temp_k,
                false,
            ),
            ("semi_major_axis_m", self.climate.semi_major_axis_m, false),
            (
                "ice_yield_stress_pa",
                self.hydrology.ice_yield_stress_pa,
                false,
            ),
            ("surface_water_kg", self.hydrology.surface_water_kg, true),
            (
                "impact_rate_per_m2_myr",
                self.landforms.impact_rate_per_m2_myr,
                true,
            ),
        ];
        for (name, v, zero_ok) in positive {
            if !v.is_finite() || v < 0.0 || (!zero_ok && v == 0.0) {
                return Err(DeepTimeError::invalid_config(format!(
                    "CoupledParams.{name} invalid: {v}"
                )));
            }
        }
        if self.climate.ebm_years_per_epoch == 0 {
            return Err(DeepTimeError::invalid_config(
                "climate.ebm_years_per_epoch must be >= 1",
            ));
        }
        if !matches!(self.live_grid_n, 16 | 32) {
            return Err(DeepTimeError::invalid_config(
                "live_grid_n must be 16 or 32",
            ));
        }
        let d = self.landforms.impactor_diameter_m;
        if !(d[0] > 0.0 && d[1] >= d[0] && d[1].is_finite()) {
            return Err(DeepTimeError::invalid_config(
                "impactor_diameter_m must be an ordered positive range",
            ));
        }
        Ok(())
    }
}

/// Serializable run recipe: everything needed to rebuild `CoupledParams` bit-identically on
/// resume or fork. The recipe digest is part of the `RunId`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunRecipe {
    pub preset: PresetKind,
    pub seed: u64,
    pub face_res: u32,
    pub duration_myr: f64,
    pub dt_myr: f64,
    /// Number of kyr finisher steps (`0` skips nothing silently: the era list decides).
    pub finisher_steps: u32,
    pub finisher_step_yr: f64,
    pub milestone_every_epochs: u64,
    pub eras: Vec<SimEra>,
    /// Multiplier on the solar constant schedule (fork experiments).
    pub solar_constant_scale: f64,
    /// Optional explicit CO2 reset applied at the fork epoch (ppm).
    pub co2_override_ppm: Option<f64>,
    /// Lineage of a forked run: (parent run id hex, parent epoch, parent checkpoint hash hex).
    pub fork_parent: Option<(String, u64, String)>,
    /// Physical `PlanetSpec` and `PlanetBodyParams` overrides in SI units, keyed by
    /// [`super::overrides::SPEC_OVERRIDE_KEYS`] and applied by [`RunRecipe::build`] on top of the
    /// preset (see [`super::overrides`]). Carried by every checkpoint, so an overridden planet
    /// resumes and forks as itself. Omitted from the serialized recipe when `None`, so the recipe
    /// JSON, and with it the run id of every run without overrides, is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_overrides: Option<BTreeMap<String, f64>>,
}

impl RunRecipe {
    /// Fast development recipe: small finisher, 5 Myr epochs, all three eras.
    pub fn new(preset: PresetKind, seed: u64, face_res: u32, duration_myr: f64) -> Self {
        Self {
            preset,
            seed,
            face_res,
            duration_myr,
            dt_myr: 5.0,
            finisher_steps: 3,
            finisher_step_yr: 20_000.0,
            milestone_every_epochs: 1,
            eras: vec![
                SimEra::DeepTime,
                SimEra::RecentFinisher,
                SimEra::LiveDynamics,
            ],
            solar_constant_scale: 1.0,
            co2_override_ppm: None,
            fork_parent: None,
            spec_overrides: None,
        }
    }

    /// Standard recipe: full 130-step (2.6 Myr at 20 kyr) recent finisher.
    pub fn standard(preset: PresetKind, seed: u64, face_res: u32, duration_myr: f64) -> Self {
        Self {
            finisher_steps: 130,
            milestone_every_epochs: 10,
            ..Self::new(preset, seed, face_res, duration_myr)
        }
    }

    pub fn deep_time_epochs(&self) -> u64 {
        (self.duration_myr / self.dt_myr).round() as u64
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !deeptime_kernel::mesh::KERNEL_FACE_RES.contains(&self.face_res) {
            return Err(DeepTimeError::invalid_config(format!(
                "face_res {} unsupported by the kernel mesh {:?}",
                self.face_res,
                deeptime_kernel::mesh::KERNEL_FACE_RES
            )));
        }
        if !(self.duration_myr.is_finite() && self.duration_myr > 0.0) {
            return Err(DeepTimeError::invalid_config("duration_myr must be > 0"));
        }
        if !(self.dt_myr.is_finite() && self.dt_myr > 0.0) {
            return Err(DeepTimeError::invalid_config("dt_myr must be > 0"));
        }
        let epochs = self.duration_myr / self.dt_myr;
        if (epochs - epochs.round()).abs() > 1e-9 || epochs.round() < 1.0 {
            return Err(DeepTimeError::invalid_config(
                "duration_myr must be a positive integer multiple of dt_myr",
            ));
        }
        if !(5_000.0..=20_000.0).contains(&self.finisher_step_yr) {
            return Err(DeepTimeError::invalid_config(
                "finisher_step_yr must lie in [5000, 20000]",
            ));
        }
        if self.milestone_every_epochs == 0 {
            return Err(DeepTimeError::invalid_config(
                "milestone_every_epochs must be >= 1",
            ));
        }
        if !(self.solar_constant_scale.is_finite() && self.solar_constant_scale > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "solar_constant_scale must be finite > 0",
            ));
        }
        if let Some(c) = self.co2_override_ppm
            && !(c.is_finite() && c > 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "co2_override_ppm must be finite > 0",
            ));
        }
        let allowed = [
            SimEra::DeepTime,
            SimEra::RecentFinisher,
            SimEra::LiveDynamics,
        ];
        if self.eras.first() != Some(&SimEra::DeepTime)
            || self.eras.iter().any(|e| !allowed.contains(e))
            || self.eras.windows(2).any(|w| {
                allowed.iter().position(|a| a == &w[0]) >= allowed.iter().position(|a| a == &w[1])
            })
        {
            return Err(DeepTimeError::invalid_config(
                "eras must start with DeepTime and be an ordered subset of \
                 [DeepTime, RecentFinisher, LiveDynamics]",
            ));
        }
        if self.eras.contains(&SimEra::RecentFinisher) && self.finisher_steps == 0 {
            return Err(DeepTimeError::invalid_config(
                "RecentFinisher era requested with finisher_steps = 0",
            ));
        }
        if let Some(o) = &self.spec_overrides {
            // An empty map would give the preset planet a second run identity.
            if o.is_empty() {
                return Err(DeepTimeError::invalid_config(
                    "spec_overrides must name at least one value (omit it for the preset planet)",
                ));
            }
            for (key, v) in o {
                if !super::overrides::SPEC_OVERRIDE_KEYS.contains(&key.as_str()) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "spec_overrides key '{key}' is not a spec or body value (expected one \
                         of {})",
                        super::overrides::SPEC_OVERRIDE_KEYS.join(", ")
                    )));
                }
                if !v.is_finite() {
                    return Err(DeepTimeError::invalid_config(format!(
                        "spec_overrides {key} = {v} must be finite"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Builds the full preset tuple for this recipe, with its spec overrides applied.
    pub fn build(&self) -> DeepTimeResult<PresetTuple> {
        Ok(self.build_with_report()?.0)
    }

    /// [`RunRecipe::build`] plus one record per applied spec override (empty without
    /// overrides), naming every derived slot it reached.
    pub fn build_with_report(
        &self,
    ) -> DeepTimeResult<(PresetTuple, Vec<super::overrides::AppliedSpecOverride>)> {
        self.validate()?;
        let mut tuple = match self.preset {
            PresetKind::Earthlike => build_earth(self, false)?,
            PresetKind::AetherFantasy => build_earth(self, true)?,
            PresetKind::Marslike => build_mars(self)?,
            PresetKind::Venuslike => build_venus(self)?,
            PresetKind::EuropaIce => build_europa(self)?,
        };
        let applied = match &self.spec_overrides {
            Some(o) => super::overrides::apply_spec_overrides(
                &mut tuple,
                o.iter().map(|(k, v)| (k.as_str(), *v)),
            )?,
            None => Vec::new(),
        };
        tuple.0.validate()?;
        tuple.4.validate()?;
        Ok((tuple, applied))
    }
}

/// `(PlanetSpec, PlanetBodyParams schedule (one per deep-time epoch boundary), MaterialCatalog,
/// FieldCatalog, CoupledParams)`.
pub type PresetTuple = (
    PlanetSpec,
    Vec<PlanetBodyParams>,
    MaterialCatalog,
    FieldCatalog,
    CoupledParams,
);

pub fn earthlike(seed: u64, face_res: u32, duration_myr: f64) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(PresetKind::Earthlike, seed, face_res, duration_myr).build()
}

pub fn marslike(seed: u64, face_res: u32, duration_myr: f64) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(PresetKind::Marslike, seed, face_res, duration_myr).build()
}

pub fn venuslike(seed: u64, face_res: u32, duration_myr: f64) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(PresetKind::Venuslike, seed, face_res, duration_myr).build()
}

pub fn europa_ice(seed: u64, face_res: u32, duration_myr: f64) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(PresetKind::EuropaIce, seed, face_res, duration_myr).build()
}

pub fn aether_fantasy(seed: u64, face_res: u32, duration_myr: f64) -> DeepTimeResult<PresetTuple> {
    RunRecipe::new(PresetKind::AetherFantasy, seed, face_res, duration_myr).build()
}

// ---------------------------------------------------------------------------------------------
// Field catalog shared by all presets: the 25 core fields plus the V3 export registrations.
// ---------------------------------------------------------------------------------------------

/// V3 field registrations (ids 100..): winds, satellite RGB, ocean mask, provinces, boundaries,
/// plate identity and motion, the drainage graph, and per-cell structural history.
pub const V3_FIELDS: [(u32, &str, FieldDType, &str, &str); 17] = [
    (
        100,
        "climate.wind_east_m_s",
        FieldDType::F32,
        "m/s",
        "climate",
    ),
    (
        101,
        "climate.wind_north_m_s",
        FieldDType::F32,
        "m/s",
        "climate",
    ),
    (
        102,
        "climate.satellite_rgb",
        FieldDType::U32,
        "rgb8",
        "climate",
    ),
    (
        103,
        "hydrology.ocean_frac",
        FieldDType::F32,
        "1",
        "hydrology",
    ),
    (
        104,
        "structure.province_class",
        FieldDType::U16,
        "code",
        "structure",
    ),
    (
        105,
        "tectonics.boundary_class",
        FieldDType::U16,
        "code",
        "tectonics",
    ),
    (
        106,
        "tectonics.speed_m_s",
        FieldDType::F32,
        "m/s",
        "tectonics",
    ),
    (
        107,
        "hydrology.evaporite_m",
        FieldDType::F32,
        "m",
        "hydrology",
    ),
    (108, "interior.ice_shell_m", FieldDType::F32, "m", "column"),
    (
        109,
        "tectonics.plate_id",
        FieldDType::U16,
        "label",
        "tectonics",
    ),
    (
        110,
        "tectonics.velocity_east_m_s",
        FieldDType::F32,
        "m/s",
        "tectonics",
    ),
    (
        111,
        "tectonics.velocity_north_m_s",
        FieldDType::F32,
        "m/s",
        "tectonics",
    ),
    (
        112,
        "hydrology.downstream_cell",
        FieldDType::F64,
        "cell_index",
        "hydrology",
    ),
    (
        113,
        "structure.fold_amplitude_m",
        FieldDType::F32,
        "m",
        "structure",
    ),
    (
        114,
        "structure.fault_throw_m",
        FieldDType::F32,
        "m",
        "structure",
    ),
    (
        115,
        "structure.deformation_events",
        FieldDType::F32,
        "1",
        "structure",
    ),
    (
        116,
        "climate.land_cover_class",
        FieldDType::U16,
        "code",
        "climate",
    ),
];

fn v3_field_catalog(extension: Option<&ExtensionConfig>) -> DeepTimeResult<FieldCatalog> {
    let mut fc = FieldCatalog::core_default();
    for (id, name, dtype, unit, owner) in V3_FIELDS {
        // Codes, labels, packed colours and cell indices compare exactly, never by difference.
        let categorical =
            matches!(dtype, FieldDType::U16 | FieldDType::U32) || unit == "cell_index";
        fc.register(FieldDesc {
            id: FieldId(id),
            name: name.to_string(),
            dtype,
            si_unit: unit.to_string(),
            frame: FrameClass::Derived,
            advection: AdvectionRule::None,
            split_merge: SplitMergeRule::NotApplicable,
            diff: if categorical {
                DiffSemantics::CategoricalExact
            } else {
                DiffSemantics::ContinuousSubtract
            },
            owner_stage: owner.to_string(),
        })?;
    }
    if let Some(ext) = extension {
        fc.register(FieldDesc {
            id: ext.field_id,
            name: ext.channel.field_name.clone(),
            dtype: FieldDType::F32,
            si_unit: "1".to_string(),
            frame: FrameClass::GeoField,
            advection: AdvectionRule::None,
            split_merge: SplitMergeRule::NotApplicable,
            diff: DiffSemantics::ContinuousSubtract,
            owner_stage: "extension".to_string(),
        })?;
    }
    Ok(fc)
}

// ---------------------------------------------------------------------------------------------
// Shared building blocks.
// ---------------------------------------------------------------------------------------------

fn body_schedule(
    recipe: &RunRecipe,
    base: &PlanetBodyParams,
    track_faint_sun: bool,
) -> DeepTimeResult<Vec<PlanetBodyParams>> {
    let n = recipe.deep_time_epochs();
    let mut out = Vec::with_capacity(n as usize + 1);
    for k in 0..=n {
        let mut b = base.clone();
        let t_s = k as f64 * recipe.dt_myr * MYR_S;
        b.sim_time_s = t_s;
        // The run ends at the present; epoch k sits `duration - k dt` Myr before present.
        let before_present_yr = (recipe.duration_myr - k as f64 * recipe.dt_myr) * 1.0e6;
        let scale = if track_faint_sun {
            gough_luminosity(
                SOLAR_LUMINOSITY_W,
                SOLAR_AGE_YR - before_present_yr,
                SOLAR_AGE_YR,
            )? / SOLAR_LUMINOSITY_W
        } else {
            1.0
        };
        b.solar_constant_w_m2 = base.solar_constant_w_m2 * scale * recipe.solar_constant_scale;
        out.push(b);
    }
    Ok(out)
}

/// Kinematic spreading rate (fraction of the planet's area per Myr) at which ridge degassing
/// equals its share of the reference degassing: present Earth's new ocean floor, about
/// 3 km^2/yr over 5.1e8 km^2. The lid starts as a mature plate network that spreads at
/// Earth-like rates, so the reference is Earth's own rate.
const EARTH_REFERENCE_SPREADING_PER_MYR: f64 = 0.006;

/// Macro-era (epoch-averaged, coarse-grid) stream power. Erodibility balances continental
/// denudation against arc magmatism plus accretionary-wedge growth over hundreds of Myr
/// (about `3e17` m^3 per 250 Myr each), so continents keep their freeboard; the finisher keeps
/// the kyr-scale [`earth_stream_power`].
fn earth_macro_stream_power() -> StreamPowerParams {
    StreamPowerParams {
        erodibility: 1.5e-7,
        ..earth_stream_power()
    }
}

fn earth_stream_power() -> StreamPowerParams {
    StreamPowerParams {
        erodibility: 5.0e-7,
        area_exponent_m: 0.4,
        slope_exponent_n: 1.0,
        deposition_g: 0.0,
        hillslope_kappa_m2_yr: 0.0036,
        critical_slope: 0.6,
        convergence_tol_m: 0.5,
        max_substeps: 1024,
    }
}

fn routing() -> RoutingParams {
    RoutingParams {
        playa_max_depth_m: 30.0,
        playa_max_area_m2: 2.0e9,
        evaporite_density_kg_m3: 2_160.0,
        evaporite_porosity: 0.45,
    }
}

fn waterfall_law() -> RetreatLaw {
    RetreatLaw::WeakSubcap {
        v0_m_yr: 1.0,
        p0_w_m: 3.8e6,
        beta: 1.0,
        sigma0_pa: 1.0,
        sigma_weak_pa: 1.0,
        gamma: 1.0,
    }
}

fn glacier(gravity: f64) -> GlacierParams {
    GlacierParams {
        gravity_m_s2: gravity,
        ..GlacierParams::default()
    }
}

fn megaflood() -> MegafloodParams {
    MegafloodParams::default()
}

fn milankovitch(mean_anomaly_k: f64, far_field_ice_per_k_kg: f64) -> PrescribedMilankovitch {
    PrescribedMilankovitch {
        mean_anomaly_k,
        cycles: vec![
            OrbitalCycle {
                period_yr: 1.0e5,
                amplitude_k: 3.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 4.1e4,
                amplitude_k: 1.5,
                phase_rad: 0.0,
            },
            OrbitalCycle {
                period_yr: 2.3e4,
                amplitude_k: 0.8,
                phase_rad: 0.0,
            },
        ],
        precipitation_per_k: 0.03,
        far_field_ice_per_k_kg,
    }
}

fn fast_ebm() -> EbmParams {
    let mut p = EbmParams::earthlike();
    // Two implicit sub-steps per month keep the per-epoch backbone cheap at dev resolutions.
    p.steps_per_month = 2;
    p
}

fn earth_landforms(target: ImpactTarget, rate: f64, kappa: f64) -> LandformConfig {
    LandformConfig {
        impact_target: target,
        impact_rate_per_m2_myr: rate,
        impactor_diameter_m: [500.0, 8_000.0],
        crater_kappa_m2_yr: kappa,
        plate_elastic_thickness_m: 30.0e3,
        plate_youngs_pa: 70.0e9,
        plate_poisson: 0.25,
        plate_restoring_delta_rho: 2270.0,
        sand: SandParams::earth(),
        reef: ReefParams::tropical(),
        max_new_per_kind_per_epoch: 3,
    }
}

fn silicate_column(spec: &PlanetSpec, surface_temp_k: f64) -> DeepTimeResult<ColumnParams> {
    ColumnParams::silicate_from_spec(spec, surface_temp_k)
}

fn carbon_earth() -> CarbonConfig {
    CarbonConfig {
        reservoir: CarbonReservoir::earthlike(),
        law: WeatheringLaw::earthlike(),
        zonal: ZonalEbmParams::earthlike(),
        step: CarbonStepConfig::default(),
        zonal_bands: 24,
        reference_degassing_mol_yr: 6.65e12,
        reference_spreading_per_myr: EARTH_REFERENCE_SPREADING_PER_MYR,
        ridge_fraction: 0.8,
        lip_co2_mol_m3: 330.0,
        cation_mol_m3: 2_700.0,
    }
}

// ---------------------------------------------------------------------------------------------
// Earth and Aether.
// ---------------------------------------------------------------------------------------------

fn build_earth(recipe: &RunRecipe, aether: bool) -> DeepTimeResult<PresetTuple> {
    let mut spec = PlanetSpec::earthlike();
    let extension = if aether {
        spec.preset_name = "aether_fantasy".into();
        let channel = ExtensionChannelSpec {
            field_name: AETHER_CHANNEL.into(),
            wavelength_m: 3.0e6,
            amplitude: 1.0,
            density_offset_kg_m3: -120.0,
            heat_flux_w_m2: 0.04,
            erodibility_mult: 1.3,
            albedo_offset: 0.01,
        };
        spec.extension_channels.push(channel.clone());
        Some(ExtensionConfig {
            field_id: FIELD_AETHER_FLUX,
            channel,
        })
    } else {
        None
    };
    let body0 = PlanetBodyParams::earth_present(&spec);
    let bodies = body_schedule(recipe, &body0, true)?;
    let mut materials = MaterialCatalog::earthlike_default()?;
    if let Some(ext) = &extension {
        let coupling = MaterialLawCoupling {
            channel_field: ext.channel.field_name.clone(),
            density_offset_kg_m3: ext.channel.density_offset_kg_m3,
            heat_flux_w_m2: ext.channel.heat_flux_w_m2,
            erodibility_mult: ext.channel.erodibility_mult,
            albedo_offset: ext.channel.albedo_offset,
            critical_slope_offset: 0.05,
            weathering_mult: 1.1,
        };
        materials = MaterialCatalog::from_validated(
            "aether_fantasy".into(),
            materials.materials.clone(),
            vec![coupling],
        )?;
    }
    let fields = v3_field_catalog(extension.as_ref())?;
    let surface_pressure = 101_325.0;
    let params = CoupledParams {
        recipe: recipe.clone(),
        thermal: ThermalParams::earth_calibrated(),
        shell: ShellParams::from_spec(&spec)?,
        plumes: PlumeParams::earth_like(),
        sheet: SheetParams::earth_like(spec.yield_stress_pa),
        boundary: BoundaryParams::default(),
        trench: TrenchParams::default(),
        column: silicate_column(&spec, 288.0)?,
        crust: CrustInit {
            scheme: CrustScheme::SilicatePenrose,
            continental_felsic_m: 20_000.0,
            continental_mafic_m: 8_000.0,
            continental_sediment_m: 1_500.0,
            oceanic_mafic_m: 7_000.0,
            oceanic_sediment_m: 300.0,
            continent_caps: 5,
            continental_age_myr: 600.0,
            oceanic_age_myr: [10.0, 150.0],
            continental_threshold_m: 5_000.0,
            plate_spacing_rad: default_plate_spacing_rad(),
        },
        materials: CrustMaterials::silicate(),
        climate: ClimateConfig {
            scheme: ClimateScheme::TwoTierEbm,
            surface_pressure_pa: surface_pressure,
            co2_ppm: spec.initial_co2_pa / surface_pressure * 1.0e6,
            initial_surface_temp_k: 288.0,
            ebm: fast_ebm(),
            sweep: SweepParams::earthlike(),
            circulation: CirculationParams::earthlike(),
            ebm_years_per_epoch: 1,
            deep_ocean_heat_capacity_j_k: 2.0e24,
            initial_land_albedo: 0.2,
            semi_major_axis_m: 1.495_978_707e11,
            bio_cover: 1.0,
        },
        carbon: Some(carbon_earth()),
        hydrology: HydrologyConfig {
            surface_water_kg: spec.ocean_water_mass_kg,
            densities: WaterDensities::new(1028.0, 917.0, spec.mantle_density_kg_m3)?,
            routing: routing(),
            stream_power: earth_macro_stream_power(),
            solute_kg_m3: 0.05,
            datum: ElevationDatum::SeaLevel,
            ice_yield_stress_pa: 1.0e5,
            knickpoint_spawn_drop_m: 10.0,
            knickpoint_law: waterfall_law(),
            knickpoint_env: KnickpointEnv {
                water_density_kg_m3: 1000.0,
                gravity_m_s2: spec.gravity_m_s2,
            },
        },
        finisher: FinisherTemplate {
            glacier: glacier(spec.gravity_m_s2),
            stream_power: earth_stream_power(),
            megaflood: megaflood(),
            forcing: milankovitch(-2.5, 1.7e17),
            fjord_min_erosion_m: 10.0,
            waterfall_law: waterfall_law(),
        },
        landforms: earth_landforms(ImpactTarget::earth(), 2.0e-15, 0.01),
        minerals: MineralConfig {
            oxygen_pa: spec.initial_o2_pa,
            organic_potential_kg_m2: 40.0,
            kitchen_area_m2: 1.0e9,
        },
        extension,
        live_grid_n: 16,
    };
    Ok((spec, bodies, materials, fields, params))
}

// ---------------------------------------------------------------------------------------------
// Mars: stagnant lid, low gravity, thin cold CO2 atmosphere, tall 1/g shields.
// ---------------------------------------------------------------------------------------------

fn build_mars(recipe: &RunRecipe) -> DeepTimeResult<PresetTuple> {
    let mut spec = PlanetSpec::earthlike();
    spec.preset_name = "marslike".into();
    spec.radius_m = 3_389_500.0;
    spec.gravity_m_s2 = 3.72;
    spec.core_radius_frac = 0.5;
    spec.inner_core_radius_frac = 0.0;
    spec.initial_mantle_temp_k = 1_700.0;
    spec.yield_stress_pa = 180.0e6;
    spec.initial_felsic_fraction = 0.0;
    spec.ocean_water_mass_kg = 0.0;
    spec.initial_co2_pa = 0.95 * 610.0;
    spec.initial_o2_pa = 0.0013 * 610.0;
    let mut thermal = ThermalParams::earth_calibrated();
    thermal.core_density_kg_m3 = 7_000.0;
    thermal.core_liquidus_cmb_k = Some(2_300.0);
    let mut body = PlanetBodyParams::earth_present(&spec);
    body.rotation_period_s = 88_642.663;
    body.orbital_period_s = 686.98 * 86_400.0;
    body.obliquity_rad = 25.19_f64.to_radians();
    body.eccentricity = 0.0934;
    body.solar_constant_w_m2 = 586.2;
    body.lunar_tidal_heat_w = 0.0;
    body.volatile_water_mass_kg = 0.0;
    let bodies = body_schedule(recipe, &body, true)?;
    let materials = MaterialCatalog::earthlike_default()?;
    let fields = v3_field_catalog(None)?;
    let surface_pressure = 610.0;
    let mut stream = earth_stream_power();
    stream.erodibility = 2.0e-7;
    let params = CoupledParams {
        recipe: recipe.clone(),
        thermal,
        shell: ShellParams::from_spec(&spec)?,
        plumes: PlumeParams::earth_like(),
        sheet: SheetParams::earth_like(spec.yield_stress_pa),
        boundary: BoundaryParams::default(),
        trench: TrenchParams::default(),
        column: silicate_column(&spec, 210.0)?,
        crust: CrustInit {
            scheme: CrustScheme::SilicatePenrose,
            continental_felsic_m: 0.0,
            continental_mafic_m: 0.0,
            continental_sediment_m: 0.0,
            oceanic_mafic_m: 50_000.0,
            oceanic_sediment_m: 500.0,
            continent_caps: 0,
            continental_age_myr: 0.0,
            oceanic_age_myr: [3_000.0, 4_000.0],
            continental_threshold_m: 5_000.0,
            plate_spacing_rad: default_plate_spacing_rad(),
        },
        materials: CrustMaterials::silicate(),
        climate: ClimateConfig {
            scheme: ClimateScheme::GrayRadiative {
                bond_albedo: 0.25,
                optical_depth: 0.12,
            },
            surface_pressure_pa: surface_pressure,
            co2_ppm: 0.95e6,
            initial_surface_temp_k: 210.0,
            ebm: fast_ebm(),
            sweep: SweepParams::earthlike(),
            circulation: CirculationParams::earthlike(),
            ebm_years_per_epoch: 1,
            deep_ocean_heat_capacity_j_k: 1.0e24,
            initial_land_albedo: 0.25,
            semi_major_axis_m: 2.279_39e11,
            bio_cover: 0.0,
        },
        carbon: None,
        hydrology: HydrologyConfig {
            surface_water_kg: 0.0,
            densities: WaterDensities::new(1028.0, 917.0, spec.mantle_density_kg_m3)?,
            routing: routing(),
            stream_power: stream,
            solute_kg_m3: 0.2,
            datum: ElevationDatum::MeanSurface,
            ice_yield_stress_pa: 1.0e5,
            knickpoint_spawn_drop_m: 10.0,
            knickpoint_law: waterfall_law(),
            knickpoint_env: KnickpointEnv {
                water_density_kg_m3: 1000.0,
                gravity_m_s2: spec.gravity_m_s2,
            },
        },
        finisher: FinisherTemplate {
            glacier: glacier(spec.gravity_m_s2),
            stream_power: stream,
            megaflood: megaflood(),
            forcing: milankovitch(0.0, 0.0),
            fjord_min_erosion_m: 10.0,
            waterfall_law: waterfall_law(),
        },
        landforms: earth_landforms(ImpactTarget::mars(), 2.0e-14, 0.001),
        minerals: MineralConfig {
            oxygen_pa: spec.initial_o2_pa,
            organic_potential_kg_m2: 0.0,
            kitchen_area_m2: 1.0e9,
        },
        extension: None,
        live_grid_n: 16,
    };
    Ok((spec, bodies, materials, fields, params))
}

// ---------------------------------------------------------------------------------------------
// Venus: episodic lid, slow retrograde spin (global Hadley cell), 92 bar CO2 greenhouse.
// ---------------------------------------------------------------------------------------------

fn build_venus(recipe: &RunRecipe) -> DeepTimeResult<PresetTuple> {
    let mut spec = PlanetSpec::earthlike();
    spec.preset_name = "venuslike".into();
    spec.radius_m = 6_051_800.0;
    spec.gravity_m_s2 = 8.87;
    spec.core_radius_frac = 0.52;
    spec.inner_core_radius_frac = 0.0;
    spec.initial_mantle_temp_k = 1_700.0;
    spec.yield_stress_pa = 65.0e6;
    spec.initial_felsic_fraction = 0.08;
    spec.ocean_water_mass_kg = 0.0;
    spec.initial_co2_pa = 0.965 * 9.2e6;
    spec.initial_o2_pa = 0.0;
    let mut thermal = ThermalParams::earth_calibrated();
    thermal.core_liquidus_cmb_k = Some(3_500.0);
    let mut body = PlanetBodyParams::earth_present(&spec);
    // Sidereal day 243.02 d retrograde: retrograde spin is encoded as obliquity > 90 degrees.
    body.rotation_period_s = 243.02 * 86_400.0;
    body.orbital_period_s = 224.701 * 86_400.0;
    body.obliquity_rad = 177.36_f64.to_radians();
    body.eccentricity = 0.0068;
    body.solar_constant_w_m2 = 2_601.3;
    body.lunar_tidal_heat_w = 0.0;
    body.volatile_water_mass_kg = 0.0;
    let bodies = body_schedule(recipe, &body, true)?;
    let materials = MaterialCatalog::earthlike_default()?;
    let fields = v3_field_catalog(None)?;
    let surface_pressure = 9.2e6;
    let mut stream = earth_stream_power();
    stream.erodibility = 1.0e-8;
    let params = CoupledParams {
        recipe: recipe.clone(),
        thermal,
        shell: ShellParams::from_spec(&spec)?,
        plumes: PlumeParams::earth_like(),
        sheet: SheetParams::earth_like(spec.yield_stress_pa),
        boundary: BoundaryParams::default(),
        trench: TrenchParams::default(),
        column: silicate_column(&spec, 737.0)?,
        crust: CrustInit {
            scheme: CrustScheme::SilicatePenrose,
            continental_felsic_m: 25_000.0,
            continental_mafic_m: 10_000.0,
            continental_sediment_m: 0.0,
            oceanic_mafic_m: 30_000.0,
            oceanic_sediment_m: 0.0,
            continent_caps: 3,
            continental_age_myr: 700.0,
            oceanic_age_myr: [100.0, 700.0],
            continental_threshold_m: 5_000.0,
            plate_spacing_rad: default_plate_spacing_rad(),
        },
        materials: CrustMaterials::silicate(),
        climate: ClimateConfig {
            scheme: ClimateScheme::GrayRadiative {
                bond_albedo: 0.76,
                optical_depth: 142.0,
            },
            surface_pressure_pa: surface_pressure,
            co2_ppm: 0.965e6,
            initial_surface_temp_k: 737.0,
            ebm: fast_ebm(),
            sweep: SweepParams::earthlike(),
            circulation: CirculationParams::earthlike(),
            ebm_years_per_epoch: 1,
            deep_ocean_heat_capacity_j_k: 1.0e24,
            initial_land_albedo: 0.15,
            semi_major_axis_m: 1.082_08e11,
            bio_cover: 0.0,
        },
        carbon: None,
        hydrology: HydrologyConfig {
            surface_water_kg: 0.0,
            densities: WaterDensities::new(1028.0, 917.0, spec.mantle_density_kg_m3)?,
            routing: routing(),
            stream_power: stream,
            solute_kg_m3: 0.0,
            datum: ElevationDatum::MeanSurface,
            ice_yield_stress_pa: 1.0e5,
            knickpoint_spawn_drop_m: 10.0,
            knickpoint_law: waterfall_law(),
            knickpoint_env: KnickpointEnv {
                water_density_kg_m3: 1000.0,
                gravity_m_s2: spec.gravity_m_s2,
            },
        },
        finisher: FinisherTemplate {
            glacier: glacier(spec.gravity_m_s2),
            stream_power: stream,
            megaflood: megaflood(),
            forcing: milankovitch(0.0, 0.0),
            fjord_min_erosion_m: 10.0,
            waterfall_law: waterfall_law(),
        },
        landforms: earth_landforms(ImpactTarget::venus(), 2.0e-15, 1.0e-5),
        minerals: MineralConfig {
            oxygen_pa: 0.0,
            organic_potential_kg_m2: 0.0,
            kitchen_area_m2: 1.0e9,
        },
        extension: None,
        live_grid_n: 16,
    };
    Ok((spec, bodies, materials, fields, params))
}

// ---------------------------------------------------------------------------------------------
// Europa: non-silicate ice shell over a subsurface ocean, tidally heated.
// ---------------------------------------------------------------------------------------------

/// The custom non-silicate catalog: every crust, regolith, evaporite, and cryovolcanic material
/// is ice or brine. Silicate exists only as the deep `silicate_core`.
pub fn europa_catalog() -> DeepTimeResult<MaterialCatalog> {
    let def = |key: &str, family: &str, rho: f32, erod: f32, diff: f32, comp: f32| MaterialDef {
        key: key.to_string(),
        family: family.to_string(),
        density_kg_m3: rho,
        erodibility: erod,
        diffusivity: diff,
        competence: comp,
        weathers_to: None,
        metamorphic_path: Vec::new(),
        tags: vec!["non_silicate".to_string()],
    };
    let mut regolith = def(
        "deeptime:ice_regolith",
        "ice_regolith",
        700.0,
        0.8,
        0.6,
        0.3,
    );
    regolith.tags.push("sediment".into());
    let mut ice = def("deeptime:water_ice", "ice", 917.0, 0.3, 0.2, 1.0);
    ice.weathers_to = Some("deeptime:ice_regolith".into());
    let materials = vec![
        ice,
        def("deeptime:brine_slush", "ice", 1_050.0, 0.6, 0.4, 0.2),
        regolith,
        def(
            "deeptime:salt_hydrate",
            "ice_evaporite",
            1_600.0,
            0.5,
            0.3,
            0.6,
        ),
        def(
            "deeptime:impact_ice_breccia",
            "ice_impactite",
            900.0,
            0.5,
            0.4,
            0.5,
        ),
        def(
            "deeptime:silicate_core",
            "silicate",
            3_300.0,
            0.05,
            0.05,
            4.0,
        ),
    ];
    MaterialCatalog::from_validated("europa_ice".into(), materials, Vec::new())
}

fn build_europa(recipe: &RunRecipe) -> DeepTimeResult<PresetTuple> {
    let mut spec = PlanetSpec::ice_world_non_silicate();
    // The ice convective layer is the "mantle" of the thermal model; the silicate interior is
    // represented by the core.
    spec.inner_core_radius_frac = 0.0;
    spec.initial_mantle_temp_k = 260.0;
    // Ice carries no radiogenic heat: tidal dissipation drives the shell.
    spec.radiogenic_heat_scale = 0.0;
    let mut thermal = ThermalParams::earth_calibrated();
    thermal.mantle_compression_factor = 1.0;
    thermal.core_density_kg_m3 = 3_300.0;
    thermal.mantle_heat_capacity_j_kg_k = 2_100.0;
    thermal.core_heat_capacity_j_kg_k = 1_000.0;
    thermal.thermal_expansion_per_k = 1.5e-4;
    thermal.upper_conductivity_w_m_k = 2.3;
    thermal.lower_conductivity_w_m_k = 2.3;
    thermal.activation_energy_j_mol = 6.0e4;
    thermal.ref_viscosity_pa_s = 1.0e14;
    thermal.ref_temperature_k = 260.0;
    thermal.initial_cmb_jump_k = 50.0;
    thermal.core_liquidus_cmb_k = Some(1_800.0);
    thermal.tidal_mantle_fraction = 1.0;
    let mut body = PlanetBodyParams::earth_present(&spec);
    body.rotation_period_s = 3.551_181 * 86_400.0;
    body.orbital_period_s = 4_332.59 * 86_400.0;
    body.obliquity_rad = 0.1_f64.to_radians();
    body.eccentricity = 0.0489;
    body.solar_constant_w_m2 = 50.5;
    body.lunar_tidal_heat_w = 1.0e12;
    body.volatile_water_mass_kg = spec.ocean_water_mass_kg;
    let bodies = body_schedule(recipe, &body, true)?;
    let materials = europa_catalog()?;
    let fields = v3_field_catalog(None)?;
    // No surface ocean loads the dynamic topography of an ice shell (the ocean is subsurface).
    let dry = PlanetSpec {
        ocean_water_mass_kg: 0.0,
        ..spec.clone()
    };
    let mut shell = ShellParams::from_spec(&dry)?;
    shell.thermal_expansion_per_k = 1.5e-4;
    shell.mantle_heat_capacity_j_kg_k = 2_100.0;
    shell.shell_depth_m = 100.0e3;
    let ice_law = FlowLaw {
        a_mpa_n_s: 2.4e-6,
        n: 3.0,
        q_j_mol: 6.0e4,
    };
    let column = ColumnParams {
        gravity_m_s2: spec.gravity_m_s2,
        planet_radius_m: spec.radius_m,
        core_radius_frac: spec.core_radius_frac,
        inner_core_radius_frac: spec.inner_core_radius_frac,
        mantle_density_kg_m3: 1_000.0,
        felsic_density_kg_m3: 917.0,
        mafic_density_kg_m3: 930.0,
        sediment_density_kg_m3: 700.0,
        ice_density_kg_m3: 917.0,
        water_density_kg_m3: 1_000.0 - 1.0e-3,
        thermal_expansion_per_k: 1.5e-4,
        thermal_diffusivity_m2_s: 1.2e-6,
        thermal_conductivity_w_m_k: 2.3,
        surface_temp_k: 100.0,
        mantle_potential_temp_k: 260.0,
        thermal_saturation_age_myr: 120.0,
        felsic_heat_production_w_m3: 0.0,
        youngs_modulus_pa: 9.0e9,
        poisson_ratio: 0.33,
        brittle_coefficient: 0.6,
        reference_strain_rate_s: 1.0e-15,
        competence_threshold_pa: 1.0e5,
        compensation_depth_m: 600_000.0,
        sediment_flow_law: ice_law,
        felsic_flow_law: ice_law,
        mafic_flow_law: ice_law,
        mantle_flow_law: ice_law,
    };
    let mut stream = earth_stream_power();
    stream.erodibility = 1.0e-9;
    let params = CoupledParams {
        recipe: recipe.clone(),
        thermal,
        shell,
        plumes: PlumeParams::earth_like(),
        sheet: SheetParams::earth_like(spec.yield_stress_pa),
        boundary: BoundaryParams::default(),
        trench: TrenchParams::default(),
        column,
        crust: CrustInit {
            scheme: CrustScheme::IceShell,
            continental_felsic_m: 0.0,
            continental_mafic_m: 0.0,
            continental_sediment_m: 0.0,
            oceanic_mafic_m: 20_000.0,
            oceanic_sediment_m: 50.0,
            continent_caps: 0,
            continental_age_myr: 0.0,
            oceanic_age_myr: [40.0, 90.0],
            continental_threshold_m: 5_000.0,
            plate_spacing_rad: default_plate_spacing_rad(),
        },
        materials: CrustMaterials::icy(),
        climate: ClimateConfig {
            scheme: ClimateScheme::GrayRadiative {
                bond_albedo: 0.67,
                optical_depth: 0.0,
            },
            surface_pressure_pa: 0.0,
            co2_ppm: 0.0,
            initial_surface_temp_k: 100.0,
            ebm: fast_ebm(),
            sweep: SweepParams::earthlike(),
            circulation: CirculationParams::earthlike(),
            ebm_years_per_epoch: 1,
            deep_ocean_heat_capacity_j_k: 1.0e24,
            initial_land_albedo: 0.67,
            semi_major_axis_m: 7.785e11,
            bio_cover: 0.0,
        },
        carbon: None,
        hydrology: HydrologyConfig {
            surface_water_kg: 0.0,
            densities: WaterDensities::new(1000.0, 917.0, 1_050.0)?,
            routing: routing(),
            stream_power: stream,
            solute_kg_m3: 0.0,
            datum: ElevationDatum::MeanSurface,
            ice_yield_stress_pa: 1.0e5,
            knickpoint_spawn_drop_m: 10.0,
            knickpoint_law: waterfall_law(),
            knickpoint_env: KnickpointEnv {
                water_density_kg_m3: 1000.0,
                gravity_m_s2: spec.gravity_m_s2,
            },
        },
        finisher: FinisherTemplate {
            glacier: glacier(spec.gravity_m_s2),
            stream_power: stream,
            megaflood: megaflood(),
            forcing: milankovitch(0.0, 0.0),
            fjord_min_erosion_m: 10.0,
            waterfall_law: waterfall_law(),
        },
        landforms: LandformConfig {
            impact_target: ImpactTarget::moon(),
            ..earth_landforms(ImpactTarget::moon(), 5.0e-15, 1.0e-4)
        },
        minerals: MineralConfig {
            oxygen_pa: 0.0,
            organic_potential_kg_m2: 0.0,
            kitchen_area_m2: 1.0e9,
        },
        extension: None,
        live_grid_n: 16,
    };
    let mut target = params.landforms.impact_target;
    target.gravity_m_s2 = spec.gravity_m_s2;
    target.density_kg_m3 = 917.0;
    let params = CoupledParams {
        landforms: LandformConfig {
            impact_target: target,
            ..params.landforms
        },
        ..params
    };
    Ok((spec, bodies, materials, fields, params))
}
