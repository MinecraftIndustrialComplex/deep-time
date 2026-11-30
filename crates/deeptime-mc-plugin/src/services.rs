// SPDX-License-Identifier: MPL-2.0
//! Lock-free C-ABI services published onto `mic-native`'s service registry for `mic-climate`,
//! `mic-rtsim`, and `mic-nuclear`:
//! - `deeptime.planet` v1.0
//! - `deeptime.dynamics` v1.0
//! - `deeptime.sites` v1.0

use deeptime_core::{Impulse, PlanetWorld, normalize3};
use deeptime_synth::{HeightMapping, PlanetSynthesizer};
use mic_native_rt::snapshot::SnapshotCell;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, OnceLock};

pub const SERVICE_PLANET: &str = "deeptime.planet";
pub const SERVICE_DYNAMICS: &str = "deeptime.dynamics";
pub const SERVICE_SITES: &str = "deeptime.sites";

pub struct SharedPlanet {
    pub world: PlanetWorld,
    pub circumference_blocks: f64,
    pub mapping: HeightMapping,
}

static ACTIVE_PLANET: OnceLock<SnapshotCell<SharedPlanet>> = OnceLock::new();
static DYNAMICS_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();

pub fn planet_cell() -> &'static SnapshotCell<SharedPlanet> {
    ACTIVE_PLANET.get_or_init(|| {
        let spec = deeptime_core::PlanetSpec::earthlike(1);
        let mut s = spec;
        s.face_res = 8;
        s.duration_myr = 4.0;
        let world =
            deeptime_core::SimSession::new(s).run_to_completion(&deeptime_core::SerialExecutor);
        SnapshotCell::new(SharedPlanet {
            world,
            circumference_blocks: 32_768.0,
            mapping: HeightMapping::minecraft_tall(),
        })
    })
}

pub fn publish_world(world: PlanetWorld, circumference_blocks: f64, mapping: HeightMapping) {
    planet_cell().publish(SharedPlanet {
        world,
        circumference_blocks,
        mapping,
    });
}

#[repr(C)]
pub struct DtPlanetServiceV1 {
    pub acquire_snapshot: unsafe extern "C" fn() -> *const c_void,
    pub release_snapshot: unsafe extern "C" fn(*const c_void),
    pub query_elevation_m: unsafe extern "C" fn(*const c_void, f64, f64, f64) -> f32,
    pub query_temp_k: unsafe extern "C" fn(*const c_void, f64, f64, f64) -> f32,
    pub query_precip_m_yr: unsafe extern "C" fn(*const c_void, f64, f64, f64) -> f32,
}

#[repr(C)]
pub struct DtDynamicsServiceV1 {
    pub step_days: unsafe extern "C" fn(f32) -> i32,
    pub set_solar_mult: unsafe extern "C" fn(f32) -> i32,
    pub inject_aerosol: unsafe extern "C" fn(f32, f32) -> i32,
    pub release_tracer: unsafe extern "C" fn(*const c_char, f64, f64, f64, f32, f32) -> i32,
    pub query_live_overlay:
        unsafe extern "C" fn(f64, f64, f64, *mut f32, *mut f32, *mut f32, *mut f32) -> i32,
}

#[repr(C)]
pub struct DtSitesServiceV1 {
    pub site_count: unsafe extern "C" fn() -> u32,
}

unsafe extern "C" fn planet_acquire() -> *const c_void {
    planet_cell().acquire_raw() as *const c_void
}

unsafe extern "C" fn planet_release(ptr: *const c_void) {
    if !ptr.is_null() {
        unsafe { SnapshotCell::<SharedPlanet>::release_raw(ptr as *const SharedPlanet) };
    }
}

unsafe extern "C" fn planet_query_elev(snap: *const c_void, dx: f64, dy: f64, dz: f64) -> f32 {
    if snap.is_null() {
        return 0.0;
    }
    let s = unsafe { &*(snap as *const SharedPlanet) };
    s.world
        .mesh
        .sample_f32(&s.world.surface.elevation_m, normalize3([dx, dy, dz]))
}

unsafe extern "C" fn planet_query_temp(snap: *const c_void, dx: f64, dy: f64, dz: f64) -> f32 {
    if snap.is_null() {
        return 288.0;
    }
    let s = unsafe { &*(snap as *const SharedPlanet) };
    s.world
        .mesh
        .sample_f32(&s.world.climate.temp_mean_k, normalize3([dx, dy, dz]))
}

unsafe extern "C" fn planet_query_precip(snap: *const c_void, dx: f64, dy: f64, dz: f64) -> f32 {
    if snap.is_null() {
        return 0.0;
    }
    let s = unsafe { &*(snap as *const SharedPlanet) };
    s.world
        .mesh
        .sample_f32(&s.world.climate.precip_m_yr, normalize3([dx, dy, dz]))
}

fn mutate_dynamics(f: impl FnOnce(&mut deeptime_core::PlanetDynamics)) -> i32 {
    let lock = DYNAMICS_MUTEX.get_or_init(|| Mutex::new(()));
    let _guard = match lock.lock() {
        Ok(g) => g,
        Err(_) => return -1,
    };
    let cur = planet_cell().load();
    let mut cloned = SharedPlanet {
        world: cur.world.clone(),
        circumference_blocks: cur.circumference_blocks,
        mapping: cur.mapping,
    };
    f(&mut cloned.world.dynamics);
    planet_cell().publish(cloned);
    0
}

unsafe extern "C" fn dyn_step_days(dt_days: f32) -> i32 {
    mutate_dynamics(|d| d.step_days(dt_days))
}

unsafe extern "C" fn dyn_set_solar_mult(mult: f32) -> i32 {
    mutate_dynamics(|d| d.apply_impulse(Impulse::SolarFluxMultiplier(mult)))
}

unsafe extern "C" fn dyn_inject_aerosol(mass_tg: f32, tau_years: f32) -> i32 {
    mutate_dynamics(|d| d.apply_impulse(Impulse::StratosphericAerosol { mass_tg, tau_years }))
}

unsafe extern "C" fn dyn_release_tracer(
    tracer_id: *const c_char,
    dx: f64,
    dy: f64,
    dz: f64,
    mass_kg: f32,
    spread_rad: f32,
) -> i32 {
    if tracer_id.is_null() {
        return -1;
    }
    let id = unsafe { CStr::from_ptr(tracer_id) }
        .to_str()
        .unwrap_or("fallout_cs137")
        .to_string();
    mutate_dynamics(|d| {
        d.apply_impulse(Impulse::PointRelease {
            dir: normalize3([dx, dy, dz]),
            tracer_id: id,
            mass_kg,
            spread_rad,
        })
    })
}

unsafe extern "C" fn dyn_query_live_overlay(
    dx: f64,
    dy: f64,
    dz: f64,
    out_temp_k: *mut f32,
    out_snow_m: *mut f32,
    out_sea_ice_m: *mut f32,
    out_fallout: *mut f32,
) -> i32 {
    let cur = planet_cell().load();
    let synth = PlanetSynthesizer::new(&cur.world, cur.mapping);
    let col = synth.sample_column([dx, dy, dz], 1000.0);
    unsafe {
        if !out_temp_k.is_null() {
            *out_temp_k = col.live_temp_k;
        }
        if !out_snow_m.is_null() {
            *out_snow_m = col.snow_depth_m;
        }
        if !out_sea_ice_m.is_null() {
            *out_sea_ice_m = col.sea_ice_m;
        }
        if !out_fallout.is_null() {
            *out_fallout = col.fallout_dep;
        }
    }
    0
}

unsafe extern "C" fn sites_count() -> u32 {
    planet_cell().load().world.sites.sites().len() as u32
}

pub static PLANET_SERVICE_V1: DtPlanetServiceV1 = DtPlanetServiceV1 {
    acquire_snapshot: planet_acquire,
    release_snapshot: planet_release,
    query_elevation_m: planet_query_elev,
    query_temp_k: planet_query_temp,
    query_precip_m_yr: planet_query_precip,
};

pub static DYNAMICS_SERVICE_V1: DtDynamicsServiceV1 = DtDynamicsServiceV1 {
    step_days: dyn_step_days,
    set_solar_mult: dyn_set_solar_mult,
    inject_aerosol: dyn_inject_aerosol,
    release_tracer: dyn_release_tracer,
    query_live_overlay: dyn_query_live_overlay,
};

pub static SITES_SERVICE_V1: DtSitesServiceV1 = DtSitesServiceV1 {
    site_count: sites_count,
};
