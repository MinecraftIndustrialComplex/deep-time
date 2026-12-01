// SPDX-License-Identifier: MPL-2.0
//! Priority-Flood routing, the sill/depression hierarchy, Fill-Spill-Merge water-balance lakes,
//! playas and evaporite pans, antecedent routing and the shared relief closure.
//!
//! # Depression hierarchy
//! Land cells are processed once in ascending `(surface, index)` order (`O(N log N)`) with a
//! union-find. A cell with no already-processed neighbour starts a leaf depression (its pit); a
//! cell touching several components is the sill at which they merge into a new parent node; a
//! component that reaches an ocean-connected cell drains to the sea at that sill. This is the
//! depression hierarchy of Barnes, Callaghan and Wickert (2021) with exact sill cells.
//!
//! # Fill-Spill-Merge
//! Each leaf receives the runoff of the cells whose descent path ends at its pit. A node whose
//! children are all full is one lake; it is full when its inflow reaches its evaporation at the
//! sill (`I >= Ev(z_sill)`), otherwise it is a closed lake with `I = Ev(z_L)` solved over the
//! node hypsometry. Overflow of a full child crosses the sill into the lowest non-full sibling
//! and descends to that sibling's pit, cascading until stable, so every closed lake receives
//! exactly the water that reaches it.
//!
//! # Antecedence
//! Descent receivers keep the previous step's receiver whenever it is still strictly lower in
//! the processing order; the graph changes only where the old course became a true pit. A river
//! across a rising block whose incision keeps pace therefore holds its course with no override.

use crate::grid::{HydroGrid, NO_CELL, kahan_sum};
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode};
use serde::{Deserialize, Serialize};
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, VecDeque};

#[derive(Clone, Copy, PartialEq)]
struct Key(f64, u32);
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
    }
}

/// Minimax Priority-Flood (Barnes, Lehman and Mulla 2014) from `seeds` over field `z`: returns
/// each cell's spill level (the lowest level at which it connects to a seed) and the cell it was
/// reached from. Unreachable cells keep `+inf` and `NO_CELL`.
pub fn priority_flood_from_seeds(
    grid: &HydroGrid,
    z: &[f64],
    seeds: &[u32],
) -> DeepTimeResult<(Vec<f64>, Vec<u32>)> {
    grid.check_field("priority_flood.z", z)?;
    let n = grid.cell_count();
    let mut spill = vec![f64::INFINITY; n];
    let mut parent = vec![NO_CELL; n];
    let mut done = vec![false; n];
    let mut heap = BinaryHeap::with_capacity(n);
    for &s in seeds {
        if s as usize >= n {
            return Err(DeepTimeError::invalid_config(format!(
                "priority flood seed {s} out of range"
            )));
        }
        if z[s as usize] < spill[s as usize] {
            spill[s as usize] = z[s as usize];
            heap.push(Reverse(Key(z[s as usize], s)));
        }
    }
    while let Some(Reverse(Key(level, c))) = heap.pop() {
        let ci = c as usize;
        if done[ci] {
            continue;
        }
        done[ci] = true;
        for (o, _) in grid.neighbors(ci) {
            let oi = o as usize;
            if done[oi] {
                continue;
            }
            let f = z[oi].max(level);
            if f < spill[oi] {
                spill[oi] = f;
                parent[oi] = c;
                heap.push(Reverse(Key(f, o)));
            }
        }
    }
    Ok((spill, parent))
}

/// Shared relief closure for a two-state macro column (V-shaped canyons): the cell-mean height
/// is `<h> = s - phi_c D / 2`. `deeptime-synth` consumes this exact closure; no synthesized
/// feature may add or remove mass beyond it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReliefProfile {
    /// Rim / interfluve surface height `s` (m).
    pub rim_m: f64,
    /// Incision depth `D = s - b >= 0` (m).
    pub incision_depth_m: f64,
    /// Canyon dissection fraction `phi_c` in `[0, 1]`.
    pub dissection_fraction: f64,
}

impl ReliefProfile {
    pub fn new(
        rim_m: f64,
        incision_depth_m: f64,
        dissection_fraction: f64,
    ) -> DeepTimeResult<Self> {
        if !rim_m.is_finite()
            || !incision_depth_m.is_finite()
            || incision_depth_m < 0.0
            || !(0.0..=1.0).contains(&dissection_fraction)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "relief profile needs finite rim, D >= 0 and phi_c in [0, 1]; got s={rim_m} \
                 D={incision_depth_m} phi_c={dissection_fraction}"
            )));
        }
        Ok(Self {
            rim_m,
            incision_depth_m,
            dissection_fraction,
        })
    }

    /// Relief closure `f(D, phi_c) = phi_c D / 2`.
    #[inline]
    pub fn closure_m(incision_depth_m: f64, dissection_fraction: f64) -> f64 {
        dissection_fraction * incision_depth_m * 0.5
    }

    /// Cell-mean height `<h> = s - f(D, phi_c)`.
    #[inline]
    pub fn mean_height_m(&self) -> f64 {
        self.rim_m - Self::closure_m(self.incision_depth_m, self.dissection_fraction)
    }

    /// Thalweg (channel bed) height `b = s - D`.
    #[inline]
    pub fn thalweg_m(&self) -> f64 {
        self.rim_m - self.incision_depth_m
    }

    /// Rim height that reproduces a given cell-mean height.
    pub fn from_mean_height(
        mean_m: f64,
        incision_depth_m: f64,
        dissection_fraction: f64,
    ) -> DeepTimeResult<Self> {
        Self::new(
            mean_m + Self::closure_m(incision_depth_m, dissection_fraction),
            incision_depth_m,
            dissection_fraction,
        )
    }

    /// Rock volume removed from a cell of `area_m2` by the canyon (m^3).
    pub fn removed_volume_m3(&self, area_m2: f64) -> f64 {
        area_m2 * Self::closure_m(self.incision_depth_m, self.dissection_fraction)
    }

    /// `phi_c = min(1, w_rim L_ch / a)` from canyon rim width and channel length.
    pub fn dissection_fraction_of(rim_width_m: f64, channel_length_m: f64, area_m2: f64) -> f64 {
        (rim_width_m * channel_length_m / area_m2).min(1.0)
    }
}

/// Per-step routing inputs (all per cell).
#[derive(Clone, Copy, Debug)]
pub struct RoutingInputs<'a> {
    /// Water-routing surface (bed plus grounded ice) of land cells (m).
    pub surface_m: &'a [f64],
    /// Ocean-connected wet cells from the sea-level solve.
    pub ocean: &'a [bool],
    pub sea_level_m: f64,
    /// Liquid runoff (m/yr of water over the cell).
    pub runoff_m_yr: &'a [f64],
    /// Net open-water evaporation of a lake surface (m/yr).
    pub lake_evaporation_m_yr: &'a [f64],
    /// Dissolved solute concentration of the runoff (kg/m^3).
    pub solute_kg_m3: &'a [f64],
    /// Previous accepted receivers (antecedent routing), or `None` on the first step.
    pub previous_receiver: Option<&'a [u32]>,
}

/// Lake classification thresholds and evaporite properties (physical parameters).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoutingParams {
    /// Closed lakes shallower than this are playas (m).
    pub playa_max_depth_m: f64,
    /// Closed lakes smaller than this are playas (m^2).
    pub playa_max_area_m2: f64,
    /// Evaporite bulk grain density (kg/m^3), about 2,160 for halite.
    pub evaporite_density_kg_m3: f64,
    /// Evaporite porosity (about 0.4 to 0.5).
    pub evaporite_porosity: f64,
}

impl RoutingParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.playa_max_depth_m >= 0.0
            && self.playa_max_area_m2 >= 0.0
            && self.evaporite_density_kg_m3 > 0.0
            && (0.0..1.0).contains(&self.evaporite_porosity))
        {
            return Err(DeepTimeError::invalid_config(format!(
                "invalid routing params {self:?}"
            )));
        }
        Ok(())
    }
}

/// Lake state class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LakeKind {
    /// Full to its sill and overflowing.
    Open,
    /// Endorheic, `I = Ev(z_L)` below the sill.
    Closed,
    /// Endorheic and shallower / smaller than the playa thresholds: an evaporite pan.
    Playa,
    /// Closed depression receiving no water.
    Dry,
}

/// One lake (a maximal single-water-body node of the depression hierarchy).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lake {
    pub pit_cell: u32,
    /// Sill cell through which it overflows (open) or would overflow (closed).
    pub sill_cell: u32,
    #[serde(with = "crate::serde_nonfinite_f64")]
    pub sill_m: f64,
    pub level_m: f64,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub inflow_m3_yr: f64,
    pub evaporation_m3_yr: f64,
    pub outflow_m3_yr: f64,
    /// Dissolved load arriving (kg/yr); retained as evaporite when endorheic.
    pub solute_flux_kg_yr: f64,
    pub kind: LakeKind,
    /// Wet cells with their wetted area fraction.
    pub cells: Vec<(u32, f64)>,
    /// True when the sill cell drains to the ocean.
    pub drains_to_ocean: bool,
}

impl Lake {
    pub fn depth_m(&self, surface_m: &[f64]) -> f64 {
        self.level_m - surface_m[self.pit_cell as usize]
    }
    pub fn is_endorheic(&self) -> bool {
        matches!(
            self.kind,
            LakeKind::Closed | LakeKind::Playa | LakeKind::Dry
        )
    }
}

/// Routing result: receivers, stack order, discharge, drainage area, lakes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drainage {
    /// Receiver of each cell (`NO_CELL` for ocean cells and endorheic-lake terminals).
    pub receiver: Vec<u32>,
    /// Distance to the receiver along the link (m); 0 for terminals.
    pub link_length_m: Vec<f64>,
    /// Topological order, receivers before donors.
    pub stack: Vec<u32>,
    /// Water discharge (m^3/yr).
    pub discharge_m3_yr: Vec<f64>,
    /// Upstream drainage area including the cell (m^2).
    pub drainage_area_m2: Vec<f64>,
    /// Lake index per cell (`NO_CELL` when not in a lake).
    pub lake_of_cell: Vec<u32>,
    /// Wetted fraction of each lake cell.
    pub lake_wet_fraction: Vec<f64>,
    pub lakes: Vec<Lake>,
    /// Water surface: lake level on lake cells, sea level on ocean cells, else the surface.
    pub water_surface_m: Vec<f64>,
    /// Total water reaching the ocean (m^3/yr).
    pub ocean_inflow_m3_yr: f64,
}

impl Drainage {
    /// Total lake water volume (m^3).
    pub fn lake_volume_m3(&self) -> f64 {
        kahan_sum(self.lakes.iter().map(|l| l.volume_m3))
    }

    /// Donor lists derived from the receivers.
    pub fn donors(&self) -> Vec<Vec<u32>> {
        let mut d = vec![Vec::new(); self.receiver.len()];
        for (c, &r) in self.receiver.iter().enumerate() {
            if r != NO_CELL {
                d[r as usize].push(c as u32);
            }
        }
        d
    }

    /// Accumulates evaporites in every endorheic lake or playa over `dt_yr`:
    /// `dH_e = J_s dt / (rho_e (1 - phi_e) A_pan)` spread over the wetted pan.
    /// Returns the deposited evaporite mass (kg).
    pub fn deposit_evaporites(
        &self,
        grid: &HydroGrid,
        params: &RoutingParams,
        dt_yr: f64,
        evaporite_thickness_m: &mut [f64],
    ) -> DeepTimeResult<f64> {
        params.validate()?;
        grid.check_field("evaporite_thickness_m", evaporite_thickness_m)?;
        let mut mass = 0.0;
        for lake in &self.lakes {
            if !matches!(lake.kind, LakeKind::Closed | LakeKind::Playa) || lake.area_m2 <= 0.0 {
                continue;
            }
            let dh = lake.solute_flux_kg_yr * dt_yr
                / (params.evaporite_density_kg_m3
                    * (1.0 - params.evaporite_porosity)
                    * lake.area_m2);
            for &(c, f) in &lake.cells {
                evaporite_thickness_m[c as usize] += dh;
                mass += dh
                    * f
                    * grid.area_m2[c as usize]
                    * params.evaporite_density_kg_m3
                    * (1.0 - params.evaporite_porosity);
            }
        }
        Ok(mass)
    }
}

const NONE: usize = usize::MAX;
const OCEAN: usize = 0;

#[derive(Clone, Debug)]
struct Node {
    parent: usize,
    children: Vec<usize>,
    /// Cells joined while this node was the component root (ascending rank).
    cells: Vec<u32>,
    /// Merge cell where this node meets its siblings or the sea.
    sill_cell: u32,
    to_ocean: bool,
}

struct Hierarchy<'a> {
    grid: &'a HydroGrid,
    h: &'a [f64],
    rank: Vec<u32>,
    nodes: Vec<Node>,
    node_of_cell: Vec<usize>,
    /// Descent receiver (raw surface, antecedent-aware); `NO_CELL` at pits and ocean cells.
    descent: Vec<u32>,
    /// Terminal pit (or `NO_CELL` for ocean) of each cell's descent path.
    terminal: Vec<u32>,
    area: Vec<f64>,
    evap: Vec<f64>,
    inflow: Vec<f64>,
    solute: Vec<f64>,
    distributed: Vec<f64>,
    distributed_s: Vec<f64>,
    full: Vec<bool>,
    single: Vec<bool>,
}

impl<'a> Hierarchy<'a> {
    fn sill_m(&self, n: usize) -> f64 {
        let nd = &self.nodes[n];
        if nd.parent == NONE && !nd.to_ocean {
            f64::INFINITY
        } else {
            self.h[nd.sill_cell as usize]
        }
    }

    fn overflow(&self, n: usize) -> (f64, f64) {
        if self.full[n] {
            (self.inflow[n] - self.evap[n], self.solute[n])
        } else {
            (0.0, 0.0)
        }
    }

    /// Child of `n` whose subtree contains node `m`.
    fn child_containing(&self, n: usize, mut m: usize) -> Option<usize> {
        while m != NONE {
            let p = self.nodes[m].parent;
            if p == n {
                return Some(m);
            }
            m = p;
        }
        None
    }

    fn leaf_of_cell(&self, c: u32) -> usize {
        self.node_of_cell[self.terminal[c as usize] as usize]
    }

    /// Landing cell for overflow crossing `n`'s merge sill into a non-full child.
    fn landing(&self, n: usize) -> Option<(usize, u32)> {
        let x = self.nodes[self.nodes[n].children[0]].sill_cell;
        let mut best: Option<(u32, usize, u32)> = None;
        for (y, _) in self.grid.neighbors(x as usize) {
            if self.rank[y as usize] >= self.rank[x as usize] {
                continue;
            }
            let m = self.node_of_cell[y as usize];
            if m == OCEAN {
                continue;
            }
            if let Some(c) = self.child_containing(n, m)
                && !self.full[c]
                && best.is_none_or(|b| self.rank[y as usize] < b.0)
            {
                best = Some((self.rank[y as usize], c, y));
            }
        }
        best.map(|(_, c, y)| (c, y))
    }

    fn add_water(&mut self, n: usize, w: f64, s: f64, leaf: usize) {
        self.inflow[n] += w;
        self.solute[n] += s;
        if !self.single[n]
            && let Some(c) = self.child_containing(n, leaf)
        {
            self.add_water(c, w, s, leaf);
        }
        self.refresh(n);
    }

    fn refresh(&mut self, n: usize) {
        loop {
            let children = self.nodes[n].children.clone();
            let any_nonfull = children.iter().any(|&c| !self.full[c]);
            if children.is_empty() || !any_nonfull {
                self.single[n] = true;
                let has_sill = self.sill_m(n).is_finite();
                self.full[n] = has_sill && self.inflow[n] >= self.evap[n];
                return;
            }
            self.single[n] = false;
            self.full[n] = false;
            let mut changed = false;
            for &f in &children {
                if !self.full[f] {
                    continue;
                }
                let (o, os) = self.overflow(f);
                let pw = o - self.distributed[f];
                let ps = os - self.distributed_s[f];
                if pw <= 0.0 && ps <= 0.0 {
                    continue;
                }
                let Some((target, y)) = self.landing(n) else {
                    break;
                };
                self.distributed[f] = o;
                self.distributed_s[f] = os;
                let leaf = self.leaf_of_cell(y);
                let before = self.full[target];
                self.add_water(target, pw.max(0.0), ps.max(0.0), leaf);
                if self.full[target] != before {
                    changed = true;
                }
            }
            if !changed {
                return;
            }
        }
    }

    /// All cells in the subtree of `n`, ascending rank.
    fn subtree_cells(&self, n: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(m) = stack.pop() {
            out.extend_from_slice(&self.nodes[m].cells);
            stack.extend_from_slice(&self.nodes[m].children);
        }
        out.sort_by_key(|&c| self.rank[c as usize]);
        out
    }
}

/// Routes water over the surface: depression hierarchy, Fill-Spill-Merge lakes, receivers,
/// discharge and drainage area.
pub fn route(
    grid: &HydroGrid,
    inputs: &RoutingInputs<'_>,
    params: &RoutingParams,
) -> DeepTimeResult<Drainage> {
    params.validate()?;
    let n = grid.cell_count();
    grid.check_field("surface_m", inputs.surface_m)?;
    grid.check_field("runoff_m_yr", inputs.runoff_m_yr)?;
    grid.check_field("lake_evaporation_m_yr", inputs.lake_evaporation_m_yr)?;
    grid.check_field("solute_kg_m3", inputs.solute_kg_m3)?;
    if inputs.ocean.len() != n {
        return Err(DeepTimeError::invalid_config("ocean mask length mismatch"));
    }
    if let Some(p) = inputs.previous_receiver
        && p.len() != n
    {
        return Err(DeepTimeError::invalid_config(
            "previous receiver length mismatch",
        ));
    }
    let h = inputs.surface_m;
    let ocean = inputs.ocean;

    // Processing order: ocean first (rank 0), then land by (surface, index).
    let mut land: Vec<u32> = (0..n as u32).filter(|&c| !ocean[c as usize]).collect();
    land.sort_by(|&a, &b| h[a as usize].total_cmp(&h[b as usize]).then(a.cmp(&b)));
    let mut rank = vec![0u32; n];
    for (k, &c) in land.iter().enumerate() {
        rank[c as usize] = k as u32 + 1;
    }
    let lower = |y: usize, c: usize| rank[y] < rank[c];
    let surf = |y: usize| {
        if ocean[y] { inputs.sea_level_m } else { h[y] }
    };

    // Descent receivers (antecedent-aware).
    let mut descent = vec![NO_CELL; n];
    for &c in &land {
        let ci = c as usize;
        if let Some(prev) = inputs.previous_receiver {
            let p = prev[ci];
            if p != NO_CELL
                && (p as usize) < n
                && grid.neighbors(ci).any(|(o, _)| o == p)
                && lower(p as usize, ci)
            {
                descent[ci] = p;
                continue;
            }
        }
        let mut best: Option<(f64, u32)> = None;
        for (o, d) in grid.neighbors(ci) {
            let oi = o as usize;
            if !lower(oi, ci) {
                continue;
            }
            let slope = (h[ci] - surf(oi)) / d;
            if best
                .is_none_or(|(bs, bo)| slope > bs || (slope == bs && rank[oi] < rank[bo as usize]))
            {
                best = Some((slope, o));
            }
        }
        if let Some((_, o)) = best {
            descent[ci] = o;
        }
    }
    let mut terminal = vec![NO_CELL; n];
    for &c in &land {
        let ci = c as usize;
        let r = descent[ci];
        terminal[ci] = if r == NO_CELL {
            c
        } else if ocean[r as usize] {
            NO_CELL
        } else {
            terminal[r as usize]
        };
    }

    // Depression hierarchy by union-find in processing order.
    let mut nodes = vec![Node {
        parent: NONE,
        children: Vec::new(),
        cells: Vec::new(),
        sill_cell: NO_CELL,
        to_ocean: false,
    }];
    let mut up: Vec<usize> = vec![OCEAN];
    fn find(up: &mut [usize], mut x: usize) -> usize {
        while up[x] != x {
            up[x] = up[up[x]];
            x = up[x];
        }
        x
    }
    let mut node_of_cell = vec![NONE; n];
    for c in 0..n {
        if ocean[c] {
            node_of_cell[c] = OCEAN;
        }
    }
    let mut roots: Vec<usize> = Vec::with_capacity(8);
    for &c in &land {
        let ci = c as usize;
        roots.clear();
        for (o, _) in grid.neighbors(ci) {
            let oi = o as usize;
            if !lower(oi, ci) {
                continue;
            }
            let r = find(&mut up, node_of_cell[oi]);
            if !roots.contains(&r) {
                roots.push(r);
            }
        }
        roots.sort_unstable();
        if roots.is_empty() {
            let id = nodes.len();
            nodes.push(Node {
                parent: NONE,
                children: Vec::new(),
                cells: vec![c],
                sill_cell: NO_CELL,
                to_ocean: false,
            });
            up.push(id);
            node_of_cell[ci] = id;
        } else if roots[0] == OCEAN {
            for &r in &roots[1..] {
                nodes[r].to_ocean = true;
                nodes[r].sill_cell = c;
                up[r] = OCEAN;
            }
            node_of_cell[ci] = OCEAN;
        } else if roots.len() == 1 {
            nodes[roots[0]].cells.push(c);
            node_of_cell[ci] = roots[0];
        } else {
            let id = nodes.len();
            for &r in &roots {
                nodes[r].parent = id;
                nodes[r].sill_cell = c;
                up[r] = id;
            }
            nodes.push(Node {
                parent: NONE,
                children: roots.clone(),
                cells: vec![c],
                sill_cell: NO_CELL,
                to_ocean: false,
            });
            up.push(id);
            node_of_cell[ci] = id;
        }
    }

    let m = nodes.len();
    let mut hier = Hierarchy {
        grid,
        h,
        rank,
        nodes,
        node_of_cell,
        descent,
        terminal,
        area: vec![0.0; m],
        evap: vec![0.0; m],
        inflow: vec![0.0; m],
        solute: vec![0.0; m],
        distributed: vec![0.0; m],
        distributed_s: vec![0.0; m],
        full: vec![false; m],
        single: vec![false; m],
    };
    // Subtree sums (children always have smaller ids than their parent).
    for &c in &land {
        let ci = c as usize;
        let q = inputs.runoff_m_yr[ci] * grid.area_m2[ci];
        let t = hier.terminal[ci];
        if t != NO_CELL {
            let leaf = hier.node_of_cell[t as usize];
            hier.inflow[leaf] += q;
            hier.solute[leaf] += q * inputs.solute_kg_m3[ci];
        }
    }
    for k in 1..m {
        for &c in &hier.nodes[k].cells {
            hier.area[k] += grid.area_m2[c as usize];
            hier.evap[k] += inputs.lake_evaporation_m_yr[c as usize] * grid.area_m2[c as usize];
        }
        let children = hier.nodes[k].children.clone();
        for c in children {
            hier.area[k] += hier.area[c];
            hier.evap[k] += hier.evap[c];
            hier.inflow[k] += hier.inflow[c];
            hier.solute[k] += hier.solute[c];
        }
    }
    for k in 1..m {
        hier.refresh(k);
    }

    // Emit maximal single nodes as lakes.
    let mut lakes = Vec::new();
    let mut lake_of_cell = vec![NO_CELL; n];
    let mut lake_wet_fraction = vec![0.0; n];
    let mut lake_node = Vec::new();
    let mut stack: Vec<usize> = (1..m).filter(|&k| hier.nodes[k].parent == NONE).collect();
    while let Some(k) = stack.pop() {
        if !hier.single[k] {
            stack.extend_from_slice(&hier.nodes[k].children);
            continue;
        }
        let lake = build_lake(&hier, k, inputs, params);
        let id = lakes.len() as u32;
        for &(c, f) in &lake.cells {
            lake_of_cell[c as usize] = id;
            lake_wet_fraction[c as usize] = f;
        }
        lakes.push(lake);
        lake_node.push(k);
    }
    // Deterministic lake order by pit rank.
    let mut order: Vec<usize> = (0..lakes.len()).collect();
    order.sort_by_key(|&i| hier.rank[lakes[i].pit_cell as usize]);
    let lakes: Vec<Lake> = order.iter().map(|&i| lakes[i].clone()).collect();
    let lake_node: Vec<usize> = order.iter().map(|&i| lake_node[i]).collect();
    let mut remap = vec![0u32; order.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old] = new as u32;
    }
    for l in lake_of_cell.iter_mut() {
        if *l != NO_CELL {
            *l = remap[*l as usize];
        }
    }

    // Receivers.
    let mut receiver = hier.descent.clone();
    for (li, lake) in lakes.iter().enumerate() {
        if lake.kind != LakeKind::Open {
            for &(c, _) in &lake.cells {
                receiver[c as usize] = NO_CELL;
            }
            receiver[lake.pit_cell as usize] = NO_CELL;
            continue;
        }
        // Open lake: route every lake cell toward the sill, then the sill to its landing.
        let k = lake_node[li];
        let x = lake.sill_cell;
        let member = |c: u32| lake_of_cell[c as usize] == li as u32;
        let mut queue = VecDeque::new();
        let mut visited = std::collections::HashSet::new();
        for (o, _) in grid.neighbors(x as usize) {
            if member(o) && visited.insert(o) {
                receiver[o as usize] = x;
                queue.push_back(o);
            }
        }
        while let Some(c) = queue.pop_front() {
            for (o, _) in grid.neighbors(c as usize) {
                if member(o) && visited.insert(o) {
                    receiver[o as usize] = c;
                    queue.push_back(o);
                }
            }
        }
        if visited.len() != lake.cells.len() {
            return Err(DeepTimeError::new(
                ErrorCode::NumericalDivergence,
                format!(
                    "open lake at pit {} is not connected to its sill {x}",
                    lake.pit_cell
                ),
            ));
        }
        let parent = hier.nodes[k].parent;
        let landing = if parent == NONE {
            // Drains to the sea: lowest earlier neighbour in the ocean component.
            grid.neighbors(x as usize)
                .map(|(o, _)| o)
                .filter(|&o| {
                    hier.rank[o as usize] < hier.rank[x as usize] && in_ocean_before(&hier, o, x)
                })
                .min_by_key(|&o| hier.rank[o as usize])
        } else {
            hier.landing(parent).map(|(_, y)| y)
        };
        let Some(y) = landing else {
            return Err(DeepTimeError::new(
                ErrorCode::NumericalDivergence,
                format!(
                    "open lake at pit {} has no landing beyond sill {x}",
                    lake.pit_cell
                ),
            ));
        };
        receiver[x as usize] = y;
    }
    for c in 0..n {
        if ocean[c] {
            receiver[c] = NO_CELL;
        }
    }

    // Topological stack (receivers first).
    let mut donors = vec![Vec::new(); n];
    for (c, &r) in receiver.iter().enumerate() {
        if r != NO_CELL {
            donors[r as usize].push(c as u32);
        }
    }
    let mut stack_order = Vec::with_capacity(n);
    for c in 0..n as u32 {
        if receiver[c as usize] == NO_CELL {
            stack_order.push(c);
        }
    }
    let mut head = 0;
    while head < stack_order.len() {
        let c = stack_order[head] as usize;
        head += 1;
        for &d in &donors[c] {
            stack_order.push(d);
        }
    }
    if stack_order.len() != n {
        return Err(DeepTimeError::new(
            ErrorCode::NumericalDivergence,
            format!(
                "drainage graph has a cycle: {} of {n} cells reach a terminal",
                stack_order.len()
            ),
        ));
    }
    let mut link_length_m = vec![0.0; n];
    for c in 0..n {
        let r = receiver[c];
        if r != NO_CELL {
            link_length_m[c] = grid.link_length_m(c as u32, r)?;
        }
    }
    let mut discharge = vec![0.0; n];
    let mut area = vec![0.0; n];
    for c in 0..n {
        if !ocean[c] {
            let wet = if lake_of_cell[c] != NO_CELL {
                lake_wet_fraction[c]
            } else {
                0.0
            };
            discharge[c] =
                (inputs.runoff_m_yr[c] - wet * inputs.lake_evaporation_m_yr[c]) * grid.area_m2[c];
        }
        area[c] = grid.area_m2[c];
    }
    let mut ocean_inflow = 0.0;
    for &c in stack_order.iter().rev() {
        let ci = c as usize;
        let r = receiver[ci];
        if r == NO_CELL {
            continue;
        }
        let ri = r as usize;
        discharge[ri] += discharge[ci];
        area[ri] += area[ci];
        if ocean[ri] {
            ocean_inflow += discharge[ci];
        }
    }
    let mut water_surface_m = h.to_vec();
    for c in 0..n {
        if ocean[c] {
            water_surface_m[c] = inputs.sea_level_m;
        } else if lake_of_cell[c] != NO_CELL {
            water_surface_m[c] = water_surface_m[c].max(lakes[lake_of_cell[c] as usize].level_m);
        }
    }
    Ok(Drainage {
        receiver,
        link_length_m,
        stack: stack_order,
        discharge_m3_yr: discharge,
        drainage_area_m2: area,
        lake_of_cell,
        lake_wet_fraction,
        lakes,
        water_surface_m,
        ocean_inflow_m3_yr: ocean_inflow,
    })
}

/// True when cell `o` belonged to the ocean component before sill cell `x` was processed.
fn in_ocean_before(hier: &Hierarchy<'_>, o: u32, x: u32) -> bool {
    let mut k = hier.node_of_cell[o as usize];
    if k == OCEAN {
        return true;
    }
    while hier.nodes[k].parent != NONE {
        k = hier.nodes[k].parent;
    }
    hier.nodes[k].to_ocean && hier.rank[hier.nodes[k].sill_cell as usize] < hier.rank[x as usize]
}

fn build_lake(
    hier: &Hierarchy<'_>,
    k: usize,
    inputs: &RoutingInputs<'_>,
    params: &RoutingParams,
) -> Lake {
    let grid = hier.grid;
    let h = hier.h;
    let cells = hier.subtree_cells(k);
    let sill = hier.sill_m(k);
    let inflow = hier.inflow[k];
    // Breakpoints of the piecewise-linear hypsometry: z_j = h(cell_j), z_m = sill.
    let mut z: Vec<f64> = cells.iter().map(|&c| h[c as usize]).collect();
    let top = if sill.is_finite() {
        sill
    } else {
        *z.last().unwrap_or(&0.0)
    };
    z.push(top);
    let mut cum_a = vec![0.0; z.len()];
    let mut cum_e = vec![0.0; z.len()];
    for (j, &c) in cells.iter().enumerate() {
        let ci = c as usize;
        cum_a[j + 1] = cum_a[j] + grid.area_m2[ci];
        cum_e[j + 1] = cum_e[j] + inputs.lake_evaporation_m_yr[ci] * grid.area_m2[ci];
    }
    let full = hier.full[k];
    let m_cells = cells.len();
    // Wetted fraction per sorted cell: full lakes wet their whole subtree; closed lakes wet every
    // cell below the crossing segment and the crossing cell by the exact evaporation share
    // (flat segments included).
    let mut frac = vec![0.0; m_cells];
    let mut level = z[0];
    if full {
        frac.iter_mut().for_each(|f| *f = 1.0);
        level = top;
    } else if inflow > 0.0 {
        let mut crossed = false;
        for j in 0..m_cells {
            if cum_e[j + 1] >= inflow {
                let de = cum_e[j + 1] - cum_e[j];
                let t = (inflow - cum_e[j]) / de;
                frac[j] = t;
                level = z[j] + t * (z[j + 1] - z[j]);
                crossed = true;
                break;
            }
            frac[j] = 1.0;
        }
        if !crossed {
            level = top;
        }
    }
    let mut wet_cells = Vec::new();
    let mut area = 0.0;
    let mut evap = 0.0;
    let mut volume = 0.0;
    for (j, &c) in cells.iter().enumerate() {
        let f = frac[j];
        if f <= 0.0 {
            if full {
                wet_cells.push((c, 0.0));
            }
            continue;
        }
        let ci = c as usize;
        wet_cells.push((c, f));
        area += f * grid.area_m2[ci];
        evap += f * inputs.lake_evaporation_m_yr[ci] * grid.area_m2[ci];
        // Volume of hypsometry segment j up to the level (trapezoid on the linear A(z)).
        let span = z[j + 1] - z[j];
        let z_hi = level.min(z[j + 1]).max(z[j]);
        let a_hi = if span > 0.0 {
            cum_a[j] + (z_hi - z[j]) / span * (cum_a[j + 1] - cum_a[j])
        } else {
            cum_a[j + 1]
        };
        volume += 0.5 * (cum_a[j] + a_hi) * (z_hi - z[j]);
    }
    let pit = cells[0];
    let depth = level - h[pit as usize];
    let kind = if full {
        LakeKind::Open
    } else if inflow <= 0.0 {
        LakeKind::Dry
    } else if depth < params.playa_max_depth_m || area < params.playa_max_area_m2 {
        LakeKind::Playa
    } else {
        LakeKind::Closed
    };
    let nd = &hier.nodes[k];
    let outflow = if full { inflow - hier.evap[k] } else { 0.0 };
    Lake {
        pit_cell: pit,
        sill_cell: nd.sill_cell,
        sill_m: sill,
        level_m: level,
        area_m2: area,
        volume_m3: volume,
        inflow_m3_yr: inflow,
        evaporation_m3_yr: evap,
        outflow_m3_yr: outflow,
        solute_flux_kg_yr: hier.solute[k],
        kind,
        cells: wet_cells,
        drains_to_ocean: nd.parent == NONE && nd.to_ocean,
    }
}
