// SPDX-License-Identifier: MPL-2.0
// World Map: a zoomable, pannable view of the surface tile pyramid
// GET /api/v3/runs/{run_id}/epochs/{epoch}/tiles/{layer}/{z}/{x}/{y}.png.
//
// Tiling is plate carree in the WorldCRS84Quad convention: zoom z has 2^(z+1) x 2^z tiles of
// 256 x 256 pixels, x from longitude -180 eastward, y from latitude +90 southward. Every tile
// pixel is one block column of the server's MaterialEvaluator (one block per pixel at z = 8), so
// zooming in goes below the macro mesh to the amplified relief, rivers, lakes, glaciers,
// volcano cones, craters and rock outcrops.
//
// The view is { lon, lat, zoom } with a continuous zoom in MIN_VIEW_ZOOM..MAX_VIEW_ZOOM (CSS
// pixels: the world is 256 * 2^(zoom + 1) px wide). Tiles of the nearest integer zoom (at most 8)
// are drawn scaled by 2^(zoom - z); past z = 8 the deepest tiles are magnified with
// nearest-neighbour sampling so single blocks stay crisp. While a tile loads, the closest loaded
// ancestor's matching part is drawn scaled up in its place. Longitude wraps and the centre
// latitude is clamped to the poles. Drag pans, the wheel zooms about the cursor, + and - zoom
// about the centre, and a click (no drag) probes the column under the pointer.
//
// Tiles are fetched only through ApiClient.tile (the schema must publish the endpoint), at most
// MAX_INFLIGHT at once and nearest the centre first, and kept in an LRU of TILE_CACHE decoded
// images. A failed tile stays marked as failed (its error is shown) until the run, epoch or
// layer changes or "Reload" is pressed; nothing retries by itself.

import { el, setChildren } from "./dom.js";

/** Pixels along a tile edge. */
export const TILE = 256;
/** Deepest tile zoom the server publishes (one block per pixel). */
export const MAX_TILE_ZOOM = 8;
/** View zoom range: one level below the whole-world tiles, three levels of block magnification. */
export const MIN_VIEW_ZOOM = -1;
export const MAX_VIEW_ZOOM = 11;
/** Decoded tiles kept in memory (256 x 256 RGBA each, about 256 KiB). */
export const TILE_CACHE = 256;
/** Tile requests in flight at once. */
export const MAX_INFLIGHT = 6;
/** Tile layers: [key, label, what it shows]. */
export const LAYERS = [
  ["terrain", "Terrain", "hypsometric land and bathymetric sea with water, ice and snow, hillshaded"],
  ["rock", "Rock", "surface rock of every column in the lithology palette, hillshaded"],
  ["elevation", "Elevation", "solid surface elevation (sea level 0), no shading, no water"],
  ["water", "Water", "ocean, sea ice, lakes, rivers, frozen water, glaciers, snow and salt flats"],
];

const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

/** Longitude wrapped into [-180, 180). */
export function wrapLon(lon) {
  return ((((lon + 180) % 360) + 360) % 360) - 180;
}

/** Latitude clamped to the poles. */
export function clampLat(lat) {
  return clamp(lat, -90, 90);
}

/** Tile zoom drawn at a view zoom: the nearest integer in 0..MAX_TILE_ZOOM. */
export function tileZoom(zoom) {
  return clamp(Math.round(zoom), 0, MAX_TILE_ZOOM);
}

/** World [width, height] in CSS px at a view zoom. */
export function worldSize(zoom) {
  const w = TILE * 2 ** (zoom + 1);
  return [w, w / 2];
}

/** Ground metres per CSS px along a meridian at a view zoom on a planet of radiusM. */
export function metresPerPixel(zoom, radiusM) {
  return (2 * Math.PI * radiusM) / worldSize(zoom)[0];
}

/** Screen position (CSS px in a w x h box) of (lon, lat), taking the shorter way around. */
export function lonLatToScreen(view, w, h, lon, lat) {
  const [W, H] = worldSize(view.zoom);
  return [w / 2 + (wrapLon(lon - view.lon) / 360) * W, h / 2 + ((view.lat - lat) / 180) * H];
}

/** [lon, lat] under a screen position; lat outside -90..90 means off the map. */
export function screenToLonLat(view, w, h, sx, sy) {
  const [W, H] = worldSize(view.zoom);
  return [wrapLon(view.lon + ((sx - w / 2) / W) * 360), view.lat - ((sy - h / 2) / H) * 180];
}

/** The view zoomed to `zoom` keeping the point under (sx, sy) fixed (as far as the poles allow). */
export function zoomAt(view, w, h, sx, sy, zoom) {
  const z = clamp(zoom, MIN_VIEW_ZOOM, MAX_VIEW_ZOOM);
  const [lon, lat] = screenToLonLat(view, w, h, sx, sy);
  const [W, H] = worldSize(z);
  return {
    lon: wrapLon(lon - ((sx - w / 2) / W) * 360),
    lat: clampLat(lat + ((sy - h / 2) / H) * 180),
    zoom: z,
  };
}

/** The view panned by a drag of (dx, dy) CSS px from `start`. */
export function panFrom(start, dx, dy) {
  const [W, H] = worldSize(start.zoom);
  return { lon: wrapLon(start.lon - (dx / W) * 360), lat: clampLat(start.lat + (dy / H) * 180), zoom: start.zoom };
}

/**
 * Tiles covering a w x h CSS px box: { z, k (screen px per tile px), size, tiles: [{ z, x, y,
 * sx, sy, size }] } with x wrapped into the zoom's columns, nearest the centre first. When the
 * world is narrower than the box it repeats east and west.
 */
export function visibleTiles(view, w, h) {
  const z = tileZoom(view.zoom);
  const k = 2 ** (view.zoom - z);
  const size = TILE * k;
  const cols = 2 ** (z + 1);
  const rows = 2 ** z;
  const pcx = ((view.lon + 180) / 360) * cols * TILE;
  const pcy = ((90 - view.lat) / 180) * rows * TILE;
  const x0 = Math.floor((pcx - w / 2 / k) / TILE);
  const x1 = Math.ceil((pcx + w / 2 / k) / TILE) - 1;
  const y0 = Math.max(0, Math.floor((pcy - h / 2 / k) / TILE));
  const y1 = Math.min(rows - 1, Math.ceil((pcy + h / 2 / k) / TILE) - 1);
  const tiles = [];
  for (let y = y0; y <= y1; y++) {
    for (let x = x0; x <= x1; x++) {
      tiles.push({
        z, x: ((x % cols) + cols) % cols, y,
        sx: w / 2 + (x * TILE - pcx) * k, sy: h / 2 + (y * TILE - pcy) * k, size,
      });
    }
  }
  const d = (t) => Math.hypot(t.sx + size / 2 - w / 2, t.sy + size / 2 - h / 2);
  tiles.sort((a, b) => d(a) - d(b));
  return { z, k, size, tiles };
}

/** The ancestor `up` zooms above tile (z, x, y) and the [sx, sy, size] source square of the tile in it. */
export function ancestorOf(z, x, y, up) {
  const span = TILE / 2 ** up;
  const mask = 2 ** up - 1;
  return { z: z - up, x: x >> up, y: y >> up, src: [(x & mask) * span, (y & mask) * span, span] };
}

/** "305 m", "78.3 km": a length for the readout. */
export function lengthText(m) {
  if (!Number.isFinite(m)) return "-";
  return m >= 1000 ? `${(m / 1000).toPrecision(3)} km` : `${m.toPrecision(3)} m`;
}

export class WorldMap {
  /**
   * root: an empty container element; api: a bootstrapped ApiClient.
   * handlers: { onPick({ lat, lon }), onHover(info | null), onView() }
   */
  constructor(root, api, handlers = {}) {
    this.root = root;
    this.api = api;
    this.handlers = handlers;
    this.view = { lon: 0, lat: 0, zoom: 1 };
    this.layer = "terrain";
    this.runId = null;
    this.epoch = null;
    this.radiusM = null;
    this.active = false;
    this.cache = new Map();
    this.tick = 0;
    this.inflight = 0;
    this.marker = null;
    this.drag = null;
    this.pending = false;
    this.lastError = null;
    this.hover = null;
    this.canvas = el("canvas", { class: "wm-canvas" });
    this.select = el("select", { class: "wm-layer", title: "tile layer" },
      LAYERS.map(([k, label, doc]) => el("option", { value: k, title: doc }, label)));
    this.select.addEventListener("change", () => this.setLayer(this.select.value, true));
    this.readout = el("span", { class: "wm-readout mono" }, "");
    this.status = el("span", { class: "wm-status mono dim" }, "");
    const zoomBtn = (d, label, title) => el("button", { class: "icon", title, onclick: () => this.zoomBy(d) }, label);
    this.reload = el("button", { class: "icon", hidden: true, title: "request the failed tiles again", onclick: () => this.retryFailed() }, "Reload");
    setChildren(root,
      this.canvas,
      el("div", { class: "wm-bar" },
        el("b", {}, "World Map"), this.select,
        zoomBtn(-1, "-", "zoom out"), zoomBtn(1, "+", "zoom in"),
        this.readout, this.status, this.reload));
    this.installEvents();
    if (typeof ResizeObserver !== "undefined") new ResizeObserver(() => this.requestRender()).observe(this.canvas);
  }

  setActive(on) {
    this.active = !!on;
    this.root.hidden = !this.active;
    if (this.active) this.requestRender();
  }

  /** Follows the workbench's run and epoch. */
  setRun(runId, epoch, radiusM) {
    this.radiusM = Number.isFinite(radiusM) && radiusM > 0 ? radiusM : null;
    if (runId === this.runId && epoch === this.epoch) return;
    this.runId = runId;
    this.epoch = epoch;
    this.lastError = null;
    this.requestRender();
  }

  setLayer(layer, notify = false) {
    if (!LAYERS.some(([k]) => k === layer)) return;
    this.layer = layer;
    this.select.value = layer;
    this.lastError = null;
    this.requestRender();
    if (notify && this.handlers.onView) this.handlers.onView();
  }

  /** Hash state "zoom,lat,lon,layer". */
  hashValue() {
    const v = this.view;
    return `${v.zoom.toFixed(2)},${v.lat.toFixed(4)},${v.lon.toFixed(4)},${this.layer}`;
  }

  setHashValue(s) {
    const [z, lat, lon, layer] = String(s || "").split(",");
    const nums = [z, lat, lon].map(Number);
    if (nums.every(Number.isFinite) && [z, lat, lon].every((t) => t !== undefined && t !== "")) {
      this.view = { zoom: clamp(nums[0], MIN_VIEW_ZOOM, MAX_VIEW_ZOOM), lat: clampLat(nums[1]), lon: wrapLon(nums[2]) };
    }
    if (layer) this.setLayer(layer);
    this.requestRender();
  }

  /** Marks the probed column. */
  setMarker(lat, lon) {
    this.marker = Number.isFinite(lat) && Number.isFinite(lon) ? [lon, lat] : null;
    this.requestRender();
  }

  zoomBy(d) {
    const w = this.canvas.clientWidth;
    const h = this.canvas.clientHeight;
    this.view = zoomAt(this.view, w, h, w / 2, h / 2, this.view.zoom + d);
    this.requestRender();
    if (this.handlers.onView) this.handlers.onView();
  }

  retryFailed() {
    for (const [k, t] of this.cache) if (t.state === "error") this.cache.delete(k);
    this.lastError = null;
    this.requestRender();
  }

  key(z, x, y) {
    return `${this.runId}|${this.epoch}|${this.layer}|${z}/${x}/${y}`;
  }

  requestRender() {
    if (this.pending || !this.active) return;
    this.pending = true;
    requestAnimationFrame(() => {
      this.pending = false;
      this.render();
    });
  }

  render() {
    if (!this.active) return;
    const dpr = window.devicePixelRatio || 1;
    const w = this.canvas.clientWidth;
    const h = this.canvas.clientHeight;
    if (!w || !h) return;
    if (this.canvas.width !== Math.round(w * dpr) || this.canvas.height !== Math.round(h * dpr)) {
      this.canvas.width = Math.round(w * dpr);
      this.canvas.height = Math.round(h * dpr);
    }
    const ctx = this.canvas.getContext("2d");
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = "#0c0f14";
    ctx.fillRect(0, 0, w, h);
    if (!this.runId || this.epoch === null) {
      this.status.textContent = "no run open";
      return;
    }
    const vis = visibleTiles(this.view, w, h);
    ctx.imageSmoothingEnabled = vis.k < 2;
    const want = [];
    let missing = 0;
    for (const t of vis.tiles) {
      const hit = this.use(t.z, t.x, t.y);
      // Overlap by a fraction of a pixel so scaled tiles leave no hairline seams.
      const s = t.size + 0.5;
      if (hit) {
        ctx.drawImage(hit.img, t.sx, t.sy, s, s);
        continue;
      }
      missing++;
      const k = this.key(t.z, t.x, t.y);
      if (!this.cache.has(k)) want.push(t);
      for (let up = 1; up <= t.z; up++) {
        const a = ancestorOf(t.z, t.x, t.y, up);
        const ah = this.use(a.z, a.x, a.y);
        if (ah) {
          const [ax, ay, as] = a.src;
          ctx.drawImage(ah.img, ax, ay, as, as, t.sx, t.sy, s, s);
          break;
        }
      }
    }
    for (const t of want) {
      if (this.inflight >= MAX_INFLIGHT) break;
      this.load(t.z, t.x, t.y);
    }
    if (this.marker) {
      const [mx, my] = lonLatToScreen(this.view, w, h, this.marker[0], this.marker[1]);
      ctx.lineWidth = 2;
      ctx.strokeStyle = "#ffffff";
      ctx.beginPath();
      ctx.arc(mx, my, 6, 0, 2 * Math.PI);
      ctx.stroke();
      ctx.strokeStyle = "#00e0ff";
      ctx.beginPath();
      ctx.arc(mx, my, 9, 0, 2 * Math.PI);
      ctx.stroke();
    }
    this.showReadout();
    this.status.textContent = this.lastError ? `tile refused: ${this.lastError}` : missing ? `loading ${missing} tiles` : "";
    this.reload.hidden = !this.lastError;
    this.evict();
  }

  /** A loaded tile (marked as used), or null. */
  use(z, x, y) {
    const t = this.cache.get(this.key(z, x, y));
    if (!t || t.state !== "ok") return null;
    t.used = ++this.tick;
    return t;
  }

  async load(z, x, y) {
    const k = this.key(z, x, y);
    const entry = { state: "loading", img: null, used: ++this.tick };
    this.cache.set(k, entry);
    this.inflight++;
    try {
      const blob = await this.api.tile(this.runId, this.epoch, this.layer, z, x, y);
      entry.img = await createImageBitmap(blob);
      entry.state = "ok";
    } catch (e) {
      entry.state = "error";
      this.lastError = `${z}/${x}/${y} [${e.code || "error"}${e.status ? ` ${e.status}` : ""}] ${e.message}`;
    } finally {
      this.inflight--;
      this.requestRender();
    }
  }

  /** Drops the least recently used decoded tiles beyond TILE_CACHE. */
  evict() {
    if (this.cache.size <= TILE_CACHE) return;
    const done = [...this.cache.entries()].filter(([, t]) => t.state !== "loading").sort((a, b) => a[1].used - b[1].used);
    for (const [k, t] of done.slice(0, this.cache.size - TILE_CACHE)) {
      if (t.img && t.img.close) t.img.close();
      this.cache.delete(k);
    }
  }

  /** Readout: the column under the pointer (when over the map), zoom and ground resolution. */
  showReadout() {
    const mpp = this.radiusM ? metresPerPixel(this.view.zoom, this.radiusM) : NaN;
    const at = this.hover ? `lat ${this.hover.lat.toFixed(4)}  lon ${this.hover.lon.toFixed(4)}  ` : "";
    this.readout.textContent = `${at}zoom ${this.view.zoom.toFixed(2)}  tiles z${tileZoom(this.view.zoom)}  ${lengthText(mpp)}/px`;
  }

  /** Hover facts under a pointer event, or null off the map. */
  infoAt(ev) {
    const r = this.canvas.getBoundingClientRect();
    const [lon, lat] = screenToLonLat(this.view, r.width, r.height, ev.clientX - r.left, ev.clientY - r.top);
    if (lat < -90 || lat > 90) return null;
    const mpp = this.radiusM ? metresPerPixel(this.view.zoom, this.radiusM) : NaN;
    return { lat, lon, zoom: this.view.zoom, tileZoom: tileZoom(this.view.zoom), metresPerPixel: mpp };
  }

  installEvents() {
    const c = this.canvas;
    c.addEventListener("pointerdown", (ev) => {
      c.setPointerCapture(ev.pointerId);
      this.drag = { x: ev.clientX, y: ev.clientY, view: { ...this.view }, moved: false };
    });
    c.addEventListener("pointermove", (ev) => {
      if (this.drag) {
        const dx = ev.clientX - this.drag.x;
        const dy = ev.clientY - this.drag.y;
        if (Math.abs(dx) + Math.abs(dy) > 3) this.drag.moved = true;
        if (this.drag.moved) {
          this.view = panFrom(this.drag.view, dx, dy);
          this.requestRender();
        }
      }
      this.hover = this.infoAt(ev);
      this.showReadout();
      if (this.handlers.onHover) this.handlers.onHover(this.hover);
    });
    const end = (ev) => {
      const d = this.drag;
      this.drag = null;
      if (!d) return;
      if (d.moved) {
        if (this.handlers.onView) this.handlers.onView();
      } else if (ev.type === "pointerup") {
        const info = this.infoAt(ev);
        if (info && this.handlers.onPick) {
          this.setMarker(info.lat, info.lon);
          this.handlers.onPick({ lat: info.lat, lon: info.lon });
        }
      }
    };
    c.addEventListener("pointerup", end);
    c.addEventListener("pointercancel", end);
    c.addEventListener("pointerleave", () => {
      this.hover = null;
      this.showReadout();
      if (this.handlers.onHover) this.handlers.onHover(null);
    });
    c.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      const r = c.getBoundingClientRect();
      this.view = zoomAt(this.view, r.width, r.height, ev.clientX - r.left, ev.clientY - r.top,
        this.view.zoom - ev.deltaY * 0.0015);
      this.requestRender();
      clearTimeout(this.viewTimer);
      this.viewTimer = setTimeout(() => this.handlers.onView && this.handlers.onView(), 250);
    }, { passive: false });
  }
}
