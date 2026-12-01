// SPDX-License-Identifier: MPL-2.0
// Workbench controller: schema bootstrap, run and epoch switching, layer selection, projection
// switching, map pick -> locate -> probe + slice synchronisation, error banners, the
// Geological Time Player, the Plates boundary overlay, per-world globe looks, and launching /
// following live simulation jobs.
//
// Merged from the v1 viewer: the causal event log (Events tab, map markers, the Time Player's
// event histogram), deposit / landform / wonder pins with Why here, the great-circle Section
// tool, Rock at depth, named categorical palettes and legends, the Run tab, globe spin, and the
// keyboard shortcuts with their help sheet (?).
//
// Wave 2A wiring of the Wave 1 exports: plate identity colours and plate motion arrows with the
// Plates overlay, the routed river network with lakes, frozen lakes and salt flats (Rivers), rich
// deposit cards, 3D bodies in the Section, the deposit Census tab, the land-cover palette and its
// "looks like" hover over true colour, the probe's structural history, and every stored plane no
// catalog layer reads listed as a field layer.

import { ApiClient } from "./api_client.js";
import { fmt, isRgb8 } from "./colormaps.js";
import { DiffPanel, FailuresPanel } from "./diff_and_failures.js";
import { el, kvTable, setChildren } from "./dom.js";
import {
  dirOf, drawHistogram, epochHistogram, EventMarkersOverlay, eventMarks, EventsPanel, myr, prettyKind,
} from "./events.js";
import { CensusPanel } from "./census.js";
import { categoryRows, landCoverName, materialName, paletteFor, rockPalette } from "./legends.js";
import { planetLook, resolvePlanet } from "./planets.js";
import { PlateMotionOverlay } from "./plates.js";
import { RIVER_PLANES, RiversOverlay } from "./rivers.js";
import { formatElapsed, jobPhrase, jobProgress, NewRunDialog, runActionsPanel } from "./run_launcher.js";
import { SectionView } from "./section_view.js";
import { hoverText, renderSitesLegend, siteCard, SitesOverlay } from "./sites.js";
import { SlicerView } from "./slicer_view.js";
import { cachedLoad, LruCache, TimePlayer } from "./time_player.js";
import { planeCell } from "./sphere.js";
import { Viewport } from "./viewport.js";
import { WorldMap } from "./worldmap.js";

const $ = (id) => document.getElementById(id);

/** Live polling period while any job is running. */
const POLL_MS = 1200;
/** Plane cache capacity: (run, epoch, field) planes kept in memory for smooth playback. */
const PLANE_CACHE = 128;
const SUMMARY_CACHE = 256;
/** Event logs, anchored lists and rock-at-depth planes kept per (run, epoch[, depth]). */
const GEOLOGY_CACHE = 48;

/** Keyboard shortcuts listed by the help sheet (?). */
const SHORTCUTS = [
  ["Space", "play or pause the Time Player"],
  ["< , and > .", "one epoch back or forward"],
  ["[ and ]", "one epoch back or forward"],
  ["Home / End", "first epoch / latest epoch"],
  ["Up / Down", "previous or next layer with stored data"],
  ["g  n  e", "globe, cube net, equirect"],
  ["w", "World Map: zoomable surface tiles (pan, zoom, click to probe)"],
  ["o", "spin the globe"],
  ["p", "Plates overlay"],
  ["v", "plate motion arrows (with Plates)"],
  ["h", "Rivers: river network, lakes and salt flats"],
  ["r", "Relief"],
  ["m", "Events on the map"],
  ["d", "Sites (deposits, landforms, wonders)"],
  ["s", "Section tool: click A, then B"],
  ["Esc", "leave the Section tool, close this sheet"],
  ["f", "full screen"],
  ["?", "this sheet"],
];

/** Field the browser hillshades from. */
const ELEVATION = "surface.elevation_m";
/** Stored packed sRGB satellite plane. */
const SATELLITE = "climate.satellite_rgb";
/** Stored plate boundary codes and plate speed drawn by the Plates overlay. */
const BOUNDARY = "tectonics.boundary_class";
const PLATE_SPEED = "tectonics.speed_m_s";
/** Sheet velocity planes drawn as plate motion arrows. */
const PLATE_VELOCITY = ["tectonics.velocity_east_m_s", "tectonics.velocity_north_m_s"];
/** Categorical land-cover plane read under the pointer over true colour. */
const LAND_COVER = "climate.land_cover_class";
/** Titles of stored planes no catalog layer reads, listed as field layers. */
const FIELD_TITLES = {
  "tectonics.plate_id": "Plate Identity",
  "tectonics.velocity_east_m_s": "Plate Velocity East",
  "tectonics.velocity_north_m_s": "Plate Velocity North",
  "tectonics.speed_m_s": "Plate Speed (sheet)",
  "hydrology.downstream_cell": "Drainage Receiver Cell",
  "hydrology.evaporite_m": "Evaporite Thickness",
  "hydrology.ocean_frac": "Ocean Fraction",
  "structure.fold_amplitude_m": "Fold Amplitude (summed)",
  "structure.fault_throw_m": "Fault Throw (summed)",
  "structure.deformation_events": "Deformation Events",
  "climate.land_cover_class": "Land Cover (satellite classes)",
  "climate.wind_east_m_s": "Wind East",
  "climate.wind_north_m_s": "Wind North",
  "interior.ice_shell_m": "Ice Shell Thickness",
};
/** Layer group of a field layer by its name's first segment. */
const FIELD_GROUPS = {
  surface: "topography", carrier: "tectonics", tectonics: "tectonics", mantle: "mantle", interior: "mantle",
  flexure: "flexure", hydrology: "hydrology", climate: "climate", ocean: "ocean", landforms: "landforms",
  structure: "structure", minerals: "minerals", live: "live",
};
/** Layers that get terrain and bathymetry hillshade when Relief is on, with their preset. */
const RELIEF_LAYERS = { elevation_m: "overlay", bathymetry_m: "overlay", shaded_relief: "relief", satellite_rgb: "satellite" };
/** Stored planes preferred over a layer's catalog dependencies when the snapshot has them. */
const PREFERRED_SOURCES = { satellite_rgb: [SATELLITE] };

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
    this.planes = new LruCache(PLANE_CACHE);
    this.summaries = new LruCache(SUMMARY_CACHE);
    this.pick = null;
    this.failureCells = [];
    this.seq = 0;
    this.jobs = [];
    this.jobsEnabled = false;
    this.runActions = null;
    this.pillJobId = null;
    this.followRunId = null;
    this.notifiedJobs = new Set();
    this.pollTimer = null;
    this.elapsedTimer = null;
    this.polling = false;
    this.lockedRange = null;
    this.noRunsBanner = false;
    // True once the layer came from the URL, a click, or the first-snapshot default.
    this.layerPinned = false;
    this.smooth = true;
    this.relief = true;
    this.plates = false;
    this.planet = "earth";
    this.geology = new LruCache(GEOLOGY_CACHE);
    this.showEvents = false;
    this.showSites = false;
    this.eventsResp = null;
    this.anchoredResp = null;
    this.selected = null;
    this.tool = "probe";
    this.secPts = [];
    this.rockDepth = null;
    this.hist = null;
    this.histKey = null;
    this.activeTab = "probe";
    this.tipId = null;
    this.catalogLayers = [];
    this.fieldLayersKey = null;
    this.rivers = false;
    this.motion = true;
    this.landCover = null;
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
    this.banner(`${context}: ${code}${err.message}`);
    this.status("error", "bad");
    console.error(context, err);
  }

  banner(text) {
    $("banner-text").textContent = text;
    $("banner").hidden = false;
    this.noRunsBanner = false;
  }

  // -------------------------------------------------------------------------------------------
  // Bootstrap
  // -------------------------------------------------------------------------------------------

  async start() {
    this.viewport = new Viewport($("map"), $("colorbar"), {
      onHover: (info) => this.hover(info),
      onPick: (info) => this.pickAt(info),
      onSpinStop: () => this.setSpin(false),
      onRendered: () => this.updateMotionNote(),
    });
    this.worldmap = new WorldMap($("worldmap"), this.api, {
      onPick: (info) => this.probeAt(info).catch((e) => this.error(e, "probe")),
      onView: () => this.writeHash(),
    });
    this.riversOverlay = this.viewport.addOverlay(new RiversOverlay());
    this.motionOverlay = this.viewport.addOverlay(new PlateMotionOverlay());
    this.eventOverlay = this.viewport.addOverlay(new EventMarkersOverlay());
    this.sites = this.viewport.addOverlay(new SitesOverlay());
    this.section = new SectionView($("tab-section"), {
      onTool: (on) => this.setTool(on ? "section" : "probe"),
      onClear: () => this.clearSection(),
      onExpand: () => this.toggleBigSection(),
    });
    this.viewport.addOverlay(this.section.overlay(() => this.secPts));
    this.eventsPanel = new EventsPanel($("tab-events"), {
      onSelect: (id) => this.selectEvent(id),
      onSite: (id) => this.selectSite(id),
      siteName: (id) => this.siteName(id),
      onLookAt: (dir) => this.viewport.lookAt(dir),
      onJump: (epoch) => this.jumpTo(epoch),
      onFilter: () => this.refreshGeology(),
      onShowMap: (on) => this.setEvents(on, true),
    });
    this.slicer = new SlicerView($("tab-slicer"), $("tab-probe"), this.api);
    this.census = new CensusPanel($("tab-census"), { onKind: (kind) => this.soloDepositKind(kind).catch((e) => this.error(e, "sites")) });
    this.diff = new DiffPanel($("tab-diff"), this.api, {
      onShow: (src) => this.showSource(src, { title: src.label, sub: "A/B diff", note: null }),
    });
    this.failures = new FailuresPanel($("tab-failures"), this.api, {
      onMark: (cells) => this.markFailures(cells),
    });
    this.player = new TimePlayer({
      root: $("player"), back: $("tp-back"), play: $("tp-play"), fwd: $("tp-fwd"), speed: $("tp-speed"),
      loop: $("tp-loop"), live: $("tp-live"), lock: $("tp-lock"), slider: $("tp-slider"),
      epoch: $("tp-epoch"), age: $("tp-age"), era: $("tp-era"), growth: $("tp-growth"),
    }, {
      seek: (epoch, { light }) => this.selectEpoch(epoch, { light }),
      prefetch: (epoch) => this.prefetch(epoch),
      onLockChange: () => {
        this.lockedRange = null;
        if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
      },
      onFollowChange: (on) => { if (!on) this.followRunId = null; },
      onError: (e) => this.error(e, "time player"),
    });
    this.newRun = new NewRunDialog($("new-run-modal"), this.api, {
      onLaunched: (job) => this.launched(job),
    });
    this.wireControls();
    this.readHash();
    this.status("loading schema");
    const schema = await this.api.bootstrap();
    this.status(`${schema.api_version}`);
    const [layers, runs] = await Promise.all([this.api.layers(), this.api.runs()]);
    this.catalogLayers = layers.layers;
    this.layers = [...layers.layers];
    $("layer-count").textContent = `(${layers.layer_count})`;
    this.setRuns(runs);
    // Known before the first run is shown, so a reload during a live run shows it growing.
    await this.loadJobs().catch((e) => this.error(e, "jobs"));
    this.setRuns(runs);
    if (!this.runs.length) {
      this.renderLayers();
      this.status("no runs", "warn");
      this.failures.load(null, this.rejected).catch(() => {});
      this.banner(`No loadable v3 runs under runs_root (${this.rejected.length} rejected directories; see Failures).` +
        (this.api.has("/api/v3/jobs", "POST") ? " Start one with + New Run." : ""));
      this.noRunsBanner = true;
      return;
    }
    const want = this.runs.find((r) => r.run_id === this.hashState.run) || this.runs[0];
    const ep = want.epochs.includes(Number(this.hashState.epoch)) ? Number(this.hashState.epoch) : want.latest_epoch;
    await this.selectRun(want.run_id, ep);
  }

  readHash() {
    const p = new URLSearchParams(location.hash.slice(1));
    this.hashState = { run: p.get("run"), epoch: p.get("epoch"), layer: p.get("layer"), view: p.get("view") };
    if (this.hashState.layer) {
      this.layerKey = this.hashState.layer;
      this.layerPinned = true;
    }
    if (this.hashState.view) this.setMode(this.hashState.view);
    this.worldmap.setHashValue(p.get("wm"));
    this.setSmooth(p.get("smooth") !== "0");
    this.setRelief(p.get("relief") !== "0");
    this.setMotion(p.get("pv") !== "0");
    this.setPlates(p.get("plates") === "1");
    this.setRivers(p.get("rivers") === "1");
    this.setEvents(p.get("events") === "1", false);
    this.setSites(p.get("sites") === "1", false);
    const depth = p.get("depth");
    if (depth !== null && depth !== "" && Number.isFinite(Number(depth)) && Number(depth) >= 0) {
      this.rockDepth = Number(depth);
      this.layerPinned = true;
    }
    const sec = (p.get("sec") || "").split(",").map(Number);
    if (sec.length === 4 && sec.every(Number.isFinite)) this.secPts = [[sec[0], sec[1]], [sec[2], sec[3]]];
  }

  writeHash() {
    const p = new URLSearchParams({ run: this.runId || "", epoch: String(this.epoch ?? ""), layer: this.layerKey, view: this.viewMode || this.viewport.mode });
    if (this.viewMode === "worldmap") p.set("wm", this.worldmap.hashValue());
    if (!this.smooth) p.set("smooth", "0");
    if (!this.relief) p.set("relief", "0");
    if (this.plates) p.set("plates", "1");
    if (!this.motion) p.set("pv", "0");
    if (this.rivers) p.set("rivers", "1");
    if (this.showEvents) p.set("events", "1");
    if (this.showSites) p.set("sites", "1");
    if (this.rockDepth !== null) p.set("depth", String(this.rockDepth));
    if (this.secPts.length === 2) p.set("sec", this.secPts.flat().map((v) => v.toFixed(3)).join(","));
    history.replaceState(null, "", `#${p}`);
  }

  setSmooth(on) {
    this.smooth = on;
    $("opt-smooth").checked = on;
    this.viewport.setSmooth(on);
  }

  setRelief(on) {
    this.relief = on;
    $("opt-relief").checked = on;
    this.viewport.setAtmosphere(on);
  }

  setPlates(on) {
    this.plates = on;
    $("opt-plates").checked = on;
    $("plates-legend").hidden = !on;
    this.motionOverlay.on = this.plates && this.motion;
    if (!on) {
      this.viewport.setPlates(null);
      this.motionOverlay.setData(null);
    }
  }

  /** Plate motion arrows, drawn with the Plates overlay (key V). */
  setMotion(on) {
    this.motion = !!on;
    $("opt-motion").checked = this.motion;
    this.motionOverlay.on = this.plates && this.motion;
    this.viewport.requestRender();
  }

  /** Rivers overlay: the routed river network, lakes, frozen lakes and salt flats (key H). */
  setRivers(on) {
    this.rivers = !!on;
    $("opt-rivers").checked = this.rivers;
    $("rivers-legend").hidden = !this.rivers;
    this.riversOverlay.on = this.rivers;
    this.viewport.requestRender();
  }

  /** Scale of the motion arrows in the Plates legend (it follows the zoom). */
  updateMotionNote() {
    const sc = this.motionOverlay && this.motionOverlay.on ? this.motionOverlay.scale : null;
    const text = sc ? `arrows: ${sc.refCmYr} cm/yr = ${Math.round(sc.refPx)} px, grid ${sc.stepDeg} deg` : "";
    if ($("motion-note").textContent !== text) $("motion-note").textContent = text;
  }

  wireControls() {
    $("banner-close").addEventListener("click", () => { $("banner").hidden = true; });
    $("new-run").addEventListener("click", () => this.newRun.open());
    $("run-continue").addEventListener("click", () => this.openRunAction("run-continue"));
    $("run-fork").addEventListener("click", () => this.openRunAction("run-fork"));
    $("job-cancel").addEventListener("click", () => this.cancelJobById(this.pillJobId, $("job-cancel")));
    $("live-cancel").addEventListener("click", () => this.cancelJobById(this.liveBarJobId ?? this.pillJobId, $("live-cancel")));
    $("live-view").addEventListener("click", () => {
      const running = this.jobs.find((j) => j.job_id === this.liveBarJobId && j.committed_epochs > 0)
        || this.jobs.find((j) => j.status === "running" && j.committed_epochs > 0);
      if (!running) return;
      const r = this.runs.find((x) => x.run_id === running.run_id);
      if (r) {
        this.followRunId = r.run_id;
        this.player.setFollow(true, { seek: false });
        this.selectRun(r.run_id, r.latest_epoch).catch((e) => this.error(e, "run"));
      }
    });
    $("run").addEventListener("change", () => {
      const r = this.runs.find((x) => x.run_id === $("run").value);
      if (this.followRunId && this.followRunId !== r.run_id) this.player.setFollow(false);
      this.selectRun(r.run_id, r.latest_epoch).catch((e) => this.error(e, "run"));
    });
    $("epoch").addEventListener("change", () => {
      this.player.pause();
      const epoch = Number($("epoch").value);
      const r = this.runs.find((x) => x.run_id === this.runId);
      if (r && epoch !== r.latest_epoch && this.player.followLive) this.player.setFollow(false);
      this.selectEpoch(epoch).catch((e) => this.error(e, "epoch"));
    });
    const stepEpoch = (d) => this.player.userStep(d);
    $("epoch-prev").addEventListener("click", () => stepEpoch(-1));
    $("epoch-next").addEventListener("click", () => stepEpoch(1));
    for (const b of document.querySelectorAll("#view-mode button")) {
      b.addEventListener("click", () => { this.setMode(b.dataset.mode); this.writeHash(); });
    }
    $("opt-smooth").addEventListener("change", () => {
      this.setSmooth($("opt-smooth").checked);
      this.writeHash();
      // Smooth true colour follows the elevation shoreline, which may need loading.
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
    });
    $("opt-plates").addEventListener("change", () => {
      this.setPlates($("opt-plates").checked);
      this.writeHash();
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
    });
    $("opt-motion").addEventListener("change", () => {
      this.setMotion($("opt-motion").checked);
      this.writeHash();
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
    });
    $("opt-rivers").addEventListener("change", () => {
      this.setRivers($("opt-rivers").checked);
      this.writeHash();
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
    });
    $("opt-relief").addEventListener("change", () => {
      this.setRelief($("opt-relief").checked);
      this.writeHash();
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "layer"));
    });
    for (const id of ["proj", "circ", "sections"]) {
      $(id).addEventListener("change", () => {
        if (this.pick) this.probeAt(this.pick).catch((e) => this.error(e, "probe"));
      });
    }
    for (const b of document.querySelectorAll(".tabs button")) {
      b.addEventListener("click", () => this.tab(b.dataset.tab));
    }
    $("layer-filter").addEventListener("input", () => this.renderLayers());
    $("opt-events").addEventListener("change", () => this.setEvents($("opt-events").checked, true));
    $("opt-sites").addEventListener("change", () => this.setSites($("opt-sites").checked, true));
    for (const b of document.querySelectorAll("#tool-mode button")) {
      b.addEventListener("click", () => this.setTool(b.dataset.tool));
    }
    $("spin-btn").addEventListener("click", () => this.setSpin(!this.viewport.spin));
    $("help-btn").addEventListener("click", () => this.toggleHelp());
    $("help-modal").addEventListener("click", (ev) => { if (ev.target === $("help-modal")) this.toggleHelp(false); });
    $("rock-depth").addEventListener("change", () => {
      const v = $("rock-depth").value;
      this.rockDepth = v === "" ? null : Number(v);
      this.layerPinned = true;
      if (this.summary) this.selectLayer(this.layerKey).catch((e) => this.error(e, "rock at depth"));
    });
    $("tp-hist").addEventListener("click", (ev) => {
      if (!this.hist || !this.hist.epochs.length) return;
      const rect = $("tp-hist").getBoundingClientRect();
      const i = Math.floor(((ev.clientX - rect.left) / rect.width) * this.hist.epochs.length);
      this.player.scrub(Math.max(0, Math.min(this.hist.epochs.length - 1, i)), false);
    });
    window.addEventListener("resize", () => this.drawHist());
    window.addEventListener("keydown", (ev) => this.onKey(ev, stepEpoch));
  }

  /** Global shortcuts (the help sheet lists them). Typing in a text field is never captured. */
  onKey(ev, stepEpoch) {
    const t = ev.target;
    const typing = t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement ||
      (t instanceof HTMLInputElement && !["checkbox", "radio", "button"].includes(t.type));
    if (typing || ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (!$("new-run-modal").hidden) return;
    if (ev.key === "?") {
      this.toggleHelp();
      return;
    }
    if (ev.key === "Escape") {
      if (!$("help-modal").hidden) this.toggleHelp(false);
      else if (this.tool === "section") {
        if (this.secPts.length < 2) this.secPts = [];
        this.setTool("probe");
        this.viewport.requestRender();
      }
      return;
    }
    if (!$("help-modal").hidden) return;
    const k = ev.key;
    if (k === "[") stepEpoch(-1);
    else if (k === "]") stepEpoch(1);
    else if (k === "g") this.setMode("globe");
    else if (k === "n") this.setMode("net");
    else if (k === "e") this.setMode("equirect");
    else if (k === "w") this.setMode("worldmap");
    else if (k === "o") this.setSpin(!this.viewport.spin);
    else if (k === "p") this.toggleCheckbox("opt-plates");
    else if (k === "v") this.toggleCheckbox("opt-motion");
    else if (k === "h") this.toggleCheckbox("opt-rivers");
    else if (k === "r") this.toggleCheckbox("opt-relief");
    else if (k === "m") this.setEvents(!this.showEvents, true);
    else if (k === "d") this.setSites(!this.showSites, true);
    else if (k === "s") this.setTool(this.tool === "section" ? "probe" : "section");
    else if (k === "f") this.toggleFullscreen();
    else if (k === "Home") this.player.scrub(0, false);
    else if (k === "End") {
      const n = this.player.epochs.length;
      if (n) this.player.scrub(n - 1, false);
    } else if (k === "ArrowUp" || k === "ArrowDown") {
      ev.preventDefault();
      this.stepLayer(k === "ArrowDown" ? 1 : -1);
    } else return;
    if (t instanceof HTMLInputElement) t.blur();
  }

  toggleCheckbox(id) {
    const cb = $(id);
    cb.checked = !cb.checked;
    cb.dispatchEvent(new Event("change"));
  }

  toggleFullscreen() {
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    else document.documentElement.requestFullscreen().catch(() => {});
  }

  toggleHelp(force) {
    const m = $("help-modal");
    const open = force === undefined ? m.hidden : force;
    if (open) {
      setChildren(m, el("div", { class: "modal help" },
        el("div", { class: "nr-head" }, el("h3", {}, "Keyboard shortcuts"),
          el("button", { class: "icon", onclick: () => this.toggleHelp(false) }, "x")),
        kvTable(SHORTCUTS),
        el("p", { class: "dim" }, "Map: drag turns the globe, the wheel zooms, a click probes (or picks a site or an event marker when Sites or Events are on). " +
          "Event and site filters are remembered in this browser.")));
    }
    m.hidden = !open;
  }

  /** Previous or next layer that has a stored source plane in this snapshot (catalog order). */
  stepLayer(d) {
    const avail = this.layers.filter((l) => this.backing(l));
    if (!avail.length) return;
    const i = avail.findIndex((l) => l.key === this.layerKey);
    const next = avail[(i + d + avail.length) % avail.length];
    this.rockDepth = null;
    $("rock-depth").value = "";
    this.layerPinned = true;
    this.selectLayer(next.key).catch((e) => this.error(e, "layer"));
  }

  setSpin(on) {
    this.viewport.setSpin(on);
    $("spin-btn").classList.toggle("on", !!on);
  }

  setTool(tool) {
    this.tool = tool === "section" ? "section" : "probe";
    for (const b of document.querySelectorAll("#tool-mode button")) b.classList.toggle("on", b.dataset.tool === this.tool);
    $("map").classList.toggle("tool-section", this.tool === "section");
    if (this.tool === "section") {
      this.secPts = [];
      this.viewport.requestRender();
      this.tab("section");
      this.section.message("Section tool: click point A on the map.", "");
    }
  }

  setMode(mode) {
    if (!["globe", "net", "equirect", "worldmap"].includes(mode)) return;
    for (const b of document.querySelectorAll("#view-mode button")) b.classList.toggle("on", b.dataset.mode === mode);
    this.viewMode = mode;
    const world = mode === "worldmap";
    document.querySelector(".view").classList.toggle("worldmap-on", world);
    if (this.worldmap) this.worldmap.setActive(world);
    if (this.viewport && !world) this.viewport.setMode(mode);
  }

  /** Opens the Run tab on its Continue or Fork form for the viewed run. */
  openRunAction(id) {
    this.tab("run");
    const node = document.getElementById(id);
    if (!node) return;
    node.open = true;
    node.scrollIntoView({ block: "nearest" });
    const field = node.querySelector("input");
    if (field) field.focus();
  }

  tab(name) {
    this.activeTab = name;
    for (const b of document.querySelectorAll(".tabs button")) b.classList.toggle("on", b.dataset.tab === name);
    for (const t of document.querySelectorAll(".tab")) t.classList.toggle("on", t.id === `tab-${name}`);
    if (name === "events" && this.runId && this.epoch !== null) this.loadGeology(this.runId, this.epoch).catch((e) => this.error(e, "events"));
    if (name === "run") this.renderRunTab();
    if (name === "section") this.section.draw();
    if (name === "census") this.loadCensus().catch((e) => this.error(e, "census"));
  }

  // -------------------------------------------------------------------------------------------
  // Runs, epochs and layers
  // -------------------------------------------------------------------------------------------

  async selectRun(runId, epoch) {
    this.runId = runId;
    $("run").value = runId;
    const r = this.runs.find((x) => x.run_id === runId);
    this.renderEpochOptions(r);
    this.player.setRun(r.epochs, epoch, this.growthOf(runId));
    this.lockedRange = null;
    this.failureCells = [];
    this.selected = null;
    this.sites.selected = null;
    this.eventOverlay.setMarks([]);
    this.loadHistogram(r).catch(() => {});
    this.failures.load(runId, this.rejected).then(() => {
      const n = $("tab-failures").querySelectorAll(".failure").length;
      $("failure-count").textContent = n ? `(${n})` : "";
    }).catch((e) => this.error(e, "failures"));
    await this.selectEpoch(epoch);
  }

  renderEpochOptions(r) {
    setChildren($("epoch"), r.epochs.map((e) => el("option", { value: e }, String(e))));
    if (this.epoch !== null && r.epochs.includes(this.epoch)) $("epoch").value = String(this.epoch);
  }

  /**
   * Shows `epoch` of the selected run. light = playback or scrubbing: the summary and the layer
   * plane load (both cached), but the probe, slice and diff panels refresh only on a full load.
   */
  async selectEpoch(epoch, { light = false } = {}) {
    const seq = ++this.seq;
    this.epoch = epoch;
    $("epoch").value = String(epoch);
    this.player.setCurrent(epoch);
    if (!light) this.status(`loading epoch ${epoch}`);
    const runId = this.runId;
    const summary = await this.summaryOf(runId, epoch);
    if (seq !== this.seq) return;
    this.summary = summary;
    this.player.setSummary(summary);
    this.slicer.setMaterials(summary.materials);
    const job = this.jobs.find((j) => j.run_id === runId);
    this.planet = resolvePlanet({ preset: job ? job.preset : null, runId, fields: summary.fields });
    this.viewport.setPlanet(this.planet);
    this.viewport.setRadius(summary.radius_m);
    this.worldmap.setRun(runId, epoch, summary.radius_m);
    this.drawHist();
    this.setFieldLayers(summary);
    $("epoch-info").textContent = `${planetLook(this.planet).label}  ${summary.era}  t ${fmt(summary.sim_time_s, "s")}  ` +
      `N ${summary.face_res}  ${summary.cell_count} cells  ${summary.event_count} events  planet ${summary.planet_id.slice(0, 12)}`;
    if (!light) {
      this.diff.setFields(summary.fields, ELEVATION);
      this.diff.preset(runId, epoch);
    }
    if (!this.layerPinned) {
      // First snapshot shown with no #layer: true colour when stored, else elevation.
      this.layerKey = hasPlane(summary, SATELLITE) ? "satellite_rgb" : "elevation_m";
      this.layerPinned = true;
    }
    this.renderLayers();
    await Promise.all([
      this.selectLayer(this.layerKey),
      this.loadGeology(runId, epoch).catch((e) => this.error(e, "events and sites")),
    ]);
    if (seq !== this.seq) return;
    if (this.pick && !light) await this.probeAt(this.pick);
    if (!light && this.secPts.length === 2) this.loadSection().catch((e) => this.error(e, "section"));
    if (!light && this.activeTab === "run") this.renderRunTab();
    if (!light && this.activeTab === "census") this.loadCensus().catch((e) => this.error(e, "census"));
    this.status(`${runId} @ ${epoch}`, "ok");
    this.writeHash();
  }

  summaryOf(runId, epoch) {
    return cachedLoad(this.summaries, `${runId}|${epoch}`, () => this.api.summary(runId, epoch));
  }

  planeOf(runId, epoch, field) {
    return cachedLoad(this.planes, `${runId}|${epoch}|${field}`, () => this.api.plane(runId, epoch, field));
  }

  /**
   * Warms the summary, the current layer's plane and (when hillshaded) the elevation plane of
   * `epoch` (errors surface on display).
   */
  prefetch(epoch) {
    const runId = this.runId;
    const layer = this.layers.find((l) => l.key === this.layerKey);
    if (!runId || !layer) return;
    this.summaryOf(runId, epoch)
      .then((s) => {
        const f = backingIn(s, layer);
        const loads = [];
        if (f) loads.push(this.planeOf(runId, epoch, f.name));
        if ((this.wantsRelief(layer) || this.wantsShoreline(layer)) && hasPlane(s, ELEVATION)) {
          loads.push(this.planeOf(runId, epoch, ELEVATION));
        }
        if (this.plates && hasPlane(s, BOUNDARY)) {
          loads.push(this.planeOf(runId, epoch, BOUNDARY));
          if (hasPlane(s, PLATE_SPEED)) loads.push(this.planeOf(runId, epoch, PLATE_SPEED));
        }
        if (this.plates && this.motion) {
          for (const v of PLATE_VELOCITY) if (hasPlane(s, v)) loads.push(this.planeOf(runId, epoch, v));
        }
        if (this.rivers) {
          for (const v of Object.values(RIVER_PLANES)) if (hasPlane(s, v)) loads.push(this.planeOf(runId, epoch, v));
        }
        return Promise.all(loads);
      })
      .catch(() => {});
  }

  /** Whether `layer` is drawn with hillshade (shaded relief always is). */
  wantsRelief(layer) {
    return layer.key in RELIEF_LAYERS && (this.relief || layer.key === "shaded_relief");
  }

  /** Whether `layer` is true colour drawn against the elevation shoreline (Smooth on). */
  wantsShoreline(layer) {
    return this.smooth && layer.key === "satellite_rgb";
  }

  /**
   * Plate overlay planes of the current epoch: { boundary, speed, faceRes } or null when Plates
   * is off or the snapshot stores no boundary codes. The legend says which.
   */
  async platesOf() {
    if (!this.plates) return null;
    const hasB = hasPlane(this.summary, BOUNDARY);
    const hasV = this.motion && PLATE_VELOCITY.every((f) => hasPlane(this.summary, f));
    if (!hasB && !hasV) {
      $("plates-note").textContent = `no ${BOUNDARY} or plate velocity in this snapshot`;
      return null;
    }
    const [b, sp, ve, vn] = await Promise.all([
      hasB ? this.plane(BOUNDARY) : null,
      hasB && hasPlane(this.summary, PLATE_SPEED) ? this.plane(PLATE_SPEED).catch(() => null) : null,
      // Motion arrows are an enhancement: a failed load leaves the boundary lines alone.
      hasV ? this.plane(PLATE_VELOCITY[0]).catch(() => null) : null,
      hasV ? this.plane(PLATE_VELOCITY[1]).catch(() => null) : null,
    ]);
    const velocity = ve && vn && ve.face_res === vn.face_res;
    $("plates-note").textContent = [
      hasB ? "" : `no ${BOUNDARY}`,
      sp ? "glow: boundary speed" : "",
      this.motion && !velocity ? "no plate velocity planes" : "",
    ].filter(Boolean).join("; ");
    return {
      boundary: b ? b.values : null, faceRes: b ? b.face_res : null,
      speed: b && sp && sp.face_res === b.face_res ? sp.values : null,
      velocity: velocity ? { east: ve.values, north: vn.values, faceRes: ve.face_res } : null,
    };
  }

  /** River network planes of the current epoch, or null when Rivers is off or not stored. */
  async riversOf() {
    if (!this.rivers) return null;
    if (!hasPlane(this.summary, RIVER_PLANES.downstream)) {
      $("rivers-note").textContent = `no ${RIVER_PLANES.downstream} in this snapshot`;
      return null;
    }
    const opt = (name) => (hasPlane(this.summary, name) ? this.plane(name).catch(() => null) : null);
    const [down, q, lake, evap, temp, elev] = await Promise.all([
      this.plane(RIVER_PLANES.downstream), opt(RIVER_PLANES.discharge), opt(RIVER_PLANES.lake),
      opt(RIVER_PLANES.evaporite), opt(RIVER_PLANES.temp), opt(ELEVATION),
    ]);
    const same = (p) => (p && p.face_res === down.face_res ? p.values : null);
    return {
      downstream: down.values, discharge: same(q), lake: same(lake), evaporite: same(evap), temp: same(temp),
      elevation: same(elev), faceRes: down.face_res,
    };
  }

  /** Plate, motion and river overlays of the current epoch, loaded together. */
  overlaysOf() {
    return Promise.all([
      // The overlays are enhancements: a failed load leaves the map without them.
      this.platesOf().catch((e) => {
        $("plates-note").textContent = `plates unavailable: ${e.message}`;
        return null;
      }),
      this.riversOf().catch((e) => {
        $("rivers-note").textContent = `rivers unavailable: ${e.message}`;
        return null;
      }),
    ]);
  }

  applyOverlays([plates, rivers]) {
    this.viewport.setPlates(plates);
    this.motionOverlay.setData(plates ? plates.velocity : null);
    this.motionOverlay.on = this.plates && this.motion;
    this.riversOverlay.setData(rivers);
    this.riversOverlay.on = this.rivers;
    const st = this.riversOverlay.stats();
    if (st) {
      $("rivers-note").textContent = `${st.links} channels (width: log discharge${st.qMax ? `, max ${fmt(st.qMax, "m^3/s")}` : ", no discharge plane"}), ` +
        `${st.lakes} lake, ${st.frozen} frozen lake, ${st.salt} salt flat cells`;
    }
    this.viewport.requestRender();
  }

  /** Field layers: stored planes of this snapshot that no catalog layer reads. */
  setFieldLayers(summary) {
    const covered = new Set(this.catalogLayers.flatMap((l) => l.dependencies));
    const extra = summary.fields.filter((f) => !covered.has(f.name)).map(fieldLayer);
    const key = extra.map((l) => l.key).join(",");
    if (key === this.fieldLayersKey) return;
    this.fieldLayersKey = key;
    this.layers = [...this.catalogLayers, ...extra];
    this.layersMemo = null;
    $("layer-count").textContent = extra.length ? `(${this.catalogLayers.length} + ${extra.length} fields)` : `(${this.catalogLayers.length})`;
  }

  /** Stored field backing a layer in this snapshot, or null. */
  backing(layer) {
    return backingIn(this.summary, layer);
  }

  renderLayers() {
    const q = $("layer-filter").value.trim().toLowerCase();
    // Playback redraws every frame; rebuild the catalog only when what it shows changed.
    const present = this.summary ? this.summary.fields.filter((f) => f.present).map((f) => f.name).join(",") : "";
    const memo = `${q}|${this.layerKey}|${this.layers.length}|${present}`;
    if (memo === this.layersMemo) return;
    this.layersMemo = memo;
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
            onclick: () => {
              this.layerPinned = true;
              this.rockDepth = null;
              $("rock-depth").value = "";
              this.selectLayer(l.key).catch((e) => this.error(e, "layer"));
            },
          },
          el("span", { class: "lid mono" }, String(l.id).padStart(2, "0")),
          el("span", { class: "lt" }, l.title),
          el("span", { class: "lu mono" }, l.si_unit === "1" ? "" : l.si_unit),
          el("span", { class: `dot ${f ? "on" : ""}` }));
        }));
    }));
  }

  plane(field) {
    return this.planeOf(this.runId, this.epoch, field);
  }

  async selectLayer(key) {
    const layer = this.layers.find((l) => l.key === key) || this.layers[0];
    if (!layer) return;
    this.layerKey = layer.key;
    this.renderLayers();
    this.writeHash();
    const f = this.backing(layer);
    const sub = `#${layer.id} ${layer.key}  ${GROUP_TITLES[layer.group] || layer.group}  diff ${layer.diff}`;
    const seq = this.seq;
    const overlaysLoad = this.overlaysOf();
    if (this.rockDepth !== null) {
      await this.showRock(overlaysLoad, seq);
      return;
    }
    if (!f) {
      const overlays = await overlaysLoad;
      if (seq !== this.seq || this.layerKey !== layer.key) return;
      this.applyOverlays(overlays);
      this.landCover = null;
      this.showSource(null, {
        title: layer.title, sub,
        note: `Not stored in this snapshot: none of [${layer.dependencies.join(", ")}] has a dense plane at epoch ${this.epoch}. Nothing is substituted.`,
      });
      return;
    }
    const relief = this.wantsRelief(layer) && hasPlane(this.summary, ELEVATION);
    const shoreline = this.wantsShoreline(layer) && hasPlane(this.summary, ELEVATION);
    // Over true colour the pointer also names the land-cover class ("looks like Boreal forest").
    const coverLoad = f.name !== LAND_COVER && (layer.key === "satellite_rgb" || f.name === SATELLITE) &&
      hasPlane(this.summary, LAND_COVER) ? this.plane(LAND_COVER).catch(() => null) : null;
    const [p, elev, overlays, cover] = await Promise.all([
      this.plane(f.name),
      // Hillshade and the shoreline guide are enhancements: a failed elevation load leaves the
      // layer unshaded and its coast bicubic.
      relief || shoreline ? this.plane(ELEVATION).catch(() => null) : null,
      overlaysLoad,
      coverLoad,
    ]);
    if (seq !== this.seq || this.layerKey !== layer.key) return;
    this.applyOverlays(overlays);
    this.landCover = cover && cover.face_res ? { values: cover.values, faceRes: cover.face_res } : null;
    // Decided by the served plane, never the layer alone: a fallback source is not packed sRGB.
    const rgb = isRgb8(p);
    let kind = rgb ? "rgb" : p.diff === "categorical_exact" ? "categorical" : p.diff === "angle_wrap_rad" ? "angle" : "continuous";
    let values = p.values;
    let note = null;
    let min = p.min;
    let max = p.max;
    let derived = "";
    const identity = layer.dependencies.length === 1 && p.si_unit === layer.si_unit;
    if (layer.key === "bathymetry_m" && p.field === ELEVATION) {
      values = p.values.map((v) => (v < 0 ? v : NaN));
      min = null;
      max = null;
      note = "Derived in the browser from surface.elevation_m: cells at or above sea level are shown as no data.";
    } else if (layer.key === "shaded_relief" && p.field === ELEVATION) {
      kind = "relief";
      derived = "  shaded relief from surface.elevation_m (sun az 315 deg alt 45 deg, slope per cell spacing)";
    } else if (layer.key === "satellite_rgb" && rgb) {
      derived = "  true color, packed sRGB unpacked exactly";
    } else if (layer.dependencies.length === 1 && layer.key.startsWith("field:")) {
      derived = "  stored field plane (no catalog layer reads it)";
    } else if (!identity) {
      note = `Source field view: the ${layer.key} layer kernel is not served by the v3 API yet, so this map shows its stored source plane ${p.field} [${p.si_unit}] unchanged.`;
    }
    if (this.player.lockRange && kind !== "categorical" && kind !== "rgb" && min !== null && max !== null) {
      const lockKey = `${this.runId}|${layer.key}|${p.field}`;
      if (!this.lockedRange || this.lockedRange.key !== lockKey) this.lockedRange = { key: lockKey, min, max };
      min = this.lockedRange.min;
      max = this.lockedRange.max;
    }
    const hasElev = !!(elev && elev.face_res && elev.values);
    const reliefSrc = relief && hasElev
      ? { values: elev.values, faceRes: elev.face_res, preset: RELIEF_LAYERS[layer.key] }
      : null;
    const shorelineSrc = shoreline && hasElev && rgb ? { values: elev.values, faceRes: elev.face_res } : null;
    if (shorelineSrc) derived += "  shoreline z = 0 from surface.elevation_m";
    const palette = kind === "categorical" ? paletteFor(p.field, this.summary.materials) : null;
    if (palette) derived += `  palette: ${palette.name}`;
    this.showSource(
      {
        values, faceRes: p.face_res, key: `${layer.key} ${p.field}`, unit: p.si_unit, kind, min, max,
        label: layer.title, relief: reliefSrc, shoreline: shorelineSrc, palette,
      },
      { title: layer.title, sub: `${sub}  source ${p.field} (${p.dtype}, ${p.non_finite_cells} non-finite)${derived}`, note },
    );
  }

  showSource(src, { title, sub, note }) {
    $("layer-title").textContent = title;
    $("layer-sub").textContent = sub || "";
    $("layer-note").hidden = !note;
    $("layer-note").textContent = note || "";
    this.viewport.setSource(src);
    this.renderCatLegend(src);
    const lg = this.viewport.legend();
    if (lg && lg.kind === "rgb") {
      // Packed sRGB has no numeric scale: the bar is a key of typical surface colours.
      $("cb-lo").textContent = "ocean";
      $("cb-hi").textContent = "ice";
      $("cb-meta").textContent = `${lg.style}  exact stored colours`;
    } else if (lg) {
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
    this.hoverTip(info);
    if (!info) {
      $("cursor").textContent = "move over the map";
      return;
    }
    let cell = info.cell === undefined ? "" : `  cell ${info.cell}  ${info.text}`;
    const lc = this.landCover;
    if (lc && info.dir) {
      const name = landCoverName(lc.values[planeCell(lc.faceRes, info.dir)]);
      if (name) cell += `  looks like ${name}`;
    }
    const rv = this.riversOverlay && this.riversOverlay.on && this.riversOverlay.data;
    if (rv && info.dir) {
      const water = this.riversOverlay.describe(planeCell(rv.faceRes, info.dir));
      if (water) cell += `  | ${water}`;
    }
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

  // -------------------------------------------------------------------------------------------
  // Runs list, jobs and live growth
  // -------------------------------------------------------------------------------------------

  /** Running job of a run, if any. */
  runningJob(runId) {
    return this.jobs.find((j) => j.run_id === runId && j.status === "running") || null;
  }

  growthOf(runId) {
    const j = this.runningJob(runId);
    return j ? { growing: true, expected: j.expected_epochs } : { growing: false, expected: null };
  }

  /**
   * Applies a RunsResponse. A running job's store can fail to list for an instant while the
   * child publishes; its last good listing is kept instead of dropping the run, and its
   * not-yet-loadable directory is not reported as rejected.
   */
  setRuns(resp) {
    const live = new Set(this.jobs.filter((j) => j.status === "running").map((j) => j.run_id));
    const runs = [...resp.runs];
    for (const old of this.runs) {
      if (live.has(old.run_id) && !runs.some((r) => r.run_id === old.run_id)) runs.push(old);
    }
    runs.sort((a, b) => (a.run_id < b.run_id ? -1 : a.run_id > b.run_id ? 1 : 0));
    this.runs = runs;
    this.rejected = resp.rejected.filter((x) => !live.has(x.name));
    const labels = runs.map((r) => {
      const job = this.runningJob(r.run_id);
      const tag = job ? `live ${r.latest_epoch}/${job.expected_epochs}` : r.profile;
      return `${r.run_id} (${tag})`;
    });
    const shown = [...$("run").options].map((o) => o.textContent);
    if (labels.join("\n") === shown.join("\n")) return;
    this.diff.setRuns(this.runs);
    setChildren($("run"), runs.map((r, i) => el("option", { value: r.run_id }, labels[i])));
    if (this.runId) $("run").value = this.runId;
  }

  async refreshRuns() {
    const resp = await this.api.runs();
    this.setRuns(resp);
    const follow = this.followRunId;
    if (follow && this.runId !== follow) {
      const r = this.runs.find((x) => x.run_id === follow);
      if (r) {
        if (this.noRunsBanner) $("banner").hidden = true;
        await this.selectRun(r.run_id, r.latest_epoch);
        return;
      }
    }
    const r = this.runs.find((x) => x.run_id === this.runId);
    if (!r) return;
    const prevLen = $("epoch").options.length;
    if (prevLen !== r.epochs.length) this.renderEpochOptions(r);
    this.player.updateEpochs(r.epochs, this.growthOf(r.run_id));
    if (prevLen !== r.epochs.length) this.loadHistogram(r).catch(() => {});
  }

  async loadJobs() {
    if (!this.api.has("/api/v3/jobs")) return;
    const resp = await this.api.jobs();
    this.jobsEnabled = resp.enabled;
    const btn = $("new-run");
    btn.disabled = !resp.enabled;
    btn.title = resp.enabled
      ? "launch a new simulation run in an isolated deeptime-cli child process"
      : "read-only server: start `deeptime-cli v3 serve` without --read-only to launch runs";
    $("run-continue").disabled = !(resp.enabled && this.api.has("/api/v3/jobs/resume", "POST"));
    $("run-fork").disabled = !(resp.enabled && this.api.has("/api/v3/jobs/fork", "POST"));
    this.applyJobs(resp.jobs);
  }

  applyJobs(jobs) {
    this.jobs = jobs;
    for (const j of jobs) {
      if ((j.status === "failed" || j.status === "signaled") && !this.notifiedJobs.has(j.job_id)) {
        this.notifiedJobs.add(j.job_id);
        const tail = (j.error_tail || "").trim();
        const short = tail.length > 600 ? `...${tail.slice(-600)}` : tail;
        this.banner(`Run ${j.run_id}: ${jobPhrase(j)}.${short ? `\n${short}` : " The child wrote no diagnostics."}`);
      }
    }
    this.renderJobPill();
    if (jobs.some((j) => j.status === "running")) this.schedulePoll();
  }

  renderJobPill() {
    const pill = $("job-pill");
    const bar = $("live-bar");
    const running = this.jobs.filter((j) => j.status === "running");
    const pinned = this.jobs.find((j) => j.job_id === this.pillJobId);
    // Prefer the selected run's live job, then the newest running job, then the last one shown.
    const job = running.find((j) => j.run_id === this.runId) || running[running.length - 1] || pinned;
    this.syncElapsedTimer(running.length > 0);
    if (!job) {
      pill.hidden = true;
      if (bar) bar.hidden = true;
      return;
    }
    this.pillJobId = job.job_id;
    pill.hidden = false;
    pill.className = `jobpill ${job.status === "running" ? "" : job.status === "completed" || job.status === "cancelled" ? "done" : "bad"}`;
    const more = running.filter((j) => j.job_id !== job.job_id).length;
    $("job-text").textContent = `${jobPhrase(job)}${more ? `  (+${more} more running)` : ""}`;
    $("job-cancel").hidden = job.status !== "running";
    pill.title = `${job.preset}  seed ${job.seed}  N ${job.face_res}  ${job.duration_myr} Myr / ${job.dt_myr} Myr + ${job.finisher_steps} finisher  pid ${job.pid}`;
    if (bar) {
      const liveJob = running.find((j) => j.run_id === this.followRunId) || running.find((j) => j.run_id === this.runId) || running[running.length - 1];
      this.liveBarJobId = liveJob ? liveJob.job_id : null;
      if (!liveJob) {
        bar.hidden = true;
      } else {
        bar.hidden = false;
        const elap = formatElapsed(liveJob.started_unix_s);
        const fill = $("live-fill");
        const viewBtn = $("live-view");
        const prog = jobProgress(liveJob);
        const detail = prog.detail ? `; ${prog.detail}` : "";
        if (liveJob.committed_epochs === 0 && !(prog.pct > 0)) {
          $("live-text").textContent =
            `Initializing ${liveJob.run_id} (N=${liveJob.face_res}, ${elap} elapsed): computing epoch 1 of ${liveJob.expected_epochs}${detail}; view switches automatically once epoch 1 commits`;
          fill.classList.add("indet");
          fill.style.width = "";
          viewBtn.hidden = true;
        } else {
          $("live-text").textContent =
            `Live ${liveJob.run_id} (N=${liveJob.face_res}, ${elap} elapsed): epoch ${liveJob.committed_epochs} / ${liveJob.expected_epochs} (${prog.pct}%)${detail}`;
          fill.classList.remove("indet");
          fill.style.width = `${prog.pct}%`;
          viewBtn.hidden = this.runId === liveJob.run_id || liveJob.committed_epochs === 0;
        }
      }
    }
  }

  syncElapsedTimer(active) {
    if (active && !this.elapsedTimer) {
      this.elapsedTimer = setInterval(() => this.renderJobPill(), 1000);
    } else if (!active && this.elapsedTimer) {
      clearInterval(this.elapsedTimer);
      this.elapsedTimer = null;
    }
  }

  schedulePoll() {
    if (this.pollTimer || this.polling) return;
    this.pollTimer = setTimeout(() => {
      this.pollTimer = null;
      this.poll();
    }, POLL_MS);
  }

  /** One live tick: jobs and runs, then reschedule while anything is still running. */
  async poll() {
    this.polling = true;
    const wasRunning = new Set(this.jobs.filter((j) => j.status === "running").map((j) => j.job_id));
    try {
      const resp = await this.api.jobs();
      this.jobs = resp.jobs;
      await this.refreshRuns();
      const ended = resp.jobs.filter((j) => wasRunning.has(j.job_id) && j.status !== "running");
      this.polling = false;
      this.applyJobs(resp.jobs);
      if (ended.length) {
        // A finished run stops growing: refresh its player range and the failures list once.
        await this.refreshRuns();
        if (ended.some((j) => j.run_id === this.runId)) {
          this.failures.load(this.runId, this.rejected).catch(() => {});
        }
      }
    } catch (e) {
      this.polling = false;
      this.error(e, "live update");
      // Keep following: a transient failure must not end live updates for a running job.
      if (this.jobs.some((j) => j.status === "running")) this.schedulePoll();
    }
  }

  launched(job) {
    this.pillJobId = job.job_id;
    this.jobs = [...this.jobs.filter((j) => j.job_id !== job.job_id), job];
    // The new run has no epoch yet: arm Follow Live and switch to it when its first epoch lands.
    this.player.setFollow(true, { seek: false });
    this.followRunId = job.run_id;
    this.renderJobPill();
    this.status(`launched ${job.run_id}`, "ok");
    this.schedulePoll();
  }

  async cancelJobById(id, btn) {
    if (id === null || id === undefined) return;
    if (btn) btn.disabled = true;
    try {
      const job = await this.api.cancelJob(id);
      this.jobs = this.jobs.map((j) => (j.job_id === job.job_id ? job : j));
      this.renderJobPill();
      await this.refreshRuns();
    } catch (e) {
      this.error(e, "cancel");
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  // -------------------------------------------------------------------------------------------
  // Merged v1 features: categorical legends, rock at depth, events, sites, section, run tab
  // -------------------------------------------------------------------------------------------

  /** Named class legend of a categorical source with a palette (most common classes first). */
  renderCatLegend(src) {
    const box = $("cat-legend");
    // A named class legend replaces the hashed colour bar, which would only mislead.
    $("colorbar").parentElement.hidden = !!(src && src.palette);
    if (!src || !src.palette) {
      box.hidden = true;
      setChildren(box);
      return;
    }
    const rows = categoryRows(src.values, src.palette);
    const shown = rows.slice(0, 14);
    box.hidden = false;
    setChildren(box,
      el("span", { class: "pl-title" }, src.palette.name),
      shown.map((r) => {
        const sw = el("i", { class: "csw" });
        if (r.rgb) sw.style.background = `rgb(${r.rgb[0]},${r.rgb[1]},${r.rgb[2]})`;
        return el("span", { class: "pl-item", title: `code ${r.code}: ${r.cells} cells` }, sw, r.label,
          el("span", { class: "dim mono" }, ` ${(100 * r.share).toFixed(r.share < 0.1 ? 1 : 0)}%`));
      }),
      rows.length > shown.length ? el("span", { class: "dim" }, `+${rows.length - shown.length} more`) : null);
  }

  /** Rock at depth: catalog material (or interior layer) of every cell at this.rockDepth. */
  async showRock(overlaysLoad, seq) {
    const depth = this.rockDepth;
    $("rock-depth").value = String(depth);
    const key = `rock|${this.runId}|${this.epoch}|${depth}`;
    const [resp, overlays] = await Promise.all([
      cachedLoad(this.geology, key, () => this.api.rockAtDepth(this.runId, this.epoch, depth)),
      overlaysLoad,
    ]);
    if (seq !== this.seq || this.rockDepth !== depth) return;
    this.applyOverlays(overlays);
    this.landCover = null;
    const values = Float64Array.from(resp.values);
    const palette = rockPalette(this.summary.materials);
    const label = depth === 0 ? "at the surface" : `${depth >= 1000 ? `${depth / 1000} km` : `${depth} m`} below the surface`;
    this.showSource(
      { values, faceRes: resp.face_res, key: `rock_at_depth ${depth}`, unit: "code", kind: "categorical", min: null, max: null, label: `Rock ${label}`, palette },
      {
        title: `Rock ${label}`,
        sub: `rock_at_depth depth_m=${depth}  ${resp.classes.length} classes  strata, then crystalline basement to the Moho, then mantle and core`,
        note: null,
      },
    );
    this.writeHash();
  }

  /** Map click: the Section tool takes points; otherwise a site or event marker, else a probe. */
  pickAt(info) {
    if (this.tool === "section") {
      this.sectionPick(info);
      return;
    }
    const site = this.showSites ? this.sites.hit(info.x, info.y) : null;
    if (site) {
      this.selectSite(site);
      return;
    }
    const ev = this.showEvents ? this.eventOverlay.hit(info.x, info.y) : null;
    if (ev) {
      this.selectEvent(ev);
      return;
    }
    this.probeAt(info).catch((e) => this.error(e, "probe"));
  }

  /** Hover card of the site or event marker under the pointer (v1 hover cards). */
  hoverTip(info) {
    const tip = $("map-tip");
    let id = null;
    let text = "";
    if (info && this.tool !== "section") {
      const site = this.showSites ? this.sites.hit(info.x, info.y) : null;
      if (site) {
        id = site;
        text = hoverText(this.sites.byId.get(site), this.summary ? this.summary.sim_time_s : NaN);
      } else if (this.showEvents) {
        const ev = this.eventOverlay.hit(info.x, info.y);
        const e = ev && this.eventsPanel.byId.get(ev);
        if (e) {
          id = ev;
          text = `${prettyKind(e.kind)}  epoch ${e.epoch}  ${myr(e.sim_time_s)}`;
        }
      }
    }
    if (this.sites.hover !== (id && this.sites.byId.has(id) ? id : null)) {
      this.sites.hover = id && this.sites.byId.has(id) ? id : null;
      this.viewport.requestRender();
    }
    if (!id) {
      tip.hidden = true;
      return;
    }
    tip.textContent = text;
    tip.style.left = `${info.x + 14}px`;
    tip.style.top = `${info.y + 14}px`;
    tip.hidden = false;
  }

  setEvents(on, load) {
    this.showEvents = !!on;
    $("opt-events").checked = this.showEvents;
    this.eventsPanel.setMapOn(this.showEvents);
    if (!load) return;
    this.writeHash();
    if (this.showEvents && this.runId && this.epoch !== null) this.loadGeology(this.runId, this.epoch).catch((e) => this.error(e, "events"));
    else this.refreshGeology();
  }

  setSites(on, load) {
    this.showSites = !!on;
    $("opt-sites").checked = this.showSites;
    this.sites.on = this.showSites;
    $("sites-legend").hidden = !this.showSites;
    if (!load) return;
    this.writeHash();
    if (this.showSites && this.runId && this.epoch !== null) this.loadGeology(this.runId, this.epoch).catch((e) => this.error(e, "sites"));
    else this.refreshGeology();
  }

  /**
   * Loads what the overlays and the Events tab need for (runId, epoch): the event log when
   * Events is on, the Events tab is open or something is selected, and the anchored records
   * when Sites is on or a site card is open. Both are cached per epoch.
   */
  async loadGeology(runId, epoch) {
    const wantEvents = this.showEvents || this.activeTab === "events" || this.selected !== null;
    const wantSites = this.showSites || (this.activeTab === "events" && this.selected !== null);
    const k = `${runId}|${epoch}`;
    const [ev, an] = await Promise.all([
      wantEvents ? cachedLoad(this.geology, `events|${k}`, () => this.api.events(runId, epoch)) : null,
      wantSites ? cachedLoad(this.geology, `anchored|${k}`, () => this.api.anchored(runId, epoch)) : null,
    ]);
    if (runId !== this.runId || epoch !== this.epoch) return;
    if (ev) this.eventsResp = ev;
    if (an) this.anchoredResp = an;
    this.refreshGeology();
  }

  refreshGeology() {
    const ev = this.eventsResp && this.eventsResp.run_id === this.runId && this.eventsResp.epoch <= this.epoch ? this.eventsResp : null;
    const an = this.anchoredResp && this.anchoredResp.run_id === this.runId ? this.anchoredResp : null;
    if (ev && (this.eventsPanel.resp !== ev || this.eventsPanel.epoch !== this.epoch)) this.eventsPanel.setData(ev, this.epoch);
    $("event-count").textContent = ev ? `(${ev.event_count})` : "";
    const sel = this.selected && this.selected.type === "event" ? this.selected.id : null;
    this.eventOverlay.setMarks(this.showEvents && ev ? eventMarks(ev.events, this.epoch, { hidden: this.eventsPanel.hidden, selected: sel }) : []);
    if (an && this.sites.records !== an.records) this.sites.setData(an);
    this.sites.on = this.showSites;
    if (this.showSites) renderSitesLegend($("sites-legend"), this.sites, () => this.refreshGeology());
    this.drawHist();
    this.renderSelection();
    this.viewport.requestRender();
  }

  siteName(id) {
    const r = this.sites.byId.get(id);
    return r ? `${r.kind.replace(/_/g, " ")} ${id.slice(0, 6)}` : null;
  }

  selectEvent(id) {
    this.selected = { type: "event", id };
    this.sites.selected = null;
    this.tab("events");
    this.loadGeology(this.runId, this.epoch)
      .then(() => {
        const e = this.eventsPanel.byId.get(id);
        if (e && e.lat_deg !== null && this.selected && this.selected.id === id) this.viewport.lookAt(dirOf(e.lat_deg, e.lon_deg));
      })
      .catch((e) => this.error(e, "events"));
  }

  selectSite(id) {
    this.selected = { type: "site", id };
    this.sites.selected = id;
    this.tab("events");
    this.loadGeology(this.runId, this.epoch).catch((e) => this.error(e, "sites"));
  }

  /** Re-renders the selected event or site card (its status may change with the epoch). */
  renderSelection() {
    const s = this.selected;
    if (!s) return;
    if (s.type === "event") {
      this.eventsPanel.showCard(this.eventsPanel.eventCard(s.id));
      return;
    }
    const r = this.sites.byId.get(s.id);
    if (!r) {
      this.eventsPanel.showCard(el("div", { class: "panel-section dim" }, `Site ${s.id} is not in the records of epoch ${this.epoch}.`));
      return;
    }
    this.eventsPanel.showCard(siteCard(r, {
      eventsById: this.eventsPanel.byId,
      sitesById: this.sites.byId,
      simTimeS: this.summary ? this.summary.sim_time_s : NaN,
      onEvent: (id) => this.selectEvent(id),
      onSite: (id) => this.selectSite(id),
      onLookAt: (dir) => this.viewport.lookAt(dir),
      onSection: (rec) => {
        // An east-west cut 16 degrees long centred on the record.
        this.secPts = [[rec.lat_deg, rec.lon_deg - 8], [rec.lat_deg, rec.lon_deg + 8]];
        this.loadSection().catch((e) => this.error(e, "section"));
      },
    }));
  }

  /** The Census tab of the viewed epoch (cached per run and epoch). */
  async loadCensus() {
    if (!this.runId || this.epoch === null) return;
    if (!this.api.has("/api/v3/runs/{run_id}/epochs/{epoch}/census")) {
      this.census.message("This server publishes no census endpoint.");
      return;
    }
    const runId = this.runId;
    const epoch = this.epoch;
    const resp = await cachedLoad(this.geology, `census|${runId}|${epoch}`, () => this.api.census(runId, epoch));
    if (runId !== this.runId || epoch !== this.epoch) return;
    this.census.setData(resp);
  }

  /** Shows only one deposit kind on the map (from the Census tab). */
  async soloDepositKind(kind) {
    this.setSites(true, false);
    this.writeHash();
    await this.loadGeology(this.runId, this.epoch);
    this.sites.toggle(`mineral:${kind}`, true);
    this.refreshGeology();
  }

  jumpTo(epoch) {
    const i = this.player.epochs.indexOf(epoch);
    if (i >= 0) this.player.scrub(i, false);
  }

  /** Event histogram along the Time Player: the latest epoch's log binned by epoch and domain. */
  async loadHistogram(r) {
    if (!r || !r.epochs.length) return;
    const key = `${r.run_id}|${r.latest_epoch}`;
    if (key === this.histKey) return;
    this.histKey = key;
    const resp = await cachedLoad(this.geology, `events|${key}`, () => this.api.events(r.run_id, r.latest_epoch));
    if (this.histKey !== key) return;
    this.hist = epochHistogram(resp.events, r.epochs);
    this.drawHist();
  }

  drawHist() {
    const c = $("tp-hist");
    if (!c) return;
    const runOk = this.hist && this.histKey && this.histKey.startsWith(`${this.runId}|`);
    drawHistogram(c, runOk ? this.hist : null, this.epoch, this.eventsPanel ? this.eventsPanel.hidden : new Set());
  }

  sectionPick(info) {
    this.secPts.push([info.lat, info.lon]);
    this.viewport.requestRender();
    if (this.secPts.length === 1) {
      this.section.message(`A at ${info.lat.toFixed(2)}, ${info.lon.toFixed(2)}: now click point B.`, "");
      return;
    }
    this.secPts = this.secPts.slice(0, 2);
    this.setToolQuiet("probe");
    this.loadSection().catch((e) => this.error(e, "section"));
  }

  /** Leaves the Section tool without clearing the picked points. */
  setToolQuiet(tool) {
    this.tool = tool;
    for (const b of document.querySelectorAll("#tool-mode button")) b.classList.toggle("on", b.dataset.tool === tool);
    $("map").classList.toggle("tool-section", tool === "section");
  }

  async loadSection() {
    if (this.secPts.length !== 2 || !this.runId) return;
    const [[lat0, lon0], [lat1, lon1]] = this.secPts;
    const runId = this.runId;
    const epoch = this.epoch;
    this.tab("section");
    this.section.message("cutting the section...", "dim");
    const dpr = window.devicePixelRatio || 1;
    const n = Math.max(128, Math.min(1024, Math.round((this.section.canvas.clientWidth || 420) * dpr)));
    const wrap = (v) => ((((v + 180) % 360) + 360) % 360) - 180;
    let data;
    try {
      data = await this.api.section(runId, epoch, { lat0, lon0: wrap(lon0), lat1, lon1: wrap(lon1), n });
    } catch (e) {
      this.section.message(`Section refused: [${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`, "refusal");
      return;
    }
    if (runId !== this.runId || epoch !== this.epoch) return;
    this.section.setData(data);
    this.writeHash();
    this.viewport.requestRender();
  }

  clearSection() {
    this.secPts = [];
    this.section.setData(null);
    this.section.message("Section cleared. Press S or Pick A and B to cut a new one.", "dim");
    this.setToolQuiet("probe");
    this.writeHash();
    this.viewport.requestRender();
  }

  toggleBigSection() {
    const on = !document.querySelector(".workbench").classList.contains("section-big");
    document.querySelector(".workbench").classList.toggle("section-big", on);
    this.section.setBig(on);
    this.viewport.requestRender();
  }

  /** The Run tab: what this snapshot is, its anchored records by kind and its event kinds. */
  renderRunTab() {
    const s = this.summary;
    const root = $("tab-run");
    if (!s) {
      setChildren(root, el("div", { class: "panel-section dim" }, "No run open."));
      return;
    }
    const job = this.jobs.find((j) => j.run_id === s.run_id);
    const r = this.runs.find((x) => x.run_id === s.run_id);
    const present = s.fields.filter((f) => f.present);
    const ev = this.eventsResp && this.eventsResp.run_id === s.run_id && this.eventsResp.epoch === s.epoch ? this.eventsResp : null;
    setChildren(root,
      el("div", { class: "panel-section" },
        el("h3", {}, s.run_id),
        kvTable([
          ["epoch", `${s.epoch} of ${r ? r.latest_epoch : "?"} (${r ? r.epochs.length : "?"} published)`],
          ["time", `${myr(s.sim_time_s)}  ${s.era.replace(/_/g, " ")}`],
          ["grid", `N ${s.face_res}  ${s.cell_count} cells  ~${Math.round((Math.PI / 2 / s.face_res) * s.radius_m / 1000)} km per cell`],
          ["radius", `${Math.round(s.radius_m / 1000)} km`],
          ["fields", `${present.length} stored of ${s.fields.length} catalogued`],
          ["materials", String(s.materials.length)],
          ["events", String(s.event_count)],
          ["provinces", String(s.province_count)],
          ["planet id", s.planet_id],
          ["run identity", s.run_identity],
          ["catalog digest", s.catalog_digest],
          ...(job ? [
            ["job", `${job.kind} ${job.status}  pid ${job.pid}`],
            ["preset", `${job.preset}  seed ${job.seed}`],
            ["plan", `${job.duration_myr} Myr at ${job.dt_myr} Myr + ${job.finisher_steps} finisher steps  ${job.threads} threads`],
            ...(job.source_run_id ? [["branched from", `${job.source_run_id} at epoch ${job.fork_epoch}`]] : []),
            ...(job.stage ? [["progress", `${jobProgress(job).pct}%  ${jobProgress(job).detail}`]] : []),
            ...(job.spec_overrides ? [["overrides", Object.entries(job.spec_overrides)
              .filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`).join("  ")]] : []),
          ] : []),
        ])),
      this.jobsEnabled ? this.runActionsFor(s.run_id, s.epoch, job) : null,
      el("div", { class: "panel-section" },
        el("h4", {}, "Anchored records at this epoch"),
        s.anchored_counts.length ? el("table", { class: "grid" },
          el("thead", {}, el("tr", {}, ["kind", "alive", "ended", "unborn"].map((h) => el("th", {}, h)))),
          el("tbody", {}, s.anchored_counts.map((c) => el("tr", {},
            el("td", {}, c.kind.replace(/_/g, " ")), el("td", {}, String(c.alive)), el("td", {}, String(c.tombstoned)), el("td", {}, String(c.unborn))))))
          : el("div", { class: "dim" }, "None.")),
      el("div", { class: "panel-section" },
        el("h4", {}, "Event kinds in the log"),
        ev ? el("table", { class: "grid" },
          el("thead", {}, el("tr", {}, el("th", {}, "kind"), el("th", {}, "count"))),
          el("tbody", {}, ev.kinds.map((k) => el("tr", {}, el("td", {}, k.kind), el("td", {}, String(k.count))))))
          : el("button", { onclick: () => { this.tab("events"); } }, "Load the event log")),
      el("div", { class: "panel-section" },
        el("h4", {}, "Stored fields"),
        el("div", { class: "dim mono" }, present.map((f) => f.name).join("  "))),
      el("div", { class: "panel-section" },
        el("h4", {}, "Materials"),
        el("div", { class: "dim mono" }, s.materials.map((m) => materialName(m.key)).join(", "))));
  }

  /**
   * The Continue / Fork panel of a run, kept across Run tab re-renders of the same run so a
   * live epoch commit never wipes what the user is typing.
   */
  runActionsFor(runId, epoch, job) {
    if (!this.runActions || this.runActions.runId !== runId) {
      this.runActions = {
        runId,
        node: runActionsPanel(this.api, { runId, epoch, durationMyr: job ? job.duration_myr : null }, {
          onLaunched: (j) => this.launched(j),
          onError: (e) => this.error(e, "run action"),
        }),
      };
    }
    return this.runActions.node;
  }

  markFailures(cells) {
    this.failureCells = cells;
    this.updateMarkers();
    if (cells.length && this.summary && cells[0] < this.summary.cell_count) {
      this.viewport.lookAt(Viewport.cellDir(this.summary.face_res, cells[0]));
    }
  }
}

/** Layer of a stored field no catalog layer reads (key "field:<name>"). */
function fieldLayer(f) {
  const head = f.name.split(".")[0];
  const pretty = f.name.slice(head.length + 1).replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
  return {
    id: f.id, key: `field:${f.name}`, title: FIELD_TITLES[f.name] || pretty || f.name,
    group: FIELD_GROUPS[head] || head, si_unit: f.si_unit, diff: f.diff, dependencies: [f.name],
  };
}

/** Whether a snapshot summary stores a dense plane of `name`. */
function hasPlane(summary, name) {
  return !!summary && summary.fields.some((x) => x.name === name && x.present);
}

/** Stored field backing a layer in a snapshot summary, or null. */
function backingIn(summary, layer) {
  if (!summary) return null;
  for (const dep of [...(PREFERRED_SOURCES[layer.key] || []), ...layer.dependencies]) {
    const f = summary.fields.find((x) => x.name === dep && x.present);
    if (f) return f;
  }
  return null;
}

const wb = new Workbench();
wb.start().catch((e) => wb.error(e, "startup"));
