// SPDX-License-Identifier: MPL-2.0
//! `v3 bench`: a timed vertical slice through kernel, runtime, live and synth with a per-stage
//! wall-clock / allocation / RSS ledger (M0b Gate #7).
//!
//! Per stage the ledger records:
//! * `wall_ns`: measured wall clock;
//! * `alloc_total_bytes` / `alloc_peak_bytes`: measured by the counting global allocator
//!   (cumulative bytes requested, and the stage's own live high-water mark above its start);
//! * `retained_est_bytes`: an estimate of the bytes the stage's result owns, from element
//!   counts times element sizes (an estimate, named as one);
//! * `rss_kb` / `hwm_kb`: `VmRSS` / `VmHWM` from `/proc/self/status` after the stage.
//!
//! The kernel and runtime stages run at `--face-res`. The live stages run at the engine's
//! default `N_d` (32) from its idealized Earth-like baseline: the `face_res = 16` fixture is too
//! coarse to restrict onto an `N_d = 32` grid, and `N_d = 32` is what yields the ~30.8 KB Orbis
//! cubemap. The synth stages use the fixed `face_res = 16` two-age fixture.
//!
//! `--compute gpu` (M7) additionally solves a shifted SPD scalar Laplacian and a viscous-sheet
//! system at `--face-res` on a real `wgpu` adapter through `deeptime_gpu::GpuLinearSolver`,
//! each next to a CPU Jacobi PCG solve of the same system for parity. It needs a build with
//! `--features gpu` (Tier 1/2 only, never in `deeptime-mc-plugin`, D-10). A build without the
//! feature, a missing adapter, or any device error is an explicit exit-2 error; the CPU solver is
//! never substituted silently (D-04). `--gpu-adapter software` explicitly selects the platform
//! software adapter (for example lavapipe) on GPU-less hosts.

use super::alloc;
use super::args::Args;
use super::{CliError, CliResult, Output};
use deeptime_kernel::column::FlexureSolver;
use deeptime_kernel::mesh::{CubedSphere, KERNEL_FACE_RES, dot3};
use deeptime_kernel::solver::{
    DEFAULT_BENDING_STAB_CS, SpdMatrix, advect_diffuse_step, assemble_bending_operator,
    assemble_scalar_laplacian, assemble_viscous_sheet, cell_net_outflow,
    edge_fluxes_from_streamfunction,
};
use deeptime_live::{
    DecodedCubemap, LiveBaseline, LiveDynamicsEngine, LiveGridSpec, TracerSpec, export_cubemap,
};
use deeptime_model::{ProjectionKind, ReadModel, StableId, StrataStack, VerticalBudget};
use deeptime_runtime::{AnchoredStore, CarrierStore, advect_carriers_and_anchored};
use deeptime_synth::v3::{CompiledChunk, SectionContent, VoxelMaterial, two_age_specimen};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::mem::size_of;
use std::sync::Arc;
use std::time::Instant;

const R_EARTH_M: f64 = 6_371_000.0;
const MYR_S: f64 = 3.155_76e13;

/// Requested adapter class for `--compute gpu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GpuAdapter {
    HighPerformance,
    LowPower,
    Software,
}

impl GpuAdapter {
    fn parse(raw: &str) -> CliResult<Self> {
        match raw {
            "high-performance" => Ok(Self::HighPerformance),
            "low-power" => Ok(Self::LowPower),
            "software" => Ok(Self::Software),
            other => Err(CliError::new(format!(
                "unknown --gpu-adapter '{other}' (expected high-performance, low-power or software)"
            ))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::HighPerformance => "high-performance",
            Self::LowPower => "low-power",
            Self::Software => "software",
        }
    }
}

/// Compute backend of the benchmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Compute {
    Cpu,
    Gpu(GpuAdapter),
}

impl Compute {
    fn parse(compute: Option<&str>, adapter: Option<&str>) -> CliResult<Self> {
        match (compute.unwrap_or("cpu"), adapter) {
            ("cpu", None) => Ok(Self::Cpu),
            ("cpu", Some(_)) => Err(CliError::new("--gpu-adapter applies only to --compute gpu")),
            ("gpu", a) => Ok(Self::Gpu(
                a.map(GpuAdapter::parse)
                    .transpose()?
                    .unwrap_or(GpuAdapter::HighPerformance),
            )),
            (other, _) => Err(CliError::new(format!(
                "unknown --compute '{other}' (expected cpu or gpu)"
            ))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu(_) => "gpu",
        }
    }
}

/// The explicit error for `--compute gpu` on a build without the `gpu` feature (D-04).
#[cfg(not(feature = "gpu"))]
fn gpu_feature_missing(adapter: GpuAdapter) -> CliError {
    CliError::with_details(
        "--compute gpu requires deeptime-cli built with `--features gpu`; this build has no GPU \
         backend and never falls back to the CPU solver silently (D-04)",
        json!({
            "compute": "gpu",
            "gpu_adapter": adapter.label(),
            "required_feature": "gpu",
            "gpu_feature_enabled": false,
        }),
    )
}

pub fn run(raw: &[String]) -> CliResult<Output> {
    let a = Args::parse(
        raw,
        &["--face-res", "--compute", "--gpu-adapter"],
        &["--json"],
    )?;
    let face_res: u32 = a.parse_opt("--face-res")?.unwrap_or(16);
    if !KERNEL_FACE_RES.contains(&face_res) {
        return Err(CliError::new(format!(
            "--face-res {face_res} is not a kernel resolution (expected one of {KERNEL_FACE_RES:?})"
        )));
    }
    let compute = Compute::parse(a.get("--compute"), a.get("--gpu-adapter"))?;
    // Fail before any work when the GPU backend is not compiled in.
    #[cfg(not(feature = "gpu"))]
    if let Compute::Gpu(adapter) = compute {
        return Err(gpu_feature_missing(adapter));
    }
    let report = measure(face_res, compute)?;
    if a.flag("--json") {
        Ok(Output::Json(report.to_json()))
    } else {
        Ok(Output::Text(report.to_table()))
    }
}

/// Runs the vertical-slice benchmark at `face_res` and returns its JSON report.
pub(super) fn measure_json(face_res: u32) -> CliResult<Value> {
    if !KERNEL_FACE_RES.contains(&face_res) {
        return Err(CliError::new(format!(
            "face_res {face_res} is not a kernel resolution (expected one of {KERNEL_FACE_RES:?})"
        )));
    }
    Ok(measure(face_res, Compute::Cpu)?.to_json())
}

struct Rss {
    rss_kb: u64,
    hwm_kb: u64,
}

/// `VmRSS` and `VmHWM` of this process. `Ok(None)` only off Linux, where the report says so
/// explicitly. On Linux a missing or unparsable entry is an error.
fn read_rss() -> CliResult<Option<Rss>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kb = |key: &str| -> CliResult<u64> {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key)?.trim().strip_suffix("kB"))
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| CliError::new(format!("no usable {key} in /proc/self/status")))
    };
    Ok(Some(Rss {
        rss_kb: kb("VmRSS:")?,
        hwm_kb: kb("VmHWM:")?,
    }))
}

struct StageRecord {
    stage: &'static str,
    krate: &'static str,
    wall_ns: u64,
    alloc_total_bytes: u64,
    alloc_peak_bytes: u64,
    retained_est_bytes: u64,
    rss: Option<Rss>,
    detail: Value,
}

struct Report {
    face_res: u32,
    compute: Compute,
    /// Adapter and backend of a `--compute gpu` run.
    gpu: Option<Value>,
    cells: usize,
    stages: Vec<StageRecord>,
    end_rss: Option<Rss>,
    total_ns: u64,
}

/// What a stage hands back besides its value.
struct Done<T> {
    value: T,
    retained_est_bytes: u64,
    detail: Value,
}

fn timed<T>(
    stages: &mut Vec<StageRecord>,
    krate: &'static str,
    stage: &'static str,
    f: impl FnOnce() -> CliResult<Done<T>>,
) -> CliResult<T> {
    alloc::reset_peak();
    let before = alloc::snapshot();
    let t0 = Instant::now();
    let done = f()?;
    let wall = t0.elapsed();
    let after = alloc::snapshot();
    stages.push(StageRecord {
        stage,
        krate,
        wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
        alloc_total_bytes: after.total_bytes - before.total_bytes,
        alloc_peak_bytes: after.peak_bytes.saturating_sub(before.live_bytes),
        retained_est_bytes: done.retained_est_bytes,
        rss: read_rss()?,
        detail: done.detail,
    });
    Ok(done.value)
}

fn vec_bytes<T>(v: &[T]) -> u64 {
    size_of_val(v) as u64
}

fn mesh_bytes(m: &CubedSphere) -> u64 {
    vec_bytes(&m.pos)
        + vec_bytes(&m.east)
        + vec_bytes(&m.north)
        + vec_bytes(&m.area_m2)
        + vec_bytes(&m.vertices)
        + vec_bytes(&m.cell_vertices)
        + vec_bytes(&m.dual)
        + vec_bytes(&m.stencil)
        + vec_bytes(&m.stencil_len)
        + vec_bytes(&m.edges)
        + vec_bytes(&m.cell_edges)
        + vec_bytes(&m.cell_edge_sign)
}

fn spd_bytes(a: &SpdMatrix) -> u64 {
    let c = a.csr();
    vec_bytes(&c.row_ptr) + vec_bytes(&c.col_idx) + vec_bytes(&c.vals)
}

fn uniform(n: usize, v: f64) -> Vec<f64> {
    vec![v; n]
}

fn measure(face_res: u32, compute: Compute) -> CliResult<Report> {
    let started = Instant::now();
    let mut st: Vec<StageRecord> = Vec::new();

    // ---- deeptime-kernel -------------------------------------------------------------------
    let mesh = timed(&mut st, "deeptime-kernel", "kernel.mesh_build", || {
        let m = CubedSphere::new(face_res, R_EARTH_M)?;
        Ok(Done {
            retained_est_bytes: mesh_bytes(&m),
            detail: json!({ "cells": m.cell_count(), "edges": m.edges.len(), "vertices": m.vertices.len() }),
            value: m,
        })
    })?;
    let n = mesh.cell_count();

    timed(&mut st, "deeptime-kernel", "kernel.spd_laplacian", || {
        let a = assemble_scalar_laplacian(&mesh, &uniform(n, 1.0))?;
        Ok(Done {
            retained_est_bytes: spd_bytes(&a),
            detail: json!({ "dim": a.dim(), "nnz": a.csr().nnz(), "symmetry_defect": a.symmetry_defect() }),
            value: (),
        })
    })?;
    timed(
        &mut st,
        "deeptime-kernel",
        "kernel.spd_viscous_sheet",
        || {
            let a = assemble_viscous_sheet(
                &mesh,
                &uniform(n, 1e24),
                &uniform(n, 1e10),
                &uniform(n, 0.0),
            )?;
            Ok(Done {
                retained_est_bytes: spd_bytes(&a),
                detail: json!({ "dim": a.dim(), "nnz": a.csr().nnz(), "symmetry_defect": a.symmetry_defect() }),
                value: (),
            })
        },
    )?;
    // Flexural rigidity of ~25 km of elastic plate and the Winkler restoring stiffness
    // (rho_mantle - rho_infill) g for water infill.
    let rigidity = uniform(n, 1e24);
    let restoring = uniform(n, (3_300.0 - 1_030.0) * 9.81);
    timed(&mut st, "deeptime-kernel", "kernel.spd_bending", || {
        let a = assemble_bending_operator(&mesh, &rigidity, &restoring, DEFAULT_BENDING_STAB_CS)?;
        Ok(Done {
            retained_est_bytes: spd_bytes(&a),
            detail: json!({ "dim": a.dim(), "nnz": a.csr().nnz(), "symmetry_defect": a.symmetry_defect() }),
            value: (),
        })
    })?;
    timed(
        &mut st,
        "deeptime-kernel",
        "kernel.flexure_deflection_solve",
        || {
            // A 100 kPa Gaussian load centred on +Z (about 3.4 m of rock).
            let load: Vec<f64> = mesh
                .pos
                .iter()
                .map(|p| 1e5 * (-40.0 * (1.0 - dot3(*p, [0.0, 0.0, 1.0]))).exp())
                .collect();
            let (w, report) =
                FlexureSolver::new().solve_with_report(&mesh, &rigidity, &restoring, &load)?;
            if !report.converged {
                return Err(CliError::new(format!(
                    "flexure solve did not converge: {} iterations, residual {:e}",
                    report.iters, report.rel_residual
                )));
            }
            let max_w = w.iter().fold(0.0f64, |m, x| m.max(x.abs()));
            Ok(Done {
                retained_est_bytes: vec_bytes(&w),
                detail: json!({
                    "iters": report.iters,
                    "rel_residual": report.rel_residual,
                    "converged": report.converged,
                    "max_abs_deflection_m": max_w,
                }),
                value: (),
            })
        },
    )?;
    timed(
        &mut st,
        "deeptime-kernel",
        "kernel.engine2_transport",
        || {
            const STEPS: usize = 50;
            let r2 = mesh.radius_m() * mesh.radius_m();
            let axis = [0.0, 1.0, 0.0];
            let psi: Vec<f64> = mesh
                .vertices
                .iter()
                .map(|v| -1e-9 * r2 * dot3(axis, *v))
                .collect();
            let q = edge_fluxes_from_streamfunction(&mesh, &psi)?;
            let net = cell_net_outflow(&mesh, &q)?;
            let mut closure = 0.0f64;
            for (edges, out) in mesh.cell_edges.iter().zip(&net) {
                let scale: f64 = edges.iter().map(|&e| q[e as usize].abs()).sum();
                if scale > 0.0 {
                    closure = closure.max(out.abs() / scale);
                }
            }
            let kappa = uniform(n, 2e3);
            let corner = [1.0, 1.0, 1.0].map(|x: f64| x / 3f64.sqrt());
            let mut amount: Vec<f64> = (0..n)
                .map(|c| {
                    mesh.area_m2[c]
                        * (1.0 + 10.0 * (20.0 * (dot3(mesh.pos[c], corner) - 1.0)).exp())
                })
                .collect();
            let total0: f64 = amount.iter().sum();
            let probe = advect_diffuse_step(&mesh, &mut amount.clone(), &q, &kappa, 1.0)?;
            let dt = 0.5 / probe.max_courant;
            for _ in 0..STEPS {
                advect_diffuse_step(&mesh, &mut amount, &q, &kappa, dt)?;
            }
            let drift = (amount.iter().sum::<f64>() - total0).abs() / total0;
            Ok(Done {
                retained_est_bytes: vec_bytes(&q) + vec_bytes(&amount) + vec_bytes(&psi),
                detail: json!({
                    "steps": STEPS,
                    "dt_s": dt,
                    "max_flux_closure_rel": closure,
                    "mass_drift_rel": drift,
                }),
                value: (),
            })
        },
    )?;

    // ---- deeptime-runtime ------------------------------------------------------------------
    timed(
        &mut st,
        "deeptime-runtime",
        "runtime.carrier_advection",
        || {
            const STEPS: usize = 10;
            let mut carriers = CarrierStore {
                stable_id: (0..n as u64)
                    .map(|i| StableId::derive_u64("bench:carrier", 0, 0, i))
                    .collect(),
                pos_unit: mesh.pos.clone(),
                tangent_east: mesh.east.clone(),
                area_m2: mesh.area_m2.clone(),
                vol_felsic_m3: mesh.area_m2.iter().map(|a| a * 20e3).collect(),
                vol_mafic_m3: mesh.area_m2.iter().map(|a| a * 7e3).collect(),
                vol_sed_m3: mesh.area_m2.iter().map(|a| a * 1e3).collect(),
                strata: vec![StrataStack::default(); n],
                ..CarrierStore::default()
            };
            let mut anchored = AnchoredStore::default();
            let volume0 = carriers.rock_volume();
            // Rigid rotation at ~5 cm/yr (a constant Euler vector, m/s) for 1 Myr per step.
            let speed = 0.05 / (365.25 * 86_400.0);
            let euler = [0.3, 0.2, 1.0].map(|x: f64| x / 1.0770329614269007 * speed);
            let none = BTreeSet::new();
            for step in 0..STEPS {
                advect_carriers_and_anchored(
                    &mut carriers,
                    &mut anchored,
                    R_EARTH_M,
                    MYR_S,
                    (step as f64 + 1.0) * MYR_S,
                    &none,
                    |_| Ok(euler),
                )?;
            }
            let volume_drift = (carriers.rock_volume() - volume0).abs() / volume0;
            let per_carrier = size_of::<StableId>() + 2 * 24 + 4 * 8 + size_of::<StrataStack>();
            Ok(Done {
                retained_est_bytes: (n * per_carrier) as u64,
                detail: json!({
                    "carriers": n,
                    "steps": STEPS,
                    "dt_s": MYR_S,
                    "rock_volume_drift_rel": volume_drift,
                }),
                value: (),
            })
        },
    )?;

    // ---- deeptime-live ---------------------------------------------------------------------
    let fixture = Arc::new(timed(
        &mut st,
        "deeptime-synth",
        "synth.fixture_build",
        || {
            let m = two_age_specimen(1)?;
            Ok(Done {
                retained_est_bytes: model_bytes(&m),
                detail: json!({ "fixture": "two-age", "epoch": 1, "face_res": m.face_res }),
                value: m,
            })
        },
    )?);
    let planet_id = timed(&mut st, "deeptime-model", "model.compute_planet_id", || {
        let id = fixture.compute_planet_id();
        Ok(Done {
            retained_est_bytes: 32,
            detail: json!({ "planet_id": id.0.to_hex() }),
            value: id,
        })
    })?;
    let grid = LiveGridSpec::default();
    let baseline = timed(&mut st, "deeptime-live", "live.baseline_idealized", || {
        let b = LiveBaseline::idealized_earthlike(grid, planet_id)?;
        Ok(Done {
            retained_est_bytes: (grid.cell_count() * 4 * 3) as u64,
            detail: json!({ "n_d": grid.n_d(), "cells": grid.cell_count() }),
            value: b,
        })
    })?;
    let mut engine = timed(&mut st, "deeptime-live", "live.engine_new", || {
        let e = LiveDynamicsEngine::new(
            baseline,
            vec![TracerSpec::fallout_cs137(), TracerSpec::volcanic_ash()],
        )?;
        Ok(Done {
            retained_est_bytes: e.snapshot().approx_bytes() as u64,
            detail: json!({ "tracers": e.tracer_names().len() }),
            value: e,
        })
    })?;
    let snapshot = timed(&mut st, "deeptime-live", "live.step_1_day", || {
        let s = engine.step_days(1)?;
        Ok(Done {
            retained_est_bytes: s.approx_bytes() as u64,
            detail: json!({
                "elapsed_days": s.elapsed_days,
                "overlay_epoch": s.overlay_epoch,
                "snapshot_approx_bytes": s.approx_bytes(),
            }),
            value: s,
        })
    })?;
    timed(
        &mut st,
        "deeptime-live",
        "live.orbis_cubemap_export",
        || {
            let blob = export_cubemap(&snapshot)?;
            let decoded = DecodedCubemap::decode(&blob)?;
            Ok(Done {
                retained_est_bytes: blob.len() as u64,
                detail: json!({
                    "cubemap_bytes": blob.len(),
                    "decoded_ok": true,
                    "n_d": decoded.header.n_d,
                }),
                value: (),
            })
        },
    )?;

    // ---- deeptime-synth --------------------------------------------------------------------
    for scale in [
        SynthScale {
            tag: "64k",
            circ: 65_536,
            sections: 80,
            vertical: VerticalBudget::tall_80(),
            stages: [
                "synth.64k.evaluator_new",
                "synth.64k.compile_chunk_sections",
                "synth.64k.query_surface_bounds",
            ],
        },
        SynthScale {
            tag: "2m",
            circ: 2_097_152,
            sections: 191,
            vertical: VerticalBudget::orbis_radial_191(),
            stages: [
                "synth.2m.evaluator_new",
                "synth.2m.compile_chunk_sections",
                "synth.2m.query_surface_bounds",
            ],
        },
    ] {
        synth_scale(&mut st, &fixture, &scale)?;
    }

    let gpu = match compute {
        Compute::Cpu => None,
        Compute::Gpu(adapter) => Some(gpu_stages(&mut st, &mesh, adapter)?),
    };

    Ok(Report {
        face_res,
        compute,
        gpu,
        cells: n,
        stages: st,
        end_rss: read_rss()?,
        total_ns: u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
    })
}

struct SynthScale {
    tag: &'static str,
    circ: i64,
    sections: u32,
    vertical: VerticalBudget,
    stages: [&'static str; 3],
}

fn synth_scale(
    st: &mut Vec<StageRecord>,
    fixture: &Arc<ReadModel>,
    scale: &SynthScale,
) -> CliResult<()> {
    use deeptime_model::Realization;
    use deeptime_synth::v3::{MaterialEvaluator, WorldProjection};
    let ev = timed(st, "deeptime-synth", scale.stages[0], || {
        let mut realization = Realization::orbis_mega(scale.circ);
        realization.projection = ProjectionKind::CubeCrossNet;
        realization.vertical = scale.vertical;
        let projection = WorldProjection::new(realization, fixture.body_params.radius_m)?;
        let ev = MaterialEvaluator::new(fixture.clone(), projection)?;
        Ok(Done {
            retained_est_bytes: 0,
            detail: json!({ "scale": scale.tag, "circumference_units": scale.circ, "sections": scale.sections }),
            value: ev,
        })
    })?;
    // The ore-site chunk: the centre of the +Z tile.
    let s = scale.circ / 4;
    let (bx, bz) = (s / 2, s + s / 2);
    let (cx, cz) = (bx.div_euclid(16), bz.div_euclid(16));
    timed(st, "deeptime-synth", scale.stages[1], || {
        let chunk = ev.compile_chunk_sections(cx, cz, None)?;
        if chunk.sections.len() != scale.sections as usize {
            return Err(CliError::new(format!(
                "compiled {} sections, expected {}",
                chunk.sections.len(),
                scale.sections
            )));
        }
        let (empty, single, mixed) = section_mix(&chunk);
        let retained = (mixed * 4096 * size_of::<VoxelMaterial>()
            + single * size_of::<VoxelMaterial>()
            + chunk.sections.len() * size_of::<deeptime_synth::v3::CompiledSection>())
            as u64;
        Ok(Done {
            retained_est_bytes: retained,
            detail: json!({
                "cx": cx, "cz": cz, "sections": chunk.sections.len(),
                "empty": empty, "single_value": single, "mixed": mixed,
            }),
            value: (),
        })
    })?;
    timed(st, "deeptime-synth", scale.stages[2], || {
        // The central quarter of net face 0: about 6.5k stencil evaluations.
        let (lo, hi) = ev.query_surface_bounds(0, 0.25, 0.75, 0.25, 0.75)?;
        if !(lo.is_finite() && hi.is_finite() && lo <= hi) {
            return Err(CliError::new(format!(
                "surface bounds ({lo}, {hi}) are invalid"
            )));
        }
        Ok(Done {
            retained_est_bytes: 0,
            detail: json!({ "face": 0, "min_y": lo, "max_y": hi }),
            value: (),
        })
    })?;
    Ok(())
}

fn section_mix(chunk: &CompiledChunk) -> (usize, usize, usize) {
    let mut counts = (0, 0, 0);
    for s in &chunk.sections {
        match s.content {
            SectionContent::EmptyAir => counts.0 += 1,
            SectionContent::SingleValue(_) => counts.1 += 1,
            SectionContent::Mixed(_) => counts.2 += 1,
        }
    }
    counts
}

/// Plane bytes (exact) plus per-cell table bytes of a read model.
fn model_bytes(m: &ReadModel) -> u64 {
    use deeptime_model::FieldBuffer;
    let planes: usize = m
        .fields
        .values()
        .map(|p| match &p.buffer {
            FieldBuffer::F32(v) => v.len() * 4,
            FieldBuffer::F64(v) => v.len() * 8,
            FieldBuffer::U16(v) => v.len() * 2,
            FieldBuffer::U32(v) => v.len() * 4,
        })
        .sum();
    let strata: usize = m
        .strata
        .iter()
        .map(|s| size_of::<StrataStack>() + s.units.len() * size_of::<deeptime_model::StrataUnit>())
        .sum();
    (planes + strata + m.interior.len() * size_of::<deeptime_model::InteriorProfile>()) as u64
}

impl Report {
    fn to_json(&self) -> Value {
        let rss_json = |r: &Option<Rss>| match r {
            Some(r) => json!({ "rss_kb": r.rss_kb, "hwm_kb": r.hwm_kb }),
            None => Value::Null,
        };
        let stages: Vec<Value> = self
            .stages
            .iter()
            .map(|s| {
                json!({
                    "stage": s.stage,
                    "crate": s.krate,
                    "wall_ns": s.wall_ns,
                    "wall_ms": s.wall_ns as f64 / 1e6,
                    "alloc_total_bytes": s.alloc_total_bytes,
                    "alloc_peak_bytes": s.alloc_peak_bytes,
                    "retained_est_bytes": s.retained_est_bytes,
                    "rss_kb": s.rss.as_ref().map(|r| r.rss_kb),
                    "hwm_kb": s.rss.as_ref().map(|r| r.hwm_kb),
                    "detail": s.detail,
                })
            })
            .collect();
        json!({
            "command": "bench",
            "schema": "deeptime-bench-v1",
            "compute": self.compute.label(),
            "gpu": self.gpu,
            "face_res": self.face_res,
            "cells": self.cells,
            "stages": stages,
            "total_wall_ms": self.total_ns as f64 / 1e6,
            "stage_wall_ms_sum": self.stages.iter().map(|s| s.wall_ns).sum::<u64>() as f64 / 1e6,
            "rss_source": if self.end_rss.is_some() { "/proc/self/status" } else { "unavailable on this OS" },
            "process_rss": rss_json(&self.end_rss),
            "process_vm_hwm_kb": self.end_rss.as_ref().map(|r| r.hwm_kb),
            "process_vm_rss_kb": self.end_rss.as_ref().map(|r| r.rss_kb),
        })
    }

    fn to_table(&self) -> String {
        let mut out = format!(
            "deeptime v3 bench: face_res {} ({} cells, compute {})\n{:<40} {:>10} {:>12} {:>12} {:>12} {:>9}\n",
            self.face_res,
            self.cells,
            self.compute.label(),
            "stage",
            "wall_ms",
            "alloc_total",
            "alloc_peak",
            "retained~",
            "rss_kb"
        );
        for s in &self.stages {
            out.push_str(&format!(
                "{:<40} {:>10.3} {:>12} {:>12} {:>12} {:>9}\n",
                s.stage,
                s.wall_ns as f64 / 1e6,
                s.alloc_total_bytes,
                s.alloc_peak_bytes,
                s.retained_est_bytes,
                s.rss
                    .as_ref()
                    .map_or("n/a".to_string(), |r| r.rss_kb.to_string()),
            ));
        }
        out.push_str(&format!("total {:.3} ms", self.total_ns as f64 / 1e6));
        if let Some(r) = &self.end_rss {
            out.push_str(&format!(", VmRSS {} kB, VmHWM {} kB", r.rss_kb, r.hwm_kb));
        }
        out
    }
}

#[cfg(not(feature = "gpu"))]
fn gpu_stages(
    _st: &mut Vec<StageRecord>,
    _mesh: &CubedSphere,
    adapter: GpuAdapter,
) -> CliResult<Value> {
    Err(gpu_feature_missing(adapter))
}

/// GPU SPD solves (shifted scalar Laplacian, viscous sheet) next to CPU Jacobi PCG references.
#[cfg(feature = "gpu")]
fn gpu_stages(
    st: &mut Vec<StageRecord>,
    mesh: &CubedSphere,
    adapter: GpuAdapter,
) -> CliResult<Value> {
    use deeptime_gpu::{
        AdapterPreference, GpuConfig, GpuContext, GpuLinearSolver, GpuSolverConfig,
    };
    use deeptime_kernel::mesh::cross3;
    use deeptime_kernel::solver::{
        DofKind, DofLayout, LinearSolver, PreconditionerKind, SolverConfig, body_force_rhs, norm2,
    };
    use deeptime_model::DeepTimeError;
    use deeptime_runtime::CancelToken;

    const MAX_ITERS: usize = 50_000;
    let gpu_err = |e: DeepTimeError| {
        CliError::with_details(
            e.to_string(),
            json!({
                "compute": "gpu",
                "gpu_adapter": adapter.label(),
                "code": format!("{:?}", e.code),
                "stage": e.stage,
                "cpu_fallback": false,
            }),
        )
    };
    let pref = match adapter {
        GpuAdapter::HighPerformance => AdapterPreference::HighPerformance,
        GpuAdapter::LowPower => AdapterPreference::LowPower,
        GpuAdapter::Software => AdapterPreference::FallbackSoftware,
    };
    let n = mesh.cell_count();
    let ctx = timed(st, "deeptime-gpu", "gpu.context_request", || {
        let ctx = GpuContext::request(&GpuConfig { adapter: pref }).map_err(gpu_err)?;
        Ok(Done {
            retained_est_bytes: 0,
            detail: json!({ "adapter": ctx.adapter_summary() }),
            value: ctx,
        })
    })?;
    let info = ctx.adapter_info().clone();
    let solver = timed(st, "deeptime-gpu", "gpu.pipeline_build", || {
        let mut cfg = GpuSolverConfig::new("bench.gpu");
        cfg.solver.max_iters = MAX_ITERS;
        let s = GpuLinearSolver::new(ctx, cfg).map_err(gpu_err)?;
        Ok(Done {
            retained_est_bytes: 0,
            detail: json!({ "precision": s.config.precision.label() }),
            value: s,
        })
    })?;

    // Scalar Laplacian shifted by 4/R^2 per unit area (SPD, no constant null space).
    let laplacian = {
        let k = assemble_scalar_laplacian(mesh, &uniform(n, 1.0))?;
        let mut csr = k.csr().clone();
        let shift = 4.0 / (mesh.radius_m() * mesh.radius_m());
        for (i, area) in mesh.area_m2.iter().enumerate() {
            csr.add(i, i as u32, shift * area)?;
        }
        let a = SpdMatrix::new(
            csr,
            Some(DofLayout {
                face_res: mesh.face_res(),
                kind: DofKind::Scalar,
            }),
        )?;
        let b: Vec<f64> = mesh
            .pos
            .iter()
            .zip(&mesh.area_m2)
            .map(|(p, area)| area * (p[0] * p[1] + 0.3 * p[2] - 0.1 * p[0]))
            .collect();
        (a, b)
    };
    // Viscous sheet with a weak equatorial band (viscosity contrast 1e2) under a smooth traction.
    let sheet = {
        let axis = [1.0, 2.0, 3.0].map(|x: f64| x / 14f64.sqrt());
        let band = 12f64.to_radians().sin();
        let eta: Vec<f64> = mesh
            .pos
            .iter()
            .map(|p| {
                if dot3(*p, axis).abs() < band {
                    1e24
                } else {
                    1e26
                }
            })
            .collect();
        let a = assemble_viscous_sheet(mesh, &eta, &uniform(n, 1e13), &uniform(n, 0.0))?;
        let traction: Vec<[f64; 2]> = mesh
            .pos
            .iter()
            .enumerate()
            .map(|(c, p)| {
                let t = mesh.tangent_from_3d(c, cross3([0.2, 1.0, -0.4], *p));
                [1e3 * t[0] * (1.0 + p[2]), 1e3 * t[1] * (1.0 - p[0] * p[1])]
            })
            .collect();
        (a, body_force_rhs(mesh, &traction)?)
    };

    let mut solves = Vec::new();
    for (tag, cpu_stage, gpu_stage, (a, b)) in [
        (
            "laplacian",
            "kernel.cpu_jacobi_pcg_laplacian",
            "gpu.pcg_laplacian",
            &laplacian,
        ),
        (
            "viscous_sheet",
            "kernel.cpu_jacobi_pcg_viscous_sheet",
            "gpu.pcg_viscous_sheet",
            &sheet,
        ),
    ] {
        let x_cpu = timed(st, "deeptime-kernel", cpu_stage, || {
            let mut cfg = SolverConfig::new("bench.cpu", PreconditionerKind::Jacobi);
            cfg.max_iters = MAX_ITERS;
            let (x, r) = LinearSolver::new(cfg).solve(a, b, None)?;
            Ok(Done {
                retained_est_bytes: vec_bytes(&x),
                detail: json!({
                    "dofs": a.dim(),
                    "iters": r.iters,
                    "rel_residual": r.rel_residual,
                    "converged": r.converged,
                }),
                value: x,
            })
        })?;
        let (x_gpu, report) = timed(st, "deeptime-gpu", gpu_stage, || {
            let (x, r) = solver
                .solve(a, b, None, &CancelToken::default())
                .map_err(gpu_err)?;
            Ok(Done {
                retained_est_bytes: vec_bytes(&x),
                detail: json!({
                    "dofs": a.dim(),
                    "iters": r.iters,
                    "rel_residual": r.rel_residual,
                    "converged": r.converged,
                }),
                value: (x, r),
            })
        })?;
        let diff: Vec<f64> = x_gpu.iter().zip(&x_cpu).map(|(g, c)| g - c).collect();
        solves.push(json!({
            "system": tag,
            "dofs": a.dim(),
            "gpu_iters": report.iters,
            "gpu_rel_residual": report.rel_residual,
            "rel_diff_vs_cpu": norm2(&diff) / norm2(&x_cpu),
        }));
    }
    Ok(json!({
        "adapter": format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type),
        "adapter_preference": adapter.label(),
        "device_type": format!("{:?}", info.device_type),
        "backend": format!("{:?}", info.backend),
        "precision": solver.config.precision.label(),
        "cpu_fallback": false,
        "solves": solves,
    }))
}
