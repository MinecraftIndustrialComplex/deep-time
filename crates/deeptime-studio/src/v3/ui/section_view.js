// SPDX-License-Identifier: MPL-2.0
// Geological cross-section (merged from the v1 workbench's sections.js and section.rs): click
// two points on the map with the Section tool (key S) and the shorter great-circle arc between
// them is cut through the snapshot. Each column shows the sea, lakes and ice, every surviving
// strata unit in its lithology colour, crystalline basement down to the Moho, lithospheric and
// asthenospheric mantle and, at the deepest range, the core. Mineral lenses and other anchored
// records near the line are marked; plate boundaries tick the top edge. The vertical stretch
// is stated, not hidden (v1: "stretched N x vertically"). Hover reads the unit, its age, its
// peak metamorphic pressure and temperature and its thermal maturity.
//
// Data: GET /api/v3/runs/{run}/epochs/{epoch}/section (SectionResponse), in true metres.

import { el, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";
import { INTERIOR, materialName, materialRgb } from "./legends.js";
import { PLATE_CLASSES } from "./plates.js";
import { symbolOf } from "./sites.js";
import { dirOf, latLonText } from "./events.js";

const SECONDS_PER_MYR = 3.15576e13;
const AIR = [16, 19, 26];
const SEA = [46, 104, 170];
const LAKE = [63, 143, 208];
const ICE = [223, 242, 251];
const BASEMENT = hexRgb(INTERIOR[0xfffb][1]);
const LITH_MANTLE = [138, 74, 58];
const ASTHENOSPHERE = hexRgb(INTERIOR[0xfffa][1]);
const OUTER_CORE = hexRgb(INTERIOR[0xfff9][1]);
const INNER_CORE = hexRgb(INTERIOR[0xfff8][1]);

function hexRgb(h) {
  return [parseInt(h.slice(1, 3), 16), parseInt(h.slice(3, 5), 16), parseInt(h.slice(5, 7), 16)];
}

/** Depth ranges offered (bottom of the view below sea level, metres). */
export const RANGES = {
  strata: { label: "Strata", bottom: (s) => Math.max(500, 1.15 * maxOf(s, (c) => strataBottom(c))) },
  crust: { label: "Crust", bottom: (s) => 1.1 * maxOf(s, (c) => c.moho_depth_m) },
  lithosphere: { label: "Lithosphere", bottom: (s) => 1.05 * maxOf(s, (c) => c.lab_depth_m) },
  planet: { label: "Whole planet", bottom: (s) => s.radius_m },
};

function maxOf(s, f) {
  let m = 0;
  for (const c of s.columns) m = Math.max(m, f(c) - Math.min(0, c.elevation_m ?? 0));
  return m;
}

/** Depth of the base of the surviving strata below the solid surface. */
export function strataBottom(c) {
  const u = c.units[c.units.length - 1];
  return u ? u.top_depth_m + u.thickness_m : 0;
}

/**
 * Points of the shorter great-circle arc from (lat0, lon0) to (lat1, lon1) in degrees, as unit
 * vectors (for the map line). Coincident or antipodal ends return the two ends alone.
 */
export function greatCircle(lat0, lon0, lat1, lon1, n = 64) {
  const a = dirOf(lat0, lon0);
  const b = dirOf(lat1, lon1);
  const c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
  const sin = Math.hypot(c[0], c[1], c[2]);
  const ang = Math.atan2(sin, a[0] * b[0] + a[1] * b[1] + a[2] * b[2]);
  if (sin < 1e-9) return [a, b];
  const out = [];
  for (let k = 0; k <= n; k++) {
    const t = k / n;
    const sa = Math.sin((1 - t) * ang) / sin;
    const sb = Math.sin(t * ang) / sin;
    out.push([sa * a[0] + sb * b[0], sa * a[1] + sb * b[1], sa * a[2] + sb * b[2]]);
  }
  return out;
}

/**
 * What lies at depth `z` (metres relative to sea level, negative down) in column c:
 * { what, rgb, unit?, depth }. Physical order: ice and lake water over the solid surface, sea
 * between the sea floor and sea level, then strata, basement, mantle and core.
 */
export function materialAt(c, z, radiusM) {
  const surf = c.elevation_m ?? 0;
  const ice = c.ice_thickness_m || 0;
  const lake = c.lake_depth_m || 0;
  if (z > surf) {
    if (surf < 0 && z <= 0) {
      if (ice > 0 && z > -ice) return { what: "sea ice", rgb: ICE };
      return { what: "sea", rgb: SEA };
    }
    if (ice > 0 && z <= surf + ice) return { what: "ice", rgb: ICE };
    if (lake > 0 && z <= surf + lake) return { what: "lake", rgb: LAKE };
    return { what: "air", rgb: AIR };
  }
  const depth = surf - z;
  for (const u of c.units) {
    if (depth >= u.top_depth_m && depth < u.top_depth_m + u.thickness_m) return { what: "unit", unit: u, depth };
  }
  const moho = c.moho_depth_m;
  const lab = Math.max(c.lab_depth_m, moho + 1000);
  const cmb = Math.max(c.cmb_depth_m, lab + 10000);
  const icb = Math.max(c.icb_depth_m, cmb + 10000);
  if (depth < moho) return { what: "crystalline basement", rgb: BASEMENT, depth };
  if (depth < lab) return { what: "lithospheric mantle", rgb: LITH_MANTLE, depth };
  if (depth < cmb) return { what: "asthenospheric mantle", rgb: ASTHENOSPHERE, depth };
  if (depth < icb) return { what: "outer core", rgb: OUTER_CORE, depth };
  if (depth <= radiusM) return { what: "inner core", rgb: INNER_CORE, depth };
  return { what: "beyond the centre", rgb: AIR, depth };
}

/**
 * The Section inspector tab. handlers: { onTool(on), onClear(), onLookAt(dir), onExpand() }.
 */
export class SectionView {
  constructor(root, handlers) {
    this.root = root;
    this.h = handlers;
    this.data = null;
    this.range = "crust";
    this.highlight = null;
    this.showFeatures = true;
    this.big = false;
    this.build();
  }

  build() {
    this.status = el("div", { class: "panel-section dim" },
      "Section tool: press S (or the Section button) and click two points on the map. The cut follows the shorter great circle between them, in true metres.");
    this.controls = el("div", { class: "sec-controls" });
    this.canvas = el("canvas", { class: "section" });
    this.read = el("div", { class: "readout mono sec-read" }, "move over the section");
    this.meta = el("div", { class: "dim mono sec-meta" });
    this.legend = el("div", { class: "mat-legend" });
    this.canvas.addEventListener("pointermove", (ev) => this.hover(ev));
    this.canvas.addEventListener("pointerleave", () => { this.read.textContent = "move over the section"; });
    if (typeof ResizeObserver === "function") new ResizeObserver(() => this.draw()).observe(this.canvas);
    setChildren(this.root, this.status, this.controls, this.canvas, this.read, this.meta, this.legend);
    this.renderControls();
  }

  renderControls() {
    const range = el("select", { title: "depth range of the view" },
      Object.entries(RANGES).map(([k, r]) => el("option", { value: k }, r.label)));
    range.value = this.range;
    range.addEventListener("change", () => {
      this.range = range.value;
      this.draw();
    });
    const feats = el("input", { type: "checkbox", checked: this.showFeatures });
    feats.addEventListener("change", () => {
      this.showFeatures = feats.checked;
      this.draw();
    });
    setChildren(this.controls,
      el("button", { class: "primary", onclick: () => this.h.onTool(true), title: "click two points on the map (S)" }, "Pick A and B"),
      el("label", { class: "field" }, el("span", {}, "range"), range),
      el("label", { class: "chk", title: "mineral lenses and anchored records within reach of the line" }, feats, "Features"),
      el("button", { onclick: () => this.h.onExpand(), title: "toggle a large section view" }, this.big ? "Small" : "Large"),
      el("button", { onclick: () => this.h.onClear(), title: "remove the section (Esc)" }, "Clear"));
  }

  setBig(on) {
    this.big = on;
    this.renderControls();
    this.draw();
  }

  message(text, cls = "dim") {
    this.status.className = `panel-section ${cls}`;
    this.status.textContent = text;
  }

  /** data: SectionResponse or null. materials: summary materials by id. */
  setData(data) {
    this.data = data;
    this.highlight = null;
    if (!data) {
      setChildren(this.legend);
      this.meta.textContent = "";
      this.draw();
      return;
    }
    this.mats = new Map(data.materials.map((m) => [m.id, m]));
    this.message(`A ${latLonText(data.lat0_deg, data.lon0_deg)}  to  B ${latLonText(data.lat1_deg, data.lon1_deg)}: ` +
      `${fmt(data.length_m / 1000)} km, ${data.n} columns, ${data.features.length} features near the line.`, "");
    this.renderLegend();
    this.draw();
  }

  renderLegend() {
    const d = this.data;
    const used = new Map();
    for (const c of d.columns) for (const u of c.units) used.set(u.material_id, (used.get(u.material_id) || 0) + u.thickness_m);
    const rows = [...used.entries()].sort((a, b) => b[1] - a[1]);
    const swatch = (rgb) => {
      const s = el("i", { class: "sw" });
      s.style.background = `rgb(${rgb[0]},${rgb[1]},${rgb[2]})`;
      return s;
    };
    setChildren(this.legend,
      rows.map(([id]) => {
        const m = this.mats.get(id);
        return el("button", {
          class: `mat linkbtn ${this.highlight !== null && this.highlight !== id ? "off" : ""}`,
          title: `${m ? m.key : id} (${m ? m.family : "?"}): click to highlight, again to clear`,
          onclick: () => {
            this.highlight = this.highlight === id ? null : id;
            this.renderLegend();
            this.draw();
          },
        }, swatch(materialRgb(m)), materialName(m ? m.key : `#${id}`));
      }),
      [["crystalline basement", BASEMENT], ["lithospheric mantle", LITH_MANTLE], ["asthenosphere", ASTHENOSPHERE], ["sea", SEA], ["ice", ICE]]
        .map(([n, rgb]) => el("span", { class: "mat dim" }, swatch(rgb), n)));
  }

  /** View geometry: { top, bottom } metres relative to sea level. */
  frame() {
    const d = this.data;
    let hi = 0;
    for (const c of d.columns) hi = Math.max(hi, (c.elevation_m ?? 0) + (c.ice_thickness_m || 0));
    const bottom = RANGES[this.range].bottom(d);
    const top = hi + 0.06 * (hi + bottom) + 200;
    return { top, bottom: -bottom };
  }

  draw() {
    const c = this.canvas;
    const dpr = (typeof window !== "undefined" && window.devicePixelRatio) || 1;
    const cw = c.clientWidth || 420;
    const ch = c.clientHeight || 300;
    const W = Math.max(1, Math.round(cw * dpr));
    const H = Math.max(1, Math.round(ch * dpr));
    if (c.width !== W || c.height !== H) {
      c.width = W;
      c.height = H;
    }
    const ctx = c.getContext("2d");
    ctx.fillStyle = "rgb(9, 13, 21)";
    ctx.fillRect(0, 0, W, H);
    const d = this.data;
    if (!d) return;
    const f = this.frame();
    const yOf = (z) => ((f.top - z) / (f.top - f.bottom)) * H;
    const n = d.columns.length;
    const img = ctx.createImageData(W, H);
    const px = img.data;
    for (let x = 0; x < W; x++) {
      const col = d.columns[Math.min(n - 1, Math.floor((x / W) * n))];
      for (let y = 0; y < H; y++) {
        const z = f.top - ((y + 0.5) / H) * (f.top - f.bottom);
        const at = materialAt(col, z, d.radius_m);
        let rgb = at.rgb;
        if (at.unit) {
          rgb = materialRgb(this.mats.get(at.unit.material_id));
          if (this.highlight !== null && at.unit.material_id !== this.highlight) rgb = rgb.map((v) => v * 0.28 + 20);
        }
        const o = (y * W + x) * 4;
        px[o] = rgb[0];
        px[o + 1] = rgb[1];
        px[o + 2] = rgb[2];
        px[o + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
    // Sea level, dashed.
    ctx.strokeStyle = "rgba(150, 200, 255, 0.8)";
    ctx.setLineDash([6 * dpr, 4 * dpr]);
    ctx.lineWidth = dpr;
    ctx.beginPath();
    ctx.moveTo(0, yOf(0));
    ctx.lineTo(W, yOf(0));
    ctx.stroke();
    ctx.setLineDash([]);
    // Moho and LAB traces.
    const trace = (key, colour) => {
      ctx.strokeStyle = colour;
      ctx.lineWidth = dpr;
      ctx.beginPath();
      d.columns.forEach((col, i) => {
        const x = ((i + 0.5) / n) * W;
        const y = yOf((col.elevation_m ?? 0) - col[key]);
        if (i) ctx.lineTo(x, y);
        else ctx.moveTo(x, y);
      });
      ctx.stroke();
    };
    trace("moho_depth_m", "rgba(255, 255, 255, 0.55)");
    trace("lab_depth_m", "rgba(255, 190, 120, 0.45)");
    // Plate boundaries tick the top edge.
    const cls = new Map(PLATE_CLASSES.map((p) => [p.code, p]));
    d.columns.forEach((col, i) => {
      const p = cls.get(col.boundary_class);
      if (!p) return;
      ctx.fillStyle = `rgb(${p.rgb[0]},${p.rgb[1]},${p.rgb[2]})`;
      ctx.fillRect((i / n) * W, 0, Math.max(dpr, W / n), 5 * dpr);
    });
    // Features near the line.
    if (this.showFeatures) {
      for (const ft of d.features) {
        const x = (ft.distance_m / d.length_m) * W;
        const col = d.columns[Math.min(n - 1, Math.max(0, Math.round((ft.distance_m / d.length_m) * (n - 1))))];
        const s = symbolOf(ft.kind === "mineral_body" ? "ore_deposit" : ft.kind);
        ctx.globalAlpha = ft.status === "alive" ? 1 : 0.45;
        if (ft.top_depth_m !== null) {
          const surf = col.elevation_m ?? 0;
          const y0 = yOf(surf - ft.top_depth_m);
          const y1 = Math.max(y0 + 2 * dpr, yOf(surf - ft.bottom_depth_m));
          ctx.fillStyle = "#ffd23f";
          ctx.fillRect(x - 3 * dpr, y0, 6 * dpr, y1 - y0);
          ctx.strokeStyle = "rgba(0,0,0,0.8)";
          ctx.strokeRect(x - 3 * dpr, y0, 6 * dpr, y1 - y0);
        } else {
          const y = yOf((col.elevation_m ?? 0) + (col.ice_thickness_m || 0)) - 4 * dpr;
          ctx.fillStyle = s.colour;
          ctx.beginPath();
          ctx.moveTo(x, y);
          ctx.lineTo(x - 4 * dpr, y - 7 * dpr);
          ctx.lineTo(x + 4 * dpr, y - 7 * dpr);
          ctx.closePath();
          ctx.fill();
        }
        ctx.globalAlpha = 1;
      }
    }
    // A and B labels.
    ctx.fillStyle = "#ffffff";
    ctx.font = `${11 * dpr}px ui-monospace, monospace`;
    ctx.fillText("A", 4 * dpr, 16 * dpr);
    ctx.fillText("B", W - 12 * dpr, 16 * dpr);
    const mPerPxH = d.length_m / W;
    const mPerPxV = (f.top - f.bottom) / H;
    this.meta.textContent = `${fmt(d.length_m / 1000)} km long, ${fmt(f.top)} m to ${fmt(f.bottom)} m; ` +
      `stretched ${fmt(mPerPxH / mPerPxV)} x vertically; white line Moho, orange line lithosphere base`;
  }

  hover(ev) {
    const d = this.data;
    if (!d) return;
    const rect = this.canvas.getBoundingClientRect();
    const fx = (ev.clientX - rect.left) / rect.width;
    const fy = (ev.clientY - rect.top) / rect.height;
    const f = this.frame();
    const n = d.columns.length;
    const col = d.columns[Math.min(n - 1, Math.max(0, Math.floor(fx * n)))];
    const z = f.top - fy * (f.top - f.bottom);
    const at = materialAt(col, z, d.radius_m);
    let what = at.what;
    if (at.unit) {
      const m = this.mats.get(at.unit.material_id);
      const u = at.unit;
      const ago = (d.sim_time_s - u.birth_time_s) / SECONDS_PER_MYR;
      what = `${m ? m.key : u.material_id} (${m ? m.family : "?"})  formation ${u.formation_id}  ` +
        `deposited ${fmt(ago)} Myr before this epoch  ${fmt(u.thickness_m)} m thick` +
        (u.peak_t_k !== null ? `  peak ${fmt(u.peak_p_pa / 1e6)} MPa ${fmt(u.peak_t_k)} K` : "") +
        `  maturity ${fmt(u.thermal_maturity)}`;
    }
    const depth = at.depth !== undefined ? `  ${fmt(at.depth)} m below the surface` : "";
    this.read.textContent = `${fmt(col.distance_m / 1000)} km  ${latLonText(col.lat_deg, col.lon_deg)}  z ${fmt(z)} m${depth}  ${what}` +
      `  | Moho ${fmt(col.moho_depth_m / 1000)} km, LAB ${fmt(col.lab_depth_m / 1000)} km, heat flow ${fmt(col.heat_flow_w_m2 * 1000)} mW/m2`;
  }

  /** Map overlay: the section line with its A and B ends (Viewport.addOverlay). */
  overlay(points) {
    return {
      draw: (ctx, view) => {
        const pts = points();
        if (!pts || !pts.length) return;
        const px = view.px;
        ctx.save();
        if (pts.length >= 2) {
          ctx.strokeStyle = "rgba(0, 0, 0, 0.7)";
          ctx.lineWidth = 4 * px;
          view.polyline(greatCircle(pts[0][0], pts[0][1], pts[1][0], pts[1][1], 96));
          ctx.strokeStyle = "#ffe14d";
          ctx.lineWidth = 2 * px;
          view.polyline(greatCircle(pts[0][0], pts[0][1], pts[1][0], pts[1][1], 96));
        }
        pts.forEach(([lat, lon], i) => {
          const p = view.project(dirOf(lat, lon));
          if (!p) return;
          ctx.fillStyle = "#ffe14d";
          ctx.strokeStyle = "#000000";
          ctx.lineWidth = 1 * px;
          ctx.beginPath();
          ctx.arc(p[0], p[1], 5 * px, 0, 2 * Math.PI);
          ctx.fill();
          ctx.stroke();
          ctx.fillStyle = "#ffffff";
          ctx.font = `bold ${12 * px}px ui-monospace, monospace`;
          ctx.fillText(i ? "B" : "A", p[0] + 7 * px, p[1] - 6 * px);
        });
        ctx.restore();
      },
    };
  }
}

