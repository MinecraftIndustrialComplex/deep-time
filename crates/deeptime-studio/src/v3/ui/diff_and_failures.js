// SPDX-License-Identifier: MPL-2.0
// Equal-Time A/B Diff panel and Failure Bundle explorer.
//
// The diff panel never coerces: it sends exactly the chosen runs, epochs and field to
// GET /api/v3/diff and renders what comes back by its declared semantics (continuous delta,
// wrapped angle delta, or categorical mismatch mask). Any refusal (422 non_comparable, 400
// differing descriptors or face_res, missing plane) is shown verbatim with its error code.

import { badge, dataTable, el, jsonBlock, kvTable, setChildren } from "./dom.js";
import { fmt } from "./colormaps.js";

export class DiffPanel {
  /** handlers: { onShow(source), onError(err) } */
  constructor(root, api, handlers) {
    this.root = root;
    this.api = api;
    this.handlers = handlers;
    this.runs = [];
    this.fields = [];
    this.build();
  }

  build() {
    const sel = (cls) => el("select", { class: cls });
    this.runA = sel("run-a");
    this.epochA = sel("epoch-a");
    this.runB = sel("run-b");
    this.epochB = sel("epoch-b");
    this.field = sel("field");
    this.runA.addEventListener("change", () => this.fillEpochs(this.runA, this.epochA));
    this.runB.addEventListener("change", () => this.fillEpochs(this.runB, this.epochB));
    this.out = el("div", { class: "diff-out" });
    const go = el("button", { class: "primary", onclick: () => this.run() }, "Compute diff");
    const swap = el("button", { onclick: () => this.swap() }, "Swap A/B");
    setChildren(this.root,
      el("div", { class: "panel-section" },
        el("h3", {}, "Equal-Time A/B Diff"),
        el("p", { class: "dim" }, "Per-cell B minus A by the field's declared diff semantics. Studio never resamples, interpolates or coerces; incomparable requests are refused with the server's reason."),
        el("div", { class: "ab-grid" },
          el("span", { class: "tag a" }, "A"), this.runA, this.epochA,
          el("span", { class: "tag b" }, "B"), this.runB, this.epochB),
        el("label", { class: "ctl" }, el("span", {}, "field"), this.field),
        el("div", { class: "btn-row" }, go, swap)),
      this.out);
  }

  setRuns(runs) {
    this.runs = runs;
    for (const [r, e] of [[this.runA, this.epochA], [this.runB, this.epochB]]) {
      const keep = r.value;
      setChildren(r, runs.map((x) => el("option", { value: x.run_id }, x.run_id)));
      if (keep && runs.some((x) => x.run_id === keep)) r.value = keep;
      this.fillEpochs(r, e);
    }
  }

  fillEpochs(runSel, epochSel) {
    const run = this.runs.find((r) => r.run_id === runSel.value);
    const keep = epochSel.value;
    setChildren(epochSel, (run ? run.epochs : []).map((ep) => el("option", { value: ep }, `epoch ${ep}`)));
    if (keep && run && run.epochs.map(String).includes(keep)) epochSel.value = keep;
  }

  /** Field list from an epoch summary (every catalog field; absent planes are marked). */
  setFields(summaryFields, preferred) {
    const keep = this.field.value || preferred;
    setChildren(this.field, summaryFields.map((f) => el("option", { value: f.name },
      `${f.name} [${f.diff}]${f.present ? "" : " (no stored plane)"}`)));
    if (keep && summaryFields.some((f) => f.name === keep)) this.field.value = keep;
  }

  /** Presets A to the current run/epoch and B to the same epoch of another run if any. */
  preset(runId, epoch) {
    this.runA.value = runId;
    this.fillEpochs(this.runA, this.epochA);
    this.epochA.value = String(epoch);
    const other = this.runs.find((r) => r.run_id !== runId && r.epochs.includes(Number(epoch)));
    this.runB.value = other ? other.run_id : runId;
    this.fillEpochs(this.runB, this.epochB);
    const run = this.runs.find((r) => r.run_id === this.runB.value);
    if (other) this.epochB.value = String(epoch);
    else if (run && run.epochs.length) this.epochB.value = String(run.epochs[run.epochs.length - 1]);
  }

  swap() {
    const [ra, ea, rb, eb] = [this.runA.value, this.epochA.value, this.runB.value, this.epochB.value];
    this.runA.value = rb;
    this.fillEpochs(this.runA, this.epochA);
    this.epochA.value = eb;
    this.runB.value = ra;
    this.fillEpochs(this.runB, this.epochB);
    this.epochB.value = ea;
  }

  async run() {
    const q = {
      run_a: this.runA.value,
      epoch_a: this.epochA.value,
      run_b: this.runB.value,
      epoch_b: this.epochB.value,
      field: this.field.value,
    };
    setChildren(this.out, el("div", { class: "dim" }, "computing..."));
    let d;
    try {
      d = await this.api.diff(q);
    } catch (e) {
      setChildren(this.out, el("div", { class: "panel-section refusal" },
        el("h4", {}, e.status === 422 ? "Non-comparable: diff refused" : `Diff refused (HTTP ${e.status || "client"})`),
        kvTable([["code", e.code], ["status", String(e.status)], ["request", e.target || ""]]),
        el("pre", { class: "err-msg" }, e.message)));
      return;
    }
    const equal = d.delta_time_s === 0;
    const rows = [
      ["field", `${d.field}  [${d.semantics}]`],
      ["A", `${d.a.run_id} epoch ${d.a.epoch}  t ${fmt(d.a.sim_time_s, "s")}  planet ${d.a.planet_id.slice(0, 16)}`],
      ["B", `${d.b.run_id} epoch ${d.b.epoch}  t ${fmt(d.b.sim_time_s, "s")}  planet ${d.b.planet_id.slice(0, 16)}`],
      ["delta time", el("span", {}, fmt(d.delta_time_s, "s"), " ", equal ? badge("equal-time", "ok") : badge("explicit-age diff", "warn"))],
      ["grid", `face_res ${d.face_res}, ${d.cell_count} cells`],
    ];
    let source = null;
    if (d.continuous) {
      const c = d.continuous;
      rows.push(
        ["min / max", `${fmt(c.min)} / ${fmt(c.max)}`],
        ["mean / mean |d|", `${fmt(c.mean)} / ${fmt(c.mean_abs)}`],
        ["changed cells", `${c.changed_cells} of ${d.cell_count}`],
        ["non-finite cells", String(c.non_finite_cells)]);
      const values = Float64Array.from(c.values, (v) => (v === null ? NaN : v));
      source = {
        values, faceRes: d.face_res, key: d.field, unit: "", isDiff: true,
        kind: d.semantics === "angle_wrap_rad" ? "angle" : "continuous",
        label: `${d.semantics === "angle_wrap_rad" ? "wrapped angle delta" : "delta"} ${d.field} (B - A)`,
        min: Number.isFinite(c.min) ? c.min : null, max: Number.isFinite(c.max) ? c.max : null,
      };
    } else if (d.categorical) {
      const c = d.categorical;
      rows.push(["mismatching cells", `${c.mismatch_count} of ${d.cell_count}`]);
      source = {
        values: Float64Array.from(c.mismatch_mask), faceRes: d.face_res, key: d.field, unit: "",
        kind: "mask", label: `categorical mismatch ${d.field}`, min: 0, max: 1,
      };
    }
    const show = source ? el("button", { class: "primary", onclick: () => this.handlers.onShow(source) }, "Show in viewport") : null;
    setChildren(this.out, el("div", { class: "panel-section" }, el("h4", {}, "Result"), kvTable(rows), show));
    if (source) this.handlers.onShow(source);
  }
}

export class FailuresPanel {
  /** handlers: { onMark(cells) } */
  constructor(root, api, handlers) {
    this.root = root;
    this.api = api;
    this.handlers = handlers;
  }

  async load(runId, rejected) {
    setChildren(this.root, el("div", { class: "dim" }, "loading failure bundles..."));
    let f = { run_id: runId, failures: [] };
    let err = null;
    if (runId) {
      try {
        f = await this.api.failures(runId);
      } catch (e) {
        err = e;
      }
    }
    const sections = [];
    if (!runId) {
      sections.push(el("div", { class: "panel-section dim" }, "no run selected"));
    } else if (err) {
      sections.push(el("div", { class: "panel-section refusal" }, el("h4", {}, "Failure bundles unavailable"),
        kvTable([["code", err.code], ["status", String(err.status)]]), el("pre", { class: "err-msg" }, err.message)));
    } else {
      sections.push(el("div", { class: "panel-section" },
        el("h3", {}, `Failure bundles of ${f.run_id} (${f.failures.length})`),
        f.failures.length ? null : el("div", { class: "dim" }, "no persisted failure bundles")));
      for (const b of f.failures) {
        const h = b.header;
        const copy = el("button", {
          onclick: () => navigator.clipboard && navigator.clipboard.writeText(b.replay_command),
        }, "copy replay command");
        const mark = el("button", { onclick: () => this.handlers.onMark(h.offending_cells) },
          `mark ${h.offending_cells.length} offending cells`);
        sections.push(el("div", { class: "panel-section failure" },
          el("h4", {}, badge("FAILED", "dead"), ` ${h.failing_stage} at epoch ${h.failing_epoch}`),
          el("pre", { class: "err-msg" }, h.error_message),
          kvTable([
            ["bundle", b.bundle_id],
            ["run identity", h.run_identity],
            ["last accepted epoch", String(h.last_accepted_epoch)],
            ["baseline hash", h.baseline_hash],
            ["offending cells", h.offending_cells.join(", ") || "none"],
          ]),
          el("pre", { class: "replay mono" }, b.replay_command),
          el("div", { class: "btn-row" }, copy, mark),
          el("details", {}, el("summary", {}, "payload"), jsonBlock(b.payload))));
      }
    }
    sections.push(el("div", { class: "panel-section" },
      el("h3", {}, `Rejected run directories (${rejected.length})`),
      rejected.length ? dataTable(["directory", "reason"], rejected.map((r) => [r.name, r.reason]))
        : el("div", { class: "dim" }, "every directory under runs_root is a loadable v3 container")));
    setChildren(this.root, sections);
  }
}
