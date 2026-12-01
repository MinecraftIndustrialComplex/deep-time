// SPDX-License-Identifier: MPL-2.0
//! Plate identity of the deforming sheet.
//!
//! The continuum sheet has no plates of its own: plates are the stiff regions between the
//! deforming boundary zones that `classify_boundaries` marks. This module recovers them as a
//! diagnostic, never as an input:
//!
//! 1. **Markers.** Every connected run (8-neighbour stencil) of rigid interior cells, `Interior`
//!    cells whose strain rate is at or below the median (the reference `classify_boundaries`
//!    measures boundaries against), seeds one plate.
//! 2. **Watershed.** Every other cell joins the plate that floods it first in order of rising
//!    strain rate, so plates meet along the strain-rate ridges of the boundary zones, also where
//!    a boundary weakens toward the pole of relative motion and the interiors of two plates
//!    would otherwise touch.
//! 3. **Motion.** Each plate carries the rigid rotation `v = omega x r` that best fits
//!    (area-weighted least squares) the sheet velocity over its cells, and the RMS misfit of
//!    that fit: the sheet's plates deform internally, and the misfit says by how much.
//!
//! [`PlateTracker`] keeps plate labels persistent across epochs: a plate inherits the label of
//! the previous plate it overlaps most (each label inherited once), and new plates get fresh
//! labels, so a plate keeps its colour and name while it drifts.

#![allow(clippy::needless_range_loop)] // Index loops mirror the per-cell field notation.

use crate::provider::BoundaryClass;
use deeptime_kernel::mesh::{CubedSphere, cross3, dot3, lat_lon};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Rigid motion and size of one plate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlateMotion {
    /// Plate label: the provisional index from [`partition_plates`], replaced by the persistent
    /// label once [`PlateTracker::assign`] has run.
    pub label: u16,
    /// Member cells.
    pub cells: u32,
    /// Member area (m^2).
    pub area_m2: f64,
    /// Best-fit angular velocity in the mantle frame (rad/s, 3D).
    pub omega_rad_s: [f64; 3],
    /// Area-weighted RMS of `|v - omega x r|` over the member cells (m/s): how rigid the plate
    /// is. Zero for a perfectly rigid plate.
    pub rms_misfit_m_s: f64,
}

impl PlateMotion {
    /// Geocentric `(lat, lon)` of the Euler pole (rad, the mesh's `lat_lon` convention) and
    /// the rotation rate (rad/s). A plate at rest has no pole: `([0, 0], 0)`.
    pub fn euler_pole(&self) -> ([f64; 2], f64) {
        let w = self.omega_rad_s;
        let rate = dot3(w, w).sqrt();
        if rate == 0.0 {
            return ([0.0, 0.0], 0.0);
        }
        let (lat, lon) = lat_lon([w[0] / rate, w[1] / rate, w[2] / rate]);
        ([lat, lon], rate)
    }
}

/// Plate of every cell and the motion of every plate.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlatePartition {
    /// Plate label of every cell (index into `plates` until [`PlateTracker::assign`]).
    pub plate_of_cell: Vec<u16>,
    /// One entry per plate, ordered by label.
    pub plates: Vec<PlateMotion>,
}

impl PlatePartition {
    /// Number of plates.
    pub fn count(&self) -> usize {
        self.plates.len()
    }

    /// Motion of the plate with `label`.
    pub fn plate(&self, label: u16) -> Option<&PlateMotion> {
        self.plates.iter().find(|p| p.label == label)
    }
}

/// Least-squares Euler vector of the cells in `cells`: minimizes
/// `sum_c a_c |omega x r_c - v_c|^2`. A small plate leaves the spin about its own centre poorly
/// constrained, so the normal matrix carries a relative ridge of `1e-6` of its mean diagonal
/// (the same regularization as the initial plate network fit).
fn fit_rotation(mesh: &CubedSphere, v3: &[[f64; 3]], cells: &[usize]) -> DeepTimeResult<[f64; 3]> {
    let r = mesh.radius_m();
    let mut m = [0.0f64; 9];
    let mut b = [0.0f64; 3];
    for &c in cells {
        let a = mesh.area_m2[c];
        let q = mesh.pos[c];
        for i in 0..3 {
            for j in 0..3 {
                let delta = if i == j { 1.0 } else { 0.0 };
                m[3 * i + j] += a * r * r * (delta - q[i] * q[j]);
            }
        }
        let rv = cross3([q[0] * r, q[1] * r, q[2] * r], v3[c]);
        for i in 0..3 {
            b[i] += a * rv[i];
        }
    }
    let ridge = 1e-6 * (m[0] + m[4] + m[8]) / 3.0;
    for i in 0..3 {
        m[4 * i] += ridge;
    }
    solve3(m, b)
}

/// Solves the 3x3 system `m x = b` (row-major) by Cramer's rule.
fn solve3(m: [f64; 9], b: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    let det3 = |a: [f64; 9]| {
        a[0] * (a[4] * a[8] - a[5] * a[7]) - a[1] * (a[3] * a[8] - a[5] * a[6])
            + a[2] * (a[3] * a[7] - a[4] * a[6])
    };
    let d = det3(m);
    if !(d.is_finite() && d != 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "tectonics.plates",
            0,
            "singular plate rotation fit",
        ));
    }
    let mut x = [0.0; 3];
    for (k, xk) in x.iter_mut().enumerate() {
        let mut mk = m;
        for i in 0..3 {
            mk[3 * i + k] = b[i];
        }
        *xk = det3(mk) / d;
    }
    Ok(x)
}

/// Squared misfit `|omega x r_c - v_c|^2` of cell `c` (m^2/s^2).
fn misfit2(mesh: &CubedSphere, v3: &[[f64; 3]], omega: [f64; 3], c: usize) -> f64 {
    let r = mesh.radius_m();
    let q = mesh.pos[c];
    let p = cross3(omega, [q[0] * r, q[1] * r, q[2] * r]);
    let d = [p[0] - v3[c][0], p[1] - v3[c][1], p[2] - v3[c][2]];
    dot3(d, d)
}

/// Watershed key: strain rate, then cell index (deterministic ties).
#[derive(Clone, Copy, PartialEq)]
struct FloodKey(f64, usize);

impl Eq for FloodKey {}

impl PartialOrd for FloodKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FloodKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reversed: `BinaryHeap` pops the lowest strain rate (and the lowest cell on ties).
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

/// Partitions the sphere into plates (see the module docs). `v` holds interleaved local
/// `(east, north)` velocity components (m/s), `eps_ii_s` the strain-rate invariant (1/s) and
/// `class` the boundary class of every cell.
///
/// Labels are provisional (plates numbered by their lowest marker cell); run
/// [`PlateTracker::assign`] to make them persistent. A sheet without a rigid marker is one
/// plate.
pub fn partition_plates(
    mesh: &CubedSphere,
    v: &[f64],
    eps_ii_s: &[f64],
    class: &[BoundaryClass],
) -> DeepTimeResult<PlatePartition> {
    let n = mesh.cell_count();
    if v.len() != 2 * n || class.len() != n || eps_ii_s.len() != n {
        return Err(DeepTimeError::invalid_config(
            "partition_plates: field lengths do not match the mesh",
        ));
    }
    if let Some(i) = v.iter().chain(eps_ii_s).position(|x| !x.is_finite()) {
        return Err(DeepTimeError::numerical_divergence(
            "tectonics.plates",
            0,
            format!("velocity or strain-rate value {i} is not finite"),
        ));
    }
    let v3: Vec<[f64; 3]> = (0..n)
        .map(|c| mesh.tangent_to_3d(c, [v[2 * c], v[2 * c + 1]]))
        .collect();

    // 1. Markers: connected runs of rigid interior cells (strain rate at or below the median,
    // the reference `classify_boundaries` measures boundaries against).
    let mut sorted = eps_ii_s.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[n / 2];
    let rigid = |c: usize| class[c] == BoundaryClass::Interior && eps_ii_s[c] <= median;
    const NONE: u32 = u32::MAX;
    let mut plate = vec![NONE; n];
    let mut plates_found = 0u32;
    let mut heap = std::collections::BinaryHeap::new();
    for seed in 0..n {
        if !rigid(seed) || plate[seed] != NONE {
            continue;
        }
        let id = plates_found;
        plates_found += 1;
        let mut cells = vec![seed];
        plate[seed] = id;
        let mut k = 0;
        while k < cells.len() {
            let c = cells[k];
            k += 1;
            for &j in &mesh.stencil_of(c)[1..] {
                let j = j as usize;
                if rigid(j) && plate[j] == NONE {
                    plate[j] = id;
                    cells.push(j);
                }
            }
        }
        heap.extend(cells.into_iter().map(|c| FloodKey(eps_ii_s[c], c)));
    }
    if plates_found == 0 {
        plate.iter_mut().for_each(|p| *p = 0);
    }
    if plates_found as usize > usize::from(u16::MAX) {
        return Err(DeepTimeError::invalid_config(format!(
            "partition_plates: {plates_found} plates exceed the u16 label space"
        )));
    }

    // 2. Watershed: every other cell joins the plate that floods it first in order of rising
    // strain rate, so plates meet along the strain-rate ridges of the boundary zones.
    while let Some(FloodKey(_, c)) = heap.pop() {
        let p = plate[c];
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            if plate[j] == NONE {
                plate[j] = p;
                heap.push(FloodKey(eps_ii_s[j], j));
            }
        }
    }
    if let Some(c) = plate.iter().position(|&p| p == NONE) {
        return Err(DeepTimeError::invalid_config(format!(
            "partition_plates: cell {c} is unreachable from every plate"
        )));
    }

    // 3. Rigid motion and misfit of every plate.
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); (plates_found as usize).max(1)];
    for c in 0..n {
        members[plate[c] as usize].push(c);
    }
    let mut plates = Vec::with_capacity(members.len());
    for (k, cells) in members.iter().enumerate() {
        let w = fit_rotation(mesh, &v3, cells)?;
        let area: f64 = cells.iter().map(|&c| mesh.area_m2[c]).sum();
        let sq: f64 = cells
            .iter()
            .map(|&c| mesh.area_m2[c] * misfit2(mesh, &v3, w, c))
            .sum();
        plates.push(PlateMotion {
            label: k as u16,
            cells: cells.len() as u32,
            area_m2: area,
            omega_rad_s: w,
            rms_misfit_m_s: (sq / area).sqrt(),
        });
    }
    Ok(PlatePartition {
        plate_of_cell: plate.iter().map(|&p| p as u16).collect(),
        plates,
    })
}

/// Persistent plate labels across epochs (checkpointable).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlateTracker {
    /// Persistent label of every cell at the previous accepted epoch (empty before the first).
    pub prev_label_of_cell: Vec<u16>,
    /// Next unused label.
    pub next_label: u16,
}

impl PlateTracker {
    /// Replaces the provisional labels of `part` with persistent ones.
    ///
    /// Every (new plate, previous label) pair is weighted by the area they share; pairs are
    /// taken largest first (ties to the lower plate, then the lower label) and each previous
    /// label is inherited by at most one plate. Plates left without a label get fresh ones in
    /// provisional order. Running out of the `u16` label space is an explicit error.
    pub fn assign(&mut self, mesh: &CubedSphere, part: &mut PlatePartition) -> DeepTimeResult<()> {
        let n = mesh.cell_count();
        if part.plate_of_cell.len() != n {
            return Err(DeepTimeError::invalid_config(
                "PlateTracker::assign: partition does not match the mesh",
            ));
        }
        let k = part.plates.len();
        let mut label: Vec<Option<u16>> = vec![None; k];
        if self.prev_label_of_cell.len() == n {
            let mut shared: std::collections::BTreeMap<(usize, u16), f64> = Default::default();
            for c in 0..n {
                *shared
                    .entry((part.plate_of_cell[c] as usize, self.prev_label_of_cell[c]))
                    .or_insert(0.0) += mesh.area_m2[c];
            }
            let mut pairs: Vec<((usize, u16), f64)> = shared.into_iter().collect();
            pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut taken = BTreeSet::new();
            for ((p, l), _) in pairs {
                if label[p].is_none() && !taken.contains(&l) {
                    label[p] = Some(l);
                    taken.insert(l);
                }
            }
        }
        for slot in label.iter_mut() {
            if slot.is_none() {
                *slot = Some(self.next_label);
                self.next_label = self.next_label.checked_add(1).ok_or_else(|| {
                    DeepTimeError::invalid_config("plate label space (u16) exhausted")
                })?;
            }
        }
        let label: Vec<u16> = label.into_iter().map(|l| l.unwrap_or(0)).collect();
        for p in part.plate_of_cell.iter_mut() {
            *p = label[*p as usize];
        }
        for (i, plate) in part.plates.iter_mut().enumerate() {
            plate.label = label[i];
        }
        part.plates.sort_by_key(|p| p.label);
        self.prev_label_of_cell = part.plate_of_cell.clone();
        Ok(())
    }
}
