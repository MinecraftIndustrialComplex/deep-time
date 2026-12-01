// SPDX-License-Identifier: MPL-2.0
// Workbench controller: schema bootstrap, run and epoch switching, layer selection, projection
// switching, map pick -> locate -> probe + slice synchronisation, and error banners.

import { ApiClient } from "./api_client.js";
import { fmt } from "./colormaps.js";
import { DiffPanel, FailuresPanel } from "./diff_and_failures.js";
import { el, setChildren } from "./dom.js";
import { SlicerView } from "./slicer_view.js";
import { Viewport } from "./viewport.js";

const $ = (id) => document.getElementById(id);

const GROUP_TITLES = {
  topography: "Topography", tectonics: "Tectonics", mantle: "Mantle", flexure: "Flexure",
  hydrology: "Hydrology", climate: "Climate", ocean: "Ocean", landforms: "Landforms",
  structure: "Structure", minerals: "Minerals", live: "Live Dynamics",
};

class Workbench {
  constructor() {
    this.api = new ApiClient();
    this.runs = [];
    this.rejected = [];
    this.layers = [];
    this.runId = null;
    this.epoch = null;
    this.summary = null;
    this.layerKey = "elevation_m";
    this.planes = new Map();
    this.pick = null;
    this.failureCells = [];
    this.seq = 0;
  }

  // -------------------------------------------------------------------------------------------
  // Status and errors
  // -------------------------------------------------------------------------------------------

  status(text, kind = "") {
    const s = $("status");
    s.textContent = text;
    s.className = `pill ${kind}`;
  }

  error(err, context) {
    const code = err.code ? `[${err.code}${err.status ? ` ${err.status}` : ""}] ` : "";
    $("banner-text").textContent = `${context}: ${code}${err.message}`;
    $("banner").hidden = false;
    this.status("error", "bad");
    console.error(context, err);
  }

  // -------------------------------------------------------------------------------------------
  // Bootstrap
  // -------------------------------------------------------------------------------------------

  async start() {
    this.viewport = new Viewport($("map"), $("colorbar"), {
      onHover: (info) => this.hover(info),
      onPick: (info) => this.probeAt(info).catch((e) => this.error(e, "probe")),
    });
    this.slicer = new SlicerView($("tab-slicer"), $("tab-probe"), this.api);
    this.diff = new DiffPanel($("tab-diff"), this.api, {
      onShow: (src) => this.showSource(src, { title: src.label, sub: "A/B diff", note: null }),
    });
    this.failures = new FailuresPanel($("tab-failures"), this.api, {
      onMark: (cells) => this.markFailures(cells),
    });
    this.wireControls();
    this.readHash();
    this.status("loading schema");
    const schema = await this.api.bootstrap();
    this.status(`${schema.api_version}`);
    const [layers, runs] = await Promise.all([this.api.layers(), this.api.runs()]);
    this.layers = layers.layers;
    $("layer-count").textContent = `(${layers.layer_count})`;
    this.runs = runs.runs;
    this.rejected = runs.rejected;
    this.diff.setRuns(this.runs);
    setChildren($("run"), this.runs.map((r) => el("option", { value: r.run_id }, `${r.run_id} (${r.profile})`)));
    if (!this.runs.length) {
      this.renderLayers();
      this.status("no runs", "warn");
      this.failures.load(null, this.rejected).catch(() => {});
      $("banner-text").textContent = `No loadable v3 runs under runs_root (${this.rejected.length} rejected directories; see Failures).`;
      $("banner").hidden = false;
      return;
    }
    const want = this.runs.find((r) => r.run_id === this.hashState.run) || this.runs[0];
    const ep = want.epochs.includes(Number(this.hashState.epoch)) ? Number(this.hashState.epoch) : want.latest_epoch;
    await this.selectRun(want.run_id, ep);
  }

  readHash() {
    const p = new URLSearchParams(location.hash.slice(1));
    this.hashState = { run: p.get("run"), epoch: p.get("epoch"), layer: p.get("layer"), view: p.get("view") };
    if (this.hashState.layer) this.layerKey = this.hashState.layer;
    if (this.hashState.view) this.setMode(this.hashState.view);
  }

  writeHash() {
    const p = new URLSearchParams({ run: this.runId || "", epoch: String(this.epoch ?? ""), layer: this.layerKey, view: this.viewport.mode });
    history.replaceState(null, "", `#${p}`);
  }

  wireControls() {
    $("banner-close").addEventListener("click", () => { $("banner").hidden = true; });
    $("run").addEventListener("change", () => {
      const r = this.runs.find((x) => x.run_id === $("run").value);
      this.selectRun(r.run_id, r.latest_epoch).catch((e) => this.error(e, "run"));
    });
    $("epoch").addEventListener("change", () => this.selectEpoch(Number($("epoch").value)).catch((e) => this.error(e, "epoch")));
    const stepEpoch = (d) => {
      const r = this.runs.find((x) => x.run_id === this.runId);
      if (!r) return;
      const i = r.epochs.indexOf(this.epoch) + d;
      if (i >= 0 && i < r.epochs.length) this.selectEpoch(r.epochs[i]).catch((e) => this.error(e, "epoch"));
    };
    $("epoch-prev").addEventListener("click", () => stepEpoch(-1));
    $("epoch-next").addEventListener("click", () => stepEpoch(1));
    for (const b of document.querySelectorAll("#view-mode button")) {
      b.addEventListener("click", () => { this.setMode(b.dataset.mode); this.writeHash(); });
    }
    for (const id of ["proj", "circ", "sections"]) {
      $(id).addEventListener("change", () => {
        if (this.pick) this.probeAt(this.pick).catch((e) => this.error(e, "probe"));
      });
    }
    for (const b of document.querySelectorAll(".tabs button")) {
      b.addEventListener("click", () => this.tab(b.dataset.tab));
    }
    $("layer-filter").addEventListener("input", () => this.renderLayers());
    window.addEventListener("keydown", (ev) => {
      if (ev.target instanceof HTMLInputElement || ev.target instanceof HTMLSelectElement) return;
      if (ev.key === "[") stepEpoch(-1);
      if (ev.key === "]") stepEpoch(1);
      if (ev.key === "g") this.setMode("globe");
      if (ev.key === "n") this.setMode("net");
      if (ev.key === "e") this.setMode("equirect");
    });
  }

  setMode(mode) {
    if (!["globe", "net", "equirect"].includes(mode)) return;
    for (const b of document.querySelectorAll("#view-mode button")) b.classList.toggle("on", b.dataset.mode === mode);
    if (this.viewport) this.viewport.setMode(mode);
  }

  tab(name) {
    for (const b of document.querySelectorAll(".tabs button")) b.classList.toggle("on", b.dataset.tab === name);
    for (const t of document.querySelectorAll(".tab")) t.classList.toggle("on", t.id === `tab-${name}`);
  }

  // -------------------------------------------------------------------------------------------
  // Runs, epochs and layers
  // -------------------------------------------------------------------------------------------

  async selectRun(runId, epoch) {
    this.runId = runId;
    $("run").value = runId;
    const r = this.runs.find((x) => x.run_id === runId);
    setChildren($("epoch"), r.epochs.map((e) => el("option", { value: e }, String(e))));
    this.failureCells = [];
    this.failures.load(runId, this.rejected).then(() => {
      const n = $("tab-failures").querySelectorAll(".failure").length;
      $("failure-count").textContent = n ? `(${n})` : "";
    }).catch((e) => this.error(e, "failures"));
    await this.selectEpoch(epoch);
  }

  async selectEpoch(epoch) {
    const seq = ++this.seq;
    this.epoch = epoch;
    $("epoch").value = String(epoch);
    this.status(`loading epoch ${epoch}`);
    const summary = await this.api.summary(this.runId, epoch);
    if (seq !== this.seq) return;
    this.summary = summary;
    this.slicer.setMaterials(summary.materials);
    $("epoch-info").textContent = `${summary.era}  t ${fmt(summary.sim_time_s, "s")}  N ${summary.face_res}  ` +
      `${summary.cell_count} cells  ${summary.event_count} events  planet ${summary.planet_id.slice(0, 12)}`;
    this.diff.setFields(summary.fields, "surface.elevation_m");
    this.diff.preset(this.runId, epoch);
    this.renderLayers();
    await this.selectLayer(this.layerKey);
    if (this.pick) await this.probeAt(this.pick);
    this.status(`${this.runId} @ ${epoch}`, "ok");
    this.writeHash();
  }

  /** Stored field backing a layer in this snapshot, or null. */
  backing(layer) {
    if (!this.summary) return null;
    for (const dep of layer.dependencies) {
      const f = this.summary.fields.find((x) => x.name === dep && x.present);
      if (f) return f;
    }
    return null;
  }

  renderLayers() {
    const q = $("layer-filter").value.trim().toLowerCase();
    const groups = new Map();
    for (const l of this.layers) {
      const hay = `${l.key} ${l.title} ${l.group} ${l.dependencies.join(" ")}`.toLowerCase();
      if (q && !hay.includes(q)) continue;
      if (!groups.has(l.group)) groups.set(l.group, []);
      groups.get(l.group).push(l);
    }
    const nav = $("layers");
    setChildren(nav, [...groups.entries()].map(([g, ls]) => {
      const avail = ls.filter((l) => this.backing(l)).length;
      return el("details", { class: "group", open: true },
        el("summary", {}, GROUP_TITLES[g] || g, el("span", { class: "dim" }, ` ${avail}/${ls.length}`)),
        ls.map((l) => {
          const f = this.backing(l);
          return el("button", {
            class: `layer ${l.key === this.layerKey ? "on" : ""} ${f ? "" : "absent"}`,
            title: `${l.title}\nkey ${l.key}  unit ${l.si_unit}  diff ${l.diff}\nsources: ${l.dependencies.join(", ")}` +
              (f ? `\nstored: ${f.name}` : "\nno source plane stored in this snapshot"),
            onclick: () => this.selectLayer(l.key).catch((e) => this.error(e, "layer")),
          },
          el("span", { class: "lid mono" }, String(l.id).padStart(2, "0")),
          el("span", { class: "lt" }, l.title),
          el("span", { class: "lu mono" }, l.si_unit === "1" ? "" : l.si_unit),
          el("span", { class: `dot ${f ? "on" : ""}` }));
        }));
    }));
  }

  async plane(field) {
    const k = `${this.runId}|${this.epoch}|${field}`;
    if (!this.planes.has(k)) {
      if (this.planes.size > 24) this.planes.delete(this.planes.keys().next().value);
      this.planes.set(k, this.api.plane(this.runId, this.epoch, field));
    }
    try {
      return await this.planes.get(k);
    } catch (e) {
      this.planes.delete(k);
      throw e;
    }
  }

  async selectLayer(key) {
    const layer = this.layers.find((l) => l.key === key) || this.layers[0];
    if (!layer) return;
    this.layerKey = layer.key;
    this.renderLayers();
    this.writeHash();
    const f = this.backing(layer);
    const sub = `#${layer.id} ${layer.key}  ${GROUP_TITLES[layer.group] || layer.group}  diff ${layer.diff}`;
    if (!f) {
      this.showSource(null, {
        title: layer.title, sub,
        note: `Not stored in this snapshot: none of [${layer.dependencies.join(", ")}] has a dense plane at epoch ${this.epoch}. Nothing is substituted.`,
      });
      return;
    }
    const seq = this.seq;
    const p = await this.plane(f.name);
    if (seq !== this.seq || this.layerKey !== layer.key) return;
    const kind = p.diff === "categorical_exact" ? "categorical" : p.diff === "angle_wrap_rad" ? "angle" : "continuous";
    let values = p.values;
    let note = null;
    let min = p.min;
    let max = p.max;
    const identity = layer.dependencies.length === 1 && p.si_unit === layer.si_unit;
    if (layer.key === "bathymetry_m" && p.field === "surface.elevation_m") {
      values = p.values.map((v) => (v < 0 ? v : NaN));
      min = null;
      max = null;
      note = "Derived in the browser from surface.elevation_m: cells at or above sea level are shown as no data.";
    } else if (!identity) {
      note = `Source field view: the ${layer.key} layer kernel is not served by the v3 API yet, so this map shows its stored source plane ${p.field} [${p.si_unit}] unchanged.`;
    }
    this.showSource(
      { values, faceRes: p.face_res, key: `${layer.key} ${p.field}`, unit: p.si_unit, kind, min, max, label: layer.title },
      { title: layer.title, sub: `${sub}  source ${p.field} (${p.dtype}, ${p.non_finite_cells} non-finite)`, note },
    );
  }

  showSource(src, { title, sub, note }) {
    $("layer-title").textContent = title;
    $("layer-sub").textContent = sub || "";
    $("layer-note").hidden = !note;
    $("layer-note").textContent = note || "";
    this.viewport.setSource(src);
    const lg = this.viewport.legend();
    if (lg) {
      $("cb-lo").textContent = fmt(lg.lo, lg.unit);
      $("cb-hi").textContent = fmt(lg.hi, lg.unit);
      $("cb-meta").textContent = `${lg.style}  data ${fmt(lg.dataMin)}..${fmt(lg.dataMax)}`;
    } else {
      $("cb-lo").textContent = "";
      $("cb-hi").textContent = "";
      $("cb-meta").textContent = "";
    }
  }

  hover(info) {
    if (!info) {
      $("cursor").textContent = "move over the map";
      return;
    }
    const cell = info.cell === undefined ? "" : `  cell ${info.cell}  ${info.text}`;
    $("cursor").textContent = `lat ${info.lat.toFixed(3)}  lon ${info.lon.toFixed(3)}${cell}`;
  }

  // -------------------------------------------------------------------------------------------
  // Probe and slice
  // -------------------------------------------------------------------------------------------

  realization() {
    return { proj: $("proj").value, circ: Number($("circ").value), sections: Number($("sections").value) };
  }

  async probeAt(info) {
    if (!this.runId) return;
    this.pick = { lat: info.lat, lon: info.lon };
    const seq = this.seq;
    const r = this.realization();
    this.slicer.status(el("div", { class: "panel-section dim" }, `locating (${info.lat.toFixed(3)}, ${info.lon.toFixed(3)})...`));
    this.tab(document.querySelector(".tabs button.on").dataset.tab === "slicer" ? "slicer" : "probe");
    let located;
    try {
      located = await this.api.locate(this.runId, this.epoch, { lat: info.lat, lon: info.lon, proj: r.proj, circ: r.circ });
    } catch (e) {
      this.slicer.status(el("div", { class: "panel-section refusal" }, el("h4", {}, "Cannot locate a block here"),
        el("pre", { class: "err-msg" }, `[${e.code}] ${e.message}`)));
      return;
    }
    if (seq !== this.seq) return;
    this.updateMarkers(located.block_dir_unit);
    const [probe, slice] = await Promise.all([
      this.api.probe(this.runId, this.epoch, { bx: located.bx, bz: located.bz, ...r }),
      this.api.slice(this.runId, this.epoch, { cx: located.cx, cz: located.cz, ...r }),
    ]).catch((e) => {
      this.slicer.status(el("div", { class: "panel-section refusal" }, el("h4", {}, "Probe or slice refused"),
        el("pre", { class: "err-msg" }, `[${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`)));
      throw e;
    });
    if (seq !== this.seq) return;
    const lx = ((located.bx % 16) + 16) % 16;
    const lz = ((located.bz % 16) + 16) % 16;
    this.slicer.show({ chunk: slice.chunk, bytes: slice.bytes, probe, lx, lz, located });
  }

  updateMarkers(probeDir) {
    this.probeDir = probeDir || this.probeDir;
    const marks = [];
    if (this.probeDir) marks.push({ dir: this.probeDir, kind: "probe" });
    if (this.summary) {
      for (const c of this.failureCells) {
        if (c < this.summary.cell_count) marks.push({ dir: Viewport.cellDir(this.summary.face_res, c), kind: "failure" });
      }
    }
    this.viewport.setMarkers(marks);
  }

  markFailures(cells) {
    this.failureCells = cells;
    this.updateMarkers();
    if (cells.length && this.summary && cells[0] < this.summary.cell_count) {
      this.viewport.lookAt(Viewport.cellDir(this.summary.face_res, cells[0]));
    }
  }
}

const wb = new Workbench();
wb.start().catch((e) => wb.error(e, "startup"));
