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
// The snapshot stores speed but no velocity direction, so motion direction is not drawn.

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
