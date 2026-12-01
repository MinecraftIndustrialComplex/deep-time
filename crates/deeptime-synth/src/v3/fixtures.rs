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
