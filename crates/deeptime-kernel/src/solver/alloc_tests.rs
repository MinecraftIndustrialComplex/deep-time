// SPDX-License-Identifier: MPL-2.0
//! Allocation accounting for the solver hot paths.
//!
//! The test binary installs a counting allocator. Counters are per thread so concurrently running
//! tests (libtest runs tests on parallel threads) never see each other's allocations; a
//! process-wide byte counter backs the ignored before/after benchmark.

use super::*;
use crate::column::FlexureSolver;
use crate::mesh::{CubedSphere, dot3};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct CountingAlloc;

thread_local! {
    static THREAD_ALLOCS: Cell<u64> = const { Cell::new(0) };
}
static TOTAL_BYTES: AtomicU64 = AtomicU64::new(0);
static TOTAL_ALLOCS: AtomicU64 = AtomicU64::new(0);

fn note(size: usize) {
    TOTAL_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    TOTAL_ALLOCS.fetch_add(1, Ordering::Relaxed);
    // `try_with` so allocations during thread-local teardown are never a panic.
    let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every method forwards to `System` unchanged and only bumps counters.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: forwarded verbatim.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: forwarded verbatim.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        // SAFETY: forwarded verbatim.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded verbatim.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Heap allocations made by the current thread so far.
pub(super) fn thread_allocs() -> u64 {
    THREAD_ALLOCS.with(Cell::get)
}

struct Measured {
    ms: f64,
    bytes: u64,
    allocs: u64,
}

fn measure<T>(f: impl FnOnce() -> T) -> (T, Measured) {
    let (b0, a0) = (
        TOTAL_BYTES.load(Ordering::Relaxed),
        TOTAL_ALLOCS.load(Ordering::Relaxed),
    );
    let t0 = Instant::now();
    let v = f();
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let m = Measured {
        ms,
        bytes: TOTAL_BYTES.load(Ordering::Relaxed) - b0,
        allocs: TOTAL_ALLOCS.load(Ordering::Relaxed) - a0,
    };
    (v, m)
}

fn flexure_inputs(mesh: &CubedSphere) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = mesh.cell_count();
    let load = mesh
        .pos
        .iter()
        .map(|p| 1e5 * (-40.0 * (1.0 - dot3(*p, [0.0, 0.0, 1.0]))).exp())
        .collect();
    (vec![1e24; n], vec![(3_300.0 - 1_030.0) * 9.81; n], load)
}

/// Before/after benchmark mirroring `v3 bench` `kernel.spd_bending` and
/// `kernel.flexure_deflection_solve`. Run in release with
/// `cargo test -p deeptime-kernel --release -- --ignored --nocapture --test-threads=1 flexure_alloc_bench`.
#[test]
#[ignore = "benchmark: run explicitly in release"]
fn flexure_alloc_bench() {
    let sizes: Vec<u32> = std::env::var("DT_BENCH_N")
        .ok()
        .map(|s| s.split(',').map(|v| v.trim().parse().unwrap()).collect())
        .unwrap_or_else(|| vec![32, 64]);
    for n in sizes {
        let mesh = CubedSphere::new(n, 6_371_000.0).unwrap();
        let (d, k, load) = flexure_inputs(&mesh);
        let (a, asm) =
            measure(|| assemble_bending_operator(&mesh, &d, &k, DEFAULT_BENDING_STAB_CS).unwrap());
        let cfg = FlexureSolver::new().config;
        let (pc, build) = measure(|| Preconditioner::build(cfg.preconditioner, &a).unwrap());
        let rhs: Vec<f64> = load
            .iter()
            .zip(&mesh.area_m2)
            .map(|(q, ar)| q * ar)
            .collect();
        let ((_, rep), solve) = measure(|| {
            LinearSolver::new(cfg.clone())
                .solve_with(&a, &pc, &rhs, None)
                .unwrap()
        });
        let ((_, frep), full) = measure(|| {
            FlexureSolver::new()
                .solve_with_report(&mesh, &d, &k, &load)
                .unwrap()
        });
        println!(
            "BENCH N={n} dim={} | assemble {:.1} ms {:.1} MB {} allocs | mg_build {:.1} ms \
             {:.1} MB {} allocs | pcg {:.1} ms {:.1} MB {} allocs ({} it) | flexure_solve {:.1} ms \
             {:.1} MB {} allocs ({} it)",
            a.dim(),
            asm.ms,
            asm.bytes as f64 / 1e6,
            asm.allocs,
            build.ms,
            build.bytes as f64 / 1e6,
            build.allocs,
            solve.ms,
            solve.bytes as f64 / 1e6,
            solve.allocs,
            rep.iters,
            full.ms,
            full.bytes as f64 / 1e6,
            full.allocs,
            frep.iters,
        );
    }
}

fn fnv(bits: impl IntoIterator<Item = u64>) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in bits {
        h ^= b;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fingerprints() -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for n in [16u32, 32] {
        let mesh = CubedSphere::new(n, 6_371_000.0).unwrap();
        let (d, k, load) = flexure_inputs(&mesh);
        let a = assemble_bending_operator(&mesh, &d, &k, DEFAULT_BENDING_STAB_CS).unwrap();
        let c = a.csr();
        out.push((
            format!("bending N={n} pattern+vals"),
            fnv(c
                .row_ptr
                .iter()
                .map(|v| *v as u64)
                .chain(c.col_idx.iter().map(|v| u64::from(*v)))
                .chain(c.vals.iter().map(|v| v.to_bits()))),
        ));
        let (w, rep) = FlexureSolver::new()
            .solve_with_report(&mesh, &d, &k, &load)
            .unwrap();
        out.push((
            format!("flexure N={n} it={} solution", rep.iters),
            fnv(w
                .iter()
                .map(|v| v.to_bits())
                .chain([rep.rel_residual.to_bits()])),
        ));
    }
    let m = CubedSphere::new(16, 6_371_000.0).unwrap();
    let nc = m.cell_count();
    let sheet =
        assemble_viscous_sheet(&m, &vec![1e24; nc], &vec![1e10; nc], &vec![1e15; nc]).unwrap();
    let c = sheet.csr();
    out.push((
        "semi-implicit sheet N=16 pattern+vals".to_string(),
        fnv(c
            .row_ptr
            .iter()
            .map(|v| *v as u64)
            .chain(c.col_idx.iter().map(|v| u64::from(*v)))
            .chain(c.vals.iter().map(|v| v.to_bits()))),
    ));
    let lap = assemble_scalar_laplacian(&m, &vec![1.0; nc]).unwrap();
    out.push((
        "laplacian N=16 pattern+vals".to_string(),
        fnv(lap
            .csr()
            .col_idx
            .iter()
            .map(|v| u64::from(*v))
            .chain(lap.csr().vals.iter().map(|v| v.to_bits()))),
    ));
    let (a, f) = super::tests::contrast_problem(&m, 1e4);
    for kind in [
        PreconditionerKind::Jacobi,
        PreconditionerKind::Ssor { omega: 1.2 },
        PreconditionerKind::CoarseGridGalerkin,
    ] {
        let mut cfg = SolverConfig::new("fp", kind);
        cfg.max_iters = 20_000;
        let (x, rep) = LinearSolver::new(cfg).solve(&a, &f, None).unwrap();
        out.push((
            format!("contrast N=16 {kind:?} it={}", rep.iters),
            fnv(x
                .iter()
                .map(|v| v.to_bits())
                .chain([rep.rel_residual.to_bits()])),
        ));
    }
    out
}

/// Bit fingerprints recorded from the pre-Wave-3 solver (commit 1e903199a) before the SPA
/// `matmul`, merged smoothed prolongation, scratch V-cycle, executor kernels, and allocation-free
/// assembly landed. Every optimization must reproduce them exactly.
const GOLDEN: [(&str, u64); 9] = [
    ("bending N=16 pattern+vals", 0xd9c1_0424_0675_c50a),
    ("flexure N=16 it=2 solution", 0xf595_e36f_93c0_11f2),
    ("bending N=32 pattern+vals", 0xb1d8_b1b6_2dcb_6f47),
    ("flexure N=32 it=4 solution", 0xa41b_01e6_3fc9_f941),
    (
        "semi-implicit sheet N=16 pattern+vals",
        0x9aa2_9363_9cb6_146c,
    ),
    ("laplacian N=16 pattern+vals", 0xa5f7_3336_d92c_d5a4),
    ("contrast N=16 Jacobi it=259", 0x2181_7209_5ac9_70a0),
    (
        "contrast N=16 Ssor { omega: 1.2 } it=83",
        0x9485_dac8_78e8_7a8d,
    ),
    (
        "contrast N=16 CoarseGridGalerkin it=20",
        0x04c0_b2aa_dfed_7227,
    ),
];

#[test]
fn optimized_solver_is_bit_identical_to_pre_wave3_baseline() {
    let got = fingerprints();
    assert_eq!(got.len(), GOLDEN.len());
    for ((name, fp), (gname, gfp)) in got.iter().zip(GOLDEN) {
        assert_eq!(name, gname);
        assert_eq!(
            *fp, gfp,
            "{name}: fingerprint {fp:#018x} != baseline {gfp:#018x}"
        );
    }
}

/// PCG iterations allocate nothing: with `SerialExecutor` (no scheduling allocations), a solve
/// that runs many more iterations makes exactly as many heap allocations as a short one, for
/// every preconditioner. The one-time setup (work vectors and V-cycle scratch) is a small
/// constant independent of the problem size.
#[test]
fn pcg_iterations_and_preconditioner_apply_allocate_nothing() {
    let m = CubedSphere::new(16, 6_371_000.0).unwrap();
    let (a, f) = super::tests::contrast_problem(&m, 1e4);
    let exec = deeptime_runtime::SerialExecutor;
    let cancel = deeptime_runtime::CancelToken::default();
    for kind in [
        PreconditionerKind::Jacobi,
        PreconditionerKind::Ssor { omega: 1.2 },
        PreconditionerKind::CoarseGridGalerkin,
    ] {
        let pc = Preconditioner::build_on_executor(kind, &a, &exec, &cancel).unwrap();
        let run = |tol: f64| {
            let mut cfg = SolverConfig::new("alloc", kind);
            cfg.rel_tol = tol;
            cfg.max_iters = 20_000;
            let solver = LinearSolver::new(cfg);
            let before = thread_allocs();
            let (_, rep) = solver
                .solve_with_executor(&a, &pc, &f, None, &exec, &cancel)
                .unwrap();
            (thread_allocs() - before, rep.iters)
        };
        let (short_allocs, short_iters) = run(1e-3);
        let (long_allocs, long_iters) = run(1e-10);
        eprintln!(
            "{kind:?}: {short_iters} iters -> {short_allocs} allocs, \
             {long_iters} iters -> {long_allocs} allocs"
        );
        assert!(
            long_iters > short_iters + 3,
            "{kind:?}: need distinct iteration counts"
        );
        assert_eq!(
            short_allocs, long_allocs,
            "{kind:?}: PCG iterations must not allocate"
        );
        // x, r, z, p, q, partials, plus 3 vectors per coarse level and the level list.
        let bound = 6 + 1 + 3 * pc.coarse_levels() + 1;
        assert!(
            long_allocs <= bound as u64,
            "{kind:?}: {long_allocs} setup allocations > {bound}"
        );
    }
}

#[test]
#[ignore = "prints bit fingerprints"]
fn print_fingerprints() {
    for (k, v) in fingerprints() {
        println!("FP {k}: {v:#018x}");
    }
}
