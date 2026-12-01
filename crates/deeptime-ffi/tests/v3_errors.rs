// SPDX-License-Identifier: MPL-2.0
//! Explicit-error edges of the v3 C ABI, called through the Rust rlib: NULL and
//! misaligned pointers, wrong struct sizes, released and wrong-type handles, invalid
//! realizations, directions and depths, short buffers and invalid overlay commands.
//! Every rejected call must leave caller-owned outputs untouched.

use deeptime_ffi::v3::*;
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_model::{DenseFieldPlane, ErrorCode, FieldBuffer};
use deeptime_synth::v3::two_age_specimen;
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr::{self, null, null_mut};

const INVALID: ErrorCode = ErrorCode::InvalidConfig;
/// A block on an equatorial face of the 65,536-unit cube cross net.
const NET_X: i64 = 3 * 65_536 / 8;
const NET_Z: i64 = 3 * 65_536 / 8;

fn last_error() -> String {
    let len = unsafe { deeptime_v3_last_error(null_mut(), 0) };
    let mut buf = vec![0 as c_char; len + 1];
    assert_eq!(
        unsafe { deeptime_v3_last_error(buf.as_mut_ptr(), buf.len()) },
        len
    );
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn fixture() -> *mut DtPlanetV3 {
    let mut p = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_planet_fixture_two_age(1, &mut p) },
        ErrorCode::Ok
    );
    p
}

fn realization() -> DtRealizationV3 {
    DtRealizationV3 {
        struct_size: size_of::<DtRealizationV3>() as u32,
        projection: DT_CUBE_CROSS_NET,
        circumference_units: 65_536,
        min_y: -256,
        max_y: 1023,
        sea_level_y: 128,
        depth_mode: DT_SINGLE_RADIAL_COLUMN,
        land_m_per_unit: 10.5,
        ocean_m_per_unit: 30.,
    }
}

fn evaluator(p: *const DtPlanetV3) -> *mut DtEvaluatorV3 {
    let mut e = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_evaluator_create(p, &realization(), &mut e) },
        ErrorCode::Ok
    );
    e
}

fn projected() -> DtProjectedPointV3 {
    let mut p: DtProjectedPointV3 = unsafe { std::mem::zeroed() };
    p.struct_size = size_of::<DtProjectedPointV3>() as u32;
    p
}

#[test]
fn null_released_and_wrong_type_handles_are_rejected() {
    let p = fixture();
    let e = evaluator(p);
    let mut out = projected();

    // A planet token is never a valid evaluator, and NULL is never issued.
    let as_eval = p.cast::<DtEvaluatorV3>();
    assert_eq!(
        unsafe { deeptime_v3_project_block(as_eval, 0, 0, &mut out) },
        INVALID
    );
    assert!(last_error().contains("handle"), "{}", last_error());
    assert_eq!(
        unsafe { deeptime_v3_project_block(null(), 0, 0, &mut out) },
        INVALID
    );
    assert_eq!(deeptime_v3_evaluator_free(as_eval), INVALID);
    assert_eq!(deeptime_v3_planet_free(null_mut()), INVALID);
    assert_eq!(deeptime_v3_overlay_engine_free(null_mut()), INVALID);
    assert_eq!(deeptime_v3_overlay_release_snapshot(null_mut()), INVALID);
    // A forged token outside the issued range.
    assert_eq!(
        deeptime_v3_planet_free(ptr::without_provenance_mut(usize::MAX)),
        INVALID
    );

    // Children keep their data after the parent handle is freed.
    assert_eq!(deeptime_v3_planet_free(p), ErrorCode::Ok);
    assert_eq!(deeptime_v3_planet_free(p), INVALID, "double free");
    let mut hex = [0 as c_char; 65];
    assert_eq!(
        unsafe { deeptime_v3_planet_id_hex(p, hex.as_mut_ptr(), hex.len()) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_project_block(e, 0, 0, &mut out) },
        ErrorCode::Ok
    );

    assert_eq!(deeptime_v3_evaluator_free(e), ErrorCode::Ok);
    let before = out.dir_unit;
    assert_eq!(
        unsafe { deeptime_v3_project_block(e, 1, 0, &mut out) },
        INVALID,
        "use after free"
    );
    assert_eq!(out.dir_unit, before);
    assert_eq!(deeptime_v3_evaluator_free(e), INVALID, "double free");
}

#[test]
fn output_pointers_and_struct_sizes_are_validated() {
    let mut planet = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_planet_fixture_two_age(1, null_mut()) },
        INVALID
    );
    // Misaligned handle storage inside a properly aligned buffer.
    let mut storage = [0u64; 2];
    let misaligned = unsafe { storage.as_mut_ptr().cast::<u8>().add(1) }.cast::<*mut DtPlanetV3>();
    assert_eq!(
        unsafe { deeptime_v3_planet_fixture_two_age(1, misaligned) },
        INVALID
    );
    assert_eq!(storage, [0, 0]);
    assert_eq!(
        unsafe { deeptime_v3_planet_fixture_two_age(1, &mut planet) },
        ErrorCode::Ok
    );

    let mut hex = [0x55 as c_char; 65];
    assert_eq!(
        unsafe { deeptime_v3_planet_id_hex(planet, hex.as_mut_ptr(), 64) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_planet_id_hex(planet, null_mut(), 65) },
        INVALID
    );
    assert!(hex.iter().all(|&b| b == 0x55));
    assert_eq!(
        unsafe { deeptime_v3_planet_id_hex(planet, hex.as_mut_ptr(), 65) },
        ErrorCode::Ok
    );
    assert_eq!(unsafe { CStr::from_ptr(hex.as_ptr()) }.to_bytes().len(), 64);

    let e = evaluator(planet);
    for size in [0, 4, size_of::<DtProjectedPointV3>() as u32 + 8] {
        let mut out = projected();
        out.struct_size = size;
        assert_eq!(
            unsafe { deeptime_v3_project_block(e, 0, 0, &mut out) },
            INVALID
        );
        assert_eq!(out.struct_size, size, "rejected output was written");
    }
    assert_eq!(
        unsafe { deeptime_v3_project_block(e, 0, 0, null_mut()) },
        INVALID
    );

    let mut lo = f32::NAN;
    let mut hi = f32::NAN;
    let lo_ptr: *mut f32 = &mut lo;
    assert_eq!(
        unsafe { deeptime_v3_query_surface_bounds(e, 4, 0.5, 0.5, 0.5, 0.5, lo_ptr, lo_ptr) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_query_surface_bounds(e, 4, 0.5, 0.5, 0.5, 0.5, null_mut(), &mut hi) },
        INVALID
    );
    assert!(lo.is_nan() && hi.is_nan());
    assert_eq!(
        unsafe { deeptime_v3_query_surface_bounds(e, 4, 0.5, 0.5, 0.5, 0.5, &mut lo, &mut hi) },
        ErrorCode::Ok
    );
    assert!(lo <= hi);

    assert_eq!(deeptime_v3_evaluator_free(e), ErrorCode::Ok);
    assert_eq!(deeptime_v3_planet_free(planet), ErrorCode::Ok);
}

#[test]
fn invalid_realizations_directions_and_depths_are_rejected() {
    let p = fixture();
    let cases: [fn(&mut DtRealizationV3); 6] = [
        |r| r.projection = 0,
        |r| r.projection = 4,
        |r| r.depth_mode = 3,
        |r| r.max_y = r.min_y - 1,
        |r| r.land_m_per_unit = f64::NAN,
        |r| r.ocean_m_per_unit = f64::INFINITY,
    ];
    for (i, mutate) in cases.iter().enumerate() {
        let mut r = realization();
        mutate(&mut r);
        let mut e = null_mut();
        assert_eq!(
            unsafe { deeptime_v3_evaluator_create(p, &r, &mut e) },
            INVALID,
            "case {i}"
        );
        assert!(e.is_null());
    }
    let mut e = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_evaluator_create(p, null(), &mut e) },
        INVALID
    );

    // Extreme x coordinates wrap instead of overflowing the periodic translation.
    let e = evaluator(p);
    for x in [i64::MIN, i64::MAX] {
        let mut out = projected();
        assert_eq!(
            unsafe { deeptime_v3_project_block(e, x, NET_Z, &mut out) },
            ErrorCode::Ok
        );
        assert_eq!(out.canonical_bx, x.rem_euclid(65_536));
    }
    assert_eq!(deeptime_v3_evaluator_free(e), ErrorCode::Ok);

    let mut value = -1.;
    for dir in [[0., 0., 0.], [f64::NAN, 0., 1.], [f64::INFINITY, 0., 0.]] {
        let status =
            unsafe { deeptime_v3_query_field_by_id(p, 30, dir[0], dir[1], dir[2], &mut value) };
        assert_eq!(status, INVALID, "{dir:?}");
    }
    assert_eq!(
        unsafe { deeptime_v3_query_field_by_id(p, 30, 0., 0., 1., null_mut()) },
        INVALID
    );
    assert_eq!(value, -1.);

    let mut interior: DtInteriorSampleV3 = unsafe { std::mem::zeroed() };
    interior.struct_size = size_of::<DtInteriorSampleV3>() as u32;
    interior.layer = u32::MAX;
    for depth in [-1., f64::NAN, f64::INFINITY, 1e9] {
        let status = unsafe { deeptime_v3_query_interior(p, 0., 0., 1., depth, &mut interior) };
        assert_eq!(status, INVALID, "depth {depth}");
    }
    assert_eq!(interior.layer, u32::MAX, "rejected output was written");
    assert_eq!(
        unsafe { deeptime_v3_query_interior(p, 0., 0., 1., 5000., &mut interior) },
        ErrorCode::Ok
    );
    assert_eq!(interior.layer, DT_LAYER_CRUST);
    assert_eq!(deeptime_v3_planet_free(p), ErrorCode::Ok);
}

#[test]
fn last_error_sizes_truncates_and_is_thread_local() {
    assert_eq!(deeptime_v3_planet_free(null_mut()), INVALID);
    let message = last_error();
    assert!(!message.is_empty());
    let mut one = [0x55 as c_char; 1];
    assert_eq!(
        unsafe { deeptime_v3_last_error(one.as_mut_ptr(), 1) },
        message.len()
    );
    assert_eq!(one[0], 0, "a one-byte buffer receives only the terminator");
    // A non-null buffer with zero capacity is a sizing query and is not written.
    assert_eq!(
        unsafe { deeptime_v3_last_error(one.as_mut_ptr(), 0) },
        message.len()
    );
    let other = std::thread::spawn(|| unsafe { deeptime_v3_last_error(null_mut(), 0) });
    assert_eq!(other.join().unwrap(), 0);
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The two-age fixture has no precipitation plane, which the overlay engine requires.
fn wet_planet(dir: &Path) -> *mut DtPlanetV3 {
    let mut model = two_age_specimen(2).unwrap();
    let precip = model
        .field_catalog
        .get_by_name("climate.precip_m_s")
        .unwrap()
        .id;
    model.fields.insert(
        precip,
        DenseFieldPlane {
            field_id: precip,
            face_res: model.face_res,
            buffer: FieldBuffer::F32(vec![1e-8; model.cell_count()]),
        },
    );
    let path = dir.join("wet.dtplanet");
    ContainerStore::create(&path)
        .unwrap()
        .save_read_model(ContainerProfile::Planet, &model)
        .unwrap();
    let path = CString::new(path.into_os_string().into_string().unwrap()).unwrap();
    let mut p = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_planet_open(path.as_ptr(), DT_EPOCH_LATEST, &mut p) },
        ErrorCode::Ok
    );
    // The latest epoch of a planet container is its only epoch. Others are unpublished.
    let mut other = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_planet_open(path.as_ptr(), 7, &mut other) },
        INVALID
    );
    assert!(other.is_null());
    p
}

fn command(kind: u32) -> DtOverlayCommandV3 {
    DtOverlayCommandV3 {
        struct_size: size_of::<DtOverlayCommandV3>() as u32,
        kind,
        seq: 1,
        effective_day: 0,
        origin: c"test".as_ptr(),
        tracer: null(),
        dir_unit: [0., 0., 1.],
        mass_kg: 0.,
        radius_m: 0.,
        solar_multiplier: 0.,
        aerosol_mass_tg: 0.,
        decay_days: 0.,
        heat_w_m2: 0.,
    }
}

#[test]
fn overlay_engine_commands_snapshots_and_buffers_fail_explicitly() {
    let shm = Path::new("/dev/shm");
    let root = if shm.is_dir() {
        shm.to_owned()
    } else {
        std::env::temp_dir()
    };
    let tmp = TempDir(root.join(format!("deeptime-v3-errors-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();

    let missing = CString::new(
        tmp.0
            .join("missing")
            .into_os_string()
            .into_string()
            .unwrap(),
    )
    .unwrap();
    let mut p = null_mut();
    assert_ne!(
        unsafe { deeptime_v3_planet_open(missing.as_ptr(), DT_EPOCH_LATEST, &mut p) },
        ErrorCode::Ok
    );
    assert_eq!(
        unsafe { deeptime_v3_planet_open(null(), DT_EPOCH_LATEST, &mut p) },
        INVALID
    );
    assert!(p.is_null());

    let p = wet_planet(&tmp.0);
    let mut engine = null_mut();
    assert_ne!(
        unsafe { deeptime_v3_overlay_engine_create(p, 17, &mut engine) },
        ErrorCode::Ok
    );
    assert!(engine.is_null());
    assert_eq!(
        unsafe { deeptime_v3_overlay_engine_create(p, 16, &mut engine) },
        ErrorCode::Ok
    );

    // Invalid command structs and arguments.
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, null()) },
        INVALID
    );
    let mut c = command(DT_SOLAR_MULTIPLIER);
    c.struct_size -= 1;
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &c) },
        INVALID
    );
    let mut c = command(DT_SOLAR_MULTIPLIER);
    c.origin = null();
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &c) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &command(0)) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &command(99)) },
        INVALID
    );
    let mut release = command(DT_POINT_RELEASE);
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &release) },
        INVALID,
        "null tracer"
    );
    let bad_utf8: [c_char; 2] = [0xff_u8 as c_char, 0];
    release.tracer = bad_utf8.as_ptr();
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &release) },
        INVALID
    );
    release.tracer = c"volcanic_ash".as_ptr();
    release.mass_kg = 10.;
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &release) },
        ErrorCode::Ok
    );
    assert_eq!(deeptime_v3_overlay_step_days(engine, 1), ErrorCode::Ok);

    // Snapshots: NULL output, export sizing, short and NULL buffers, double release.
    assert_eq!(
        unsafe { deeptime_v3_overlay_acquire_snapshot(engine, null_mut()) },
        INVALID
    );
    let mut snap = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_overlay_acquire_snapshot(engine, &mut snap) },
        ErrorCode::Ok
    );
    let mut n = 0;
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, null_mut(), 0, null_mut()) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, null_mut(), 0, &mut n) },
        ErrorCode::Ok
    );
    assert!(n > 4);
    let mut buf = vec![0u8; n];
    let mut written = 0;
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, null_mut(), n, &mut written) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, buf.as_mut_ptr(), n - 1, &mut written) },
        INVALID
    );
    assert_eq!(written, n, "a short buffer still reports the required size");
    assert!(
        buf.iter().all(|&b| b == 0),
        "a short buffer receives no data"
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, buf.as_mut_ptr(), n, &mut written) },
        ErrorCode::Ok
    );
    assert_eq!(&buf[..4], b"DTCM");

    // A released snapshot cannot be queried or exported.
    let e = evaluator(p);
    let mut column: DtColumnSampleV3 = unsafe { std::mem::zeroed() };
    column.struct_size = size_of::<DtColumnSampleV3>() as u32;
    assert_eq!(
        unsafe { deeptime_v3_query_column(e, snap, NET_X, NET_Z, &mut column) },
        ErrorCode::Ok
    );
    assert_eq!(column.has_overlay, 1);
    assert_eq!(deeptime_v3_overlay_release_snapshot(snap), ErrorCode::Ok);
    assert_eq!(
        deeptime_v3_overlay_release_snapshot(snap),
        INVALID,
        "double release"
    );
    assert_eq!(
        unsafe { deeptime_v3_query_column(e, snap, NET_X, NET_Z, &mut column) },
        INVALID
    );
    assert_eq!(
        unsafe { deeptime_v3_overlay_export_cubemap(snap, null_mut(), 0, &mut n) },
        INVALID
    );

    // A freed engine rejects every operation.
    assert_eq!(deeptime_v3_overlay_engine_free(engine), ErrorCode::Ok);
    assert_eq!(deeptime_v3_overlay_step_days(engine, 1), INVALID);
    assert_eq!(
        unsafe { deeptime_v3_overlay_apply_command(engine, &command(DT_SOLAR_MULTIPLIER)) },
        INVALID
    );
    let mut stale = null_mut();
    assert_eq!(
        unsafe { deeptime_v3_overlay_acquire_snapshot(engine, &mut stale) },
        INVALID
    );
    assert!(stale.is_null());
    assert_eq!(
        deeptime_v3_overlay_engine_free(engine),
        INVALID,
        "double free"
    );

    assert_eq!(deeptime_v3_evaluator_free(e), ErrorCode::Ok);
    assert_eq!(deeptime_v3_planet_free(p), ErrorCode::Ok);
}
