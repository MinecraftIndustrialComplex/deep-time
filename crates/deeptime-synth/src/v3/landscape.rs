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
//!   and flattened playas with an evaporite cap. The ice surface obeys the same realized slope
//!   cap as the relief octaves: it climbs from the ice margin and from the shore no faster than
//!   `MAX_APPARENT_SLOPE` blocks per block, so a sheet thinner than its published thickness
//!   stands on a small world and no ice wall stands on any coast ([`Landscape::realized_ice_m`]).
//!   A lake whose shore berm cannot be built under that cap is not realized on that world.
//!
//! Everything uses [`super::math`] only (D-07).

use super::math::{
    angle_between, cross3, dot3, fbm3, log10, norm3, powf, ridged3, scale3, sin, smoothstep,
    splitmix64, sub3, unit3, value_noise3,
};
use super::projection::cell_center_dir;
use deeptime_model::{FieldBuffer, FieldId, MaterialCatalog, MaterialId, ReadModel};

/// Optional `ReadModel` planes the reference evaluator reads (besides the required
/// `surface.elevation_m` and the extension channels). A slim client pack must keep every plane of
/// this list that its source publishes, or it synthesizes a different world.
pub const SYNTHESIS_OPTIONAL_FIELDS: [&str; 11] = [
    "surface.rock_id",
    "climate.mean_temp_k",
    "hydrology.discharge_m3_s",
    "hydrology.downstream_cell",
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
pub(super) const DOWNSTREAM: &str = "hydrology.downstream_cell";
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

// Amplitudes (m) of the amplification terms before slope & Nyquist caps.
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
/// Minimum wavelength in realized blocks for a procedural term to begin appearing (Nyquist
/// guard: smooth fade from 4 blocks to 8 blocks, strictly zero below 4 blocks).
pub(super) const NYQUIST_MIN_BLOCKS: f64 = 4.0;
pub(super) const NYQUIST_FULL_BLOCKS: f64 = 8.0;

/// Smooth Nyquist band-limit factor in `[0, 1]`, strictly zero when `wavelength_m < 4 * m_nominal`.
#[inline]
pub(super) fn nyquist_fade(wavelength_m: f64, m_nominal: f64) -> f64 {
    smoothstep(NYQUIST_MIN_BLOCKS, NYQUIST_FULL_BLOCKS, wavelength_m / m_nominal)
}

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
/// Width (cells) of the shore band a lake's berm spans: lake presence 0.5 down to 0.15.
const LAKE_BERM_BAND_CELLS: f64 = 0.35;
/// Margin distance (cells) recorded for an ice sheet with no margin at all (a frozen-over world).
const NO_ICE_MARGIN_CELLS: f32 = 1.0e6;
/// Margin distances (cells) over which the shore limit on the ice thickness lets go.
const SHORE_ICE_BAND_CELLS: (f64, f64) = (1.0, 3.0);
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
    /// Edge-neighbour steps from each ice cell to the nearest cell without ice or under the sea
    /// (0 outside the ice).
    pub ice_margin_cells: Option<Vec<f32>>,
    /// Ice thickness allowed per metre of bed elevation next to the margin: the gain that keeps
    /// the ice surface under the realized slope cap on the cell's own macro gradient and on the
    /// block-to-block detail relief.
    pub ice_shore_gain: Option<Vec<f32>>,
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
    pub ice_margin_cells: f64,
    pub ice_shore_gain: f64,
    pub lake_presence: f64,
    pub lake_level_m: f64,
    pub lake_depth_m: f64,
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

/// One routed river reach connecting macro cell `c` to its downstream receiver `r` with a
/// strictly monotonic downhill water surface and continuous meander centerline.
#[derive(Clone, Copy, Debug)]
struct RiverSegment {
    p_up: [f64; 3],
    /// Unit tangent along the reach from `p_up` toward `p_dn`.
    u_hat: [f64; 3],
    /// Unit tangent perpendicular to `u_hat` on the sphere (`cross(p_up, u_hat)`).
    v_hat: [f64; 3],
    seg_len_m: f64,
    z_up: f64,
    z_dn: f64,
    half_m: f64,
    depth_m: f64,
    meander_amp_m: f64,
    phase1: f64,
    phase2: f64,
}

/// Compact O(1)-lookup index of routed river reaches per macro cell.
#[derive(Default)]
struct RiverNetwork {
    segments: Vec<RiverSegment>,
    /// Start/end range in `cell_indices` for each macro cell `c` (`len == cells + 1` or empty).
    cell_offsets: Vec<u32>,
    cell_indices: Vec<u32>,
}

/// Immutable landscape synthesis state of one evaluator.
pub(super) struct Landscape {
    pub config: SynthesisConfig,
    pub derived: Option<DerivedPlanes>,
    pub water: WaterPlanes,
    rivers: RiverNetwork,
    seed: u64,
    radius_m: f64,
    land_m: f64,
    alpine_octaves: u32,
    alpine_cap: f64,
    trough_cap: f64,
    valley_cap: f64,
    gully_cap: f64,
    scarp_cap: f64,
    /// Realized width of one macro cell (blocks).
    cell_blocks: f64,
    pub cell_angle: f64,
    pub halite: Option<MaterialId>,
    pub cave_classes: Vec<CaveClass>,
}

/// Amplitude factor so an octave of wavelength `wavelength_m` and peak-to-trough `amp_m` stays
/// strictly below Nyquist (`>= 4` realized blocks) and under the realized slope cap.
fn slope_cap(wavelength_m: f64, amp_m: f64, m_nominal: f64, land_m: f64) -> f64 {
    let nyq = nyquist_fade(wavelength_m, m_nominal);
    if nyq <= 0.0 {
        return 0.0;
    }
    let half_blocks = 0.5 * wavelength_m / m_nominal;
    let amp_blocks = amp_m / land_m;
    nyq * (MAX_APPARENT_SLOPE * half_blocks / amp_blocks).min(1.0)
}

/// [`Landscape::realized_ice_m`] for a world where one macro cell of ice-margin distance allows
/// `run_m` metres of ice (the slope cap times the realized cell width).
fn ice_thickness_m(w: &ColumnWater, bed_m: f64, run_m: f64, has_sea: bool) -> f64 {
    let ice = w.ice_m.min(run_m * w.ice_margin_cells);
    if !has_sea {
        return ice;
    }
    let (near, far) = SHORE_ICE_BAND_CELLS;
    let inland = smoothstep(near, far, w.ice_margin_cells);
    ice.min(w.ice_shore_gain * bed_m.max(0.0) + ice * inland)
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

        let cell_m = std::f64::consts::FRAC_PI_2 * radius_m / n;
        let cell_blocks = cell_m / m_nominal;
        let water = if config.inland_water {
            let ice = f32_plane(ICE);
            let has_sea = model.spec.ocean_water_mass_kg > 0.0;
            let (ice_margin_cells, ice_shore_gain) = match &ice {
                Some(ice) => {
                    // Breadth-first steps from every cell without ice, or under the sea.
                    let mut dist = vec![NO_ICE_MARGIN_CELLS; cells];
                    let mut frontier: Vec<usize> = (0..cells)
                        .filter(|&c| f64::from(ice[c]) <= ICE_MIN_M || (has_sea && elev(c) <= 0.0))
                        .collect();
                    for &c in &frontier {
                        dist[c] = 0.0;
                    }
                    let mut steps = 0.0f32;
                    while !frontier.is_empty() {
                        steps += 1.0;
                        let mut next = Vec::new();
                        for c in frontier {
                            for k in neighbours(c) {
                                if dist[k] == NO_ICE_MARGIN_CELLS {
                                    dist[k] = steps;
                                    next.push(k);
                                }
                            }
                        }
                        frontier = next;
                    }
                    // The bed climbs from the shore by the cell's macro gradient and, block to
                    // block, by the band-limited sub-cell detail relief. The ice may add the slope
                    // cap on top of whichever is steeper.
                    let run_m = MAX_APPARENT_SLOPE * cell_blocks * land_m;
                    let detail_nyq =
                        nyquist_fade(super::evaluator::DETAIL_WAVELENGTH_M, m_nominal);
                    let detail_m = super::evaluator::DETAIL_AMPLITUDE_M
                        * detail_nyq
                        * (std::f64::consts::TAU * m_nominal
                            / super::evaluator::DETAIL_WAVELENGTH_M)
                            .min(1.0);
                    let rough_gain = if detail_m > 1e-6 {
                        MAX_APPARENT_SLOPE * land_m / detail_m
                    } else {
                        f64::INFINITY
                    };
                    let gain = (0..cells)
                        .map(|c| {
                            let e = elev(c);
                            let relief = neighbours(c)
                                .iter()
                                .map(|&k| (elev(k) - e).abs())
                                .fold(1.0, f64::max);
                            (run_m / relief).min(rough_gain) as f32
                        })
                        .collect();
                    (Some(dist), Some(gain))
                }
                None => (None, None),
            };
            let lake = f32_plane(LAKE);
            let (lake_mask, lake_level_m, lake_depth_m) = match &lake {
                Some(d) => {
                    let mut mask: Vec<f32> = d
                        .iter()
                        .map(|&x| {
                            if f64::from(x) > LAKE_MIN_DEPTH_M {
                                1.0
                            } else {
                                0.0
                            }
                        })
                        .collect();
                    // A lake stands behind a shore berm that climbs from the natural ground,
                    // about halfway to each neighbour without a lake, up to the water level
                    // across `LAKE_BERM_BAND_CELLS`. Where that berm would have to be steeper
                    // than the realized slope cap (a lake perched kilometres above a neighbour
                    // on a world whose cells are a few blocks wide) the lake cannot be held, and
                    // it would stand as a tower of water. Such a cell keeps its ground and loses
                    // its lake; dropping it can expose its lake neighbours, so repeat.
                    let berm_m = MAX_APPARENT_SLOPE * LAKE_BERM_BAND_CELLS * cell_blocks * land_m;
                    loop {
                        let dropped: Vec<usize> = (0..cells)
                            .filter(|&c| {
                                mask[c] > 0.0 && {
                                    let level = elev(c) + f64::from(d[c]);
                                    neighbours(c).iter().any(|&k| {
                                        mask[k] == 0.0 && level - 0.5 * (elev(c) + elev(k)) > berm_m
                                    })
                                }
                            })
                            .collect();
                        if dropped.is_empty() {
                            break;
                        }
                        for c in dropped {
                            mask[c] = 0.0;
                        }
                    }
                    let level = (0..cells)
                        .map(|c| ((elev(c) + f64::from(d[c])) * f64::from(mask[c])) as f32)
                        .collect();
                    let depth = (0..cells).map(|c| d[c] * mask[c]).collect();
                    (Some(mask), Some(level), Some(depth))
                }
                None => (None, None, None),
            };
            WaterPlanes {
                ice_m: ice,
                ice_margin_cells,
                ice_shore_gain,
                lake_mask,
                lake_level_m,
                lake_depth_m,
                discharge: f32_plane(DISCHARGE),
                evaporite_m: f32_plane(EVAPORITE),
            }
        } else {
            WaterPlanes {
                ice_m: None,
                ice_margin_cells: None,
                ice_shore_gain: None,
                lake_mask: None,
                lake_level_m: None,
                lake_depth_m: None,
                discharge: None,
                evaporite_m: None,
            }
        };

        let seed = splitmix64(run_seed ^ 0xA3F1_1A9D_0C0F_FEE5);
        let rivers = if config.inland_water {
            build_river_network(
                model.face_res,
                radius_m,
                m_nominal,
                land_m,
                cell_m,
                seed,
                model.spec.ocean_water_mass_kg > 0.0,
                neighbours,
                &elev,
                water.discharge.as_deref(),
                plane(DOWNSTREAM),
                water.ice_m.as_deref(),
                water.lake_mask.as_deref(),
            )
        } else {
            RiverNetwork::default()
        };

        // Octaves strictly stop below the Nyquist floor (4 realized blocks); never force an
        // unresolved octave with `.max(1)`.
        let mut alpine_octaves = 0;
        let mut w = ALPINE_WAVELENGTH_M;
        while alpine_octaves < 6 && w >= NYQUIST_MIN_BLOCKS * m_nominal {
            alpine_octaves += 1;
            w *= 0.5;
        }
        Self {
            config,
            derived,
            water,
            rivers,
            seed,
            radius_m,
            land_m,
            alpine_octaves,
            alpine_cap: slope_cap(ALPINE_WAVELENGTH_M, ALPINE_AMP_M, m_nominal, land_m),
            trough_cap: slope_cap(TROUGH_WAVELENGTH_M, TROUGH_DEPTH_M, m_nominal, land_m),
            valley_cap: slope_cap(VALLEY_WAVELENGTH_M, VALLEY_DEPTH_M, m_nominal, land_m),
            gully_cap: slope_cap(GULLY_WAVELENGTH_M, GULLY_AMP_M, m_nominal, land_m),
            scarp_cap: slope_cap(SCARP_WAVELENGTH_M, SCARP_AMP_M, m_nominal, land_m),
            cell_blocks,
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

    /// Domain-warped direction used for categorical cell selection (faded out on very coarse worlds).
    pub fn dithered_dir(&self, dir: [f64; 3]) -> [f64; 3] {
        let fade = smoothstep(2.0, 6.0, self.cell_blocks);
        if fade <= 0.0 {
            return dir;
        }
        let p = scale3(dir, 2.0 / self.cell_angle);
        let s = self.seed ^ 0xD17E_D17E;
        let a = 0.16 * fade * self.cell_angle;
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
        if alpine > 0.0 && self.alpine_octaves > 0 {
            let ridge = ridged3(
                self.seed,
                self.noise_point(dir, ALPINE_WAVELENGTH_M),
                self.alpine_octaves,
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
            if self.valley_cap > 0.0 {
                let n = value_noise3(
                    self.seed ^ 0xF1_0F1A_u64,
                    self.noise_point(dir, VALLEY_WAVELENGTH_M),
                )
                .abs();
                let v = (1.0 - n / 0.22).max(0.0);
                a -= (VALLEY_DEPTH_M * fluvial * self.valley_cap * v * v)
                    .min(0.6 * e_pre.max(0.0));
            }
            if self.gully_cap > 0.0 {
                a += GULLY_AMP_M
                    * fluvial
                    * self.gully_cap
                    * fbm3(
                        self.seed ^ 0x6011_u64,
                        self.noise_point(dir, GULLY_WAVELENGTH_M),
                        2,
                    );
            }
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
        // Caprock terraces where sedimentary cover with an erodibility contrast is dissected
        // (only when vertical resolution resolves the 70 m bench step without stair-stepping).
        let terrace_nyq = smoothstep(3.0, 6.0, self.cell_blocks);
        let terrace = land
            * terrace_nyq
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

    /// Realized thickness (m) of the ice sheet on a bed at `bed_m`. The published thickness is
    /// bilinear between macro cells, which says nothing about the ice margin inside a cell, and
    /// on a small world one cell is a handful of blocks wide while the sheet is a hundred blocks
    /// thick. Two limits keep the ice surface under the realized slope cap:
    ///
    /// * from the margin: the thickness grows at most `MAX_APPARENT_SLOPE` blocks per block of
    ///   distance to the nearest cell without ice or under the sea;
    /// * at the shore: within `SHORE_ICE_BAND_CELLS` of that margin, on a world with a sea, the
    ///   ice is at most `ice_shore_gain` times the bed's own height above the sea, so it thins to
    ///   nothing exactly where the bed meets the water.
    ///
    /// Both limits lie far above the published thickness wherever a block is small against a
    /// cell, so a large world keeps its ice, except on low ground beside the sea, where the sheet
    /// thins toward the waterline.
    fn realized_ice_m(&self, w: &ColumnWater, bed_m: f64, has_fluid: bool) -> f64 {
        let run_m = MAX_APPARENT_SLOPE * self.cell_blocks * self.land_m;
        ice_thickness_m(w, bed_m, run_m, has_fluid)
    }

    /// Shapes the bed and inland fill of one column. `geo_cell` is the geometric macro cell
    /// containing `dir`, `e_pre` is the smooth surface (the macro field with landforms, before
    /// amplified relief), `bed_m` the amplified bed with landforms, `cenote_level_m` a landform
    /// pit-lake level. Precedence: glacier, cenote, lake (with its shore), then playa and rivers.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_water(
        &self,
        dir: [f64; 3],
        geo_cell: usize,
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
            let ice_m = self.realized_ice_m(w, bed_m, has_fluid);
            if ice_m > ICE_MIN_M {
                out.fill_m = Some(bed_m + ice_m);
                out.kind = Some(InlandWater::Glacier);
                return out;
            }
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
        // Playas: flatten the amplified relief away and cap with evaporite.
        if w.evaporite_m > PLAYA_MIN_M && above_sea(e_pre) {
            let f = smoothstep(PLAYA_MIN_M, 1.0, w.evaporite_m);
            out.bed_m = bed_m + (e_pre - bed_m) * f;
            out.playa_m = (w.evaporite_m.max(self.land_m)).min(60.0);
        }
        // Routed, meandered, bank-contained river valleys following the simulated drainage graph.
        // Water levels are monotonic downhill along each reach and incised strictly below the
        // surrounding smooth valley floor, preventing isolated floating water blocks on hills or
        // small islands.
        if self.rivers.cell_offsets.len() <= geo_cell + 1 {
            return out;
        }
        let start = self.rivers.cell_offsets[geo_cell] as usize;
        let end = self.rivers.cell_offsets[geo_cell + 1] as usize;
        if start == end || e_pre <= 2.0 * self.land_m {
            return out;
        }
        let floor_limit = if has_fluid {
            0.5 * self.land_m
        } else {
            f64::MIN
        };
        let max_valley_cut = (RIVER_MAX_DEPTH_BLOCKS + 2.0) * self.land_m;
        let mut best_water: Option<(f64, f64, f64)> = None;
        for &seg_idx in &self.rivers.cell_indices[start..end] {
            let seg = &self.rivers.segments[seg_idx as usize];
            let delta = sub3(dir, seg.p_up);
            let along_m = dot3(delta, seg.u_hat) * self.radius_m;
            if along_m < -seg.half_m * 3.0 || along_m > seg.seg_len_m + seg.half_m * 3.0 {
                continue;
            }
            let s_clamped = (along_m / seg.seg_len_m).clamp(0.0, 1.0);
            let end_excess = if along_m < 0.0 {
                -along_m
            } else if along_m > seg.seg_len_m {
                along_m - seg.seg_len_m
            } else {
                0.0
            };
            let perp_m = dot3(delta, seg.v_hat) * self.radius_m;
            let env = sin(std::f64::consts::PI * s_clamped);
            let meander_m = if seg.meander_amp_m > 0.0 {
                seg.meander_amp_m
                    * env
                    * (0.65 * sin(std::f64::consts::TAU * s_clamped + seg.phase1)
                        + 0.35 * sin(2.0 * std::f64::consts::TAU * s_clamped + seg.phase2))
            } else {
                0.0
            };
            let lat_m = perp_m - meander_m;
            let dist_m = (lat_m * lat_m + end_excess * end_excess).sqrt();
            let valley_m = 3.0 * seg.half_m;
            if dist_m >= valley_m {
                continue;
            }
            let river_surface_m = seg.z_up + (seg.z_dn - seg.z_up) * s_clamped;
            // Keep the water surface incised strictly below the smooth valley floor and inside
            // the conservative surface envelope so banks always contain the channel.
            let level = river_surface_m
                .min(e_pre - 1.5 * self.land_m)
                .max(e_pre - max_valley_cut);
            if level <= floor_limit {
                continue;
            }
            let bank_m = level + 1.5 * self.land_m;
            if dist_m >= seg.half_m {
                // Smoothly grade flanking terrain down to the riverbank without ever raising it.
                let k = smoothstep(seg.half_m, valley_m, dist_m);
                let graded = bank_m + (out.bed_m - bank_m) * k;
                out.bed_m = out.bed_m.min(graded);
                continue;
            }
            let t = dist_m / seg.half_m;
            let depth_m = seg.depth_m.min(level - floor_limit);
            if depth_m <= 0.0 {
                continue;
            }
            let prof = smoothstep(1.0, 0.35, t);
            if prof * depth_m < 1.25 * self.land_m {
                continue;
            }
            let carved_bed = level - depth_m * prof;
            if best_water.is_none_or(|(best_t, _, _)| t < best_t) {
                best_water = Some((t, carved_bed, level));
            }
        }
        if let Some((_, carved_bed, level)) = best_water {
            out.bed_m = out.bed_m.min(carved_bed);
            if out.bed_m < level {
                out.fill_m = Some(level);
                out.kind = Some(InlandWater::River);
                out.playa_m = 0.0;
            }
        }
        out
    }
}

/// Builds the compact per-cell routed river reach index from `hydrology.downstream_cell` (or
/// steepest-descent downhill routing on `elevation` when `downstream_cell` is absent on a test
/// fixture).
#[allow(clippy::too_many_arguments)]
fn build_river_network(
    face_res: u32,
    radius_m: f64,
    m_nominal: f64,
    land_m: f64,
    cell_m: f64,
    seed: u64,
    has_sea: bool,
    neighbours: &dyn Fn(usize) -> [usize; 4],
    elev: &dyn Fn(usize) -> f64,
    discharge: Option<&[f32]>,
    downstream_buf: Option<&FieldBuffer>,
    ice_m: Option<&[f32]>,
    lake_mask: Option<&[f32]>,
) -> RiverNetwork {
    let Some(discharge) = discharge else {
        return RiverNetwork::default();
    };
    let cells = discharge.len();
    let mut segments = Vec::new();
    let mut per_cell: Vec<Vec<u32>> = vec![Vec::new(); cells];
    let min_seg_len = 6.0 * m_nominal;
    let meander_nyq = nyquist_fade(0.5 * cell_m, m_nominal);

    // Deterministic steepest-descent + flat-plateau BFS fallback when a synthetic fixture omits
    // `hydrology.downstream_cell`, guaranteeing acyclic continuous drainage to lower ground/coast.
    let fallback_receivers: Option<Vec<Option<usize>>> = if downstream_buf.is_none() {
        let mut recv: Vec<Option<usize>> = vec![None; cells];
        let mut queue = std::collections::VecDeque::new();
        for c in 0..cells {
            let z_c = elev(c);
            if has_sea && z_c <= 0.0 {
                queue.push_back(c);
                continue;
            }
            let mut best: Option<(f64, usize)> = None;
            for k in neighbours(c) {
                let zk = elev(k);
                if zk < z_c && best.is_none_or(|(bz, _)| zk < bz) {
                    best = Some((zk, k));
                }
            }
            if let Some((_, k)) = best {
                recv[c] = Some(k);
                queue.push_back(c);
            }
        }
        while let Some(c) = queue.pop_front() {
            let z_c = elev(c);
            for nb in neighbours(c) {
                if recv[nb].is_some() || (has_sea && elev(nb) <= 0.0) {
                    continue;
                }
                if (elev(nb) - z_c).abs() <= 1e-6 {
                    recv[nb] = Some(c);
                    queue.push_back(nb);
                }
            }
        }
        Some(recv)
    } else {
        None
    };

    for c in 0..cells {
        let q = f64::from(discharge[c]);
        if q < RIVER_MIN_Q {
            continue;
        }
        let z_c = elev(c);
        if has_sea && z_c <= 2.0 * land_m {
            continue;
        }
        if ice_m.is_some_and(|ice| f64::from(ice[c]) > ICE_MIN_M) {
            continue;
        }
        if lake_mask.is_some_and(|lm| lm[c] > 0.5) {
            continue;
        }
        let receiver = match downstream_buf {
            Some(buf) => {
                let raw = plane_value(buf, c);
                if raw.is_finite() && raw >= 0.0 {
                    let r = raw.round() as usize;
                    (r < cells && r != c).then_some(r)
                } else {
                    None
                }
            }
            None => fallback_receivers.as_ref().and_then(|v| v[c]),
        };
        let Some(r) = receiver else {
            continue;
        };
        let p_up = cell_center_dir(face_res, c);
        let p_dn = cell_center_dir(face_res, r);
        let ang = angle_between(p_up, p_dn);
        let seg_len_m = ang * radius_m;
        if !(seg_len_m.is_finite() && seg_len_m >= min_seg_len && seg_len_m <= 2.5 * cell_m) {
            continue;
        }
        let z_up = z_c;
        let z_dn = if has_sea && elev(r) <= 0.0 {
            0.0
        } else {
            elev(r).min(z_up)
        };
        // Skip segments whose macro gradient exceeds walkable continuous water descent
        // (avoids disconnected staircase water cubes on steep coarse-world cliffs).
        let seg_blocks = seg_len_m / m_nominal;
        if (z_up - z_dn) > 0.65 * land_m * seg_blocks {
            continue;
        }
        let diff = sub3(p_dn, scale3(p_up, dot3(p_dn, p_up)));
        if norm3(diff) < 1e-12 {
            continue;
        }
        let u_hat = unit3(diff);
        let v_hat = unit3(cross3(p_up, u_hat));
        let ramp = smoothstep(RIVER_MIN_Q, 2_000.0, q);
        let half_m = (4.0 * powf(q, 0.4))
            .max((1.5 + 1.5 * ramp) * m_nominal)
            .min(0.16 * cell_m);
        if 3.0 * half_m >= 0.75 * seg_len_m {
            continue;
        }
        let depth_blocks = (0.3 * powf(q, 0.3) / land_m)
            .max(2.0 + 1.5 * ramp)
            .min(RIVER_MAX_DEPTH_BLOCKS);
        let depth_m = depth_blocks * land_m;
        let h1 = splitmix64(seed ^ (c as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let h2 = splitmix64(h1 ^ (r as u64));
        let phase1 = (h1 >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU;
        let phase2 = (h2 >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU;
        let meander_amp_m = meander_nyq * (0.14 * seg_len_m).min(3.5 * half_m);
        let seg_idx = segments.len() as u32;
        segments.push(RiverSegment {
            p_up,
            u_hat,
            v_hat,
            seg_len_m,
            z_up,
            z_dn,
            half_m,
            depth_m,
            meander_amp_m,
            phase1,
            phase2,
        });
        // Register segment in both endpoint cells and their edge neighbours so meandered valleys
        // near cell edges are always found in O(1) without seams.
        let mut touch = [c, r, 0, 0, 0, 0, 0, 0, 0, 0];
        let nc = neighbours(c);
        let nr = neighbours(r);
        touch[2..6].copy_from_slice(&nc);
        touch[6..10].copy_from_slice(&nr);
        for k in 0..touch.len() {
            let cell = touch[k];
            if !touch[..k].contains(&cell) {
                per_cell[cell].push(seg_idx);
            }
        }
    }

    let mut cell_offsets = Vec::with_capacity(cells + 1);
    let mut cell_indices = Vec::new();
    cell_offsets.push(0u32);
    for list in per_cell {
        cell_indices.extend_from_slice(&list);
        cell_offsets.push(cell_indices.len() as u32);
    }
    RiverNetwork {
        segments,
        cell_offsets,
        cell_indices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(ice_m: f64, margin_cells: f64, shore_gain: f64) -> ColumnWater {
        ColumnWater {
            ice_m,
            ice_margin_cells: margin_cells,
            ice_shore_gain: shore_gain,
            ..ColumnWater::default()
        }
    }

    /// A 512-block face of an Earth-sized planet at face resolution 32: one cell is 16 blocks,
    /// one block 38 m tall, so a cell of margin distance carries 675 m of ice.
    const SMALL_RUN_M: f64 = MAX_APPARENT_SLOPE * 16.0 * 38.333;

    #[test]
    fn ice_meets_the_sea_at_zero_thickness_and_never_exceeds_the_published_sheet() {
        // 4.5 km of published ice half a cell from the sea, on a steep coast (gain 0.13).
        let coast = column(4_500.0, 0.5, 0.13);
        assert_eq!(ice_thickness_m(&coast, 0.0, SMALL_RUN_M, true), 0.0);
        assert_eq!(ice_thickness_m(&coast, -50.0, SMALL_RUN_M, true), 0.0);
        // One voxel of bed carries an eighth of a voxel of ice: no wall on the first land block.
        let first = ice_thickness_m(&coast, 38.333, SMALL_RUN_M, true);
        assert!(
            first > 0.0 && first < 6.0,
            "ice on the first land voxel: {first} m"
        );
        // The thickness never falls as the bed rises, and stops at the margin slope cap.
        let mut last = 0.0;
        for bed in (0..=6_000).step_by(25) {
            let ice = ice_thickness_m(&coast, f64::from(bed), SMALL_RUN_M, true);
            assert!(ice >= last && ice <= 0.5 * SMALL_RUN_M + 1e-9);
            assert!(ice <= 0.13 * f64::from(bed) + 1e-9);
            last = ice;
        }
        assert!((last - 0.5 * SMALL_RUN_M).abs() < 1e-9);
        // Whatever the inputs, the realized sheet is no thicker than the published one.
        for margin in [0.0, 0.3, 1.0, 2.0, 5.0, 40.0] {
            for gain in [0.05, 1.0, 30.0] {
                for bed in [0.0, 10.0, 400.0, 3_000.0] {
                    let w = column(1_800.0, margin, gain);
                    for sea in [false, true] {
                        let ice = ice_thickness_m(&w, bed, SMALL_RUN_M, sea);
                        assert!((0.0..=1_800.0).contains(&ice));
                    }
                }
            }
        }
    }

    #[test]
    fn inland_ice_keeps_its_published_thickness_and_a_dry_world_has_no_shore_limit() {
        // Seven cells from any margin the slope cap is above the sheet and the shore lets go,
        // even over a bed at sea level.
        let inland = column(4_500.0, 7.0, 0.13);
        assert_eq!(ice_thickness_m(&inland, 0.0, SMALL_RUN_M, true), 4_500.0);
        // Between one and three cells the shore limit hands over smoothly.
        let mut last = 0.0;
        for k in 0..=40 {
            let cells = 1.0 + f64::from(k) / 20.0;
            let ice = ice_thickness_m(&column(900.0, cells, 0.0), 0.0, SMALL_RUN_M, true);
            assert!(
                ice >= last && ice - last <= 0.08 * 900.0,
                "jump at {cells} cells"
            );
            last = ice;
        }
        assert_eq!(last, 900.0);
        // No sea: only the distance from the ice margin limits the sheet.
        assert_eq!(
            ice_thickness_m(&column(4_500.0, 0.5, 0.13), 0.0, SMALL_RUN_M, false),
            0.5 * SMALL_RUN_M
        );
        // A large world (16,000 blocks per cell, 10.5 m voxels): the sheet is published ice
        // everywhere but the last metres of bed at the shore.
        let big_run = MAX_APPARENT_SLOPE * 16_000.0 * 10.5;
        let w = column(2_000.0, 0.2, big_run / 3_000.0);
        assert_eq!(ice_thickness_m(&w, 0.0, big_run, true), 0.0);
        assert_eq!(ice_thickness_m(&w, 40.0, big_run, true), 2_000.0);
    }
}
