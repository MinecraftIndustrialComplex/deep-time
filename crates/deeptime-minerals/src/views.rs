// SPDX-License-Identifier: MPL-2.0
//! Pure read-side views over surviving anchored observations and physical surface fields.

use crate::{fraction, nonnegative, positive, require};
use deeptime_kernel::mesh::{CubedSphere, add3, geodesic_angle, norm3, scale3, try_normalize3};
use deeptime_model::{
    CausalEvent, CorridorKind, DeepTimeError, DeepTimeResult, ProvinceEdge, ProvinceGraph,
    ProvinceNode, ReadModel, StableId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WonderKind {
    GrandCanyon,
    NiagaraWaterfall,
    Tepui,
    TowerKarst,
    GraniteMonolith,
    SandstonePillars,
    ColumnarBasalt,
    Fjord,
    Scablands,
    CoralAtoll,
    SaltFlat,
    TravertineTerrace,
}

/// Published measurements of a physical feature. Producers can embed a LandformObservation
/// under the "landform_observation" key of their normal anchored payload.
/// The decision to list a feature is made only when reading that snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "process", rename_all = "snake_case")]
pub enum LandformMetrics {
    LayeredRiverIncision {
        depth_m: f64,
        discharge_m3_s: f64,
    },
    CaprockKnickpoint {
        drop_m: f64,
        discharge_m3_s: f64,
    },
    ResistantPlateau {
        relief_m: f64,
        summit_width_m: f64,
    },
    CarbonateDissolution {
        tower_height_m: f64,
        tower_width_m: f64,
    },
    GraniteExhumation {
        exposed_height_m: f64,
        exposed_area_m2: f64,
    },
    JointedSandstoneErosion {
        pillar_height_m: f64,
        pillar_width_m: f64,
    },
    BasaltCooling {
        column_height_m: f64,
        column_spacing_m: f64,
    },
    DrownedGlacialTrough {
        water_depth_m: f64,
        trough_length_m: f64,
    },
    OutburstScour {
        scoured_area_m2: f64,
        peak_discharge_m3_s: f64,
    },
    AnnularReefGrowth {
        lagoon_depth_m: f64,
        reef_ring_fraction: f64,
    },
    PlayaEvaporation {
        salt_area_m2: f64,
        salt_thickness_m: f64,
    },
    SpringCarbonateGrowth {
        terrace_area_m2: f64,
        rim_height_m: f64,
    },
    /// A volcanic edifice built by eruption (arc stratovolcano or hotspot shield). Records the
    /// formation link for "why here?"; no wonder class of its own.
    VolcanicConstruction {
        edifice_height_m: f64,
        base_radius_m: f64,
    },
    /// An impact crater excavated by a hypervelocity strike. Formation link only.
    ImpactExcavation {
        rim_diameter_m: f64,
        depth_m: f64,
    },
    /// A dune erg accumulated by wind over a sand supply. Formation link only.
    AeolianAccumulation {
        erg_area_m2: f64,
        dune_height_m: f64,
    },
}

impl LandformMetrics {
    /// Physical catalog thresholds. These affect the derived index only.
    /// Each process reports two measurements; both must be finite and nonnegative.
    fn classify(&self) -> DeepTimeResult<Option<WonderKind>> {
        use LandformMetrics as M;
        use WonderKind as W;
        let (kind, first, second, qualifies) = match *self {
            M::LayeredRiverIncision {
                depth_m,
                discharge_m3_s,
            } => (
                W::GrandCanyon,
                depth_m,
                discharge_m3_s,
                depth_m >= 1000.0 && discharge_m3_s >= 100.0,
            ),
            M::CaprockKnickpoint {
                drop_m,
                discharge_m3_s,
            } => (
                W::NiagaraWaterfall,
                drop_m,
                discharge_m3_s,
                drop_m >= 30.0 && discharge_m3_s >= 100.0,
            ),
            M::ResistantPlateau {
                relief_m,
                summit_width_m,
            } => (
                W::Tepui,
                relief_m,
                summit_width_m,
                relief_m >= 300.0 && summit_width_m >= relief_m,
            ),
            M::CarbonateDissolution {
                tower_height_m,
                tower_width_m,
            } => (
                W::TowerKarst,
                tower_height_m,
                tower_width_m,
                tower_height_m >= 30.0 && tower_width_m > 0.0 && tower_height_m >= tower_width_m,
            ),
            M::GraniteExhumation {
                exposed_height_m,
                exposed_area_m2,
            } => (
                W::GraniteMonolith,
                exposed_height_m,
                exposed_area_m2,
                exposed_height_m >= 100.0 && exposed_area_m2 >= 10000.0,
            ),
            M::JointedSandstoneErosion {
                pillar_height_m,
                pillar_width_m,
            } => (
                W::SandstonePillars,
                pillar_height_m,
                pillar_width_m,
                pillar_height_m >= 30.0
                    && pillar_width_m > 0.0
                    && pillar_height_m >= 2.0 * pillar_width_m,
            ),
            M::BasaltCooling {
                column_height_m,
                column_spacing_m,
            } => (
                W::ColumnarBasalt,
                column_height_m,
                column_spacing_m,
                column_height_m >= 3.0
                    && column_spacing_m > 0.0
                    && column_height_m >= 3.0 * column_spacing_m,
            ),
            M::DrownedGlacialTrough {
                water_depth_m,
                trough_length_m,
            } => (
                W::Fjord,
                water_depth_m,
                trough_length_m,
                water_depth_m >= 50.0 && trough_length_m >= 1000.0,
            ),
            M::OutburstScour {
                scoured_area_m2,
                peak_discharge_m3_s,
            } => (
                W::Scablands,
                scoured_area_m2,
                peak_discharge_m3_s,
                scoured_area_m2 >= 1.0e6 && peak_discharge_m3_s >= 1.0e5,
            ),
            M::AnnularReefGrowth {
                lagoon_depth_m,
                reef_ring_fraction,
            } => {
                fraction(reef_ring_fraction, "invalid reef ring fraction")?;
                (
                    W::CoralAtoll,
                    lagoon_depth_m,
                    reef_ring_fraction,
                    lagoon_depth_m >= 1.0 && reef_ring_fraction >= 0.75,
                )
            }
            M::PlayaEvaporation {
                salt_area_m2,
                salt_thickness_m,
            } => (
                W::SaltFlat,
                salt_area_m2,
                salt_thickness_m,
                salt_area_m2 >= 1.0e6 && salt_thickness_m >= 0.01,
            ),
            M::SpringCarbonateGrowth {
                terrace_area_m2,
                rim_height_m,
            } => (
                W::TravertineTerrace,
                terrace_area_m2,
                rim_height_m,
                terrace_area_m2 >= 100.0 && rim_height_m >= 0.05,
            ),
            // Processes that carry a formation link but no wonder class of their own.
            M::VolcanicConstruction {
                edifice_height_m: first,
                base_radius_m: second,
            }
            | M::ImpactExcavation {
                rim_diameter_m: first,
                depth_m: second,
            }
            | M::AeolianAccumulation {
                erg_area_m2: first,
                dune_height_m: second,
            } => {
                nonnegative(first, "invalid landform measurement")?;
                nonnegative(second, "invalid landform measurement")?;
                return Ok(None);
            }
        };
        nonnegative(first, "invalid landform measurement")?;
        nonnegative(second, "invalid landform measurement")?;
        Ok(qualifies.then_some(kind))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LandformObservation {
    pub formation_event: StableId,
    pub metrics: LandformMetrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wonder {
    pub stable_id: StableId,
    pub anchor_id: StableId,
    pub kind: WonderKind,
    pub pos_unit: [f64; 3],
    pub footprint_radius_m: f64,
    pub metrics: LandformMetrics,
    /// Topological order, oldest causal ancestors first and formation last.
    pub causal_events: Vec<StableId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WonderRegistry {
    pub wonders: Vec<Wonder>,
}

/// Causal ancestry of `root` in topological order, oldest first and `root` last.
/// Every ancestor must exist and predate the snapshot; cycles are errors.
fn causal_chain(
    root: StableId,
    events: &BTreeMap<StableId, &CausalEvent>,
    time_s: f64,
) -> DeepTimeResult<Vec<StableId>> {
    let mut chain = Vec::new();
    let mut done = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut visit = vec![(root, false)];
    while let Some((id, postorder)) = visit.pop() {
        if done.contains(&id) {
            continue;
        }
        if postorder {
            active.remove(&id);
            done.insert(id);
            chain.push(id);
        } else {
            let event = events.get(&id).ok_or_else(|| {
                DeepTimeError::invalid_config(format!("missing causal event {id}"))
            })?;
            require(event.sim_time_s <= time_s, "causal event after snapshot")?;
            require(active.insert(id), "cycle in landform provenance")?;
            visit.push((id, true));
            for &cause in event.causes.iter().rev() {
                visit.push((cause, false));
            }
        }
    }
    Ok(chain)
}

impl WonderRegistry {
    /// List every surviving anchored feature whose published measurements qualify,
    /// sorted by derived wonder id.
    pub fn from_read_model(model: &ReadModel) -> DeepTimeResult<Self> {
        let events: BTreeMap<_, _> = model.events.iter().map(|e| (e.stable_id, e)).collect();
        require(
            events.len() == model.events.len(),
            "duplicate event in snapshot",
        )?;
        let mut wonders = Vec::new();
        for header in &model.anchored_headers {
            if header.birth_time_s > model.sim_time_s
                || header.death_time_s.is_some_and(|t| t <= model.sim_time_s)
            {
                continue;
            }
            let Some(data) = model
                .anchored_payloads
                .get(&header.stable_id)
                .and_then(|v| v.get("landform_observation"))
            else {
                continue;
            };
            let observation: LandformObservation =
                serde_json::from_value(data.clone()).map_err(|e| {
                    DeepTimeError::invalid_config(format!("landform {}: {e}", header.stable_id))
                })?;
            if let Some(kind) = observation.metrics.classify()? {
                require(
                    (norm3(header.pos_unit) - 1.0).abs() < 1e-9,
                    "invalid wonder position",
                )?;
                nonnegative(header.footprint_radius_m, "invalid wonder footprint")?;
                let causal_events =
                    causal_chain(observation.formation_event, &events, model.sim_time_s)?;
                wonders.push(Wonder {
                    stable_id: StableId::derive_u64("landform.wonder", 0, 0, header.stable_id.0),
                    anchor_id: header.stable_id,
                    kind,
                    pos_unit: header.pos_unit,
                    footprint_radius_m: header.footprint_radius_m,
                    metrics: observation.metrics,
                    causal_events,
                });
            }
        }
        wonders.sort_by_key(|w| w.stable_id);
        require(
            wonders.windows(2).all(|w| w[0].stable_id != w[1].stable_id),
            "duplicate wonder anchor",
        )?;
        Ok(Self { wonders })
    }
}

/// Mean discharge that makes a land cell a navigable river reach (m^3/s).
const NAVIGABLE_DISCHARGE_M3_S: f64 = 100.0;
/// Minimum water depth of a sheltered harbor cell (m below sea level).
const HARBOR_MIN_DEPTH_M: f64 = 3.0;
/// Both flanks of a mountain pass rise at least this far above the saddle (m).
const PASS_MIN_FLANK_RELIEF_M: f64 = 100.0;

/// The four edge neighbours of a cell, counter-clockwise from the `-eta` side,
/// so entries `i` and `i + 2` are on opposite sides.
fn neighbors(mesh: &CubedSphere, cell: usize) -> [usize; 4] {
    mesh.cell_edges[cell].map(|e| {
        let [a, b] = mesh.edges[e as usize].cells;
        if cell == a as usize {
            b as usize
        } else {
            a as usize
        }
    })
}

/// Validated surface fields shared by the province graph passes.
struct SurfaceFields<'a> {
    mesh: &'a CubedSphere,
    elevation_m: &'a [f64],
    discharge_m3_s: &'a [f64],
}

impl SurfaceFields<'_> {
    fn is_sea(&self, cell: usize) -> bool {
        self.elevation_m[cell] < 0.0
    }

    fn is_river(&self, cell: usize) -> bool {
        !self.is_sea(cell) && self.discharge_m3_s[cell] >= NAVIGABLE_DISCHARGE_M3_S
    }

    /// Coastal sea cells, and harbors: deep enough sea cells embayed by two or
    /// three land neighbours, plus the land cells that enclose them.
    fn coast_and_harbors(&self) -> (Vec<bool>, Vec<bool>) {
        let n = self.mesh.cell_count();
        let mut coast = vec![false; n];
        let mut harbor = vec![false; n];
        for cell in (0..n).filter(|&c| self.is_sea(c)) {
            let adjacent = neighbors(self.mesh, cell);
            let land = adjacent.iter().filter(|&&j| !self.is_sea(j)).count();
            coast[cell] = land > 0;
            if (2..=3).contains(&land) && self.elevation_m[cell] <= -HARBOR_MIN_DEPTH_M {
                harbor[cell] = true;
                for j in adjacent {
                    if !self.is_sea(j) {
                        harbor[j] = true;
                    }
                }
            }
        }
        (coast, harbor)
    }

    /// Land saddles: two opposite land neighbours lie lower (the approaches) and
    /// the other two rise well above (the flanks), which separates a pass from a
    /// summit. The value is the pair of approach cells.
    fn pass_approaches(&self, cell: usize) -> Option<[usize; 2]> {
        let z = self.elevation_m;
        let adjacent = neighbors(self.mesh, cell);
        let mut approaches = None;
        for i in 0..2 {
            let [a, b] = [adjacent[i], adjacent[i + 2]];
            let [flank_a, flank_b] = [adjacent[(i + 1) % 4], adjacent[(i + 3) % 4]];
            if !self.is_sea(a)
                && !self.is_sea(b)
                && z[a].max(z[b]) < z[cell]
                && z[flank_a].min(z[flank_b]) >= z[cell] + PASS_MIN_FLANK_RELIEF_M
            {
                approaches = Some([a, b]);
            }
        }
        approaches
    }

    /// Steepest-descent receiver of a land cell, or the cell itself when no
    /// neighbour is lower. Ties keep the first edge in counter-clockwise order.
    fn steepest_descent(&self, cell: usize) -> usize {
        let mut steepest = 0.0;
        let mut receiver = cell;
        for (edge, j) in self.mesh.cell_edges[cell]
            .iter()
            .zip(neighbors(self.mesh, cell))
        {
            let grade = (self.elevation_m[cell] - self.elevation_m[j])
                / self.mesh.edges[*edge as usize].center_dist_m;
            if grade > steepest {
                steepest = grade;
                receiver = j;
            }
        }
        receiver
    }

    /// Route each flat to its nearest draining edge by breadth-first search over
    /// equal elevations. A closed flat drains to its lowest-index cell. This
    /// avoids inventing inland watersheds on a flat coastal plain.
    fn route_flats(&self, downstream: &mut [usize]) {
        let n = downstream.len();
        let mut routed: Vec<_> = (0..n)
            .map(|c| self.is_sea(c) || downstream[c] != c)
            .collect();
        let mut front: VecDeque<_> = (0..n).filter(|&c| !self.is_sea(c) && routed[c]).collect();
        let spread =
            |front: &mut VecDeque<usize>, routed: &mut [bool], downstream: &mut [usize]| {
                while let Some(c) = front.pop_front() {
                    for j in neighbors(self.mesh, c) {
                        if !routed[j] && self.elevation_m[j] == self.elevation_m[c] {
                            routed[j] = true;
                            downstream[j] = c;
                            front.push_back(j);
                        }
                    }
                }
            };
        spread(&mut front, &mut routed, downstream);
        for c in 0..n {
            if !routed[c] {
                routed[c] = true;
                front.push_back(c);
                spread(&mut front, &mut routed, downstream);
            }
        }
    }
}

/// Province root of every cell. Roots are sea cells, explicit waypoints
/// (river reaches, passes, harbors), cells draining straight to the sea and
/// closed basins. Every other cell joins the root it drains to. The receiver
/// graph is acyclic: descent strictly lowers elevation and flats form a tree.
fn drainage_roots(
    is_root: impl Fn(usize) -> bool,
    downstream: &[usize],
) -> DeepTimeResult<Vec<usize>> {
    let n = downstream.len();
    let mut roots: Vec<_> = (0..n).map(|c| is_root(c).then_some(c)).collect();
    let mut path = Vec::new();
    for c in 0..n {
        let mut next = c;
        let root = loop {
            if let Some(root) = roots[next] {
                break root;
            }
            path.push(next);
            next = downstream[next];
        };
        for j in path.drain(..) {
            roots[j] = Some(root);
        }
    }
    roots
        .into_iter()
        .map(|root| root.ok_or_else(|| DeepTimeError::invalid_config("unresolved watershed")))
        .collect()
}

/// Partition land by drainage outlet. Navigable reaches and pass saddles remain explicit
/// waypoints within catchments. Marine cells are lane waypoints. Elevation is signed
/// relative to sea level; arable fractions are area-weighted. Each site belongs to one cell.
pub fn build_province_graph(
    mesh: &CubedSphere,
    elevation_m: &[f64],
    discharge_m3_s: &[f64],
    arable_frac: &[f64],
    mineral_sites: &[(usize, StableId)],
) -> DeepTimeResult<ProvinceGraph> {
    let n = mesh.cell_count();
    require(
        [elevation_m.len(), discharge_m3_s.len(), arable_frac.len()]
            .iter()
            .all(|&m| m == n),
        "province field shape mismatch",
    )?;
    require(
        elevation_m
            .iter()
            .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
            && discharge_m3_s.iter().all(|&q| q.is_finite() && q >= 0.0)
            && arable_frac.iter().all(|a| (0.0..=1.0).contains(a)),
        "invalid province field",
    )?;
    let surface = SurfaceFields {
        mesh,
        elevation_m,
        discharge_m3_s,
    };
    let (coast, harbor) = surface.coast_and_harbors();
    let pass: Vec<_> = (0..n)
        .map(|c| {
            if surface.is_sea(c) {
                None
            } else {
                surface.pass_approaches(c)
            }
        })
        .collect();
    let mut downstream: Vec<usize> = (0..n)
        .map(|c| {
            if surface.is_sea(c) {
                c
            } else {
                surface.steepest_descent(c)
            }
        })
        .collect();
    surface.route_flats(&mut downstream);
    let roots = drainage_roots(
        |c| {
            surface.is_sea(c)
                || surface.is_river(c)
                || pass[c].is_some()
                || harbor[c]
                || surface.is_sea(downstream[c])
                || downstream[c] == c
        },
        &downstream,
    )?;

    // One node per root, in order of first appearance; area-weighted sums.
    let mut rows = BTreeMap::new();
    let mut nodes = Vec::<ProvinceNode>::new();
    let mut weighted_sums = Vec::<[f64; 2]>::new();
    let mut row_of = Vec::with_capacity(n);
    for (c, root) in roots.into_iter().enumerate() {
        let row = *rows.entry(root).or_insert_with(|| {
            let row = nodes.len();
            nodes.push(ProvinceNode {
                stable_id: StableId::derive_u64(
                    "geography.province",
                    mesh.face_res() as u64,
                    0,
                    root as u64,
                ),
                centroid_unit: [0.0; 3],
                area_m2: 0.0,
                mean_elevation_m: 0.0,
                arable_fraction: 0.0,
                is_ocean: surface.is_sea(root),
                has_natural_harbor: harbor[root],
                mineral_sites: Vec::new(),
            });
            weighted_sums.push([0.0; 2]);
            row
        });
        row_of.push(row);
        let node = &mut nodes[row];
        let area = mesh.area_m2[c];
        node.area_m2 += area;
        node.centroid_unit = add3(node.centroid_unit, scale3(mesh.pos[c], area));
        weighted_sums[row][0] += area * elevation_m[c];
        weighted_sums[row][1] += area * arable_frac[c];
    }
    for (node, [elevation_sum, arable_sum]) in nodes.iter_mut().zip(weighted_sums) {
        node.centroid_unit = try_normalize3(node.centroid_unit)
            .ok_or_else(|| DeepTimeError::invalid_config("undefined province centroid"))?;
        node.mean_elevation_m = (elevation_sum / node.area_m2) as f32;
        node.arable_fraction = (arable_sum / node.area_m2) as f32;
    }
    let mut site_ids = BTreeSet::new();
    for &(c, id) in mineral_sites {
        require(
            c < n && id != StableId::ZERO && site_ids.insert(id),
            "invalid or duplicate mineral site",
        )?;
        nodes[row_of[c]].mineral_sites.push(id);
    }
    for node in &mut nodes {
        node.mineral_sites.sort_unstable();
    }

    // Keep the shortest crossing per (province pair, corridor kind).
    let mut corridors = BTreeMap::new();
    for edge in &mesh.edges {
        let [a, b] = edge.cells.map(|c| c as usize);
        if row_of[a] == row_of[b] {
            continue;
        }
        let is_pass = pass[a].is_some_and(|approach| approach.contains(&b))
            || pass[b].is_some_and(|approach| approach.contains(&a));
        let (sea_a, sea_b) = (surface.is_sea(a), surface.is_sea(b));
        let kind = if (surface.is_river(a) && downstream[a] == b)
            || (surface.is_river(b) && downstream[b] == a)
        {
            CorridorKind::RiverNavigable
        } else if sea_a && sea_b && !coast[a] && !coast[b] {
            CorridorKind::OpenOceanLane
        } else if sea_a || sea_b {
            CorridorKind::CoastalSeaLane
        } else if is_pass {
            CorridorKind::MountainPass
        } else {
            CorridorKind::LandBorder
        };
        let node_a = &nodes[row_of[a]];
        let node_b = &nodes[row_of[b]];
        // Centroid to crossing to centroid, along great circles.
        let length = edge.center_dist_m
            + mesh.radius_m()
                * (geodesic_angle(node_a.centroid_unit, mesh.pos[a])
                    + geodesic_angle(node_b.centroid_unit, mesh.pos[b]));
        let cost = 1.0 + (elevation_m[a] - elevation_m[b]).abs() / edge.center_dist_m;
        positive(length, "invalid corridor length")?;
        let from = node_a.stable_id.min(node_b.stable_id);
        let to = node_a.stable_id.max(node_b.stable_id);
        let corridor = ProvinceEdge {
            from,
            to,
            kind,
            length_m: length,
            traversal_cost: cost as f32,
        };
        let current = corridors
            .entry((from, to, kind as u8))
            .or_insert_with(|| corridor.clone());
        if length < current.length_m {
            *current = corridor;
        }
    }
    nodes.sort_by_key(|p| p.stable_id);
    Ok(ProvinceGraph {
        nodes,
        edges: corridors.into_values().collect(),
    })
}
