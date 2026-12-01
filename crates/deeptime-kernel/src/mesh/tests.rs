// SPDX-License-Identifier: MPL-2.0
//! Mesh unit tests: areas, handedness, dual topology, stencils, location, transport, restriction.

use super::*;
use std::f64::consts::PI;

const R: f64 = 6_371_000.0;

/// Deterministic splitmix64 stream for test inputs.
fn rand_unit(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

#[test]
fn girard_areas_sum_to_sphere_for_built_meshes() {
    for &n in &[8u32, 16, 32, 48, 64, 96, 128] {
        let m = CubedSphere::new(n, R).unwrap();
        let total: f64 = m.area_m2.iter().sum();
        let exact = 4.0 * PI * R * R;
        let rel = (total - exact).abs() / exact;
        assert!(rel < 1e-12, "N={n}: area rel error {rel:e}");
        assert!(m.area_m2.iter().all(|&a| a > 0.0));
    }
}

#[test]
fn girard_areas_sum_to_sphere_at_256_and_512() {
    for &n in &[256u32, 512] {
        let mut total = 0.0;
        let d = 2.0 / n as f64;
        for face in 0..6 {
            for j in 0..n {
                for i in 0..n {
                    let xi0 = -1.0 + i as f64 * d;
                    let eta0 = -1.0 + j as f64 * d;
                    total += face_rect_area_unit(face, xi0, xi0 + d, eta0, eta0 + d);
                }
            }
        }
        let rel = (total - 4.0 * PI).abs() / (4.0 * PI);
        assert!(rel < 1e-12, "N={n}: area rel error {rel:e}");
    }
}

#[test]
fn unsupported_resolution_and_radius_are_explicit_errors() {
    assert!(CubedSphere::new(12, R).is_err());
    assert!(CubedSphere::new(4, R).is_err());
    assert!(CubedSphere::new(8, -1.0).is_err());
    assert!(CubedSphere::new(8, f64::NAN).is_err());
}

fn assert_right_handed_enu(m: &CubedSphere, c: usize) {
    let (e, no, r) = (m.east[c], m.north[c], m.pos[c]);
    let cr = cross3(e, no);
    for k in 0..3 {
        assert!(
            (cr[k] - r[k]).abs() < 1e-14,
            "east x north != radial at {c}"
        );
    }
    assert!(dot3(e, r).abs() < 1e-14 && dot3(no, r).abs() < 1e-14);
    assert!((norm3(e) - 1.0).abs() < 1e-14 && (norm3(no) - 1.0).abs() < 1e-14);
    // Moving east increases longitude; moving north increases latitude.
    let h = 1e-7;
    let (lat0, lon0) = lat_lon(r);
    let pe = try_normalize3(add3(r, scale3(e, h))).unwrap();
    let pn = try_normalize3(add3(r, scale3(no, h))).unwrap();
    let mut dlon = lat_lon(pe).1 - lon0;
    if dlon > PI {
        dlon -= 2.0 * PI;
    } else if dlon < -PI {
        dlon += 2.0 * PI;
    }
    assert!(dlon > 0.0, "east must increase longitude at cell {c}");
    assert!(
        lat_lon(pn).0 > lat0,
        "north must increase latitude at cell {c}"
    );
}

#[test]
fn tangent_basis_is_right_handed_enu_at_plus_x_and_near_poles() {
    let m = CubedSphere::new(16, R).unwrap();
    // Cell touching +X: east is close to -Z (prograde spin about +Y), north close to +Y.
    let c = m.locate([1.0, 1e-9, 1e-9]).unwrap() as usize;
    assert!(
        m.east[c][2] < -0.99,
        "east at +X must point to -Z: {:?}",
        m.east[c]
    );
    assert!(m.north[c][1] > 0.99);
    // Exactly at +X the analytic basis is east = -Z, north = +Y.
    let (e, no) = tangent_basis([1.0, 0.0, 0.0]).unwrap();
    assert_eq!(e, [0.0, 0.0, -1.0]);
    assert_eq!(no, [0.0, 1.0, 0.0]);
    assert!(tangent_basis([0.0, 1.0, 0.0]).is_err());

    for c in 0..m.cell_count() {
        assert_right_handed_enu(&m, c);
    }
    // The 4 cells touching each pole.
    for pole in [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0]] {
        let mut near: Vec<usize> = (0..m.cell_count()).collect();
        near.sort_by(|&a, &b| dot3(m.pos[b], pole).total_cmp(&dot3(m.pos[a], pole)));
        for &c in &near[..4] {
            assert_right_handed_enu(&m, c);
        }
    }
}

#[test]
fn dual_mesh_topology_and_fixed_width_stencils() {
    for &n in &[8u32, 16, 48] {
        let m = CubedSphere::new(n, R).unwrap();
        let nn = (n * n) as usize;
        assert_eq!(m.cell_count(), 6 * nn);
        assert_eq!(m.vertices.len(), 6 * nn + 2);
        assert_eq!(m.edges.len(), 12 * nn);
        let quads = m.dual.iter().filter(|d| d.len == 4).count();
        let tris = m.dual.iter().filter(|d| d.len == 3).count();
        assert_eq!(quads, 6 * nn - 6);
        assert_eq!(tris, 8);
        let short = m.stencil_len.iter().filter(|&&l| l == 8).count();
        let full = m.stencil_len.iter().filter(|&&l| l == 9).count();
        assert_eq!(short, 24, "N={n}: exactly 24 corner-adjacent cells");
        assert_eq!(short + full, m.cell_count());
        // Stencil symmetry: a in S(b) iff b in S(a).
        for a in 0..m.cell_count() {
            for &b in m.stencil_of(a) {
                assert!(m.stencil_of(b as usize).contains(&(a as u32)));
            }
        }
        // Dual elements are CCW seen from outside.
        for (v, d) in m.dual.iter().enumerate() {
            let c = d.cells();
            let p0 = m.pos[c[0] as usize];
            let p1 = m.pos[c[1] as usize];
            let p2 = m.pos[c[2] as usize];
            let nrm = cross3(sub3(p1, p0), sub3(p2, p0));
            assert!(dot3(nrm, m.vertices[v]) > 0.0, "dual element {v} not CCW");
        }
        // Edge orientation and cell-edge signs are consistent; Euler characteristic 2.
        for (c, (es, ss)) in m.cell_edges.iter().zip(&m.cell_edge_sign).enumerate() {
            for k in 0..4 {
                let e = m.edges[es[k] as usize];
                let owner = if ss[k] > 0.0 { e.cells[0] } else { e.cells[1] };
                assert_eq!(owner as usize, c);
            }
        }
        let euler = m.vertices.len() as i64 - m.edges.len() as i64 + m.cell_count() as i64;
        assert_eq!(euler, 2);
    }
}

#[test]
fn locate_returns_containing_cell() {
    let m = CubedSphere::new(32, R).unwrap();
    for c in 0..m.cell_count() {
        assert_eq!(m.locate(m.pos[c]).unwrap() as usize, c);
    }
    let mut s = 7u64;
    for _ in 0..2000 {
        let d = [
            rand_unit(&mut s) - 0.5,
            rand_unit(&mut s) - 0.5,
            rand_unit(&mut s) - 0.5,
        ];
        let u = try_normalize3(d).unwrap();
        let c = m.locate(u).unwrap() as usize;
        // The located center is never farther than the cell diagonal.
        let ang = geodesic_angle(u, m.pos[c]);
        assert!(
            ang < 1.5 * (2.0 / 32.0) * 0.8,
            "located cell too far: {ang}"
        );
        // No other cell center is substantially closer than the containing one.
        for &nb in m.stencil_of(c) {
            assert!(geodesic_angle(u, m.pos[nb as usize]) > 0.5 * ang - 1e-12);
        }
    }
    assert!(m.locate([0.0, 0.0, 0.0]).is_err());
    assert!(m.locate([f64::NAN, 0.0, 1.0]).is_err());
}

#[test]
fn parallel_transport_preserves_norm_and_round_trips() {
    let m = CubedSphere::new(16, R).unwrap();
    let mut s = 3u64;
    for _ in 0..500 {
        let a = (rand_unit(&mut s) * m.cell_count() as f64) as u32;
        let b = (rand_unit(&mut s) * m.cell_count() as f64) as u32;
        let v = [rand_unit(&mut s) - 0.5, rand_unit(&mut s) - 0.5];
        match m.transport_tangent(a, b, v) {
            Ok(w) => {
                let nv = (v[0] * v[0] + v[1] * v[1]).sqrt();
                let nw = (w[0] * w[0] + w[1] * w[1]).sqrt();
                assert!((nv - nw).abs() < 1e-12 * nv.max(1.0));
                let back = m.transport_tangent(b, a, w).unwrap();
                assert!((back[0] - v[0]).abs() < 1e-12 && (back[1] - v[1]).abs() < 1e-12);
            }
            Err(_) => {
                assert!(dot3(m.pos[a as usize], m.pos[b as usize]) < -1.0 + 1e-9);
            }
        }
    }
    // Along the equator, east stays east.
    let p = dir_from_lat_lon(0.0, 0.0);
    let q = dir_from_lat_lon(0.0, 0.7);
    let (ep, _) = tangent_basis(p).unwrap();
    let (eq, _) = tangent_basis(q).unwrap();
    let moved = parallel_transport(p, q, ep).unwrap();
    for k in 0..3 {
        assert!((moved[k] - eq[k]).abs() < 1e-14);
    }
}

#[test]
fn conservative_restriction_supports_all_pairs() {
    let fines = [8u32, 16, 32, 48, 64, 96, 128];
    for &nf in &fines {
        let m = CubedSphere::new(nf, R).unwrap();
        let vals: Vec<f64> = m
            .pos
            .iter()
            .map(|p| 1.0 + p[0] * 0.3 + p[1] * p[2] * 2.0 + (5.0 * p[0]).sin())
            .collect();
        let fine_total: f64 = vals.iter().zip(&m.area_m2).map(|(v, a)| v * a).sum();
        for &nc in KERNEL_FACE_RES.iter().filter(|&&c| c <= nf) {
            let r = m.restrict_conservative(nc, &vals).unwrap();
            let coarse_total: f64 = r
                .values
                .iter()
                .zip(&r.coarse_area_m2)
                .map(|(v, a)| v * a)
                .sum();
            let rel = (coarse_total - fine_total).abs() / fine_total.abs();
            assert!(rel < 1e-13, "{nf}->{nc}: conservation error {rel:e}");
            let area_total: f64 = r.coarse_area_m2.iter().sum();
            assert!((area_total - 4.0 * PI * R * R).abs() / (4.0 * PI * R * R) < 1e-12);
            let ones = m
                .restrict_conservative(nc, &vec![2.5; m.cell_count()])
                .unwrap();
            assert!(ones.values.iter().all(|v| (v - 2.5).abs() < 1e-13));
        }
        assert!(m.restrict_conservative(nf * 2, &vals).is_err() || nf * 2 > 512);
    }
    // Nested 64 -> 32 equals the 4-child area-weighted mean exactly in structure.
    let m = CubedSphere::new(64, R).unwrap();
    let vals: Vec<f64> = (0..m.cell_count()).map(|c| (c % 7) as f64).collect();
    let r = m.restrict_conservative(32, &vals).unwrap();
    let mc = CubedSphere::new(32, R).unwrap();
    for cc in 0..mc.cell_count() as u32 {
        let (f, i, j) = mc.cell_fij(cc);
        let kids = [
            m.cell_index(f, 2 * i, 2 * j),
            m.cell_index(f, 2 * i + 1, 2 * j),
            m.cell_index(f, 2 * i, 2 * j + 1),
            m.cell_index(f, 2 * i + 1, 2 * j + 1),
        ];
        let (s, a) = kids.iter().fold((0.0, 0.0), |acc, &k| {
            (
                acc.0 + vals[k as usize] * m.area_m2[k as usize],
                acc.1 + m.area_m2[k as usize],
            )
        });
        assert!((r.values[cc as usize] - s / a).abs() < 1e-12);
        assert!((mc.area_m2[cc as usize] - a).abs() / a < 1e-12);
    }
}
