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

use crate::topography_sweep::TopographySweep;
use crate::{KELVIN, check_field, check_fraction, tangent_gradient};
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
        let f = inputs.land_frac[c];
        let ai = inputs.sea_ice_cover[c];
        let depth = (-inputs.elevation_m[c]).max(0.0);
        let mut water = [0.0; 3];
        for b in 0..3 {
            let att = (-2.0 * table.water_attenuation_per_m[b] * depth).exp();
            let open = table.deep_ocean.rgb[b]
                + (table.shallow_bottom.rgb[b] - table.deep_ocean.rgb[b]) * att;
            water[b] = (1.0 - ai) * open + ai * table.sea_ice.rgb[b];
        }
        let land_rgb: [f64; 3] = std::array::from_fn(|b| lc.mix(table, |r| r.rgb[b]));
        let land_bb = lc.mix(table, |r| r.broadband);
        let water_bb = (1.0 - ai) * table.deep_ocean.broadband + ai * table.sea_ice.broadband;
        // Lambert hill shade relative to flat ground, sun from the local north-west at 45 deg.
        let up = mesh.pos[c];
        let normal = try_normalize3(add3(
            up,
            add3(
                scale3(mesh.east[c], -grad[c][0] * f),
                scale3(mesh.north[c], -grad[c][1] * f),
            ),
        ))
        .unwrap_or(up);
        let horiz = try_normalize3(add3(scale3(mesh.east[c], -1.0), mesh.north[c])).unwrap_or(up);
        let s = 0.5f64.sqrt();
        let sun = add3(scale3(up, s), scale3(horiz, s));
        let shade = (dot3(normal, sun) / dot3(up, sun)).max(0.0);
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
