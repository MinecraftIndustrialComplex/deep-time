// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_model::{
    AdvectionRule, AnchoredHeader, AnchoredKindId, DiffSemantics, FieldCatalog, FieldDType,
    FieldDesc, FieldId, FrameClass, SimEra, SplitMergeRule, StableId, StrataStack,
};
use std::collections::BTreeSet;

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn unit(v: [f64; 3]) -> [f64; 3] {
    v.map(|x| x / dot(v, v).sqrt())
}
fn linear(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] * t.cos() + b[i] * t.sin())
}
fn cross([x, y, z]: [f64; 3], [a, b, c]: [f64; 3]) -> [f64; 3] {
    [y * c - z * b, z * a - x * c, x * b - y * a]
}
fn insert(c: &mut CarrierStore, p: [f64; 3], east: [f64; 3], id: usize) {
    let a = 1000. + (id % 23) as f64 * 31.;
    c.stable_id
        .push(StableId::derive_u64("fixture.carrier", 74, 0, id as u64));
    c.area_m2.push(a);
    c.vol_felsic_m3.push(35000. * a);
    c.vol_mafic_m3.push(0.);
    c.vol_sed_m3.push(0.);
    c.pos_unit.push(p);
    c.tangent_east.push(east);
    c.strata.push(StrataStack::default());
}
fn feature(c: &CarrierStore, index: usize) -> AnchoredRecord {
    AnchoredRecord {
        header: AnchoredHeader {
            stable_id: StableId::derive_u64("fixture.seam", 74, 0, index as u64),
            kind_id: AnchoredKindId(17),
            pos_unit: c.pos_unit[index],
            tangent_east: c.tangent_east[index],
            birth_time_s: 0.,
            death_time_s: None,
            footprint_radius_m: 1.,
            host_carrier_id: c.stable_id[index],
            era: SimEra::DeepTime,
        },
        payload: AnchoredPayload::Binary(vec![1, 2, 3]),
    }
}

const N: usize = 4;
fn cube_cell(p: [f64; 3]) -> usize {
    let axis = (0..3)
        .max_by(|&i, &j| p[i].abs().total_cmp(&p[j].abs()))
        .unwrap();
    let coordinate = |i| {
        let x: f64 = p[i] / p[axis].abs();
        (((x + 1.) * 0.5 * N as f64).floor() as usize).min(N - 1)
    };
    let face = 2 * axis + usize::from(p[axis] < 0.);
    (face * N + coordinate((axis + 1) % 3)) * N + coordinate((axis + 2) % 3)
}

#[test]
fn m0b_gate_5_rigid_continent_and_ancestry_cross_cube_corner() {
    let mut c = CarrierStore::default();
    // Densely cover all six faces so every cell's elevation must reconstruct at every step.
    for axis in 0..3 {
        for sign in [-1., 1.] {
            for i in 0..N * 3 {
                for j in 0..N * 3 {
                    let mut p = [0.; 3];
                    p[axis] = sign;
                    p[(axis + 1) % 3] = 2. * (i as f64 + 0.5) / (N * 3) as f64 - 1.;
                    p[(axis + 2) % 3] = 2. * (j as f64 + 0.5) / (N * 3) as f64 - 1.;
                    let p = unit(p);
                    let id = c.stable_id.len();
                    insert(&mut c, p, unit(cross(p, [0., 0., 1.])), id);
                }
            }
        }
    }
    let corner = unit([1., 1., 1.]);
    let direction = unit([-1., 0., 1.]);
    let axis = cross(corner, direction);
    let start = linear(corner, direction, -0.25);
    let host = c.stable_id.len();
    insert(&mut c, start, axis, host);
    let record = feature(&c, host);
    let ancestry = record.header.host_carrier_id;
    let mut a = AnchoredStore::default();
    a.tables.insert(AnchoredKindId(17), vec![record]);
    let initial_volume = c.rock_volume();
    let first_face = cube_cell(start) / (N * N);
    assert_eq!(first_face, 0);
    let radius = 6_371_000.;
    for step in 1..=50 {
        advect_carriers_and_anchored(
            &mut c,
            &mut a,
            radius,
            1.,
            step as f64,
            &BTreeSet::new(),
            |_| Ok(axis.map(|x| x * 0.01 * radius)),
        )
        .unwrap();
        let reconstructed = c
            .deposit_thickness_ratio(|p| [(cube_cell(p), 1.)], 6 * N * N)
            .unwrap();
        for height in reconstructed {
            assert!((height.expect("covered cell") - 35_000.).abs() < 1.);
        }
        assert!(((c.rock_volume() - initial_volume) / initial_volume).abs() < 1e-12);
        for (&p, &e) in c.pos_unit.iter().zip(&c.tangent_east) {
            assert!(dot(p, e).abs() < 1e-12);
            assert!((dot(e, e) - 1.).abs() < 1e-12);
            assert!((dot(p, p) - 1.).abs() < 1e-12);
        }
        let h = &a.tables[&AnchoredKindId(17)][0].header;
        assert_eq!(h.host_carrier_id, ancestry);
        assert_eq!(h.death_time_s, None);
        assert_eq!(h.pos_unit, c.pos_unit[host]);
        assert_eq!(h.tangent_east, c.tangent_east[host]);
        for (i, &component) in axis.iter().enumerate() {
            assert!(
                (h.pos_unit[i] - linear(corner, direction, step as f64 * 0.01 - 0.25)[i]).abs()
                    < 1e-12
            );
            assert!((h.tangent_east[i] - component).abs() < 1e-12);
        }
    }
    assert_eq!(cube_cell(c.pos_unit[host]) / (N * N), 4);
}

#[test]
fn weighted_p2g_reconstructs_mixed_thickness() {
    let mut c = CarrierStore::default();
    insert(&mut c, [1., 0., 0.], [0., 1., 0.], 0);
    insert(&mut c, [0., 1., 0.], [1., 0., 0.], 1);
    c.vol_felsic_m3 = vec![100., 400.];
    c.area_m2 = vec![10., 20.];
    let result = c
        .deposit_thickness_ratio(
            |p| {
                if p[0] == 1. {
                    [(0, 0.25), (1, 0.75)]
                } else {
                    [(0, 0.75), (1, 0.25)]
                }
            },
            3,
        )
        .unwrap();
    assert_eq!(result, [Some(325. / 17.5), Some(175. / 12.5), None]);
    assert!(c.deposit_thickness_ratio(|_| [(0, 0.1)], 1).is_err());
}

#[test]
fn tangent_extension_transports_and_only_consumed_host_dies() {
    let mut c = CarrierStore::default();
    for id in 0..2 {
        insert(&mut c, [1., 0., 0.], [0., 1., 0.], id);
    }
    let mut catalog = FieldCatalog::core_default();
    let id = catalog
        .register(FieldDesc {
            id: FieldId(800),
            name: "biosphere.drift".into(),
            dtype: FieldDType::Vec3F64,
            si_unit: "m/s".into(),
            frame: FrameClass::Carrier,
            advection: AdvectionRule::TangentVectorParallelTransport,
            split_merge: SplitMergeRule::AreaWeightedMean,
            diff: DiffSemantics::ContinuousSubtract,
            owner_stage: "biosphere".into(),
        })
        .unwrap();
    c.register(&catalog, id, ColumnValues::Vec3F64(c.tangent_east.clone()))
        .unwrap();
    assert!(
        c.register(&catalog, id, ColumnValues::Vec3F32(vec![[0.; 3]; 2]))
            .is_err()
    );
    let mut a = AnchoredStore::default();
    a.tables
        .insert(AnchoredKindId(17), vec![feature(&c, 0), feature(&c, 1)]);
    let consumed = BTreeSet::from([c.stable_id[0]]);
    advect_carriers_and_anchored(&mut c, &mut a, 1., 0.2, 4., &consumed, |_| Ok([0., 0., 1.]))
        .unwrap();
    let tombstone = a.tables[&AnchoredKindId(17)][0].clone();
    assert_eq!(tombstone.header.death_time_s, Some(4.));
    assert_eq!(a.tables[&AnchoredKindId(17)][1].header.death_time_s, None);
    assert_eq!(
        c.columns[&id].values,
        ColumnValues::Vec3F64(c.tangent_east.clone())
    );
    advect_carriers_and_anchored(&mut c, &mut a, 1., 0.2, 5., &BTreeSet::new(), |_| {
        Ok([0., 0., 1.])
    })
    .unwrap();
    assert_eq!(a.tables[&AnchoredKindId(17)][0], tombstone);
    let before = (c.clone(), a.clone());
    assert!(
        advect_carriers_and_anchored(&mut c, &mut a, 1., 0.2, 6., &BTreeSet::new(), |_| Ok(
            [f64::NAN; 3]
        ))
        .is_err()
    );
    assert_eq!((c, a), before);
}

#[test]
fn latitude_loop_parallel_transport_has_analytic_holonomy() {
    // sin(latitude)=1/4. A full turn spins the frame -pi/2 relative to local east.
    let initial = [(15f64).sqrt() / 4., 0., 0.25];
    let east = [0., 1., 0.];
    let north = cross(initial, east);
    let mut c = CarrierStore::default();
    insert(&mut c, initial, east, 0);
    let mut a = AnchoredStore::default();
    advect_carriers_and_anchored(
        &mut c,
        &mut a,
        1.,
        std::f64::consts::TAU,
        std::f64::consts::TAU,
        &BTreeSet::new(),
        |_| Ok([0., 0., 1.]),
    )
    .unwrap();
    for (component, expected) in c.tangent_east[0].iter().zip(north) {
        assert!((component + expected).abs() < 1e-12);
    }
}
