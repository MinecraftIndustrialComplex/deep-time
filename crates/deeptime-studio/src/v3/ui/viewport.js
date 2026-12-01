// SPDX-License-Identifier: MPL-2.0
// Interactive canvas map of one cubed-sphere scalar plane.
//
// Modes:
//   globe     orthographic sphere; drag rotates, wheel zooms, click probes
//   net       4s x 3s cube cross-net (row 0 +Y cap, row 1 +Z +X -Z -X belt, row 2 -Y cap)
//   equirect  equirectangular longitude/latitude map
// Every displayed pixel reads exactly one stored cell (nearest cell, no interpolation), so
// categorical planes are never blended and continuous planes show their true cell structure.

import { colorOf, displayRange, drawColorbar, fmt, NO_DATA, styleFor } from "./colormaps.js";
import {
  cellCenterDir, dirToFaceXiEta, dirToLatLon, FACES, faceUvToDir, latLonToDir, netTileFace,
  planeCell, RAD,
} from "./sphere.js";

const BG = [12, 15, 20];
const VOID = [20, 24, 31];

export class Viewport {
  /**
   * canvas: the map canvas; colorbar: a canvas for the legend bar.
   * handlers: { onHover(info|null), onPick(info), onRendered(stats) }
   */
  constructor(canvas, colorbar, handlers = {}) {
    this.canvas = canvas;
    this.colorbar = colorbar;
    this.handlers = handlers;
    this.mode = "globe";
    this.lat0 = 20 * RAD;
    this.lon0 = 0;
    this.zoom = 1;
    this.source = null;
    this.cellRgb = null;
    this.markers = [];
    this.highlight = null;
    this.drag = null;
    this.pending = false;
    this.lowRes = false;
    this.installEvents();
    new ResizeObserver(() => this.requestRender()).observe(canvas);
  }

  /**
   * Sets the plane to draw. src = { values: Float64Array (NaN = no data), faceRes, key, unit,
   * label, kind: continuous | categorical | angle | mask, isDiff, min, max, note }.
   */
  setSource(src) {
    this.source = src;
    if (!src) {
      this.cellRgb = null;
      this.requestRender();
      return;
    }
    const style = styleFor(src);
    let lo = src.min;
    let hi = src.max;
    if (lo === null || lo === undefined || hi === null || hi === undefined) {
      lo = Infinity;
      hi = -Infinity;
      for (const v of src.values) {
        if (Number.isFinite(v)) {
          lo = Math.min(lo, v);
          hi = Math.max(hi, v);
        }
      }
      if (!Number.isFinite(lo)) {
        lo = 0;
        hi = 0;
      }
    }
    this.style = style;
    this.range = [lo, hi];
    const n = src.values.length;
    const rgb = new Uint8ClampedArray(n * 3);
    for (let i = 0; i < n; i++) {
      const c = colorOf(style, src.values[i], lo, hi);
      rgb[i * 3] = c[0];
      rgb[i * 3 + 1] = c[1];
      rgb[i * 3 + 2] = c[2];
    }
    this.cellRgb = rgb;
    drawColorbar(this.colorbar, style, lo, hi);
    this.requestRender();
  }

  /** Legend facts for the HUD. */
  legend() {
    if (!this.source) return null;
    const [a, b] = displayRange(this.style, this.range[0], this.range[1]);
    return { style: this.style.name, lo: a, hi: b, dataMin: this.range[0], dataMax: this.range[1], unit: this.source.unit };
  }

  setMode(mode) {
    this.mode = mode;
    this.requestRender();
  }

  /** Markers: [{ dir, kind: "probe" | "failure", label }]. */
  setMarkers(markers) {
    this.markers = markers;
    this.requestRender();
  }

  /** Centres the globe on a direction. */
  lookAt(dir) {
    const [lat, lon] = dirToLatLon(dir);
    this.lat0 = lat;
    this.lon0 = lon;
    this.requestRender();
  }

  requestRender() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => {
      this.pending = false;
      this.render();
    });
  }

  // -------------------------------------------------------------------------------------------
  // Projections: screen pixel <-> direction
  // -------------------------------------------------------------------------------------------

  basis() {
    const f = latLonToDir(this.lat0, this.lon0);
    const e = [Math.cos(this.lon0), 0, -Math.sin(this.lon0)];
    const n = [-Math.sin(this.lat0) * Math.sin(this.lon0), Math.cos(this.lat0), -Math.sin(this.lat0) * Math.cos(this.lon0)];
    return { f, e, n };
  }

  /** Layout of the current mode inside a w x h pixel box. */
  layout(w, h) {
    if (this.mode === "globe") {
      const r = 0.46 * Math.min(w, h) * this.zoom;
      return { cx: w / 2, cy: h / 2, r };
    }
    const aspect = this.mode === "net" ? 4 / 3 : 2;
    let mw = w * 0.96;
    let mh = mw / aspect;
    if (mh > h * 0.96) {
      mh = h * 0.96;
      mw = mh * aspect;
    }
    return { x0: (w - mw) / 2, y0: (h - mh) / 2, mw, mh };
  }

  /** Direction under pixel (x, y), or null (background or a void net tile). */
  pixelToDir(x, y, lay, B) {
    if (this.mode === "globe") {
      const px = (x - lay.cx) / lay.r;
      const py = (lay.cy - y) / lay.r;
      const q = px * px + py * py;
      if (q > 1) return null;
      const pz = Math.sqrt(1 - q);
      return [
        px * B.e[0] + py * B.n[0] + pz * B.f[0],
        px * B.e[1] + py * B.n[1] + pz * B.f[1],
        px * B.e[2] + py * B.n[2] + pz * B.f[2],
      ];
    }
    const u = (x - lay.x0) / lay.mw;
    const v = (y - lay.y0) / lay.mh;
    if (u < 0 || u >= 1 || v < 0 || v >= 1) return null;
    if (this.mode === "equirect") {
      return latLonToDir((0.5 - v) * Math.PI, (u - 0.5) * 2 * Math.PI);
    }
    const col = Math.floor(u * 4);
    const row = Math.floor(v * 3);
    const face = netTileFace(col, row);
    if (face < 0) return undefined;
    return faceUvToDir(face, u * 4 - col, v * 3 - row);
  }

  /** Screen position of a direction, or null when hidden. */
  dirToPixel(d, lay, B) {
    if (this.mode === "globe") {
      if (d[0] * B.f[0] + d[1] * B.f[1] + d[2] * B.f[2] < 0) return null;
      const px = d[0] * B.e[0] + d[1] * B.e[1] + d[2] * B.e[2];
      const py = d[0] * B.n[0] + d[1] * B.n[1] + d[2] * B.n[2];
      return [lay.cx + px * lay.r, lay.cy - py * lay.r];
    }
    if (this.mode === "equirect") {
      const [lat, lon] = dirToLatLon(d);
      return [lay.x0 + (lon / (2 * Math.PI) + 0.5) * lay.mw, lay.y0 + (0.5 - lat / Math.PI) * lay.mh];
    }
    const [face, xi, eta] = dirToFaceXiEta(d);
    const tile = FACES[face].tile;
    const u = 0.5 * (xi + 1);
    const v = 0.5 * (1 - eta);
    return [lay.x0 + ((tile[0] + u) / 4) * lay.mw, lay.y0 + ((tile[1] + v) / 3) * lay.mh];
  }

  // -------------------------------------------------------------------------------------------
  // Rendering
  // -------------------------------------------------------------------------------------------

  render() {
    const dpr = window.devicePixelRatio || 1;
    const cssW = this.canvas.clientWidth;
    const cssH = this.canvas.clientHeight;
    if (!cssW || !cssH) return;
    const W = Math.round(cssW * dpr);
    const H = Math.round(cssH * dpr);
    if (this.canvas.width !== W || this.canvas.height !== H) {
      this.canvas.width = W;
      this.canvas.height = H;
    }
    const ctx = this.canvas.getContext("2d");
    const step = this.lowRes ? 3 : Math.max(1, Math.round(dpr));
    const w = Math.ceil(W / step);
    const h = Math.ceil(H / step);
    const img = new ImageData(w, h);
    const lay = this.layout(w, h);
    const B = this.basis();
    const src = this.source;
    const rgb = this.cellRgb;
    const n = src ? src.faceRes : 0;
    const shade = this.mode === "globe";
    const L = [-0.35, 0.45, 0.82];
    const d = img.data;
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const dir = this.pixelToDir(x + 0.5, y + 0.5, lay, B);
        const o = (y * w + x) * 4;
        let c = BG;
        let k = 1;
        if (dir === undefined) c = VOID;
        else if (dir) {
          if (rgb && n) {
            const cell = planeCell(n, dir);
            c = [rgb[cell * 3], rgb[cell * 3 + 1], rgb[cell * 3 + 2]];
          } else c = NO_DATA;
          if (shade) {
            const px = (x + 0.5 - lay.cx) / lay.r;
            const py = (lay.cy - y - 0.5) / lay.r;
            const pz = Math.sqrt(Math.max(0, 1 - px * px - py * py));
            k = 0.55 + 0.45 * Math.max(0, px * L[0] + py * L[1] + pz * L[2]);
          }
        }
        d[o] = c[0] * k;
        d[o + 1] = c[1] * k;
        d[o + 2] = c[2] * k;
        d[o + 3] = 255;
      }
    }
    const off = new OffscreenCanvas(w, h);
    off.getContext("2d").putImageData(img, 0, 0);
    ctx.imageSmoothingEnabled = false;
    ctx.clearRect(0, 0, W, H);
    ctx.drawImage(off, 0, 0, w * step, h * step);
    ctx.save();
    ctx.scale(step, step);
    this.drawOverlay(ctx, lay, B, step);
    ctx.restore();
    if (this.handlers.onRendered) this.handlers.onRendered({ w, h, step });
  }

  drawOverlay(ctx, lay, B, step) {
    ctx.lineWidth = 1 / step;
    ctx.strokeStyle = "rgba(220,230,240,0.18)";
    // Graticule every 30 degrees.
    const line = (pts) => {
      ctx.beginPath();
      let pen = false;
      let last = null;
      for (const d of pts) {
        const p = this.dirToPixel(d, lay, B);
        if (!p || (last && Math.hypot(p[0] - last[0], p[1] - last[1]) > 40)) {
          pen = false;
          last = p;
          if (!p) continue;
        }
        if (pen) ctx.lineTo(p[0], p[1]);
        else ctx.moveTo(p[0], p[1]);
        pen = true;
        last = p;
      }
      ctx.stroke();
    };
    if (this.mode !== "net") {
      for (let lat = -60; lat <= 60; lat += 30) {
        const pts = [];
        for (let lon = -180; lon <= 180; lon += 3) pts.push(latLonToDir(lat * RAD, lon * RAD));
        line(pts);
      }
      for (let lon = -180; lon < 180; lon += 30) {
        const pts = [];
        for (let lat = -88; lat <= 88; lat += 3) pts.push(latLonToDir(lat * RAD, lon * RAD));
        line(pts);
      }
    } else {
      ctx.strokeStyle = "rgba(220,230,240,0.35)";
      for (let col = 0; col < 4; col++) {
        for (let row = 0; row < 3; row++) {
          const face = netTileFace(col, row);
          if (face < 0) continue;
          const x = lay.x0 + (col / 4) * lay.mw;
          const y = lay.y0 + (row / 3) * lay.mh;
          ctx.strokeRect(x, y, lay.mw / 4, lay.mh / 3);
          ctx.fillStyle = "rgba(220,230,240,0.55)";
          ctx.font = `${11 / step}px ui-monospace, monospace`;
          ctx.fillText(["+X", "-X", "+Y", "-Y", "+Z", "-Z"][face], x + 4 / step, y + 13 / step);
        }
      }
    }
    if (this.mode === "globe") {
      ctx.strokeStyle = "rgba(160,190,220,0.35)";
      ctx.beginPath();
      ctx.arc(lay.cx, lay.cy, lay.r, 0, 2 * Math.PI);
      ctx.stroke();
    }
    for (const m of this.markers) {
      const p = this.dirToPixel(m.dir, lay, B);
      if (!p) continue;
      ctx.lineWidth = 2 / step;
      if (m.kind === "failure") {
        ctx.strokeStyle = "#ff4d6d";
        const s = 5 / step;
        ctx.beginPath();
        ctx.moveTo(p[0] - s, p[1] - s);
        ctx.lineTo(p[0] + s, p[1] + s);
        ctx.moveTo(p[0] + s, p[1] - s);
        ctx.lineTo(p[0] - s, p[1] + s);
        ctx.stroke();
      } else {
        ctx.strokeStyle = "#ffffff";
        ctx.beginPath();
        ctx.arc(p[0], p[1], 6 / step, 0, 2 * Math.PI);
        ctx.stroke();
        ctx.strokeStyle = "#00e0ff";
        ctx.beginPath();
        ctx.arc(p[0], p[1], 9 / step, 0, 2 * Math.PI);
        ctx.stroke();
      }
    }
  }

  // -------------------------------------------------------------------------------------------
  // Interaction
  // -------------------------------------------------------------------------------------------

  /** Direction and cell value under a CSS pixel position. */
  probeAt(clientX, clientY) {
    const rect = this.canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    const step = Math.max(1, Math.round(dpr));
    const W = Math.round(rect.width * dpr);
    const H = Math.round(rect.height * dpr);
    const w = Math.ceil(W / step);
    const h = Math.ceil(H / step);
    const x = ((clientX - rect.left) * dpr) / step;
    const y = ((clientY - rect.top) * dpr) / step;
    const dir = this.pixelToDir(x, y, this.layout(w, h), this.basis());
    if (!dir) return null;
    const [lat, lon] = dirToLatLon(dir);
    const info = { dir, lat: lat / RAD, lon: lon / RAD };
    if (this.source) {
      info.cell = planeCell(this.source.faceRes, dir);
      info.value = this.source.values[info.cell];
      info.unit = this.source.unit;
      info.text = this.source.kind === "mask" ? (info.value ? "mismatch" : "equal") : fmt(info.value, this.source.unit);
    }
    return info;
  }

  installEvents() {
    const c = this.canvas;
    c.addEventListener("pointerdown", (ev) => {
      c.setPointerCapture(ev.pointerId);
      this.drag = { x: ev.clientX, y: ev.clientY, lat0: this.lat0, lon0: this.lon0, moved: false };
    });
    c.addEventListener("pointermove", (ev) => {
      if (this.drag) {
        const dx = ev.clientX - this.drag.x;
        const dy = ev.clientY - this.drag.y;
        if (Math.abs(dx) + Math.abs(dy) > 3) this.drag.moved = true;
        if (this.drag.moved && this.mode === "globe") {
          const r = 0.46 * Math.min(c.clientWidth, c.clientHeight) * this.zoom;
          this.lon0 = this.drag.lon0 - dx / r;
          this.lat0 = Math.max(-Math.PI / 2, Math.min(Math.PI / 2, this.drag.lat0 + dy / r));
          this.lowRes = true;
          this.requestRender();
        }
      }
      if (this.handlers.onHover) this.handlers.onHover(this.probeAt(ev.clientX, ev.clientY));
    });
    const end = (ev) => {
      const d = this.drag;
      this.drag = null;
      if (this.lowRes) {
        this.lowRes = false;
        this.requestRender();
      }
      if (d && !d.moved && ev.type === "pointerup") {
        const info = this.probeAt(ev.clientX, ev.clientY);
        if (info && this.handlers.onPick) this.handlers.onPick(info);
      }
    };
    c.addEventListener("pointerup", end);
    c.addEventListener("pointercancel", end);
    c.addEventListener("pointerleave", () => this.handlers.onHover && this.handlers.onHover(null));
    c.addEventListener("wheel", (ev) => {
      if (this.mode !== "globe") return;
      ev.preventDefault();
      this.zoom = Math.max(0.6, Math.min(12, this.zoom * Math.exp(-ev.deltaY * 0.0015)));
      this.requestRender();
    }, { passive: false });
  }

  /** Centre direction of a plane cell on a face_res grid (for failure markers). */
  static cellDir(faceRes, cell) {
    return cellCenterDir(faceRes, cell);
  }
}
