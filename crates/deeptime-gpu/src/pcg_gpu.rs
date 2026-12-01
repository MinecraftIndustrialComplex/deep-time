// SPDX-License-Identifier: MPL-2.0
//! GPU Jacobi PCG driver with host f64 iterative refinement.
//!
//! Algorithm (one refinement step):
//! 1. Host: true residual `r = b - A x` in f64 (deterministic kernel matvec). Stop when
//!    `|r| / |b| <= rel_tol`.
//! 2. Host: scaled residual `r_hat = D^-1/2 r / sigma`, `sigma = |D^-1/2 r|`, uploaded to the
//!    device. Jacobi PCG on `A` equals CG on `A_hat = D^-1/2 A D^-1/2`, whose entries lie in
//!    `[-1, 1]`, so device values never approach the f32 exponent limits.
//! 3. Device: CG on `A_hat d = r_hat` in the selected precision; each dot product is a set of
//!    per-workgroup tree partials summed on the host in f64 in index order.
//! 4. Host: `x += sigma D^-1/2 d` in f64.
//!
//! Every failure is explicit (D-04): non-finite input, non-positive curvature, a non-finite
//! residual, exhausting `max_iters` or `max_refinements`, cancellation, and device errors.

use crate::backend::{GpuPrecisionMode, GpuSolverConfig, gpu_error};
use crate::device::{GpuConfig, GpuContext};
use crate::df64::Df64;
use crate::shaders;
use deeptime_kernel::solver::{SolveReport, SpdMatrix, dot, norm2};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::CancelToken;
use std::borrow::Cow;

/// Device half of one CG solve on the scaled operator. Implemented by the `wgpu` backend and,
/// under `cfg(test)` only, by the host reference emulator.
pub(crate) trait CgDevice {
    /// Sets `r = p = rhs`, `x = 0`.
    fn load_rhs(&mut self, rhs: &[f64]) -> DeepTimeResult<()>;
    /// With `Some(beta)`, first `p = r + beta p`. Then `q = A_hat p`; returns `p . q`.
    fn spmv_dot(&mut self, beta: Option<f64>) -> DeepTimeResult<f64>;
    /// `x += alpha p`, `r -= alpha q`; returns `r . r`.
    fn update_xr_dot(&mut self, alpha: f64) -> DeepTimeResult<f64>;
    /// Current device `x` widened to f64.
    fn read_x(&mut self) -> DeepTimeResult<Vec<f64>>;
}

/// Jacobi-scaled CSR operator ready for upload.
#[derive(Debug)]
pub(crate) struct ScaledSystem {
    pub n: usize,
    /// `D^-1/2`.
    pub scale: Vec<f64>,
    /// Packed `row_ptr (n + 1) | col_idx (nnz)`.
    pub idx: Vec<u32>,
    /// `A_hat` values in CSR order.
    pub vals: Vec<f64>,
}

impl ScaledSystem {
    pub fn new(a: &SpdMatrix) -> DeepTimeResult<Self> {
        let csr = a.csr();
        let n = csr.nrows;
        let total = n as u64 + 1 + csr.nnz() as u64;
        if total > u64::from(u32::MAX) {
            return Err(DeepTimeError::budget_exceeded(format!(
                "GPU solver indexes rows and columns with u32; {n} rows + {} nonzeros do not fit",
                csr.nnz()
            )));
        }
        let diag = csr.diagonal();
        if let Some(i) = diag.iter().position(|&d| !(d > 0.0 && d.is_finite())) {
            return Err(DeepTimeError::invalid_config(format!(
                "Jacobi preconditioner needs a positive diagonal; row {i} has {}",
                diag[i]
            )));
        }
        let scale: Vec<f64> = diag.iter().map(|d| 1.0 / d.sqrt()).collect();
        let mut idx = Vec::with_capacity(total as usize);
        idx.extend(csr.row_ptr.iter().map(|&k| k as u32));
        idx.extend_from_slice(&csr.col_idx);
        let mut vals = Vec::with_capacity(csr.nnz());
        for i in 0..n {
            let (cols, vs) = csr.row(i);
            for (c, v) in cols.iter().zip(vs) {
                vals.push(v * scale[i] * scale[*c as usize]);
            }
        }
        if let Some(k) = vals.iter().position(|v| !v.is_finite()) {
            return Err(DeepTimeError::invalid_config(format!(
                "Jacobi-scaled operator entry {k} is not finite"
            )));
        }
        Ok(Self {
            n,
            scale,
            idx,
            vals,
        })
    }
}

/// Validates inputs exactly like `LinearSolver::solve_with`. `Ok(None)` means `b == 0`.
pub(crate) fn check_inputs(
    config: &GpuSolverConfig,
    a: &SpdMatrix,
    b: &[f64],
    x0: Option<&[f64]>,
) -> DeepTimeResult<Option<(Vec<f64>, f64)>> {
    let n = a.dim();
    if b.len() != n {
        return Err(DeepTimeError::invalid_config(format!(
            "solve: rhs has {} entries for a {n}-dof operator",
            b.len()
        )));
    }
    if let Some(i) = b.iter().position(|v| !v.is_finite()) {
        return Err(DeepTimeError::numerical_divergence(
            config.solver.stage.clone(),
            0,
            format!("non-finite right-hand side at {i}"),
        ));
    }
    let x = match x0 {
        Some(g) if g.len() == n => {
            if let Some(i) = g.iter().position(|v| !v.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "solve: non-finite initial guess at {i}"
                )));
            }
            g.to_vec()
        }
        Some(g) => {
            return Err(DeepTimeError::invalid_config(format!(
                "solve: initial guess has {} entries for {n} dofs",
                g.len()
            )));
        }
        None => vec![0.0; n],
    };
    let bnorm = norm2(b);
    if bnorm == 0.0 {
        return Ok(None);
    }
    Ok(Some((x, bnorm)))
}

/// Refinement + CG driver shared by every [`CgDevice`].
#[allow(clippy::too_many_arguments)] // Mirrors the solve signature plus prepared state.
pub(crate) fn solve_refined<D: CgDevice>(
    config: &GpuSolverConfig,
    a: &SpdMatrix,
    scale: &[f64],
    dev: &mut D,
    b: &[f64],
    mut x: Vec<f64>,
    bnorm: f64,
    cancel: &CancelToken,
) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
    let stage = config.solver.stage.as_str();
    let fail = |detail: String| DeepTimeError::numerical_divergence(stage, 0, detail);
    let check_cancel = || cancel.check().map_err(|e| e.with_context(stage, 0));
    let tol = config.solver.rel_tol;
    let mode = config.precision.label();
    let floor = config.precision.inner_tol_floor();
    let n = a.dim();
    let mut r = vec![0.0; n];
    let mut iters = 0usize;
    let mut refinement = 0usize;
    loop {
        check_cancel()?;
        a.matvec(&x, &mut r);
        r.iter_mut().zip(b).for_each(|(ri, bi)| *ri = bi - *ri);
        let rel = norm2(&r) / bnorm;
        if !rel.is_finite() {
            return Err(fail(format!(
                "GPU PCG ({mode}) true residual is non-finite after {refinement} refinement \
                 steps and {iters} iterations"
            )));
        }
        if rel <= tol {
            return Ok((
                x,
                SolveReport {
                    iters,
                    rel_residual: rel,
                    converged: true,
                },
            ));
        }
        if refinement == config.max_refinements {
            return Err(fail(format!(
                "GPU PCG ({mode}) did not converge: true relative residual {rel:e} > {tol:e} \
                 after {refinement} refinement steps and {iters} iterations"
            )));
        }
        refinement += 1;

        let mut rhs: Vec<f64> = r.iter().zip(scale).map(|(ri, si)| ri * si).collect();
        let sigma = norm2(&rhs);
        if !(sigma > 0.0 && sigma.is_finite()) {
            return Err(fail(format!(
                "GPU PCG ({mode}) scaled residual norm {sigma:e} at refinement {refinement}"
            )));
        }
        rhs.iter_mut().for_each(|v| *v /= sigma);
        dev.load_rhs(&rhs)?;
        // Ask the device for the reduction this step needs (with a 10x margin for the scaled
        // vs unscaled norm mismatch), but never below its arithmetic floor.
        let inner_tol = (0.1 * tol / rel).max(floor);
        let target_rr = inner_tol * inner_tol;
        let mut rr = dot(&rhs, &rhs);
        let mut beta = None;
        loop {
            check_cancel()?;
            if iters >= config.solver.max_iters {
                return Err(fail(format!(
                    "GPU PCG ({mode}) did not converge: {iters} iterations, true relative \
                     residual {rel:e} > {tol:e} at refinement {refinement}"
                )));
            }
            iters += 1;
            let pq = dev.spmv_dot(beta)?;
            if !(pq > 0.0 && pq.is_finite()) {
                return Err(fail(format!(
                    "GPU PCG ({mode}) non-positive curvature p^T A p = {pq:e} at iteration \
                     {iters} (operator not SPD on this subspace)"
                )));
            }
            let alpha = rr / pq;
            let rr_new = dev.update_xr_dot(alpha)?;
            if !rr_new.is_finite() {
                return Err(fail(format!(
                    "GPU PCG ({mode}) residual became non-finite at iteration {iters}"
                )));
            }
            if rr_new <= target_rr {
                break;
            }
            beta = Some(rr_new / rr);
            rr = rr_new;
        }
        let d = dev.read_x()?;
        if let Some(i) = d.iter().position(|v| !v.is_finite()) {
            return Err(fail(format!(
                "GPU PCG ({mode}) correction is non-finite at dof {i} (refinement {refinement})"
            )));
        }
        for ((xi, di), si) in x.iter_mut().zip(&d).zip(scale) {
            *xi += sigma * si * di;
        }
    }
}

/// Converts one f64 into device bytes for a precision mode.
fn push_real(out: &mut Vec<u8>, mode: GpuPrecisionMode, v: f64) {
    match mode {
        GpuPrecisionMode::DoubleFloatEmulated => {
            let d = Df64::from_f64(v);
            out.extend_from_slice(&d.hi.to_le_bytes());
            out.extend_from_slice(&d.lo.to_le_bytes());
        }
        GpuPrecisionMode::F32Fast => out.extend_from_slice(&(v as f32).to_le_bytes()),
    }
}

fn encode_reals(mode: GpuPrecisionMode, vals: &[f64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * mode.bytes_per_real() as usize);
    for &v in vals {
        push_real(&mut out, mode, v);
    }
    out
}

fn decode_reals(mode: GpuPrecisionMode, bytes: &[u8]) -> Vec<f64> {
    let f = |c: &[u8]| f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    match mode {
        GpuPrecisionMode::DoubleFloatEmulated => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| f(&c[..4]) + f(&c[4..]))
            .collect(),
        GpuPrecisionMode::F32Fast => bytes.as_chunks::<4>().0.iter().map(|c| f(c)).collect(),
    }
}

/// Sums `(hi, lo)` partial pairs in index order in f64.
fn sum_partials(bytes: &[u8]) -> f64 {
    decode_reals(GpuPrecisionMode::DoubleFloatEmulated, bytes)
        .iter()
        .sum()
}

/// Compiled pipelines for one precision mode.
struct Pipelines {
    layout: wgpu::BindGroupLayout,
    spmv_dot: wgpu::ComputePipeline,
    update_xr_dot: wgpu::ComputePipeline,
    update_p: wgpu::ComputePipeline,
}

impl Pipelines {
    fn build(ctx: &GpuContext, mode: GpuPrecisionMode) -> DeepTimeResult<Self> {
        let source = shaders::pcg_module_source(mode);
        // Headless naga validation first: a broken shader is a config error, not a panic.
        shaders::validate_module(mode.label(), &source, &shaders::ENTRY_POINTS)?;
        let device = ctx.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(mode.label()),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
        });
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage(1, true),
            storage(2, true),
            storage(3, false),
            storage(4, false),
            storage(5, false),
            storage(6, false),
            storage(7, false),
        ];
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deeptime-gpu.pcg"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("deeptime-gpu.pcg"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let out = Self {
            spmv_dot: pipeline(shaders::ENTRY_SPMV_DOT),
            update_xr_dot: pipeline(shaders::ENTRY_UPDATE_XR_DOT),
            update_p: pipeline(shaders::ENTRY_UPDATE_P),
            layout,
        };
        ctx.check_errors("shader and pipeline creation")?;
        Ok(out)
    }
}

/// Explicit opt-in GPU sparse SPD solver (Tier 1/2 only, D-10).
pub struct GpuLinearSolver {
    pub config: GpuSolverConfig,
    ctx: GpuContext,
    pipelines: Pipelines,
}

impl std::fmt::Debug for GpuLinearSolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuLinearSolver")
            .field("config", &self.config)
            .field("adapter", &self.ctx.adapter_summary())
            .finish_non_exhaustive()
    }
}

impl GpuLinearSolver {
    /// Builds the pipelines on an acquired device. Rejects unsupported configurations.
    pub fn new(ctx: GpuContext, config: GpuSolverConfig) -> DeepTimeResult<Self> {
        config.validate()?;
        let pipelines = Pipelines::build(&ctx, config.precision)?;
        Ok(Self {
            config,
            ctx,
            pipelines,
        })
    }

    /// Requests a device and builds the solver; `ErrorCode::GpuDeviceError` when no suitable
    /// adapter exists (never a CPU substitute, D-04).
    pub fn request(gpu: &GpuConfig, config: GpuSolverConfig) -> DeepTimeResult<Self> {
        config.validate()?;
        Self::new(GpuContext::request(gpu)?, config)
    }

    pub fn context(&self) -> &GpuContext {
        &self.ctx
    }

    /// Solves `A x = b` on the GPU with `deeptime_kernel::solver::LinearSolver` semantics:
    /// the returned `SolveReport::rel_residual` is the true f64 `|b - A x| / |b|`, at most
    /// `rel_tol`, and every failure is an explicit error.
    pub fn solve(
        &self,
        a: &SpdMatrix,
        b: &[f64],
        x0: Option<&[f64]>,
        cancel: &CancelToken,
    ) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
        let stage = self.config.solver.stage.clone();
        let Some((x, bnorm)) = check_inputs(&self.config, a, b, x0)? else {
            return Ok((
                vec![0.0; a.dim()],
                SolveReport {
                    iters: 0,
                    rel_residual: 0.0,
                    converged: true,
                },
            ));
        };
        let system = ScaledSystem::new(a).map_err(|e| e.with_context(stage.clone(), 0))?;
        let mut dev = WgpuCg::upload(&self.ctx, &self.pipelines, self.config.precision, &system)
            .map_err(|e| e.with_context(stage.clone(), 0))?;
        solve_refined(
            &self.config,
            a,
            &system.scale,
            &mut dev,
            b,
            x,
            bnorm,
            cancel,
        )
    }
}

/// Size of the `Params` uniform in `pcg.wgsl`.
const PARAMS_BYTES: u64 = 32;

/// Device buffers for one solve.
struct WgpuCg<'a> {
    ctx: &'a GpuContext,
    pipelines: &'a Pipelines,
    mode: GpuPrecisionMode,
    n: usize,
    col_offset: u32,
    groups: (u32, u32),
    alpha: Df64,
    beta: Df64,
    params: wgpu::Buffer,
    x: wgpu::Buffer,
    r: wgpu::Buffer,
    p: wgpu::Buffer,
    partials: wgpu::Buffer,
    staging: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl<'a> WgpuCg<'a> {
    fn upload(
        ctx: &'a GpuContext,
        pipelines: &'a Pipelines,
        mode: GpuPrecisionMode,
        sys: &ScaledSystem,
    ) -> DeepTimeResult<Self> {
        use wgpu::util::DeviceExt;
        let n = sys.n;
        let limits = ctx.limits();
        let groups_total = (n as u64).div_ceil(u64::from(shaders::WORKGROUP_SIZE));
        let max_dim = u64::from(limits.max_compute_workgroups_per_dimension);
        let gx = groups_total.min(max_dim).max(1);
        let gy = groups_total.div_ceil(gx).max(1);
        if gy > max_dim {
            return Err(DeepTimeError::budget_exceeded(format!(
                "GPU solver: {n} rows need {groups_total} workgroups, beyond {max_dim}^2"
            )));
        }
        let bpr = mode.bytes_per_real();
        let vec_bytes = n as u64 * bpr;
        let partial_bytes = gx * gy * 8;
        let idx_bytes = sys.idx.len() as u64 * 4;
        let val_bytes = sys.vals.len() as u64 * bpr;
        let max_bind = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        for (what, bytes) in [
            ("CSR indices", idx_bytes),
            ("CSR values", val_bytes),
            ("vector", vec_bytes),
            ("reduction partials", partial_bytes),
        ] {
            if bytes > max_bind {
                return Err(DeepTimeError::budget_exceeded(format!(
                    "GPU solver {what} buffer needs {bytes} bytes, adapter {} allows {max_bind} \
                     per storage binding",
                    ctx.adapter_summary()
                )));
            }
        }
        let device = ctx.device();
        let storage = wgpu::BufferUsages::STORAGE;
        let rw = storage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let idx_bytes_vec: Vec<u8> = sys.idx.iter().flat_map(|v| v.to_le_bytes()).collect();
        let idx = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcg.idx"),
            contents: &idx_bytes_vec,
            usage: storage,
        });
        drop(idx_bytes_vec);
        let vals = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcg.vals"),
            contents: &encode_reals(mode, &sys.vals),
            usage: storage,
        });
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let params = buffer(
            "pcg.params",
            PARAMS_BYTES,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let x = buffer("pcg.x", vec_bytes, rw);
        let r = buffer("pcg.r", vec_bytes, rw);
        let p = buffer("pcg.p", vec_bytes, rw);
        let q = buffer("pcg.q", vec_bytes, rw);
        let partials = buffer("pcg.partials", partial_bytes, rw);
        let staging = buffer(
            "pcg.staging",
            vec_bytes.max(partial_bytes),
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcg"),
            layout: &pipelines.layout,
            entries: &[
                (0, &params),
                (1, &idx),
                (2, &vals),
                (3, &x),
                (4, &r),
                (5, &p),
                (6, &q),
                (7, &partials),
            ]
            .map(|(binding, buf)| wgpu::BindGroupEntry {
                binding,
                resource: buf.as_entire_binding(),
            }),
        });
        ctx.check_errors("buffer upload")?;
        Ok(Self {
            ctx,
            pipelines,
            mode,
            n,
            col_offset: (n + 1) as u32,
            groups: (gx as u32, gy as u32),
            alpha: Df64::ZERO,
            beta: Df64::ZERO,
            params,
            x,
            r,
            p,
            partials,
            staging,
            bind_group,
        })
    }

    fn write_params(&self) {
        let mut bytes = Vec::with_capacity(PARAMS_BYTES as usize);
        // `guard_mask = 0`: the df64 optimization barrier, opaque to the shader compiler.
        for v in [self.n as u32, self.col_offset, self.groups.0, 0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        for v in [self.alpha.hi, self.alpha.lo, self.beta.hi, self.beta.lo] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.ctx.queue().write_buffer(&self.params, 0, &bytes);
    }

    fn encoder(&self) -> wgpu::CommandEncoder {
        self.ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pcg") })
    }

    fn dispatch(&self, encoder: &mut wgpu::CommandEncoder, pipelines: &[&wgpu::ComputePipeline]) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pcg"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        for pipeline in pipelines {
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(self.groups.0, self.groups.1, 1);
        }
    }

    /// Copies `bytes` of `src` to the staging buffer, submits, waits, and returns them.
    fn submit_and_read(
        &self,
        mut encoder: wgpu::CommandEncoder,
        src: &wgpu::Buffer,
        bytes: u64,
        what: &str,
    ) -> DeepTimeResult<Vec<u8>> {
        encoder.copy_buffer_to_buffer(src, 0, &self.staging, 0, bytes);
        let index = self.ctx.queue().submit([encoder.finish()]);
        let slice = self.staging.slice(0..bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.ctx
            .device()
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| gpu_error(format!("wgpu poll failed during {what}: {e}")))?;
        let mapped = rx
            .recv()
            .map_err(|_| gpu_error(format!("wgpu map callback dropped during {what}")))?;
        mapped.map_err(|e| gpu_error(format!("wgpu buffer map failed during {what}: {e}")))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| gpu_error(format!("wgpu mapped range failed during {what}: {e}")))?
            .to_vec();
        self.staging.unmap();
        self.ctx.check_errors(what)?;
        Ok(data)
    }

    fn partial_bytes(&self) -> u64 {
        u64::from(self.groups.0) * u64::from(self.groups.1) * 8
    }
}

impl CgDevice for WgpuCg<'_> {
    fn load_rhs(&mut self, rhs: &[f64]) -> DeepTimeResult<()> {
        let bytes = encode_reals(self.mode, rhs);
        let queue = self.ctx.queue();
        queue.write_buffer(&self.r, 0, &bytes);
        queue.write_buffer(&self.p, 0, &bytes);
        let mut encoder = self.encoder();
        encoder.clear_buffer(&self.x, 0, None);
        queue.submit([encoder.finish()]);
        self.ctx.check_errors("rhs upload")
    }

    fn spmv_dot(&mut self, beta: Option<f64>) -> DeepTimeResult<f64> {
        let mut encoder = self.encoder();
        match beta {
            Some(beta) => {
                self.beta = Df64::from_f64(beta);
                self.write_params();
                let pl = self.pipelines;
                self.dispatch(&mut encoder, &[&pl.update_p, &pl.spmv_dot]);
            }
            None => {
                self.write_params();
                self.dispatch(&mut encoder, &[&self.pipelines.spmv_dot]);
            }
        }
        let bytes = self.submit_and_read(encoder, &self.partials, self.partial_bytes(), "spmv")?;
        Ok(sum_partials(&bytes))
    }

    fn update_xr_dot(&mut self, alpha: f64) -> DeepTimeResult<f64> {
        self.alpha = Df64::from_f64(alpha);
        self.write_params();
        let mut encoder = self.encoder();
        self.dispatch(&mut encoder, &[&self.pipelines.update_xr_dot]);
        let bytes =
            self.submit_and_read(encoder, &self.partials, self.partial_bytes(), "update")?;
        Ok(sum_partials(&bytes))
    }

    fn read_x(&mut self) -> DeepTimeResult<Vec<f64>> {
        let bytes = self.n as u64 * self.mode.bytes_per_real();
        let encoder = self.encoder();
        let data = self.submit_and_read(encoder, &self.x, bytes, "solution readback")?;
        Ok(decode_reals(self.mode, &data))
    }
}

#[cfg(test)]
pub(crate) mod test_access {
    //! Hooks for the parity tests: run single kernels on a real device.
    use super::*;

    pub struct Probe<'a>(WgpuCg<'a>);

    impl GpuLinearSolver {
        pub(crate) fn probe(&self, sys: &ScaledSystem) -> DeepTimeResult<Probe<'_>> {
            Ok(Probe(WgpuCg::upload(
                &self.ctx,
                &self.pipelines,
                self.config.precision,
                sys,
            )?))
        }
    }

    impl CgDevice for Probe<'_> {
        fn load_rhs(&mut self, rhs: &[f64]) -> DeepTimeResult<()> {
            self.0.load_rhs(rhs)
        }
        fn spmv_dot(&mut self, beta: Option<f64>) -> DeepTimeResult<f64> {
            self.0.spmv_dot(beta)
        }
        fn update_xr_dot(&mut self, alpha: f64) -> DeepTimeResult<f64> {
            self.0.update_xr_dot(alpha)
        }
        fn read_x(&mut self) -> DeepTimeResult<Vec<f64>> {
            self.0.read_x()
        }
    }
}
