// SPDX-License-Identifier: MPL-2.0
//! Walking-skeleton fixture planets (Gate #8 and Tier 1 consumer tests).
//!
//! Pure deterministic builders: no simulation, no randomness, no platform `libm` (only
//! [`super::math`]), so each fixture has the same `PlanetId` on every platform. All fixtures use
//! `face_res = 16` and the `deeptime-live` / `deeptime-core` cell order
//! `index = (face * N + j) * N + i`.

use super::math::{dot3, sin, splitmix64, unit3};
use super::projection::face_point;
use deeptime_model::{AdvectionRule, DiffSemantics, SplitMergeRule};
use deeptime_model::{
    AnchoredHeader, AnchoredKindId, CausalEvent, ContentHash, DeepTimeError, DeepTimeResult,
    DenseFieldPlane, ExtensionChannelSpec, FieldBuffer, FieldCatalog, FieldDType, FieldDesc,
    FieldId, FrameClass, InteriorProfile, MaterialCatalog, MaterialDef, MaterialId,
    MaterialLawCoupling, PlanetBodyParams, PlanetSpec, ProvinceGraph, ReadModel, RunId, SimEra,
    StableId, StrataStack, StrataUnit,
};
use std::collections::BTreeMap;

use super::evaluator::{
    ANCHORED_KIND_DIP_DOMAIN, ANCHORED_KIND_INTRUSIVE_CONTACT, ANCHORED_KIND_ORE_DEPOSIT,
};

/// Face resolution of every fixture planet.
pub const FIXTURE_FACE_RES: u32 = 16;
/// One million years in seconds.
pub const MYR_S: f64 = 3.155_76e13;
/// Planet-frame direction of the two-age ore site (the `+Z` face centre).
pub const TWO_AGE_ORE_DIR: [f64; 3] = [0.0, 0.0, 1.0];
/// Planet-frame direction of the fantasy specimen's aether-crystal deposit.
pub const FANTASY_DEPOSIT_DIR: [f64; 3] = [0.0, 0.0, 1.0];
/// Field name of the fantasy extension channel.
pub const AETHER_FIELD: &str = "fantasy.aether_flux";

const FIELD_ELEVATION: FieldId = FieldId(30);
const FIELD_ROCK: FieldId = FieldId(32);
const FIELD_TEMP: FieldId = FieldId(40);
const FIELD_AETHER: FieldId = FieldId(10_100);

#[inline]
fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Unit centre direction of every cell.
fn cell_centers(n: u32) -> Vec<[f64; 3]> {
    let nf = n as f64;
    let mut out = Vec::with_capacity(6 * (n * n) as usize);
    for face in 0..6 {
        for j in 0..n {
            for i in 0..n {
                let xi = -1.0 + (i as f64 + 0.5) * 2.0 / nf;
                let eta = -1.0 + (j as f64 + 0.5) * 2.0 / nf;
                out.push(unit3(face_point(face, xi, eta)));
            }
        }
    }
    out
}

/// Smooth continental cap around `center` (1 inside `r_inner` rad-chord, 0 beyond `r_outer`).
fn cap(d: [f64; 3], center: [f64; 3], cos_outer: f64, cos_inner: f64) -> f64 {
    smoothstep(cos_outer, cos_inner, dot3(d, unit3(center)))
}

/// Earth-like two-continent relief (m): oceans near -4.2 km, plateaus up to ~3.4 km.
fn earthlike_relief(d: [f64; 3]) -> f64 {
    let a = cap(d, [0.15, 0.25, 1.0], 0.55, 0.85);
    let b = cap(d, [-1.0, -0.2, -0.4], 0.70, 0.90);
    let ridge = cap(d, [0.35, 0.45, 1.0], 0.97, 0.995);
    -4_200.0 + 4_900.0 * a.max(b) + 2_700.0 * ridge * a
}

fn formation(tag: &str, k: u64) -> StableId {
    StableId::derive_u64(tag, 0, 0, k)
}

fn unit(
    formation_id: StableId,
    material_id: MaterialId,
    deposited: f32,
    remaining: f32,
    birth_time_s: f64,
) -> StrataUnit {
    StrataUnit {
        formation_id,
        material_id,
        deposited_thickness_m: deposited,
        remaining_thickness_m: remaining,
        birth_time_s,
        attained_pt: None,
        thermal_maturity: 0.0,
    }
}

fn stack(units: Vec<StrataUnit>) -> StrataStack {
    let truncation_index = units.len();
    StrataStack {
        units,
        truncation_index,
    }
}

fn f32_plane(id: FieldId, values: Vec<f32>) -> DenseFieldPlane {
    DenseFieldPlane {
        field_id: id,
        face_res: FIXTURE_FACE_RES,
        buffer: FieldBuffer::F32(values),
    }
}

fn tangent_east(pos: [f64; 3]) -> [f64; 3] {
    // East of the +Y pole: (0, 1, 0) x pos.
    unit3([pos[2], 0.0, -pos[0]])
}

#[allow(clippy::too_many_arguments)]
fn header(
    tag: &str,
    k: u64,
    kind: AnchoredKindId,
    pos: [f64; 3],
    footprint_m: f64,
    birth_time_s: f64,
    death_time_s: Option<f64>,
) -> AnchoredHeader {
    let pos = unit3(pos);
    AnchoredHeader {
        stable_id: formation(tag, k),
        kind_id: kind,
        pos_unit: pos,
        tangent_east: tangent_east(pos),
        birth_time_s,
        death_time_s,
        footprint_radius_m: footprint_m,
        host_carrier_id: formation("fixture:carrier", k),
        era: SimEra::DeepTime,
    }
}

/// Common earth-like column fill: elevation, rock, temperature, strata, interior.
struct EarthColumns {
    elevation: Vec<f32>,
    rock: Vec<u16>,
    temp: Vec<f32>,
    strata: Vec<StrataStack>,
    interior: Vec<InteriorProfile>,
}

fn earth_columns(
    mc: &MaterialCatalog,
    erosion_m: f32,
    sim_time_s: f64,
) -> DeepTimeResult<EarthColumns> {
    let gneiss = mc.resolve("gneiss")?;
    let sandstone = mc.resolve("sandstone")?;
    let shale = mc.resolve("shale")?;
    let limestone = mc.resolve("limestone")?;
    let basalt = mc.resolve("basalt")?;
    let mud = mc.resolve("mud")?;
    let t0 = sim_time_s - 400.0 * MYR_S;
    let mut c = EarthColumns {
        elevation: Vec::new(),
        rock: Vec::new(),
        temp: Vec::new(),
        strata: Vec::new(),
        interior: Vec::new(),
    };
    for d in cell_centers(FIXTURE_FACE_RES) {
        let mut elev = earthlike_relief(d);
        let land = elev >= 0.0;
        if land {
            elev -= erosion_m as f64 * (elev / 3_400.0).clamp(0.0, 1.0);
        }
        let st = if land {
            stack(vec![
                unit(formation("fixture:fm", 1), gneiss, 8_000.0, 8_000.0, t0),
                unit(
                    formation("fixture:fm", 2),
                    sandstone,
                    600.0,
                    600.0,
                    t0 + 50.0 * MYR_S,
                ),
                unit(
                    formation("fixture:fm", 3),
                    shale,
                    400.0,
                    400.0,
                    t0 + 120.0 * MYR_S,
                ),
                unit(
                    formation("fixture:fm", 4),
                    limestone,
                    300.0,
                    (300.0 - erosion_m).max(0.0),
                    t0 + 200.0 * MYR_S,
                ),
            ])
        } else {
            stack(vec![
                unit(formation("fixture:fm", 10), basalt, 6_000.0, 6_000.0, t0),
                unit(
                    formation("fixture:fm", 11),
                    mud,
                    200.0,
                    200.0,
                    t0 + 300.0 * MYR_S,
                ),
            ])
        };
        let top = st.top_material().ok_or_else(|| {
            DeepTimeError::invalid_config("fixture column without a surviving stratum")
        })?;
        c.rock.push(top.0);
        c.strata.push(st);
        c.elevation.push(elev as f32);
        c.temp
            .push((300.0 - 55.0 * d[1] * d[1] - 0.0065 * elev.max(0.0)) as f32);
        c.interior.push(if land {
            InteriorProfile::earth_continental_default()
        } else {
            InteriorProfile::earth_oceanic_default()
        });
    }
    Ok(c)
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    run_tag: &[u8],
    epoch: u64,
    sim_time_s: f64,
    spec: PlanetSpec,
    field_catalog: FieldCatalog,
    material_catalog: MaterialCatalog,
    mut fields: BTreeMap<FieldId, DenseFieldPlane>,
    cols: EarthColumns,
    anchored: Vec<(AnchoredHeader, serde_json::Value)>,
    events: Vec<CausalEvent>,
) -> DeepTimeResult<ReadModel> {
    spec.validate()?;
    fields.insert(FIELD_ELEVATION, f32_plane(FIELD_ELEVATION, cols.elevation));
    fields.insert(
        FIELD_ROCK,
        DenseFieldPlane {
            field_id: FIELD_ROCK,
            face_res: FIXTURE_FACE_RES,
            buffer: FieldBuffer::U16(cols.rock),
        },
    );
    fields.insert(FIELD_TEMP, f32_plane(FIELD_TEMP, cols.temp));
    let mut body_params = PlanetBodyParams::earth_present(&spec);
    body_params.sim_time_s = sim_time_s;
    let mut anchored_headers = Vec::new();
    let mut anchored_payloads = BTreeMap::new();
    for (h, p) in anchored {
        anchored_payloads.insert(h.stable_id, p);
        anchored_headers.push(h);
    }
    Ok(ReadModel {
        run_id: RunId(ContentHash::of_bytes(run_tag)),
        era: SimEra::DeepTime,
        epoch,
        sim_time_s,
        face_res: FIXTURE_FACE_RES,
        spec,
        body_params,
        field_catalog,
        material_catalog,
        fields,
        strata: cols.strata,
        interior: cols.interior,
        anchored_headers,
        anchored_payloads,
        events,
        provinces: ProvinceGraph::default(),
    })
}

/// Two-age specimen (`epoch` 1 or 2). Epoch 2 is 50 Myr later: land relief and the limestone
/// cap are eroded, the intrusive contact has moved, and the epoch-1 ore site is tombstoned
/// (its record survives with a `death_time_s`). Continental and oceanic columns carry distinct
/// `InteriorProfile`s, and a dip domain tilts the strata near the ore site.
pub fn two_age_specimen(epoch: u64) -> DeepTimeResult<ReadModel> {
    if epoch != 1 && epoch != 2 {
        return Err(DeepTimeError::invalid_config(format!(
            "two_age_specimen supports epochs 1 and 2, got {epoch}"
        )));
    }
    let t1 = 4_000.0 * MYR_S;
    let sim_time_s = t1 + (epoch - 1) as f64 * 50.0 * MYR_S;
    let mc = MaterialCatalog::earthlike_default()?;
    let erosion = if epoch == 1 { 0.0 } else { 180.0 };
    let cols = earth_columns(&mc, erosion, sim_time_s)?;
    let ore_death = if epoch == 2 {
        Some(t1 + 20.0 * MYR_S)
    } else {
        None
    };
    // The contact migrates ~0.02 rad east between the epochs.
    let contact_pos = if epoch == 1 {
        [0.06, 0.02, 1.0]
    } else {
        [0.08, 0.02, 1.0]
    };
    let anchored = vec![
        (
            header(
                "fixture:ore",
                1,
                ANCHORED_KIND_ORE_DEPOSIT,
                TWO_AGE_ORE_DIR,
                30_000.0,
                t1 - 30.0 * MYR_S,
                ore_death,
            ),
            serde_json::json!({
                "grade": 0.85,
                "top_depth_m": 0.0,
                "bottom_depth_m": 2_500.0,
                "material": "deeptime:skarn",
            }),
        ),
        (
            header(
                "fixture:dip",
                2,
                ANCHORED_KIND_DIP_DOMAIN,
                [0.0, 0.05, 1.0],
                400_000.0,
                t1 - 300.0 * MYR_S,
                None,
            ),
            serde_json::json!({ "dip_deg": 25.0, "azimuth_deg": 90.0 }),
        ),
        (
            header(
                "fixture:contact",
                3,
                ANCHORED_KIND_INTRUSIVE_CONTACT,
                contact_pos,
                60_000.0,
                t1 - 100.0 * MYR_S,
                None,
            ),
            serde_json::json!({ "material": "deeptime:granite", "top_depth_m": 150.0 }),
        ),
    ];
    let ore_id = anchored[0].0.stable_id;
    let mut events = vec![CausalEvent {
        stable_id: formation("fixture:event", 1),
        kind: "mineral.skarn".to_string(),
        era: SimEra::DeepTime,
        epoch: 1,
        sim_time_s: t1 - 30.0 * MYR_S,
        pos_unit: Some(TWO_AGE_ORE_DIR),
        causes: vec![anchored[2].0.stable_id],
        payload: serde_json::json!({ "grade": 0.85 }),
    }];
    if epoch == 2 {
        events.push(CausalEvent {
            stable_id: formation("fixture:event", 2),
            kind: "mineral.ore_eroded".to_string(),
            era: SimEra::DeepTime,
            epoch: 2,
            sim_time_s: t1 + 20.0 * MYR_S,
            pos_unit: Some(TWO_AGE_ORE_DIR),
            causes: vec![ore_id],
            payload: serde_json::json!({ "eroded_m": erosion }),
        });
    }
    assemble(
        b"deeptime:fixture:two-age-specimen",
        epoch,
        sim_time_s,
        PlanetSpec::earthlike(),
        FieldCatalog::core_default(),
        mc,
        BTreeMap::new(),
        cols,
        anchored,
        events,
    )
}

/// Fantasy specimen exercising `ExtensionChannelSpec` + `MaterialLawCoupling`: an "aether flux"
/// channel field registered in the `FieldCatalog`, coupled through the material catalog, plus a
/// catalog-defined fantasy material deposited by an anchored ore record.
pub fn fantasy_channel_specimen() -> DeepTimeResult<ReadModel> {
    let channel = ExtensionChannelSpec {
        field_name: AETHER_FIELD.to_string(),
        wavelength_m: 2.0e6,
        amplitude: 1.0,
        density_offset_kg_m3: -150.0,
        heat_flux_w_m2: 0.04,
        erodibility_mult: 1.3,
        albedo_offset: 0.05,
    };
    let mut spec = PlanetSpec::earthlike();
    spec.preset_name = "earthlike_aether".to_string();
    spec.extension_channels.push(channel.clone());

    let base = MaterialCatalog::earthlike_default()?;
    let mut materials = base.materials.clone();
    materials.push(MaterialDef {
        key: "deeptime:aether_crystal".to_string(),
        family: "fantasy".to_string(),
        density_kg_m3: 2_100.0,
        erodibility: 0.2,
        diffusivity: 0.1,
        competence: 1.5,
        weathers_to: None,
        metamorphic_path: Vec::new(),
        tags: vec!["fantasy".to_string()],
    });
    let mc = MaterialCatalog::from_validated(
        "earthlike_aether".to_string(),
        materials,
        vec![MaterialLawCoupling {
            channel_field: AETHER_FIELD.to_string(),
            density_offset_kg_m3: channel.density_offset_kg_m3,
            heat_flux_w_m2: channel.heat_flux_w_m2,
            erodibility_mult: channel.erodibility_mult,
            albedo_offset: channel.albedo_offset,
            critical_slope_offset: 0.0,
            weathering_mult: 1.0,
        }],
    )?;
    let mut fc = FieldCatalog::core_default();
    fc.register(FieldDesc {
        id: FIELD_AETHER,
        name: AETHER_FIELD.to_string(),
        dtype: FieldDType::F32,
        si_unit: "1".to_string(),
        frame: FrameClass::GeoField,
        advection: AdvectionRule::None,
        split_merge: SplitMergeRule::NotApplicable,
        diff: DiffSemantics::ContinuousSubtract,
        owner_stage: "fantasy".to_string(),
    })?;
    let k = spec.radius_m / channel.wavelength_m;
    let axis = unit3([0.3, 0.8, 0.5]);
    let aether: Vec<f32> = cell_centers(FIXTURE_FACE_RES)
        .into_iter()
        .map(|d| (channel.amplitude * 0.5 * (1.0 + sin(k * dot3(d, axis)))) as f32)
        .collect();
    let mut fields = BTreeMap::new();
    fields.insert(FIELD_AETHER, f32_plane(FIELD_AETHER, aether));
    let sim_time_s = 4_000.0 * MYR_S;
    let cols = earth_columns(&mc, 0.0, sim_time_s)?;
    let anchored = vec![(
        header(
            "fixture:aether",
            1,
            ANCHORED_KIND_ORE_DEPOSIT,
            FANTASY_DEPOSIT_DIR,
            40_000.0,
            sim_time_s - 10.0 * MYR_S,
            None,
        ),
        serde_json::json!({
            "grade": 0.6,
            "top_depth_m": 0.0,
            "bottom_depth_m": 1_200.0,
            "material": "deeptime:aether_crystal",
        }),
    )];
    assemble(
        b"deeptime:fixture:fantasy-channel-specimen",
        1,
        sim_time_s,
        spec,
        fc,
        mc,
        fields,
        cols,
        anchored,
        Vec::new(),
    )
}

/// Non-silicate ice world (`PlanetSpec::ice_world_non_silicate`): a water-ice shell over a
/// hydrated-silicate interior, a frozen (below 273 K) sea fill, and an ice-specific catalog.
pub fn non_silicate_ice_specimen() -> DeepTimeResult<ReadModel> {
    let spec = PlanetSpec::ice_world_non_silicate();
    let def = |key: &str, family: &str, rho: f32| MaterialDef {
        key: key.to_string(),
        family: family.to_string(),
        density_kg_m3: rho,
        erodibility: 0.3,
        diffusivity: 0.2,
        competence: 1.0,
        weathers_to: None,
        metamorphic_path: Vec::new(),
        tags: Vec::new(),
    };
    let mc = MaterialCatalog::from_validated(
        "europa_ice".to_string(),
        vec![
            def("deeptime:water_ice", "ice", 917.0),
            def("deeptime:brine_ice", "ice", 1_050.0),
            def("deeptime:tholin_regolith", "unconsolidated", 1_400.0),
            def("deeptime:hydrated_silicate", "silicate", 2_900.0),
        ],
        Vec::new(),
    )?;
    let water_ice = mc.resolve("water_ice")?;
    let brine_ice = mc.resolve("brine_ice")?;
    let regolith = mc.resolve("tholin_regolith")?;
    let silicate = mc.resolve("hydrated_silicate")?;
    let r = spec.radius_m;
    let interior = InteriorProfile {
        moho_depth_m: 25_000.0,
        lab_depth_m: 120_000.0,
        cmb_depth_m: (r * (1.0 - spec.core_radius_frac)) as f32,
        icb_depth_m: (r * (1.0 - spec.inner_core_radius_frac)) as f32,
        surface_heat_flow_w_m2: 0.02,
        surface_gravity_m_s2: spec.gravity_m_s2 as f32,
        surface_temp_k: 102.0,
        mantle_temp_k: 270.0,
    };
    let sim_time_s = 4_000.0 * MYR_S;
    let t0 = sim_time_s - 1_000.0 * MYR_S;
    let mut cols = EarthColumns {
        elevation: Vec::new(),
        rock: Vec::new(),
        temp: Vec::new(),
        strata: Vec::new(),
        interior: Vec::new(),
    };
    let seed = splitmix64(0x1CE);
    for (k, d) in cell_centers(FIXTURE_FACE_RES).into_iter().enumerate() {
        // Chaos-terrain relief: +-400 m ridges and frozen basins.
        let h = (splitmix64(seed ^ k as u64) >> 11) as f64 / (1u64 << 53) as f64;
        let elev = -300.0 + 700.0 * h * smoothstep(-1.0, 1.0, d[0] + 0.3 * d[2]);
        let st = stack(vec![
            unit(formation("fixture:ice", 1), silicate, 5_000.0, 5_000.0, t0),
            unit(
                formation("fixture:ice", 2),
                water_ice,
                18_000.0,
                18_000.0,
                t0,
            ),
            unit(
                formation("fixture:ice", 3),
                brine_ice,
                1_500.0,
                1_500.0,
                t0 + 500.0 * MYR_S,
            ),
            unit(
                formation("fixture:ice", 4),
                regolith,
                40.0,
                30.0,
                t0 + 900.0 * MYR_S,
            ),
        ]);
        cols.rock.push(regolith.0);
        cols.strata.push(st);
        cols.elevation.push(elev as f32);
        cols.temp.push((110.0 - 25.0 * d[1] * d[1]) as f32);
        cols.interior.push(interior);
    }
    assemble(
        b"deeptime:fixture:non-silicate-ice-specimen",
        1,
        sim_time_s,
        spec,
        FieldCatalog::core_default(),
        mc,
        BTreeMap::new(),
        cols,
        Vec::new(),
        Vec::new(),
    )
}

/// Planet-frame directions of the process specimen's mineral bodies and landforms (all on the
/// `+Z` continent).
pub const PROCESS_PORPHYRY_DIR: [f64; 3] = [0.10, 0.20, 1.0];
pub const PROCESS_BIF_DIR: [f64; 3] = [0.20, 0.30, 1.0];
pub const PROCESS_GOLD_DIR: [f64; 3] = [0.13, 0.33, 1.0];
pub const PROCESS_COAL_DIR: [f64; 3] = [0.22, 0.18, 1.0];
pub const PROCESS_VOLCANO_DIR: [f64; 3] = [0.30, 0.15, 1.0];
pub const PROCESS_CRATER_DIR: [f64; 3] = [0.05, 0.32, 1.0];
pub const PROCESS_KARST_DIR: [f64; 3] = [0.25, 0.25, 1.0];
pub const PROCESS_CANYON_DIR: [f64; 3] = [0.16, 0.38, 1.0];
pub const PROCESS_SALT_FLAT_DIR: [f64; 3] = [-1.0, -0.15, -0.4];
/// Lake cell centre direction search anchor (the lake fills the cells nearest to it).
pub const PROCESS_LAKE_DIR: [f64; 3] = [0.02, 0.12, 1.0];

/// Two-age epoch 1 with the coupled engine's process planes (discharge, ice, lakes,
/// evaporites, plate boundaries, precipitation, runoff, Koppen) plus engine-form mineral
/// bodies (`0x0005_0001`) and landform records, so every process-conditioned synthesis term
/// runs on a deterministic, fast fixture.
pub fn process_specimen() -> DeepTimeResult<ReadModel> {
    let mut m = two_age_specimen(1)?;
    m.run_id = RunId(ContentHash::of_bytes(b"deeptime:fixture:process-specimen"));
    let n = FIXTURE_FACE_RES as usize;
    let cells = 6 * n * n;
    let centers = cell_centers(FIXTURE_FACE_RES);
    let elev: Vec<f64> = match &m.fields[&FIELD_ELEVATION].buffer {
        FieldBuffer::F32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        _ => unreachable!("fixture elevation is F32"),
    };
    let temp: Vec<f64> = match &m.fields[&FIELD_TEMP].buffer {
        FieldBuffer::F32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        _ => unreachable!("fixture temperature is F32"),
    };
    let register = |fc: &mut FieldCatalog, id: u32, name: &str, dtype: FieldDType| {
        if fc.get_by_name(name).is_ok() {
            return Ok(());
        }
        fc.register(FieldDesc {
            id: FieldId(id),
            name: name.to_string(),
            dtype,
            si_unit: "1".to_string(),
            frame: FrameClass::Derived,
            advection: AdvectionRule::None,
            split_merge: SplitMergeRule::NotApplicable,
            diff: DiffSemantics::ContinuousSubtract,
            owner_stage: "fixture".to_string(),
        })
        .map(|_| ())
    };
    register(
        &mut m.field_catalog,
        105,
        "tectonics.boundary_class",
        FieldDType::U16,
    )?;
    register(
        &mut m.field_catalog,
        107,
        "hydrology.evaporite_m",
        FieldDType::F32,
    )?;
    let id_of = |m: &ReadModel, name: &str| m.field_catalog.get_by_name(name).map(|d| d.id);
    let lake_anchor = unit3(PROCESS_LAKE_DIR);
    let lake_cell = (0..cells)
        .max_by(|&a, &b| dot3(centers[a], lake_anchor).total_cmp(&dot3(centers[b], lake_anchor)))
        .expect("cells");
    let ridge = unit3([0.35, 0.45, 1.0]);
    let rift = unit3([-1.0, -0.2, -0.4]);
    let wet = unit3([0.1, -0.2, 1.0]);
    let mut discharge = vec![0f32; cells];
    let mut ice = vec![0f32; cells];
    let mut lake = vec![0f32; cells];
    let mut evaporite = vec![0f32; cells];
    let mut boundary = vec![0u16; cells];
    let mut precip = vec![0f32; cells];
    let mut runoff = vec![0f32; cells];
    let mut koppen = vec![30u16; cells];
    for c in 0..cells {
        let d = centers[c];
        let land = elev[c] >= 0.0;
        let p = 1.0e-8 + 7.0e-8 * smoothstep(0.6, 0.95, dot3(d, wet));
        precip[c] = p as f32;
        runoff[c] = (0.35 * p) as f32;
        if dot3(d, ridge) > 0.97 {
            boundary[c] = 4;
        } else if dot3(d, rift) > 0.93 && dot3(d, rift) < 0.97 {
            boundary[c] = 5;
        }
        if !land {
            continue;
        }
        discharge[c] = (400.0 + 9_000.0 * smoothstep(0.75, 0.98, dot3(d, wet))) as f32;
        if d[1].abs() > 0.8 || elev[c] > 2_500.0 {
            ice[c] = if d[1].abs() > 0.8 { 900.0 } else { 300.0 };
        }
        if c == lake_cell {
            lake[c] = 45.0;
        }
        if dot3(d, unit3(PROCESS_SALT_FLAT_DIR)) > 0.985 {
            evaporite[c] = 6.0;
        }
        let t = temp[c];
        let annual = f64::from(precip[c]) * 3.155_76e10;
        koppen[c] = if t < 262.0 {
            29
        } else if t < 271.0 {
            28
        } else if annual < 250.0 {
            if t > 291.0 { 3 } else { 4 }
        } else if t < 279.0 {
            26
        } else if t < 289.0 {
            14
        } else if annual > 1_500.0 {
            0
        } else {
            2
        };
    }
    let f32p = |id: FieldId, v: Vec<f32>| DenseFieldPlane {
        field_id: id,
        face_res: FIXTURE_FACE_RES,
        buffer: FieldBuffer::F32(v),
    };
    let u16p = |id: FieldId, v: Vec<u16>| DenseFieldPlane {
        field_id: id,
        face_res: FIXTURE_FACE_RES,
        buffer: FieldBuffer::U16(v),
    };
    for (name, plane) in [
        ("hydrology.discharge_m3_s", 0usize),
        ("hydrology.ice_thickness_m", 1),
        ("hydrology.lake_depth_m", 2),
        ("hydrology.evaporite_m", 3),
        ("climate.precip_m_s", 4),
        ("climate.runoff_m_s", 5),
    ] {
        let id = id_of(&m, name)?;
        let values = match plane {
            0 => discharge.clone(),
            1 => ice.clone(),
            2 => lake.clone(),
            3 => evaporite.clone(),
            4 => precip.clone(),
            _ => runoff.clone(),
        };
        m.fields.insert(id, f32p(id, values));
    }
    for (name, values) in [
        ("tectonics.boundary_class", boundary),
        ("climate.koppen_class", koppen),
    ] {
        let id = id_of(&m, name)?;
        m.fields.insert(id, u16p(id, values));
    }

    let t = m.sim_time_s;
    let birth = t - 5.0 * MYR_S;
    let shale = formation("fixture:fm", 3);
    let gneiss = formation("fixture:fm", 1);
    let sandstone = formation("fixture:fm", 2);
    let event = formation("fixture:event", 77);
    let body = AnchoredKindId(0x0005_0001);
    let records = vec![
        (
            header(
                "fixture:body",
                1,
                body,
                PROCESS_PORPHYRY_DIR,
                2_500.0,
                birth,
                None,
            ),
            serde_json::json!({
                "kind": "porphyry_cu_au", "host_formation_id": shale.0, "offset_m": 60.0,
                "thickness_m": 40.0, "original_tonnage_kg": 2.0e10,
                "irreversible_eroded_kg": 2.0e9,
                "provenance": {"source_event": event.0, "energy_driver": 2u64,
                    "pathway_structure": 3u64, "trap_formation": shale.0,
                    "preservation_note": "fixture"},
                "parent_deposit_id": null,
            }),
        ),
        (
            header(
                "fixture:body",
                2,
                body,
                PROCESS_BIF_DIR,
                3_000.0,
                birth,
                None,
            ),
            serde_json::json!({
                "deposit_kind": "bif", "top_depth_m": 30.0, "bottom_depth_m": 110.0,
                "grade": 0.8, "products": ["c:iron"],
                "body": {"shape": "lens", "rx_m": 4_000.0, "ry_m": 2_000.0, "yaw_deg": 30.0},
            }),
        ),
        (
            header(
                "fixture:body",
                3,
                body,
                PROCESS_GOLD_DIR,
                1_500.0,
                birth,
                None,
            ),
            serde_json::json!({
                "kind": "orogenic_au", "host_formation_id": gneiss.0, "offset_m": 7_000.0,
                "thickness_m": 8.0, "original_tonnage_kg": 5.0e8,
                "irreversible_eroded_kg": 0.0,
            }),
        ),
        (
            header(
                "fixture:body",
                4,
                body,
                PROCESS_COAL_DIR,
                2_000.0,
                birth,
                None,
            ),
            serde_json::json!({
                "kind": "coal", "host_formation_id": sandstone.0, "offset_m": 100.0,
                "thickness_m": 12.0, "original_tonnage_kg": 3.0e10,
                "irreversible_eroded_kg": 0.0,
            }),
        ),
        (
            header(
                "fixture:landform",
                1,
                AnchoredKindId(0x0002_0001),
                PROCESS_VOLCANO_DIR,
                20_000.0,
                birth,
                None,
            ),
            serde_json::json!({
                "kind": "stratovolcano", "height_above_basement_m": 2_400.0,
                "base_radius_m": 20_000.0, "profile_exponent": 1.6,
                "caldera_diameter_m": 3_000.0,
                "gully": {"eroded_fraction": 0.1, "basin_count": 12.0, "amplitude_m": 120.0},
            }),
        ),
        (
            header(
                "fixture:landform",
                2,
                AnchoredKindId(0x0002_0002),
                PROCESS_CRATER_DIR,
                18_000.0,
                birth,
                None,
            ),
            serde_json::json!({
                "final_diameter_m": 12_000.0, "final_depth_m": 900.0, "rim_height_m": 300.0,
                "central_peak_diameter_m": 2_000.0, "relief_fraction": 1.0,
            }),
        ),
        (
            header(
                "fixture:landform",
                3,
                AnchoredKindId(0x0002_0003),
                PROCESS_KARST_DIR,
                9_000.0,
                birth,
                None,
            ),
            serde_json::json!({ "tower_relief_m": 150.0, "tower_width_m": 300.0 }),
        ),
        (
            header(
                "fixture:landform",
                4,
                AnchoredKindId(0x0003_0001),
                PROCESS_CANYON_DIR,
                15_000.0,
                birth,
                None,
            ),
            serde_json::json!({ "incision_m": 600.0, "discharge_m3_s": 900.0 }),
        ),
        (
            header(
                "fixture:landform",
                5,
                AnchoredKindId(0x0003_0004),
                PROCESS_SALT_FLAT_DIR,
                40_000.0,
                birth,
                None,
            ),
            serde_json::json!({ "evaporite_m": 8.0 }),
        ),
    ];
    for (h, p) in records {
        m.anchored_payloads.insert(h.stable_id, p);
        m.anchored_headers.push(h);
    }
    Ok(m)
}
