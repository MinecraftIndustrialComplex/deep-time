// SPDX-License-Identifier: MPL-2.0
//! Canonical biome keys for MNC1 dense biomes (Tier 3).
//!
//! The classifier reads only Tier 1 physics (fill, ice, temperature, Koppen class, aridity, cap
//! rock, surface lithology, local relief) and names a canonical key. `PaletteBindings.biomes`
//! maps keys to MNR1 biome names; an unmapped key walks its fallback chain, and the palette's
//! single `biome` closes every chain, so a partial table is always complete.

use deeptime_model::{MaterialCatalog, MaterialId};
use deeptime_synth::v3::{BaseColumnSample, ClimateSample, InlandWater, VoxelKind};

macro_rules! biome_keys {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// Canonical biome key.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u8)]
        pub enum BiomeKey { $($variant),+ }

        impl BiomeKey {
            pub const ALL: &'static [BiomeKey] = &[$(BiomeKey::$variant),+];

            pub fn name(self) -> &'static str {
                match self { $(BiomeKey::$variant => $name),+ }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(BiomeKey::$variant),)+ _ => None }
            }
        }
    };
}

biome_keys! {
    DeepFrozenOcean => "deep_frozen_ocean",
    FrozenOcean => "frozen_ocean",
    DeepColdOcean => "deep_cold_ocean",
    ColdOcean => "cold_ocean",
    DeepOcean => "deep_ocean",
    Ocean => "ocean",
    LukewarmOcean => "lukewarm_ocean",
    WarmOcean => "warm_ocean",
    Beach => "beach",
    SnowyBeach => "snowy_beach",
    StonyShore => "stony_shore",
    River => "river",
    FrozenRiver => "frozen_river",
    Lake => "lake",
    FrozenLake => "frozen_lake",
    Glacier => "glacier",
    SnowyPeaks => "snowy_peaks",
    JaggedPeaks => "jagged_peaks",
    StonyPeaks => "stony_peaks",
    Rainforest => "rainforest",
    SeasonalForest => "seasonal_forest",
    Savanna => "savanna",
    HotDesert => "hot_desert",
    ColdDesert => "cold_desert",
    Badlands => "badlands",
    Steppe => "steppe",
    MediterraneanShrubland => "mediterranean_shrubland",
    HumidSubtropicalForest => "humid_subtropical_forest",
    TemperateForest => "temperate_forest",
    TemperatePlains => "temperate_plains",
    TemperateRainforest => "temperate_rainforest",
    ContinentalForest => "continental_forest",
    Taiga => "taiga",
    Tundra => "tundra",
    IcePlains => "ice_plains",
    SaltFlat => "salt_flat",
    VolcanicPeaks => "volcanic_peaks",
    BasaltDeltas => "basalt_deltas",
    KarstCaves => "karst_caves",
    DripstoneCaves => "dripstone_caves",
}

impl BiomeKey {
    /// Keys tried, in order, when this key has no binding.
    pub fn fallbacks(self) -> &'static [BiomeKey] {
        use BiomeKey::*;
        match self {
            DeepFrozenOcean => &[FrozenOcean, DeepColdOcean, Ocean],
            FrozenOcean => &[ColdOcean, Ocean],
            DeepColdOcean => &[ColdOcean, DeepOcean, Ocean],
            ColdOcean => &[Ocean],
            DeepOcean => &[Ocean],
            Ocean => &[],
            LukewarmOcean => &[WarmOcean, Ocean],
            WarmOcean => &[LukewarmOcean, Ocean],
            Beach => &[],
            SnowyBeach => &[Beach],
            StonyShore => &[Beach],
            River => &[],
            FrozenRiver => &[River],
            Lake => &[River],
            FrozenLake => &[FrozenRiver, Lake, River],
            Glacier => &[IcePlains, SnowyPeaks, Tundra],
            SnowyPeaks => &[JaggedPeaks, StonyPeaks],
            JaggedPeaks => &[StonyPeaks],
            StonyPeaks => &[],
            Rainforest => &[SeasonalForest, Savanna],
            SeasonalForest => &[Rainforest, Savanna],
            Savanna => &[SeasonalForest, TemperatePlains],
            HotDesert => &[ColdDesert, Badlands],
            ColdDesert => &[HotDesert, Steppe],
            Badlands => &[HotDesert, Steppe],
            Steppe => &[TemperatePlains, Savanna],
            MediterraneanShrubland => &[Savanna, TemperatePlains],
            HumidSubtropicalForest => &[TemperateForest, SeasonalForest],
            TemperateForest => &[TemperatePlains, ContinentalForest],
            TemperatePlains => &[TemperateForest, Steppe],
            TemperateRainforest => &[TemperateForest],
            ContinentalForest => &[TemperateForest, Taiga],
            Taiga => &[ContinentalForest, Tundra],
            Tundra => &[Taiga, IcePlains],
            IcePlains => &[Tundra, Glacier],
            SaltFlat => &[HotDesert, ColdDesert],
            VolcanicPeaks => &[StonyPeaks, BasaltDeltas],
            BasaltDeltas => &[VolcanicPeaks, StonyPeaks],
            KarstCaves => &[DripstoneCaves],
            DripstoneCaves => &[KarstCaves],
        }
    }
}

/// Column inputs of the classifier.
#[derive(Clone, Copy, Debug)]
pub struct BiomeColumn {
    pub ocean: bool,
    pub ocean_frozen: bool,
    pub ocean_depth_m: f64,
    pub inland: Option<InlandWater>,
    pub fill_frozen: bool,
    pub floor_y: i32,
    pub sea_level_y: i32,
    pub elevation_m: f64,
    pub temp_k: f64,
    pub koppen: Option<u16>,
    pub aridity: f64,
    pub salt_flat: bool,
    pub volcanic: bool,
    pub carbonate: bool,
    /// Largest surface height difference (blocks) in the column's 4x4 biome cell.
    pub relief_blocks: i32,
}

fn material_key(catalog: &MaterialCatalog, id: MaterialId) -> (&str, &str) {
    catalog.materials.get(id.0 as usize).map_or(("", ""), |m| {
        (
            m.key.rsplit(':').next().unwrap_or(&m.key),
            m.family.as_str(),
        )
    })
}

impl BiomeColumn {
    pub fn new(
        base: &BaseColumnSample,
        climate: &ClimateSample,
        catalog: &MaterialCatalog,
        sea_level_y: i32,
        ocean_m_per_unit: f64,
        relief_blocks: i32,
    ) -> Self {
        let (cap_key, cap_family) = base
            .cap
            .map_or(("", ""), |c| material_key(catalog, c.material));
        let (surface_key, _) = material_key(catalog, base.surface_material);
        let carbonate = matches!(
            surface_key,
            "limestone" | "dolostone" | "chalk" | "marble" | "travertine"
        );
        Self {
            ocean: base.fluid.is_some(),
            ocean_frozen: base.fluid == Some(VoxelKind::Ice),
            ocean_depth_m: f64::from(base.fill_top_y - base.ocean_floor_y).max(0.0)
                * ocean_m_per_unit,
            inland: base.inland,
            fill_frozen: base.fill_ice_voxels > 0,
            floor_y: base.ocean_floor_y,
            sea_level_y,
            elevation_m: base.elevation_m,
            temp_k: f64::from(climate.surface_temp_k),
            koppen: climate.koppen,
            aridity: f64::from(climate.aridity_index),
            salt_flat: matches!(cap_key, "halite" | "gypsum" | "anhydrite"),
            volcanic: cap_family == "volcanic",
            carbonate,
            relief_blocks,
        }
    }

    fn humid(&self) -> bool {
        !matches!(self.koppen, Some(3..=6)) && (self.aridity.is_nan() || self.aridity >= 0.5)
    }

    /// Key of the land or water surface (also used for the air above it).
    pub fn surface_key(&self) -> BiomeKey {
        use BiomeKey::*;
        let t = self.temp_k;
        if self.ocean {
            let deep = self.ocean_depth_m > 1_800.0;
            return if self.ocean_frozen || t < 271.0 {
                if deep { DeepFrozenOcean } else { FrozenOcean }
            } else if t < 280.0 {
                if deep { DeepColdOcean } else { ColdOcean }
            } else if t > 299.0 {
                WarmOcean
            } else if t > 291.0 {
                LukewarmOcean
            } else if deep {
                DeepOcean
            } else {
                Ocean
            };
        }
        match self.inland {
            Some(InlandWater::River) => {
                return if self.fill_frozen { FrozenRiver } else { River };
            }
            Some(InlandWater::Lake | InlandWater::Cenote) => {
                return if self.fill_frozen { FrozenLake } else { Lake };
            }
            Some(InlandWater::Glacier) => return Glacier,
            None => {}
        }
        if self.salt_flat {
            return SaltFlat;
        }
        let steep = self.relief_blocks >= 6;
        if self.volcanic {
            return if self.elevation_m > 1_500.0 || steep {
                VolcanicPeaks
            } else {
                BasaltDeltas
            };
        }
        if self.floor_y <= self.sea_level_y + 1 {
            return if t < 272.0 {
                SnowyBeach
            } else if steep {
                StonyShore
            } else {
                Beach
            };
        }
        if self.elevation_m > 2_600.0 || (self.elevation_m > 1_800.0 && steep) {
            return if t < 268.0 {
                SnowyPeaks
            } else if steep {
                JaggedPeaks
            } else {
                StonyPeaks
            };
        }
        match self.koppen {
            Some(0) => Rainforest,
            Some(1) => SeasonalForest,
            Some(2) => Savanna,
            Some(3) => HotDesert,
            Some(4) => ColdDesert,
            Some(5) => Badlands,
            Some(6) => Steppe,
            Some(7..=9) => MediterraneanShrubland,
            Some(10 | 13) => HumidSubtropicalForest,
            Some(11 | 14) => {
                if self.aridity < 0.9 {
                    TemperatePlains
                } else {
                    TemperateForest
                }
            }
            Some(12 | 15) => TemperateRainforest,
            Some(16 | 17 | 20 | 21 | 24 | 25) => ContinentalForest,
            Some(18 | 19 | 22 | 23 | 26 | 27) => Taiga,
            Some(28) => Tundra,
            Some(29) => IcePlains,
            _ => self.climate_key(),
        }
    }

    /// Temperature and aridity classification when no Koppen class is published.
    fn climate_key(&self) -> BiomeKey {
        use BiomeKey::*;
        let t = self.temp_k;
        if t < 263.0 {
            IcePlains
        } else if t < 271.0 {
            Tundra
        } else if t < 276.0 {
            Taiga
        } else if self.aridity < 0.2 {
            if t > 291.0 { HotDesert } else { ColdDesert }
        } else if self.aridity < 0.5 {
            if t > 291.0 { Badlands } else { Steppe }
        } else if t > 297.0 {
            if self.aridity > 1.2 {
                Rainforest
            } else {
                Savanna
            }
        } else if t > 288.0 {
            HumidSubtropicalForest
        } else if t > 281.0 {
            TemperateForest
        } else {
            ContinentalForest
        }
    }

    /// Key at height `y`: cave biomes in carbonate bedrock inside the cave window (8 to 96
    /// voxels below the solid top, where the evaluator carves caves), else the surface key.
    pub fn key_at(&self, y: i32, surface: BiomeKey) -> BiomeKey {
        let below = self.floor_y - y;
        if !self.ocean && self.carbonate && (8..=96).contains(&below) {
            if self.humid() {
                BiomeKey::KarstCaves
            } else {
                BiomeKey::DripstoneCaves
            }
        } else {
            surface
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_round_trips_and_chains_stay_inside_the_key_set() {
        for &k in BiomeKey::ALL {
            assert_eq!(BiomeKey::from_name(k.name()), Some(k));
            assert!(!k.fallbacks().contains(&k));
        }
        assert_eq!(BiomeKey::from_name("nonsense"), None);
    }
}
