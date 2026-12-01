// SPDX-License-Identifier: MPL-2.0
// Allocation-free cubed-sphere raster sampling and terrain hillshade for the map renderer.
//
// Smooth sampling is bilinear between cell centres in equiangular face coordinates (xi, eta)
// over a padded copy of the plane: each face carries a one-cell ghost ring resampled from the
// neighbouring faces at the exact extended positions, so interpolation stays continuous across
// all twelve cube edges and the inner loop is four direct reads. Discrete planes
// (categorical codes, mismatch masks, cyclic angles) are never blended: callers read them with
// nearestCell only, whatever the Smooth toggle says.
//
// Hillshade: each cell gets a surface gradient (east, north) in metres per cell spacing from
// central differences over its four face neighbours (ghost ring across face edges), solved in
// the local tangent plane. Land and ocean floor are shaded separately so the coastline step
// never reads as a cliff. Illumination is the cartographic standard: azimuth 315 deg (NW),
// altitude 45 deg, so the shade multiplier is exactly 1 on flat ground.

import { FACES, faceXiEtaToDir } from "./sphere.js";

const QUARTER_PI = Math.PI / 4;

/** Hillshade illumination: azimuth clockwise from north and altitude above the horizon. */
export const SUN = { azimuthDeg: 315, altitudeDeg: 45 };
const AZ = (SUN.azimuthDeg * Math.PI) / 180;
const ALT = (SUN.altitudeDeg * Math.PI) / 180;
const LE = Math.cos(ALT) * Math.sin(AZ);
const LN = Math.cos(ALT) * Math.cos(AZ);
const LU = Math.sin(ALT);

/**
 * Relief presets: metres of rise per cell spacing that reads as a 45 deg slope (smaller is
 * steeper), and how strongly the shade modulates colour. Ocean floor is deliberately subtle.
 */
export const RELIEF_PRESETS = {
  overlay: { landM: 700, oceanM: 2600, land: 0.85, ocean: 0.5 },
  satellite: { landM: 700, oceanM: 2600, land: 0.7, ocean: 0.35 },
  relief: { landM: 600, oceanM: 1800, land: 1.0, ocean: 0.75 },
};

const ghostMaps = new Map();
const dirTables = new Map();

/**
 * Padded resampling map of a face_res = n plane. Each face gets an (n + 2)^2 grid of cell-centre
 * samples: entries (i + 1, j + 1) for i, j in [-1, n]. Interior entries are the cell itself. Ghost
 * entries (the ring at -1 and n, corners included) are the plane bilinearly resampled at the
 * exact extended position just across the edge, read from the neighbouring face's own cells.
 * Returns { cells: Int32Array(4 per entry), weights: Float64Array(4 per entry), dirs:
 * Float64Array(3 per entry) unit direction of each entry }.
 */
export function ghostMap(n) {
  let g = ghostMaps.get(n);
  if (g) return g;
  const m = n + 2;
  const count = 6 * m * m;
  const cells = new Int32Array(count * 4);
  const weights = new Float64Array(count * 4);
  const dirs = new Float64Array(count * 3);
  const fxe = new Float64Array(3);
  for (let f = 0; f < 6; f++) {
    for (let pj = 0; pj < m; pj++) {
      for (let pi = 0; pi < m; pi++) {
        const e = (f * m + pj) * m + pi;
        const i = pi - 1;
        const j = pj - 1;
        const d = faceXiEtaToDir(f, -1 + ((i + 0.5) * 2) / n, -1 + ((j + 0.5) * 2) / n);
        dirs[e * 3] = d[0];
        dirs[e * 3 + 1] = d[1];
        dirs[e * 3 + 2] = d[2];
        if (i >= 0 && i < n && j >= 0 && j < n) {
          cells.fill((f * n + j) * n + i, e * 4, e * 4 + 4);
          weights[e * 4] = 1;
          continue;
        }
        faceXiEtaInto(d[0], d[1], d[2], fxe);
        const g2 = fxe[0];
        const cx = Math.min(n - 1, Math.max(0, (fxe[1] + 1) * 0.5 * n - 0.5));
        const cy = Math.min(n - 1, Math.max(0, (fxe[2] + 1) * 0.5 * n - 0.5));
        const i0 = Math.min(Math.max(0, n - 2), Math.floor(cx));
        const j0 = Math.min(Math.max(0, n - 2), Math.floor(cy));
        const i1 = Math.min(n - 1, i0 + 1);
        const j1 = Math.min(n - 1, j0 + 1);
        const tx = Math.min(1, cx - i0);
        const ty = Math.min(1, cy - j0);
        cells[e * 4] = (g2 * n + j0) * n + i0;
        cells[e * 4 + 1] = (g2 * n + j0) * n + i1;
        cells[e * 4 + 2] = (g2 * n + j1) * n + i0;
        cells[e * 4 + 3] = (g2 * n + j1) * n + i1;
        weights[e * 4] = (1 - tx) * (1 - ty);
        weights[e * 4 + 1] = tx * (1 - ty);
        weights[e * 4 + 2] = (1 - tx) * ty;
        weights[e * 4 + 3] = tx * ty;
      }
    }
  }
  g = { cells, weights, dirs };
  ghostMaps.set(n, g);
  return g;
}

/**
 * Padded copy of a per-cell plane (see ghostMap) with `channels` interleaved values per cell.
 * Non-finite contributions to a ghost are dropped and the rest renormalised (NaN if none).
 */
export function padPlane(values, n, channels = 1) {
  const g = ghostMap(n);
  const m = n + 2;
  const count = 6 * m * m;
  const out = new Float64Array(count * channels);
  for (let e = 0; e < count; e++) {
    for (let ch = 0; ch < channels; ch++) {
      let s = 0;
      let w = 0;
      for (let k = 0; k < 4; k++) {
        const wk = g.weights[e * 4 + k];
        if (wk === 0) continue;
        const v = values[g.cells[e * 4 + k] * channels + ch];
        if (!Number.isFinite(v)) continue;
        s += v * wk;
        w += wk;
      }
      out[e * channels + ch] = w > 0 ? s / w : NaN;
    }
  }
  return out;
}

/** Unit centre directions of every cell, packed xyz (cached per n). */
export function cellDirs(n) {
  let d = dirTables.get(n);
  if (d) return d;
  d = new Float64Array(6 * n * n * 3);
  for (let f = 0; f < 6; f++) {
    for (let j = 0; j < n; j++) {
      for (let i = 0; i < n; i++) {
        const v = faceXiEtaToDir(f, -1 + ((i + 0.5) * 2) / n, -1 + ((j + 0.5) * 2) / n);
        const o = ((f * n + j) * n + i) * 3;
        d[o] = v[0];
        d[o + 1] = v[1];
        d[o + 2] = v[2];
      }
    }
  }
  dirTables.set(n, d);
  return d;
}

/**
 * Writes [face, xi, eta] of the nonzero direction (x, y, z) into out (length >= 3) without
 * allocating. Same dominant-axis tie rules and clamping as sphere.js dirToFaceXiEta.
 */
export function faceXiEtaInto(x, y, z, out) {
  const ax = Math.abs(x);
  const ay = Math.abs(y);
  const az = Math.abs(z);
  let face;
  if (ax >= ay && ax >= az) face = x >= 0 ? 0 : 1;
  else if (ay >= ax && ay >= az) face = y >= 0 ? 2 : 3;
  else face = z >= 0 ? 4 : 5;
  const F = FACES[face];
  const c = F.center;
  const e = F.e;
  const nn = F.n;
  const dc = x * c[0] + y * c[1] + z * c[2];
  const a = (x * e[0] + y * e[1] + z * e[2]) / dc;
  const b = (x * nn[0] + y * nn[1] + z * nn[2]) / dc;
  const xi = Math.atan(a) / QUARTER_PI;
  const eta = Math.atan(b) / QUARTER_PI;
  out[0] = face;
  out[1] = xi > 1 ? 1 : xi < -1 ? -1 : xi;
  out[2] = eta > 1 ? 1 : eta < -1 ? -1 : eta;
}

/** Plane cell containing face coordinates (xi, eta); identical to sphere.js planeCell. */
export function nearestCell(n, face, xi, eta) {
  const i = Math.min(n - 1, Math.max(0, Math.floor((xi + 1) * 0.5 * n)));
  const j = Math.min(n - 1, Math.max(0, Math.floor((eta + 1) * 0.5 * n)));
  return (face * n + j) * n + i;
}

/**
 * Bilinear sample at (face, xi, eta) of a padded plane from padPlane(values, n). Non-finite
 * corners are dropped and the remaining weights renormalised, but the result is NaN whenever the
 * dominant (nearest) corner is non-finite, so no-data regions keep a crisp edge.
 */
export function bilinear(padded, n, face, xi, eta) {
  const m = n + 2;
  const fx = (xi + 1) * 0.5 * n - 0.5;
  const fy = (eta + 1) * 0.5 * n - 0.5;
  const i0 = Math.floor(fx);
  const j0 = Math.floor(fy);
  const tx = fx - i0;
  const ty = fy - j0;
  const r0 = (face * m + j0 + 1) * m + i0 + 1;
  const r1 = r0 + m;
  const v00 = padded[r0];
  const v10 = padded[r0 + 1];
  const v01 = padded[r1];
  const v11 = padded[r1 + 1];
  const w00 = (1 - tx) * (1 - ty);
  const w10 = tx * (1 - ty);
  const w01 = (1 - tx) * ty;
  const w11 = tx * ty;
  const near = tx < 0.5 ? (ty < 0.5 ? v00 : v01) : ty < 0.5 ? v10 : v11;
  if (!Number.isFinite(near)) return NaN;
  if (Number.isFinite(v00) && Number.isFinite(v10) && Number.isFinite(v01) && Number.isFinite(v11)) {
    return v00 * w00 + v10 * w10 + v01 * w01 + v11 * w11;
  }
  let s = 0;
  let w = 0;
  if (Number.isFinite(v00)) { s += v00 * w00; w += w00; }
  if (Number.isFinite(v10)) { s += v10 * w10; w += w10; }
  if (Number.isFinite(v01)) { s += v01 * w01; w += w01; }
  if (Number.isFinite(v11)) { s += v11 * w11; w += w11; }
  return s / w;
}

/**
 * Bilinear blend at (face, xi, eta) of a padded 3-channel colour plane from
 * padPlane(rgb, n, 3), written into out[o..o + 2]. Used for true-colour planes.
 */
export function bilinearRgbInto(padded, n, face, xi, eta, out, o) {
  const m = n + 2;
  const fx = (xi + 1) * 0.5 * n - 0.5;
  const fy = (eta + 1) * 0.5 * n - 0.5;
  const i0 = Math.floor(fx);
  const j0 = Math.floor(fy);
  const tx = fx - i0;
  const ty = fy - j0;
  const r0 = (face * m + j0 + 1) * m + i0 + 1;
  const c00 = r0 * 3;
  const c10 = c00 + 3;
  const c01 = (r0 + m) * 3;
  const c11 = c01 + 3;
  const w00 = (1 - tx) * (1 - ty);
  const w10 = tx * (1 - ty);
  const w01 = (1 - tx) * ty;
  const w11 = tx * ty;
  for (let c = 0; c < 3; c++) {
    out[o + c] = padded[c00 + c] * w00 + padded[c10 + c] * w10 + padded[c01 + c] * w01 + padded[c11 + c] * w11;
  }
}

/** Unpacks a packed 24-bit sRGB value (r << 16) | (g << 8) | b into out[o..o + 2]. */
export function unpackRgb8Into(v, out, o) {
  out[o] = (v >>> 16) & 255;
  out[o + 1] = (v >>> 8) & 255;
  out[o + 2] = v & 255;
}

/**
 * Hillshade multiplier for a surface whose rise per unit run is (se east, sn north): 1 on flat
 * ground, above 1 on slopes facing the sun, below 1 on slopes facing away. strength 0 disables.
 */
export function hillshadeK(se, sn, strength) {
  const len = Math.sqrt(se * se + sn * sn + 1);
  const lit = Math.max(0, (-se * LE - sn * LN + LU) / len);
  const k = 1 + strength * (lit / LU - 1);
  return k < 0.25 ? 0.25 : k > 1.7 ? 1.7 : k;
}

const sideOf = (v, z, land) => {
  if (!Number.isFinite(v)) return z;
  if (land) return v > 0 ? v : 0;
  return v < 0 ? v : 0;
};

/**
 * Per-cell surface gradient of an elevation plane: Float32Array [east0, north0, east1, ...] in
 * metres of rise per cell spacing (angular spacing pi / (2 n)). Neighbours across face edges are
 * the plane resampled at the exact extended positions (ghostMap). Land cells see ocean
 * neighbours at 0 m and ocean cells see land neighbours at 0 m, so coastlines are not shaded as
 * cliffs.
 */
export function terrainGradient(elev, n) {
  const cells = 6 * n * n;
  const pad = padPlane(elev, n);
  const pdirs = ghostMap(n).dirs;
  const m = n + 2;
  const cellRad = Math.PI / 2 / n;
  const out = new Float32Array(cells * 2);
  for (let f = 0; f < 6; f++) {
    for (let j = 0; j < n; j++) {
      for (let i = 0; i < n; i++) {
        const c = (f * n + j) * n + i;
        const z = elev[c];
        if (!Number.isFinite(z)) continue;
        const land = z >= 0;
        const r = (f * m + j + 1) * m + i + 1;
        const pE = r + 1;
        const pW = r - 1;
        const pN = r + m;
        const pS = r - m;
        const dzx = sideOf(pad[pE], z, land) - sideOf(pad[pW], z, land);
        const dzy = sideOf(pad[pN], z, land) - sideOf(pad[pS], z, land);
        const dx = pdirs[r * 3];
        const dy = pdirs[r * 3 + 1];
        const dz = pdirs[r * 3 + 2];
        // Local east (lon increasing) and north at the cell centre.
        let ex = dz;
        let ez = -dx;
        const el = Math.hypot(ex, ez);
        if (el < 1e-9) { ex = 1; ez = 0; } else { ex /= el; ez /= el; }
        const nx = dy * ez;
        const ny = dz * ex - dx * ez;
        const nz = -dy * ex;
        const tx0 = pdirs[pE * 3] - pdirs[pW * 3];
        const tx1 = pdirs[pE * 3 + 1] - pdirs[pW * 3 + 1];
        const tx2 = pdirs[pE * 3 + 2] - pdirs[pW * 3 + 2];
        const ty0 = pdirs[pN * 3] - pdirs[pS * 3];
        const ty1 = pdirs[pN * 3 + 1] - pdirs[pS * 3 + 1];
        const ty2 = pdirs[pN * 3 + 2] - pdirs[pS * 3 + 2];
        const ax = tx0 * ex + tx2 * ez;
        const ay = tx0 * nx + tx1 * ny + tx2 * nz;
        const bx = ty0 * ex + ty2 * ez;
        const by = ty0 * nx + ty1 * ny + ty2 * nz;
        const det = ax * by - ay * bx;
        if (Math.abs(det) < 1e-15) continue;
        // Gradient G (metres per radian) solves G . t = dz along both neighbour chords.
        const ge = (dzx * by - dzy * ay) / det;
        const gn = (ax * dzy - bx * dzx) / det;
        out[c * 2] = ge * cellRad;
        out[c * 2 + 1] = gn * cellRad;
      }
    }
  }
  return out;
}

/**
 * Per-cell hillshade multiplier (Float32Array, 1 = unshaded) of an elevation plane under a
 * preset from RELIEF_PRESETS. Non-finite cells stay at 1.
 */
export function reliefShade(elev, n, preset = RELIEF_PRESETS.overlay) {
  const g = terrainGradient(elev, n);
  const cells = 6 * n * n;
  const k = new Float32Array(cells);
  for (let c = 0; c < cells; c++) {
    const z = elev[c];
    if (!Number.isFinite(z)) {
      k[c] = 1;
      continue;
    }
    const land = z >= 0;
    const s = land ? preset.landM : preset.oceanM;
    k[c] = hillshadeK(g[c * 2] / s, g[c * 2 + 1] / s, land ? preset.land : preset.ocean);
  }
  return k;
}
