// SPDX-License-Identifier: MPL-2.0
//! D-10 exclusion guard, headless WGSL validation, df64 arithmetic, host-reference parity of the
//! full refinement driver, and real-adapter GPU parity against the CPU `LinearSolver`.
//!
//! Real-device tests run when `wgpu` finds an adapter; otherwise they assert the explicit
//! `GpuDeviceError` (zero silent CPU fallback). Set `DEEPTIME_REQUIRE_GPU=1` on GPU CI hosts to
//! make a missing adapter a failure instead.
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use crate::backend::{GpuPrecisionMode, GpuSolverConfig};
use crate::device::{AdapterPreference, GpuConfig, GpuContext};
use crate::df64::{Df64, two_prod, two_sum};
use crate::pcg_gpu::{CgDevice, GpuLinearSolver, ScaledSystem, check_inputs, solve_refined};
use crate::reference::{HostCg, RealOps};
use crate::shaders;
use deeptime_kernel::mesh::{CubedSphere, cross3, dot3};
use deeptime_kernel::solver::{
    CsrMatrix, DofKind, DofLayout, LinearSolver, PreconditionerKind, SolveReport, SolverConfig,
    SpdMatrix, assemble_scalar_laplacian, assemble_viscous_sheet, body_force_rhs, norm2,
};
use deeptime_model::{DeepTimeResult, ErrorCode};
use deeptime_runtime::CancelToken;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

const R_EARTH: f64 = 6_371_000.0;
/// Required relative agreement between GPU (or host reference) and CPU solutions.
const PARITY: f64 = 1e-8;
/// Residual tolerance for parity solves: tight enough that both solutions sit within
/// `PARITY` of the exact one on the conditioning of these test operators.
const PARITY_TOL: f64 = 1e-13;

// ---------------------------------------------------------------------------------------------
// D-10: Tier 3 never links the GPU solver.
// ---------------------------------------------------------------------------------------------

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate lives in crates/")
        .to_path_buf()
}

/// Non-dev dependency names declared in a manifest (any `[*dependencies]` section, including
/// target-specific ones, excluding `[dev-dependencies]`).
fn manifest_deps(manifest: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            let header = line.trim_matches(|c| c == '[' || c == ']');
            in_deps = header.ends_with("dependencies") && !header.ends_with("dev-dependencies");
            // `[dependencies.foo]` table form.
            if let Some(name) = header
                .strip_suffix(']')
                .or(Some(header))
                .and_then(|h| h.split_once("dependencies."))
                .map(|(_, n)| n)
            {
                if !header.contains("dev-dependencies") {
                    deps.push(name.trim().to_string());
                }
                in_deps = false;
            }
            continue;
        }
        if in_deps && !line.is_empty() && !line.starts_with('#') {
            let name = line
                .split(['=', '.'])
                .next()
                .expect("split yields one item")
                .trim()
                .trim_matches('"');
            if !name.is_empty() {
                deps.push(name.to_string());
            }
        }
    }
    deps
}

#[test]
fn tier3_never_depends_on_gpu() {
    let forbidden = ["deeptime-gpu", "wgpu", "wgpu-core", "wgpu-hal", "naga"];
    let mut seen = BTreeSet::new();
    let mut stack = vec!["deeptime-mc-plugin".to_string()];
    while let Some(name) = stack.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let path = crates_dir().join(&name).join("Cargo.toml");
        let manifest = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let deps = manifest_deps(&manifest);
        assert!(
            !deps.is_empty() || name != "deeptime-mc-plugin",
            "parser found no dependencies in deeptime-mc-plugin"
        );
        for dep in deps {
            assert!(
                !forbidden.contains(&dep.as_str()),
                "D-10 violated: {name} (reachable from deeptime-mc-plugin) depends on {dep}"
            );
            if dep.starts_with("deeptime-") {
                stack.push(dep);
            }
        }
    }
    assert!(seen.contains("deeptime-kernel"), "walk reached the kernel");
    assert!(!seen.contains("deeptime-gpu"));
}

#[test]
fn manifest_parser_sees_every_dependency_form() {
    let m = "[package]\nname = \"x\"\n[dependencies]\nfoo.workspace = true\nbar = \"1\"\n\
             [target.'cfg(unix)'.dependencies]\nbaz = { version = \"1\" }\n\
             [dev-dependencies]\nonly-dev = \"1\"\n[dependencies.qux]\nversion = \"1\"\n";
    assert_eq!(manifest_deps(m), ["foo", "bar", "baz", "qux"]);
}

// ---------------------------------------------------------------------------------------------
// WGSL validation (no GPU needed).
// ---------------------------------------------------------------------------------------------

#[test]
fn wgsl_modules_validate_headless_without_shader_f64() {
    shaders::validate_all().unwrap();
    for mode in [
        GpuPrecisionMode::DoubleFloatEmulated,
        GpuPrecisionMode::F32Fast,
    ] {
        let module = naga::front::wgsl::parse_str(&shaders::pcg_module_source(mode)).unwrap();
        assert!(
            module
                .types
                .iter()
                .all(|(_, ty)| ty.inner.scalar().is_none_or(|s| s.width <= 4)),
            "{mode:?} module must not use 64-bit types"
        );
    }
    // The validator really enforces capabilities: native f64 is rejected.
    let f64_src = "@group(0) @binding(0) var<storage, read_write> v: array<f64>;\n\
                   @compute @workgroup_size(1) fn main() { v[0] = v[0] * 2.0lf; }";
    let err = shaders::validate_module("f64-probe", f64_src, &["main"]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    // Missing entry points are reported.
    let err = shaders::validate_module(
        "missing",
        &shaders::pcg_module_source(GpuPrecisionMode::F32Fast),
        &["nope"],
    )
    .unwrap_err();
    assert!(err.message.contains("no entry point 'nope'"), "{err}");
    // Parse errors carry the source location.
    let err = shaders::validate_module("broken", "fn (", &[]).unwrap_err();
    assert!(err.message.contains("failed to parse"), "{err}");
}

// ---------------------------------------------------------------------------------------------
// Double-float arithmetic.
// ---------------------------------------------------------------------------------------------

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
    fn signed(&mut self) -> f64 {
        let mag = 10f64.powf(8.0 * self.unit() - 4.0);
        if self.unit() < 0.5 { -mag } else { mag }
    }
}

#[test]
fn df64_error_free_transforms_are_exact() {
    let mut rng = Rng(7);
    for _ in 0..20_000 {
        let a = rng.signed() as f32;
        let b = rng.signed() as f32;
        let (s, e) = two_sum(a, b);
        assert_eq!(f64::from(s) + f64::from(e), f64::from(a) + f64::from(b));
        let (p, e) = two_prod(a, b);
        // An f32 x f32 product is exact in f64, and so is p + e.
        assert_eq!(f64::from(p) + f64::from(e), f64::from(a) * f64::from(b));
    }
}

#[test]
fn df64_add_mul_carry_about_48_bits() {
    let mut rng = Rng(11);
    let bound = 2f64.powi(-44);
    let mut worst = (0.0f64, 0.0f64);
    for _ in 0..20_000 {
        let a = rng.signed();
        let b = rng.signed();
        let (da, db) = (Df64::from_f64(a), Df64::from_f64(b));
        let (ea, eb) = (da.to_f64(), db.to_f64());
        assert!(((ea - a) / a).abs() <= 2f64.powi(-47), "encode {a}");
        let m = da.mul(db).to_f64();
        let rel_m = ((m - ea * eb) / (ea * eb)).abs();
        assert!(rel_m <= bound, "mul {a} * {b}: rel {rel_m:e}");
        let s = da.add(db).to_f64();
        // Addition error is relative to the operand magnitudes (cancellation is exact-ish).
        let rel_s = (s - (ea + eb)).abs() / (ea.abs() + eb.abs());
        assert!(rel_s <= bound, "add {a} + {b}: rel {rel_s:e}");
        worst = (worst.0.max(rel_m), worst.1.max(rel_s));
    }
    eprintln!(
        "df64 worst relative error: mul {:e}, add {:e}",
        worst.0, worst.1
    );
}

#[test]
fn tree_reduction_matches_f64_dot() {
    let mut rng = Rng(3);
    let n = 10_007;
    let a: Vec<f64> = (0..n).map(|_| rng.unit() - 0.5).collect();
    let b: Vec<f64> = (0..n).map(|_| rng.unit() - 0.5).collect();
    let exact: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let da: Vec<Df64> = a.iter().map(|&v| Df64::from_f64(v)).collect();
    let db: Vec<Df64> = b.iter().map(|&v| Df64::from_f64(v)).collect();
    let got = crate::reference::tree_dot(|i| da[i].mul(db[i]), n);
    let scale: f64 = a.iter().zip(&b).map(|(x, y)| (x * y).abs()).sum();
    assert!(
        (got - exact).abs() / scale < 1e-13,
        "{got} vs {exact} (scale {scale})"
    );
}

// ---------------------------------------------------------------------------------------------
// Problems.
// ---------------------------------------------------------------------------------------------

fn uniform(n: usize, v: f64) -> Vec<f64> {
    vec![v; n]
}

/// Mass-shifted Laplacian `K + c M` (strictly SPD) and a smooth rhs.
fn laplacian_problem(nres: u32) -> (SpdMatrix, Vec<f64>) {
    let m = CubedSphere::new(nres, R_EARTH).unwrap();
    let n = m.cell_count();
    let k = assemble_scalar_laplacian(&m, &uniform(n, 1.0)).unwrap();
    let mut csr: CsrMatrix = k.csr().clone();
    let shift = 4.0 / (R_EARTH * R_EARTH);
    for i in 0..n {
        csr.add(i, i as u32, shift * m.area_m2[i]).unwrap();
    }
    let a = SpdMatrix::new(
        csr,
        Some(DofLayout {
            face_res: nres,
            kind: DofKind::Scalar,
        }),
    )
    .unwrap();
    let b: Vec<f64> = m
        .pos
        .iter()
        .zip(&m.area_m2)
        .map(|(p, area)| area * (p[0] * p[1] + 0.3 * p[2] - 0.1 * p[0]))
        .collect();
    (a, b)
}

/// Viscous thin sheet with a weak great-circle band of the given viscosity contrast.
fn sheet_problem(nres: u32, contrast: f64) -> (SpdMatrix, Vec<f64>) {
    let m = CubedSphere::new(nres, R_EARTH).unwrap();
    let n = m.cell_count();
    let axis = {
        let a: [f64; 3] = [1.0, 2.0, 3.0];
        let l = dot3(a, a).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let band = 12f64.to_radians().sin();
    let eta: Vec<f64> = m
        .pos
        .iter()
        .map(|p| {
            if dot3(*p, axis).abs() < band {
                1e26 / contrast
            } else {
                1e26
            }
        })
        .collect();
    let a = assemble_viscous_sheet(&m, &eta, &uniform(n, 1e13), &uniform(n, 0.0)).unwrap();
    let traction: Vec<[f64; 2]> = m
        .pos
        .iter()
        .enumerate()
        .map(|(c, p)| {
            let t = m.tangent_from_3d(c, cross3([0.2, 1.0, -0.4], *p));
            [1e3 * t[0] * (1.0 + p[2]), 1e3 * t[1] * (1.0 - p[0] * p[1])]
        })
        .collect();
    (a, body_force_rhs(&m, &traction).unwrap())
}

fn cpu_reference(a: &SpdMatrix, b: &[f64]) -> Vec<f64> {
    let mut cfg = SolverConfig::new("gpu.parity.cpu", PreconditionerKind::CoarseGridGalerkin);
    cfg.rel_tol = PARITY_TOL;
    let (x, report) = LinearSolver::new(cfg).solve(a, b, None).unwrap();
    assert!(report.converged);
    x
}

fn rel_diff(x: &[f64], y: &[f64]) -> f64 {
    let d: Vec<f64> = x.iter().zip(y).map(|(p, q)| p - q).collect();
    norm2(&d) / norm2(y)
}

fn parity_config(mode: GpuPrecisionMode) -> GpuSolverConfig {
    let mut cfg = GpuSolverConfig::new("gpu.parity").with_precision(mode);
    cfg.solver.rel_tol = PARITY_TOL;
    cfg.solver.max_iters = 50_000;
    cfg.max_refinements = 40;
    cfg
}

/// Runs the full refinement driver on the host reference emulator.
fn host_solve<R: RealOps>(
    cfg: &GpuSolverConfig,
    a: &SpdMatrix,
    b: &[f64],
    cancel: &CancelToken,
) -> DeepTimeResult<(Vec<f64>, SolveReport)> {
    assert_eq!(cfg.precision, R::MODE);
    cfg.validate()?;
    let Some((x, bnorm)) = check_inputs(cfg, a, b, None)? else {
        return Ok((
            vec![0.0; a.dim()],
            SolveReport {
                iters: 0,
                rel_residual: 0.0,
                converged: true,
            },
        ));
    };
    let sys = ScaledSystem::new(a)?;
    let mut dev = HostCg::<R>::new(&sys);
    solve_refined(cfg, a, &sys.scale, &mut dev, b, x, bnorm, cancel)
}

fn problems() -> Vec<(&'static str, SpdMatrix, Vec<f64>)> {
    let (la, lb) = laplacian_problem(8);
    let (sa, sb) = sheet_problem(8, 1e2);
    let (ha, hb) = sheet_problem(8, 1e4);
    vec![
        ("laplacian N=8", la, lb),
        ("viscous sheet N=8 contrast 1e2", sa, sb),
        ("viscous sheet N=8 contrast 1e4", ha, hb),
    ]
}

// ---------------------------------------------------------------------------------------------
// Host-reference parity of the complete driver (always runs, no GPU needed).
// ---------------------------------------------------------------------------------------------

#[test]
fn host_reference_df64_driver_matches_cpu_linear_solver() {
    for (name, a, b) in problems() {
        let cpu = cpu_reference(&a, &b);
        let cfg = parity_config(GpuPrecisionMode::DoubleFloatEmulated);
        let (x, report) = host_solve::<Df64>(&cfg, &a, &b, &CancelToken::default()).unwrap();
        let diff = rel_diff(&x, &cpu);
        eprintln!(
            "host df64 {name}: {} dofs, {} iters, true rel residual {:e}, |x - x_cpu|/|x_cpu| {diff:e}",
            a.dim(),
            report.iters,
            report.rel_residual
        );
        assert!(report.converged && report.rel_residual <= PARITY_TOL);
        assert!(diff < PARITY, "{name}: parity {diff:e}");
    }
}

#[test]
fn host_reference_f32_driver_reaches_f64_tolerance_through_refinement() {
    for (name, a, b) in problems() {
        let cpu = cpu_reference(&a, &b);
        let cfg = parity_config(GpuPrecisionMode::F32Fast);
        let (x, report) = host_solve::<f32>(&cfg, &a, &b, &CancelToken::default()).unwrap();
        let diff = rel_diff(&x, &cpu);
        eprintln!(
            "host f32 {name}: {} iters, true rel residual {:e}, parity {diff:e}",
            report.iters, report.rel_residual
        );
        assert!(report.rel_residual <= PARITY_TOL);
        assert!(diff < PARITY, "{name}: parity {diff:e}");
    }
}

#[test]
fn driver_failures_are_explicit() {
    let cfg = GpuSolverConfig::new("gpu.fail");
    let none = CancelToken::default();
    // Indefinite operator with a positive diagonal: non-positive curvature.
    let csr = CsrMatrix {
        nrows: 2,
        ncols: 2,
        row_ptr: vec![0, 2, 4],
        col_idx: vec![0, 1, 0, 1],
        vals: vec![1.0, 2.0, 2.0, 1.0],
    };
    let indefinite = SpdMatrix::new(csr, None).unwrap();
    let err = host_solve::<Df64>(&cfg, &indefinite, &[1.0, -1.0], &none).unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence, "{err}");
    assert!(err.message.contains("non-positive curvature"), "{err}");

    let (a, b) = laplacian_problem(8);
    // Non-finite rhs.
    let mut bad = b.clone();
    bad[3] = f64::NAN;
    let err = host_solve::<Df64>(&cfg, &a, &bad, &none).unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence);
    // Iteration budget exhausted.
    let mut tight = cfg.clone();
    tight.solver.max_iters = 3;
    let err = host_solve::<Df64>(&tight, &a, &b, &none).unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence);
    assert!(err.message.contains("did not converge"), "{err}");
    // Refinement budget exhausted (f32 cannot reach 1e-15 in one step).
    let mut one = cfg.clone().with_precision(GpuPrecisionMode::F32Fast);
    one.solver.rel_tol = 1e-15;
    one.max_refinements = 1;
    let err = host_solve::<f32>(&one, &a, &b, &none).unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence);
    assert!(err.message.contains("refinement"), "{err}");
    // Cancellation.
    let cancel = CancelToken::default();
    cancel.cancel();
    let err = host_solve::<Df64>(&cfg, &a, &b, &cancel).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(err.stage.as_deref(), Some("gpu.fail"));
    // Zero rhs short-circuits to the zero solution like the CPU solver.
    let (x, r) = host_solve::<Df64>(&cfg, &a, &vec![0.0; a.dim()], &none).unwrap();
    assert!(x.iter().all(|v| *v == 0.0) && r.iters == 0 && r.converged);
    // Wrong lengths are config errors.
    let err = check_inputs(&cfg, &a, &b[1..], None).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    let err = check_inputs(&cfg, &a, &b, Some(&b[1..])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    // Zero diagonal cannot be Jacobi-scaled.
    let csr = CsrMatrix {
        nrows: 2,
        ncols: 2,
        row_ptr: vec![0, 1, 2],
        col_idx: vec![0, 1],
        vals: vec![1.0, 0.0],
    };
    let singular = SpdMatrix::new(csr, None).unwrap();
    let err = ScaledSystem::new(&singular).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
}

#[test]
fn config_never_substitutes_a_preconditioner() {
    for kind in [
        PreconditionerKind::Ssor { omega: 1.2 },
        PreconditionerKind::CoarseGridGalerkin,
    ] {
        let mut cfg = GpuSolverConfig::new("gpu.cfg");
        cfg.solver.preconditioner = kind;
        let err = cfg.validate().unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidConfig);
        assert!(err.message.contains("D-04"), "{err}");
    }
    let mut cfg = GpuSolverConfig::new("gpu.cfg");
    cfg.solver.rel_tol = 0.0;
    assert_eq!(cfg.validate().unwrap_err().code, ErrorCode::InvalidConfig);
    let mut cfg = GpuSolverConfig::new("gpu.cfg");
    cfg.max_refinements = 0;
    assert_eq!(cfg.validate().unwrap_err().code, ErrorCode::InvalidConfig);
    assert_eq!(
        GpuSolverConfig::new("x").precision,
        GpuPrecisionMode::DoubleFloatEmulated,
        "portable df64 is the default"
    );
}

// ---------------------------------------------------------------------------------------------
// Real adapters.
// ---------------------------------------------------------------------------------------------

fn require_gpu() -> bool {
    std::env::var("DEEPTIME_REQUIRE_GPU").is_ok_and(|v| v == "1")
}

/// Requests a context; on failure asserts the explicit error contract and returns `None`.
fn context_or_explicit_error(pref: AdapterPreference) -> Option<GpuContext> {
    let started = Instant::now();
    match GpuContext::request(&GpuConfig { adapter: pref }) {
        Ok(ctx) => {
            eprintln!(
                "{pref:?}: adapter {} acquired in {:?}",
                ctx.adapter_summary(),
                started.elapsed()
            );
            if pref != AdapterPreference::FallbackSoftware {
                assert_ne!(ctx.adapter_info().device_type, wgpu::DeviceType::Cpu);
            }
            Some(ctx)
        }
        Err(e) => {
            eprintln!("{pref:?}: no adapter: {e}");
            assert_eq!(e.code, ErrorCode::GpuDeviceError, "{e}");
            assert!(
                e.message.contains("D-04") || e.message.contains("compute shaders"),
                "error must state there is no CPU fallback: {e}"
            );
            assert!(
                !(require_gpu() && pref == AdapterPreference::HighPerformance),
                "DEEPTIME_REQUIRE_GPU=1 but no adapter: {e}"
            );
            None
        }
    }
}

#[test]
fn gpu_request_is_explicit_and_never_falls_back() {
    let _ = context_or_explicit_error(AdapterPreference::HighPerformance);
    let _ = context_or_explicit_error(AdapterPreference::LowPower);
}

fn gpu_parity(pref: AdapterPreference, problems: &[(&str, SpdMatrix, Vec<f64>)]) {
    let Some(ctx) = context_or_explicit_error(pref) else {
        return;
    };
    for mode in [
        GpuPrecisionMode::DoubleFloatEmulated,
        GpuPrecisionMode::F32Fast,
    ] {
        let solver = GpuLinearSolver::new(ctx.clone(), parity_config(mode)).unwrap();
        for (name, a, b) in problems {
            let cpu = cpu_reference(a, b);
            let started = Instant::now();
            let (x, report) = solver.solve(a, b, None, &CancelToken::default()).unwrap();
            let wall = started.elapsed();
            let diff = rel_diff(&x, &cpu);
            eprintln!(
                "{pref:?} {mode:?} {name}: {} dofs, {} iters, true rel residual {:e}, \
                 parity {diff:e}, {wall:?}",
                a.dim(),
                report.iters,
                report.rel_residual
            );
            assert!(report.converged && report.rel_residual <= PARITY_TOL);
            assert!(diff < PARITY, "{name} {mode:?}: parity {diff:e}");
            // Deterministic on one adapter: a second solve is bit-identical.
            let (x2, report2) = solver.solve(a, b, None, &CancelToken::default()).unwrap();
            assert_eq!(report, report2);
            assert!(x.iter().zip(&x2).all(|(p, q)| p.to_bits() == q.to_bits()));
        }
    }
}

#[test]
fn gpu_hardware_solves_match_cpu_linear_solver() {
    let mut list = problems();
    list.push({
        let (a, b) = laplacian_problem(32);
        ("laplacian N=32", a, b)
    });
    gpu_parity(AdapterPreference::HighPerformance, &list);
}

#[test]
fn gpu_software_adapter_only_when_explicit() {
    gpu_parity(AdapterPreference::FallbackSoftware, &problems()[..1]);
}

#[test]
fn gpu_kernels_match_host_reference() {
    let Some(ctx) = context_or_explicit_error(AdapterPreference::HighPerformance) else {
        return;
    };
    let (a, b) = sheet_problem(8, 1e3);
    let sys = ScaledSystem::new(&a).unwrap();
    let mut rhs: Vec<f64> = b.iter().zip(&sys.scale).map(|(v, s)| v * s).collect();
    let nb = norm2(&rhs);
    rhs.iter_mut().for_each(|v| *v /= nb);
    for mode in [
        GpuPrecisionMode::DoubleFloatEmulated,
        GpuPrecisionMode::F32Fast,
    ] {
        let solver = GpuLinearSolver::new(
            ctx.clone(),
            GpuSolverConfig::new("probe").with_precision(mode),
        )
        .unwrap();
        let mut gpu = solver.probe(&sys).unwrap();
        let (mut d64, mut d32) = (HostCg::<Df64>::new(&sys), HostCg::<f32>::new(&sys));
        let host: &mut dyn CgDevice = match mode {
            GpuPrecisionMode::DoubleFloatEmulated => &mut d64,
            GpuPrecisionMode::F32Fast => &mut d32,
        };
        gpu.load_rhs(&rhs).unwrap();
        host.load_rhs(&rhs).unwrap();
        let mut beta = None;
        let mut worst = 0.0f64;
        let mut bit_equal = true;
        for _ in 0..5 {
            let (g, h) = (gpu.spmv_dot(beta).unwrap(), host.spmv_dot(beta).unwrap());
            bit_equal &= g.to_bits() == h.to_bits();
            worst = worst.max(((g - h) / h).abs());
            let alpha = 0.5 / h;
            let (g, h) = (
                gpu.update_xr_dot(alpha).unwrap(),
                host.update_xr_dot(alpha).unwrap(),
            );
            bit_equal &= g.to_bits() == h.to_bits();
            worst = worst.max(((g - h) / h).abs());
            beta = Some(0.25);
        }
        let xg = gpu.read_x().unwrap();
        let xh = host.read_x().unwrap();
        let xdiff = rel_diff(&xg, &xh);
        eprintln!(
            "{mode:?}: GPU vs host reference: dots bit-identical {bit_equal}, worst dot rel \
             diff {worst:e}, x rel diff {xdiff:e}"
        );
        let bound = match mode {
            GpuPrecisionMode::DoubleFloatEmulated => 1e-12,
            GpuPrecisionMode::F32Fast => 1e-5,
        };
        assert!(
            worst < bound && xdiff < bound,
            "{mode:?}: {worst:e} {xdiff:e}"
        );
    }
}

#[test]
fn gpu_errors_are_explicit_on_device() {
    let Some(ctx) = context_or_explicit_error(AdapterPreference::HighPerformance) else {
        return;
    };
    let mut cfg = GpuSolverConfig::new("gpu.device.fail");
    cfg.solver.preconditioner = PreconditionerKind::CoarseGridGalerkin;
    let err = GpuLinearSolver::new(ctx.clone(), cfg).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);

    let solver = GpuLinearSolver::new(ctx, GpuSolverConfig::new("gpu.device.fail")).unwrap();
    let csr = CsrMatrix {
        nrows: 2,
        ncols: 2,
        row_ptr: vec![0, 2, 4],
        col_idx: vec![0, 1, 0, 1],
        vals: vec![1.0, 2.0, 2.0, 1.0],
    };
    let indefinite = SpdMatrix::new(csr, None).unwrap();
    let err = solver
        .solve(&indefinite, &[1.0, -1.0], None, &CancelToken::default())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence, "{err}");
    let (a, b) = laplacian_problem(8);
    let cancel = CancelToken::default();
    cancel.cancel();
    let err = solver.solve(&a, &b, None, &cancel).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
}

/// Runs a one-off compute shader `main` over `inputs` (vec4 lanes) and returns `outputs`
/// f32 values. Bindings: 0 uniform `u: vec4<f32>` (zero), 1 `inp`, 2 `outp`.
fn run_harness(ctx: &GpuContext, body: &str, inputs: &[f32], outputs: usize) -> Vec<f32> {
    use wgpu::util::DeviceExt;
    let src = format!(
        "{}\n@group(0) @binding(0) var<uniform> u: vec4<f32>;\n\
         @group(0) @binding(1) var<storage, read> inp: array<vec4<f32>>;\n\
         @group(0) @binding(2) var<storage, read_write> outp: array<vec4<f32>>;\n\
         fn df64_mask() -> u32 {{ return bitcast<u32>(u.x); }}\n{body}",
        shaders::DF64_PRELUDE
    );
    shaders::validate_module("harness", &src, &["main"]).unwrap();
    let dev = ctx.device();
    let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("harness"),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let pipe = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("harness"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let init = |contents: &[u8], usage| {
        dev.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage,
        })
    };
    let ub = init(&bytes(&[0.0; 4]), wgpu::BufferUsages::UNIFORM);
    let ib = init(&bytes(inputs), wgpu::BufferUsages::STORAGE);
    let size = (outputs * 4) as u64;
    let buffer = |usage| {
        dev.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let ob = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let sb = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let bg = dev.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[(0, &ub), (1, &ib), (2, &ob)].map(|(binding, b)| wgpu::BindGroupEntry {
            binding,
            resource: b.as_entire_binding(),
        }),
    });
    let mut enc = dev.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups((inputs.len() as u32 / 4).div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&ob, 0, &sb, 0, size);
    ctx.queue().submit([enc.finish()]);
    sb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let out = sb
        .slice(..)
        .get_mapped_range()
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    ctx.check_errors("harness").unwrap();
    out
}

/// Regression guard for shader compilers rewriting the error-free transforms. Mesa 26.1 (RADV
/// and lavapipe) folded `two_sum` to `e = 0` inside loops even behind a multiply-by-uniform-1.0
/// barrier, silently degrading df64 SpMV to f32 accuracy; the integer XOR barrier fixed it.
#[test]
fn gpu_df64_error_free_transforms_survive_the_shader_compiler() {
    let Some(ctx) = context_or_explicit_error(AdapterPreference::HighPerformance) else {
        return;
    };
    const TERMS: usize = 16;
    let lanes = 512;
    let mut rng = Rng(5);
    let mut inp = Vec::with_capacity(lanes * 4);
    for _ in 0..lanes {
        let a = Df64::from_f64((rng.unit() - 0.5) * 10f64.powf(-3.0 * rng.unit()));
        let b = Df64::from_f64(rng.unit() - 0.5);
        inp.extend_from_slice(&[a.hi, b.hi, a.lo, b.lo]);
    }
    // Per lane: two_sum, two_prod, r_add; plus a running df64 accumulation over TERMS lanes
    // (the loop shape of the CSR SpMV, where the miscompile showed up).
    let body = format!(
        "@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3<u32>) {{\n\
           let i = id.x;\n\
           if (i >= arrayLength(&inp)) {{ return; }}\n\
           let v = inp[i];\n\
           outp[2u * i] = vec4<f32>(two_sum(v.x, v.y), two_prod(v.x, v.y));\n\
           var acc = r_zero();\n\
           for (var k = 0u; k < {TERMS}u; k = k + 1u) {{\n\
             let w = inp[(i + k) % arrayLength(&inp)];\n\
             acc = r_add(acc, r_mul(w.xz, w.yw));\n\
           }}\n\
           outp[2u * i + 1u] = vec4<f32>(r_add(v.xz, v.yw), acc);\n\
         }}"
    );
    let out = run_harness(&ctx, &body, &inp, lanes * 8);
    let lane = |k: usize| {
        (
            Df64::from_pair([inp[4 * k], inp[4 * k + 2]]),
            Df64::from_pair([inp[4 * k + 1], inp[4 * k + 3]]),
        )
    };
    let mut worst_acc = 0.0f64;
    for i in 0..lanes {
        let (a, b) = lane(i);
        let o = &out[8 * i..8 * i + 8];
        assert_eq!((o[0], o[1]), two_sum(a.hi, b.hi), "two_sum lane {i}");
        assert_eq!((o[2], o[3]), two_prod(a.hi, b.hi), "two_prod lane {i}");
        let add = a.add(b);
        assert_eq!((o[4], o[5]), (add.hi, add.lo), "r_add lane {i}");
        let mut acc = Df64::ZERO;
        let mut mag = 0.0;
        for k in 0..TERMS {
            let (wa, wb) = lane((i + k) % lanes);
            acc = acc.add(wa.mul(wb));
            mag += (wa.to_f64() * wb.to_f64()).abs();
        }
        let gpu = f64::from(o[6]) + f64::from(o[7]);
        worst_acc = worst_acc.max((gpu - acc.to_f64()).abs() / mag);
    }
    eprintln!(
        "df64 loop accumulation: worst GPU vs host error relative to magnitude {worst_acc:e}"
    );
    // r_mul cross terms may contract into FMAs (more accurate, not bit-identical); anything near
    // f32 accuracy (~1e-8) means the transforms were rewritten.
    assert!(
        worst_acc < 1e-13,
        "df64 accumulation degraded: {worst_acc:e}"
    );
}
