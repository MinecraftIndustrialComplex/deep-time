// SPDX-License-Identifier: MPL-2.0
//! D-07 executor parity and D-10 cooperative cancellation for the PCG driver.

use super::*;
use crate::column::FlexureSolver;
use crate::mesh::{CubedSphere, dot3};
use deeptime_model::{DeepTimeResult, ErrorCode};
use deeptime_runtime::{CancelToken, Executor, RayonExecutor, SerialExecutor};
use std::sync::atomic::{AtomicUsize, Ordering};

const R_EARTH: f64 = 6_371_000.0;

fn bits(x: &[f64]) -> Vec<u64> {
    x.iter().map(|v| v.to_bits()).collect()
}

fn flexure_problem(n: u32) -> (SpdMatrix, Vec<f64>) {
    let m = CubedSphere::new(n, R_EARTH).unwrap();
    let c = m.cell_count();
    let a = assemble_bending_operator(
        &m,
        &vec![1e24; c],
        &vec![(3_300.0 - 1_030.0) * 9.81; c],
        DEFAULT_BENDING_STAB_CS,
    )
    .unwrap();
    let rhs = m
        .pos
        .iter()
        .zip(&m.area_m2)
        .map(|(p, ar)| ar * 1e5 * (-40.0 * (1.0 - dot3(*p, [0.0, 0.0, 1.0]))).exp())
        .collect();
    (a, rhs)
}

fn solve_on<E: Executor>(
    exec: &E,
    a: &SpdMatrix,
    b: &[f64],
    kind: PreconditionerKind,
) -> (Vec<f64>, SolveReport) {
    let mut cfg = SolverConfig::new("parity", kind);
    cfg.max_iters = 20_000;
    LinearSolver::new(cfg)
        .solve_on_executor(a, b, None, exec, &CancelToken::default())
        .unwrap()
}

/// Gate #2 on the executor path: `SerialExecutor`, `RayonExecutor::new(1)` and
/// `RayonExecutor::new(4)` give bit-identical solutions and reports on the 1e4 and 1e6
/// viscosity-contrast sheets and on flexure, and they match the executor-free `solve`.
#[test]
fn executor_solves_are_bit_identical_across_executors_and_thread_counts() {
    let m = CubedSphere::new(32, R_EARTH).unwrap();
    let serial = SerialExecutor;
    let r1 = RayonExecutor::new(1).unwrap();
    let r4 = RayonExecutor::new(4).unwrap();
    let mut problems: Vec<(String, SpdMatrix, Vec<f64>, PreconditionerKind)> = Vec::new();
    for contrast in [1e4, 1e6] {
        let (a, f) = super::tests::contrast_problem(&m, contrast);
        problems.push((
            format!("contrast {contrast:e}"),
            a,
            f,
            PreconditionerKind::CoarseGridGalerkin,
        ));
    }
    let (a, f) = flexure_problem(32);
    problems.push((
        "flexure".into(),
        a,
        f,
        PreconditionerKind::CoarseGridGalerkin,
    ));
    let (a, f) = super::tests::contrast_problem(&CubedSphere::new(16, R_EARTH).unwrap(), 1e4);
    problems.push((
        "jacobi".into(),
        a.clone(),
        f.clone(),
        PreconditionerKind::Jacobi,
    ));
    problems.push(("ssor".into(), a, f, PreconditionerKind::Ssor { omega: 1.2 }));
    for (name, a, f, kind) in &problems {
        let (xs, rs) = solve_on(&serial, a, f, *kind);
        let (x1, rep1) = solve_on(&r1, a, f, *kind);
        let (x4, rep4) = solve_on(&r4, a, f, *kind);
        let mut cfg = SolverConfig::new("parity", *kind);
        cfg.max_iters = 20_000;
        let (xg, rg) = LinearSolver::new(cfg).solve(a, f, None).unwrap();
        eprintln!(
            "{name}: {} dofs, {} iters, rel residual {:e}",
            a.dim(),
            rs.iters,
            rs.rel_residual
        );
        assert!(rs.converged && rs.rel_residual < 1e-9, "{name}");
        assert_eq!(rs, rep1, "{name}: serial vs rayon(1) report");
        assert_eq!(rs, rep4, "{name}: serial vs rayon(4) report");
        assert_eq!(rs, rg, "{name}: serial vs current-pool report");
        assert_eq!(bits(&xs), bits(&x1), "{name}: serial vs rayon(1) solution");
        assert_eq!(bits(&xs), bits(&x4), "{name}: serial vs rayon(4) solution");
        assert_eq!(
            bits(&xs),
            bits(&xg),
            "{name}: serial vs current-pool solution"
        );
    }
}

/// The SPA product is canonical CSR and identical on every executor and to `matmul`.
#[test]
fn sparse_product_is_executor_independent_and_canonical() {
    let (a, _) = flexure_problem(16);
    let a = a.csr();
    let at = a.transpose();
    let reference = a.matmul(&at);
    for exec_result in [
        a.matmul_on(&at, &SerialExecutor, &CancelToken::default()),
        a.matmul_on(
            &at,
            &RayonExecutor::new(4).unwrap(),
            &CancelToken::default(),
        ),
    ] {
        assert_eq!(exec_result.unwrap(), reference);
    }
    for i in 0..reference.nrows {
        let (cols, _) = reference.row(i);
        assert!(
            cols.windows(2).all(|w| w[0] < w[1]),
            "row {i} not sorted/unique"
        );
    }
    // Spot-check values against a dense row product.
    for i in [0usize, 17, 511, reference.nrows - 1] {
        let (ca, va) = a.row(i);
        for j in [0usize, i, reference.ncols / 2] {
            let mut s = 0.0;
            for (k, v) in ca.iter().zip(va) {
                s += v * at.find(*k as usize, j as u32).map_or(0.0, |p| at.vals[p]);
            }
            let got = reference
                .find(i, j as u32)
                .map_or(0.0, |p| reference.vals[p]);
            assert!((got - s).abs() <= 1e-12 * s.abs().max(1.0), "({i},{j})");
        }
    }
    // Dimension mismatch is an explicit error.
    let tall = CsrMatrix::from_pattern(3, 2, vec![vec![0], vec![1], vec![0, 1]]);
    let err = tall
        .matmul_on(&tall, &SerialExecutor, &CancelToken::default())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
}

/// Serial executor that cancels `token` once it has scheduled `after` parallel regions.
struct CancelAfter {
    calls: AtomicUsize,
    after: usize,
    token: CancelToken,
}

impl Executor for CancelAfter {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>> {
        if self.calls.fetch_add(1, Ordering::Relaxed) + 1 >= self.after {
            self.token.cancel();
        }
        SerialExecutor.par_map(len, min_chunk, cancel, f)
    }
}

/// D-10: cancellation before, during the hierarchy build, and mid-iteration returns
/// `ErrorCode::Cancelled` (tagged with the solver stage), never a partial solution and never a
/// fallback to another preconditioner.
#[test]
fn cancellation_returns_cancelled_cleanly() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let (a, f) = super::tests::contrast_problem(&m, 1e4);
    let solver = LinearSolver::new(SolverConfig::new(
        "cancel.test",
        PreconditionerKind::CoarseGridGalerkin,
    ));

    // Already cancelled: both entry points refuse immediately.
    let token = CancelToken::default();
    token.cancel();
    let err = solver
        .solve_on_executor(&a, &f, None, &SerialExecutor, &token)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(err.stage.as_deref(), Some("cancel.test"));
    let err = Preconditioner::build_on_executor(
        PreconditionerKind::CoarseGridGalerkin,
        &a,
        &SerialExecutor,
        &token,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Cancelled);

    // Cancelled inside the hierarchy build (first Galerkin product).
    let token = CancelToken::default();
    let exec = CancelAfter {
        calls: AtomicUsize::new(0),
        after: 1,
        token: token.clone(),
    };
    let err = Preconditioner::build_on_executor(
        PreconditionerKind::CoarseGridGalerkin,
        &a,
        &exec,
        &token,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Cancelled);

    // Cancelled mid-iteration with a prebuilt preconditioner.
    let pc = Preconditioner::build(PreconditionerKind::CoarseGridGalerkin, &a).unwrap();
    let (_, full) = solver
        .solve_with_executor(&a, &pc, &f, None, &SerialExecutor, &CancelToken::default())
        .unwrap();
    assert!(full.iters > 5);
    let token = CancelToken::default();
    let exec = CancelAfter {
        calls: AtomicUsize::new(0),
        after: 40,
        token: token.clone(),
    };
    let err = solver
        .solve_with_executor(&a, &pc, &f, None, &exec, &token)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(err.stage.as_deref(), Some("cancel.test"));
    assert!(exec.calls.load(Ordering::Relaxed) >= 40);

    // Same for the one-level preconditioners.
    for kind in [
        PreconditionerKind::Jacobi,
        PreconditionerKind::Ssor { omega: 1.2 },
    ] {
        let token = CancelToken::default();
        let exec = CancelAfter {
            calls: AtomicUsize::new(0),
            after: 25,
            token: token.clone(),
        };
        let mut cfg = SolverConfig::new("cancel.one_level", kind);
        cfg.max_iters = 20_000;
        let err = LinearSolver::new(cfg)
            .solve_on_executor(&a, &f, None, &exec, &token)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Cancelled, "{kind:?}");
    }

    // An uncancelled solve on the same problem still succeeds (the token is per call).
    assert!(
        solver
            .solve_on_executor(&a, &f, None, &SerialExecutor, &CancelToken::default())
            .is_ok()
    );
}

/// An executor that drops tasks is an explicit `ExecutorFailure`, never a silently partial
/// vector.
#[test]
fn executor_that_skips_tasks_is_an_explicit_failure() {
    struct Lazy;
    impl Executor for Lazy {
        fn par_map<T: Send>(
            &self,
            _len: usize,
            _min_chunk: usize,
            _cancel: &CancelToken,
            _f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
        ) -> DeepTimeResult<Vec<T>> {
            Ok(Vec::new())
        }
    }
    let (a, f) = flexure_problem(16);
    let err = LinearSolver::new(SolverConfig::new("lazy", PreconditionerKind::Jacobi))
        .solve_on_executor(&a, &f, None, &Lazy, &CancelToken::default())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ExecutorFailure);
    assert_eq!(err.stage.as_deref(), Some("lazy"));
}

/// The flexure solver itself (executor-free API) still converges as before.
#[test]
fn flexure_solver_api_unchanged() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let c = m.cell_count();
    let (w, rep) = FlexureSolver::new()
        .solve_with_report(
            &m,
            &vec![1e24; c],
            &vec![(3_300.0 - 1_030.0) * 9.81; c],
            &vec![1e4; c],
        )
        .unwrap();
    assert!(rep.converged);
    assert!(w.iter().all(|v| v.is_finite()));
}
