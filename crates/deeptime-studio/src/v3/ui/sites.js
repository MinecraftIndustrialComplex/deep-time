// SPDX-License-Identifier: MPL-2.0
// Deposit, landform and wonder pins (merged from the v1 workbench's deposits.js): one symbol
// per kind (shape is the second cue after colour), mineral pins sized by tonnage rank within
// their deposit kind, a legend with per-kind counts that toggles kinds (Alt-click shows only
// one; the choice is remembered), a hover card, footprints on hover or selection, and a site
// card with "Why here?" (the cause chain from the record's formation or source event).
//
// Data: GET /api/v3/runs/{run}/epochs/{epoch}/anchored (AnchoredResponse). Positions are the
// records' own advected unit vectors at the snapshot time, so pins drift with their plates.

import { dataTable, el, kvTable, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";
import { causeChain, chainList, dirOf, latLonText, myr, prettyKind } from "./events.js";

/**
 * Symbols: key = record kind, or "mineral:<deposit kind>" for mineral bodies (their payload
 * `kind`, a deeptime-minerals DepositKind). Colours and shapes of shared deposit families are
 * v1's (deposits.js FAMILIES).
 */
export const SYMBOLS = {
  "mineral:porphyry_cu_au": { label: "Porphyry Cu-Au", shape: "tri", colour: "#d95926", group: "Minerals" },
  "mineral:iron_gossan": { label: "Iron gossan", shape: "tridown", colour: "#b0603a", group: "Minerals" },
  "mineral:orogenic_au": { label: "Orogenic gold", shape: "star", colour: "#c98500", group: "Minerals" },
  "mineral:vms": { label: "VMS Cu-Zn", shape: "pentagon", colour: "#2aa7b8", group: "Minerals" },
  "mineral:mvt_pb_zn": { label: "MVT Pb-Zn", shape: "hexagon", colour: "#3987e5", group: "Minerals" },
  "mineral:sedex": { label: "SEDEX Zn-Pb", shape: "square", colour: "#d55181", group: "Minerals" },
  "mineral:bif": { label: "Banded iron", shape: "diamond", colour: "#e66767", group: "Minerals" },
  "mineral:coal": { label: "Coal", shape: "circle", colour: "#2a2e37", group: "Minerals" },
  "mineral:petroleum_trap": { label: "Petroleum trap", shape: "drop", colour: "#9085e9", group: "Minerals" },
  "mineral:paleo_placer": { label: "Paleo-placer gold", shape: "star", colour: "#f2c14e", group: "Minerals" },
  "mineral:impact_ni_cu": { label: "Impact Ni-Cu", shape: "pentagon", colour: "#7a9a3a", group: "Minerals" },
  "mineral:geothermal_travertine": { label: "Geothermal travertine", shape: "octagon", colour: "#e9dcb8", group: "Minerals" },
  "mineral:supergene_cu_blanket": { label: "Supergene Cu blanket", shape: "tri", colour: "#2f9e8f", group: "Minerals" },
  "mineral:impact_diamond": { label: "Impact diamond", shape: "diamond", colour: "#bfe8ff", group: "Minerals" },
  "mineral:impact_hydrothermal_cu_zn_au": { label: "Impact hydrothermal Cu-Zn-Au", shape: "pentagon", colour: "#d98f5a", group: "Minerals" },
  "mineral:impact_basin_u": { label: "Impact basin uranium", shape: "hexagon", colour: "#b6e34b", group: "Minerals" },
  ore_deposit: { label: "Ore deposit", shape: "diamond", colour: "#ffd23f", group: "Minerals" },
  volcano: { label: "Volcano", shape: "tri", colour: "#ff3b1f", group: "Landforms" },
  impact_crater: { label: "Impact crater", shape: "ring", colour: "#7df9ff", group: "Landforms" },
  karst_field: { label: "Karst field", shape: "square", colour: "#42d4f4", group: "Landforms" },
  cenote: { label: "Cenote", shape: "circle", colour: "#1e90ff", group: "Landforms" },
  reef_complex: { label: "Reef complex", shape: "hexagon", colour: "#ff79c6", group: "Landforms" },
  granite_dome: { label: "Granite dome", shape: "dome", colour: "#f59bcb", group: "Landforms" },
  pillar_field: { label: "Pillar field", shape: "bars", colour: "#c2a36b", group: "Landforms" },
  dune_erg: { label: "Dune erg", shape: "wave", colour: "#e0cc98", group: "Landforms" },
  canyon: { label: "Canyon", shape: "chevron", colour: "#4aa3ff", group: "Wonders" },
  waterfall: { label: "Waterfall", shape: "drop", colour: "#9ecae1", group: "Wonders" },
  fjord: { label: "Fjord", shape: "chevron", colour: "#5a78dc", group: "Wonders" },
  salt_flat: { label: "Salt flat", shape: "square", colour: "#e3ddd0", group: "Wonders" },
  scabland: { label: "Scabland", shape: "cross", colour: "#a89a7c", group: "Wonders" },
  travertine: { label: "Travertine terraces", shape: "octagon", colour: "#f0e6c8", group: "Wonders" },
  tepui: { label: "Tepui", shape: "pentagon", colour: "#8fe8c8", group: "Wonders" },
  dip_domain: { label: "Dip domain", shape: "bowtie", colour: "#a0a0a0", group: "Structure" },
  intrusive_contact: { label: "Intrusive contact", shape: "plus", colour: "#ff8fb1", group: "Structure" },
};

const GROUP_ORDER = ["Minerals", "Landforms", "Wonders", "Structure", "Other"];

function hashHue(s) {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0;
  return h % 360;
}

/** Symbol key of a record: "mineral:<deposit kind>" for mineral bodies, else its kind. */
export function symbolKey(r) {
  if (r.kind === "mineral_body" && r.payload && typeof r.payload.kind === "string") return `mineral:${r.payload.kind}`;
  return r.kind;
}

/** Symbol of a key; unknown kinds get a hashed hue and a circle (v1's rule). */
export function symbolOf(key) {
  return SYMBOLS[key] || {
    label: prettyKind(String(key).replace(/^mineral:/, "mineral.")),
    shape: "circle",
    colour: `hsl(${hashHue(String(key))}, 65%, 60%)`,
    group: String(key).startsWith("mineral:") ? "Minerals" : "Other",
  };
}

/** Original tonnage of a mineral record in tonnes, or null. */
export function tonnes(r) {
  const kg = r.payload && Number(r.payload.original_tonnage_kg);
  return Number.isFinite(kg) && kg > 0 ? kg / 1000 : null;
}

/** "530 Mt", "12 kt": a tonnage for people. */
export function tonnageText(t) {
  if (t === null || !Number.isFinite(t)) return "-";
  const u = [[1e9, "Gt"], [1e6, "Mt"], [1e3, "kt"]];
  for (const [k, s] of u) if (t >= k) return `${(t / k).toPrecision(3)} ${s}`;
  return `${t.toPrecision(3)} t`;
}

/**
 * Symbol radius (CSS px) per record: minerals 4.4 to 7.2 by tonnage rank within their deposit
 * kind (v1's rule), every other kind 5.
 */
export function radii(records) {
  const byKey = new Map();
  for (const r of records) {
    const t = tonnes(r);
    if (t === null) continue;
    const k = symbolKey(r);
    if (!byKey.has(k)) byKey.set(k, []);
    byKey.get(k).push([t, r.stable_id]);
  }
  const out = new Map();
  for (const list of byKey.values()) {
    list.sort((a, b) => a[0] - b[0]);
    list.forEach(([, id], i) => out.set(id, 4.4 + (2.8 * i) / Math.max(1, list.length - 1)));
  }
  for (const r of records) if (!out.has(r.stable_id)) out.set(r.stable_id, 5);
  return out;
}

/** Traces a symbol path of radius r centred on (x, y). */
export function symbolPath(ctx, shape, x, y, r) {
  const poly = (n, rot = -Math.PI / 2, rr = r) => {
    for (let k = 0; k < n; k++) {
      const a = rot + (2 * Math.PI * k) / n;
      const px = x + rr * Math.cos(a);
      const py = y + rr * Math.sin(a);
      if (k) ctx.lineTo(px, py);
      else ctx.moveTo(px, py);
    }
    ctx.closePath();
  };
  ctx.beginPath();
  switch (shape) {
    case "tri": poly(3, -Math.PI / 2, r * 1.15); break;
    case "tridown": poly(3, Math.PI / 2, r * 1.15); break;
    case "diamond": poly(4, -Math.PI / 2, r * 1.15); break;
    case "square": ctx.rect(x - r * 0.85, y - r * 0.85, r * 1.7, r * 1.7); break;
    case "pentagon": poly(5); break;
    case "hexagon": poly(6, 0); break;
    case "octagon": poly(8, Math.PI / 8); break;
    case "star":
      for (let k = 0; k < 10; k++) {
        const a = -Math.PI / 2 + (Math.PI * k) / 5;
        const rr = k % 2 ? r * 0.5 : r * 1.2;
        if (k) ctx.lineTo(x + rr * Math.cos(a), y + rr * Math.sin(a));
        else ctx.moveTo(x + rr * Math.cos(a), y + rr * Math.sin(a));
      }
      ctx.closePath();
      break;
    case "drop":
      ctx.moveTo(x, y - r * 1.3);
      ctx.quadraticCurveTo(x + r * 1.1, y + r * 0.1, x, y + r);
      ctx.quadraticCurveTo(x - r * 1.1, y + r * 0.1, x, y - r * 1.3);
      ctx.closePath();
      break;
    case "dome":
      ctx.arc(x, y + r * 0.45, r, Math.PI, 0);
      ctx.closePath();
      break;
    case "chevron":
      ctx.moveTo(x - r, y - r * 0.6);
      ctx.lineTo(x, y + r * 0.7);
      ctx.lineTo(x + r, y - r * 0.6);
      ctx.lineTo(x + r * 0.45, y - r * 0.6);
      ctx.lineTo(x, y);
      ctx.lineTo(x - r * 0.45, y - r * 0.6);
      ctx.closePath();
      break;
    case "bars":
      for (const dx of [-0.7, 0, 0.7]) ctx.rect(x + dx * r - r * 0.22, y - r, r * 0.44, r * 2);
      break;
    case "wave":
      ctx.moveTo(x - r, y + r * 0.3);
      ctx.quadraticCurveTo(x - r * 0.5, y - r, x, y + r * 0.3);
      ctx.quadraticCurveTo(x + r * 0.5, y - r, x + r, y + r * 0.3);
      ctx.lineTo(x + r, y + r * 0.8);
      ctx.lineTo(x - r, y + r * 0.8);
      ctx.closePath();
      break;
    case "plus":
    case "cross": {
      const t = r * 0.38;
      const rot = shape === "cross" ? Math.PI / 4 : 0;
      const pts = [[-t, -r], [t, -r], [t, -t], [r, -t], [r, t], [t, t], [t, r], [-t, r], [-t, t], [-r, t], [-r, -t], [-t, -t]];
      pts.forEach(([u, v], k) => {
        const px = x + u * Math.cos(rot) - v * Math.sin(rot);
        const py = y + u * Math.sin(rot) + v * Math.cos(rot);
        if (k) ctx.lineTo(px, py);
        else ctx.moveTo(px, py);
      });
      ctx.closePath();
      break;
    }
    case "bowtie":
      ctx.moveTo(x - r, y - r * 0.8);
      ctx.lineTo(x + r, y + r * 0.8);
      ctx.lineTo(x + r, y - r * 0.8);
      ctx.lineTo(x - r, y + r * 0.8);
      ctx.closePath();
      break;
    case "ring":
    case "circle":
    default:
      ctx.arc(x, y, r, 0, 2 * Math.PI);
  }
}

/**
 * Map overlay of anchored records (Viewport.addOverlay): symbols, footprints of the hovered
 * and selected records, and dashed parent links between a mineral body and its parent.
 */
export class SitesOverlay {
  constructor() {
    this.records = [];
    this.byId = new Map();
    this.radius = new Map();
    this.hidden = new Set(loadHidden());
    this.showDead = false;
    this.hover = null;
    this.selected = null;
    this.drawn = [];
    this.on = false;
    this.legendOpen = true;
  }

  setData(resp) {
    this.records = resp ? resp.records : [];
    this.byId = new Map(this.records.map((r) => [r.stable_id, r]));
    this.radius = radii(this.records);
  }

  /** Records drawn under the current filters. */
  visible() {
    return this.records.filter((r) => r.status !== "unborn" && (this.showDead || r.status === "alive") &&
      !this.hidden.has(symbolKey(r)));
  }

  /** Legend rows grouped: [{ group, rows: [{ key, label, shape, colour, count, hidden }] }]. */
  legend() {
    const counts = new Map();
    for (const r of this.records) {
      if (r.status === "unborn" || (!this.showDead && r.status !== "alive")) continue;
      const k = symbolKey(r);
      counts.set(k, (counts.get(k) || 0) + 1);
    }
    const groups = new Map();
    for (const [key, count] of counts) {
      const s = symbolOf(key);
      if (!groups.has(s.group)) groups.set(s.group, []);
      groups.get(s.group).push({ key, label: s.label, shape: s.shape, colour: s.colour, count, hidden: this.hidden.has(key) });
    }
    return GROUP_ORDER.filter((g) => groups.has(g)).map((g) => ({
      group: g,
      rows: groups.get(g).sort((a, b) => b.count - a.count || a.label.localeCompare(b.label)),
    }));
  }

  toggle(key, solo = false) {
    if (solo) {
      const all = new Set(this.records.map(symbolKey));
      this.hidden = new Set([...all].filter((k) => k !== key));
    } else if (this.hidden.has(key)) this.hidden.delete(key);
    else this.hidden.add(key);
    saveHidden(this.hidden);
  }

  draw(ctx, view) {
    this.drawn = [];
    if (!this.on || !this.records.length) return;
    const px = view.px;
    const list = this.visible();
    ctx.save();
    // Footprints of the hovered and selected records (a geodesic circle of footprint_radius_m).
    for (const id of [this.hover, this.selected]) {
      const r = id && this.byId.get(id);
      if (!r || !view.radiusM) continue;
      const ang = r.footprint_radius_m / view.radiusM;
      if (!(ang > 0)) continue;
      const ring = [];
      for (let k = 0; k <= 48; k++) ring.push(offsetDir(r.pos_unit, ang, (2 * Math.PI * k) / 48));
      ctx.strokeStyle = symbolOf(symbolKey(r)).colour;
      ctx.fillStyle = "rgba(255, 255, 255, 0.06)";
      ctx.lineWidth = 1.2 * px;
      view.polyline(ring, true);
    }
    // Parent links (a placer to the deposit it was eroded from).
    ctx.setLineDash([4 * px, 3 * px]);
    ctx.lineWidth = 1 * px;
    ctx.strokeStyle = "rgba(255, 210, 63, 0.6)";
    for (const r of list) {
      const parent = r.links.find((l) => l.role === "parent_deposit_id");
      const p = parent && this.byId.get(parent.stable_id);
      if (p) view.polyline([r.pos_unit, p.pos_unit]);
    }
    ctx.setLineDash([]);
    // Pins nudged apart when several share one spot, as v1 did.
    const taken = new Map();
    for (const r of list) {
      const p = view.project(r.pos_unit);
      if (!p) continue;
      const key = `${Math.round(p[0] / (6 * px))},${Math.round(p[1] / (6 * px))}`;
      const n = taken.get(key) || 0;
      taken.set(key, n + 1);
      const a = n * 2.39996;
      const nudge = n ? 9 * px * Math.sqrt(n) : 0;
      const x = p[0] + nudge * Math.cos(a);
      const y = p[1] + nudge * Math.sin(a);
      const s = symbolOf(symbolKey(r));
      const rad = (this.radius.get(r.stable_id) || 5) * px;
      symbolPath(ctx, s.shape, x, y, rad);
      ctx.globalAlpha = r.status === "alive" ? 1 : 0.45;
      if (s.shape === "ring") {
        ctx.lineWidth = 2.2 * px;
        ctx.strokeStyle = s.colour;
        ctx.stroke();
      } else {
        ctx.fillStyle = s.colour;
        ctx.fill();
        ctx.lineWidth = 1 * px;
        ctx.strokeStyle = "rgba(0, 0, 0, 0.75)";
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
      if (r.stable_id === this.selected || r.stable_id === this.hover) {
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 1.5 * px;
        ctx.beginPath();
        ctx.arc(x, y, rad + 3.5 * px, 0, 2 * Math.PI);
        ctx.stroke();
      }
      this.drawn.push({ id: r.stable_id, x: x / px, y: y / px, r: rad / px });
    }
    ctx.restore();
  }

  /** Record under (x, y) CSS px: within its symbol radius plus 4 px (v1's hit rule). */
  hit(x, y) {
    let best = null;
    let bd = Infinity;
    for (const d of this.drawn) {
      const q = Math.hypot(d.x - x, d.y - y);
      if (q <= d.r + 4 && q < bd) {
        bd = q;
        best = d.id;
      }
    }
    return best;
  }
}

/** Direction at angular distance `ang` from unit vector p along bearing `bearing` (from north). */
export function offsetDir(p, ang, bearing) {
  const north = [0, 1, 0];
  let e = [north[1] * p[2] - north[2] * p[1], north[2] * p[0] - north[0] * p[2], north[0] * p[1] - north[1] * p[0]];
  let len = Math.hypot(e[0], e[1], e[2]);
  if (len < 1e-9) {
    e = [1, 0, 0];
    len = 1;
  }
  e = e.map((v) => v / len);
  const n = [p[1] * e[2] - p[2] * e[1], p[2] * e[0] - p[0] * e[2], p[0] * e[1] - p[1] * e[0]];
  const t = [0, 1, 2].map((k) => Math.cos(bearing) * n[k] + Math.sin(bearing) * e[k]);
  return [0, 1, 2].map((k) => Math.cos(ang) * p[k] + Math.sin(ang) * t[k]);
}

/** One-line hover text of a record (v1's hover card: family, commodity, size, footprint, age). */
export function hoverText(r, simTimeS) {
  const s = symbolOf(symbolKey(r));
  const t = tonnes(r);
  const age = Number.isFinite(simTimeS) ? `formed ${((simTimeS - r.birth_time_s) / 3.15576e13).toFixed(1)} Myr ago` : "";
  const primary = primaryProduct(r);
  const commodity = primary ? `${commodityName(primary.commodity)} ${gradeText(primary)}`
    : r.payload && typeof r.payload.primary_commodity === "string" ? commodityName(r.payload.primary_commodity) : "";
  const parts = [s.label, r.status === "alive" ? "" : r.status, commodity, t !== null ? tonnageText(t) : "",
    `footprint ${fmt(r.footprint_radius_m / 1000)} km`, age];
  return parts.filter(Boolean).join("  |  ");
}

// ---------------------------------------------------------------------------------------------
// Rich mineral deposit cards (Wave 1B payloads): commodity, grade, products, scorecard, body
// ---------------------------------------------------------------------------------------------

/** Mineral-system scorecard terms in the order the formation event records them. */
export const SCORE_TERMS = ["source", "driver", "pathway", "trap", "host", "clock"];

/** Commodity display name: "c:copper" becomes "copper", "c:crude_oil" "crude oil". */
export function commodityName(key) {
  const k = String(key || "");
  const i = k.indexOf(":");
  return (i >= 0 ? k.slice(i + 1) : k).replace(/_/g, " ");
}

/** Number with a few significant digits and no trailing noise. */
function sig(v, digits = 3) {
  if (!Number.isFinite(v)) return "-";
  if (v === 0) return "0";
  const a = Math.abs(v);
  if (a >= 1e4 || a < 1e-3) return v.toExponential(2);
  return String(Number(v.toPrecision(digits)));
}

/**
 * Grade of a product in its published unit (USGS percent or g/t), or for bulk commodities the
 * ore itself; `grade` (the mass fraction) when no reported unit is given.
 */
export function gradeText(p) {
  if (!p) return "-";
  const unit = p.grade_reported_unit;
  const v = Number(p.grade_reported);
  if (unit === "percent" && Number.isFinite(v)) return `${sig(v)} %`;
  if (unit === "g/t" && Number.isFinite(v)) return `${sig(v)} g/t`;
  if (unit === "mass_fraction" && Number(p.grade) >= 1) return "bulk (the ore is the commodity)";
  const g = Number(p.grade);
  return Number.isFinite(g) ? `${sig(100 * g)} % by mass` : "-";
}

/** The primary product of a mineral record's payload, or null. */
export function primaryProduct(r) {
  const p = r && r.payload;
  const list = p && Array.isArray(p.products) ? p.products : [];
  return list.find((x) => x && x.role === "primary") ||
    list.find((x) => x && x.commodity === p.primary_commodity) || null;
}

/** Score bars of a scorecard: favourability, then each term, the limiting term flagged. */
export function scoreBars(scores) {
  const row = (name, v, cls) => {
    const fill = el("span", { class: `score-fill ${cls}` });
    fill.style.width = `${Math.max(0, Math.min(1, Number(v) || 0)) * 100}%`;
    return el("div", { class: `score-row ${cls}` },
      el("span", { class: "score-name" }, name),
      el("span", { class: "score-bar" }, fill),
      el("span", { class: "score-val mono" }, Number.isFinite(Number(v)) ? Number(v).toFixed(2) : "-"));
  };
  return el("div", { class: "scores" },
    row("favourability", scores.favourability, "fav"),
    SCORE_TERMS.map((t) => row(t, scores[t], t === scores.limiting ? "limiting" : "")),
    scores.limiting ? el("div", { class: "dim" }, "Limiting factor: ", el("b", {}, scores.limiting),
      " (the smallest term; favourability is their product)") : null);
}

/** Card sections of a Wave 1B mineral body payload (empty for lens-only payloads). */
export function mineralSections(r) {
  const p = r.payload;
  if (!p || typeof p !== "object" || r.kind !== "mineral_body") return [];
  const out = [];
  const primary = primaryProduct(r);
  if (typeof p.primary_commodity === "string") {
    const rows = [
      ["primary commodity", commodityName(p.primary_commodity)],
      ["grade", primary ? gradeText(primary) : Number.isFinite(p.grade) ? `${sig(100 * p.grade)} % by mass` : "-"],
    ];
    if (primary && primary.grade_basis) rows.push(["grade basis", primary.grade_basis]);
    if (Number.isFinite(p.ore_tonnage_t)) rows.push(["ore tonnage", tonnageText(p.ore_tonnage_t)]);
    if (primary && Number.isFinite(primary.tonnage_t)) rows.push(["contained " + commodityName(primary.commodity), tonnageText(primary.tonnage_t)]);
    if (Number.isFinite(p.remaining_tonnage_kg)) rows.push(["remaining (in place)", tonnageText(p.remaining_tonnage_kg / 1000)]);
    if (typeof p.deposit_type === "string") rows.push(["deposit type", p.deposit_type]);
    if (Number.isFinite(p.top_depth_m) && Number.isFinite(p.bottom_depth_m)) {
      rows.push(["depth", p.top_depth_m <= 0 ? `crops out, base ${fmt(p.bottom_depth_m, "m")}` : `${fmt(p.top_depth_m, "m")} to ${fmt(p.bottom_depth_m, "m")} below the surface`]);
    }
    out.push(el("h4", {}, "Commodity and grade"), kvTable(rows));
  }
  if (Array.isArray(p.products) && p.products.length) {
    out.push(el("h4", {}, `Products (${p.products.length})`),
      dataTable(["commodity", "grade", "contained", "role"],
        p.products.map((x) => [commodityName(x.commodity), gradeText(x), Number.isFinite(x.tonnage_t) ? tonnageText(x.tonnage_t) : "-", x.role || ""])));
  }
  if (p.scores && typeof p.scores === "object") out.push(el("h4", {}, "Mineral system scorecard"), scoreBars(p.scores));
  const b = p.body;
  if (b && typeof b === "object") {
    const dims = [b.rx_m, b.ry_m, b.rz_m].every(Number.isFinite)
      ? `${fmt(2 * b.rx_m, "m")} along strike x ${fmt(2 * b.ry_m, "m")} across x ${fmt(2 * b.rz_m, "m")} tall` : "-";
    out.push(el("h4", {}, "Body"), kvTable([
      ["shape", `${String(b.shape || "-").replace(/_/g, " ")}${b.source_shape && b.source_shape !== b.shape ? ` (${String(b.source_shape).replace(/_/g, " ")})` : ""}`],
      ["size", dims],
      ["strike / dip", `${fmt(b.yaw_deg)} deg from east / ${fmt(b.dip_deg)} deg`],
      ["volume", Number.isFinite(b.volume_m3) ? fmt(b.volume_m3, "m^3") : "-"],
      ["rock", b.rock_key ? String(b.rock_key).replace(/^.*:/, "").replace(/_/g, " ") : "-"],
    ]));
    if (Array.isArray(b.zones) && b.zones.length) {
      out.push(dataTable(["zone", "where", "commodity", "rock"], b.zones.map((z) => [
        String(z.name || "").replace(/_/g, " "),
        z.position === "cap" ? `cap ${fmt(z.thickness_m, "m")}` : `${z.position} ${sig(z.inner_frac, 2)}..${sig(z.radius_frac, 2)}`,
        z.commodity ? commodityName(z.commodity) : "",
        z.rock_key ? String(z.rock_key).replace(/^.*:/, "").replace(/_/g, " ") : "",
      ])));
    }
  }
  return out;
}

/** Readable payload rows of a record (metrics first for landforms and wonders). */
function recordRows(r) {
  const p = r.payload;
  if (!p || typeof p !== "object") return [];
  const rows = [];
  const add = (k, v) => {
    if (v === null || v === undefined) return;
    rows.push([k.replace(/_/g, " "), typeof v === "number" ? fmt(v) : typeof v === "object" ? JSON.stringify(v) : String(v)]);
  };
  if (r.kind === "mineral_body") {
    add("deposit kind", p.deposit_kind || p.kind);
    const t = tonnes(r);
    if (t !== null) rows.push(["original tonnage", tonnageText(t)]);
    if (Number(p.irreversible_eroded_kg) > 0) rows.push(["eroded", tonnageText(p.irreversible_eroded_kg / 1000)]);
    add("lens offset m", p.offset_m);
    add("lens thickness m", p.thickness_m);
    if (p.provenance) add("preservation", p.provenance.preservation_note);
    return rows;
  }
  const obs = p.landform_observation;
  if (obs && obs.metrics && typeof obs.metrics === "object") {
    for (const [k, v] of Object.entries(obs.metrics)) add(k, v);
  }
  for (const [k, v] of Object.entries(p)) {
    if (k === "landform_observation" || rows.length >= 14) continue;
    if (typeof v === "number" || typeof v === "string") add(k, v);
  }
  return rows;
}

/**
 * Site card: what it is, when and where, its metrics, linked records and events, and
 * "Why here?": the cause chain from its formation (landforms and wonders) or source event
 * (minerals) through the event log.
 * ctx: { eventsById, sitesById, simTimeS, onEvent(id), onSite(id), onLookAt(dir), onSection(r) }
 */
export function siteCard(r, ctx) {
  const s = symbolOf(symbolKey(r));
  const sw = el("i", { class: "swatch" });
  sw.style.background = s.colour;
  const link = (id) => {
    const ev = ctx.eventsById.get(id);
    if (ev) return el("button", { class: "linkbtn", onclick: () => ctx.onEvent(id), title: id }, prettyKind(ev.kind), el("span", { class: "dim mono" }, ` e${ev.epoch}`));
    const site = ctx.sitesById.get(id);
    if (site) return el("button", { class: "linkbtn", onclick: () => ctx.onSite(id), title: id }, symbolOf(symbolKey(site)).label);
    return el("span", { class: "mono dim" }, id);
  };
  const root = r.links.find((l) => l.role === "formation_event") || r.links.find((l) => l.role === "source_event");
  const chain = root ? causeChain(ctx.eventsById, root.stable_id, 4) : [];
  return el("div", { class: "panel-section" },
    el("h3", {}, sw, s.label, " ", el("span", { class: `badge ${r.status === "alive" ? "ok" : "dead"}` }, r.status)),
    kvTable([
      ["kind", `${r.kind} (${r.family})`],
      ["id", r.stable_id],
      ["where", latLonText(r.lat_deg, r.lon_deg)],
      ["born", `${myr(r.birth_time_s)}${Number.isFinite(ctx.simTimeS) ? ` (${((ctx.simTimeS - r.birth_time_s) / 3.15576e13).toFixed(1)} Myr before this epoch)` : ""}`],
      ["died", r.death_time_s === null ? "-" : myr(r.death_time_s)],
      ["footprint", `${fmt(r.footprint_radius_m / 1000)} km radius`],
      ...recordRows(r),
    ]),
    mineralSections(r),
    r.links.length ? el("h4", {}, "Linked") : null,
    r.links.length ? kvTable(r.links.map((l) => [l.role.replace(/_/g, " "), link(l.stable_id)])) : null,
    el("h4", {}, "Why here?"),
    chain.length
      ? chainList(chain.map((c) => ({ ...c, depth: c.depth + 1 })), link)
      : el("div", { class: "dim" }, root ? "The forming event is not in this snapshot's log." :
        "This record names no formation or source event, so its cause chain cannot be traced."),
    el("div", { class: "btn-row" },
      el("button", { onclick: () => ctx.onLookAt(dirOf(r.lat_deg, r.lon_deg)) }, "Turn the globe here"),
      el("button", { onclick: () => ctx.onSection(r) }, "Section through here")));
}

/** HUD legend of the sites overlay: grouped kinds with symbol, count and a toggle. */
export function renderSitesLegend(root, overlay, onChange) {
  const groups = overlay.legend();
  const dead = el("input", { type: "checkbox", checked: overlay.showDead });
  dead.addEventListener("change", () => {
    overlay.showDead = dead.checked;
    onChange();
  });
  const open = overlay.legendOpen !== false;
  const fold = el("button", {
    class: "icon",
    title: open ? "fold the legend away from the map" : "show the legend",
    onclick: () => {
      overlay.legendOpen = !open;
      renderSitesLegend(root, overlay, onChange);
    },
  }, open ? "hide" : "show");
  setChildren(root,
    el("div", { class: "sl-head" }, el("b", {}, "Sites"), el("span", { class: "spacer" }),
      open ? el("label", { class: "chk", title: "also show records eroded, subducted or otherwise ended before this epoch" }, dead, "ended") : null,
      fold),
    !open ? null : groups.length ? groups.map((g) => el("div", { class: "sl-group" },
      el("div", { class: "sl-gname" }, g.group),
      g.rows.map((row) => {
        const c = el("canvas", { class: "sl-sym", width: 18, height: 18 });
        const x = c.getContext && c.getContext("2d");
        if (x) {
          symbolPath(x, row.shape, 9, 9, 5.5);
          if (row.shape === "ring") {
            x.strokeStyle = row.colour;
            x.lineWidth = 2;
            x.stroke();
          } else {
            x.fillStyle = row.colour;
            x.fill();
            x.strokeStyle = "rgba(0,0,0,0.7)";
            x.stroke();
          }
        }
        return el("button", {
          class: `sl-row ${row.hidden ? "off" : ""}`,
          title: "click: show or hide; Alt-click: show only this kind",
          onclick: (ev) => {
            overlay.toggle(row.key, ev.altKey);
            onChange();
          },
        }, c, el("span", {}, row.label), el("span", { class: "dim mono" }, String(row.count)));
      }))) : el("div", { class: "dim" }, "No anchored records at this epoch."));
}

function loadHidden() {
  try {
    const v = JSON.parse(localStorage.getItem("dtstudio.sites.hidden") || "[]");
    return Array.isArray(v) ? v : [];
  } catch (_) {
    return [];
  }
}

function saveHidden(set) {
  try {
    localStorage.setItem("dtstudio.sites.hidden", JSON.stringify([...set]));
  } catch (_) {
    // Storage blocked: the filter still applies for this page.
  }
}
