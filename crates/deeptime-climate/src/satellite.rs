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
    };
    for c in 0..n {
        let t: Vec<f64> = (0..12)
            .map(|m| sweep.monthly_t_surf_k[m][c] - KELVIN)
            .collect();
        let t_ann = t.iter().sum::<f64>() / 12.0;
        let t_hot = t.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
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
        out.land_albedo.push(lc.snow_free_albedo(table));
        out.surface_albedo.push(f * land_bb + (1.0 - f) * water_bb);
        out.land_cover.push(lc);
        out.rgb.push(rgb);
    }
    Ok(out)
}
