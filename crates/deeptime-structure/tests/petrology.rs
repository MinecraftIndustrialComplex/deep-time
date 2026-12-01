// SPDX-License-Identifier: MPL-2.0
use deeptime_kernel::column::{ColumnInput, ColumnModel, ColumnOutput, ColumnParams};
use deeptime_model::{
    ErrorCode, InteriorProfile, MaterialCatalog, MaterialId, PlanetSpec, ProvinceGraph,
    ProvinceNode, StableId,
};
use deeptime_structure::*;
use std::collections::BTreeMap;

const MYR: f64 = 3.15576e13;

fn model() -> ColumnModel {
    let mut body = PlanetSpec::earthlike();
    body.gravity_m_s2 = 4.;
    ColumnModel::new(
        ColumnParams::silicate_from_spec(&body, 373.15).unwrap(),
        vec![],
    )
    .unwrap()
}
fn input(sed: f64) -> ColumnInput {
    ColumnInput {
        sediment_thickness_m: sed,
        felsic_thickness_m: 0.,
        mafic_thickness_m: 7000.,
        thermal_age_myr: 40.,
        mantle_delta_t_k: 0.,
        ice_thickness_m: 0.,
        water_depth_m: 0.,
        extension_channels: BTreeMap::new(),
    }
}
fn sheet() -> ThermalSheet {
    ThermalSheet {
        half_width_m: 100.,
        magma_k: 1573.15,
        country_k: 373.15,
        diffusivity_m2_s: 1e-6,
        latent_heat_over_cp_k: 300.,
    }
}
fn pt(p_gpa: f64, t_c: f64) -> PressureTemperature {
    PressureTemperature {
        pressure_pa: p_gpa * 1e9,
        temperature_k: t_c + 273.15,
    }
}
fn near(a: f64, b: f64, r: f64) {
    assert!((a - b).abs() <= r, "{a} != {b} (tolerance {r})");
}

#[test]
fn jaeger_peak_matches_independent_erf_values_zones_and_diffusion_times() {
    let s = sheet();
    use HornfelsZone::*;
    // Reference values from the Carslaw-Jaeger erf difference, x=a+d,
    // at t=a*x/(k*log((x+a)/(x-a))). d is in units of a.
    for (d, fraction, zone) in [
        (0., 0.5, Pyroxene),
        (0.2, 0.40683687911655386, Pyroxene),
        (0.5, 0.3235576504792666, Hornblende),
        (1., 0.24216399826584972, AlbiteEpidote),
        (4., 0.0967900463215095, SpottedSlate),
    ] {
        let distance = d * s.half_width_m;
        let peak = s.peak_temperature(distance).unwrap();
        near(peak, s.country_k + 1500. * fraction, 1e-8);
        assert_eq!(
            classify(
                PressureTemperature {
                    pressure_pa: 2e8,
                    temperature_k: peak
                },
                Protolith::Mafic,
                true
            )
            .unwrap()
            .facies,
            Facies::Hornfels(zone)
        );
        let t = s.peak_time_s(distance).unwrap();
        if t > 0. {
            for factor in [0.5, 2.] {
                assert!(s.temperature(distance, t * factor).unwrap() < peak);
            }
            let fast = ThermalSheet {
                diffusivity_m2_s: 4e-6,
                ..s
            };
            near(fast.peak_time_s(distance).unwrap(), t / 4., 1e-6);
            near(fast.peak_temperature(distance).unwrap(), peak, 1e-9);
        }
    }
    assert_eq!(s.temperature(1., 0.).unwrap(), s.country_k);
    near(
        s.peak_temperature(1e9).unwrap(),
        s.country_k + 1500. * 0.48394145e-7,
        2e-9,
    );
}

#[test]
fn paired_facies_cover_barrovian_buchan_and_franciscan_paths() {
    use Facies as F;
    use MetamorphicRock as R;
    use Protolith as P;
    for (p, t, facies, rock) in [
        (0.15, 180., F::Zeolite, R::Protolith),
        (0.35, 280., F::PrehnitePumpellyite, R::Slate),
        (0.5, 420., F::Greenschist, R::Phyllite),
        (0.65, 580., F::Amphibolite, R::Schist),
        (0.8, 660., F::Amphibolite, R::Gneiss),
        (0.8, 820., F::Granulite, R::Migmatite),
    ] {
        let a = classify(pt(p, t), P::Pelitic, false).unwrap();
        assert_eq!((a.facies, a.rock, a.attained_pt), (facies, rock, pt(p, t)));
    }
    for (p, t, facies, rock) in [
        (1., 350., F::Blueschist, R::Blueschist),
        (2.5, 540., F::Eclogite, R::Eclogite),
        (0.22, 800., F::Granulite, R::Granulite),
    ] {
        let a = classify(pt(p, t), P::Mafic, false).unwrap();
        assert_eq!((a.facies, a.rock), (facies, rock));
    }
    for (proto, rock) in [
        (P::Carbonate, R::Skarn),
        (P::Pelitic, R::Hornfels),
        (P::QuartzoFeldspathic, R::Quartzite),
    ] {
        assert_eq!(classify(pt(0.18, 550.), proto, true).unwrap().rock, rock);
    }
    assert_eq!(
        classify(pt(0.55, 550.), P::Carbonate, true).unwrap().rock,
        R::Marble
    );
    assert!(
        classify(pt(0.25, 720.), P::Pelitic, false)
            .unwrap()
            .partial_melt
    );
    assert!(
        !classify(pt(0.25, 720.), P::Ultramafic, false)
            .unwrap()
            .partial_melt
    );
}

#[test]
fn lithostatic_pressure_integrates_actual_water_ice_and_solid_column() {
    let mut i = input(800.);
    i.ice_thickness_m = 50.;
    i.water_depth_m = 750.;
    let m = model();
    let col = m.evaluate(&i).unwrap();
    let params = m.params();
    let water_ice = 50. * params.ice_density_kg_m3 + 750. * params.water_density_kg_m3;
    let d = 900.;
    let sample = PressureTemperature::from_column(&col, d).unwrap();
    let top = PressureTemperature::from_column(&col, 0.).unwrap();
    assert_eq!(top.pressure_pa, 4. * water_ice);
    near(
        sample.pressure_pa,
        4. * (water_ice
            + 800. * col.density_profile[2].density_kg_m3
            + 100. * col.density_profile[3].density_kg_m3),
        1e-8,
    );
    assert!(sample.temperature_k > top.temperature_k);
}

fn pulse_fixture() -> (StructuralHistory, MaterialCatalog) {
    let c = MaterialCatalog::earthlike_default().unwrap();
    let shale = c.resolve("shale").unwrap();
    let basalt = c.resolve("basalt").unwrap();
    let bed = |base: f64, thickness_m: f64| StructuralEvent::Deposition {
        base: Surface {
            elevation_m: base,
            gradient: [0.; 2],
        },
        thickness_m,
        material: shale,
    };
    let intrusion = IntrusionEvent {
        material: basalt,
        thermal: sheet(),
        shape: IntrusionShape::Sill {
            half_extents_m: [1000., 1000., 100.],
        },
        frame: BodyFrame {
            centre_m: [0., 0., -101.],
            strike_rad: 0.,
            dip_rad: 0.,
        },
    };
    let events = [
        bed(-500., 520.),
        StructuralEvent::Intrusion(intrusion),
        bed(20., 20.),
        StructuralEvent::Uplift { rise_m: 50. },
    ];
    let h = StructuralHistory::new(
        &c,
        events.into_iter().enumerate().map(|(i, event)| DatedEvent {
            id: StableId(i as u64),
            time_s: i as f64,
            event,
        }),
    )
    .unwrap();
    (h, c)
}

#[test]
fn restored_host_pulses_follow_age_and_burial_without_mixing_pt_maxima() {
    let (h, c) = pulse_fixture();
    let table =
        ProtolithTable::new(&c, [(c.resolve("shale").unwrap(), Protolith::Pelitic)]).unwrap();
    let host = h.evaluate([0., 0., 50.], 3.).unwrap().unwrap();
    assert_eq!(host.contacts.len(), 1);
    assert_eq!(host.contacts[0].margin_distance_m, 1.);
    assert!(
        h.evaluate([0., 0., 75.], 3.)
            .unwrap()
            .unwrap()
            .contacts
            .is_empty()
    );
    assert_eq!(
        h.evaluate([0., 0., 0.], 3.).unwrap().unwrap().material,
        c.resolve("basalt").unwrap()
    );
    let col = model().evaluate(&input(400.)).unwrap();
    let deep = BurialStep {
        time_s: 0.,
        depth_m: 6000.,
        column: &col,
    };
    let shallow = BurialStep {
        time_s: 1. + sheet().peak_time_s(1.).unwrap(),
        depth_m: 0.,
        column: &col,
    };
    let peak_time = shallow.time_s;
    let cold = BurialStep {
        time_s: 1e17,
        depth_m: 0.,
        column: &col,
    };
    let attained = host.metamorphism(&[deep, shallow, cold], &table).unwrap();
    assert_eq!(attained.peak_temperature().unwrap().time_s, peak_time);
    assert_eq!(attained.peak_pressure().unwrap().time_s, 0.);
    assert!(
        attained.observations()[2]
            .assemblage
            .attained_pt
            .temperature_k
            < attained
                .peak_temperature()
                .unwrap()
                .assemblage
                .attained_pt
                .temperature_k
    );
    assert!(
        attained.observations()[0]
            .assemblage
            .attained_pt
            .pressure_pa
            > attained.observations()[1]
                .assemblage
                .attained_pt
                .pressure_pa
    );
    assert!(
        attained.observations()[0]
            .assemblage
            .attained_pt
            .temperature_k
            < attained.observations()[1]
                .assemblage
                .attained_pt
                .temperature_k
    );
    assert_eq!(
        attained.observations()[1]
            .assemblage
            .attained_pt
            .pressure_pa,
        0.
    );
    assert_eq!(
        attained.observations()[1].assemblage.facies,
        Facies::Hornfels(HornfelsZone::Pyroxene)
    );
    assert_eq!(
        host.metamorphism(
            &[BurialStep {
                time_s: -1.,
                depth_m: 4.,
                column: &col
            }],
            &table
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidConfig
    );
}

#[test]
fn intrusion_distances_use_actual_finite_margins_and_blade_spacing() {
    use IntrusionShape::*;
    for shape in [
        Batholith {
            axes_m: [4., 2., 1.],
        },
        Pluton {
            axes_m: [4., 2., 1.],
        },
        LayeredMafic {
            axes_m: [4., 2., 1.],
        },
        Laccolith {
            axes_m: [4., 2., 1.],
        },
    ] {
        assert_eq!(shape.host_distance([0., 0., 0.]).unwrap(), None);
        near(
            shape.host_distance([0., 0., 1.8]).unwrap().unwrap(),
            0.8,
            1e-12,
        );
        near(
            shape.host_distance([5., 0., 0.]).unwrap().unwrap(),
            1.,
            1e-12,
        );
    }
    let dome = Laccolith {
        axes_m: [4., 2., 1.],
    };
    assert_eq!(dome.host_distance([1., 0., -1.]).unwrap(), Some(1.));
    let blades = DikeSwarm {
        half_extents_m: [10., 5., 0.5],
        spacing_m: 2.,
        count: 3,
    };
    for z in [-2., 0., 2.] {
        assert_eq!(blades.host_distance([0., 0., z]).unwrap(), None);
    }
    assert_eq!(blades.host_distance([0., 0., 1.]).unwrap(), Some(0.5));
    assert_eq!(blades.host_distance([0., 0., 4.]).unwrap(), Some(1.5));
    assert_eq!(
        VolcanicNeck {
            radius_m: 2.,
            half_height_m: 4.
        }
        .host_distance([5., 0., 8.])
        .unwrap(),
        Some(5.)
    );
}

fn penrose(age: f64) -> Penrose {
    Penrose {
        seafloor_age_s: age,
        sedimentation_m_s: 10. / MYR,
        igneous_weights: [1., 1., 1., 3., 1.],
        mantle: MantleTectonite::DepletedHarzburgite,
        hydrothermal_timescale_s: MYR,
        water_penetration_m: 4000.,
        connected_porosity_fraction: 0.4,
    }
}
#[test]
fn penrose_age_moho_hydration_and_obduction_preserve_stratigraphy() {
    use CrustLayer as L;
    let model = model();
    for age in [0., 10. * MYR, 100. * MYR] {
        let params = penrose(age);
        let m = params.sedimentation_m_s * age;
        let col = CrustColumn::at_ridge_age(&model, &input(m), params).unwrap();
        if age > 0. {
            assert_eq!(col.sample(m - 1.).unwrap().layer, L::PelagicSediment);
        }
        assert_eq!(f64::from(col.interior.moho_depth_m), m + 7000.);
        for (delta, layer) in [
            (1., L::PillowBasalt),
            (1000., L::SheetedDikes),
            (2000., L::IsotropicGabbro),
            (3000., L::LayeredGabbro),
            (6000., L::MohoTransition),
            (7000., L::Harzburgite),
        ] {
            assert_eq!(col.sample(m + delta).unwrap().layer, layer);
        }
        if age > 0. {
            assert_eq!(
                col.sample(m + 1.).unwrap().altered.unwrap().0,
                Alteration::Spilitization
            );
            assert_eq!(
                col.sample(m + 7000.).unwrap().altered.unwrap().0,
                Alteration::Serpentinization
            );
        } else {
            assert_eq!(col.sample(m + 1.).unwrap().altered, None);
        }
        let sheet = col.obduct(m + 2000., m + 7200., 3100.).unwrap();
        assert_eq!(
            sheet.sample(3100.).unwrap().unwrap().layer,
            L::IsotropicGabbro
        );
        assert_eq!(sheet.sample(-2000.).unwrap().unwrap().layer, L::Harzburgite);
        assert!(sheet.sample(-2100.).unwrap().is_none());
    }
}

#[test]
fn continental_layers_track_profile_moho() {
    use CrustLayer as L;
    let p = InteriorProfile::earth_continental_default();
    let col = CrustColumn::continental(p, 2000., [1., 1., 1.]).unwrap();
    for (z, l) in [
        (0., L::SupracrustalCover),
        (2000., L::UpperBasement),
        (14000., L::MiddleAmphibolite),
        (26000., L::LowerMaficGranulite),
        (38000., L::ContinentalMantle),
    ] {
        assert_eq!(col.sample(z).unwrap().layer, l);
    }
    assert!(col.obduct(0., 12000., 2000.).is_err());
}

#[test]
fn deepest_crustal_unit_ends_exactly_on_the_profile_moho() {
    use CrustLayer as L;
    let p = InteriorProfile::earth_continental_default();
    let moho = f64::from(p.moho_depth_m);
    // Weights whose running sum is inexact in binary floating point.
    for weights in [[0.1, 0.2, 0.3], [0.3, 0.6, 0.1], [1e-3, 1e3, 7.7]] {
        let col = CrustColumn::continental(p, 0., weights).unwrap();
        assert_eq!(
            col.sample(moho.next_down()).unwrap().layer,
            L::LowerMaficGranulite
        );
        assert_eq!(col.sample(moho).unwrap().layer, L::ContinentalMantle);
    }
    assert!(CrustColumn::continental(p, 0., [1., 0., 1.]).is_err());
    assert!(CrustColumn::continental(p, 0., [1., f64::NAN, 1.]).is_err());
}

#[test]
fn province_classification_exports_exactly_the_graph_nodes() {
    use StructuralProvince as P;
    let shield = ProvinceEvidence {
        oceanic_basement: false,
        setting: PlateSetting::Interior,
        crust_thickness_m: 35000.,
        sediment_m: 100.,
        time_since_tectonothermal_event_s: 2000. * MYR,
        shortening: 0.,
        stretch_ratio: 1.,
        arc_volcanic_thickness_m: 0.,
        flood_basalt_thickness_m: 0.,
        flood_basalt_area_m2: 0.,
        volcanic_pulse_duration_s: 0.,
    };
    for (e, k) in [
        (shield, P::Shield),
        (
            ProvinceEvidence {
                sediment_m: 400.,
                ..shield
            },
            P::Platform,
        ),
        (
            ProvinceEvidence {
                crust_thickness_m: 50000.,
                ..shield
            },
            P::Orogen,
        ),
        (
            ProvinceEvidence {
                sediment_m: 6000.,
                ..shield
            },
            P::Basin,
        ),
        (
            ProvinceEvidence {
                stretch_ratio: 1.6,
                time_since_tectonothermal_event_s: 10. * MYR,
                ..shield
            },
            P::ExtendedCrust,
        ),
        (
            ProvinceEvidence {
                flood_basalt_thickness_m: 500.,
                flood_basalt_area_m2: 2e11,
                volcanic_pulse_duration_s: 3. * MYR,
                ..shield
            },
            P::IgneousProvince,
        ),
        (
            ProvinceEvidence {
                oceanic_basement: true,
                ..shield
            },
            P::OceanicCrust,
        ),
        (
            ProvinceEvidence {
                setting: PlateSetting::AccretionaryFront,
                shortening: 0.3,
                ..shield
            },
            P::AccretionaryWedge,
        ),
        (
            ProvinceEvidence {
                setting: PlateSetting::ContinentalMargin,
                sediment_m: 700.,
                ..shield
            },
            P::PassiveMargin,
        ),
        (
            ProvinceEvidence {
                setting: PlateSetting::SubductionUpperPlate,
                arc_volcanic_thickness_m: 400.,
                ..shield
            },
            P::MagmaticArc,
        ),
    ] {
        assert_eq!(e.classify().unwrap(), k);
    }
    let id = StableId(42);
    let node = ProvinceNode {
        stable_id: id,
        centroid_unit: [1., 0., 0.],
        area_m2: 1.,
        mean_elevation_m: 0.,
        arable_fraction: 0.,
        is_ocean: false,
        has_natural_harbor: false,
        mineral_sites: vec![],
    };
    let graph = ProvinceGraph {
        nodes: vec![node],
        edges: vec![],
    };
    assert_eq!(
        classify_graph(&graph, &BTreeMap::from([(id, shield)])).unwrap()[&id],
        P::Shield
    );
    assert!(classify_graph(&graph, &BTreeMap::new()).is_err());
}

#[test]
fn invalid_gravity_temperature_density_and_protolith_report_errors() {
    let c = MaterialCatalog::earthlike_default().unwrap();
    let u = MaterialId(u16::MAX);
    assert!(ProtolithTable::new(&c, [(u, Protolith::Mafic)]).is_err());
    assert_eq!(
        ProtolithTable::new(&c, [])
            .unwrap()
            .get(c.resolve("shale").unwrap())
            .unwrap_err()
            .code,
        ErrorCode::UnknownMaterial
    );
    let mut col: ColumnOutput = model().evaluate(&input(600.)).unwrap();
    col.interior_profile.surface_gravity_m_s2 = -1.;
    assert!(PressureTemperature::from_column(&col, 200.).is_err());
    col.interior_profile.surface_gravity_m_s2 = 4.;
    col.density_profile[0].top_depth_m = 10.;
    assert!(PressureTemperature::from_column(&col, 200.).is_err());
    assert!(
        ThermalSheet {
            magma_k: -5.,
            ..sheet()
        }
        .peak_temperature(2.)
        .is_err()
    );
    assert!(
        ThermalSheet {
            diffusivity_m2_s: 0.,
            ..sheet()
        }
        .peak_temperature(2.)
        .is_err()
    );
    assert!(classify(pt(0.4, -300.), Protolith::Carbonate, false).is_err());
}
