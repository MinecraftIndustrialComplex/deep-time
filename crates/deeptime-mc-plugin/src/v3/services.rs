// SPDX-License-Identifier: MPL-2.0
//! mic-native service major 3. Functions return the numeric ErrorCode (zero on
//! success). A registry is explicitly created and shared with JNI by its u64 ID.
//! Read functions take the opaque lease acquired for an explicit generation.
//! Caller-owned output pointers must be aligned, writable and exclusively
//! accessible. UTF-8 C strings must be terminated. Each lease is released once.
//! Leases are table tokens, never dereferenced pointers, so a NULL, forged,
//! released or double-released lease returns INVALID_CONFIG instead of touching
//! memory, and a release racing a reader cannot free data the reader still uses.
//! `src/v3/services_v3.h` declares this ABI. `tests/services_v3_layout.rs` checks it.
use super::{LeasedPlanetView, PlanetGenerationKey, host};
use deeptime_model::{AnchoredHeader, DeepTimeError, DeepTimeResult, ErrorCode, InteriorLayerKind};
use deeptime_synth::v3::{
    ANCHORED_KIND_MINERAL_BODY, ANCHORED_KIND_ORE_DEPOSIT, InlandWater, OreCommodity,
    is_landform_kind, landform_slug, mineral_body_info,
};
use mic_native_rt::services::{publish as publish_table, version};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, LazyLock, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Address {
    pub registry: u64,
    pub save: *const c_char,
    pub dimension: *const c_char,
    pub generation: u64,
}

/// Borrows a required NUL-terminated UTF-8 argument for the duration of one call.
///
/// # Safety
/// A non-null `p` must point to a NUL-terminated string that outlives the call.
unsafe fn string<'a>(p: *const c_char) -> DeepTimeResult<&'a str> {
    if p.is_null() {
        return Err(DeepTimeError::invalid_config("null C string"));
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|e| DeepTimeError::invalid_config(e.to_string()))
}

impl Address {
    unsafe fn key(self) -> DeepTimeResult<PlanetGenerationKey> {
        Ok(PlanetGenerationKey::new(
            unsafe { string(self.save)? },
            unsafe { string(self.dimension)? },
            self.generation,
        ))
    }
}

/// `DtMcLease`: an opaque nonzero token into [`LEASES`].
type Lease = *const c_void;

/// Tokens are never recycled, so a stale lease cannot alias a newer one.
static NEXT_LEASE: AtomicUsize = AtomicUsize::new(1);
static LEASES: LazyLock<RwLock<HashMap<usize, Arc<LeasedPlanetView>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn leases_poisoned<T>(_: std::sync::PoisonError<T>) -> DeepTimeError {
    DeepTimeError::executor_failure("lease table poisoned")
}

fn invalid_lease() -> DeepTimeError {
    DeepTimeError::invalid_config("null, unknown or released lease")
}

fn lease(view: LeasedPlanetView) -> DeepTimeResult<Lease> {
    let token = NEXT_LEASE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| DeepTimeError::budget_exceeded("lease tokens exhausted"))?;
    LEASES
        .write()
        .map_err(leases_poisoned)?
        .insert(token, Arc::new(view));
    Ok(std::ptr::without_provenance(token))
}

/// The returned `Arc` keeps the view alive for the call even if another thread
/// releases the lease concurrently.
fn view(p: Lease) -> DeepTimeResult<Arc<LeasedPlanetView>> {
    LEASES
        .read()
        .map_err(leases_poisoned)?
        .get(&p.addr())
        .cloned()
        .ok_or_else(invalid_lease)
}

fn release_lease(p: Lease) -> DeepTimeResult<()> {
    // The guard is a temporary of this statement, so the view drops after unlocking.
    let removed = LEASES.write().map_err(leases_poisoned)?.remove(&p.addr());
    removed.map(drop).ok_or_else(invalid_lease)
}

/// Runs one exported call. Every service function goes through here so no panic
/// unwinds into the host, and every failure is reported as its `ErrorCode`.
fn status(f: impl FnOnce() -> DeepTimeResult<()>) -> u32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => ErrorCode::Ok as u32,
        Ok(Err(e)) => e.code as u32,
        Err(_) => ErrorCode::ExecutorFailure as u32,
    }
}

/// Validates a caller-owned output pointer before anything is written through it.
fn output<T>(p: *mut T) -> DeepTimeResult<*mut T> {
    if p.is_null() || !p.is_aligned() {
        return Err(DeepTimeError::invalid_config(
            "null or misaligned output pointer",
        ));
    }
    Ok(p)
}

/// Reduces the periodic x axis before projecting. The synth wrap translation
/// negates the wrapped multiple of the circumference, which overflows near `i64::MIN`.
fn wrap_x(v: &LeasedPlanetView, x: i64) -> i64 {
    x.rem_euclid(v.evaluator.projection().circumference_units())
}

/// `DtMcInterior::layer` codes, documented in `services_v3.h`.
const fn layer_code(layer: InteriorLayerKind) -> u32 {
    match layer {
        InteriorLayerKind::Crust => 0,
        InteriorLayerKind::LithosphericMantle => 1,
        InteriorLayerKind::AsthenosphericMantle => 2,
        InteriorLayerKind::OuterCoreLiquid => 3,
        InteriorLayerKind::InnerCoreSolid => 4,
    }
}

#[repr(C)]
pub struct Pin {
    pub planet: [u8; 32],
    pub realization: [u8; 32],
    pub catalog: [u8; 32],
    pub base_epoch: u64,
    pub overlay_epoch: u64,
    pub elapsed_days: u64,
}

#[repr(C)]
pub struct PlanetService {
    pub create_registry: unsafe extern "C" fn(usize, *mut u64) -> u32,
    pub close_registry: extern "C" fn(u64) -> u32,
    pub register_planet: unsafe extern "C" fn(Address, *const c_char, *mut u64) -> u32,
    pub unload: unsafe extern "C" fn(Address) -> u32,
    pub acquire: unsafe extern "C" fn(Address, *mut Lease) -> u32,
    pub release: extern "C" fn(Lease) -> u32,
    pub pin: unsafe extern "C" fn(Lease, *mut Pin) -> u32,
}

unsafe extern "C" fn create(limit: usize, out: *mut u64) -> u32 {
    status(|| unsafe {
        output(out)?.write(host::create(limit)?);
        Ok(())
    })
}
extern "C" fn close(id: u64) -> u32 {
    status(|| host::close(id))
}
unsafe extern "C" fn register(a: Address, cfg: *const c_char, timekeeper: *mut u64) -> u32 {
    status(|| unsafe {
        output(timekeeper)?.write(host::register(a.registry, a.key()?, string(cfg)?)?);
        Ok(())
    })
}
unsafe extern "C" fn unload(a: Address) -> u32 {
    status(|| unsafe { host::get(a.registry)?.unload_planet(&a.key()?) })
}
unsafe extern "C" fn acquire(a: Address, out: *mut Lease) -> u32 {
    status(|| unsafe {
        let out = output(out)?;
        let view = host::get(a.registry)?.acquire_view(&a.key()?)?;
        out.write(lease(view)?);
        Ok(())
    })
}
extern "C" fn release(p: Lease) -> u32 {
    status(|| release_lease(p))
}
unsafe extern "C" fn pin(p: Lease, out: *mut Pin) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let out = output(out)?;
        out.write(Pin {
            planet: v.pin.planet_id.0.0,
            realization: v.pin.realization_id.0.0,
            catalog: v.pin.catalog_digest.0.0,
            base_epoch: v.pin.base_epoch,
            overlay_epoch: v.pin.overlay_epoch,
            elapsed_days: v.overlay.elapsed_days,
        });
        Ok(())
    })
}

#[repr(C)]
pub struct DynamicsService {
    pub advance: unsafe extern "C" fn(Address, u64, u64, u32, *mut u64) -> u32,
    pub command_json: unsafe extern "C" fn(Address, *const c_char) -> u32,
}
unsafe extern "C" fn advance(
    a: Address,
    token: u64,
    expected: u64,
    days: u32,
    out: *mut u64,
) -> u32 {
    status(|| unsafe {
        output(out)?.write(host::get(a.registry)?.advance(
            &a.key()?,
            Some((token, expected)),
            days,
        )?);
        Ok(())
    })
}
unsafe extern "C" fn command(a: Address, json: *const c_char) -> u32 {
    status(|| unsafe {
        let cmd = serde_json::from_str(string(json)?)
            .map_err(|e| DeepTimeError::invalid_config(e.to_string()))?;
        host::get(a.registry)?.push_overlay_command(&a.key()?, cmd)
    })
}

#[repr(C)]
pub struct Site {
    pub id: u64,
    pub dir: [f64; 3],
    pub radius_m: f64,
}

/// Site category flags of the filtered queries.
pub const SITE_DEPOSITS: u32 = 1;
pub const SITE_LANDFORMS: u32 = 2;

/// Rich site metadata. NaN marks an unknown float; zero an unknown ID or commodity.
#[repr(C)]
pub struct SiteInfo {
    pub id: u64,
    pub dir: [f64; 3],
    pub radius_m: f64,
    pub birth_time_s: f64,
    /// Remaining tonnage (kg) of a deposit.
    pub tonnage_kg: f64,
    /// Forming causal event (deposit provenance source event).
    pub forming_event: u64,
    pub kind_id: u32,
    /// `OreCommodity` code of the primary commodity.
    pub commodity: u16,
    /// `SITE_DEPOSITS` or `SITE_LANDFORMS`.
    pub category: u16,
    pub grade: f32,
    pub top_depth_m: f32,
    pub bottom_depth_m: f32,
    pub reserved: f32,
}

#[repr(C)]
pub struct SitesService {
    pub count: unsafe extern "C" fn(Lease, *mut usize) -> u32,
    pub get: unsafe extern "C" fn(Lease, usize, *mut Site) -> u32,
    /// Minor 1: filtered count, rich metadata and JSON (see `services_v3.h`).
    pub count_filtered: unsafe extern "C" fn(Lease, u32, *mut usize) -> u32,
    pub get_info: unsafe extern "C" fn(Lease, u32, usize, *mut SiteInfo) -> u32,
    pub get_json: unsafe extern "C" fn(Lease, u32, usize, *mut c_char, usize, *mut usize) -> u32,
}

fn alive(v: &LeasedPlanetView, h: &AnchoredHeader) -> bool {
    h.birth_time_s <= v.model.sim_time_s && h.death_time_s.is_none_or(|t| t > v.model.sim_time_s)
}

fn is_deposit(h: &AnchoredHeader) -> bool {
    h.kind_id == ANCHORED_KIND_ORE_DEPOSIT || h.kind_id == ANCHORED_KIND_MINERAL_BODY
}

/// Ore deposits (legacy anchored ore and engine mineral bodies) alive at the pinned age.
fn sites(v: &LeasedPlanetView) -> impl Iterator<Item = &AnchoredHeader> {
    filtered_sites(v, SITE_DEPOSITS)
}

/// Alive sites of the requested categories: deposits first, then landforms, each in record
/// order.
fn filtered_sites(v: &LeasedPlanetView, flags: u32) -> impl Iterator<Item = &AnchoredHeader> {
    let headers = &v.model.anchored_headers;
    let deposits = headers
        .iter()
        .filter(move |h| flags & SITE_DEPOSITS != 0 && is_deposit(h) && alive(v, h));
    let landforms = headers
        .iter()
        .filter(move |h| flags & SITE_LANDFORMS != 0 && is_landform_kind(h.kind_id) && alive(v, h));
    deposits.chain(landforms)
}

/// Alive site headers of the requested categories, in the order the filtered C queries use.
pub fn site_headers(v: &LeasedPlanetView, flags: u32) -> DeepTimeResult<Vec<&AnchoredHeader>> {
    check_flags(flags)?;
    Ok(filtered_sites(v, flags).collect())
}

fn check_flags(flags: u32) -> DeepTimeResult<()> {
    if flags == 0 || flags & !(SITE_DEPOSITS | SITE_LANDFORMS) != 0 {
        return Err(DeepTimeError::invalid_config("unknown site category flags"));
    }
    Ok(())
}

/// Metadata and JSON description of one site.
pub fn describe_site(
    v: &LeasedPlanetView,
    h: &AnchoredHeader,
) -> DeepTimeResult<(SiteInfo, serde_json::Value)> {
    let payload = v.model.anchored_payloads.get(&h.stable_id);
    let lat = h.pos_unit[1].clamp(-1.0, 1.0).asin().to_degrees();
    let lon = (-h.pos_unit[2]).atan2(h.pos_unit[0]).to_degrees();
    let mut info = SiteInfo {
        id: h.stable_id.0,
        dir: h.pos_unit,
        radius_m: h.footprint_radius_m,
        birth_time_s: h.birth_time_s,
        tonnage_kg: f64::NAN,
        forming_event: 0,
        kind_id: h.kind_id.0,
        commodity: 0,
        category: SITE_DEPOSITS as u16,
        grade: f32::NAN,
        top_depth_m: f32::NAN,
        bottom_depth_m: f32::NAN,
        reserved: 0.0,
    };
    let mut json = serde_json::json!({
        "id": h.stable_id.0,
        "kind_id": h.kind_id.0,
        "lat_deg": lat,
        "lon_deg": lon,
        "radius_m": h.footprint_radius_m,
        "birth_time_s": h.birth_time_s,
    });
    let empty = serde_json::Value::Null;
    let payload_ref = payload.unwrap_or(&empty);
    if h.kind_id == ANCHORED_KIND_MINERAL_BODY {
        let b = mineral_body_info(payload_ref, h.stable_id, h.footprint_radius_m)?;
        info.commodity = b.commodity.map_or(0, OreCommodity::code);
        info.grade = b.grade as f32;
        info.tonnage_kg = b.remaining_tonnage_kg.unwrap_or(f64::NAN);
        info.forming_event = b.forming_event.map_or(0, |e| e.0);
        info.top_depth_m = b.top_depth_m.map_or(f32::NAN, |x| x as f32);
        info.bottom_depth_m = b.bottom_depth_m.map_or(f32::NAN, |x| x as f32);
        json["category"] = "deposit".into();
        json["site_kind"] = "mineral_body".into();
        json["deposit_type"] = b.deposit_kind.clone().into();
        json["primary_commodity"] = b.commodity.map(OreCommodity::name).into();
        json["products"] = b
            .products
            .iter()
            .map(|c| c.name())
            .collect::<Vec<_>>()
            .into();
        json["grade"] = b.grade.into();
        json["tonnage_kg"] = b.remaining_tonnage_kg.into();
        json["original_tonnage_kg"] = b.original_tonnage_kg.into();
        json["forming_event"] = b.forming_event.map(|e| e.0).into();
        json["host_formation_id"] = b.host_formation_id.map(|e| e.0).into();
        json["body_shape"] = b.shape.into();
        json["top_depth_m"] = b.top_depth_m.into();
        json["bottom_depth_m"] = b.bottom_depth_m.into();
    } else if h.kind_id == ANCHORED_KIND_ORE_DEPOSIT {
        let num = |k: &str| payload_ref.get(k).and_then(serde_json::Value::as_f64);
        let commodity = payload_ref
            .get("primary_commodity")
            .or_else(|| payload_ref.get("commodity"))
            .and_then(serde_json::Value::as_str)
            .and_then(OreCommodity::from_name);
        info.commodity = commodity.map_or(0, OreCommodity::code);
        info.grade = num("grade").map_or(f32::NAN, |g| g as f32);
        info.top_depth_m = num("top_depth_m").map_or(f32::NAN, |x| x as f32);
        info.bottom_depth_m = num("bottom_depth_m").map_or(f32::NAN, |x| x as f32);
        json["category"] = "deposit".into();
        json["site_kind"] = "ore_deposit".into();
        json["deposit_type"] = payload_ref
            .get("material")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        json["primary_commodity"] = commodity.map(OreCommodity::name).into();
        json["products"] = commodity.map(|c| vec![c.name()]).unwrap_or_default().into();
        json["grade"] = num("grade").into();
        json["top_depth_m"] = num("top_depth_m").into();
        json["bottom_depth_m"] = num("bottom_depth_m").into();
    } else {
        info.category = SITE_LANDFORMS as u16;
        json["category"] = "landform".into();
        json["site_kind"] = landform_slug(h.kind_id).into();
        if let Some(obj) = payload_ref.as_object() {
            // Scalar descriptors only: the full payload carries internal model state.
            let mut fields = serde_json::Map::new();
            for (k, val) in obj {
                if val.is_number() || val.is_string() || val.is_boolean() {
                    fields.insert(k.clone(), val.clone());
                }
            }
            json["fields"] = serde_json::Value::Object(fields);
        }
    }
    Ok((info, json))
}
unsafe extern "C" fn sites_count(p: Lease, out: *mut usize) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let count = sites(&v).count();
        output(out)?.write(count);
        Ok(())
    })
}
unsafe extern "C" fn site(p: Lease, index: usize, out: *mut Site) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let s = sites(&v)
            .nth(index)
            .ok_or_else(|| DeepTimeError::invalid_config("site index out of range"))?;
        output(out)?.write(Site {
            id: s.stable_id.0,
            dir: s.pos_unit,
            radius_m: s.footprint_radius_m,
        });
        Ok(())
    })
}

unsafe extern "C" fn sites_count_filtered(p: Lease, flags: u32, out: *mut usize) -> u32 {
    status(|| unsafe {
        check_flags(flags)?;
        let v = view(p)?;
        let count = filtered_sites(&v, flags).count();
        output(out)?.write(count);
        Ok(())
    })
}
fn nth_site(v: &LeasedPlanetView, flags: u32, index: usize) -> DeepTimeResult<&AnchoredHeader> {
    check_flags(flags)?;
    filtered_sites(v, flags)
        .nth(index)
        .ok_or_else(|| DeepTimeError::invalid_config("site index out of range"))
}
unsafe extern "C" fn site_info(p: Lease, flags: u32, index: usize, out: *mut SiteInfo) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let out = output(out)?;
        let (info, _) = describe_site(&v, nth_site(&v, flags, index)?)?;
        out.write(info);
        Ok(())
    })
}
/// Writes the NUL-terminated JSON of a site into `buf` (capacity `cap` bytes) and its length
/// without the NUL into `len`. A short buffer returns BUDGET_EXCEEDED with the needed length
/// in `len` and writes nothing into `buf`.
unsafe extern "C" fn site_json(
    p: Lease,
    flags: u32,
    index: usize,
    buf: *mut c_char,
    cap: usize,
    len: *mut usize,
) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let len = output(len)?;
        let (_, json) = describe_site(&v, nth_site(&v, flags, index)?)?;
        let text = serde_json::to_string(&json)
            .map_err(|e| DeepTimeError::invalid_config(e.to_string()))?;
        len.write(text.len());
        if text.len() >= cap {
            return Err(DeepTimeError::budget_exceeded("site JSON buffer too small"));
        }
        let buf = output(buf)?;
        std::ptr::copy_nonoverlapping(text.as_ptr().cast::<c_char>(), buf, text.len());
        buf.add(text.len()).write(0);
        Ok(())
    })
}

#[repr(C)]
pub struct ProjectionService {
    pub block_to_sphere: unsafe extern "C" fn(Lease, i64, i64, *mut [f64; 3]) -> u32,
    pub surface_bounds: unsafe extern "C" fn(Lease, u8, f64, f64, f64, f64, *mut [f32; 2]) -> u32,
}
unsafe extern "C" fn project(p: Lease, x: i64, z: i64, out: *mut [f64; 3]) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let dir = v
            .evaluator
            .projection()
            .block_to_sphere(wrap_x(&v, x), z)?
            .dir_unit;
        output(out)?.write(dir);
        Ok(())
    })
}
unsafe extern "C" fn bounds(
    p: Lease,
    face: u8,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    out: *mut [f32; 2],
) -> u32 {
    status(|| unsafe {
        let (lo, hi) = view(p)?
            .evaluator
            .query_surface_bounds(face, u0, u1, v0, v1)?;
        output(out)?.write([lo, hi]);
        Ok(())
    })
}

#[repr(C)]
pub struct Province {
    pub id: u64,
    pub centroid: [f64; 3],
    pub area_m2: f64,
    pub arable: f32,
}
#[repr(C)]
pub struct ProvincesService {
    pub count: unsafe extern "C" fn(Lease, *mut usize) -> u32,
    pub get: unsafe extern "C" fn(Lease, usize, *mut Province) -> u32,
}
unsafe extern "C" fn count_provinces(p: Lease, out: *mut usize) -> u32 {
    status(|| unsafe {
        let count = view(p)?.model.provinces.nodes.len();
        output(out)?.write(count);
        Ok(())
    })
}
unsafe extern "C" fn province(p: Lease, index: usize, out: *mut Province) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let n = v
            .model
            .provinces
            .nodes
            .get(index)
            .ok_or_else(|| DeepTimeError::invalid_config("province index out of range"))?;
        output(out)?.write(Province {
            id: n.stable_id.0,
            centroid: n.centroid_unit,
            area_m2: n.area_m2,
            arable: n.arable_fraction,
        });
        Ok(())
    })
}

#[repr(C)]
pub struct Interior {
    pub layer: u32,
    pub temperature_k: f32,
    pub pressure_pa: f32,
    pub gravity_m_s2: f32,
    pub melt_fraction: f32,
}
#[repr(C)]
pub struct InteriorService {
    pub sample: unsafe extern "C" fn(Lease, i64, i64, f64, *mut Interior) -> u32,
}
unsafe extern "C" fn interior(p: Lease, x: i64, z: i64, depth: f64, out: *mut Interior) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let radius = v.model.body_params.radius_m;
        // NaN fails the range check too.
        if !(0.0..=radius).contains(&depth) {
            return Err(DeepTimeError::invalid_config("depth outside planet"));
        }
        let s = v
            .evaluator
            .evaluate_base_column(wrap_x(&v, x), z)?
            .interior
            .sample_at_depth(depth, radius);
        output(out)?.write(Interior {
            layer: layer_code(s.layer),
            temperature_k: s.temperature_k,
            pressure_pa: s.pressure_pa,
            gravity_m_s2: s.gravity_m_s2,
            melt_fraction: s.melt_fraction,
        });
        Ok(())
    })
}

pub static PLANET: PlanetService = PlanetService {
    create_registry: create,
    close_registry: close,
    register_planet: register,
    unload,
    acquire,
    release,
    pin,
};
pub static DYNAMICS: DynamicsService = DynamicsService {
    advance,
    command_json: command,
};
pub static SITES: SitesService = SitesService {
    count: sites_count,
    get: site,
    count_filtered: sites_count_filtered,
    get_info: site_info,
    get_json: site_json,
};
pub static PROJECTION: ProjectionService = ProjectionService {
    block_to_sphere: project,
    surface_bounds: bounds,
};
pub static PROVINCES: ProvincesService = ProvincesService {
    count: count_provinces,
    get: province,
};
pub static INTERIOR: InteriorService = InteriorService { sample: interior };

/// `DtMcClimate::flags` bits.
pub const CLIMATE_OCEAN: u16 = 1;
pub const CLIMATE_INLAND_WATER: u16 = 2;
pub const CLIMATE_GLACIER: u16 = 4;
pub const CLIMATE_KOPPEN_KNOWN: u16 = 8;
pub const CLIMATE_PRECIP_KNOWN: u16 = 16;

/// Climate at a block (see `deeptime_synth::v3::climate`).
#[repr(C)]
pub struct Climate {
    pub latitude_rad: f64,
    pub longitude_rad: f64,
    pub surface_elevation_m: f64,
    pub altitude_m: f64,
    pub temp_k: f32,
    pub surface_temp_k: f32,
    pub seasonal_amplitude_k: f32,
    pub precip_mm_yr: f32,
    pub aridity_index: f32,
    /// Koppen code (`0 = Af` .. `29 = EF`, `30 = ocean`), `0xFFFF` when unknown.
    pub koppen: u16,
    pub flags: u16,
    pub monthly_temp_k: [f32; 12],
    pub monthly_precip_mm: [f32; 12],
}
#[repr(C)]
pub struct ClimateService {
    pub sample: unsafe extern "C" fn(Lease, i64, i32, i64, *mut Climate) -> u32,
}
/// Fills a `Climate` for block `(x, y, z)`; `y` must lie inside the vertical budget.
pub fn climate_sample(v: &LeasedPlanetView, x: i64, y: i32, z: i64) -> DeepTimeResult<Climate> {
    let vb = v.evaluator.projection().vertical();
    if y < vb.min_y || y > vb.max_y {
        return Err(DeepTimeError::invalid_config(
            "y outside the vertical budget",
        ));
    }
    let base = v.evaluator.evaluate_base_column(wrap_x(v, x), z)?;
    let c = v.evaluator.column_climate(&base, y);
    let mut flags = 0;
    if base.fluid.is_some() {
        flags |= CLIMATE_OCEAN;
    }
    match base.inland {
        Some(InlandWater::Glacier) => flags |= CLIMATE_GLACIER,
        Some(_) => flags |= CLIMATE_INLAND_WATER,
        None => {}
    }
    if c.koppen.is_some() {
        flags |= CLIMATE_KOPPEN_KNOWN;
    }
    if !c.precip_mm_yr.is_nan() {
        flags |= CLIMATE_PRECIP_KNOWN;
    }
    Ok(Climate {
        latitude_rad: c.latitude_rad,
        longitude_rad: c.longitude_rad,
        surface_elevation_m: c.surface_elevation_m,
        altitude_m: c.altitude_m,
        temp_k: c.temp_k,
        surface_temp_k: c.surface_temp_k,
        seasonal_amplitude_k: c.seasonal_amplitude_k,
        precip_mm_yr: c.precip_mm_yr,
        aridity_index: c.aridity_index,
        koppen: c.koppen.unwrap_or(0xFFFF),
        flags,
        monthly_temp_k: c.monthly_temp_k,
        monthly_precip_mm: c.monthly_precip_mm,
    })
}
unsafe extern "C" fn climate(p: Lease, x: i64, y: i32, z: i64, out: *mut Climate) -> u32 {
    status(|| unsafe {
        let v = view(p)?;
        let out = output(out)?;
        out.write(climate_sample(&v, x, y, z)?);
        Ok(())
    })
}
pub static CLIMATE: ClimateService = ClimateService { sample: climate };

pub fn publish() -> mic_native_rt::Result<()> {
    let v = version(3, 0);
    publish_table("deeptime.planet", v, &PLANET)?;
    publish_table("deeptime.dynamics", v, &DYNAMICS)?;
    // Minor 1 appends the filtered, rich site queries after the 3.0 prefix.
    publish_table("deeptime.sites", version(3, 1), &SITES)?;
    publish_table("deeptime.projection", v, &PROJECTION)?;
    publish_table("deeptime.provinces", v, &PROVINCES)?;
    publish_table("deeptime.interior", v, &INTERIOR)?;
    publish_table("deeptime.climate", v, &CLIMATE)
}
