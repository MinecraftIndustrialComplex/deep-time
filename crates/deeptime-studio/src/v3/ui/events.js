// SPDX-License-Identifier: MPL-2.0
// Causal event log: the Events inspector tab, event markers on the map, the cause chain, and
// the per-epoch event histogram drawn along the Time Player (merged from the v1 workbench's
// event ticker, kind filter, event card with "Caused by" / "Led to", markers that fade with
// age, and the timeline's stacked event histogram).
//
// Data: GET /api/v3/runs/{run}/epochs/{epoch}/events (EventsResponse). Every event carries its
// causes and its effects (the reverse index) as hex ids, so chains never lose 64-bit precision.

import { el, kvTable, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";

const SECONDS_PER_MYR = 3.15576e13;

/** Colour of each event domain (the first segment of a namespaced kind). */
export const DOMAIN_COLOURS = {
  tectonics: "#e6194b",
  mantle: "#ff5a1f",
  landforms: "#f0a020",
  hydrology: "#1e90ff",
  mineral: "#ffd700",
};

/** Colours of individual kinds, after v1's KIND_COLOURS where the process is the same. */
const KIND_COLOURS = {
  "tectonics.boundary_born.ridge": "#4363d8",
  "tectonics.boundary_born.trench": "#b04adf",
  "tectonics.boundary_born.rift": "#f58231",
  "tectonics.boundary_born.collision_orogen": "#e6194b",
  "tectonics.boundary_born.transform": "#9aa0a8",
  "tectonics.segment_identity": "#6c7480",
  "mantle.plume_birth": "#ff5a1f",
  "mantle.lip_eruption": "#ff1f1f",
  "mantle.plume_death": "#a9a9a9",
  "mantle.thermal_epoch": "#80614a",
  "landforms.arc_volcano_formed": "#e8552d",
  "landforms.hotspot_shield_formed": "#ffc02e",
  "landforms.impact": "#7df9ff",
  "landforms.lip_emplaced": "#9a8a7a",
  "landforms.granite_dome_exhumed": "#f59bcb",
  "landforms.karst_formed": "#42d4f4",
  "landforms.tepui_formed": "#8fe8c8",
  "landforms.pillar_field_formed": "#c2a36b",
  "landforms.dune_erg_formed": "#e0cc98",
  "hydrology.canyon_incised": "#1e90ff",
  "hydrology.salt_flat_precipitated": "#e3ddd0",
  "hydrology.waterfall_formed": "#9ecae1",
  "hydrology.travertine_terrace": "#f0e6c8",
  "mineral.porphyry_formed": "#d95926",
  "mineral.orogenic_gold_formed": "#c98500",
  "mineral.impact_nicu_formed": "#7a9a3a",
  "mineral.vms_formed": "#3987e5",
  "mineral.travertine_formed": "#f0e6c8",
};

function hashHue(s) {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0;
  return h % 360;
}

/** Domain of a namespaced kind. */
export function domainOf(kind) {
  const s = String(kind || "");
  const i = s.indexOf(".");
  return i < 0 ? s : s.slice(0, i);
}

/** CSS colour of a kind: its own, then an ended boundary dimmed, then its domain, then a hash. */
export function kindColour(kind) {
  const k = String(kind || "");
  if (KIND_COLOURS[k]) return KIND_COLOURS[k];
  if (k.startsWith("tectonics.boundary_ended.")) return "#8a8f98";
  const d = DOMAIN_COLOURS[domainOf(k)];
  return d || `hsl(${hashHue(k)}, 70%, 60%)`;
}

/** Colour of a domain for the histogram. */
export function domainColour(domain) {
  return DOMAIN_COLOURS[domain] || `hsl(${hashHue(domain)}, 55%, 55%)`;
}

/** "tectonics.boundary_born.ridge" becomes "Boundary born / ridge". */
export function prettyKind(kind) {
  const parts = String(kind || "").split(".");
  const rest = (parts.length > 1 ? parts.slice(1) : parts).join(" / ").replace(/_/g, " ");
  return rest.charAt(0).toUpperCase() + rest.slice(1);
}

/** Age label of a simulation time, e.g. "123.45 Myr". */
export function myr(simTimeS) {
  return Number.isFinite(simTimeS) ? `${(simTimeS / SECONDS_PER_MYR).toFixed(2)} Myr` : "-";
}

/** "12.3 N 45.6 E" of a position, or "planet-wide". */
export function latLonText(lat, lon) {
  if (lat === null || lat === undefined || lon === null || lon === undefined) return "planet-wide";
  const ns = lat >= 0 ? "N" : "S";
  const ew = lon >= 0 ? "E" : "W";
  return `${Math.abs(lat).toFixed(1)} ${ns}  ${Math.abs(lon).toFixed(1)} ${ew}`;
}

/** Unit direction of a lat/lon in degrees (the planet frame of sphere.js: +Y north). */
export function dirOf(latDeg, lonDeg) {
  const la = (latDeg * Math.PI) / 180;
  const lo = (lonDeg * Math.PI) / 180;
  return [Math.cos(la) * Math.sin(lo), Math.sin(la), Math.cos(la) * Math.cos(lo)];
}

/**
 * Breadth-first cause chain of `rootId` (v1 "Why here": up to `maxDepth` levels): rows
 * { id, depth, event } where event is null for a cause outside the log (an anchored record or a
 * formation). Each id appears once, at its shallowest depth.
 */
export function causeChain(byId, rootId, maxDepth = 4) {
  const out = [];
  const seen = new Set([rootId]);
  let level = [rootId];
  for (let depth = 0; depth <= maxDepth && level.length; depth++) {
    const next = [];
    for (const id of level) {
      const ev = byId.get(id) || null;
      out.push({ id, depth, event: ev });
      if (!ev || depth === maxDepth) continue;
      for (const c of ev.causes) {
        if (!seen.has(c)) {
          seen.add(c);
          next.push(c);
        }
      }
    }
    level = next;
  }
  return out;
}

/**
 * Events per epoch and domain: { epochs, domains, counts: Map(epoch -> Map(domain -> n)),
 * max } over `epochs` (the run's published epochs).
 */
export function epochHistogram(events, epochs) {
  const counts = new Map(epochs.map((e) => [e, new Map()]));
  const domains = new Set();
  for (const ev of events) {
    const row = counts.get(ev.epoch);
    if (!row) continue;
    domains.add(ev.domain);
    row.set(ev.domain, (row.get(ev.domain) || 0) + 1);
  }
  let max = 0;
  for (const row of counts.values()) {
    let s = 0;
    for (const n of row.values()) s += n;
    max = Math.max(max, s);
  }
  return { epochs: [...epochs], domains: [...domains].sort(), counts, max };
}

/**
 * Draws the histogram as stacked bars (square-root height, as v1 did, so quiet epochs stay
 * visible next to busy ones) with the current epoch highlighted.
 */
export function drawHistogram(canvas, hist, current, hidden = new Set()) {
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, w, h);
  const n = hist ? hist.epochs.length : 0;
  if (!n || !hist.max) return;
  const bw = w / n;
  const scale = (h - 1) / Math.sqrt(hist.max);
  hist.epochs.forEach((e, i) => {
    const row = hist.counts.get(e);
    let total = 0;
    for (const [d, c] of row) if (!hidden.has(d)) total += c;
    if (!total) return;
    const full = Math.sqrt(total) * scale;
    let y = h;
    for (const d of hist.domains) {
      const c = row.get(d) || 0;
      if (!c || hidden.has(d)) continue;
      const seg = (full * c) / total;
      ctx.fillStyle = domainColour(d);
      ctx.globalAlpha = e === current ? 1 : 0.62;
      ctx.fillRect(i * bw + 0.5, y - seg, Math.max(1, bw - 1), seg);
      y -= seg;
    }
  });
  ctx.globalAlpha = 1;
  const ci = hist.epochs.indexOf(current);
  if (ci >= 0) {
    ctx.strokeStyle = "rgba(0, 208, 255, 0.9)";
    ctx.lineWidth = Math.max(1, dpr);
    ctx.strokeRect(ci * bw + 0.5, 0.5, Math.max(1, bw - 1), h - 1);
  }
}

/**
 * Map markers of positioned events at or before `epoch`: events of this epoch glow, older
 * ones fade over `fadeEpochs` (v1 faded markers over 24 Myr), the selected one is ringed.
 */
export function eventMarks(events, epoch, { hidden = new Set(), selected = null, fadeEpochs = 12 } = {}) {
  const out = [];
  for (const ev of events) {
    if (ev.lat_deg === null || ev.epoch > epoch || hidden.has(ev.domain)) continue;
    const age = epoch - ev.epoch;
    const sel = ev.stable_id === selected;
    if (age > fadeEpochs && !sel) continue;
    out.push({
      id: ev.stable_id,
      dir: dirOf(ev.lat_deg, ev.lon_deg),
      colour: kindColour(ev.kind),
      alpha: sel ? 1 : Math.max(0.2, 1 - age / (fadeEpochs + 1)),
      fresh: age === 0,
      selected: sel,
    });
  }
  return out;
}

/** Overlay drawing the event markers (Viewport.addOverlay). */
export class EventMarkersOverlay {
  constructor() {
    this.marks = [];
    this.drawn = [];
  }
  setMarks(marks) {
    this.marks = marks || [];
  }
  draw(ctx, view) {
    this.drawn = [];
    if (!this.marks.length) return;
    const px = view.px;
    ctx.save();
    for (const m of this.marks) {
      const p = view.project(m.dir);
      if (!p) continue;
      this.drawn.push({ id: m.id, x: p[0] / px, y: p[1] / px });
      ctx.globalAlpha = m.alpha;
      ctx.fillStyle = m.colour;
      ctx.beginPath();
      ctx.arc(p[0], p[1], (m.fresh ? 3.6 : 2.6) * px, 0, 2 * Math.PI);
      ctx.fill();
      ctx.lineWidth = 1 * px;
      ctx.strokeStyle = "rgba(0, 0, 0, 0.7)";
      ctx.stroke();
      if (m.fresh) {
        ctx.globalAlpha = 0.55;
        ctx.strokeStyle = m.colour;
        ctx.lineWidth = 1.5 * px;
        ctx.beginPath();
        ctx.arc(p[0], p[1], 7 * px, 0, 2 * Math.PI);
        ctx.stroke();
      }
      if (m.selected) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "#ffffff";
        ctx.setLineDash([3 * px, 2 * px]);
        ctx.lineWidth = 1.5 * px;
        ctx.beginPath();
        ctx.arc(p[0], p[1], 10 * px, 0, 2 * Math.PI);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }
    ctx.restore();
  }
  /** Id of the marker within `slop` CSS px of (x, y), nearest first. */
  hit(x, y, slop = 6) {
    let best = null;
    let bd = slop * slop;
    for (const d of this.drawn) {
      const q = (d.x - x) ** 2 + (d.y - y) ** 2;
      if (q <= bd) {
        bd = q;
        best = d.id;
      }
    }
    return best;
  }
}

function payloadRows(payload) {
  if (!payload || typeof payload !== "object") return [];
  return Object.entries(payload).map(([k, v]) => [
    k.replace(/_/g, " "),
    typeof v === "number" ? fmt(v) : v !== null && typeof v === "object" ? JSON.stringify(v) : String(v),
  ]);
}

/**
 * The Events inspector tab: domain filter, a details card (event or anchored record), and the
 * newest-first list of events up to the shown epoch.
 * handlers: { onSelect(id), onLookAt(dir), onJump(epoch), onFilter(hiddenDomains),
 *             onShowMap(on), siteName(id) -> string|null, onSite(id) }
 */
export class EventsPanel {
  constructor(root, handlers) {
    this.root = root;
    this.h = handlers;
    this.resp = null;
    this.byId = new Map();
    this.epoch = null;
    this.limit = 200;
    this.hidden = new Set(loadHidden());
    this.thisEpoch = false;
    this.cardNode = null;
    this.build();
  }

  build() {
    this.head = el("div", { class: "ev-head" });
    this.chips = el("div", { class: "ev-chips" });
    this.card = el("div", { class: "ev-card" });
    this.list = el("div", { class: "ev-list" });
    this.more = el("button", { class: "icon", onclick: () => { this.limit += 200; this.renderList(); } }, "Show more");
    setChildren(this.root, this.head, this.chips, this.card, this.list, this.more);
    this.renderHead();
  }

  renderHead() {
    const showMap = el("input", { type: "checkbox", id: "ev-map", checked: !!this.mapOn });
    showMap.addEventListener("change", () => this.h.onShowMap(showMap.checked));
    const only = el("input", { type: "checkbox", checked: this.thisEpoch });
    only.addEventListener("change", () => {
      this.thisEpoch = only.checked;
      this.renderList();
    });
    const n = this.resp ? this.visible().length : 0;
    setChildren(this.head,
      el("span", { class: "mono" }, this.resp ? `${n} of ${this.resp.event_count} events up to epoch ${this.epoch}` : "no events loaded"),
      el("span", { class: "spacer" }),
      el("label", { class: "chk", title: "draw positioned events on the map (key M)" }, showMap, "On map"),
      el("label", { class: "chk", title: "only the events committed at the shown epoch" }, only, "This epoch"));
  }

  setMapOn(on) {
    this.mapOn = on;
    const cb = this.head.querySelector("#ev-map");
    if (cb) cb.checked = on;
  }

  /** resp: EventsResponse of the shown epoch (or null). */
  setData(resp, epoch) {
    this.resp = resp;
    this.epoch = epoch;
    this.byId = new Map(resp ? resp.events.map((e) => [e.stable_id, e]) : []);
    this.renderHead();
    this.renderChips();
    this.renderList();
  }

  visible() {
    if (!this.resp) return [];
    return this.resp.events.filter((e) => !this.hidden.has(e.domain) && (!this.thisEpoch || e.epoch === this.epoch));
  }

  renderChips() {
    if (!this.resp) {
      setChildren(this.chips);
      return;
    }
    const byDomain = new Map();
    for (const k of this.resp.kinds) byDomain.set(k.domain, (byDomain.get(k.domain) || 0) + k.count);
    setChildren(this.chips, [...byDomain.entries()].map(([d, n]) => {
      const sw = el("i", { class: "swatch" });
      sw.style.background = domainColour(d);
      return el("button", {
        class: `chip ${this.hidden.has(d) ? "off" : ""}`,
        title: "click: show or hide this domain; Alt-click: show only this domain",
        onclick: (ev) => {
          if (ev.altKey) {
            this.hidden = new Set([...byDomain.keys()].filter((x) => x !== d));
          } else if (this.hidden.has(d)) this.hidden.delete(d);
          else this.hidden.add(d);
          saveHidden(this.hidden);
          this.renderChips();
          this.renderHead();
          this.renderList();
          this.h.onFilter(this.hidden);
        },
      }, sw, `${d} ${n}`);
    }));
  }

  renderList() {
    const rows = this.visible();
    const shown = rows.slice(-this.limit).reverse();
    setChildren(this.list, shown.map((e) => {
      const dot = el("i", { class: "swatch" });
      dot.style.background = kindColour(e.kind);
      return el("button", {
        class: `ev-row ${e.epoch === this.epoch ? "fresh" : ""}`,
        title: `${e.kind}  ${e.stable_id}`,
        onclick: () => this.h.onSelect(e.stable_id),
      },
      dot,
      el("span", { class: "ev-kind" }, prettyKind(e.kind)),
      el("span", { class: "dim mono" }, `${domainOf(e.kind)}  e${e.epoch}  ${myr(e.sim_time_s)}`),
      el("span", { class: "dim mono ev-where" }, latLonText(e.lat_deg, e.lon_deg)));
    }));
    this.more.hidden = rows.length <= this.limit;
  }

  /** Shows a details card (any node) above the list. */
  showCard(node) {
    setChildren(this.card, node || []);
  }

  /** Card of one event: what, when, where, payload, causes and effects. */
  eventCard(id) {
    const e = this.byId.get(id);
    if (!e) return el("div", { class: "panel-section dim" }, `Event ${id} is not in the log of epoch ${this.epoch}.`);
    const link = (x) => {
      const ev = this.byId.get(x);
      if (ev) return el("button", { class: "linkbtn", onclick: () => this.h.onSelect(x), title: x }, prettyKind(ev.kind), el("span", { class: "dim mono" }, ` e${ev.epoch}`));
      const site = this.h.siteName ? this.h.siteName(x) : null;
      if (site) return el("button", { class: "linkbtn", onclick: () => this.h.onSite(x), title: x }, site);
      return el("span", { class: "mono dim" }, x);
    };
    const chain = causeChain(this.byId, id, 4).slice(1);
    const actions = [];
    if (e.lat_deg !== null) actions.push(el("button", { onclick: () => this.h.onLookAt(dirOf(e.lat_deg, e.lon_deg)) }, "Turn the globe here"));
    if (e.epoch !== this.epoch) actions.push(el("button", { onclick: () => this.h.onJump(e.epoch) }, `Jump to epoch ${e.epoch}`));
    const sw = el("i", { class: "swatch" });
    sw.style.background = kindColour(e.kind);
    return el("div", { class: "panel-section" },
      el("h3", {}, sw, prettyKind(e.kind)),
      kvTable([
        ["kind", e.kind],
        ["id", e.stable_id],
        ["when", `epoch ${e.epoch}  ${myr(e.sim_time_s)}  ${e.era.replace(/_/g, " ")}`],
        ["where", latLonText(e.lat_deg, e.lon_deg)],
        ...payloadRows(e.payload),
      ]),
      el("h4", {}, `Caused by (${e.causes.length})`),
      e.causes.length ? el("div", { class: "links" }, e.causes.map(link)) : el("div", { class: "dim" }, "No recorded cause."),
      el("h4", {}, `Led to (${e.effects.length})`),
      e.effects.length ? el("div", { class: "links" }, e.effects.map(link)) : el("div", { class: "dim" }, "No later event names it as a cause."),
      chain.length > e.causes.length ? el("details", {},
        el("summary", {}, `Full cause chain (${chain.length})`),
        chainList(chain, link)) : null,
      actions.length ? el("div", { class: "btn-row" }, actions) : null);
  }
}

/** Indented cause-chain list (depth 1 is a direct cause). */
export function chainList(chain, link) {
  return el("ol", { class: "chain" }, chain.map((r) => {
    const li = el("li", {}, link(r.id), r.event ? el("span", { class: "dim mono" }, `  ${myr(r.event.sim_time_s)}`) : null);
    li.style.marginLeft = `${Math.max(0, r.depth - 1) * 12}px`;
    return li;
  }));
}

function loadHidden() {
  try {
    const v = JSON.parse(localStorage.getItem("dtstudio.events.hidden") || "[]");
    return Array.isArray(v) ? v : [];
  } catch (_) {
    return [];
  }
}

function saveHidden(set) {
  try {
    localStorage.setItem("dtstudio.events.hidden", JSON.stringify([...set]));
  } catch (_) {
    // Storage blocked: the filter still applies for this page.
  }
}
