// Planet & Tectonics view: full-bleed WebGL globe or 2D equirectangular map, with a crisp
// 2D overlay for plate velocity arrows, the selection pin, and the atmosphere rim.

import { createProgram, resizeCanvas, mat4, clamp } from './gl.js';

const DEG = Math.PI / 180;
const FOV = 40 * DEG;

const GLOBE_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_pos;
layout(location=1) in vec2 a_uv;
uniform mat4 uMVP, uModel;
out vec2 v_uv; out vec3 v_n;
void main(){ v_uv = a_uv; v_n = mat3(uModel) * normalize(a_pos); gl_Position = uMVP * vec4(a_pos, 1.0); }
`;
const GLOBE_FS = `#version 300 es
precision highp float;
in vec2 v_uv; in vec3 v_n;
uniform sampler2D uTex;
uniform float uHasTex;
out vec4 o;
void main(){
  vec3 n = normalize(v_n);
  vec3 L = normalize(vec3(-0.45, 0.55, 0.75));
  float diff = max(dot(n, L), 0.0);
  vec3 base = uHasTex > 0.5 ? texture(uTex, v_uv).rgb : vec3(0.16, 0.22, 0.3);
  vec3 c = base * (0.62 + 0.5 * diff);
  float rim = pow(1.0 - max(n.z, 0.0), 3.0);
  c = mix(c, vec3(0.55, 0.75, 1.0), rim * 0.35);
  o = vec4(c, 1.0);
}
`;

export class PlanetView {
  constructor(glCanvas, overlay, { onPick, onDrop } = {}) {
    this.canvas = glCanvas;
    this.overlay = overlay;
    this.ctx2d = overlay.getContext('2d');
    this.onPick = onPick || (() => {});
    this.onDrop = onDrop || (() => {});
    const gl = glCanvas.getContext('webgl2', { antialias: true, alpha: true, premultipliedAlpha: false });
    if (!gl) throw new Error('WebGL2 is not available in this browser.');
    this.gl = gl;
    this.mode = 'globe';
    this.lat0 = 15;
    this.lon0 = -20;
    this.dist = 3.1;
    this.map = { zoom: 1, cx: 0, cy: 0 }; // zoom factor, center lon/lat
    this.image = null;
    this.vectors = null;
    this.showVectors = true;
    this.marker = null;
    this.footprint = null;
    this.active = false;
    this.dirty = true;
    this.heights = null;
    this._initGL();
    this._buildSphere(null, 0, 0);
    this._bindInput();
    this._raf = this._raf.bind(this);
    new ResizeObserver(() => this.requestRender()).observe(glCanvas);
  }

  _initGL() {
    const gl = this.gl;
    this.prog = createProgram(gl, GLOBE_VS, GLOBE_FS);
    this.tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.REPEAT);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    this.vao = gl.createVertexArray();
    this.vbo = gl.createBuffer();
    this.ibo = gl.createBuffer();
  }

  _buildSphere(heights, hw, hh) {
    const gl = this.gl;
    const NX = 256, NY = 128;
    const v = new Float32Array((NX + 1) * (NY + 1) * 5);
    let o = 0;
    for (let j = 0; j <= NY; j++) {
      const lat = 90 - (j / NY) * 180;
      for (let i = 0; i <= NX; i++) {
        const lon = -180 + (i / NX) * 360;
        let r = 1;
        if (heights) {
          const hx = Math.min(hw - 1, Math.floor((i / NX) * hw));
          const hy = Math.min(hh - 1, Math.floor((j / NY) * hh));
          const e = heights[hy * hw + hx];
          r = 1 + clamp(e, -11000, 11000) * (e > 0 ? 0.0000042 : 0.0000016);
        }
        const cl = Math.cos(lat * DEG);
        v[o++] = r * cl * Math.sin(lon * DEG);
        v[o++] = r * Math.sin(lat * DEG);
        v[o++] = r * cl * Math.cos(lon * DEG);
        v[o++] = i / NX;
        v[o++] = j / NY;
      }
    }
    if (!this.indexCount) {
      const idx = new Uint32Array(NX * NY * 6);
      let k = 0;
      for (let j = 0; j < NY; j++) {
        for (let i = 0; i < NX; i++) {
          const a = j * (NX + 1) + i, b = a + NX + 1;
          idx[k++] = a; idx[k++] = b; idx[k++] = a + 1;
          idx[k++] = a + 1; idx[k++] = b; idx[k++] = b + 1;
        }
      }
      gl.bindVertexArray(this.vao);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, this.ibo);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, idx, gl.STATIC_DRAW);
      this.indexCount = idx.length;
    }
    gl.bindVertexArray(this.vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.vbo);
    gl.bufferData(gl.ARRAY_BUFFER, v, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 20, 0);
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 2, gl.FLOAT, false, 20, 12);
    gl.bindVertexArray(null);
  }

  // ------------------------------------------------------------ public
  setActive(on) {
    this.active = on;
    if (on) this.requestRender();
  }
  setMode(m) { this.mode = m; this.requestRender(); }
  setImage(img) {
    this.image = img;
    const gl = this.gl;
    gl.bindTexture(gl.TEXTURE_2D, this.tex);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img);
    gl.generateMipmap(gl.TEXTURE_2D);
    this.hasTex = true;
    this.requestRender();
  }
  setHeights(f32, w, h) {
    this.heights = f32;
    this._buildSphere(f32, w, h);
    this.requestRender();
  }
  setVectors(list) { this.vectors = list; this.requestRender(); }
  setShowVectors(b) { this.showVectors = b; this.requestRender(); }
  setMarker(m) { this.marker = m; this.requestRender(); }
  setFootprint(f) { this.footprint = f; this.requestRender(); }
  focus(lat, lon) {
    this.lat0 = clamp(lat, -80, 80);
    this.lon0 = lon;
    this.map.cx = lon;
    this.map.cy = clamp(lat, -60, 60);
    this.requestRender();
  }
  requestRender() {
    this.dirty = true;
    if (this.active && !this._pending) {
      this._pending = true;
      requestAnimationFrame(this._raf);
    }
  }
  dispose() {
    const gl = this.gl;
    gl.deleteTexture(this.tex);
    gl.deleteBuffer(this.vbo);
    gl.deleteBuffer(this.ibo);
    gl.deleteVertexArray(this.vao);
  }

  // ------------------------------------------------------------ projection
  _rot(x, y, z) {
    // Ry(-lon0) then Rx(lat0)
    const a = -this.lon0 * DEG, b = this.lat0 * DEG;
    const x1 = x * Math.cos(a) + z * Math.sin(a);
    const z1 = -x * Math.sin(a) + z * Math.cos(a);
    const y2 = y * Math.cos(b) - z1 * Math.sin(b);
    const z2 = y * Math.sin(b) + z1 * Math.cos(b);
    return [x1, y2, z2];
  }
  _unrot(x, y, z) {
    const b = -this.lat0 * DEG, a = this.lon0 * DEG;
    const y1 = y * Math.cos(b) - z * Math.sin(b);
    const z1 = y * Math.sin(b) + z * Math.cos(b);
    const x2 = x * Math.cos(a) + z1 * Math.sin(a);
    const z2 = -x * Math.sin(a) + z1 * Math.cos(a);
    return [x2, y1, z2];
  }
  _cssSize() {
    return [this.overlay.clientWidth, this.overlay.clientHeight];
  }
  _mapRect() {
    const [w, h] = this._cssSize();
    const base = Math.min(w / 360, h / 180);
    const s = base * this.map.zoom; // px per degree
    return { s, ox: w / 2 - this.map.cx * s, oy: h / 2 + this.map.cy * s, w, h };
  }
  // Returns [sx, sy] in CSS px, or null if hidden.
  project(lat, lon) {
    const [w, h] = this._cssSize();
    if (this.mode === 'map') {
      const r = this._mapRect();
      return [r.ox + lon * r.s, r.oy - lat * r.s];
    }
    const cl = Math.cos(lat * DEG);
    const [x, y, z] = this._rot(cl * Math.sin(lon * DEG), Math.sin(lat * DEG), cl * Math.cos(lon * DEG));
    if (z < 1 / this.dist + 0.02) return null;
    const f = h / 2 / Math.tan(FOV / 2);
    const dz = this.dist - z;
    return [w / 2 + (x / dz) * f, h / 2 - (y / dz) * f];
  }
  unproject(sx, sy) {
    const [w, h] = this._cssSize();
    if (this.mode === 'map') {
      const r = this._mapRect();
      const lon = (sx - r.ox) / r.s, lat = (r.oy - sy) / r.s;
      if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return null;
      return { lat, lon };
    }
    const f = h / 2 / Math.tan(FOV / 2);
    const dx = (sx - w / 2) / f, dy = -(sy - h / 2) / f;
    const len = Math.hypot(dx, dy, 1);
    const d = [dx / len, dy / len, -1 / len];
    const o = [0, 0, this.dist];
    const bq = o[2] * d[2];
    const c = this.dist * this.dist - 1;
    const disc = bq * bq - c;
    if (disc < 0) return null;
    const t = -bq - Math.sqrt(disc);
    const p = [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t];
    const [x, y, z] = this._unrot(p[0], p[1], p[2]);
    return { lat: Math.asin(clamp(y, -1, 1)) / DEG, lon: Math.atan2(x, z) / DEG };
  }

  // ------------------------------------------------------------ input
  _bindInput() {
    const el = this.overlay;
    let down = null, moved = 0;
    const ptrs = new Map();
    let pinch = 0;
    el.addEventListener('pointerdown', (e) => {
      el.setPointerCapture(e.pointerId);
      ptrs.set(e.pointerId, [e.clientX, e.clientY]);
      down = [e.clientX, e.clientY];
      moved = 0;
      if (ptrs.size === 2) {
        const [a, b] = [...ptrs.values()];
        pinch = Math.hypot(a[0] - b[0], a[1] - b[1]);
      }
    });
    el.addEventListener('pointermove', (e) => {
      if (!ptrs.has(e.pointerId)) return;
      const prev = ptrs.get(e.pointerId);
      const dx = e.clientX - prev[0], dy = e.clientY - prev[1];
      ptrs.set(e.pointerId, [e.clientX, e.clientY]);
      moved += Math.abs(dx) + Math.abs(dy);
      if (ptrs.size === 2) {
        const [a, b] = [...ptrs.values()];
        const d = Math.hypot(a[0] - b[0], a[1] - b[1]);
        if (pinch) this._zoom(pinch / d);
        pinch = d;
        return;
      }
      if (this.mode === 'globe') {
        const k = (0.25 * this.dist) / 3;
        this.lon0 -= dx * k;
        this.lat0 = clamp(this.lat0 + dy * k, -85, 85);
      } else {
        const r = this._mapRect();
        this.map.cx -= dx / r.s;
        this.map.cy += dy / r.s;
        this._clampMap();
      }
      this.requestRender();
    });
    const up = (e) => {
      ptrs.delete(e.pointerId);
      if (!ptrs.size) pinch = 0;
      if (down && moved < 5 && e.type === 'pointerup') {
        const rect = el.getBoundingClientRect();
        const sx = e.clientX - rect.left, sy = e.clientY - rect.top;
        const ll = this.unproject(sx, sy);
        if (ll) this.onPick(ll.lat, ll.lon, sx, sy);
      }
      down = null;
    };
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
    el.addEventListener('dblclick', (e) => {
      const rect = el.getBoundingClientRect();
      const ll = this.unproject(e.clientX - rect.left, e.clientY - rect.top);
      if (ll) this.onDrop(ll.lat, ll.lon);
    });
    el.addEventListener('wheel', (e) => {
      e.preventDefault();
      this._zoom(Math.exp(e.deltaY * 0.0012), e);
    }, { passive: false });
  }
  _zoom(f, e) {
    if (this.mode === 'globe') {
      this.userZoomed = true;
      this.dist = clamp(1 + (this.dist - 1) * f, 1.25, 7);
    } else {
      let before = null;
      if (e) {
        const rect = this.overlay.getBoundingClientRect();
        before = [e.clientX - rect.left, e.clientY - rect.top];
      }
      const r0 = this._mapRect();
      const ll = before ? [(before[0] - r0.ox) / r0.s, (r0.oy - before[1]) / r0.s] : null;
      this.map.zoom = clamp(this.map.zoom / f, 1, 12);
      if (ll) {
        const r1 = this._mapRect();
        this.map.cx += ll[0] - (before[0] - r1.ox) / r1.s;
        this.map.cy += ll[1] - (r1.oy - before[1]) / r1.s;
      }
      this._clampMap();
    }
    this.requestRender();
  }
  _clampMap() {
    const [w, h] = this._cssSize();
    const r = this._mapRect();
    const hw = w / 2 / r.s, hh = h / 2 / r.s;
    this.map.cx = hw >= 180 ? 0 : clamp(this.map.cx, -180 + hw, 180 - hw);
    this.map.cy = hh >= 90 ? 0 : clamp(this.map.cy, -90 + hh, 90 - hh);
  }

  // ------------------------------------------------------------ render
  _raf() {
    this._pending = false;
    if (!this.active || !this.dirty) return;
    this.dirty = false;
    this._render();
  }

  _render() {
    const gl = this.gl;
    resizeCanvas(this.canvas);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const [cw, ch] = this._cssSize();
    if (this.overlay.width !== Math.round(cw * dpr) || this.overlay.height !== Math.round(ch * dpr)) {
      this.overlay.width = Math.round(cw * dpr);
      this.overlay.height = Math.round(ch * dpr);
    }
    const W = this.canvas.width, H = this.canvas.height;
    gl.viewport(0, 0, W, H);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    const c = this.ctx2d;
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.clearRect(0, 0, cw, ch);

    if (this.mode === 'globe') {
      if (!this.userZoomed) {
        // fit the globe to ~84% of the shorter side, leaving room for the bars
        const f = ch / 2 / Math.tan(FOV / 2);
        const r = 0.4 * Math.min(cw, ch - 40);
        this.dist = clamp(Math.sqrt((f / Math.max(r, 40)) ** 2 + 1), 1.4, 7);
      }
      const proj = mat4.perspective(mat4.create(), FOV, W / H, 0.05, 20);
      const view = mat4.lookAt(mat4.create(), [0, 0, this.dist], [0, 0, 0], [0, 1, 0]);
      const model = this._modelMatrix();
      const mvp = mat4.multiply(mat4.create(), proj, mat4.multiply(mat4.create(), view, model));
      gl.enable(gl.DEPTH_TEST);
      const p = this.prog;
      gl.useProgram(p.program);
      gl.uniformMatrix4fv(p.u.uMVP, false, mvp);
      gl.uniformMatrix4fv(p.u.uModel, false, model);
      gl.uniform1f(p.u.uHasTex, this.hasTex ? 1 : 0);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, this.tex);
      gl.uniform1i(p.u.uTex, 0);
      gl.bindVertexArray(this.vao);
      gl.drawElements(gl.TRIANGLES, this.indexCount, gl.UNSIGNED_INT, 0);
      gl.bindVertexArray(null);
      this._drawHalo(c, cw, ch);
      this._drawGraticule(c);
    } else if (this.image) {
      this._clampMap();
      const r = this._mapRect();
      c.imageSmoothingEnabled = true;
      c.imageSmoothingQuality = 'high';
      c.drawImage(this.image, r.ox - 180 * r.s, r.oy - 90 * r.s, 360 * r.s, 180 * r.s);
      c.strokeStyle = 'rgba(255,255,255,0.25)';
      c.lineWidth = 1;
      c.strokeRect(r.ox - 180 * r.s + 0.5, r.oy - 90 * r.s + 0.5, 360 * r.s - 1, 180 * r.s - 1);
      this._drawGraticule(c);
    }
    if (this.showVectors && this.vectors) this._drawVectors(c);
    if (this.footprint) this._drawFootprint(c);
    if (this.marker) this._drawMarker(c);
  }

  _modelMatrix() {
    const a = -this.lon0 * DEG, b = this.lat0 * DEG;
    const ry = mat4.create();
    ry[0] = Math.cos(a); ry[2] = -Math.sin(a); ry[8] = Math.sin(a); ry[10] = Math.cos(a);
    const rx = mat4.create();
    rx[5] = Math.cos(b); rx[6] = Math.sin(b); rx[9] = -Math.sin(b); rx[10] = Math.cos(b);
    return mat4.multiply(mat4.create(), rx, ry);
  }

  _drawHalo(c, w, h) {
    const f = h / 2 / Math.tan(FOV / 2);
    const r = f / Math.sqrt(this.dist * this.dist - 1);
    const g = c.createRadialGradient(w / 2, h / 2, r * 0.985, w / 2, h / 2, r * 1.12);
    g.addColorStop(0, 'rgba(150,200,255,0.55)');
    g.addColorStop(0.25, 'rgba(110,170,255,0.22)');
    g.addColorStop(1, 'rgba(80,140,255,0)');
    c.fillStyle = g;
    c.beginPath();
    c.arc(w / 2, h / 2, r * 1.12, 0, Math.PI * 2);
    c.arc(w / 2, h / 2, r * 0.985, 0, Math.PI * 2, true);
    c.fill();
  }

  _drawGraticule(c) {
    c.save();
    c.strokeStyle = 'rgba(255,255,255,0.10)';
    c.lineWidth = 1;
    const line = (pts) => {
      c.beginPath();
      let pen = false;
      for (const [lat, lon] of pts) {
        const p = this.project(lat, lon);
        if (!p) { pen = false; continue; }
        if (pen) c.lineTo(p[0], p[1]); else c.moveTo(p[0], p[1]);
        pen = true;
      }
      c.stroke();
    };
    for (let lat = -60; lat <= 60; lat += 30) {
      const pts = [];
      for (let lon = -180; lon <= 180; lon += 4) pts.push([lat, lon]);
      line(pts);
    }
    for (let lon = -180; lon < 180; lon += 30) {
      const pts = [];
      for (let lat = -88; lat <= 88; lat += 4) pts.push([lat, lon]);
      line(pts);
    }
    c.restore();
  }

  _drawVectors(c) {
    const vs = this.vectors;
    const scaleDeg = this.mode === 'map' ? 1.15 : 1.0; // degrees per cm/yr
    c.save();
    c.lineCap = 'round';
    c.lineJoin = 'round';
    for (const v of vs) {
      const a = this.project(v.lat, v.lon);
      if (!a) continue;
      const cl = Math.max(0.15, Math.cos(v.lat * DEG));
      const tLat = clamp(v.lat + v.vn_cm_yr * scaleDeg, -89, 89);
      const tLon = v.lon + (v.ve_cm_yr * scaleDeg) / cl;
      let b = this.project(tLat, tLon);
      if (!b) continue;
      if (this.mode === 'map' && Math.abs(tLon) > 180) continue;
      let dx = b[0] - a[0], dy = b[1] - a[1];
      let len = Math.hypot(dx, dy);
      if (len < 1.5) continue;
      if (len > 90) { dx *= 90 / len; dy *= 90 / len; b = [a[0] + dx, a[1] + dy]; len = 90; }
      const ux = dx / len, uy = dy / len;
      const head = Math.min(9, 3.5 + len * 0.28);
      const col = v.div_per_myr > 0.02 ? '#ffb4a2' : v.div_per_myr < -0.02 ? '#a8e4ff' : '#ffffff';
      for (const pass of [0, 1]) {
        c.strokeStyle = pass ? col : 'rgba(10,14,22,0.55)';
        c.fillStyle = c.strokeStyle;
        c.lineWidth = pass ? 1.6 : 3.4;
        c.beginPath();
        c.moveTo(a[0], a[1]);
        c.lineTo(b[0] - ux * head * 0.6, b[1] - uy * head * 0.6);
        c.stroke();
        c.beginPath();
        c.moveTo(b[0], b[1]);
        c.lineTo(b[0] - ux * head - uy * head * 0.55, b[1] - uy * head + ux * head * 0.55);
        c.lineTo(b[0] - ux * head + uy * head * 0.55, b[1] - uy * head - ux * head * 0.55);
        c.closePath();
        if (pass) c.fill(); else { c.lineWidth = 2; c.stroke(); }
      }
      c.fillStyle = 'rgba(255,255,255,0.75)';
      c.beginPath();
      c.arc(a[0], a[1], 1.4, 0, Math.PI * 2);
      c.fill();
    }
    c.restore();
  }

  _drawMarker(c) {
    const p = this.project(this.marker.lat, this.marker.lon);
    if (!p) return;
    c.save();
    c.strokeStyle = 'rgba(0,0,0,0.5)';
    c.lineWidth = 4;
    c.beginPath(); c.arc(p[0], p[1], 7, 0, Math.PI * 2); c.stroke();
    c.strokeStyle = '#ffd36b';
    c.lineWidth = 2;
    c.beginPath(); c.arc(p[0], p[1], 7, 0, Math.PI * 2); c.stroke();
    c.fillStyle = '#ffd36b';
    c.beginPath(); c.arc(p[0], p[1], 2, 0, Math.PI * 2); c.fill();
    c.restore();
  }

  _drawFootprint(c) {
    const { lat, lon, halfDeg } = this.footprint;
    const cl = Math.max(0.1, Math.cos(lat * DEG));
    const pts = [];
    const n = 8;
    for (let i = 0; i <= n * 4; i++) {
      const side = Math.floor(i / n) % 4, t = (i % n) / n;
      let dLat, dLon;
      if (side === 0) { dLat = halfDeg; dLon = -halfDeg + 2 * halfDeg * t; }
      else if (side === 1) { dLat = halfDeg - 2 * halfDeg * t; dLon = halfDeg; }
      else if (side === 2) { dLat = -halfDeg; dLon = halfDeg - 2 * halfDeg * t; }
      else { dLat = -halfDeg + 2 * halfDeg * t; dLon = -halfDeg; }
      pts.push(this.project(lat + dLat, lon + dLon / cl));
    }
    if (pts.some((p) => !p)) return;
    c.save();
    c.strokeStyle = 'rgba(255,211,107,0.95)';
    c.lineWidth = 1.5;
    c.beginPath();
    pts.forEach((p, i) => (i ? c.lineTo(p[0], p[1]) : c.moveTo(p[0], p[1])));
    c.stroke();
    c.restore();
  }
}
