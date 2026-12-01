// SPDX-License-Identifier: MPL-2.0
//! Immutable `ReadModel` assembly (dense canonical planes, chronological strata with
//! simultaneous `(P, T)` metamorphism and EASY%Ro maturity, per-cell interior profiles,
//! anchored headers and payloads, causal events, province graph), structural provinces, the
//! `SO(3)` ocean-aligned orientation, and the live-dynamics baseline.

use super::context::EngineContext;
use super::deformation::deformation_planes;
use super::geo::{FIELD_CARRIER_AGE, carrier_age_s, thicknesses};
use super::metamorphic::metamorphic_product;
use super::presets::CrustScheme;
use super::state::{CoupledState, boundary_code};
use deeptime_kernel::column::ColumnInput;
use deeptime_live::{LiveBaseline, LiveGridSpec, WindSource};
use deeptime_model::{
    AnchoredKindId, DeepTimeError, DeepTimeResult, DenseFieldPlane, FieldBuffer, FieldId,
    PlanetBodyParams, PlanetId, ProvinceGraph, ReadModel, StableId, StrataStack, StrataUnit,
};
use deeptime_physics::climate::koppen::KoppenClass;
use deeptime_physics::minerals::deposits::MINERAL_BODY_KIND;
use deeptime_physics::minerals::orientation::{OrientationResult, optimize_orientation};
use deeptime_physics::minerals::petroleum::integrate_easy_ro;
use deeptime_physics::minerals::views::{WonderRegistry, build_province_graph};
use deeptime_physics::structure::{
    BurialStep, PlateSetting, ProtolithTable, ProvinceEvidence, StructuralHistory,
    StructuralProvince, classify_graph,
};
use deeptime_physics::tectonics::BoundaryClass;
use deeptime_runtime::{AnchoredPayload, CancelToken, ColumnValues, Executor};
use std::collections::BTreeMap;

pub const FIELD_CARRIER_AREA: FieldId = FieldId(1);
pub const FIELD_VOL_FELSIC: FieldId = FieldId(2);
pub const FIELD_VOL_MAFIC: FieldId = FieldId(3);
pub const FIELD_VOL_SED: FieldId = FieldId(4);
pub const FIELD_LITHOSPHERE: FieldId = FieldId(6);
pub const FIELD_DAMAGE: FieldId = FieldId(7);
pub const FIELD_INCISION: FieldId = FieldId(10);
pub const FIELD_DELTA_T: FieldId = FieldId(20);
pub const FIELD_H_DYN: FieldId = FieldId(21);
pub const FIELD_SLAB: FieldId = FieldId(22);
pub const FIELD_ELEVATION: FieldId = FieldId(30);
pub const FIELD_AIRY: FieldId = FieldId(31);
pub const FIELD_ROCK: FieldId = FieldId(32);
pub const FIELD_DISCHARGE: FieldId = FieldId(33);
pub const FIELD_ICE: FieldId = FieldId(34);
pub const FIELD_LAKE: FieldId = FieldId(35);
pub const FIELD_MEAN_TEMP: FieldId = FieldId(40);
pub const FIELD_PRECIP: FieldId = FieldId(41);
pub const FIELD_RUNOFF: FieldId = FieldId(42);
pub const FIELD_KOPPEN: FieldId = FieldId(43);
pub const FIELD_MOHO: FieldId = FieldId(50);
pub const FIELD_LAB: FieldId = FieldId(51);
pub const FIELD_HEAT_FLOW: FieldId = FieldId(52);
pub const FIELD_WIND_EAST: FieldId = FieldId(100);
pub const FIELD_WIND_NORTH: FieldId = FieldId(101);
pub const FIELD_RGB: FieldId = FieldId(102);
pub const FIELD_OCEAN: FieldId = FieldId(103);
pub const FIELD_PROVINCE: FieldId = FieldId(104);
pub const FIELD_BOUNDARY: FieldId = FieldId(105);
pub const FIELD_SPEED: FieldId = FieldId(106);
pub const FIELD_EVAPORITE: FieldId = FieldId(107);
pub const FIELD_ICE_SHELL: FieldId = FieldId(108);
/// Persistent plate label of every cell (`tectonics.plate_id`).
pub const FIELD_PLATE_ID: FieldId = FieldId(109);
/// Mantle-frame sheet velocity, local east and north components (m/s).
pub const FIELD_VELOCITY_EAST: FieldId = FieldId(110);
pub const FIELD_VELOCITY_NORTH: FieldId = FieldId(111);
/// Drainage graph: index of the cell each land cell drains into, `-1` for ocean cells and
/// closed-basin sinks (`hydrology.downstream_cell`, F64 so every index is exact).
pub const FIELD_DOWNSTREAM: FieldId = FieldId(112);
/// Structural history per cell: summed finite fold amplitude (m), summed vertical fault throw
/// (m) and the number of deformation events (folds, faults, tilts, diapirs).
pub const FIELD_FOLD_AMPLITUDE: FieldId = FieldId(113);
pub const FIELD_FAULT_THROW: FieldId = FieldId(114);
pub const FIELD_DEFORMATION_EVENTS: FieldId = FieldId(115);
/// Categorical land-cover class matching `climate.satellite_rgb` (v1 18-class palette).
pub const FIELD_LAND_COVER: FieldId = FieldId(116);

/// Hydrology- and structure-born wonder anchors (core V3 namespace `0x0003_xxxx`).
pub const KIND_CANYON: AnchoredKindId = AnchoredKindId(0x0003_0001);
pub const KIND_WATERFALL: AnchoredKindId = AnchoredKindId(0x0003_0002);
pub const KIND_FJORD: AnchoredKindId = AnchoredKindId(0x0003_0003);
pub const KIND_SALT_FLAT: AnchoredKindId = AnchoredKindId(0x0003_0004);
pub const KIND_SCABLAND: AnchoredKindId = AnchoredKindId(0x0003_0005);
pub const KIND_TRAVERTINE: AnchoredKindId = AnchoredKindId(0x0003_0006);
pub const KIND_TEPUI: AnchoredKindId = AnchoredKindId(0x0003_0007);
/// Mineral bodies (re-exported for consumers of the scorecard).
pub const KIND_ORE_DEPOSIT: AnchoredKindId = MINERAL_BODY_KIND;

/// Structural province codes published in `structure.province_class`.
pub fn province_code(p: StructuralProvince) -> u16 {
    match p {
        StructuralProvince::Shield => 1,
        StructuralProvince::Platform => 2,
        StructuralProvince::Orogen => 3,
        StructuralProvince::Basin => 4,
        StructuralProvince::ExtendedCrust => 5,
        StructuralProvince::IgneousProvince => 6,
        StructuralProvince::OceanicCrust => 7,
        StructuralProvince::AccretionaryWedge => 8,
        StructuralProvince::PassiveMargin => 9,
        StructuralProvince::MagmaticArc => 10,
        StructuralProvince::ContinentalBasement => 11,
    }
}

const KOPPEN_ALL: [KoppenClass; 31] = {
    use KoppenClass::*;
    [
        Af, Am, Aw, BWh, BWk, BSh, BSk, Csa, Csb, Csc, Cwa, Cwb, Cwc, Cfa, Cfb, Cfc, Dsa, Dsb, Dsc,
        Dsd, Dwa, Dwb, Dwc, Dwd, Dfa, Dfb, Dfc, Dfd, ET, EF, Ocean,
    ]
};

/// Decodes a published Koppen code. Unknown codes are explicit errors.
pub fn koppen_from_code(code: u16) -> DeepTimeResult<KoppenClass> {
    let k = *KOPPEN_ALL
        .get(code as usize)
        .ok_or_else(|| DeepTimeError::corrupt_archive(format!("unknown Koppen code {code}")))?;
    if k as u16 != code {
        return Err(DeepTimeError::corrupt_archive(
            "Koppen code table out of sync with KoppenClass",
        ));
    }
    Ok(k)
}

fn f32s(v: impl IntoIterator<Item = f64>) -> FieldBuffer {
    FieldBuffer::F32(v.into_iter().map(|x| x as f32).collect())
}

/// Drainage graph of the routing that produced the published discharge: the finisher's last
/// routing in the recent-finisher era, otherwise the deep-time hydrology stage's. Each land
/// cell holds the cell it drains into; ocean cells, closed-basin terminals and cells that
/// drain into themselves hold `-1`. Before any routing every cell is `-1`.
pub fn downstream_cells(st: &CoupledState, n: usize) -> DeepTimeResult<Vec<f64>> {
    let finisher = st
        .finisher
        .as_ref()
        .filter(|_| st.finisher_step > 0)
        .and_then(|f| f.last_drainage.as_ref())
        .map(|d| d.receiver.as_slice());
    let Some(receiver) = finisher.or(st.hydro.previous_receiver.as_deref()) else {
        return Ok(vec![-1.0; n]);
    };
    if receiver.len() != n {
        return Err(DeepTimeError::invalid_config(format!(
            "drainage graph has {} receivers for {n} cells",
            receiver.len()
        )));
    }
    receiver
        .iter()
        .enumerate()
        .map(|(c, &r)| {
            if r == deeptime_physics::hydrology::NO_CELL || r as usize == c {
                Ok(-1.0)
            } else if (r as usize) < n {
                Ok(f64::from(r))
            } else {
                Err(DeepTimeError::invalid_config(format!(
                    "cell {c} drains into cell {r} of {n}"
                )))
            }
        })
        .collect()
}

/// Per-cell evidence and classification of structural provinces.
pub fn structural_provinces(
    ctx: &EngineContext,
    st: &CoupledState,
) -> DeepTimeResult<Vec<(ProvinceEvidence, StructuralProvince)>> {
    let n = ctx.n();
    let thr = ctx.params.crust.continental_threshold_m;
    let b = &st.tectonics.boundaries;
    let mut out = Vec::with_capacity(n);
    for c in 0..n {
        let (s, f, m) = thicknesses(&st.carriers, c);
        let continental = f > thr;
        let coastal = continental
            && ctx
                .mesh
                .stencil_of(c)
                .iter()
                .any(|&j| st.surface.ocean[j as usize]);
        let setting = match b.class[c] {
            BoundaryClass::Trench if continental => PlateSetting::SubductionUpperPlate,
            BoundaryClass::Trench => PlateSetting::AccretionaryFront,
            _ if coastal => PlateSetting::ContinentalMargin,
            _ => PlateSetting::Interior,
        };
        let host = st.carriers.stable_id[c];
        let lip = st.has_feature("lip", host);
        let ev = ProvinceEvidence {
            oceanic_basement: !continental,
            setting,
            crust_thickness_m: s + f + m,
            sediment_m: s,
            time_since_tectonothermal_event_s: carrier_age_s(&st.carriers, c)?,
            shortening: if b.class[c] == BoundaryClass::CollisionOrogen {
                0.3
            } else {
                0.0
            },
            stretch_ratio: if b.class[c] == BoundaryClass::Rift {
                1.5
            } else {
                1.0
            },
            arc_volcanic_thickness_m: 1_000.0 * st.tectonics.arc_volcanic_line[c],
            flood_basalt_thickness_m: if lip { 1_000.0 } else { 0.0 },
            flood_basalt_area_m2: if lip { 1.0e11 } else { 0.0 },
            volcanic_pulse_duration_s: if lip { 1.0e13 } else { 0.0 },
        };
        out.push((ev, ev.classify()?));
    }
    Ok(out)
}

/// Chronological strata of carrier/cell `c` evaluated from its structural history, with
/// simultaneous `(P, T)` metamorphism and EASY%Ro maturity.
fn column_strata(
    ctx: &EngineContext,
    st: &CoupledState,
    c: usize,
    table: &ProtolithTable,
    t: f64,
    col: &deeptime_kernel::column::ColumnOutput,
) -> DeepTimeResult<StrataStack> {
    let host = st.carriers.stable_id[c];
    let rec = st.structure.get(&host).ok_or_else(|| {
        DeepTimeError::invalid_config(format!("carrier {host} has no structural record"))
    })?;
    let hist = StructuralHistory::new(&ctx.materials, rec.records.iter().copied())
        .map_err(|e| e.with_context("structure.history", st.epoch))?;
    let total = rec.top_z_m - rec.base_z_m;
    if total.is_nan() || total <= 0.0 {
        return Ok(StrataStack::default());
    }
    let samples = 48usize;
    let dz = total / samples as f64;
    let points: Vec<[f64; 3]> = (0..samples)
        .map(|k| [0.0, 0.0, rec.top_z_m - (k as f64 + 0.5) * dz])
        .collect();
    let evals = points
        .iter()
        .map(|&p| hist.evaluate(p, t))
        .collect::<DeepTimeResult<Vec<_>>>()?;
    // Group top-down runs of the same formation.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (k, e) in evals.iter().enumerate() {
        let Some(s) = e else { continue };
        match runs.last_mut() {
            Some((start, len))
                if evals[*start].as_ref().map(|x| x.formation) == Some(s.formation)
                    && *start + *len == k =>
            {
                *len += 1;
            }
            _ => runs.push((k, 1)),
        }
    }
    let q = col.surface_heat_flow_w_m2.max(0.0);
    let t_surf = st.climate.mean_temp_k[c];
    let lab = f64::from(col.interior_profile.lab_depth_m);
    let mut units = Vec::with_capacity(runs.len());
    for (start, len) in runs.into_iter().rev() {
        let s = evals[start].as_ref().expect("run start is a sample");
        let depth = (start as f64 + 0.5 * len as f64) * dz;
        let thickness = len as f64 * dz;
        let (attained_pt, material) = if ctx.protoliths.contains_key(&s.material) && depth < lab {
            let hist = s.metamorphism(
                &[BurialStep {
                    time_s: t.max(s.formation_time_s),
                    depth_m: depth,
                    column: col,
                }],
                table,
            )?;
            match hist.peak_temperature() {
                Some(o) => (
                    Some((
                        o.assemblage.attained_pt.pressure_pa as f32,
                        o.assemblage.attained_pt.temperature_k as f32,
                    )),
                    metamorphic_product(&ctx.materials, s.material, o.assemblage.rock)?,
                ),
                None => (None, s.material),
            }
        } else {
            (None, s.material)
        };
        // Maturity follows the depositional (protolith) family.
        let family = &ctx.materials.get(s.material)?.family;
        let age = t - s.formation_time_s;
        let maturity = if family.contains("sedimentary") && age > 0.0 {
            let temp = t_surf + q / 2.5 * depth;
            integrate_easy_ro(&[temp], &[age])? as f32
        } else {
            0.0
        };
        units.push(StrataUnit {
            formation_id: s.formation,
            material_id: material,
            deposited_thickness_m: thickness as f32,
            remaining_thickness_m: thickness as f32,
            birth_time_s: s.formation_time_s,
            attained_pt,
            thermal_maturity: maturity,
        });
    }
    let truncation_index = units.len();
    Ok(StrataStack {
        units,
        truncation_index,
    })
}

/// Extra outputs computed with the read model.
#[derive(Clone, Debug)]
pub struct ExportExtras {
    pub orientation: OrientationResult,
    pub wonders: WonderRegistry,
    pub province_classes: BTreeMap<StableId, StructuralProvince>,
}

/// Assembles the immutable `ReadModel` of the current accepted state.
pub fn build_read_model<E: Executor>(
    ctx: &EngineContext,
    st: &CoupledState,
    body: &PlanetBodyParams,
    exec: &E,
    cancel: &CancelToken,
) -> DeepTimeResult<(ReadModel, ExportExtras)> {
    let n = ctx.n();
    let res = ctx.params.face_res();
    let s = &st.surface;
    let cl = &st.climate;
    let car = &st.carriers;
    let tect = &st.tectonics;
    let provinces = structural_provinces(ctx, st)?;
    let ages = match car.columns.get(&FIELD_CARRIER_AGE).map(|c| &c.values) {
        Some(ColumnValues::F64(v)) => v.clone(),
        _ => {
            return Err(DeepTimeError::invalid_config(
                "carrier.age_s column missing",
            ));
        }
    };
    let top_rock: Vec<u16> = car
        .strata
        .iter()
        .map(|stk| {
            stk.top_material().map(|m| m.0).ok_or_else(|| {
                DeepTimeError::invalid_config("carrier with no surviving strata unit")
            })
        })
        .collect::<DeepTimeResult<_>>()?;
    let ice_shell: Vec<f64> = (0..n)
        .map(|c| match ctx.params.crust.scheme {
            CrustScheme::IceShell => {
                let (sd, f, m) = thicknesses(car, c);
                sd + f + m
            }
            CrustScheme::SilicatePenrose => 0.0,
        })
        .collect();
    if tect.plates.plate_of_cell.len() != n {
        return Err(DeepTimeError::invalid_config(format!(
            "tectonic state carries plate labels for {} of {n} cells (a checkpoint written \
             before plate identity resumes only from a deep-time epoch)",
            tect.plates.plate_of_cell.len()
        )));
    }
    let deformation = deformation_planes(ctx, st)?;
    let mut planes: Vec<(FieldId, FieldBuffer)> = vec![
        (FIELD_CARRIER_AREA, FieldBuffer::F64(car.area_m2.clone())),
        (
            FIELD_VOL_FELSIC,
            FieldBuffer::F64(car.vol_felsic_m3.clone()),
        ),
        (FIELD_VOL_MAFIC, FieldBuffer::F64(car.vol_mafic_m3.clone())),
        (FIELD_VOL_SED, FieldBuffer::F64(car.vol_sed_m3.clone())),
        (FIELD_CARRIER_AGE, FieldBuffer::F64(ages)),
        (
            FIELD_LITHOSPHERE,
            f32s(tect.lithosphere_thickness_m.iter().copied()),
        ),
        (FIELD_DAMAGE, f32s(tect.damage.iter().copied())),
        (FIELD_INCISION, f32s(st.hydro.incision_m.iter().copied())),
        (
            FIELD_DELTA_T,
            f32s(st.mantle.shell.delta_t_k.iter().copied()),
        ),
        (FIELD_H_DYN, f32s(st.mantle.shell.h_dyn_m.iter().copied())),
        (FIELD_SLAB, FieldBuffer::F64(tect.slab.s_kg_m2.clone())),
        (FIELD_ELEVATION, f32s(s.elevation_m.iter().copied())),
        (FIELD_AIRY, f32s(s.airy_m.iter().copied())),
        (FIELD_ROCK, FieldBuffer::U16(top_rock)),
        (
            FIELD_DISCHARGE,
            f32s(st.hydro.discharge_m3_s.iter().copied()),
        ),
        (FIELD_ICE, f32s(s.ice_m.iter().copied())),
        (FIELD_LAKE, f32s(st.hydro.lake_depth_m.iter().copied())),
        (FIELD_MEAN_TEMP, f32s(cl.mean_temp_k.iter().copied())),
        (FIELD_PRECIP, f32s(cl.precip_m_s.iter().copied())),
        (FIELD_RUNOFF, f32s(cl.runoff_m_s.iter().copied())),
        (FIELD_KOPPEN, FieldBuffer::U16(cl.koppen.clone())),
        (
            FIELD_MOHO,
            f32s(s.interior.iter().map(|i| f64::from(i.moho_depth_m))),
        ),
        (
            FIELD_LAB,
            f32s(s.interior.iter().map(|i| f64::from(i.lab_depth_m))),
        ),
        (FIELD_HEAT_FLOW, f32s(s.heat_flow_w_m2.iter().copied())),
        (FIELD_WIND_EAST, f32s(cl.wind_east_m_s.iter().copied())),
        (FIELD_WIND_NORTH, f32s(cl.wind_north_m_s.iter().copied())),
        (FIELD_RGB, FieldBuffer::U32(cl.rgb.clone())),
        (
            FIELD_OCEAN,
            f32s(s.ocean.iter().map(|&o| if o { 1.0 } else { 0.0 })),
        ),
        (
            FIELD_PROVINCE,
            FieldBuffer::U16(provinces.iter().map(|(_, p)| province_code(*p)).collect()),
        ),
        (
            FIELD_BOUNDARY,
            FieldBuffer::U16(
                tect.boundaries
                    .class
                    .iter()
                    .map(|&c| boundary_code(c))
                    .collect(),
            ),
        ),
        (
            FIELD_SPEED,
            f32s((0..n).map(|c| tect.v[2 * c].hypot(tect.v[2 * c + 1]))),
        ),
        (FIELD_EVAPORITE, f32s(st.hydro.evaporite_m.iter().copied())),
        (FIELD_ICE_SHELL, f32s(ice_shell)),
        (
            FIELD_PLATE_ID,
            FieldBuffer::U16(tect.plates.plate_of_cell.clone()),
        ),
        (FIELD_VELOCITY_EAST, f32s(tect.v.iter().step_by(2).copied())),
        (
            FIELD_VELOCITY_NORTH,
            f32s(tect.v.iter().skip(1).step_by(2).copied()),
        ),
        (FIELD_DOWNSTREAM, FieldBuffer::F64(downstream_cells(st, n)?)),
        (
            FIELD_FOLD_AMPLITUDE,
            f32s(deformation.iter().map(|d| d.fold_amplitude_m)),
        ),
        (
            FIELD_FAULT_THROW,
            f32s(deformation.iter().map(|d| d.fault_throw_m)),
        ),
        (
            FIELD_DEFORMATION_EVENTS,
            f32s(deformation.iter().map(|d| f64::from(d.events))),
        ),
        (
            FIELD_LAND_COVER,
            FieldBuffer::U16(if cl.land_cover_class.len() == n {
                cl.land_cover_class.clone()
            } else {
                vec![0; n]
            }),
        ),
    ];
    if let Some(ext) = &ctx.params.extension {
        planes.push((ext.field_id, f32s(s.extension_values.iter().copied())));
    }
    let mut fields = BTreeMap::new();
    for (id, buffer) in planes {
        if buffer.len() != n {
            return Err(DeepTimeError::invalid_config(format!(
                "plane {} has {} values for {n} cells",
                id.0,
                buffer.len()
            )));
        }
        fields.insert(
            id,
            DenseFieldPlane {
                field_id: id,
                face_res: res,
                buffer,
            },
        );
    }

    // Strata from the chronological structural histories (cells in parallel, ordered merge).
    let table = ProtolithTable::new(&ctx.materials, ctx.protoliths.iter().map(|(k, v)| (*k, *v)))?;
    let strata = exec.par_map(n, 4, cancel, &|c| {
        let (sd, f, m) = thicknesses(car, c);
        let mut ext = BTreeMap::new();
        if let Some(e) = &ctx.params.extension {
            ext.insert(e.channel.field_name.clone(), s.extension_values[c]);
        }
        let col = ctx.surface_column.evaluate(&ColumnInput {
            sediment_thickness_m: sd,
            felsic_thickness_m: f,
            mafic_thickness_m: m,
            thermal_age_myr: carrier_age_s(car, c)? / deeptime_physics::mantle::MYR_S,
            mantle_delta_t_k: st.mantle.shell.delta_t_k[c],
            ice_thickness_m: s.ice_m[c],
            water_depth_m: s.water_depth_m[c].max(0.0),
            extension_channels: ext,
        })?;
        column_strata(ctx, st, c, &table, st.sim_time_s, &col)
    })?;

    // Anchored headers + payloads (landforms, wonders, mineral bodies).
    let mut anchored_headers = Vec::new();
    let mut anchored_payloads = BTreeMap::new();
    for rows in st.anchored.tables.values() {
        for r in rows {
            anchored_headers.push(r.header.clone());
            match &r.payload {
                AnchoredPayload::Json(v) => {
                    anchored_payloads.insert(r.header.stable_id, v.clone());
                }
                AnchoredPayload::Binary(_) => {
                    return Err(DeepTimeError::invalid_config(
                        "binary anchored payloads cannot be published in the read model",
                    ));
                }
            }
        }
    }
    let carrier_index: BTreeMap<StableId, usize> = car
        .stable_id
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    for d in &st.deposits {
        // Depth bounds follow the host column to the snapshot time.
        let mut d = d.clone();
        if let Some(&c) = carrier_index.get(&d.header.host_carrier_id)
            && car.strata[c]
                .units
                .iter()
                .any(|u| u.formation_id == d.deposit.lens.host_formation_id)
        {
            d.refresh_depth(&car.strata[c], st.sim_time_s)?;
        }
        let rec = d.to_anchored_record()?;
        anchored_headers.push(rec.header.clone());
        match rec.payload {
            AnchoredPayload::Json(v) => {
                anchored_payloads.insert(rec.header.stable_id, v);
            }
            AnchoredPayload::Binary(_) => {
                return Err(DeepTimeError::invalid_config(
                    "mineral body payload is not JSON",
                ));
            }
        }
    }
    anchored_headers.sort_by_key(|h| (h.kind_id, h.stable_id));

    // Province graph with mineral sites.
    let arable: Vec<f64> = (0..n)
        .map(|c| {
            if s.ocean[c] || s.elevation_m[c] > 2_500.0 {
                return Ok(0.0);
            }
            let k = koppen_from_code(cl.koppen[c])?;
            Ok(if matches!(k.group(), 'A' | 'C' | 'D') {
                1.0
            } else {
                0.0
            })
        })
        .collect::<DeepTimeResult<_>>()?;
    let mut sites = Vec::new();
    for d in st
        .deposits
        .iter()
        .filter(|d| d.header.death_time_s.is_none())
    {
        sites.push((
            ctx.mesh.locate(d.header.pos_unit)? as usize,
            d.header.stable_id,
        ));
    }
    let provinces_graph: ProvinceGraph = build_province_graph(
        &ctx.mesh,
        &s.elevation_m,
        &st.hydro.discharge_m3_s,
        &arable,
        &sites,
    )?;
    let mut evidence = BTreeMap::new();
    for node in &provinces_graph.nodes {
        let c = ctx.mesh.locate(node.centroid_unit)? as usize;
        evidence.insert(node.stable_id, provinces[c].0);
    }
    let province_classes = classify_graph(&provinces_graph, &evidence)?;

    let mut events = st.events.clone();
    events.sort_by(|a, b| {
        a.epoch
            .cmp(&b.epoch)
            .then(a.sim_time_s.total_cmp(&b.sim_time_s))
            .then(a.stable_id.cmp(&b.stable_id))
    });
    let model = ReadModel {
        run_id: ctx.run_id,
        era: st.era.clone(),
        epoch: st.epoch,
        sim_time_s: st.sim_time_s,
        face_res: res,
        spec: ctx.spec.clone(),
        body_params: body.clone(),
        field_catalog: ctx.fields.clone(),
        material_catalog: ctx.materials.clone(),
        fields,
        strata,
        interior: s.interior.clone(),
        anchored_headers,
        anchored_payloads,
        events,
        provinces: provinces_graph,
    };
    let wonders = WonderRegistry::from_read_model(&model)?;
    let land: Vec<f64> = s.ocean.iter().map(|&o| if o { 0.0 } else { 1.0 }).collect();
    let orientation = optimize_orientation(&ctx.mesh, &land, &wonders, 1024, 16)?;
    Ok((
        model,
        ExportExtras {
            orientation,
            wonders,
            province_classes,
        },
    ))
}

fn plane(rm: &ReadModel, id: FieldId) -> DeepTimeResult<&[f32]> {
    match rm.fields.get(&id).map(|p| &p.buffer) {
        Some(FieldBuffer::F32(v)) => Ok(v),
        Some(_) => Err(DeepTimeError::corrupt_archive(format!(
            "field {} is not F32",
            id.0
        ))),
        None => Err(DeepTimeError::unknown_field(&format!("FieldId({})", id.0))),
    }
}

/// Live baseline sampled from the finished `ReadModel` by nearest kernel cell for every live
/// cell centre (works for any base resolution, including bases coarser than the live grid).
/// Retrograde spin (obliquity > 90 deg) maps to its seasonal equivalent `pi - obliquity`.
pub fn live_baseline(
    ctx: &EngineContext,
    rm: &ReadModel,
    planet_id: PlanetId,
    grid: LiveGridSpec,
) -> DeepTimeResult<LiveBaseline> {
    let elev = plane(rm, FIELD_ELEVATION)?;
    let temp = plane(rm, FIELD_MEAN_TEMP)?;
    let precip = plane(rm, FIELD_PRECIP)?;
    let we = plane(rm, FIELD_WIND_EAST)?;
    let wn = plane(rm, FIELD_WIND_NORTH)?;
    let ocean = plane(rm, FIELD_OCEAN)?;
    let m = grid.cell_count();
    let mut b = LiveBaseline {
        grid,
        planet_id,
        planet_radius_m: rm.body_params.radius_m,
        obliquity_rad: if rm.body_params.obliquity_rad > std::f64::consts::FRAC_PI_2 {
            std::f64::consts::PI - rm.body_params.obliquity_rad
        } else {
            rm.body_params.obliquity_rad
        },
        orbital_period_days: rm.body_params.orbital_period_s / 86_400.0,
        elevation_m: Vec::with_capacity(m),
        mean_temp_k: Vec::with_capacity(m),
        precip_m_s: Vec::with_capacity(m),
        wind_east_m_s: Vec::with_capacity(m),
        wind_north_m_s: Vec::with_capacity(m),
        land_frac: Vec::with_capacity(m),
        wind_source: WindSource::ReadModelFields,
    };
    for idx in 0..m {
        let (f, i, j) = grid.index_to_fij(idx);
        let c = ctx.mesh.locate(grid.center_dir(f, i, j))? as usize;
        b.elevation_m.push(elev[c]);
        b.mean_temp_k.push(temp[c]);
        b.precip_m_s.push(precip[c]);
        b.wind_east_m_s.push(we[c]);
        b.wind_north_m_s.push(wn[c]);
        b.land_frac.push(1.0 - ocean[c]);
    }
    b.validate()?;
    Ok(b)
}
