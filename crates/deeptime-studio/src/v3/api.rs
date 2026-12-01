// SPDX-License-Identifier: MPL-2.0
//! Typed v3 Studio HTTP API: request routing, response types and the schema descriptor.
//!
//! Every response body is a Rust struct declared through [`api_struct!`], which records the
//! serialized field names and Rust types in [`ApiType`]. `GET /api/v3/schema` publishes those
//! records, so the front end and the back end read one contract that cannot drift from the
//! structs that are actually serialized.
//!
//! Every `GET` endpoint is a read over immutable store snapshots: [`StudioStoreService`] for
//! epochs, [`MaterialEvaluator`] for columns and voxels, and [`LayerCatalog::canonical_58`] for
//! layers. Surface tiles (`.../tiles/{layer}/{z}/{x}/{y}.png`, see the `tiles` module) are
//! rendered from [`MaterialEvaluator`] base columns and cached by the store service. The only
//! state-changing endpoints are the job endpoints (`POST /api/v3/jobs`, `/api/v3/jobs/resume`,
//! `/api/v3/jobs/fork` and `/api/v3/jobs/{job_id}/cancel`); they exist only on a server started
//! with a [`JobService`] and only ever spawn or signal isolated `deeptime-cli` child processes.
//! The pure editor `POST`s (`/api/v3/estimate` and `/api/v3/share-code/encode|decode`) share that
//! body-reading path, so they too are served only by an interactive server.
//! Hashes and stable IDs are hex strings so 64-bit and 256-bit identities survive JavaScript.

use super::jobs::JobService;
use super::store::{RunListing, StudioStoreService};
use super::{ui, wire};
use deeptime_format::v3::ContainerProfile;
use deeptime_model::{
    AnchoredKindId, ContentHash, DeepTimeError, DeepTimeResult, DiffSemantics, ErrorCode,
    FieldBuffer, InteriorLayerKind, InteriorPointSample, InteriorProfile, LayerCatalog, LayerDesc,
    LayerGroup, MaterialId, ProjectionKind, ReadModel, Realization, StableId, VerticalBudget,
};
use deeptime_synth::v3::projection::{dir_to_face_xi_eta, net_tile_face};
use deeptime_synth::v3::{
    ANCHORED_KIND_DIP_DOMAIN, ANCHORED_KIND_INTRUSIVE_CONTACT, ANCHORED_KIND_ORE_DEPOSIT,
    MaterialEvaluator, VoxelKind, WorldProjection,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Version tag of this API contract.
pub const API_VERSION: &str = "deeptime-studio/v3";
/// Default `radius_m` of the probe's event-provenance search when the query omits it.
pub const DEFAULT_PROBE_RADIUS_M: f64 = 100_000.0;
/// Default `sections` of the probe when the query omits it (the Orbis 191-section column).
pub const DEFAULT_PROBE_SECTIONS: u32 = 191;
/// Cell order of every dense plane published by the API (`PlaneResponse`, `DiffResponse`).
pub const CELL_ORDER: &str = "cell = (face * face_res + j) * face_res + i; faces 0:+X 1:-X 2:+Y \
     3:-Y 4:+Z 5:-Z (north pole +Y); i follows the face xi axis and j the face eta axis of the \
     equiangular cubed sphere, each in 0..face_res";

/// Compile-time description of one serialized API type.
pub trait ApiType {
    const NAME: &'static str;
    /// `(serialized field name, Rust type)` in declaration order.
    const FIELDS: &'static [(&'static str, &'static str)];
}

/// Declares a response struct and its [`ApiType`] record from one field list, so the published
/// schema always equals what serde emits (no field renames are used).
macro_rules! api_struct {
    ($(#[$meta:meta])* pub struct $name:ident { $($(#[$fmeta:meta])* pub $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        pub struct $name { $($(#[$fmeta])* pub $field: $ty),* }
        impl ApiType for $name {
            const NAME: &'static str = stringify!($name);
            const FIELDS: &'static [(&'static str, &'static str)] =
                &[$((stringify!($field), stringify!($ty))),*];
        }
    };
}

mod editor;
mod geology;
mod tiles;
pub use editor::{
    CategoryDto, EditorCatalog, EstimateRequest, EstimateResponse, ForkJobRequest, ParamDto,
    PresetDefaultsDto, ResumeJobRequest, ShareCodeDecodeRequest, ShareCodeResponse, ShareCodeSpec,
    SpecOverrides, editor_catalog, estimate, parse_body, share_decode, share_encode,
};
pub use geology::{
    AnchoredLinkDto, AnchoredRecordDto, AnchoredResponse, CensusKindDto, CensusPointDto,
    CensusResponse, DEFAULT_SECTION_SAMPLES, EventKindCount, EventRecordDto, EventsResponse,
    LINK_ROLES, MAX_SECTION_SAMPLES, OUTLINE_VERTICES, RockAtDepthResponse, RockClassDto,
    SectionColumnDto, SectionFeatureDto, SectionResponse, SectionUnitDto, SectionZoneDto,
    StructureHistoryDto, StructureRecordDto, anchored_kind, payload_links,
};
pub use tiles::{
    HYPSO as TILE_HYPSO, MAX_TILE_ZOOM, ROCK_COLOURS, ROCK_FAMILY_COLOURS, ROCK_UNKNOWN,
    TILE_CIRCUMFERENCE, TILE_LAYERS, TILE_SIZE, TileLayer, TileRequest, parse_tile_path,
    render_tile, render_tile_with, tile_evaluator,
};

api_struct! {
    /// Body of every non-2xx JSON response.
    pub struct ErrorBody {
        pub error: ErrorDetail,
    }
}

api_struct! {
    pub struct ErrorDetail {
        /// `ErrorCode` variant name (stable across the C ABI and HTTP).
        pub code: String,
        pub code_num: u32,
        pub message: String,
    }
}

api_struct! {
    pub struct LayerDto {
        pub id: u16,
        pub key: String,
        pub title: String,
        pub group: LayerGroup,
        pub si_unit: String,
        pub diff: DiffSemantics,
        /// Stored field names this layer is computed from.
        pub dependencies: Vec<String>,
    }
}

api_struct! {
    pub struct LayersResponse {
        pub layer_count: usize,
        pub layers: Vec<LayerDto>,
    }
}

api_struct! {
    pub struct RunEntry {
        pub run_id: String,
        pub profile: ContainerProfile,
        pub latest_epoch: u64,
        pub epochs: Vec<u64>,
        pub latest_planet_id: String,
    }
}

api_struct! {
    pub struct RejectedDto {
        pub name: String,
        pub reason: String,
    }
}

api_struct! {
    pub struct RunsResponse {
        pub runs: Vec<RunEntry>,
        /// Directories under `runs_root` that are not loadable v3 containers.
        pub rejected: Vec<RejectedDto>,
    }
}

api_struct! {
    pub struct FieldSummary {
        pub id: u32,
        pub name: String,
        pub dtype: String,
        pub si_unit: String,
        pub diff: DiffSemantics,
        pub owner_stage: String,
        /// Whether this snapshot stores a dense plane for the field.
        pub present: bool,
    }
}

api_struct! {
    pub struct MaterialSummary {
        pub id: u16,
        pub key: String,
        pub family: String,
    }
}

api_struct! {
    pub struct AnchoredCount {
        pub kind_id: u32,
        pub kind: String,
        /// Born at or before the snapshot time and not dead.
        pub alive: u64,
        /// Dead at or before the snapshot time; the record is kept for history.
        pub tombstoned: u64,
        /// Born after the snapshot time.
        pub unborn: u64,
    }
}

api_struct! {
    pub struct EpochSummary {
        pub run_id: String,
        pub run_identity: String,
        pub planet_id: String,
        pub era: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub face_res: u32,
        pub cell_count: usize,
        /// Planet radius (m) of the snapshot (`body_params.radius_m`).
        pub radius_m: f64,
        pub catalog_digest: String,
        pub fields: Vec<FieldSummary>,
        pub materials: Vec<MaterialSummary>,
        pub anchored_counts: Vec<AnchoredCount>,
        pub event_count: usize,
        pub province_count: usize,
    }
}

api_struct! {
    pub struct ViewDto {
        pub planet_id: String,
        pub realization_id: String,
        pub catalog_digest: String,
        pub base_epoch: u64,
        pub overlay_epoch: u64,
    }
}

api_struct! {
    pub struct RealizationDto {
        pub projection: ProjectionKind,
        pub circumference_units: i64,
        pub sections: u32,
        pub min_y: i32,
        pub max_y: i32,
        pub sea_level_y: i32,
    }
}

api_struct! {
    pub struct OreDto {
        pub stable_id: String,
        pub grade: f32,
        pub top_depth_m: f64,
        pub bottom_depth_m: f64,
        pub material: Option<MaterialSummary>,
    }
}

api_struct! {
    pub struct ContactDto {
        pub stable_id: String,
        pub material: MaterialSummary,
        pub top_depth_m: f64,
    }
}

api_struct! {
    pub struct ColumnDto {
        pub dir_unit: [f64; 3],
        pub cell: u32,
        pub elevation_m: f64,
        pub surface_y: i32,
        pub ocean_floor_y: i32,
        pub surface_material: MaterialSummary,
        pub moho_y: i32,
        pub cmb_y: i32,
        pub icb_y: i32,
        /// `"water"`, `"ice"` or `null`.
        pub fluid: Option<String>,
        pub surface_temp_k: f32,
        pub dip_offset_m: f64,
        pub ore: Option<OreDto>,
        pub contact: Option<ContactDto>,
        pub extension_heat_flux_w_m2: f64,
        pub extension_density_offset_kg_m3: f64,
    }
}

api_struct! {
    pub struct InteriorSampleDto {
        pub label: String,
        pub depth_m: f64,
        pub sample: InteriorPointSample,
    }
}

api_struct! {
    pub struct AnchoredDto {
        pub stable_id: String,
        pub kind_id: u32,
        pub kind: String,
        /// `"alive"`, `"tombstoned"` or `"unborn"` at the snapshot time.
        pub status: String,
        pub birth_time_s: f64,
        pub death_time_s: Option<f64>,
        pub distance_m: f64,
        pub footprint_radius_m: f64,
        pub payload: Value,
    }
}

api_struct! {
    pub struct EventDto {
        pub stable_id: String,
        pub kind: String,
        pub era: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub distance_m: Option<f64>,
        pub causes: Vec<String>,
        pub payload: Value,
    }
}

api_struct! {
    /// "Why here?": anchored records whose footprint covers the column, and the causal events
    /// linked to them or located within `radius_m`, all from the probed epoch's own snapshot.
    pub struct ProvenanceDto {
        pub epoch: u64,
        pub sim_time_s: f64,
        pub radius_m: f64,
        pub anchored: Vec<AnchoredDto>,
        pub events: Vec<EventDto>,
    }
}

api_struct! {
    pub struct ProbeResponse {
        pub run_id: String,
        pub epoch: u64,
        pub era: String,
        pub sim_time_s: f64,
        pub view: ViewDto,
        pub realization: RealizationDto,
        pub bx: i64,
        pub bz: i64,
        pub column: ColumnDto,
        pub interior: InteriorProfile,
        pub interior_samples: Vec<InteriorSampleDto>,
        pub provenance: ProvenanceDto,
        /// Structural history of the column's cell (fold amplitude, fault throw, deformation
        /// events) and the dip domains and intrusive contacts covering it.
        pub structure: StructureHistoryDto,
    }
}

api_struct! {
    /// One stored dense field plane, every cell in [`CELL_ORDER`]. Non-finite cells are `null`.
    pub struct PlaneResponse {
        pub run_id: String,
        pub epoch: u64,
        pub sim_time_s: f64,
        pub field: String,
        pub field_id: u32,
        pub dtype: String,
        pub si_unit: String,
        pub diff: DiffSemantics,
        pub face_res: u32,
        pub cell_count: usize,
        pub cell_order: String,
        /// Smallest finite value, `null` when no cell is finite.
        pub min: Option<f64>,
        /// Largest finite value, `null` when no cell is finite.
        pub max: Option<f64>,
        pub non_finite_cells: u64,
        pub values: Vec<Option<f64>>,
    }
}

api_struct! {
    /// Block column of a geographic point under one realization, and the plane cell under it.
    pub struct LocateResponse {
        pub run_id: String,
        pub epoch: u64,
        pub lat_deg: f64,
        pub lon_deg: f64,
        pub projection: ProjectionKind,
        pub circumference_units: i64,
        pub bx: i64,
        pub bz: i64,
        pub cx: i64,
        pub cz: i64,
        /// Net-frame cube face of the block (`0:+X 1:-X 2:+Y 3:-Y 4:+Z 5:-Z`).
        pub face: u8,
        /// Plane cell (see [`CELL_ORDER`]) containing the requested point.
        pub cell: u32,
        pub block_dir_unit: [f64; 3],
        pub block_lat_deg: f64,
        pub block_lon_deg: f64,
        /// Great-circle distance from the requested point to the block centre.
        pub offset_m: f64,
    }
}

api_struct! {
    pub struct DiffSide {
        pub run_id: String,
        pub epoch: u64,
        pub planet_id: String,
        pub sim_time_s: f64,
    }
}

api_struct! {
    /// Per-cell `b - a` (wrapped into `(-pi, pi]` for `angle_wrap_rad`).
    pub struct ContinuousDiff {
        pub min: f64,
        pub max: f64,
        pub mean: f64,
        pub mean_abs: f64,
        pub changed_cells: u64,
        pub non_finite_cells: u64,
        pub values: Vec<f64>,
    }
}

api_struct! {
    /// Exact per-cell equality of categorical codes; never interpolated.
    pub struct CategoricalDiff {
        pub mismatch_count: u64,
        /// `1` where A and B differ, else `0`, in cell order.
        pub mismatch_mask: Vec<u8>,
    }
}

api_struct! {
    pub struct DiffResponse {
        pub field: String,
        pub semantics: DiffSemantics,
        pub a: DiffSide,
        pub b: DiffSide,
        /// `b.sim_time_s - a.sim_time_s`; `0` for an equal-time diff.
        pub delta_time_s: f64,
        pub face_res: u32,
        pub cell_count: usize,
        /// Set for `continuous_subtract` and `angle_wrap_rad`.
        pub continuous: Option<ContinuousDiff>,
        /// Set for `categorical_exact`.
        pub categorical: Option<CategoricalDiff>,
    }
}

api_struct! {
    pub struct FailureHeaderDto {
        pub run_identity: String,
        pub last_accepted_epoch: u64,
        pub failing_epoch: u64,
        pub failing_stage: String,
        pub error_message: String,
        pub baseline_hash: String,
        pub offending_cells: Vec<u32>,
        pub replay_command: String,
    }
}

api_struct! {
    pub struct FailureDto {
        /// Content-addressed bundle file stem (SHA-256 of the bundle bytes).
        pub bundle_id: String,
        pub header: FailureHeaderDto,
        pub replay_command: String,
        pub payload: Value,
    }
}

api_struct! {
    pub struct FailuresResponse {
        pub run_id: String,
        pub failures: Vec<FailureDto>,
    }
}

api_struct! {
    /// One launched simulation child job and its live progress.
    pub struct JobDto {
        pub job_id: u64,
        pub run_id: String,
        /// `"running"`, `"completed"` (exit 0), `"failed"` (non-zero exit), `"cancelled"`
        /// (Studio cancelled it) or `"signaled"` (killed by a signal Studio did not send).
        pub status: String,
        pub exit_code: Option<i32>,
        pub signal: Option<i32>,
        pub pid: u32,
        pub preset: String,
        pub seed: u64,
        pub face_res: u32,
        pub duration_myr: f64,
        pub dt_myr: f64,
        pub finisher_steps: u32,
        pub threads: u32,
        /// `duration_myr / dt_myr + finisher_steps`: the epoch the run ends on.
        pub expected_epochs: u64,
        /// Latest epoch published in the run store so far (`0` before the first commit).
        pub committed_epochs: u64,
        pub started_unix_s: u64,
        /// Last ~2 KiB of the child's stderr (or stdout) for a failed or signaled job.
        pub error_tail: Option<String>,
        /// `"launch"`, `"resume"` (in place), `"continue"` (longer lineage branch) or `"fork"`.
        pub kind: String,
        /// The run a `continue` or `fork` job branched from.
        pub source_run_id: Option<String>,
        /// The source checkpoint epoch of a `continue` or `fork` job.
        pub fork_epoch: Option<u64>,
        /// Overrides of a `launch` job; for `resume`, `continue` and `fork` jobs the spec and body
        /// overrides the source recipe carries into the new run (`null` when none).
        pub spec_overrides: Option<SpecOverrides>,
        /// Live record the child writes to `<run>/progress.json` (`null` before its first
        /// write): `init`, `deep_time`, `recent_finisher`, `live_handoff`, `completed`,
        /// `stopped` or `failed`.
        pub stage: Option<String>,
        /// Committed epochs over the epochs the child will run, in 1/1000.
        pub permille: Option<u32>,
        pub elapsed_s: Option<f64>,
        /// Mean epoch wall time of this child times the epochs left (`null` until one epoch
        /// committed in this child).
        pub eta_s: Option<f64>,
        /// Peak resident set size of the child (`VmHWM`, Linux).
        pub peak_rss_bytes: Option<u64>,
        /// Why `progress.json` could not be read, when it exists but is unreadable.
        pub progress_error: Option<String>,
    }
}

api_struct! {
    pub struct JobsResponse {
        /// `false` on a read-only server (no launcher attached); `jobs` is then empty.
        pub enabled: bool,
        pub jobs: Vec<JobDto>,
    }
}

api_struct! {
    /// Body of `POST /api/v3/jobs`. Every field is required and unknown fields are rejected.
    pub struct LaunchJobRequest {
        pub run_id: String,
        /// `earthlike`, `marslike`, `venuslike`, `europa_ice` or `aether_fantasy`.
        pub preset: String,
        pub seed: u64,
        /// One of 8, 16, 32, 64, 128.
        pub face_res: u32,
        pub duration_myr: f64,
        /// `duration_myr / dt_myr` must be a positive integer.
        pub dt_myr: f64,
        /// `0..=200`; `0` drops the recent-finisher era.
        pub finisher_steps: u32,
        /// `1..=16` worker threads for the child.
        pub threads: u32,
        /// Optional parameter overrides (`deeptime-cli v3 run --spec-json`).
        pub spec_overrides: Option<SpecOverrides>,
    }
}

api_struct! {
    pub struct ParamDoc {
        pub name: String,
        pub ty: String,
        pub required: bool,
        pub doc: String,
    }
}

api_struct! {
    pub struct EndpointDoc {
        pub method: String,
        pub path: String,
        /// Documented domains of the `{...}` path segments (listed only where a segment has a
        /// domain beyond "a run" and "an epoch", e.g. the tile pyramid).
        pub path_params: Vec<ParamDoc>,
        pub query: Vec<ParamDoc>,
        /// JSON request body type (`POST` only), `null` for bodiless requests.
        pub request_type: Option<String>,
        pub content_type: String,
        pub response_type: String,
    }
}

api_struct! {
    pub struct FieldDoc {
        pub name: String,
        pub ty: String,
    }
}

api_struct! {
    pub struct TypeDoc {
        pub name: String,
        pub fields: Vec<FieldDoc>,
    }
}

api_struct! {
    pub struct WireCodeDoc {
        pub code: u16,
        pub name: String,
        pub meaning: String,
    }
}

api_struct! {
    pub struct ErrorCodeDoc {
        pub code: String,
        pub code_num: u32,
        pub http_status: u16,
    }
}

api_struct! {
    pub struct ApiSchema {
        pub api_version: String,
        pub endpoints: Vec<EndpointDoc>,
        pub types: Vec<TypeDoc>,
        /// Reserved DTVA material codes for voxels without a catalog material.
        pub voxel_wire_codes: Vec<WireCodeDoc>,
        pub error_codes: Vec<ErrorCodeDoc>,
    }
}

fn type_doc<T: ApiType>() -> TypeDoc {
    TypeDoc {
        name: T::NAME.to_string(),
        fields: T::FIELDS
            .iter()
            .map(|(name, ty)| FieldDoc {
                name: (*name).to_string(),
                ty: ty.split_whitespace().collect(),
            })
            .collect(),
    }
}

/// Every published type, in schema order.
pub fn type_docs() -> Vec<TypeDoc> {
    vec![
        type_doc::<ErrorBody>(),
        type_doc::<ErrorDetail>(),
        type_doc::<LayerDto>(),
        type_doc::<LayersResponse>(),
        type_doc::<RunEntry>(),
        type_doc::<RejectedDto>(),
        type_doc::<RunsResponse>(),
        type_doc::<FieldSummary>(),
        type_doc::<MaterialSummary>(),
        type_doc::<AnchoredCount>(),
        type_doc::<EpochSummary>(),
        type_doc::<ViewDto>(),
        type_doc::<RealizationDto>(),
        type_doc::<OreDto>(),
        type_doc::<ContactDto>(),
        type_doc::<ColumnDto>(),
        type_doc::<InteriorSampleDto>(),
        type_doc::<AnchoredDto>(),
        type_doc::<EventDto>(),
        type_doc::<ProvenanceDto>(),
        type_doc::<ProbeResponse>(),
        type_doc::<PlaneResponse>(),
        type_doc::<LocateResponse>(),
        type_doc::<DiffSide>(),
        type_doc::<ContinuousDiff>(),
        type_doc::<CategoricalDiff>(),
        type_doc::<DiffResponse>(),
        type_doc::<EventRecordDto>(),
        type_doc::<EventKindCount>(),
        type_doc::<EventsResponse>(),
        type_doc::<AnchoredLinkDto>(),
        type_doc::<AnchoredRecordDto>(),
        type_doc::<AnchoredResponse>(),
        type_doc::<SectionUnitDto>(),
        type_doc::<SectionColumnDto>(),
        type_doc::<SectionZoneDto>(),
        type_doc::<SectionFeatureDto>(),
        type_doc::<SectionResponse>(),
        type_doc::<RockClassDto>(),
        type_doc::<RockAtDepthResponse>(),
        type_doc::<CensusKindDto>(),
        type_doc::<CensusPointDto>(),
        type_doc::<CensusResponse>(),
        type_doc::<StructureRecordDto>(),
        type_doc::<StructureHistoryDto>(),
        type_doc::<FailureHeaderDto>(),
        type_doc::<FailureDto>(),
        type_doc::<FailuresResponse>(),
        type_doc::<JobDto>(),
        type_doc::<JobsResponse>(),
        type_doc::<LaunchJobRequest>(),
        type_doc::<SpecOverrides>(),
        type_doc::<ResumeJobRequest>(),
        type_doc::<ForkJobRequest>(),
        type_doc::<ParamDto>(),
        type_doc::<PresetDefaultsDto>(),
        type_doc::<CategoryDto>(),
        type_doc::<EditorCatalog>(),
        type_doc::<EstimateRequest>(),
        type_doc::<EstimateResponse>(),
        type_doc::<ShareCodeSpec>(),
        type_doc::<ShareCodeDecodeRequest>(),
        type_doc::<ShareCodeResponse>(),
        type_doc::<ParamDoc>(),
        type_doc::<EndpointDoc>(),
        type_doc::<FieldDoc>(),
        type_doc::<TypeDoc>(),
        type_doc::<WireCodeDoc>(),
        type_doc::<ErrorCodeDoc>(),
        type_doc::<ApiSchema>(),
    ]
}

const JSON: &str = "application/json; charset=utf-8";
const OCTET: &str = "application/octet-stream";

fn p(name: &str, ty: &str, required: bool, doc: &str) -> ParamDoc {
    ParamDoc {
        name: name.to_string(),
        ty: ty.to_string(),
        required,
        doc: doc.to_string(),
    }
}

fn endpoint(path: &str, query: Vec<ParamDoc>, content_type: &str, response: &str) -> EndpointDoc {
    EndpointDoc {
        method: "GET".to_string(),
        path: path.to_string(),
        path_params: Vec::new(),
        query,
        request_type: None,
        content_type: content_type.to_string(),
        response_type: response.to_string(),
    }
}

fn post_endpoint(path: &str, request: Option<&str>, response: &str) -> EndpointDoc {
    EndpointDoc {
        method: "POST".to_string(),
        request_type: request.map(str::to_string),
        ..endpoint(path, vec![], JSON, response)
    }
}

fn realization_params(sections_required: bool) -> Vec<ParamDoc> {
    vec![
        p(
            "proj",
            "string",
            true,
            "cube | strip | cyl (or cube_cross_net | equatorial_strip | cylindrical)",
        ),
        p(
            "circ",
            "i64",
            true,
            "equatorial circumference in blocks (divisible by 4)",
        ),
        p(
            "sections",
            "u32",
            sections_required,
            if sections_required {
                "80 (y -256..1023) or 191 (y -2032..1023)"
            } else {
                "80 or 191; defaults to 191 and is echoed in realization.sections"
            },
        ),
    ]
}

/// The published API contract.
pub fn schema() -> ApiSchema {
    let mut probe = vec![
        p("bx", "i64", true, "block x"),
        p("bz", "i64", true, "block z"),
    ];
    probe.extend(realization_params(false));
    probe.push(p(
        "radius_m",
        "f64",
        false,
        "event provenance search radius; defaults to 100000 and is echoed in provenance.radius_m",
    ));
    let mut slice = vec![
        p("cx", "i64", true, "chunk x"),
        p("cz", "i64", true, "chunk z"),
    ];
    slice.extend(realization_params(true));
    let epoch_path = "/api/v3/runs/{run_id}/epochs/{epoch}";
    let codes = [
        ErrorCode::InvalidConfig,
        ErrorCode::CatalogValidation,
        ErrorCode::UnknownMaterial,
        ErrorCode::UnknownField,
        ErrorCode::UnknownPlanet,
        ErrorCode::CorruptArchive,
        ErrorCode::UnsupportedVersion,
        ErrorCode::ResourceBudgetExceeded,
        ErrorCode::Io,
    ];
    ApiSchema {
        api_version: API_VERSION.to_string(),
        endpoints: vec![
            endpoint("/api/v3/schema", vec![], JSON, ApiSchema::NAME),
            endpoint("/api/v3/layers", vec![], JSON, LayersResponse::NAME),
            endpoint("/api/v3/runs", vec![], JSON, RunsResponse::NAME),
            endpoint("/api/v3/runs/{run_id}", vec![], JSON, RunEntry::NAME),
            endpoint(
                &format!("{epoch_path}/summary"),
                vec![],
                JSON,
                EpochSummary::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/probe"),
                probe,
                JSON,
                ProbeResponse::NAME,
            ),
            endpoint(&format!("{epoch_path}/slice"), slice, OCTET, "DTVA v2"),
            endpoint(
                &format!("{epoch_path}/plane"),
                vec![p(
                    "field",
                    "string",
                    true,
                    "FieldCatalog name of a stored plane, e.g. surface.elevation_m",
                )],
                JSON,
                PlaneResponse::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/locate"),
                {
                    let mut q = vec![
                        p("lat", "f64", true, "geodetic latitude in degrees, -90..90"),
                        p("lon", "f64", true, "longitude in degrees east of +Z"),
                    ];
                    q.extend(realization_params(false).into_iter().take(2));
                    q
                },
                JSON,
                LocateResponse::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/events"),
                vec![],
                JSON,
                EventsResponse::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/anchored"),
                vec![],
                JSON,
                AnchoredResponse::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/section"),
                vec![
                    p(
                        "lat0",
                        "f64",
                        true,
                        "latitude of point A in degrees, -90..90",
                    ),
                    p(
                        "lon0",
                        "f64",
                        true,
                        "longitude of point A in degrees east of +Z",
                    ),
                    p(
                        "lat1",
                        "f64",
                        true,
                        "latitude of point B in degrees, -90..90",
                    ),
                    p(
                        "lon1",
                        "f64",
                        true,
                        "longitude of point B in degrees east of +Z",
                    ),
                    p(
                        "n",
                        "u32",
                        false,
                        "samples along the shorter great-circle arc, 2..=2048; defaults to 256",
                    ),
                ],
                JSON,
                SectionResponse::NAME,
            ),
            endpoint(
                &format!("{epoch_path}/rock_at_depth"),
                vec![p(
                    "depth_m",
                    "f64",
                    true,
                    "depth below the local solid surface in metres, >= 0",
                )],
                JSON,
                RockAtDepthResponse::NAME,
            ),
            EndpointDoc {
                path_params: tiles::tile_path_params(),
                ..endpoint(
                    &format!("{epoch_path}/tiles/{{layer}}/{{z}}/{{x}}/{{y}}.png"),
                    vec![],
                    tiles::PNG,
                    "PNG 256x256",
                )
            },
            endpoint(
                &format!("{epoch_path}/census"),
                vec![],
                JSON,
                CensusResponse::NAME,
            ),
            endpoint(
                "/api/v3/diff",
                vec![
                    p("run_a", "string", true, "run id of side A"),
                    p("epoch_a", "u64", true, "epoch of side A"),
                    p("run_b", "string", true, "run id of side B"),
                    p("epoch_b", "u64", true, "epoch of side B"),
                    p(
                        "field",
                        "string",
                        true,
                        "FieldCatalog name, e.g. surface.elevation_m",
                    ),
                ],
                JSON,
                DiffResponse::NAME,
            ),
            endpoint(
                "/api/v3/runs/{run_id}/failures",
                vec![],
                JSON,
                FailuresResponse::NAME,
            ),
            endpoint("/api/v3/jobs", vec![], JSON, JobsResponse::NAME),
            endpoint("/api/v3/jobs/{job_id}", vec![], JSON, JobDto::NAME),
            endpoint("/api/v3/editor", vec![], JSON, EditorCatalog::NAME),
            post_endpoint("/api/v3/jobs", Some(LaunchJobRequest::NAME), JobDto::NAME),
            post_endpoint(
                "/api/v3/jobs/resume",
                Some(ResumeJobRequest::NAME),
                JobDto::NAME,
            ),
            post_endpoint(
                "/api/v3/jobs/fork",
                Some(ForkJobRequest::NAME),
                JobDto::NAME,
            ),
            post_endpoint("/api/v3/jobs/{job_id}/cancel", None, JobDto::NAME),
            post_endpoint(
                "/api/v3/estimate",
                Some(EstimateRequest::NAME),
                EstimateResponse::NAME,
            ),
            post_endpoint(
                "/api/v3/share-code/encode",
                Some(ShareCodeSpec::NAME),
                ShareCodeResponse::NAME,
            ),
            post_endpoint(
                "/api/v3/share-code/decode",
                Some(ShareCodeDecodeRequest::NAME),
                ShareCodeResponse::NAME,
            ),
        ],
        types: type_docs(),
        voxel_wire_codes: wire::RESERVED_CODES
            .iter()
            .map(|(code, name, meaning)| WireCodeDoc {
                code: *code,
                name: (*name).to_string(),
                meaning: (*meaning).to_string(),
            })
            .collect(),
        error_codes: codes
            .iter()
            .map(|&c| ErrorCodeDoc {
                code: format!("{c:?}"),
                code_num: c as u32,
                http_status: status_for(c),
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------------------------
// Responses and errors
// ---------------------------------------------------------------------------------------------

/// A complete HTTP response produced by [`handle`].
#[derive(Clone, Debug, PartialEq)]
pub struct ApiResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// An error with its HTTP status.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub error: DeepTimeError,
}

impl From<DeepTimeError> for ApiError {
    fn from(error: DeepTimeError) -> Self {
        Self {
            status: status_for(error.code),
            error,
        }
    }
}

impl ApiError {
    pub(crate) fn bad_request(msg: impl Into<String>) -> Self {
        DeepTimeError::invalid_config(msg).into()
    }

    pub(crate) fn with_status(status: u16, msg: impl Into<String>) -> Self {
        Self {
            status,
            error: DeepTimeError::invalid_config(msg),
        }
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

/// HTTP status of each error category.
pub fn status_for(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::InvalidConfig | ErrorCode::UnknownField => 400,
        ErrorCode::UnknownPlanet => 404,
        ErrorCode::ResourceBudgetExceeded => 503,
        _ => 500,
    }
}

pub(crate) fn json_response<T: Serialize>(status: u16, value: &T) -> ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) => ApiResponse {
            status,
            content_type: JSON,
            headers: Vec::new(),
            body,
        },
        Err(e) => error_response(&ApiError::from(DeepTimeError::new(
            ErrorCode::Io,
            format!("response serialization failed: {e}"),
        ))),
    }
}

/// JSON error response for `err`.
pub fn error_response(err: &ApiError) -> ApiResponse {
    let body = ErrorBody {
        error: ErrorDetail {
            code: format!("{:?}", err.error.code),
            code_num: err.error.code as u32,
            message: err.error.to_string(),
        },
    };
    ApiResponse {
        status: err.status,
        content_type: JSON,
        headers: Vec::new(),
        // ErrorBody holds only strings and integers, which always serialize.
        body: serde_json::to_vec(&body).unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------------------------
// Query parsing
// ---------------------------------------------------------------------------------------------

fn percent_decode(s: &str) -> ApiResult<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| ApiError::bad_request("malformed percent-encoding in query"))?;
                out.push(hex);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| ApiError::bad_request("query is not valid UTF-8"))
}

struct Query(BTreeMap<String, String>);

impl Query {
    fn parse(raw: Option<&str>) -> ApiResult<Self> {
        let mut map = BTreeMap::new();
        for pair in raw.unwrap_or("").split('&').filter(|s| !s.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let k = percent_decode(k)?;
            if map.insert(k.clone(), percent_decode(v)?).is_some() {
                return Err(ApiError::bad_request(format!(
                    "duplicate query parameter '{k}'"
                )));
            }
        }
        Ok(Self(map))
    }

    /// Rejects parameters the endpoint does not define (typos must not be ignored).
    fn only(&self, allowed: &[&str]) -> ApiResult<()> {
        match self.0.keys().find(|k| !allowed.contains(&k.as_str())) {
            Some(k) => Err(ApiError::bad_request(format!(
                "unknown query parameter '{k}' (allowed: {})",
                allowed.join(", ")
            ))),
            None => Ok(()),
        }
    }

    fn opt<T: std::str::FromStr>(&self, key: &str) -> ApiResult<Option<T>> {
        self.0
            .get(key)
            .map(|v| {
                v.parse::<T>().map_err(|_| {
                    ApiError::bad_request(format!(
                        "query parameter '{key}' has invalid value '{v}'"
                    ))
                })
            })
            .transpose()
    }

    fn req<T: std::str::FromStr>(&self, key: &str) -> ApiResult<T> {
        self.opt(key)?.ok_or_else(|| {
            ApiError::bad_request(format!("missing required query parameter '{key}'"))
        })
    }
}

fn parse_projection(s: &str) -> ApiResult<ProjectionKind> {
    match s {
        "cube" | "cube_cross_net" => Ok(ProjectionKind::CubeCrossNet),
        "strip" | "equatorial_strip" => Ok(ProjectionKind::EquatorialStrip),
        "cyl" | "cylindrical" => Ok(ProjectionKind::Cylindrical),
        other => Err(ApiError::bad_request(format!(
            "unknown projection '{other}' (expected cube, strip or cyl)"
        ))),
    }
}

fn vertical_for(sections: u32) -> ApiResult<VerticalBudget> {
    match sections {
        80 => Ok(VerticalBudget::tall_80()),
        191 => Ok(VerticalBudget::orbis_radial_191()),
        other => Err(ApiError::bad_request(format!(
            "unsupported sections={other} (expected 80 or 191)"
        ))),
    }
}

fn evaluator_for(
    model: &Arc<ReadModel>,
    q: &Query,
    sections: u32,
) -> ApiResult<(MaterialEvaluator, RealizationDto)> {
    let projection = parse_projection(&q.req::<String>("proj")?)?;
    let circ: i64 = q.req("circ")?;
    let vertical = vertical_for(sections)?;
    let mut realization = Realization::orbis_mega(circ);
    realization.projection = projection;
    realization.vertical = vertical;
    let proj = WorldProjection::new(realization, model.body_params.radius_m)?;
    let ev = MaterialEvaluator::new(model.clone(), proj)?;
    Ok((
        ev,
        RealizationDto {
            projection,
            circumference_units: circ,
            sections,
            min_y: vertical.min_y,
            max_y: vertical.max_y,
            sea_level_y: vertical.sea_level_y,
        },
    ))
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn hex(h: ContentHash) -> String {
    h.to_hex()
}

fn sid(id: StableId) -> String {
    format!("{:016x}", id.0)
}

fn kind_name(kind: AnchoredKindId) -> String {
    anchored_kind(kind).0
}

fn material(model: &ReadModel, id: MaterialId) -> DeepTimeResult<MaterialSummary> {
    let def = model.material_catalog.get(id)?;
    Ok(MaterialSummary {
        id: id.0,
        key: def.key.clone(),
        family: def.family.clone(),
    })
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n.is_finite() && n > 1e-12).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

/// Great-circle distance (m) between two directions on a sphere of `radius_m`.
fn great_circle_m(a: [f64; 3], b: [f64; 3], radius_m: f64) -> DeepTimeResult<f64> {
    let (Some(a), Some(b)) = (unit(a), unit(b)) else {
        return Err(DeepTimeError::corrupt_archive(
            "zero or non-finite position vector",
        ));
    };
    let c = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let sin = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    let cos = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    Ok(sin.atan2(cos) * radius_m)
}

fn life_status(birth: f64, death: Option<f64>, now: f64) -> &'static str {
    if birth > now {
        "unborn"
    } else if death.is_some_and(|t| t <= now) {
        "tombstoned"
    } else {
        "alive"
    }
}

fn view_dto(ev: &MaterialEvaluator) -> ViewDto {
    let v = ev.view();
    ViewDto {
        planet_id: hex(v.planet_id.0),
        realization_id: hex(v.realization_id.0),
        catalog_digest: hex(v.catalog_digest.0),
        base_epoch: v.base_epoch,
        overlay_epoch: v.overlay_epoch,
    }
}

fn parse_epoch(s: &str) -> ApiResult<u64> {
    s.parse()
        .map_err(|_| ApiError::bad_request(format!("epoch '{s}' is not an unsigned integer")))
}

fn run_entry(r: RunListing) -> RunEntry {
    RunEntry {
        run_id: r.run_id,
        profile: r.profile,
        latest_epoch: r.latest_epoch,
        epochs: r.epochs,
        latest_planet_id: hex(r.latest_planet_id.0),
    }
}

// ---------------------------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------------------------

fn layers() -> LayersResponse {
    let layers: Vec<LayerDto> = LayerCatalog::canonical_58()
        .into_iter()
        .map(|l: LayerDesc| LayerDto {
            id: l.id.0,
            key: l.key,
            title: l.title,
            group: l.group,
            si_unit: l.si_unit,
            diff: l.diff,
            dependencies: l.required_fields,
        })
        .collect();
    LayersResponse {
        layer_count: layers.len(),
        layers,
    }
}

fn runs(svc: &StudioStoreService) -> ApiResult<RunsResponse> {
    let d = svc.discover()?;
    Ok(RunsResponse {
        runs: d.runs.into_iter().map(run_entry).collect(),
        rejected: d
            .rejected
            .into_iter()
            .map(|r| RejectedDto {
                name: r.name,
                reason: r.reason,
            })
            .collect(),
    })
}

fn summary(svc: &StudioStoreService, run_id: &str, epoch: u64) -> ApiResult<EpochSummary> {
    let m = svc.snapshot(run_id, epoch)?;
    let fields = m
        .field_catalog
        .fields
        .iter()
        .map(|f| FieldSummary {
            id: f.id.0,
            name: f.name.clone(),
            dtype: format!("{:?}", f.dtype).to_lowercase(),
            si_unit: f.si_unit.clone(),
            diff: f.diff,
            owner_stage: f.owner_stage.clone(),
            present: m.fields.contains_key(&f.id),
        })
        .collect();
    let materials = m
        .material_catalog
        .materials
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let id = u16::try_from(i).map_err(|_| {
                DeepTimeError::catalog_validation("material catalog exceeds u16 ids")
            })?;
            Ok(MaterialSummary {
                id,
                key: d.key.clone(),
                family: d.family.clone(),
            })
        })
        .collect::<DeepTimeResult<_>>()?;
    Ok(EpochSummary {
        run_id: run_id.to_string(),
        run_identity: hex(m.run_id.0),
        planet_id: hex(m.compute_planet_id().0),
        era: m.era.slug().to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        face_res: m.face_res,
        cell_count: m.cell_count(),
        radius_m: m.body_params.radius_m,
        catalog_digest: hex(m.catalog_digest().0),
        fields,
        materials,
        anchored_counts: geology::anchored_counts(&m),
        event_count: m.events.len(),
        province_count: m.provinces.nodes.len(),
    })
}

fn provenance(m: &ReadModel, dir: [f64; 3], radius_m: f64) -> DeepTimeResult<ProvenanceDto> {
    let r = m.body_params.radius_m;
    let mut linked: BTreeSet<StableId> = BTreeSet::new();
    let mut anchored = Vec::new();
    for h in &m.anchored_headers {
        let distance_m = great_circle_m(dir, h.pos_unit, r)?;
        if distance_m > h.footprint_radius_m {
            continue;
        }
        linked.insert(h.stable_id);
        anchored.push(AnchoredDto {
            stable_id: sid(h.stable_id),
            kind_id: h.kind_id.0,
            kind: kind_name(h.kind_id),
            status: life_status(h.birth_time_s, h.death_time_s, m.sim_time_s).to_string(),
            birth_time_s: h.birth_time_s,
            death_time_s: h.death_time_s,
            distance_m,
            footprint_radius_m: h.footprint_radius_m,
            payload: m
                .anchored_payloads
                .get(&h.stable_id)
                .cloned()
                .unwrap_or(Value::Null),
        });
    }
    let mut distances = Vec::with_capacity(m.events.len());
    for ev in &m.events {
        if ev.epoch > m.epoch {
            return Err(DeepTimeError::corrupt_archive(format!(
                "snapshot of epoch {} holds event {} from later epoch {}",
                m.epoch,
                sid(ev.stable_id),
                ev.epoch
            )));
        }
        distances.push(match ev.pos_unit {
            Some(p) => Some(great_circle_m(dir, p, r)?),
            None => None,
        });
    }
    // Causal closure: events near the column or caused by a linked record, then (both ways)
    // events that cause or are caused by an already selected event.
    let mut selected = vec![false; m.events.len()];
    loop {
        let mut changed = false;
        for (i, ev) in m.events.iter().enumerate() {
            if selected[i] {
                continue;
            }
            let near = distances[i].is_some_and(|d| d <= radius_m);
            if near || ev.causes.iter().any(|c| linked.contains(c)) {
                selected[i] = true;
                linked.insert(ev.stable_id);
                linked.extend(ev.causes.iter().copied());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let events = m
        .events
        .iter()
        .zip(distances)
        .zip(selected)
        .filter(|(_, s)| *s)
        .map(|((ev, distance_m), _)| EventDto {
            stable_id: sid(ev.stable_id),
            kind: ev.kind.clone(),
            era: ev.era.slug().to_string(),
            epoch: ev.epoch,
            sim_time_s: ev.sim_time_s,
            distance_m,
            causes: ev.causes.iter().map(|c| sid(*c)).collect(),
            payload: ev.payload.clone(),
        })
        .collect();
    Ok(ProvenanceDto {
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        radius_m,
        anchored,
        events,
    })
}

fn probe(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<ProbeResponse> {
    q.only(&["bx", "bz", "proj", "circ", "sections", "radius_m"])?;
    let bx: i64 = q.req("bx")?;
    let bz: i64 = q.req("bz")?;
    let sections = q.opt("sections")?.unwrap_or(DEFAULT_PROBE_SECTIONS);
    let radius_m = q.opt("radius_m")?.unwrap_or(DEFAULT_PROBE_RADIUS_M);
    if !radius_m.is_finite() || radius_m < 0.0 {
        return Err(ApiError::bad_request("radius_m must be finite and >= 0"));
    }
    let m = svc.snapshot(run_id, epoch)?;
    let (ev, realization) = evaluator_for(&m, q, sections)?;
    let base = ev.evaluate_base_column(bx, bz)?;
    let r = m.body_params.radius_m;
    let column = ColumnDto {
        dir_unit: base.dir_unit,
        cell: base.cell,
        elevation_m: base.elevation_m,
        surface_y: base.surface_y,
        ocean_floor_y: base.ocean_floor_y,
        surface_material: material(&m, base.surface_material)?,
        moho_y: base.moho_y,
        cmb_y: base.cmb_y,
        icb_y: base.icb_y,
        fluid: match base.fluid {
            None => None,
            Some(VoxelKind::Water) => Some("water".to_string()),
            Some(VoxelKind::Ice) => Some("ice".to_string()),
            Some(other) => {
                return Err(DeepTimeError::invalid_config(format!(
                    "unexpected column fluid {other:?}"
                ))
                .into());
            }
        },
        surface_temp_k: base.surface_temp_k,
        dip_offset_m: base.dip_offset_m,
        ore: base
            .ore
            .map(|o| -> DeepTimeResult<OreDto> {
                Ok(OreDto {
                    stable_id: sid(o.stable_id),
                    grade: o.grade,
                    top_depth_m: o.top_depth_m,
                    bottom_depth_m: o.bottom_depth_m,
                    material: o.material.map(|id| material(&m, id)).transpose()?,
                })
            })
            .transpose()?,
        contact: base
            .contact
            .map(|c| -> DeepTimeResult<ContactDto> {
                Ok(ContactDto {
                    stable_id: sid(c.stable_id),
                    material: material(&m, c.material)?,
                    top_depth_m: c.top_depth_m,
                })
            })
            .transpose()?,
        extension_heat_flux_w_m2: base.extension_heat_flux_w_m2,
        extension_density_offset_kg_m3: base.extension_density_offset_kg_m3,
    };
    let i = &base.interior;
    let depths = [
        ("surface", 0.0),
        ("mid_crust", 0.5 * i.moho_depth_m as f64),
        ("below_moho", i.moho_depth_m as f64 + 1.0),
        ("below_lab", i.lab_depth_m as f64 + 1.0),
        ("below_cmb", i.cmb_depth_m as f64 + 1.0),
        ("below_icb", i.icb_depth_m as f64 + 1.0),
    ];
    let interior_samples = depths
        .iter()
        .map(|(label, depth_m)| InteriorSampleDto {
            label: (*label).to_string(),
            depth_m: *depth_m,
            sample: i.sample_at_depth(*depth_m, r),
        })
        .collect();
    Ok(ProbeResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        era: m.era.slug().to_string(),
        sim_time_s: m.sim_time_s,
        view: view_dto(&ev),
        realization,
        bx,
        bz,
        interior: base.interior,
        interior_samples,
        provenance: provenance(&m, base.dir_unit, radius_m)?,
        structure: geology::structure_history(&m, base.dir_unit, base.cell)?,
        column,
    })
}

fn slice(svc: &StudioStoreService, run_id: &str, epoch: u64, q: &Query) -> ApiResult<ApiResponse> {
    q.only(&["cx", "cz", "proj", "circ", "sections"])?;
    let cx: i64 = q.req("cx")?;
    let cz: i64 = q.req("cz")?;
    let sections: u32 = q.req("sections")?;
    let m = svc.snapshot(run_id, epoch)?;
    wire::check_catalog(&m.material_catalog)?;
    let (ev, _) = evaluator_for(&m, q, sections)?;
    let chunk = ev.compile_chunk_sections(cx, cz, None)?;
    let body = wire::encode_chunk(&chunk)?;
    let view = chunk.view;
    Ok(ApiResponse {
        status: 200,
        content_type: OCTET,
        headers: vec![
            ("X-DeepTime-Planet-Id".to_string(), hex(view.planet_id.0)),
            (
                "X-DeepTime-Realization-Id".to_string(),
                hex(view.realization_id.0),
            ),
            (
                "X-DeepTime-Section-Count".to_string(),
                chunk.sections.len().to_string(),
            ),
        ],
        body,
    })
}

fn plane(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<PlaneResponse> {
    q.only(&["field"])?;
    let field: String = q.req("field")?;
    let m = svc.snapshot(run_id, epoch)?;
    let desc = m.field_catalog.get_by_name(&field)?;
    let stored = m.fields.get(&desc.id).ok_or_else(|| {
        ApiError::from(DeepTimeError::unknown_field(&format!(
            "{field} (no stored plane in {run_id} epoch {epoch})"
        )))
    })?;
    let cells = m.cell_count();
    if stored.face_res != m.face_res || stored.buffer.len() != cells {
        return Err(DeepTimeError::corrupt_archive(format!(
            "field '{field}' plane has face_res {} and {} values; the snapshot grid has face_res \
             {} and {cells} cells",
            stored.face_res,
            stored.buffer.len(),
            m.face_res
        ))
        .into());
    }
    let buf = &stored.buffer;
    let (mut min, mut max, mut non_finite) = (f64::INFINITY, f64::NEG_INFINITY, 0u64);
    let values: Vec<Option<f64>> = (0..cells)
        .map(|i| {
            let v = raw_f64(buf, i);
            if v.is_finite() {
                min = min.min(v);
                max = max.max(v);
                Some(v)
            } else {
                non_finite += 1;
                None
            }
        })
        .collect();
    let any = non_finite < cells as u64;
    Ok(PlaneResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        sim_time_s: m.sim_time_s,
        field,
        field_id: desc.id.0,
        dtype: format!("{:?}", desc.dtype).to_lowercase(),
        si_unit: desc.si_unit.clone(),
        diff: desc.diff,
        face_res: m.face_res,
        cell_count: cells,
        cell_order: CELL_ORDER.to_string(),
        min: any.then_some(min),
        max: any.then_some(max),
        non_finite_cells: non_finite,
        values,
    })
}

/// Plane cell containing planet-frame direction `d` (same rule as the evaluator's lookup).
pub fn plane_cell(face_res: u32, d: [f64; 3]) -> u32 {
    let (face, xi, eta) = dir_to_face_xi_eta(d);
    let n = i64::from(face_res);
    let nf = f64::from(face_res);
    let i = (((xi + 1.0) * 0.5 * nf).floor() as i64).clamp(0, n - 1);
    let j = (((eta + 1.0) * 0.5 * nf).floor() as i64).clamp(0, n - 1);
    ((face as i64 * n + j) * n + i) as u32
}

fn lat_lon_deg(d: [f64; 3]) -> (f64, f64) {
    let lat = d[1].clamp(-1.0, 1.0).asin().to_degrees();
    let lon = d[0].atan2(d[2]).to_degrees();
    (lat, lon)
}

fn locate(
    svc: &StudioStoreService,
    run_id: &str,
    epoch: u64,
    q: &Query,
) -> ApiResult<LocateResponse> {
    q.only(&["lat", "lon", "proj", "circ"])?;
    let lat_deg: f64 = q.req("lat")?;
    let lon_deg: f64 = q.req("lon")?;
    if !lat_deg.is_finite() || !(-90.0..=90.0).contains(&lat_deg) || !lon_deg.is_finite() {
        return Err(ApiError::bad_request(
            "lat must be finite in -90..90 and lon must be finite",
        ));
    }
    let projection = parse_projection(&q.req::<String>("proj")?)?;
    let circ: i64 = q.req("circ")?;
    let m = svc.snapshot(run_id, epoch)?;
    let mut realization = Realization::orbis_mega(circ);
    realization.projection = projection;
    let proj = WorldProjection::new(realization, m.body_params.radius_m)?;
    let (lat, lon) = (lat_deg.to_radians(), lon_deg.to_radians());
    let dir = [lat.cos() * lon.sin(), lat.sin(), lat.cos() * lon.cos()];
    let s = proj.face_size();
    let net_block = |row_required: Option<i64>| -> ApiResult<(i64, i64)> {
        let (face, u, v) = proj.dir_to_face_uv(dir);
        let (col, row) = (0..4)
            .flat_map(|c| (0..3).map(move |r| (c, r)))
            .find(|&(c, r)| net_tile_face(c, r) == Some(face))
            .ok_or_else(|| {
                ApiError::from(DeepTimeError::invalid_config(format!(
                    "net face {face} has no cross-net tile"
                )))
            })?;
        if row_required.is_some_and(|r| r != row) {
            return Err(ApiError::bad_request(format!(
                "({lat_deg}, {lon_deg}) lies on polar cap face {face}, outside the equatorial strip"
            )));
        }
        let local = |t: f64| ((t * s as f64).floor() as i64).clamp(0, s - 1);
        Ok((col * s + local(u), row * s + local(v)))
    };
    let (bx, bz) = match projection {
        ProjectionKind::CubeCrossNet => net_block(None)?,
        ProjectionKind::EquatorialStrip => {
            let (bx, bz) = net_block(Some(1))?;
            (bx, bz - 3 * s / 2)
        }
        ProjectionKind::Cylindrical => {
            use std::f64::consts::TAU;
            let d = proj.planet_to_net(dir);
            let w = circ as f64;
            let lon_net = d[0].atan2(d[2]).rem_euclid(TAU);
            let lat_net = d[1].clamp(-1.0, 1.0).asin();
            let bx = ((lon_net / TAU * w).floor() as i64).rem_euclid(circ);
            let bz = ((-lat_net / TAU * w).floor() as i64).clamp(-circ / 4, circ / 4 - 1);
            (bx, bz)
        }
    };
    let pt = proj.block_to_sphere(bx, bz)?;
    let (block_lat_deg, block_lon_deg) = lat_lon_deg(pt.dir_unit);
    Ok(LocateResponse {
        run_id: run_id.to_string(),
        epoch: m.epoch,
        lat_deg,
        lon_deg,
        projection,
        circumference_units: circ,
        bx,
        bz,
        cx: bx.div_euclid(16),
        cz: bz.div_euclid(16),
        face: pt.face,
        cell: plane_cell(m.face_res, dir),
        block_dir_unit: pt.dir_unit,
        block_lat_deg,
        block_lon_deg,
        offset_m: great_circle_m(dir, pt.dir_unit, m.body_params.radius_m)?,
    })
}

fn raw_categorical(buf: &FieldBuffer, i: usize) -> u64 {
    match buf {
        FieldBuffer::F32(v) => u64::from(v[i].to_bits()),
        FieldBuffer::F64(v) => v[i].to_bits(),
        FieldBuffer::U16(v) => u64::from(v[i]),
        FieldBuffer::U32(v) => u64::from(v[i]),
    }
}

fn raw_f64(buf: &FieldBuffer, i: usize) -> f64 {
    match buf {
        FieldBuffer::F32(v) => f64::from(v[i]),
        FieldBuffer::F64(v) => v[i],
        FieldBuffer::U16(v) => f64::from(v[i]),
        FieldBuffer::U32(v) => f64::from(v[i]),
    }
}

fn wrap_angle(d: f64) -> f64 {
    use std::f64::consts::{PI, TAU};
    let w = d.rem_euclid(TAU);
    if w > PI { w - TAU } else { w }
}

fn diff(svc: &StudioStoreService, q: &Query) -> ApiResult<DiffResponse> {
    q.only(&["run_a", "epoch_a", "run_b", "epoch_b", "field"])?;
    let run_a: String = q.req("run_a")?;
    let run_b: String = q.req("run_b")?;
    let epoch_a: u64 = q.req("epoch_a")?;
    let epoch_b: u64 = q.req("epoch_b")?;
    let field: String = q.req("field")?;
    let a = svc.snapshot(&run_a, epoch_a)?;
    let b = svc.snapshot(&run_b, epoch_b)?;
    let desc_a = a.field_catalog.get_by_name(&field)?;
    let desc_b = b.field_catalog.get_by_name(&field)?;
    if desc_a != desc_b {
        return Err(ApiError::bad_request(format!(
            "field '{field}' has different catalog descriptors in A and B"
        )));
    }
    if a.face_res != b.face_res {
        return Err(ApiError::bad_request(format!(
            "A has face_res {} and B has face_res {}; Studio never resamples for a diff",
            a.face_res, b.face_res
        )));
    }
    let missing = |run: &str, epoch: u64| {
        ApiError::from(DeepTimeError::unknown_field(&format!(
            "{field} (no stored plane in {run} epoch {epoch})"
        )))
    };
    let pa = &a
        .fields
        .get(&desc_a.id)
        .ok_or_else(|| missing(&run_a, epoch_a))?
        .buffer;
    let pb = &b
        .fields
        .get(&desc_a.id)
        .ok_or_else(|| missing(&run_b, epoch_b))?
        .buffer;
    if std::mem::discriminant(pa) != std::mem::discriminant(pb) || pa.len() != pb.len() {
        return Err(DeepTimeError::corrupt_archive(format!(
            "field '{field}' planes differ in dtype or length between A and B"
        ))
        .into());
    }
    let n = pa.len();
    let (continuous, categorical) = match desc_a.diff {
        DiffSemantics::NonComparable => {
            return Err(ApiError {
                status: 422,
                error: DeepTimeError::invalid_config(format!(
                    "field '{field}' is non_comparable; A/B diff is undefined for it"
                )),
            });
        }
        DiffSemantics::CategoricalExact => {
            let mismatch_mask: Vec<u8> = (0..n)
                .map(|i| u8::from(raw_categorical(pa, i) != raw_categorical(pb, i)))
                .collect();
            let mismatch_count = mismatch_mask.iter().map(|&x| u64::from(x)).sum();
            (
                None,
                Some(CategoricalDiff {
                    mismatch_count,
                    mismatch_mask,
                }),
            )
        }
        sem @ (DiffSemantics::ContinuousSubtract | DiffSemantics::AngleWrapRad) => {
            let values: Vec<f64> = (0..n)
                .map(|i| {
                    let d = raw_f64(pb, i) - raw_f64(pa, i);
                    if sem == DiffSemantics::AngleWrapRad {
                        wrap_angle(d)
                    } else {
                        d
                    }
                })
                .collect();
            let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
            let count = finite.len().max(1) as f64;
            (
                Some(ContinuousDiff {
                    min: finite.iter().copied().fold(f64::INFINITY, f64::min),
                    max: finite.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    mean: finite.iter().sum::<f64>() / count,
                    mean_abs: finite.iter().map(|v| v.abs()).sum::<f64>() / count,
                    changed_cells: values.iter().filter(|v| **v != 0.0).count() as u64,
                    non_finite_cells: (n - finite.len()) as u64,
                    values,
                }),
                None,
            )
        }
    };
    let side = |run: &str, m: &ReadModel| DiffSide {
        run_id: run.to_string(),
        epoch: m.epoch,
        planet_id: hex(m.compute_planet_id().0),
        sim_time_s: m.sim_time_s,
    };
    Ok(DiffResponse {
        field,
        semantics: desc_a.diff,
        a: side(&run_a, &a),
        b: side(&run_b, &b),
        delta_time_s: b.sim_time_s - a.sim_time_s,
        face_res: a.face_res,
        cell_count: n,
        continuous,
        categorical,
    })
}

fn failures(svc: &StudioStoreService, run_id: &str) -> ApiResult<FailuresResponse> {
    let failures = svc
        .failures(run_id)?
        .into_iter()
        .map(|f| {
            let h = f.bundle.header;
            FailureDto {
                bundle_id: f.bundle_id,
                replay_command: h.replay_command.clone(),
                header: FailureHeaderDto {
                    run_identity: hex(h.run_id.0),
                    last_accepted_epoch: h.last_accepted_epoch,
                    failing_epoch: h.failing_epoch,
                    failing_stage: h.failing_stage,
                    error_message: h.error_message,
                    baseline_hash: hex(h.baseline_hash),
                    offending_cells: h.offending_cells,
                    replay_command: h.replay_command,
                },
                payload: f.bundle.payload,
            }
        })
        .collect();
    Ok(FailuresResponse {
        run_id: run_id.to_string(),
        failures,
    })
}

fn route(
    svc: &StudioStoreService,
    jobs: Option<&JobService>,
    path: &str,
    q: &Query,
) -> ApiResult<ApiResponse> {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let no_query = |q: &Query| q.only(&[]);
    match segs.as_slice() {
        [""] | ["index.html"] => {
            no_query(q)?;
            Ok(ui::response(&ui::INDEX))
        }
        ["ui", name] => match ui::find(name) {
            Some(asset) => {
                no_query(q)?;
                Ok(ui::response(asset))
            }
            None => Err(ApiError {
                status: 404,
                error: DeepTimeError::invalid_config(format!("no UI asset at '{path}'")),
            }),
        },
        ["api", "v3", "schema"] => {
            no_query(q)?;
            Ok(json_response(200, &schema()))
        }
        ["api", "v3", "layers"] => {
            no_query(q)?;
            Ok(json_response(200, &layers()))
        }
        ["api", "v3", "runs"] => {
            no_query(q)?;
            Ok(json_response(200, &runs(svc)?))
        }
        ["api", "v3", "runs", run] => {
            no_query(q)?;
            Ok(json_response(200, &run_entry(svc.describe_run(run)?)))
        }
        ["api", "v3", "runs", run, "failures"] => {
            no_query(q)?;
            Ok(json_response(200, &failures(svc, run)?))
        }
        ["api", "v3", "runs", run, "epochs", epoch, "summary"] => {
            no_query(q)?;
            Ok(json_response(200, &summary(svc, run, parse_epoch(epoch)?)?))
        }
        ["api", "v3", "runs", run, "epochs", epoch, "probe"] => Ok(json_response(
            200,
            &probe(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "slice"] => {
            slice(svc, run, parse_epoch(epoch)?, q)
        }
        ["api", "v3", "runs", run, "epochs", epoch, "plane"] => Ok(json_response(
            200,
            &plane(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "locate"] => Ok(json_response(
            200,
            &locate(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "events"] => Ok(json_response(
            200,
            &geology::events(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "anchored"] => Ok(json_response(
            200,
            &geology::anchored(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "section"] => Ok(json_response(
            200,
            &geology::section(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "rock_at_depth"] => Ok(json_response(
            200,
            &geology::rock_at_depth(svc, run, parse_epoch(epoch)?, q)?,
        )),
        ["api", "v3", "runs", run, "epochs", epoch, "census"] => Ok(json_response(
            200,
            &geology::census(svc, run, parse_epoch(epoch)?, q)?,
        )),
        [
            "api",
            "v3",
            "runs",
            run,
            "epochs",
            epoch,
            "tiles",
            layer,
            z,
            x,
            y,
        ] => tiles::tile(
            svc,
            run,
            parse_epoch(epoch)?,
            parse_tile_path(layer, z, x, y)?,
            q,
        ),
        ["api", "v3", "diff"] => Ok(json_response(200, &diff(svc, q)?)),
        ["api", "v3", "editor"] => {
            no_query(q)?;
            Ok(json_response(200, &editor_catalog()?))
        }
        ["api", "v3", "jobs", id] => {
            no_query(q)?;
            match jobs {
                Some(jobs) => Ok(json_response(200, &jobs.get(svc, id)?)),
                None => Err(ApiError::with_status(
                    404,
                    format!("no job {id}: this server is read-only (no launcher)"),
                )),
            }
        }
        ["api", "v3", "jobs"] => {
            no_query(q)?;
            let resp = match jobs {
                Some(jobs) => jobs.list(svc)?,
                None => JobsResponse {
                    enabled: false,
                    jobs: Vec::new(),
                },
            };
            Ok(json_response(200, &resp))
        }
        _ => Err(ApiError {
            status: 404,
            error: DeepTimeError::invalid_config(format!("no v3 endpoint at '{path}'")),
        }),
    }
}

fn method_not_allowed(method: &str, allow: &str, why: &str) -> ApiResponse {
    let mut resp = error_response(&ApiError::with_status(
        405,
        format!("method {method} not allowed; {why}"),
    ));
    resp.headers.push(("Allow".to_string(), allow.to_string()));
    resp
}

fn split_target(target: &str) -> (&str, Option<&str>) {
    match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    }
}

/// Handles one request on a read-only server (`target` is the raw request target, path plus
/// optional query). Every method other than `GET` is `405`.
pub fn handle(svc: &StudioStoreService, method: &str, target: &str) -> ApiResponse {
    if method != "GET" {
        return method_not_allowed(method, "GET", "the v3 API is read-only (GET)");
    }
    let (path, raw_query) = split_target(target);
    let result = Query::parse(raw_query).and_then(|q| route(svc, None, path, &q));
    match result {
        Ok(resp) => resp,
        Err(e) => error_response(&e),
    }
}

/// Handles one request on an interactive server with a [`JobService`]. `GET` behaves exactly as
/// in [`handle`]; `POST` reaches only the job endpoints with the already size-bounded `body`.
/// The caller (the HTTP server) has already applied the same-origin guard.
pub fn handle_with_jobs(
    svc: &StudioStoreService,
    jobs: &JobService,
    method: &str,
    target: &str,
    body: &[u8],
) -> ApiResponse {
    let (path, raw_query) = split_target(target);
    let result = match method {
        "GET" => Query::parse(raw_query).and_then(|q| route(svc, Some(jobs), path, &q)),
        "POST" => Query::parse(raw_query).and_then(|q| {
            q.only(&[])?;
            let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            match segs.as_slice() {
                ["api", "v3", "jobs"] => {
                    let job = jobs.launch_json(svc, body)?;
                    Ok(json_response(202, &job))
                }
                ["api", "v3", "jobs", "resume"] => {
                    let job = jobs.resume(svc, &parse_body(body)?)?;
                    Ok(json_response(202, &job))
                }
                ["api", "v3", "jobs", "fork"] => {
                    let job = jobs.fork(svc, &parse_body(body)?)?;
                    Ok(json_response(202, &job))
                }
                ["api", "v3", "jobs", id, "cancel"] => {
                    let job = jobs.cancel(svc, id)?;
                    Ok(json_response(200, &job))
                }
                ["api", "v3", "estimate"] => Ok(json_response(200, &estimate(&parse_body(body)?)?)),
                ["api", "v3", "share-code", "encode"] => {
                    Ok(json_response(200, &share_encode(&parse_body(body)?)?))
                }
                ["api", "v3", "share-code", "decode"] => {
                    Ok(json_response(200, &share_decode(&parse_body(body)?)?))
                }
                _ => Err(ApiError {
                    status: 405,
                    error: DeepTimeError::invalid_config(format!(
                        "method POST not allowed on '{path}'; POST serves only the job \
                         endpoints (/api/v3/jobs, /api/v3/jobs/resume, /api/v3/jobs/fork, \
                         /api/v3/jobs/{{job_id}}/cancel), /api/v3/estimate and \
                         /api/v3/share-code/encode|decode"
                    )),
                }),
            }
        }),
        other => {
            return method_not_allowed(other, "GET, POST", "only GET and POST are served");
        }
    };
    match result {
        Ok(resp) => resp,
        Err(e) => {
            let mut resp = error_response(&e);
            if e.status == 405 {
                resp.headers.push(("Allow".to_string(), "GET".to_string()));
            }
            resp
        }
    }
}
