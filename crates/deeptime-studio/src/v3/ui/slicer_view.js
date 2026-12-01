// SPDX-License-Identifier: MPL-2.0
// Dual 3D DTVA Slicer and Column Inspector.
//
// The slicer draws two vertical cross-sections of one decoded DTVA v2 chunk column: the X-Y
// plane at a fixed local z and the Z-Y plane at a fixed local x. Every pixel shows exactly one
// decoded voxel record. The column inspector shows the probe response of the same epoch: the
// realized column, a strata stack read from the decoded voxels, the interior profile, anchored
// features (alive, tombstoned or unborn at the snapshot time) and the causal event chain.

import { badge, dataTable, el, jsonBlock, kvTable, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";
import { ENCODING_NAMES, isReserved, RESERVED } from "./dtva_decoder.js";

const RESERVED_RGB = {
  [RESERVED.AIR]: [14, 20, 32],
  [RESERVED.WATER]: [31, 95, 168],
  [RESERVED.FLUID_ICE]: [191, 227, 245],
  [RESERVED.SNOW]: [244, 248, 251],
  [RESERVED.BASEMENT]: [107, 90, 110],
  [RESERVED.MANTLE]: [168, 67, 43],
  [RESERVED.OUTER_CORE]: [232, 137, 42],
  [RESERVED.INNER_CORE]: [245, 211, 107],
};
const EMPTY_RGB = [9, 13, 21];
const ORE_RGB = [255, 210, 63];

function hashHue(s) {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return ((h >>> 0) % 360);
}

function hsl(h, s, l) {
  const a = s * Math.min(l, 1 - l);
  const f = (n) => {
    const k = (n + h / 30) % 12;
    return Math.round(255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
  };
  return [f(0), f(8), f(4)];
}

/** Stable RGB of a voxel record (catalog colours derive from family, then id). */
export function voxelRgb(v, materials) {
  if (!v) return EMPTY_RGB;
  if (v.empty) return EMPTY_RGB;
  let c;
  if (isReserved(v.materialId)) c = RESERVED_RGB[v.materialId] || [255, 0, 255];
  else {
    const m = materials[v.materialId];
    const hue = m ? hashHue(m.family) : 300;
    c = hsl(hue, 0.38, 0.36 + ((v.materialId * 37) % 23) / 100);
  }
  if (v.oreGrade > 0) {
    const t = Math.min(1, 0.35 + 0.65 * v.oreGrade);
    c = c.map((x, i) => x + (ORE_RGB[i] - x) * t);
  }
  if (v.isCave) c = c.map((x) => x * 0.35);
  return c;
}

export class SlicerView {
  /** root: slicer pane; columnRoot: probe/column inspector pane. */
  constructor(root, columnRoot, api) {
    this.root = root;
    this.column = columnRoot;
    this.api = api;
    this.chunk = null;
    this.probe = null;
    this.materials = {};
    this.state = { zIdx: 8, xIdx: 8, window: 0, center: 64, sea: true, moho: true, lx: 8, lz: 8 };
    this.build();
  }

  setMaterials(list) {
    this.materials = Object.fromEntries(list.map((m) => [m.id, m]));
  }

  build() {
    const s = this.state;
    const slider = (label, min, max, value, oninput) => {
      const out = el("output", {}, String(value));
      const input = el("input", { type: "range", min, max, value, step: 1 });
      input.addEventListener("input", () => {
        out.textContent = input.value;
        oninput(Number(input.value));
      });
      return { input, out, row: el("label", { class: "ctl" }, el("span", {}, label), input, out) };
    };
    this.zSlider = slider("X-Y plane at local z", 0, 15, s.zIdx, (v) => { s.zIdx = v; this.draw(); });
    this.xSlider = slider("Z-Y plane at local x", 0, 15, s.xIdx, (v) => { s.xIdx = v; this.draw(); });
    this.winSlider = slider("vertical window (blocks)", 32, 3056, 3056, (v) => { s.window = v; this.draw(); });
    this.cenSlider = slider("window centre y", -2032, 1023, 64, (v) => { s.center = v; this.draw(); });
    const toggle = (label, key) => {
      const box = el("input", { type: "checkbox" });
      box.checked = s[key];
      box.addEventListener("change", () => { s[key] = box.checked; this.draw(); });
      return el("label", { class: "chk" }, box, label);
    };
    this.xy = el("canvas", { class: "slice", width: 192, height: 520, title: "X-Y cross-section" });
    this.zy = el("canvas", { class: "slice", width: 192, height: 520, title: "Z-Y cross-section" });
    for (const [c, plane] of [[this.xy, "xy"], [this.zy, "zy"]]) {
      c.addEventListener("pointermove", (ev) => this.hover(ev, c, plane));
      c.addEventListener("pointerleave", () => { this.readout.textContent = "hover a voxel"; });
    }
    this.readout = el("div", { class: "readout mono" }, "hover a voxel");
    this.meta = el("div", { class: "slice-meta mono" });
    this.legend = el("div", { class: "mat-legend" });
    setChildren(this.root,
      el("div", { class: "panel-section" },
        el("h3", {}, "Dual 3D DTVA Slicer"),
        this.meta,
        el("div", { class: "controls" }, this.zSlider.row, this.xSlider.row, this.winSlider.row, this.cenSlider.row,
          el("div", { class: "chk-row" }, toggle("sea level", "sea"), toggle("Moho (probe column)", "moho"))),
        el("div", { class: "slices" },
          el("figure", {}, this.xy, el("figcaption", {}, "X-Y (east to right)")),
          el("figure", {}, this.zy, el("figcaption", {}, "Z-Y (south to right)"))),
        this.readout,
        this.legend));
    this.showEmpty();
  }

  showEmpty() {
    setChildren(this.meta, "Click the map to probe a column; the slicer loads its chunk.");
    setChildren(this.column, el("div", { class: "panel-section dim" },
      "Click anywhere on the map. The point is located to a block column under the selected realization, then probed and sliced at this epoch."));
  }

  /** Shows a loading or error state in the column pane. */
  status(node) {
    setChildren(this.column, node);
  }

  /** Shows a decoded chunk and its probe response. */
  show({ chunk, bytes, probe, lx, lz, located }) {
    this.chunk = chunk;
    this.probe = probe;
    this.located = located;
    const s = this.state;
    s.lx = lx;
    s.lz = lz;
    s.zIdx = lz;
    s.xIdx = lx;
    this.zSlider.input.value = String(lz);
    this.zSlider.out.textContent = String(lz);
    this.xSlider.input.value = String(lx);
    this.xSlider.out.textContent = String(lx);
    const span = chunk.maxY - chunk.minY + 1;
    for (const sl of [this.winSlider]) {
      sl.input.max = String(span);
    }
    this.cenSlider.input.min = String(chunk.minY);
    this.cenSlider.input.max = String(chunk.maxY);
    s.window = Math.min(span, 256);
    s.center = probe ? probe.column.surface_y : Math.round((chunk.minY + chunk.maxY) / 2);
    this.winSlider.input.value = String(s.window);
    this.winSlider.out.textContent = String(s.window);
    this.cenSlider.input.value = String(s.center);
    this.cenSlider.out.textContent = String(s.center);
    const t = chunk.encodingTally;
    setChildren(this.meta,
      el("div", {}, `chunk (${chunk.cx}, ${chunk.cz})  sections ${chunk.sectionCount}  y ${chunk.minY}..${chunk.maxY}  ${(bytes / 1024).toFixed(1)} KiB`),
      el("div", {}, `empty ${t.empty}  uniform ${t.uniform}  paletted ${t.paletted}  dense ${t.dense}  `,
        chunk.verified ? badge("SHA-256 verified", "ok") : badge("unverified", "warn")),
      el("div", { class: "dim" }, `pin planet ${chunk.pin.planetId.slice(0, 16)}  realization ${chunk.pin.realizationId.slice(0, 16)}  base epoch ${chunk.pin.baseEpoch}`));
    this.draw();
    this.renderColumn();
  }

  window() {
    const c = this.chunk;
    const s = this.state;
    const half = Math.floor(s.window / 2);
    let top = Math.min(c.maxY, s.center + half);
    let bottom = top - s.window + 1;
    if (bottom < c.minY) {
      bottom = c.minY;
      top = Math.min(c.maxY, bottom + s.window - 1);
    }
    return { top, bottom, rows: top - bottom + 1 };
  }

  voxelFor(plane, col, y) {
    const s = this.state;
    return plane === "xy" ? this.chunk.voxel(col, y, s.zIdx) : this.chunk.voxel(s.xIdx, y, col);
  }

  draw() {
    if (!this.chunk) return;
    const { top, rows } = this.window();
    const seen = new Map();
    for (const [canvas, plane] of [[this.xy, "xy"], [this.zy, "zy"]]) {
      const W = canvas.width;
      const H = canvas.height;
      const ctx = canvas.getContext("2d");
      const img = ctx.createImageData(W, H);
      for (let py = 0; py < H; py++) {
        const y = top - Math.floor((py * rows) / H);
        for (let col = 0; col < 16; col++) {
          const v = this.voxelFor(plane, col, y);
          const c = voxelRgb(v, this.materials);
          if (v && !v.empty) seen.set(v.materialId, (seen.get(v.materialId) || 0) + 1);
          const x0 = Math.floor((col * W) / 16);
          const x1 = Math.floor(((col + 1) * W) / 16);
          for (let px = x0; px < x1; px++) {
            const o = (py * W + px) * 4;
            img.data[o] = c[0];
            img.data[o + 1] = c[1];
            img.data[o + 2] = c[2];
            img.data[o + 3] = 255;
          }
        }
      }
      ctx.putImageData(img, 0, 0);
      const yToPx = (y) => ((top - y + 0.5) * H) / rows;
      const mark = (y, color, label) => {
        const p = yToPx(y);
        if (p < 0 || p > H) return;
        ctx.strokeStyle = color;
        ctx.setLineDash([5, 3]);
        ctx.beginPath();
        ctx.moveTo(0, p);
        ctx.lineTo(W, p);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.fillStyle = color;
        ctx.font = "10px ui-monospace, monospace";
        ctx.fillText(label, 3, p - 3);
      };
      if (this.probe) {
        if (this.state.sea) mark(this.probe.realization.sea_level_y, "#4fc3ff", `sea ${this.probe.realization.sea_level_y}`);
        if (this.state.moho) mark(this.probe.column.moho_y, "#ff7b54", `Moho ${this.probe.column.moho_y}`);
      }
      // Probe column outline.
      const pc = plane === "xy" ? this.state.lx : this.state.lz;
      const onPlane = plane === "xy" ? this.state.zIdx === this.state.lz : this.state.xIdx === this.state.lx;
      if (onPlane) {
        ctx.strokeStyle = "rgba(0,224,255,0.8)";
        ctx.strokeRect((pc * W) / 16 + 0.5, 0.5, W / 16 - 1, H - 1);
      }
    }
    const names = [...seen.entries()].sort((a, b) => b[1] - a[1]).slice(0, 18);
    setChildren(this.legend, names.map(([code]) => {
      const c = voxelRgb({ materialId: code, oreGrade: 0, isCave: false }, this.materials);
      const sw = el("span", { class: "sw" });
      sw.style.background = `rgb(${c[0]},${c[1]},${c[2]})`;
      return el("span", { class: "mat" }, sw, this.api.materialName(code, this.materials));
    }));
  }

  hover(ev, canvas, plane) {
    if (!this.chunk) return;
    const r = canvas.getBoundingClientRect();
    const col = Math.min(15, Math.max(0, Math.floor(((ev.clientX - r.left) / r.width) * 16)));
    const { top, rows } = this.window();
    const y = top - Math.floor(((ev.clientY - r.top) / r.height) * rows);
    const v = this.voxelFor(plane, col, y);
    const x = plane === "xy" ? col : this.state.xIdx;
    const z = plane === "xy" ? this.state.zIdx : col;
    const bx = this.chunk.cx * 16 + x;
    const bz = this.chunk.cz * 16 + z;
    if (!v) {
      this.readout.textContent = `block (${bx}, ${y}, ${bz}) outside the column`;
      return;
    }
    if (v.empty) {
      this.readout.textContent = `block (${bx}, ${y}, ${bz})  empty section (open air)`;
      return;
    }
    const name = this.api.materialName(v.materialId, this.materials);
    const fam = this.materials[v.materialId] ? `  family ${this.materials[v.materialId].family}` : "";
    this.readout.textContent = `block (${bx}, ${y}, ${bz})  ${name} [0x${v.materialId.toString(16)}]${fam}  ` +
      `ore ${v.oreGrade.toFixed(3)}  cave ${v.isCave ? "yes" : "no"}  formation ${v.formationId}`;
  }

  /** Run-length strata stack of the probe column read from the decoded voxels, top down. */
  strata() {
    const c = this.chunk;
    const runs = [];
    let cur = null;
    for (let y = c.maxY; y >= c.minY; y--) {
      const v = c.voxel(this.state.lx, y, this.state.lz);
      const key = !v || v.empty ? "empty" : `${v.materialId}|${v.isCave}|${v.oreGrade > 0}|${v.formationId}`;
      if (cur && cur.key === key) cur.bottom = y;
      else {
        cur = { key, top: y, bottom: y, v };
        runs.push(cur);
      }
    }
    return runs.filter((r) => !(r.v === null || r.v.empty || r.v.materialId === RESERVED.AIR && !r.v.isCave));
  }

  renderColumn() {
    const p = this.probe;
    if (!p) {
      setChildren(this.column);
      return;
    }
    const col = p.column;
    const sec = [];
    const L = this.located;
    if (L) {
      sec.push(el("div", { class: "panel-section" },
        el("h3", {}, `Probe ${p.run_id} epoch ${p.epoch} (${p.era}, t ${fmt(p.sim_time_s, "s")})`),
        kvTable([
          ["picked", `lat ${L.lat_deg.toFixed(4)}  lon ${L.lon_deg.toFixed(4)}`],
          ["block centre", `lat ${L.block_lat_deg.toFixed(4)}  lon ${L.block_lon_deg.toFixed(4)}  offset ${fmt(L.offset_m, "m")}`],
          ["block / chunk", `(${L.bx}, ${L.bz}) / (${L.cx}, ${L.cz})  net face ${L.face}  plane cell ${L.cell}`],
        ])));
    }
    sec.push(el("div", { class: "panel-section" },
      el("h3", {}, "Column"),
      kvTable([
        ["block", `(${p.bx}, ${p.bz})  cell ${col.cell}`],
        ["elevation", fmt(col.elevation_m, "m")],
        ["surface y / ocean floor y", `${col.surface_y} / ${col.ocean_floor_y}`],
        ["surface material", `${col.surface_material.key} (${col.surface_material.family})`],
        ["fluid", col.fluid ?? "none"],
        ["surface temperature", fmt(col.surface_temp_k, "K")],
        ["Moho / CMB / ICB y", `${col.moho_y} / ${col.cmb_y} / ${col.icb_y}`],
        ["dip offset", fmt(col.dip_offset_m, "m")],
        ["extension heat flux", fmt(col.extension_heat_flux_w_m2, "W/m^2")],
        ["extension density offset", fmt(col.extension_density_offset_kg_m3, "kg/m^3")],
        ["ore", col.ore ? `${col.ore.material ? col.ore.material.key : "no catalog material"} grade ${col.ore.grade.toFixed(3)} at ${fmt(col.ore.top_depth_m, "m")}..${fmt(col.ore.bottom_depth_m, "m")} (${col.ore.stable_id})` : "none"],
        ["intrusive contact", col.contact ? `${col.contact.material.key} below ${fmt(col.contact.top_depth_m, "m")} (${col.contact.stable_id})` : "none"],
        ["view", `planet ${p.view.planet_id.slice(0, 16)}  base ${p.view.base_epoch}  overlay ${p.view.overlay_epoch}`],
        ["realization", `${p.realization.projection} circ ${p.realization.circumference_units}  sections ${p.realization.sections} (y ${p.realization.min_y}..${p.realization.max_y}, sea ${p.realization.sea_level_y})`],
      ])));
    if (p.structure) sec.push(structureSection(p.structure, p.sim_time_s));
    if (this.chunk) {
      const rows = this.strata().slice(0, 40).map((r) => {
        const sw = el("span", { class: "sw" });
        const c = voxelRgb(r.v, this.materials);
        sw.style.background = `rgb(${c[0]},${c[1]},${c[2]})`;
        return [
          el("span", {}, sw, this.api.materialName(r.v.materialId, this.materials)),
          `${r.top}..${r.bottom}`,
          String(r.top - r.bottom + 1),
          r.v.oreGrade > 0 ? r.v.oreGrade.toFixed(3) : "",
          r.v.isCave ? "cave" : "",
          r.v.formationId,
        ];
      });
      sec.push(el("div", { class: "panel-section" },
        el("h3", {}, "Strata stack (decoded DTVA column)"),
        dataTable(["material", "y range", "blocks", "ore", "", "formation"], rows)));
    }
    const i = p.interior;
    sec.push(el("div", { class: "panel-section" },
      el("h3", {}, "Interior profile"),
      kvTable([
        ["crust (Moho depth)", fmt(i.moho_depth_m, "m")],
        ["lithosphere (LAB depth)", fmt(i.lab_depth_m, "m")],
        ["core-mantle boundary", fmt(i.cmb_depth_m, "m")],
        ["inner-core boundary", fmt(i.icb_depth_m, "m")],
        ["surface heat flow", fmt(i.surface_heat_flow_w_m2, "W/m^2")],
        ["surface gravity", fmt(i.surface_gravity_m_s2, "m/s^2")],
        ["surface / mantle potential T", `${fmt(i.surface_temp_k, "K")} / ${fmt(i.mantle_temp_k, "K")}`],
      ]),
      this.interiorChart(p.interior_samples),
      dataTable(["sample", "depth", "layer", "T", "P", "g", "melt", "hardness"],
        p.interior_samples.map((s) => [s.label, fmt(s.depth_m, "m"), s.sample.layer, fmt(s.sample.temperature_k, "K"),
          fmt(s.sample.pressure_pa, "Pa"), fmt(s.sample.gravity_m_s2, "m/s^2"), s.sample.melt_fraction.toFixed(3),
          s.sample.relative_hardness.toFixed(3)]))));
    sec.push(this.provenance(p.provenance));
    setChildren(this.column, sec);
  }

  /** Normalised T, P, g and melt curves over the probe's interior samples. */
  interiorChart(samples) {
    const c = el("canvas", { class: "chart", width: 360, height: 150 });
    const ctx = c.getContext("2d");
    const W = c.width;
    const H = c.height;
    const pad = 22;
    const xs = samples.map((s) => Math.sqrt(Math.max(0, s.depth_m)));
    const xMax = Math.max(...xs) || 1;
    const series = [
      ["T", "#ff8a3d", (s) => s.sample.temperature_k],
      ["P", "#7aa2ff", (s) => s.sample.pressure_pa],
      ["g", "#7be0a5", (s) => s.sample.gravity_m_s2],
      ["melt", "#ff4d9a", (s) => s.sample.melt_fraction],
    ];
    ctx.fillStyle = "#0e131b";
    ctx.fillRect(0, 0, W, H);
    ctx.strokeStyle = "#2a3442";
    ctx.strokeRect(pad, 6, W - pad - 6, H - pad - 6);
    series.forEach(([name, color, f], k) => {
      const ys = samples.map(f);
      const m = Math.max(...ys.map(Math.abs)) || 1;
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      samples.forEach((s, j) => {
        const x = pad + (xs[j] / xMax) * (W - pad - 8);
        const y = H - pad - (ys[j] / m) * (H - pad - 10);
        if (j) ctx.lineTo(x, y);
        else ctx.moveTo(x, y);
      });
      ctx.stroke();
      ctx.fillStyle = color;
      ctx.font = "10px ui-monospace, monospace";
      ctx.fillText(`${name} max ${fmt(m)}`, pad + 4 + k * 82, H - 6);
    });
    ctx.fillStyle = "#8793a3";
    ctx.fillText("depth (sqrt scale), each curve / its max", pad + 4, 16);
    return c;
  }

  provenance(pv) {
    const status = (s) => badge(s, s === "alive" ? "ok" : s === "tombstoned" ? "dead" : "warn");
    const byId = new Map();
    for (const a of pv.anchored) byId.set(a.stable_id, `${a.kind} ${a.stable_id}`);
    for (const e of pv.events) byId.set(e.stable_id, `${e.kind} ${e.stable_id}`);
    const events = [...pv.events].sort((a, b) => a.sim_time_s - b.sim_time_s);
    return el("div", { class: "panel-section" },
      el("h3", {}, `Why here? Provenance (epoch ${pv.epoch}, radius ${fmt(pv.radius_m, "m")})`),
      el("h4", {}, `Anchored features (${pv.anchored.length})`),
      pv.anchored.length ? dataTable(["status", "kind", "stable id", "born", "died", "distance", "footprint"],
        pv.anchored.map((a) => [status(a.status), a.kind, a.stable_id, fmt(a.birth_time_s, "s"),
          a.death_time_s === null ? "" : fmt(a.death_time_s, "s"), fmt(a.distance_m, "m"), fmt(a.footprint_radius_m, "m")]))
        : el("div", { class: "dim" }, "none covers this column"),
      el("h4", {}, `Causal event chain (${events.length})`),
      events.length ? el("ol", { class: "chain" }, events.map((e) => el("li", {},
        el("div", {}, badge(e.era), " ", el("b", {}, e.kind), ` epoch ${e.epoch}  t ${fmt(e.sim_time_s, "s")}`,
          e.distance_m === null ? "  (global)" : `  ${fmt(e.distance_m, "m")} away`),
        el("div", { class: "dim mono" }, `id ${e.stable_id}`),
        e.causes.length ? el("div", { class: "causes" }, "caused by: ", e.causes.map((c) => el("span", { class: "cause" }, byId.get(c) || c))) : null,
        el("details", {}, el("summary", {}, "payload"), jsonBlock(e.payload)))))
        : el("div", { class: "dim" }, "no causal events linked to this column"));
  }
}

/**
 * Structural history of a probed column (gap 2.12): the cell's summed fold amplitude, fault
 * throw and deformation event count, and the dip domains and intrusive contacts covering it.
 */
export function structureSection(st, simTimeS) {
  const ago = (t) => (Number.isFinite(simTimeS) ? `${((simTimeS - t) / 3.15576e13).toFixed(1)} Myr ago` : fmt(t, "s"));
  const plane = (v, unit) => (v === null || v === undefined ? "not stored" : fmt(v, unit));
  const events = st.deformation_events;
  const rows = st.records.map((r) => [
    badge(r.status, r.status === "alive" ? "ok" : "dead"),
    r.kind === "dip_domain" ? "dip domain" : "intrusive contact",
    r.kind === "dip_domain"
      ? `dips ${fmt(r.dip_deg)} deg toward ${fmt(r.azimuth_deg)} deg (from east, counter-clockwise)`
      : `${r.material ? r.material.replace(/^.*:/, "").replace(/_/g, " ") : "?"} ${r.shape ? r.shape.replace(/_/g, " ") : ""}, roof ${fmt(r.top_depth_m, "m")}, floor ${fmt(r.bottom_depth_m, "m")}`,
    ago(r.birth_time_s),
    fmt(r.distance_m, "m"),
    r.formation_event || "",
  ]);
  return el("div", { class: "panel-section" },
    el("h3", {}, "Structural history"),
    kvTable([
      ["cell", String(st.cell)],
      ["fold amplitude (summed)", plane(st.fold_amplitude_m, "m")],
      ["fault throw (summed)", plane(st.fault_throw_m, "m")],
      ["deformation events", events === null || events === undefined ? "not stored" : String(Math.round(events))],
    ]),
    rows.length
      ? dataTable(["status", "record", "what", "formed", "distance", "forming event"], rows)
      : el("div", { class: "dim" }, "No dip domain or intrusive contact covers this column."));
}

export { ENCODING_NAMES };
