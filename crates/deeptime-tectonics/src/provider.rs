// SPDX-License-Identifier: MPL-2.0
//! The `TectonicProvider` seam (D-01): one shared `TectonicState` / `BoundaryState` output
//! contract consumed by every downstream stage, the single `classify_boundaries` authority, the
//! persistent boundary-segment tracker that feeds the namespaced `EventLog`, and the prescribed
//! Euler-pole `KinematicFixture` that unblocks M2 through M6 without running the sheet solver.
#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::grad::{GradientOperator, strain_invariant, strain_of, sym_eigen};
use crate::slab::SlabState;
use deeptime_kernel::mesh::{CubedSphere, cross3, dot3, norm3, scale3};
use deeptime_kernel::solver::cell_divergence_integral;
use deeptime_model::{CausalEvent, DeepTimeError, DeepTimeResult, SimEra, StableId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Per-cell plate-boundary class. Classes are diagnostics of the deforming sheet, never inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BoundaryClass {
    Interior,
    Ridge,
    Trench,
    Transform,
    CollisionOrogen,
    Rift,
}

impl BoundaryClass {
    pub const ALL: [Self; 6] = [
        Self::Interior,
        Self::Ridge,
        Self::Trench,
        Self::Transform,
        Self::CollisionOrogen,
        Self::Rift,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Interior => "interior",
            Self::Ridge => "ridge",
            Self::Trench => "trench",
            Self::Transform => "transform",
            Self::CollisionOrogen => "collision_orogen",
            Self::Rift => "rift",
        }
    }

    fn code(self) -> u8 {
        self as u8
    }
}

/// One connected run of same-class boundary cells with a persistent identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoundarySegment {
    pub id: StableId,
    pub class: BoundaryClass,
    /// Member cells in ascending order.
    pub cells: Vec<u32>,
    /// Along-strike length (m), the sum of the member cells' `line_length_m`.
    pub length_m: f64,
    /// Length-weighted mean convergence rate (m/s, negative when opening).
    pub mean_convergence_m_s: f64,
    /// Epoch at which this identity first appeared.
    pub born_epoch: u64,
}

/// The single boundary classification consumed by flexure, hydrology, structure, minerals,
/// mantle and the ledger. Per-cell vectors are indexed by mesh cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoundaryState {
    pub class: Vec<BoundaryClass>,
    /// Unit boundary normal (3D, tangent). Zero for `Interior` cells.
    pub normal: Vec<[f64; 3]>,
    /// Cells on the `-normal` and `+normal` sides (the cell itself for `Interior`).
    pub side_cells: Vec<[u32; 2]>,
    /// Normal convergence rate across the boundary (m/s): positive closing, negative opening.
    pub convergence_m_s: Vec<f64>,
    /// Signed boundary-parallel slip rate (m/s) along `normal x radial`.
    pub slip_m_s: Vec<f64>,
    /// Obliquity of the relative motion to the boundary normal (rad, 0 = orthogonal).
    pub obliquity_rad: Vec<f64>,
    /// Along-strike boundary length attributed to the cell (m); zero for `Interior`.
    pub line_length_m: Vec<f64>,
    /// Local slab line state (kg/m^2) read from `S(x)` (stencil maximum).
    pub slab_kg_m2: Vec<f64>,
    /// Subduction polarity (3D unit, pointing from the subducting toward the overriding plate)
    /// derived from `S(x)`; zero where no slab exists.
    pub polarity: Vec<[f64; 3]>,
    /// Index into `segments`, or `NO_SEGMENT`.
    pub segment_of_cell: Vec<u32>,
    pub segments: Vec<BoundarySegment>,
    /// Strain-rate threshold used to mark boundary cells (s^-1).
    pub boundary_threshold_s: f64,
}

impl BoundaryState {
    pub const NO_SEGMENT: u32 = u32::MAX;

    /// Total along-strike length of one class (m).
    pub fn class_length_m(&self, class: BoundaryClass) -> f64 {
        self.class
            .iter()
            .zip(&self.line_length_m)
            .filter(|(c, _)| **c == class)
            .map(|(_, l)| *l)
            .sum()
    }

    /// Length share of each non-interior class (sums to 1 when any boundary exists).
    pub fn class_length_shares(&self) -> BTreeMap<BoundaryClass, f64> {
        let total: f64 = self.line_length_m.iter().sum();
        BoundaryClass::ALL[1..]
            .iter()
            .map(|&c| {
                let share = if total > 0.0 {
                    self.class_length_m(c) / total
                } else {
                    0.0
                };
                (c, share)
            })
            .collect()
    }

    pub fn count(&self, class: BoundaryClass) -> usize {
        self.class.iter().filter(|c| **c == class).count()
    }
}

/// The time-indexed tectonic output of one accepted epoch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TectonicState {
    pub epoch: u64,
    pub sim_time_s: f64,
    /// Mantle-frame tangent velocity, local east component (m/s).
    pub v_east_m_s: Vec<f64>,
    /// Mantle-frame tangent velocity, local north component (m/s).
    pub v_north_m_s: Vec<f64>,
    /// Conservative cell divergence `div_s v` (1/s), the same operator as the thickness update.
    pub div_v_s: Vec<f64>,
    /// Strain-rate second invariant (1/s).
    pub eps_ii_s: Vec<f64>,
    pub boundaries: BoundaryState,
    /// Namespaced causal events emitted at this epoch (segment births and endings).
    pub events: Vec<CausalEvent>,
}

impl TectonicState {
    /// Interleaved `(east, north)` velocity dofs in kernel layout.
    pub fn velocity_dofs(&self) -> Vec<f64> {
        self.v_east_m_s
            .iter()
            .zip(&self.v_north_m_s)
            .flat_map(|(e, n)| [*e, *n])
            .collect()
    }

    pub fn speed_m_s(&self, c: usize) -> f64 {
        self.v_east_m_s[c].hypot(self.v_north_m_s[c])
    }

    /// Checks the contract: lengths match the mesh and every value is finite.
    pub fn validate(&self, mesh: &CubedSphere) -> DeepTimeResult<()> {
        let n = mesh.cell_count();
        let b = &self.boundaries;
        let lens = [
            ("v_east_m_s", self.v_east_m_s.len()),
            ("v_north_m_s", self.v_north_m_s.len()),
            ("div_v_s", self.div_v_s.len()),
            ("eps_ii_s", self.eps_ii_s.len()),
            ("class", b.class.len()),
            ("normal", b.normal.len()),
            ("side_cells", b.side_cells.len()),
            ("convergence_m_s", b.convergence_m_s.len()),
            ("slip_m_s", b.slip_m_s.len()),
            ("obliquity_rad", b.obliquity_rad.len()),
            ("line_length_m", b.line_length_m.len()),
            ("slab_kg_m2", b.slab_kg_m2.len()),
            ("polarity", b.polarity.len()),
            ("segment_of_cell", b.segment_of_cell.len()),
        ];
        for (name, len) in lens {
            if len != n {
                return Err(DeepTimeError::invalid_config(format!(
                    "TectonicState.{name} has {len} entries for {n} cells"
                )));
            }
        }
        let scalars: [(&str, &[f64]); 8] = [
            ("v_east_m_s", &self.v_east_m_s),
            ("v_north_m_s", &self.v_north_m_s),
            ("div_v_s", &self.div_v_s),
            ("eps_ii_s", &self.eps_ii_s),
            ("convergence_m_s", &b.convergence_m_s),
            ("slip_m_s", &b.slip_m_s),
            ("line_length_m", &b.line_length_m),
            ("slab_kg_m2", &b.slab_kg_m2),
        ];
        for (name, vals) in scalars {
            if let Some(i) = vals.iter().position(|v| !v.is_finite()) {
                return Err(DeepTimeError::numerical_divergence(
                    "tectonics.state",
                    self.epoch,
                    format!("TectonicState.{name}[{i}] is not finite"),
                ));
            }
        }
        for (k, seg) in b.segments.iter().enumerate() {
            for &c in &seg.cells {
                if b.segment_of_cell[c as usize] != k as u32 || b.class[c as usize] != seg.class {
                    return Err(DeepTimeError::invalid_config(format!(
                        "segment {k} and cell {c} disagree on membership or class"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// The provider seam. The continuum sheet (`TectonicModel`) and the `KinematicFixture` both
/// implement it; a discrete-fault pivot would too.
pub trait TectonicProvider {
    fn mesh(&self) -> &CubedSphere;
    /// State of the current accepted epoch.
    fn state(&self) -> &TectonicState;
    /// Advances by `dt_s` and returns the new accepted state.
    fn advance(&mut self, dt_s: f64) -> DeepTimeResult<&TectonicState>;
}

/// Diagnostic thresholds of `classify_boundaries`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoundaryParams {
    /// Absolute strain-rate floor of a boundary cell (s^-1).
    pub strain_rate_floor_s: f64,
    /// A boundary cell also exceeds this multiple of the median strain rate.
    pub median_ratio: f64,
    /// Obliquity at and above which a boundary is a transform (rad).
    pub transform_obliquity_rad: f64,
    /// Felsic thickness above which a side counts as continental (m).
    pub continental_felsic_min_m: f64,
}

impl Default for BoundaryParams {
    fn default() -> Self {
        Self {
            strain_rate_floor_s: 5e-17,
            median_ratio: 3.0,
            transform_obliquity_rad: std::f64::consts::FRAC_PI_4,
            continental_felsic_min_m: 5_000.0,
        }
    }
}

impl BoundaryParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let ok = self.strain_rate_floor_s.is_finite()
            && self.strain_rate_floor_s > 0.0
            && self.median_ratio.is_finite()
            && self.median_ratio >= 0.0
            && self.transform_obliquity_rad > 0.0
            && self.transform_obliquity_rad < std::f64::consts::FRAC_PI_2
            && self.continental_felsic_min_m.is_finite()
            && self.continental_felsic_min_m >= 0.0;
        if ok {
            Ok(())
        } else {
            Err(DeepTimeError::invalid_config(format!(
                "invalid BoundaryParams {self:?}"
            )))
        }
    }
}

/// Per-cell strain-rate fields of a velocity field.
#[derive(Clone, Debug, PartialEq)]
pub struct StrainFields {
    pub vel_grad: Vec<[[f64; 2]; 2]>,
    pub strain: Vec<[f64; 3]>,
    pub eps_ii_s: Vec<f64>,
    pub div_v_s: Vec<f64>,
}

impl StrainFields {
    pub fn compute(mesh: &CubedSphere, grad: &GradientOperator, v: &[f64]) -> DeepTimeResult<Self> {
        let vel_grad = grad.velocity_gradient(mesh, v)?;
        let strain: Vec<[f64; 3]> = vel_grad.iter().map(strain_of).collect();
        let eps_ii_s = strain.iter().map(strain_invariant).collect();
        let div_v_s = cell_divergence_integral(mesh, v)?
            .iter()
            .zip(&mesh.area_m2)
            .map(|(d, a)| d / a)
            .collect();
        Ok(Self {
            vel_grad,
            strain,
            eps_ii_s,
            div_v_s,
        })
    }
}

fn to_local(mesh: &CubedSphere, c: usize, v3: [f64; 3]) -> [f64; 2] {
    mesh.tangent_from_3d(c, v3)
}

fn median(vals: &[f64]) -> f64 {
    let mut s = vals.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    if s.is_empty() { 0.0 } else { s[s.len() / 2] }
}

/// The one boundary-classification authority.
///
/// A cell is a boundary when its strain rate exceeds `max(median_ratio * median, floor)`. Its
/// normal is the major axis of the strain-rate-gradient structure tensor over the stencil (the
/// direction across which deformation falls off). Where that tensor vanishes (a uniformly
/// deforming neighbourhood) the normal is the principal strain axis of largest magnitude. The
/// relative velocity is taken between the stencil cells best aligned with `-n` and `+n`; class
/// follows obliquity, sign of convergence, continental sides and `S(x)`.
pub fn classify_boundaries(
    mesh: &CubedSphere,
    grad: &GradientOperator,
    v: &[f64],
    strain: &StrainFields,
    felsic_thickness_m: &[f64],
    slab: &SlabState,
    params: &BoundaryParams,
) -> DeepTimeResult<BoundaryState> {
    params.validate()?;
    let n = mesh.cell_count();
    if v.len() != 2 * n
        || felsic_thickness_m.len() != n
        || strain.eps_ii_s.len() != n
        || slab.s_kg_m2.len() != n
    {
        return Err(DeepTimeError::invalid_config(
            "classify_boundaries: field lengths do not match the mesh",
        ));
    }
    let eps = &strain.eps_ii_s;
    if let Some(i) = eps.iter().position(|e| !e.is_finite()) {
        return Err(DeepTimeError::numerical_divergence(
            "tectonics.classify",
            0,
            format!("strain rate at cell {i} is not finite"),
        ));
    }
    let threshold = (params.median_ratio * median(eps)).max(params.strain_rate_floor_s);
    let is_boundary: Vec<bool> = eps.iter().map(|e| *e > threshold).collect();
    let eps_grad = grad.scalar_gradient(eps)?;
    let continental = |c: usize| felsic_thickness_m[c] >= params.continental_felsic_min_m;

    let mut class = vec![BoundaryClass::Interior; n];
    let mut normal = vec![[0.0; 3]; n];
    let mut side_cells: Vec<[u32; 2]> = (0..n as u32).map(|c| [c, c]).collect();
    let mut convergence = vec![0.0; n];
    let mut slip = vec![0.0; n];
    let mut obliquity = vec![0.0; n];
    let mut slab_local = vec![0.0; n];
    let mut polarity = vec![[0.0; 3]; n];
    for c in 0..n {
        let (pol, s_max) = slab.polarity_at(mesh, c);
        slab_local[c] = s_max;
        if !is_boundary[c] {
            continue;
        }
        // Structure tensor of the strain-rate gradient over the stencil, in c's frame.
        let mut j = [0.0f64; 3];
        let mut add = |g: [f64; 2]| {
            j[0] += g[0] * g[0];
            j[1] += g[1] * g[1];
            j[2] += g[0] * g[1];
        };
        add(eps_grad[c]);
        for &(s, _, _) in grad.neighbors(c) {
            let s = s as usize;
            let g3 = mesh.tangent_to_3d(s, eps_grad[s]);
            add(to_local(mesh, c, g3));
        }
        let (jmin, jmax, jvec) = sym_eigen(&j);
        let nl = if jmax > 0.0 && jmax > jmin * (1.0 + 1e-9) {
            jvec
        } else {
            let (smin, smax, svec) = sym_eigen(&strain.strain[c]);
            if smax.abs() >= smin.abs() {
                svec
            } else {
                [-svec[1], svec[0]]
            }
        };
        let n3 = mesh.tangent_to_3d(c, nl);
        // Stencil cells best aligned with -n and +n.
        let mut best_minus = (f64::INFINITY, c as u32);
        let mut best_plus = (f64::NEG_INFINITY, c as u32);
        for &(s, u, _) in grad.neighbors(c) {
            let a = u[0] * nl[0] + u[1] * nl[1];
            if a > best_plus.0 {
                best_plus = (a, s);
            }
            if a < best_minus.0 {
                best_minus = (a, s);
            }
        }
        let (sm, sp) = (best_minus.1 as usize, best_plus.1 as usize);
        let vm = mesh.tangent_to_3d(sm, [v[2 * sm], v[2 * sm + 1]]);
        let vp = mesh.tangent_to_3d(sp, [v[2 * sp], v[2 * sp + 1]]);
        let dv = to_local(mesh, c, [vp[0] - vm[0], vp[1] - vm[1], vp[2] - vm[2]]);
        let t = [-nl[1], nl[0]];
        let conv = -(dv[0] * nl[0] + dv[1] * nl[1]);
        let sl = dv[0] * t[0] + dv[1] * t[1];
        let obl = sl.abs().atan2(conv.abs());
        let cont_m = continental(sm);
        let cont_p = continental(sp);
        let k = if obl >= params.transform_obliquity_rad {
            BoundaryClass::Transform
        } else if conv < 0.0 {
            if cont_m || cont_p || continental(c) {
                BoundaryClass::Rift
            } else {
                BoundaryClass::Ridge
            }
        } else if cont_m && cont_p {
            BoundaryClass::CollisionOrogen
        } else {
            BoundaryClass::Trench
        };
        class[c] = k;
        normal[c] = n3;
        side_cells[c] = [sm as u32, sp as u32];
        convergence[c] = conv;
        slip[c] = sl;
        obliquity[c] = obl;
        if k == BoundaryClass::Trench {
            polarity[c] = pol;
        }
    }
    // Along-strike length: spacing shared among same-class cells stacked across the normal.
    let mut line_length = vec![0.0; n];
    for c in 0..n {
        if class[c] == BoundaryClass::Interior {
            continue;
        }
        let across = 1 + side_cells[c]
            .iter()
            .filter(|&&s| s as usize != c && class[s as usize] == class[c])
            .count();
        line_length[c] = mesh.cell_spacing_m(c) / across as f64;
    }
    let (segment_of_cell, segments) = segment_components(mesh, &class, &line_length, &convergence);
    Ok(BoundaryState {
        class,
        normal,
        side_cells,
        convergence_m_s: convergence,
        slip_m_s: slip,
        obliquity_rad: obliquity,
        line_length_m: line_length,
        slab_kg_m2: slab_local,
        polarity,
        segment_of_cell,
        segments,
        boundary_threshold_s: threshold,
    })
}

/// Connected components of same-class boundary cells (stencil adjacency, ascending seeds).
/// Identities are left at `StableId::ZERO` for the tracker to assign.
fn segment_components(
    mesh: &CubedSphere,
    class: &[BoundaryClass],
    line_length: &[f64],
    convergence: &[f64],
) -> (Vec<u32>, Vec<BoundarySegment>) {
    let n = class.len();
    let mut seg_of = vec![BoundaryState::NO_SEGMENT; n];
    let mut segments = Vec::new();
    for seed in 0..n {
        if class[seed] == BoundaryClass::Interior || seg_of[seed] != BoundaryState::NO_SEGMENT {
            continue;
        }
        let k = segments.len() as u32;
        let mut cells = vec![seed as u32];
        seg_of[seed] = k;
        let mut head = 0;
        while head < cells.len() {
            let c = cells[head] as usize;
            head += 1;
            for &s in &mesh.stencil_of(c)[1..] {
                let s = s as usize;
                if class[s] == class[seed] && seg_of[s] == BoundaryState::NO_SEGMENT {
                    seg_of[s] = k;
                    cells.push(s as u32);
                }
            }
        }
        cells.sort_unstable();
        let length_m: f64 = cells.iter().map(|&c| line_length[c as usize]).sum();
        let weighted: f64 = cells
            .iter()
            .map(|&c| line_length[c as usize] * convergence[c as usize])
            .sum();
        segments.push(BoundarySegment {
            id: StableId::ZERO,
            class: class[seed],
            cells,
            length_m,
            mean_convergence_m_s: if length_m > 0.0 {
                weighted / length_m
            } else {
                0.0
            },
            born_epoch: 0,
        });
    }
    (seg_of, segments)
}

/// Assigns persistent `StableId`s to boundary segments across epochs and emits the
/// `tectonics.boundary_born.*` / `tectonics.boundary_ended.*` causal events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoundaryTracker {
    seed: u64,
    prev_segment_of_cell: Vec<u32>,
    prev_segments: Vec<BoundarySegment>,
}

impl BoundaryTracker {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            prev_segment_of_cell: Vec::new(),
            prev_segments: Vec::new(),
        }
    }

    /// Inherits the identity of the previous same-class segment with the largest cell overlap
    /// (each previous identity is inherited at most once; ties go to the earlier segment).
    pub fn assign(
        &mut self,
        state: &mut BoundaryState,
        epoch: u64,
        sim_time_s: f64,
    ) -> Vec<CausalEvent> {
        let mut claimed = vec![false; self.prev_segments.len()];
        let mut events = Vec::new();
        for seg in state.segments.iter_mut() {
            let mut overlap: BTreeMap<u32, usize> = BTreeMap::new();
            for &c in &seg.cells {
                if let Some(&p) = self.prev_segment_of_cell.get(c as usize)
                    && p != BoundaryState::NO_SEGMENT
                    && self.prev_segments[p as usize].class == seg.class
                {
                    *overlap.entry(p).or_insert(0) += 1;
                }
            }
            let parent = overlap
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(p, _)| *p);
            match parent {
                Some(p) if !claimed[p as usize] => {
                    claimed[p as usize] = true;
                    seg.id = self.prev_segments[p as usize].id;
                    seg.born_epoch = self.prev_segments[p as usize].born_epoch;
                }
                _ => {
                    let mut key = vec![seg.class.code()];
                    key.extend_from_slice(&seg.cells[0].to_le_bytes());
                    seg.id = StableId::derive("tectonics.boundary_segment", self.seed, epoch, &key);
                    seg.born_epoch = epoch;
                    let causes = parent
                        .map(|p| vec![self.prev_segments[p as usize].id])
                        .unwrap_or_default();
                    events.push(self.event(
                        format!("tectonics.boundary_born.{}", seg.class.slug()),
                        seg,
                        causes,
                        epoch,
                        sim_time_s,
                    ));
                }
            }
        }
        for (k, prev) in self.prev_segments.iter().enumerate() {
            if !claimed[k] {
                events.push(self.event(
                    format!("tectonics.boundary_ended.{}", prev.class.slug()),
                    prev,
                    vec![prev.id],
                    epoch,
                    sim_time_s,
                ));
            }
        }
        self.prev_segment_of_cell = state.segment_of_cell.clone();
        self.prev_segments = state.segments.clone();
        events
    }

    fn event(
        &self,
        kind: String,
        seg: &BoundarySegment,
        causes: Vec<StableId>,
        epoch: u64,
        sim_time_s: f64,
    ) -> CausalEvent {
        let mut key = seg.id.0.to_le_bytes().to_vec();
        key.extend_from_slice(kind.as_bytes());
        CausalEvent {
            stable_id: StableId::derive("tectonics.event", self.seed, epoch, &key),
            kind,
            era: SimEra::DeepTime,
            epoch,
            sim_time_s,
            pos_unit: None,
            causes,
            payload: serde_json::json!({
                "segment": seg.id.0,
                "class": seg.class.slug(),
                "length_m": seg.length_m,
                "mean_convergence_m_s": seg.mean_convergence_m_s,
                "cells": seg.cells.len(),
            }),
        }
    }
}

/// One rigid plate of the kinematic fixture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EulerPlate {
    pub name: String,
    /// Angular velocity vector (rad/s) in the mantle frame.
    pub omega_rad_s: [f64; 3],
}

/// Prescribed Euler-pole velocity field implementing `TectonicProvider` (D-01 kinematic fixture).
///
/// Plates are fixed in the mantle frame and their poles never change, so every epoch carries
/// the same kinematics while segment identities persist; boundary classes come from the same
/// `classify_boundaries` authority as the dynamic sheet.
#[derive(Clone, Debug)]
pub struct KinematicFixture {
    mesh: CubedSphere,
    grad: GradientOperator,
    plate_of_cell: Vec<u16>,
    plates: Vec<EulerPlate>,
    felsic_thickness_m: Vec<f64>,
    slab: SlabState,
    params: BoundaryParams,
    tracker: BoundaryTracker,
    strain: StrainFields,
    state: TectonicState,
}

impl KinematicFixture {
    pub fn new(
        mesh: CubedSphere,
        plate_of_cell: Vec<u16>,
        plates: Vec<EulerPlate>,
        felsic_thickness_m: Vec<f64>,
        slab: SlabState,
        params: BoundaryParams,
        seed: u64,
    ) -> DeepTimeResult<Self> {
        let n = mesh.cell_count();
        if plate_of_cell.len() != n || felsic_thickness_m.len() != n || slab.s_kg_m2.len() != n {
            return Err(DeepTimeError::invalid_config(
                "KinematicFixture: per-cell inputs do not match the mesh",
            ));
        }
        if let Some(c) = plate_of_cell
            .iter()
            .position(|&p| p as usize >= plates.len())
        {
            return Err(DeepTimeError::invalid_config(format!(
                "KinematicFixture: cell {c} references plate {} of {}",
                plate_of_cell[c],
                plates.len()
            )));
        }
        if plates
            .iter()
            .any(|p| p.omega_rad_s.iter().any(|w| !w.is_finite()))
        {
            return Err(DeepTimeError::invalid_config(
                "KinematicFixture: non-finite Euler vector",
            ));
        }
        let grad = GradientOperator::new(&mesh)?;
        let r = mesh.radius_m();
        let mut v = Vec::with_capacity(2 * n);
        for c in 0..n {
            let w = plates[plate_of_cell[c] as usize].omega_rad_s;
            let v3 = cross3(w, scale3(mesh.pos[c], r));
            let t = mesh.tangent_from_3d(c, v3);
            v.extend_from_slice(&t);
        }
        let strain = StrainFields::compute(&mesh, &grad, &v)?;
        let mut boundaries = classify_boundaries(
            &mesh,
            &grad,
            &v,
            &strain,
            &felsic_thickness_m,
            &slab,
            &params,
        )?;
        let mut tracker = BoundaryTracker::new(seed);
        let events = tracker.assign(&mut boundaries, 0, 0.0);
        let state = TectonicState {
            epoch: 0,
            sim_time_s: 0.0,
            v_east_m_s: v.iter().step_by(2).copied().collect(),
            v_north_m_s: v.iter().skip(1).step_by(2).copied().collect(),
            div_v_s: strain.div_v_s.clone(),
            eps_ii_s: strain.eps_ii_s.clone(),
            boundaries,
            events,
        };
        state.validate(&mesh)?;
        Ok(Self {
            mesh,
            grad,
            plate_of_cell,
            plates,
            felsic_thickness_m,
            slab,
            params,
            tracker,
            strain,
            state,
        })
    }

    /// Two hemispheres split by the `x = 0` great circle, spinning in opposite senses about the
    /// polar (`+y`) axis at `rate_m_s` equatorial speed: a ridge along longitude -90 deg and a
    /// trench along longitude +90 deg, where plate 0 (`x > 0`, oceanic) subducts beneath
    /// plate 1. A continental block of `continent_felsic_m` sits on plate 1 behind the trench and
    /// a prescribed slab of `slab_kg_m` line density hangs under the trench.
    pub fn divergent_convergent(
        face_res: u32,
        radius_m: f64,
        rate_m_s: f64,
        continent_felsic_m: f64,
        slab_kg_m: f64,
        seed: u64,
    ) -> DeepTimeResult<Self> {
        let mesh = CubedSphere::new(face_res, radius_m)?;
        let n = mesh.cell_count();
        let w = rate_m_s / radius_m;
        let plates = vec![
            EulerPlate {
                name: "oceanic_east".into(),
                omega_rad_s: [0.0, w, 0.0],
            },
            EulerPlate {
                name: "overriding_west".into(),
                omega_rad_s: [0.0, -w, 0.0],
            },
        ];
        let plate_of_cell: Vec<u16> = mesh
            .pos
            .iter()
            .map(|p| if p[0] > 0.0 { 0 } else { 1 })
            .collect();
        // Trench region: x near 0 on the z < 0 side (longitude +90 deg).
        let h = (4.0 * std::f64::consts::PI / n as f64).sqrt();
        let felsic: Vec<f64> = mesh
            .pos
            .iter()
            .map(|p| {
                let behind = p[0] < -0.5 * h && p[0] > -0.9 && p[2] < 0.0 && p[1].abs() < 0.8;
                if behind { continent_felsic_m } else { 0.0 }
            })
            .collect();
        let mut slab = SlabState::new(n);
        for c in 0..n {
            let p = mesh.pos[c];
            if p[0].abs() < 0.75 * h && p[2] < 0.0 && p[1].abs() < 0.8 {
                slab.s_kg_m2[c] = slab_kg_m / mesh.cell_spacing_m(c);
                // Overriding plate lies toward -x.
                let pol = mesh.tangent_from_3d(c, [-1.0, 0.0, 0.0]);
                let p3 = mesh.tangent_to_3d(c, pol);
                let nn = norm3(p3);
                slab.polarity_dir[c] = scale3(p3, 1.0 / nn);
            }
        }
        Self::new(
            mesh,
            plate_of_cell,
            plates,
            felsic,
            slab,
            BoundaryParams::default(),
            seed,
        )
    }

    /// Two hemispheres split by the equator, spinning in opposite senses about the polar axis:
    /// a pure transform with uniform slip `2 * rate_m_s` along the whole equator.
    pub fn equatorial_transform(
        face_res: u32,
        radius_m: f64,
        rate_m_s: f64,
        seed: u64,
    ) -> DeepTimeResult<Self> {
        let mesh = CubedSphere::new(face_res, radius_m)?;
        let n = mesh.cell_count();
        let w = rate_m_s / radius_m;
        let plates = vec![
            EulerPlate {
                name: "north".into(),
                omega_rad_s: [0.0, w, 0.0],
            },
            EulerPlate {
                name: "south".into(),
                omega_rad_s: [0.0, -w, 0.0],
            },
        ];
        let plate_of_cell = mesh
            .pos
            .iter()
            .map(|p| if p[1] > 0.0 { 0 } else { 1 })
            .collect();
        Self::new(
            mesh,
            plate_of_cell,
            plates,
            vec![0.0; n],
            SlabState::new(n),
            BoundaryParams::default(),
            seed,
        )
    }

    pub fn plates(&self) -> &[EulerPlate] {
        &self.plates
    }

    pub fn plate_of_cell(&self) -> &[u16] {
        &self.plate_of_cell
    }

    pub fn felsic_thickness_m(&self) -> &[f64] {
        &self.felsic_thickness_m
    }

    pub fn slab(&self) -> &SlabState {
        &self.slab
    }

    pub fn gradient(&self) -> &GradientOperator {
        &self.grad
    }

    pub fn strain(&self) -> &StrainFields {
        &self.strain
    }

    /// Prescribed rigid-plate velocity of cell `c` evaluated exactly (3D, m/s).
    pub fn rigid_velocity_3d(&self, c: usize) -> [f64; 3] {
        let w = self.plates[self.plate_of_cell[c] as usize].omega_rad_s;
        cross3(w, scale3(self.mesh.pos[c], self.mesh.radius_m()))
    }

    /// Radial component of the prescribed velocity at `c` (must be zero: tangency check).
    pub fn radial_velocity(&self, c: usize) -> f64 {
        dot3(self.rigid_velocity_3d(c), self.mesh.pos[c])
    }
}

impl TectonicProvider for KinematicFixture {
    fn mesh(&self) -> &CubedSphere {
        &self.mesh
    }

    fn state(&self) -> &TectonicState {
        &self.state
    }

    fn advance(&mut self, dt_s: f64) -> DeepTimeResult<&TectonicState> {
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "KinematicFixture::advance: dt must be finite > 0, got {dt_s}"
            )));
        }
        let v = self.state.velocity_dofs();
        let mut boundaries = classify_boundaries(
            &self.mesh,
            &self.grad,
            &v,
            &self.strain,
            &self.felsic_thickness_m,
            &self.slab,
            &self.params,
        )?;
        let epoch = self.state.epoch + 1;
        let t = self.state.sim_time_s + dt_s;
        let events = self.tracker.assign(&mut boundaries, epoch, t);
        self.state.epoch = epoch;
        self.state.sim_time_s = t;
        self.state.boundaries = boundaries;
        self.state.events = events;
        self.state.validate(&self.mesh)?;
        Ok(&self.state)
    }
}
