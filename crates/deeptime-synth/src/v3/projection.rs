// SPDX-License-Identifier: MPL-2.0
//! First-class `i64`/`f64` world projections (Decisions D-03, D-12, D-13).
//!
//! Every projection maps an integer block column `(bx, bz)` to a unit direction on the planet
//! using only `i64` arithmetic for the lattice and `f64` for geometry; block coordinates are
//! shifted into face-local or wrap-local integers before they ever become floating point, so a
//! `2,097,152`-block world has the same per-block precision as a `64k` one and no `f32` is
//! involved anywhere.
//!
//! # Frames
//! Projections are defined in the **net frame**: a cube with faces numbered like the
//! `deeptime-live` / `deeptime-core` cubed sphere (`0:+X 1:-X 2:+Y 3:-Y 4:+Z 5:-Z`), whose
//! geographic north pole is `+Y`. `Realization::so3_orientation` rotates the net frame into the
//! **planet frame** in which `ReadModel` planes are indexed: `dir_planet = R(q) * dir_net`.
//!
//! # Cube cross-net (`4s x 3s`)
//! `s = circumference_units / 4`. Block `(bx, bz)` with `bx` wrapping modulo `4s` and
//! `0 <= bz < 3s` lies in tile `(bx / s, bz / s)`:
//!
//! ```text
//!   row 0:  [+Y] [void] [void] [void]
//!   row 1:  [+Z] [ +X ] [ -Z ] [ -X ]   <- equatorial belt, east = +x, wraps in x
//!   row 2:  [-Y] [void] [void] [void]
//! ```
//!
//! Inside a face tile the local fractions `u = (lx + 0.5) / s`, `v = (lz + 0.5) / s` are
//! equiangular face coordinates `xi = 2u - 1`, `eta = 1 - 2v`, i.e. the net face is exactly the
//! planet grid face of the same index when the orientation is the identity. Five cube edges are
//! continuous on the net (three belt joins plus the two cap joins); the x-wrap is a pure
//! translation glue and six cap edges are glued across the void by quarter or half turns. Void
//! cells within `seam_band_width` of a glued edge resolve to their canonical face cell through
//! an exact integer [`CellIsometry`], so band chunks reproduce canonical blocks bit for bit.
//!
//! # Equatorial strip
//! The belt row of the cross-net alone: `bx` wraps modulo `circumference_units`,
//! `-s/2 <= bz < s/2`, and strip block `(bx, bz)` is net block `(bx, bz + 3s/2)`.
//!
//! # Cylindrical (`W x W/2`)
//! `W = circumference_units` spans 360 degrees of longitude and `W/2` rows span 180 degrees of
//! latitude (`-W/4 <= bz < W/4`, north is `-z`), so both block axes cover `2 pi / W` radians and
//! the map is isotropic at the equator. The east-west metric shrinks exactly as `cos(lat)`.

use super::math::{
    add3, asin, atan2, cross3, dot3, mat_vec, norm3, quat_to_matrix, scale3, sin_cos, sub3, tan,
    unit3,
};
use deeptime_model::{
    DeepTimeError, DeepTimeResult, DepthMode, InteriorProfile, ProjectionKind, Realization,
    VerticalBudget,
};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

/// Largest supported circumference (`2^40` blocks keeps every block centre exact in `f64`).
pub const MAX_CIRCUMFERENCE_UNITS: i64 = 1 << 40;

/// Geometry of one cube face: centre, `xi` axis (`e`), `eta` axis (`n`), and cross-net tile.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FaceFrame {
    pub center: [f64; 3],
    pub e: [f64; 3],
    pub n: [f64; 3],
    pub tile: (i64, i64),
}

/// Face table shared by the net frame and the planet grid (same convention as `deeptime-live`).
pub(crate) const FACES: [FaceFrame; 6] = [
    FaceFrame {
        center: [1.0, 0.0, 0.0],
        e: [0.0, 0.0, -1.0],
        n: [0.0, 1.0, 0.0],
        tile: (1, 1),
    },
    FaceFrame {
        center: [-1.0, 0.0, 0.0],
        e: [0.0, 0.0, 1.0],
        n: [0.0, 1.0, 0.0],
        tile: (3, 1),
    },
    FaceFrame {
        center: [0.0, 1.0, 0.0],
        e: [1.0, 0.0, 0.0],
        n: [0.0, 0.0, -1.0],
        tile: (0, 0),
    },
    FaceFrame {
        center: [0.0, -1.0, 0.0],
        e: [1.0, 0.0, 0.0],
        n: [0.0, 0.0, 1.0],
        tile: (0, 2),
    },
    FaceFrame {
        center: [0.0, 0.0, 1.0],
        e: [1.0, 0.0, 0.0],
        n: [0.0, 1.0, 0.0],
        tile: (0, 1),
    },
    FaceFrame {
        center: [0.0, 0.0, -1.0],
        e: [-1.0, 0.0, 0.0],
        n: [0.0, 1.0, 0.0],
        tile: (2, 1),
    },
];

/// Cube face occupying cross-net tile `(col, row)`, if any.
pub fn net_tile_face(col: i64, row: i64) -> Option<u8> {
    FACES
        .iter()
        .position(|f| f.tile == (col, row))
        .map(|i| i as u8)
}

/// Unit centre direction of `ReadModel` cell `c = (face * n + j) * n + i` on an
/// `n`-resolution cubed sphere.
pub fn cell_center_dir(n: u32, c: usize) -> [f64; 3] {
    let n = n as usize;
    let (face, j, i) = (c / (n * n), (c / n) % n, c % n);
    let nf = n as f64;
    let xi = -1.0 + (i as f64 + 0.5) * 2.0 / nf;
    let eta = -1.0 + (j as f64 + 0.5) * 2.0 / nf;
    unit3(face_point(face, xi, eta))
}

/// Unnormalized direction of equiangular face coordinates `(xi, eta)`.
#[inline]
pub(crate) fn face_point(face: usize, xi: f64, eta: f64) -> [f64; 3] {
    let f = &FACES[face];
    let a = tan(xi * FRAC_PI_4);
    let b = tan(eta * FRAC_PI_4);
    add3(add3(f.center, scale3(f.e, a)), scale3(f.n, b))
}

/// Pure-Rust `(face, xi, eta)` of a nonzero direction (`xi, eta in [-1, 1]`), with the same
/// dominant-axis tie rules as `deeptime_live::overlay::dir_to_face_xi_eta`.
pub fn dir_to_face_xi_eta(d: [f64; 3]) -> (usize, f64, f64) {
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    let face = if ax >= ay && ax >= az {
        if d[0] >= 0.0 { 0 } else { 1 }
    } else if ay >= ax && ay >= az {
        if d[1] >= 0.0 { 2 } else { 3 }
    } else if d[2] >= 0.0 {
        4
    } else {
        5
    };
    let f = &FACES[face];
    let dc = dot3(d, f.center);
    let a = dot3(d, f.e) / dc;
    let b = dot3(d, f.n) / dc;
    (
        face,
        (super::math::atan(a) / FRAC_PI_4).clamp(-1.0, 1.0),
        (super::math::atan(b) / FRAC_PI_4).clamp(-1.0, 1.0),
    )
}

/// Quarter-turn rotation of the block lattice. `R90` maps `(x, z) -> (-z, x)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuarterTurn {
    R0,
    R90,
    R180,
    R270,
}

impl QuarterTurn {
    pub const ALL: [QuarterTurn; 4] = [Self::R0, Self::R90, Self::R180, Self::R270];

    fn index(self) -> u8 {
        match self {
            Self::R0 => 0,
            Self::R90 => 1,
            Self::R180 => 2,
            Self::R270 => 3,
        }
    }

    fn from_index(i: u8) -> Self {
        Self::ALL[(i % 4) as usize]
    }

    pub fn degrees(self) -> u32 {
        90 * self.index() as u32
    }

    pub fn inverse(self) -> Self {
        Self::from_index(4 - self.index())
    }

    /// `self` applied after `first`.
    pub fn after(self, first: Self) -> Self {
        Self::from_index(self.index() + first.index())
    }

    /// Conjugation by the `z` mirror (`R90 <-> R270`).
    pub fn mirrored(self) -> Self {
        self.inverse()
    }

    #[inline]
    pub fn apply_i64(self, x: i64, z: i64) -> (i64, i64) {
        match self {
            Self::R0 => (x, z),
            Self::R90 => (-z, x),
            Self::R180 => (-x, -z),
            Self::R270 => (z, -x),
        }
    }

    #[inline]
    pub fn apply_f64(self, x: f64, z: f64) -> (f64, f64) {
        match self {
            Self::R0 => (x, z),
            Self::R90 => (-z, x),
            Self::R180 => (-x, -z),
            Self::R270 => (z, -x),
        }
    }

    /// Integer matrix `[[a, b], [c, d]]` with `(x, z) -> (a x + b z, c x + d z)`.
    pub fn matrix(self) -> [[i64; 2]; 2] {
        let (a, c) = self.apply_i64(1, 0);
        let (b, d) = self.apply_i64(0, 1);
        [[a, b], [c, d]]
    }
}

/// Exact rigid motion of the block lattice: a quarter turn plus a translation, acting on doubled
/// cell-centre coordinates `p2 = (2 bx + 1, 2 bz + 1)` as `p2' = turn(p2) + t2`. Every block maps
/// to exactly one block, no rounding involved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellIsometry {
    pub turn: QuarterTurn,
    pub t2: (i64, i64),
}

impl CellIsometry {
    pub const IDENTITY: Self = Self {
        turn: QuarterTurn::R0,
        t2: (0, 0),
    };

    pub fn translation(dx: i64, dz: i64) -> Self {
        Self {
            turn: QuarterTurn::R0,
            t2: (2 * dx, 2 * dz),
        }
    }

    /// Rotation by `turn` about the lattice corner point `(kx, kz)`.
    pub fn about_corner(turn: QuarterTurn, kx: i64, kz: i64) -> Self {
        let (rx, rz) = turn.apply_i64(2 * kx, 2 * kz);
        Self {
            turn,
            t2: (2 * kx - rx, 2 * kz - rz),
        }
    }

    #[inline]
    pub fn apply(&self, bx: i64, bz: i64) -> (i64, i64) {
        let (px, pz) = self.turn.apply_i64(2 * bx + 1, 2 * bz + 1);
        let (qx, qz) = (px + self.t2.0, pz + self.t2.1);
        ((qx - 1).div_euclid(2), (qz - 1).div_euclid(2))
    }

    /// `self` applied after `first`.
    pub fn after(&self, first: &Self) -> Self {
        let (rx, rz) = self.turn.apply_i64(first.t2.0, first.t2.1);
        Self {
            turn: self.turn.after(first.turn),
            t2: (rx + self.t2.0, rz + self.t2.1),
        }
    }

    pub fn inverse(&self) -> Self {
        let inv = self.turn.inverse();
        let (rx, rz) = inv.apply_i64(self.t2.0, self.t2.1);
        Self {
            turn: inv,
            t2: (-rx, -rz),
        }
    }

    /// Conjugation by the mirror `bz -> mirror_sum - 1 - bz` (doubled: `pz -> 2 mirror_sum - pz`).
    fn mirrored_z(&self, mirror_sum: i64) -> Self {
        // F(p) = D p + f with D = diag(1, -1), f = (0, 2 mirror_sum); F M F = (D R D) p + D (R f + t) + f.
        let f = (0, 2 * mirror_sum);
        let (rfx, rfz) = self.turn.apply_i64(f.0, f.1);
        let (sx, sz) = (rfx + self.t2.0, rfz + self.t2.1);
        Self {
            turn: self.turn.mirrored(),
            t2: (sx + f.0, -sz + f.1),
        }
    }
}

/// Result of resolving a (possibly void or wrapped) block to its canonical face block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeamBandCell {
    pub canonical_bx: i64,
    pub canonical_bz: i64,
    /// Maps the requested block to the canonical block.
    pub isometry: CellIsometry,
    /// Distance in blocks from the glued edge (`0` for blocks already on a face tile).
    pub band_distance: i64,
}

/// One projected block column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    /// Unit direction in the planet frame.
    pub dir_unit: [f64; 3],
    /// Net-frame cube face (`0:+X 1:-X 2:+Y 3:-Y 4:+Z 5:-Z`).
    pub face: u8,
    /// Net-frame equiangular face fraction along the tile `x` axis, in `[0, 1]`.
    pub u_face: f64,
    /// Net-frame equiangular face fraction along the tile `z` axis, in `[0, 1]`.
    pub v_face: f64,
    /// Local metric: rows `(east, north)` in metres, columns `(d/dbx, d/dbz)` per block.
    pub jacobian_m_per_unit: [[f64; 2]; 2],
    pub canonical_bx: i64,
    pub canonical_bz: i64,
    /// Maps the requested block to `(canonical_bx, canonical_bz)`.
    pub isometry: CellIsometry,
}

/// Pinned projection of a `Realization` onto a planet of a given radius.
#[derive(Clone, Debug)]
pub struct WorldProjection {
    realization: Realization,
    radius_m: f64,
    rot: [[f64; 3]; 3],
    /// Cube tile size (`circumference / 4`).
    s: i64,
    seam_band_width: i64,
}

impl WorldProjection {
    pub fn new(realization: Realization, planet_radius_m: f64) -> DeepTimeResult<Self> {
        realization.validate()?;
        if !planet_radius_m.is_finite() || planet_radius_m <= 0.0 {
            return Err(DeepTimeError::invalid_config(
                "planet_radius_m must be finite and > 0",
            ));
        }
        let c = realization.circumference_units;
        if c > MAX_CIRCUMFERENCE_UNITS {
            return Err(DeepTimeError::invalid_config(format!(
                "circumference_units {c} exceeds the supported maximum {MAX_CIRCUMFERENCE_UNITS}"
            )));
        }
        if c % 4 != 0 {
            return Err(DeepTimeError::invalid_config(format!(
                "circumference_units {c} must be divisible by 4"
            )));
        }
        let s = c / 4;
        if matches!(
            realization.projection,
            ProjectionKind::CubeCrossNet | ProjectionKind::EquatorialStrip
        ) && !((s as u64).is_power_of_two() || s % 16 == 0)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "cube face size s = circumference/4 = {s} must be a power of two or a multiple of 16"
            )));
        }
        let q = realization.so3_orientation;
        let qn = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        let rot = quat_to_matrix([q[0] / qn, q[1] / qn, q[2] / qn, q[3] / qn]);
        Ok(Self {
            realization,
            radius_m: planet_radius_m,
            rot,
            s,
            seam_band_width: 0,
        })
    }

    pub fn realization(&self) -> &Realization {
        &self.realization
    }

    pub fn kind(&self) -> ProjectionKind {
        self.realization.projection
    }

    pub fn vertical(&self) -> &VerticalBudget {
        &self.realization.vertical
    }

    pub fn planet_radius_m(&self) -> f64 {
        self.radius_m
    }

    pub fn circumference_units(&self) -> i64 {
        self.realization.circumference_units
    }

    /// Cube tile edge `s = circumference / 4` in blocks.
    pub fn face_size(&self) -> i64 {
        self.s
    }

    /// Nominal horizontal metres per block (`2 pi R / circumference`).
    pub fn meters_per_unit_nominal(&self) -> f64 {
        2.0 * PI * self.radius_m / self.realization.circumference_units as f64
    }

    /// Upper bound of the great-circle angle (rad) spanned by one block along either axis.
    pub fn max_block_angle_rad(&self) -> f64 {
        match self.kind() {
            ProjectionKind::CubeCrossNet | ProjectionKind::EquatorialStrip => {
                FRAC_PI_2 / self.s as f64
            }
            ProjectionKind::Cylindrical => 2.0 * PI / self.realization.circumference_units as f64,
        }
    }

    pub fn seam_band_width(&self) -> i64 {
        self.seam_band_width
    }

    /// Enables resolution of cross-net void blocks within `width` blocks of a glued edge
    /// (`0` disables bands; void blocks are then explicit errors).
    pub fn set_seam_band_width(&mut self, width: i64) -> DeepTimeResult<()> {
        if width < 0 || width > self.s {
            return Err(DeepTimeError::invalid_config(format!(
                "seam band width {width} must lie in [0, {}]",
                self.s
            )));
        }
        if width > 0 && self.kind() != ProjectionKind::CubeCrossNet {
            return Err(DeepTimeError::invalid_config(
                "seam bands exist only for the CubeCrossNet projection",
            ));
        }
        self.seam_band_width = width;
        Ok(())
    }

    /// Valid `bz` range `[z_min, z_max)` of the projection (`bx` wraps).
    pub fn z_range(&self) -> (i64, i64) {
        match self.kind() {
            ProjectionKind::CubeCrossNet => (0, 3 * self.s),
            ProjectionKind::EquatorialStrip => (-self.s / 2, self.s / 2),
            ProjectionKind::Cylindrical => (
                -self.realization.circumference_units / 4,
                self.realization.circumference_units / 4,
            ),
        }
    }

    /// Rotation from the net frame into the planet frame.
    pub fn net_to_planet(&self, d_net: [f64; 3]) -> [f64; 3] {
        mat_vec(&self.rot, d_net)
    }

    /// Planet-frame direction to the net frame.
    pub fn planet_to_net(&self, d_planet: [f64; 3]) -> [f64; 3] {
        super::math::mat_t_vec(&self.rot, d_planet)
    }

    /// Local `(east, north)` tangent basis at a planet-frame unit direction; north follows the
    /// net `+Y` pole. Exactly at a pole, east is defined as the rotated net `+X` axis.
    pub fn local_basis(&self, dir: [f64; 3]) -> ([f64; 3], [f64; 3]) {
        let pole = mat_vec(&self.rot, [0.0, 1.0, 0.0]);
        let e = cross3(pole, dir);
        let east = if norm3(e) < 1e-12 {
            let x = mat_vec(&self.rot, [1.0, 0.0, 0.0]);
            unit3(sub3(x, scale3(dir, dot3(x, dir))))
        } else {
            unit3(e)
        };
        (east, cross3(dir, east))
    }

    /// Resolves `(bx, bz)` to its canonical block using the configured seam band width.
    pub fn canonicalize(&self, bx: i64, bz: i64) -> DeepTimeResult<SeamBandCell> {
        self.seam_band_lookup(bx, bz, self.seam_band_width)
    }

    /// Resolves `(bx, bz)` to its canonical block: x-wrap translation for every projection, plus
    /// the exact quarter/half-turn glue for cross-net void blocks within `band_width` of a
    /// glued edge. Anything else is an explicit error.
    pub fn seam_band_lookup(
        &self,
        bx: i64,
        bz: i64,
        band_width: i64,
    ) -> DeepTimeResult<SeamBandCell> {
        let c = self.realization.circumference_units;
        let (z0, z1) = self.z_range();
        if bz < z0 || bz >= z1 {
            return Err(DeepTimeError::invalid_config(format!(
                "block z {bz} lies outside the projection range [{z0}, {z1})"
            )));
        }
        let bxw = bx.rem_euclid(c);
        let shift = i128::from(bxw) - i128::from(bx);
        let dx = i64::try_from(shift)
            .ok()
            .filter(|d| d.checked_mul(2).is_some())
            .ok_or_else(|| {
                DeepTimeError::invalid_config(format!(
                    "block x {bx} wrap shift {shift} exceeds representable i64 isometry range"
                ))
            })?;
        let wrap = CellIsometry::translation(dx, 0);
        if self.kind() != ProjectionKind::CubeCrossNet {
            return Ok(SeamBandCell {
                canonical_bx: bxw,
                canonical_bz: bz,
                isometry: wrap,
                band_distance: 0,
            });
        }
        let s = self.s;
        let (col, row) = (bxw / s, bz / s);
        if net_tile_face(col, row).is_some() {
            return Ok(SeamBandCell {
                canonical_bx: bxw,
                canonical_bz: bz,
                isometry: wrap,
                band_distance: 0,
            });
        }
        // Void tile: resolve in the north row, mirroring the south row onto it.
        let (glue, dist) = if row == 0 {
            self.north_void_glue(bxw, bz)
        } else {
            let (g, d) = self.north_void_glue(bxw, 3 * s - 1 - bz);
            (g.mirrored_z(3 * s), d)
        };
        if band_width <= 0 || dist > band_width {
            return Err(DeepTimeError::invalid_config(format!(
                "block ({bx}, {bz}) lies in the cross-net void {dist} blocks from the nearest \
                 glued edge (seam band width {band_width})"
            )));
        }
        let mut iso = glue.after(&wrap);
        let (mut cx, cz) = glue.apply(bxw, bz);
        if cx >= c {
            iso = CellIsometry::translation(-c, 0).after(&iso);
            cx -= c;
        }
        debug_assert!(net_tile_face(cx / s, cz / s).is_some());
        if net_tile_face(cx / s, cz / s).is_none() {
            return Err(DeepTimeError::executor_failure(format!(
                "seam glue of ({bx}, {bz}) produced non-face block ({cx}, {cz})"
            )));
        }
        Ok(SeamBandCell {
            canonical_bx: cx,
            canonical_bz: cz,
            isometry: iso,
            band_distance: dist,
        })
    }

    /// Glue isometry and band distance of a north-row void block (`0 <= bz < s`).
    fn north_void_glue(&self, bxw: i64, bz: i64) -> (CellIsometry, i64) {
        let s = self.s;
        let col = bxw / s;
        // Doubled offsets from the relevant cube corner.
        match col {
            1 => {
                // Corner (s, s) shared by +Y, +Z, +X.
                let (ou, ov) = (2 * bxw + 1 - 2 * s, 2 * bz + 1 - 2 * s);
                if ov.abs() <= ou {
                    // Above the +X top edge: +Y content, (u, v) -> (v, -u).
                    (CellIsometry::about_corner(QuarterTurn::R270, s, s), s - bz)
                } else {
                    // Right of the +Y right edge: +X content, (u, v) -> (-v, u).
                    (
                        CellIsometry::about_corner(QuarterTurn::R90, s, s),
                        bxw - s + 1,
                    )
                }
            }
            3 => {
                // Corner (4s, s) shared by -X, +Z (wrapped), +Y (wrapped).
                let (ou, ov) = (2 * bxw + 1 - 8 * s, 2 * bz + 1 - 2 * s);
                if ov.abs() <= ou.abs() {
                    (
                        CellIsometry::about_corner(QuarterTurn::R90, 4 * s, s),
                        s - bz,
                    )
                } else {
                    (
                        CellIsometry::about_corner(QuarterTurn::R270, 4 * s, s),
                        4 * s - bxw,
                    )
                }
            }
            _ => {
                // Above the -Z top edge: +Y rotated by a half turn, (x, z) -> (3s - x, s - z).
                (
                    CellIsometry {
                        turn: QuarterTurn::R180,
                        t2: (6 * s, 2 * s),
                    },
                    s - bz,
                )
            }
        }
    }

    /// Projects block column `(bx, bz)` (block centre) to the sphere.
    pub fn block_to_sphere(&self, bx: i64, bz: i64) -> DeepTimeResult<ProjectedPoint> {
        let cell = self.canonicalize(bx, bz)?;
        let (cx, cz) = (cell.canonical_bx, cell.canonical_bz);
        let (dir, face, u, v, j) = match self.kind() {
            ProjectionKind::CubeCrossNet => self.net_block(cx, cz),
            ProjectionKind::EquatorialStrip => self.net_block(cx, cz + 3 * self.s / 2),
            ProjectionKind::Cylindrical => self.cylindrical_block(cx, cz),
        };
        // Metric of the requested lattice: J_req = J_canon * L, with L the linear part of the
        // requested-to-canonical isometry.
        let l = cell.isometry.turn.matrix();
        let mut jr = [[0.0; 2]; 2];
        for (r, row) in jr.iter_mut().enumerate() {
            for (k, out) in row.iter_mut().enumerate() {
                *out = j[r][0] * l[0][k] as f64 + j[r][1] * l[1][k] as f64;
            }
        }
        Ok(ProjectedPoint {
            dir_unit: dir,
            face,
            u_face: u,
            v_face: v,
            jacobian_m_per_unit: jr,
            canonical_bx: cx,
            canonical_bz: cz,
            isometry: cell.isometry,
        })
    }

    /// Net-frame face coordinates `(u, v) in [0, 1]^2` to a planet-frame unit direction.
    pub fn face_uv_to_dir(&self, face: u8, u: f64, v: f64) -> [f64; 3] {
        let p = face_point(face as usize, 2.0 * u - 1.0, 1.0 - 2.0 * v);
        self.net_to_planet(unit3(p))
    }

    /// Block column whose footprint contains planet direction `dir`: the inverse of
    /// [`Self::block_to_sphere`] up to the block's half-width. For the cube cross-net this is
    /// the canonical net block; for the equatorial strip and the cylinder the periodic `x` is
    /// reduced into `[0, circumference)`.
    pub fn dir_to_block(&self, dir: [f64; 3]) -> (i64, i64) {
        let s = self.s;
        let cell = |t: f64, n: i64| ((t * n as f64).floor() as i64).clamp(0, n - 1);
        match self.kind() {
            ProjectionKind::CubeCrossNet | ProjectionKind::EquatorialStrip => {
                let (face, u, v) = self.dir_to_face_uv(dir);
                let (col, row) = FACES[face as usize].tile;
                let (bx, bz) = (col * s + cell(u, s), row * s + cell(v, s));
                if self.kind() == ProjectionKind::EquatorialStrip {
                    (bx, bz - 3 * s / 2)
                } else {
                    (bx, bz)
                }
            }
            ProjectionKind::Cylindrical => {
                let d = self.planet_to_net(dir);
                let w = self.realization.circumference_units;
                let lon = atan2(d[0], d[2]).rem_euclid(2.0 * PI);
                let lat = asin(d[1].clamp(-1.0, 1.0));
                let bx = ((lon / (2.0 * PI) * w as f64).floor() as i64).rem_euclid(w);
                let bz = (-lat / (2.0 * PI) * w as f64).floor() as i64;
                (bx, bz)
            }
        }
    }

    /// Planet-frame direction to net-frame `(face, u, v)`.
    pub fn dir_to_face_uv(&self, dir: [f64; 3]) -> (u8, f64, f64) {
        let (f, xi, eta) = dir_to_face_xi_eta(self.planet_to_net(dir));
        (f as u8, 0.5 * (xi + 1.0), 0.5 * (1.0 - eta))
    }

    fn tangent_jacobian(
        &self,
        dir: [f64; 3],
        t_x_net: [f64; 3],
        t_z_net: [f64; 3],
    ) -> [[f64; 2]; 2] {
        let (east, north) = self.local_basis(dir);
        let tx = self.net_to_planet(t_x_net);
        let tz = self.net_to_planet(t_z_net);
        [
            [dot3(tx, east), dot3(tz, east)],
            [dot3(tx, north), dot3(tz, north)],
        ]
    }

    #[allow(clippy::type_complexity)]
    fn net_block(&self, bx: i64, bz: i64) -> ([f64; 3], u8, f64, f64, [[f64; 2]; 2]) {
        let s = self.s;
        let (col, row) = (bx / s, bz / s);
        let face = net_tile_face(col, row).expect("canonical block lies on a face tile") as usize;
        let s_f = s as f64;
        let u = ((bx - col * s) as f64 + 0.5) / s_f;
        let v = ((bz - row * s) as f64 + 0.5) / s_f;
        let f = &FACES[face];
        let a = tan((2.0 * u - 1.0) * FRAC_PI_4);
        let b = tan((1.0 - 2.0 * v) * FRAC_PI_4);
        let p = add3(add3(f.center, scale3(f.e, a)), scale3(f.n, b));
        let pn = norm3(p);
        let d = scale3(p, 1.0 / pn);
        let da_dbx = FRAC_PI_2 * (1.0 + a * a) / s_f;
        let db_dbz = -FRAC_PI_2 * (1.0 + b * b) / s_f;
        let proj = |w: [f64; 3]| scale3(sub3(w, scale3(d, dot3(d, w))), self.radius_m / pn);
        let t_x = scale3(proj(f.e), da_dbx);
        let t_z = scale3(proj(f.n), db_dbz);
        let dir = self.net_to_planet(d);
        let j = self.tangent_jacobian(dir, t_x, t_z);
        (dir, face as u8, u, v, j)
    }

    #[allow(clippy::type_complexity)]
    fn cylindrical_block(&self, bx: i64, bz: i64) -> ([f64; 3], u8, f64, f64, [[f64; 2]; 2]) {
        let w = self.realization.circumference_units as f64;
        let step = 2.0 * PI / w;
        let lon = ((bx as f64 + 0.5) / w) * (2.0 * PI);
        let lat = -((bz as f64 + 0.5) / w) * (2.0 * PI);
        let (sl, cl) = sin_cos(lat);
        let (so, co) = sin_cos(lon);
        let d = [cl * so, sl, cl * co];
        let dlon = [cl * co, 0.0, -cl * so];
        let dlat = [-sl * so, cl, -sl * co];
        let t_x = scale3(dlon, step * self.radius_m);
        let t_z = scale3(dlat, -step * self.radius_m);
        let dir = self.net_to_planet(d);
        let j = self.tangent_jacobian(dir, t_x, t_z);
        let (f, xi, eta) = dir_to_face_xi_eta(d);
        (dir, f as u8, 0.5 * (xi + 1.0), 0.5 * (1.0 - eta), j)
    }
}

// ---------------------------------------------------------------------------------------------
// Vertical budget mapping (Decision D-13)
// ---------------------------------------------------------------------------------------------

/// Continuous realized `Y` of a surface elevation (m above sea level): land above sea level at
/// `land_m_per_unit`, bathymetry at `ocean_m_per_unit`. Not clamped to the budget.
pub fn elev_m_to_y(vb: &VerticalBudget, elev_m: f64) -> f64 {
    let sea = vb.sea_level_y as f64;
    if elev_m >= 0.0 {
        sea + elev_m / vb.land_m_per_unit
    } else {
        sea + elev_m / vb.ocean_m_per_unit
    }
}

/// Inverse of [`elev_m_to_y`].
pub fn y_to_elev_m(vb: &VerticalBudget, y: f64) -> f64 {
    let sea = vb.sea_level_y as f64;
    if y >= sea {
        (y - sea) * vb.land_m_per_unit
    } else {
        (y - sea) * vb.ocean_m_per_unit
    }
}

/// Depth below the local solid surface (m) of continuous height `y` in a single radial column
/// (`DepthMode::SingleRadialColumn`). Negative above the surface. `y = min_y` maps to the planet
/// centre. See [`RadialMap`] for the piecewise mapping.
pub fn y_to_depth_below_surface_m(
    vb: &VerticalBudget,
    y: f64,
    surface_elev_m: f64,
    planet_radius_m: f64,
) -> DeepTimeResult<f64> {
    Ok(RadialMap::column(vb, surface_elev_m, planet_radius_m)?.depth_below_surface_m(y))
}

/// Which radial span a [`RadialMap`] covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadialSpan {
    /// Single tall column: surface down to the planet centre at `min_y`.
    Column,
    /// Multi-shell level `S0` (crust + mantle): surface down to the CMB at `min_y`.
    Shell0,
    /// Multi-shell level `S1` (outer core): CMB at `max_y + 1` down to the ICB at `min_y`.
    Shell1,
    /// Multi-shell level `S2` (inner core): ICB at `max_y + 1` down to the centre at `min_y`.
    Shell2,
}

/// Monotone per-column map between realized `Y` and depth below the local solid surface.
///
/// Column / `S0` mapping, top to bottom:
/// 1. above the surface: `land_m_per_unit` (negative depth, air);
/// 2. surface down to sea level (land columns only): `land_m_per_unit`, so sea level sits at the
///    true depth `elevation_m`;
/// 3. a shallow crustal zone of `(sea_level_y - min_y) / 4` blocks at `ocean_m_per_unit`;
/// 4. a compressed deep zone reaching the planet centre (or the CMB for `S0`) at `min_y`.
///
/// `S1` / `S2` map their whole `[min_y, max_y + 1]` range linearly in radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadialMap {
    pub span: RadialSpan,
    /// Continuous `Y` of the local solid surface (clamped into the budget).
    pub surface_y: f64,
    /// Elevation (m) consistent with the clamped `surface_y`.
    pub surface_elev_m: f64,
    land_m: f64,
    ocean_m: f64,
    top_b: f64,
    y_f: f64,
    d_b0: f64,
    d_f: f64,
    deep_m: f64,
    min_y: f64,
    top_y: f64,
    /// Depth below surface at `top_y` / `min_y` for the linear shell spans.
    d_top: f64,
    d_bottom: f64,
}

impl RadialMap {
    /// Single radial column (`DepthMode::SingleRadialColumn`).
    pub fn column(
        vb: &VerticalBudget,
        surface_elev_m: f64,
        planet_radius_m: f64,
    ) -> DeepTimeResult<Self> {
        if vb.depth_mode != DepthMode::SingleRadialColumn {
            return Err(DeepTimeError::invalid_config(
                "RadialMap::column requires DepthMode::SingleRadialColumn; use RadialMap::shell",
            ));
        }
        Self::surface_span(
            vb,
            RadialSpan::Column,
            surface_elev_m,
            planet_radius_m,
            None,
        )
    }

    /// Multi-shell level `shell_level` (`0`, `1`, or `2`; `DepthMode::MultiShell`).
    pub fn shell(
        vb: &VerticalBudget,
        shell_level: u8,
        surface_elev_m: f64,
        profile: &InteriorProfile,
        planet_radius_m: f64,
    ) -> DeepTimeResult<Self> {
        if vb.depth_mode != DepthMode::MultiShell {
            return Err(DeepTimeError::invalid_config(
                "RadialMap::shell requires DepthMode::MultiShell",
            ));
        }
        let (cmb, icb) = interface_depths(profile);
        match shell_level {
            0 => Self::surface_span(
                vb,
                RadialSpan::Shell0,
                surface_elev_m,
                planet_radius_m,
                Some(cmb),
            ),
            1 | 2 => {
                let mut m = Self::surface_span(
                    vb,
                    RadialSpan::Column,
                    surface_elev_m,
                    planet_radius_m,
                    None,
                )?;
                let to_center = planet_radius_m + m.surface_elev_m;
                let (d_top, d_bottom) = if shell_level == 1 {
                    (cmb, icb.min(to_center))
                } else {
                    (icb.min(to_center), to_center)
                };
                m.span = if shell_level == 1 {
                    RadialSpan::Shell1
                } else {
                    RadialSpan::Shell2
                };
                m.d_top = d_top;
                m.d_bottom = d_bottom;
                Ok(m)
            }
            other => Err(DeepTimeError::invalid_config(format!(
                "multi-shell level {other} is not defined (expected 0, 1, or 2)"
            ))),
        }
    }

    fn surface_span(
        vb: &VerticalBudget,
        span: RadialSpan,
        surface_elev_m: f64,
        planet_radius_m: f64,
        bottom_depth_override: Option<f64>,
    ) -> DeepTimeResult<Self> {
        vb.validate()?;
        if !surface_elev_m.is_finite() {
            return Err(DeepTimeError::invalid_config(
                "surface elevation must be finite",
            ));
        }
        let min_y = vb.min_y as f64;
        let top_y = vb.max_y as f64 + 1.0;
        let sea = vb.sea_level_y as f64;
        let surface_y = elev_m_to_y(vb, surface_elev_m).clamp(min_y + 2.0, top_y);
        let elev = y_to_elev_m(vb, surface_y);
        let top_b = surface_y.min(sea);
        let shallow = (0.25 * (sea - min_y)).min(0.5 * (top_b - min_y));
        let y_f = top_b - shallow;
        let d_b0 = (surface_y - top_b) * vb.land_m_per_unit;
        let d_f = d_b0 + shallow * vb.ocean_m_per_unit;
        let bottom = bottom_depth_override.unwrap_or(planet_radius_m + elev);
        let deep_m = (bottom - d_f) / (y_f - min_y);
        if !deep_m.is_finite() || deep_m <= 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "vertical budget cannot reach depth {bottom} m below the surface \
                 (shallow zone already spans {d_f} m)"
            )));
        }
        Ok(Self {
            span,
            surface_y,
            surface_elev_m: elev,
            land_m: vb.land_m_per_unit,
            ocean_m: vb.ocean_m_per_unit,
            top_b,
            y_f,
            d_b0,
            d_f,
            deep_m,
            min_y,
            top_y,
            d_top: 0.0,
            d_bottom: bottom,
        })
    }

    /// Depth below the local solid surface (m) at continuous height `y` (clamped to the budget).
    pub fn depth_below_surface_m(&self, y: f64) -> f64 {
        let y = y.clamp(self.min_y, self.top_y);
        match self.span {
            RadialSpan::Shell1 | RadialSpan::Shell2 => {
                let t = (self.top_y - y) / (self.top_y - self.min_y);
                self.d_top + t * (self.d_bottom - self.d_top)
            }
            RadialSpan::Column | RadialSpan::Shell0 => {
                if y >= self.surface_y || y > self.top_b {
                    (self.surface_y - y) * self.land_m
                } else if y >= self.y_f {
                    self.d_b0 + (self.top_b - y) * self.ocean_m
                } else {
                    self.d_f + (self.y_f - y) * self.deep_m
                }
            }
        }
    }

    /// Inverse of [`Self::depth_below_surface_m`] (continuous `Y`).
    pub fn y_at_depth(&self, depth_m: f64) -> f64 {
        let y = match self.span {
            RadialSpan::Shell1 | RadialSpan::Shell2 => {
                let t = (depth_m - self.d_top) / (self.d_bottom - self.d_top);
                self.top_y - t * (self.top_y - self.min_y)
            }
            RadialSpan::Column | RadialSpan::Shell0 => {
                if depth_m <= self.d_b0 {
                    self.surface_y - depth_m / self.land_m
                } else if depth_m <= self.d_f {
                    self.top_b - (depth_m - self.d_b0) / self.ocean_m
                } else {
                    self.y_f - (depth_m - self.d_f) / self.deep_m
                }
            }
        };
        y.clamp(self.min_y, self.top_y)
    }

    /// Radius from the planet centre (m) at continuous height `y`.
    pub fn radius_m(&self, y: f64, planet_radius_m: f64) -> f64 {
        planet_radius_m + self.surface_elev_m - self.depth_below_surface_m(y)
    }
}

/// `(cmb, icb)` depths with the same monotone guards as `InteriorProfile::sample_at_depth`.
pub(crate) fn interface_depths(p: &InteriorProfile) -> (f64, f64) {
    let (_, _, cmb, icb) = guarded_interfaces(p);
    (cmb, icb)
}

/// `(moho, lab, cmb, icb)` with the guards of `InteriorProfile::sample_at_depth`.
pub(crate) fn guarded_interfaces(p: &InteriorProfile) -> (f64, f64, f64, f64) {
    let moho = p.moho_depth_m as f64;
    let lab = (p.lab_depth_m as f64).max(moho + 1_000.0);
    let cmb = (p.cmb_depth_m as f64).max(lab + 10_000.0);
    let icb = (p.icb_depth_m as f64).max(cmb + 10_000.0);
    (moho, lab, cmb, icb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::math::angle_between;

    fn net(c: i64) -> WorldProjection {
        WorldProjection::new(Realization::orbis_mega(c), 6_371_000.0).unwrap()
    }

    #[test]
    fn validation_rejects_bad_circumference_and_band() {
        assert!(WorldProjection::new(Realization::orbis_mega(4 * 1000 + 2), 6.371e6).is_err());
        // s = 1000 is neither a power of two nor a multiple of 16.
        assert!(WorldProjection::new(Realization::orbis_mega(4000), 6.371e6).is_err());
        assert!(WorldProjection::new(Realization::orbis_mega(4 * 1008), 6.371e6).is_ok());
        assert!(WorldProjection::new(Realization::orbis_mega(65_536), -1.0).is_err());
        let mut p = net(65_536);
        assert!(p.set_seam_band_width(-1).is_err());
        assert!(p.set_seam_band_width(16_385).is_err());
        let mut cyl = WorldProjection::new(Realization::cylindrical_dev(65_536), 6.371e6).unwrap();
        assert!(cyl.set_seam_band_width(8).is_err());
    }

    #[test]
    fn net_faces_match_planet_grid_and_glued_edges_are_continuous() {
        let p = net(65_536);
        let s = p.face_size();
        let step = FRAC_PI_2 / s as f64;
        // Belt, cap, and wrap joins are adjacent on the lattice.
        for &(a, b) in &[
            ((s - 1, s + 7), (s, s + 7)),
            ((2 * s - 1, s + 9), (2 * s, s + 9)),
            ((4 * s - 1, s + 3), (4 * s, s + 3)),
            ((5, s - 1), (5, s)),
            ((5, 2 * s - 1), (5, 2 * s)),
        ] {
            let da = p.block_to_sphere(a.0, a.1).unwrap().dir_unit;
            let db = p.block_to_sphere(b.0, b.1).unwrap().dir_unit;
            let ang = angle_between(da, db);
            assert!(ang < 1.01 * step && ang > 0.5 * step, "{a:?}-{b:?}: {ang}");
        }
        // Each glued edge: the void neighbour across the edge resolves to the block just across
        // the glued seam, i.e. one block away on the sphere.
        let mut p = net(65_536);
        p.set_seam_band_width(32).unwrap();
        for &(face_block, void_block) in &[
            ((s + 40, s), (s + 40, s - 1)),         // +X top -> +Y
            ((s - 1, 40), (s, 40)),                 // +Y right -> +X
            ((2 * s + 40, s), (2 * s + 40, s - 1)), // -Z top -> +Y
            ((3 * s + 40, s), (3 * s + 40, s - 1)), // -X top -> +Y
            ((0, 40), (-1, 40)),                    // +Y left -> -X
            ((s + 40, 2 * s - 1), (s + 40, 2 * s)), // +X bottom -> -Y
            ((2 * s + 40, 2 * s - 1), (2 * s + 40, 2 * s)),
            ((3 * s + 40, 2 * s - 1), (3 * s + 40, 2 * s)),
            ((s - 1, 2 * s + 40), (s, 2 * s + 40)),
        ] {
            let d0 = p
                .block_to_sphere(face_block.0, face_block.1)
                .unwrap()
                .dir_unit;
            let d1 = p
                .block_to_sphere(void_block.0, void_block.1)
                .unwrap()
                .dir_unit;
            let ang = angle_between(d0, d1);
            assert!(
                ang < 1.01 * step && ang > 0.5 * step,
                "{face_block:?}/{void_block:?}: {ang} vs {step}"
            );
        }
    }

    #[test]
    fn identity_orientation_net_face_equals_planet_face() {
        let p = net(65_536);
        let s = p.face_size();
        for face in 0..6u8 {
            let (col, row) = FACES[face as usize].tile;
            let pt = p.block_to_sphere(col * s + s / 3, row * s + s / 5).unwrap();
            assert_eq!(pt.face, face);
            let (f, xi, eta) = dir_to_face_xi_eta(pt.dir_unit);
            assert_eq!(f as u8, face);
            assert!((0.5 * (xi + 1.0) - pt.u_face).abs() < 1e-12);
            assert!((0.5 * (1.0 - eta) - pt.v_face).abs() < 1e-12);
        }
    }

    #[test]
    fn cell_isometry_algebra_is_exact() {
        for turn in QuarterTurn::ALL {
            let iso = CellIsometry::about_corner(turn, 37, -11);
            let inv = iso.inverse();
            for &(x, z) in &[(0, 0), (36, -12), (37, -11), (-500, 900)] {
                let (a, b) = iso.apply(x, z);
                assert_eq!(inv.apply(a, b), (x, z));
                assert_eq!(iso.after(&inv).apply(x, z), (x, z));
            }
            assert_eq!(turn.after(turn.inverse()), QuarterTurn::R0);
        }
        let r90 = CellIsometry::about_corner(QuarterTurn::R90, 0, 0);
        let four = r90.after(&r90).after(&r90).after(&r90);
        assert_eq!(four, CellIsometry::IDENTITY);
        // The cells around a corner rotate into each other.
        assert_eq!(r90.apply(0, 0), (-1, 0));
        assert_eq!(r90.apply(-1, 0), (-1, -1));
    }

    #[test]
    fn radial_map_is_monotone_and_reaches_the_centre() {
        for vb in [
            VerticalBudget::tall_80(),
            VerticalBudget::orbis_radial_191(),
        ] {
            for elev in [-9000.0, -3000.0, 0.0, 250.0, 4800.0] {
                let m = RadialMap::column(&vb, elev, 6_371_000.0).unwrap();
                let mut prev = f64::NEG_INFINITY;
                let mut y = vb.max_y as f64 + 1.0;
                while y >= vb.min_y as f64 {
                    let d = m.depth_below_surface_m(y);
                    assert!(d > prev, "depth must increase downward");
                    let back = m.y_at_depth(d);
                    assert!((back - y).abs() < 1e-6, "inverse at y={y}: {back}");
                    prev = d;
                    y -= 0.5;
                }
                let center = m.depth_below_surface_m(vb.min_y as f64);
                assert!((center - (6_371_000.0 + m.surface_elev_m)).abs() < 1e-3);
                assert!(m.depth_below_surface_m(m.surface_y).abs() < 1e-9);
                if elev > 0.0 {
                    let sea = m.depth_below_surface_m(vb.sea_level_y as f64);
                    assert!((sea - elev).abs() < 1e-6);
                }
            }
        }
        assert!(RadialMap::column(&VerticalBudget::tall_80(), f64::NAN, 6.371e6).is_err());
    }

    #[test]
    fn multishell_levels_partition_the_radius() {
        let mut vb = VerticalBudget::tall_80();
        vb.depth_mode = DepthMode::MultiShell;
        let prof = InteriorProfile::earth_continental_default();
        let r = 6_371_000.0;
        assert!(RadialMap::column(&vb, 0.0, r).is_err());
        assert!(RadialMap::shell(&vb, 3, 0.0, &prof, r).is_err());
        let s0 = RadialMap::shell(&vb, 0, 100.0, &prof, r).unwrap();
        let s1 = RadialMap::shell(&vb, 1, 100.0, &prof, r).unwrap();
        let s2 = RadialMap::shell(&vb, 2, 100.0, &prof, r).unwrap();
        let (lo, hi) = (vb.min_y as f64, vb.max_y as f64 + 1.0);
        assert!((s0.radius_m(lo, r) - s1.radius_m(hi, r)).abs() < 1e-3);
        assert!((s1.radius_m(lo, r) - s2.radius_m(hi, r)).abs() < 1e-3);
        assert!(s2.radius_m(lo, r).abs() < 1e-3);
        assert!((s1.radius_m(hi, r) - (r + 100.0 - prof.cmb_depth_m as f64)).abs() < 1.0);
    }
}
