// SPDX-License-Identifier: MPL-2.0
// Interactive canvas map of one cubed-sphere scalar plane.
//
// Modes:
//   globe     orthographic sphere; drag rotates, wheel zooms, click probes
//   net       4s x 3s cube cross-net (row 0 +Y cap, row 1 +Z +X -Z -X belt, row 2 -Y cap)
//   equirect  equirectangular longitude/latitude map
// Sampling: with Smooth off every pixel reads exactly one stored cell (nearest cell), so the true
// cell structure shows. With Smooth on, continuous scalars and true-colour planes are clamped
// bicubic (Catmull-Rom) between cell centres across face edges (raster.js), and true colour with
// a shoreline guide (the epoch's surface.elevation_m) keeps land and sea colours on their own
// side of the smooth z = 0 contour. Categorical, mask and cyclic-angle planes always read the
// nearest cell, whatever the toggle, so discrete codes are never blended. Probe readouts always
// report the stored cell value.
//
// Relief: an optional per-cell hillshade from the epoch's surface.elevation_m multiplies the
// colour, and the globe gets a soft limb and terminator tinted per world (planets.js). Plates:
// an optional vector overlay of tectonics.boundary_class lines (plates.js) drawn on top of the
// raster, so it never changes a map pixel's sampled value. The inner render loop writes straight
// into the ImageData buffer and allocates nothing per pixel.
//
// Overlays (merged v1 features): addOverlay({ draw(ctx, view) }) layers vector drawings over the
// raster after the plate lines: river channels and lakes (rivers.js), plate motion arrows
// (plates.js), event markers (events.js), deposit and wonder pins (sites.js) and the
// cross-section line (section_view.js). view.project(dir) gives overlay coordinates, view.px is
// overlay units per CSS pixel, view.degPerUnit is arc degrees per overlay unit, view.polyline(dirs,
// fill) strokes a seam-safe path, and screenOf(dir) gives CSS pixels for hit tests. Categorical sources may carry a named
// palette (legends.js) that replaces the hashed qualitative colours and names each class.

import { colorInto, colorOf, displayRange, drawColorbar, fmt, NO_DATA, styleFor } from "./colormaps.js";
import { planetLook } from "./planets.js";
import { PLATE_CLASSES, plateGraph, SPEED_GRADES } from "./plates.js";
import {
  bicubic, bicubicRgbInto, bilinear, CUBIC_RING, faceXiEtaInto, nearestCell, padPlane, RELIEF_PRESETS,
  padRgbBySide, reliefShade, shorelineGuide, shorelineRgbInto,
} from "./raster.js";
import {
  cellCenterDir, dirToFaceXiEta, dirToLatLon, FACES, faceUvToDir, latLonToDir, netTileFace, planeCell,
  RAD,
} from "./sphere.js";

const BG = [12, 15, 20];
const VOID = [20, 24, 31];
/** Hillshade per elevation plane and preset, so scrubbing back through epochs is instant. */
const SHADE_CACHE = new WeakMap();
/** Shoreline guide per elevation plane. */
const COAST_CACHE = new WeakMap();
/** Plate line widths (CSS px) per speed grade: outer glow and bright core. */
const PLATE_GLOW_W = [4, 5.5, 7.5];
const PLATE_CORE_W = [1.2, 1.6, 2.2];
const PLATE_GLOW_A = [0.16, 0.24, 0.34];
const PLATE_CORE_A = [0.7, 0.88, 1];
/** View-space light of the globe terminator (towards upper left, in front). */
const VIEW_LIGHT = [-0.35, 0.45, 0.82];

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
    this.padded = null;
    this.coast = null;
    this.look = planetLook("earth");
    this.plates = null;
    this.markers = [];
    this.overlays = [];
    this.frame = null;
    this.radiusM = null;
    this.spin = false;
    this.highlight = null;
    this.drag = null;
    this.pending = false;
    this.lowRes = false;
    this.smooth = true;
    this.atmosphere = true;
    this.shade = null;
    this.shadeKey = null;
    this.scratchDir = new Float64Array(3);
    this.scratchFxe = new Float64Array(3);
    this.scratchRgb = new Float64Array(3);
    this.installEvents();
    new ResizeObserver(() => this.requestRender()).observe(canvas);
  }

  /**
   * Sets the plane to draw. src = { values: Float64Array (NaN = no data), faceRes, key, unit,
   * label, kind: continuous | categorical | angle | mask | rgb | relief, isDiff, min, max, note,
   * relief: optional { values: elevation Float64Array, faceRes, preset } for hillshade,
   * shoreline: optional { values: elevation Float64Array, faceRes } guiding true colour }.
   */
  setSource(src) {
    this.source = src;
    this.updateShade();
    this.coast = null;
    if (!src) {
      this.cellRgb = null;
      this.padded = null;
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
    const pal = style.kind === "categorical" && src.palette ? src.palette : null;
    for (let i = 0; i < n; i++) {
      const c = (pal && pal.rgb(src.values[i])) || colorOf(style, src.values[i], lo, hi);
      rgb[i * 3] = c[0];
      rgb[i * 3 + 1] = c[1];
      rgb[i * 3 + 2] = c[2];
    }
    this.cellRgb = rgb;
    // Padded planes for bicubic sampling: values for continuous scalars, colours for true colour.
    this.padded = style.kind === "continuous" ? padPlane(src.values, src.faceRes, 1, CUBIC_RING)
      : style.kind === "rgb" ? padPlane(rgb, src.faceRes, 3, CUBIC_RING) : null;
    const sl = src.shoreline;
    if (style.kind === "rgb" && sl && sl.values && sl.faceRes === src.faceRes && sl.values.length === n) {
      let guide = COAST_CACHE.get(sl.values);
      if (!guide) {
        guide = shorelineGuide(sl.values, sl.faceRes);
        COAST_CACHE.set(sl.values, guide);
      }
      this.coast = guide;
      this.padded = padRgbBySide(rgb, src.faceRes, guide, sl.values);
    }
    drawColorbar(this.colorbar, style, lo, hi);
    this.requestRender();
  }

  /** Recomputes the per-cell hillshade when the relief elevation plane or preset changed. */
  updateShade() {
    const r = this.source && this.source.relief;
    if (!r || !r.values || !r.faceRes || r.values.length !== 6 * r.faceRes * r.faceRes) {
      this.shade = null;
      this.shadeKey = null;
      return;
    }
    const preset = RELIEF_PRESETS[r.preset] || RELIEF_PRESETS.overlay;
    if (this.shadeKey && this.shadeKey.values === r.values && this.shadeKey.preset === preset) return;
    let byPreset = SHADE_CACHE.get(r.values);
    if (!byPreset) {
      byPreset = new Map();
      SHADE_CACHE.set(r.values, byPreset);
    }
    let shade = byPreset.get(preset);
    if (!shade) {
      const k = reliefShade(r.values, r.faceRes, preset);
      shade = { k, padded: padPlane(k, r.faceRes), n: r.faceRes };
      byPreset.set(preset, shade);
    }
    this.shade = shade;
    this.shadeKey = { values: r.values, preset };
  }

  /** Smooth: bicubic sampling of continuous and true-colour planes (discrete planes never). */
  setSmooth(on) {
    this.smooth = !!on;
    this.requestRender();
  }

  /** Atmosphere: limb glow and soft terminator on the globe. */
  setAtmosphere(on) {
    this.atmosphere = !!on;
    this.requestRender();
  }

  /** World whose atmosphere tints the globe limb: a planets.js PLANET_LOOKS key. */
  setPlanet(key) {
    const look = planetLook(key);
    if (look === this.look) return;
    this.look = look;
    this.requestRender();
  }

  /**
   * Plate boundary overlay: { boundary: tectonics.boundary_class values, speed: optional
   * tectonics.speed_m_s values, faceRes }, or null to hide it.
   */
  setPlates(p) {
    const ok = p && p.boundary && p.faceRes && p.boundary.length === 6 * p.faceRes * p.faceRes;
    const speed = ok && p.speed && p.speed.length === p.boundary.length ? p.speed : null;
    this.plates = ok ? plateGraph(p.boundary, p.faceRes, speed) : null;
    this.requestRender();
  }

  /** Legend facts for the HUD. */
  legend() {
    if (!this.source) return null;
    const [a, b] = displayRange(this.style, this.range[0], this.range[1]);
    return {
      style: this.style.name, kind: this.style.kind, lo: a, hi: b,
      dataMin: this.range[0], dataMax: this.range[1], unit: this.source.unit,
    };
  }

  setMode(mode) {
    this.mode = mode;
    this.requestRender();
  }

  /** Adds a vector overlay { draw(ctx, view) } drawn after the plate lines, in order. */
  addOverlay(o) {
    this.overlays.push(o);
    this.requestRender();
    return o;
  }

  /** Planet radius in metres, for overlays that draw geodesic footprints. */
  setRadius(m) {
    this.radiusM = Number.isFinite(m) && m > 0 ? m : null;
  }

  /** CSS pixel position (relative to the canvas) of a direction in the last frame, or null. */
  screenOf(dir) {
    const f = this.frame;
    if (!f) return null;
    const p = this.dirToPixel(dir, f.lay, f.B);
    return p ? [(p[0] * f.step) / f.dpr, (p[1] * f.step) / f.dpr] : null;
  }

  /** Spin: the globe turns slowly eastward until switched off or dragged (v1, key O). */
  setSpin(on) {
    this.spin = !!on;
    if (this.spin && !this.spinTimer) {
      let last = performance.now();
      const tick = (now) => {
        if (!this.spin) {
          this.spinTimer = null;
          return;
        }
        this.lon0 -= ((now - last) / 1000) * 0.18;
        last = now;
        if (this.mode === "globe") this.requestRender();
        this.spinTimer = requestAnimationFrame(tick);
      };
      this.spinTimer = requestAnimationFrame(tick);
    }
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
    this.rasterize(img.data, w, h, lay, B);
    const off = new OffscreenCanvas(w, h);
    off.getContext("2d").putImageData(img, 0, 0);
    // A low-res drag frame is upscaled smoothly only when Smooth is on.
    ctx.imageSmoothingEnabled = this.lowRes && this.smooth;
    ctx.clearRect(0, 0, W, H);
    ctx.drawImage(off, 0, 0, w * step, h * step);
    this.frame = { lay, B, step, dpr };
    ctx.save();
    ctx.scale(step, step);
    this.drawOverlay(ctx, lay, B, step);
    ctx.restore();
    if (this.handlers.onRendered) this.handlers.onRendered({ w, h, step });
  }

  /**
   * Fills a w x h RGBA buffer for the current mode. Allocation-free per pixel: directions,
   * face coordinates and colours go through preallocated scratch arrays.
   */
  rasterize(d, w, h, lay, B) {
    const src = this.source;
    const rgb = this.cellRgb;
    const n = src && rgb ? src.faceRes : 0;
    const style = this.style;
    const kind = n ? style.kind : "";
    // Only continuous scalars and true colour are ever blended; categorical, mask and angle never.
    const padded = this.padded;
    const blend = this.smooth && padded !== null && (kind === "rgb" || kind === "continuous");
    const blendValues = blend && kind === "continuous";
    const coast = blend && !blendValues ? this.coast : null;
    const look = this.look;
    const ATMO = look.limb;
    const limbA = look.limbStrength;
    const lo = this.range ? this.range[0] : 0;
    const hi = this.range ? this.range[1] : 0;
    const sh = this.shade;
    const globe = this.mode === "globe";
    const atmo = globe && this.atmosphere;
    const dir = this.scratchDir;
    const fxe = this.scratchFxe;
    const col = this.scratchRgb;
    const L0 = VIEW_LIGHT[0];
    const L1 = VIEW_LIGHT[1];
    const L2 = VIEW_LIGHT[2];
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const o = (y * w + x) * 4;
        d[o + 3] = 255;
        const hit = this.pixelFaceInto(x + 0.5, y + 0.5, lay, B, dir, fxe);
        if (hit <= 0) {
          const c = hit < 0 ? VOID : BG;
          d[o] = c[0];
          d[o + 1] = c[1];
          d[o + 2] = c[2];
          continue;
        }
        const face = fxe[0];
        const xi = fxe[1];
        const eta = fxe[2];
        if (!n) {
          col[0] = NO_DATA[0];
          col[1] = NO_DATA[1];
          col[2] = NO_DATA[2];
        } else if (blendValues) {
          colorInto(style, bicubic(padded, n, face, xi, eta), lo, hi, col, 0);
        } else if (coast) {
          shorelineRgbInto(padded, coast, n, face, xi, eta, col, 0);
        } else if (blend) {
          bicubicRgbInto(padded, n, face, xi, eta, col, 0);
        } else {
          const c3 = nearestCell(n, face, xi, eta) * 3;
          col[0] = rgb[c3];
          col[1] = rgb[c3 + 1];
          col[2] = rgb[c3 + 2];
        }
        let k = 1;
        if (sh) {
          k = this.smooth ? bilinear(sh.padded, sh.n, face, xi, eta) : sh.k[nearestCell(sh.n, face, xi, eta)];
          if (!Number.isFinite(k)) k = 1;
        }
        let r = col[0] * k;
        let g = col[1] * k;
        let b = col[2] * k;
        if (globe) {
          const px = (x + 0.5 - lay.cx) / lay.r;
          const py = (lay.cy - y - 0.5) / lay.r;
          const pz = Math.sqrt(Math.max(0, 1 - px * px - py * py));
          const ndl = px * L0 + py * L1 + pz * L2;
          if (atmo) {
            // Wrapped Lambert: a soft terminator that never hides the night side's data.
            const lit = Math.max(0, (ndl + 0.3) / 1.3);
            const kk = 0.42 + 0.58 * lit;
            r *= kk;
            g *= kk;
            b *= kk;
            const rim = 1 - pz;
            const a = limbA * rim * rim * rim * (0.35 + 0.65 * lit);
            r += (ATMO[0] - r) * a;
            g += (ATMO[1] - g) * a;
            b += (ATMO[2] - b) * a;
          } else {
            const kk = 0.55 + 0.45 * Math.max(0, ndl);
            r *= kk;
            g *= kk;
            b *= kk;
          }
        }
        d[o] = r;
        d[o + 1] = g;
        d[o + 2] = b;
      }
    }
  }

  /**
   * Face coordinates under pixel (x, y) written to fxe = [face, xi, eta] (dir receives the unit
   * direction where one is computed). Returns 1 on the planet, 0 on background, -1 on a void
   * cross-net tile. Allocation-free.
   */
  pixelFaceInto(x, y, lay, B, dir, fxe) {
    if (this.mode === "globe") {
      const px = (x - lay.cx) / lay.r;
      const py = (lay.cy - y) / lay.r;
      const q = px * px + py * py;
      if (q > 1) return 0;
      const pz = Math.sqrt(1 - q);
      dir[0] = px * B.e[0] + py * B.n[0] + pz * B.f[0];
      dir[1] = px * B.e[1] + py * B.n[1] + pz * B.f[1];
      dir[2] = px * B.e[2] + py * B.n[2] + pz * B.f[2];
      faceXiEtaInto(dir[0], dir[1], dir[2], fxe);
      return 1;
    }
    const u = (x - lay.x0) / lay.mw;
    const v = (y - lay.y0) / lay.mh;
    if (u < 0 || u >= 1 || v < 0 || v >= 1) return 0;
    if (this.mode === "equirect") {
      const lat = (0.5 - v) * Math.PI;
      const lon = (u - 0.5) * 2 * Math.PI;
      const c = Math.cos(lat);
      dir[0] = c * Math.sin(lon);
      dir[1] = Math.sin(lat);
      dir[2] = c * Math.cos(lon);
      faceXiEtaInto(dir[0], dir[1], dir[2], fxe);
      return 1;
    }
    const col = Math.floor(u * 4);
    const row = Math.floor(v * 3);
    const face = netTileFace(col, row);
    if (face < 0) return -1;
    fxe[0] = face;
    fxe[1] = 2 * (u * 4 - col) - 1;
    fxe[2] = 1 - 2 * (v * 3 - row);
    return 1;
  }

  /** Soft atmospheric halo just outside the globe limb, tinted per world (overlay space). */
  drawAtmosphere(ctx, lay) {
    const r = lay.r;
    const outer = r * this.look.haloWidth;
    const g = ctx.createRadialGradient(lay.cx, lay.cy, r * 0.985, lay.cx, lay.cy, outer);
    for (const [at, cr, cg, cb, ca] of this.look.halo) g.addColorStop(at, `rgba(${cr}, ${cg}, ${cb}, ${ca})`);
    ctx.save();
    ctx.beginPath();
    ctx.arc(lay.cx, lay.cy, outer, 0, 2 * Math.PI);
    ctx.arc(lay.cx, lay.cy, r * 0.985, 0, 2 * Math.PI, true);
    ctx.fillStyle = g;
    ctx.fill("evenodd");
    ctx.restore();
  }

  drawOverlay(ctx, lay, B, step) {
    if (this.mode === "globe" && this.atmosphere) this.drawAtmosphere(ctx, lay);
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
    if (this.plates) this.drawPlates(ctx, lay, B, step);
    if (this.overlays.length) {
      const dpr = window.devicePixelRatio || 1;
      const span = this.mode === "globe" ? 2 * lay.r : this.mode === "equirect" ? lay.mw / 2 : lay.mw / 4;
      const view = {
        mode: this.mode,
        px: dpr / step,
        radiusM: this.radiusM,
        // Arc degrees per overlay unit at the map centre: span covers 180 degrees on the globe
        // (its diameter) and the equirect map (half its width), and 90 degrees on a net face.
        degPerUnit: (this.mode === "net" ? 90 : 180) / span,
        project: (d) => this.dirToPixel(d, lay, B),
        // Seam-safe path: a jump longer than a quarter of the map is a wrap or a net gap.
        polyline: (dirs, fill = false) => {
          ctx.beginPath();
          let last = null;
          let pen = false;
          for (const d of dirs) {
            const p = this.dirToPixel(d, lay, B);
            if (!p || (last && Math.hypot(p[0] - last[0], p[1] - last[1]) > span * 0.5)) {
              pen = false;
              last = p;
              if (!p) continue;
            }
            if (pen) ctx.lineTo(p[0], p[1]);
            else ctx.moveTo(p[0], p[1]);
            pen = true;
            last = p;
          }
          if (fill) ctx.fill();
          ctx.stroke();
        },
      };
      for (const o of this.overlays) o.draw(ctx, view);
    }
    if (this.mode === "globe" && !this.atmosphere) {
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

  /**
   * Plate boundaries as glowing vector lines: per class and speed grade, one additive glow pass
   * and one crisp core pass. Links that wrap around the map seam, cross a cross-net gap or turn
   * to the far side of the globe are skipped.
   */
  drawPlates(ctx, lay, B, step) {
    const g = this.plates;
    const count = g.nodes.length;
    if (!count) return;
    const px = new Float64Array(count * 2);
    const vis = new Uint8Array(count);
    const d = [0, 0, 0];
    for (let k = 0; k < count; k++) {
      d[0] = g.dirs[k * 3];
      d[1] = g.dirs[k * 3 + 1];
      d[2] = g.dirs[k * 3 + 2];
      const p = this.dirToPixel(d, lay, B);
      if (!p) continue;
      vis[k] = 1;
      px[k * 2] = p[0];
      px[k * 2 + 1] = p[1];
    }
    // Two neighbouring cell centres are about pi / (2 n) apart; anything much longer on screen
    // is a seam or a net gap.
    const span = this.mode === "globe" ? 2 * lay.r : this.mode === "equirect" ? lay.mw / 2 : lay.mw / 4;
    const maxLen = Math.max(6, (span * 2.5) / g.n);
    const buckets = PLATE_CLASSES.length * SPEED_GRADES;
    const paths = [];
    for (let b = 0; b < buckets; b++) paths.push([]);
    for (let s = 0; s < g.links.length; s += 2) {
      const a = g.links[s];
      const b = g.links[s + 1];
      if (!vis[a] || !vis[b]) continue;
      const x0 = px[a * 2];
      const y0 = px[a * 2 + 1];
      const x1 = px[b * 2];
      const y1 = px[b * 2 + 1];
      if (Math.abs(x1 - x0) + Math.abs(y1 - y0) > maxLen) continue;
      paths[g.cls[a] * SPEED_GRADES + Math.max(g.grade[a], g.grade[b])].push(x0, y0, x1, y1);
    }
    for (const k of g.isolated) {
      if (!vis[k]) continue;
      // A lone boundary cell: a short tick so it still reads as a point on the line.
      const x = px[k * 2];
      const y = px[k * 2 + 1];
      paths[g.cls[k] * SPEED_GRADES + g.grade[k]].push(x - 1.5 / step, y, x + 1.5 / step, y);
    }
    ctx.save();
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    for (const pass of ["glow", "core"]) {
      ctx.globalCompositeOperation = pass === "glow" ? "lighter" : "source-over";
      for (let b = 0; b < buckets; b++) {
        const seg = paths[b];
        if (!seg.length) continue;
        const cls = PLATE_CLASSES[Math.floor(b / SPEED_GRADES)];
        const grade = b % SPEED_GRADES;
        const [r, gg, bb] = cls.rgb;
        const glow = pass === "glow";
        ctx.lineWidth = (glow ? PLATE_GLOW_W[grade] : PLATE_CORE_W[grade]) / step;
        ctx.strokeStyle = `rgba(${r}, ${gg}, ${bb}, ${glow ? PLATE_GLOW_A[grade] : PLATE_CORE_A[grade]})`;
        ctx.setLineDash(!glow && cls.dash ? cls.dash.map((v) => v / step) : []);
        ctx.beginPath();
        for (let s = 0; s < seg.length; s += 4) {
          ctx.moveTo(seg[s], seg[s + 1]);
          ctx.lineTo(seg[s + 2], seg[s + 3]);
        }
        ctx.stroke();
      }
    }
    ctx.restore();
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
    const info = { dir, lat: lat / RAD, lon: lon / RAD, x: clientX - rect.left, y: clientY - rect.top };
    if (this.source) {
      info.cell = planeCell(this.source.faceRes, dir);
      info.value = this.source.values[info.cell];
      info.unit = this.source.unit;
      const pal = this.style && this.style.kind === "categorical" ? this.source.palette : null;
      const label = pal && Number.isFinite(info.value) ? pal.label(info.value) : null;
      info.text = this.source.kind === "mask" ? (info.value ? "mismatch" : "equal")
        : this.style && this.style.kind === "rgb" ? rgbText(info.value)
          : label !== null ? `${label} (code ${Math.round(info.value)})`
            : fmt(info.value, this.source.unit);
    }
    return info;
  }

  installEvents() {
    const c = this.canvas;
    c.addEventListener("pointerdown", (ev) => {
      c.setPointerCapture(ev.pointerId);
      this.drag = { x: ev.clientX, y: ev.clientY, lat0: this.lat0, lon0: this.lon0, moved: false };
      if (this.spin && this.handlers.onSpinStop) this.handlers.onSpinStop();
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

/** Probe text of a packed sRGB cell: rgb(r, g, b) #rrggbb. */
function rgbText(v) {
  if (!Number.isFinite(v)) return "no data";
  const r = (v >>> 16) & 255;
  const g = (v >>> 8) & 255;
  const b = v & 255;
  return `rgb(${r}, ${g}, ${b}) #${((r << 16) | (g << 8) | b).toString(16).padStart(6, "0")}`;
}
