// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_live::{
    LiveAction, LiveBaseline, LiveCommand, LiveDynamicsEngine, LiveGridSpec, LiveOverlaySnapshot,
    TracerSpec, export_cubemap,
};
use std::sync::{Mutex, MutexGuard};

/// Size-prefixed overlay command input. `origin` is required for every kind.
#[repr(C)]
pub struct DtOverlayCommandV3 {
    pub struct_size: u32,
    pub kind: u32,
    pub seq: u64,
    pub effective_day: u64,
    pub origin: *const c_char,
    pub tracer: *const c_char,
    pub dir_unit: [f64; 3],
    pub mass_kg: f64,
    pub radius_m: f64,
    pub solar_multiplier: f32,
    pub aerosol_mass_tg: f32,
    pub decay_days: f32,
    pub heat_w_m2: f32,
}

/// The engine and the snapshot it last published. Snapshot handles share `current`,
/// so stepping never mutates data that an acquired snapshot can observe.
struct Published {
    engine: LiveDynamicsEngine,
    current: Arc<LiveOverlaySnapshot>,
}
/// Opaque `DtOverlayEngineV3` handle target. The mutex serializes engine operations.
pub struct DtOverlayEngineV3(Mutex<Published>);
/// Opaque `DtOverlaySnapshotV3` handle target: an immutable published snapshot.
pub type DtOverlaySnapshotV3 = LiveOverlaySnapshot;
static ENGINES: Handles<DtOverlayEngineV3> = Handles::new();
static SNAPSHOTS: Handles<DtOverlaySnapshotV3> = Handles::new();

impl DtOverlayEngineV3 {
    fn lock(&self) -> DeepTimeResult<MutexGuard<'_, Published>> {
        self.0
            .lock()
            .map_err(|_| DeepTimeError::executor_failure("overlay engine poisoned"))
    }
}

pub(super) fn optional_snapshot(
    s: *const DtOverlaySnapshotV3,
) -> DeepTimeResult<Option<Arc<LiveOverlaySnapshot>>> {
    if s.is_null() {
        Ok(None)
    } else {
        SNAPSHOTS.get(s).map(Some)
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to writable handle storage.
pub unsafe extern "C" fn deeptime_v3_overlay_engine_create(
    p: *const DtPlanetV3,
    face_res: u32,
    out: *mut *mut DtOverlayEngineV3,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        let p = PLANETS.get(p)?;
        let baseline = LiveBaseline::from_read_model(&p.model, p.id, LiveGridSpec::new(face_res)?)?;
        let engine = LiveDynamicsEngine::new(
            baseline,
            vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()],
        )?;
        let current = Arc::new(engine.snapshot());
        let state = DtOverlayEngineV3(Mutex::new(Published { engine, current }));
        unsafe { out.write(ENGINES.insert(Arc::new(state))?) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_v3_overlay_engine_free(e: *mut DtOverlayEngineV3) -> DtStatus {
    boundary(|| ENGINES.remove(e))
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_v3_overlay_step_days(e: *mut DtOverlayEngineV3, days: u32) -> DtStatus {
    boundary(|| {
        let e = ENGINES.get(e)?;
        let mut state = e.lock()?;
        state.current = state.engine.step_days(days)?;
        Ok(())
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// command points to a size-prefixed input with valid strings for the selected action.
pub unsafe extern "C" fn deeptime_v3_overlay_apply_command(
    e: *mut DtOverlayEngineV3,
    command: *const DtOverlayCommandV3,
) -> DtStatus {
    boundary(|| {
        unsafe { sized(command)? };
        let c = unsafe { &*command };
        let origin = unsafe { string_arg(c.origin)? };
        let e = ENGINES.get(e)?;
        let mut state = e.lock()?;
        let action = match c.kind {
            DT_SOLAR_MULTIPLIER => LiveAction::SolarFluxMultiplier {
                factor: c.solar_multiplier,
            },
            DT_STRATOSPHERIC_AEROSOL => LiveAction::StratosphericAerosol {
                mass_tg: c.aerosol_mass_tg,
                tau_days: c.decay_days,
            },
            DT_POINT_RELEASE => {
                let tracer = unsafe { string_arg(c.tracer)? };
                if !state.engine.tracer_names().contains(&tracer) {
                    return Err(DeepTimeError::invalid_config(format!(
                        "unknown tracer '{tracer}'"
                    )));
                }
                LiveAction::PointRelease {
                    pos_unit: c.dir_unit,
                    tracer: tracer.into(),
                    mass_kg: c.mass_kg,
                }
            }
            DT_MAGMA_PULSE => LiveAction::MagmaThermalPulse {
                pos_unit: c.dir_unit,
                radius_m: c.radius_m,
                heat_w_m2: c.heat_w_m2,
                decay_days: c.decay_days,
            },
            _ => {
                return Err(DeepTimeError::invalid_config(
                    "unknown overlay command kind",
                ));
            }
        };
        state
            .engine
            .apply_command(LiveCommand::new(c.seq, c.effective_day, origin, action))
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// out points to writable handle storage. Release the returned lease exactly once.
pub unsafe extern "C" fn deeptime_v3_overlay_acquire_snapshot(
    e: *const DtOverlayEngineV3,
    out: *mut *mut DtOverlaySnapshotV3,
) -> DtStatus {
    boundary(|| {
        let out = output(out)?;
        let current = ENGINES.get(e)?.lock()?.current.clone();
        unsafe { out.write(SNAPSHOTS.insert(current)?) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn deeptime_v3_overlay_release_snapshot(s: *mut DtOverlaySnapshotV3) -> DtStatus {
    boundary(|| SNAPSHOTS.remove(s))
}

#[unsafe(no_mangle)]
/// # Safety
/// written points to a writable size_t. A non-null buf must hold cap writable bytes.
pub unsafe extern "C" fn deeptime_v3_overlay_export_cubemap(
    s: *const DtOverlaySnapshotV3,
    buf: *mut u8,
    cap: usize,
    written: *mut usize,
) -> DtStatus {
    boundary(|| {
        let out = output(written)?;
        let snapshot = SNAPSHOTS.get(s)?;
        let bytes = export_cubemap(&snapshot)?;
        unsafe { out.write(bytes.len()) };
        if buf.is_null() && cap == 0 {
            return Ok(());
        }
        if buf.is_null() || cap < bytes.len() {
            return Err(DeepTimeError::invalid_config("insufficient cubemap buffer"));
        }
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
        Ok(())
    })
}
