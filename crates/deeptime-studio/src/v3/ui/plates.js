// SPDX-License-Identifier: MPL-2.0
// Plate boundary overlay: turns the stored tectonics.boundary_class codes into thin vector lines.
//
// Codes are the deeptime-tectonics BoundaryClass order: 0 interior, 1 ridge, 2 trench,
// 3 transform, 4 collision orogen, 5 rift. They are categorical, so they are read per cell and
// never blended. Each boundary cell is a node at its cell centre; it links to its four face
// neighbours of the same class (across cube edges too), and to a diagonal neighbour of the same
// class only when no orthogonal path joins them, so a boundary reads as a one-cell-wide line
// instead of a staircase of filled squares. The renderer strokes those links as glowing lines on
// top of whatever layer is shown, so the base layer's pixels are untouched.
//
// tectonics.speed_m_s (optional) grades each boundary cell into slow, moderate and fast thirds
// relative to the fastest boundaries of the snapshot; faster boundaries glow wider and brighter.
// Motion direction comes from the velocity planes (PlateMotionOverlay below).

import { cellDirs } from "./raster.js";
import { faceXiEtaToDir, planeCell } from "./sphere.js";

/** Drawn boundary classes: stored code, label, sRGB, and an optional dash pattern (CSS px). */
export const PLATE_CLASSES = [
  { code: 1, key: "ridge", label: "Ridge", rgb: [255, 122, 26], dash: null },
  { code: 5, key: "rift", label: "Rift", rgb: [255, 78, 46], dash: [5, 3] },
  { code: 2, key: "trench", label: "Trench", rgb: [52, 196, 255], dash: null },
  { code: 3, key: "transform", label: "Transform", rgb: [178, 120, 255], dash: null },
  { code: 4, key: "collision_orogen", label: "Collision orogen", rgb: [255, 190, 58], dash: null },
];

/** Speed grades: 0 slow, 1 moderate (also used when no speed plane is stored), 2 fast. */
export const SPEED_GRADES = 3;

const CLASS_BY_CODE = new Map(PLATE_CLASSES.map((c, k) => [c.code, k]));
const neighbourTables = new Map();
const GRAPHS = new WeakMap();

// Neighbour slots: E, N, W, S, then diagonals NE, NW, SW, SE.
const OFFSETS = [[1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [-1, -1], [1, -1]];
// Orthogonal slots bridging each diagonal slot (NE via E or N, and so on).
const BRIDGES = [[0, 1], [2, 1], [2, 3], [0, 3]];

/**
 * Eight neighbours of every cell of a face_res = n plane: Int32Array(8 per cell) in slot order
 * E, N, W, S, NE, NW, SW, SE. Neighbours across a cube edge are the cells containing the extended
 * position just over the edge. A diagonal slot at a cube corner (where only three faces meet)
 * may name an orthogonal neighbour again; it is -1 when it names the cell itself.
 */
export function neighbourTable(n) {
  let t = neighbourTables.get(n);
  if (t) return t;
  t = new Int32Array(6 * n * n * 8);
  for (let f = 0; f < 6; f++) {
    for (let j = 0; j < n; j++) {
      for (let i = 0; i < n; i++) {
        const c = (f * n + j) * n + i;
        for (let s = 0; s < 8; s++) {
          const ii = i + OFFSETS[s][0];
          const jj = j + OFFSETS[s][1];
          let nb;
          if (ii >= 0 && ii < n && jj >= 0 && jj < n) nb = (f * n + jj) * n + ii;
          else nb = planeCell(n, faceXiEtaToDir(f, -1 + ((ii + 0.5) * 2) / n, -1 + ((jj + 0.5) * 2) / n));
          t[c * 8 + s] = nb === c ? -1 : nb;
        }
      }
    }
  }
  neighbourTables.set(n, t);
  return t;
}

/** Index into PLATE_CLASSES of a stored boundary code, or -1 (interior, unknown, no data). */
export function plateClassOf(code) {
  if (!Number.isFinite(code)) return -1;
  const k = CLASS_BY_CODE.get(Math.round(code));
  return k === undefined ? -1 : k;
}

/**
 * Boundary line graph of a boundary_class plane on face_res = n (cached per plane array).
 * Returns { n, nodes: Int32Array cell ids, cls: Uint8Array class index per node, grade:
 * Uint8Array speed grade per node, dirs: Float64Array xyz per node, links: Int32Array node index
 * pairs, isolated: Int32Array nodes with no link }. `speed` (optional) is the speed_m_s plane.
 */
export function plateGraph(boundary, n, speed = null) {
  let byPlane = GRAPHS.get(boundary);
  const key = speed || boundary;
  if (byPlane && byPlane.key === key && byPlane.n === n) return byPlane.graph;
  const cells = 6 * n * n;
  const nodeOf = new Int32Array(cells).fill(-1);
  const clsOfCell = new Int8Array(cells).fill(-1);
  const nodes = [];
  for (let c = 0; c < cells; c++) {
    const k = plateClassOf(boundary[c]);
    if (k < 0) continue;
    clsOfCell[c] = k;
    nodeOf[c] = nodes.length;
    nodes.push(c);
  }
  const nb = neighbourTable(n);
  const same = (c, slot) => {
    const d = nb[c * 8 + slot];
    return d >= 0 && clsOfCell[d] === clsOfCell[c] ? d : -1;
  };
  const links = [];
  const seen = new Set();
  const degree = new Uint16Array(nodes.length);
  const link = (a, b) => {
    const lo = a < b ? a : b;
    const hi = a < b ? b : a;
    const k = lo * cells + hi;
    if (a === b || seen.has(k)) return;
    seen.add(k);
    links.push(nodeOf[a], nodeOf[b]);
    degree[nodeOf[a]]++;
    degree[nodeOf[b]]++;
  };
  for (const c of nodes) {
    for (let s = 0; s < 4; s++) {
      const d = same(c, s);
      if (d >= 0) link(c, d);
    }
  }
  for (const c of nodes) {
    for (let s = 4; s < 8; s++) {
      const d = same(c, s);
      if (d < 0) continue;
      const [b0, b1] = BRIDGES[s - 4];
      // A same-class orthogonal cell already joins c and d into one line.
      const via0 = same(c, b0);
      const via1 = same(c, b1);
      if ((via0 >= 0 && joined(nb, via0, d)) || (via1 >= 0 && joined(nb, via1, d))) continue;
      link(c, d);
    }
  }
  const grade = new Uint8Array(nodes.length).fill(1);
  if (speed) {
    const sp = nodes.map((c) => Math.abs(speed[c])).filter(Number.isFinite).sort((a, b) => a - b);
    const ref = sp.length ? sp[Math.min(sp.length - 1, Math.floor(0.9 * sp.length))] : 0;
    if (ref > 0) {
      for (let k = 0; k < nodes.length; k++) {
        const v = Math.abs(speed[nodes[k]]);
        grade[k] = !Number.isFinite(v) ? 1 : v < ref / 3 ? 0 : v < (2 * ref) / 3 ? 1 : 2;
      }
    }
  }
  const all = cellDirs(n);
  const dirs = new Float64Array(nodes.length * 3);
  const cls = new Uint8Array(nodes.length);
  const isolated = [];
  for (let k = 0; k < nodes.length; k++) {
    const c = nodes[k];
    dirs[k * 3] = all[c * 3];
    dirs[k * 3 + 1] = all[c * 3 + 1];
    dirs[k * 3 + 2] = all[c * 3 + 2];
    cls[k] = clsOfCell[c];
    if (!degree[k]) isolated.push(k);
  }
  const graph = {
    n, nodes: Int32Array.from(nodes), cls, grade, dirs, links: Int32Array.from(links),
    isolated: Int32Array.from(isolated),
  };
  GRAPHS.set(boundary, { key, n, graph });
  return graph;
}

/** Whether cells a and b are orthogonal (edge-sharing) neighbours. */
function joined(nb, a, b) {
  for (let s = 0; s < 4; s++) if (nb[a * 8 + s] === b) return true;
  return false;
}

// ---------------------------------------------------------------------------------------------
// Plate motion arrows
// ---------------------------------------------------------------------------------------------
//
// tectonics.velocity_east_m_s and tectonics.velocity_north_m_s are the sheet velocity of every
// cell in its local east and north directions. The arrows sample them on a sparse, spherically
// regular latitude and longitude grid (longitude steps widen by 1 / cos(latitude), so arrows keep
// their spacing towards the poles) whose spacing follows the zoom, so they stay about
// ARROW_SPACING_PX apart on screen in every mode. Each arrow is drawn tangent to the sphere at its
// sample point; its length is proportional to the speed in cm/yr (the legend states the scale).

/** Seconds per Julian year and centimetres per metre: m/s to cm/yr. */
export const M_S_TO_CM_YR = 100 * 3.15576e7;
/** Target arrow spacing on screen (CSS px). */
export const ARROW_SPACING_PX = 46;
/** Grid spacings (degrees) the arrow grid snaps to, so it does not shimmer while zooming. */
export const ARROW_STEPS_DEG = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 7.5, 9, 10, 12, 15, 18, 20, 30];
/** Reference speed of the scale arrow (cm/yr) and the share of the grid spacing it spans. */
export const ARROW_REF_CM_YR = 5;
const ARROW_REF_SHARE = 0.55;

/** Grid spacing (degrees) for a view with `degPerUnit` and `px` overlay units per CSS px. */
export function arrowSpacingDeg(degPerUnit, px) {
  const want = ARROW_SPACING_PX * px * degPerUnit;
  for (const s of ARROW_STEPS_DEG) if (s >= want) return s;
  return ARROW_STEPS_DEG[ARROW_STEPS_DEG.length - 1];
}

/** Local unit east and north at unit direction d (north pole +Y; east falls back to +X at a pole). */
export function eastNorth(d) {
  let e = [d[2], 0, -d[0]];
  const len = Math.hypot(e[0], e[2]);
  e = len > 1e-12 ? [e[0] / len, 0, e[2] / len] : [1, 0, 0];
  const n = [d[1] * e[2] - d[2] * e[1], d[2] * e[0] - d[0] * e[2], d[0] * e[1] - d[1] * e[0]];
  return [e, n];
}

/**
 * Velocity samples on the grid of `stepDeg`: [{ dir, cell, east, north, cmYr }] for every grid
 * point whose cell holds finite components (east, north in m/s; cmYr the speed).
 */
export function velocitySamples(east, north, n, stepDeg) {
  const out = [];
  const rad = Math.PI / 180;
  for (let lat = -90 + stepDeg / 2; lat < 90; lat += stepDeg) {
    const c = Math.cos(lat * rad);
    const m = Math.max(1, Math.round((360 * c) / stepDeg));
    for (let k = 0; k < m; k++) {
      const lon = -180 + ((k + 0.5) * 360) / m;
      const dir = [c * Math.sin(lon * rad), Math.sin(lat * rad), c * Math.cos(lon * rad)];
      const cell = planeCell(n, dir);
      const ve = east[cell];
      const vn = north[cell];
      if (!Number.isFinite(ve) || !Number.isFinite(vn)) continue;
      out.push({ dir, cell, east: ve, north: vn, cmYr: Math.hypot(ve, vn) * M_S_TO_CM_YR });
    }
  }
  return out;
}

/**
 * Overlay segment [x0, y0, x1, y1] of the arrow of velocity sample `s`: it starts at the
 * sample, points along the projected tangent of the motion and is `perCm` overlay units long per
 * cm/yr. Null when the sample is hidden (far side of the globe) or still.
 */
export function arrowSegment(s, view, perCm) {
  if (!(s.cmYr > 0)) return null;
  const p0 = view.project(s.dir);
  if (!p0) return null;
  const [e, n] = eastNorth(s.dir);
  const speed = Math.hypot(s.east, s.north);
  const t = [0, 1, 2].map((k) => (s.east * e[k] + s.north * n[k]) / speed);
  let sign = 1;
  let p1 = view.project([0, 1, 2].map((k) => s.dir[k] + 1e-3 * t[k]));
  if (!p1 || Math.hypot(p1[0] - p0[0], p1[1] - p0[1]) > 5 / view.degPerUnit) {
    // Across a map seam or over the globe limb: aim from the other side.
    p1 = view.project([0, 1, 2].map((k) => s.dir[k] - 1e-3 * t[k]));
    sign = -1;
  }
  if (!p1) return null;
  const dx = (p1[0] - p0[0]) * sign;
  const dy = (p1[1] - p0[1]) * sign;
  const len = Math.hypot(dx, dy);
  if (!(len > 0)) return null;
  const L = s.cmYr * perCm;
  return [p0[0], p0[1], p0[0] + (dx / len) * L, p0[1] + (dy / len) * L];
}

/**
 * Map overlay of plate motion arrows (Viewport.addOverlay). setData({ east, north, faceRes })
 * with the two velocity planes, or null. `on` hides it without dropping the data.
 */
export class PlateMotionOverlay {
  constructor() {
    this.data = null;
    this.on = false;
    this.drawn = 0;
    this.scale = null;
  }

  setData(d) {
    const ok = d && d.east && d.north && d.faceRes && d.east.length === 6 * d.faceRes * d.faceRes &&
      d.north.length === d.east.length;
    this.data = ok ? d : null;
  }

  draw(ctx, view) {
    this.drawn = 0;
    this.scale = null;
    if (!this.on || !this.data || !view.degPerUnit) return;
    const { east, north, faceRes } = this.data;
    const px = view.px;
    const step = arrowSpacingDeg(view.degPerUnit, px);
    const samples = velocitySamples(east, north, faceRes, step);
    // Overlay units per cm/yr: the reference speed spans ARROW_REF_SHARE of the grid spacing.
    const perCm = (ARROW_REF_SHARE * (step / view.degPerUnit)) / ARROW_REF_CM_YR;
    this.scale = { stepDeg: step, refCmYr: ARROW_REF_CM_YR, refPx: (ARROW_REF_CM_YR * perCm) / px };
    const shafts = [];
    const heads = [];
    for (const smp of samples) {
      const seg = arrowSegment(smp, view, perCm);
      if (!seg) continue;
      const [x0, y0, x1, y1] = seg;
      shafts.push(x0, y0, x1, y1);
      const L = Math.hypot(x1 - x0, y1 - y0);
      const dx = (x1 - x0) / L;
      const dy = (y1 - y0) / L;
      const hl = Math.min(6 * px, 0.45 * L);
      const hw = 0.55 * hl;
      heads.push(x1, y1, x1 - dx * hl - dy * hw, y1 - dy * hl + dx * hw, x1 - dx * hl + dy * hw, y1 - dy * hl - dx * hw);
      this.drawn++;
    }
    if (!this.drawn) return;
    ctx.save();
    ctx.lineCap = "round";
    for (const [w, colour] of [[3.2 * px, "rgba(8, 10, 16, 0.6)"], [1.3 * px, "rgba(246, 248, 252, 0.92)"]]) {
      ctx.lineWidth = w;
      ctx.strokeStyle = colour;
      ctx.beginPath();
      for (let k = 0; k < shafts.length; k += 4) {
        ctx.moveTo(shafts[k], shafts[k + 1]);
        ctx.lineTo(shafts[k + 2], shafts[k + 3]);
      }
      ctx.stroke();
    }
    ctx.fillStyle = "rgba(246, 248, 252, 0.95)";
    ctx.strokeStyle = "rgba(8, 10, 16, 0.6)";
    ctx.lineWidth = 0.8 * px;
    ctx.beginPath();
    for (let k = 0; k < heads.length; k += 6) {
      ctx.moveTo(heads[k], heads[k + 1]);
      ctx.lineTo(heads[k + 2], heads[k + 3]);
      ctx.lineTo(heads[k + 4], heads[k + 5]);
      ctx.closePath();
    }
    ctx.fill();
    ctx.stroke();
    ctx.restore();
  }
}
