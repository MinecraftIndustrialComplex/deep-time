// SPDX-License-Identifier: MPL-2.0
// "+ New Run" dialog: quick-start presets and full parameter controls for launching an isolated
// `deeptime-cli v3 run` child through POST /api/v3/jobs.
//
// The client-side checks mirror the server's (the server stays the authority and re-validates
// every field); they exist so a typo is explained before anything is sent.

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

/** Measured local release seconds per epoch by face resolution (informational estimate only). */
const SEC_PER_EPOCH = { 8: 0.5, 16: 2.4, 32: 10.5, 64: 55 };

const RES_LABEL = {
  8: "N = 8   (384 cells, ~0.5s/epoch, live)",
  16: "N = 16  (1,536 cells, ~2.4s/epoch, interactive)",
  32: "N = 32  (6,144 cells, ~10.5s/epoch, detailed)",
  64: "N = 64  (24,576 cells, ~55s/epoch, batch)",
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

/** Run id slug, e.g. "earth-50myr-n8-s1234-20261130-142501" (valid for validate_run_id). */
export function slugRunId(req, now = new Date()) {
  const p = PRESETS.find((x) => x.key === req.preset);
  const short = p ? p.short : "run";
  const myr = String(req.duration_myr).replace(/[^0-9]/g, "_");
  const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-` +
    `${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  return `${short}-${myr}myr-n${req.face_res}-s${req.seed}-${stamp}`;
}

/** Epoch count of a request: duration / dt deep-time epochs plus the finisher steps. */
export function expectedEpochs(req) {
  const ratio = req.duration_myr / req.dt_myr;
  return Math.round(ratio) + req.finisher_steps;
}

/** Client-side mirror of the server validation; returns an error message or null. */
export function validateLaunch(req) {
  if (!/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/.test(req.run_id)) {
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

/** One-line description of a job's progress. */
export function jobPhrase(job, nowMs = Date.now()) {
  const of = `${job.committed_epochs} / ${job.expected_epochs}`;
  switch (job.status) {
    case "running": {
      const elap = formatElapsed(job.started_unix_s, nowMs);
      if (job.committed_epochs === 0) return `Initializing ${job.run_id}: epoch ${of} (${elap})`;
      return `Running ${job.run_id}: epoch ${of} (${elap})`;
    }
    case "completed": return `Completed ${job.run_id}: ${job.committed_epochs} epochs`;
    case "cancelled": return `Cancelled ${job.run_id} at epoch ${of}`;
    case "failed": return `Failed ${job.run_id} (exit ${job.exit_code}) at epoch ${of}`;
    case "signaled": return `Killed ${job.run_id} (signal ${job.signal}) at epoch ${of}`;
    default: return `${job.status} ${job.run_id}`;
  }
}

export class NewRunDialog {
  /** root: the (hidden) modal backdrop element; handlers.onLaunched(job). */
  constructor(root, api, handlers) {
    this.root = root;
    this.api = api;
    this.h = handlers;
    this.runIdTouched = false;
    this.busy = false;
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
    this.err = el("div", { class: "nr-err mono", hidden: true });
    this.start = el("button", { type: "submit", class: "primary" }, "Start Run");
    const row = (label, ...ctl) => el("label", { class: "nr-row" }, el("span", {}, label), el("div", { class: "nr-ctl" }, ...ctl));
    const quick = el("div", { class: "nr-quick" }, QUICK_STARTS.map((q) =>
      el("button", { type: "button", class: "nr-q", onclick: () => this.applyQuick(q), title: `${q.preset}, N=${q.face_res}, ${q.duration_myr} Myr at dt ${QUICK_DT_MYR} Myr` },
        el("b", {}, q.label), el("span", { class: "dim" }, q.hint))));
    const form = el("form", { class: "modal", novalidate: true },
      el("div", { class: "nr-head" },
        el("h3", {}, "New Simulation Run"),
        el("button", { type: "button", class: "icon", title: "close (Esc)", onclick: () => this.close() }, "x")),
      el("p", { class: "dim nr-note" },
        "Runs in an isolated deeptime-cli child process and writes a new run store under runs_root. " +
        "Studio only reads the store, so you can watch each epoch appear."),
      el("h4", {}, "Quick start"),
      quick,
      el("h4", {}, "Parameters"),
      el("div", { class: "nr-grid" },
        row("Preset", this.f.preset),
        row("Run ID", this.f.runId, this.f.regen),
        row("Seed", this.f.seed, this.f.dice),
        row("Resolution", this.f.faceRes),
        row("Duration (Myr)", this.f.duration),
        row("Step dt (Myr)", this.f.dt),
        row("Finisher steps", this.f.finisher),
        row("Threads", this.f.threads)),
      this.plan,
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
      this.refresh();
    });
    form.addEventListener("change", () => this.refresh());
    this.f.regen.addEventListener("click", () => { this.runIdTouched = false; this.refresh(); });
    this.f.dice.addEventListener("click", () => { this.f.seed.value = String(randomSeed()); this.refresh(); });
    setChildren(this.root, form);
    this.form = form;
    this.applyQuick(QUICK_STARTS[0], { focus: false });
  }

  request() {
    const num = (x) => (x.value.trim() === "" ? NaN : Number(x.value));
    return {
      run_id: this.f.runId.value.trim(),
      preset: this.f.preset.value,
      seed: num(this.f.seed),
      face_res: Number(this.f.faceRes.value),
      duration_myr: num(this.f.duration),
      dt_myr: num(this.f.dt),
      finisher_steps: num(this.f.finisher),
      threads: Number(this.f.threads.value),
    };
  }

  applyQuick(q, { focus = true } = {}) {
    this.f.preset.value = q.preset;
    this.f.faceRes.value = String(q.face_res);
    this.f.duration.value = String(q.duration_myr);
    this.f.dt.value = String(QUICK_DT_MYR);
    this.f.finisher.value = String(QUICK_FINISHER_STEPS);
    this.f.seed.value = String(randomSeed());
    this.runIdTouched = false;
    this.refresh();
    if (focus) this.start.focus();
  }

  refresh() {
    const req = this.request();
    if (!this.runIdTouched) {
      this.f.runId.value = slugRunId({ ...req, seed: Number.isFinite(req.seed) ? req.seed : 0 });
      req.run_id = this.f.runId.value;
    }
    const problem = validateLaunch(req);
    this.showError(problem);
    this.start.disabled = Boolean(problem) || this.busy;
    if (problem) {
      this.plan.textContent = "";
      return;
    }
    const deep = Math.round(req.duration_myr / req.dt_myr);
    const estSec = estimateRunSeconds(req);
    const firstSec = Math.round((SEC_PER_EPOCH[req.face_res] || 1) * 2);
    const slowTip = estSec >= 120
      ? `\nNote: long run (~${formatDuration(estSec)} est., first epoch ~${formatDuration(firstSec)}). Use N=8 or N=16 to watch live growth quickly.`
      : "";
    this.plan.textContent = `${deep} deep-time epochs x ${req.dt_myr} Myr + ${req.finisher_steps} finisher steps = ` +
      `${expectedEpochs(req)} epochs on ${6 * req.face_res * req.face_res} cells, ${req.threads} thread${req.threads > 1 ? "s" : ""} ` +
      `(~${formatDuration(estSec)} est.)${slowTip}`;
  }

  showError(msg) {
    this.err.hidden = !msg;
    this.err.textContent = msg || "";
  }

  open() {
    this.root.hidden = false;
    if (!this.runIdTouched) this.refresh();
    this.start.focus();
  }

  close() {
    this.root.hidden = true;
  }

  async submit() {
    const req = this.request();
    const problem = validateLaunch(req);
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
      this.start.disabled = Boolean(validateLaunch(this.request()));
    }
  }
}
