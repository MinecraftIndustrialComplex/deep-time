// SPDX-License-Identifier: MPL-2.0
//! Discrete features: anchored landforms (volcanoes and moats, impacts, karst, reefs, granite
//! domes, pillar fields, dune ergs), hydrology-born wonders (canyons, waterfalls, tepuis, salt
//! flats, fjords, scablands, travertine), temporal mineral deposits with erosion tombstoning and
//! placers, and petroleum kitchens. Every feature carries a namespaced causal formation event so
//! `WonderRegistry` can answer "why here?".

use super::context::{EngineContext, EpochLog};
use super::export::{
    KIND_CANYON, KIND_FJORD, KIND_SALT_FLAT, KIND_SCABLAND, KIND_TEPUI, KIND_TRAVERTINE,
    KIND_WATERFALL,
};
use super::geo::{thicknesses, yr};
use super::presets::{CrustScheme, YEAR_S};
use super::state::{CoupledState, PetroleumSystem, segment_centroid};
use deeptime_kernel::mesh::{cross3, dot3, lat_lon};
use deeptime_model::{
    AnchoredHeader, AnchoredKindId, CausalEvent, DeepTimeError, DeepTimeResult, MaterialId, SimEra,
    StableId, StrataStack,
};
use deeptime_physics::landforms::impacts::{ImpactCrater, ImpactOutcome, Projectile};
use deeptime_physics::landforms::karst::{KarstClass, KarstField, KarstForcing};
use deeptime_physics::landforms::monoliths_ergs::{
    DomeInputs, DuneErg, GraniteDome, PillarField, PillarInputs, WindBin, pillar_susceptibility,
};
use deeptime_physics::landforms::reefs::{ReefComplex, ReefMorphology, thermal_factor};
use deeptime_physics::landforms::volcanoes::{VolcanoEdifice, max_edifice_height_m};
use deeptime_physics::landforms::{
    KIND_IMPACT_CRATER, KIND_KARST_FIELD, KIND_PILLAR_FIELD, KIND_REEF_COMPLEX, KIND_VOLCANO,
    Landform, Placement, decode_payload,
};
use deeptime_physics::mantle::{EVENT_LIP_ERUPTION, EVENT_PLUME_BIRTH, PlumePhase};
use deeptime_physics::minerals::catalog::{DepositType, Emplacement};
use deeptime_physics::minerals::census::{EVENT_DEPOSIT_CENSUS, deposit_census};
use deeptime_physics::minerals::deposits::{
    BrineFlow, BrineTrap, DepositFate, DepositKind, DepositProfile, Lens, MINERAL_BODY_KIND,
    MineralBody, MineralProvenance, MineralSystem, SystemScores,
};
use deeptime_physics::minerals::petroleum::{MigrationNetwork, OilKitchen, StructuralTrap};
use deeptime_physics::minerals::views::{LandformMetrics, LandformObservation};
use deeptime_physics::structure::{
    BodyFrame, DatedEvent, IntrusionEvent, IntrusionShape, StructuralEvent, ThermalSheet,
};
use deeptime_physics::tectonics::{BoundaryClass, BoundaryState};
use deeptime_runtime::{AnchoredPayload, AnchoredRecord, AnchoredStore, CarrierStore, Philox4x64};
use std::collections::BTreeMap;

/// Formation key of the first flood-basalt unit laid on a carrier in an epoch.
const LIP_FORMATION_TAG: u8 = 3;
/// Formation keys `base + k` of the `k`-th overlapping flood-basalt unit in the same epoch.
const LIP_OVERLAP_TAG_BASE: u8 = 0x30;
/// Formation keys `base + k` of the `k`-th hotspot-tail basalt unit on a carrier in an epoch.
const HOTSPOT_TAG_BASE: u8 = 0x70;
/// Ratio of total crustal magmatic addition (intrusive gabbro root + extrusive basalt flows)
/// to extrusive lava flux on oceanic/continental hotspots (White et al. 2006 ~5:1).
const HOTSPOT_INTRUSIVE_MULT: f64 = 5.0;
/// Characteristic radius (m) of a hotspot volcanic shield & underplate root on the macro mesh.
const HOTSPOT_ROOT_RADIUS_M: f64 = 220_000.0;

/// Typical flood-basalt pile thickness used to turn an erupted LIP volume into its area (m).
pub const LIP_PILE_THICKNESS_M: f64 = 1_000.0;

/// Area of one dune erg record (m^2).
const ERG_AREA_M2: f64 = 1.0e9;

/// Construction metrics of a volcanic edifice (formation link only, no wonder class).
fn volcanic_metrics(v: &VolcanoEdifice) -> LandformMetrics {
    LandformMetrics::VolcanicConstruction {
        edifice_height_m: v.height_above_basement_m.max(0.0),
        base_radius_m: v.base_radius_m.max(0.0),
    }
}

/// Excavation metrics of an impact crater: rim diameter and the depth its degraded relief
/// keeps (formation link only, no wonder class).
fn crater_metrics(c: &ImpactCrater) -> LandformMetrics {
    LandformMetrics::ImpactExcavation {
        rim_diameter_m: c.final_diameter_m.max(0.0),
        depth_m: (c.final_depth_m * c.relief_fraction).max(0.0),
    }
}

/// Inserts or replaces an anchored record, embedding the landform observation for the
/// `WonderRegistry` read side.
pub fn upsert(
    anchored: &mut AnchoredStore,
    mut rec: AnchoredRecord,
    obs: Option<&LandformObservation>,
) -> DeepTimeResult<()> {
    if let Some(o) = obs {
        match &mut rec.payload {
            AnchoredPayload::Json(serde_json::Value::Object(map)) => {
                map.insert("landform_observation".into(), serde_json::to_value(o)?);
            }
            _ => {
                return Err(DeepTimeError::invalid_config(
                    "landform payload is not a JSON object",
                ));
            }
        }
    }
    let rows = anchored.tables.entry(rec.header.kind_id).or_default();
    match rows
        .iter()
        .position(|r| r.header.stable_id == rec.header.stable_id)
    {
        Some(i) => rows[i] = rec,
        None => rows.push(rec),
    }
    Ok(())
}

/// Formation event of a feature, keyed by kind and host.
#[allow(clippy::too_many_arguments)]
fn formation_event(
    ctx: &EngineContext,
    kind: &str,
    host: StableId,
    era: &SimEra,
    epoch: u64,
    t: f64,
    pos: [f64; 3],
    causes: Vec<StableId>,
    payload: serde_json::Value,
) -> CausalEvent {
    let mut key = host.0.to_le_bytes().to_vec();
    key.extend_from_slice(kind.as_bytes());
    CausalEvent {
        stable_id: StableId::derive("core.v3.feature_event", ctx.params.seed(), epoch, &key),
        kind: kind.to_string(),
        era: era.clone(),
        epoch,
        sim_time_s: t,
        pos_unit: Some(pos),
        causes,
        payload,
    }
}

/// Entity identity events so every causal reference (plume ids, boundary segment ids) resolves
/// to an event in the published log. A plume identity is caused by its exact birth event.
pub fn identity_events(
    ctx: &EngineContext,
    st: &CoupledState,
    new_events: &[CausalEvent],
    boundaries: &BoundaryState,
    era: &SimEra,
    epoch: u64,
    t: f64,
) -> Vec<CausalEvent> {
    let mut known: std::collections::BTreeSet<StableId> =
        st.events.iter().map(|e| e.stable_id).collect();
    known.extend(new_events.iter().map(|e| e.stable_id));
    let births: Vec<&CausalEvent> = new_events
        .iter()
        .chain(st.events.iter())
        .filter(|e| e.kind == EVENT_PLUME_BIRTH)
        .collect();
    let mut out = Vec::new();
    for p in &st.mantle.plumes.plumes {
        if known.contains(&p.id) {
            continue;
        }
        let mut key = p.id.0.to_le_bytes().to_vec();
        key.extend_from_slice(EVENT_PLUME_BIRTH.as_bytes());
        let birth = births
            .iter()
            .find(|e| {
                StableId::derive(EVENT_PLUME_BIRTH, ctx.params.seed(), e.epoch, &key) == e.stable_id
            })
            .map(|e| e.stable_id);
        known.insert(p.id);
        out.push(CausalEvent {
            stable_id: p.id,
            kind: "mantle.plume_identity".into(),
            era: era.clone(),
            epoch,
            sim_time_s: t,
            pos_unit: Some(p.pos_unit),
            causes: birth.into_iter().collect(),
            payload: serde_json::json!({ "birth_time_s": p.birth_time_s }),
        });
    }
    for seg in &boundaries.segments {
        if !known.contains(&seg.id) {
            known.insert(seg.id);
            out.push(CausalEvent {
                stable_id: seg.id,
                kind: "tectonics.segment_identity".into(),
                era: era.clone(),
                epoch,
                sim_time_s: t,
                pos_unit: segment_centroid(&ctx.mesh.pos, &seg.cells),
                causes: Vec::new(),
                payload: serde_json::json!({
                    "class": seg.class.slug(),
                    "born_epoch": seg.born_epoch,
                }),
            });
        }
    }
    // Any remaining referenced entity (e.g. a plume that died within the step).
    for e in new_events {
        for c in &e.causes {
            if !known.contains(c) {
                known.insert(*c);
                // Placed where the referencing event happened (planet-wide when it has no
                // position either).
                out.push(CausalEvent {
                    stable_id: *c,
                    kind: "core.entity_identity".into(),
                    era: era.clone(),
                    epoch,
                    sim_time_s: e.sim_time_s,
                    pos_unit: e.pos_unit,
                    causes: Vec::new(),
                    payload: serde_json::json!({ "referenced_by": e.kind }),
                });
            }
        }
    }
    out
}

fn placement(ctx: &EngineContext, st: &CoupledState, i: usize, epoch: u64, t: f64) -> Placement {
    Placement {
        seed: ctx.params.seed(),
        epoch,
        pos_unit: st.carriers.pos_unit[i],
        birth_time_s: t,
        host_carrier_id: st.carriers.stable_id[i],
        gravity_m_s2: ctx.spec.gravity_m_s2,
    }
}

fn top_live(stack: &StrataStack) -> Option<usize> {
    let limit = stack.truncation_index.min(stack.units.len());
    (0..limit)
        .rev()
        .find(|&k| stack.units[k].remaining_thickness_m > 0.0)
}

fn top_material(stack: &StrataStack) -> Option<MaterialId> {
    top_live(stack).map(|k| stack.units[k].material_id)
}

fn is_carbonate(ctx: &EngineContext, m: MaterialId) -> DeepTimeResult<bool> {
    let key = &ctx.materials.get(m)?.key;
    Ok(["limestone", "dolostone", "chalk", "marble"]
        .iter()
        .any(|k| key.ends_with(k)))
}

fn segment_cause(st: &CoupledState, c: usize) -> Vec<StableId> {
    let b = &st.tectonics.boundaries;
    match b.segment_of_cell.get(c) {
        Some(&s) if s != BoundaryState::NO_SEGMENT => vec![b.segments[s as usize].id],
        _ => Vec::new(),
    }
}

fn sea_level_rel(st: &CoupledState) -> f64 {
    if st.surface.ocean.iter().any(|&o| o) {
        0.0
    } else {
        st.surface
            .elevation_m
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min)
            - 1.0
    }
}

/// Context passed from the macro epoch to the feature stage.
pub struct FeatureInputs<'a> {
    pub era: SimEra,
    pub epoch: u64,
    pub t0: f64,
    pub t1: f64,
    pub new_events: &'a [CausalEvent],
    pub collision_cells: &'a [u32],
    pub energy_event: StableId,
}

/// Landform, wonder, structure-intrusion and mineral stage. Returns the erupted LIP volume (m^3)
/// for the carbon ledger.
pub fn features_stage(
    ctx: &EngineContext,
    st: &mut CoupledState,
    inp: &FeatureInputs<'_>,
    log: &mut EpochLog,
) -> DeepTimeResult<f64> {
    let n = ctx.n();
    let epoch = inp.epoch;
    let t1 = inp.t1;
    let dt_yr = yr(inp.t1 - inp.t0);
    let era = inp.era.clone();
    let lf = &ctx.params.landforms;
    let plate = lf.plate();
    let g = ctx.spec.gravity_m_s2;
    let sea = sea_level_rel(st);
    let photic = lf.reef.photic_depth_m();
    let cap = lf.max_new_per_kind_per_epoch;
    let mut events: Vec<CausalEvent> = Vec::new();
    let rock_before = st.carriers.rock_volume();
    let mut volcanic_m3 = 0.0;

    // ---- Large igneous provinces from plume head bursts.
    let mut lip_volume = 0.0;
    // Flood-basalt units already laid on each cell this epoch: a second overlapping province
    // gets its own formation key, so formation ids stay unique per carrier.
    let mut lip_units: BTreeMap<usize, u8> = BTreeMap::new();
    for e in inp
        .new_events
        .iter()
        .filter(|e| e.kind == EVENT_LIP_ERUPTION)
    {
        let Some(pos) = e.pos_unit else { continue };
        let volume = e
            .payload
            .get("volume_m3")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| DeepTimeError::invalid_config("LIP eruption event lacks volume_m3"))?;
        lip_volume += volume;
        let c = ctx.mesh.locate(pos)? as usize;
        let host = st.carriers.stable_id[c];
        // The province covers volume / flow-pile thickness, spread over every cell whose centre
        // lies inside the equivalent spherical cap (at least the host cell).
        let area = volume / LIP_PILE_THICKNESS_M;
        let cap_angle = (area / (std::f64::consts::PI * ctx.spec.radius_m.powi(2))).sqrt();
        let mut cells: Vec<usize> = (0..n)
            .filter(|&j| deeptime_kernel::mesh::geodesic_angle(ctx.mesh.pos[j], pos) <= cap_angle)
            .collect();
        if !cells.contains(&c) {
            cells.push(c);
        }
        let cover: f64 = cells.iter().map(|&j| st.carriers.area_m2[j]).sum();
        for &j in &cells {
            let k = lip_units.entry(j).or_insert(0);
            let tag = if *k == 0 {
                LIP_FORMATION_TAG
            } else {
                LIP_OVERLAP_TAG_BASE.checked_add(*k).ok_or_else(|| {
                    DeepTimeError::invalid_config("too many overlapping flood basalts in one epoch")
                })?
            };
            *k += 1;
            super::surface::deposit_mafic_unit(
                ctx,
                &mut st.carriers,
                &mut st.structure,
                j,
                ctx.mats.flood_basalt,
                volume / cover,
                t1,
                epoch,
                tag,
            )?;
        }
        volcanic_m3 += volume;
        if st.has_feature("lip", host) {
            continue;
        }
        let mut p = placement(ctx, st, c, epoch, t1);
        p.pos_unit = st.carriers.pos_unit[c];
        let water = st.surface.ocean[c];
        let v = VolcanoEdifice::lip_flood_basalt(
            &p,
            &plate,
            area,
            20,
            water,
            st.surface.elevation_m[c],
            1.0e3,
        )?;
        let ev = formation_event(
            ctx,
            "landforms.lip_emplaced",
            host,
            &era,
            epoch,
            t1,
            p.pos_unit,
            vec![e.stable_id],
            serde_json::json!({ "volume_m3": volume }),
        );
        let obs = LandformObservation {
            formation_event: ev.stable_id,
            metrics: match v.columnar.as_ref() {
                Some(col) => LandformMetrics::BasaltCooling {
                    column_height_m: col.colonnade_thickness_m,
                    column_spacing_m: col.mean_column_width_m,
                },
                None => volcanic_metrics(&v),
            },
        };
        upsert(&mut st.anchored, v.to_anchored_record(&era)?, Some(&obs))?;
        events.push(ev);
        st.mark_feature("lip", host);
    }

    // ---- Arc stratovolcanoes on the strongest arc-line cells, with arc plutons.
    let mut arc_cells: Vec<usize> = (0..n)
        .filter(|&c| st.tectonics.arc_volcanic_line[c] > 0.0)
        .collect();
    arc_cells.sort_by(|&a, &b| {
        st.tectonics.arc_volcanic_line[b]
            .total_cmp(&st.tectonics.arc_volcanic_line[a])
            .then(a.cmp(&b))
    });
    let mut new_arc_hosts = Vec::new();
    for &c in arc_cells.iter() {
        if new_arc_hosts.len() >= cap {
            break;
        }
        let host = st.carriers.stable_id[c];
        if st.has_feature("arc_volcano", host) {
            continue;
        }
        let p = placement(ctx, st, c, epoch, t1);
        let v = VolcanoEdifice::arc_stratovolcano(&p, &plate, st.surface.elevation_m[c], 1.0e4)?;
        let ev = formation_event(
            ctx,
            "landforms.arc_volcano_formed",
            host,
            &era,
            epoch,
            t1,
            p.pos_unit,
            segment_cause(st, c),
            serde_json::json!({ "arc_line": st.tectonics.arc_volcanic_line[c] }),
        );
        let obs = LandformObservation {
            formation_event: ev.stable_id,
            metrics: volcanic_metrics(&v),
        };
        upsert(&mut st.anchored, v.to_anchored_record(&era)?, Some(&obs))?;
        if let Some(rec) = st.structure.get_mut(&host) {
            let mut key = host.0.to_le_bytes().to_vec();
            key.push(0x50);
            rec.records.push(DatedEvent {
                id: StableId::derive("core.v3.pluton", ctx.params.seed(), epoch, &key),
                time_s: t1,
                event: StructuralEvent::Intrusion(IntrusionEvent {
                    material: ctx.mats.arc_pluton,
                    frame: BodyFrame {
                        centre_m: [0.0, 0.0, rec.top_z_m - 6_000.0],
                        strike_rad: 0.0,
                        dip_rad: 0.0,
                    },
                    shape: IntrusionShape::Pluton {
                        axes_m: [4_000.0, 3_000.0, 2_000.0],
                    },
                    thermal: ThermalSheet {
                        half_width_m: 2_000.0,
                        magma_k: 1_173.0,
                        country_k: 573.0,
                        diffusivity_m2_s: 1.0e-6,
                        latent_heat_over_cp_k: 300.0,
                    },
                }),
            });
        }
        events.push(ev);
        st.mark_feature("arc_volcano", host);
        new_arc_hosts.push(c);
    }

    // ---- Hotspot shields & crustal seamount chains over plume tails (a moving plate builds a chain).
    let cap_h = max_edifice_height_m(g)?;
    let t_max = ctx.params.plumes.excess_temperature_k[1];
    let dt_s = (inp.t1 - inp.t0).max(0.0);
    let mut tail_units: BTreeMap<usize, u8> = BTreeMap::new();
    let tail_cap_angle = (2.0 * HOTSPOT_ROOT_RADIUS_M / ctx.spec.radius_m).min(0.4);
    for flux in st.mantle.plumes.surface_expression(t1) {
        if !matches!(flux.phase, PlumePhase::Tail | PlumePhase::HeadBurst) {
            continue;
        }
        let c = ctx.mesh.locate(flux.pos_unit)? as usize;
        let host = st.carriers.stable_id[c];

        // Emplace plume-tail basalt (extrusive shield + intrusive underplate root) directly into
        // the crustal carriers so moving plates physically grow emergent oceanic island chains
        // (Hawaii/Emperor) and volcanic ridges on the macro elevation mesh.
        if flux.phase == PlumePhase::Tail && flux.magma_flux_m3_s > 0.0 && dt_s > 0.0 {
            let (s0, f0, m0) = thicknesses(&st.carriers, c);
            let crust_m = s0 + f0 + m0;
            // Lithospheric hydrostatic limit: taper crustal emplacement smoothly as the column
            // thickens past an oceanic shield root (~24 km) so stagnant lids build realistic
            // shields rather than unbounded towers.
            let limit_m = 26_000.0 * (9.806_65 / g.max(0.5)).clamp(0.6, 3.0);
            let hydro_factor = ((limit_m - (crust_m - 7_000.0).max(0.0)) / limit_m).clamp(0.08, 1.0);
            let total_vol = flux.magma_flux_m3_s * HOTSPOT_INTRUSIVE_MULT * dt_s * hydro_factor;
            if total_vol > 0.0 {
                let mut weighted: Vec<(usize, f64)> = (0..n)
                    .filter_map(|j| {
                        let ang = deeptime_kernel::mesh::geodesic_angle(ctx.mesh.pos[j], flux.pos_unit);
                        if ang <= tail_cap_angle {
                            let d = ang * ctx.spec.radius_m / HOTSPOT_ROOT_RADIUS_M;
                            let w = (-d * d).exp() * st.carriers.area_m2[j];
                            (w > 0.0).then_some((j, w))
                        } else {
                            None
                        }
                    })
                    .collect();
                if weighted.is_empty() {
                    weighted.push((c, st.carriers.area_m2[c]));
                }
                let w_sum: f64 = weighted.iter().map(|(_, w)| *w).sum();
                for (j, w) in weighted {
                    let thick = (total_vol * (w / w_sum)) / st.carriers.area_m2[j];
                    if thick <= 1e-6 {
                        continue;
                    }
                    let k = tail_units.entry(j).or_insert(0);
                    let tag = HOTSPOT_TAG_BASE.wrapping_add(*k);
                    *k = k.wrapping_add(1);
                    super::surface::deposit_mafic_unit(
                        ctx,
                        &mut st.carriers,
                        &mut st.structure,
                        j,
                        ctx.mats.flood_basalt,
                        thick,
                        t1,
                        epoch,
                        tag,
                    )?;
                    volcanic_m3 += thick * st.carriers.area_m2[j];
                }
            }
        }

        if st.has_feature("hotspot_shield", host) {
            continue;
        }
        let strength = (flux.delta_t_plume_k / t_max).clamp(0.0, 1.0);
        if strength <= 0.0 {
            continue;
        }
        let p = placement(ctx, st, c, epoch, t1);
        let base_elev = st.surface.elevation_m[c];
        // The macro crust + plume swell already carry the broad volcanic plateau/root; the
        // anchored edifice represents the localized summit shield and caldera standing above it.
        let subcell_share = if base_elev < -1_500.0 {
            0.55
        } else if base_elev < 0.0 {
            0.35
        } else {
            0.22
        };
        let v = VolcanoEdifice::hotspot_shield(
            &p,
            &plate,
            strength,
            base_elev,
            1.0e5,
            1.0e3,
            subcell_share * cap_h * strength,
        )?;
        let ev = formation_event(
            ctx,
            "landforms.hotspot_shield_formed",
            host,
            &era,
            epoch,
            t1,
            p.pos_unit,
            vec![flux.id],
            serde_json::json!({ "plume_strength": strength }),
        );
        let obs = LandformObservation {
            formation_event: ev.stable_id,
            metrics: volcanic_metrics(&v),
        };
        upsert(&mut st.anchored, v.to_anchored_record(&era)?, Some(&obs))?;
        events.push(ev);
        st.mark_feature("hotspot_shield", host);
    }

    // ---- Step every live volcano against its basement; reefs on drowning tropical shields.
    let carrier_index: BTreeMap<StableId, usize> = st
        .carriers
        .stable_id
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    let rows = st
        .anchored
        .tables
        .get(&KIND_VOLCANO)
        .cloned()
        .unwrap_or_default();
    for r in rows {
        if r.header.death_time_s.is_some() || r.header.birth_time_s >= t1 {
            continue;
        }
        let Some(&c) = carrier_index.get(&r.header.host_carrier_id) else {
            continue;
        };
        let mut v: VolcanoEdifice = decode_payload(&r.payload)?;
        v.site.pos_unit = r.header.pos_unit;
        v.site.tangent_east = r.header.tangent_east;
        v.site.host_carrier_id = r.header.host_carrier_id;
        let obs = r
            .payload_observation()
            .map(|o| o.and_then(|o| serde_json::from_value::<LandformObservation>(o).ok()))?;
        v.step(dt_yr, st.surface.elevation_m[c], sea, photic, &plate)
            .map_err(|e| e.with_context("landforms.volcano", epoch))?;
        // The edifice keeps its formation link; construction metrics follow its growth.
        let obs = obs.map(|o| match o.metrics {
            LandformMetrics::VolcanicConstruction { .. } => LandformObservation {
                formation_event: o.formation_event,
                metrics: volcanic_metrics(&v),
            },
            _ => o,
        });
        let mut rec = v.to_anchored_record(&r.header.era)?;
        rec.header.era = r.header.era.clone();
        upsert(&mut st.anchored, rec, obs.as_ref())?;
        // Reefs: shields whose summit sits near sea level in the tropics.
        let lat = lat_lon(st.carriers.pos_unit[c]).0.abs();
        let summit = v.summit_elevation_m(st.surface.elevation_m[c]) - sea;
        let host = st.carriers.stable_id[c];
        if st.surface.ocean[c]
            && st.surface.water_depth_m[c] > 0.0
            && lat < 30.0_f64.to_radians()
            && st.climate.mean_temp_k[c] > 293.0
            && summit > 0.0
            && summit < 4_000.0
            && !st.has_feature("reef", host)
        {
            let p = placement(ctx, st, c, epoch, t1);
            let shore = 0.5 * v.base_radius_m;
            let dr = shore / 40.0;
            let mut reef = ReefComplex::on_shield_island(
                &p,
                lf.reef,
                summit,
                st.surface.water_depth_m[c],
                shore,
                dr,
                200,
            )?;
            let report = reef.observe(0.0);
            let ev = formation_event(
                ctx,
                "landforms.reef_formed",
                host,
                &era,
                epoch,
                t1,
                p.pos_unit,
                Vec::new(),
                serde_json::json!({ "morphology": format!("{:?}", report.morphology) }),
            );
            let obs = reef_observation(ev.stable_id, &report);
            upsert(&mut st.anchored, reef.to_anchored_record(&era)?, Some(&obs))?;
            events.push(ev);
            st.mark_feature("reef", host);
        }
    }

    // ---- Evolve existing karst, pillar and reef landforms over the epoch.
    restep_landforms(st, &carrier_index, dt_yr, sea, t1)?;

    // ---- Impacts: keyed Poisson draws over the whole sphere.
    let area_total: f64 = ctx.mesh.area_m2.iter().sum();
    let lambda = lf.impact_rate_per_m2_myr * area_total * (inp.t1 - inp.t0) / (YEAR_S * 1.0e6);
    let rng = Philox4x64::new(ctx.params.seed(), "core.v3.impacts", 0, epoch);
    // Poisson count by exponential inter-arrival times (uniforms in (0, 1]).
    let mut count = 0u64;
    if lambda > 0.0 {
        let mut acc = -(1.0 - rng.f64(0)).ln() / lambda;
        while acc < 1.0 && count < cap as u64 {
            count += 1;
            acc += -(1.0 - rng.f64(count)).ln() / lambda;
        }
    }
    for k in 0..count {
        let r = Philox4x64::new(ctx.params.seed(), "core.v3.impact_site", k, epoch);
        let dir = [
            r.standard_normal(0),
            r.standard_normal(1),
            r.standard_normal(2),
        ];
        let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        let pos = [dir[0] / norm, dir[1] / norm, dir[2] / norm];
        let c = ctx.mesh.locate(pos)? as usize;
        let [d0, d1] = lf.impactor_diameter_m;
        let d = d0 * (d1 / d0).powf(r.f64(5));
        let mut target = lf.impact_target;
        target.water_depth_m = if st.surface.ocean[c] {
            st.surface.water_depth_m[c].max(0.0)
        } else {
            0.0
        };
        let mut p = placement(ctx, st, c, epoch * 1_000 + k, t1);
        p.pos_unit = pos;
        let outcome = ImpactCrater::strike(&p, Projectile::stony(d), &target)?;
        let host = st.carriers.stable_id[c];
        let ev = formation_event(
            ctx,
            "landforms.impact",
            StableId(host.0 ^ (k + 1)),
            &era,
            epoch,
            t1,
            pos,
            Vec::new(),
            serde_json::json!({ "impactor_diameter_m": d }),
        );
        if let ImpactOutcome::Crater(crater) = outcome {
            let obs = LandformObservation {
                formation_event: ev.stable_id,
                metrics: crater_metrics(&crater),
            };
            upsert(
                &mut st.anchored,
                crater.to_anchored_record(&era)?,
                Some(&obs),
            )?;
            if crater.final_diameter_m > 20_000.0 {
                st.mark_feature("impact_melt_site", host);
            }
        }
        events.push(ev);
    }
    // Degrade craters; craters on dead hosts are marked subducted.
    let rows = st
        .anchored
        .tables
        .get(&KIND_IMPACT_CRATER)
        .cloned()
        .unwrap_or_default();
    for r in rows {
        if r.header.birth_time_s >= t1 {
            continue;
        }
        let mut crater: ImpactCrater = decode_payload(&r.payload)?;
        if crater.site.death_time_s.is_some() {
            continue;
        }
        crater.site.pos_unit = r.header.pos_unit;
        crater.site.tangent_east = r.header.tangent_east;
        crater.site.host_carrier_id = r.header.host_carrier_id;
        if let Some(dt) = r.header.death_time_s {
            crater.mark_subducted(dt)?;
        } else {
            let c = *carrier_index
                .get(&r.header.host_carrier_id)
                .ok_or_else(|| {
                    DeepTimeError::invalid_config(format!(
                        "live crater {} has no host carrier",
                        r.header.stable_id
                    ))
                })?;
            let cover = st.hydro.sink_m3[c].max(0.0) / st.carriers.area_m2[c];
            crater.evolve(dt_yr, lf.crater_kappa_m2_yr, cover)?;
        }
        // Degradation keeps the formation link; the metrics follow the degrading relief.
        let obs = r
            .payload_observation()
            .map(|o| o.and_then(|o| serde_json::from_value::<LandformObservation>(o).ok()))?
            .map(|o| LandformObservation {
                formation_event: o.formation_event,
                metrics: crater_metrics(&crater),
            });
        let mut rec = crater.to_anchored_record(&r.header.era)?;
        rec.header.era = r.header.era.clone();
        upsert(&mut st.anchored, rec, obs.as_ref())?;
    }

    // ---- Climate- and lithology-controlled landforms on land carriers.
    let mut karst_new = 0;
    let mut dome_new = 0;
    let mut pillar_new = 0;
    let mut dune_new = 0;
    let mut tepui_new = 0;
    for c in 0..n {
        if st.surface.ocean[c] || st.surface.ice_m[c] > 0.0 {
            continue;
        }
        let host = st.carriers.stable_id[c];
        let stack = st.carriers.strata[c].clone();
        let Some(top) = top_live(&stack) else {
            continue;
        };
        let top_unit = &stack.units[top];
        let precip_mm = st.climate.precip_m_s[c] * YEAR_S * 1_000.0;
        let pet_mm = st.climate.pet_m_yr[c] * 1_000.0;
        let (_, felsic, _) = thicknesses(&st.carriers, c);
        // Karst on carbonate cover in wet climates.
        if karst_new < cap
            && is_carbonate(ctx, top_unit.material_id)?
            && precip_mm > 500.0
            && !st.has_feature("karst", host)
        {
            let forcing = karst_forcing(st, c, f64::from(top_unit.remaining_thickness_m));
            if forcing.classify() != KarstClass::None {
                let p = placement(ctx, st, c, epoch, t1);
                let field = KarstField::new(&p, forcing, 1.0e9, 100.0, 50.0)?;
                let ev = formation_event(
                    ctx,
                    "landforms.karst_formed",
                    host,
                    &era,
                    epoch,
                    t1,
                    p.pos_unit,
                    Vec::new(),
                    serde_json::json!({ "class": format!("{:?}", field.class) }),
                );
                let obs = LandformObservation {
                    formation_event: ev.stable_id,
                    metrics: LandformMetrics::CarbonateDissolution {
                        tower_height_m: field.tower_relief_m,
                        tower_width_m: field.tower_width_m,
                    },
                };
                upsert(
                    &mut st.anchored,
                    field.to_anchored_record(&era)?,
                    Some(&obs),
                )?;
                events.push(ev);
                st.mark_feature("karst", host);
                karst_new += 1;
            }
        }
        // Granite domes once felsic basement is exhumed several kilometres.
        let eroded = st.structure.get(&host).map_or(0.0, |s| s.eroded_m);
        if dome_new < cap
            && felsic > 10_000.0
            && eroded >= 3_000.0
            && !st.has_feature("granite_dome", host)
        {
            let p = placement(ctx, st, c, epoch, t1);
            let dome = GraniteDome::exfoliation(
                &p,
                DomeInputs {
                    felsic_fraction: 0.9,
                    exhumation_depth_m: eroded,
                    joint_spacing_m: 30.0,
                    semi_axes_m: [800.0, 700.0, 600.0],
                    shape_exponent: 2.2,
                    surface_parallel_compression_pa: 20.0e6,
                    trough_depth_m: 0.0,
                    tributary_trough_depth_m: None,
                    master_joint_azimuth_rad: 0.4,
                    rock_density: 2_650.0,
                },
            )?;
            let ev = formation_event(
                ctx,
                "landforms.granite_dome_exhumed",
                host,
                &era,
                epoch,
                t1,
                p.pos_unit,
                Vec::new(),
                serde_json::json!({ "exhumation_m": eroded }),
            );
            let obs = LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::GraniteExhumation {
                    exposed_height_m: dome.inputs.semi_axes_m[2],
                    exposed_area_m2: std::f64::consts::PI
                        * dome.inputs.semi_axes_m[0]
                        * dome.inputs.semi_axes_m[1],
                },
            };
            upsert(&mut st.anchored, dome.to_anchored_record(&era)?, Some(&obs))?;
            events.push(ev);
            st.mark_feature("granite_dome", host);
            dome_new += 1;
        }
        // Sandstone pillar fields and tepuis on thick flat quartz sandstone.
        if top_unit.material_id == ctx.mats.quartz_sandstone {
            let thick = f64::from(top_unit.remaining_thickness_m);
            let inputs = PillarInputs {
                quartz_sandstone: true,
                thickness_m: thick,
                dip_deg: 2.0,
                precip_mm,
                joint_spacing_m: [60.0, 45.0],
                joint_azimuth_rad: 0.3,
                wall_erosion_m_yr: 5.0e-5,
                incision_m_yr: (st.hydro.incision_m[c] / yr(t1).max(1.0)).max(0.0),
                relief_to_base_level_m: st.surface.elevation_m[c].max(0.0),
                cap_thickness_m: 20.0,
                lambda_max: 12.0,
                rock_density: 2_400.0,
                area_m2: 3.97e8,
            };
            if pillar_new < cap
                && pillar_susceptibility(&inputs) > 0.0
                && !st.has_feature("pillar_field", host)
            {
                let p = placement(ctx, st, c, epoch, t1);
                let field = PillarField::new(&p, inputs, 0.0)?;
                let ev = formation_event(
                    ctx,
                    "landforms.pillar_field_formed",
                    host,
                    &era,
                    epoch,
                    t1,
                    p.pos_unit,
                    Vec::new(),
                    serde_json::json!({}),
                );
                let obs = LandformObservation {
                    formation_event: ev.stable_id,
                    metrics: LandformMetrics::JointedSandstoneErosion {
                        pillar_height_m: field.pillar_height_m,
                        pillar_width_m: field.pillar_width_m,
                    },
                };
                upsert(
                    &mut st.anchored,
                    field.to_anchored_record(&era)?,
                    Some(&obs),
                )?;
                events.push(ev);
                st.mark_feature("pillar_field", host);
                pillar_new += 1;
            }
            // Relief against the surrounding land (sea floor is not a plateau foot).
            let land_neigh: Vec<f64> = ctx
                .mesh
                .stencil_of(c)
                .iter()
                .skip(1)
                .filter(|&&j| !st.surface.ocean[j as usize])
                .map(|&j| st.surface.elevation_m[j as usize])
                .collect();
            let relief = if land_neigh.is_empty() {
                0.0
            } else {
                st.surface.elevation_m[c] - land_neigh.iter().sum::<f64>() / land_neigh.len() as f64
            };
            if tepui_new < cap && relief >= 300.0 && !st.has_feature("tepui", host) {
                let width = ctx.mesh.cell_spacing_m(c);
                let ev = formation_event(
                    ctx,
                    "landforms.tepui_formed",
                    host,
                    &era,
                    epoch,
                    t1,
                    st.carriers.pos_unit[c],
                    Vec::new(),
                    serde_json::json!({ "relief_m": relief }),
                );
                hydro_wonder(
                    st,
                    c,
                    KIND_TEPUI,
                    "tepui",
                    &era,
                    t1,
                    0.25 * width,
                    LandformObservation {
                        formation_event: ev.stable_id,
                        metrics: LandformMetrics::ResistantPlateau {
                            relief_m: relief,
                            summit_width_m: width,
                        },
                    },
                    ctx.params.seed(),
                    epoch,
                )?;
                events.push(ev);
                st.mark_feature("tepui", host);
                tepui_new += 1;
            }
        }
        // Dune ergs on arid sandy land.
        let arid = pet_mm > 0.0 && precip_mm / pet_mm < 0.2;
        let wind = [st.climate.wind_east_m_s[c], st.climate.wind_north_m_s[c]];
        let speed = (wind[0] * wind[0] + wind[1] * wind[1]).sqrt();
        if dune_new < cap
            && arid
            && speed > lf.sand.threshold_wind_m_s()
            && !st.has_feature("dune_erg", host)
        {
            let p = placement(ctx, st, c, epoch, t1);
            let erg = DuneErg::from_winds(
                &p,
                &lf.sand,
                &[WindBin {
                    east_m_s: wind[0],
                    north_m_s: wind[1],
                    frequency: 1.0,
                }],
                0.5,
                10.0,
                precip_mm / pet_mm,
                150.0,
                ERG_AREA_M2,
            )?;
            let ev = formation_event(
                ctx,
                "landforms.dune_erg_formed",
                host,
                &era,
                epoch,
                t1,
                p.pos_unit,
                Vec::new(),
                serde_json::json!({ "wind_m_s": speed }),
            );
            let obs = LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::AeolianAccumulation {
                    erg_area_m2: ERG_AREA_M2,
                    dune_height_m: erg.height_m.max(0.0),
                },
            };
            upsert(&mut st.anchored, erg.to_anchored_record(&era)?, Some(&obs))?;
            events.push(ev);
            st.mark_feature("dune_erg", host);
            dune_new += 1;
        }
    }

    // ---- Hydrology-born wonders: canyons, waterfalls, salt flats.
    let mut canyon_new = 0;
    for c in 0..n {
        let host = st.carriers.stable_id[c];
        let q = st.hydro.discharge_m3_s[c];
        let depth = st.hydro.incision_m[c];
        if canyon_new < cap && depth >= 1_000.0 && q >= 100.0 && !st.has_feature("canyon", host) {
            let ev = formation_event(
                ctx,
                "hydrology.canyon_incised",
                host,
                &era,
                epoch,
                t1,
                st.carriers.pos_unit[c],
                Vec::new(),
                serde_json::json!({ "incision_m": depth, "discharge_m3_s": q }),
            );
            hydro_wonder(
                st,
                c,
                KIND_CANYON,
                "canyon",
                &era,
                t1,
                0.25 * ctx.mesh.cell_spacing_m(c),
                LandformObservation {
                    formation_event: ev.stable_id,
                    metrics: LandformMetrics::LayeredRiverIncision {
                        depth_m: depth,
                        discharge_m3_s: q,
                    },
                },
                ctx.params.seed(),
                epoch,
            )?;
            events.push(ev);
            st.mark_feature("canyon", host);
            canyon_new += 1;
        }
    }
    let mut salt_new = 0;
    for &pit in &st.hydro.playa_cells.clone() {
        let c = pit as usize;
        let host = st.carriers.stable_id[c];
        let thick = st.hydro.evaporite_m[c];
        if salt_new < cap && thick >= 0.01 && !st.has_feature("salt_flat", host) {
            let area = ctx.mesh.area_m2[c].min(1.0e10);
            let ev = formation_event(
                ctx,
                "hydrology.salt_flat_precipitated",
                host,
                &era,
                epoch,
                t1,
                st.carriers.pos_unit[c],
                Vec::new(),
                serde_json::json!({ "evaporite_m": thick }),
            );
            hydro_wonder(
                st,
                c,
                KIND_SALT_FLAT,
                "salt_flat",
                &era,
                t1,
                0.25 * ctx.mesh.cell_spacing_m(c),
                LandformObservation {
                    formation_event: ev.stable_id,
                    metrics: LandformMetrics::PlayaEvaporation {
                        salt_area_m2: area,
                        salt_thickness_m: thick,
                    },
                },
                ctx.params.seed(),
                epoch,
            )?;
            events.push(ev);
            st.mark_feature("salt_flat", host);
            salt_new += 1;
        }
    }
    waterfalls(ctx, st, &era, epoch, t1, &mut events)?;

    // ---- Structural records: dip domains over folded belts, contacts over plutons.
    events.extend(super::deformation::structure_records(
        ctx, st, &era, epoch, t1,
    )?);

    // ---- Mineral systems.
    minerals(ctx, st, inp, &new_arc_hosts, &mut events, log)?;
    petroleum(ctx, st, inp, log)?;

    log.budget(
        "landforms.volcanic",
        "rock_volume_m3",
        rock_before,
        st.carriers.rock_volume(),
        volcanic_m3,
        1e-9,
    )?;
    st.rock.volcanic_m3 += volcanic_m3;
    st.anchored.validate(&st.carriers)?;
    log.metric(
        "landforms",
        "anchored_records",
        st.anchored.tables.values().map(Vec::len).sum::<usize>() as f64,
        "1",
    );
    log.digest("landforms", "anchored", &st.anchored)?;
    st.events.extend(events);
    Ok(lip_volume)
}

/// Registers a hydrology-born wonder anchored on carrier `c`.
#[allow(clippy::too_many_arguments)]
pub fn hydro_wonder(
    st: &mut CoupledState,
    c: usize,
    kind: AnchoredKindId,
    class: &str,
    era: &SimEra,
    t: f64,
    footprint_m: f64,
    obs: LandformObservation,
    seed: u64,
    epoch: u64,
) -> DeepTimeResult<()> {
    let host = st.carriers.stable_id[c];
    let mut key = host.0.to_le_bytes().to_vec();
    key.extend_from_slice(class.as_bytes());
    let header = AnchoredHeader {
        stable_id: StableId::derive("core.v3.wonder_site", seed, epoch, &key),
        kind_id: kind,
        pos_unit: st.carriers.pos_unit[c],
        tangent_east: st.carriers.tangent_east[c],
        birth_time_s: t,
        death_time_s: None,
        footprint_radius_m: footprint_m,
        host_carrier_id: host,
        era: era.clone(),
    };
    let rec = AnchoredRecord {
        header,
        payload: AnchoredPayload::Json(serde_json::json!({ "class": class })),
    };
    upsert(&mut st.anchored, rec, Some(&obs))
}

fn waterfalls(
    ctx: &EngineContext,
    st: &mut CoupledState,
    era: &SimEra,
    epoch: u64,
    t1: f64,
    events: &mut Vec<CausalEvent>,
) -> DeepTimeResult<()> {
    let Some(net) = st.hydro.network.clone() else {
        return Ok(());
    };
    let fronts: Vec<_> = st
        .hydro
        .knickpoints
        .fronts
        .iter()
        .filter(|f| f.is_alive() && f.height_m >= 30.0)
        .cloned()
        .collect();
    for f in fronts {
        let c = f.link_cell as usize;
        if c >= ctx.n() {
            continue;
        }
        let host = st.carriers.stable_id[c];
        let q = net.discharge_m3_s[c];
        if q < 100.0 || st.has_feature("waterfall", host) {
            continue;
        }
        let ev = formation_event(
            ctx,
            "hydrology.waterfall_formed",
            host,
            era,
            epoch,
            t1,
            st.carriers.pos_unit[c],
            Vec::new(),
            serde_json::json!({ "front": f.id.0, "height_m": f.height_m }),
        );
        hydro_wonder(
            st,
            c,
            KIND_WATERFALL,
            "waterfall",
            era,
            t1,
            f.crest_width_m.max(10.0),
            LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::CaprockKnickpoint {
                    drop_m: f.height_m,
                    discharge_m3_s: q,
                },
            },
            ctx.params.seed(),
            epoch,
        )?;
        events.push(ev);
        st.mark_feature("waterfall", host);
    }
    Ok(())
}

/// Finisher-born wonders: drowned fjords and megaflood scablands.
pub fn finisher_wonders(
    ctx: &EngineContext,
    st: &mut CoupledState,
    epoch: u64,
    t1: f64,
) -> DeepTimeResult<()> {
    let era = SimEra::RecentFinisher;
    let Some(fin) = st.finisher.clone() else {
        return Ok(());
    };
    let mut events = Vec::new();
    let fjords = fin.drowned_fjord_cells(ctx.params.finisher.fjord_min_erosion_m);
    for &cell in fjords
        .iter()
        .take(ctx.params.landforms.max_new_per_kind_per_epoch)
    {
        let c = cell as usize;
        let host = st.carriers.stable_id[c];
        if st.has_feature("fjord", host) {
            continue;
        }
        let depth = fin.sea.water_depth_m[c];
        let ev = formation_event(
            ctx,
            "hydrology.fjord_drowned",
            host,
            &era,
            epoch,
            t1,
            st.carriers.pos_unit[c],
            Vec::new(),
            serde_json::json!({ "water_depth_m": depth }),
        );
        hydro_wonder(
            st,
            c,
            KIND_FJORD,
            "fjord",
            &era,
            t1,
            0.25 * ctx.mesh.cell_spacing_m(c),
            LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::DrownedGlacialTrough {
                    water_depth_m: depth,
                    trough_length_m: ctx.mesh.cell_spacing_m(c),
                },
            },
            ctx.params.seed(),
            epoch,
        )?;
        events.push(ev);
        st.mark_feature("fjord", host);
    }
    for flood in &fin.megafloods {
        let c = flood.dam_cell as usize;
        let host = st.carriers.stable_id[c];
        if st.has_feature("scabland", host) {
            continue;
        }
        let scoured: f64 = flood
            .path
            .iter()
            .zip(&flood.eroded_m)
            .filter(|(_, e)| **e > 0.0)
            .map(|(p, _)| ctx.mesh.area_m2[*p as usize])
            .sum();
        let ev = formation_event(
            ctx,
            "hydrology.megaflood",
            host,
            &era,
            epoch,
            t1,
            st.carriers.pos_unit[c],
            Vec::new(),
            serde_json::json!({ "volume_m3": flood.volume_m3, "peak_m3_s": flood.peak_discharge_m3_s }),
        );
        hydro_wonder(
            st,
            c,
            KIND_SCABLAND,
            "scabland",
            &era,
            t1,
            0.25 * ctx.mesh.cell_spacing_m(c),
            LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::OutburstScour {
                    scoured_area_m2: scoured,
                    peak_discharge_m3_s: flood.peak_discharge_m3_s,
                },
            },
            ctx.params.seed(),
            epoch,
        )?;
        events.push(ev);
        st.mark_feature("scabland", host);
    }
    st.events.extend(events);
    Ok(())
}

fn deposit_header(
    ctx: &EngineContext,
    carriers: &CarrierStore,
    c: usize,
    kind: &str,
    era: &SimEra,
    epoch: u64,
    t: f64,
) -> AnchoredHeader {
    let host = carriers.stable_id[c];
    let mut key = host.0.to_le_bytes().to_vec();
    key.extend_from_slice(kind.as_bytes());
    AnchoredHeader {
        stable_id: StableId::derive("core.v3.deposit", ctx.params.seed(), epoch, &key),
        kind_id: MINERAL_BODY_KIND,
        pos_unit: carriers.pos_unit[c],
        tangent_east: carriers.tangent_east[c],
        birth_time_s: t,
        death_time_s: None,
        footprint_radius_m: 1_000.0,
        host_carrier_id: host,
        era: era.clone(),
    }
}

/// Lens of a syngenetic deposit, formed at the surface or sea floor in the top surviving unit:
/// mid-height in a thin unit, but never deeper than `max_depth_m` below the unit's top (the
/// type's vertical extent), so a deposit on exhumed basement does not land kilometres down
/// inside old rock.
fn host_lens(stack: &StrataStack, max_depth_m: f64) -> Option<Lens> {
    let k = top_live(stack)?;
    let u = &stack.units[k];
    let remaining = f64::from(u.remaining_thickness_m);
    let thickness = (0.25 * remaining).clamp(1.0e-3, 10.0).min(remaining);
    let centre_depth = (0.5 * remaining).min(max_depth_m.max(0.5 * thickness));
    let offset = (remaining - centre_depth - 0.5 * thickness).clamp(0.0, remaining - thickness);
    if offset + thickness > f64::from(u.deposited_thickness_m) {
        return None;
    }
    Some(Lens {
        host_formation_id: u.formation_id,
        offset_m: offset,
        thickness_m: thickness,
    })
}

/// Lens of an epigenetic deposit: centred `depth_m` below the surface in the unit that spans
/// that depth. A column thinner than `depth_m` hosts the lens mid-height in its deepest
/// surviving unit (the deepest rock it has).
fn lens_at_depth(stack: &StrataStack, depth_m: f64) -> Option<Lens> {
    let limit = stack.truncation_index.min(stack.units.len());
    let mut above = 0.0;
    let mut deepest = None;
    for k in (0..limit).rev() {
        let u = &stack.units[k];
        let rem = f64::from(u.remaining_thickness_m);
        if rem <= 0.0 {
            continue;
        }
        deepest = Some((k, 0.5 * rem));
        if depth_m < above + rem {
            deepest = Some((k, rem - (depth_m - above)));
            break;
        }
        above += rem;
    }
    let (k, height) = deepest?;
    let u = &stack.units[k];
    let rem = f64::from(u.remaining_thickness_m);
    let thickness = (0.25 * rem).clamp(1.0e-3, 10.0).min(rem);
    let offset = (height - 0.5 * thickness).clamp(0.0, rem - thickness);
    if offset + thickness > f64::from(u.deposited_thickness_m) {
        return None;
    }
    Some(Lens {
        host_formation_id: u.formation_id,
        offset_m: offset,
        thickness_m: thickness,
    })
}

fn last_structure_id(st: &CoupledState, host: StableId) -> DeepTimeResult<StableId> {
    st.structure
        .get(&host)
        .and_then(|s| s.records.last())
        .map(|r| r.id)
        .ok_or_else(|| {
            DeepTimeError::invalid_config(format!("carrier {host} has no structural record"))
        })
}

/// Granite Hugoniot (Melosh 1989, Impact Cratering, table AII.2): `U_s = C + S u_p`.
const GRANITE_HUGONIOT: (f64, f64) = (3_500.0, 1.5);
/// Density of the impact target rock (kg/m^3).
const TARGET_DENSITY_KG_M3: f64 = 2_700.0;
/// Fluid density of post-impact hydrothermal water (kg/m^3).
const WATER_DENSITY_KG_M3: f64 = 1_000.0;
/// Final diameter above which an impact leaves a coherent melt sheet (m), the same threshold
/// that marks an impact melt site.
const MELT_SHEET_DIAMETER_M: f64 = 20_000.0;

/// Peak shock pressure of a vertical impact of like materials (planar impact approximation):
/// `P = rho u_p (C + S u_p)` with `u_p = v / 2`.
fn peak_shock_pa(velocity_m_s: f64) -> f64 {
    let up = 0.5 * velocity_m_s.max(0.0);
    TARGET_DENSITY_KG_M3 * up * (GRANITE_HUGONIOT.0 + GRANITE_HUGONIOT.1 * up)
}

/// One mineral system to evaluate on a cell this epoch.
struct Candidate {
    c: usize,
    tag: &'static str,
    sys: MineralSystem,
    /// Strike of the controlling structure (rad, mesh-cell frame), when a boundary drives it.
    strike: Option<[f64; 3]>,
}

/// Planet-relative inputs of the mineral-system scorecard.
struct ScoreFrame {
    mean_heat_flow_w_m2: f64,
}

/// Scorecard of a formed deposit (diagnostic, see `SystemScores`):
/// - source: physical supply against the type's median deposit, `kg / (kg + median)`;
/// - driver: heat flow against the planet's mean, `q / (q + q_mean)`;
/// - pathway: structural permeability, `(1 + damage) / 2` (intact rock keeps its matrix
///   permeability, a fully damaged fault zone doubles it);
/// - trap: 1 when the host rock is one of the type's hosts, 1/2 otherwise;
/// - host (preservation): burial depth against the denudation over the type's integration
///   time, `z / (z + e t)`;
/// - clock: 1, the system's secular gate (oxygen window, uranium mobility) passed.
#[allow(clippy::too_many_arguments)]
fn deposit_scores(
    ctx: &EngineContext,
    st: &CoupledState,
    frame: &ScoreFrame,
    t: &DepositType,
    c: usize,
    kg: f64,
    host_material: MaterialId,
    burial_m: f64,
    t1: f64,
) -> DeepTimeResult<SystemScores> {
    let median = t.median_contained_kg();
    let source = if median > 0.0 {
        kg / (kg + median)
    } else {
        1.0
    };
    let q = st.surface.heat_flow_w_m2[c].max(0.0);
    let driver = if frame.mean_heat_flow_w_m2 > 0.0 {
        q / (q + frame.mean_heat_flow_w_m2)
    } else {
        0.0
    };
    let pathway = 0.5 * (1.0 + st.tectonics.damage[c].clamp(0.0, 1.0));
    let def = ctx.materials.get(host_material)?;
    let trap = if t.hosts_in(&def.key, &def.family, is_carbonate(ctx, host_material)?) {
        1.0
    } else {
        0.5
    };
    let host = st.carriers.stable_id[c];
    let eroded = st.structure.get(&host).map_or(0.0, |s| s.eroded_m);
    let denudation = if t1 > 0.0 { eroded.max(0.0) / t1 } else { 0.0 };
    let removal = denudation * t.integration_s;
    let preservation = if removal > 0.0 {
        burial_m.max(0.0) / (burial_m.max(0.0) + removal)
    } else {
        1.0
    };
    SystemScores::new(source, driver, pathway, trap, preservation, 1.0)
}

/// Yaw (deg, from the record's `tangent_east` toward north) of a strike direction given in 3D,
/// or a keyed uniform yaw where no structure orients the body.
fn body_yaw_deg(st: &CoupledState, c: usize, strike: Option<[f64; 3]>, rng: &Philox4x64) -> f64 {
    let east = st.carriers.tangent_east[c];
    let north = cross3(st.carriers.pos_unit[c], east);
    match strike {
        Some(s) if dot3(s, s) > 0.0 => dot3(s, north).atan2(dot3(s, east)).to_degrees(),
        _ => 360.0 * rng.f64(65),
    }
}

/// Strike (3D unit) of the boundary under cell `c`: the boundary normal turned about the
/// radial direction.
fn boundary_strike(ctx: &EngineContext, st: &CoupledState, c: usize) -> Option<[f64; 3]> {
    let n = st.tectonics.boundaries.normal[c];
    if dot3(n, n) == 0.0 {
        return None;
    }
    Some(cross3(ctx.mesh.pos[c], n))
}

/// Builds the commodity, scorecard, body and depth profile of a new deposit.
#[allow(clippy::too_many_arguments)]
fn profile_for(
    ctx: &EngineContext,
    st: &CoupledState,
    frame: &ScoreFrame,
    body: &MineralBody,
    c: usize,
    kg: f64,
    strike: Option<[f64; 3]>,
    t1: f64,
) -> DeepTimeResult<DepositProfile> {
    let t = ctx.deposits.type_of(body.deposit.kind)?;
    let rng = Philox4x64::new(
        ctx.params.seed(),
        "core.v3.deposit_profile",
        body.header.stable_id.0,
        0,
    );
    let stack = &st.carriers.strata[c];
    let host_material = stack
        .units
        .iter()
        .find(|u| u.formation_id == body.deposit.lens.host_formation_id)
        .map(|u| u.material_id)
        .ok_or_else(|| DeepTimeError::invalid_config("deposit host formation absent"))?;
    let centre = body.lens_centre_depth_m(stack)?;
    let scores = deposit_scores(ctx, st, frame, t, c, kg, host_material, centre, t1)?;
    let realized = t.realize(&ctx.deposits, kg, &rng)?;
    let yaw = body_yaw_deg(st, c, strike, &rng);
    let host_key = ctx.materials.get(host_material)?.key.clone();
    let geometry = t.body(realized.ore_tonnage_t, yaw, &rng, &host_key)?;
    let rz = geometry.rz_m;
    Ok(DepositProfile {
        deposit_type: t.id.clone(),
        primary_commodity: realized.primary_commodity,
        grade: realized.grade,
        ore_tonnage_t: realized.ore_tonnage_t,
        ore_density_t_m3: realized.ore_density_t_m3,
        products: realized.products,
        scores,
        body: geometry,
        top_depth_m: (centre - rz).max(0.0),
        bottom_depth_m: centre + rz,
        depth_time_s: t1,
        emplacement: t.emplacement,
    })
}

/// Contained primary commodity of every live crater host born this epoch or alive, keyed by
/// host carrier: the largest live crater on each host.
fn live_craters(st: &CoupledState) -> DeepTimeResult<BTreeMap<StableId, ImpactCrater>> {
    let mut out: BTreeMap<StableId, ImpactCrater> = BTreeMap::new();
    for r in st
        .anchored
        .tables
        .get(&KIND_IMPACT_CRATER)
        .into_iter()
        .flatten()
    {
        if r.header.death_time_s.is_some() {
            continue;
        }
        let crater: ImpactCrater = decode_payload(&r.payload)?;
        let keep = out
            .get(&r.header.host_carrier_id)
            .is_none_or(|k| crater.final_diameter_m > k.final_diameter_m);
        if keep {
            let mut crater = crater;
            crater.site.birth_time_s = r.header.birth_time_s;
            out.insert(r.header.host_carrier_id, crater);
        }
    }
    Ok(out)
}

/// Carbon mass fraction of the target column down to `depth_m` (thickness-weighted over the
/// surviving units; carbon-free rocks count as zero).
fn column_carbon_fraction(
    ctx: &EngineContext,
    stack: &StrataStack,
    depth_m: f64,
) -> DeepTimeResult<f64> {
    if depth_m <= 0.0 {
        return Ok(0.0);
    }
    let limit = stack.truncation_index.min(stack.units.len());
    let mut above = 0.0;
    let mut carbon = 0.0;
    for k in (0..limit).rev() {
        if above >= depth_m {
            break;
        }
        let u = &stack.units[k];
        let rem = f64::from(u.remaining_thickness_m).min(depth_m - above);
        if rem <= 0.0 {
            continue;
        }
        let key = &ctx.materials.get(u.material_id)?.key;
        let bare = key.rsplit(':').next().unwrap_or(key);
        let f = ctx
            .deposits
            .systems
            .target_carbon_mass_fraction
            .get(bare)
            .copied()
            .unwrap_or(0.0);
        carbon += f * rem;
        above += rem;
    }
    Ok(carbon / depth_m)
}

/// Whether the column holds a reduced (carbonaceous) unit within `depth_m` of the surface.
fn reduced_within(ctx: &EngineContext, stack: &StrataStack, depth_m: f64) -> DeepTimeResult<bool> {
    let limit = stack.truncation_index.min(stack.units.len());
    let mut above = 0.0;
    for k in (0..limit).rev() {
        if above > depth_m {
            break;
        }
        let u = &stack.units[k];
        if u.remaining_thickness_m <= 0.0 {
            continue;
        }
        if ctx
            .materials
            .get(u.material_id)?
            .tags
            .iter()
            .any(|t| t == "reduced")
        {
            return Ok(true);
        }
        above += f64::from(u.remaining_thickness_m);
    }
    Ok(false)
}

/// Depth of the water table below the surface of cell `c` (m): the relief above the local base
/// level times the aridity share `PET / (P + PET)` (a humid column is saturated almost to the
/// surface, an arid one down to its base level). Submerged and ice-covered cells have none.
fn water_table_depth_m(ctx: &EngineContext, st: &CoupledState, c: usize) -> f64 {
    if st.surface.ocean[c] || st.surface.ice_m[c] > 0.0 {
        return 0.0;
    }
    let z = st.surface.elevation_m[c];
    let base = ctx.mesh.stencil_of(c)[1..]
        .iter()
        .map(|&j| st.surface.elevation_m[j as usize])
        .fold(z, f64::min);
    let p = st.climate.precip_m_s[c].max(0.0) * YEAR_S;
    let pet = st.climate.pet_m_yr[c].max(0.0);
    let arid = if p + pet > 0.0 { pet / (p + pet) } else { 0.0 };
    (z - base).max(0.0) * arid
}

#[allow(clippy::too_many_arguments)]
fn minerals(
    ctx: &EngineContext,
    st: &mut CoupledState,
    inp: &FeatureInputs<'_>,
    arc_hosts: &[usize],
    events: &mut Vec<CausalEvent>,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let epoch = inp.epoch;
    let t1 = inp.t1;
    let dt = inp.t1 - inp.t0;
    let era = inp.era.clone();
    let silicate = ctx.params.crust.scheme == CrustScheme::SilicatePenrose;
    let b = st.tectonics.boundaries.clone();
    let sys_k = &ctx.deposits.systems;
    let area: f64 = ctx.mesh.area_m2.iter().sum();
    let frame = ScoreFrame {
        mean_heat_flow_w_m2: (0..n)
            .map(|c| st.surface.heat_flow_w_m2[c] * ctx.mesh.area_m2[c])
            .sum::<f64>()
            / area,
    };
    let arc_cells = arc_hosts.len().max(1) as f64;
    let mut candidates: Vec<Candidate> = Vec::new();
    // Ice-shell crusts run no silicate mineral systems.
    if silicate {
        for &c in arc_hosts {
            candidates.push(Candidate {
                c,
                tag: "porphyry",
                sys: MineralSystem::ArcStockwork {
                    arc_magma_kg_s: st.tectonics.last_arc_m3_s * 2_700.0 / arc_cells,
                    hydrothermal_yield: 1.0e-4,
                    fractured_cupola: true,
                },
                strike: boundary_strike(ctx, st, c),
            });
            if let Some(top) = top_material(&st.carriers.strata[c])
                && is_carbonate(ctx, top)?
            {
                candidates.push(Candidate {
                    c,
                    tag: "travertine",
                    sys: MineralSystem::ThermalSpring {
                        carbonate_host: true,
                        slope_break: true,
                        temperature_k: 330.0,
                        saturation_ratio: 5.0,
                        rate_m_s: 1.0e-9,
                        wet_area_m2: 1.0e4,
                        density_kg_m3: 2_500.0,
                    },
                    strike: None,
                });
            }
        }
        for &c in inp.collision_cells {
            let c = c as usize;
            candidates.push(Candidate {
                c,
                tag: "orogenic_gold",
                sys: MineralSystem::ShearZone {
                    devolatilized_fluid_kg_s: 1.0e3,
                    gold_mass_fraction: 1.0e-8,
                    transpression: true,
                    pressure_drop_pa: 1.0e7,
                },
                strike: boundary_strike(ctx, st, c),
            });
            if let Some(top) = top_material(&st.carriers.strata[c])
                && is_carbonate(ctx, top)?
            {
                candidates.push(Candidate {
                    c,
                    tag: "mvt",
                    sys: MineralSystem::ForelandBrine {
                        flow: BrineFlow {
                            permeability_m2: 1.0e-13,
                            viscosity_pa_s: 1.0e-3,
                            density_kg_m3: 1_100.0,
                            gravity_m_s2: ctx.spec.gravity_m_s2,
                            head_drop_m: 500.0,
                            path_m: 1.0e5,
                        },
                        cross_section_m2: 1.0e6,
                        metal_kg_m3: 0.01,
                        oxidized_brine: true,
                        trap: BrineTrap::CarbonateReplacement {
                            carbonate_host: true,
                            reductant_present: true,
                        },
                    },
                    strike: None,
                });
            }
        }
    }
    let craters = if silicate {
        live_craters(st)?
    } else {
        BTreeMap::new()
    };
    let thr = ctx.params.crust.continental_threshold_m;
    for c in (0..n).filter(|_| silicate) {
        let host = st.carriers.stable_id[c];
        let stack = &st.carriers.strata[c];
        if b.class[c] == BoundaryClass::Ridge && st.surface.ocean[c] {
            candidates.push(Candidate {
                c,
                tag: "vms",
                sys: MineralSystem::SubmarineVent {
                    vent_flow_m3_s: 1.0,
                    metal_kg_m3: 0.01,
                    submarine_rift: true,
                },
                strike: boundary_strike(ctx, st, c),
            });
        }
        // SEDEX: brine exhaled along the growth faults of a continental rift into an euxinic
        // basin (its reduced, organic-rich mud), driven by the rift-flank head.
        let (_, felsic, _) = thicknesses(&st.carriers, c);
        if b.class[c] == BoundaryClass::Rift && felsic > thr {
            let euxinic = match top_material(stack) {
                Some(m) => {
                    m == ctx.mats.organic_shale
                        || ctx.materials.get(m)?.tags.iter().any(|t| t == "reduced")
                }
                None => false,
            };
            let z = st.surface.elevation_m[c];
            let flank = ctx.mesh.stencil_of(c)[1..]
                .iter()
                .map(|&j| st.surface.elevation_m[j as usize])
                .fold(z, f64::max);
            candidates.push(Candidate {
                c,
                tag: "sedex",
                sys: MineralSystem::ForelandBrine {
                    flow: BrineFlow {
                        permeability_m2: 1.0e-13,
                        viscosity_pa_s: 1.0e-3,
                        density_kg_m3: 1_100.0,
                        gravity_m_s2: ctx.spec.gravity_m_s2,
                        head_drop_m: (flank - z).max(0.0),
                        path_m: ctx.mesh.cell_spacing_m(c),
                    },
                    cross_section_m2: 1.0e6,
                    metal_kg_m3: 0.01,
                    oxidized_brine: true,
                    trap: BrineTrap::SeafloorExhalation {
                        euxinic_basin: euxinic,
                        growth_fault: true,
                    },
                },
                strike: boundary_strike(ctx, st, c),
            });
        }
        // Impact systems over a crater with a melt sheet. Shock, melt segregation and the
        // hydrothermal pulse act once, in the crater's own epoch; a roll front integrates
        // groundwater flow while the crater survives.
        if let Some(crater) = craters.get(&host)
            && crater.final_diameter_m > MELT_SHEET_DIAMETER_M
        {
            let melt_kg = crater.melt_volume_m3.max(0.0) * TARGET_DENSITY_KG_M3;
            if crater.site.birth_time_s > inp.t0 {
                candidates.push(Candidate {
                    c,
                    tag: "impact_nicu",
                    sys: MineralSystem::ImpactMelt {
                        segregating_melt_kg_s: if dt > 0.0 { melt_kg / dt } else { 0.0 },
                        sulfide_yield: 1.0e-3,
                        sulfur_saturated: true,
                    },
                    strike: None,
                });
                let carbon = column_carbon_fraction(ctx, stack, crater.transient_depth_m.max(0.0))?;
                candidates.push(Candidate {
                    c,
                    tag: "impact_diamond",
                    sys: MineralSystem::ImpactShock {
                        target_carbon_kg: melt_kg * carbon,
                        conversion: sys_k.impact_diamond_conversion,
                        peak_pressure_pa: peak_shock_pa(crater.impact_velocity_m_s),
                        transformation_pressure_pa: sys_k.impact_diamond_shock_pa,
                    },
                    strike: None,
                });
                candidates.push(Candidate {
                    c,
                    tag: "impact_hydrothermal",
                    sys: MineralSystem::ImpactHydrothermal {
                        melt_mass_kg: melt_kg,
                        melt_heat_j_kg: sys_k.melt_heat_j_kg,
                        fluid_heat_j_kg: sys_k.fluid_heat_j_kg,
                        fluid_density_kg_m3: WATER_DENSITY_KG_M3,
                        metal_kg_m3: sys_k.hydrothermal_metal_kg_m3,
                        water_present: crater.water_depth_m > 0.0
                            || st.surface.ocean[c]
                            || st.climate.runoff_m_s[c] > 0.0,
                    },
                    strike: None,
                });
            }
            let fill = crater.cover_thickness_m.max(0.0);
            candidates.push(Candidate {
                c,
                tag: "impact_u",
                sys: MineralSystem::ImpactRollFront {
                    darcy_flux_m_s: sys_k.groundwater_darcy_m_s,
                    cross_section_m2: crater.final_diameter_m * fill,
                    uranium_kg_m3: sys_k.groundwater_uranium_kg_m3,
                    felsic_basement: felsic >= sys_k.basement_felsic_m,
                    reduced_trap: reduced_within(ctx, stack, fill)?,
                    oxygen_pa: ctx.params.minerals.oxygen_pa,
                    mobility_oxygen_pa: sys_k.uranium_mobility_oxygen_pa,
                },
                strike: None,
            });
        }
        if top_material(stack) == Some(ctx.mats.coal) {
            candidates.push(Candidate {
                c,
                tag: "coal",
                sys: MineralSystem::PeatBurial {
                    organic_burial_kg_s: 10.0,
                    anoxic_fraction: 0.5,
                },
                strike: None,
            });
        }
        if st.surface.ocean[c] && st.surface.water_depth_m[c] < 200.0 {
            let o2 = ctx.params.minerals.oxygen_pa;
            candidates.push(Candidate {
                c,
                tag: "bif",
                sys: MineralSystem::FerruginousShelf {
                    iron_supply_kg_s: 100.0,
                    shelf: true,
                    ferruginous_deep_water: o2 < 1.0,
                    oxygen_pa: o2,
                    oxidation_window_pa: [0.0, 1.0],
                },
                strike: None,
            });
        }
    }

    // Every system whose physics yields mass forms its deposit (one per system and host).
    let mut permissive: BTreeMap<DepositKind, u64> = BTreeMap::new();
    for cand in candidates {
        let (kind, kg) = cand.sys.yield_kg(dt)?;
        *permissive.entry(kind).or_insert(0) += 1;
        let c = cand.c;
        let host = st.carriers.stable_id[c];
        if kg <= 0.0 || st.has_feature(&format!("deposit:{}", cand.tag), host) {
            continue;
        }
        let t = ctx.deposits.type_of(kind)?;
        let lens = match t.emplacement {
            Emplacement::Syngenetic => host_lens(&st.carriers.strata[c], t.vertical_extent_m),
            Emplacement::Epigenetic => lens_at_depth(&st.carriers.strata[c], t.formation_depth_m),
        };
        let Some(lens) = lens else {
            continue;
        };
        let mut ev = formation_event(
            ctx,
            &format!("mineral.{}_formed", cand.tag),
            host,
            &era,
            epoch,
            t1,
            st.carriers.pos_unit[c],
            segment_cause(st, c),
            serde_json::Value::Null,
        );
        let provenance = MineralProvenance {
            source_event: ev.stable_id,
            energy_driver: inp.energy_event,
            pathway_structure: last_structure_id(st, host)?,
            trap_formation: lens.host_formation_id,
            preservation_note: format!("{} hosted in carrier {host} at epoch {epoch}", cand.tag),
        };
        let header = deposit_header(ctx, &st.carriers, c, cand.tag, &era, epoch, t1);
        let Some(body) =
            cand.sys
                .form_during(dt, header, lens, &st.carriers.strata[c], provenance)?
        else {
            continue;
        };
        let profile = profile_for(ctx, st, &frame, &body, c, kg, cand.strike, t1)?;
        ev.payload = serde_json::json!({
            "tonnage_kg": kg,
            "deposit_kind": kind.slug(),
            "deposit_type": profile.deposit_type,
            "primary_commodity": profile.primary_commodity,
            "grade": profile.grade,
            "ore_tonnage_t": profile.ore_tonnage_t,
            "scores": profile.scores,
        });
        st.deposits.push(body.with_profile(profile));
        events.push(ev);
        st.mark_feature(&format!("deposit:{}", cand.tag), host);
    }

    // Erosion tombstoning, depth bounds and placers on every live deposit.
    let index: BTreeMap<StableId, usize> = st
        .carriers
        .stable_id
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    let receivers = st.hydro.previous_receiver.clone();
    let mut placers = Vec::new();
    let mut total_removed = 0.0;
    for k in 0..st.deposits.len() {
        let d = &mut st.deposits[k];
        if d.header.death_time_s.is_some() || d.header.birth_time_s > t1 {
            continue;
        }
        let Some(&c) = index.get(&d.header.host_carrier_id) else {
            // Host consumed at a trench: the deposit is subducted.
            d.end(t1, DepositFate::Subducted);
            continue;
        };
        if !st.carriers.strata[c]
            .units
            .iter()
            .any(|u| u.formation_id == d.deposit.lens.host_formation_id)
        {
            d.end(t1, DepositFate::HostRemoved);
            continue;
        }
        d.header.pos_unit = st.carriers.pos_unit[c];
        d.header.tangent_east = st.carriers.tangent_east[c];
        let mut xfer = d.erode(&st.carriers.strata[c], t1)?;
        d.refresh_depth(&st.carriers.strata[c], t1)?;
        let removed = xfer.removed_kg();
        total_removed += removed;
        // Resistate gold reaches the river: the parent's gold over its primary commodity.
        let gold_share = match &d.deposit.profile {
            Some(p) if p.primary_commodity == "gold" => 1.0,
            Some(p) => {
                let primary = p.products.first().map_or(0.0, |x| x.tonnage_t);
                let gold: f64 = p
                    .products
                    .iter()
                    .filter(|x| x.commodity == "gold")
                    .map(|x| x.tonnage_t)
                    .sum();
                if primary > 0.0 {
                    (gold / primary).min(1.0)
                } else {
                    0.0
                }
            }
            None => 1.0,
        };
        let placer_kind = matches!(
            d.deposit.kind,
            DepositKind::OrogenicAu | DepositKind::PorphyryCuAu
        );
        if removed > 0.0
            && placer_kind
            && gold_share > 0.0
            && let Some(rcv) = &receivers
            && rcv[c] != deeptime_physics::hydrology::NO_CELL
        {
            let down = rcv[c] as usize;
            let placer_extent = ctx
                .deposits
                .type_of(DepositKind::PaleoPlacer)?
                .vertical_extent_m;
            if let Some(lens) = host_lens(&st.carriers.strata[down], placer_extent) {
                let parent = d.header.stable_id;
                let mut header = deposit_header(ctx, &st.carriers, down, "placer", &era, epoch, t1);
                header.stable_id =
                    StableId::derive_u64("core.v3.placer", ctx.params.seed(), epoch, parent.0);
                let prov = MineralProvenance {
                    source_event: d.deposit.provenance.source_event,
                    energy_driver: inp.energy_event,
                    pathway_structure: d.deposit.provenance.pathway_structure,
                    trap_formation: lens.host_formation_id,
                    preservation_note: format!("placer of {parent}"),
                };
                let products = xfer.redeposit(
                    header,
                    lens,
                    &st.carriers.strata[down],
                    prov,
                    0.5 * gold_share,
                    0.2,
                )?;
                if let Some(p) = products.placer {
                    placers.push((down, p));
                }
            }
        }
    }
    for (down, p) in placers {
        let kg = p.original_tonnage_kg();
        let profile = profile_for(ctx, st, &frame, &p, down, kg, None, t1)?;
        st.deposits.push(p.with_profile(profile));
    }
    if silicate {
        supergene_children(ctx, st, inp, &index, &frame, events)?;
    }

    // Per-type census of this epoch.
    let census = deposit_census(&st.deposits, epoch, inp.t0, t1, &permissive);
    log.metric("minerals", "eroded_ore_kg", total_removed, "kg");
    log.metric("minerals", "live_deposits", census.totals.alive as f64, "1");
    log.metric(
        "minerals",
        "formed_this_epoch",
        census.totals.formed_this_epoch as f64,
        "1",
    );
    events.push(CausalEvent {
        stable_id: StableId::derive_u64("core.v3.deposit_census", ctx.params.seed(), epoch, 0),
        kind: EVENT_DEPOSIT_CENSUS.to_string(),
        era: era.clone(),
        epoch,
        sim_time_s: t1,
        pos_unit: None,
        causes: vec![inp.energy_event],
        payload: serde_json::to_value(&census)?,
    });
    log.digest("minerals", "deposits", &st.deposits)?;
    Ok(())
}

/// Weathering children of exhumed sulfide bodies: iron gossan caps where a body crops out and
/// its sulfides oxidize above the water table, and supergene chalcocite blankets where copper
/// leached from the oxidized cap reprecipitates below it (each once per parent).
fn supergene_children(
    ctx: &EngineContext,
    st: &mut CoupledState,
    inp: &FeatureInputs<'_>,
    index: &BTreeMap<StableId, usize>,
    frame: &ScoreFrame,
    events: &mut Vec<CausalEvent>,
) -> DeepTimeResult<()> {
    let t1 = inp.t1;
    let dt = inp.t1 - inp.t0;
    let epoch = inp.epoch;
    let seed = ctx.params.seed();
    let sys_k = ctx.deposits.systems.clone();
    let blanket_type = ctx
        .deposits
        .type_of(DepositKind::SupergeneCuBlanket)?
        .clone();
    let mut children: Vec<(usize, usize, MineralBody, f64, &'static str)> = Vec::new();
    for k in 0..st.deposits.len() {
        let d = &st.deposits[k];
        if d.header.death_time_s.is_some() || d.header.birth_time_s >= t1 {
            continue;
        }
        let Some(profile) = d.deposit.profile.as_ref() else {
            continue;
        };
        let Some(&c) = index.get(&d.header.host_carrier_id) else {
            continue;
        };
        let parent_type = ctx.deposits.type_of(d.deposit.kind)?;
        let top = profile.top_depth_m;
        let height = 2.0 * profile.body.rz_m;
        let wt = water_table_depth_m(ctx, st, c);
        let host = st.carriers.stable_id[c];
        let eroded = st.structure.get(&host).map_or(0.0, |s| s.eroded_m);
        let erosion = if t1 > 0.0 { eroded.max(0.0) / t1 } else { 0.0 };
        let uplift = if dt > 0.0 {
            (st.surface.elevation_m[c] - st.surface.previous_elevation_m[c]).max(0.0) / dt
        } else {
            0.0
        };
        let incision = if t1 > 0.0 {
            st.hydro.incision_m[c].max(0.0) / t1
        } else {
            0.0
        };
        let drawdown = uplift + incision;
        let parent = d.header.stable_id;
        // Gossan: the type forms one when exposed; its iron is the parent's sulfide iron.
        if parent_type.geometry.gossan_rock.is_some()
            && top <= 0.0
            && parent_type.sulfide_fe_fraction > 0.0
            && !st.has_feature("iron_gossan", parent)
        {
            let oxidized = ((wt - top) / height).clamp(0.0, 1.0);
            let sys = MineralSystem::SupergeneCap {
                weatherable_iron_kg: profile.ore_tonnage_t
                    * 1_000.0
                    * parent_type.sulfide_fe_fraction
                    * oxidized
                    * d.remaining_kg()
                    / d.original_tonnage_kg(),
                oxidation_rate_s_inv: sys_k.sulfide_oxidation_rate_s,
                water_table_depth_m: wt,
                burial_depth_m: top,
                drawdown_m_s: drawdown,
                erosion_m_s: erosion,
            };
            let (_, kg) = sys.yield_kg(dt)?;
            if kg > 0.0 {
                let extent = ctx
                    .deposits
                    .type_of(DepositKind::IronGossan)?
                    .vertical_extent_m;
                let body = child_body(
                    ctx,
                    st,
                    d,
                    c,
                    DepositKind::IronGossan,
                    kg,
                    extent,
                    epoch,
                    t1,
                )?;
                children.push((k, c, body, kg, "iron_gossan"));
            }
        }
        // Supergene blanket over copper bodies whose type lists one.
        let blanket_child = parent_type
            .geometry
            .children
            .iter()
            .any(|(id, _)| *id == blanket_type.id);
        if let Some(w) = blanket_type.weathering
            && blanket_child
            && profile.primary_commodity == "copper"
            && !st.has_feature("supergene_cu_blanket", parent)
        {
            let precip_mm = st.climate.precip_m_s[c].max(0.0) * YEAR_S * 1_000.0;
            let window = top <= w.max_top_depth_m
                && wt >= w.min_water_table_m
                && (w.precip_mm[0]..=w.precip_mm[1]).contains(&precip_mm)
                && erosion * 3.155_76e13 <= w.max_erosion_m_myr;
            let leached = (wt - top).min(w.leach_depth_m).max(0.0);
            let sys = MineralSystem::SupergeneBlanket {
                leachable_cu_kg: d.remaining_kg() * (leached / height).clamp(0.0, 1.0),
                oxidation_rate_s_inv: sys_k.sulfide_oxidation_rate_s,
                efficiency: sys_k.supergene_leach_efficiency,
                water_table_depth_m: wt,
                burial_depth_m: top,
                drawdown_m_s: drawdown,
                erosion_m_s: erosion,
            };
            let (_, kg) = sys.yield_kg(dt)?;
            if window && kg > 0.0 && kg <= d.remaining_kg() {
                children.push((
                    k,
                    c,
                    child_body(
                        ctx,
                        st,
                        d,
                        c,
                        DepositKind::SupergeneCuBlanket,
                        kg,
                        top + leached,
                        epoch,
                        t1,
                    )?,
                    kg,
                    "supergene_cu_blanket",
                ));
            }
        }
    }
    for (k, c, mut child, kg, tag) in children {
        let parent = st.deposits[k].header.stable_id;
        let parent_profile = st.deposits[k].deposit.profile.clone();
        let parent_type = ctx.deposits.type_of(st.deposits[k].deposit.kind)?.clone();
        let mut profile = profile_for(ctx, st, frame, &child, c, kg, None, t1)?;
        if tag == "supergene_cu_blanket" {
            // The blanket's grade is the parent's grade enriched by the weathering window's
            // factor (deposits.json `weathering.grade_mult`), capped by chalcocite.
            if let (Some(pp), Some(w)) = (&parent_profile, blanket_type.weathering) {
                let rng = Philox4x64::new(seed, "core.v3.supergene_grade", parent.0, 0);
                let mult = w.grade_mult[0] + (w.grade_mult[1] - w.grade_mult[0]) * rng.f64(0);
                let grade = (pp.grade * mult).min(ctx.deposits.max_fraction("copper")?);
                let ore_t = kg / 1_000.0 / grade;
                profile.grade = grade;
                profile.ore_tonnage_t = ore_t;
                if let Some(p) = profile.products.first_mut() {
                    p.grade = grade;
                    p.grade_reported = grade / 0.01;
                    p.grade_reported_unit = "percent".into();
                    p.tonnage_t = kg / 1_000.0;
                    p.grade_basis = format!("weathering: parent grade x {mult:.3}");
                }
                profile.products.truncate(1);
                profile.body =
                    blanket_type.body(ore_t, profile.body.yaw_deg, &rng, &profile.body.rock_key)?;
            }
            st.deposits[k].transfer_to_child(kg, t1)?;
        }
        child.deposit.profile = Some(profile);
        child.refresh_depth(&st.carriers.strata[c], t1)?;
        let cap_rock = if tag == "iron_gossan" {
            parent_type
                .geometry
                .gossan_rock
                .clone()
                .unwrap_or_else(|| "deeptime:ironstone".into())
        } else {
            "deeptime:saprolite".into()
        };
        let cap_name = if tag == "iron_gossan" {
            "gossan_cap"
        } else {
            "leached_cap"
        };
        let thickness = 2.0 * child.deposit.profile.as_ref().map_or(0.0, |p| p.body.rz_m);
        if let Some(pp) = st.deposits[k].deposit.profile.as_mut() {
            pp.body.add_cap(cap_name, &cap_rock, None, thickness);
        }
        let host = st.carriers.stable_id[c];
        let ev = formation_event(
            ctx,
            &format!("mineral.{tag}_formed"),
            StableId(host.0 ^ parent.0),
            &inp.era,
            epoch,
            t1,
            st.carriers.pos_unit[c],
            vec![st.deposits[k].deposit.provenance.source_event],
            serde_json::json!({
                "parent_deposit_id": parent.0,
                "tonnage_kg": kg,
                "deposit_kind": child.deposit.kind.slug(),
            }),
        );
        child.deposit.provenance.source_event = ev.stable_id;
        st.mark_feature(tag, parent);
        st.deposits.push(child);
        events.push(ev);
    }
    Ok(())
}

/// A weathering child of `parent` in the parent's host column, its lens centred `depth_m` below
/// the surface: a gossan at the surface, a supergene blanket under its leached cap.
#[allow(clippy::too_many_arguments)]
fn child_body(
    ctx: &EngineContext,
    st: &CoupledState,
    parent: &MineralBody,
    c: usize,
    kind: DepositKind,
    kg: f64,
    depth_m: f64,
    epoch: u64,
    t1: f64,
) -> DeepTimeResult<MineralBody> {
    let stack = &st.carriers.strata[c];
    let lens = match kind {
        DepositKind::SupergeneCuBlanket => lens_at_depth(stack, depth_m),
        _ => host_lens(stack, depth_m),
    }
    .ok_or_else(|| DeepTimeError::invalid_config("weathering child has no host unit"))?;
    let mut header = deposit_header(
        ctx,
        &st.carriers,
        c,
        &kind.slug(),
        &parent.header.era,
        epoch,
        t1,
    );
    header.stable_id = StableId::derive_u64(
        &format!("core.v3.child.{}", kind.slug()),
        ctx.params.seed(),
        epoch,
        parent.header.stable_id.0,
    );
    let prov = MineralProvenance {
        // Replaced by the child's own formation event before publication.
        source_event: parent.deposit.provenance.source_event,
        energy_driver: parent.deposit.provenance.energy_driver,
        pathway_structure: parent.deposit.provenance.pathway_structure,
        trap_formation: lens.host_formation_id,
        preservation_note: format!("{} over {}", kind.slug(), parent.header.stable_id),
    };
    MineralBody::form_child(header, kind, lens, stack, kg, prov, parent.header.stable_id)
}

fn petroleum(
    ctx: &EngineContext,
    st: &mut CoupledState,
    inp: &FeatureInputs<'_>,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let org = ctx.mats.organic_shale;
    let pot_m2 = ctx.params.minerals.organic_potential_kg_m2;
    // New kitchens on buried organic-rich shale.
    for c in 0..n {
        if pot_m2 <= 0.0 {
            break;
        }
        let host = st.carriers.stable_id[c];
        if st.petroleum.iter().any(|p| p.host == host) {
            continue;
        }
        let stack = &st.carriers.strata[c];
        let mut depth = 0.0;
        let mut found = None;
        for u in stack.units.iter().rev() {
            if u.material_id == org && u.remaining_thickness_m > 0.0 {
                found = Some(depth + 0.5 * f64::from(u.remaining_thickness_m));
                break;
            }
            depth += f64::from(u.remaining_thickness_m);
        }
        let Some(burial) = found else { continue };
        if burial < 500.0 {
            continue;
        }
        let potential = pot_m2 * ctx.params.minerals.kitchen_area_m2;
        let kitchen = OilKitchen::new(potential, 0.8)?;
        let trap = StructuralTrap {
            id: StableId::derive_u64("core.v3.trap", ctx.params.seed(), inp.epoch, host.0),
            formed_time_s: inp.t0,
            crest_m: -burial + 400.0,
            spill_m: -burial + 300.0,
            mean_area_m2: 1.0e8,
            porosity: 0.2,
            net_to_gross: 0.6,
            water_saturation: 0.3,
            fluid_density_kg_m3: 850.0,
            breach_time_s: None,
        };
        let network = MigrationNetwork::from_horizon(vec![trap], &[], &[0])?;
        st.petroleum.push(PetroleumSystem {
            host,
            kitchen,
            network,
            potential_kg: potential,
            last_time_s: inp.t0,
            trap_burial_m: burial,
        });
    }
    let index: BTreeMap<StableId, usize> = st
        .carriers
        .stable_id
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    for sys in st.petroleum.iter_mut() {
        let Some(&c) = index.get(&sys.host) else {
            continue;
        };
        if sys.last_time_s >= inp.t1 {
            continue;
        }
        let q = st.surface.heat_flow_w_m2[c].max(0.0);
        let burial = sys.trap_burial_m;
        let temp = st.climate.mean_temp_k[c] + q / 2.5 * burial.max(0.0);
        sys.network
            .charge_interval(&mut sys.kitchen, 0, temp, sys.last_time_s, inp.t1)
            .map_err(|e| e.with_context("minerals.petroleum", inp.epoch))?;
        sys.last_time_s = inp.t1;
        let accounted = sys.kitchen.ungenerated_kg()
            + sys.kitchen.retained_kg()
            + sys.network.filled_kg().iter().sum::<f64>()
            + sys.network.leaked_kg()
            + sys.network.escaped_kg();
        log.budget(
            "minerals.petroleum",
            "petroleum_kg",
            sys.potential_kg,
            accounted,
            0.0,
            1e-12,
        )?;
    }
    log.metric(
        "minerals",
        "petroleum_systems",
        st.petroleum.len() as f64,
        "1",
    );
    Ok(())
}

trait PayloadObservation {
    fn payload_observation(&self) -> DeepTimeResult<Option<serde_json::Value>>;
}

impl PayloadObservation for AnchoredRecord {
    fn payload_observation(&self) -> DeepTimeResult<Option<serde_json::Value>> {
        match &self.payload {
            AnchoredPayload::Json(v) => Ok(v.get("landform_observation").cloned()),
            AnchoredPayload::Binary(_) => Err(DeepTimeError::invalid_config(
                "binary landform payloads are not decodable",
            )),
        }
    }
}

/// Wonder classes are evaluated by `WonderRegistry` on the read model; this is the travertine
/// wonder emitted alongside thermal-spring deposits.
pub fn travertine_wonders(
    ctx: &EngineContext,
    st: &mut CoupledState,
    era: &SimEra,
    epoch: u64,
    t: f64,
) -> DeepTimeResult<()> {
    let springs: Vec<(usize, f64)> = st
        .deposits
        .iter()
        .filter(|d| {
            d.deposit.kind == DepositKind::GeothermalTravertine && d.header.death_time_s.is_none()
        })
        .filter_map(|d| {
            st.carriers
                .stable_id
                .iter()
                .position(|id| *id == d.header.host_carrier_id)
                .map(|c| (c, d.remaining_kg()))
        })
        .collect();
    for (c, kg) in springs {
        let host = st.carriers.stable_id[c];
        if st.has_feature("travertine", host) {
            continue;
        }
        let area = (kg / 2_500.0 / 0.5).max(100.0);
        let ev = formation_event(
            ctx,
            "hydrology.travertine_terrace",
            host,
            era,
            epoch,
            t,
            st.carriers.pos_unit[c],
            Vec::new(),
            serde_json::json!({ "mass_kg": kg }),
        );
        hydro_wonder(
            st,
            c,
            KIND_TRAVERTINE,
            "travertine",
            era,
            t,
            area.sqrt(),
            LandformObservation {
                formation_event: ev.stable_id,
                metrics: LandformMetrics::SpringCarbonateGrowth {
                    terrace_area_m2: area,
                    rim_height_m: 0.5,
                },
            },
            ctx.params.seed(),
            epoch,
        )?;
        st.events.push(ev);
        st.mark_feature("travertine", host);
    }
    Ok(())
}

fn karst_forcing(st: &CoupledState, c: usize, thickness_m: f64) -> KarstForcing {
    let precip_mm = st.climate.precip_m_s[c] * YEAR_S * 1_000.0;
    KarstForcing {
        precip_mm,
        aet_mm: precip_mm - st.climate.runoff_m_s[c] * YEAR_S * 1_000.0,
        temp_c: st.climate.mean_temp_k[c] - 273.15,
        carbonate_fraction: 0.95,
        thickness_m,
        uplift_m_myr: 10.0,
        ice_covered: st.surface.ice_m[c] > 0.0,
        recently_deglaciated: false,
        f_lith: 1.0,
        f_sat: 0.8,
    }
}

fn reef_observation(
    formation_event: StableId,
    report: &deeptime_physics::landforms::reefs::ReefReport,
) -> LandformObservation {
    LandformObservation {
        formation_event,
        metrics: LandformMetrics::AnnularReefGrowth {
            lagoon_depth_m: report.lagoon_depth_m.max(0.0),
            // A radial reef model closes the full ring once it is an atoll.
            reef_ring_fraction: if report.morphology == ReefMorphology::Atoll {
                1.0
            } else {
                0.0
            },
        },
    }
}

fn existing_observation(r: &AnchoredRecord) -> DeepTimeResult<LandformObservation> {
    let v = r.payload_observation()?.ok_or_else(|| {
        DeepTimeError::invalid_config(format!(
            "landform {} has no landform_observation",
            r.header.stable_id
        ))
    })?;
    serde_json::from_value(v).map_err(|e| {
        DeepTimeError::corrupt_archive(format!("landform {}: {e}", r.header.stable_id))
    })
}

/// Advances karst dissolution, pillar wall retreat, and reef growth on live hosts.
fn restep_landforms(
    st: &mut CoupledState,
    carrier_index: &BTreeMap<StableId, usize>,
    dt_yr: f64,
    sea: f64,
    t1: f64,
) -> DeepTimeResult<()> {
    for kind in [KIND_KARST_FIELD, KIND_PILLAR_FIELD, KIND_REEF_COMPLEX] {
        let rows = st.anchored.tables.get(&kind).cloned().unwrap_or_default();
        for r in rows {
            if r.header.death_time_s.is_some() || r.header.birth_time_s >= t1 {
                continue;
            }
            let Some(&c) = carrier_index.get(&r.header.host_carrier_id) else {
                continue;
            };
            let obs = existing_observation(&r)?;
            let era = r.header.era.clone();
            let mut rec = if kind == KIND_KARST_FIELD {
                let mut f: KarstField = decode_payload(&r.payload)?;
                f.site.pos_unit = r.header.pos_unit;
                f.site.tangent_east = r.header.tangent_east;
                f.site.host_carrier_id = r.header.host_carrier_id;
                let forcing = karst_forcing(st, c, f.carbonate_remaining_m.max(0.0));
                f.step(dt_yr, forcing, sea)?;
                let obs = LandformObservation {
                    formation_event: obs.formation_event,
                    metrics: LandformMetrics::CarbonateDissolution {
                        tower_height_m: f.tower_relief_m,
                        tower_width_m: f.tower_width_m,
                    },
                };
                (f.to_anchored_record(&era)?, obs)
            } else if kind == KIND_PILLAR_FIELD {
                let mut f: PillarField = decode_payload(&r.payload)?;
                f.site.pos_unit = r.header.pos_unit;
                f.site.tangent_east = r.header.tangent_east;
                f.site.host_carrier_id = r.header.host_carrier_id;
                f.advance(dt_yr)?;
                let obs = LandformObservation {
                    formation_event: obs.formation_event,
                    metrics: LandformMetrics::JointedSandstoneErosion {
                        pillar_height_m: f.pillar_height_m,
                        pillar_width_m: f.pillar_width_m,
                    },
                };
                (f.to_anchored_record(&era)?, obs)
            } else {
                let mut reef: ReefComplex = decode_payload(&r.payload)?;
                reef.site.pos_unit = r.header.pos_unit;
                reef.site.tangent_east = r.header.tangent_east;
                reef.site.host_carrier_id = r.header.host_carrier_id;
                let subsidence = ((st.surface.previous_elevation_m[c] - st.surface.elevation_m[c])
                    / dt_yr)
                    .max(0.0);
                let t_c = st.climate.mean_temp_k[c] - 273.15;
                let amp = st.climate.seasonal_amplitude_k[c];
                let thermal = thermal_factor(t_c - amp, t_c + amp);
                reef.step(dt_yr, subsidence, 0.0, 0.0, thermal)?;
                let report = reef.observe(0.0);
                (
                    reef.to_anchored_record(&era)?,
                    reef_observation(obs.formation_event, &report),
                )
            };
            rec.0.header.era = era;
            upsert(&mut st.anchored, rec.0, Some(&rec.1))?;
        }
    }
    Ok(())
}
