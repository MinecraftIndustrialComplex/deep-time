// SPDX-License-Identifier: MPL-2.0
use deeptime_kernel::mesh::{CubedSphere, face_xi_eta_to_dir};
use deeptime_model::{ErrorCode, MaterialCatalog, MaterialId, StableId};
use deeptime_noddy::IntervalValidity;
use deeptime_runtime::{CancelToken, RayonExecutor};
use deeptime_structure::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

fn cat() -> MaterialCatalog {
    let mut c = MaterialCatalog::earthlike_default().unwrap();
    let limestone = c.resolve("limestone").unwrap();
    let shale = c.resolve("shale").unwrap();
    // Verify the stock Earth catalog already carries real competence contrast (D-06).
    assert!(
        c.materials[usize::from(limestone.0)].competence
            > c.materials[usize::from(shale.0)].competence
    );
    c.materials[usize::from(limestone.0)].competence = 48.;
    c.materials[usize::from(shale.0)].competence = 1.;
    c.rebuild_index().unwrap();
    c
}
fn fold(c: &MaterialCatalog) -> FoldEvent {
    FoldEvent {
        layer: c.resolve("limestone").unwrap(),
        matrix: c.resolve("shale").unwrap(),
        thickness_m: 8.,
        initial_amplitude_m: 1.,
        shortening_fraction: 0.15,
        centre_m: [0.; 2],
        axis_azimuth_deg: 0.,
        half_length_m: 1000.,
        half_width_m: 1000.,
        detachment: Detachment {
            base_m: -90.,
            thickness_m: 60.,
        },
    }
}
fn fault(kind: FaultKind) -> FaultEvent {
    FaultEvent {
        kind,
        origin_m: [0., 0., 0.],
        strike_rad: 0.,
        dip_rad: FRAC_PI_2,
        slip_m: 8.,
        detachment: Detachment {
            base_m: -90.,
            thickness_m: 60.,
        },
    }
}
fn dated(i: u64, event: StructuralEvent) -> DatedEvent {
    DatedEvent {
        id: StableId(i),
        time_s: i as f64,
        event,
    }
}
fn bed(base: f64, thickness_m: f64, material: MaterialId) -> StructuralEvent {
    StructuralEvent::Deposition {
        base: Surface {
            elevation_m: base,
            gradient: [0.; 2],
        },
        thickness_m,
        material,
    }
}
fn frame(centre_m: [f64; 3]) -> BodyFrame {
    BodyFrame {
        centre_m,
        strike_rad: 0.,
        dip_rad: 0.,
    }
}
fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} != {b} (tolerance {tol})");
}

#[test]
fn finite_amplitude_fold_satisfies_equations_13_14_28_29() {
    let mut c = cat();
    let f = fold(&c);
    let g = f.compile(&c).unwrap();
    near(g.dominant_wavelength_m, TAU * 8. * 2., 1e-12);
    let r0 = f.initial_amplitude_m / g.dominant_wavelength_m;
    let r = g.amplitude_m / g.wavelength_m;
    let alpha = 16.;
    let arc = |ratio: f64| 1. + (PI * ratio).powi(2);
    let shortening = ((r / r0) * (arc(r) / arc(r0)).powf(alpha)).powf(1. / (2. + alpha));
    near(shortening, 1. / (1. - f.shortening_fraction), 1e-12);
    c.materials[usize::from(f.layer.0)].competence *= 8.;
    near(
        f.compile(&c).unwrap().dominant_wavelength_m / g.dominant_wavelength_m,
        2.,
        1e-14,
    );
    let mut prev = 0.;
    for e in [0., 0.1, 0.2, 0.4, 0.7] {
        let v = FoldEvent {
            shortening_fraction: e,
            detachment: Detachment {
                base_m: -500.,
                thickness_m: 500.,
            },
            ..f
        }
        .compile(&c)
        .unwrap();
        assert!(v.max_limb_dip_rad() > prev && v.max_limb_dip_rad() < FRAC_PI_2);
        if e > 0. {
            assert!(
                v.amplitude_m / v.wavelength_m
                    < f.initial_amplitude_m / v.dominant_wavelength_m * (1. - e).powf(-66.)
            );
        }
        prev = v.max_limb_dip_rad();
    }
    for x in [-25., 25., 75.] {
        assert_eq!(g.forward([x, 0., -95.]).unwrap(), [x, 0., -95.]);
        let q = g.forward([x, 0., -65.]).unwrap();
        near(g.undo(q).unwrap()[2], -65., 1e-12);
    }
}

#[test]
fn detachment_round_trip_and_c1_at_both_contacts_for_all_fault_styles() {
    let kinds = [
        FaultKind::Reverse,
        FaultKind::Normal,
        FaultKind::ListricNormal { basal_heave_m: 12. },
        FaultKind::StrikeSlip,
        FaultKind::Detachment,
    ];
    for kind in kinds {
        let f = FaultEvent {
            dip_rad: 0.7,
            ..fault(kind)
        }
        .compile()
        .unwrap();
        for i in 0..=180 {
            let p = [500., 1., -100. + i as f64 * 0.5];
            let restored = f.undo(f.forward(p).unwrap()).unwrap();
            for j in 0..3 {
                near(restored[j], p[j], 2e-12);
            }
        }
        for contact in [-90., -30.] {
            let h = 1e-4;
            let a = f.forward([500., 1., contact - h]).unwrap();
            let b = f.forward([500., 1., contact]).unwrap();
            let c = f.forward([500., 1., contact + h]).unwrap();
            for i in 0..3 {
                near((b[i] - a[i]) / h, (c[i] - b[i]) / h, 1e-5);
            }
        }
        assert_eq!(f.forward([-500., 1., -10.]).unwrap(), [-500., 1., -10.]);
    }
    let d = fault(FaultKind::Reverse).detachment;
    assert_eq!(
        d.classify_interval(-90., -30.).unwrap(),
        IntervalValidity::InsideRampNeedsRefinement
    );
    assert_eq!(
        d.classify_interval(-95., -90.).unwrap(),
        IntervalValidity::BelowDetachmentUnmodified
    );
    assert_eq!(
        d.classify_interval(-30., 0.).unwrap(),
        IntervalValidity::AboveDetachmentFullAmplitude
    );
}

#[test]
fn younger_cover_claims_material_before_older_fault_and_fold_undo() {
    let c = cat();
    let shale = c.resolve("shale").unwrap();
    let lime = c.resolve("limestone").unwrap();
    let sand = c.resolve("sandstone").unwrap();
    let f = fold(&c);
    let g = f.compile(&c).unwrap();
    let fault = fault(FaultKind::Reverse);
    let fg = fault.compile().unwrap();
    let records = vec![
        dated(1, bed(-200., 200., shale)),
        dated(2, bed(0., 80., lime)),
        dated(3, StructuralEvent::Fold(f)),
        dated(4, StructuralEvent::Fault(fault)),
        dated(
            5,
            StructuralEvent::Unconformity {
                surface: Surface {
                    elevation_m: 0.,
                    gradient: [0.; 2],
                },
            },
        ),
        dated(6, bed(0., 20., sand)),
        dated(
            7,
            StructuralEvent::Tilt {
                pivot_m: [0.; 3],
                strike_rad: 0.,
                angle_rad: 0.05,
            },
        ),
    ];
    let h = StructuralHistory::new(&c, records).unwrap();
    let tilt = |x: f64, z: f64| {
        [
            x * 0.05_f64.cos() - z * 0.05_f64.sin(),
            0.,
            x * 0.05_f64.sin() + z * 0.05_f64.cos(),
        ]
    };
    let mut beneath = Vec::new();
    for i in -80..80 {
        let x = i as f64;
        let z = -0.001;
        let q = fg.undo([x, 0., z]).unwrap();
        let original = g.undo(q).unwrap();
        let material = if original[2] < 0. { shale } else { lime };
        beneath.push(material);
        assert_eq!(
            h.evaluate(tilt(x, z), 7.).unwrap().unwrap().material,
            material
        );
        for z in [0.001, 4., 19.99] {
            let cover = h.evaluate(tilt(x, z), 7.).unwrap().unwrap();
            assert_eq!(cover.material, sand);
            near(cover.formation_point_m[2], z, 3e-14);
        }
        assert!(h.evaluate([x, 0., 0.], 5.).unwrap().is_none());
        assert!(h.evaluate([x, 0., 0.], 4.).unwrap().is_some());
        assert!(h.evaluate(tilt(x, 21.), 7.).unwrap().is_none());
    }
    assert!(beneath.contains(&lime) && beneath.contains(&shale));
}

#[test]
fn restored_ore_lens_and_throw_agree_across_cube_edge_and_reloaded_keyframes() {
    let c = cat();
    let ore = c.resolve("ironstone").unwrap();
    let basement = c.resolve("granite").unwrap();
    let records = vec![
        dated(0, bed(-300., 500., basement)),
        dated(
            1,
            StructuralEvent::Lens {
                frame: frame([0., 0., -10.]),
                half_extents_m: [1000., 1000., 0.25],
                material: ore,
            },
        ),
        dated(2, StructuralEvent::Fault(fault(FaultKind::Reverse))),
    ];
    let h = StructuralHistory::new(&c, records.clone()).unwrap();
    let records: Vec<DatedEvent> =
        serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
    let replay = StructuralHistory::new(&c, records).unwrap();
    let mesh = CubedSphere::new(32, 10_000.).unwrap();
    let basis = TangentFrame::new(&mesh, face_xi_eta_to_dir(0, -1., 0.), [0., 1., 0.]).unwrap();
    let f = fault(FaultKind::Reverse).compile().unwrap();
    for eta in [-0.05, -0.01, 0.01, 0.05] {
        let on = basis.project_face(0, -1., eta, -10.).unwrap();
        let other = basis.project_face(4, 1., eta, -10.).unwrap();
        assert_eq!(on.map(f64::to_bits), other.map(f64::to_bits));
        let expected = if eta > 0. { [0., 0., 8.] } else { [0.; 3] };
        let displaced = f.forward(on).unwrap();
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|i| displaced[i] - on[i]),
            expected
        );
        assert_eq!(f.undo(displaced).unwrap(), on);
        assert_eq!(h.evaluate(on, 1.).unwrap().unwrap().material, ore);
        if eta > 0. {
            assert_eq!(h.evaluate(on, 2.).unwrap().unwrap().material, basement);
        }
        let mut sides = Vec::new();
        for (face, xi) in [(0, -1. + 1e-9), (4, 1. - 1e-9)] {
            let side = basis.project_face(face, xi, eta, displaced[2]).unwrap();
            assert_eq!(h.evaluate(side, 2.).unwrap().unwrap().material, ore);
            assert_eq!(
                replay.evaluate(side, 2.).unwrap(),
                h.evaluate(side, 2.).unwrap()
            );
            assert_eq!(f.undo(side).unwrap()[2], on[2]);
            let (dir, z) = basis.unproject(side).unwrap();
            let again = basis.project(dir, z).unwrap();
            near(again[0], side[0], 2e-11);
            near(again[1], side[1], 2e-11);
            sides.push(side);
        }
        assert!(sides[0][1] * sides[1][1] < 0.);
        near(sides[0][1], -sides[1][1], 1e-11);
        for side in sides {
            near(side[0], on[0], 1e-6);
            near(side[1], on[1], 1e-5);
        }
        for time in [1., 2.] {
            assert_eq!(
                h.evaluate(on, time).unwrap(),
                replay.evaluate(other, time).unwrap()
            );
        }
    }
}

#[test]
fn explicit_executor_preserves_order_bits_and_cancellation() {
    let c = cat();
    let f = fold(&c);
    let h = StructuralHistory::new(
        &c,
        [
            dated(0, bed(-1000., 2000., f.layer)),
            dated(1, StructuralEvent::Fold(f)),
        ],
    )
    .unwrap();
    let points: Vec<_> = (0..2048).map(|i| [i as f64 / 7. - 90., 1., -45.]).collect();
    let expected: Vec<_> = points
        .iter()
        .map(|p| {
            h.evaluate(*p, 3.)
                .unwrap()
                .unwrap()
                .formation_point_m
                .map(f64::to_bits)
        })
        .collect();
    for n in [1, 2, 4, 4] {
        let e = RayonExecutor::new(n).unwrap();
        let token = CancelToken::default();
        let got = h.evaluate_many(&points, 3., &e, &token).unwrap();
        assert_eq!(
            got.into_iter()
                .map(|s| s.unwrap().formation_point_m.map(f64::to_bits))
                .collect::<Vec<_>>(),
            expected
        );
        token.cancel();
        assert!(h.evaluate_many(&points, 3., &e, &token).is_err());
    }
}

#[test]
fn invalid_geometry_catalog_order_and_coordinates_propagate() {
    let c = cat();
    let u = MaterialId(u16::MAX);
    assert_eq!(
        StructuralHistory::new(&c, [dated(1, bed(0., 1., u))])
            .unwrap_err()
            .code,
        ErrorCode::UnknownMaterial
    );
    assert!(
        FoldEvent {
            matrix: u,
            ..fold(&c)
        }
        .compile(&c)
        .is_err()
    );
    assert!(
        FaultEvent {
            slip_m: 50.,
            ..fault(FaultKind::Reverse)
        }
        .compile()
        .is_err()
    );
    assert!(
        fault(FaultKind::Normal)
            .detachment
            .classify_interval(1., -1.)
            .is_err()
    );
    let e = dated(1, bed(0., 1., c.resolve("granite").unwrap()));
    assert!(StructuralHistory::new(&c, [e, e]).is_err());
    assert!(StructuralHistory::new(&c, [e, dated(0, e.event)]).is_err());
    let h = StructuralHistory::new(&c, [e]).unwrap();
    assert!(h.evaluate([f64::NAN, 0., 0.], 1.).is_err());
    assert!(h.evaluate([0.; 3], -1.).is_err());
}

#[test]
fn oblique_throw_through_ramp_and_erosion_matches_on_both_seam_faces() {
    let c = cat();
    let ore = c.resolve("ironstone").unwrap();
    let base = c.resolve("granite").unwrap();
    let cover = c.resolve("shale").unwrap();
    let mut events = vec![dated(0, bed(-300., 400., base))];
    let depths = [-92., -60., -20., -12.];
    for (i, z) in depths.iter().enumerate() {
        events.push(dated(
            i as u64 + 1,
            StructuralEvent::Lens {
                frame: frame([0., 0., *z]),
                half_extents_m: [900., 800., 0.2],
                material: ore,
            },
        ));
    }
    let f = FaultEvent {
        dip_rad: PI / 6.,
        ..fault(FaultKind::Reverse)
    };
    events.extend([
        dated(5, StructuralEvent::Fault(f)),
        dated(
            6,
            StructuralEvent::Unconformity {
                surface: Surface {
                    elevation_m: -15.,
                    gradient: [0.; 2],
                },
            },
        ),
        dated(7, bed(-15., 15., cover)),
    ]);
    let h = StructuralHistory::new(&c, events).unwrap();
    let mesh = CubedSphere::new(32, 10000.).unwrap();
    let basis = TangentFrame::new(&mesh, face_xi_eta_to_dir(0, -1., 0.), [0., 1., 0.]).unwrap();
    let fg = f.compile().unwrap();
    let delta = fg.throw_vector_m();
    for (z, weight) in depths.into_iter().zip([0., 0.5, 1., 1.]) {
        let before = [500., 0., z];
        let after = fg.forward(before).unwrap();
        near(after[0], before[0] + weight * delta[0], 1e-13);
        near(after[2], before[2] + weight * delta[2], 1e-13);
        let eta = (2_f64.sqrt() * after[0] / mesh.radius_m()).atan() / (PI / 4.);
        let a = basis.project_face(0, -1., eta, after[2]).unwrap();
        let b = basis.project_face(4, 1., eta, after[2]).unwrap();
        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits));
        for p in [a, b] {
            let host = h.evaluate(p, 5.).unwrap().unwrap();
            assert_eq!(host.material, ore);
            for (actual, expected) in host.formation_point_m.into_iter().zip(before) {
                near(actual, expected, 1e-12);
            }
            let final_host = h.evaluate(p, 7.).unwrap().unwrap();
            if p[2] >= -15. {
                assert!(h.evaluate(p, 6.).unwrap().is_none());
                assert_eq!(final_host.material, cover);
            } else {
                assert_eq!(final_host, host);
            }
        }
    }
}

#[test]
fn salt_dome_emplacement_has_compact_support_in_its_own_time_frame() {
    let c = cat();
    let marker = c.resolve("halite").unwrap();
    let h = StructuralHistory::new(
        &c,
        [
            dated(0, bed(0., 2., marker)),
            dated(
                1,
                StructuralEvent::Diapir {
                    centre_m: [-5., 3.],
                    radius_m: 20.,
                    rise_m: 5.,
                },
            ),
            dated(2, StructuralEvent::Uplift { rise_m: 3. }),
        ],
    )
    .unwrap();
    assert_eq!(
        h.evaluate([-5., 3., 9.], 2.)
            .unwrap()
            .unwrap()
            .formation_point_m,
        [-5., 3., 1.]
    );
    assert!(h.evaluate([-5., 3., 4.], 2.).unwrap().is_none());
    assert_eq!(
        h.evaluate([15., 3., 4.], 2.)
            .unwrap()
            .unwrap()
            .formation_point_m,
        [15., 3., 1.]
    );
}

#[test]
fn biot_fold_uses_stock_earthlike_competence_without_overrides() {
    // No competence overrides: the contrast comes straight from data/earthlike/rocks.json.
    let c = MaterialCatalog::earthlike_default().unwrap();
    let limestone = c.resolve("limestone").unwrap();
    let shale = c.resolve("shale").unwrap();
    let contrast = f64::from(c.get(limestone).unwrap().competence)
        / f64::from(c.get(shale).unwrap().competence);
    assert!(contrast > 1.0, "stock catalog lost its competence contrast");
    let f = FoldEvent {
        layer: limestone,
        matrix: shale,
        ..fold(&c)
    };
    let g = f.compile(&c).unwrap();
    // Biot (1961); Schmalholz and Mancktelow (2016) eq. 13.
    let scale = (contrast / 6.).cbrt();
    near(g.dominant_wavelength_m, TAU * f.thickness_m * scale, 1e-12);
    near(
        g.wavelength_m,
        g.dominant_wavelength_m * (1. - f.shortening_fraction),
        1e-12,
    );
    // Natural single-layer folds have L/H between 2 and 16 (SM2016, Hudleston and Treagus).
    let aspect = g.dominant_wavelength_m / f.thickness_m;
    assert!((2.0..=16.0).contains(&aspect), "L/H = {aspect}");
    // Eq. 29 with alpha = 4 (R/6)^(2/3) holds at the stock contrast too.
    let alpha = 4. * scale * scale;
    let r0 = f.initial_amplitude_m / g.dominant_wavelength_m;
    let r = g.amplitude_m / g.wavelength_m;
    let arc = |ratio: f64| 1. + (PI * ratio).powi(2);
    let stretch = ((r / r0) * (arc(r) / arc(r0)).powf(alpha)).powf(1. / (2. + alpha));
    near(stretch, 1. / (1. - f.shortening_fraction), 1e-12);
    assert!(g.amplitude_m > f.initial_amplitude_m);
    // The fold inverts exactly through its detachment.
    for x in [-20., 3., 17.] {
        let q = g.forward([x, 0., -50.]).unwrap();
        near(g.undo(q).unwrap()[2], -50., 1e-12);
    }
    // A weaker layer in a stiffer matrix cannot buckle; no silent swap.
    assert!(
        FoldEvent {
            layer: shale,
            matrix: limestone,
            ..f
        }
        .compile(&c)
        .is_err()
    );
}

#[test]
fn positive_tilt_raises_the_right_of_strike() {
    let c = cat();
    let granite = c.resolve("granite").unwrap();
    let angle: f64 = 0.2;
    let h = StructuralHistory::new(
        &c,
        [
            dated(1, bed(-1., 2., granite)),
            dated(
                2,
                StructuralEvent::Tilt {
                    pivot_m: [0.; 3],
                    strike_rad: 0.,
                    angle_rad: angle,
                },
            ),
        ],
    )
    .unwrap();
    // Strike north: east is the right of strike and rises.
    let (sin, cos) = angle.sin_cos();
    let raised = h
        .evaluate([100. * cos, 0., 100. * sin], 2.)
        .unwrap()
        .unwrap();
    assert_eq!(raised.material, granite);
    near(raised.formation_point_m[0], 100., 1e-12);
    near(raised.formation_point_m[2], 0., 1e-12);
    assert!(
        h.evaluate([100. * cos, 0., -100. * sin], 2.)
            .unwrap()
            .is_none()
    );
    assert!(
        h.evaluate([-100. * cos, 0., -100. * sin], 2.)
            .unwrap()
            .is_some()
    );
}

#[test]
fn stacked_unconformities_test_each_surface_in_its_own_restored_frame() {
    let c = cat();
    let granite = c.resolve("granite").unwrap();
    let limestone = c.resolve("limestone").unwrap();
    let h = StructuralHistory::new(
        &c,
        [
            dated(1, bed(-100., 200., granite)),
            dated(
                2,
                StructuralEvent::Unconformity {
                    surface: Surface {
                        elevation_m: 50.,
                        gradient: [0.; 2],
                    },
                },
            ),
            dated(3, StructuralEvent::Uplift { rise_m: 20. }),
            dated(4, bed(70., 10., limestone)),
            dated(
                5,
                StructuralEvent::Unconformity {
                    surface: Surface {
                        elevation_m: 75.,
                        gradient: [0.; 2],
                    },
                },
            ),
        ],
    )
    .unwrap();
    let material = |z: f64| h.evaluate([0., 0., z], 5.).unwrap().map(|s| s.material);
    // Below the first surface only after the younger uplift is undone.
    assert_eq!(material(60.), Some(granite));
    assert_eq!(material(69.9), Some(granite));
    assert_eq!(material(72.), Some(limestone));
    // The younger surface removes the top of the younger bed.
    assert_eq!(material(75.), None);
    assert_eq!(material(78.), None);
    // Before the second unconformity the whole younger bed survives.
    assert_eq!(
        h.evaluate([0., 0., 78.], 4.).unwrap().map(|s| s.material),
        Some(limestone)
    );
}

#[test]
fn nonfinite_parameters_name_the_offending_field() {
    let c = cat();
    let err = FoldEvent {
        axis_azimuth_deg: f64::NAN,
        ..fold(&c)
    }
    .compile(&c)
    .unwrap_err();
    assert!(err.message.contains("azimuth"), "{}", err.message);
    let err = StructuralHistory::new(
        &c,
        [dated(
            1,
            StructuralEvent::Diapir {
                centre_m: [0.; 2],
                radius_m: 10.,
                rise_m: f64::INFINITY,
            },
        )],
    )
    .unwrap_err();
    assert!(err.message.contains("diapir"), "{}", err.message);
    let err = StructuralHistory::new(
        &c,
        [dated(
            1,
            StructuralEvent::Unconformity {
                surface: Surface {
                    elevation_m: 0.,
                    gradient: [f64::NAN, 0.],
                },
            },
        )],
    )
    .unwrap_err();
    assert!(err.message.contains("surface"), "{}", err.message);
}
