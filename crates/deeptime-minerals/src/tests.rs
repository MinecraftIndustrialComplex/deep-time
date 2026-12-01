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
