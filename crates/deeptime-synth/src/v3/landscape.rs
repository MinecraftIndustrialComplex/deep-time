// SPDX-License-Identifier: MPL-2.0
//! Process-conditioned block-scale landscape between the macro mesh and the voxel.
//!
//! * [`SynthesisConfig`]: which conditioned terms run. [`SynthesisConfig::for_model`] switches
//!   them on exactly when the `ReadModel` publishes the coupled engine's process planes
//!   (discharge, ice, lakes, evaporites, plate boundaries). A model without them (the
//!   walking-skeleton fixtures, or a client pack that dropped them) synthesizes the legacy
//!   surface bit for bit, because every conditioned term needs its process input.
//! * Amplification: ridged alpine relief with glacial horns, aretes and U-troughs, fluvial
//!   valley incision and gullies, sedimentary caprock terraces tilted by dip, and fault-block
//!   scarps near rifts and transforms. Each term's amplitude comes from blended per-cell process
//!   weights, and each octave's amplitude is capped so the realized slope stays walkable at the
//!   world's horizontal scale (vertical metres per block are fixed by the budget, horizontal
//!   metres per block are not).
//! * Inland water: lakes at their Fill-Spill-Merge level with a contained shore, glacial ice
//!   sheets on the bed, noise-warped incised rivers with hydraulic-geometry width and depth,
//!   and flattened playas with an evaporite cap.
//!
//! Everything uses [`super::math`] only (D-07).

use super::math::{fbm3, log10, powf, ridged3, scale3, smoothstep, splitmix64, value_noise3};
use deeptime_model::{FieldBuffer, FieldId, MaterialCatalog, MaterialId, ReadModel};

/// Optional `ReadModel` planes the reference evaluator reads (besides the required
/// `surface.elevation_m` and the extension channels). A slim client pack must keep every plane of
/// this list that its source publishes, or it synthesizes a different world.
pub const SYNTHESIS_OPTIONAL_FIELDS: [&str; 10] = [
    "surface.rock_id",
    "climate.mean_temp_k",
    "hydrology.discharge_m3_s",
    "hydrology.ice_thickness_m",
    "hydrology.lake_depth_m",
    "hydrology.evaporite_m",
    "climate.precip_m_s",
    "climate.runoff_m_s",
    "climate.koppen_class",
    "tectonics.boundary_class",
];

/// Process planes whose presence marks a coupled-engine world.
const PROCESS_FIELDS: [&str; 5] = [
    "hydrology.discharge_m3_s",
    "hydrology.ice_thickness_m",
    "hydrology.lake_depth_m",
    "hydrology.evaporite_m",
    "tectonics.boundary_class",
];

pub(super) const DISCHARGE: &str = "hydrology.discharge_m3_s";
pub(super) const ICE: &str = "hydrology.ice_thickness_m";
pub(super) const LAKE: &str = "hydrology.lake_depth_m";
pub(super) const EVAPORITE: &str = "hydrology.evaporite_m";
pub(super) const PRECIP: &str = "climate.precip_m_s";
pub(super) const RUNOFF: &str = "climate.runoff_m_s";
pub(super) const KOPPEN: &str = "climate.koppen_class";
pub(super) const BOUNDARY: &str = "tectonics.boundary_class";

/// Every published plane a `MaterialEvaluator` for `model` reads, in a stable order: the
/// elevation, the published optional synthesis planes, then extension channels.
pub fn synthesis_field_names(model: &ReadModel) -> Vec<String> {
    let mut names = vec!["surface.elevation_m".to_string()];
    for name in SYNTHESIS_OPTIONAL_FIELDS {
        if let Ok(desc) = model.field_catalog.get_by_name(name)
            && model.fields.contains_key(&desc.id)
        {
            names.push(name.to_string());
        }
    }
    for ch in &model.spec.extension_channels {
        if !names.contains(&ch.field_name) {
            names.push(ch.field_name.clone());
        }
    }
    names
}

fn published(model: &ReadModel, name: &str) -> bool {
    model
        .field_catalog
        .get_by_name(name)
        .is_ok_and(|d| model.fields.contains_key(&d.id))
}

/// Which process-conditioned synthesis terms run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SynthesisConfig {
    /// Multi-scale relief amplification conditioned on process weights.
    pub amplification: bool,
    /// Lakes, rivers, glacial ice sheets and playas in voxels.
    pub inland_water: bool,
    /// Domain-warped categorical cell selection (no square strata and rock borders).
    pub smooth_borders: bool,
    /// Cave propensity by host lithology and karst / volcanic landforms.
    pub lithology_caves: bool,
}

impl SynthesisConfig {
    /// The pre-process evaluator: macro field plus the 120 m detail noise.
    pub const LEGACY: Self = Self {
        amplification: false,
        inland_water: false,
        smooth_borders: false,
        lithology_caves: false,
    };
    /// Every conditioned term (each still needs its process plane to have an effect).
    pub const FULL: Self = Self {
        amplification: true,
        inland_water: true,
        smooth_borders: true,
        lithology_caves: true,
    };

    /// `FULL` when the model publishes any coupled-engine process plane, else `LEGACY`.
    pub fn for_model(model: &ReadModel) -> Self {
        if PROCESS_FIELDS.iter().any(|n| published(model, n)) {
            Self::FULL
        } else {
            Self::LEGACY
        }
    }

    pub fn any(self) -> bool {
        self.amplification || self.inland_water || self.smooth_borders || self.lithology_caves
    }
}

// Amplitudes (m) of the amplification terms before slope caps.
const ALPINE_AMP_M: f64 = 1_400.0;
const ALPINE_WAVELENGTH_M: f64 = 14_000.0;
const TROUGH_DEPTH_M: f64 = 420.0;
const TROUGH_WAVELENGTH_M: f64 = 36_000.0;
const VALLEY_DEPTH_M: f64 = 260.0;
const VALLEY_WAVELENGTH_M: f64 = 22_000.0;
const GULLY_AMP_M: f64 = 45.0;
const GULLY_WAVELENGTH_M: f64 = 2_400.0;
const SCARP_AMP_M: f64 = 280.0;
const SCARP_WAVELENGTH_M: f64 = 9_000.0;
const TERRACE_STEP_M: f64 = 70.0;
/// Largest realized slope (blocks up per block across) an amplification octave may reach.
const MAX_APPARENT_SLOPE: f64 = 1.1;

/// Upper bounds of the amplification offset, for conservative surface envelopes.
pub(super) const AMP_POS_MAX_M: f64 = 0.5 * ALPINE_AMP_M + GULLY_AMP_M + 0.5 * SCARP_AMP_M;
pub(super) const AMP_NEG_MAX_M: f64 = 0.5 * ALPINE_AMP_M
    + TROUGH_DEPTH_M
    + VALLEY_DEPTH_M
    + GULLY_AMP_M
    + 0.5 * SCARP_AMP_M
    + TERRACE_STEP_M;

/// Lake cells need at least this depth (m).
const LAKE_MIN_DEPTH_M: f64 = 0.25;
/// Ice sheets need at least this thickness (m).
const ICE_MIN_M: f64 = 0.5;
/// Rivers need at least this discharge (m^3/s).
const RIVER_MIN_Q: f64 = 150.0;
/// Playas need at least this evaporite thickness (m).
const PLAYA_MIN_M: f64 = 0.1;
/// Deepest river channel (blocks), for envelopes.
pub(super) const RIVER_MAX_DEPTH_BLOCKS: f64 = 6.0;

/// Per-cell process weights, precomputed once per evaluator.
pub(super) struct DerivedPlanes {
    pub relief_m: Vec<f32>,
    pub orogen: Vec<f32>,
    pub rift: Vec<f32>,
    pub glacial: Vec<f32>,
    pub fluvial: Vec<f32>,
    pub sediment_m: Vec<f32>,
    pub contrast: Vec<f32>,
}

/// Per-cell inland water inputs (masked lake level and depth).
pub(super) struct WaterPlanes {
    pub ice_m: Option<Vec<f32>>,
    pub lake_mask: Option<Vec<f32>>,
    pub lake_level_m: Option<Vec<f32>>,
    pub lake_depth_m: Option<Vec<f32>>,
    pub discharge: Option<Vec<f32>>,
    pub evaporite_m: Option<Vec<f32>>,
}

/// Blended process weights of one column.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ColumnProcess {
    pub relief_m: f64,
    pub orogen: f64,
    pub rift: f64,
    pub glacial: f64,
    pub fluvial: f64,
    pub sediment_m: f64,
    pub contrast: f64,
}

/// Blended inland water inputs of one column.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ColumnWater {
    pub ice_m: f64,
    pub lake_presence: f64,
    pub lake_level_m: f64,
    pub lake_depth_m: f64,
    pub discharge: f64,
    pub evaporite_m: f64,
}

/// Inland water body in a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InlandWater {
    Lake,
    River,
    Glacier,
    Cenote,
}

/// Result of shaping one column's bed and inland fill.
#[derive(Clone, Copy, Debug)]
pub(super) struct ShapedWater {
    pub bed_m: f64,
    /// Elevation (m) of the fill surface (water level, or the ice sheet top).
    pub fill_m: Option<f64>,
    pub kind: Option<InlandWater>,
    /// Evaporite cap thickness (m) on a playa floor.
    pub playa_m: f64,
}

pub(super) fn plane_value(buf: &FieldBuffer, idx: usize) -> f64 {
    match buf {
        FieldBuffer::F32(v) => v[idx] as f64,
        FieldBuffer::F64(v) => v[idx],
        FieldBuffer::U16(v) => v[idx] as f64,
        FieldBuffer::U32(v) => v[idx] as f64,
    }
}

/// Material families relevant to caves and terraces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaveClass {
    Karst,
    Evaporite,
    Volcanic,
    Clastic,
    Crystalline,
    Loose,
}

pub(super) fn cave_class(catalog: &MaterialCatalog, id: MaterialId) -> CaveClass {
    let Some(m) = catalog.materials.get(id.0 as usize) else {
        return CaveClass::Crystalline;
    };
    let key = m.key.rsplit(':').next().unwrap_or(&m.key);
    if matches!(
        key,
        "limestone" | "dolostone" | "chalk" | "marble" | "travertine" | "carbonatite"
    ) {
        CaveClass::Karst
    } else if matches!(key, "gypsum" | "halite" | "anhydrite") {
        CaveClass::Evaporite
    } else if m.family == "volcanic" {
        CaveClass::Volcanic
    } else if m.family == "unconsolidated" || m.family == "ice" {
        CaveClass::Loose
    } else if m.family.contains("sedimentary") {
        CaveClass::Clastic
    } else {
        CaveClass::Crystalline
    }
}

/// Cave threshold shift for a host class (negative = more caves).
pub(super) fn cave_threshold_shift(class: CaveClass) -> f64 {
    match class {
        CaveClass::Karst => -0.11,
        CaveClass::Evaporite => -0.06,
        CaveClass::Volcanic => -0.04,
        CaveClass::Clastic => 0.02,
        CaveClass::Crystalline => 0.08,
        CaveClass::Loose => 1.0,
    }
}

/// Immutable landscape synthesis state of one evaluator.
pub(super) struct Landscape {
    pub config: SynthesisConfig,
    pub derived: Option<DerivedPlanes>,
    pub water: WaterPlanes,
    seed: u64,
    radius_m: f64,
    m_nominal: f64,
    land_m: f64,
    alpine_octaves: u32,
    alpine_cap: f64,
    trough_cap: f64,
    valley_cap: f64,
    gully_cap: f64,
    scarp_cap: f64,
    river_wavelength_m: f64,
    pub cell_angle: f64,
    pub halite: Option<MaterialId>,
    pub cave_classes: Vec<CaveClass>,
}

/// Amplitude factor so an octave of wavelength `wavelength_m` and peak-to-trough `amp_m` stays
/// under the realized slope cap.
fn slope_cap(wavelength_m: f64, amp_m: f64, m_nominal: f64, land_m: f64) -> f64 {
    let half_blocks = 0.5 * wavelength_m / m_nominal;
    let amp_blocks = amp_m / land_m;
    (MAX_APPARENT_SLOPE * half_blocks / amp_blocks).min(1.0)
}

impl Landscape {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        model: &ReadModel,
        config: SynthesisConfig,
        run_seed: u64,
        m_nominal: f64,
        land_m: f64,
        neighbours: &dyn Fn(usize) -> [usize; 4],
        elevation: &FieldBuffer,
        temperature: Option<&FieldBuffer>,
    ) -> Self {
        let cells = model.cell_count();
        let n = model.face_res as f64;
        let radius_m = model.body_params.radius_m;
        let plane = |name: &str| -> Option<&FieldBuffer> {
            let id: FieldId = model.field_catalog.get_by_name(name).ok()?.id;
            let p = model.fields.get(&id)?;
            (p.buffer.len() == cells).then_some(&p.buffer)
        };
        let f32_plane = |name: &str| -> Option<Vec<f32>> {
            let b = plane(name)?;
            Some((0..cells).map(|c| plane_value(b, c) as f32).collect())
        };
        let elev = |c: usize| plane_value(elevation, c);
        let catalog = &model.material_catalog;
        let cave_classes = (0..catalog.materials.len())
            .map(|i| cave_class(catalog, MaterialId(i as u16)))
            .collect();

        let derived = config.amplification.then(|| {
            let discharge = plane(DISCHARGE);
            let ice = plane(ICE);
            let boundary = plane(BOUNDARY);
            let runoff = plane(RUNOFF);
            let mut relief_m = vec![0f32; cells];
            let mut orogen0 = vec![0f32; cells];
            let mut rift0 = vec![0f32; cells];
            let mut glacial = vec![0f32; cells];
            let mut fluvial = vec![0f32; cells];
            let mut sediment_m = vec![0f32; cells];
            let mut contrast = vec![0f32; cells];
            for c in 0..cells {
                let e = elev(c);
                let nb = neighbours(c);
                relief_m[c] = nb.iter().map(|&k| (elev(k) - e).abs()).fold(0.0, f64::max) as f32;
                if let Some(b) = boundary {
                    let (o, r) = match plane_value(b, c) as u16 {
                        4 => (1.0, 0.0),
                        2 => (0.7, 0.0),
                        5 => (0.0, 1.0),
                        3 => (0.0, 0.6),
                        1 => (0.0, 0.5),
                        _ => (0.0, 0.0),
                    };
                    orogen0[c] = o;
                    rift0[c] = r;
                }
                let ice_m = ice.map_or(0.0, |b| plane_value(b, c));
                let temp = temperature.map_or(288.0, |b| plane_value(b, c));
                glacial[c] = smoothstep(0.0, 300.0, ice_m)
                    .max(smoothstep(273.0, 262.0, temp) * smoothstep(400.0, 2_200.0, e))
                    as f32;
                let q = discharge.map_or(0.0, |b| plane_value(b, c).max(0.0));
                let wet = runoff.map_or(0.0, |b| smoothstep(1e-9, 2e-8, plane_value(b, c)));
                fluvial[c] = smoothstep(1.3, 4.0, log10(1.0 + q)).max(0.6 * wet) as f32;
                // Sedimentary cover: surviving top units of sedimentary families.
                let stack = &model.strata[c];
                let live = &stack.units[..stack.truncation_index.min(stack.units.len())];
                let mut sed = 0.0;
                let mut ero: Vec<f64> = Vec::new();
                for u in live.iter().rev() {
                    let t = f64::from(u.remaining_thickness_m);
                    if t <= 0.0 {
                        continue;
                    }
                    let Some(m) = catalog.materials.get(u.material_id.0 as usize) else {
                        break;
                    };
                    if ero.len() < 2 && ero.last().is_none_or(|&x| x != f64::from(m.erodibility)) {
                        ero.push(f64::from(m.erodibility).max(1e-3));
                    }
                    if m.family.contains("sedimentary") || m.family == "unconsolidated" {
                        sed += t;
                    } else {
                        break;
                    }
                }
                sediment_m[c] = sed as f32;
                if let [a, b] = ero[..] {
                    let ratio = if a > b { a / b } else { b / a };
                    contrast[c] = smoothstep(1.0, 4.0, ratio) as f32;
                }
            }
            // Dilate boundary belts one ring so belts are wider than a single cell.
            let dilate = |src: &[f32]| -> Vec<f32> {
                (0..cells)
                    .map(|c| {
                        neighbours(c)
                            .iter()
                            .fold(src[c], |m, &k| m.max(0.55 * src[k]))
                    })
                    .collect()
            };
            DerivedPlanes {
                relief_m,
                orogen: dilate(&orogen0),
                rift: dilate(&rift0),
                glacial,
                fluvial,
                sediment_m,
                contrast,
            }
        });

        let water = if config.inland_water {
            let lake = f32_plane(LAKE);
            let (lake_mask, lake_level_m, lake_depth_m) = match &lake {
                Some(d) => {
                    let mask: Vec<f32> = d
                        .iter()
                        .map(|&x| {
                            if f64::from(x) > LAKE_MIN_DEPTH_M {
                                1.0
                            } else {
                                0.0
                            }
                        })
                        .collect();
                    let level = (0..cells)
                        .map(|c| ((elev(c) + f64::from(d[c])) * f64::from(mask[c])) as f32)
                        .collect();
                    let depth = (0..cells).map(|c| d[c] * mask[c]).collect();
                    (Some(mask), Some(level), Some(depth))
                }
                None => (None, None, None),
            };
            WaterPlanes {
                ice_m: f32_plane(ICE),
                lake_mask,
                lake_level_m,
                lake_depth_m,
                discharge: f32_plane(DISCHARGE),
                evaporite_m: f32_plane(EVAPORITE),
            }
        } else {
            WaterPlanes {
                ice_m: None,
                lake_mask: None,
                lake_level_m: None,
                lake_depth_m: None,
                discharge: None,
                evaporite_m: None,
            }
        };

        // Octaves stop where the wavelength falls under three realized blocks.
        let mut alpine_octaves = 0;
        let mut w = ALPINE_WAVELENGTH_M;
        while alpine_octaves < 6 && w >= 3.0 * m_nominal {
            alpine_octaves += 1;
            w *= 0.5;
        }
        let cell_m = std::f64::consts::FRAC_PI_2 * radius_m / n;
        Self {
            config,
            derived,
            water,
            seed: splitmix64(run_seed ^ 0xA3F1_1A9D_0C0F_FEE5),
            radius_m,
            m_nominal,
            land_m,
            alpine_octaves,
            alpine_cap: slope_cap(ALPINE_WAVELENGTH_M, ALPINE_AMP_M, m_nominal, land_m),
            trough_cap: slope_cap(TROUGH_WAVELENGTH_M, TROUGH_DEPTH_M, m_nominal, land_m),
            valley_cap: slope_cap(VALLEY_WAVELENGTH_M, VALLEY_DEPTH_M, m_nominal, land_m),
            gully_cap: slope_cap(GULLY_WAVELENGTH_M, GULLY_AMP_M, m_nominal, land_m),
            scarp_cap: slope_cap(SCARP_WAVELENGTH_M, SCARP_AMP_M, m_nominal, land_m),
            river_wavelength_m: (1.4 * cell_m).max(30_000.0),
            cell_angle: std::f64::consts::FRAC_PI_2 / n,
            halite: catalog
                .resolve("halite")
                .or_else(|_| catalog.resolve("gypsum"))
                .ok(),
            cave_classes,
        }
    }

    fn noise_point(&self, dir: [f64; 3], wavelength_m: f64) -> [f64; 3] {
        scale3(dir, self.radius_m / wavelength_m)
    }

    /// Domain-warped direction used for categorical cell selection (about 0.18 cell).
    pub fn dithered_dir(&self, dir: [f64; 3]) -> [f64; 3] {
        let p = scale3(dir, 2.0 / self.cell_angle);
        let s = self.seed ^ 0xD17E_D17E;
        let a = 0.18 * self.cell_angle;
        [
            dir[0] + a * fbm3(s, p, 2),
            dir[1] + a * fbm3(s.wrapping_add(17), p, 2),
            dir[2] + a * fbm3(s.wrapping_add(41), p, 2),
        ]
    }

    /// Process-conditioned relief offset (m) added to the macro elevation `e_pre`.
    pub fn amplify(&self, dir: [f64; 3], e_pre: f64, p: &ColumnProcess, dip_offset_m: f64) -> f64 {
        let land = smoothstep(0.0, 60.0, e_pre);
        let mut a = 0.0;
        let roughness = 0.35 + 0.65 * smoothstep(40.0, 900.0, p.relief_m);

        // Alpine ridged multifractal, sharpened into horns and aretes by glaciation.
        let alpine = land
            * smoothstep(600.0, 3_200.0, e_pre)
            * (0.3 + 0.7 * p.orogen.max(0.8 * p.glacial))
            * roughness
            * self.alpine_cap;
        if alpine > 0.0 {
            let ridge = ridged3(
                self.seed,
                self.noise_point(dir, ALPINE_WAVELENGTH_M),
                self.alpine_octaves.max(1),
                1.0 + p.glacial,
            );
            a += ALPINE_AMP_M * alpine * (ridge - 0.5);
        }
        // Glacial U-troughs: flat floors and steep walls along warped valley lines.
        let trough_w = land * p.glacial * smoothstep(300.0, 1_500.0, e_pre) * self.trough_cap;
        if trough_w > 0.0 {
            let n = value_noise3(
                self.seed ^ 0x7120_u64,
                self.noise_point(dir, TROUGH_WAVELENGTH_M),
            )
            .abs();
            let t = (n / 0.16).min(1.0);
            let u = 1.0 - t * t * t * t;
            a -= (TROUGH_DEPTH_M * trough_w * u).min(0.7 * e_pre.max(0.0));
        }
        // Fluvial V-valleys and gullies scaled by discharge and slope.
        let fluvial = land * p.fluvial * (0.25 + 0.75 * smoothstep(20.0, 600.0, p.relief_m));
        if fluvial > 0.0 {
            let n = value_noise3(
                self.seed ^ 0xF1_0F1A_u64,
                self.noise_point(dir, VALLEY_WAVELENGTH_M),
            )
            .abs();
            let v = (1.0 - n / 0.22).max(0.0);
            a -= (VALLEY_DEPTH_M * fluvial * self.valley_cap * v * v).min(0.6 * e_pre.max(0.0));
            a += GULLY_AMP_M
                * fluvial
                * self.gully_cap
                * fbm3(
                    self.seed ^ 0x6011_u64,
                    self.noise_point(dir, GULLY_WAVELENGTH_M),
                    2,
                );
        }
        // Fault-block scarps near rifts, transforms and ridges (also submarine).
        let scarp = p.rift * (land + (1.0 - land) * 0.6) * self.scarp_cap;
        if scarp > 0.0 {
            let n = value_noise3(
                self.seed ^ 0x5CA4_u64,
                self.noise_point(dir, SCARP_WAVELENGTH_M),
            );
            a += SCARP_AMP_M * scarp * (smoothstep(-0.08, 0.08, n) - 0.5);
        }
        // Caprock terraces where sedimentary cover with an erodibility contrast is dissected.
        let terrace = land
            * smoothstep(50.0, 600.0, p.sediment_m)
            * p.contrast
            * (0.4 + 0.6 * p.fluvial.max(smoothstep(40.0, 600.0, p.relief_m)));
        if terrace > 0.0 {
            let h = (e_pre + a + 0.15 * dip_offset_m) / TERRACE_STEP_M;
            let k = h.floor();
            let target = k + smoothstep(0.72, 1.0, h - k);
            a += terrace * (target - h) * TERRACE_STEP_M;
        }
        a
    }

    /// Shapes the bed and inland fill of one column. `e_pre` is the smooth macro surface,
    /// `bed_m` the amplified bed with landforms, `cenote_level_m` a landform pit-lake level.
    /// Precedence: glacier, cenote, lake (with its shore), then playa and rivers.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_water(
        &self,
        dir: [f64; 3],
        e_pre: f64,
        bed_m: f64,
        w: &ColumnWater,
        has_fluid: bool,
        cenote_level_m: Option<f64>,
    ) -> ShapedWater {
        let mut out = ShapedWater {
            bed_m,
            fill_m: None,
            kind: None,
            playa_m: 0.0,
        };
        let above_sea = |e: f64| !has_fluid || e > 0.0;
        // Glacial ice sheet on the bed.
        if w.ice_m > ICE_MIN_M && above_sea(bed_m) {
            out.fill_m = Some(bed_m + w.ice_m);
            out.kind = Some(InlandWater::Glacier);
            return out;
        }
        // Cenote pit lake.
        if let Some(level) = cenote_level_m
            && above_sea(bed_m)
            && level > bed_m
        {
            out.fill_m = Some(level);
            out.kind = Some(InlandWater::Cenote);
            return out;
        }
        // Lakes at their spill level with a contained shore: a lid caps the terrain toward the
        // shore, a one-block berm contains the water, and the floor deepens inward.
        let s = w.lake_presence;
        if s > 0.15 && above_sea(w.lake_level_m) {
            let level = w.lake_level_m;
            let bank = self.land_m;
            if s < 0.5 {
                let t = smoothstep(0.15, 0.5, s);
                let lid = level + bank + 600.0 * (1.0 / t.max(1e-6) - 1.0);
                let b1 = bed_m.min(lid);
                let berm = level + bank;
                out.bed_m = b1.max(b1 + (berm - b1).max(0.0) * t);
                return out;
            }
            let depth = w.lake_depth_m.max(2.0 * bank) * smoothstep(0.5, 0.85, s);
            out.bed_m = bed_m.min(level - depth);
            if out.bed_m < level {
                out.fill_m = Some(level);
                out.kind = Some(InlandWater::Lake);
            }
            return out;
        }
        // Playas: flatten toward the macro surface and cap with evaporite.
        if w.evaporite_m > PLAYA_MIN_M && above_sea(e_pre) {
            let f = smoothstep(PLAYA_MIN_M, 1.0, w.evaporite_m);
            out.bed_m = bed_m + (e_pre - bed_m) * f;
            out.playa_m = (w.evaporite_m.max(self.land_m)).min(60.0);
        }
        // Incised, noise-warped rivers with hydraulic-geometry width (Q^0.4) and depth (Q^0.3):
        // a trunk family at about the macro cell scale and a tributary family at a fifth of it.
        let ground = out.bed_m;
        let floor_limit = if has_fluid {
            0.5 * self.land_m
        } else {
            f64::MIN
        };
        for (wavelength, share, salt) in [
            (self.river_wavelength_m, 1.0, 0x41BE_u64),
            (0.2 * self.river_wavelength_m, 0.15, 0x41BF_u64),
        ] {
            let q = w.discharge * share;
            if q <= RIVER_MIN_Q || ground <= 2.0 * self.land_m {
                continue;
            }
            let p = self.noise_point(dir, wavelength);
            let warp_seed = self.seed ^ salt.rotate_left(17);
            let p2 = scale3(p, 2.0);
            let pw = [
                p[0] + 0.55 * fbm3(warp_seed, p2, 2),
                p[1] + 0.55 * fbm3(warp_seed.wrapping_add(1), p2, 2),
                p[2] + 0.55 * fbm3(warp_seed.wrapping_add(2), p2, 2),
            ];
            let n = value_noise3(self.seed ^ salt, pw).abs();
            // |grad n| is about 1.2 per wavelength, so |n| maps to a distance in metres.
            let dist_m = n * wavelength / 1.2;
            let ramp = smoothstep(RIVER_MIN_Q, 2_000.0, q);
            let half_m = (4.0 * powf(q, 0.4)).max((1.5 + 2.5 * ramp) * self.m_nominal);
            let t = dist_m / half_m;
            if t >= 1.0 {
                continue;
            }
            let level = ground - self.land_m;
            let depth_blocks = (0.3 * powf(q, 0.3) / self.land_m)
                .max(2.0 + 2.0 * ramp)
                .min(RIVER_MAX_DEPTH_BLOCKS);
            let depth_m = (depth_blocks * self.land_m).min(level - floor_limit);
            if level <= floor_limit || depth_m <= 0.0 {
                continue;
            }
            out.bed_m = out.bed_m.min(level - depth_m * (1.0 - t * t));
            if out.bed_m < level {
                out.fill_m = Some(level);
                out.kind = Some(InlandWater::River);
                out.playa_m = 0.0;
            }
            break;
        }
        out
    }
}
