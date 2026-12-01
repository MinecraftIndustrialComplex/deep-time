// SPDX-License-Identifier: MPL-2.0
//! Physically grounded satellite composite and the coupled land albedo (spec 05 2.7.2-2.7.3).
//!
//! One land-cover state drives both outputs: Miami-model NPP (Lieth 1975) gives LAI and the
//! Beer-Lambert vegetated fraction, split into forest / grass / steppe / tundra by aridity and
//! warmest-month temperature; the bare part is tinted sand or rock by aridity; snow and land
//! ice overlay it. The visible-band mixture gives the RGB picture (shallow-water attenuation,
//! Lambert hill shade, haze, sRGB OETF) and the broadband mixture of the *same* snow-free
//! fractions is the land albedo fed back to the EBM, so picture and energy balance cannot
//! disagree about where the forests and deserts are. The reflectance table is data
//! ([`ReflectanceTable::from_json`]); the Earth-like preset ships beside this module.
//!
//! **Relief rendering (RGB only).** A planetary cell is 50-300 km wide, so even the Himalaya
//! has a true mean slope of only ~0.01-0.02 there, which shades a Lambert surface by about one
//! percent. The picture therefore shades a *cell-scale relief slope*: the gradient times the
//! cell spacing over [`RELIEF_SCALE_M`], i.e. a rise of 3 km from one cell to the next reads as
//! a 45 degree face at any resolution. The Lambert ratio is compressed smoothly into
//! `[SHADE_MIN, SHADE_MAX]` so cliffs never go black or blow out. The open ocean takes a
//! cartographic depth tone (shelf, slope, abyssal plain, trench), expressed as multipliers of
//! the table's `deep_ocean` colour so any reflectance table stays self-consistent, under the
//! physical `K_d` shallow-bottom term, plus a weaker hill shade of the sea floor so ridges,
//! slopes and trenches read. None of this touches the broadband albedos: `land_albedo` and
//! `surface_albedo` depend only on land cover, open water and sea ice, exactly as before.
//!
//! **Categorical land cover.** Beside the picture, every cell gets one [`LandCoverClass`], the
//! 18 legend classes of Deep Time v1's satellite view (codes, names and Land / Snow and ice /
//! Sea groups are stable, `#[repr(u8)]`): the dominant surface of exactly the visible mixture
//! that coloured the pixel ([`classify_land_cover`]), so the class map and the RGB agree.

use crate::topography_sweep::TopographySweep;
use crate::{KELVIN, check_field, check_fraction, smoothstep, tangent_gradient};
use deeptime_kernel::mesh::{CubedSphere, add3, dot3, scale3, try_normalize3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Visible RGB and broadband shortwave reflectance of one surface class.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassReflectance {
    pub rgb: [f64; 3],
    pub broadband: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Haze {
    pub transmittance_loss: f64,
    pub sky_rgb: [f64; 3],
}

/// Reflectance table (data, `data/earthlike/reflectance.json` family).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReflectanceTable {
    #[serde(default)]
    pub provenance: String,
    pub deep_ocean: ClassReflectance,
    pub shallow_bottom: ClassReflectance,
    pub forest: ClassReflectance,
    pub grass: ClassReflectance,
    pub steppe: ClassReflectance,
    pub tundra: ClassReflectance,
    pub sand: ClassReflectance,
    pub bare_rock: ClassReflectance,
    pub snow: ClassReflectance,
    pub glacier_ice: ClassReflectance,
    pub sea_ice: ClassReflectance,
    /// Diffuse attenuation `K_d` per band (1/m).
    pub water_attenuation_per_m: [f64; 3],
    pub haze: Haze,
    pub exposure: f64,
}

impl ReflectanceTable {
    pub fn from_json(text: &str) -> DeepTimeResult<Self> {
        serde_json::from_str(text)
            .map_err(|e| DeepTimeError::catalog_validation(format!("reflectance table: {e}")))
    }

    /// Earth-like preset.
    pub fn earthlike() -> DeepTimeResult<Self> {
        Self::from_json(include_str!("../../../data/earthlike/reflectance.json"))
    }
}

/// Land-cover fractions of the land part of a cell (they sum to 1).
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct LandCover {
    pub forest: f64,
    pub grass: f64,
    pub steppe: f64,
    pub tundra: f64,
    pub sand: f64,
    pub bare_rock: f64,
    pub snow: f64,
    pub glacier: f64,
}

#[inline]
fn logistic(z: f64) -> f64 {
    1.0 / (1.0 + (-z).exp())
}

/// Land cover from annual climate (Miami NPP, aridity, warmest month) with snow and glacier
/// overlays. `bio_cover` is `f_bio_cover(t)` (0 before land plants).
pub fn land_cover(
    t_ann_c: f64,
    t_hot_c: f64,
    precip_mm: f64,
    aridity: f64,
    snow_cover: f64,
    glacier: f64,
    bio_cover: f64,
) -> LandCover {
    let npp_t = 3000.0 / (1.0 + (1.315 - 0.119 * t_ann_c).exp());
    let npp_p = 3000.0 * (1.0 - (-0.000664 * precip_mm.max(0.0)).exp());
    let npp = npp_t.min(npp_p) * bio_cover;
    let lai = 7.0 * npp / 3000.0;
    let f_veg = 1.0 - (-0.5 * lai).exp();
    let warm = logistic((t_hot_c - 10.0) / 3.0);
    let ai = if aridity.is_finite() { aridity } else { 1e9 };
    let tree = f_veg * logistic((ai - 0.5) / 0.25) * warm;
    let herb = f_veg - tree;
    let tundra = herb * (1.0 - warm);
    let rest = herb - tundra;
    let grass = rest * logistic((ai - 0.3) / 0.1);
    let steppe = rest - grass;
    let bare = 1.0 - f_veg;
    let sand = bare * (1.0 - logistic((ai - 0.2) / 0.05));
    let rock = bare - sand;
    let g = glacier.clamp(0.0, 1.0);
    let s = (1.0 - g) * snow_cover.clamp(0.0, 1.0);
    let k = 1.0 - g - s;
    LandCover {
        forest: k * tree,
        grass: k * grass,
        steppe: k * steppe,
        tundra: k * tundra,
        sand: k * sand,
        bare_rock: k * rock,
        snow: s,
        glacier: g,
    }
}

impl LandCover {
    /// Weighted mixture of a per-class quantity over all fractions.
    fn mix(&self, t: &ReflectanceTable, f: impl Fn(&ClassReflectance) -> f64) -> f64 {
        self.forest * f(&t.forest)
            + self.grass * f(&t.grass)
            + self.steppe * f(&t.steppe)
            + self.tundra * f(&t.tundra)
            + self.sand * f(&t.sand)
            + self.bare_rock * f(&t.bare_rock)
            + self.snow * f(&t.snow)
            + self.glacier * f(&t.glacier_ice)
    }

    /// Snow-free broadband albedo of the vegetated/bare part (the EBM adds snow and ice).
    pub fn snow_free_albedo(&self, t: &ReflectanceTable) -> f64 {
        let k = self.forest + self.grass + self.steppe + self.tundra + self.sand + self.bare_rock;
        if k > 0.0 {
            (self.forest * t.forest.broadband
                + self.grass * t.grass.broadband
                + self.steppe * t.steppe.broadband
                + self.tundra * t.tundra.broadband
                + self.sand * t.sand.broadband
                + self.bare_rock * t.bare_rock.broadband)
                / k
        } else {
            // Fully snow or ice covered: the snow-free substrate is bare rock.
            t.bare_rock.broadband
        }
    }
}

/// Per-cell land cover and coupled outputs of the composite.
#[derive(Clone, Debug, PartialEq)]
pub struct SatelliteComposite {
    pub land_cover: Vec<LandCover>,
    /// Snow-free broadband land albedo for the next EBM epoch.
    pub land_albedo: Vec<f64>,
    /// Cell-mean broadband surface albedo (land, open water and sea ice).
    pub surface_albedo: Vec<f64>,
    /// sRGB colour per cell.
    pub rgb: Vec<[u8; 3]>,
    /// [`LandCoverClass`] code per cell (`LandCoverClass as u8`).
    pub land_cover_class: Vec<u8>,
}

impl SatelliteComposite {
    /// The picture packed as `0xRRGGBB` per cell.
    pub fn satellite_rgb(&self) -> Vec<u32> {
        self.rgb.iter().map(|&c| pack_rgb(c)).collect()
    }
}

/// Packs an sRGB triple as `0xRRGGBB`.
#[inline]
pub fn pack_rgb(c: [u8; 3]) -> u32 {
    (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2])
}

/// Group of a [`LandCoverClass`] (the legend's sections).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum LandCoverGroup {
    Land = 0,
    SnowAndIce = 1,
    Sea = 2,
}

impl LandCoverGroup {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Land => "Land",
            Self::SnowAndIce => "Snow and ice",
            Self::Sea => "Sea",
        }
    }
}

/// Categorical satellite land cover: Deep Time v1's 18 legend classes with their v1 codes
/// (`v1-archive:crates/deeptime-viewer/assets/ramps.json`, ramp `satellite`). Codes are stable
/// and form the `land_cover_class` byte field.
///
/// `VolcanicRock` and `SaltFlat` need surface geology (rock class, playas) that the climate
/// does not see: [`classify_land_cover`] never emits them, and geology-aware callers may
/// refine bare-ground cells into them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum LandCoverClass {
    TropicalRainforest = 0,
    TemperateForest = 1,
    BorealForest = 2,
    SavannaShrubland = 3,
    GrasslandSteppe = 4,
    HotDesert = 5,
    ColdDesert = 6,
    Tundra = 7,
    BareRock = 8,
    VolcanicRock = 9,
    SaltFlat = 10,
    Snow = 11,
    GlacierIce = 12,
    SeaIce = 13,
    ShallowSea = 14,
    ContinentalShelf = 15,
    Ocean = 16,
    DeepOcean = 17,
}

impl LandCoverClass {
    /// Every class in code order.
    pub const ALL: [Self; 18] = [
        Self::TropicalRainforest,
        Self::TemperateForest,
        Self::BorealForest,
        Self::SavannaShrubland,
        Self::GrasslandSteppe,
        Self::HotDesert,
        Self::ColdDesert,
        Self::Tundra,
        Self::BareRock,
        Self::VolcanicRock,
        Self::SaltFlat,
        Self::Snow,
        Self::GlacierIce,
        Self::SeaIce,
        Self::ShallowSea,
        Self::ContinentalShelf,
        Self::Ocean,
        Self::DeepOcean,
    ];

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        if (code as usize) < Self::ALL.len() {
            Some(Self::ALL[code as usize])
        } else {
            None
        }
    }

    /// Legend label (v1's `labels`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::TropicalRainforest => "Tropical rainforest",
            Self::TemperateForest => "Temperate forest",
            Self::BorealForest => "Boreal forest",
            Self::SavannaShrubland => "Savanna and shrubland",
            Self::GrasslandSteppe => "Grassland and steppe",
            Self::HotDesert => "Hot desert",
            Self::ColdDesert => "Cold desert",
            Self::Tundra => "Tundra",
            Self::BareRock => "Bare rock and high mountains",
            Self::VolcanicRock => "Volcanic rock",
            Self::SaltFlat => "Salt flat",
            Self::Snow => "Snow",
            Self::GlacierIce => "Glacier ice",
            Self::SeaIce => "Sea ice",
            Self::ShallowSea => "Shallow sea",
            Self::ContinentalShelf => "Continental shelf",
            Self::Ocean => "Ocean",
            Self::DeepOcean => "Deep ocean",
        }
    }

    /// Stable machine key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::TropicalRainforest => "tropical_rainforest",
            Self::TemperateForest => "temperate_forest",
            Self::BorealForest => "boreal_forest",
            Self::SavannaShrubland => "savanna_shrubland",
            Self::GrasslandSteppe => "grassland_steppe",
            Self::HotDesert => "hot_desert",
            Self::ColdDesert => "cold_desert",
            Self::Tundra => "tundra",
            Self::BareRock => "bare_rock",
            Self::VolcanicRock => "volcanic_rock",
            Self::SaltFlat => "salt_flat",
            Self::Snow => "snow",
            Self::GlacierIce => "glacier_ice",
            Self::SeaIce => "sea_ice",
            Self::ShallowSea => "shallow_sea",
            Self::ContinentalShelf => "continental_shelf",
            Self::Ocean => "ocean",
            Self::DeepOcean => "deep_ocean",
        }
    }

    pub const fn group(self) -> LandCoverGroup {
        match self as u8 {
            0..=10 => LandCoverGroup::Land,
            11..=13 => LandCoverGroup::SnowAndIce,
            _ => LandCoverGroup::Sea,
        }
    }

    /// v1's legend anchor colour (sRGB).
    pub const fn legend_rgb(self) -> [u8; 3] {
        match self {
            Self::TropicalRainforest => [0x24, 0x46, 0x1b],
            Self::TemperateForest => [0x3a, 0x5a, 0x2a],
            Self::BorealForest => [0x2a, 0x3f, 0x26],
            Self::SavannaShrubland => [0x7a, 0x78, 0x45],
            Self::GrasslandSteppe => [0x9c, 0x94, 0x60],
            Self::HotDesert => [0xd4, 0xb4, 0x83],
            Self::ColdDesert => [0xa8, 0x9a, 0x7c],
            Self::Tundra => [0x6f, 0x6a, 0x50],
            Self::BareRock => [0x8a, 0x80, 0x70],
            Self::VolcanicRock => [0x57, 0x51, 0x4b],
            Self::SaltFlat => [0xe3, 0xdd, 0xd0],
            Self::Snow => [0xdf, 0xe5, 0xec],
            Self::GlacierIce => [0xf4, 0xf7, 0xfb],
            Self::SeaIce => [0xe2, 0xea, 0xf2],
            Self::ShallowSea => [0x3f, 0xa5, 0xb5],
            Self::ContinentalShelf => [0x25, 0x64, 0x9a],
            Self::Ocean => [0x11, 0x3a, 0x78],
            Self::DeepOcean => [0x07, 0x1a, 0x42],
        }
    }
}

/// Depth (m) below which open water is [`LandCoverClass::ShallowSea`].
pub const SHALLOW_SEA_MAX_DEPTH_M: f64 = 30.0;
/// Shelf break (m): deeper water is [`LandCoverClass::Ocean`].
pub const SHELF_MAX_DEPTH_M: f64 = 200.0;
/// Depth (m) from which water is [`LandCoverClass::DeepOcean`] (v1's deep anchor).
pub const DEEP_OCEAN_MIN_DEPTH_M: f64 = 5000.0;
/// Coldest month (C) at and above which forest is tropical (Koppen group A).
pub const TROPICAL_COLDEST_MONTH_C: f64 = 18.0;
/// Coldest month (C) at and below which forest is boreal (Koppen group D).
pub const BOREAL_COLDEST_MONTH_C: f64 = -3.0;
/// Annual mean (C) at and above which a desert is hot (Koppen `BWh` / `BWk` split).
pub const HOT_DESERT_MEAN_C: f64 = 18.0;
/// Aridity `P / PET` at and above which herb cover reads as savanna and shrubland (v1's
/// steppe-to-savanna tint midpoint).
pub const SAVANNA_MIN_ARIDITY: f64 = 0.575;

/// Climate summary of one cell that [`classify_land_cover`] needs besides its cover.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellClimateSummary {
    pub t_annual_c: f64,
    pub t_coldest_c: f64,
    /// `P / PET` (infinite where PET is 0).
    pub aridity: f64,
}

/// Dominant [`LandCoverClass`] of a cell from its land fraction, the visible land-cover mixture
/// `cover` of the land part, annual sea-ice cover, water depth and climate. Water cells
/// (`land_frac < 0.5`) are sea ice (cover >= 0.5) or a depth class; land cells are glacier ice
/// or snow when either covers at least half, otherwise the largest of forest (tropical,
/// temperate or boreal by the coldest month), herbs (tundra when tundra leads them, else
/// savanna or grassland by aridity) and bare ground (bare rock when rock leads, else a hot or
/// cold desert by the annual mean). Ties go to the earlier option in that order.
pub fn classify_land_cover(
    land_frac: f64,
    cover: &LandCover,
    sea_ice_cover: f64,
    depth_m: f64,
    climate: &CellClimateSummary,
) -> LandCoverClass {
    if land_frac < 0.5 {
        return if sea_ice_cover >= 0.5 {
            LandCoverClass::SeaIce
        } else if depth_m < SHALLOW_SEA_MAX_DEPTH_M {
            LandCoverClass::ShallowSea
        } else if depth_m < SHELF_MAX_DEPTH_M {
            LandCoverClass::ContinentalShelf
        } else if depth_m < DEEP_OCEAN_MIN_DEPTH_M {
            LandCoverClass::Ocean
        } else {
            LandCoverClass::DeepOcean
        };
    }
    if cover.glacier >= 0.5 {
        return LandCoverClass::GlacierIce;
    }
    if cover.snow >= 0.5 {
        return LandCoverClass::Snow;
    }
    let herbs = cover.grass + cover.steppe + cover.tundra;
    let bare = cover.sand + cover.bare_rock;
    if cover.forest >= herbs && cover.forest >= bare {
        if climate.t_coldest_c >= TROPICAL_COLDEST_MONTH_C {
            LandCoverClass::TropicalRainforest
        } else if climate.t_coldest_c <= BOREAL_COLDEST_MONTH_C {
            LandCoverClass::BorealForest
        } else {
            LandCoverClass::TemperateForest
        }
    } else if herbs >= bare {
        if cover.tundra >= cover.grass + cover.steppe {
            LandCoverClass::Tundra
        } else if climate.aridity >= SAVANNA_MIN_ARIDITY {
            LandCoverClass::SavannaShrubland
        } else {
            LandCoverClass::GrasslandSteppe
        }
    } else if cover.bare_rock > cover.sand {
        LandCoverClass::BareRock
    } else if climate.t_annual_c >= HOT_DESERT_MEAN_C {
        LandCoverClass::HotDesert
    } else {
        LandCoverClass::ColdDesert
    }
}

/// Inputs of the composite.
pub struct SatelliteInputs<'a> {
    pub elevation_m: &'a [f64],
    pub land_frac: &'a [f64],
    /// Annual-mean sea-ice cover.
    pub sea_ice_cover: &'a [f64],
    /// Land-ice fraction from hydrology (combined with the sweep's glaciated flag).
    pub glacier_frac: &'a [f64],
    pub bio_cover: f64,
}

/// Cell-to-cell rise (m) that renders as a 45 degree face in the relief shading.
pub const RELIEF_SCALE_M: f64 = 3000.0;
/// Darkest and brightest rendered hill-shade factors (flat ground is 1).
pub const SHADE_MIN: f64 = 0.35;
pub const SHADE_MAX: f64 = 1.35;
/// Share of the hill-shade contrast applied to the sea floor (seen through water).
const SEAFLOOR_SHADE_SHARE: f64 = 0.6;

/// Depth tones of the open ocean as multipliers of the table's `deep_ocean` colour, with the
/// depth (m) at which each takes over: shelf turquoise, continental-slope cerulean, the
/// abyssal plain at the table colour itself, and trench midnight navy.
const DEPTH_TONES: [(f64, [f64; 3]); 4] = [
    (0.0, [1.6, 2.6, 1.9]),
    (200.0, [1.3, 1.8, 1.45]),
    (3500.0, [1.0, 1.0, 1.0]),
    (5500.0, [0.55, 0.5, 0.65]),
];

/// Hill-shade factor of a surface with tangent gradient `grad` (east, north; m/m) in `cell`,
/// lit from the local north-west at 45 degrees elevation (see module docs): the Lambert ratio
/// against flat ground of the cell-scale relief slope, smoothly compressed into
/// `[SHADE_MIN, SHADE_MAX]` (C1 with unit slope at 1, so gentle relief stays linear).
pub fn relief_shade(mesh: &CubedSphere, cell: usize, grad: [f64; 2]) -> f64 {
    let k = mesh.cell_spacing_m(cell) / RELIEF_SCALE_M;
    let up = mesh.pos[cell];
    let normal = try_normalize3(add3(
        up,
        add3(
            scale3(mesh.east[cell], -grad[0] * k),
            scale3(mesh.north[cell], -grad[1] * k),
        ),
    ))
    .unwrap_or(up);
    let horiz = try_normalize3(add3(scale3(mesh.east[cell], -1.0), mesh.north[cell])).unwrap_or(up);
    let s = 0.5f64.sqrt();
    let sun = add3(scale3(up, s), scale3(horiz, s));
    let lambert = (dot3(normal, sun) / dot3(up, sun)).max(0.0);
    compress_shade(lambert)
}

/// Smooth map of a Lambert ratio (0 to sqrt 2) into `[SHADE_MIN, SHADE_MAX]`, identity to first
/// order at 1.
#[inline]
fn compress_shade(x: f64) -> f64 {
    if x >= 1.0 {
        let w = SHADE_MAX - 1.0;
        1.0 + w * ((x - 1.0) / w).tanh()
    } else {
        let w = 1.0 - SHADE_MIN;
        1.0 - w * ((1.0 - x) / w).tanh()
    }
}

/// Visible reflectance of ice-free open water `depth_m` deep: the cartographic depth tone of
/// `deep_ocean` (smoothly blended between [`DEPTH_TONES`]) under the physical two-way `K_d`
/// attenuation of the shallow bottom.
pub fn open_water_rgb(table: &ReflectanceTable, depth_m: f64) -> [f64; 3] {
    let depth = depth_m.max(0.0);
    let mut tone = DEPTH_TONES[0].1;
    for w in DEPTH_TONES.windows(2) {
        let (z0, z1) = (w[0].0, w[1].0);
        // Transition centred on the next tone's depth, half a band wide on either side.
        let half = 0.5 * (z1 - z0).min(1500.0);
        let t = smoothstep(z1 - half, z1 + half, depth);
        for b in 0..3 {
            tone[b] += (w[1].1[b] - w[0].1[b]) * t;
        }
    }
    std::array::from_fn(|b| {
        let deep = table.deep_ocean.rgb[b] * tone[b];
        let att = (-2.0 * table.water_attenuation_per_m[b] * depth).exp();
        deep + (table.shallow_bottom.rgb[b] - deep) * att
    })
}

/// sRGB opto-electronic transfer function.
#[inline]
pub fn srgb_oetf(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Builds land cover, coupled albedo and the RGB picture from a topography sweep.
pub fn render_composite(
    mesh: &CubedSphere,
    table: &ReflectanceTable,
    sweep: &TopographySweep,
    inputs: &SatelliteInputs<'_>,
) -> DeepTimeResult<SatelliteComposite> {
    let n = mesh.cell_count();
    check_field("elevation_m", inputs.elevation_m, n)?;
    check_fraction("land_frac", inputs.land_frac, n)?;
    check_fraction("sea_ice_cover", inputs.sea_ice_cover, n)?;
    check_fraction("glacier_frac", inputs.glacier_frac, n)?;
    if sweep.monthly_t_surf_k.len() != 12 || sweep.annual_precip_mm.len() != n {
        return Err(DeepTimeError::invalid_config(
            "render_composite: sweep does not match the mesh",
        ));
    }
    let zpos: Vec<f64> = inputs.elevation_m.iter().map(|z| z.max(0.0)).collect();
    let grad = tangent_gradient(mesh, &zpos);
    let zneg: Vec<f64> = inputs.elevation_m.iter().map(|z| z.min(0.0)).collect();
    let grad_floor = tangent_gradient(mesh, &zneg);
    let mut out = SatelliteComposite {
        land_cover: Vec::with_capacity(n),
        land_albedo: Vec::with_capacity(n),
        surface_albedo: Vec::with_capacity(n),
        rgb: Vec::with_capacity(n),
        land_cover_class: Vec::with_capacity(n),
    };
    for c in 0..n {
        let t: Vec<f64> = (0..12)
            .map(|m| sweep.monthly_t_surf_k[m][c] - KELVIN)
            .collect();
        let t_ann = t.iter().sum::<f64>() / 12.0;
        let t_hot = t.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let t_cold = t.iter().cloned().fold(f64::INFINITY, f64::min);
        let glacier = if sweep.glaciated[c] {
            1.0
        } else {
            inputs.glacier_frac[c]
        };
        let lc = land_cover(
            t_ann,
            t_hot,
            sweep.annual_precip_mm[c],
            sweep.aridity[c],
            sweep.snow_cover[c],
            glacier,
            inputs.bio_cover,
        );
        // For the visible Blue-Marble mosaic, show growing-season vegetation over mid-latitude
        // seasonal winter snow while preserving persistent snowpack and glaciers (broadband
        // albedos below still use the full annual-mean `lc`).
        let vis_snow = smoothstep(0.45, 0.85, sweep.snow_cover[c]);
        let vis_lc = land_cover(
            t_ann,
            t_hot,
            sweep.annual_precip_mm[c],
            sweep.aridity[c],
            vis_snow,
            glacier,
            inputs.bio_cover,
        );
        let f = inputs.land_frac[c];
        let ai = inputs.sea_ice_cover[c];
        let depth = (-inputs.elevation_m[c]).max(0.0);
        // Sea floor seen through the water: a weaker share of its relief shading.
        let floor_shade = if depth > 0.0 {
            1.0 + SEAFLOOR_SHADE_SHARE * (relief_shade(mesh, c, grad_floor[c]) - 1.0)
        } else {
            1.0
        };
        let open = open_water_rgb(table, depth);
        let water: [f64; 3] =
            std::array::from_fn(|b| (1.0 - ai) * open[b] * floor_shade + ai * table.sea_ice.rgb[b]);
        let land_rgb: [f64; 3] = std::array::from_fn(|b| vis_lc.mix(table, |r| r.rgb[b]));
        // Broadband albedos: land cover, open water and sea ice only (no relief, no depth).
        let land_bb = lc.mix(table, |r| r.broadband);
        let water_bb = (1.0 - ai) * table.deep_ocean.broadband + ai * table.sea_ice.broadband;
        let shade = relief_shade(mesh, c, grad[c]);
        let rgb: [u8; 3] = std::array::from_fn(|b| {
            let rho = (1.0 - f) * water[b] + f * land_rgb[b] * shade;
            let hazed = rho * (1.0 - table.haze.transmittance_loss)
                + table.haze.transmittance_loss * table.haze.sky_rgb[b];
            (srgb_oetf(table.exposure * hazed) * 255.0).round() as u8
        });
        let class = classify_land_cover(
            f,
            &vis_lc,
            ai,
            depth,
            &CellClimateSummary {
                t_annual_c: t_ann,
                t_coldest_c: t_cold,
                aridity: sweep.aridity[c],
            },
        );
        out.land_cover_class.push(class.code());
        out.land_albedo.push(lc.snow_free_albedo(table));
        out.surface_albedo.push(f * land_bb + (1.0 - f) * water_bb);
        out.land_cover.push(lc);
        out.rgb.push(rgb);
    }
    Ok(out)
}
