// SPDX-License-Identifier: MPL-2.0
use crate::{deposits::*, orientation::*, petroleum::*, views::*};
use deeptime_kernel::mesh::{CubedSphere, dot3};
use deeptime_model::*;
use std::collections::{BTreeMap, BTreeSet};

const MYR: f64 = 31_557_600.0e6;

fn header(id: u64, birth_time_s: f64) -> AnchoredHeader {
    AnchoredHeader {
        stable_id: StableId(id),
        kind_id: MINERAL_BODY_KIND,
        pos_unit: [1.0, 0.0, 0.0],
        tangent_east: [0.0, 0.0, -1.0],
        birth_time_s,
        death_time_s: None,
        footprint_radius_m: 10.0,
        host_carrier_id: StableId(91),
        era: SimEra::DeepTime,
    }
}

fn unit(id: u64, m: f32) -> StrataUnit {
    StrataUnit {
        formation_id: StableId(id),
        material_id: MaterialId(1),
        deposited_thickness_m: m,
        remaining_thickness_m: m,
        birth_time_s: 0.0,
        attained_pt: None,
        thermal_maturity: 0.0,
    }
}
fn provenance() -> MineralProvenance {
    MineralProvenance {
        source_event: StableId(10),
        energy_driver: StableId(11),
        pathway_structure: StableId(12),
        trap_formation: StableId(13),
        preservation_note: "sulfides hosted in stock".into(),
    }
}

#[test]
fn erosion_reburial_and_archived_parent_conserve_transferred_mass() {
    let mut stack = StrataStack {
        units: vec![unit(17, 100.0), unit(18, 50.0)],
        truncation_index: 2,
    };
    let lens = Lens {
        host_formation_id: StableId(17),
        offset_m: 20.0,
        thickness_m: 40.0,
    };
    let mut parent = MineralBody::form(
        header(20, 0.0),
        DepositKind::PorphyryCuAu,
        lens,
        &stack,
        100.0,
        provenance(),
    )
    .unwrap();
    assert_eq!(parent.burial_depth_m(&stack).unwrap(), Some(90.0));
    stack.truncation_index = 1;
    stack.units[0].remaining_thickness_m = 40.0;
    assert_eq!(parent.erode(&stack, 1.0).unwrap().removed_kg(), 50.0);
    stack.units[1] = unit(19, 300.0);
    stack.truncation_index = 2;
    let mut archived = parent.to_anchored_record().unwrap();
    archived.header.host_carrier_id = StableId(99); // Resampled by the single transport kernel.
    let bytes = serde_json::to_vec(&archived).unwrap();
    let mut parent =
        MineralBody::from_anchored_record(&serde_json::from_slice(&bytes).unwrap()).unwrap();
    assert_eq!(parent.header.host_carrier_id, StableId(99));
    assert_eq!(parent.burial_depth_m(&stack).unwrap(), Some(300.0));
    assert_eq!(parent.erode(&stack, 2.0).unwrap().removed_kg(), 0.0);
    assert_eq!(parent.remaining_kg(), 50.0);
    stack.truncation_index = 0;
    let mut eroded = parent.erode(&stack, 3.0).unwrap();
    assert_eq!(eroded.removed_kg(), 50.0);
    let bar = StrataStack {
        units: vec![unit(21, 5.0)],
        truncation_index: 1,
    };
    let child_lens = Lens {
        host_formation_id: StableId(21),
        offset_m: 0.0,
        thickness_m: 5.0,
    };
    let alluvial_provenance = MineralProvenance {
        source_event: StableId(31),
        energy_driver: StableId(32),
        pathway_structure: StableId(33),
        trap_formation: StableId(21),
        preservation_note: "buried in channel gravels".into(),
    };
    assert!(
        eroded
            .redeposit(
                header(22, 4.0),
                child_lens,
                &bar,
                alluvial_provenance.clone(),
                1.0,
                0.5
            )
            .is_err()
    );
    assert_eq!(eroded.removed_kg(), 50.0);
    let products = eroded
        .redeposit(
            header(22, 4.0),
            child_lens,
            &bar,
            alluvial_provenance.clone(),
            0.125,
            0.25,
        )
        .unwrap();
    assert_eq!(eroded.removed_kg(), 0.0);
    let placer = products.placer.unwrap();
    assert_eq!(placer.deposit.kind, DepositKind::PaleoPlacer);
    assert_eq!(
        placer.deposit.parent_deposit_id,
        Some(parent.header.stable_id)
    );
    let mut model = read_model();
    for b in [&parent, &placer] {
        let record = b.to_anchored_record().unwrap();
        let deeptime_runtime::AnchoredPayload::Json(payload) = record.payload else {
            panic!("mineral must have JSON payload")
        };
        model
            .anchored_payloads
            .insert(record.header.stable_id, payload);
        model.anchored_headers.push(record.header);
    }
    let lineage = mineral_lineage(&model, placer.header.stable_id).unwrap();
    assert_eq!(lineage.len(), 2);
    assert_eq!(lineage[0].deposit.provenance, alluvial_provenance);
    assert_eq!(lineage[1].deposit.provenance, provenance());
    assert_eq!(lineage[1].header.death_time_s, Some(3.0));
    assert_eq!(
        placer.remaining_kg() + products.dissolved_kg + products.particulate_export_kg,
        50.0
    );
    assert_eq!(parent.header.death_time_s, Some(3.0));
    assert_eq!(
        parent.irreversible_eroded_kg(),
        parent.original_tonnage_kg()
    );
    assert_eq!(parent.burial_depth_m(&bar).unwrap(), None);
    assert_eq!(parent.erode(&bar, 5.0).unwrap().removed_kg(), 0.0);
}

#[test]
fn kesler_wilkinson_porphyry_exposure_and_consumption_depths() {
    let mut stack = StrataStack {
        units: vec![unit(1, 3750.0)],
        truncation_index: 1,
    };
    let lens = Lens {
        host_formation_id: StableId(1),
        offset_m: 1000.0,
        thickness_m: 1250.0,
    };
    let mut body = MineralBody::form(
        header(5, 0.0),
        DepositKind::PorphyryCuAu,
        lens,
        &stack,
        250.0,
        provenance(),
    )
    .unwrap();
    let mut exposure_myr = None;
    for step in 1..=180 {
        let age_myr = step as f64 / 10.0;
        stack.units[0].remaining_thickness_m = (3750.0 - 158.0 * age_myr) as f32;
        if body.erode(&stack, age_myr * MYR).unwrap().removed_kg() > 0.0 {
            exposure_myr.get_or_insert(age_myr);
        }
    }
    assert_eq!(exposure_myr, Some(9.5));
    assert_eq!(body.header.death_time_s, Some(17.5 * MYR));
}

#[test]
fn mineral_systems_respond_to_supply_redox_heat_and_pathways() {
    let flow = BrineFlow {
        permeability_m2: 1e-12,
        viscosity_pa_s: 1e-3,
        density_kg_m3: 1000.0,
        gravity_m_s2: 10.0,
        head_drop_m: 2000.0,
        path_m: 500e3,
    };
    assert!((flow.flux_m_s().unwrap() - 4e-8).abs() < 1e-22);
    for (trap, kind) in [
        (
            BrineTrap::CarbonateReplacement {
                carbonate_host: true,
                reductant_present: true,
            },
            DepositKind::MvtPbZn,
        ),
        (
            BrineTrap::SeafloorExhalation {
                euxinic_basin: true,
                growth_fault: true,
            },
            DepositKind::Sedex,
        ),
    ] {
        let brine = |flow| MineralSystem::ForelandBrine {
            flow,
            cross_section_m2: 1e4,
            metal_kg_m3: 0.1,
            oxidized_brine: true,
            trap,
        };
        let (k, kg) = brine(flow).yield_kg(1e6).unwrap();
        assert_eq!(k, kind);
        assert!((kg - 40.0).abs() < 1e-12);
        assert_eq!(
            brine(BrineFlow {
                head_drop_m: -1.0,
                ..flow
            })
            .yield_kg(1e6)
            .unwrap()
            .1,
            0.0
        );
    }
    let bif = |p| MineralSystem::FerruginousShelf {
        iron_supply_kg_s: 3.0,
        shelf: true,
        ferruginous_deep_water: true,
        oxygen_pa: p,
        oxidation_window_pa: [1.0, 100.0],
    };
    assert_eq!(bif(3.0).yield_kg(5.0).unwrap(), (DepositKind::Bif, 15.0));
    assert_eq!(bif(200.0).yield_kg(5.0).unwrap().1, 0.0);
    let spring = |sat| MineralSystem::ThermalSpring {
        carbonate_host: true,
        slope_break: true,
        temperature_k: 340.0,
        saturation_ratio: sat,
        rate_m_s: 1e-7,
        wet_area_m2: 1000.0,
        density_kg_m3: 2500.0,
    };
    assert_eq!(spring(1.0).yield_kg(8.0).unwrap().1, 0.0);
    assert!((spring(2.0).yield_kg(8.0).unwrap().1 - 2.0).abs() < 1e-12);
    let cap = |depth| MineralSystem::SupergeneCap {
        weatherable_iron_kg: 10.0,
        oxidation_rate_s_inv: 0.01,
        water_table_depth_m: 50.0,
        burial_depth_m: depth,
        drawdown_m_s: 2e-12,
        erosion_m_s: 1e-12,
    };
    assert_eq!(cap(51.0).yield_kg(1000.0).unwrap().1, 0.0);
    assert!((9.9..10.0).contains(&cap(2.0).yield_kg(1000.0).unwrap().1));
}

#[test]
fn easy_ro_equal_peak_unequal_duration_matches_isothermal_solution() {
    let short = integrate_easy_ro(&[408.15], &[MYR]).unwrap();
    let long = integrate_easy_ro(&[408.15], &[50.0 * MYR]).unwrap();
    assert!((short - 0.76431162927129).abs() < 1e-12);
    assert!((long - 1.08410302127123).abs() < 1e-12);
    assert!(long - short > 0.3);
    assert!((integrate_easy_ro(&[408.15; 50], &[MYR; 50]).unwrap() - long).abs() < 1e-12);
    assert!(integrate_easy_ro(&[408.15], &[]).is_err());
    assert!(integrate_easy_ro(&[f64::NAN], &[MYR]).is_err());
}

fn trap(id: u64, age: f64, capacity: f64, crest: f64) -> StructuralTrap {
    StructuralTrap {
        id: StableId(id),
        formed_time_s: age,
        crest_m: crest,
        spill_m: crest - 1.0,
        mean_area_m2: capacity / 100.0,
        porosity: 0.2,
        net_to_gross: 1.0,
        water_saturation: 0.5,
        fluid_density_kg_m3: 1000.0,
        breach_time_s: None,
    }
}
fn saddle(a: usize, b: usize, z: f64) -> HorizonSaddle {
    HorizonSaddle {
        traps: [a, b],
        elevation_m: z,
    }
}

#[test]
fn passive_basin_charge_timing_spill_breach_and_mass_closure() {
    for age in [0.0, 25.0 * MYR, 51.0 * MYR] {
        let mut first = trap(1, age, 5.0, -2500.0);
        first.breach_time_s = Some(55.0 * MYR);
        let mut network = MigrationNetwork::from_horizon(
            vec![first, trap(2, 0.0, 25.0, -2100.0)],
            &[saddle(0, 1, -2600.0)],
            &[1],
        )
        .unwrap();
        let mut kitchen = OilKitchen::new(100.0, 0.8).unwrap();
        // Subsiding passive-margin source, no tectonic deformation input.
        network
            .charge_interval(&mut kitchen, 0, 300.0, 0.0, MYR)
            .unwrap();
        assert_eq!(network.filled_kg(), [0.0, 0.0]);
        network
            .charge_interval(&mut kitchen, 0, 408.15, MYR, 50.0 * MYR)
            .unwrap();
        assert_eq!(network.filled_kg()[1], 25.0);
        assert!(network.escaped_kg() > 0.0);
        if age < 50.0 * MYR {
            assert!(network.filled_kg()[0] > 0.0);
        } else {
            assert_eq!(network.filled_kg()[0], 0.0);
        }
        let pre_breach = network.filled_kg()[0];
        network.migrate(1, 0.0, 55.0 * MYR).unwrap();
        assert_eq!(network.leaked_kg(), pre_breach);
        assert_eq!(network.filled_kg()[0], 0.0);
        assert!(
            (kitchen.ungenerated_kg()
                + kitchen.retained_kg()
                + network.filled_kg().iter().sum::<f64>()
                + network.leaked_kg()
                + network.escaped_kg()
                - 100.0)
                .abs()
                < 1e-12
        );
        network.migrate(0, 2.5, 56.0 * MYR).unwrap();
        assert_eq!(network.leaked_kg(), pre_breach + 2.5);
    }
}

#[test]
fn inverted_horizon_selects_the_higher_spill_saddle() {
    let traps = vec![
        trap(1, 0.0, 1.0, 10.0),
        trap(2, 0.0, 3.0, 12.0),
        trap(3, 0.0, 10.0, 20.0),
    ];
    let mut net = MigrationNetwork::from_horizon(
        traps.clone(),
        &[saddle(0, 2, 1.0), saddle(0, 1, 8.0), saddle(1, 2, 9.0)],
        &[2],
    )
    .unwrap();
    net.migrate(0, 8.0, 1.0).unwrap();
    assert_eq!(net.filled_kg(), [1.0, 3.0, 4.0]);
    assert!(MigrationNetwork::from_horizon(traps, &[saddle(0, 1, 8.0)], &[2]).is_err());
}

#[test]
fn watershed_harbor_pass_and_navigable_routes_form_a_connected_graph() {
    let mesh = CubedSphere::new(8, 6_371_000.0).unwrap();
    let n = mesh.cell_count();
    let mut z = vec![-50.0; n];
    let cell = |i, j| mesh.cell_index(0, i, j) as usize;
    for j in 1..7 {
        for i in 1..7 {
            z[cell(i, j)] = 80.0;
        }
    }
    z[cell(4, 4)] = 250.0;
    z[cell(4, 3)] = 650.0;
    z[cell(4, 5)] = 610.0;
    z[cell(4, 1)] = -10.0;
    z[cell(4, 2)] = 10.0;
    let mut q = vec![0.0; n];
    q[cell(4, 2)] = 1000.0;
    let arable: Vec<_> = z
        .iter()
        .map(|&h| if h > 0.0 { 0.75 } else { 0.0 })
        .collect();
    let graph =
        build_province_graph(&mesh, &z, &q, &arable, &[(cell(4, 4), StableId(27))]).unwrap();
    assert!(graph.nodes.len() < n);
    assert!(
        graph
            .nodes
            .iter()
            .any(|p| !p.is_ocean && p.has_natural_harbor)
    );
    assert!(
        graph
            .nodes
            .iter()
            .any(|p| p.arable_fraction == 0.75 && p.mineral_sites == [StableId(27)])
    );
    for kind in [
        CorridorKind::MountainPass,
        CorridorKind::RiverNavigable,
        CorridorKind::CoastalSeaLane,
        CorridorKind::OpenOceanLane,
    ] {
        assert!(graph.edges.iter().any(|e| e.kind == kind), "{kind:?}");
    }
    let area: f64 = graph.nodes.iter().map(|p| p.area_m2).sum();
    assert!((area / mesh.area_m2.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    let mut visited = BTreeSet::new();
    let mut todo = vec![graph.nodes[0].stable_id];
    while let Some(id) = todo.pop() {
        if visited.insert(id) {
            for e in &graph.edges {
                if e.from == id {
                    todo.push(e.to);
                } else if e.to == id {
                    todo.push(e.from);
                }
            }
        }
    }
    assert_eq!(visited.len(), graph.nodes.len());
}

fn read_model() -> ReadModel {
    let spec = PlanetSpec::earthlike();
    ReadModel {
        run_id: RunId::default(),
        era: SimEra::DeepTime,
        epoch: 9,
        sim_time_s: 9.0,
        face_res: 8,
        body_params: PlanetBodyParams::earth_present(&spec),
        spec,
        field_catalog: FieldCatalog::core_default(),
        material_catalog: MaterialCatalog::earthlike_default().unwrap(),
        fields: BTreeMap::new(),
        strata: vec![],
        interior: vec![],
        anchored_headers: vec![],
        anchored_payloads: BTreeMap::new(),
        events: vec![],
        provinces: ProvinceGraph::default(),
    }
}

#[test]
fn wonders_are_derived_from_surviving_measured_features_and_event_history() {
    let mut m = read_model();
    for i in 1..=3 {
        m.events.push(CausalEvent {
            stable_id: StableId(i),
            kind: "hydrology.incision".into(),
            era: SimEra::DeepTime,
            epoch: i,
            sim_time_s: i as f64,
            pos_unit: None,
            causes: if i > 1 { vec![StableId(i - 1)] } else { vec![] },
            payload: serde_json::Value::Null,
        });
    }
    let mut anchor = header(42, 3.0);
    let observation = LandformObservation {
        formation_event: StableId(3),
        metrics: LandformMetrics::CaprockKnickpoint {
            drop_m: 51.0,
            discharge_m3_s: 5700.0,
        },
    };
    m.anchored_payloads.insert(
        anchor.stable_id,
        serde_json::json!({"landform_observation":observation}),
    );
    m.anchored_headers.push(anchor.clone());
    let id = m.compute_planet_id();
    let w = WonderRegistry::from_read_model(&m).unwrap();
    assert_eq!(id, m.compute_planet_id());
    assert_eq!(w.wonders.len(), 1);
    assert_eq!(w.wonders[0].kind, WonderKind::NiagaraWaterfall);
    assert_eq!(
        w.wonders[0].causal_events,
        [StableId(1), StableId(2), StableId(3)]
    );
    anchor.stable_id = StableId(43);
    anchor.death_time_s = Some(5.0);
    m.anchored_headers.push(anchor);
    assert_eq!(WonderRegistry::from_read_model(&m).unwrap(), w);
    m.events.remove(0);
    assert!(WonderRegistry::from_read_model(&m).is_err());
    m.anchored_headers[0].death_time_s = Some(6.0);
    assert!(
        WonderRegistry::from_read_model(&m)
            .unwrap()
            .wonders
            .is_empty()
    );
}

#[test]
fn deterministic_rotation_reduces_overlap_on_a_contiguous_supercontinent() {
    let mesh = CubedSphere::new(16, 6_371_000.0).unwrap();
    let direction = [
        -1.0 / 3.0_f64.sqrt(),
        1.0 / 3.0_f64.sqrt(),
        -1.0 / 3.0_f64.sqrt(),
    ];
    let land: Vec<_> = mesh
        .pos
        .iter()
        .map(|&p| f64::from(dot3(p, direction) > 0.47))
        .collect();
    let w = Wonder {
        stable_id: StableId(1),
        anchor_id: StableId(2),
        kind: WonderKind::CoralAtoll,
        pos_unit: direction,
        footprint_radius_m: 150.0,
        metrics: LandformMetrics::AnnularReefGrowth {
            lagoon_depth_m: 8.0,
            reef_ring_fraction: 0.9,
        },
        causal_events: vec![StableId(3)],
    };
    let registry = WonderRegistry { wonders: vec![w] };
    let r = optimize_orientation(&mesh, &land, &registry, 1024, 64).unwrap();
    assert_eq!(r.before.wonders_overlapped, 1);
    assert_eq!(r.after.wonders_overlapped, 0);
    assert!(
        r.after.seam_land_fraction + r.after.corner_land_fraction
            < r.before.seam_land_fraction + r.before.corner_land_fraction
    );
    assert!((r.so3_orientation.iter().map(|x| x * x).sum::<f64>().sqrt() - 1.0).abs() < 1e-12);
    assert_eq!(
        r,
        optimize_orientation(&mesh, &land, &registry, 1024, 64).unwrap()
    );
}

#[test]
fn physical_yields_emplace_anchored_bodies_during_the_accepted_interval() {
    let stack = StrataStack {
        units: vec![unit(1, 100.0)],
        truncation_index: 1,
    };
    let lens = Lens {
        host_formation_id: StableId(1),
        offset_m: 5.0,
        thickness_m: 10.0,
    };
    let systems = [
        (
            MineralSystem::ArcStockwork {
                arc_magma_kg_s: 100.0,
                hydrothermal_yield: 0.01,
                fractured_cupola: true,
            },
            DepositKind::PorphyryCuAu,
        ),
        (
            MineralSystem::ShearZone {
                devolatilized_fluid_kg_s: 1000.0,
                gold_mass_fraction: 0.001,
                transpression: true,
                pressure_drop_pa: 1e6,
            },
            DepositKind::OrogenicAu,
        ),
        (
            MineralSystem::SubmarineVent {
                vent_flow_m3_s: 10.0,
                metal_kg_m3: 0.1,
                submarine_rift: true,
            },
            DepositKind::Vms,
        ),
        (
            MineralSystem::ImpactMelt {
                segregating_melt_kg_s: 8.0,
                sulfide_yield: 0.125,
                sulfur_saturated: true,
            },
            DepositKind::ImpactNiCu,
        ),
        (
            MineralSystem::PeatBurial {
                organic_burial_kg_s: 2.0,
                anoxic_fraction: 0.5,
            },
            DepositKind::Coal,
        ),
    ];
    for (system, kind) in systems {
        let body = system
            .form_during(20.0, header(4, 0.0), lens, &stack, provenance())
            .unwrap()
            .unwrap();
        assert_eq!(body.deposit.kind, kind);
        assert_eq!(body.remaining_kg(), 20.0);
        assert_eq!(body.burial_depth_m(&stack).unwrap(), Some(85.0));
        assert!(
            system
                .form_during(0.0, header(4, 0.0), lens, &stack, provenance())
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn all_twelve_wonders_require_qualifying_physical_measurements() {
    use LandformMetrics::*;
    use WonderKind::*;
    let metrics = [
        (
            LayeredRiverIncision {
                depth_m: 1200.0,
                discharge_m3_s: 800.0,
            },
            GrandCanyon,
        ),
        (
            CaprockKnickpoint {
                drop_m: 51.0,
                discharge_m3_s: 5700.0,
            },
            NiagaraWaterfall,
        ),
        (
            ResistantPlateau {
                relief_m: 610.0,
                summit_width_m: 1200.0,
            },
            Tepui,
        ),
        (
            CarbonateDissolution {
                tower_height_m: 80.0,
                tower_width_m: 25.0,
            },
            TowerKarst,
        ),
        (
            GraniteExhumation {
                exposed_height_m: 570.0,
                exposed_area_m2: 2e6,
            },
            GraniteMonolith,
        ),
        (
            JointedSandstoneErosion {
                pillar_height_m: 70.0,
                pillar_width_m: 12.0,
            },
            SandstonePillars,
        ),
        (
            BasaltCooling {
                column_height_m: 8.0,
                column_spacing_m: 0.4,
            },
            ColumnarBasalt,
        ),
        (
            DrownedGlacialTrough {
                water_depth_m: 400.0,
                trough_length_m: 30000.0,
            },
            Fjord,
        ),
        (
            OutburstScour {
                scoured_area_m2: 1e8,
                peak_discharge_m3_s: 1e7,
            },
            Scablands,
        ),
        (
            AnnularReefGrowth {
                lagoon_depth_m: 16.0,
                reef_ring_fraction: 0.9,
            },
            CoralAtoll,
        ),
        (
            PlayaEvaporation {
                salt_area_m2: 6e6,
                salt_thickness_m: 0.3,
            },
            SaltFlat,
        ),
        (
            SpringCarbonateGrowth {
                terrace_area_m2: 150.0,
                rim_height_m: 0.2,
            },
            TravertineTerrace,
        ),
    ];
    let mut m = read_model();
    m.events.push(CausalEvent {
        stable_id: StableId(22),
        kind: "geology.formation".into(),
        era: SimEra::DeepTime,
        epoch: 1,
        sim_time_s: 1.0,
        pos_unit: None,
        causes: vec![],
        payload: serde_json::Value::Null,
    });
    for (i, (measure, _)) in metrics.iter().enumerate() {
        let id = StableId(100 + i as u64);
        m.anchored_headers.push(header(id.0, 1.0));
        let payload = LandformObservation {
            formation_event: StableId(22),
            metrics: measure.clone(),
        };
        m.anchored_payloads
            .insert(id, serde_json::json!({"landform_observation":payload}));
    }
    let w = WonderRegistry::from_read_model(&m).unwrap();
    assert_eq!(w.wonders.len(), metrics.len());
    for (i, (_, kind)) in metrics.iter().enumerate() {
        assert!(
            w.wonders
                .iter()
                .any(|w| w.kind == *kind && w.anchor_id == StableId(100 + i as u64))
        );
    }
    m.anchored_payloads.get_mut(&StableId(100)).unwrap()["landform_observation"]["metrics"]["depth_m"] =
        700.0.into();
    assert_eq!(
        WonderRegistry::from_read_model(&m).unwrap().wonders.len(),
        11
    );
    m.anchored_payloads.get_mut(&StableId(100)).unwrap()["landform_observation"]["metrics"]["depth_m"] =
        "missing".into();
    assert!(WonderRegistry::from_read_model(&m).is_err());
}

#[test]
fn identity_overlap_counts_exactly_the_seven_glued_edge_midpoints() {
    let mesh = CubedSphere::new(8, 6_371_000.0).unwrap();
    let land = vec![0.0; mesh.cell_count()];
    let mut registry = WonderRegistry::default();
    for axis in 0..3 {
        for a in [-1.0, 1.0] {
            for b in [-1.0, 1.0] {
                let mut p = [0.0; 3];
                p[(axis + 1) % 3] = a * std::f64::consts::FRAC_1_SQRT_2;
                p[(axis + 2) % 3] = b * std::f64::consts::FRAC_1_SQRT_2;
                registry.wonders.push(Wonder {
                    stable_id: StableId(registry.wonders.len() as u64 + 1),
                    anchor_id: StableId(1),
                    kind: WonderKind::Tepui,
                    pos_unit: p,
                    footprint_radius_m: 10.0,
                    metrics: LandformMetrics::ResistantPlateau {
                        relief_m: 500.0,
                        summit_width_m: 900.0,
                    },
                    causal_events: vec![StableId(1)],
                });
            }
        }
    }
    assert_eq!(
        optimize_orientation(&mesh, &land, &registry, 1024, 8)
            .unwrap()
            .before
            .wonders_overlapped,
        7
    );
}

#[test]
fn easy_ro_saturates_at_the_weighted_sum_of_all_twenty_channels() {
    // Every channel, including the 72 kcal/mol one, is exhausted at 1000 K over 1 Gyr.
    let mut cohort = EasyRo::default();
    near_rel(cohort.reflectance_pct(), (-1.6_f64).exp(), 1e-15);
    let ceiling = cohort.advance(1000.0, 1000.0 * MYR).unwrap();
    near_rel(ceiling, (-1.6 + 3.7 * 0.85_f64).exp(), 1e-12);
    // Monotone in time at fixed temperature.
    let mut previous = 0.0;
    let mut warming = EasyRo::default();
    for _ in 0..20 {
        let ro = warming.advance(420.0, 2.0 * MYR).unwrap();
        assert!(ro >= previous);
        previous = ro;
    }
    assert!(EasyRo::default().advance(0.0, MYR).is_err());
    assert!(EasyRo::default().advance(400.0, -1.0).is_err());
}

fn near_rel(a: f64, b: f64, tol: f64) {
    assert!(
        (a - b).abs() <= tol * b.abs(),
        "{a} != {b} (relative {tol})"
    );
}

#[test]
fn rewound_kitchen_maturity_is_an_error_not_negative_expulsion() {
    let mut kitchen = OilKitchen::new(100.0, 0.6).unwrap();
    let expelled = kitchen.advance(420.0, 50.0 * MYR).unwrap();
    assert!(expelled > 0.0);
    let before = kitchen.clone();
    kitchen.maturity = EasyRo::default();
    let rewound = kitchen.clone();
    assert!(kitchen.advance(300.0, MYR).is_err());
    // The failed step changed nothing, including the maturity cohort.
    assert_eq!(kitchen, rewound);
    // Mass closure still holds for the accepted history.
    let total = before.ungenerated_kg() + before.retained_kg() + expelled;
    assert!((total - 100.0).abs() < 1e-12);
}

// ---------------------------------------------------------------------------------------------
// Deposit catalog, grades, bodies, scorecards, children, new systems, census.
// ---------------------------------------------------------------------------------------------

use crate::catalog::{DepositCatalog, Emplacement, inv_norm_cdf, norm_cdf};
use crate::census::deposit_census;
use deeptime_runtime::Philox4x64;

fn catalog() -> DepositCatalog {
    DepositCatalog::earthlike().unwrap()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
fn normal_cdf_and_quantile_invert_each_other() {
    for &z in &[-3.0, -1.2816, 0.0, 0.5, 1.2816, 2.5] {
        let p = norm_cdf(z);
        assert!((inv_norm_cdf(p) - z).abs() < 1e-5, "z {z} p {p}");
    }
    assert!((norm_cdf(1.2816) - 0.9).abs() < 1e-4);
}

/// Every kind binds to a type; USGS models supply the grades they publish (with units) and the
/// design values fill only what USGS lacks.
#[test]
fn catalog_binds_every_kind_and_reads_the_usgs_models() {
    let cat = catalog();
    for kind in DepositKind::ALL {
        let t = cat.type_of(kind).unwrap();
        assert_eq!(t.products[0].role, "primary", "{kind:?}");
        assert!(t.ore_density_t_m3 > 0.0);
    }
    let porphyry = cat.type_of(DepositKind::PorphyryCuAu).unwrap();
    assert_eq!(porphyry.id, "deeptime:porphyry_cu_mo_au");
    assert_eq!(porphyry.emplacement, Emplacement::Epigenetic);
    assert_eq!(porphyry.geometry.shape, "porphyry_stock");
    let cu = &porphyry.grades["cu_pct"];
    assert!(cu.basis.starts_with("usgs:porphyry_cu"), "{}", cu.basis);
    assert_eq!((cu.p90, cu.p50, cu.p10), (0.24, 0.44, 0.75));
    assert_eq!(cu.unit.label(), "percent");
    let au = &porphyry.grades["au_gpt"];
    assert_eq!(au.unit.label(), "g/t");
    assert!((au.presence - 0.6066).abs() < 1e-9);
    assert!(cat.usgs("porphyry_cu").unwrap().n_deposits == Some(422));
    // USGS publishes no supergene distribution: the design values are used and labelled.
    let blanket = cat.type_of(DepositKind::SupergeneCuBlanket).unwrap();
    assert!(blanket.grades["cu_pct"].basis.starts_with("design:"));
    assert!(blanket.weathering.is_some());
    for (kind, id) in [
        (DepositKind::Sedex, "deeptime:sedex_zn_pb"),
        (DepositKind::ImpactDiamond, "deeptime:impact_diamond"),
        (
            DepositKind::ImpactHydrothermalCuZnAu,
            "deeptime:impact_hydrothermal_cu_zn_au",
        ),
        (DepositKind::ImpactBasinU, "deeptime:impact_basin_u"),
        (DepositKind::IronGossan, "deeptime:iron_gossan"),
        (DepositKind::OrogenicAu, "deeptime:orogenic_au"),
        (DepositKind::Vms, "deeptime:vms_cu_zn"),
    ] {
        assert_eq!(cat.type_of(kind).unwrap().id, id);
    }
    let sedex = cat.type_of(DepositKind::Sedex).unwrap();
    assert!(sedex.grades["zn_pct"].basis.starts_with("usgs:sedex_zn_pb"));
    // Every rock a body names is a catalog rock.
    let mats = MaterialCatalog::earthlike_default().unwrap();
    for key in cat.rock_keys() {
        mats.resolve(&key).unwrap();
    }
}

/// Keyed grades follow the USGS percentiles, honour presence, never exceed the stoichiometric
/// ceiling, and size the ore as contained mass over grade.
#[test]
fn realized_grades_follow_percentiles_presence_and_ceilings() {
    let cat = catalog();
    let porphyry = cat.type_of(DepositKind::PorphyryCuAu).unwrap();
    let mut cu = Vec::new();
    let mut mo_present = 0usize;
    let draws = 3_000u64;
    for k in 0..draws {
        let rng = Philox4x64::new(7, "test.grade", k, 0);
        let r = porphyry.realize(&cat, 1.0e9, &rng).unwrap();
        assert_eq!(r.primary_commodity, "copper");
        assert!(r.grade > 0.0 && r.grade <= 0.798);
        assert!((r.ore_tonnage_t - 1.0e9 / 1_000.0 / r.grade).abs() <= 1e-6 * r.ore_tonnage_t);
        assert!((r.products[0].tonnage_t - 1.0e6).abs() < 1e-3);
        cu.push(r.grade);
        if r.products.iter().any(|p| p.commodity == "molybdenum") {
            mo_present += 1;
        }
        for p in &r.products {
            assert!((p.tonnage_t - p.grade * r.ore_tonnage_t).abs() <= 1e-9 * r.ore_tonnage_t);
        }
    }
    let m = median(cu);
    assert!((m - 0.0044).abs() < 0.0005, "median Cu grade {m}");
    let share = mo_present as f64 / draws as f64;
    assert!((share - 0.5403).abs() < 0.04, "Mo presence {share}");
    // Banded iron: p10 is 66 % Fe, so an untruncated log-normal would exceed magnetite.
    let bif = cat.type_of(DepositKind::Bif).unwrap();
    let mut max_fe: f64 = 0.0;
    for k in 0..draws {
        let rng = Philox4x64::new(9, "test.grade", k, 0);
        max_fe = max_fe.max(bif.realize(&cat, 1.0e12, &rng).unwrap().grade);
    }
    assert!(max_fe <= 0.724 && max_fe > 0.6, "max Fe {max_fe}");
    // Bulk commodities are their own ore.
    let coal = cat.type_of(DepositKind::Coal).unwrap();
    let r = coal
        .realize(&cat, 5.0e9, &Philox4x64::new(1, "t", 0, 0))
        .unwrap();
    assert_eq!(r.grade, 1.0);
    assert!((r.ore_tonnage_t - 5.0e6).abs() < 1e-6);
}

/// The body holds the ore volume in the type's aspect, with the type's zoning (alteration halo
/// included) and caps added once.
#[test]
fn bodies_hold_the_ore_volume_with_the_type_zoning() {
    let cat = catalog();
    let porphyry = cat.type_of(DepositKind::PorphyryCuAu).unwrap();
    let rng = Philox4x64::new(3, "test.body", 0, 0);
    let mut body = porphyry
        .body(2.7e9, 30.0, &rng, "deeptime:granodiorite")
        .unwrap();
    assert_eq!(body.shape, "porphyry_stock");
    let v = 4.0 / 3.0 * std::f64::consts::PI * body.rx_m * body.ry_m * body.rz_m;
    assert!((v - 1.0e9).abs() < 1e-6 * 1.0e9, "volume {v}");
    assert!((body.rz_m / body.rx_m - 1.43).abs() < 1e-9);
    assert_eq!(body.yaw_deg, 30.0);
    let halo = body
        .zones
        .iter()
        .find(|z| z.name == "propylitic_halo")
        .unwrap();
    assert_eq!(halo.rock_key, "deeptime:greenstone");
    assert!(halo.commodity.is_none());
    let core = body
        .zones
        .iter()
        .find(|z| z.name == "potassic_core")
        .unwrap();
    assert_eq!(core.commodity.as_deref(), Some("copper"));
    assert_eq!(core.rock_key, "deeptime:granodiorite");
    body.add_cap("gossan_cap", "deeptime:ironstone", None, 40.0);
    body.add_cap("gossan_cap", "deeptime:ironstone", None, 40.0);
    assert_eq!(body.zones.iter().filter(|z| z.position == "cap").count(), 1);
    let coal = cat.type_of(DepositKind::Coal).unwrap();
    let seam = coal.body(1.0e9, 0.0, &rng, "deeptime:coal").unwrap();
    assert_eq!(seam.shape, "stratiform_blanket");
    assert!(seam.rz_m < 1e-3 * seam.rx_m);
}

fn profiled(cat: &DepositCatalog, id: u64, kind: DepositKind, stack: &StrataStack) -> MineralBody {
    let lens = Lens {
        host_formation_id: StableId(17),
        offset_m: 20.0,
        thickness_m: 10.0,
    };
    let body = MineralBody::form(header(id, 0.0), kind, lens, stack, 1.0e9, provenance()).unwrap();
    let t = cat.type_of(kind).unwrap();
    let rng = Philox4x64::new(1, "test.profile", id, 0);
    let r = t.realize(cat, 1.0e9, &rng).unwrap();
    let geometry = t
        .body(r.ore_tonnage_t, 0.0, &rng, "deeptime:granite")
        .unwrap();
    let profile = DepositProfile {
        deposit_type: t.id.clone(),
        primary_commodity: r.primary_commodity,
        grade: r.grade,
        ore_tonnage_t: r.ore_tonnage_t,
        ore_density_t_m3: r.ore_density_t_m3,
        products: r.products,
        scores: SystemScores::new(0.4, 0.9, 0.7, 1.0, 0.8, 1.0).unwrap(),
        body: geometry,
        top_depth_m: 0.0,
        bottom_depth_m: 1.0,
        depth_time_s: 0.0,
        emplacement: t.emplacement,
    };
    let mut body = body.with_profile(profile);
    body.refresh_depth(stack, 0.0).unwrap();
    body
}

/// The published payload carries the unified schema and round-trips.
#[test]
fn profile_payload_carries_the_unified_schema_and_round_trips() {
    let cat = catalog();
    let stack = StrataStack {
        units: vec![unit(17, 100.0), unit(18, 50.0)],
        truncation_index: 2,
    };
    let body = profiled(&cat, 30, DepositKind::PorphyryCuAu, &stack);
    let s = &body.deposit.profile.as_ref().unwrap().scores;
    assert_eq!(s.limiting, "source");
    assert!((s.favourability - 0.4 * 0.9 * 0.7 * 0.8).abs() < 1e-12);
    assert!(SystemScores::new(1.2, 1.0, 1.0, 1.0, 1.0, 1.0).is_err());
    let rec = body.to_anchored_record().unwrap();
    let deeptime_runtime::AnchoredPayload::Json(v) = &rec.payload else {
        panic!("json payload")
    };
    for key in [
        "kind",
        "deposit_kind",
        "host_formation_id",
        "offset_m",
        "thickness_m",
        "original_tonnage_kg",
        "remaining_tonnage_kg",
        "parent_deposit_id",
        "provenance",
        "top_depth_m",
        "bottom_depth_m",
        "primary_commodity",
        "grade",
        "products",
        "scores",
        "body",
    ] {
        assert!(v.get(key).is_some(), "payload lacks {key}: {v}");
    }
    assert_eq!(v["deposit_kind"], "porphyry_cu_au");
    for key in [
        "favourability",
        "source",
        "driver",
        "pathway",
        "trap",
        "host",
        "clock",
        "limiting",
    ] {
        assert!(v["scores"].get(key).is_some(), "scores lack {key}");
    }
    for key in ["shape", "rx_m", "ry_m", "rz_m", "yaw_deg", "zones"] {
        assert!(v["body"].get(key).is_some(), "body lacks {key}");
    }
    assert!(v["bottom_depth_m"].as_f64().unwrap() > v["top_depth_m"].as_f64().unwrap());
    // Lens centre: 50 m cover + (100 - 25) m of host above the lens centre.
    let rz = v["body"]["rz_m"].as_f64().unwrap();
    assert!((v["bottom_depth_m"].as_f64().unwrap() - (125.0 + rz)).abs() < 1e-6);
    let back = MineralBody::from_anchored_record(&rec).unwrap();
    assert_eq!(back.deposit.profile, body.deposit.profile);
    assert_eq!(back.remaining_kg(), body.remaining_kg());
}

/// A supergene blanket debits its parent, needs one, and the ledger survives archiving.
#[test]
fn supergene_children_debit_their_parent_and_require_one() {
    let cat = catalog();
    let stack = StrataStack {
        units: vec![unit(17, 100.0), unit(18, 50.0)],
        truncation_index: 2,
    };
    let mut parent = profiled(&cat, 40, DepositKind::PorphyryCuAu, &stack);
    let lens = Lens {
        host_formation_id: StableId(18),
        offset_m: 10.0,
        thickness_m: 5.0,
    };
    assert!(
        MineralBody::form(
            header(41, 1.0),
            DepositKind::SupergeneCuBlanket,
            lens,
            &stack,
            1.0,
            provenance()
        )
        .is_err()
    );
    parent.transfer_to_child(2.5e8, 1.0).unwrap();
    assert_eq!(parent.remaining_kg(), 7.5e8);
    assert!(parent.transfer_to_child(1.0e9, 1.0).is_err());
    let child = MineralBody::form_child(
        header(41, 1.0),
        DepositKind::SupergeneCuBlanket,
        lens,
        &stack,
        2.5e8,
        provenance(),
        StableId(40),
    )
    .unwrap();
    assert_eq!(child.deposit.parent_deposit_id, Some(StableId(40)));
    let back = MineralBody::from_anchored_record(&child.to_anchored_record().unwrap()).unwrap();
    assert_eq!(back.deposit.kind, DepositKind::SupergeneCuBlanket);
    let back = MineralBody::from_anchored_record(&parent.to_anchored_record().unwrap()).unwrap();
    assert_eq!(back.remaining_kg(), 7.5e8);
    assert_eq!(back.transferred_kg(), 2.5e8);
    // Erosion cannot take what the children already hold.
    let mut gone = stack.clone();
    gone.truncation_index = 0;
    let mut p = back;
    assert_eq!(p.erode(&gone, 2.0).unwrap().removed_kg(), 7.5e8);
    assert!(p.header.death_time_s.is_some());
    assert_eq!(p.deposit.fate, Some(DepositFate::Eroded));
    // A gossan may cap a parent or stand alone.
    MineralBody::form(
        header(42, 1.0),
        DepositKind::IronGossan,
        lens,
        &stack,
        1.0,
        provenance(),
    )
    .unwrap();
}

#[test]
fn child_and_impact_systems_follow_their_physics() {
    let dt = MYR;
    let blanket = |burial: f64, drawdown: f64| MineralSystem::SupergeneBlanket {
        leachable_cu_kg: 1.0e9,
        oxidation_rate_s_inv: 3.17e-14,
        efficiency: 0.5,
        water_table_depth_m: 100.0,
        burial_depth_m: burial,
        drawdown_m_s: drawdown,
        erosion_m_s: 1.0e-12,
    };
    let (kind, kg) = blanket(0.0, 2.0e-12).yield_kg(dt).unwrap();
    assert_eq!(kind, DepositKind::SupergeneCuBlanket);
    let expect = 1.0e9 * 0.5 * (1.0 - (-3.17e-14 * dt).exp());
    assert!((kg - expect).abs() < 1e-6 * expect);
    assert_eq!(blanket(150.0, 2.0e-12).yield_kg(dt).unwrap().1, 0.0);
    assert_eq!(blanket(0.0, 0.0).yield_kg(dt).unwrap().1, 0.0);
    let shock = |p: f64| MineralSystem::ImpactShock {
        target_carbon_kg: 1.0e10,
        conversion: 0.01,
        peak_pressure_pa: p,
        transformation_pressure_pa: 3.0e10,
    };
    assert_eq!(
        shock(1.0e11).yield_kg(dt).unwrap(),
        (DepositKind::ImpactDiamond, 1.0e8)
    );
    assert_eq!(shock(1.0e11).yield_kg(10.0 * dt).unwrap().1, 1.0e8);
    assert_eq!(shock(1.0e10).yield_kg(dt).unwrap().1, 0.0);
    let hydro = |wet: bool| MineralSystem::ImpactHydrothermal {
        melt_mass_kg: 1.0e13,
        melt_heat_j_kg: 1.6e6,
        fluid_heat_j_kg: 1.05e6,
        fluid_density_kg_m3: 1_000.0,
        metal_kg_m3: 0.01,
        water_present: wet,
    };
    let (k, kg) = hydro(true).yield_kg(dt).unwrap();
    assert_eq!(k, DepositKind::ImpactHydrothermalCuZnAu);
    assert!((kg - 1.0e13 * 1.6e6 / 1.05e6 / 1_000.0 * 0.01).abs() < 1e-3);
    assert_eq!(hydro(false).yield_kg(dt).unwrap().1, 0.0);
    let roll = |o2: f64, reduced: bool| MineralSystem::ImpactRollFront {
        darcy_flux_m_s: 1.0e-9,
        cross_section_m2: 1.0e7,
        uranium_kg_m3: 1.0e-4,
        felsic_basement: true,
        reduced_trap: reduced,
        oxygen_pa: o2,
        mobility_oxygen_pa: 212.0,
    };
    let (k, kg) = roll(21_000.0, true).yield_kg(dt).unwrap();
    assert_eq!(k, DepositKind::ImpactBasinU);
    assert!((kg - 1.0e-9 * 1.0e7 * 1.0e-4 * dt).abs() < 1e-6);
    assert_eq!(roll(10.0, true).yield_kg(dt).unwrap().1, 0.0);
    assert_eq!(roll(21_000.0, false).yield_kg(dt).unwrap().1, 0.0);
    // SEDEX: exhalation into an euxinic basin along an active growth fault.
    let sedex = |euxinic: bool| MineralSystem::ForelandBrine {
        flow: BrineFlow {
            permeability_m2: 1.0e-13,
            viscosity_pa_s: 1.0e-3,
            density_kg_m3: 1_100.0,
            gravity_m_s2: 9.81,
            head_drop_m: 800.0,
            path_m: 6.0e5,
        },
        cross_section_m2: 1.0e6,
        metal_kg_m3: 0.01,
        oxidized_brine: true,
        trap: BrineTrap::SeafloorExhalation {
            euxinic_basin: euxinic,
            growth_fault: true,
        },
    };
    let (k, kg) = sedex(true).yield_kg(dt).unwrap();
    assert_eq!(k, DepositKind::Sedex);
    assert!(kg > 0.0);
    assert_eq!(sedex(false).yield_kg(dt).unwrap().1, 0.0);
}

/// The census counts formation, survival, exposure and every fate per kind.
#[test]
fn census_counts_formation_survival_and_fates() {
    let cat = catalog();
    let stack = StrataStack {
        units: vec![unit(17, 100.0), unit(18, 50.0)],
        truncation_index: 2,
    };
    let mut alive = profiled(&cat, 50, DepositKind::PorphyryCuAu, &stack);
    alive.header.birth_time_s = 5.0;
    let mut eroded = profiled(&cat, 51, DepositKind::PorphyryCuAu, &stack);
    let mut gone = stack.clone();
    gone.truncation_index = 0;
    eroded.erode(&gone, 3.0).unwrap();
    let mut subducted = profiled(&cat, 52, DepositKind::Coal, &stack);
    subducted.end(4.0, DepositFate::Subducted);
    let mut permissive = BTreeMap::new();
    permissive.insert(DepositKind::PorphyryCuAu, 7);
    let c = deposit_census(&[alive, eroded, subducted], 2, 4.0, 6.0, &permissive);
    let p = &c.kinds["porphyry_cu_au"];
    assert_eq!(
        (p.formed, p.formed_this_epoch, p.alive, p.eroded),
        (2, 1, 1, 1)
    );
    assert_eq!(p.permissive_cells, 7);
    assert_eq!(p.exposed + p.buried, 1);
    assert!(p.mean_favourability > 0.0);
    assert_eq!(c.kinds["coal"].subducted, 1);
    assert_eq!(c.kinds.len(), DepositKind::ALL.len());
    assert_eq!(c.totals.formed, 3);
    assert_eq!(c.kinds["impact_diamond"].formed, 0);
}

/// Formation-link-only observations never list a wonder, and never fail the registry.
#[test]
fn formation_link_observations_list_no_wonder() {
    let mut m = read_model();
    m.events.push(CausalEvent {
        stable_id: StableId(5),
        kind: "landforms.arc_volcano_formed".into(),
        era: SimEra::DeepTime,
        epoch: 1,
        sim_time_s: 1.0,
        pos_unit: Some([1.0, 0.0, 0.0]),
        causes: vec![],
        payload: serde_json::Value::Null,
    });
    for (i, metrics) in [
        LandformMetrics::VolcanicConstruction {
            edifice_height_m: 2_500.0,
            base_radius_m: 15_000.0,
        },
        LandformMetrics::ImpactExcavation {
            rim_diameter_m: 30_000.0,
            depth_m: 900.0,
        },
        LandformMetrics::AeolianAccumulation {
            erg_area_m2: 1.0e9,
            dune_height_m: 60.0,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let anchor = header(60 + i as u64, 1.0);
        let obs = LandformObservation {
            formation_event: StableId(5),
            metrics,
        };
        m.anchored_payloads.insert(
            anchor.stable_id,
            serde_json::json!({ "landform_observation": obs }),
        );
        m.anchored_headers.push(anchor);
    }
    assert!(
        WonderRegistry::from_read_model(&m)
            .unwrap()
            .wonders
            .is_empty()
    );
}
