/* Deep Time V2 Studio: WebGL globe (textured, displaced sphere, sunlight, Rayleigh rim, starfield)
 * and the analytic camera shared with the 2D overlay for projection and ray picking. */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = DT.util;
  const D2R = Math.PI / 180;
  const FOV = 34 * D2R;

  /* ------------------------------------------------------------------ camera */
  /** Camera at (0,0,D) looking down -z; the planet (unit sphere) is rotated so (lat,lon) faces the camera. */
  class GlobeCamera {
    constructor() {
      this.R = [1, 0, 0, 0, 1, 0, 0, 0, 1];
      this.D = 3.8;
      this.f = 500;
      this.cx = 0;
      this.cy = 0;
      this.w = 1;
      this.h = 1;
    }
    static distForZoom(zoom) {
      return 1 + 2.8 / zoom;
    }
    update(view) {
      const p = view.lat * D2R, l = view.lon * D2R;
      const c1 = Math.cos(p), s1 = Math.sin(p), c2 = Math.cos(l), s2 = -Math.sin(l);
      // R = Rx(lat) * Ry(-lon), row-major
      this.R = [c2, 0, s2, s1 * s2, c1, -s1 * c2, -c1 * s2, s1, c1 * c2];
      this.D = GlobeCamera.distForZoom(view.zoom);
      this.w = view.w;
      this.h = view.h;
      this.cx = view.cx != null ? view.cx : view.w / 2;
      this.cy = view.cy != null ? view.cy : view.h / 2;
      this.f = view.h / 2 / Math.tan(FOV / 2);
      return this;
    }
    rot(v) {
      const R = this.R;
      return [R[0] * v[0] + R[1] * v[1] + R[2] * v[2], R[3] * v[0] + R[4] * v[1] + R[5] * v[2], R[6] * v[0] + R[7] * v[1] + R[8] * v[2]];
    }
    unrot(v) {
      const R = this.R;
      return [R[0] * v[0] + R[3] * v[1] + R[6] * v[2], R[1] * v[0] + R[4] * v[1] + R[7] * v[2], R[2] * v[0] + R[5] * v[1] + R[8] * v[2]];
    }
    /** Screen position of a surface point (alt as fraction of radius). vis=false when behind the limb. */
    project(lat, lon, alt = 0) {
      const v = this.rot(U.toVec(lat, lon));
      const s = 1 + alt;
      const x = v[0] * s, y = v[1] * s, z = v[2] * s;
      const zc = this.D - z;
      return {
        x: this.cx + (this.f * x) / zc,
        y: this.cy - (this.f * y) / zc,
        vis: v[2] > 1 / this.D - 0.002,
        facing: v[2] - 1 / this.D,
      };
    }
    /** Ray-sphere pick, returns {lat, lon} or null for space. */
    unproject(px, py) {
      let dx = (px - this.cx) / this.f, dy = -(py - this.cy) / this.f, dz = -1;
      const n = Math.hypot(dx, dy, dz);
      dx /= n;
      dy /= n;
      dz /= n;
      const b = this.D * dz;
      const disc = b * b - (this.D * this.D - 1);
      if (disc < 0) return null;
      const t = -b - Math.sqrt(disc);
      const p = [dx * t, dy * t, this.D + dz * t];
      return U.toLatLon(this.unrot(p));
    }
    /** Screen radius of the planet disc, for hit tests and layout. */
    discRadius() {
      return (this.f * 1) / Math.sqrt(this.D * this.D - 1);
    }
  }
  DT.GlobeCamera = GlobeCamera;

  /* ------------------------------------------------------------------ matrices (column-major) */
  function perspective(fovy, aspect, near, far) {
    const f = 1 / Math.tan(fovy / 2), nf = 1 / (near - far);
    return [f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) * nf, -1, 0, 0, 2 * far * near * nf, 0];
  }
  function mul(a, b) {
    const o = new Array(16);
    for (let c = 0; c < 4; c++)
      for (let r = 0; r < 4; r++) {
        let s = 0;
        for (let k = 0; k < 4; k++) s += a[k * 4 + r] * b[c * 4 + k];
        o[c * 4 + r] = s;
      }
    return o;
  }
  function rot4(R) {
    return [R[0], R[3], R[6], 0, R[1], R[4], R[7], 0, R[2], R[5], R[8], 0, 0, 0, 0, 1];
  }

  /* ------------------------------------------------------------------ shaders */
  const VS_GLOBE = `
attribute vec3 a_pos; attribute vec3 a_nrm; attribute vec2 a_uv; attribute float a_elev;
uniform mat4 u_mvp; uniform mat3 u_rot;
varying vec2 v_uv; varying vec3 v_nrm; varying vec3 v_pos; varying float v_elev;
void main(){
  v_uv = a_uv; v_nrm = u_rot * a_nrm; v_pos = u_rot * a_pos; v_elev = a_elev;
  gl_Position = u_mvp * vec4(a_pos, 1.0);
}`;
  const FS_GLOBE = `
precision highp float;
uniform sampler2D u_texA; uniform sampler2D u_texB; uniform float u_mix; uniform float u_hasTex;
uniform vec3 u_sun; uniform vec3 u_cam; uniform float u_ambient; uniform float u_light; uniform float u_ocean;
varying vec2 v_uv; varying vec3 v_nrm; varying vec3 v_pos; varying float v_elev;
void main(){
  vec3 n = normalize(v_nrm);
  vec3 V = normalize(u_cam - v_pos);
  vec3 base;
  if (u_hasTex > 0.5) {
    base = mix(texture2D(u_texA, v_uv).rgb, texture2D(u_texB, v_uv).rgb, u_mix);
  } else {
    // placeholder planet: obsidian sphere with a faint holographic graticule
    float lat = (0.5 - v_uv.y) * 180.0, lon = v_uv.x * 360.0;
    float gx = abs(fract(lon / 15.0 + 0.5) - 0.5) * 15.0, gy = abs(fract(lat / 15.0 + 0.5) - 0.5) * 15.0;
    float g = 1.0 - smoothstep(0.0, 0.35, min(gx, gy));
    base = vec3(0.045, 0.06, 0.08) + g * vec3(0.10, 0.32, 0.40);
  }
  float ndl = dot(n, u_sun);
  float diff = smoothstep(-0.22, 0.85, ndl);
  float lightK = mix(1.0, mix(u_ambient, 1.08, diff), u_light);
  vec3 col = base * lightK;
  // specular glint on open water
  float ocean = u_ocean * (1.0 - smoothstep(-40.0, 0.0, v_elev));
  vec3 H = normalize(u_sun + V);
  col += pow(max(dot(n, H), 0.0), 70.0) * 0.38 * ocean * step(0.0, ndl) * u_light * vec3(1.0, 0.94, 0.82);
  // Rayleigh-tinted limb
  float rim = pow(1.0 - max(dot(n, V), 0.0), 2.6);
  col += rim * vec3(0.28, 0.55, 1.0) * 0.42 * (0.25 + 0.75 * diff);
  // night-side cool cast
  col = mix(col, col * vec3(0.78, 0.86, 1.08), (1.0 - diff) * u_light * 0.6);
  gl_FragColor = vec4(col, 1.0);
}`;
  const VS_QUAD = `attribute vec2 a_p; void main(){ gl_Position = vec4(a_p, 0.0, 1.0); }`;
  const FS_ATMO = `
precision highp float;
uniform vec2 u_center; uniform float u_f; uniform float u_D; uniform vec3 u_sun; uniform float u_strength;
void main(){
  vec3 dir = normalize(vec3((gl_FragCoord.x - u_center.x) / u_f, (gl_FragCoord.y - u_center.y) / u_f, -1.0));
  vec3 o = vec3(0.0, 0.0, u_D);
  float b = dot(o, dir);
  float r = sqrt(max(dot(o, o) - b * b, 0.0));
  vec3 p = normalize(o - b * dir);
  float sunK = 0.18 + 0.82 * smoothstep(-0.45, 0.65, dot(p, u_sun));
  float H = 0.085;
  float g;
  if (r >= 1.0) { float t = clamp(1.0 - (r - 1.0) / H, 0.0, 1.0); g = t * t * t * 0.95; }
  else { g = pow(r, 18.0) * 0.55; }
  vec3 c = mix(vec3(0.16, 0.38, 0.95), vec3(0.55, 0.82, 1.0), clamp(g * 1.3, 0.0, 1.0));
  float a = g * sunK * u_strength;
  gl_FragColor = vec4(c * a, a);
}`;
  const VS_STAR = `
attribute vec3 a_dir; attribute float a_mag; uniform mat4 u_vp; uniform float u_dpr;
varying float v_mag;
void main(){ v_mag = a_mag; gl_Position = u_vp * vec4(a_dir * 50.0, 1.0); gl_PointSize = (0.6 + a_mag * 1.9) * u_dpr; }`;
  const FS_STAR = `
precision mediump float; varying float v_mag; uniform float u_alpha;
void main(){ vec2 d = gl_PointCoord - 0.5; float a = smoothstep(0.5, 0.0, length(d)) * (0.25 + 0.75 * v_mag) * u_alpha;
  gl_FragColor = vec4(vec3(0.82, 0.88, 1.0) * a, a); }`;

  function compile(gl, type, src) {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error('shader: ' + gl.getShaderInfoLog(s));
    return s;
  }
  function program(gl, vs, fs) {
    const p = gl.createProgram();
    gl.attachShader(p, compile(gl, gl.VERTEX_SHADER, vs));
    gl.attachShader(p, compile(gl, gl.FRAGMENT_SHADER, fs));
    gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error('link: ' + gl.getProgramInfoLog(p));
    const info = { p, a: {}, u: {} };
    const na = gl.getProgramParameter(p, gl.ACTIVE_ATTRIBUTES);
    for (let i = 0; i < na; i++) {
      const n = gl.getActiveAttrib(p, i).name;
      info.a[n] = gl.getAttribLocation(p, n);
    }
    const nu = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS);
    for (let i = 0; i < nu; i++) {
      const n = gl.getActiveUniform(p, i).name;
      info.u[n] = gl.getUniformLocation(p, n);
    }
    return info;
  }

  /* ------------------------------------------------------------------ renderer */
  const SX = 256, SY = 128;

  class GlobeRenderer {
    static supported() {
      try {
        const c = document.createElement('canvas');
        return !!(c.getContext('webgl') || c.getContext('experimental-webgl'));
      } catch (e) {
        return false;
      }
    }

    constructor(canvas) {
      this.canvas = canvas;
      this.mix = 1;
      this.mixStart = 0;
      this.hasTex = false;
      this.lastImage = null;
      this.height = null;
      this.exag = 30;
      this.radiusM = 6371000;
      this.opts = { atmosphere: true, stars: true, light: true, ambient: 0.34, ocean: 1 };
      this.lost = false;
      canvas.addEventListener('webglcontextlost', (e) => {
        e.preventDefault();
        this.lost = true;
      });
      canvas.addEventListener('webglcontextrestored', () => {
        this.lost = false;
        this._init();
        if (this.lastImage) this.setImage(this.lastImage, true);
        if (this.height) this._updateGeometry();
      });
      this._init();
    }

    _init() {
      const gl = (this.gl =
        this.canvas.getContext('webgl', { antialias: true, alpha: true, premultipliedAlpha: true, preserveDrawingBuffer: false }) ||
        this.canvas.getContext('experimental-webgl'));
      if (!gl) throw new Error('WebGL unavailable');
      this.pGlobe = program(gl, VS_GLOBE, FS_GLOBE);
      this.pAtmo = program(gl, VS_QUAD, FS_ATMO);
      this.pStar = program(gl, VS_STAR, FS_STAR);
      this.aniso = gl.getExtension('EXT_texture_filter_anisotropic') || gl.getExtension('WEBKIT_EXT_texture_filter_anisotropic');
      this._buildMesh();
      this._buildStars();
      this.quad = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, this.quad);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]), gl.STATIC_DRAW);
      this.texA = this._makeTex();
      this.texB = this._makeTex();
    }

    _makeTex() {
      const gl = this.gl;
      const t = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, t);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([12, 16, 22, 255]));
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      return t;
    }

    _buildMesh() {
      const gl = this.gl;
      const nv = (SX + 1) * (SY + 1);
      this.dirs = new Float32Array(nv * 3);
      const uv = new Float32Array(nv * 2);
      let k = 0;
      for (let j = 0; j <= SY; j++) {
        const lat = 90 - (180 * j) / SY;
        for (let i = 0; i <= SX; i++) {
          const lon = -180 + (360 * i) / SX;
          const v = U.toVec(lat, lon);
          this.dirs[k * 3] = v[0];
          this.dirs[k * 3 + 1] = v[1];
          this.dirs[k * 3 + 2] = v[2];
          uv[k * 2] = i / SX;
          uv[k * 2 + 1] = j / SY;
          k++;
        }
      }
      const idx = new Uint16Array(SX * SY * 6);
      k = 0;
      for (let j = 0; j < SY; j++)
        for (let i = 0; i < SX; i++) {
          const a = j * (SX + 1) + i, b = a + 1, c = a + SX + 1, d = c + 1;
          idx[k++] = a;
          idx[k++] = c;
          idx[k++] = b;
          idx[k++] = b;
          idx[k++] = c;
          idx[k++] = d;
        }
      this.nIdx = idx.length;
      this.bPos = gl.createBuffer();
      this.bNrm = gl.createBuffer();
      this.bElev = gl.createBuffer();
      this.bUv = gl.createBuffer();
      this.bIdx = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bUv);
      gl.bufferData(gl.ARRAY_BUFFER, uv, gl.STATIC_DRAW);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, this.bIdx);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, idx, gl.STATIC_DRAW);
      this._updateGeometry();
    }

    /** Recompute displaced positions, normals and per-vertex elevation from the heightmap (CPU, ~33k verts). */
    _updateGeometry() {
      const gl = this.gl;
      const nv = (SX + 1) * (SY + 1);
      const pos = new Float32Array(nv * 3);
      const nrm = new Float32Array(nv * 3);
      const elev = new Float32Array(nv);
      const hm = this.height;
      const k = hm ? this.exag / this.radiusM : 0;
      for (let j = 0, v = 0; j <= SY; j++) {
        for (let i = 0; i <= SX; i++, v++) {
          let e = 0;
          if (hm) e = this._sampleHeight(i / SX, j / SY);
          elev[v] = hm ? e : 1;
          const r = 1 + k * Math.max(e, 0);
          pos[v * 3] = this.dirs[v * 3] * r;
          pos[v * 3 + 1] = this.dirs[v * 3 + 1] * r;
          pos[v * 3 + 2] = this.dirs[v * 3 + 2] * r;
        }
      }
      if (hm && k > 0) {
        const at = (i, j) => ((j * (SX + 1) + i) * 3);
        for (let j = 0; j <= SY; j++) {
          for (let i = 0; i <= SX; i++) {
            const v = j * (SX + 1) + i;
            if (j === 0 || j === SY) {
              nrm.set(this.dirs.subarray(v * 3, v * 3 + 3), v * 3);
              continue;
            }
            const iw = i === 0 ? SX - 1 : i - 1, ie = i === SX ? 1 : i + 1;
            const pe = at(ie, j), pw = at(iw, j), pn = at(i, j - 1), ps = at(i, j + 1);
            const ex = pos[pe] - pos[pw], ey = pos[pe + 1] - pos[pw + 1], ez = pos[pe + 2] - pos[pw + 2];
            const nx = pos[pn] - pos[ps], ny = pos[pn + 1] - pos[ps + 1], nz = pos[pn + 2] - pos[ps + 2];
            let cx = ey * nz - ez * ny, cy = ez * nx - ex * nz, cz = ex * ny - ey * nx;
            const L = Math.hypot(cx, cy, cz) || 1;
            nrm[v * 3] = cx / L;
            nrm[v * 3 + 1] = cy / L;
            nrm[v * 3 + 2] = cz / L;
          }
        }
      } else nrm.set(this.dirs);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bPos);
      gl.bufferData(gl.ARRAY_BUFFER, pos, gl.DYNAMIC_DRAW);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bNrm);
      gl.bufferData(gl.ARRAY_BUFFER, nrm, gl.DYNAMIC_DRAW);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bElev);
      gl.bufferData(gl.ARRAY_BUFFER, elev, gl.DYNAMIC_DRAW);
    }

    _sampleHeight(u, v) {
      const { data, w, h } = this.height;
      const x = u * w - 0.5, y = U.clamp(v * h - 0.5, 0, h - 1);
      const x0 = Math.floor(x), y0 = Math.floor(y);
      const fx = x - x0, fy = y - y0;
      const xa = ((x0 % w) + w) % w, xb = (xa + 1) % w, y1 = Math.min(y0 + 1, h - 1);
      const a = data[y0 * w + xa], b = data[y0 * w + xb], c = data[y1 * w + xa], d = data[y1 * w + xb];
      return (a * (1 - fx) + b * fx) * (1 - fy) + (c * (1 - fx) + d * fx) * fy;
    }

    _buildStars() {
      const gl = this.gl;
      const n = 1600;
      const arr = new Float32Array(n * 4);
      let s = 1234567;
      const rnd = () => ((s = (s * 1664525 + 1013904223) >>> 0) / 4294967296);
      for (let i = 0; i < n; i++) {
        const z = rnd() * 2 - 1, t = rnd() * Math.PI * 2, r = Math.sqrt(1 - z * z);
        arr[i * 4] = r * Math.cos(t);
        arr[i * 4 + 1] = z;
        arr[i * 4 + 2] = r * Math.sin(t);
        arr[i * 4 + 3] = Math.pow(rnd(), 3.2);
      }
      this.nStars = n;
      this.bStar = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bStar);
      gl.bufferData(gl.ARRAY_BUFFER, arr, gl.STATIC_DRAW);
    }

    /** Upload a new equirectangular texture and crossfade from the previous one. */
    setImage(img, instant) {
      if (!this.gl || this.lost) return;
      const gl = this.gl;
      this.lastImage = img;
      const t = this.texA;
      this.texA = this.texB;
      this.texB = t;
      gl.bindTexture(gl.TEXTURE_2D, this.texB);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img);
      const pow2 = (n) => (n & (n - 1)) === 0;
      if (pow2(img.naturalWidth || img.width) && pow2(img.naturalHeight || img.height)) {
        gl.generateMipmap(gl.TEXTURE_2D);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
        if (this.aniso) gl.texParameterf(gl.TEXTURE_2D, this.aniso.TEXTURE_MAX_ANISOTROPY_EXT, Math.min(8, gl.getParameter(this.aniso.MAX_TEXTURE_MAX_ANISOTROPY_EXT)));
      } else gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      if (!this.hasTex || instant) {
        this.mix = 1;
        this.mixStart = 0;
        // make A identical so a later fade starts from this image
        this.hasTex = true;
      } else {
        this.mix = 0;
        this.mixStart = performance.now();
      }
    }

    clearImage() {
      this.hasTex = false;
      this.lastImage = null;
    }

    setHeightmap(hm, radiusM) {
      this.height = hm;
      if (radiusM) this.radiusM = radiusM;
      if (this.gl && !this.lost) this._updateGeometry();
    }
    setExaggeration(x) {
      if (x === this.exag) return;
      this.exag = x;
      if (this.gl && !this.lost) this._updateGeometry();
    }

    /** True while a crossfade is in progress (the caller keeps animating). */
    get animating() {
      return this.mix < 1;
    }

    render(cam, dpr, sunCam) {
      if (!this.gl || this.lost) return;
      const gl = this.gl;
      const W = Math.round(cam.w * dpr), H = Math.round(cam.h * dpr);
      if (this.canvas.width !== W || this.canvas.height !== H) {
        this.canvas.width = W;
        this.canvas.height = H;
      }
      if (this.mix < 1) this.mix = U.clamp((performance.now() - this.mixStart) / 260, 0, 1);
      gl.viewport(0, 0, W, H);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);

      const P = perspective(FOV, cam.w / cam.h, 0.01, 200);
      const ox = (2 * (cam.cx - cam.w / 2)) / cam.w, oy = (-2 * (cam.cy - cam.h / 2)) / cam.h;
      P[8] -= ox;
      P[9] -= oy;
      const M = rot4(cam.R);
      const V = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, -cam.D, 1];
      const mvp = mul(P, mul(V, M));

      // stars
      if (this.opts.stars) {
        const p = this.pStar;
        gl.useProgram(p.p);
        gl.disable(gl.DEPTH_TEST);
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.ONE, gl.ONE);
        gl.uniformMatrix4fv(p.u.u_vp, false, new Float32Array(mul(P, M)));
        gl.uniform1f(p.u.u_dpr, dpr);
        gl.uniform1f(p.u.u_alpha, 0.85);
        gl.bindBuffer(gl.ARRAY_BUFFER, this.bStar);
        gl.enableVertexAttribArray(p.a.a_dir);
        gl.vertexAttribPointer(p.a.a_dir, 3, gl.FLOAT, false, 16, 0);
        gl.enableVertexAttribArray(p.a.a_mag);
        gl.vertexAttribPointer(p.a.a_mag, 1, gl.FLOAT, false, 16, 12);
        gl.drawArrays(gl.POINTS, 0, this.nStars);
        gl.disableVertexAttribArray(p.a.a_dir);
        gl.disableVertexAttribArray(p.a.a_mag);
      }

      // globe
      {
        const p = this.pGlobe;
        gl.useProgram(p.p);
        gl.disable(gl.BLEND);
        gl.enable(gl.DEPTH_TEST);
        gl.depthFunc(gl.LEQUAL);
        gl.uniformMatrix4fv(p.u.u_mvp, false, new Float32Array(mvp));
        const R = cam.R;
        gl.uniformMatrix3fv(p.u.u_rot, false, new Float32Array([R[0], R[3], R[6], R[1], R[4], R[7], R[2], R[5], R[8]]));
        gl.uniform3fv(p.u.u_sun, sunCam);
        gl.uniform3f(p.u.u_cam, 0, 0, cam.D);
        gl.uniform1f(p.u.u_mix, this.mix);
        gl.uniform1f(p.u.u_hasTex, this.hasTex ? 1 : 0);
        gl.uniform1f(p.u.u_ambient, this.opts.ambient);
        gl.uniform1f(p.u.u_light, this.opts.light ? 1 : 0);
        gl.uniform1f(p.u.u_ocean, this.height ? this.opts.ocean : 0);
        gl.activeTexture(gl.TEXTURE0);
        gl.bindTexture(gl.TEXTURE_2D, this.texA);
        gl.uniform1i(p.u.u_texA, 0);
        gl.activeTexture(gl.TEXTURE1);
        gl.bindTexture(gl.TEXTURE_2D, this.texB);
        gl.uniform1i(p.u.u_texB, 1);
        const bind = (buf, loc, n) => {
          if (loc == null || loc < 0) return;
          gl.bindBuffer(gl.ARRAY_BUFFER, buf);
          gl.enableVertexAttribArray(loc);
          gl.vertexAttribPointer(loc, n, gl.FLOAT, false, 0, 0);
        };
        bind(this.bPos, p.a.a_pos, 3);
        bind(this.bNrm, p.a.a_nrm, 3);
        bind(this.bUv, p.a.a_uv, 2);
        bind(this.bElev, p.a.a_elev, 1);
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, this.bIdx);
        gl.drawElements(gl.TRIANGLES, this.nIdx, gl.UNSIGNED_SHORT, 0);
        ['a_pos', 'a_nrm', 'a_uv', 'a_elev'].forEach((n) => p.a[n] >= 0 && gl.disableVertexAttribArray(p.a[n]));
      }

      // atmosphere (screen-space analytic ray/sphere)
      if (this.opts.atmosphere) {
        const p = this.pAtmo;
        gl.useProgram(p.p);
        gl.disable(gl.DEPTH_TEST);
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
        gl.uniform2f(p.u.u_center, cam.cx * dpr, (cam.h - cam.cy) * dpr);
        gl.uniform1f(p.u.u_f, cam.f * dpr);
        gl.uniform1f(p.u.u_D, cam.D);
        gl.uniform3fv(p.u.u_sun, sunCam);
        gl.uniform1f(p.u.u_strength, 0.9);
        gl.bindBuffer(gl.ARRAY_BUFFER, this.quad);
        gl.enableVertexAttribArray(p.a.a_p);
        gl.vertexAttribPointer(p.a.a_p, 2, gl.FLOAT, false, 0, 0);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        gl.disableVertexAttribArray(p.a.a_p);
        gl.disable(gl.BLEND);
      }
    }
  }
  DT.GlobeRenderer = GlobeRenderer;
})();
