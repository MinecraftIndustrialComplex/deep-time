// SPDX-License-Identifier: MPL-2.0
//! Lagrangian knickpoint fronts on the river network and full-precision escarpment fronts.
//!
//! # Knickpoints
//! A `KnickpointFront` sits on the link from cell `c` to its receiver at `s_m` metres (full
//! `f64`) upstream of the receiver node. It retreats upstream at the velocity of its retreat
//! law, consuming exactly `v dt` of along-network distance: crossing a node carries the
//! remainder onto the donor links (cube seams are ordinary links), a confluence continues the
//! front up the trunk (largest drainage area) with its stable ID and spawns deterministic child
//! fronts up every tributary, and a divide ends it. The front owns its step height `H`: the
//! effective bed of a node is `b_eff = b_r + sum(H)` over the fronts still on its downstream
//! path, so splitting at a confluence keeps every tributary's bed unchanged (hanging valleys
//! then emerge from the slower tributary celerity). Excavated rock `H w ds` is charged to the
//! sediment source of the cell owning the link.
//!
//! # Escarpments
//! `EscarpmentFront` is an `f64` unit-vector polyline that retreats parallel to itself toward
//! its cap at `v_e = eps E_w / S_w` along the local great-circle normal, with the accumulated
//! retreat kept in `f64` metres (no quantised state, so 50 m/Myr is resolved exactly).

use crate::grid::{HydroGrid, NO_CELL, slerp};
use crate::routing::Drainage;
use deeptime_kernel::mesh::{cross3, dot3, geodesic_angle, try_normalize3};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode, StableId};
use serde::{Deserialize, Serialize};

const SECONDS_PER_YEAR: f64 = 365.25 * 86_400.0;

/// The river network a front moves on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReachNetwork {
    pub receiver: Vec<u32>,
    pub link_length_m: Vec<f64>,
    pub drainage_area_m2: Vec<f64>,
    pub discharge_m3_s: Vec<f64>,
    pub pos: Vec<[f64; 3]>,
    pub radius_m: f64,
    donors: Vec<Vec<u32>>,
    /// Along-network distance from each node to its terminal outlet (m).
    dist_to_outlet_m: Vec<f64>,
}

impl ReachNetwork {
    pub fn new(
        receiver: Vec<u32>,
        link_length_m: Vec<f64>,
        drainage_area_m2: Vec<f64>,
        discharge_m3_s: Vec<f64>,
        pos: Vec<[f64; 3]>,
        radius_m: f64,
    ) -> DeepTimeResult<Self> {
        let n = receiver.len();
        if [
            link_length_m.len(),
            drainage_area_m2.len(),
            discharge_m3_s.len(),
            pos.len(),
        ]
        .iter()
        .any(|&l| l != n)
        {
            return Err(DeepTimeError::invalid_config(
                "reach network column lengths differ",
            ));
        }
        let mut donors = vec![Vec::new(); n];
        for (c, &r) in receiver.iter().enumerate() {
            if r != NO_CELL {
                if r as usize >= n || link_length_m[c].is_nan() || link_length_m[c] <= 0.0 {
                    return Err(DeepTimeError::invalid_config(format!(
                        "reach {c}: invalid receiver {r} or link length {}",
                        link_length_m[c]
                    )));
                }
                donors[r as usize].push(c as u32);
            }
        }
        // Distance to outlet, receivers first (also rejects cycles).
        let mut dist = vec![f64::NAN; n];
        let mut queue: Vec<u32> = (0..n as u32)
            .filter(|&c| receiver[c as usize] == NO_CELL)
            .collect();
        for &c in &queue {
            dist[c as usize] = 0.0;
        }
        let mut head = 0;
        while head < queue.len() {
            let c = queue[head] as usize;
            head += 1;
            for &d in &donors[c] {
                dist[d as usize] = dist[c] + link_length_m[d as usize];
                queue.push(d);
            }
        }
        if queue.len() != n {
            return Err(DeepTimeError::invalid_config("reach network has a cycle"));
        }
        Ok(Self {
            receiver,
            link_length_m,
            drainage_area_m2,
            discharge_m3_s,
            pos,
            radius_m,
            donors,
            dist_to_outlet_m: dist,
        })
    }

    pub fn from_drainage(grid: &HydroGrid, drainage: &Drainage) -> DeepTimeResult<Self> {
        Self::new(
            drainage.receiver.clone(),
            drainage.link_length_m.clone(),
            drainage.drainage_area_m2.clone(),
            drainage
                .discharge_m3_yr
                .iter()
                .map(|q| q / SECONDS_PER_YEAR)
                .collect(),
            grid.pos.clone(),
            grid.radius_m,
        )
    }

    pub fn donors(&self, c: u32) -> &[u32] {
        &self.donors[c as usize]
    }

    /// Unit position of a point `s_m` upstream of the receiver on link `c`.
    pub fn point(&self, c: u32, s_m: f64) -> [f64; 3] {
        let r = self.receiver[c as usize];
        if r == NO_CELL {
            return self.pos[c as usize];
        }
        let l = self.link_length_m[c as usize];
        slerp(
            self.pos[r as usize],
            self.pos[c as usize],
            (s_m / l).clamp(0.0, 1.0),
        )
    }

    /// Along-network coordinate (distance from the outlet) of a point on link `c`.
    pub fn coordinate_m(&self, c: u32, s_m: f64) -> f64 {
        let r = self.receiver[c as usize];
        if r == NO_CELL {
            return self.dist_to_outlet_m[c as usize];
        }
        self.dist_to_outlet_m[r as usize] + s_m
    }
}

/// Retreat velocity law of a front (Section 2.5 classes A, B, C).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum RetreatLaw {
    /// (A) Slope-patch wave in homogeneous bedrock: `v = n K A^m S^(n-1)`.
    Wave {
        erodibility: f64,
        area_exponent_m: f64,
        slope_exponent_n: f64,
        /// Channel slope across the patch (used when `n != 1`).
        slope: f64,
    },
    /// (B) Caprock over weak sub-caprock rock (Niagara):
    /// `v = v0 (P_J / P0)^beta (sigma0 / sigma_w)^gamma`, `P_J = rho_w g (Q / w) H`.
    WeakSubcap {
        v0_m_yr: f64,
        p0_w_m: f64,
        beta: f64,
        sigma0_pa: f64,
        sigma_weak_pa: f64,
        gamma: f64,
    },
    /// (C) Joint-controlled plucking (Victoria Falls, megaflood cataracts):
    /// `v = v0 [ (P_J / P0) (j_ref / j) - 1 ]_+^beta` (threshold plucking).
    JointControlled {
        v0_m_yr: f64,
        p0_w_m: f64,
        beta: f64,
        joint_spacing_m: f64,
        ref_spacing_m: f64,
    },
}

/// Why a front exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KnickpointCause {
    Stratigraphic,
    BaseLevelFall,
    Capture,
    MegafloodCataract,
    FaultScarp,
}

/// Physical environment for jet power.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnickpointEnv {
    pub water_density_kg_m3: f64,
    pub gravity_m_s2: f64,
}

/// One knickpoint / waterfall front.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnickpointFront {
    pub id: StableId,
    pub parent: Option<StableId>,
    pub cause: KnickpointCause,
    pub law: RetreatLaw,
    /// Link (upstream cell of the link) the front is on.
    pub link_cell: u32,
    /// Distance upstream of the link's receiver node (m, full precision).
    pub s_m: f64,
    /// Step height owned by the front (m).
    pub height_m: f64,
    /// Crest (gorge) width (m).
    pub crest_width_m: f64,
    pub formation_anchor: [f64; 3],
    pub formation_cell: u32,
    pub birth_time_yr: f64,
    pub death_time_yr: Option<f64>,
    pub merged_into: Option<StableId>,
    /// Total along-network distance consumed (m).
    pub travelled_m: f64,
    /// Rock excavated by the retreat (m^3).
    pub excavated_m3: f64,
    /// Distance skipped by a re-anchoring at a river capture (m), recorded, never hidden.
    pub capture_offset_m: f64,
    pub last_velocity_m_yr: f64,
    pub max_velocity_m_yr: f64,
}

impl KnickpointFront {
    pub fn is_alive(&self) -> bool {
        self.death_time_yr.is_none()
    }
}

/// Owner of all knickpoint fronts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KnickpointStore {
    pub fronts: Vec<KnickpointFront>,
}

/// One step's knickpoint bookkeeping.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnickpointStepReport {
    /// Excavated rock charged to each cell's sediment source (m^3).
    pub sediment_source_m3: Vec<f64>,
    pub spawned: u32,
    pub merged: u32,
    pub reached_divide: u32,
}

impl KnickpointStore {
    #[allow(clippy::too_many_arguments)]
    /// Creates a front at `s_m` on link `link_cell`.
    pub fn spawn(
        &mut self,
        network: &ReachNetwork,
        seed: u64,
        cause: KnickpointCause,
        law: RetreatLaw,
        link_cell: u32,
        s_m: f64,
        height_m: f64,
        crest_width_m: f64,
        time_yr: f64,
    ) -> DeepTimeResult<StableId> {
        let c = link_cell as usize;
        if c >= network.receiver.len() || network.receiver[c] == NO_CELL {
            return Err(DeepTimeError::invalid_config(format!(
                "knickpoint link {link_cell} has no receiver"
            )));
        }
        if !(0.0..=network.link_length_m[c]).contains(&s_m) || height_m.is_nan() || height_m <= 0.0
        {
            return Err(DeepTimeError::invalid_config(format!(
                "knickpoint s {s_m} outside link or height {height_m} <= 0"
            )));
        }
        let mut key = Vec::with_capacity(24);
        key.extend_from_slice(&link_cell.to_le_bytes());
        key.extend_from_slice(&s_m.to_bits().to_le_bytes());
        key.extend_from_slice(&time_yr.to_bits().to_le_bytes());
        key.extend_from_slice(&(self.fronts.len() as u64).to_le_bytes());
        let id = StableId::derive("hydrology.knickpoint", seed, 0, &key);
        let anchor = network.point(link_cell, s_m);
        self.fronts.push(KnickpointFront {
            id,
            parent: None,
            cause,
            law,
            link_cell,
            s_m,
            height_m,
            crest_width_m,
            formation_anchor: anchor,
            formation_cell: link_cell,
            birth_time_yr: time_yr,
            death_time_yr: None,
            merged_into: None,
            travelled_m: 0.0,
            excavated_m3: 0.0,
            capture_offset_m: 0.0,
            last_velocity_m_yr: 0.0,
            max_velocity_m_yr: 0.0,
        });
        Ok(id)
    }

    /// Retreat velocity (m/yr) of a front on link `c`.
    pub fn velocity_m_yr(
        front: &KnickpointFront,
        network: &ReachNetwork,
        env: &KnickpointEnv,
        c: u32,
    ) -> f64 {
        let ci = c as usize;
        let jet_power = || {
            let q = network.discharge_m3_s[ci].max(0.0) / front.crest_width_m;
            env.water_density_kg_m3 * env.gravity_m_s2 * q * front.height_m
        };
        match front.law {
            RetreatLaw::Wave {
                erodibility,
                area_exponent_m,
                slope_exponent_n,
                slope,
            } => {
                slope_exponent_n
                    * erodibility
                    * network.drainage_area_m2[ci].powf(area_exponent_m)
                    * slope.powf(slope_exponent_n - 1.0)
            }
            RetreatLaw::WeakSubcap {
                v0_m_yr,
                p0_w_m,
                beta,
                sigma0_pa,
                sigma_weak_pa,
                gamma,
            } => {
                v0_m_yr
                    * (jet_power() / p0_w_m).powf(beta)
                    * (sigma0_pa / sigma_weak_pa).powf(gamma)
            }
            RetreatLaw::JointControlled {
                v0_m_yr,
                p0_w_m,
                beta,
                joint_spacing_m,
                ref_spacing_m,
            } => {
                let excess = jet_power() / p0_w_m * (ref_spacing_m / joint_spacing_m) - 1.0;
                if excess > 0.0 {
                    v0_m_yr * excess.powf(beta)
                } else {
                    0.0
                }
            }
        }
    }

    /// Advances every living front by `dt_yr` starting at `time_yr`.
    pub fn advance(
        &mut self,
        network: &ReachNetwork,
        env: &KnickpointEnv,
        seed: u64,
        time_yr: f64,
        dt_yr: f64,
    ) -> DeepTimeResult<KnickpointStepReport> {
        if dt_yr.is_nan() || dt_yr <= 0.0 {
            return Err(DeepTimeError::invalid_config("knickpoint dt must be > 0"));
        }
        let n = network.receiver.len();
        let mut report = KnickpointStepReport {
            sediment_source_m3: vec![0.0; n],
            spawned: 0,
            merged: 0,
            reached_divide: 0,
        };
        // (front index, remaining time, start coordinate)
        let mut work: Vec<(usize, f64, f64)> = self
            .fronts
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_alive())
            .map(|(i, f)| (i, dt_yr, network.coordinate_m(f.link_cell, f.s_m)))
            .collect();
        let mut start_coord: Vec<(usize, f64)> = Vec::new();
        while let Some((i, mut tau, x0)) = work.pop() {
            start_coord.push((i, x0));
            loop {
                let c = self.fronts[i].link_cell;
                let ci = c as usize;
                if network.receiver[ci] == NO_CELL {
                    // Drowned by the sea or a lake: the step is stalled under water.
                    self.fronts[i].last_velocity_m_yr = 0.0;
                    break;
                }
                let v = Self::velocity_m_yr(&self.fronts[i], network, env, c);
                if !v.is_finite() || v < 0.0 {
                    return Err(DeepTimeError::new(
                        ErrorCode::NumericalDivergence,
                        format!("front {:?} velocity {v} is invalid", self.fronts[i].id),
                    ));
                }
                let f = &mut self.fronts[i];
                f.last_velocity_m_yr = v;
                f.max_velocity_m_yr = f.max_velocity_m_yr.max(v);
                if v == 0.0 {
                    break;
                }
                let l = network.link_length_m[ci];
                let to_node = l - f.s_m;
                let t_node = to_node / v;
                if t_node > tau {
                    let ds = v * tau;
                    f.s_m += ds;
                    f.travelled_m += ds;
                    let vol = f.height_m * f.crest_width_m * ds;
                    f.excavated_m3 += vol;
                    report.sediment_source_m3[ci] += vol;
                    break;
                }
                // Reach the upstream node `c` exactly.
                f.travelled_m += to_node;
                let vol = f.height_m * f.crest_width_m * to_node;
                f.excavated_m3 += vol;
                report.sediment_source_m3[ci] += vol;
                tau -= t_node;
                let donors = network.donors(c);
                if donors.is_empty() {
                    f.s_m = l;
                    f.death_time_yr = Some(time_yr + dt_yr - tau);
                    report.reached_divide += 1;
                    break;
                }
                // Trunk = largest drainage area (ties by index).
                let trunk = *donors
                    .iter()
                    .max_by(|&&a, &&b| {
                        network.drainage_area_m2[a as usize]
                            .total_cmp(&network.drainage_area_m2[b as usize])
                            .then(b.cmp(&a))
                    })
                    .unwrap_or(&donors[0]);
                let parent = f.clone();
                for &d in donors {
                    if d == trunk {
                        continue;
                    }
                    let mut key = Vec::with_capacity(16);
                    key.extend_from_slice(&parent.id.0.to_le_bytes());
                    key.extend_from_slice(&d.to_le_bytes());
                    let mut child = parent.clone();
                    child.id = StableId::derive("hydrology.knickpoint.split", seed, 0, &key);
                    child.parent = Some(parent.id);
                    child.link_cell = d;
                    child.s_m = 0.0;
                    child.travelled_m = 0.0;
                    child.excavated_m3 = 0.0;
                    child.capture_offset_m = 0.0;
                    child.birth_time_yr = time_yr + dt_yr - tau;
                    child.formation_anchor = network.pos[ci];
                    child.formation_cell = c;
                    self.fronts.push(child);
                    report.spawned += 1;
                    work.push((self.fronts.len() - 1, tau, x0));
                }
                let f = &mut self.fronts[i];
                f.link_cell = trunk;
                f.s_m = 0.0;
                if tau == 0.0 {
                    break;
                }
            }
        }
        // Merge fronts that overtook another on the same link (heights add).
        let mut by_link: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
        for (i, f) in self.fronts.iter().enumerate() {
            if f.is_alive() {
                by_link.entry(f.link_cell).or_default().push(i);
            }
        }
        let start: std::collections::HashMap<usize, f64> = start_coord.into_iter().collect();
        for (_, idx) in by_link {
            if idx.len() < 2 {
                continue;
            }
            // Leader = largest start coordinate; anyone at or beyond it now merges into it.
            let mut sorted = idx.clone();
            sorted.sort_by(|&a, &b| start[&b].total_cmp(&start[&a]).then(a.cmp(&b)));
            let leader = sorted[0];
            for &j in &sorted[1..] {
                if self.fronts[j].s_m >= self.fronts[leader].s_m {
                    let h = self.fronts[j].height_m;
                    let lid = self.fronts[leader].id;
                    self.fronts[leader].height_m += h;
                    let fj = &mut self.fronts[j];
                    fj.death_time_yr = Some(time_yr + dt_yr);
                    fj.merged_into = Some(lid);
                    report.merged += 1;
                }
            }
        }
        Ok(report)
    }

    /// Re-binds fronts to a new drainage graph. A front whose link changed receiver (a capture,
    /// or re-emergence after drowning) is re-anchored at its link's upstream node, keeping
    /// `b_eff` of that node and everything upstream unchanged; the skipped distance is recorded
    /// in `capture_offset_m`. A front whose link became a terminal (sea or lake) stays in place,
    /// stalled under water, and keeps its height.
    pub fn rebind(&mut self, old: &ReachNetwork, new: &ReachNetwork) -> DeepTimeResult<u32> {
        let mut captured = 0;
        for f in self.fronts.iter_mut().filter(|f| f.is_alive()) {
            let c = f.link_cell as usize;
            if new.receiver[c] == old.receiver[c] || new.receiver[c] == NO_CELL {
                // Unchanged, or drowned in place (it keeps its position and its height).
                continue;
            }
            let l_new = new.link_length_m[c];
            let skipped = if old.receiver[c] == NO_CELL {
                (l_new - f.s_m).abs()
            } else {
                old.link_length_m[c] - f.s_m
            };
            f.capture_offset_m += skipped;
            f.s_m = l_new;
            captured += 1;
        }
        Ok(captured)
    }

    /// `sum(H)` of the fronts on each node's downstream path (the `b_eff - b_r` offset).
    pub fn bed_offset_m(&self, network: &ReachNetwork) -> Vec<f64> {
        let n = network.receiver.len();
        let mut per_link = vec![0.0; n];
        for f in self.fronts.iter().filter(|f| f.is_alive()) {
            per_link[f.link_cell as usize] += f.height_m;
        }
        let mut order: Vec<u32> = (0..n as u32)
            .filter(|&c| network.receiver[c as usize] == NO_CELL)
            .collect();
        let mut head = 0;
        let mut offset = vec![0.0; n];
        // A drowned front on a terminal link still owns its step at that node.
        for &c in &order {
            offset[c as usize] = per_link[c as usize];
        }
        while head < order.len() {
            let c = order[head] as usize;
            head += 1;
            for &d in network.donors(c as u32) {
                offset[d as usize] = offset[c] + per_link[d as usize];
                order.push(d);
            }
        }
        offset
    }

    /// Unit position of a front.
    pub fn position(&self, network: &ReachNetwork, i: usize) -> [f64; 3] {
        let f = &self.fronts[i];
        network.point(f.link_cell, f.s_m)
    }
}

/// Parallel caprock escarpment retreat law `v_e = eps E_w / S_w`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EscarpmentLaw {
    /// Fraction of undercutting that fails the cap (`eps <= 1`).
    pub undercut_efficiency: f64,
    /// Erosion rate of the weak outcrop below the cap (m/yr).
    pub weak_erosion_m_yr: f64,
    /// Slope of the weak talus slope below the cap.
    pub weak_slope: f64,
}

impl EscarpmentLaw {
    pub fn retreat_rate_m_yr(&self) -> f64 {
        self.undercut_efficiency * self.weak_erosion_m_yr / self.weak_slope
    }
}

/// An anchored caprock escarpment front (full-precision `f64` polyline).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EscarpmentFront {
    pub id: StableId,
    pub vertices: Vec<[f64; 3]>,
    /// True when the cap lies to the left of the polyline direction (retreat goes left).
    pub cap_on_left: bool,
    pub cap_thickness_m: f64,
    pub scarp_height_m: f64,
    pub law: EscarpmentLaw,
    pub birth_time_yr: f64,
    pub death_time_yr: Option<f64>,
    /// Accumulated parallel retreat (m, `f64`).
    pub retreat_distance_m: f64,
}

impl EscarpmentFront {
    pub fn new(
        seed: u64,
        vertices: Vec<[f64; 3]>,
        cap_on_left: bool,
        cap_thickness_m: f64,
        scarp_height_m: f64,
        law: EscarpmentLaw,
        birth_time_yr: f64,
    ) -> DeepTimeResult<Self> {
        if vertices.len() < 2 {
            return Err(DeepTimeError::invalid_config(
                "escarpment needs at least 2 vertices",
            ));
        }
        let mut unit = Vec::with_capacity(vertices.len());
        for v in vertices {
            unit.push(try_normalize3(v).ok_or_else(|| {
                DeepTimeError::invalid_config("escarpment vertex is not a direction")
            })?);
        }
        let rate = law.retreat_rate_m_yr();
        if !(rate.is_finite() && rate >= 0.0 && law.weak_slope > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "invalid escarpment law {law:?}"
            )));
        }
        let mut key = Vec::new();
        for v in &unit {
            for x in v {
                key.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        Ok(Self {
            id: StableId::derive("hydrology.escarpment", seed, 0, &key),
            vertices: unit,
            cap_on_left,
            cap_thickness_m,
            scarp_height_m,
            law,
            birth_time_yr,
            death_time_yr: None,
            retreat_distance_m: 0.0,
        })
    }

    /// Retreats every vertex by `v_e dt` along the local normal toward the cap.
    pub fn advance(&mut self, radius_m: f64, dt_yr: f64) -> DeepTimeResult<f64> {
        let d = self.law.retreat_rate_m_yr() * dt_yr;
        if d == 0.0 {
            return Ok(0.0);
        }
        let theta = d / radius_m;
        let n = self.vertices.len();
        let old = self.vertices.clone();
        for k in 0..n {
            let a = old[k.saturating_sub(1)];
            let b = old[(k + 1).min(n - 1)];
            let p = old[k];
            let raw_t = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let along = dot3(raw_t, p);
            let t = try_normalize3([
                raw_t[0] - along * p[0],
                raw_t[1] - along * p[1],
                raw_t[2] - along * p[2],
            ])
            .ok_or_else(|| {
                DeepTimeError::new(
                    ErrorCode::NumericalDivergence,
                    format!(
                        "escarpment {:?} vertex {k} has a degenerate tangent",
                        self.id
                    ),
                )
            })?;
            let mut normal = cross3(p, t);
            if !self.cap_on_left {
                normal = [-normal[0], -normal[1], -normal[2]];
            }
            let (s, c) = theta.sin_cos();
            self.vertices[k] = try_normalize3([
                p[0] * c + normal[0] * s,
                p[1] * c + normal[1] * s,
                p[2] * c + normal[2] * s,
            ])
            .ok_or_else(|| {
                DeepTimeError::new(
                    ErrorCode::NumericalDivergence,
                    "escarpment vertex collapsed",
                )
            })?;
        }
        self.retreat_distance_m += d;
        Ok(d)
    }

    /// Geodesic distance (m) a vertex has moved from a reference position.
    pub fn displacement_m(&self, k: usize, reference: [f64; 3], radius_m: f64) -> f64 {
        geodesic_angle(self.vertices[k], reference) * radius_m
    }
}
