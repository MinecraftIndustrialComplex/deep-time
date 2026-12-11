// SPDX-License-Identifier: MPL-2.0
//! Reference `MaterialEvaluator`: immutable base geology from a pinned `ReadModel` composed at
//! query time with an uncached `deeptime-live` target-state overlay.
//!
//! * **Base** ([`BaseColumnSample`]): bilinear cubed-sphere interpolation across faces (ghost
//!   cells resolved through the neighbouring face), nearest-cell `StrataStack` stratigraphy,
//!   per-column `InteriorProfile` (crust, lithospheric and asthenospheric mantle, liquid outer
//!   core, solid inner core), extension-channel couplings, and anchored feature records
//!   evaluated under the realization's total `ScalePolicy`. A base sample depends only on the
//!   base pin (`PlanetView` with `overlay_epoch = 0`) and the block, so callers may cache it.
//! * **Overlay** ([`OverlayColumn`]): snow, sea ice, air temperature, and fallout read from a
//!   `LiveOverlaySnapshot` at query time. The overlay never touches the base sample or the
//!   `ReadModel`; a snapshot for a different planet is an explicit error.
//!
//! Everything on the synthesis path uses [`super::math`] (no platform `libm`), so server chunks
//! and client Planetarium tiles agree bit for bit.
//!
//! # Anchored feature kinds rendered by the reference evaluator
//! | kind | payload (JSON object) | scale rule |
//! |---|---|---|
//! | [`ANCHORED_KIND_ORE_DEPOSIT`] | `grade`, `top_depth_m`, `bottom_depth_m`, optional `material` | `wonders` |
//! | [`ANCHORED_KIND_DIP_DOMAIN`] | `dip_deg`, `azimuth_deg` (from the record's `tangent_east` toward north) | `strata_dips` |
//! | [`ANCHORED_KIND_INTRUSIVE_CONTACT`] | `material`, `top_depth_m` | `faults` |
//!
//! | [`ANCHORED_KIND_MINERAL_BODY`] | engine `DepositState` (see [`super::minerals`]) | `wonders` |
//! | landforms `0x0002_0001..=0x0002_0008`, `0x0003_0001..=0x0003_0007` | see [`super::landforms`] | `wonders` |
//!
//! Records of the first three kinds with a missing or malformed payload fail construction.
//! Mineral bodies and landforms parse optional fields with documented defaults and fail only on
//! a present non-finite number. Records whose `death_time_s <= sim_time_s` are tombstones: kept
//! in the model for history, not rendered. Other kinds carry no voxel geometry.
//!
//! The process-conditioned terms (relief amplification, inland water and ice, smoothed cell
//! borders, lithology-aware caves) follow [`SynthesisConfig`]; see [`super::landscape`].

use super::bvh::{DisplacedSupport, FaceSpatialBvh};
use super::climate::ClimateSample;
use super::landforms::{LandformEffect, LandformSpec, is_landform_kind};
use super::landscape::{
    AMP_NEG_MAX_M, AMP_POS_MAX_M, ColumnProcess, ColumnWater, InlandWater, Landscape,
    RIVER_MAX_DEPTH_BLOCKS, SynthesisConfig, cave_threshold_shift,
};
use super::math::{
    angle_between, cross3, dot3, norm3, scale3, sin_cos, splitmix64, sub3, unit3,
};
use super::minerals::{
    ANCHORED_KIND_MINERAL_BODY, BodyScale, MineralBodySpec, OreCommodity, OreZones, body_depths,
    column_zones,
};
use super::projection::{
    ProjectedPoint, RadialMap, WorldProjection, dir_to_face_xi_eta, elev_m_to_y, face_point,
    guarded_interfaces, y_to_elev_m,
};
use super::sdf::{SdfModifier, VerticalWarp};
use deeptime_live::LiveOverlaySnapshot;
use deeptime_live::TracerClass;
use deeptime_model::{
    AnchoredKindId, DeepTimeError, DeepTimeResult, DepthMode, FieldBuffer, FieldId,
    GeometryScaleRule, InteriorLayerKind, InteriorProfile, MaterialId, PlanetView, ProjectionKind,
    ReadModel, StableId,
};
use deeptime_noddy::windowed::bump;
use std::sync::{Arc, LazyLock};

pub const ANCHORED_KIND_ORE_DEPOSIT: AnchoredKindId = AnchoredKindId(0x0001_0001);
pub const ANCHORED_KIND_DIP_DOMAIN: AnchoredKindId = AnchoredKindId(0x0001_0002);
pub const ANCHORED_KIND_INTRUSIVE_CONTACT: AnchoredKindId = AnchoredKindId(0x0001_0003);

/// Peak amplitude (m) of the deterministic sub-cell relief added to the interpolated elevation.
pub const DETAIL_AMPLITUDE_M: f64 = 120.0;
/// Wavelength (m) of the coarsest detail octave.
pub const DETAIL_WAVELENGTH_M: f64 = 20_000.0;
const DETAIL_OCTAVES: u32 = 3;
/// Minimum live snow / sea-ice thickness (m) that realizes one voxel.
pub const MIN_REALIZED_COVER_M: f32 = 0.05;
/// Crustal thermal conductivity (W/m/K) used for extension-channel heat.
const CRUST_CONDUCTIVITY: f64 = 2.5;
/// Freezing point (K) separating a liquid ocean fill from a frozen one.
const FREEZING_K: f64 = 273.15;
/// Cave carving window below the local solid surface, in blocks.
pub(super) const CAVE_MIN_DEPTH_BLOCKS: f64 = 4.0;
pub(super) const CAVE_MAX_DEPTH_BLOCKS: f64 = 96.0;
const CAVE_THRESHOLD: f64 = 0.42;

const SURFACE_ELEVATION: &str = "surface.elevation_m";
const SURFACE_ROCK: &str = "surface.rock_id";
const CLIMATE_TEMP: &str = "climate.mean_temp_k";

/// Physical class of a voxel (distinct typed channel, Round 1 Astra P0-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoxelKind {
    Air,
    Water,
    Ice,
    Snow,
    Bedrock,
    Mantle,
    OuterCoreLiquid,
    InnerCoreSolid,
}

/// One evaluated voxel with separate typed channels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoxelMaterial {
    pub kind: VoxelKind,
    /// Catalog material of crustal rock or ice; `None` for fluids, air, mantle, core, and
    /// crystalline basement below the described stack.
    pub material_id: Option<MaterialId>,
    pub formation_id: StableId,
    pub ore_grade: f32,
    /// Commodity of an ore voxel (`None` for barren rock and for generic legacy ore).
    pub ore_commodity: Option<OreCommodity>,
    pub is_cave: bool,
    pub temperature_k: f32,
    pub fallout_kg_m2: f32,
}

impl VoxelMaterial {
    /// Equality of every block-identity channel (all but the continuous temperature field).
    pub fn same_block(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.material_id == other.material_id
            && self.formation_id == other.formation_id
            && self.ore_grade.to_bits() == other.ore_grade.to_bits()
            && self.ore_commodity == other.ore_commodity
            && self.is_cave == other.is_cave
            && self.fallout_kg_m2.to_bits() == other.fallout_kg_m2.to_bits()
    }

    pub(super) fn air(temperature_k: f32) -> Self {
        Self {
            kind: VoxelKind::Air,
            material_id: None,
            formation_id: StableId(0),
            ore_grade: 0.0,
            ore_commodity: None,
            is_cave: false,
            temperature_k,
            fallout_kg_m2: 0.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct CrustHost {
    material: Option<MaterialId>,
    formation: StableId,
    ore_grade: f32,
    ore_commodity: Option<OreCommodity>,
    /// Fraction of voxels of this host that keep their ore, in 1/65536 (`u16::MAX` = all).
    ore_density: u16,
}

impl CrustHost {
    pub(super) fn same_block(self, other: Self) -> bool {
        self.material == other.material
            && self.formation == other.formation
            && self.ore_grade.to_bits() == other.ore_grade.to_bits()
            && self.ore_commodity == other.ore_commodity
            && self.ore_density == other.ore_density
    }

    /// `true` when voxels of this host draw their ore one by one (no uniform run identity).
    pub(super) fn is_dithered(self) -> bool {
        self.ore_grade > 0.0 && self.ore_density != u16::MAX
    }

    pub(super) fn material(self) -> Option<MaterialId> {
        self.material
    }
}

/// Ore deposit hit for one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OreHit {
    pub stable_id: StableId,
    pub grade: f32,
    pub top_depth_m: f64,
    pub bottom_depth_m: f64,
    pub material: Option<MaterialId>,
    pub commodity: Option<OreCommodity>,
    /// Zoned body geometry of an engine mineral body (`None` for uniform legacy lenses).
    pub zones: Option<OreZones>,
}

/// Cap rock under a constructional or depositional landform (volcanic edifice, dome, reef,
/// evaporite), from the surface down to `thickness_m`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CapLayer {
    pub material: MaterialId,
    pub formation: StableId,
    pub thickness_m: f64,
}

/// Intrusive contact hit for one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactHit {
    pub stable_id: StableId,
    pub material: MaterialId,
    pub top_depth_m: f64,
}

/// Immutable, cacheable base column (depends only on the base pin and the block).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BaseColumnSample {
    pub dir_unit: [f64; 3],
    /// Nearest `ReadModel` cell (categorical fields and strata).
    pub cell: u32,
    pub elevation_m: f64,
    /// Highest non-air voxel of the base column (solid or fluid fill).
    pub surface_y: i32,
    /// Highest solid voxel.
    pub ocean_floor_y: i32,
    pub surface_material: MaterialId,
    pub interior: InteriorProfile,
    /// Topmost voxel at or below each interface (deeper layer begins here).
    pub moho_y: i32,
    pub cmb_y: i32,
    pub icb_y: i32,
    /// Fluid filling the column up to sea level, if any (`Water` or frozen `Ice`).
    pub fluid: Option<VoxelKind>,
    pub surface_temp_k: f32,
    pub radial: RadialMap,
    /// Downward offset (m) of strata boundaries from dip domains.
    pub dip_offset_m: f64,
    pub ore: Option<OreHit>,
    pub contact: Option<ContactHit>,
    pub extension_heat_flux_w_m2: f64,
    pub extension_density_offset_kg_m3: f64,
    /// Smooth macro surface (bilinear field plus detail noise) before process terms (m).
    pub macro_elevation_m: f64,
    /// Top voxel of the ocean or inland fill (`ocean_floor_y` when the column has none).
    pub fill_top_y: i32,
    /// Frozen voxels at the top of an inland fill (all of a glacier).
    pub fill_ice_voxels: i32,
    pub inland: Option<InlandWater>,
    /// Baked perennial snow voxels above the bed or the glacier.
    pub snowcap_voxels: i32,
    /// Elevation change (m) of the bed relative to the macro surface; strata, contacts and
    /// ore keep their depths below the macro surface.
    pub strata_shift_m: f64,
    pub cap: Option<CapLayer>,
    /// Extra cave propensity from karst and volcanic landforms (0..1).
    pub cave_bias: f32,
    /// Per-column key of dithered ore draws.
    pub ore_seed: u64,
    /// Canonical lattice coordinates of the block centre (landform SDF voids).
    pub canonical_xz: [f64; 2],
}

impl BaseColumnSample {
    pub(super) fn crust_temperature(&self, depth: f64, interior_k: f32) -> f32 {
        let moho = f64::from(self.interior.moho_depth_m);
        (f64::from(interior_k)
            + self.extension_heat_flux_w_m2 * depth.min(moho) / CRUST_CONDUCTIVITY) as f32
    }
}

/// Live overlay state for one column (target state, never cached with the base).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayColumn {
    pub cell: u32,
    pub overlay_epoch: u64,
    pub snow_depth_m: f32,
    pub sea_ice_m: f32,
    pub temp_k: f32,
    pub fallout_kg_m2: f32,
}

/// Base column composed with an optional overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColumnSample {
    pub bx: i64,
    pub bz: i64,
    pub base: BaseColumnSample,
    pub overlay: Option<OverlayColumn>,
    /// Highest non-air voxel including overlay snow.
    pub surface_y: i32,
    pub snow_voxels: i32,
    pub sea_ice_voxels: i32,
}

/// Content of one compiled 16x16x16 section.
#[derive(Clone, Debug, PartialEq)]
pub enum SectionContent {
    /// Entirely open air above every column surface.
    EmptyAir,
    /// Every voxel shares one block identity (temperature is the section-centre value; see
    /// [`CompiledSection::temperature_range_k`]).
    SingleValue(VoxelMaterial),
    /// 4096 voxels in `x + 16 * (z + 16 * y)` order (the DTVA order).
    Mixed(Box<[VoxelMaterial]>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompiledSection {
    /// Section index from the bottom of the budget (`y_base = min_y + 16 * index`).
    pub index: usize,
    pub y_base: i32,
    pub content: SectionContent,
    /// `(min, max)` voxel temperature inside the section (`None` for `EmptyAir`).
    pub temperature_range_k: Option<(f32, f32)>,
}

/// One compiled 16x16 chunk column across every section of the vertical budget.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledChunk {
    pub cx: i64,
    pub cz: i64,
    pub view: PlanetView,
    pub min_y: i32,
    pub sections: Vec<CompiledSection>,
    /// Highest non-air voxel per column (`x + 16 * z`), including overlay snow.
    pub surface_y: [i32; 256],
    /// Highest solid voxel per column.
    pub ocean_floor_y: [i32; 256],
}

impl CompiledChunk {
    /// Voxel at chunk-local `(x, y, z)` (`y` absolute).
    pub fn voxel(&self, x: usize, y: i32, z: usize) -> Option<VoxelMaterial> {
        let rel = y.checked_sub(self.min_y)?;
        if rel < 0 || x >= 16 || z >= 16 {
            return None;
        }
        let sec = self.sections.get((rel / 16) as usize)?;
        match &sec.content {
            SectionContent::EmptyAir => Some(VoxelMaterial::air(0.0)),
            SectionContent::SingleValue(v) => Some(*v),
            SectionContent::Mixed(v) => Some(v[x + 16 * (z + 16 * (rel % 16) as usize)]),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum FeatureShape {
    Ore {
        grade: f64,
        top_m: f64,
        bottom_m: f64,
        material: Option<MaterialId>,
        commodity: Option<OreCommodity>,
    },
    Body {
        spec: MineralBodySpec,
        anchor_cell: usize,
    },
    Landform {
        spec: LandformSpec,
    },
    Dip {
        tan_dip: f64,
        dip_dir: [f64; 3],
    },
    Contact {
        material: MaterialId,
        top_m: f64,
    },
}

#[derive(Clone, Copy, Debug)]
struct Feature {
    stable_id: StableId,
    pos: [f64; 3],
    /// Realized support radius in blocks (scale rule and slope widening applied).
    footprint_blocks: f64,
    rule: GeometryScaleRule,
    shape: FeatureShape,
}

#[derive(Clone, Copy, Debug)]
struct ExtensionChannel {
    field: FieldId,
    heat_flux_w_m2: f64,
    density_offset_kg_m3: f64,
}

/// One stencil node: a real cell, or a cube-corner ghost (the mean of the three cells meeting
/// at the corner, identical from all three faces so interpolation stays continuous there).
#[derive(Clone, Copy, Debug)]
enum Node {
    Cell(usize),
    Corner([usize; 3]),
}

/// Four-node bilinear stencil on the `ReadModel` cubed sphere.
#[derive(Clone, Copy, Debug)]
pub(super) struct Stencil {
    nodes: [Node; 4],
    ti: f64,
    tj: f64,
}

impl Stencil {
    #[inline]
    pub(super) fn blend(&self, v: impl Fn(usize) -> f64) -> f64 {
        let at = |n: Node| match n {
            Node::Cell(c) => v(c),
            Node::Corner([a, b, c]) => (v(a) + v(b) + v(c)) / 3.0,
        };
        let a = at(self.nodes[0]);
        let b = at(self.nodes[1]);
        let c = at(self.nodes[2]);
        let d = at(self.nodes[3]);
        let lo = a + (b - a) * self.ti;
        let hi = c + (d - c) * self.ti;
        lo + (hi - lo) * self.tj
    }
}

/// Reference voxel evaluator pinned to one `ReadModel` + `Realization`.
pub struct MaterialEvaluator {
    model: Arc<ReadModel>,
    projection: WorldProjection,
    view: PlanetView,
    n: i64,
    elevation: FieldId,
    rock: Option<FieldId>,
    climate_temp: Option<FieldId>,
    is_ice: Vec<bool>,
    features: Vec<Feature>,
    feature_bvh: FaceSpatialBvh,
    channels: Vec<ExtensionChannel>,
    detail_seed: u64,
    cave_seed: u64,
    has_fluid: bool,
    m_nominal: f64,
    landscape: Landscape,
    /// `(hi, lo)` per-cell planes of the conservative surface envelope (inland fill on top).
    envelope_planes: Option<(Vec<f32>, Vec<f32>)>,
    envelope_hi_margin_m: f64,
    envelope_lo_margin_m: f64,
    precip: Option<FieldId>,
    koppen: Option<FieldId>,
    /// Subsurface voids of landforms (lava tubes, karst caves, cenote shafts) as SDF carves in
    /// the canonical lattice, applied only to bedrock at least `SDF_VOID_COVER` voxels below
    /// the column's solid top so they never change a top, a fill, or a cover span.
    landform_sdf: Vec<SdfModifier>,
}

/// Voxels of rock always left above a landform void.
pub(super) const SDF_VOID_COVER: i32 = 3;

fn layer_formation(layer: InteriorLayerKind) -> StableId {
    let code = match layer {
        InteriorLayerKind::Crust => 0,
        InteriorLayerKind::LithosphericMantle => 1,
        InteriorLayerKind::AsthenosphericMantle => 2,
        InteriorLayerKind::OuterCoreLiquid => 3,
        InteriorLayerKind::InnerCoreSolid => 4,
    };
    // These identity channels depend only on the schema, never on a pin or voxel.
    static IDS: LazyLock<[StableId; 5]> = LazyLock::new(|| {
        std::array::from_fn(|i| StableId::derive_u64("deeptime:interior-layer", 0, 0, i as u64))
    });
    IDS[code]
}

/// Formation of crystalline basement below the described strata stack.
pub fn basement_formation() -> StableId {
    static ID: LazyLock<StableId> =
        LazyLock::new(|| StableId::derive_u64("deeptime:basement", 0, 0, 0));
    *ID
}

/// Block coordinate of a chunk's first column, rejecting chunks past the `i64` block range.
pub(super) fn chunk_origin(chunk: i64) -> DeepTimeResult<i64> {
    chunk.checked_mul(16).ok_or_else(|| {
        DeepTimeError::invalid_config("chunk origin exceeds the block coordinate range")
    })
}

fn payload_f64(v: &serde_json::Value, key: &str, id: StableId) -> DeepTimeResult<f64> {
    v.get(key)
        .and_then(serde_json::Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| {
            DeepTimeError::invalid_config(format!(
                "anchored record {id}: payload field '{key}' missing or not a finite number"
            ))
        })
}

fn plane_f64(buf: &FieldBuffer, idx: usize) -> f64 {
    match buf {
        FieldBuffer::F32(v) => v[idx] as f64,
        FieldBuffer::F64(v) => v[idx],
        FieldBuffer::U16(v) => v[idx] as f64,
        FieldBuffer::U32(v) => v[idx] as f64,
    }
}

/// Cell containing direction `d` on an `n`-resolution cubed sphere.
fn locate_cell(n: i64, d: [f64; 3]) -> usize {
    let (face, xi, eta) = dir_to_face_xi_eta(d);
    let nf = n as f64;
    let i = (((xi + 1.0) * 0.5 * nf).floor() as i64).clamp(0, n - 1);
    let j = (((eta + 1.0) * 0.5 * nf).floor() as i64).clamp(0, n - 1);
    ((face as i64 * n + j) * n + i) as usize
}

/// Cell `(face, i, j)`; indices outside the face resolve through the neighbouring face.
fn grid_cell_of(n: i64, face: usize, i: i64, j: i64) -> usize {
    if (0..n).contains(&i) && (0..n).contains(&j) {
        return ((face as i64 * n + j) * n + i) as usize;
    }
    let nf = n as f64;
    let xi = -1.0 + (i as f64 + 0.5) * 2.0 / nf;
    let eta = -1.0 + (j as f64 + 0.5) * 2.0 / nf;
    locate_cell(n, face_point(face, xi, eta))
}

/// The four edge neighbours of cell `c`.
fn cell_neighbours(n: i64, c: usize) -> [usize; 4] {
    let c = c as i64;
    let face = (c / (n * n)) as usize;
    let j = (c / n) % n;
    let i = c % n;
    [
        grid_cell_of(n, face, i - 1, j),
        grid_cell_of(n, face, i + 1, j),
        grid_cell_of(n, face, i, j - 1),
        grid_cell_of(n, face, i, j + 1),
    ]
}

/// Largest realized slope of a landform flank (blocks up per block across).
const MAX_LANDFORM_SLOPE: f64 = 1.2;
/// Widest support the flank slope may ask for, as a share of the world's circumference (5.6
/// degrees of arc, a sixteenth of a cube face). A record's own footprint and the `wonders`
/// minimum may exceed it; the slope widening may not, and the relief is lowered to fit instead.
/// Without it a 4 km edifice on a 512-block face spreads over a fifth of the face, and the
/// world's volcanoes together bury the planet.
const MAX_SLOPE_SUPPORT_SHARE: f64 = 1.0 / 64.0;
/// Smallest half-thickness of a rendered mineral body, in land voxels.
const MIN_BODY_HALF_THICKNESS_VOXELS: f64 = 1.5;

fn playa_formation() -> StableId {
    static ID: LazyLock<StableId> =
        LazyLock::new(|| StableId::derive_u64("deeptime:playa-evaporite", 0, 0, 0));
    *ID
}

impl MaterialEvaluator {
    /// Evaluator with [`SynthesisConfig::for_model`]: process-conditioned terms run exactly when
    /// the model publishes the coupled engine's process planes.
    pub fn new(model: Arc<ReadModel>, projection: WorldProjection) -> DeepTimeResult<Self> {
        let config = SynthesisConfig::for_model(&model);
        Self::with_config(model, projection, config)
    }

    /// Evaluator with an explicit synthesis configuration.
    pub fn with_config(
        model: Arc<ReadModel>,
        projection: WorldProjection,
        config: SynthesisConfig,
    ) -> DeepTimeResult<Self> {
        model.spec.validate()?;
        let n = model.face_res as i64;
        if n < 2 {
            return Err(DeepTimeError::invalid_config(
                "ReadModel face_res must be >= 2",
            ));
        }
        let cells = model.cell_count();
        let r_model = model.body_params.radius_m;
        let r_proj = projection.planet_radius_m();
        if (r_model - r_proj).abs() > 1e-9 * r_model {
            return Err(DeepTimeError::invalid_config(format!(
                "projection radius {r_proj} m does not match the ReadModel body radius {r_model} m"
            )));
        }
        if model.interior.len() != cells || model.strata.len() != cells {
            return Err(DeepTimeError::corrupt_archive(format!(
                "ReadModel interior ({}) / strata ({}) must have one entry per cell ({cells})",
                model.interior.len(),
                model.strata.len()
            )));
        }
        let mats = model.material_catalog.materials.len();
        let check_plane = |name: &str, required: bool| -> DeepTimeResult<Option<FieldId>> {
            let id = match model.field_catalog.get_by_name(name) {
                Ok(desc) => desc.id,
                Err(e) if required => return Err(e),
                Err(_) => return Ok(None),
            };
            match model.fields.get(&id) {
                Some(plane) => {
                    if plane.face_res != model.face_res || plane.buffer.len() != cells {
                        return Err(DeepTimeError::corrupt_archive(format!(
                            "field '{name}' must be a face_res {} plane of {cells} values",
                            model.face_res
                        )));
                    }
                    Ok(Some(id))
                }
                None if required => Err(DeepTimeError::unknown_field(name)),
                None => Ok(None),
            }
        };
        let elevation = check_plane(SURFACE_ELEVATION, true)?
            .ok_or_else(|| DeepTimeError::unknown_field(SURFACE_ELEVATION))?;
        if !matches!(
            model.fields[&elevation].buffer,
            FieldBuffer::F32(_) | FieldBuffer::F64(_)
        ) {
            return Err(DeepTimeError::corrupt_archive(
                "surface.elevation_m must be an F32 or F64 plane",
            ));
        }
        let rock = check_plane(SURFACE_ROCK, false)?;
        if let Some(id) = rock {
            match &model.fields[&id].buffer {
                FieldBuffer::U16(v) => {
                    if let Some(bad) = v.iter().find(|&&m| m as usize >= mats) {
                        return Err(DeepTimeError::unknown_material(&format!(
                            "MaterialId({bad}) in surface.rock_id"
                        )));
                    }
                }
                _ => {
                    return Err(DeepTimeError::corrupt_archive(
                        "surface.rock_id must be a U16 plane",
                    ));
                }
            }
        }
        let climate_temp = check_plane(CLIMATE_TEMP, false)?;
        for stack in &model.strata {
            if stack.truncation_index > stack.units.len() {
                return Err(DeepTimeError::corrupt_archive(
                    "StrataStack truncation_index exceeds its unit count",
                ));
            }
            for u in &stack.units {
                model.material_catalog.get(u.material_id)?;
            }
        }
        let is_ice = model
            .material_catalog
            .materials
            .iter()
            .map(|m| m.family == "ice")
            .collect();

        // Extension channels: every channel needs a published plane and a material coupling.
        let mut channels = Vec::new();
        for ch in &model.spec.extension_channels {
            let field = check_plane(&ch.field_name, true)?
                .ok_or_else(|| DeepTimeError::unknown_field(&ch.field_name))?;
            let coupling = model
                .material_catalog
                .couplings
                .iter()
                .find(|c| c.channel_field == ch.field_name)
                .ok_or_else(|| {
                    DeepTimeError::catalog_validation(format!(
                        "extension channel '{}' has no MaterialLawCoupling",
                        ch.field_name
                    ))
                })?;
            channels.push(ExtensionChannel {
                field,
                heat_flux_w_m2: coupling.heat_flux_w_m2,
                density_offset_kg_m3: coupling.density_offset_kg_m3,
            });
        }

        let policy = projection.realization().scale_policy;
        let m_nominal = projection.meters_per_unit_nominal();
        let land_m = projection.vertical().land_m_per_unit;
        let has_fluid = model.spec.ocean_water_mass_kg > 0.0;
        let widest_slope_support =
            MAX_SLOPE_SUPPORT_SHARE * projection.circumference_units() as f64;
        // Scale mineral ore bodies separately from landscape wonders so thousands of localized
        // VMS/porphyry deposits stay discoverable geological ore pods instead of inflating to
        // 48-block carpets across the seafloor on coarse worlds.
        let ore_min_units = ((projection.circumference_units() as f64) / 4_096.0)
            .clamp(2.5, 8.0)
            .min(policy.wonders.min_footprint_units);
        let ore_rule = deeptime_model::GeometryScaleRule {
            isotropic_in_realized_units: policy.wonders.isotropic_in_realized_units,
            min_footprint_units: ore_min_units,
            max_apparent_dip_exaggeration: policy.wonders.max_apparent_dip_exaggeration,
        };
        let mut features = Vec::new();
        for h in &model.anchored_headers {
            let shape_kind = h.kind_id;
            if shape_kind != ANCHORED_KIND_ORE_DEPOSIT
                && shape_kind != ANCHORED_KIND_DIP_DOMAIN
                && shape_kind != ANCHORED_KIND_INTRUSIVE_CONTACT
                && shape_kind != ANCHORED_KIND_MINERAL_BODY
                && !is_landform_kind(shape_kind)
            {
                continue;
            }
            if h.birth_time_s > model.sim_time_s
                || h.death_time_s.is_some_and(|t| t <= model.sim_time_s)
            {
                continue;
            }
            let id = h.stable_id;
            let payload = model.anchored_payloads.get(&id).ok_or_else(|| {
                DeepTimeError::invalid_config(format!("anchored record {id} has no payload"))
            })?;
            let pn = norm3(h.pos_unit);
            let footprint_ok = h.footprint_radius_m.is_finite() && h.footprint_radius_m > 0.0;
            if !pn.is_finite() || pn < 1e-12 || !footprint_ok {
                return Err(DeepTimeError::invalid_config(format!(
                    "anchored record {id}: invalid position or footprint"
                )));
            }
            let pos = unit3(h.pos_unit);
            let resolve = |key: &str| -> DeepTimeResult<MaterialId> {
                let name = payload
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        DeepTimeError::invalid_config(format!(
                            "anchored record {id}: payload field '{key}' missing or not a string"
                        ))
                    })?;
                model.material_catalog.resolve(name)
            };
            let mut footprint_m = h.footprint_radius_m;
            let mut slope_blocks = 0.0;
            let (rule, shape) = if shape_kind == ANCHORED_KIND_MINERAL_BODY {
                let spec = MineralBodySpec::parse(payload, id, h.footprint_radius_m)?;
                footprint_m = spec.rx_m.max(spec.ry_m);
                (
                    ore_rule,
                    FeatureShape::Body {
                        spec,
                        anchor_cell: locate_cell(n, pos),
                    },
                )
            } else if is_landform_kind(shape_kind) {
                let Some(mut spec) = LandformSpec::parse(
                    shape_kind,
                    payload,
                    id,
                    h.footprint_radius_m,
                    &model.material_catalog,
                )?
                else {
                    continue;
                };
                if has_fluid {
                    // The basement is the macro cell under the vent, as the engine tracks it.
                    let basement = plane_f64(&model.fields[&elevation].buffer, locate_cell(n, pos));
                    spec = spec.on_basement(basement, model.spec.gravity_m_s2);
                }
                footprint_m = spec.outer_m;
                slope_blocks = spec.slope_footprint_blocks(land_m, MAX_LANDFORM_SLOPE);
                let widest = (footprint_m / m_nominal)
                    .max(policy.wonders.min_footprint_units)
                    .max(widest_slope_support);
                if slope_blocks > widest {
                    spec = spec.scaled(widest / slope_blocks);
                    slope_blocks = widest;
                }
                (policy.wonders, FeatureShape::Landform { spec })
            } else if shape_kind == ANCHORED_KIND_ORE_DEPOSIT {
                let material = if payload.get("material").is_some() {
                    Some(resolve("material")?)
                } else {
                    None
                };
                let commodity = payload
                    .get("primary_commodity")
                    .or_else(|| payload.get("commodity"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(OreCommodity::from_name);
                let top_m = payload_f64(payload, "top_depth_m", id)?;
                let bottom_m = payload_f64(payload, "bottom_depth_m", id)?;
                if bottom_m <= top_m {
                    return Err(DeepTimeError::invalid_config(format!(
                        "anchored record {id}: bottom_depth_m must exceed top_depth_m"
                    )));
                }
                (
                    ore_rule,
                    FeatureShape::Ore {
                        grade: payload_f64(payload, "grade", id)?,
                        top_m,
                        bottom_m,
                        material,
                        commodity,
                    },
                )
            } else if shape_kind == ANCHORED_KIND_DIP_DOMAIN {
                let dip = payload_f64(payload, "dip_deg", id)?;
                if !(0.0..89.0).contains(&dip) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "anchored record {id}: dip_deg must lie in [0, 89)"
                    )));
                }
                let az = payload_f64(payload, "azimuth_deg", id)?.to_radians();
                let east = sub3(h.tangent_east, scale3(pos, dot3(h.tangent_east, pos)));
                if norm3(east) < 1e-9 {
                    return Err(DeepTimeError::invalid_config(format!(
                        "anchored record {id}: tangent_east is not tangent to pos_unit"
                    )));
                }
                let east = unit3(east);
                let north = cross3(pos, east);
                let (sa, ca) = sin_cos(az);
                let (sd, cd) = sin_cos(dip.to_radians());
                (
                    policy.strata_dips,
                    FeatureShape::Dip {
                        tan_dip: sd / cd,
                        dip_dir: [
                            ca * east[0] + sa * north[0],
                            ca * east[1] + sa * north[1],
                            ca * east[2] + sa * north[2],
                        ],
                    },
                )
            } else {
                (
                    policy.faults,
                    FeatureShape::Contact {
                        material: resolve("material")?,
                        top_m: payload_f64(payload, "top_depth_m", id)?,
                    },
                )
            };
            let footprint_blocks = (footprint_m / m_nominal)
                .max(rule.min_footprint_units)
                .max(slope_blocks);
            features.push(Feature {
                stable_id: id,
                pos,
                footprint_blocks,
                rule,
                shape,
            });
        }
        features.sort_by_key(|f| f.stable_id);

        let view = PlanetView {
            planet_id: model.compute_planet_id(),
            realization_id: projection.realization().id(),
            catalog_digest: model.catalog_digest(),
            base_epoch: model.epoch,
            overlay_epoch: 0,
        };
        let run = u64::from_le_bytes(model.run_id.0.0[..8].try_into().expect("8 bytes"));
        let feature_bvh = Self::build_feature_bvh(&projection, &features, m_nominal, r_model)?;
        let landscape = Landscape::new(
            &model,
            config,
            run,
            m_nominal,
            land_m,
            &|c| cell_neighbours(n, c),
            &model.fields[&elevation].buffer,
            climate_temp.map(|id| &model.fields[&id].buffer),
        );

        // Conservative surface envelopes: inland fills sit above the bed, and every process
        // term, landform and channel adds a bounded offset.
        let elev_buf = &model.fields[&elevation].buffer;
        let max_elev = (0..cells)
            .map(|c| plane_f64(elev_buf, c))
            .fold(0.0f64, f64::max);
        let (mut raise, mut cut) = (0.0f64, 0.0f64);
        for f in &features {
            if let FeatureShape::Landform { spec } = f.shape {
                raise = raise.max(spec.raise_m);
                cut = cut.max(spec.cut_m);
                if let super::landforms::LandformShape::Fjord { water_depth_m } = spec.shape {
                    cut = cut.max(water_depth_m + max_elev);
                }
            }
        }
        let mut hi_extra = raise;
        let mut lo_extra = cut;
        if config.amplification {
            hi_extra += AMP_POS_MAX_M;
            lo_extra += AMP_NEG_MAX_M;
        }
        let envelope_planes = if config.inland_water {
            let w = &landscape.water;
            let at = |v: &Option<Vec<f32>>, c: usize| v.as_ref().map_or(0.0, |v| f64::from(v[c]));
            let hi = (0..cells)
                .map(|c| (plane_f64(elev_buf, c) + at(&w.ice_m, c) + at(&w.lake_depth_m, c)) as f32)
                .collect();
            let lo = (0..cells)
                .map(|c| (plane_f64(elev_buf, c) - at(&w.lake_depth_m, c)) as f32)
                .collect();
            hi_extra += 3.0 * land_m;
            // Conservative lower margin covers both incised river channels and graded valley walls.
            lo_extra += (2.0 * RIVER_MAX_DEPTH_BLOCKS + 5.0) * land_m;
            Some((hi, lo))
        } else {
            None
        };
        let precip = check_plane(super::landscape::PRECIP, false)?;
        let koppen = check_plane(super::landscape::KOPPEN, false)?
            .filter(|id| matches!(model.fields[id].buffer, FieldBuffer::U16(_)));
        let mut evaluator = Self {
            has_fluid,
            detail_seed: splitmix64(run ^ 0x5EED_DE7A_11ED),
            cave_seed: splitmix64(run ^ 0xCA7E_5EED),
            model,
            projection,
            view,
            n,
            elevation,
            rock,
            climate_temp,
            is_ice,
            features,
            feature_bvh,
            channels,
            m_nominal,
            landscape,
            envelope_planes,
            envelope_hi_margin_m: DETAIL_AMPLITUDE_M + hi_extra,
            envelope_lo_margin_m: DETAIL_AMPLITUDE_M + lo_extra,
            precip,
            koppen,
            landform_sdf: Vec::new(),
        };
        evaluator.landform_sdf = evaluator.build_landform_sdf()?;
        Ok(evaluator)
    }

    /// Builds the subsurface landform voids in the canonical lattice. A void whose anchor
    /// blocks leave the record's face tile, or whose ground is under water, is skipped.
    fn build_landform_sdf(&self) -> DeepTimeResult<Vec<SdfModifier>> {
        use super::landforms::LandformShape;
        let mut out = Vec::new();
        for f in &self.features {
            let FeatureShape::Landform { spec } = f.shape else {
                continue;
            };
            let (cbx, cbz) = self.projection.dir_to_block(f.pos);
            let Ok(center) = self.projection.block_to_sphere(cbx, cbz) else {
                continue;
            };
            if (center.canonical_bx, center.canonical_bz) != (cbx, cbz) {
                continue;
            }
            // A dry anchor block at canonical offset `(dx, dz)` and its solid top.
            let ground = |dx: f64, dz: f64| -> Option<([f64; 2], i32)> {
                let (bx, bz) = (cbx + dx.round() as i64, cbz + dz.round() as i64);
                let p = self.projection.block_to_sphere(bx, bz).ok()?;
                if (p.canonical_bx, p.canonical_bz) != (bx, bz) || p.face != center.face {
                    return None;
                }
                let base = self.base_column_at(&p).ok()?;
                (base.fluid.is_none() && base.inland.is_none())
                    .then_some(([bx as f64 + 0.5, bz as f64 + 0.5], base.ocean_floor_y))
            };
            let r = f.footprint_blocks;
            let az = (spec.seed >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU;
            let id = |k: u64| StableId::derive_u64("deeptime:landform-void", f.stable_id.0, 0, k);
            match spec.shape {
                LandformShape::Volcano { .. } => {
                    for k in 0..2u64 {
                        let (sa, ca) = sin_cos(az + k as f64 * 2.4);
                        let (Some((a, ya)), Some((b, yb))) = (
                            ground(0.3 * r * ca, 0.3 * r * sa),
                            ground(0.75 * r * ca, 0.75 * r * sa),
                        ) else {
                            continue;
                        };
                        let warp = VerticalWarp::new(spec.seed ^ k, 2.0, 24.0)?;
                        out.push(SdfModifier::lava_tube(
                            id(k),
                            [a[0], f64::from(ya - 7) + 0.5, a[1]],
                            [b[0], f64::from(yb - 7) + 0.5, b[1]],
                            2.5,
                            Some(warp),
                        )?);
                    }
                }
                LandformShape::Karst { .. } => {
                    for k in 0..3u64 {
                        let (sa, ca) = sin_cos(az + k as f64 * std::f64::consts::TAU / 3.0);
                        let Some((c, y)) = ground(0.3 * r * ca, 0.3 * r * sa) else {
                            continue;
                        };
                        out.push(SdfModifier::karst_void(
                            id(k),
                            [c[0], f64::from(y - 16) + 0.5, c[1]],
                            [10.0, 4.0, 6.0],
                        )?);
                    }
                }
                LandformShape::Cenote { .. } => {
                    if let Some((c, y)) = ground(0.0, 0.0) {
                        let w = (0.5 * r).clamp(2.0, 12.0);
                        out.push(SdfModifier::karst_void(
                            id(0),
                            [c[0], f64::from(y - 14) + 0.5, c[1]],
                            [w, 9.0, w],
                        )?);
                    }
                }
                _ => {}
            }
        }
        out.sort_unstable_by_key(|m| m.id());
        Ok(out)
    }

    pub(super) fn landform_sdf(&self) -> &[SdfModifier] {
        &self.landform_sdf
    }

    /// Applies the landform voids to a crust voxel of a column.
    fn apply_landform_sdf(
        &self,
        base: &BaseColumnSample,
        by: i32,
        v: VoxelMaterial,
    ) -> VoxelMaterial {
        if v.kind != VoxelKind::Bedrock || v.is_cave || by > base.ocean_floor_y - SDF_VOID_COVER {
            return v;
        }
        let p = [
            base.canonical_xz[0],
            f64::from(by) + 0.5,
            base.canonical_xz[1],
        ];
        self.landform_sdf.iter().fold(v, |acc, m| {
            if m.bounds().contains(p) {
                m.apply(p, acc, None)
            } else {
                acc
            }
        })
    }

    /// The synthesis configuration this evaluator runs.
    pub fn synthesis_config(&self) -> SynthesisConfig {
        self.landscape.config
    }

    pub fn model(&self) -> &Arc<ReadModel> {
        &self.model
    }

    pub fn projection(&self) -> &WorldProjection {
        &self.projection
    }

    /// Base pin (`overlay_epoch = 0`); base caches key on exactly this value.
    pub fn view(&self) -> PlanetView {
        self.view
    }

    /// Pin of a query composed with `overlay` (validates the overlay's planet).
    pub fn view_with_overlay(
        &self,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<PlanetView> {
        match overlay {
            None => Ok(self.view),
            Some(snap) => {
                self.check_overlay(snap)?;
                Ok(PlanetView {
                    overlay_epoch: snap.overlay_epoch,
                    ..self.view
                })
            }
        }
    }

    fn check_overlay(&self, snap: &LiveOverlaySnapshot) -> DeepTimeResult<()> {
        if snap.planet_id != self.view.planet_id {
            return Err(DeepTimeError::invalid_config(format!(
                "live overlay belongs to {} but the evaluator is pinned to {}",
                snap.planet_id, self.view.planet_id
            )));
        }
        let cells = snap.grid.cell_count();
        if snap.snow_depth_m.len() != cells
            || snap.sea_ice_m.len() != cells
            || snap.temp_k.len() != cells
            || snap
                .tracers
                .iter()
                .any(|t| t.deposited_kg_m2.len() != cells)
        {
            return Err(DeepTimeError::corrupt_archive(
                "live overlay arrays do not match its grid",
            ));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // ReadModel grid access
    // -----------------------------------------------------------------------------------------

    pub(super) fn locate(&self, d: [f64; 3]) -> usize {
        locate_cell(self.n, d)
    }

    /// Cell `(face, i, j)`; indices outside the face resolve to the neighbouring face's cell
    /// containing the ghost-cell centre direction.
    fn grid_cell(&self, face: usize, i: i64, j: i64) -> usize {
        grid_cell_of(self.n, face, i, j)
    }

    /// Stencil node `(face, i, j)` with `i, j in [-1, N]`: a cell, an edge ghost, or a corner
    /// ghost when both indices leave the face.
    fn node(&self, face: usize, i: i64, j: i64) -> Node {
        let range = 0..self.n;
        if range.contains(&i) || range.contains(&j) {
            return Node::Cell(self.grid_cell(face, i, j));
        }
        let ic = i.clamp(0, self.n - 1);
        let jc = j.clamp(0, self.n - 1);
        Node::Corner([
            self.grid_cell(face, ic, jc),
            self.grid_cell(face, i, jc),
            self.grid_cell(face, ic, j),
        ])
    }

    fn stencil_coords(&self, dir: [f64; 3]) -> (usize, f64, f64) {
        let (face, xi, eta) = dir_to_face_xi_eta(dir);
        let n = self.n as f64;
        (
            face,
            (xi + 1.0) * 0.5 * n - 0.5,
            (eta + 1.0) * 0.5 * n - 0.5,
        )
    }

    pub(super) fn stencil(&self, dir: [f64; 3]) -> Stencil {
        let (face, fi, fj) = self.stencil_coords(dir);
        let (i, j) = (fi.floor() as i64, fj.floor() as i64);
        Stencil {
            nodes: [
                self.node(face, i, j),
                self.node(face, i + 1, j),
                self.node(face, i, j + 1),
                self.node(face, i + 1, j + 1),
            ],
            ti: fi - fi.floor(),
            tj: fj - fj.floor(),
        }
    }

    fn plane(&self, id: FieldId) -> &FieldBuffer {
        &self.model.fields[&id].buffer
    }

    /// Strictly Nyquist-band-limited sub-cell detail noise (zero for any octave shorter than
    /// 4 realized blocks, fading smoothly to full strength by 8 blocks).
    fn detail_m(&self, dir: [f64; 3]) -> f64 {
        let radius = self.model.body_params.radius_m;
        let land_m = self.projection.vertical().land_m_per_unit;
        let mut sum = 0.0;
        let mut amp = 1.0;
        let mut norm = 0.0;
        let mut w = DETAIL_WAVELENGTH_M;
        for o in 0..DETAIL_OCTAVES {
            let fade = super::landscape::nyquist_fade(w, self.m_nominal);
            if fade > 0.0 {
                let half_blocks = 0.5 * w / self.m_nominal;
                let slope_w = (0.45 * land_m * half_blocks / DETAIL_AMPLITUDE_M).min(1.0);
                let s = splitmix64(self.detail_seed.wrapping_add(u64::from(o)));
                sum += amp
                    * fade
                    * slope_w
                    * super::math::value_noise3(s, scale3(dir, radius / w));
            }
            norm += amp;
            amp *= 0.5;
            w *= 0.5;
        }
        if norm == 0.0 {
            0.0
        } else {
            DETAIL_AMPLITUDE_M * (sum / norm).clamp(-1.0, 1.0)
        }
    }

    /// Continuous elevation (m) under a planet-frame unit direction.
    pub fn elevation_at_dir(&self, dir: [f64; 3]) -> f64 {
        let st = self.stencil(dir);
        let elev = self.plane(self.elevation);
        st.blend(|c| plane_f64(elev, c)) + self.detail_m(dir)
    }

    // -----------------------------------------------------------------------------------------
    // Vertical helpers
    // -----------------------------------------------------------------------------------------

    fn surface_ys(&self, elev_m: f64) -> (i32, i32) {
        let vb = self.projection.vertical();
        let floor_y = elev_m_to_y(vb, elev_m)
            .floor()
            .clamp(vb.min_y as f64, vb.max_y as f64) as i32;
        let surface = if self.has_fluid {
            floor_y.max(vb.sea_level_y - 1)
        } else {
            floor_y
        };
        (surface, floor_y)
    }

    fn radial_map(&self, elev_m: f64, interior: &InteriorProfile) -> DeepTimeResult<RadialMap> {
        let vb = self.projection.vertical();
        let r = self.model.body_params.radius_m;
        match vb.depth_mode {
            DepthMode::SingleRadialColumn => RadialMap::column(vb, elev_m, r),
            DepthMode::MultiShell => RadialMap::shell(vb, 0, elev_m, interior, r),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Columns
    // -----------------------------------------------------------------------------------------

    /// Immutable base column of block `(bx, bz)`.
    pub fn evaluate_base_column(&self, bx: i64, bz: i64) -> DeepTimeResult<BaseColumnSample> {
        let p = self.projection.block_to_sphere(bx, bz)?;
        self.base_column_at(&p)
    }

    fn base_column_at(&self, p: &ProjectedPoint) -> DeepTimeResult<BaseColumnSample> {
        self.base_column_with_candidates(p, None, 0.0)
    }

    /// Indices of every anchored feature whose support may reach a block centred within
    /// `angular_radius` (rad) of the planet-frame unit direction `center` (sorted, unique), from
    /// the same spatial index the chunk compiler uses. Pass them to
    /// [`Self::evaluate_base_column_among`] for blocks inside that cap.
    pub fn feature_candidates_in_cap(&self, center: [f64; 3], angular_radius: f64) -> Vec<usize> {
        let vb = self.projection.vertical();
        let mut hits = Vec::new();
        self.feature_bvh.append_cap_hits(
            &self.projection,
            center,
            angular_radius,
            [vb.min_y, vb.max_y],
            &mut hits,
        );
        hits.sort_unstable();
        hits.dedup();
        hits
    }

    /// [`Self::evaluate_base_column`] restricted to the features in `candidates`. Equal to it
    /// whenever `candidates` came from [`Self::feature_candidates_in_cap`] over a cap that
    /// contains the block's centre; that is how many-column readers (map tiles) skip the
    /// features far from the block.
    pub fn evaluate_base_column_among(
        &self,
        bx: i64,
        bz: i64,
        candidates: &[usize],
    ) -> DeepTimeResult<BaseColumnSample> {
        let p = self.projection.block_to_sphere(bx, bz)?;
        self.base_column_with_candidates(&p, Some(candidates), 0.0)
    }

    /// Climate at block `(bx, y, bz)` (see [`super::climate`]).
    pub fn climate_at(&self, bx: i64, y: i32, bz: i64) -> DeepTimeResult<ClimateSample> {
        let base = self.evaluate_base_column(bx, bz)?;
        Ok(self.column_climate(&base, y))
    }

    /// Climate of an evaluated base column at height `y`.
    pub fn column_climate(&self, base: &BaseColumnSample, y: i32) -> ClimateSample {
        let vb = self.projection.vertical();
        let st = self.stencil(base.dir_unit);
        let precip = self.precip.map(|id| {
            let b = self.plane(id);
            // m/s of water to mm/yr.
            st.blend(|c| plane_f64(b, c)) * 1_000.0 * 31_557_600.0
        });
        let koppen = self.koppen_at(base);
        let surface = if base.fluid.is_some() {
            0.0
        } else if base.fill_top_y > base.ocean_floor_y {
            y_to_elev_m(vb, base.fill_top_y as f64 + 1.0)
        } else {
            base.elevation_m
        };
        let altitude = y_to_elev_m(vb, y as f64 + 0.5);
        super::climate::estimate(
            base.dir_unit,
            surface,
            altitude,
            f64::from(base.surface_temp_k),
            precip,
            koppen,
            base.fluid.is_some(),
        )
    }

    /// Published Koppen code of the column's categorical cell.
    pub fn koppen_at(&self, base: &BaseColumnSample) -> Option<u16> {
        self.koppen.and_then(|id| match self.plane(id) {
            FieldBuffer::U16(v) => v.get(base.cell as usize).copied(),
            _ => None,
        })
    }

    pub(super) fn feature_bvh(&self) -> &FaceSpatialBvh {
        &self.feature_bvh
    }

    fn build_feature_bvh(
        projection: &WorldProjection,
        features: &[Feature],
        m_nominal: f64,
        radius: f64,
    ) -> DeepTimeResult<FaceSpatialBvh> {
        let vb = projection.vertical();
        let supports = features.iter().enumerate().flat_map(|(index, f)| {
            let footprint = f.footprint_blocks;
            let isotropic = f.rule.isotropic_in_realized_units;
            let cylindrical = projection.kind() == ProjectionKind::Cylindrical;
            // The net chart Jacobian has operator norm at most 2 * nominal.
            // The cylindrical maximum is nominal. Margins bound rounding in
            // the inverse metric outside the cylindrical polar caps.
            let scale = match (isotropic, cylindrical) {
                (true, false) => 2.001,
                (true, true) => 1.001,
                (false, _) => 1.0,
            };
            let support = DisplacedSupport {
                index,
                center_unit: f.pos,
                angular_radius: scale * footprint * m_nominal / radius,
                // Depths are surface-relative. In particular an ore winner is
                // picked before depth tests, so retain the full vertical budget.
                y_min: vb.min_y,
                y_max: vb.max_y,
            };
            let antipode = isotropic.then(|| DisplacedSupport {
                center_unit: scale3(f.pos, -1.0),
                // The reference's degenerate tangent branch also accepts this cap.
                angular_radius: 1e-14,
                ..support
            });
            let polar_cap = |sign| {
                (isotropic && cylindrical).then(|| DisplacedSupport {
                    center_unit: projection.net_to_planet([0.0, sign, 0.0]),
                    // Inside this cap the reference's inverse metric can approach
                    // singularity. Retain all isotropic records there. Outside,
                    // the metric condition number is bounded by 1/sin(0.001)^2.
                    angular_radius: 0.001,
                    ..support
                })
            };
            [Some(support), antipode, polar_cap(1.0), polar_cap(-1.0)]
                .into_iter()
                .flatten()
        });
        FaceSpatialBvh::from_displaced_supports(projection, supports)
    }

    pub(super) fn base_column_with_candidates(
        &self,
        p: &ProjectedPoint,
        candidates: Option<&[usize]>,
        elevation_offset_m: f64,
    ) -> DeepTimeResult<BaseColumnSample> {
        let dir = p.dir_unit;
        let st = self.stencil(dir);
        let cfg = self.landscape.config;
        let cell = if cfg.smooth_borders {
            self.locate(self.landscape.dithered_dir(dir))
        } else {
            self.locate(dir)
        };
        let elev_buf = self.plane(self.elevation);
        let macro_elevation_m = st.blend(|c| plane_f64(elev_buf, c)) + self.detail_m(dir);

        let interior = {
            let prof = &self.model.interior;
            let f = |g: fn(&InteriorProfile) -> f32| st.blend(|c| g(&prof[c]) as f64) as f32;
            InteriorProfile {
                moho_depth_m: f(|p| p.moho_depth_m),
                lab_depth_m: f(|p| p.lab_depth_m),
                cmb_depth_m: f(|p| p.cmb_depth_m),
                icb_depth_m: f(|p| p.icb_depth_m),
                surface_heat_flow_w_m2: f(|p| p.surface_heat_flow_w_m2),
                surface_gravity_m_s2: f(|p| p.surface_gravity_m_s2),
                surface_temp_k: f(|p| p.surface_temp_k),
                mantle_temp_k: f(|p| p.mantle_temp_k),
            }
        };
        let mut surface_temp_k = match self.climate_temp {
            Some(id) => {
                let b = self.plane(id);
                st.blend(|c| plane_f64(b, c)) as f32
            }
            None => interior.surface_temp_k,
        };

        // Anchored features under the total ScalePolicy.
        let r = self.model.body_params.radius_m;
        let j = p.jacobian_m_per_unit;
        // Metric tensor G = J J^T is invariant under lattice isometries (bit-exact).
        let g00 = j[0][0] * j[0][0] + j[0][1] * j[0][1];
        let g01 = j[0][0] * j[1][0] + j[0][1] * j[1][1];
        let g11 = j[1][0] * j[1][0] + j[1][1] * j[1][1];
        let det = g00 * g11 - g01 * g01;
        let (east, north) = self.projection.local_basis(dir);
        let mut dip_offset_m = 0.0;
        let mut ore: Option<OreHit> = None;
        let mut body: Option<(usize, f64, f64)> = None;
        let mut contact: Option<ContactHit> = None;
        let mut landform = LandformEffect::default();
        let mut any_landform = false;
        let vb = self.projection.vertical();
        for i in 0..candidates.map_or(self.features.len(), <[usize]>::len) {
            let index = candidates.map_or(i, |indices| indices[i]);
            let f = &self.features[index];
            if candidates.is_some()
                && match f.shape {
                    FeatureShape::Contact { .. } => contact.is_some(),
                    FeatureShape::Ore { grade, .. } => {
                        ore.is_some_and(|hit| grade.max(0.0) as f32 <= hit.grade)
                    }
                    FeatureShape::Body { spec, .. } => {
                        ore.is_some_and(|hit| spec.grade.max(0.0) as f32 <= hit.grade)
                    }
                    FeatureShape::Dip { .. } | FeatureShape::Landform { .. } => false,
                }
            {
                continue;
            }
            let theta = angle_between(dir, f.pos);
            let t = sub3(f.pos, scale3(dir, dot3(dir, f.pos)));
            let tn = norm3(t);
            let (de, dn) = if tn < 1e-15 {
                (0.0, 0.0)
            } else {
                let k = theta * r / tn;
                (dot3(t, east) * k, dot3(t, north) * k)
            };
            let r_blocks = if f.rule.isotropic_in_realized_units {
                // |J^{-1} d|^2 = d^T G^{-1} d.
                ((g11 * de * de - 2.0 * g01 * de * dn + g00 * dn * dn) / det).sqrt()
            } else {
                theta * r / self.m_nominal
            };
            let mut footprint = f.footprint_blocks;
            if let FeatureShape::Body { spec, .. } = f.shape
                && spec.rx_m != spec.ry_m
                && tn >= 1e-15
            {
                // Elliptical plan: scale the support along the column's metric direction.
                let (sy, cy) = sin_cos(spec.yaw_rad);
                let d = (de * de + dn * dn).sqrt();
                let (u, v) = ((de * cy + dn * sy) / d, (dn * cy - de * sy) / d);
                let ru = spec.rx_m.max(spec.ry_m);
                let radius = 1.0
                    / (u * u / (spec.rx_m * spec.rx_m) + v * v / (spec.ry_m * spec.ry_m)).sqrt();
                footprint *= radius / ru;
            }
            let w = bump(r_blocks / footprint);
            if w <= 0.0 {
                continue;
            }
            match f.shape {
                FeatureShape::Ore {
                    grade,
                    top_m,
                    bottom_m,
                    material,
                    commodity,
                } => {
                    let g = (grade * w) as f32;
                    if ore.is_none_or(|o| g > o.grade) {
                        ore = Some(OreHit {
                            stable_id: f.stable_id,
                            grade: g,
                            top_depth_m: top_m,
                            bottom_depth_m: bottom_m,
                            material,
                            commodity,
                            zones: None,
                        });
                        body = None;
                    }
                }
                FeatureShape::Body { spec, .. } => {
                    let g = (spec.grade * w) as f32;
                    if ore.is_none_or(|o| g > o.grade) {
                        ore = Some(OreHit {
                            stable_id: f.stable_id,
                            grade: g,
                            top_depth_m: 0.0,
                            bottom_depth_m: 0.0,
                            material: None,
                            commodity: spec.commodity,
                            zones: None,
                        });
                        let (sy, cy) = sin_cos(spec.yaw_rad);
                        body = Some((index, r_blocks / footprint, dn * cy - de * sy));
                    }
                }
                FeatureShape::Landform { spec } => {
                    let d = (de * de + dn * dn).sqrt();
                    let dirn = if d > 0.0 {
                        (de / d, dn / d)
                    } else {
                        (1.0, 0.0)
                    };
                    spec.eval(
                        f.stable_id,
                        r_blocks / footprint,
                        dirn,
                        dir,
                        r,
                        macro_elevation_m,
                        vb.land_m_per_unit,
                        self.has_fluid,
                        &mut landform,
                    );
                    any_landform = true;
                }
                FeatureShape::Dip { tan_dip, dip_dir } => {
                    let x_m = dot3(sub3(dir, f.pos), dip_dir) * r;
                    let e_nat = self.m_nominal / vb.ocean_m_per_unit;
                    let e_eff = e_nat.min(f.rule.max_apparent_dip_exaggeration);
                    dip_offset_m += x_m * tan_dip * (e_eff / e_nat) * w;
                }
                FeatureShape::Contact { material, top_m } => {
                    if contact.is_none() {
                        contact = Some(ContactHit {
                            stable_id: f.stable_id,
                            material,
                            top_depth_m: top_m,
                        });
                    }
                }
            }
        }

        // Surface: macro field, process-conditioned relief, landforms, optional mesoscale.
        let mut elevation_m = macro_elevation_m;
        if cfg.amplification
            && let Some(d) = &self.landscape.derived
        {
            let b = |v: &[f32]| st.blend(|c| f64::from(v[c]));
            let process = ColumnProcess {
                relief_m: b(&d.relief_m),
                orogen: b(&d.orogen),
                rift: b(&d.rift),
                glacial: b(&d.glacial),
                fluvial: b(&d.fluvial),
                sediment_m: b(&d.sediment_m),
                contrast: b(&d.contrast),
            };
            let amp = self
                .landscape
                .amplify(dir, macro_elevation_m, &process, dip_offset_m);
            if amp != 0.0 {
                elevation_m += amp * (1.0 - landform.suppress);
            }
        }
        if landform.offset_m != 0.0 {
            elevation_m += landform.offset_m;
        }
        let elevation_m = if elevation_offset_m == 0.0 {
            elevation_m
        } else {
            elevation_m + elevation_offset_m
        };

        // Inland water, ice sheets, rivers and playas reshape the bed.
        let mut elevation_m = elevation_m;
        let mut fill_m = None;
        let mut inland = None;
        let mut playa_m = 0.0;
        if cfg.inland_water {
            let w = &self.landscape.water;
            let b =
                |v: &Option<Vec<f32>>| v.as_ref().map_or(0.0, |v| st.blend(|c| f64::from(v[c])));
            let presence = b(&w.lake_mask);
            let water = ColumnWater {
                ice_m: b(&w.ice_m),
                ice_margin_cells: b(&w.ice_margin_cells),
                ice_shore_gain: b(&w.ice_shore_gain),
                lake_presence: presence,
                lake_level_m: if presence > 0.0 {
                    b(&w.lake_level_m) / presence
                } else {
                    0.0
                },
                lake_depth_m: if presence > 0.0 {
                    b(&w.lake_depth_m) / presence
                } else {
                    0.0
                },
                evaporite_m: b(&w.evaporite_m).max(0.0),
            };
            // The surface without the amplified relief: what a playa floor flattens to. It keeps
            // the landforms, so a salt pan does not slice a cone or a dome off at its edge.
            let mut smooth_m = macro_elevation_m;
            if landform.offset_m != 0.0 {
                smooth_m += landform.offset_m;
            }
            if elevation_offset_m != 0.0 {
                smooth_m += elevation_offset_m;
            }
            let geo_cell = self.locate(dir);
            let shaped = self.landscape.shape_water(
                dir,
                geo_cell,
                smooth_m,
                elevation_m,
                &water,
                self.has_fluid,
                landform.cenote_level_m,
            );
            elevation_m = shaped.bed_m;
            fill_m = shaped.fill_m;
            inland = shaped.kind;
            playa_m = shaped.playa_m;
        }
        if cfg.amplification {
            // Lapse the air above relief that rose or fell relative to the macro surface.
            let lift = elevation_m.max(0.0) - macro_elevation_m.max(0.0);
            surface_temp_k = (f64::from(surface_temp_k) - 0.0065 * lift) as f32;
        }

        let cap = match landform.cap {
            Some(material) if landform.cap_m > 0.0 => Some(CapLayer {
                material,
                formation: landform.cap_formation,
                thickness_m: landform.cap_m,
            }),
            _ => match self.landscape.halite {
                Some(material) if playa_m > 0.0 => Some(CapLayer {
                    material,
                    formation: playa_formation(),
                    thickness_m: playa_m,
                }),
                _ => None,
            },
        };
        let surface_material = match (cap, self.rock) {
            (Some(c), _) => c.material,
            (None, Some(id)) => match self.plane(id) {
                FieldBuffer::U16(v) => MaterialId(v[cell]),
                _ => unreachable!("validated as U16 at construction"),
            },
            (None, None) => self.model.strata[cell].top_material().ok_or_else(|| {
                DeepTimeError::unknown_material(&format!(
                    "column cell {cell} has neither surface.rock_id nor a surviving stratum"
                ))
            })?,
        };
        let shaped = cfg.any() || any_landform;
        let strata_shift_m = if shaped {
            (elevation_m - elevation_offset_m) - macro_elevation_m
        } else {
            0.0
        };

        let (ocean_surface_y, ocean_floor_y) = self.surface_ys(elevation_m);
        let radial = self.radial_map(elevation_m, &interior)?;
        let (moho, _, cmb, icb) = guarded_interfaces(&interior);
        let iface_y = |d: f64| (radial.y_at_depth(d) - 0.5).floor() as i32;
        let ocean = self.has_fluid && ocean_floor_y < vb.sea_level_y;
        let fluid = if ocean {
            Some(if surface_temp_k as f64 > FREEZING_K {
                VoxelKind::Water
            } else {
                VoxelKind::Ice
            })
        } else {
            None
        };

        // Inland fill and perennial snow above the bed.
        let mut fill_top_y = if ocean {
            ocean_surface_y
        } else {
            ocean_floor_y
        };
        let mut fill_ice_voxels = 0;
        if ocean {
            inland = None;
        } else if let (Some(top_m), Some(kind)) = (fill_m, inland) {
            let y = elev_m_to_y(vb, top_m).floor();
            let top = if kind == InlandWater::Glacier {
                y
            } else {
                y - 1.0
            };
            let top = top.clamp(vb.min_y as f64, vb.max_y as f64) as i32;
            if top > ocean_floor_y {
                fill_top_y = top;
                let depth = top - ocean_floor_y;
                fill_ice_voxels = if kind == InlandWater::Glacier {
                    depth
                } else if f64::from(surface_temp_k) <= FREEZING_K {
                    (1 + ((FREEZING_K - f64::from(surface_temp_k)) / 8.0) as i32).min(depth)
                } else {
                    0
                };
            } else {
                inland = None;
            }
        } else {
            inland = None;
        }
        let snowcap_voxels = if cfg.inland_water
            && !ocean
            && (inland.is_none() || inland == Some(InlandWater::Glacier))
            && surface_temp_k < 265.0
        {
            1.min(vb.max_y - fill_top_y.max(ocean_floor_y))
        } else {
            0
        };
        let surface_y = if ocean {
            ocean_surface_y
        } else {
            fill_top_y.max(ocean_floor_y) + snowcap_voxels
        };

        // Zoned mineral body intervals of the winning body in this column.
        if let (Some((index, rho, along)), Some(hit)) = (body, ore.as_mut())
            && let FeatureShape::Body { spec, anchor_cell } = self.features[index].shape
        {
            let depths = body_depths(
                &spec,
                &self.model.strata[cell],
                Some(&self.model.strata[anchor_cell]),
            );
            let scale = BodyScale {
                min_half_thickness_m: MIN_BODY_HALF_THICKNESS_VOXELS * vb.land_m_per_unit,
                voxel_m: vb.land_m_per_unit,
            };
            let zones = column_zones(&spec, hit.grade, rho, along, depths, &scale);
            let (mut top, mut bottom) = (f64::INFINITY, f64::NEG_INFINITY);
            for (a, b) in zones.intervals() {
                if a <= b {
                    top = top.min(a);
                    bottom = bottom.max(b);
                }
            }
            hit.top_depth_m = top;
            hit.bottom_depth_m = bottom;
            hit.zones = Some(zones);
        }

        let mut ext_heat = 0.0;
        let mut ext_rho = 0.0;
        for ch in &self.channels {
            let b = self.plane(ch.field);
            let v = st.blend(|c| plane_f64(b, c));
            ext_heat += v * ch.heat_flux_w_m2;
            ext_rho += v * ch.density_offset_kg_m3;
        }

        let ore_seed = splitmix64(
            dir[0].to_bits() ^ dir[1].to_bits().rotate_left(21) ^ dir[2].to_bits().rotate_left(42),
        );
        Ok(BaseColumnSample {
            dir_unit: dir,
            cell: cell as u32,
            elevation_m,
            surface_y,
            ocean_floor_y,
            surface_material,
            interior,
            moho_y: iface_y(moho),
            cmb_y: iface_y(cmb),
            icb_y: iface_y(icb),
            fluid,
            surface_temp_k,
            radial,
            dip_offset_m,
            ore,
            contact,
            extension_heat_flux_w_m2: ext_heat,
            extension_density_offset_kg_m3: ext_rho,
            macro_elevation_m,
            fill_top_y,
            fill_ice_voxels,
            inland,
            snowcap_voxels,
            strata_shift_m,
            cap,
            cave_bias: landform.cave_bias as f32,
            ore_seed,
            canonical_xz: [p.canonical_bx as f64 + 0.5, p.canonical_bz as f64 + 0.5],
        })
    }

    /// Overlay state under a planet-frame direction (pure-Rust cell lookup).
    fn overlay_at(&self, snap: &LiveOverlaySnapshot, dir: [f64; 3]) -> OverlayColumn {
        let nd = snap.grid.n_d() as i64;
        let (face, xi, eta) = dir_to_face_xi_eta(dir);
        let i = (((xi + 1.0) * 0.5 * nd as f64).floor() as i64).clamp(0, nd - 1) as usize;
        let j = (((eta + 1.0) * 0.5 * nd as f64).floor() as i64).clamp(0, nd - 1) as usize;
        let cell = snap.grid.cell_index(face, i, j);
        let fallout = snap
            .tracers
            .iter()
            .filter(|t| t.class == TracerClass::Fallout)
            .map(|t| t.deposited_kg_m2[cell])
            .sum();
        OverlayColumn {
            cell: cell as u32,
            overlay_epoch: snap.overlay_epoch,
            snow_depth_m: snap.snow_depth_m[cell],
            sea_ice_m: snap.sea_ice_m[cell],
            temp_k: snap.temp_k[cell],
            fallout_kg_m2: fallout,
        }
    }

    pub(super) fn compose(
        &self,
        bx: i64,
        bz: i64,
        base: BaseColumnSample,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> ColumnSample {
        let vb = self.projection.vertical();
        let ov = overlay.map(|s| self.overlay_at(s, base.dir_unit));
        let (mut snow_voxels, mut sea_ice_voxels) = (0, 0);
        if let Some(o) = &ov {
            // Live snow settles on land, glaciers and frozen inland water, never on open water.
            let settles = base.inland.is_none() || base.fill_ice_voxels > 0;
            if base.fluid.is_none() && settles && o.snow_depth_m >= MIN_REALIZED_COVER_M {
                snow_voxels = ((o.snow_depth_m as f64 / vb.land_m_per_unit).ceil() as i32).max(1);
                snow_voxels = snow_voxels.min(vb.max_y - base.surface_y);
            }
            if base.fluid == Some(VoxelKind::Water) && o.sea_ice_m >= MIN_REALIZED_COVER_M {
                let depth = vb.sea_level_y - 1 - base.ocean_floor_y;
                sea_ice_voxels = ((o.sea_ice_m as f64 / vb.ocean_m_per_unit).ceil() as i32)
                    .max(1)
                    .min(depth);
            }
        }
        ColumnSample {
            bx,
            bz,
            base,
            overlay: ov,
            surface_y: base.surface_y + snow_voxels,
            snow_voxels,
            sea_ice_voxels,
        }
    }

    /// Base column composed with an uncached overlay (the base part is never modified).
    pub fn evaluate_column_with_overlay(
        &self,
        bx: i64,
        bz: i64,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<ColumnSample> {
        if let Some(s) = overlay {
            self.check_overlay(s)?;
        }
        let base = self.evaluate_base_column(bx, bz)?;
        Ok(self.compose(bx, bz, base, overlay))
    }

    /// Composes an already evaluated (for example cached) base column with an overlay.
    pub fn compose_cached_base(
        &self,
        bx: i64,
        bz: i64,
        base: BaseColumnSample,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<ColumnSample> {
        if let Some(s) = overlay {
            self.check_overlay(s)?;
        }
        Ok(self.compose(bx, bz, base, overlay))
    }

    // -----------------------------------------------------------------------------------------
    // Voxels
    // -----------------------------------------------------------------------------------------

    /// Voxel `(bx, by, bz)` composed with an optional overlay.
    pub fn evaluate_voxel_with_overlay(
        &self,
        bx: i64,
        by: i32,
        bz: i64,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<VoxelMaterial> {
        let vb = self.projection.vertical();
        if by < vb.min_y || by > vb.max_y {
            return Err(DeepTimeError::invalid_config(format!(
                "voxel y {by} outside the vertical budget [{}, {}]",
                vb.min_y, vb.max_y
            )));
        }
        let col = self.evaluate_column_with_overlay(bx, bz, overlay)?;
        Ok(self.voxel_in_column(&col, by))
    }

    /// Interior layer at voxel `by` of a base column.
    pub fn layer_at(&self, base: &BaseColumnSample, by: i32) -> InteriorLayerKind {
        let depth = base.radial.depth_below_surface_m(by as f64 + 0.5).max(0.0);
        base.interior
            .sample_at_depth(depth, self.model.body_params.radius_m)
            .layer
    }

    pub(super) fn voxel_in_column(&self, col: &ColumnSample, by: i32) -> VoxelMaterial {
        self.voxel_with_host(col, by, None, true)
    }

    /// The reference voxel function. `compiled` hands in a crust host and cave bit already
    /// proven for this voxel. `voids` must be `true` unless the caller has proven that no
    /// landform void's bounds reach this voxel; then the void scan is skipped.
    pub(super) fn voxel_with_host(
        &self,
        col: &ColumnSample,
        by: i32,
        compiled: Option<(CrustHost, bool)>,
        voids: bool,
    ) -> VoxelMaterial {
        let base = &col.base;
        let air_t = col.overlay.map_or(base.surface_temp_k, |o| o.temp_k);
        let top_fallout = |mut v: VoxelMaterial| {
            if by == col.surface_y {
                v.fallout_kg_m2 = col.overlay.map_or(0.0, |o| o.fallout_kg_m2);
            }
            v
        };
        if by > base.ocean_floor_y {
            if by <= base.fill_top_y {
                let kind = match base.fluid {
                    // Ocean: the fill top is the sea surface.
                    Some(fluid) => {
                        if fluid == VoxelKind::Water && by > base.fill_top_y - col.sea_ice_voxels {
                            VoxelKind::Ice
                        } else {
                            fluid
                        }
                    }
                    None if by > base.fill_top_y - base.fill_ice_voxels => VoxelKind::Ice,
                    None => VoxelKind::Water,
                };
                return top_fallout(VoxelMaterial {
                    kind,
                    temperature_k: air_t,
                    ..VoxelMaterial::air(air_t)
                });
            }
            if by <= col.surface_y {
                return top_fallout(VoxelMaterial {
                    kind: VoxelKind::Snow,
                    temperature_k: air_t,
                    ..VoxelMaterial::air(air_t)
                });
            }
            return VoxelMaterial::air(air_t);
        }

        let y = by as f64 + 0.5;
        let depth = base.radial.depth_below_surface_m(y).max(0.0);
        let r = self.model.body_params.radius_m;
        let (layer, interior_k) = base.interior.layer_and_temperature_at_depth(depth, r);
        let v = match layer {
            InteriorLayerKind::Crust => {
                let temp = base.crust_temperature(depth, interior_k);
                let (host, cave) = compiled.unwrap_or_else(|| {
                    let host = self.crust_host(base, depth);
                    let below = base.radial.surface_y - y;
                    let cave = base.fluid.is_none()
                        && (CAVE_MIN_DEPTH_BLOCKS..=CAVE_MAX_DEPTH_BLOCKS).contains(&below)
                        && self.cave_at(base, y, host.material);
                    (host, cave)
                });
                let CrustHost {
                    material,
                    formation,
                    mut ore_grade,
                    mut ore_commodity,
                    ore_density,
                } = host;
                if ore_grade > 0.0 && ore_density != u16::MAX {
                    // Disseminated zones keep a deterministic fraction of their voxels.
                    let draw = splitmix64(base.ore_seed ^ (by as i64 as u64)) & 0xFFFF;
                    if draw >= u64::from(ore_density) {
                        ore_grade = 0.0;
                        ore_commodity = None;
                    }
                }
                let kind = match material {
                    Some(m) if self.is_ice[m.0 as usize] => VoxelKind::Ice,
                    _ => VoxelKind::Bedrock,
                };
                if cave {
                    VoxelMaterial {
                        kind: VoxelKind::Air,
                        material_id: None,
                        formation_id: formation,
                        ore_grade: 0.0,
                        ore_commodity: None,
                        is_cave: true,
                        temperature_k: temp,
                        fallout_kg_m2: 0.0,
                    }
                } else {
                    let rock = VoxelMaterial {
                        kind,
                        material_id: material,
                        formation_id: formation,
                        ore_grade,
                        ore_commodity,
                        is_cave: false,
                        temperature_k: temp,
                        fallout_kg_m2: 0.0,
                    };
                    if !voids || self.landform_sdf.is_empty() {
                        rock
                    } else {
                        self.apply_landform_sdf(base, by, rock)
                    }
                }
            }
            layer => VoxelMaterial {
                kind: match layer {
                    InteriorLayerKind::OuterCoreLiquid => VoxelKind::OuterCoreLiquid,
                    InteriorLayerKind::InnerCoreSolid => VoxelKind::InnerCoreSolid,
                    _ => VoxelKind::Mantle,
                },
                material_id: None,
                formation_id: layer_formation(layer),
                ore_grade: 0.0,
                ore_commodity: None,
                is_cave: false,
                temperature_k: interior_k,
                fallout_kg_m2: 0.0,
            },
        };
        top_fallout(v)
    }

    /// Crust host at `depth` below the solid surface. Every decision is a threshold on
    /// `depth` (the cap) or on `depth - strata_shift_m` (contacts, strata, ore zones), which the
    /// compiled host runs cut with the same comparisons.
    pub(super) fn crust_host(&self, base: &BaseColumnSample, depth: f64) -> CrustHost {
        if let Some(cap) = base.cap
            && depth < cap.thickness_m
        {
            return CrustHost {
                material: Some(cap.material),
                formation: cap.formation,
                ore_grade: 0.0,
                ore_commodity: None,
                ore_density: u16::MAX,
            };
        }
        let depth = depth - base.strata_shift_m;
        let (mut material, mut formation) = match base.contact {
            Some(c) if depth >= c.top_depth_m => (Some(c.material), c.stable_id),
            _ => self.stratum(base, depth - base.dip_offset_m),
        };
        let mut ore_grade = 0.0;
        let mut ore_commodity = None;
        let mut ore_density = u16::MAX;
        if let Some(o) = base.ore {
            match o.zones {
                None => {
                    if depth >= o.top_depth_m && depth <= o.bottom_depth_m {
                        ore_grade = o.grade;
                        ore_commodity = o.commodity;
                        if o.material.is_some() {
                            material = o.material;
                            formation = o.stable_id;
                        }
                    }
                }
                Some(z) => {
                    if let Some((grade, commodity, density)) = z.at(depth) {
                        ore_grade = grade;
                        ore_commodity = commodity.unwrap_or(o.commodity);
                        ore_density = density;
                    }
                }
            }
        }
        CrustHost {
            material,
            formation,
            ore_grade,
            ore_commodity,
            ore_density,
        }
    }

    pub(super) fn rock_kind(&self, material: MaterialId) -> DeepTimeResult<VoxelKind> {
        self.model.material_catalog.get(material)?;
        Ok(if self.is_ice[material.0 as usize] {
            VoxelKind::Ice
        } else {
            VoxelKind::Bedrock
        })
    }

    /// Stratum `(material, formation)` at `depth_m` below the surface (top-down walk of the
    /// surviving units); below the stack is crystalline basement (`material_id = None`).
    fn stratum(&self, base: &BaseColumnSample, depth_m: f64) -> (Option<MaterialId>, StableId) {
        let stack = &self.model.strata[base.cell as usize];
        let mut top = 0.0;
        for u in stack.units[..stack.truncation_index].iter().rev() {
            let t = u.remaining_thickness_m as f64;
            if t <= 0.0 {
                continue;
            }
            if depth_m < top + t {
                return (Some(u.material_id), u.formation_id);
            }
            top += t;
        }
        (None, basement_formation())
    }

    /// Cave decision of the crust voxel centred at `y` with host `material`. Legacy
    /// configurations use one lithology-blind threshold; with `lithology_caves` the threshold
    /// follows the host class (karst and evaporites cave most, loose sediment never) and the
    /// column's landform cave bias (karst fields, lava-tube flanks).
    pub(super) fn cave_at(
        &self,
        base: &BaseColumnSample,
        y: f64,
        material: Option<MaterialId>,
    ) -> bool {
        let rule = self.projection.realization().scale_policy.caves;
        let wavelength = (4.0 * rule.min_footprint_units).max(16.0);
        let sea = self.projection.vertical().sea_level_y as f64;
        let radius_blocks = self.model.body_params.radius_m / self.m_nominal + (y - sea);
        let n = super::math::value_noise3(
            self.cave_seed,
            scale3(base.dir_unit, radius_blocks / wavelength),
        );
        if !self.landscape.config.lithology_caves {
            return n > CAVE_THRESHOLD;
        }
        let shift = material.map_or(
            cave_threshold_shift(super::landscape::CaveClass::Crystalline),
            |m| cave_threshold_shift(self.landscape.cave_classes[m.0 as usize]),
        );
        n > CAVE_THRESHOLD + shift - 0.1 * f64::from(base.cave_bias)
    }

    // -----------------------------------------------------------------------------------------
    // Chunk compiler
    // -----------------------------------------------------------------------------------------

    /// Compiles every section of chunk `(cx, cz)` (`vertical.section_count()` sections).
    pub fn compile_chunk_sections(
        &self,
        cx: i64,
        cz: i64,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<CompiledChunk> {
        let view = self.view_with_overlay(overlay)?;
        let program = super::program::ChunkGeologyProgram::compile_chunk(self, cx, cz)?;
        Ok(program.execute_with_view(overlay, view))
    }

    /// [`Self::compile_chunk_sections`] together with the chunk's 256 base columns in
    /// `x + 16 * z` order, each equal to [`Self::evaluate_base_column`] of its block. Callers
    /// that also classify columns (biomes, surface cover) read them here instead of evaluating
    /// the columns a second time.
    pub fn compile_chunk_with_columns(
        &self,
        cx: i64,
        cz: i64,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<(CompiledChunk, Vec<BaseColumnSample>)> {
        let view = self.view_with_overlay(overlay)?;
        let program = super::program::ChunkGeologyProgram::compile_chunk(self, cx, cz)?;
        let columns = program.base_columns();
        Ok((program.execute_with_view(overlay, view), columns))
    }

    /// Independent point-by-point oracle for the compiled chunk, including its packed form.
    pub fn compile_chunk_sections_reference(
        &self,
        cx: i64,
        cz: i64,
        overlay: Option<&LiveOverlaySnapshot>,
    ) -> DeepTimeResult<CompiledChunk> {
        let view = self.view_with_overlay(overlay)?;
        let vb = *self.projection.vertical();
        let (x0, z0) = (chunk_origin(cx)?, chunk_origin(cz)?);
        let mut cols = Vec::with_capacity(256);
        for lz in 0..16 {
            for lx in 0..16 {
                let (bx, bz) = (x0 + lx, z0 + lz);
                let base = self.evaluate_base_column(bx, bz)?;
                cols.push(self.compose(bx, bz, base, overlay));
            }
        }
        let mut surface_y = [0i32; 256];
        let mut ocean_floor_y = [0i32; 256];
        for (k, c) in cols.iter().enumerate() {
            surface_y[k] = c.surface_y;
            ocean_floor_y[k] = c.base.ocean_floor_y;
        }
        let mut sections = Vec::with_capacity(vb.section_count());
        for index in 0..vb.section_count() {
            let y0 = vb.min_y + 16 * index as i32;
            let mut voxels = Vec::with_capacity(4096);
            for ly in 0..16 {
                for c in &cols {
                    voxels.push(self.voxel_in_column(c, y0 + ly));
                }
            }
            let (t_lo, t_hi) = voxels
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |a, v| {
                    (a.0.min(v.temperature_k), a.1.max(v.temperature_k))
                });
            let first = voxels[0];
            let open_sky = voxels
                .iter()
                .all(|v| v.kind == VoxelKind::Air && !v.is_cave);
            let content = if open_sky {
                SectionContent::EmptyAir
            } else if voxels.iter().all(|v| v.same_block(&first)) {
                SectionContent::SingleValue(voxels[8 * 256])
            } else {
                SectionContent::Mixed(voxels.into_boxed_slice())
            };
            sections.push(CompiledSection {
                index,
                y_base: y0,
                content,
                temperature_range_k: (!open_sky).then_some((t_lo, t_hi)),
            });
        }
        Ok(CompiledChunk {
            cx,
            cz,
            view,
            min_y: vb.min_y,
            sections,
            surface_y,
            ocean_floor_y,
        })
    }

    // -----------------------------------------------------------------------------------------
    // Conservative surface bounds (supercruise, LOD envelopes)
    // -----------------------------------------------------------------------------------------

    fn stencil_origin(&self, dir: [f64; 3]) -> (usize, i64, i64) {
        let (face, i, j) = self.stencil_coords(dir);
        (face, i.floor() as i64, j.floor() as i64)
    }

    /// Min/max elevation over the union of the dilated 6x6 stencils with these origins.
    fn stencil_envelope(&self, face: usize, i: [i64; 2], j: [i64; 2], lo: &mut f64, hi: &mut f64) {
        let elev = self.plane(self.elevation);
        for row in j[0] - 2..=j[1] + 3 {
            for col in i[0] - 2..=i[1] + 3 {
                let c = self.grid_cell(face, col, row);
                match &self.envelope_planes {
                    None => {
                        let v = plane_f64(elev, c);
                        *lo = lo.min(v);
                        *hi = hi.max(v);
                    }
                    Some((top, bottom)) => {
                        *lo = lo.min(f64::from(bottom[c]));
                        *hi = hi.max(f64::from(top[c]));
                    }
                }
            }
        }
    }

    /// Converts an elevation envelope into a conservative `surface_y` envelope.
    fn envelope_to_y(&self, lo: f64, hi: f64) -> (f32, f32) {
        let margin = 1e-6 * (lo.abs().max(hi.abs()) + 1.0);
        let (min_y, _) = self.surface_ys(lo - self.envelope_lo_margin_m - margin);
        let (max_y, _) = self.surface_ys(hi + self.envelope_hi_margin_m + margin);
        (min_y as f32, max_y as f32)
    }

    /// Sample step for envelope scans, in units whose angular size is `unit_angle_rad`.
    fn scan_step(&self, unit_angle_rad: f64) -> f64 {
        // A fifth of the smallest equiangular cell side (>= half the nominal (pi/2)/N).
        let cell = 0.5 * std::f64::consts::FRAC_PI_2 / self.n as f64;
        0.2 * cell / unit_angle_rad
    }

    /// Zero-allocation conservative `(min_y, max_y)` of the base `surface_y` over the net-frame
    /// face patch `[u_min, u_max] x [v_min, v_max]` (face fractions in `[0, 1]`). Every Level-0
    /// block whose face coordinates lie in the patch has its `surface_y` inside the bounds.
    pub fn query_surface_bounds(
        &self,
        face: u8,
        u_min: f64,
        u_max: f64,
        v_min: f64,
        v_max: f64,
    ) -> DeepTimeResult<(f32, f32)> {
        let ok = |a: f64, b: f64| a.is_finite() && b.is_finite() && 0.0 <= a && a <= b && b <= 1.0;
        if face >= 6 || !ok(u_min, u_max) || !ok(v_min, v_max) {
            return Err(DeepTimeError::invalid_config(format!(
                "query_surface_bounds: invalid patch face {face}, u [{u_min}, {u_max}], v [{v_min}, {v_max}]"
            )));
        }
        // Shortcut, exactly equal to `scan_face_surface_bounds`. With a zero vector part the
        // orientation matrix is exactly the identity, so the net face is the model face and,
        // both charts being equiangular, a sample at `(u, v)` has stencil origin
        // `(floor(u n - 1/2), floor((1 - v) n - 1/2))` up to a few ulps of `tan`/`atan`
        // round-off. The scan steps by a tenth of a cell along both axes over the full tensor
        // grid, so it visits every origin pair in the endpoint rectangle and no other. The
        // union of those dilated stencils is one dilated rectangle. If an endpoint is within
        // `CHART_TIE` of a face edge or of a cell tie, round-off could move the scan's origin,
        // so the scan stays authoritative there.
        const CHART_TIE: f64 = 1e-10;
        let [qx, qy, qz, _] = self.projection.realization().so3_orientation;
        if [qx, qy, qz] == [0.0; 3] {
            let n = self.n as f64;
            let endpoints = [u_min, u_max, 1.0 - v_max, 1.0 - v_min];
            let origins = endpoints.map(|t| t * n - 0.5);
            let inside_face = endpoints
                .iter()
                .all(|&t| t > CHART_TIE && t < 1.0 - CHART_TIE);
            let clear_of_ties = origins
                .iter()
                .all(|t| (t - t.round()).abs() > CHART_TIE * n);
            if inside_face && clear_of_ties {
                let [i0, i1, j0, j1] = origins.map(|t| t.floor() as i64);
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                self.stencil_envelope(face as usize, [i0, i1], [j0, j1], &mut lo, &mut hi);
                return Ok(self.envelope_to_y(lo, hi));
            }
        }
        Ok(self.scan_face_surface_bounds(face, [u_min, u_max], [v_min, v_max]))
    }

    fn scan_face_surface_bounds(
        &self,
        face: u8,
        [u_min, u_max]: [f64; 2],
        [v_min, v_max]: [f64; 2],
    ) -> (f32, f32) {
        let step = self.scan_step(std::f64::consts::FRAC_PI_2);
        let nu = ((u_max - u_min) / step).ceil().max(1.0) as u64;
        let nv = ((v_max - v_min) / step).ceil().max(1.0) as u64;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for a in 0..=nv {
            let v = if a == nv {
                v_max
            } else {
                v_min + (v_max - v_min) * (a as f64 / nv as f64)
            };
            let mut previous = None;
            for b in 0..=nu {
                let u = if b == nu {
                    u_max
                } else {
                    u_min + (u_max - u_min) * (b as f64 / nu as f64)
                };
                let d = self.projection.face_uv_to_dir(face, u, v);
                let origin = self.stencil_origin(d);
                if previous != Some(origin) {
                    let (f, i, j) = origin;
                    self.stencil_envelope(f, [i; 2], [j; 2], &mut lo, &mut hi);
                    previous = Some(origin);
                }
            }
        }
        self.envelope_to_y(lo, hi)
    }

    /// Zero-allocation conservative `(min_y, max_y)` of the base `surface_y` over every
    /// resolvable block in `[x0, x1) x [z0, z1)` (void blocks outside the seam band are skipped).
    /// Errors when no block in the rectangle resolves.
    pub fn surface_bounds_over_blocks(
        &self,
        x0: i64,
        z0: i64,
        x1: i64,
        z1: i64,
    ) -> DeepTimeResult<(f32, f32)> {
        if x1 <= x0 || z1 <= z0 {
            return Err(DeepTimeError::invalid_config(
                "surface_bounds_over_blocks: empty rectangle",
            ));
        }
        let step = (self
            .scan_step(self.projection.max_block_angle_rad())
            .floor() as i64)
            .max(1);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut any = false;
        let mut z = z0;
        loop {
            let mut x = x0;
            loop {
                if let Ok(p) = self.projection.block_to_sphere(x, z) {
                    any = true;
                    let (f, i, j) = self.stencil_origin(p.dir_unit);
                    self.stencil_envelope(f, [i; 2], [j; 2], &mut lo, &mut hi);
                }
                if x == x1 - 1 {
                    break;
                }
                x = (x + step).min(x1 - 1);
            }
            if z == z1 - 1 {
                break;
            }
            z = (z + step).min(z1 - 1);
        }
        if !any {
            return Err(DeepTimeError::invalid_config(format!(
                "no block of [{x0}, {x1}) x [{z0}, {z1}) lies on the projection"
            )));
        }
        Ok(self.envelope_to_y(lo, hi))
    }

    /// `true` when the projection is a cube cross-net (net faces are the supercruise tiles).
    pub fn is_cube_net(&self) -> bool {
        self.projection.kind() == ProjectionKind::CubeCrossNet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::two_age_specimen;
    use deeptime_model::Realization;

    #[test]
    fn aligned_stencil_union_matches_projected_surface_bounds() {
        let model = Arc::new(two_age_specimen(1).unwrap());
        let p = WorldProjection::new(
            Realization::orbis_mega(2_097_152),
            model.body_params.radius_m,
        )
        .unwrap();
        let eval = MaterialEvaluator::new(model, p).unwrap();
        for face in 0..6 {
            for (u, v) in [
                ([0.25, 0.75], [0.25, 0.75]),
                ([0.02, 0.14], [0.81, 0.97]),
                ([0.99, 0.99], [0.002, 0.002]),
            ] {
                assert_eq!(
                    eval.query_surface_bounds(face, u[0], u[1], v[0], v[1])
                        .unwrap(),
                    eval.scan_face_surface_bounds(face, u, v)
                );
            }
        }
    }

    /// Patches whose endpoints sit on cell ties, within round-off of a tie, on face edges, or
    /// at generic positions. The shortcut must agree with the dense scan in every case.
    #[test]
    fn surface_bounds_shortcut_matches_scan_at_ties_and_face_edges() {
        let model = Arc::new(two_age_specimen(1).unwrap());
        let p = WorldProjection::new(Realization::orbis_mega(65_536), model.body_params.radius_m)
            .unwrap();
        let eval = MaterialEvaluator::new(model, p).unwrap();
        let n = eval.n as f64;
        let tie = |k: f64| (k + 0.5) / n;
        let mut key = 0x5EED_u64;
        let mut next = || {
            key = splitmix64(key);
            (key >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut patches = vec![
            ([tie(3.0), tie(9.0)], [tie(4.0), tie(6.0)]),
            ([tie(3.0) + 1e-13, tie(9.0) - 1e-13], [0.3, 0.4]),
            ([tie(3.0) + 1e-6, tie(9.0) - 1e-6], [0.3, 0.4]),
            ([0.0, 0.05], [0.95, 1.0]),
            ([1e-12, 0.05], [0.95, 1.0 - 1e-12]),
            ([0.5, 0.5], [0.5, 0.5]),
        ];
        for _ in 0..24 {
            let (u, v) = (0.9 * next(), 0.9 * next());
            patches.push(([u, u + 0.1 * next()], [v, v + 0.1 * next()]));
        }
        for face in 0..6 {
            for &(u, v) in &patches {
                assert_eq!(
                    eval.query_surface_bounds(face, u[0], u[1], v[0], v[1])
                        .unwrap(),
                    eval.scan_face_surface_bounds(face, u, v),
                    "face {face} u {u:?} v {v:?}"
                );
            }
        }
    }
}
