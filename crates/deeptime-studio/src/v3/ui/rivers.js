// SPDX-License-Identifier: MPL-2.0
// Rivers and lakes overlay (v1 "Rivers & lakes", gaps 2.10 and 3): the routed river network
// drawn as connected channels, plus lakes, frozen lakes and salt flats, over any layer.
//
// Data, all stored planes of one snapshot (CELL_ORDER):
//   hydrology.downstream_cell  the cell each land cell drains into (-1: ocean or closed sink),
//                              from the routing that produced the published discharge
//   hydrology.discharge_m3_s   routed discharge; channel width and brightness follow its log
//   hydrology.lake_depth_m     lake cells (> 0)
//   hydrology.evaporite_m      salt flats: dry land cells with evaporite (> 0)
//   climate.mean_temp_k        frozen lakes: lake cells below 273.15 K
//   surface.elevation_m        optional; keeps marine evaporite off the salt-flat class
//
// Every link joins two cell centres, so channels are exactly the drainage graph the hydrology
// stage routed, at cell resolution: nothing is smoothed, invented or pruned. The log discharge
// ramp runs from the smallest to the largest positive discharge of the snapshot, so small
// tributaries are thin and faint and trunk rivers wide and bright.

import { cellDirs } from "./raster.js";
import { faceXiEtaToDir } from "./sphere.js";
import { fmt } from "./colormaps.js";

/** Freezing point (K) below which a lake cell is drawn frozen. */
export const FREEZING_K = 273.15;

/** Stored planes the overlay reads. */
export const RIVER_PLANES = {
  downstream: "hydrology.downstream_cell",
  discharge: "hydrology.discharge_m3_s",
  lake: "hydrology.lake_depth_m",
  evaporite: "hydrology.evaporite_m",
  temp: "climate.mean_temp_k",
};

/** Water body classes: code in the per-cell class array, label and colour. */
export const WATER_KINDS = [
  { code: 1, key: "lake", label: "Lake", rgb: [58, 140, 214] },
  { code: 2, key: "frozen_lake", label: "Frozen lake", rgb: [214, 236, 250] },
  { code: 3, key: "salt_flat", label: "Salt flat", rgb: [244, 239, 226] },
];

/** Width classes (batched strokes) of the log discharge ramp. */
const WIDTH_CLASSES = 8;
const GRAPHS = new WeakMap();

/**
 * Drainage graph of a downstream_cell plane on face_res = n: every cell draining into another
 * cell. Returns { n, from: Int32Array, to: Int32Array, q: Float64Array discharge per link (NaN
 * when unknown), qMin, qMax (positive discharge range, null when none), order: link indices by
 * rising discharge (trunks draw last), sinks: cells draining nowhere that receive a link }.
 * Cached per (downstream, discharge) plane pair.
 */
export function riverGraph(downstream, discharge, n) {
  const cached = GRAPHS.get(downstream);
  if (cached && cached.discharge === discharge && cached.n === n) return cached.graph;
  const cells = 6 * n * n;
  const from = [];
  const to = [];
  const q = [];
  let qMin = Infinity;
  let qMax = -Infinity;
  const receives = new Uint8Array(cells);
  for (let c = 0; c < cells; c++) {
    const d = downstream[c];
    if (!Number.isFinite(d) || d < 0) continue;
    const t = Math.round(d);
    if (t === c || t >= cells) continue;
    const v = discharge && discharge.length === cells ? discharge[c] : NaN;
    from.push(c);
    to.push(t);
    q.push(v);
    receives[t] = 1;
    if (Number.isFinite(v) && v > 0) {
      qMin = Math.min(qMin, v);
      qMax = Math.max(qMax, v);
    }
  }
  const order = from.map((_, k) => k);
  order.sort((a, b) => (Number.isFinite(q[a]) ? q[a] : 0) - (Number.isFinite(q[b]) ? q[b] : 0) || a - b);
  const sinks = [];
  for (let c = 0; c < cells; c++) {
    if (!receives[c]) continue;
    const d = downstream[c];
    if (!Number.isFinite(d) || d < 0 || Math.round(d) === c) sinks.push(c);
  }
  const graph = {
    n, from: Int32Array.from(from), to: Int32Array.from(to), q: Float64Array.from(q),
    qMin: Number.isFinite(qMin) ? qMin : null, qMax: Number.isFinite(qMax) ? qMax : null,
    order: Int32Array.from(order), sinks: Int32Array.from(sinks),
  };
  GRAPHS.set(downstream, { discharge, n, graph });
  return graph;
}

/** Position of discharge q on the log ramp [qMin, qMax] in 0..1 (0.5 when unknown). */
export function dischargeRamp(q, qMin, qMax) {
  if (!Number.isFinite(q) || !(q > 0) || qMin === null || qMax === null) return 0.5;
  if (!(qMax > qMin)) return 1;
  return Math.max(0, Math.min(1, (Math.log10(q) - Math.log10(qMin)) / (Math.log10(qMax) - Math.log10(qMin))));
}

/** Core stroke width (CSS px) and colour of a channel at ramp position t. */
export function channelStyle(t) {
  const r = Math.round(52 + (150 - 52) * t);
  const g = Math.round(132 + (226 - 132) * t);
  const b = Math.round(214 + (255 - 214) * t);
  return { width: 0.45 + 3.1 * t, alpha: 0.35 + 0.65 * t, rgb: [r, g, b] };
}

/**
 * Water body class of every cell (WATER_KINDS codes, 0 for none): lakes where lake_depth_m > 0
 * (frozen below FREEZING_K mean temperature), salt flats on dry land (elevation >= 0 when the
 * elevation plane is given) with evaporite_m > 0.
 */
export function waterClasses(lake, evaporite, temp, elevation, n) {
  const cells = 6 * n * n;
  const out = new Uint8Array(cells);
  const ok = (p) => p && p.length === cells;
  for (let c = 0; c < cells; c++) {
    const depth = ok(lake) ? lake[c] : NaN;
    if (depth > 0) {
      out[c] = ok(temp) && temp[c] < FREEZING_K ? 2 : 1;
      continue;
    }
    const salt = ok(evaporite) ? evaporite[c] : NaN;
    if (salt > 0 && !(ok(elevation) && elevation[c] < 0)) out[c] = 3;
  }
  return out;
}

/** Corner directions of plane cell `cell` on face_res = n, inset toward its centre by `inset`. */
export function cellOutline(n, cell, inset = 0) {
  const f = Math.floor(cell / (n * n));
  const r = cell - f * n * n;
  const j = Math.floor(r / n);
  const i = r - j * n;
  const lo = (k) => -1 + (2 * k) / n;
  const mid = (k) => -1 + (2 * (k + 0.5)) / n;
  const at = (a, b) => faceXiEtaToDir(f, mid(i) + (a - mid(i)) * (1 - inset), mid(j) + (b - mid(j)) * (1 - inset));
  return [at(lo(i), lo(j)), at(lo(i + 1), lo(j)), at(lo(i + 1), lo(j + 1)), at(lo(i), lo(j + 1)), at(lo(i), lo(j))];
}

/**
 * Map overlay of the river network and water bodies (Viewport.addOverlay). setData({ downstream,
 * discharge, lake, evaporite, temp, elevation, faceRes }) with the stored planes (any but
 * downstream may be null), or null.
 */
export class RiversOverlay {
  constructor() {
    this.on = false;
    this.data = null;
    this.graph = null;
    this.water = null;
    this.drawnLinks = 0;
  }

  setData(d) {
    const cells = d && d.faceRes ? 6 * d.faceRes * d.faceRes : 0;
    if (!d || !d.downstream || d.downstream.length !== cells) {
      this.data = null;
      this.graph = null;
      this.water = null;
      return;
    }
    this.data = d;
    this.graph = riverGraph(d.downstream, d.discharge, d.faceRes);
    this.water = waterClasses(d.lake, d.evaporite, d.temp, d.elevation, d.faceRes);
  }

  /** Counts for the legend: { links, lakes, frozen, salt, qMax }. */
  stats() {
    if (!this.graph) return null;
    const count = (code) => this.water.reduce((a, v) => a + (v === code ? 1 : 0), 0);
    return { links: this.graph.from.length, lakes: count(1), frozen: count(2), salt: count(3), qMax: this.graph.qMax };
  }

  /** Hover text of a cell: its channel, lake or salt flat, or null. */
  describe(cell) {
    const d = this.data;
    if (!d || !this.on) return null;
    const parts = [];
    const w = this.water[cell];
    if (w === 1 || w === 2) parts.push(`${w === 2 ? "frozen lake" : "lake"} ${fmt(d.lake[cell], "m")} deep`);
    if (w === 3) parts.push(`salt flat, ${fmt(d.evaporite[cell], "m")} evaporite`);
    const down = d.downstream[cell];
    if (Number.isFinite(down) && down >= 0 && Math.round(down) !== cell) {
      const q = d.discharge ? d.discharge[cell] : NaN;
      parts.push(`river ${Number.isFinite(q) ? fmt(q, "m^3/s") : "(no discharge plane)"} to cell ${Math.round(down)}`);
    }
    return parts.length ? parts.join(", ") : null;
  }

  draw(ctx, view) {
    this.drawnLinks = 0;
    const g = this.graph;
    if (!this.on || !g || !view.degPerUnit) return;
    const px = view.px;
    const n = g.n;
    ctx.save();
    // Water bodies first, as inset cell patches.
    for (const kind of WATER_KINDS) {
      const [r, gg, b] = kind.rgb;
      ctx.fillStyle = `rgba(${r}, ${gg}, ${b}, ${kind.code === 1 ? 0.85 : 0.9})`;
      ctx.strokeStyle = kind.code === 3 ? "rgba(150, 130, 100, 0.9)" : "rgba(10, 40, 80, 0.8)";
      ctx.lineWidth = 0.9 * px;
      for (let c = 0; c < this.water.length; c++) {
        if (this.water[c] === kind.code) view.polyline(cellOutline(n, c, 0.22), true);
      }
    }
    // Channels: links between cell centres, batched by width class.
    const dirs = cellDirs(n);
    const maxLen = Math.max(8 * px, (6 * 90) / n / view.degPerUnit);
    const buckets = Array.from({ length: WIDTH_CLASSES }, () => []);
    const a = [0, 0, 0];
    const b = [0, 0, 0];
    for (const k of g.order) {
      const c0 = g.from[k] * 3;
      const c1 = g.to[k] * 3;
      a[0] = dirs[c0]; a[1] = dirs[c0 + 1]; a[2] = dirs[c0 + 2];
      b[0] = dirs[c1]; b[1] = dirs[c1 + 1]; b[2] = dirs[c1 + 2];
      const p0 = view.project(a);
      const p1 = view.project(b);
      if (!p0 || !p1) continue;
      if (Math.abs(p1[0] - p0[0]) + Math.abs(p1[1] - p0[1]) > maxLen) continue;
      const t = dischargeRamp(g.q[k], g.qMin, g.qMax);
      buckets[Math.min(WIDTH_CLASSES - 1, Math.floor(t * WIDTH_CLASSES))].push(p0[0], p0[1], p1[0], p1[1]);
      this.drawnLinks++;
    }
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    for (const pass of ["casing", "core"]) {
      for (let w = 0; w < WIDTH_CLASSES; w++) {
        const seg = buckets[w];
        if (!seg.length) continue;
        const st = channelStyle((w + 0.5) / WIDTH_CLASSES);
        if (pass === "casing") {
          ctx.lineWidth = (st.width + 1.6) * px;
          ctx.strokeStyle = `rgba(4, 18, 36, ${0.35 + 0.3 * st.alpha})`;
        } else {
          ctx.lineWidth = st.width * px;
          ctx.strokeStyle = `rgba(${st.rgb[0]}, ${st.rgb[1]}, ${st.rgb[2]}, ${st.alpha})`;
        }
        ctx.beginPath();
        for (let s = 0; s < seg.length; s += 4) {
          ctx.moveTo(seg[s], seg[s + 1]);
          ctx.lineTo(seg[s + 2], seg[s + 3]);
        }
        ctx.stroke();
      }
    }
    ctx.restore();
  }
}
