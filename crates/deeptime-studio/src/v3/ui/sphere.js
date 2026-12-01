// SPDX-License-Identifier: MPL-2.0
// Cubed-sphere geometry shared by the map renderer and the failure explorer.
//
// Mirrors deeptime-synth v3 projection.rs: faces 0:+X 1:-X 2:+Y 3:-Y 4:+Z 5:-Z with the
// geographic north pole on +Y, equiangular face coordinates (xi, eta) in [-1, 1], the same
// dominant-axis tie rules, and the plane cell order published by the API:
//   cell = (face * N + j) * N + i, i along xi, j along eta.
// Geographic convention (also used by GET .../locate): lon 0 is +Z, lon +90 deg is +X.

const QUARTER_PI = Math.PI / 4;

/** Face table: centre, xi axis (e), eta axis (n) and cross-net tile (col, row). */
export const FACES = [
  { center: [1, 0, 0], e: [0, 0, -1], n: [0, 1, 0], tile: [1, 1], label: "+X" },
  { center: [-1, 0, 0], e: [0, 0, 1], n: [0, 1, 0], tile: [3, 1], label: "-X" },
  { center: [0, 1, 0], e: [1, 0, 0], n: [0, 0, -1], tile: [0, 0], label: "+Y" },
  { center: [0, -1, 0], e: [1, 0, 0], n: [0, 0, 1], tile: [0, 2], label: "-Y" },
  { center: [0, 0, 1], e: [1, 0, 0], n: [0, 1, 0], tile: [0, 1], label: "+Z" },
  { center: [0, 0, -1], e: [-1, 0, 0], n: [0, 1, 0], tile: [2, 1], label: "-Z" },
];

const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

/** Cube face occupying cross-net tile (col, row), or -1 for a void tile. */
export function netTileFace(col, row) {
  for (let f = 0; f < 6; f++) {
    if (FACES[f].tile[0] === col && FACES[f].tile[1] === row) return f;
  }
  return -1;
}

/** [face, xi, eta] of a nonzero direction. */
export function dirToFaceXiEta(d) {
  const ax = Math.abs(d[0]);
  const ay = Math.abs(d[1]);
  const az = Math.abs(d[2]);
  let face;
  if (ax >= ay && ax >= az) face = d[0] >= 0 ? 0 : 1;
  else if (ay >= ax && ay >= az) face = d[1] >= 0 ? 2 : 3;
  else face = d[2] >= 0 ? 4 : 5;
  const f = FACES[face];
  const dc = dot(d, f.center);
  const a = dot(d, f.e) / dc;
  const b = dot(d, f.n) / dc;
  const clamp = (t) => Math.min(1, Math.max(-1, t));
  return [face, clamp(Math.atan(a) / QUARTER_PI), clamp(Math.atan(b) / QUARTER_PI)];
}

/** Plane cell containing direction d on a face_res = n grid. */
export function planeCell(n, d) {
  const [face, xi, eta] = dirToFaceXiEta(d);
  const i = Math.min(n - 1, Math.max(0, Math.floor((xi + 1) * 0.5 * n)));
  const j = Math.min(n - 1, Math.max(0, Math.floor((eta + 1) * 0.5 * n)));
  return (face * n + j) * n + i;
}

/** Plane cell of face-local cell indices. */
export function cellIndex(n, face, i, j) {
  return (face * n + j) * n + i;
}

/** Unit direction of equiangular (xi, eta) on a face. */
export function faceXiEtaToDir(face, xi, eta) {
  const f = FACES[face];
  const a = Math.tan(xi * QUARTER_PI);
  const b = Math.tan(eta * QUARTER_PI);
  const p = [
    f.center[0] + f.e[0] * a + f.n[0] * b,
    f.center[1] + f.e[1] * a + f.n[1] * b,
    f.center[2] + f.e[2] * a + f.n[2] * b,
  ];
  const len = Math.hypot(p[0], p[1], p[2]);
  return [p[0] / len, p[1] / len, p[2] / len];
}

/** Cross-net face coordinates (u, v) in [0, 1]^2 (v grows southward) to a direction. */
export function faceUvToDir(face, u, v) {
  return faceXiEtaToDir(face, 2 * u - 1, 1 - 2 * v);
}

/** Centre direction of a plane cell. */
export function cellCenterDir(n, cell) {
  const face = Math.floor(cell / (n * n));
  const rem = cell - face * n * n;
  const j = Math.floor(rem / n);
  const i = rem - j * n;
  return faceXiEtaToDir(face, -1 + ((i + 0.5) * 2) / n, -1 + ((j + 0.5) * 2) / n);
}

/** Direction of (lat, lon) in radians. */
export function latLonToDir(lat, lon) {
  const c = Math.cos(lat);
  return [c * Math.sin(lon), Math.sin(lat), c * Math.cos(lon)];
}

/** [lat, lon] in radians of a unit direction (lon in (-pi, pi]). */
export function dirToLatLon(d) {
  return [Math.asin(Math.max(-1, Math.min(1, d[1]))), Math.atan2(d[0], d[2])];
}

export const RAD = Math.PI / 180;
