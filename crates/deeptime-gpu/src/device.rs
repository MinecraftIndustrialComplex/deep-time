// SPDX-License-Identifier: MPL-2.0
//! Explicit `wgpu` adapter and device acquisition.
//!
//! D-04: [`GpuContext::request`] either returns a working hardware (or explicitly requested
//! software) device or an explicit `ErrorCode::GpuDeviceError` listing every visible adapter.
//! It never hands back a CPU stand-in: a software rasterizer adapter is accepted only with
//! [`AdapterPreference::FallbackSoftware`].

use crate::backend::gpu_error;
use deeptime_model::DeepTimeResult;
use std::sync::{Arc, Mutex};

/// Which adapter to ask `wgpu` for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AdapterPreference {
    /// Discrete or otherwise fastest hardware adapter.
    #[default]
    HighPerformance,
    /// Integrated / power-saving hardware adapter.
    LowPower,
    /// The platform's software adapter (for example Mesa lavapipe or WARP). Only when
    /// explicitly requested; useful to exercise the GPU code path on GPU-less hosts.
    FallbackSoftware,
}

/// Device request configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuConfig {
    pub adapter: AdapterPreference,
}

/// Device errors raised asynchronously by `wgpu` (validation, out-of-memory, device loss).
type ErrorLog = Arc<Mutex<Vec<String>>>;

/// An acquired `wgpu` device and queue plus the adapter that backs them.
#[derive(Clone)]
pub struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    info: wgpu::AdapterInfo,
    errors: ErrorLog,
}

impl std::fmt::Debug for GpuContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuContext")
            .field("adapter", &self.adapter_summary())
            .finish_non_exhaustive()
    }
}

fn describe(info: &wgpu::AdapterInfo) -> String {
    format!(
        "'{}' ({:?}, {:?}, driver '{}' {})",
        info.name, info.backend, info.device_type, info.driver, info.driver_info
    )
}

impl GpuContext {
    /// Requests an adapter and device. Returns `ErrorCode::GpuDeviceError` with the visible
    /// adapter list when nothing suitable exists; never falls back to the CPU solver.
    pub fn request(config: &GpuConfig) -> DeepTimeResult<Self> {
        let backends = wgpu::Backends::PRIMARY;
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let pref = config.adapter;
        let options = wgpu::RequestAdapterOptions {
            power_preference: match pref {
                AdapterPreference::LowPower => wgpu::PowerPreference::LowPower,
                _ => wgpu::PowerPreference::HighPerformance,
            },
            force_fallback_adapter: pref == AdapterPreference::FallbackSoftware,
            compatible_surface: None,
            apply_limit_buckets: false,
        };
        let visible = || {
            let list: Vec<String> = pollster::block_on(instance.enumerate_adapters(backends))
                .iter()
                .map(|a| describe(&a.get_info()))
                .collect();
            if list.is_empty() {
                "none (no Vulkan/Metal/DX12 driver or loader found)".to_string()
            } else {
                list.join("; ")
            }
        };
        let adapter = pollster::block_on(instance.request_adapter(&options)).map_err(|e| {
            gpu_error(format!(
                "no wgpu adapter for {pref:?} on {backends:?}: {e}; visible adapters: {}. \
                 The CPU solver is never used as a silent fallback (D-04)",
                visible()
            ))
        })?;
        let info = adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu && pref != AdapterPreference::FallbackSoftware
        {
            return Err(gpu_error(format!(
                "wgpu offered only the software adapter {} for {pref:?}; request \
                 AdapterPreference::FallbackSoftware explicitly to use it (D-04). Visible \
                 adapters: {}",
                describe(&info),
                visible()
            )));
        }
        let downlevel = adapter.get_downlevel_capabilities();
        if !downlevel
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        {
            return Err(gpu_error(format!(
                "adapter {} does not support compute shaders",
                describe(&info)
            )));
        }
        // Ask for the adapter's full limits so N=512 operators fit in single storage bindings;
        // the solver checks every binding against these before uploading.
        let device_desc = wgpu::DeviceDescriptor {
            label: Some("deeptime-gpu"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&device_desc))
            .map_err(|e| gpu_error(format!("adapter {} refused a device: {e}", describe(&info))))?;
        let errors: ErrorLog = Arc::default();
        let sink = errors.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            if let Ok(mut log) = sink.lock() {
                log.push(e.to_string());
            }
        }));
        let sink = errors.clone();
        device.set_device_lost_callback(move |reason, msg| {
            if let Ok(mut log) = sink.lock() {
                log.push(format!("device lost ({reason:?}): {msg}"));
            }
        });
        Ok(Self {
            device,
            queue,
            info,
            errors,
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.info
    }

    /// Human-readable adapter identity for logs and reports.
    pub fn adapter_summary(&self) -> String {
        describe(&self.info)
    }

    pub fn limits(&self) -> wgpu::Limits {
        self.device.limits()
    }

    /// Returns the first asynchronous device error recorded since the last check.
    pub fn check_errors(&self, what: &str) -> DeepTimeResult<()> {
        let mut log = self
            .errors
            .lock()
            .map_err(|_| gpu_error("wgpu error log poisoned"))?;
        if log.is_empty() {
            return Ok(());
        }
        let all = std::mem::take(&mut *log);
        Err(gpu_error(format!(
            "wgpu device error during {what} on {}: {}",
            self.adapter_summary(),
            all.join(" | ")
        )))
    }
}
