// SPDX-License-Identifier: MPL-2.0
//! Engine 2: conservative ordered-sweep transport on oriented primal edges.
//!
//! - Divergence-free transports come from a streamfunction on primal vertices: the flux through
//!   an edge is the difference of `psi` at its endpoints, so each cell's outward fluxes telescope
//!   around its boundary and sum to zero to machine precision. A constant `psi` along a coast
//!   gives exactly zero flux through it.
//! - Tracer amounts are updated by one fixed-order sweep over the edge list in which every
//!   exchange is subtracted from one cell and added to the other, so the global amount is
//!   conserved to summation rounding, including across cube edges and corners.
//! - Explicit physical diffusion uses the same oriented edges with the positive two-point metric
//!   weight `k L / d`. Positivity (upwind CFL plus diffusion) is a numerical stability bound:
//!   a step that violates it is an explicit error that reports the largest stable `dt`.
//! - Divergent (sinking/upwelling) closures are solved per connected wet basin as Neumann
//!   problems: each basin must have zero integrated source (checked, never patched), and each
//!   basin gets its own gauge pin.
#![allow(clippy::needless_range_loop)] // Index loops mirror the matrix notation.

use super::pcg::{LinearSolver, PreconditionerKind, SolveReport, SolverConfig};
use super::sparse::{CsrMatrix, SpdMatrix};
use crate::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Marker for dry cells in `WetBasins::basin_of`.
pub const NO_BASIN: u32 = u32::MAX;

fn check_len(name: &str, got: usize, want: usize) -> DeepTimeResult<()> {
    if got != want {
        return Err(DeepTimeError::invalid_config(format!(
            "{name}: {got} values, expected {want}"
        )));
    }
    Ok(())
}

/// Edge fluxes `psi[verts[1]] - psi[verts[0]]` (positive from `cells[0]` to `cells[1]`).
pub fn edge_fluxes_from_streamfunction(
    mesh: &CubedSphere,
    psi_vertex: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    check_len("psi_vertex", psi_vertex.len(), mesh.vertices.len())?;
    if let Some(i) = psi_vertex.iter().position(|v| !v.is_finite()) {
        return Err(DeepTimeError::invalid_config(format!(
            "non-finite streamfunction at vertex {i}"
        )));
    }
    Ok(mesh
        .edges
        .iter()
        .map(|e| psi_vertex[e.verts[1] as usize] - psi_vertex[e.verts[0] as usize])
        .collect())
}

/// Net outward flux of each cell for oriented `edge_flux`.
pub fn cell_net_outflow(mesh: &CubedSphere, edge_flux: &[f64]) -> DeepTimeResult<Vec<f64>> {
    check_len("edge_flux", edge_flux.len(), mesh.edges.len())?;
    Ok(mesh
        .cell_edges
        .iter()
        .zip(&mesh.cell_edge_sign)
        .map(|(es, ss)| {
            let mut s = 0.0;
            for k in 0..4 {
                s += ss[k] * edge_flux[es[k] as usize];
            }
            s
        })
        .collect())
}

/// Two-point metric weight `k_harm * L / d` of every edge for per-cell coefficient `k`.
pub fn edge_metric_weights(mesh: &CubedSphere, k_cell: &[f64]) -> DeepTimeResult<Vec<f64>> {
    check_len("k_cell", k_cell.len(), mesh.cell_count())?;
    if let Some(i) = k_cell.iter().position(|v| !(v.is_finite() && *v >= 0.0)) {
        return Err(DeepTimeError::invalid_config(format!(
            "edge coefficient must be finite >= 0 (cell {i} = {})",
            k_cell[i]
        )));
    }
    Ok(mesh
        .edges
        .iter()
        .map(|e| {
            let (a, b) = (k_cell[e.cells[0] as usize], k_cell[e.cells[1] as usize]);
            let harm = if a > 0.0 && b > 0.0 {
                2.0 * a * b / (a + b)
            } else {
                0.0
            };
            harm * e.length_m / e.center_dist_m
        })
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransportStepReport {
    pub amount_before: f64,
    pub amount_after: f64,
    /// Largest `dt * (outflow + diffusion weight) / area` over cells (must be `<= 1`).
    pub max_courant: f64,
}

/// One explicit upwind advection plus two-point diffusion step of tracer amounts (e.g. kg).
///
/// - `amount`: tracer amount per cell, updated in place.
/// - `edge_flux_m2_s`: oriented areal transport through each edge (m^2/s; velocity times edge
///   length for a depth-integrated areal density).
/// - `diffusivity_m2_s`: per-cell diffusivity; edges use the harmonic mean (zero at dry cells).
pub fn advect_diffuse_step(
    mesh: &CubedSphere,
    amount: &mut [f64],
    edge_flux_m2_s: &[f64],
    diffusivity_m2_s: &[f64],
    dt_s: f64,
) -> DeepTimeResult<TransportStepReport> {
    let n = mesh.cell_count();
    check_len("amount", amount.len(), n)?;
    check_len("edge_flux", edge_flux_m2_s.len(), mesh.edges.len())?;
    if !(dt_s.is_finite() && dt_s >= 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "transport dt must be finite >= 0, got {dt_s}"
        )));
    }
    if let Some(i) = edge_flux_m2_s.iter().position(|v| !v.is_finite()) {
        return Err(DeepTimeError::invalid_config(format!(
            "non-finite edge flux at edge {i}"
        )));
    }
    let wdiff = edge_metric_weights(mesh, diffusivity_m2_s)?;
    // Positivity bound per cell.
    let mut out_rate = vec![0.0f64; n];
    for (e, edge) in mesh.edges.iter().enumerate() {
        let q = edge_flux_m2_s[e];
        let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
        if q > 0.0 {
            out_rate[a] += q;
        } else {
            out_rate[b] -= q;
        }
        out_rate[a] += wdiff[e];
        out_rate[b] += wdiff[e];
    }
    let mut max_courant = 0.0f64;
    let mut worst_dt = f64::INFINITY;
    for c in 0..n {
        max_courant = max_courant.max(dt_s * out_rate[c] / mesh.area_m2[c]);
        if out_rate[c] > 0.0 {
            worst_dt = worst_dt.min(mesh.area_m2[c] / out_rate[c]);
        }
    }
    if max_courant > 1.0 {
        return Err(DeepTimeError::numerical_divergence(
            "transport.sweep",
            0,
            format!(
                "explicit transport step violates positivity bound: courant {max_courant:.4} > 1 \
                 (largest stable dt = {worst_dt:e} s)"
            ),
        ));
    }
    let amount_before: f64 = amount.iter().sum();
    let density: Vec<f64> = amount
        .iter()
        .zip(&mesh.area_m2)
        .map(|(m, a)| m / a)
        .collect();
    let mut delta = vec![0.0f64; n];
    for (e, edge) in mesh.edges.iter().enumerate() {
        let (a, b) = (edge.cells[0] as usize, edge.cells[1] as usize);
        let q = edge_flux_m2_s[e];
        let upwind = if q > 0.0 { density[a] } else { density[b] };
        let f = dt_s * (q * upwind + wdiff[e] * (density[a] - density[b]));
        delta[a] -= f;
        delta[b] += f;
    }
    for (m, d) in amount.iter_mut().zip(&delta) {
        *m += d;
    }
    let amount_after: f64 = amount.iter().sum();
    if !amount_after.is_finite() {
        return Err(DeepTimeError::numerical_divergence(
            "transport.sweep",
            0,
            "tracer amount became non-finite",
        ));
    }
    Ok(TransportStepReport {
        amount_before,
        amount_after,
        max_courant,
    })
}

/// Connected components of wet cells through shared primal edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WetBasins {
    /// Basin id per cell, `NO_BASIN` for dry cells. Ids are ordered by smallest member cell.
    pub basin_of: Vec<u32>,
    /// Member cells of each basin, ascending; the first is the basin's gauge cell.
    pub cells: Vec<Vec<u32>>,
}

impl WetBasins {
    #[inline]
    pub fn count(&self) -> usize {
        self.cells.len()
    }
}

/// Labels connected wet basins (edge adjacency, deterministic BFS from ascending seeds).
pub fn connected_wet_basins(mesh: &CubedSphere, wet: &[bool]) -> DeepTimeResult<WetBasins> {
    let n = mesh.cell_count();
    check_len("wet", wet.len(), n)?;
    let mut basin_of = vec![NO_BASIN; n];
    let mut cells = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    for seed in 0..n {
        if !wet[seed] || basin_of[seed] != NO_BASIN {
            continue;
        }
        let id = cells.len() as u32;
        let mut members = Vec::new();
        basin_of[seed] = id;
        queue.push_back(seed);
        while let Some(c) = queue.pop_front() {
            members.push(c as u32);
            for &e in &mesh.cell_edges[c] {
                let edge = mesh.edges[e as usize];
                let o = if edge.cells[0] as usize == c {
                    edge.cells[1]
                } else {
                    edge.cells[0]
                } as usize;
                if wet[o] && basin_of[o] == NO_BASIN {
                    basin_of[o] = id;
                    queue.push_back(o);
                }
            }
        }
        members.sort_unstable();
        cells.push(members);
    }
    Ok(WetBasins { basin_of, cells })
}

/// Integrated source per basin.
pub fn basin_source_totals(basins: &WetBasins, source: &[f64]) -> Vec<f64> {
    basins
        .cells
        .iter()
        .map(|m| m.iter().map(|&c| source[c as usize]).sum())
        .collect()
}

/// Closes cell sinks/sources basin by basin: each basin's integrated `sink_m3_s` is returned as
/// area-weighted compensating upwelling inside the same basin (never across a dry divide).
pub fn per_basin_upwelling_closure(
    mesh: &CubedSphere,
    basins: &WetBasins,
    sink_m3_s: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    check_len("sink_m3_s", sink_m3_s.len(), mesh.cell_count())?;
    let mut out = sink_m3_s.to_vec();
    for (c, &b) in basins.basin_of.iter().enumerate() {
        if b == NO_BASIN && sink_m3_s[c] != 0.0 {
            return Err(DeepTimeError::conservation_violation(
                "transport.basin_closure",
                0,
                format!("non-zero source {} at dry cell {c}", sink_m3_s[c]),
            ));
        }
    }
    for members in &basins.cells {
        let total: f64 = members.iter().map(|&c| sink_m3_s[c as usize]).sum();
        let area: f64 = members.iter().map(|&c| mesh.area_m2[c as usize]).sum();
        for &c in members {
            out[c as usize] -= total * mesh.area_m2[c as usize] / area;
        }
    }
    Ok(out)
}

/// Per-basin Neumann solution: potential and the oriented edge fluxes it implies.
#[derive(Clone, Debug)]
pub struct NeumannSolution {
    /// Potential per cell (gauge 0 at each basin's first cell; 0 on dry cells).
    pub potential: Vec<f64>,
    /// Oriented edge fluxes `w (phi_a - phi_b)` (zero on any edge touching a dry cell).
    pub edge_flux: Vec<f64>,
    pub report: SolveReport,
    /// Largest per-cell `|net outflow - source|` relative to `max |source|`.
    pub max_rel_residual: f64,
}

/// Solves `sum_out w (phi_c - phi_o) = source_c` on every connected wet basin.
///
/// Every basin must satisfy `|sum source| <= 1e-12 * sum |source|`; otherwise this returns
/// `ConservationViolation` naming the basin (a global-only balance is not enough).
pub fn solve_basin_neumann(
    mesh: &CubedSphere,
    basins: &WetBasins,
    source_m3_s: &[f64],
    conductance: &[f64],
    config: &SolverConfig,
) -> DeepTimeResult<NeumannSolution> {
    let n = mesh.cell_count();
    check_len("source_m3_s", source_m3_s.len(), n)?;
    check_len("basin_of", basins.basin_of.len(), n)?;
    if let Some(i) = source_m3_s.iter().position(|v| !v.is_finite()) {
        return Err(DeepTimeError::invalid_config(format!(
            "non-finite source at cell {i}"
        )));
    }
    for (c, &b) in basins.basin_of.iter().enumerate() {
        if b == NO_BASIN && source_m3_s[c] != 0.0 {
            return Err(DeepTimeError::conservation_violation(
                "transport.basin_neumann",
                0,
                format!("non-zero source {} at dry cell {c}", source_m3_s[c]),
            ));
        }
    }
    for (b, members) in basins.cells.iter().enumerate() {
        let total: f64 = members.iter().map(|&c| source_m3_s[c as usize]).sum();
        let scale: f64 = members.iter().map(|&c| source_m3_s[c as usize].abs()).sum();
        if total.abs() > 1e-12 * scale {
            return Err(DeepTimeError::conservation_violation(
                "transport.basin_neumann",
                0,
                format!(
                    "basin {b} ({} cells) has incompatible net source {total:e} m^3/s \
                     (|sources| = {scale:e}); a Neumann problem needs zero net source per basin",
                    members.len()
                ),
            ));
        }
    }
    let w = edge_metric_weights(mesh, conductance)?;
    // Unknowns: wet cells that are not a basin's gauge cell.
    let mut dof_of = vec![u32::MAX; n];
    let mut cell_of_dof = Vec::new();
    for members in &basins.cells {
        for &c in &members[1..] {
            dof_of[c as usize] = cell_of_dof.len() as u32;
            cell_of_dof.push(c);
        }
    }
    let ndof = cell_of_dof.len();
    let mut rows: Vec<Vec<u32>> = vec![Vec::new(); ndof];
    for (d, &c) in cell_of_dof.iter().enumerate() {
        rows[d].push(d as u32);
        for &e in &mesh.cell_edges[c as usize] {
            let edge = mesh.edges[e as usize];
            for &o in &edge.cells {
                let od = dof_of[o as usize];
                if o != c && od != u32::MAX {
                    rows[d].push(od);
                }
            }
        }
    }
    let mut a = CsrMatrix::from_pattern(ndof, ndof, rows);
    for (e, edge) in mesh.edges.iter().enumerate() {
        let (ca, cb) = (edge.cells[0] as usize, edge.cells[1] as usize);
        if basins.basin_of[ca] == NO_BASIN || basins.basin_of[cb] == NO_BASIN {
            continue;
        }
        let (da, db) = (dof_of[ca], dof_of[cb]);
        if da != u32::MAX {
            a.add(da as usize, da, w[e])?;
        }
        if db != u32::MAX {
            a.add(db as usize, db, w[e])?;
        }
        if da != u32::MAX && db != u32::MAX {
            a.add(da as usize, db, -w[e])?;
            a.add(db as usize, da, -w[e])?;
        }
    }
    let spd = SpdMatrix::new(a, None)?;
    let rhs: Vec<f64> = cell_of_dof
        .iter()
        .map(|&c| source_m3_s[c as usize])
        .collect();
    let mut cfg = config.clone();
    if cfg.preconditioner == PreconditionerKind::CoarseGridGalerkin {
        return Err(DeepTimeError::invalid_config(
            "basin Neumann operator has no mesh layout; use Jacobi or SSOR",
        ));
    }
    if cfg.stage.is_empty() {
        cfg.stage = "transport.basin_neumann".to_string();
    }
    let (phi_dof, report) = LinearSolver::new(cfg).solve(&spd, &rhs, None)?;
    let mut potential = vec![0.0; n];
    for (d, &c) in cell_of_dof.iter().enumerate() {
        potential[c as usize] = phi_dof[d];
    }
    let mut edge_flux = vec![0.0; mesh.edges.len()];
    for (e, edge) in mesh.edges.iter().enumerate() {
        let (ca, cb) = (edge.cells[0] as usize, edge.cells[1] as usize);
        if basins.basin_of[ca] != NO_BASIN && basins.basin_of[cb] != NO_BASIN {
            edge_flux[e] = w[e] * (potential[ca] - potential[cb]);
        }
    }
    let net = cell_net_outflow(mesh, &edge_flux)?;
    let smax = source_m3_s.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let max_rel_residual = if smax > 0.0 {
        net.iter()
            .zip(source_m3_s)
            .map(|(a, b)| (a - b).abs() / smax)
            .fold(0.0, f64::max)
    } else {
        0.0
    };
    if max_rel_residual > 1e-6 {
        return Err(DeepTimeError::conservation_violation(
            "transport.basin_neumann",
            0,
            format!("Neumann flux residual {max_rel_residual:e} exceeds 1e-6"),
        ));
    }
    Ok(NeumannSolution {
        potential,
        edge_flux,
        report,
        max_rel_residual,
    })
}
