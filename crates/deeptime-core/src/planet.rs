// SPDX-License-Identifier: MPL-2.0
//! Engine-agnostic planetary specifications, data-driven rock/deposit catalogs, and coupled
//! fantasy fields. All physical quantities are in strict SI units.

use serde::{Deserialize, Serialize};

/// A user-defined or fantasy scalar field coupled directly into first-principles physics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FantasyFieldSpec {
    pub id: String,
    pub name: String,
    /// Buoyancy density offset per unit field value (kg/m^3). Negative = levitating / buoyant!
    pub density_offset_kg_m3: f32,
    /// Additional internal heat flux per unit field value (W/m^2).
    pub heat_flux_w_m2: f32,
    /// Multiplicative erodibility factor at field == 1.0 (e.g. 0.25 = ultra-hard crystalline spires).
    pub erodibility_mult: f32,
    /// Spatial wavelength on the sphere in km.
    pub wavelength_km: f32,
    /// Peak amplitude (0..1 typical).
    pub amplitude: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RockDef {
    pub id: String,
    pub family: String,
    pub density_kg_m3: f32,
    pub erodibility: f32,
    pub diffusivity: f32,
    #[serde(default)]
    pub weathers_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LithologyCatalog {
    pub rocks: Vec<RockDef>,
}

impl LithologyCatalog {
    /// Parses `data/earthlike/rocks.json` (embedded as default Earth-like catalog).
    pub fn earthlike_default() -> Self {
        let raw = include_str!("../../../data/earthlike/rocks.json");
        Self::from_json(raw).expect("embedded earthlike rocks.json must parse")
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct RawRock {
            id: String,
            family: String,
            density_kg_m3: f32,
            erodibility: f32,
            diffusivity: f32,
            #[serde(default)]
            weathers_to: Option<String>,
        }
        #[derive(Deserialize)]
        struct RawFile {
            rocks: Vec<RawRock>,
        }
        let parsed: RawFile = serde_json::from_str(text)?;
        Ok(Self {
            rocks: parsed
                .rocks
                .into_iter()
                .map(|r| RockDef {
                    id: r.id,
                    family: r.family,
                    density_kg_m3: r.density_kg_m3,
                    erodibility: r.erodibility,
                    diffusivity: r.diffusivity,
                    weathers_to: r.weathers_to,
                })
                .collect(),
        })
    }

    pub fn index_of(&self, id: &str) -> u16 {
        self.rocks.iter().position(|r| r.id == id).unwrap_or(0) as u16
    }

    pub fn get(&self, id: u16) -> &RockDef {
        &self.rocks[(id as usize).min(self.rocks.len().saturating_sub(1))]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanetSpec {
    pub preset: String,
    pub seed: u64,
    /// Cubed-sphere face resolution `N` (`6 * N^2` cells). Recommended: 24 (fast) to 64 (high-res).
    pub face_res: usize,
    /// Total geological simulation duration in Myr (e.g., 500.0 for Earth-like maturity).
    pub duration_myr: f64,
    /// Macro tectonic/surface step in Myr (default 2.0 Myr).
    pub dt_myr: f64,

    // Planetary geometry & gravity (true physical scale!)
    pub radius_m: f64,
    pub gravity_m_s2: f64,
    pub core_radius_frac: f64,

    // Orbit & rotation
    pub rotation_period_s: f64,
    pub orbital_period_s: f64,
    pub obliquity_deg: f64,
    pub eccentricity: f64,
    pub solar_constant_w_m2: f64,

    // Interior & rheology
    pub initial_mantle_temp_k: f64,
    pub radiogenic_heat_scale: f64,
    /// Lithosphere friction/yield scale in MPa (wet Earth ~45 MPa, dry Venus ~95 MPa, Mars ~160 MPa).
    pub yield_stress_mpa: f64,
    /// Target initial continental fraction (0.0 for ocean/stagnant basalt worlds, ~0.30 for Earth).
    pub initial_felsic_fraction: f64,
    /// Mantle reference density (kg/m^3).
    pub mantle_density_kg_m3: f64,
    /// Continental felsic crust reference density (kg/m^3).
    pub felsic_density_kg_m3: f64,
    /// Oceanic mafic crust reference density (kg/m^3).
    pub mafic_density_kg_m3: f64,

    // Atmosphere & volatiles
    pub surface_pressure_bar: f64,
    pub initial_co2_bar: f64,
    /// Global equivalent ocean layer depth in meters (Earth ~2,700 m global mean -> ~3.8 km ocean basins).
    pub water_inventory_m: f64,
    /// Surface atmospheric volatile liquid density (1000 kg/m^3 water, 450 kg/m^3 methane, etc.).
    pub ocean_density_kg_m3: f64,
    /// Relative impact bombardment flux (1.0 = Phanerozoic Earth, 15.0 = early Mars/cratered).
    pub impact_flux_scale: f64,

    /// Optional coupled fantasy fields (empty for realistic planets).
    #[serde(default)]
    pub fantasy_fields: Vec<FantasyFieldSpec>,
}

impl PlanetSpec {
    pub fn earthlike(seed: u64) -> Self {
        Self {
            preset: "earthlike".into(),
            seed,
            face_res: 32,
            duration_myr: 500.0,
            dt_myr: 2.0,
            radius_m: 6_371_000.0,
            gravity_m_s2: 9.81,
            core_radius_frac: 0.545,
            rotation_period_s: 86_400.0,
            orbital_period_s: 365.25 * 86_400.0,
            obliquity_deg: 23.44,
            eccentricity: 0.0167,
            solar_constant_w_m2: 1361.0,
            initial_mantle_temp_k: 1680.0,
            radiogenic_heat_scale: 1.0,
            yield_stress_mpa: 45.0,
            initial_felsic_fraction: 0.28,
            mantle_density_kg_m3: 3300.0,
            // Christensen & Mooney (1995) global mean continental crust density (upper + lower crust)
            felsic_density_kg_m3: 2830.0,
            mafic_density_kg_m3: 2950.0,
            surface_pressure_bar: 1.013,
            initial_co2_bar: 0.0004,
            water_inventory_m: 2680.0,
            ocean_density_kg_m3: 1025.0,
            impact_flux_scale: 1.0,
            fantasy_fields: Vec::new(),
        }
    }

    pub fn marslike(seed: u64) -> Self {
        Self {
            preset: "marslike".into(),
            seed,
            face_res: 24,
            duration_myr: 500.0,
            dt_myr: 5.0,
            radius_m: 3_389_500.0,
            gravity_m_s2: 3.72,
            core_radius_frac: 0.53,
            rotation_period_s: 88_642.0,
            orbital_period_s: 687.0 * 86_400.0,
            obliquity_deg: 25.19,
            eccentricity: 0.0934,
            solar_constant_w_m2: 589.0,
            initial_mantle_temp_k: 1580.0,
            radiogenic_heat_scale: 0.75,
            yield_stress_mpa: 165.0,
            initial_felsic_fraction: 0.04,
            mantle_density_kg_m3: 3420.0,
            felsic_density_kg_m3: 2750.0,
            mafic_density_kg_m3: 3020.0,
            surface_pressure_bar: 0.006,
            initial_co2_bar: 0.0058,
            water_inventory_m: 35.0,
            ocean_density_kg_m3: 1000.0,
            impact_flux_scale: 14.0,
            fantasy_fields: Vec::new(),
        }
    }

    pub fn venuslike(seed: u64) -> Self {
        Self {
            preset: "venuslike".into(),
            seed,
            face_res: 24,
            duration_myr: 500.0,
            dt_myr: 5.0,
            radius_m: 6_051_800.0,
            gravity_m_s2: 8.87,
            core_radius_frac: 0.52,
            rotation_period_s: 243.0 * 86_400.0,
            orbital_period_s: 224.7 * 86_400.0,
            obliquity_deg: 2.64,
            eccentricity: 0.0067,
            solar_constant_w_m2: 2601.0,
            initial_mantle_temp_k: 1710.0,
            radiogenic_heat_scale: 1.0,
            yield_stress_mpa: 135.0,
            initial_felsic_fraction: 0.08,
            mantle_density_kg_m3: 3300.0,
            felsic_density_kg_m3: 2740.0,
            mafic_density_kg_m3: 3000.0,
            surface_pressure_bar: 92.0,
            initial_co2_bar: 88.0,
            water_inventory_m: 0.0,
            ocean_density_kg_m3: 1000.0,
            impact_flux_scale: 0.4,
            fantasy_fields: Vec::new(),
        }
    }

    pub fn europalike(seed: u64) -> Self {
        Self {
            preset: "europalike".into(),
            seed,
            face_res: 24,
            duration_myr: 200.0,
            dt_myr: 4.0,
            radius_m: 1_560_800.0,
            gravity_m_s2: 1.315,
            core_radius_frac: 0.45,
            rotation_period_s: 3.55 * 86_400.0,
            orbital_period_s: 4332.0 * 86_400.0,
            obliquity_deg: 0.1,
            eccentricity: 0.009,
            solar_constant_w_m2: 50.3,
            initial_mantle_temp_k: 1350.0,
            radiogenic_heat_scale: 0.4,
            yield_stress_mpa: 25.0,
            initial_felsic_fraction: 0.0,
            mantle_density_kg_m3: 1000.0,
            felsic_density_kg_m3: 917.0,
            mafic_density_kg_m3: 930.0,
            surface_pressure_bar: 1e-11,
            initial_co2_bar: 0.0,
            water_inventory_m: 100_000.0,
            ocean_density_kg_m3: 1020.0,
            impact_flux_scale: 3.0,
            fantasy_fields: Vec::new(),
        }
    }

    pub fn aether_fantasy(seed: u64) -> Self {
        let mut s = Self::earthlike(seed);
        s.preset = "aether_fantasy".into();
        s.fantasy_fields.push(FantasyFieldSpec {
            id: "aether_buoyancy".into(),
            name: "Aether Levitation Veins".into(),
            density_offset_kg_m3: -420.0,
            heat_flux_w_m2: 0.04,
            erodibility_mult: 0.35,
            wavelength_km: 1400.0,
            amplitude: 1.0,
        });
        s
    }

    pub fn by_name(name: &str, seed: u64) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "earth" | "earthlike" => Some(Self::earthlike(seed)),
            "mars" | "marslike" => Some(Self::marslike(seed)),
            "venus" | "venuslike" => Some(Self::venuslike(seed)),
            "europa" | "europalike" => Some(Self::europalike(seed)),
            "aether" | "aether_fantasy" | "fantasy" => Some(Self::aether_fantasy(seed)),
            _ => None,
        }
    }
}
