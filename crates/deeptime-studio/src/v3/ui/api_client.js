// SPDX-License-Identifier: MPL-2.0
// Schema-driven client for the read-only v3 Studio API.
//
// The client bootstraps from GET /api/v3/schema and refuses to call anything the schema does not
// publish: every request is matched to an EndpointDoc by its path template, query parameters
// are checked against the documented ParamDoc list (unknown or missing required ones are a
// client-side error, never silently dropped), and every JSON response is checked to carry
// exactly the top-level keys the schema lists for its response type.

import { decodeDtva } from "./dtva_decoder.js";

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
    for (const e of schema.endpoints) this.endpoints.set(e.path, e);
    for (const t of schema.types) this.types.set(t.name, t);
    for (const c of schema.voxel_wire_codes) this.wireCodes.set(c.code, c);
    return schema;
  }

  /** True when the schema publishes an endpoint with this path template. */
  has(path) {
    return this.endpoints.has(path);
  }

  /** Field names of a published type. */
  fieldsOf(typeName) {
    const t = this.types.get(typeName);
    return t ? t.fields.map((f) => f.name) : null;
  }

  url(template, pathParams = {}, query = {}) {
    const doc = this.endpoints.get(template);
    if (!doc) throw new ApiError(0, "Contract", `schema publishes no endpoint '${template}'`, template);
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

  async request(template, pathParams, query) {
    const { doc, target } = this.url(template, pathParams, query);
    let res;
    try {
      res = await fetch(`${this.base}${target}`, { cache: "no-store" });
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

  async json(template, pathParams = {}, query = {}) {
    const { doc, res, target } = await this.request(template, pathParams, query);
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
  diff(q) {
    return this.json("/api/v3/diff", {}, q);
  }
  failures(runId) {
    return this.json("/api/v3/runs/{run_id}/failures", { run_id: runId });
  }

  /** Display name of a voxel material code. */
  materialName(code, materials) {
    const w = this.wireCodes.get(code);
    if (w) return w.name;
    const m = materials && materials[code];
    return m ? m.key : `material #${code}`;
  }
}
