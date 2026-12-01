// SPDX-License-Identifier: MPL-2.0
// "+ New Run" dialog: quick-start presets, every PlanetSpec / body / recipe parameter in
// collapsible categorized sections (from GET /api/v3/editor), a live cost / RAM / cell-spacing
// estimate (POST /api/v3/estimate) and a DT2 share code box (POST /api/v3/share-code/*), for
// launching an isolated `deeptime-cli v3 run` child through POST /api/v3/jobs. Also the Continue
// and Fork actions of the Run tab (POST /api/v3/jobs/resume and /api/v3/jobs/fork).
//
// The client-side checks mirror the server's (the server stays the authority and re-validates
// every field); they exist so a typo is explained before anything is sent. Only parameters the
// user changed are sent as overrides, converted from their display unit to SI.

import { el, setChildren } from "./dom.js";

export const PRESETS = [
  { key: "earthlike", label: "Earthlike", short: "earth" },
  { key: "marslike", label: "Marslike", short: "mars" },
  { key: "venuslike", label: "Venuslike", short: "venus" },
  { key: "europa_ice", label: "Europa Ice", short: "europa" },
  { key: "aether_fantasy", label: "Aether Fantasy", short: "aether" },
];
export const FACE_RES = [8, 16, 32, 64];
export const MAX_FINISHER_STEPS = 130;
export const MAX_THREADS = 8;

/**
 * Measured release seconds per epoch by face resolution (informational estimate only; the same
 * points as the server estimator, deeptime-studio spec.rs EPOCH_SECONDS_POINTS).
 */
const SEC_PER_EPOCH = { 8: 0.5, 16: 2.4, 32: 10.5, 64: 68 };

const RES_LABEL = {
  8: "N = 8   (384 cells, ~0.5s/epoch, live)",
  16: "N = 16  (1,536 cells, ~2.4s/epoch, interactive)",
  32: "N = 32  (6,144 cells, ~10.5s/epoch, detailed)",
  64: "N = 64  (24,576 cells, ~68s/epoch, batch)",
};

/** Rough wall-time estimate in seconds (init + epochs) for user orientation; never a cap. */
export function estimateRunSeconds(req) {
  const per = SEC_PER_EPOCH[req.face_res] || 1;
  const epochs = expectedEpochs(req);
  return Math.round(per * (epochs + 1));
}

/** Formats a duration in seconds compactly, e.g. "8s", "2m 15s", "3h 10m". */
export function formatDuration(seconds) {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const remS = s % 60;
  if (m < 60) return remS ? `${m}m ${remS}s` : `${m}m`;
  const h = Math.floor(m / 60);
  const remM = m % 60;
  return remM ? `${h}h ${remM}m` : `${h}h`;
}

/** Formats a byte count, e.g. "712 KB", "18.0 MB", "1.20 GB" (decimal units). */
export function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes < 0) return "?";
  if (bytes < 1e6) return `${Math.round(bytes / 1e3)} KB`;
  if (bytes < 1e9) return `${(bytes / 1e6).toFixed(1)} MB`;
  return `${(bytes / 1e9).toFixed(2)} GB`;
}

/** Live elapsed clock since `startedUnixS` formatted as "0:04" or "1:02:15". */
export function formatElapsed(startedUnixS, nowMs = Date.now()) {
  if (!Number.isFinite(startedUnixS) || startedUnixS <= 0) return "0:00";
  const sec = Math.max(0, Math.floor(nowMs / 1000 - startedUnixS));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

/** One-click quick starts (dt 5 Myr, the CLI's default 3-step recent finisher). */
export const QUICK_STARTS = [
  { label: "Earth 50 Myr", hint: "N=8, fast ~8s", preset: "earthlike", face_res: 8, duration_myr: 50 },
  { label: "Earth 100 Myr", hint: "N=16, ~1m", preset: "earthlike", face_res: 16, duration_myr: 100 },
  { label: "Earth 250 Myr", hint: "N=8, ~30s deep history", preset: "earthlike", face_res: 8, duration_myr: 250 },
  { label: "Mars 50 Myr", hint: "N=8, fast ~5s", preset: "marslike", face_res: 8, duration_myr: 50 },
  { label: "Venus 50 Myr", hint: "N=8, fast ~5s", preset: "venuslike", face_res: 8, duration_myr: 50 },
  { label: "Europa Ice 50 Myr", hint: "N=8, fast ~5s", preset: "europa_ice", face_res: 8, duration_myr: 50 },
  { label: "Aether Fantasy 50 Myr", hint: "N=8, fast ~8s", preset: "aether_fantasy", face_res: 8, duration_myr: 50 },
];
const QUICK_DT_MYR = 5;
const QUICK_FINISHER_STEPS = 3;

/** Random 31-bit seed (JSON-safe in every browser). */
export function randomSeed() {
  const a = new Uint32Array(1);
  crypto.getRandomValues(a);
  return a[0] >>> 1;
}

const pad = (n, w = 2) => String(n).padStart(w, "0");
const stampOf = (now) => `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-` +
  `${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;

/** Run id slug, e.g. "earth-50myr-n8-s1234-20261130-142501" (valid for validate_run_id). */
export function slugRunId(req, now = new Date()) {
  const p = PRESETS.find((x) => x.key === req.preset);
  const short = p ? p.short : "run";
  const myr = String(req.duration_myr).replace(/[^0-9]/g, "_");
  return `${short}-${myr}myr-n${req.face_res}-s${req.seed}-${stampOf(now)}`;
}

/** Run id of a branch of `runId`, e.g. "earth-50myr-...-cont-20261201-101500" (max 128 chars). */
export function branchRunId(runId, tag, now = new Date()) {
  const suffix = `-${tag}-${stampOf(now)}`;
  return `${runId.slice(0, 128 - suffix.length)}${suffix}`;
}

/** Epoch count of a request: duration / dt deep-time epochs plus the finisher steps. */
export function expectedEpochs(req) {
  const ratio = req.duration_myr / req.dt_myr;
  return Math.round(ratio) + req.finisher_steps;
}

const RUN_ID_RE = /^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/;

/** Client-side mirror of the server validation; returns an error message or null. */
export function validateLaunch(req) {
  if (!RUN_ID_RE.test(req.run_id)) {
    return "Run ID: 1 to 128 of A-Z a-z 0-9 _ - . and not starting with '.'";
  }
  if (!PRESETS.some((p) => p.key === req.preset)) return `Unknown preset '${req.preset}'`;
  if (!Number.isSafeInteger(req.seed) || req.seed < 0) return "Seed must be a non-negative integer";
  if (!FACE_RES.includes(req.face_res)) return `Resolution N must be one of ${FACE_RES.join(", ")}`;
  if (!(Number.isFinite(req.duration_myr) && req.duration_myr > 0)) return "Duration must be > 0 Myr";
  if (!(Number.isFinite(req.dt_myr) && req.dt_myr > 0)) return "Step dt must be > 0 Myr";
  const ratio = req.duration_myr / req.dt_myr;
  if (!(Math.round(ratio) >= 1 && Math.abs(ratio - Math.round(ratio)) <= 1e-9)) {
    return `Duration / dt = ${req.duration_myr} / ${req.dt_myr} must be a whole number of epochs`;
  }
  if (!Number.isInteger(req.finisher_steps) || req.finisher_steps < 0 || req.finisher_steps > MAX_FINISHER_STEPS) {
    return `Finisher steps must be 0..${MAX_FINISHER_STEPS}`;
  }
  if (!Number.isInteger(req.threads) || req.threads < 1 || req.threads > MAX_THREADS) {
    return `Threads must be 1..${MAX_THREADS}`;
  }
  return null;
}

// -----------------------------------------------------------------------------------------------
// Parameter catalog helpers (pure; the editor catalog comes from GET /api/v3/editor)
// -----------------------------------------------------------------------------------------------

/**
 * SI value of a display-unit number for a ParamDto, rounded to 12 significant digits so a typed
 * "24" h becomes exactly 86400 s instead of 86399.99999999999.
 */
export function fromDisplay(param, display) {
  if (param.kind === "bool") return Boolean(display);
  const si = Number((display / param.display_scale).toPrecision(12));
  return param.kind === "u64" ? Math.round(si) : si;
}

/** Display-unit number of an SI value, rounded to 9 significant digits for the input box. */
export function toDisplay(param, si) {
  if (param.kind === "bool") return Boolean(si);
  return Number((si * param.display_scale).toPrecision(9));
}

/** Validates one SI value against the ParamDto's domain; returns a message or null. */
export function checkParam(param, si) {
  if (param.kind === "bool") return typeof si === "boolean" ? null : `${param.label}: true or false`;
  if (!Number.isFinite(si)) return `${param.label} must be a finite number`;
  if (param.kind === "u64" && (!Number.isSafeInteger(si) || si < 0)) return `${param.label} must be a whole number`;
  const lowBad = param.min !== null && (param.min_inclusive ? si < param.min : si <= param.min);
  const highBad = param.max !== null && (param.max_inclusive ? si > param.max : si >= param.max);
  if (lowBad || highBad) {
    const lo = param.min === null ? "(-inf" : `${param.min_inclusive ? "[" : "("}${toDisplay(param, param.min)}`;
    const hi = param.max === null ? "inf)" : `${toDisplay(param, param.max)}${param.max_inclusive ? "]" : ")"}`;
    return `${param.label} must lie in ${lo}, ${hi} ${param.display_unit}`;
  }
  return null;
}

/**
 * SpecOverrides object from raw editor entries { key: displayValue } (empty strings skipped).
 * Returns { overrides, error }: overrides is null when nothing was changed.
 */
export function overridesFrom(catalog, entries) {
  const out = {};
  for (const p of catalog.params) {
    if (!(p.key in entries)) continue;
    const raw = entries[p.key];
    if (raw === "" || raw === null || raw === undefined) continue;
    const si = fromDisplay(p, p.kind === "bool" ? raw : Number(raw));
    const bad = checkParam(p, si);
    if (bad) return { overrides: null, error: bad };
    out[p.key] = si;
  }
  return { overrides: Object.keys(out).length ? out : null, error: null };
}

/** Editor entries { key: displayValue } of a SpecOverrides object (inverse of overridesFrom). */
export function entriesFrom(catalog, overrides) {
  const out = {};
  if (!overrides) return out;
  for (const p of catalog.params) {
    const v = overrides[p.key];
    if (v === null || v === undefined) continue;
    out[p.key] = toDisplay(p, v);
  }
  return out;
}

/** True when the overrides set a spec or body value (carried in the run recipe's spec_overrides). */
export function hasPhysicalOverrides(catalog, overrides) {
  if (!overrides) return false;
  return catalog.params.some((p) => p.tier !== "recipe" && overrides[p.key] !== undefined && overrides[p.key] !== null);
}

// -----------------------------------------------------------------------------------------------
// Job progress phrasing
// -----------------------------------------------------------------------------------------------

const STAGE_LABEL = {
  init: "initializing",
  deep_time: "deep time",
  recent_finisher: "recent finisher",
  live_handoff: "live handoff",
  completed: "completed",
  stopped: "stopped",
  failed: "failed",
};

/** { pct, stage, detail } of a job: progress.json when the child has written it, else epochs. */
export function jobProgress(job) {
  const byEpoch = Math.min(100, Math.round((100 * job.committed_epochs) / Math.max(1, job.expected_epochs)));
  const pct = job.permille === null || job.permille === undefined ? byEpoch : Math.min(100, Math.round(job.permille / 10));
  const parts = [];
  if (job.stage) parts.push(STAGE_LABEL[job.stage] || job.stage);
  if (job.status === "running" && Number.isFinite(job.eta_s)) parts.push(`ETA ${formatDuration(job.eta_s)}`);
  if (Number.isFinite(job.peak_rss_bytes)) parts.push(`peak RAM ${formatBytes(job.peak_rss_bytes)}`);
  return { pct, stage: job.stage || null, detail: parts.join(", ") };
}

const KIND_VERB = { launch: "", resume: "resume ", continue: "continue ", fork: "fork " };

/** One-line description of a job's progress. */
export function jobPhrase(job, nowMs = Date.now()) {
  const of = `${job.committed_epochs} / ${job.expected_epochs}`;
  const kind = KIND_VERB[job.kind] || "";
  const extra = jobProgress(job).detail;
  const tail = extra ? `, ${extra}` : "";
  switch (job.status) {
    case "running": {
      const elap = formatElapsed(job.started_unix_s, nowMs);
      if (job.committed_epochs === 0) return `Initializing ${kind}${job.run_id}: epoch ${of} (${elap}${tail})`;
      return `Running ${kind}${job.run_id}: epoch ${of} (${elap}${tail})`;
    }
    case "completed": return `Completed ${kind}${job.run_id}: ${job.committed_epochs} epochs`;
    case "cancelled": return `Cancelled ${kind}${job.run_id} at epoch ${of}`;
    case "failed": return `Failed ${kind}${job.run_id} (exit ${job.exit_code}) at epoch ${of}`;
    case "signaled": return `Killed ${kind}${job.run_id} (signal ${job.signal}) at epoch ${of}`;
    default: return `${job.status} ${job.run_id}`;
  }
}

/** One-line estimate readout of an EstimateResponse. */
export function estimatePhrase(e) {
  return `N=${e.face_res}: ${e.cells.toLocaleString("en-US")} cells, ~${e.cell_spacing_km.toFixed(0)} km cell spacing ` +
    `(${e.face_center_spacing_km.toFixed(0)} km at face centres), ~${formatBytes(e.peak_rss_bytes)} peak RAM, ` +
    `~${e.sec_per_epoch.toFixed(1)} s/epoch, ~${formatDuration(e.total_seconds)} for ${e.expected_epochs} epochs`;
}

// -----------------------------------------------------------------------------------------------
// The dialog
// -----------------------------------------------------------------------------------------------

export class NewRunDialog {
  /** root: the (hidden) modal backdrop element; handlers.onLaunched(job). */
  constructor(root, api, handlers) {
    this.root = root;
    this.api = api;
    this.h = handlers;
    this.runIdTouched = false;
    this.busy = false;
    this.catalog = null;
    this.paramInputs = new Map();
    this.estimateTimer = null;
    this.estimateSeq = 0;
    this.build();
    root.addEventListener("mousedown", (ev) => { if (ev.target === root) this.close(); });
    window.addEventListener("keydown", (ev) => {
      if (!this.root.hidden && ev.key === "Escape") this.close();
    });
  }

  build() {
    const threadsDefault = Math.min(4, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
    const input = (attrs) => el("input", { autocomplete: "off", spellcheck: "false", ...attrs });
    this.f = {
      preset: el("select", {}, PRESETS.map((p) => el("option", { value: p.key }, p.label))),
      runId: input({ type: "text", maxlength: 128, class: "mono" }),
      regen: el("button", { type: "button", class: "icon", title: "new run id from the parameters" }, "auto"),
      seed: input({ type: "number", min: 0, step: 1, class: "mono" }),
      dice: el("button", { type: "button", class: "icon", title: "random seed" }, "dice"),
      faceRes: el("select", {}, FACE_RES.map((n) => el("option", { value: n }, RES_LABEL[n] || `N = ${n}  (${6 * n * n} cells)`))),
      duration: input({ type: "number", min: 0, step: "any", class: "mono" }),
      dt: input({ type: "number", min: 0, step: "any", class: "mono" }),
      finisher: input({ type: "number", min: 0, max: MAX_FINISHER_STEPS, step: 1, class: "mono" }),
      threads: el("select", {}, Array.from({ length: MAX_THREADS }, (_, i) =>
        el("option", { value: i + 1 }, String(i + 1)))),
    };
    this.f.threads.value = String(threadsDefault);
    this.plan = el("div", { class: "nr-plan mono" });
    this.estimateLine = el("div", { class: "nr-estimate mono", title: "POST /api/v3/estimate" });
    this.err = el("div", { class: "nr-err mono", hidden: true });
    this.start = el("button", { type: "submit", class: "primary" }, "Start Run");
    this.shareBox = input({ type: "text", class: "mono nr-share-code", placeholder: "DT2.  paste a share code and press Load" });
    this.shareCopy = el("button", { type: "button", title: "encode the current settings and copy the code" }, "Copy code");
    this.shareLoad = el("button", { type: "button", title: "decode the pasted code into the form" }, "Load from code");
    this.shareNote = el("span", { class: "dim mono nr-share-note" });
    this.sections = el("div", { class: "nr-sections" });
    this.simSection = el("div", { class: "nr-grid" });
    const row = (label, ...ctl) => el("label", { class: "nr-row" }, el("span", {}, label), el("div", { class: "nr-ctl" }, ...ctl));
    this.row = row;
    const quick = el("div", { class: "nr-quick" }, QUICK_STARTS.map((q) =>
      el("button", { type: "button", class: "nr-q", onclick: () => this.applyQuick(q), title: `${q.preset}, N=${q.face_res}, ${q.duration_myr} Myr at dt ${QUICK_DT_MYR} Myr` },
        el("b", {}, q.label), el("span", { class: "dim" }, q.hint))));
    setChildren(this.simSection,
      row("Resolution", this.f.faceRes),
      row("Duration (Myr)", this.f.duration),
      row("Step dt (Myr)", this.f.dt),
      row("Finisher steps", this.f.finisher),
      row("Threads", this.f.threads));
    const form = el("form", { class: "modal nr-modal", novalidate: true },
      el("div", { class: "nr-head" },
        el("h3", {}, "New Simulation Run"),
        el("button", { type: "button", class: "icon", title: "close (Esc)", onclick: () => this.close() }, "x")),
      el("p", { class: "dim nr-note" },
        "Runs in an isolated deeptime-cli child process and writes a new run store under runs_root. " +
        "Studio only reads the store, so you can watch each epoch appear."),
      el("h4", {}, "Quick start"),
      quick,
      el("h4", {}, "Planet"),
      el("div", { class: "nr-grid" },
        row("Preset", this.f.preset),
        row("Run ID", this.f.runId, this.f.regen),
        row("Seed", this.f.seed, this.f.dice)),
      this.sections,
      el("h4", {}, "Share code"),
      el("div", { class: "nr-share" }, this.shareBox, this.shareCopy, this.shareLoad),
      this.shareNote,
      this.plan,
      this.estimateLine,
      this.err,
      el("div", { class: "btn-row nr-actions" },
        el("button", { type: "button", onclick: () => this.close() }, "Cancel"),
        this.start));
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      this.submit();
    });
    form.addEventListener("input", (ev) => {
      if (ev.target === this.f.runId) this.runIdTouched = true;
      if (ev.target === this.shareBox) return;
      this.refresh();
    });
    form.addEventListener("change", (ev) => {
      if (ev.target === this.shareBox) return;
      if (ev.target === this.f.preset) this.renderPlaceholders();
      this.refresh();
    });
    this.f.regen.addEventListener("click", () => { this.runIdTouched = false; this.refresh(); });
    this.f.dice.addEventListener("click", () => { this.f.seed.value = String(randomSeed()); this.refresh(); });
    this.shareCopy.addEventListener("click", () => this.copyShareCode());
    this.shareLoad.addEventListener("click", () => this.loadShareCode());
    setChildren(this.root, form);
    this.form = form;
    this.renderSections();
    this.applyQuick(QUICK_STARTS[0], { focus: false });
  }

  /** Loads the parameter catalog (once) and renders the categorized sections. */
  async loadCatalog() {
    if (this.catalog || !this.api.has("/api/v3/editor")) return;
    this.catalog = await this.api.editor();
    this.renderSections();
    this.renderPlaceholders();
    this.refresh();
  }

  renderSections() {
    const cats = this.catalog ? this.catalog.categories : [{ key: "simulation", label: "Simulation Grid & Duration" }];
    this.paramInputs = new Map();
    const blocks = cats.map((c) => {
      const params = this.catalog ? this.catalog.params.filter((p) => p.category === c.key) : [];
      const rows = params.map((p) => {
        const ctl = p.kind === "bool"
          ? el("select", { class: "mono", dataset: { param: p.key } },
            el("option", { value: "" }, "preset"), el("option", { value: "true" }, "on"), el("option", { value: "false" }, "off"))
          : el("input", { type: "number", step: "any", class: "mono", autocomplete: "off", dataset: { param: p.key } });
        this.paramInputs.set(p.key, ctl);
        const unit = el("span", { class: "dim nr-unit" }, p.display_unit === "1" ? "" : p.display_unit);
        const tier = p.tier === "recipe" ? "" : " (fixed at start: the run recipe carries it, so resume and fork keep it)";
        return el("label", { class: "nr-row", title: `${p.doc}${tier}\nkey: ${p.key} (${p.unit})` },
          el("span", {}, p.label), el("div", { class: "nr-ctl" }, ctl, unit));
      });
      const body = el("div", { class: "nr-grid" }, rows);
      const open = c.key === "simulation";
      return el("details", { class: "nr-section", open, dataset: { category: c.key } },
        el("summary", {}, c.label, el("span", { class: "dim nr-count" }, ` ${rows.length + (c.key === "simulation" ? 5 : 0)} parameters`)),
        c.key === "simulation" ? this.simSection : null,
        body);
    });
    setChildren(this.sections, blocks);
  }

  /** Shows the selected preset's defaults as placeholders. */
  renderPlaceholders() {
    if (!this.catalog) return;
    const d = this.catalog.presets.find((x) => x.preset === this.f.preset.value);
    for (const p of this.catalog.params) {
      const ctl = this.paramInputs.get(p.key);
      if (!ctl) continue;
      if (p.key === "co2_ppm") {
        ctl.placeholder = d && d.carbon_cycle ? `${toDisplay(p, d.reference_co2_ppm)} (no reset)` : "no carbon cycle";
        ctl.disabled = !(d && d.carbon_cycle);
        continue;
      }
      const v = d ? d.values[p.key] : undefined;
      if (p.kind === "bool") {
        ctl.firstChild.textContent = v === undefined ? "preset" : `preset (${v ? "on" : "off"})`;
      } else {
        ctl.placeholder = v === undefined ? "" : String(toDisplay(p, v));
      }
    }
  }

  /** Raw editor entries { key: displayValue }. */
  entries() {
    const out = {};
    for (const [key, ctl] of this.paramInputs) {
      const v = ctl.value.trim();
      // A disabled control (co2_ppm on a preset without a carbon cycle) sends nothing.
      if (v === "" || ctl.disabled) continue;
      out[key] = ctl.tagName === "SELECT" ? v === "true" : v;
    }
    return out;
  }

  /** Writes editor entries back into the inputs (empty for every other key). */
  setEntries(entries) {
    for (const [key, ctl] of this.paramInputs) {
      const v = entries[key];
      if (ctl.tagName === "SELECT") ctl.value = v === undefined ? "" : String(Boolean(v));
      else ctl.value = v === undefined ? "" : String(v);
    }
  }

  overrides() {
    if (!this.catalog) return { overrides: null, error: null };
    return overridesFrom(this.catalog, this.entries());
  }

  request() {
    const num = (x) => (x.value.trim() === "" ? NaN : Number(x.value));
    const { overrides } = this.overrides();
    return {
      run_id: this.f.runId.value.trim(),
      preset: this.f.preset.value,
      seed: num(this.f.seed),
      face_res: Number(this.f.faceRes.value),
      duration_myr: num(this.f.duration),
      dt_myr: num(this.f.dt),
      finisher_steps: num(this.f.finisher),
      threads: Number(this.f.threads.value),
      spec_overrides: overrides,
    };
  }

  applyQuick(q, { focus = true } = {}) {
    this.f.preset.value = q.preset;
    this.f.faceRes.value = String(q.face_res);
    this.f.duration.value = String(q.duration_myr);
    this.f.dt.value = String(QUICK_DT_MYR);
    this.f.finisher.value = String(QUICK_FINISHER_STEPS);
    this.f.seed.value = String(randomSeed());
    this.setEntries({});
    this.runIdTouched = false;
    this.renderPlaceholders();
    this.refresh();
    if (focus) this.start.focus();
  }

  problem(req) {
    return validateLaunch(req) || this.overrides().error;
  }

  refresh() {
    const req = this.request();
    if (!this.runIdTouched) {
      this.f.runId.value = slugRunId({ ...req, seed: Number.isFinite(req.seed) ? req.seed : 0 });
      req.run_id = this.f.runId.value;
    }
    const problem = this.problem(req);
    this.showError(problem);
    this.start.disabled = Boolean(problem) || this.busy;
    if (problem) {
      this.plan.textContent = "";
      this.estimateLine.textContent = "";
      return;
    }
    const deep = Math.round(req.duration_myr / req.dt_myr);
    const estSec = estimateRunSeconds(req);
    const firstSec = Math.round((SEC_PER_EPOCH[req.face_res] || 1) * 2);
    const slowTip = estSec >= 120
      ? `\nNote: long run (~${formatDuration(estSec)} est., first epoch ~${formatDuration(firstSec)}). Use N=8 or N=16 to watch live growth quickly.`
      : "";
    const n = req.spec_overrides ? Object.keys(req.spec_overrides).length : 0;
    const physical = this.catalog && hasPhysicalOverrides(this.catalog, req.spec_overrides);
    const ov = n ? `\n${n} parameter override${n > 1 ? "s" : ""}` : "";
    this.plan.textContent = `${deep} deep-time epochs x ${req.dt_myr} Myr + ${req.finisher_steps} finisher steps = ` +
      `${expectedEpochs(req)} epochs on ${6 * req.face_res * req.face_res} cells, ${req.threads} thread${req.threads > 1 ? "s" : ""} ` +
      `(~${formatDuration(estSec)} est.)${slowTip}${ov}`;
    this.scheduleEstimate(req);
  }

  /** Debounced server estimate (the local plan above stays as the offline fallback). */
  scheduleEstimate(req) {
    if (!this.api.has("/api/v3/estimate", "POST")) return;
    clearTimeout(this.estimateTimer);
    this.estimateTimer = setTimeout(async () => {
      const seq = ++this.estimateSeq;
      try {
        const e = await this.api.estimate({
          preset: req.preset, face_res: req.face_res, duration_myr: req.duration_myr, dt_myr: req.dt_myr,
          finisher_steps: req.finisher_steps, threads: req.threads, spec_overrides: req.spec_overrides,
        });
        if (seq === this.estimateSeq) {
          this.estimateLine.textContent = estimatePhrase(e);
          this.estimateLine.title = e.calibration;
        }
      } catch (err) {
        if (seq === this.estimateSeq) this.estimateLine.textContent = `estimate unavailable: ${err.message}`;
      }
    }, 250);
  }

  shareSpec() {
    const r = this.request();
    return {
      preset: r.preset, seed: r.seed, face_res: r.face_res, duration_myr: r.duration_myr,
      dt_myr: r.dt_myr, finisher_steps: r.finisher_steps, spec_overrides: r.spec_overrides,
    };
  }

  async copyShareCode() {
    const req = this.request();
    const problem = this.problem(req);
    if (problem) { this.showError(problem); return; }
    try {
      const resp = await this.api.shareEncode(this.shareSpec());
      this.shareBox.value = resp.code;
      this.shareNote.textContent = resp.dropped_defaults.length
        ? `dropped ${resp.dropped_defaults.length} override(s) equal to the preset default: ${resp.dropped_defaults.join(", ")}`
        : "";
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(resp.code).then(
          () => { this.shareNote.textContent = `copied. ${this.shareNote.textContent}`.trim(); },
          () => {});
      }
    } catch (e) {
      this.showError(`[${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`);
    }
  }

  async loadShareCode() {
    const code = this.shareBox.value.trim();
    if (!code) return;
    try {
      await this.loadCatalog();
      const resp = await this.api.shareDecode(code);
      const s = resp.spec;
      this.f.preset.value = s.preset;
      this.f.seed.value = String(s.seed);
      this.f.faceRes.value = String(s.face_res);
      this.f.duration.value = String(s.duration_myr);
      this.f.dt.value = String(s.dt_myr);
      this.f.finisher.value = String(s.finisher_steps);
      this.setEntries(this.catalog ? entriesFrom(this.catalog, s.spec_overrides) : {});
      this.runIdTouched = false;
      this.renderPlaceholders();
      this.shareNote.textContent = "loaded";
      this.refresh();
    } catch (e) {
      this.showError(`[${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`);
    }
  }

  showError(msg) {
    this.err.hidden = !msg;
    this.err.textContent = msg || "";
  }

  open() {
    this.root.hidden = false;
    if (!this.runIdTouched) this.refresh();
    this.loadCatalog().catch((e) => this.showError(`parameter catalog unavailable: ${e.message}`));
    this.start.focus();
  }

  close() {
    this.root.hidden = true;
  }

  async submit() {
    const req = this.request();
    const problem = this.problem(req);
    if (problem) {
      this.showError(problem);
      return;
    }
    this.busy = true;
    this.start.disabled = true;
    this.start.textContent = "Starting...";
    try {
      const job = await this.api.launchJob(req);
      this.close();
      this.runIdTouched = false;
      this.f.seed.value = String(randomSeed());
      this.refresh();
      this.h.onLaunched(job);
    } catch (e) {
      this.showError(`[${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`);
    } finally {
      this.busy = false;
      this.start.textContent = "Start Run";
      this.start.disabled = Boolean(this.problem(this.request()));
    }
  }
}

// -----------------------------------------------------------------------------------------------
// Run tab actions: Continue (+Myr) and Fork from epoch
// -----------------------------------------------------------------------------------------------

/** Client checks of a continue request; returns a message or null. */
export function validateContinue(req) {
  if (!RUN_ID_RE.test(req.run_id)) return "Source run id is invalid";
  if (!RUN_ID_RE.test(req.new_run_id)) return "New run ID: 1 to 128 of A-Z a-z 0-9 _ - . and not starting with '.'";
  if (req.new_run_id === req.run_id) return "New run ID must differ from the source run";
  if (!(Number.isFinite(req.extend_myr) && req.extend_myr > 0)) return "Extend by must be > 0 Myr";
  if (!Number.isInteger(req.threads) || req.threads < 1 || req.threads > MAX_THREADS) return `Threads must be 1..${MAX_THREADS}`;
  return null;
}

/** Client checks of a fork request; returns a message or null. */
export function validateFork(req) {
  if (!RUN_ID_RE.test(req.run_id)) return "New run ID: 1 to 128 of A-Z a-z 0-9 _ - . and not starting with '.'";
  if (req.run_id === req.source_run_id) return "New run ID must differ from the source run";
  if (!Number.isSafeInteger(req.epoch) || req.epoch < 0) return "Epoch must be a non-negative integer";
  if (req.seed !== undefined && (!Number.isSafeInteger(req.seed) || req.seed < 0)) return "Seed must be a non-negative integer";
  for (const k of ["co2_ppm", "solar_constant_scale", "duration_myr"]) {
    if (req[k] !== undefined && !(Number.isFinite(req[k]) && req[k] > 0)) return `${k} must be > 0`;
  }
  if (!Number.isInteger(req.threads) || req.threads < 1 || req.threads > MAX_THREADS) return `Threads must be 1..${MAX_THREADS}`;
  return null;
}

/**
 * The Run tab's "Continue / Fork" panel for the viewed run. ctx = { runId, epoch, durationMyr };
 * handlers = { onLaunched(job), onError(e) }.
 */
export function runActionsPanel(api, ctx, handlers) {
  const canResume = api.has("/api/v3/jobs/resume", "POST");
  const canFork = api.has("/api/v3/jobs/fork", "POST");
  if (!canResume && !canFork) {
    return el("div", { class: "panel-section dim" }, "Continue and fork need an interactive server (v3 serve without --read-only).");
  }
  const threadsDefault = String(Math.min(4, Math.max(1, (navigator.hardwareConcurrency || 2) - 1)));
  const num = (attrs) => el("input", { type: "number", class: "mono", autocomplete: "off", step: "any", ...attrs });
  const txt = (value) => el("input", { type: "text", class: "mono", autocomplete: "off", spellcheck: "false", maxlength: 128, value });
  const threads = () => el("select", {}, Array.from({ length: MAX_THREADS }, (_, i) => el("option", { value: i + 1 }, String(i + 1))));
  const msg = el("div", { class: "nr-err mono", hidden: true });
  const show = (m) => { msg.hidden = !m; msg.textContent = m || ""; };
  const optNum = (x) => (x.value.trim() === "" ? undefined : Number(x.value));
  const fail = (e) => { show(`[${e.code}${e.status ? ` ${e.status}` : ""}] ${e.message}`); if (handlers.onError) handlers.onError(e); };

  const cExtend = num({ min: 0, value: ctx.durationMyr ? String(ctx.durationMyr) : "50" });
  const cId = txt(branchRunId(ctx.runId, "cont"));
  const cThreads = threads();
  cThreads.value = threadsDefault;
  const cGo = el("button", { type: "button", class: "primary", id: "run-continue-go" }, "Continue (+Myr)");
  const rGo = el("button", { type: "button", title: "resume a stopped, cancelled or failed run in place" }, "Resume in place");
  cGo.addEventListener("click", async () => {
    const req = { run_id: ctx.runId, threads: Number(cThreads.value), extend_myr: Number(cExtend.value), new_run_id: cId.value.trim() };
    const bad = validateContinue(req);
    if (bad) { show(bad); return; }
    show(null);
    cGo.disabled = true;
    try { handlers.onLaunched(await api.resumeJob(req)); } catch (e) { fail(e); } finally { cGo.disabled = false; }
  });
  rGo.addEventListener("click", async () => {
    show(null);
    rGo.disabled = true;
    try { handlers.onLaunched(await api.resumeJob({ run_id: ctx.runId, threads: Number(cThreads.value) })); } catch (e) { fail(e); } finally { rGo.disabled = false; }
  });

  const fEpoch = num({ min: 0, step: 1, value: String(ctx.epoch ?? 0) });
  const fId = txt(branchRunId(ctx.runId, `fork-e${ctx.epoch ?? 0}`));
  const fSeed = num({ min: 0, step: 1, placeholder: "keep" });
  const fCo2 = num({ min: 0, placeholder: "keep (carbon-cycle presets)" });
  const fSolar = num({ min: 0, placeholder: "keep (x)" });
  const fDur = num({ min: 0, placeholder: "keep (Myr)" });
  const fThreads = threads();
  fThreads.value = threadsDefault;
  const fGo = el("button", { type: "button", class: "primary", id: "run-fork-go" }, "Fork from epoch");
  fEpoch.addEventListener("input", () => { fId.value = branchRunId(ctx.runId, `fork-e${fEpoch.value || 0}`); });
  fGo.addEventListener("click", async () => {
    const req = { source_run_id: ctx.runId, run_id: fId.value.trim(), epoch: Number(fEpoch.value), threads: Number(fThreads.value) };
    for (const [k, x] of [["seed", fSeed], ["co2_ppm", fCo2], ["solar_constant_scale", fSolar], ["duration_myr", fDur]]) {
      const v = optNum(x);
      if (v !== undefined) req[k] = v;
    }
    const bad = validateFork(req);
    if (bad) { show(bad); return; }
    show(null);
    fGo.disabled = true;
    try { handlers.onLaunched(await api.forkJob(req)); } catch (e) { fail(e); } finally { fGo.disabled = false; }
  });

  const row = (label, ...ctl) => el("label", { class: "nr-row" }, el("span", {}, label), el("div", { class: "nr-ctl" }, ...ctl));
  return el("div", { class: "panel-section run-actions", id: "run-actions" },
    el("h4", {}, "Continue or fork this run"),
    canResume ? el("details", { class: "nr-section", open: true, id: "run-continue" },
      el("summary", {}, "Continue (+Myr)"),
      el("p", { class: "dim nr-note" }, "Extends deep time from the last deep-time checkpoint into a new lineage branch, then runs the finisher at the new present. Resume in place finishes a stopped run bit-identically."),
      el("div", { class: "nr-grid" }, row("Extend by (Myr)", cExtend), row("New run ID", cId), row("Threads", cThreads)),
      el("div", { class: "btn-row" }, rGo, cGo)) : null,
    canFork ? el("details", { class: "nr-section", open: true, id: "run-fork" },
      el("summary", {}, "Fork from epoch"),
      el("p", { class: "dim nr-note" }, "Branches an independent run from a checkpoint with the overrides a checkpointed recipe carries."),
      el("div", { class: "nr-grid" },
        row("Epoch", fEpoch), row("New run ID", fId), row("Seed", fSeed), row("CO2 reset (ppm)", fCo2),
        row("Solar scale", fSolar), row("Duration (Myr)", fDur), row("Threads", fThreads)),
      el("div", { class: "btn-row" }, fGo)) : null,
    msg);
}
