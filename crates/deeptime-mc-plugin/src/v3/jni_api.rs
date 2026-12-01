// SPDX-License-Identifier: MPL-2.0
//! Static native methods of com.minecraftindustrialcomplex.deeptime.DeepTimeNative.
//! Registry handles, generations, chunk coordinates and palette generations are Java longs.
//! Failures return negative ErrorCode values. Creation returns a registry handle.
//! Registration returns the generation's timekeeper token. Fill and export return
//! byte counts. Direct buffers start at offset zero (pass a slice for a nonzero offset).
//! The caller owns the buffers exclusively for the duration of the call.
use super::{PinnedPalette, PlanetGenerationKey, encode_chunk_mnc1, host, mnc1::bridge_error};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode};
use jni::{
    Env, EnvUnowned, Outcome, jni_sig, jni_str,
    objects::{JByteBuffer, JClass, JFloatArray, JString},
};
use mic_native_bridge::RegistryTable;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn invalid(e: impl ToString) -> DeepTimeError {
    DeepTimeError::invalid_config(e.to_string())
}

/// Registry handles are positive `u64`s. A negative Java `long` is never a handle.
fn registry_id(id: i64) -> DeepTimeResult<u64> {
    id.try_into().map_err(invalid)
}

fn registry(id: i64) -> DeepTimeResult<std::sync::Arc<super::PlanetRegistry>> {
    host::get(registry_id(id)?)
}

/// Runs one JNI entry point. Panics never unwind into the JVM. Deep Time errors
/// return `-code`, a JNI failure (such as a pending Java exception) returns
/// `-INVALID_CONFIG`, and a panic returns `-EXECUTOR_FAILURE`.
fn guard<'a, T: From<i32>>(
    mut env: EnvUnowned<'a>,
    f: impl FnOnce(&mut Env<'a>) -> DeepTimeResult<T>,
) -> T {
    match catch_unwind(AssertUnwindSafe(|| {
        env.with_env_no_catch(|e| -> jni::errors::Result<_> { Ok(f(e)) })
            .into_outcome()
    })) {
        Ok(Outcome::Ok(Ok(value))) => value,
        Ok(Outcome::Ok(Err(error))) => T::from(-(error.code as i32)),
        Ok(Outcome::Err(_)) => T::from(-(ErrorCode::InvalidConfig as i32)),
        _ => T::from(-(ErrorCode::ExecutorFailure as i32)),
    }
}
fn key(
    env: &Env<'_>,
    save: &JString<'_>,
    dim: &JString<'_>,
    generation: i64,
) -> DeepTimeResult<PlanetGenerationKey> {
    Ok(PlanetGenerationKey::new(
        save.try_to_string(env).map_err(invalid)?,
        dim.try_to_string(env).map_err(invalid)?,
        generation.try_into().map_err(invalid)?,
    ))
}

fn decode(env: &Env<'_>, buf: &JByteBuffer<'_>, len: i32) -> DeepTimeResult<RegistryTable> {
    let len: usize = len.try_into().map_err(invalid)?;
    if len > env.get_direct_buffer_capacity(buf).map_err(invalid)? {
        return Err(invalid("input exceeds direct buffer capacity"));
    }
    let ptr = env.get_direct_buffer_address(buf).map_err(invalid)?;
    // The Java owner retains the direct buffer and promises no concurrent writes.
    RegistryTable::decode(unsafe { std::slice::from_raw_parts(ptr, len) }).map_err(bridge_error)
}

fn write(env: &mut Env<'_>, buf: &JByteBuffer<'_>, bytes: &[u8]) -> DeepTimeResult<i32> {
    let n = bytes.len().try_into().map_err(invalid)?;
    if env
        .call_method(buf, jni_str!("isReadOnly"), jni_sig!("()Z"), &[])
        .and_then(|r| r.z())
        .map_err(invalid)?
    {
        return Err(invalid("output direct buffer is read-only"));
    }
    if bytes.len() > env.get_direct_buffer_capacity(buf).map_err(invalid)? {
        return Err(DeepTimeError::budget_exceeded(
            "output direct buffer is too small",
        ));
    }
    let ptr = env.get_direct_buffer_address(buf).map_err(invalid)?;
    // The live JNI reference retains this writable direct buffer. It is disjoint
    // from the Rust frame allocation and the caller owns it until we return.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    }
    Ok(n)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeCreateRegistry(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    limit: i64,
) -> i64 {
    guard(env, |_| {
        host::create(limit.try_into().map_err(invalid)?)?
            .try_into()
            .map_err(invalid)
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeCloseRegistry(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
) -> i32 {
    guard(env, |_| {
        host::close(registry_id(id)?)?;
        Ok(0)
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeRegisterPlanet(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    config: JString<'_>,
) -> i64 {
    guard(env, |e| {
        host::register(
            registry_id(id)?,
            key(e, &save, &dim, generation)?,
            &config.try_to_string(e).map_err(invalid)?,
        )?
        .try_into()
        .map_err(invalid)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeAdvanceOverlay(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    timekeeper: i64,
    expected_day: i64,
    days: i32,
) -> i32 {
    guard(env, |e| {
        registry(id)?.advance(
            &key(e, &save, &dim, generation)?,
            Some((
                timekeeper.try_into().map_err(invalid)?,
                expected_day.try_into().map_err(invalid)?,
            )),
            days.try_into().map_err(invalid)?,
        )?;
        Ok(0)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeUnloadPlanet(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
) -> i32 {
    guard(env, |e| {
        registry(id)?.unload_planet(&key(e, &save, &dim, generation)?)?;
        Ok(0)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeSetRegistries(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    palette_generation: i64,
    blocks: JByteBuffer<'_>,
    blocks_len: i32,
    biomes: JByteBuffer<'_>,
    biomes_len: i32,
    bindings: JString<'_>,
) -> i32 {
    guard(env, |e| {
        let registry = registry(id)?;
        let k = key(e, &save, &dim, generation)?;
        let v = registry.acquire_view(&k)?;
        let config =
            serde_json::from_str(&bindings.try_to_string(e).map_err(invalid)?).map_err(invalid)?;
        let palette = PinnedPalette::from_registries(
            &v.model,
            palette_generation.try_into().map_err(invalid)?,
            &decode(e, &blocks, blocks_len)?,
            &decode(e, &biomes, biomes_len)?,
            &config,
        )?;
        registry.set_palette(&k, palette)?;
        Ok(0)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeFillChunkColumn(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    palette_generation: i64,
    cx: i64,
    cz: i64,
    out: JByteBuffer<'_>,
) -> i32 {
    guard(env, |e| {
        let v = registry(id)?.acquire_view(&key(e, &save, &dim, generation)?)?;
        let palette = v
            .palette
            .as_deref()
            .ok_or_else(|| invalid("no registered MNR1 palette"))?;
        if palette.palette_generation != u64::try_from(palette_generation).map_err(invalid)? {
            return Err(invalid("stale palette generation"));
        }
        write(e, &out, &encode_chunk_mnc1(&v, palette, cx, cz)?)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeQuerySurfaceBounds(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    face: i32,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    out: JFloatArray<'_>,
) -> i32 {
    guard(env, |e| {
        let v = registry(id)?.acquire_view(&key(e, &save, &dim, generation)?)?;
        let (lo, hi) =
            v.evaluator
                .query_surface_bounds(face.try_into().map_err(invalid)?, u0, u1, v0, v1)?;
        if out.len(e).map_err(invalid)? < 2 {
            return Err(invalid("bounds output needs two floats"));
        }
        out.set_region(e, 0, &[lo, hi]).map_err(invalid)?;
        Ok(0)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_minecraftindustrialcomplex_deeptime_DeepTimeNative_nativeExportOverlayCubemap(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    save: JString<'_>,
    dim: JString<'_>,
    generation: i64,
    out: JByteBuffer<'_>,
) -> i32 {
    guard(env, |e| {
        let v = registry(id)?.acquire_view(&key(e, &save, &dim, generation)?)?;
        write(e, &out, &deeptime_live::export_cubemap(&v.overlay)?)
    })
}
