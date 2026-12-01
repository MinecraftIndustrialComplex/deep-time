// SPDX-License-Identifier: MPL-2.0
// Schema-driven client for the v3 Studio API.
//
// The client bootstraps from GET /api/v3/schema and refuses to call anything the schema does not
// publish: every request is matched to an EndpointDoc by its method and path template, query
// parameters are checked against the documented ParamDoc list (unknown or missing required ones
// are a client-side error, never silently dropped), POST bodies must carry every required field
// of the documented request type and no other key (fields typed Option<...> may be omitted, as on
// the server), and every JSON response is checked to carry exactly the top-level keys the schema
// lists for its response type.
//
// The only state-changing calls are the job calls (launchJob, resumeJob, forkJob, cancelJob).
// The editor calls (estimate, shareEncode, shareDecode) are pure POSTs. All are same-origin
// fetches; the server refuses any POST whose Origin is not its own loopback origin.

import { decodeDtva } from "./dtva_decoder.js";

/** Path template of the surface tile pyramid. */
const TILE_TEMPLATE = "/api/v3/runs/{run_id}/epochs/{epoch}/tiles/{layer}/{z}/{x}/{y}.png";

export class ApiError extends Error {
  /** status: HTTP status (0 for client-side contract errors); code: ErrorCode name. */
  constructor(status, code, message, target) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.target = target;
  }
}

export class ApiClient {
  constructor(base = "") {
    this.base = base;
    this.schema = null;
    this.endpoints = new Map();
    this.types = new Map();
    this.wireCodes = new Map();
  }

  /** Loads the API contract. Must complete before any other call. */
  async bootstrap() {
    const res = await fetch(`${this.base}/api/v3/schema`, { cache: "no-store" });
    if (!res.ok) throw new ApiError(res.status, "Schema", "GET /api/v3/schema failed", "/api/v3/schema");
    const schema = await res.json();
    for (const k of ["api_version", "endpoints", "types", "voxel_wire_codes", "error_codes"]) {
      if (!(k in schema)) throw new ApiError(0, "Schema", `schema lacks '${k}'`, "/api/v3/schema");
    }
    this.schema = schema;
    for (const e of schema.endpoints) this.endpoints.set(`${e.method} ${e.path}`, e);
    for (const t of schema.types) this.types.set(t.name, t);
    for (const c of schema.voxel_wire_codes) this.wireCodes.set(c.code, c);
    return schema;
  }

  /** True when the schema publishes an endpoint with this method and path template. */
  has(path, method = "GET") {
    return this.endpoints.has(`${method} ${path}`);
  }

  /** Field names of a published type. */
  fieldsOf(typeName) {
    const t = this.types.get(typeName);
    return t ? t.fields.map((f) => f.name) : null;
  }

  url(template, pathParams = {}, query = {}, method = "GET") {
    const doc = this.endpoints.get(`${method} ${template}`);
    if (!doc) throw new ApiError(0, "Contract", `schema publishes no endpoint '${method} ${template}'`, template);
    const path = template.replace(/\{(\w+)\}/g, (_, k) => {
      if (!(k in pathParams)) throw new ApiError(0, "Contract", `missing path parameter '${k}'`, template);
      return encodeURIComponent(String(pathParams[k]));
    });
    const allowed = new Map(doc.query.map((q) => [q.name, q]));
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(query)) {
      if (v === undefined || v === null || v === "") continue;
      if (!allowed.has(k)) {
        throw new ApiError(0, "Contract", `'${k}' is not a documented parameter of ${template}`, template);
      }
      qs.set(k, String(v));
    }
    for (const q of doc.query) {
      if (q.required && !qs.has(q.name)) {
        throw new ApiError(0, "Contract", `missing required parameter '${q.name}' (${q.doc})`, template);
      }
    }
    const s = qs.toString();
    return { doc, target: s ? `${path}?${s}` : path };
  }

  /** Fields of a published type that may be omitted from a request (`Option<...>`). */
  optionalFieldsOf(typeName) {
    const t = this.types.get(typeName);
    return t ? t.fields.filter((f) => f.ty.startsWith("Option<")).map((f) => f.name) : [];
  }

  /** Request body check: no key outside the documented type, every required field present. */
  checkBody(doc, body, target) {
    if (!doc.request_type) {
      if (body !== undefined) throw new ApiError(0, "Contract", `${doc.method} ${doc.path} takes no body`, target);
      return undefined;
    }
    const want = this.fieldsOf(doc.request_type);
    if (!want || body === null || typeof body !== "object" || Array.isArray(body)) {
      throw new ApiError(0, "Contract", `${doc.method} ${doc.path} needs a ${doc.request_type} object`, target);
    }
    const optional = new Set(this.optionalFieldsOf(doc.request_type));
    const got = Object.keys(body);
    const extra = got.filter((k) => !want.includes(k));
    const missing = want.filter((k) => !optional.has(k) && !(k in body));
    if (extra.length || missing.length) {
      throw new ApiError(0, "Contract",
        `${doc.request_type} keys [${[...got].sort()}] differ from schema [${[...want].sort()}]` +
        `${extra.length ? ` (unknown: ${extra})` : ""}${missing.length ? ` (missing: ${missing})` : ""}`, target);
    }
    return JSON.stringify(body);
  }

  async request(template, pathParams, query, method = "GET", body = undefined) {
    const { doc, target } = this.url(template, pathParams, query, method);
    const init = { cache: "no-store", method };
    if (method !== "GET") {
      const payload = this.checkBody(doc, body, target);
      if (payload !== undefined) {
        init.body = payload;
        init.headers = { "Content-Type": "application/json" };
      }
    }
    let res;
    try {
      res = await fetch(`${this.base}${target}`, init);
    } catch (e) {
      throw new ApiError(0, "Network", `request failed: ${e.message}`, target);
    }
    if (!res.ok) {
      let code = `HTTP ${res.status}`;
      let message = res.statusText;
      try {
        const body = await res.json();
        code = body.error.code;
        message = body.error.message;
      } catch (_) {
        // Non-JSON error body: keep the HTTP status line.
      }
      throw new ApiError(res.status, code, message, target);
    }
    return { doc, res, target };
  }

  async json(template, pathParams = {}, query = {}, method = "GET", requestBody = undefined) {
    const { doc, res, target } = await this.request(template, pathParams, query, method, requestBody);
    const body = await res.json();
    const want = this.fieldsOf(doc.response_type);
    if (want) {
      const got = Object.keys(body).sort();
      const exp = [...want].sort();
      if (got.join(",") !== exp.join(",")) {
        throw new ApiError(0, "Contract", `${doc.response_type} keys [${got}] differ from schema [${exp}]`, target);
      }
    }
    return body;
  }

  layers() {
    return this.json("/api/v3/layers");
  }
  runs() {
    return this.json("/api/v3/runs");
  }
  run(runId) {
    return this.json("/api/v3/runs/{run_id}", { run_id: runId });
  }
  summary(runId, epoch) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/summary", { run_id: runId, epoch });
  }
  /** Dense stored plane; values become a Float64Array with NaN for non-finite cells. */
  async plane(runId, epoch, field) {
    const p = await this.json("/api/v3/runs/{run_id}/epochs/{epoch}/plane", { run_id: runId, epoch }, { field });
    const values = new Float64Array(p.values.length);
    for (let i = 0; i < values.length; i++) values[i] = p.values[i] === null ? NaN : p.values[i];
    return { ...p, values };
  }
  locate(runId, epoch, q) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/locate", { run_id: runId, epoch }, q);
  }
  probe(runId, epoch, q) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/probe", { run_id: runId, epoch }, q);
  }
  /** Binary DTVA v2 slice, decoded and digest-verified. */
  async slice(runId, epoch, q) {
    const { res, target } = await this.request("/api/v3/runs/{run_id}/epochs/{epoch}/slice", { run_id: runId, epoch }, q);
    const buf = await res.arrayBuffer();
    const chunk = decodeDtva(buf, { verify: true });
    const declared = Number(res.headers.get("X-DeepTime-Section-Count"));
    if (Number.isFinite(declared) && declared !== chunk.sectionCount) {
      throw new ApiError(0, "Contract", `slice declares ${declared} sections but carries ${chunk.sectionCount}`, target);
    }
    const planet = res.headers.get("X-DeepTime-Planet-Id");
    if (planet && planet !== chunk.pin.planetId) {
      throw new ApiError(0, "Contract", "slice planet id header differs from the DTVA pin", target);
    }
    return { chunk, bytes: buf.byteLength, target };
  }
  /** Causal event log of a snapshot, with causes and effects as hex ids. */
  events(runId, epoch) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/events", { run_id: runId, epoch });
  }
  /** Every anchored record (deposits, landforms, wonders) at the snapshot time. */
  anchored(runId, epoch) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/anchored", { run_id: runId, epoch });
  }
  /** Cross-section along the shorter great circle: q = { lat0, lon0, lat1, lon1, n? }. */
  section(runId, epoch, q) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/section", { run_id: runId, epoch }, q);
  }
  /** Rock code of every cell at depth_m below the solid surface (values: plain numbers). */
  rockAtDepth(runId, epoch, depthM) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/rock_at_depth", { run_id: runId, epoch }, { depth_m: depthM });
  }
  /** Per-type deposit census of the latest mineral.deposit_census event up to the epoch. */
  census(runId, epoch) {
    return this.json("/api/v3/runs/{run_id}/epochs/{epoch}/census", { run_id: runId, epoch });
  }
  /**
   * Same-origin URL of a surface tile: layer terrain | rock | elevation | water, z in 0..=8,
   * x in 0..2^(z+1), y in 0..2^z (WorldCRS84Quad; the schema documents the domains).
   */
  tileUrl(runId, epoch, layer, z, x, y) {
    const { target } = this.url(TILE_TEMPLATE, { run_id: runId, epoch, layer, z, x, y });
    return `${this.base}${target}`;
  }
  /** PNG bytes of a surface tile as a Blob (refused unless the schema publishes the endpoint). */
  async tile(runId, epoch, layer, z, x, y) {
    const { res, target } = await this.request(TILE_TEMPLATE, { run_id: runId, epoch, layer, z, x, y });
    const type = res.headers.get("Content-Type") || "";
    if (!type.startsWith("image/png")) {
      throw new ApiError(0, "Contract", `tile served as '${type}', not image/png`, target);
    }
    return res.blob();
  }
  diff(q) {
    return this.json("/api/v3/diff", {}, q);
  }
  failures(runId) {
    return this.json("/api/v3/runs/{run_id}/failures", { run_id: runId });
  }

  /** Launched simulation jobs; { enabled: false, jobs: [] } on a read-only server. */
  jobs() {
    return this.json("/api/v3/jobs");
  }
  /**
   * Starts an isolated `deeptime-cli v3 run` child. req = { run_id, preset, seed, face_res,
   * duration_myr, dt_myr, finisher_steps, threads, spec_overrides? }; resolves to the created
   * JobDto.
   */
  launchJob(req) {
    return this.json("/api/v3/jobs", {}, {}, "POST", req);
  }
  /** Cancels a running job; resolves to its updated JobDto. */
  cancelJob(jobId) {
    return this.json("/api/v3/jobs/{job_id}/cancel", { job_id: jobId }, {}, "POST");
  }
  /** One job with its live progress (stage, permille, eta_s, peak_rss_bytes). */
  job(jobId) {
    return this.json("/api/v3/jobs/{job_id}", { job_id: jobId });
  }
  /**
   * Resumes a stopped run in place ({ run_id, threads }) or continues it as a longer lineage
   * branch ({ run_id, threads, extend_myr | target_duration_myr, new_run_id }).
   */
  resumeJob(req) {
    return this.json("/api/v3/jobs/resume", {}, {}, "POST", req);
  }
  /** Forks { source_run_id, run_id, epoch, threads, seed?, co2_ppm?, solar_constant_scale?, duration_myr? }. */
  forkJob(req) {
    return this.json("/api/v3/jobs/fork", {}, {}, "POST", req);
  }
  /** Parameter catalog of the New Run editor (categories, parameters, preset defaults). */
  editor() {
    return this.json("/api/v3/editor");
  }
  /** Cost, memory and cell-spacing estimate of a run configuration. */
  estimate(req) {
    return this.json("/api/v3/estimate", {}, {}, "POST", req);
  }
  /** DT2 share code of { preset, seed, face_res, duration_myr, dt_myr, finisher_steps, spec_overrides }. */
  shareEncode(spec) {
    return this.json("/api/v3/share-code/encode", {}, {}, "POST", spec);
  }
  /** Decodes and validates a DT2 share code. */
  shareDecode(code) {
    return this.json("/api/v3/share-code/decode", {}, {}, "POST", { code });
  }

  /** Display name of a voxel material code. */
  materialName(code, materials) {
    const w = this.wireCodes.get(code);
    if (w) return w.name;
    const m = materials && materials[code];
    return m ? m.key : `material #${code}`;
  }
}
