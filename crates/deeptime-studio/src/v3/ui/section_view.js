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
// 3D bodies (gap 2.2): the server cuts every Wave 1B mineral body (an ellipsoid with strike,
// dip and zones) and every intrusive contact (pluton and thermal aureole) by the section's
// vertical plane and returns closed outlines in true metres. They are drawn zone by zone: the
// dense core in its commodity's colour, alteration halos, gossan and leached caps, supergene
// blankets; plutons in their rock colour over a translucent aureole. Bodies are often much
// smaller than a pixel of a long section, so a body narrower than 14 px is widened about its
// centre, and one shorter than 10 px heightened about its top, until it is visible; the meta
// line states the largest factors used (v1 drew bodies at a stated drawn_scale too). A body
// tall enough to see keeps its true depths. Dip domains draw a bedding
// tick at their apparent dip in the section plane, steepened by the stated vertical stretch.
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

/** Smallest drawn body size (CSS px) before a body is enlarged. */
const MIN_BODY_W = 14;
const MIN_BODY_H = 10;

/** Commodity colours of zones and bodies (catalog commodity key without the namespace). */
export const COMMODITY_RGB = {
  copper: [217, 130, 43], gold: [242, 193, 78], silver: [201, 206, 214], iron: [181, 85, 58],
  zinc: [143, 163, 184], lead: [109, 122, 140], nickel: [122, 154, 58], platinum: [223, 227, 234],
  molybdenum: [111, 127, 168], uranium: [182, 227, 75], diamond: [191, 232, 255], coal: [42, 46, 55],
  crude_oil: [91, 63, 140], oil: [91, 63, 140], travertine: [233, 220, 184], tin: [167, 176, 184],
  phosphate: [143, 174, 106],
};

/** Colour of one section zone (SectionZoneDto): alteration and weathering zones by name, else
 * its commodity, else its rock. */
export function zoneRgb(z) {
  const n = String(z.name || "").toLowerCase();
  const bare = (k) => String(k || "").replace(/^.*:/, "");
  if (n.includes("gossan")) return [160, 82, 45];
  if (n.includes("leached")) return [230, 211, 179];
  if (n.includes("supergene") || n.includes("enrichment") || n.includes("blanket")) return [47, 158, 143];
  if (n.includes("oxide")) return [95, 179, 122];
  if (n.includes("propylitic")) return [111, 158, 90];
  if (n.includes("phyllic") || n.includes("sericite")) return [217, 207, 122];
  if (n.includes("argillic")) return [232, 226, 208];
  if (z.position === "aureole") return [255, 176, 112];
  if (z.position === "pluton") return materialRgb({ key: z.rock_key || "", family: "intrusive_igneous" });
  const c = COMMODITY_RGB[bare(z.commodity)];
  if (c && (n.includes("halo") || n.includes("margin") || n.includes("fringe") || n.includes("distal"))) {
    return c.map((v) => Math.round(0.55 * v + 0.45 * 150));
  }
  if (c) return c;
  if (z.rock_key) return materialRgb({ key: z.rock_key, family: "" });
  return [255, 210, 63];
}

/** Distinct zone legend entries [label, rgb] of a section's body cuts, in first-seen order. */
export function zoneKeys(d) {
  const seen = new Map();
  for (const ft of d.features) {
    for (const z of ft.zones || []) {
      if (!z.outline.length) continue;
      const label = String(z.name).replace(/_/g, " ");
      if (!seen.has(label)) seen.set(label, zoneRgb(z));
    }
  }
  return [...seen.entries()];
}

/** Even-odd point-in-polygon test of (x, y) in pts ([[x, y], ...]). */
export function inPolygon(pts, x, y) {
  let inside = false;
  for (let i = 0, j = pts.length - 1; i < pts.length; j = i++) {
    const [xi, yi] = pts[i];
    const [xj, yj] = pts[j];
    if ((yi > y) !== (yj > y) && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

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
        .map(([n, rgb]) => el("span", { class: "mat dim" }, swatch(rgb), n)),
      zoneKeys(d).map(([n, rgb]) => el("span", { class: "mat zone", title: "zone of a 3D body cut by the section" }, swatch(rgb), n)));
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
    const mPerPxH = d.length_m / W;
    const mPerPxV = (f.top - f.bottom) / H;
    // Features near the line.
    this.drawnZones = [];
    this.bodyScaleX = 1;
    this.bodyScaleY = 1;
    if (this.showFeatures) {
      for (const ft of d.features) {
        const x = (ft.distance_m / d.length_m) * W;
        const col = d.columns[Math.min(n - 1, Math.max(0, Math.round((ft.distance_m / d.length_m) * (n - 1))))];
        const s = symbolOf(ft.kind === "mineral_body" ? "ore_deposit" : ft.kind);
        ctx.globalAlpha = ft.status === "alive" ? 1 : 0.45;
        const zones = (ft.zones || []).filter((z) => z.outline.length);
        if (zones.length) {
          this.drawBody(ctx, ft, zones, (col.elevation_m ?? 0), yOf, W, d.length_m, dpr);
        } else if (ft.apparent_dip_deg !== null && ft.apparent_dip_deg !== undefined) {
          // Bedding tick at the apparent dip, steepened by the vertical stretch.
          const y = yOf(col.elevation_m ?? 0) + 9 * dpr;
          const a = Math.atan(Math.tan((ft.apparent_dip_deg * Math.PI) / 180) * (mPerPxH / mPerPxV));
          const L = 11 * dpr;
          ctx.strokeStyle = s.colour;
          ctx.lineWidth = 2 * dpr;
          for (const dy of [-4 * dpr, 0, 4 * dpr]) {
            ctx.beginPath();
            ctx.moveTo(x - L * Math.cos(a), y + dy - L * Math.sin(a));
            ctx.lineTo(x + L * Math.cos(a), y + dy + L * Math.sin(a));
            ctx.stroke();
          }
          ctx.fillStyle = "#ffffff";
          ctx.font = `${9 * dpr}px ui-monospace, monospace`;
          ctx.fillText(`${Math.abs(ft.apparent_dip_deg).toFixed(0)} deg`, x + L + 2 * dpr, y + 3 * dpr);
        } else if (ft.top_depth_m !== null) {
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
    this.meta.textContent = `${fmt(d.length_m / 1000)} km long, ${fmt(f.top)} m to ${fmt(f.bottom)} m; ` +
      `stretched ${fmt(mPerPxH / mPerPxV)} x vertically; white line Moho, orange line lithosphere base` +
      (this.drawnZones.length ? `; 3D bodies cut by the section plane${this.bodyScaleX > 1 ? `, small bodies widened up to ${fmt(this.bodyScaleX)} x` : ""}` +
        `${this.bodyScaleY > 1 ? ` and heightened up to ${fmt(this.bodyScaleY)} x` : ""}` : "");
  }

  /**
   * Draws one record's zone outlines ([distance_m, depth_m] below the solid surface `surf` of
   * its column), widened about the body's centre when narrower than MIN_BODY_W CSS px and
   * heightened about its top when shorter than MIN_BODY_H CSS px.
   */
  drawBody(ctx, ft, zones, surf, yOf, W, lengthM, dpr) {
    const toPx = (v) => [(v[0] / lengthM) * W, yOf(surf - v[1])];
    const raw = zones.map((z) => ({ z, outer: z.outline.map(toPx), inner: (z.inner || []).map(toPx) }));
    let x0 = Infinity;
    let x1 = -Infinity;
    let y0 = Infinity;
    let y1 = -Infinity;
    for (const r of raw) {
      for (const [x, y] of r.outer) {
        x0 = Math.min(x0, x);
        x1 = Math.max(x1, x);
        y0 = Math.min(y0, y);
        y1 = Math.max(y1, y);
      }
    }
    const kx = Math.max(1, (MIN_BODY_W * dpr) / Math.max(1e-9, x1 - x0));
    const ky = Math.max(1, (MIN_BODY_H * dpr) / Math.max(1e-9, y1 - y0));
    this.bodyScaleX = Math.max(this.bodyScaleX, kx);
    this.bodyScaleY = Math.max(this.bodyScaleY, ky);
    const cx = 0.5 * (x0 + x1);
    const grow = ([x, y]) => [cx + (x - cx) * kx, y0 + (y - y0) * ky];
    const path = (pts) => {
      pts.forEach(([x, y], i) => (i ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
      ctx.closePath();
    };
    for (const r of raw) {
      const outer = r.outer.map(grow);
      const inner = r.inner.map(grow);
      const rgb = zoneRgb(r.z);
      ctx.fillStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${r.z.position === "aureole" ? 0.45 : 0.92})`;
      ctx.strokeStyle = "rgba(0, 0, 0, 0.7)";
      ctx.lineWidth = 0.8 * dpr;
      ctx.beginPath();
      path(outer);
      if (inner.length) path(inner);
      ctx.fill("evenodd");
      ctx.stroke();
      this.drawnZones.push({ ft, zone: r.z, outer, inner });
    }
  }

  /** Innermost drawn zone under device pixel (x, y), or null. */
  zoneAt(x, y) {
    for (let i = (this.drawnZones || []).length - 1; i >= 0; i--) {
      const dz = this.drawnZones[i];
      if (inPolygon(dz.outer, x, y) && !(dz.inner.length && inPolygon(dz.inner, x, y))) return dz;
    }
    return null;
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
    const dpr = rect.width ? this.canvas.width / rect.width : 1;
    const hit = this.zoneAt((ev.clientX - rect.left) * dpr, (ev.clientY - rect.top) * dpr);
    if (hit) {
      const zn = hit.zone;
      const label = hit.ft.kind.replace(/_/g, " ");
      what = `${label} ${hit.ft.stable_id}: ${String(zn.name).replace(/_/g, " ")} (${zn.position})` +
        (zn.commodity ? `  ${String(zn.commodity).replace(/^.*:/, "").replace(/_/g, " ")}` : "") +
        (zn.rock_key ? `  in ${materialName(zn.rock_key)}` : "") +
        (hit.ft.top_depth_m !== null ? `  body ${fmt(hit.ft.top_depth_m)}..${fmt(hit.ft.bottom_depth_m)} m deep` : "") +
        `  ${fmt(hit.ft.off_line_m / 1000)} km off the line`;
    } else if (at.unit) {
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

