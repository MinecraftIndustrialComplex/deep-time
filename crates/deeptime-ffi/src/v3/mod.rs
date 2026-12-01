// SPDX-License-Identifier: MPL-2.0
//! Version 3 C interface. See include/deeptime_v3.h for the ownership and buffer contracts.

mod handles;
mod overlay;
mod query;
mod types;
pub use overlay::*;
pub use query::*;
pub use types::*;

use deeptime_format::v3::{ContainerProfile, ContainerStore, ProfileOrEpoch};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode, PlanetId, ReadModel};
use deeptime_synth::v3::two_age_specimen;
use handles::Handles;
use std::cell::RefCell;
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

pub const DEEPTIME_ABI_V3: u32 = 3;
pub type DtStatus = ErrorCode;
pub struct DtPlanetV3 {
    model: Arc<ReadModel>,
    id: PlanetId,
}
static PLANETS: Handles<DtPlanetV3> = Handles::new();

thread_local! { static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) }; }

fn boundary(f: impl FnOnce() -> DeepTimeResult<()>) -> DtStatus {
    let result = catch_unwind(AssertUnwindSafe(|| match f() {
        Ok(()) => ErrorCode::Ok,
        Err(err) => {
            let _ =
                LAST_ERROR.try_with(|msg| *msg.borrow_mut() = err.to_string().replace('\0', "\\0"));
            err.code
        }
    }));
    result.unwrap_or_else(|_| {
        let _ = LAST_ERROR.try_with(|msg| {
            if let Ok(mut msg) = msg.try_borrow_mut() {
                msg.clear();
                msg.push_str("panic in Deep Time v3 call");
            }
        });
        ErrorCode::ExecutorFailure
    })
}

fn output<T>(p: *mut T) -> DeepTimeResult<*mut T> {
    if p.is_null() || !p.is_aligned() {
        return Err(DeepTimeError::invalid_config(
            "null or misaligned output pointer",
        ));
    }
    Ok(p)
}

// Only used with repr(C) structs starting with u32. Inspect just the prefix until validated.
unsafe fn sized<T>(p: *const T) -> DeepTimeResult<()> {
    if p.is_null()
        || unsafe { p.cast::<u32>().read_unaligned() } as usize != size_of::<T>()
        || !p.is_aligned()
    {
        return Err(DeepTimeError::invalid_config(format!(
            "invalid pointer or struct_size for {}",
            std::any::type_name::<T>()
        )));
    }
    Ok(())
}

unsafe fn string_arg<'a>(p: *const c_char) -> DeepTimeResult<&'a str> {
    if p.is_null() {
        return Err(DeepTimeError::invalid_config("null string pointer"));
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| DeepTimeError::invalid_config("expected a UTF-8 string"))
}

#[unsafe(no_mangle)]
/// # Safety
/// A non-null buffer must hold cap writable bytes.
pub unsafe extern "C" fn deeptime_v3_last_error(buf: *mut c_char, cap: usize) -> usize {
    catch_unwind(|| {
        LAST_ERROR.with(|msg| {
            let msg = msg.borrow();
            if cap > 0 && !buf.is_null() {
                let n = msg.len().min(cap - 1);
                unsafe {
                    ptr::copy_nonoverlapping(msg.as_ptr(), buf.cast(), n);
                    buf.add(n).write(0);
                }
            }
            msg.len()
        })
    })
    .unwrap_or(0)
}

fn planet(model: ReadModel) -> DeepTimeResult<*mut DtPlanetV3> {
    let id = model.compute_planet_id();
    PLANETS.insert(Arc::new(DtPlanetV3 {
        model: Arc::new(model),
        id,
    }))
}

#[unsafe(no_mangle)]
/// # Safety
/// path is a terminated UTF-8 string. out points to writable handle storage.
pub unsafe extern "C" fn deeptime_v3_planet_open(
    path: *const c_char,
    epoch_or_latest: u64,
    out: *mut *mut DtPlanetV3,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        let path = Path::new(unsafe { string_arg(path)? });
        let store = ContainerStore::open(path)?;
        // The format API selects the latest epoch by profile. Read the manifest
        // discriminator so a directory name cannot cause a different selection.
        let manifest: serde_json::Value =
            serde_json::from_reader(std::fs::File::open(path.join("manifest.json"))?)?;
        let profile = match manifest["profile"].as_str() {
            Some("planet") => ContainerProfile::Planet,
            Some("run") => ContainerProfile::Run,
            _ => {
                return Err(DeepTimeError::invalid_config(
                    "expected a planet or run container profile",
                ));
            }
        };
        let selector = if epoch_or_latest == u64::MAX {
            ProfileOrEpoch::Profile(profile)
        } else {
            ProfileOrEpoch::Epoch(epoch_or_latest)
        };
        let model = store.load_read_model(selector)?;
        unsafe { out.write(planet(model)?) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to writable handle storage.
pub unsafe extern "C" fn deeptime_v3_planet_fixture_two_age(
    epoch: u64,
    out: *mut *mut DtPlanetV3,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        unsafe { out.write(planet(two_age_specimen(epoch)?)?) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// buf points to cap writable bytes.
pub unsafe extern "C" fn deeptime_v3_planet_id_hex(
    p: *const DtPlanetV3,
    buf: *mut c_char,
    cap: usize,
) -> DtStatus {
    boundary(|| {
        let p = PLANETS.get(p)?;
        if buf.is_null() || cap < 65 {
            return Err(DeepTimeError::invalid_config("planet ID needs 65 bytes"));
        }
        let hex = p.id.0.to_hex();
        unsafe {
            ptr::copy_nonoverlapping(hex.as_ptr(), buf.cast(), 64);
            buf.add(64).write(0);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_v3_planet_free(p: *mut DtPlanetV3) -> DtStatus {
    boundary(|| PLANETS.remove(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_sets_a_terminated_thread_diagnostic() {
        let status = boundary(|| panic!("test panic at the ABI boundary"));
        assert_eq!(status, ErrorCode::ExecutorFailure);
        let mut buf = [0i8; 3];
        let len = unsafe { deeptime_v3_last_error(buf.as_mut_ptr().cast(), buf.len()) };
        assert!(len > buf.len());
        assert_eq!(buf, [b'p' as i8, b'a' as i8, 0]);
    }
}
