// SPDX-License-Identifier: MPL-2.0
//! Engine 1 / Engine 2 M0b gate tests (#1, #2, #3, bending SPD and symbol, transport).
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::*;
use crate::mesh::{CubedSphere, cross3, dot3, scale3};

const R_EARTH: f64 = 6_371_000.0;
const MYR_S: f64 = 3.155_76e13;

/// Deterministic splitmix64 stream for test inputs.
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
    fn vec(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| self.unit() - 0.5).collect()
    }
}

fn dense(a: &SpdMatrix) -> Vec<f64> {
    let n = a.dim();
    let mut d = vec![0.0; n * n];
    for i in 0..n {
        let (cols, vals) = a.csr().row(i);
        for (j, v) in cols.iter().zip(vals) {
            d[i * n + *j as usize] = *v;
        }
    }
    d
}

/// Largest eigenvalue by power iteration (deterministic start).
fn lambda_max(a: &SpdMatrix) -> f64 {
    let mut x = Rng(11).vec(a.dim());
    let mut lam = 0.0;
    for _ in 0..200 {
        let y = a.apply(&x);
        lam = dot(&x, &y) / dot(&x, &x);
        let ny = norm2(&y);
        x = y.iter().map(|v| v / ny).collect();
    }
    lam
}

/// Smallest eigenvalue of a dense SPD matrix by inverse iteration on its Cholesky factor.
fn lambda_min_dense(n: usize, d: Vec<f64>) -> f64 {
    let ch = DenseCholesky::factor_dense(n, d.clone(), 0.0).expect("must be SPD");
    let mut x = Rng(5).vec(n);
    let mut lam = 0.0;
    for _ in 0..300 {
        let nx = norm2(&x);
        x.iter_mut().for_each(|v| *v /= nx);
        let mut y = x.clone();
        ch.solve_in_place(&mut y);
        lam = 1.0 / dot(&x, &y);
        x = y;
    }
    lam
}

fn uniform(n: usize, v: f64) -> Vec<f64> {
    vec![v; n]
}

// ---------------------------------------------------------------------------------------------
// Gate #1
// ---------------------------------------------------------------------------------------------

#[test]
fn gate1_viscous_operator_symmetry_below_1e12() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let n = m.cell_count();
    let mut rng = Rng(1);
    let eta: Vec<f64> = (0..n)
        .map(|_| 10f64.powf(22.0 + 4.0 * rng.unit()))
        .collect();
    let cb: Vec<f64> = (0..n).map(|_| 1e13 * rng.unit()).collect();
    let k: Vec<f64> = (0..n).map(|_| 1e25 * rng.unit()).collect();
    let a = assemble_viscous_sheet(&m, &eta, &cb, &k).unwrap();
    assert_eq!(
        a.symmetry_defect(),
        0.0,
        "assembly must be bitwise symmetric"
    );
    let anorm = a.norm_inf();
    let mut worst = 0.0f64;
    for _ in 0..8 {
        let x = rng.vec(2 * n);
        let y = rng.vec(2 * n);
        let xay = dot(&x, &a.apply(&y));
        let yax = dot(&y, &a.apply(&x));
        worst = worst.max((xay - yax).abs() / (norm2(&x) * anorm * norm2(&y)));
    }
    eprintln!("gate1 viscous symmetry |x^TAy - y^TAx|/(|x||A||y|) = {worst:e}");
    assert!(worst < 1e-12);
}

fn rotation_basis(m: &CubedSphere) -> Vec<Vec<f64>> {
    // Orthonormalized rigid rotations about X, Y, Z.
    let mut out: Vec<Vec<f64>> = Vec::new();
    for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
        let mut v = rigid_rotation_field(m, axis);
        for u in &out {
            let p = dot(&v, u);
            axpy(-p, u, &mut v);
        }
        let nv = norm2(&v);
        v.iter_mut().for_each(|x| *x /= nv);
        out.push(v);
    }
    out
}

fn checkerboard(m: &CubedSphere, comp: usize) -> Vec<f64> {
    let mut x = vec![0.0; 2 * m.cell_count()];
    for c in 0..m.cell_count() as u32 {
        let (f, i, j) = m.cell_fij(c);
        let s = if (i + j + f) % 2 == 0 { 1.0 } else { -1.0 };
        x[2 * c as usize + comp] = s;
    }
    x
}

#[test]
fn gate1_zero_drag_kernel_is_exactly_the_three_rotations() {
    let m = CubedSphere::new(8, R_EARTH).unwrap();
    let n = m.cell_count();
    let a =
        assemble_viscous_sheet(&m, &uniform(n, 1e24), &uniform(n, 0.0), &uniform(n, 0.0)).unwrap();
    let anorm = a.norm_inf();
    let lmax = lambda_max(&a);
    let rots = rotation_basis(&m);
    for (k, r) in rots.iter().enumerate() {
        let ar = norm2(&a.apply(r));
        eprintln!("gate1 rotation {k}: |A r| / (|A| |r|) = {:e}", ar / anorm);
        assert!(ar / anorm < 1e-12, "rotation {k} must be in the kernel");
    }
    // A + lmax * sum r r^T is SPD iff the kernel is exactly span(rotations).
    let dim = a.dim();
    let mut d = dense(&a);
    for r in &rots {
        for i in 0..dim {
            for j in 0..dim {
                d[i * dim + j] += lmax * r[i] * r[j];
            }
        }
    }
    let lmin = lambda_min_dense(dim, d);
    eprintln!(
        "gate1 deflated zero-drag spectrum: lambda_min / lambda_max = {:e}",
        lmin / lmax
    );
    assert!(
        lmin / lmax > 1e-4,
        "no extra near-zero-energy modes allowed"
    );
    for comp in 0..2 {
        let x = checkerboard(&m, comp);
        let rq = a.energy(&x) / dot(&x, &x);
        eprintln!(
            "gate1 checkerboard comp {comp}: Rayleigh / lambda_max = {:e}",
            rq / lmax
        );
        assert!(
            rq / lmax > 0.05,
            "checkerboard must carry strictly positive energy"
        );
    }
}

#[test]
fn gate1_positive_drag_makes_sheet_strictly_spd() {
    let m = CubedSphere::new(8, R_EARTH).unwrap();
    let n = m.cell_count();
    let a =
        assemble_viscous_sheet(&m, &uniform(n, 1e24), &uniform(n, 1e10), &uniform(n, 0.0)).unwrap();
    let dim = a.dim();
    let lmin = lambda_min_dense(dim, dense(&a));
    let lmax = lambda_max(&a);
    eprintln!(
        "gate1 drag 1e10: lambda_min = {lmin:e}, lambda_min/lambda_max = {:e}",
        lmin / lmax
    );
    // With drag, the smallest eigenvalue is at least the smallest drag mass term.
    let min_drag = m.area_m2.iter().fold(f64::INFINITY, |a, b| a.min(*b)) * 1e10;
    assert!(lmin >= 0.99 * min_drag);
    // Negative drag is an explicit configuration error.
    let mut bad = uniform(n, 1e10);
    bad[3] = -1.0;
    assert!(assemble_viscous_sheet(&m, &uniform(n, 1e24), &bad, &uniform(n, 0.0)).is_err());
}

fn torque_of(m: &CubedSphere, force_dofs: &[f64]) -> [f64; 3] {
    let mut t = [0.0; 3];
    for c in 0..m.cell_count() {
        let f3 = m.tangent_to_3d(c, [force_dofs[2 * c], force_dofs[2 * c + 1]]);
        let tc = cross3(scale3(m.pos[c], m.radius_m()), f3);
        for k in 0..3 {
            t[k] += tc[k];
        }
    }
    t
}

#[test]
fn gate1_forced_rigid_rotation_matches_torque_balance() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let n = m.cell_count();
    let omega = [0.3e-15, -1.1e-15, 0.7e-15];
    let solver = LinearSolver::new(SolverConfig::new(
        "gate1.rotation",
        PreconditionerKind::CoarseGridGalerkin,
    ));
    // Uniform drag: the driven rigid rotation is the exact solution.
    let cb = 1e13;
    let a =
        assemble_viscous_sheet(&m, &uniform(n, 1e24), &uniform(n, cb), &uniform(n, 0.0)).unwrap();
    let rot = rigid_rotation_field(&m, omega);
    let traction: Vec<[f64; 2]> = (0..n)
        .map(|c| [cb * rot[2 * c], cb * rot[2 * c + 1]])
        .collect();
    let f = body_force_rhs(&m, &traction).unwrap();
    let (v, rep) = solver.solve(&a, &f, None).unwrap();
    let mut diff = v.clone();
    axpy(-1.0, &rot, &mut diff);
    let rel = norm2(&diff) / norm2(&rot);
    eprintln!(
        "gate1 rigid rotation: rel error {rel:e} in {} iters",
        rep.iters
    );
    assert!(rel < 1e-8);

    // Non-uniform drag: internal viscous forces exert no net torque, so drag torque on the
    // solution equals the applied torque.
    let mut rng = Rng(9);
    let cbv: Vec<f64> = (0..n).map(|_| 1e12 + 2e13 * rng.unit()).collect();
    let a2 = assemble_viscous_sheet(&m, &uniform(n, 1e24), &cbv, &uniform(n, 0.0)).unwrap();
    let (v2, _) = solver.solve(&a2, &f, None).unwrap();
    let drag: Vec<f64> = (0..2 * n)
        .map(|k| m.area_m2[k / 2] * cbv[k / 2] * v2[k])
        .collect();
    let (ta, td) = (torque_of(&m, &f), torque_of(&m, &drag));
    let tnorm = (ta[0] * ta[0] + ta[1] * ta[1] + ta[2] * ta[2]).sqrt();
    let err = ((ta[0] - td[0]).powi(2) + (ta[1] - td[1]).powi(2) + (ta[2] - td[2]).powi(2)).sqrt()
        / tnorm;
    eprintln!("gate1 torque balance (non-uniform drag): rel error {err:e}");
    assert!(err < 1e-8);
}

#[test]
fn gate1_gpe_force_is_exact_adjoint_of_cell_divergence() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let mut rng = Rng(4);
    let gamma = rng.vec(m.cell_count());
    let v = rng.vec(2 * m.cell_count());
    let f = gpe_force_rhs(&m, &gamma).unwrap();
    let div = cell_divergence_integral(&m, &v).unwrap();
    let lhs = dot(&gamma, &div);
    let rhs = dot(&f, &v);
    let rel = (lhs - rhs).abs() / (norm2(&gamma) * norm2(&div)).max(1e-300);
    eprintln!("gate1 adjoint defect {rel:e}");
    assert!(rel < 1e-13);
    // Rigid rotations are divergence-free.
    let rot = rigid_rotation_field(&m, [0.0, 1e-15, 0.0]);
    let drot = cell_divergence_integral(&m, &rot).unwrap();
    let scale: f64 = m.area_m2.iter().sum::<f64>() * 1e-15;
    assert!(drot.iter().all(|d| d.abs() < 1e-12 * scale));
}

/// Real spherical harmonic `Y_2^1`-like test function `x y` (degree 2) on the unit sphere.
fn y21(p: [f64; 3]) -> f64 {
    p[0] * p[1] + 0.5 * p[2] * p[2] - 0.5 * p[0] * p[0] + 0.3 * p[1] * p[2]
}

#[test]
fn gate1_scalar_laplacian_second_order_including_corners() {
    let mut prev: Option<(f64, f64, f64)> = None;
    let r = 1.0;
    for &nres in &[8u32, 16, 32] {
        let m = CubedSphere::new(nres, r).unwrap();
        let n = m.cell_count();
        let k = assemble_scalar_laplacian(&m, &uniform(n, 1.0)).unwrap();
        let u: Vec<f64> = m.pos.iter().map(|p| y21(*p)).collect();
        // Degree-2 harmonic: Lap u = -6 u / R^2.
        let ku = k.apply(&u);
        let mut l2 = 0.0;
        let mut l2n = 0.0;
        let mut linf: f64 = 0.0;
        let mut linf_corner: f64 = 0.0;
        for c in 0..n {
            let num = -ku[c] / m.area_m2[c];
            let ex = -6.0 * u[c] / (r * r);
            let e = num - ex;
            l2 += e * e * m.area_m2[c];
            l2n += ex * ex * m.area_m2[c];
            linf = linf.max(e.abs());
            if m.stencil_len[c] == 8 {
                linf_corner = linf_corner.max(e.abs());
            }
        }
        // Helmholtz solve (K + M) w = M (1 + 6) u: discrete solution error.
        let mut a = k.csr().clone();
        for c in 0..n {
            a.add(c, c as u32, m.area_m2[c]).unwrap();
        }
        let a = SpdMatrix::new(a, k.layout()).unwrap();
        let rhs: Vec<f64> = (0..n).map(|c| 7.0 * u[c] * m.area_m2[c]).collect();
        let (w, _) = LinearSolver::new(SolverConfig::new("gate1.lap", PreconditionerKind::Jacobi))
            .solve(&a, &rhs, None)
            .unwrap();
        let mut sol_l2 = 0.0;
        let mut sol_n = 0.0;
        let mut sol_inf: f64 = 0.0;
        let mut sol_corner: f64 = 0.0;
        for c in 0..n {
            let e = w[c] - u[c];
            sol_l2 += e * e * m.area_m2[c];
            sol_n += u[c] * u[c] * m.area_m2[c];
            sol_inf = sol_inf.max(e.abs());
            if m.stencil_len[c] == 8 {
                sol_corner = sol_corner.max(e.abs());
            }
        }
        let l2 = (l2 / l2n).sqrt();
        let sol_l2 = (sol_l2 / sol_n).sqrt();
        eprintln!(
            "gate1 laplacian N={nres}: truncation L2 {l2:.3e} Linf {linf:.3e} (corner {linf_corner:.3e}) \
             | solution L2 {sol_l2:.3e} Linf {sol_inf:.3e} corner-cell Linf {sol_corner:.3e}"
        );
        if let Some((psl2, psinf, pcorner)) = prev {
            let (o2, oi, oc) = (
                (psl2 / sol_l2).log2(),
                (psinf / sol_inf).log2(),
                (pcorner / sol_corner).log2(),
            );
            eprintln!("   solution orders: L2 {o2:.2}, Linf {oi:.2}, corner-cell Linf {oc:.2}");
            assert!(
                o2 > 1.9 && oi > 1.9 && oc > 1.8,
                "second-order convergence required"
            );
        }
        prev = Some((sol_l2, sol_inf, sol_corner));
    }
}

// ---------------------------------------------------------------------------------------------
// Gate #2
// ---------------------------------------------------------------------------------------------

pub(super) fn contrast_problem(m: &CubedSphere, contrast: f64) -> (SpdMatrix, Vec<f64>) {
    let n = m.cell_count();
    // Weak great-circle band tilted through cube edges and corners.
    let axis = {
        let a: [f64; 3] = [1.0, 2.0, 3.0];
        let l = dot3(a, a).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let band = 8f64.to_radians().sin();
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
    let a = assemble_viscous_sheet(m, &eta, &uniform(n, 1e13), &uniform(n, 0.0)).unwrap();
    let traction: Vec<[f64; 2]> = m
        .pos
        .iter()
        .enumerate()
        .map(|(c, p)| {
            let f3 = cross3([0.2, 1.0, -0.4], *p);
            let t = m.tangent_from_3d(c, f3);
            [1e3 * t[0] * (1.0 + p[2]), 1e3 * t[1] * (1.0 - p[0] * p[1])]
        })
        .collect();
    (a, body_force_rhs(m, &traction).unwrap())
}

#[test]
fn gate2_high_contrast_solve_is_bit_identical_across_thread_counts() {
    let m = CubedSphere::new(32, R_EARTH).unwrap();
    for (contrast, compare_threads) in [(1e4, true), (1e6, false)] {
        let (a, f) = contrast_problem(&m, contrast);
        let solver = LinearSolver::new(SolverConfig::new(
            "gate2.contrast",
            PreconditionerKind::CoarseGridGalerkin,
        ));
        let run = |threads: usize| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| solver.solve(&a, &f, None).unwrap())
        };
        let (x1, r1) = run(1);
        eprintln!(
            "gate2 contrast {contrast:e}: N=32 ({} dofs) iters {} rel residual {:e}",
            a.dim(),
            r1.iters,
            r1.rel_residual
        );
        assert!(r1.converged && r1.rel_residual < 1e-9);
        assert!(r1.iters < 200, "multilevel PCG must converge cleanly");
        if compare_threads {
            let (x4, r4) = run(4);
            assert_eq!(r1, r4, "solve report must not depend on thread count");
            assert!(
                x1.iter().zip(&x4).all(|(p, q)| p.to_bits() == q.to_bits()),
                "solution must be bit-identical on 1 vs 4 threads"
            );
        }
    }
    // Reductions are bit-identical regardless of pool size.
    let mut rng = Rng(21);
    let x = rng.vec(100_003);
    let y = rng.vec(100_003);
    let d1 = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| dot(&x, &y));
    let d7 = rayon::ThreadPoolBuilder::new()
        .num_threads(7)
        .build()
        .unwrap()
        .install(|| dot(&x, &y));
    assert_eq!(d1.to_bits(), d7.to_bits());
}

#[test]
fn gate2_preconditioners_agree_and_failures_are_explicit() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let (a, f) = contrast_problem(&m, 1e4);
    let mut sols = Vec::new();
    for kind in [
        PreconditionerKind::Jacobi,
        PreconditionerKind::Ssor { omega: 1.2 },
        PreconditionerKind::CoarseGridGalerkin,
    ] {
        let mut cfg = SolverConfig::new("gate2.pc", kind);
        cfg.max_iters = 20_000;
        let (x, rep) = LinearSolver::new(cfg).solve(&a, &f, None).unwrap();
        eprintln!("gate2 N=16 contrast 1e4 {kind:?}: {} iters", rep.iters);
        sols.push(x);
    }
    for s in &sols[1..] {
        let mut d = s.clone();
        axpy(-1.0, &sols[0], &mut d);
        assert!(norm2(&d) / norm2(&sols[0]) < 1e-6);
    }
    // Non-convergence is an explicit NumericalDivergence error, never a silent partial result.
    let mut cfg = SolverConfig::new("gate2.cap", PreconditionerKind::Jacobi);
    cfg.max_iters = 3;
    let err = LinearSolver::new(cfg).solve(&a, &f, None).unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::NumericalDivergence);
    assert_eq!(err.stage.as_deref(), Some("gate2.cap"));
    // NaN input is rejected.
    let mut bad = f.clone();
    bad[7] = f64::NAN;
    let err = LinearSolver::new(SolverConfig::new("gate2.nan", PreconditionerKind::Jacobi))
        .solve(&a, &bad, None)
        .unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::NumericalDivergence);
    // Zero drag with a net applied torque has no solution: explicit error, never a silent
    // partial answer or an automatic switch to another formulation.
    let n = m.cell_count();
    let sing =
        assemble_viscous_sheet(&m, &uniform(n, 1e24), &uniform(n, 0.0), &uniform(n, 0.0)).unwrap();
    let mut cfg = SolverConfig::new("gate2.singular", PreconditionerKind::CoarseGridGalerkin);
    cfg.max_iters = 300;
    let err = LinearSolver::new(cfg).solve(&sing, &f, None).unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::NumericalDivergence);
}

// ---------------------------------------------------------------------------------------------
// Gate #3
// ---------------------------------------------------------------------------------------------

struct PlateauRun {
    excess: Vec<f64>,
    undershoot: Vec<f64>,
    volume_drift: f64,
}

fn run_plateau(dt_myr: f64, stabilize: bool, steps: usize) -> DeepTimeResultLike<PlateauRun> {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let n = m.cell_count();
    let (rho_c, rho_m, g) = (2_750.0, 3_300.0, 9.81);
    let buoy = rho_c * g * (1.0 - rho_c / rho_m);
    let h0 = 35_000.0;
    let center = {
        let s = 3f64.sqrt();
        [1.0 / s, 1.0 / s, 1.0 / s]
    };
    let mut h: Vec<f64> = m
        .pos
        .iter()
        .map(|p| {
            let ang = dot3(*p, center).clamp(-1.0, 1.0).acos().to_degrees();
            let t = ((ang - 15.0) / 5.0).clamp(0.0, 1.0);
            h0 + 25_000.0 * 0.5 * (1.0 + (std::f64::consts::PI * t).cos())
        })
        .collect();
    let vol0: f64 = h.iter().zip(&m.area_m2).map(|(a, b)| a * b).sum();
    let dt = dt_myr * MYR_S;
    let eta = uniform(n, 1e24);
    let cb = uniform(n, 1e14);
    let solver = LinearSolver::new(SolverConfig::new(
        "gate3.plateau",
        PreconditionerKind::Ssor { omega: 1.5 },
    ));
    let mut excess = vec![h.iter().fold(f64::MIN, |a, b| a.max(*b)) - h0];
    let mut undershoot = vec![0.0];
    for _ in 0..steps {
        let k: Vec<f64> = h
            .iter()
            .map(|hc| if stabilize { dt * buoy * hc * hc } else { 0.0 })
            .collect();
        let a = assemble_viscous_sheet(&m, &eta, &cb, &k)?;
        let gamma: Vec<f64> = h
            .iter()
            .map(|hc| 0.5 * buoy * (hc * hc - h0 * h0))
            .collect();
        let f = gpe_force_rhs(&m, &gamma)?;
        let (v, _) = solver.solve(&a, &f, None)?;
        let hv: Vec<f64> = (0..2 * n).map(|k| h[k / 2] * v[k]).collect();
        let div = cell_divergence_integral(&m, &hv)?;
        for c in 0..n {
            h[c] -= dt * div[c] / m.area_m2[c];
        }
        excess.push(h.iter().fold(f64::MIN, |a, b| a.max(*b)) - h0);
        undershoot.push((h0 - h.iter().fold(f64::MAX, |a, b| a.min(*b))).max(0.0));
    }
    let vol1: f64 = h.iter().zip(&m.area_m2).map(|(a, b)| a * b).sum();
    Ok(PlateauRun {
        excess,
        undershoot,
        volume_drift: (vol1 - vol0).abs() / vol0,
    })
}

type DeepTimeResultLike<T> = deeptime_model::DeepTimeResult<T>;

#[test]
fn gate3_stiff_plateau_relaxes_monotonically_with_semi_implicit_thickness() {
    let (rho_c, rho_m, g) = (2_750.0f64, 3_300.0f64, 9.81f64);
    let rate = rho_c * g * (1.0 - rho_c / rho_m) * 60_000f64.powi(2) / (4.0 * 1e24);
    eprintln!(
        "gate3 thin-sheet relaxation rate at H=60 km, eta=1e24: explicit limit 2/r = {:.4} Myr",
        2.0 / rate / MYR_S
    );
    for (dt, steps) in [(0.33, 8), (2.0, 8)] {
        let run = run_plateau(dt, true, steps).unwrap();
        let amp0 = run.excess[0];
        eprintln!(
            "gate3 dt={dt} Myr: excess (km) {:?}; undershoot per step (m) {:?}; volume drift {:.2e}",
            run.excess
                .iter()
                .map(|e| (e / 100.0).round() / 10.0)
                .collect::<Vec<_>>(),
            run.undershoot.iter().map(|u| u.round()).collect::<Vec<_>>(),
            run.volume_drift
        );
        for w in run.excess.windows(2) {
            assert!(
                w[1] <= w[0] * (1.0 + 1e-12),
                "plateau excess must decrease monotonically"
            );
        }
        assert!(
            run.excess.last().unwrap() < &(0.9 * amp0),
            "plateau must actually relax"
        );
        let worst_under = run.undershoot.iter().fold(0.0f64, |a, b| a.max(*b));
        assert!(
            worst_under < 1e-3 * amp0,
            "no undershoot below the background thickness"
        );
    }
    // Control: without the semi-implicit term the same step oscillates or blows up.
    let unstable = run_plateau(2.0, false, 2);
    let failed = match unstable {
        Err(_) => true,
        Ok(r) => {
            r.excess.windows(2).any(|w| w[1] > w[0])
                || r.undershoot.iter().any(|u| *u > 1e-3 * r.excess[0])
        }
    };
    assert!(
        failed,
        "explicit thickness coupling must be visibly unstable at dt = 2 Myr"
    );
}

// ---------------------------------------------------------------------------------------------
// Bending operator (Gate #4 operator half; the Kelvin and erosion checks live in `column`)
// ---------------------------------------------------------------------------------------------

#[test]
fn gate4_bending_operator_is_spd_on_all_cells_including_24_corner_cells() {
    let m = CubedSphere::new(8, 2_000_000.0).unwrap();
    let n = m.cell_count();
    let mut rng = Rng(33);
    let d: Vec<f64> = (0..n).map(|_| 1e22 * (0.1 + rng.unit())).collect();
    // K = 0: kernel must be exactly the constants.
    let a0 = assemble_bending_operator(&m, &d, &uniform(n, 0.0), DEFAULT_BENDING_STAB_CS).unwrap();
    assert_eq!(a0.symmetry_defect(), 0.0);
    let ones = uniform(n, 1.0);
    let a1 = a0.apply(&ones);
    assert!(norm2(&a1) / (a0.norm_inf() * norm2(&ones)) < 1e-13);
    let lmax = lambda_max(&a0);
    let mut dd = dense(&a0);
    for i in 0..n {
        for j in 0..n {
            dd[i * n + j] += lmax / n as f64;
        }
    }
    let lmin = lambda_min_dense(n, dd);
    eprintln!(
        "gate4 bending K=0 deflated lambda_min/lambda_max = {:e}",
        lmin / lmax
    );
    assert!(lmin / lmax > 1e-6);
    // K > 0: strictly SPD with lambda_min >= min(area K).
    let k = 3_300.0 * 9.81;
    let a = assemble_bending_operator(&m, &d, &uniform(n, k), DEFAULT_BENDING_STAB_CS).unwrap();
    let lmin_k = lambda_min_dense(n, dense(&a));
    let floor = m.area_m2.iter().fold(f64::INFINITY, |x, y| x.min(*y)) * k;
    assert!(lmin_k >= 0.999 * floor);
    // Every corner-adjacent cell carries positive bending energy for a local bump.
    let corners: Vec<usize> = (0..n).filter(|&c| m.stencil_len[c] == 8).collect();
    assert_eq!(corners.len(), 24);
    for &c in &corners {
        let mut x = vec![0.0; n];
        x[c] = 1.0;
        assert!(a0.energy(&x) > 0.0);
    }
}

#[test]
fn gate4_stabilized_bending_symbol_tracks_k4() {
    let r = 20_000_000.0;
    let m = CubedSphere::new(64, r).unwrap();
    let n = m.cell_count();
    let d = uniform(n, 1.0);
    let zero = uniform(n, 0.0);
    let center = m.cell_index(4, 32, 32) as usize;
    let h = m.cell_spacing_m(center);
    let modes: [(f64, f64); 8] = [
        (std::f64::consts::PI / 8.0, 0.0),
        (std::f64::consts::PI / 4.0, std::f64::consts::PI / 4.0),
        (std::f64::consts::PI / 2.0, 0.0),
        (std::f64::consts::PI / 2.0, std::f64::consts::PI / 2.0),
        (
            2.0 * std::f64::consts::PI / 3.0,
            2.0 * std::f64::consts::PI / 3.0,
        ),
        (std::f64::consts::PI, 2.0 * std::f64::consts::PI / 3.0),
        (std::f64::consts::PI, 0.0),
        (std::f64::consts::PI, std::f64::consts::PI),
    ];
    for cs in [0.0, DEFAULT_BENDING_STAB_CS] {
        let a = assemble_bending_operator(&m, &d, &zero, cs).unwrap();
        let mut line = String::new();
        let mut ratios = Vec::new();
        for &(kx, ky) in &modes {
            let mut w = vec![0.0; n];
            for c in 0..n as u32 {
                let (f, i, j) = m.cell_fij(c);
                if f == 4 {
                    w[c as usize] = (kx * (i as f64 - 32.0) + ky * (j as f64 - 32.0)).cos();
                }
            }
            let aw = a.apply(&w);
            let k4 = ((kx * kx + ky * ky) / (h * h)).powi(2);
            let ratio = aw[center] / (m.area_m2[center] * w[center] * k4);
            ratios.push(ratio);
            line.push_str(&format!(" {ratio:.3}"));
        }
        eprintln!("gate4 symbol/|k|^4 c_s={cs}:{line}");
        if cs == DEFAULT_BENDING_STAB_CS {
            assert!(
                (ratios[0] - 1.0).abs() < 0.05,
                "long waves must match |k|^4"
            );
            assert!(
                ratios.iter().all(|&q| q > 0.15 && q < 1.1),
                "no soft or over-stiff grid modes"
            );
        }
        if cs == 0.0 {
            assert!(
                ratios[7] < 0.02,
                "unstabilized LSQ Hessian is soft at (pi, pi)"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Engine 2
// ---------------------------------------------------------------------------------------------

#[test]
fn engine2_streamfunction_fluxes_close_each_cell_to_machine_precision() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let psi: Vec<f64> = Rng(2)
        .vec(m.vertices.len())
        .iter()
        .map(|v| 1e9 * v)
        .collect();
    let q = edge_fluxes_from_streamfunction(&m, &psi).unwrap();
    let net = cell_net_outflow(&m, &q).unwrap();
    let mut worst = 0.0f64;
    for c in 0..m.cell_count() {
        let scale: f64 = m.cell_edges[c].iter().map(|&e| q[e as usize].abs()).sum();
        worst = worst.max(net[c].abs() / scale);
    }
    eprintln!("engine2 max |sum outward Q| / sum |Q| = {worst:e}");
    assert!(worst < 1e-13);
}

fn rotation_streamfunction(m: &CubedSphere, axis: [f64; 3], omega: f64) -> Vec<f64> {
    // psi = -omega R^2 (axis . x) gives solid-body rotation about `axis`.
    let r2 = m.radius_m() * m.radius_m();
    m.vertices
        .iter()
        .map(|v| -omega * r2 * dot3(axis, *v))
        .collect()
}

#[test]
fn engine2_tracer_mass_is_conserved_across_cube_edges_and_corners() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let n = m.cell_count();
    let s3 = 3f64.sqrt();
    let corner = [1.0 / s3, 1.0 / s3, 1.0 / s3];
    let axis = [0.0, 1.0, 0.0];
    let psi = rotation_streamfunction(&m, axis, 1e-9);
    let q = edge_fluxes_from_streamfunction(&m, &psi).unwrap();
    let kappa = uniform(n, 2e3);
    // Blob centered on a cube corner, advected across faces.
    let mut amount: Vec<f64> = (0..n)
        .map(|c| {
            let d = dot3(m.pos[c], corner);
            m.area_m2[c] * (1.0 + 10.0 * (20.0 * (d - 1.0)).exp())
        })
        .collect();
    let total0: f64 = amount.iter().sum();
    // Largest stable dt from a probe, then step at Courant <= 0.5.
    let probe = advect_diffuse_step(&m, &mut amount.clone(), &q, &kappa, 1.0).unwrap();
    let dt = 0.5 / probe.max_courant;
    for _ in 0..200 {
        advect_diffuse_step(&m, &mut amount, &q, &kappa, dt).unwrap();
    }
    let total1: f64 = amount.iter().sum();
    let rel = (total1 - total0).abs() / total0;
    eprintln!("engine2 tracer mass drift after 200 steps across corners: {rel:e}");
    assert!(rel < 1e-13);
    assert!(
        amount.iter().all(|a| *a > 0.0),
        "upwind sweep must stay positive"
    );
    // A uniform tracer stays uniform under divergence-free transport.
    let mut flat: Vec<f64> = m.area_m2.iter().map(|a| 3.0 * a).collect();
    for _ in 0..50 {
        advect_diffuse_step(&m, &mut flat, &q, &kappa, dt).unwrap();
    }
    let worst = (0..n)
        .map(|c| (flat[c] / m.area_m2[c] - 3.0).abs())
        .fold(0.0f64, f64::max);
    assert!(
        worst < 1e-12,
        "uniform tracer must be preserved ({worst:e})"
    );
    // Over-large steps are an explicit error, not silently sub-stepped.
    assert!(advect_diffuse_step(&m, &mut amount, &q, &kappa, 4.0 * dt).is_err());
}

#[test]
fn engine2_disconnected_basins_need_per_basin_neumann_closure() {
    let m = CubedSphere::new(16, R_EARTH).unwrap();
    let n = m.cell_count();
    let cap = 40f64.to_radians().cos();
    let wet: Vec<bool> = m.pos.iter().map(|p| p[0].abs() > cap).collect();
    let basins = connected_wet_basins(&m, &wet).unwrap();
    assert_eq!(basins.count(), 2, "two disconnected ocean basins");
    // Deep-water formation (sinking) at one cell of the first basin.
    let sink_cell = basins.cells[0][basins.cells[0].len() / 2] as usize;
    let mut sink = vec![0.0; n];
    sink[sink_cell] = -2.0e7;
    let cfg = SolverConfig::new("engine2.neumann", PreconditionerKind::Jacobi);
    let cond = uniform(n, 1.0);

    // Global-only compensating upwelling balances the planet but neither basin.
    let wet_area: f64 = (0..n).filter(|&c| wet[c]).map(|c| m.area_m2[c]).sum();
    let mut global = sink.clone();
    for c in 0..n {
        if wet[c] {
            global[c] += 2.0e7 * m.area_m2[c] / wet_area;
        }
    }
    let total: f64 = global.iter().sum();
    assert!(total.abs() < 1e-6, "global balance holds ({total:e})");
    let err = solve_basin_neumann(&m, &basins, &global, &cond, &cfg).unwrap_err();
    assert_eq!(err.code, deeptime_model::ErrorCode::ConservationViolation);
    eprintln!("engine2 global-only closure rejected: {err}");

    // Per-basin closure is compatible and solvable.
    let closed = per_basin_upwelling_closure(&m, &basins, &sink).unwrap();
    let totals = basin_source_totals(&basins, &closed);
    eprintln!("engine2 per-basin net sources: {totals:?}");
    let sol = solve_basin_neumann(&m, &basins, &closed, &cond, &cfg).unwrap();
    eprintln!(
        "engine2 per-basin Neumann: {} iters, max flux residual {:e}",
        sol.report.iters, sol.max_rel_residual
    );
    assert!(sol.max_rel_residual < 1e-8);
    for (e, edge) in m.edges.iter().enumerate() {
        if !wet[edge.cells[0] as usize] || !wet[edge.cells[1] as usize] {
            assert_eq!(sol.edge_flux[e], 0.0, "no flux through coasts");
        }
    }
    // The unforced basin stays at rest.
    for &c in &basins.cells[1] {
        assert_eq!(sol.potential[c as usize], 0.0);
    }
}
