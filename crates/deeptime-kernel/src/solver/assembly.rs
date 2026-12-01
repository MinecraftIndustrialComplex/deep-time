// SPDX-License-Identifier: MPL-2.0
//! Engine 1: the dual-mesh SPD energy factory.
//!
//! Every elliptic operator is the Hessian of an assembled energy, so symmetry and
//! semi-definiteness hold by construction:
//!
//! - **Dual triangles.** Each dual quad (4 cell centers around a primal vertex) is split along
//!   both diagonals with weight 1/2 each (orientation-unbiased); each of the 8 cube-corner dual
//!   triangles has weight 1. Elements are flat triangles between cell centers at true radius.
//! - **Scalar Laplacian:** linear (P1) FEM energy `k |grad u|^2`.
//! - **Viscous thin sheet:** cell unknowns are local `(east, north)` velocities. Each element
//!   projects its three vertex velocities onto the element plane and evaluates the P1 strain
//!   rate. Energy density `2 eta (e:e + (tr e)^2)` (incompressible thin sheet), plus the
//!   semi-implicit thickness term `k (div v)^2` on the cell divergence `D`, plus basal drag
//!   `c_b |v|^2`. A strain of zero on every
//!   element means infinitesimal rigidity of the cell-center polyhedron, so the zero-drag kernel
//!   is the 3 rigid rotations and there is no checkerboard family.
//! - **Bending:** per-cell weighted quadratic fit in the cell's log-map tangent plane gives the
//!   Hessian `H`; energy `H^T W C H` plus the fit-residual stabilization
//!   `c_s D |r|^2 / h^4` (zero on quadratics, positive on grid-scale modes) plus the Winkler
//!   restoring term `area * K`.
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::sparse::{CsrMatrix, DofKind, DofLayout, SpdMatrix};
use crate::mesh::{CubedSphere, STENCIL_WIDTH, cross3, dot3, geodesic_angle, norm3, scale3, sub3};
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Poisson ratio of the elastic plate used by `assemble_bending_operator`.
pub const PLATE_POISSON_RATIO: f64 = 0.25;

/// Default bending fit-residual stabilization `c_s` (classified as a numerical stability bound).
///
/// Measured discrete symbol / exact `|k|^4` at a face-interior cell (`gate4` symbol test):
/// with `c_s = 0` the diagonal grid mode `(pi, pi)` sits at 0.011 (the least-squares Hessian
/// softness); with `c_s = 32` it sits at 0.157, level with the axis-aligned 3-point floor
/// (0.164 at `(pi, 0)`, which the residual term cannot change because the fit is exact for 1D
/// modes), while resolved wavelengths stay within 0.83..1.02 and long waves at 0.96.
pub const DEFAULT_BENDING_STAB_CS: f64 = 32.0;

fn check_field(name: &str, vals: &[f64], n: usize, min: f64, strict: bool) -> DeepTimeResult<()> {
    if vals.len() != n {
        return Err(DeepTimeError::invalid_config(format!(
            "{name}: {} values for {n} cells",
            vals.len()
        )));
    }
    for (i, &v) in vals.iter().enumerate() {
        let ok = v.is_finite() && if strict { v > min } else { v >= min };
        if !ok {
            return Err(DeepTimeError::invalid_config(format!(
                "{name}[{i}] = {v} violates {} {min}",
                if strict { ">" } else { ">=" }
            )));
        }
    }
    Ok(())
}

/// Geometry of one flat dual triangle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TriGeom {
    pub area: f64,
    /// In-plane gradients of the three P1 shape functions, in the `(t1, t2)` element basis.
    pub grad: [[f64; 2]; 3],
    pub t1: [f64; 3],
    pub t2: [f64; 3],
}

pub(crate) fn tri_geom(mesh: &CubedSphere, cells: [u32; 3]) -> DeepTimeResult<TriGeom> {
    let r = mesh.radius_m();
    let p = cells.map(|c| scale3(mesh.pos[c as usize], r));
    let e1 = sub3(p[1], p[0]);
    let e2 = sub3(p[2], p[0]);
    let nrm = cross3(e1, e2);
    let twice_area = norm3(nrm);
    let l1 = norm3(e1);
    if !(twice_area > 0.0 && l1 > 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "degenerate dual triangle {cells:?}"
        )));
    }
    let t1 = scale3(e1, 1.0 / l1);
    let n = scale3(nrm, 1.0 / twice_area);
    let t2 = cross3(n, t1);
    let xy = [[0.0, 0.0], [l1, 0.0], [dot3(e2, t1), dot3(e2, t2)]];
    let mut grad = [[0.0; 2]; 3];
    for a in 0..3 {
        let b = (a + 1) % 3;
        let c = (a + 2) % 3;
        // grad phi_a = perp(x_c - x_b) / (2A), signed so that the orientation cancels.
        let det = (xy[1][0] - xy[0][0]) * (xy[2][1] - xy[0][1])
            - (xy[2][0] - xy[0][0]) * (xy[1][1] - xy[0][1]);
        grad[a] = [(xy[b][1] - xy[c][1]) / det, (xy[c][0] - xy[b][0]) / det];
    }
    Ok(TriGeom {
        area: 0.5 * twice_area,
        grad,
        t1,
        t2,
    })
}

/// Visits every weighted dual triangle: quads give 4 triangles (both diagonals) of weight 1/2,
/// cube-corner elements give 1 triangle of weight 1. Order is fixed by vertex index.
pub(crate) fn for_each_dual_triangle(
    mesh: &CubedSphere,
    mut f: impl FnMut([u32; 3], f64) -> DeepTimeResult<()>,
) -> DeepTimeResult<()> {
    for d in &mesh.dual {
        let c = d.cells;
        if d.len == 4 {
            f([c[0], c[1], c[2]], 0.5)?;
            f([c[0], c[2], c[3]], 0.5)?;
            f([c[0], c[1], c[3]], 0.5)?;
            f([c[1], c[2], c[3]], 0.5)?;
        } else {
            f([c[0], c[1], c[2]], 1.0)?;
        }
    }
    Ok(())
}

fn stencil_pattern(mesh: &CubedSphere, dpc: usize) -> CsrMatrix {
    stencil_pattern_rect(mesh, dpc, dpc)
}

fn stencil_pattern_rect(mesh: &CubedSphere, row_dpc: usize, col_dpc: usize) -> CsrMatrix {
    pattern_from_cells(mesh.cell_count(), row_dpc, col_dpc, |c, cells| {
        cells.extend_from_slice(mesh.stencil_of(c));
        cells.sort_unstable();
        cells.dedup();
    })
}

/// Builds a zero-valued CSR pattern straight into flat buffers. `cells_of(c, buf)` fills the
/// (cleared) reusable `buf` with the sorted, unique neighbor cells of cell `c`; each of the
/// `row_dpc` row dofs of a cell couples to all `col_dpc` column dofs of each neighbor (same pattern as `CsrMatrix::from_pattern` on the
/// equivalent per-row lists).
fn pattern_from_cells(
    n_cells: usize,
    row_dpc: usize,
    col_dpc: usize,
    mut cells_of: impl FnMut(usize, &mut Vec<u32>),
) -> CsrMatrix {
    let n = n_cells * row_dpc;
    let mut row_ptr = Vec::with_capacity(n + 1);
    row_ptr.push(0);
    let mut col_idx = Vec::new();
    let mut cells = Vec::with_capacity(STENCIL_WIDTH * STENCIL_WIDTH);
    for c in 0..n_cells {
        cells.clear();
        cells_of(c, &mut cells);
        for _ in 0..row_dpc {
            for &s in &cells {
                for k in 0..col_dpc {
                    col_idx.push((s as usize * col_dpc + k) as u32);
                }
            }
            row_ptr.push(col_idx.len());
        }
    }
    let nnz = col_idx.len();
    CsrMatrix {
        nrows: n,
        ncols: n_cells * col_dpc,
        row_ptr,
        col_idx,
        vals: vec![0.0; nnz],
    }
}

/// Scatters a symmetric local matrix (row-major `dofs.len()^2`) after exact local symmetrization.
fn scatter_sym(a: &mut CsrMatrix, dofs: &[u32], local: &mut [f64]) -> DeepTimeResult<()> {
    let m = dofs.len();
    for i in 0..m {
        for j in (i + 1)..m {
            let s = 0.5 * (local[i * m + j] + local[j * m + i]);
            local[i * m + j] = s;
            local[j * m + i] = s;
        }
    }
    for i in 0..m {
        for j in 0..m {
            a.add(dofs[i] as usize, dofs[j], local[i * m + j])?;
        }
    }
    Ok(())
}

/// P1 dual-mesh scalar Laplacian stiffness `K` (energy `sum k |grad u|^2`; `K 1 = 0`).
/// The continuous operator `div(k grad u)` is approximated by `-K u / area`.
pub fn assemble_scalar_laplacian(
    mesh: &CubedSphere,
    diffusivity: &[f64],
) -> DeepTimeResult<SpdMatrix> {
    let n = mesh.cell_count();
    check_field("diffusivity", diffusivity, n, 0.0, false)?;
    let mut a = stencil_pattern(mesh, 1);
    for_each_dual_triangle(mesh, |cells, w| {
        let g = tri_geom(mesh, cells)?;
        let k = cells.iter().map(|&c| diffusivity[c as usize]).sum::<f64>() / 3.0;
        let mut local = [0.0; 9];
        for i in 0..3 {
            for j in 0..3 {
                local[i * 3 + j] =
                    w * k * g.area * (g.grad[i][0] * g.grad[j][0] + g.grad[i][1] * g.grad[j][1]);
            }
        }
        scatter_sym(&mut a, &cells, &mut local)
    })?;
    SpdMatrix::new(
        a,
        Some(DofLayout {
            face_res: mesh.face_res(),
            kind: DofKind::Scalar,
        }),
    )
}

/// Per-vertex 2x2 transform from cell `(east, north)` components to element-plane components.
#[inline]
fn plane_transform(mesh: &CubedSphere, c: usize, g: &TriGeom) -> [[f64; 2]; 2] {
    let (e, n) = (mesh.east[c], mesh.north[c]);
    [
        [dot3(g.t1, e), dot3(g.t1, n)],
        [dot3(g.t2, e), dot3(g.t2, n)],
    ]
}

/// Strain-rate rows `(e11, e22, 2 e12)` and divergence row for one element, in cell components.
/// Returns `(b, div)` with `b[r][k]`, `div[k]` for local dof `k = 2 * vertex + component`.
fn sheet_element_rows(
    mesh: &CubedSphere,
    cells: [u32; 3],
    g: &TriGeom,
) -> ([[f64; 6]; 3], [f64; 6]) {
    let mut b = [[0.0; 6]; 3];
    let mut div = [0.0; 6];
    for a in 0..3 {
        let t = plane_transform(mesh, cells[a] as usize, g);
        let [gx, gy] = g.grad[a];
        for comp in 0..2 {
            // In-plane components of a unit cell-component velocity.
            let u = t[0][comp];
            let v = t[1][comp];
            let k = 2 * a + comp;
            b[0][k] = gx * u;
            b[1][k] = gy * v;
            b[2][k] = gy * u + gx * v;
            div[k] = gx * u + gy * v;
        }
    }
    (b, div)
}

/// Viscous thin-sheet operator in local `(east, north)` velocity unknowns.
///
/// - `eta_bar`: depth-integrated viscosity per cell (Pa s m), `> 0`.
/// - `basal_drag_cb`: basal drag coefficient per cell (Pa s / m), `>= 0`. Any positive drag
///   makes the operator strictly positive definite; zero drag leaves the 3 rigid rotations.
/// - `semi_implicit_thickness_k`: per-cell `k_c = dt * rho_c g (1 - rho_c / rho_m) H_c^2`
///   (Pa s m), `>= 0`. Adds `sum_c k_c (D v)_c^2 / area_c`, i.e. `k (div v)^2` with the cell
///   divergence `D` of `divergence_matrix`. Because the thickness update and the GPE force
///   (`D^T Gamma`) use the same `D`, this is exactly the linearized change of `Gamma` over the
///   step, which is what makes stiff plateaus relax monotonically at macro steps.
///
/// The pattern is the 9/8-entry stencil when every `k_c == 0` and the two-ring stencil
/// otherwise (`D^T D` reaches two rings).
pub fn assemble_viscous_sheet(
    mesh: &CubedSphere,
    eta_bar: &[f64],
    basal_drag_cb: &[f64],
    semi_implicit_thickness_k: &[f64],
) -> DeepTimeResult<SpdMatrix> {
    let n = mesh.cell_count();
    check_field("eta_bar", eta_bar, n, 0.0, true)?;
    check_field("basal_drag_cb", basal_drag_cb, n, 0.0, false)?;
    check_field(
        "semi_implicit_thickness_k",
        semi_implicit_thickness_k,
        n,
        0.0,
        false,
    )?;
    let semi_implicit = semi_implicit_thickness_k.iter().any(|&k| k > 0.0);
    let mut a = if semi_implicit {
        two_ring_pattern(mesh, 2)
    } else {
        stencil_pattern(mesh, 2)
    };
    for_each_dual_triangle(mesh, |cells, w| {
        let g = tri_geom(mesh, cells)?;
        let eta = cells.iter().map(|&c| eta_bar[c as usize]).sum::<f64>() / 3.0;
        let d = [
            [4.0 * eta, 2.0 * eta, 0.0],
            [2.0 * eta, 4.0 * eta, 0.0],
            [0.0, 0.0, eta],
        ];
        let (b, _) = sheet_element_rows(mesh, cells, &g);
        let mut local = [0.0; 36];
        for i in 0..6 {
            for j in 0..6 {
                let mut s = 0.0;
                for r in 0..3 {
                    for q in 0..3 {
                        s += b[r][i] * d[r][q] * b[q][j];
                    }
                }
                local[i * 6 + j] = w * g.area * s;
            }
        }
        let dofs = [
            2 * cells[0],
            2 * cells[0] + 1,
            2 * cells[1],
            2 * cells[1] + 1,
            2 * cells[2],
            2 * cells[2] + 1,
        ];
        scatter_sym(&mut a, &dofs, &mut local)
    })?;
    if semi_implicit {
        let dmat = divergence_matrix(mesh)?;
        let mut local_buf = Vec::new();
        for c in 0..n {
            let k = semi_implicit_thickness_k[c];
            if k == 0.0 {
                continue;
            }
            let (cols, vals) = dmat.row(c);
            let s = k / mesh.area_m2[c];
            let m = cols.len();
            local_buf.resize(m * m, 0.0);
            let local = &mut local_buf[..m * m];
            for i in 0..m {
                for j in 0..m {
                    local[i * m + j] = s * vals[i] * vals[j];
                }
            }
            scatter_sym(&mut a, cols, local)?;
        }
    }
    for c in 0..n {
        let drag = mesh.area_m2[c] * basal_drag_cb[c];
        a.add(2 * c, 2 * c as u32, drag)?;
        a.add(2 * c + 1, (2 * c + 1) as u32, drag)?;
    }
    SpdMatrix::new(
        a,
        Some(DofLayout {
            face_res: mesh.face_res(),
            kind: DofKind::Tangent2,
        }),
    )
}

fn two_ring_pattern(mesh: &CubedSphere, dpc: usize) -> CsrMatrix {
    pattern_from_cells(mesh.cell_count(), dpc, dpc, |c, cells| {
        for &s in mesh.stencil_of(c) {
            cells.extend_from_slice(mesh.stencil_of(s as usize));
        }
        cells.sort_unstable();
        cells.dedup();
    })
}

/// Weak-form force of a depth-integrated GPE field: `F = integral Gamma div(phi)`, the exact
/// adjoint of `cell_divergence_integral` (so `Gamma . Div(v) == F . v`). This is `-grad Gamma`
/// in local `(east, north)` dof layout (N).
pub fn gpe_force_rhs(mesh: &CubedSphere, gamma: &[f64]) -> DeepTimeResult<Vec<f64>> {
    let n = mesh.cell_count();
    check_field("gamma", gamma, n, f64::NEG_INFINITY, true)?;
    let mut f = vec![0.0; 2 * n];
    for_each_dual_triangle(mesh, |cells, w| {
        let g = tri_geom(mesh, cells)?;
        let gm = cells.iter().map(|&c| gamma[c as usize]).sum::<f64>() / 3.0;
        let (_, div) = sheet_element_rows(mesh, cells, &g);
        for a in 0..3 {
            for comp in 0..2 {
                f[2 * cells[a] as usize + comp] += w * g.area * gm * div[2 * a + comp];
            }
        }
        Ok(())
    })?;
    Ok(f)
}

/// Area integral of the discrete divergence attributed to each cell (m^2/s for m/s velocity):
/// the transpose of `gpe_force_rhs`.
pub fn cell_divergence_integral(mesh: &CubedSphere, v: &[f64]) -> DeepTimeResult<Vec<f64>> {
    let n = mesh.cell_count();
    if v.len() != 2 * n {
        return Err(DeepTimeError::invalid_config(format!(
            "cell_divergence_integral: {} values for {} dofs",
            v.len(),
            2 * n
        )));
    }
    let mut out = vec![0.0; n];
    for_each_dual_triangle(mesh, |cells, w| {
        let g = tri_geom(mesh, cells)?;
        let (_, div) = sheet_element_rows(mesh, cells, &g);
        let mut d = 0.0;
        for a in 0..3 {
            for comp in 0..2 {
                d += div[2 * a + comp] * v[2 * cells[a] as usize + comp];
            }
        }
        for &c in &cells {
            out[c as usize] += w * g.area * d / 3.0;
        }
        Ok(())
    })?;
    Ok(out)
}

/// Lumped body force: `area * f` in local dof layout, for per-cell tangential traction
/// `(east, north)` (Pa).
pub fn body_force_rhs(mesh: &CubedSphere, traction: &[[f64; 2]]) -> DeepTimeResult<Vec<f64>> {
    if traction.len() != mesh.cell_count() {
        return Err(DeepTimeError::invalid_config(
            "body_force_rhs: length mismatch",
        ));
    }
    let mut out = Vec::with_capacity(2 * traction.len());
    for (c, t) in traction.iter().enumerate() {
        out.push(mesh.area_m2[c] * t[0]);
        out.push(mesh.area_m2[c] * t[1]);
    }
    Ok(out)
}

/// Rigid-rotation velocity `omega x r` (m/s for omega in rad/s) in local dof layout.
pub fn rigid_rotation_field(mesh: &CubedSphere, omega: [f64; 3]) -> Vec<f64> {
    let r = mesh.radius_m();
    let mut out = Vec::with_capacity(2 * mesh.cell_count());
    for c in 0..mesh.cell_count() {
        let v = cross3(omega, scale3(mesh.pos[c], r));
        let t = mesh.tangent_from_3d(c, v);
        out.push(t[0]);
        out.push(t[1]);
    }
    out
}

/// Most neighbors a stencil has (stencil minus the cell itself).
const MAX_NBRS: usize = STENCIL_WIDTH - 1;

/// Local quadratic fit at one cell: Hessian rows and weighted fit-residual rows over the
/// cell's stencil (self first). Fixed-size so a fit never touches the heap; only the first
/// `len` columns and `len - 1` residual rows are meaningful (the rest stay zero).
pub(crate) struct CellFit {
    /// Stencil length `len` (self included).
    pub len: usize,
    /// Rows `(w_xx, w_yy, 2 w_xy)` over stencil values (1/m^2).
    pub hess: [[f64; STENCIL_WIDTH]; 3],
    /// Weighted residual rows (`len - 1` rows over `len` stencil values), dimensionless.
    pub resid: [[f64; STENCIL_WIDTH]; MAX_NBRS],
    pub spacing_m: f64,
}

impl CellFit {
    /// The `len - 1` meaningful residual rows.
    #[inline]
    pub fn resid_rows(&self) -> &[[f64; STENCIL_WIDTH]] {
        &self.resid[..self.len - 1]
    }
}

/// Solves the 5x5 SPD system `n x = rhs` for several right-hand sides via Cholesky, with an
/// explicit relative pivot check.
fn chol5(n: &mut [[f64; 5]; 5], cell: usize) -> DeepTimeResult<()> {
    let maxd = (0..5).map(|i| n[i][i]).fold(0.0, f64::max);
    for j in 0..5 {
        let mut d = n[j][j];
        for k in 0..j {
            d -= n[j][k] * n[j][k];
        }
        if d.is_nan() || d <= 1e-12 * maxd {
            return Err(DeepTimeError::numerical_divergence(
                "solver.bending_fit",
                0,
                format!("rank-deficient quadratic fit at cell {cell} (pivot {d:e})"),
            ));
        }
        let djj = d.sqrt();
        n[j][j] = djj;
        for i in (j + 1)..5 {
            let mut s = n[i][j];
            for k in 0..j {
                s -= n[i][k] * n[j][k];
            }
            n[i][j] = s / djj;
        }
    }
    Ok(())
}

fn chol5_solve(l: &[[f64; 5]; 5], b: &mut [f64; 5]) {
    for i in 0..5 {
        let mut s = b[i];
        for k in 0..i {
            s -= l[i][k] * b[k];
        }
        b[i] = s / l[i][i];
    }
    for i in (0..5).rev() {
        let mut s = b[i];
        for k in (i + 1)..5 {
            s -= l[k][i] * b[k];
        }
        b[i] = s / l[i][i];
    }
}

pub(crate) fn cell_quadratic_fit(mesh: &CubedSphere, c: usize) -> DeepTimeResult<CellFit> {
    let st = mesh.stencil_of(c);
    let len = st.len();
    let m = len - 1;
    let h = mesh.cell_spacing_m(c);
    let r = mesh.radius_m();
    let (pc, e, no) = (mesh.pos[c], mesh.east[c], mesh.north[c]);
    // Log-map coordinates of the neighbors, scaled by h.
    let mut rows = [[0.0; 5]; MAX_NBRS];
    let mut wts = [0.0; MAX_NBRS];
    for (k, &s) in st[1..].iter().enumerate() {
        let p = mesh.pos[s as usize];
        let ang = geodesic_angle(pc, p);
        let t = sub3(p, scale3(pc, dot3(p, pc)));
        let tn = norm3(t);
        let (x, y) = (
            r * ang * dot3(t, e) / tn / h,
            r * ang * dot3(t, no) / tn / h,
        );
        rows[k] = [x, y, 0.5 * x * x, x * y, 0.5 * y * y];
        wts[k] = 1.0 / (x * x + y * y);
    }
    let (rows, wts) = (&rows[..m], &mut wts[..m]);
    let wsum: f64 = wts.iter().sum();
    for w in wts.iter_mut() {
        *w /= wsum;
    }
    let wts: &[f64] = wts;
    let mut nmat = [[0.0; 5]; 5];
    for (row, w) in rows.iter().zip(wts) {
        for i in 0..5 {
            for j in 0..5 {
                nmat[i][j] += w * row[i] * row[j];
            }
        }
    }
    chol5(&mut nmat, c)?;
    // G = N^-1 M^T W, column k for neighbor k.
    let mut gcols = [[0.0; 5]; MAX_NBRS];
    for ((row, w), b) in rows.iter().zip(wts).zip(gcols.iter_mut()) {
        for i in 0..5 {
            b[i] = w * row[i];
        }
        chol5_solve(&nmat, b);
    }
    let gcols = &gcols[..m];
    let inv_h2 = 1.0 / (h * h);
    let mut hess = [[0.0; STENCIL_WIDTH]; 3];
    for (k, g) in gcols.iter().enumerate() {
        let vals = [g[2] * inv_h2, g[4] * inv_h2, 2.0 * g[3] * inv_h2];
        for q in 0..3 {
            hess[q][k + 1] = vals[q];
            hess[q][0] -= vals[q];
        }
    }
    // Residual rows: sqrt(w_i) * ((I - M G) delta)_i with delta = w_nbr - w_self.
    let mut resid = [[0.0; STENCIL_WIDTH]; MAX_NBRS];
    for i in 0..m {
        let sw = wts[i].sqrt();
        for (k, g) in gcols.iter().enumerate() {
            let mut mg = 0.0;
            for q in 0..5 {
                mg += rows[i][q] * g[q];
            }
            let p = if i == k { 1.0 - mg } else { -mg };
            resid[i][k + 1] = sw * p;
            resid[i][0] -= sw * p;
        }
    }
    Ok(CellFit {
        len,
        hess,
        resid,
        spacing_m: h,
    })
}

/// Residual-stabilized SPD bending operator
/// `sum_c area_c H_c^T C_c H_c + c_s D_c area_c / h_c^4 R_c^T R_c + diag(area_c K_c)`.
///
/// - `rigidity_d`: flexural rigidity per cell (N m), `>= 0`.
/// - `restoring_k`: Winkler restoring stiffness per cell (Pa/m), `>= 0` (strict SPD when every
///   cell is `> 0`; with `K = 0` the kernel is the constants).
/// - `stab_cs`: dimensionless fit-residual stabilization, `>= 0`.
pub fn assemble_bending_operator(
    mesh: &CubedSphere,
    rigidity_d: &[f64],
    restoring_k: &[f64],
    stab_cs: f64,
) -> DeepTimeResult<SpdMatrix> {
    let n = mesh.cell_count();
    check_field("rigidity_d", rigidity_d, n, 0.0, false)?;
    check_field("restoring_k", restoring_k, n, 0.0, false)?;
    if !(stab_cs.is_finite() && stab_cs >= 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "stab_cs must be finite >= 0, got {stab_cs}"
        )));
    }
    let mut a = two_ring_pattern(mesh, 1);
    let nu = PLATE_POISSON_RATIO;
    let mut local_buf = [0.0; STENCIL_WIDTH * STENCIL_WIDTH];
    for c in 0..n {
        let fit = cell_quadratic_fit(mesh, c)?;
        let st = mesh.stencil_of(c);
        let len = st.len();
        let d = rigidity_d[c];
        let area = mesh.area_m2[c];
        let cm = [
            [d, nu * d, 0.0],
            [nu * d, d, 0.0],
            [0.0, 0.0, 0.5 * (1.0 - nu) * d],
        ];
        let stab = stab_cs * d * area / fit.spacing_m.powi(4);
        let local = &mut local_buf[..len * len];
        for i in 0..len {
            for j in 0..len {
                let mut s = 0.0;
                for p in 0..3 {
                    for q in 0..3 {
                        s += fit.hess[p][i] * cm[p][q] * fit.hess[q][j];
                    }
                }
                let mut rr = 0.0;
                for row in fit.resid_rows() {
                    rr += row[i] * row[j];
                }
                local[i * len + j] = area * s + stab * rr;
            }
        }
        local[0] += area * restoring_k[c];
        scatter_sym(&mut a, st, local)?;
    }
    SpdMatrix::new(
        a,
        Some(DofLayout {
            face_res: mesh.face_res(),
            kind: DofKind::Scalar,
        }),
    )
}

/// Sparse cell-divergence-integral operator `D` (`cells x 2 cells`): `(D v)_c` equals
/// `cell_divergence_integral(v)[c]` and `D^T Gamma` equals `gpe_force_rhs(Gamma)`.
pub fn divergence_matrix(mesh: &CubedSphere) -> DeepTimeResult<CsrMatrix> {
    let mut d = stencil_pattern_rect(mesh, 1, 2);
    for_each_dual_triangle(mesh, |cells, w| {
        let g = tri_geom(mesh, cells)?;
        let (_, div) = sheet_element_rows(mesh, cells, &g);
        for &c in &cells {
            for a in 0..3 {
                for comp in 0..2 {
                    d.add(
                        c as usize,
                        2 * cells[a] + comp as u32,
                        w * g.area * div[2 * a + comp] / 3.0,
                    )?;
                }
            }
        }
        Ok(())
    })?;
    Ok(d)
}
