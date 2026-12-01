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
use std::io::BufReader;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

pub const DEEPTIME_ABI_V3: u32 = 3;
/// `DtStatus` in C. `ErrorCode` is `repr(u32)` and its discriminants are the `DT_*` codes.
pub type DtStatus = ErrorCode;

/// Hex digits in a planet ID. `deeptime_v3_planet_id_hex` also writes a NUL terminator.
const PLANET_ID_HEX_LEN: usize = 64;

/// Opaque `DtPlanetV3` handle target. Evaluators and overlay engines clone the
/// model `Arc`, so they stay valid after the planet handle is freed.
pub struct DtPlanetV3 {
    model: Arc<ReadModel>,
    id: PlanetId,
}
static PLANETS: Handles<DtPlanetV3> = Handles::new();

thread_local! { static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) }; }

/// Runs one exported call. Every `extern "C"` entry point that can fail goes through
/// here so no panic unwinds into C. Errors and panics record a thread-local message
/// for `deeptime_v3_last_error`. Successful calls leave the previous message intact.
fn boundary(f: impl FnOnce() -> DeepTimeResult<()>) -> DtStatus {
    let result = catch_unwind(AssertUnwindSafe(|| match f() {
        Ok(()) => ErrorCode::Ok,
        Err(err) => {
            // Interior NULs would truncate the C string, so escape them.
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

/// Validates a plain caller-owned output pointer (no `struct_size` prefix).
fn output<T>(p: *mut T) -> DeepTimeResult<*mut T> {
    if p.is_null() || !p.is_aligned() {
        return Err(DeepTimeError::invalid_config(
            "null or misaligned output pointer",
        ));
    }
    Ok(p)
}

/// Validates a size-prefixed `repr(C)` input or output struct: non-null, aligned for
/// `T`, and with `struct_size == size_of::<T>()`.
///
/// # Safety
/// A non-null `p` must point to at least four readable bytes. Only the `u32` prefix is
/// read (unaligned) before the size is known, so a short struct is never read past.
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

/// Borrows a required NUL-terminated UTF-8 argument for the duration of one call.
///
/// # Safety
/// A non-null `p` must point to a NUL-terminated string that outlives the call.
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
    // This is the diagnostic path itself, so a panic here reports an empty message.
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

/// Reads the profile discriminator of an opened container. Only planet and run
/// containers hold a read model that `deeptime_v3_planet_open` accepts.
fn manifest_profile(root: &Path) -> DeepTimeResult<ContainerProfile> {
    let file = std::fs::File::open(root.join("manifest.json"))?;
    let mut manifest: serde_json::Value = serde_json::from_reader(BufReader::new(file))?;
    let profile: ContainerProfile = serde_json::from_value(manifest["profile"].take())?;
    match profile {
        ContainerProfile::Planet | ContainerProfile::Run => Ok(profile),
        other => Err(DeepTimeError::invalid_config(format!(
            "expected a planet or run container, found {other:?}"
        ))),
    }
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
        let selector = if epoch_or_latest == DT_EPOCH_LATEST {
            // The format API selects the latest epoch by naming the container's own
            // profile. Take it from the manifest, never from the directory name.
            ProfileOrEpoch::Profile(manifest_profile(path)?)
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
/// A non-null buf points to cap writable bytes.
pub unsafe extern "C" fn deeptime_v3_planet_id_hex(
    p: *const DtPlanetV3,
    buf: *mut c_char,
    cap: usize,
) -> DtStatus {
    boundary(|| {
        let p = PLANETS.get(p)?;
        if buf.is_null() || cap <= PLANET_ID_HEX_LEN {
            return Err(DeepTimeError::invalid_config(format!(
                "planet ID needs a {}-byte buffer",
                PLANET_ID_HEX_LEN + 1
            )));
        }
        let hex = p.id.0.to_hex();
        if hex.len() != PLANET_ID_HEX_LEN {
            return Err(DeepTimeError::executor_failure(
                "planet ID hex has the wrong length",
            ));
        }
        unsafe {
            ptr::copy_nonoverlapping(hex.as_ptr(), buf.cast(), PLANET_ID_HEX_LEN);
            buf.add(PLANET_ID_HEX_LEN).write(0);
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
