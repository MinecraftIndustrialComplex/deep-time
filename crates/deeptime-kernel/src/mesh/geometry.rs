// SPDX-License-Identifier: MPL-2.0
//! Equal-angle gnomonic cube-to-sphere geometry, right-handed local tangent bases, exact
//! spherical-excess areas and geodesic parallel transport.
//!
//! # Coordinate conventions (kernel-wide)
//!
//! - The spin axis and geographic north pole are `+Y`. The planet spins prograde about `+Y`
//!   (angular velocity along `+Y`), so geographic east at a point `r` is the direction of
//!   `+Y x r`.
//! - Longitude is `lon = atan2(-z, x)`, so it increases toward geographic east. At `+X`
//!   (`lat = 0`, `lon = 0`) east is `-Z`.
//! - The local tangent basis is the standard right-handed ENU frame:
//!   `east x north = radial`, `north x radial = east`, `radial x east = north`.
//!
//! The Rev 2.0 skeleton (`deeptime-core/src/mesh.rs`) used `lon = atan2(z, x)` with an ENU
//! basis, so its "east" pointed toward decreasing longitude (west of the lon axis) at `+X`.
//! The two halves of the Rev 2.4 wording ("right-handed" and "`east = radial x north`") cannot
//! both hold for the ordered triple `(east, north, radial)`; this module keeps the triple
//! right-handed and fixes the longitude convention instead, which is what removes the bug.

use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::f64::consts::FRAC_PI_4;

#[inline]
pub fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

/// Normalizes `a`, returning `None` for a zero or non-finite vector (never a fabricated axis).
#[inline]
pub fn try_normalize3(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm3(a);
    if n.is_finite() && n > 0.0 {
        Some([a[0] / n, a[1] / n, a[2] / n])
    } else {
        None
    }
}

/// Unit-sphere direction of the equal-angle face coordinates `(xi, eta)` in `[-1, 1]^2`.
///
/// Every face parameterization is right-handed with an outward normal:
/// `d/dxi x d/deta` points away from the sphere center.
#[inline]
pub fn face_xi_eta_to_dir(face: u32, xi: f64, eta: f64) -> [f64; 3] {
    let x = edge_tan(xi);
    let y = edge_tan(eta);
    let raw = face_raw(face, x, y);
    let n = norm3(raw);
    [raw[0] / n, raw[1] / n, raw[2] / n]
}

/// `tan(t * pi / 4)` with the cube edges `t = +-1` mapped to exactly `+-1`.
#[inline]
fn edge_tan(t: f64) -> f64 {
    if t >= 1.0 {
        1.0
    } else if t <= -1.0 {
        -1.0
    } else {
        (t * FRAC_PI_4).tan()
    }
}

#[inline]
fn face_raw(face: u32, x: f64, y: f64) -> [f64; 3] {
    match face {
        0 => [1.0, y, -x],  // +X
        1 => [-1.0, y, x],  // -X
        2 => [x, 1.0, -y],  // +Y (north pole)
        3 => [x, -1.0, y],  // -Y (south pole)
        4 => [x, y, 1.0],   // +Z
        _ => [-x, y, -1.0], // -Z
    }
}

/// Integer cube-lattice key of face coordinates `(a, b)` in `[-n, n]` (so `xi = a / n`).
///
/// Shared cube-edge and cube-corner points map to identical keys from every face, which is how
/// vertices are identified without any floating-point tolerance.
#[inline]
pub(crate) fn face_lattice_key(face: u32, a: i64, b: i64, n: i64) -> [i64; 3] {
    match face {
        0 => [n, b, -a],
        1 => [-n, b, a],
        2 => [a, n, -b],
        3 => [a, -n, b],
        4 => [a, b, n],
        _ => [-a, b, -n],
    }
}

/// Unit direction of a cube-lattice key (each component `k` maps to `tan(k / n * pi / 4)`).
#[inline]
pub(crate) fn lattice_key_to_dir(key: [i64; 3], n: i64) -> [f64; 3] {
    let nf = n as f64;
    let raw = [
        edge_tan(key[0] as f64 / nf),
        edge_tan(key[1] as f64 / nf),
        edge_tan(key[2] as f64 / nf),
    ];
    let len = norm3(raw);
    [raw[0] / len, raw[1] / len, raw[2] / len]
}

/// Maps a unit direction to `(face, xi, eta)` with `xi, eta` in `[-1, 1]`.
///
/// Ties on cube edges resolve deterministically in face order `+X, -X, +Y, -Y, +Z, -Z`.
#[inline]
pub fn dir_to_face_xi_eta(dir: [f64; 3]) -> (u32, f64, f64) {
    let ax = dir[0].abs();
    let ay = dir[1].abs();
    let az = dir[2].abs();
    let (face, x, y) = if ax >= ay && ax >= az {
        if dir[0] >= 0.0 {
            (0, -dir[2] / dir[0], dir[1] / dir[0])
        } else {
            (1, dir[2] / (-dir[0]), dir[1] / (-dir[0]))
        }
    } else if ay >= az {
        if dir[1] >= 0.0 {
            (2, dir[0] / dir[1], -dir[2] / dir[1])
        } else {
            (3, dir[0] / (-dir[1]), dir[2] / (-dir[1]))
        }
    } else if dir[2] >= 0.0 {
        (4, dir[0] / dir[2], dir[1] / dir[2])
    } else {
        (5, -dir[0] / (-dir[2]), dir[1] / (-dir[2]))
    };
    let xi = (x.atan() / FRAC_PI_4).clamp(-1.0, 1.0);
    let eta = (y.atan() / FRAC_PI_4).clamp(-1.0, 1.0);
    (face, xi, eta)
}

/// Geocentric `(latitude, longitude)` in radians; see the module docs for the convention.
#[inline]
pub fn lat_lon(dir: [f64; 3]) -> (f64, f64) {
    let lat = dir[1].clamp(-1.0, 1.0).asin();
    let lon = (-dir[2]).atan2(dir[0]);
    (lat, lon)
}

/// Unit direction for geocentric `(latitude, longitude)` in radians.
#[inline]
pub fn dir_from_lat_lon(lat: f64, lon: f64) -> [f64; 3] {
    [lat.cos() * lon.cos(), lat.sin(), -lat.cos() * lon.sin()]
}

/// Right-handed `(east, north)` tangent basis at unit direction `dir` (radial is `dir`).
///
/// Returns an explicit error exactly at the poles, where east is undefined. Cell centers of
/// every supported (even) face resolution lie strictly away from the poles.
pub fn tangent_basis(dir: [f64; 3]) -> DeepTimeResult<([f64; 3], [f64; 3])> {
    // east = +Y x r (direction of prograde spin), north = r x east.
    let raw_east = [dir[2], 0.0, -dir[0]];
    if norm3(raw_east) < 1e-12 {
        return Err(DeepTimeError::invalid_config(format!(
            "tangent basis undefined at pole direction {dir:?}"
        )));
    }
    let east = try_normalize3(raw_east).ok_or_else(|| {
        DeepTimeError::invalid_config(format!("non-finite direction {dir:?} for tangent basis"))
    })?;
    let north = cross3(dir, east);
    Ok((east, north))
}

/// Exact solid angle of the spherical triangle `(a, b, c)` of unit vectors
/// (Van Oosterom & Strackee 1983), using edge vectors in the triple product for accuracy on
/// tiny triangles.
#[inline]
pub fn spherical_triangle_area(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let num = dot3(a, cross3(sub3(b, a), sub3(c, a))).abs();
    let den = 1.0 + dot3(a, b) + dot3(b, c) + dot3(c, a);
    2.0 * num.atan2(den)
}

/// Exact solid angle of a great-circle spherical quadrilateral given in cyclic order.
#[inline]
pub fn spherical_quad_area(p0: [f64; 3], p1: [f64; 3], p2: [f64; 3], p3: [f64; 3]) -> f64 {
    spherical_triangle_area(p0, p1, p2) + spherical_triangle_area(p0, p2, p3)
}

/// Exact unit-sphere solid angle of the equal-angle rectangle `[xi0, xi1] x [eta0, eta1]` on
/// `face`. Constant-`xi` and constant-`eta` lines are great circles, so the region is a
/// great-circle quadrilateral and the spherical-excess formula is exact.
#[inline]
pub fn face_rect_area_unit(face: u32, xi0: f64, xi1: f64, eta0: f64, eta1: f64) -> f64 {
    spherical_quad_area(
        face_xi_eta_to_dir(face, xi0, eta0),
        face_xi_eta_to_dir(face, xi1, eta0),
        face_xi_eta_to_dir(face, xi1, eta1),
        face_xi_eta_to_dir(face, xi0, eta1),
    )
}

/// Geodesic angle between unit vectors (robust for tiny and near-antipodal separations).
#[inline]
pub fn geodesic_angle(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm3(cross3(a, b)).atan2(dot3(a, b))
}

/// Parallel-transports the 3D tangent vector `v` (tangent at unit `p`) along the minor great
/// circle from `p` to unit `q`. Errors for (near-)antipodal endpoints, where the geodesic is not
/// unique.
pub fn parallel_transport(p: [f64; 3], q: [f64; 3], v: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    let c = dot3(p, q);
    if c <= -1.0 + 1e-12 {
        return Err(DeepTimeError::invalid_config(
            "parallel transport between antipodal points is undefined",
        ));
    }
    // Rotation taking p to q about axis p x q (Rodrigues, written without normalizing the axis):
    // R v = c v + (k x v) + (k . v) k / (1 + c), with k = p x q.
    let k = cross3(p, q);
    let kxv = cross3(k, v);
    let kdv = dot3(k, v);
    let f = kdv / (1.0 + c);
    Ok([
        c * v[0] + kxv[0] + f * k[0],
        c * v[1] + kxv[1] + f * k[1],
        c * v[2] + kxv[2] + f * k[2],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_parameterizations_are_right_handed_and_outward() {
        for face in 0..6 {
            let h = 1e-6;
            let p = face_xi_eta_to_dir(face, 0.1, -0.2);
            let dxi = sub3(face_xi_eta_to_dir(face, 0.1 + h, -0.2), p);
            let deta = sub3(face_xi_eta_to_dir(face, 0.1, -0.2 + h), p);
            assert!(dot3(cross3(dxi, deta), p) > 0.0, "face {face} not outward");
            let (f2, xi, eta) = dir_to_face_xi_eta(p);
            assert_eq!(f2, face);
            assert!((xi - 0.1).abs() < 1e-13 && (eta + 0.2).abs() < 1e-13);
        }
    }

    #[test]
    fn lat_lon_round_trip() {
        for &(lat, lon) in &[(0.3, 1.2), (-1.1, -2.9), (0.0, 0.0), (1.4, 3.0)] {
            let d = dir_from_lat_lon(lat, lon);
            let (la, lo) = lat_lon(d);
            assert!((la - lat).abs() < 1e-14 && (lo - lon).abs() < 1e-14);
        }
    }
}
