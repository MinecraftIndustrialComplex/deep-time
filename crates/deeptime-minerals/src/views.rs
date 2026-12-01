// SPDX-License-Identifier: MPL-2.0
//! Pure read-side views over surviving anchored observations and physical surface fields.

use crate::{nonnegative, positive, require};
use deeptime_kernel::mesh::{CubedSphere, add3, geodesic_angle, scale3, try_normalize3};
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
}

impl LandformMetrics {
    /// Physical catalog thresholds. These affect the derived index only.
    fn classify(&self) -> DeepTimeResult<Option<WonderKind>> {
        use LandformMetrics::*;
        use WonderKind::*;
        let (kind, a, b, qualifies) = match *self {
            LayeredRiverIncision {
                depth_m: d,
                discharge_m3_s: q,
            } => (GrandCanyon, d, q, d >= 1000.0 && q >= 100.0),
            CaprockKnickpoint {
                drop_m: h,
                discharge_m3_s: q,
            } => (NiagaraWaterfall, h, q, h >= 30.0 && q >= 100.0),
            ResistantPlateau {
                relief_m: h,
                summit_width_m: w,
            } => (Tepui, h, w, h >= 300.0 && w >= h),
            CarbonateDissolution {
                tower_height_m: h,
                tower_width_m: w,
            } => (TowerKarst, h, w, h >= 30.0 && w > 0.0 && h >= w),
            GraniteExhumation {
                exposed_height_m: h,
                exposed_area_m2: a,
            } => (GraniteMonolith, h, a, h >= 100.0 && a >= 10000.0),
            JointedSandstoneErosion {
                pillar_height_m: h,
                pillar_width_m: w,
            } => (SandstonePillars, h, w, h >= 30.0 && w > 0.0 && h >= 2.0 * w),
            BasaltCooling {
                column_height_m: h,
                column_spacing_m: w,
            } => (ColumnarBasalt, h, w, h >= 3.0 && w > 0.0 && h >= 3.0 * w),
            DrownedGlacialTrough {
                water_depth_m: d,
                trough_length_m: l,
            } => (Fjord, d, l, d >= 50.0 && l >= 1000.0),
            OutburstScour {
                scoured_area_m2: a,
                peak_discharge_m3_s: q,
            } => (Scablands, a, q, a >= 1.0e6 && q >= 1.0e5),
            AnnularReefGrowth {
                lagoon_depth_m: d,
                reef_ring_fraction: f,
            } => {
                crate::fraction(f, "invalid reef ring fraction")?;
                (CoralAtoll, d, f, d >= 1.0 && f >= 0.75)
            }
            PlayaEvaporation {
                salt_area_m2: a,
                salt_thickness_m: h,
            } => (SaltFlat, a, h, a >= 1.0e6 && h >= 0.01),
            SpringCarbonateGrowth {
                terrace_area_m2: a,
                rim_height_m: h,
            } => (TravertineTerrace, a, h, a >= 100.0 && h >= 0.05),
        };
        nonnegative(a, "invalid landform measurement")?;
        nonnegative(b, "invalid landform measurement")?;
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
                    (deeptime_kernel::mesh::norm3(header.pos_unit) - 1.0).abs() < 1e-9,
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
    let sea = |c: usize| elevation_m[c] < 0.0;
    let river = |c: usize| !sea(c) && discharge_m3_s[c] >= 100.0;
    let mut harbor = vec![false; n];
    let mut coast = vec![false; n];
    let mut pass = vec![None; n];
    let mut downstream: Vec<usize> = (0..n).collect();
    for c in 0..n {
        let adj = neighbors(mesh, c);
        if sea(c) {
            let land = adj.iter().filter(|&&j| !sea(j)).count();
            coast[c] = land > 0;
            if (2..=3).contains(&land) && elevation_m[c] <= -3.0 {
                harbor[c] = true;
                for j in adj {
                    if !sea(j) {
                        harbor[j] = true;
                    }
                }
            }
            continue;
        }
        // Opposite high flanks and lower approaches distinguish a saddle from a summit.
        for i in 0..2 {
            let [a, b, h, k] = [adj[i], adj[i + 2], adj[(i + 1) % 4], adj[(i + 3) % 4]];
            if !sea(a)
                && !sea(b)
                && elevation_m[a].max(elevation_m[b]) < elevation_m[c]
                && elevation_m[h].min(elevation_m[k]) >= elevation_m[c] + 100.0
            {
                pass[c] = Some([a, b]);
            }
        }
        let mut steepest = 0.0;
        for (edge, j) in mesh.cell_edges[c].iter().zip(adj) {
            let grade =
                (elevation_m[c] - elevation_m[j]) / mesh.edges[*edge as usize].center_dist_m;
            if grade > steepest {
                steepest = grade;
                downstream[c] = j;
            }
        }
    }
    // Route each flat to its nearest draining edge. A closed flat drains to its
    // lowest-index cell. This avoids inventing inland watersheds on a flat coastal plain.
    let mut routed: Vec<_> = (0..n).map(|c| sea(c) || downstream[c] != c).collect();
    let mut front: VecDeque<_> = (0..n).filter(|&c| !sea(c) && routed[c]).collect();
    let route_flat =
        |front: &mut VecDeque<usize>, routed: &mut [bool], downstream: &mut [usize]| {
            while let Some(c) = front.pop_front() {
                for j in neighbors(mesh, c) {
                    if !routed[j] && elevation_m[j] == elevation_m[c] {
                        routed[j] = true;
                        downstream[j] = c;
                        front.push_back(j);
                    }
                }
            }
        };
    route_flat(&mut front, &mut routed, &mut downstream);
    for c in 0..n {
        if !routed[c] {
            routed[c] = true;
            front.push_back(c);
            route_flat(&mut front, &mut routed, &mut downstream);
        }
    }
    let mut roots: Vec<_> = (0..n)
        .map(|c| {
            (sea(c)
                || river(c)
                || pass[c].is_some()
                || harbor[c]
                || sea(downstream[c])
                || downstream[c] == c)
                .then_some(c)
        })
        .collect();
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
    let mut rows = BTreeMap::new();
    let mut nodes = Vec::<ProvinceNode>::new();
    let mut sums = Vec::<[f64; 2]>::new();
    let mut row_of = Vec::with_capacity(n);
    for (c, root) in roots.into_iter().enumerate() {
        let root = root.ok_or_else(|| DeepTimeError::invalid_config("unresolved watershed"))?;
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
                is_ocean: sea(root),
                has_natural_harbor: harbor[root],
                mineral_sites: Vec::new(),
            });
            sums.push([0.0; 2]);
            row
        });
        row_of.push(row);
        let p = &mut nodes[row];
        let area = mesh.area_m2[c];
        p.area_m2 += area;
        p.centroid_unit = add3(p.centroid_unit, scale3(mesh.pos[c], area));
        sums[row][0] += area * elevation_m[c];
        sums[row][1] += area * arable_frac[c];
    }
    for (node, [z, a]) in nodes.iter_mut().zip(sums) {
        node.centroid_unit = try_normalize3(node.centroid_unit)
            .ok_or_else(|| DeepTimeError::invalid_config("undefined province centroid"))?;
        node.mean_elevation_m = (z / node.area_m2) as f32;
        node.arable_fraction = (a / node.area_m2) as f32;
    }
    let mut site_ids = BTreeSet::new();
    for &(c, id) in mineral_sites {
        require(
            c < n && id != StableId::ZERO && site_ids.insert(id),
            "invalid or duplicate mineral site",
        )?;
        nodes[row_of[c]].mineral_sites.push(id);
    }
    for p in &mut nodes {
        p.mineral_sites.sort_unstable();
    }

    let mut corridors = BTreeMap::new();
    for edge in &mesh.edges {
        let [a, b] = edge.cells.map(|c| c as usize);
        if row_of[a] == row_of[b] {
            continue;
        }
        let is_pass = pass[a].is_some_and(|approach| approach.contains(&b))
            || pass[b].is_some_and(|approach| approach.contains(&a));
        let kind = if (river(a) && downstream[a] == b) || (river(b) && downstream[b] == a) {
            CorridorKind::RiverNavigable
        } else if sea(a) && sea(b) && !coast[a] && !coast[b] {
            CorridorKind::OpenOceanLane
        } else if sea(a) || sea(b) {
            CorridorKind::CoastalSeaLane
        } else if is_pass {
            CorridorKind::MountainPass
        } else {
            CorridorKind::LandBorder
        };
        let na = &nodes[row_of[a]];
        let nb = &nodes[row_of[b]];
        let length = edge.center_dist_m
            + mesh.radius_m()
                * (geodesic_angle(na.centroid_unit, mesh.pos[a])
                    + geodesic_angle(nb.centroid_unit, mesh.pos[b]));
        let cost = 1.0 + (elevation_m[a] - elevation_m[b]).abs() / edge.center_dist_m;
        positive(length, "invalid corridor length")?;
        let from = na.stable_id.min(nb.stable_id);
        let to = na.stable_id.max(nb.stable_id);
        let e = ProvinceEdge {
            from,
            to,
            kind,
            length_m: length,
            traversal_cost: cost as f32,
        };
        let current = corridors
            .entry((from, to, kind as u8))
            .or_insert_with(|| e.clone());
        if length < current.length_m {
            *current = e;
        }
    }
    nodes.sort_by_key(|p| p.stable_id);
    Ok(ProvinceGraph {
        nodes,
        edges: corridors.into_values().collect(),
    })
}
