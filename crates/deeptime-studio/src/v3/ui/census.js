// SPDX-License-Identifier: MPL-2.0
// Deposit census tab (v1 report.js deposits table, gap 2.4): per deposit kind, how many formed,
// survive (cropping out or buried), and how the others ended (eroded, host removed, subducted,
// consumed by children), with the contained primary commodity still in place and the mean
// mineral-system favourability, plus the planet totals over the run.
//
// Data: GET /api/v3/runs/{run}/epochs/{epoch}/census (CensusResponse), read from the
// planet-wide mineral.deposit_census event the minerals stage writes every epoch.

import { el, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";
import { symbolOf, symbolPath, tonnageText } from "./sites.js";

/** Columns of the census table: [CensusKindDto key, header, title]. */
export const CENSUS_COLUMNS = [
  ["formed", "formed", "records born up to the census"],
  ["alive", "alive", "records still in place"],
  ["exposed", "exposed", "alive with the body top at the surface"],
  ["buried", "buried", "alive with the body top below the surface"],
  ["eroded", "eroded", "ended: erosion removed the last of the mineralization"],
  ["host_removed", "host gone", "ended: the host formation left the stack"],
  ["subducted", "subducted", "ended: the host carrier was consumed at a trench"],
  ["consumed", "consumed", "ended: the whole mass moved into child bodies"],
  ["children", "children", "records with a parent body (placers, supergene blankets, gossans)"],
  ["permissive_cells", "cells", "cells where the mineral system was evaluated this epoch"],
];

/** Rows to show: kinds that ever formed first (most alive, then most formed), then the rest. */
export function censusRows(resp) {
  const rows = [...(resp ? resp.kinds : [])];
  rows.sort((a, b) => b.alive - a.alive || b.formed - a.formed || a.kind.localeCompare(b.kind));
  return rows;
}

/** Display label of a census deposit kind (the Sites legend label). */
export function censusLabel(kind) {
  return symbolOf(`mineral:${kind}`).label;
}

/**
 * The Census inspector tab. handlers: { onKind(kind) } (show only this kind on the map).
 */
export class CensusPanel {
  constructor(root, handlers = {}) {
    this.root = root;
    this.h = handlers;
    this.resp = null;
    this.showEmpty = false;
    this.message("Open a run to read its deposit census.");
  }

  message(text, cls = "dim") {
    setChildren(this.root, el("div", { class: `panel-section ${cls}` }, text));
  }

  setData(resp) {
    this.resp = resp;
    this.render();
  }

  render() {
    const r = this.resp;
    if (!r) return;
    if (r.census_event === null) {
      this.message(`No mineral.deposit_census event up to epoch ${r.epoch}: this planet's crust runs no silicate mineral systems, or the run predates the census.`);
      return;
    }
    const rows = censusRows(r);
    const shown = this.showEmpty ? rows : rows.filter((x) => x.formed > 0);
    const hidden = rows.length - shown.length;
    const toggle = el("input", { type: "checkbox", checked: this.showEmpty });
    toggle.addEventListener("change", () => {
      this.showEmpty = toggle.checked;
      this.render();
    });
    const cell = (v) => el("td", { class: `num ${v ? "" : "dim"}` }, String(v));
    const kindCell = (kind) => {
      const s = symbolOf(`mineral:${kind}`);
      const c = el("canvas", { class: "sl-sym", width: 16, height: 16 });
      const x = c.getContext && c.getContext("2d");
      if (x) {
        symbolPath(x, s.shape, 8, 8, 5);
        x.fillStyle = s.colour;
        x.fill();
      }
      return el("td", {}, el("button", {
        class: "linkbtn", title: `show only ${s.label} on the map (Sites)`,
        onclick: () => this.h.onKind && this.h.onKind(kind),
      }, c, s.label));
    };
    const line = (x, cls = "") => el("tr", { class: cls },
      x.kind === "total" ? el("td", {}, el("b", {}, "All kinds")) : kindCell(x.kind),
      CENSUS_COLUMNS.map(([k]) => cell(x[k])),
      el("td", { class: "num", title: `${fmt(x.original_t, "t")} formed` }, x.remaining_t > 0 ? tonnageText(x.remaining_t) : "-"),
      el("td", { class: "num" }, x.alive ? x.mean_favourability.toFixed(2) : "-"));
    setChildren(this.root,
      el("div", { class: "panel-section" },
        el("h3", {}, "Deposit census"),
        el("div", { class: "dim" }, `mineral.deposit_census of epoch ${r.census_epoch} (viewing epoch ${r.epoch}); tonnages are contained primary commodity still in place.`),
        el("div", { class: "census-wrap" }, el("table", { class: "grid census" },
          el("thead", {}, el("tr", {}, el("th", {}, "kind"),
            CENSUS_COLUMNS.map(([, h, t]) => el("th", { title: t }, h)),
            el("th", { title: "contained primary commodity of the alive records" }, "in place"),
            el("th", { title: "mean mineral-system favourability of the alive records" }, "mean F"))),
          el("tbody", {}, shown.map((x) => line(x)), r.totals ? line(r.totals, "total") : null))),
        el("label", { class: "chk" }, toggle, `kinds never formed${hidden ? ` (${hidden} hidden)` : ""}`)),
      r.history.length > 1 ? el("div", { class: "panel-section" },
        el("h4", {}, "Planet totals over the run"), this.chart(r)) : null);
  }

  /** Alive and formed totals per census epoch, the viewed epoch marked. */
  chart(r) {
    const c = el("canvas", { class: "chart census-chart", width: 360, height: 120 });
    const ctx = c.getContext && c.getContext("2d");
    if (!ctx) return c;
    const W = c.width;
    const H = c.height;
    const pad = 22;
    const h = r.history;
    const max = Math.max(1, ...h.map((p) => p.formed));
    const x0 = h[0].epoch;
    const x1 = Math.max(x0 + 1, h[h.length - 1].epoch);
    const xOf = (e) => pad + ((e - x0) / (x1 - x0)) * (W - pad - 8);
    const yOf = (v) => H - pad - (v / max) * (H - pad - 10);
    ctx.fillStyle = "#0e131b";
    ctx.fillRect(0, 0, W, H);
    for (const [key, colour] of [["formed", "#8793a3"], ["alive", "#ffd23f"]]) {
      ctx.strokeStyle = colour;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      h.forEach((p, i) => (i ? ctx.lineTo(xOf(p.epoch), yOf(p[key])) : ctx.moveTo(xOf(p.epoch), yOf(p[key]))));
      ctx.stroke();
    }
    ctx.strokeStyle = "rgba(255,255,255,0.5)";
    ctx.beginPath();
    ctx.moveTo(xOf(r.census_epoch), 6);
    ctx.lineTo(xOf(r.census_epoch), H - pad);
    ctx.stroke();
    ctx.fillStyle = "#8793a3";
    ctx.font = "10px ui-monospace, monospace";
    ctx.fillText(`formed (grey) and alive (gold), max ${max}`, pad + 4, 14);
    ctx.fillText(`epoch ${x0}`, pad, H - 6);
    ctx.fillText(`${x1}`, W - 30, H - 6);
    return c;
  }
}
