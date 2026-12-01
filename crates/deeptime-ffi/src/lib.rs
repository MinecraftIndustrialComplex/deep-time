// SPDX-License-Identifier: MPL-2.0
//! Stable C ABI (`include/deeptime.h`) exposing Deep Time V2 to non-Rust engines (C++, Godot,
//! Unity, Unreal, Python, WASM).

pub mod v3;

use deeptime_core::{Impulse, PlanetSpec, PlanetWorld, RayonExecutor, SimSession, normalize3};
use deeptime_synth::{HeightMapping, PlanetSynthesizer};
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub const DEEPTIME_ABI_VERSION: u32 = 0x0002_0000;

pub struct DtPlanet {
    pub world: PlanetWorld,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DtPlanetSummary {
    pub seed: u64,
    pub face_res: u32,
    pub cell_count: u32,
    pub radius_m: f64,
    pub gravity_m_s2: f64,
    pub simulated_myr: f64,
    pub land_fraction: f64,
    pub mean_temp_k: f64,
    pub min_elev_m: f32,
    pub max_elev_m: f32,
    pub site_count: u32,
    pub event_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DtColumnQuery {
    pub elevation_m: f32,
    pub surface_y: i32,
    pub ocean_floor_y: i32,
    pub surface_rock_id: u16,
    pub koppen: u8,
    pub _pad: u8,
    pub live_temp_k: f32,
    pub snow_depth_m: f32,
    pub sea_ice_m: f32,
    pub fallout_dep: f32,
    pub river_depth_m: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DtPoint3DQuery {
    pub material_kind: u8,
    pub is_cave: u8,
    pub rock_id: u16,
    pub ore_grade: f32,
    pub temperature_k: f32,
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_abi_version() -> u32 {
    DEEPTIME_ABI_VERSION
}

#[unsafe(no_mangle)]
/// # Safety
/// `preset_utf8` must be a valid NUL-terminated UTF-8 C string or null (defaults to `"earthlike"`).
pub unsafe extern "C" fn deeptime_planet_create(
    preset_utf8: *const c_char,
    seed: u64,
    face_res: u32,
    duration_myr: f64,
) -> *mut DtPlanet {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let preset = if preset_utf8.is_null() {
            "earthlike"
        } else {
            unsafe { CStr::from_ptr(preset_utf8) }
                .to_str()
                .unwrap_or("earthlike")
        };
        let mut spec =
            PlanetSpec::by_name(preset, seed).unwrap_or_else(|| PlanetSpec::earthlike(seed));
        if face_res >= 8 {
            spec.face_res = face_res as usize;
        }
        if duration_myr > 0.0 {
            spec.duration_myr = duration_myr;
        }
        let world = SimSession::new(spec).run_to_completion(&RayonExecutor);
        Box::into_raw(Box::new(DtPlanet { world }))
    }));
    res.unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` must be a pointer returned by `deeptime_planet_create` or null.
pub unsafe extern "C" fn deeptime_planet_free(planet: *mut DtPlanet) {
    if !planet.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(planet));
        }));
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` and `out_summary` must be valid non-null pointers.
pub unsafe extern "C" fn deeptime_planet_summary(
    planet: *const DtPlanet,
    out_summary: *mut DtPlanetSummary,
) -> i32 {
    if planet.is_null() || out_summary.is_null() {
        return -1;
    }
    let r = catch_unwind(AssertUnwindSafe(|| {
        let w = unsafe { &(*planet).world };
        let m = w.manifest();
        unsafe {
            *out_summary = DtPlanetSummary {
                seed: m.seed,
                face_res: m.face_res as u32,
                cell_count: w.mesh.cell_count as u32,
                radius_m: m.radius_m,
                gravity_m_s2: m.gravity_m_s2,
                simulated_myr: m.simulated_myr,
                land_fraction: m.land_fraction,
                mean_temp_k: m.mean_temp_k,
                min_elev_m: m.min_elev_m,
                max_elev_m: m.max_elev_m,
                site_count: w.sites.sites().len() as u32,
                event_count: w.events.events().len() as u32,
            };
        }
        0
    }));
    r.unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` and `out_col` must be valid non-null pointers.
pub unsafe extern "C" fn deeptime_query_column(
    planet: *const DtPlanet,
    dx: f64,
    dy: f64,
    dz: f64,
    detail_scale_m: f64,
    out_col: *mut DtColumnQuery,
) -> i32 {
    if planet.is_null() || out_col.is_null() {
        return -1;
    }
    let r = catch_unwind(AssertUnwindSafe(|| {
        let w = unsafe { &(*planet).world };
        let synth = PlanetSynthesizer::new(w, HeightMapping::minecraft_tall());
        let c = synth.sample_column([dx, dy, dz], detail_scale_m);
        unsafe {
            *out_col = DtColumnQuery {
                elevation_m: c.elevation_m,
                surface_y: c.surface_y,
                ocean_floor_y: c.ocean_floor_y,
                surface_rock_id: c.surface_rock_id,
                koppen: c.koppen,
                _pad: 0,
                live_temp_k: c.live_temp_k,
                snow_depth_m: c.snow_depth_m,
                sea_ice_m: c.sea_ice_m,
                fallout_dep: c.fallout_dep,
                river_depth_m: c.river_depth_m,
            };
        }
        0
    }));
    r.unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` and `out_pt` must be valid non-null pointers.
pub unsafe extern "C" fn deeptime_query_point_3d(
    planet: *const DtPlanet,
    dx: f64,
    dy: f64,
    dz: f64,
    radius_m: f64,
    out_pt: *mut DtPoint3DQuery,
) -> i32 {
    if planet.is_null() || out_pt.is_null() {
        return -1;
    }
    let r = catch_unwind(AssertUnwindSafe(|| {
        let w = unsafe { &(*planet).world };
        let synth = PlanetSynthesizer::new(w, HeightMapping::minecraft_tall());
        let p = synth.sample_point_3d([dx, dy, dz], radius_m);
        unsafe {
            *out_pt = DtPoint3DQuery {
                material_kind: p.material_kind,
                is_cave: u8::from(p.is_cave),
                rock_id: p.rock_id,
                ore_grade: p.ore_grade,
                temperature_k: p.temperature_k,
            };
        }
        0
    }));
    r.unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` must be a valid non-null mutable pointer.
pub unsafe extern "C" fn deeptime_dynamics_step(planet: *mut DtPlanet, dt_days: f32) -> i32 {
    if planet.is_null() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        unsafe { (*planet).world.dynamics.step_days(dt_days) };
        0
    }))
    .unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` must be a valid non-null mutable pointer.
pub unsafe extern "C" fn deeptime_dynamics_set_solar_mult(planet: *mut DtPlanet, mult: f32) -> i32 {
    if planet.is_null() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        unsafe {
            (*planet)
                .world
                .dynamics
                .apply_impulse(Impulse::SolarFluxMultiplier(mult));
        }
        0
    }))
    .unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` must be a valid non-null mutable pointer.
pub unsafe extern "C" fn deeptime_dynamics_inject_aerosol(
    planet: *mut DtPlanet,
    mass_tg: f32,
    tau_years: f32,
) -> i32 {
    if planet.is_null() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        unsafe {
            (*planet)
                .world
                .dynamics
                .apply_impulse(Impulse::StratosphericAerosol { mass_tg, tau_years });
        }
        0
    }))
    .unwrap_or(-2)
}

#[unsafe(no_mangle)]
/// # Safety
/// `planet` must be a valid non-null mutable pointer and `tracer_id_utf8` a valid C string.
pub unsafe extern "C" fn deeptime_dynamics_release_tracer(
    planet: *mut DtPlanet,
    tracer_id_utf8: *const c_char,
    dx: f64,
    dy: f64,
    dz: f64,
    mass_kg: f32,
    spread_rad: f32,
) -> i32 {
    if planet.is_null() || tracer_id_utf8.is_null() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let tid = unsafe { CStr::from_ptr(tracer_id_utf8) }
            .to_str()
            .unwrap_or("fallout_cs137")
            .to_string();
        unsafe {
            (*planet)
                .world
                .dynamics
                .apply_impulse(Impulse::PointRelease {
                    dir: normalize3([dx, dy, dz]),
                    tracer_id: tid,
                    mass_kg,
                    spread_rad,
                });
        }
        0
    }))
    .unwrap_or(-2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::process::Command;

    #[test]
    fn c_abi_roundtrip_and_header_compiles() {
        // 1. Verify C header compiles cleanly with clang
        let header = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("include/deeptime.h");
        let tmp_c = std::env::temp_dir().join(format!("dt_abi_check_{}.c", std::process::id()));
        let tmp_o = std::env::temp_dir().join(format!("dt_abi_check_{}.o", std::process::id()));
        let c_src = format!(
            "#include \"{}\"\n#include <stddef.h>\n_Static_assert(sizeof(DtPlanetSummary) == {}, \"summary size\");\n_Static_assert(sizeof(DtColumnQuery) == {}, \"col size\");\n_Static_assert(sizeof(DtPoint3DQuery) == {}, \"pt size\");\nint check_fn(void) {{ return (int)deeptime_abi_version(); }}\n",
            header.display(),
            std::mem::size_of::<DtPlanetSummary>(),
            std::mem::size_of::<DtColumnQuery>(),
            std::mem::size_of::<DtPoint3DQuery>(),
        );
        std::fs::write(&tmp_c, c_src).unwrap();
        let status = Command::new("clang")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-c"])
            .arg(&tmp_c)
            .arg("-o")
            .arg(&tmp_o)
            .status()
            .expect("clang must be available in dev shell");
        let _ = std::fs::remove_file(&tmp_c);
        let _ = std::fs::remove_file(&tmp_o);
        assert!(
            status.success(),
            "deeptime.h failed C11 compilation / layout check"
        );

        // 2. Exercise FFI lifecycle directly
        let preset = CString::new("earthlike").unwrap();
        let p = unsafe { deeptime_planet_create(preset.as_ptr(), 99, 10, 20.0) };
        assert!(!p.is_null());
        let mut sum = std::mem::MaybeUninit::<DtPlanetSummary>::uninit();
        assert_eq!(unsafe { deeptime_planet_summary(p, sum.as_mut_ptr()) }, 0);
        let sum = unsafe { sum.assume_init() };
        assert_eq!(sum.face_res, 10);

        let mut col = std::mem::MaybeUninit::<DtColumnQuery>::uninit();
        assert_eq!(
            unsafe { deeptime_query_column(p, 1.0, 0.0, 0.0, 1000.0, col.as_mut_ptr()) },
            0
        );
        assert_eq!(unsafe { deeptime_dynamics_step(p, 15.0) }, 0);
        unsafe { deeptime_planet_free(p) };
    }
}
