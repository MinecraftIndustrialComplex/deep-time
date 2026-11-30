/* Deep Time V2 Studio: viewport controller. Owns the WebGL globe, the 2D map, and a shared 2D overlay
 * (graticule, mineral-site and event pins, section arc, inspect marker, detonation flashes).
 * Handles orbit/pan with inertia, zoom, pinch, picking, hover tooltips, and fly-to. */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = DT.util;

  class Viewport {
    constructor(root, cb) {
      this.root = root;
      this.cb = cb || {};
      const mk = (cls) => {
        const c = document.createElement('canvas');
        c.className = 'vp-canvas ' + cls;
        root.appendChild(c);
        return c;
      };
      this.cMap = mk('vp-map');
      this.cGl = mk('vp-gl');
      this.cOv = mk('vp-overlay');
      this.ov = this.cOv.getContext('2d');
      this.tip = U.h('div.pin-tip');
      root.appendChild(this.tip);

      this.gcam = new DT.GlobeCamera();
      this.mcam = new DT.MapCamera();
      this.map = new DT.MapRenderer(this.cMap);
      this.globe = null;
      this.webgl = false;
      try {
        if (DT.GlobeRenderer.supported()) {
          this.globe = new DT.GlobeRenderer(this.cGl);
          this.webgl = true;
        }
      } catch (e) {
        console.warn('[viewport] WebGL disabled:', e);
        this.globe = null;
      }
      this.mode = this.webgl ? 'globe' : 'map';
      root.classList.toggle('mode-map', this.mode === 'map');
      root.classList.toggle('no-webgl', !this.webgl);

      this.gv = { lat: 16, lon: -24, zoom: 1 };
      this.mv = { lat: 0, lon: 0, zoom: 1 };
      this.vel = { x: 0, y: 0 };
      this.autoRotate = true;
      this.idleUntil = 0;
      this.fly = null;
      this.flags = { graticule: true, sites: true, events: true };
      this.sites = [];
      this.events = [];
      this.time = Infinity;
      this.inspectPt = null;
      this.secA = null;
      this.secB = null;
      this.rubber = null;
      this.secHover = null;
      this.flashes = [];
      this.hoverPin = null;
      this.pinScreen = [];
      this.tool = 'inspect';
      this.decl = 18;
      this.hm = null;
      this.insets = { l: 0, r: 0, t: 0, b: 0 };
      this.targetInsets = { l: 0, r: 0, t: 0, b: 0 };
      this.sceneDirty = true;
      this.ovDirty = true;
      this.pointers = new Map();
      this.drag = null;
      this.last = performance.now();
      this._bind();
      this._resize();
      new ResizeObserver(() => this._resize()).observe(root);
      requestAnimationFrame((t) => this._loop(t));
    }

    /* ---------------------------------------------------------------- public API */
    setInsets(ins) {
      this.targetInsets = Object.assign({}, this.targetInsets, ins);
      this.sceneDirty = true;
    }
    setImage(img, instant) {
      if (this.globe) this.globe.setImage(img, instant);
      this.map.setImage(img, instant);
      this.sceneDirty = true;
    }
    clearImage() {
      if (this.globe) this.globe.clearImage();
      this.map.clearImage();
      this.sceneDirty = true;
    }
    setHeightmap(hm, radiusM) {
      this.hm = hm;
      if (this.globe) this.globe.setHeightmap(hm, radiusM);
      this.sceneDirty = true;
    }
    setExaggeration(x) {
      if (this.globe) this.globe.setExaggeration(x);
      this.sceneDirty = true;
    }
    setOptions(o) {
      if (this.globe) Object.assign(this.globe.opts, o);
      if ('autoRotate' in o) this.autoRotate = o.autoRotate;
      this.sceneDirty = true;
    }
    setFlags(f) {
      Object.assign(this.flags, f);
      this.ovDirty = true;
    }
    setSites(s) {
      this.sites = s || [];
      this.ovDirty = true;
    }
    setEvents(e) {
      this.events = e || [];
      this.ovDirty = true;
    }
    setTime(t) {
      this.time = U.isNum(t) ? t : Infinity;
      this.ovDirty = true;
    }
    setDeclination(d) {
      this.decl = d;
      this.sceneDirty = true;
    }
    setInspect(ll) {
      this.inspectPt = ll;
      this.ovDirty = true;
    }
    setSection(a, b) {
      this.secA = a;
      this.secB = b;
      this.rubber = null;
      this.ovDirty = true;
    }
    setSectionHover(ll) {
      this.secHover = ll;
      this.ovDirty = true;
    }
    setTool(t) {
      this.tool = t;
      this.root.dataset.tool = t;
      this.rubber = null;
      this.ovDirty = true;
    }
    flash(lat, lon, kind) {
      this.flashes.push({ lat, lon, kind, t0: performance.now() });
      this.ovDirty = true;
    }
    setMode(mode) {
      if (mode === 'globe' && !this.webgl) {
        U.toast('WebGL is unavailable in this browser; staying on the 2D map.', 'warn');
        return;
      }
      if (mode === this.mode) return;
      if (mode === 'map') {
        this.mv.lon = this.gv.lon;
        this.mv.lat = this.gv.lat;
        this.mv.zoom = U.clamp(this.gv.zoom * 1.1, 1, 24);
      } else {
        this.gv.lon = this.mv.lon;
        this.gv.lat = U.clamp(this.mv.lat, -80, 80);
        this.gv.zoom = U.clamp(this.mv.zoom / 1.1, 0.7, 18);
      }
      this.mode = mode;
      this.fly = null;
      this.vel = { x: 0, y: 0 };
      this.root.classList.toggle('mode-map', mode === 'map');
      this.sceneDirty = this.ovDirty = true;
      if (this.cb.onMode) this.cb.onMode(mode);
    }
    toggleMode() {
      this.setMode(this.mode === 'globe' ? 'map' : 'globe');
    }
    /** Smoothly centre a point (zoom optional). */
    flyTo(lat, lon, zoom) {
      const v = this.mode === 'globe' ? this.gv : this.mv;
      const target = { lat: this.mode === 'globe' ? U.clamp(lat, -85, 85) : lat, lon, zoom: zoom || Math.max(v.zoom, this.mode === 'globe' ? 1.2 : 2.5) };
      let dl = U.wrapLon(target.lon - v.lon);
      this.fly = { from: { lat: v.lat, lon: v.lon, zoom: v.zoom }, dl, to: target, t0: performance.now(), dur: 1100 };
      this.vel = { x: 0, y: 0 };
      this.idleUntil = performance.now() + 6000;
    }
    zoomBy(f) {
      const v = this.mode === 'globe' ? this.gv : this.mv;
      v.zoom = U.clamp(v.zoom * f, this.mode === 'globe' ? 0.6 : 1, this.mode === 'globe' ? 18 : 32);
      this.idleUntil = performance.now() + 4000;
      this.sceneDirty = this.ovDirty = true;
    }
    resetView() {
      if (this.mode === 'globe') this.flyTo(16, this.gv.lon, 1);
      else this.flyTo(0, 0, 1);
    }
    /** Elevation (m) at a point from the cached heightmap, or null. */
    sampleElevation(lat, lon) {
      const hm = this.hm;
      if (!hm) return null;
      const x = ((lon + 180) / 360) * hm.w - 0.5, y = U.clamp(((90 - lat) / 180) * hm.h - 0.5, 0, hm.h - 1);
      const x0 = Math.floor(x), y0 = Math.floor(y), fx = x - x0, fy = y - y0;
      const xa = ((x0 % hm.w) + hm.w) % hm.w, xb = (xa + 1) % hm.w, y1 = Math.min(y0 + 1, hm.h - 1);
      const d = hm.data;
      return (d[y0 * hm.w + xa] * (1 - fx) + d[y0 * hm.w + xb] * fx) * (1 - fy) + (d[y1 * hm.w + xa] * (1 - fx) + d[y1 * hm.w + xb] * fx) * fy;
    }

    /* ---------------------------------------------------------------- geometry */
    _resize() {
      const r = this.root.getBoundingClientRect();
      this.w = Math.max(1, r.width);
      this.h = Math.max(1, r.height);
      this.dpr = Math.min(window.devicePixelRatio || 1, 2);
      this.sceneDirty = this.ovDirty = true;
    }
    _frame() {
      const i = this.insets;
      const availW = Math.max(160, this.w - i.l - i.r), availH = Math.max(160, this.h - i.t - i.b);
      const cx = i.l + availW / 2, cy = i.t + availH / 2;
      if (this.mode === 'globe') {
        const v = this.gv;
        const f = this.h / 2 / Math.tan((34 * Math.PI) / 360);
        const rDisc = v.zoom * 0.43 * Math.min(availW, availH);
        const D = Math.max(1.06, Math.sqrt((f / rDisc) * (f / rDisc) + 1));
        this.gcam.update({ lat: v.lat, lon: v.lon, zoom: 1, w: this.w, h: this.h, cx, cy });
        this.gcam.D = D;
        this.rDisc = this.gcam.discRadius();
        return this.gcam;
      }
      this.mcam.update({ lat: 0, lon: this.mv.lon, zoom: this.mv.zoom, w: this.w, h: this.h, cx, cy, availW, availH });
      this.mcam.clamp(this.mv);
      return this.mcam.update({ lat: this.mv.lat, lon: this.mv.lon, zoom: this.mv.zoom, w: this.w, h: this.h, cx, cy, availW, availH });
    }
    get cam() {
      return this.mode === 'globe' ? this.gcam : this.mcam;
    }
    pick(px, py) {
      this._frame();
      return this.cam.unproject(px, py);
    }

    /* ---------------------------------------------------------------- input */
    _bind() {
      const el = this.cOv;
      el.style.touchAction = 'none';
      el.addEventListener('pointerdown', (e) => {
        el.setPointerCapture(e.pointerId);
        this.pointers.set(e.pointerId, { x: e.offsetX, y: e.offsetY });
        if (this.pointers.size === 2) {
          const [a, b] = [...this.pointers.values()];
          this.pinch = { d: Math.hypot(a.x - b.x, a.y - b.y), zoom: (this.mode === 'globe' ? this.gv : this.mv).zoom };
          this.drag = null;
          return;
        }
        this.drag = { x0: e.offsetX, y0: e.offsetY, x: e.offsetX, y: e.offsetY, t0: performance.now(), moved: false, samples: [] };
        this.fly = null;
        this.vel = { x: 0, y: 0 };
        this.idleUntil = performance.now() + 5000;
      });
      el.addEventListener('pointermove', (e) => {
        const x = e.offsetX, y = e.offsetY;
        if (this.pointers.has(e.pointerId)) this.pointers.set(e.pointerId, { x, y });
        if (this.pinch && this.pointers.size === 2) {
          const [a, b] = [...this.pointers.values()];
          const d = Math.hypot(a.x - b.x, a.y - b.y);
          const v = this.mode === 'globe' ? this.gv : this.mv;
          v.zoom = U.clamp((this.pinch.zoom * d) / (this.pinch.d || 1), this.mode === 'globe' ? 0.6 : 1, this.mode === 'globe' ? 18 : 32);
          this.sceneDirty = this.ovDirty = true;
          return;
        }
        if (this.drag) {
          const dx = x - this.drag.x, dy = y - this.drag.y;
          if (Math.hypot(x - this.drag.x0, y - this.drag.y0) > 4) {
            this.drag.moved = true;
            this.root.classList.add('dragging');
            this._hideTip();
          }
          if (this.drag.moved) {
            this._pan(dx, dy);
            const now = performance.now();
            this.drag.samples.push({ dx, dy, t: now });
            while (this.drag.samples.length && now - this.drag.samples[0].t > 90) this.drag.samples.shift();
          }
          this.drag.x = x;
          this.drag.y = y;
          return;
        }
        this._hover(x, y);
      });
      const end = (e) => {
        this.pointers.delete(e.pointerId);
        if (this.pinch) {
          if (this.pointers.size < 2) this.pinch = null;
          this.drag = null;
          return;
        }
        const d = this.drag;
        this.drag = null;
        this.root.classList.remove('dragging');
        if (!d) return;
        if (!d.moved && e.type === 'pointerup') {
          this._click(e.offsetX, e.offsetY, e);
          return;
        }
        // inertia from the last ~90 ms of motion
        const s = d.samples;
        if (s.length > 1) {
          const dt = Math.max(16, s[s.length - 1].t - s[0].t);
          let sx = 0, sy = 0;
          s.forEach((q) => {
            sx += q.dx;
            sy += q.dy;
          });
          this.vel = { x: (sx / dt) * 16, y: (sy / dt) * 16 };
        }
      };
      el.addEventListener('pointerup', end);
      el.addEventListener('pointercancel', end);
      el.addEventListener('pointerleave', () => {
        if (!this.drag) {
          this._hideTip();
          this.hoverPin = null;
          if (this.cb.onHover) this.cb.onHover(null);
          if (this.rubber) {
            this.rubber = null;
            this.ovDirty = true;
          }
        }
      });
      el.addEventListener(
        'wheel',
        (e) => {
          e.preventDefault();
          const f = Math.exp(-U.clamp(e.deltaY * (e.deltaMode === 1 ? 33 : 1), -240, 240) * 0.0016);
          if (this.mode === 'map') {
            this._frame();
            const ll = this.mcam.unproject(e.offsetX, e.offsetY);
            const z0 = this.mv.zoom;
            this.mv.zoom = U.clamp(z0 * f, 1, 32);
            if (ll) {
              this._frame();
              const ppd = this.mcam.ppd;
              this.mv.lon = U.wrapLon(ll.lon - (e.offsetX - this.mcam.cx) / ppd);
              this.mv.lat = ll.lat + (e.offsetY - this.mcam.cy) / ppd;
            }
          } else {
            this.gv.zoom = U.clamp(this.gv.zoom * f, 0.6, 18);
          }
          this.fly = null;
          this.idleUntil = performance.now() + 4000;
          this.sceneDirty = this.ovDirty = true;
          this._hideTip();
        },
        { passive: false }
      );
      el.addEventListener('dblclick', (e) => {
        const ll = this.pick(e.offsetX, e.offsetY);
        if (ll && this.tool === 'inspect') this.flyTo(ll.lat, ll.lon, (this.mode === 'globe' ? this.gv : this.mv).zoom * 1.8);
      });
    }

    _pan(dx, dy) {
      if (this.mode === 'globe') {
        const k = 57.2958 / Math.max(60, this.rDisc || 300);
        this.gv.lon = U.wrapLon(this.gv.lon - dx * k);
        this.gv.lat = U.clamp(this.gv.lat + dy * k, -85, 85);
      } else {
        const ppd = this.mcam.ppd || 1;
        this.mv.lon = U.wrapLon(this.mv.lon - dx / ppd);
        this.mv.lat = this.mv.lat + dy / ppd;
      }
      this.sceneDirty = this.ovDirty = true;
    }

    _hitPin(x, y) {
      let best = null, bd = 1e9;
      for (const p of this.pinScreen) {
        const d = Math.hypot(p.x - x, p.y - y);
        if (d < Math.max(7, p.r + 4) && d < bd) {
          bd = d;
          best = p;
        }
      }
      return best;
    }

    _hover(x, y) {
      const ll = this.pick(x, y);
      if (this.cb.onHover) this.cb.onHover(ll, x, y);
      if (this.tool === 'section' && this.secA && !this.secB) {
        this.rubber = ll;
        this.ovDirty = true;
      }
      const hp = this.tool === 'inspect' ? this._hitPin(x, y) : null;
      const prev = this.hoverPin;
      this.hoverPin = hp ? hp.pin : null;
      if (prev !== this.hoverPin) this.ovDirty = true;
      this.root.classList.toggle('over-pin', !!hp);
      if (hp) this._showTip(hp, x, y);
      else this._hideTip();
    }

    _click(x, y, e) {
      if (this.tool === 'inspect') {
        const hp = this._hitPin(x, y);
        if (hp) {
          if (this.cb.onPin) this.cb.onPin(hp.pin);
          return;
        }
      }
      const ll = this.pick(x, y);
      if (ll && this.cb.onPick) this.cb.onPick(ll, e);
    }

    _showTip(hp, x, y) {
      const p = hp.pin;
      const d = p.data;
      let html;
      if (p.type === 'site') {
        html = `<div class="tip-h"><i style="background:${p.color}"></i>${U.escape(U.pretty(d.class_id || d.kind))}</div>
          <div class="tip-n">${U.escape(d.name || 'Site #' + d.id)}</div>
          <div class="tip-g"><span>Tonnage</span><b>${U.fmt(d.tonnage_mt, 1)} Mt</b><span>Grade</span><b>${U.fmt(d.grade, 2)}</b>
          <span>Formed</span><b>${U.fmtMyr(d.formed_myr)}</b><span>Host</span><b>${U.escape(U.pretty(d.host_rock))}</b></div>`;
      } else {
        html = `<div class="tip-h"><i style="background:${p.color}"></i>${U.escape(U.pretty(d.kind))}<em>${U.fmtMyr(d.time_myr)}</em></div>
          <div class="tip-n">${U.escape(d.summary || '')}</div>
          <div class="tip-g"><span>Magnitude</span><b>${U.fmt(d.magnitude, 2)}</b><span>Radius</span><b>${U.fmtInt(d.radius_km)} km</b></div>`;
      }
      this.tip.innerHTML = html;
      this.tip.classList.add('on');
      const tw = this.tip.offsetWidth, th = this.tip.offsetHeight;
      let tx = x + 14, ty = y + 14;
      if (tx + tw > this.w - 8) tx = x - tw - 14;
      if (ty + th > this.h - 8) ty = y - th - 14;
      this.tip.style.transform = `translate(${Math.round(tx)}px,${Math.round(ty)}px)`;
    }
    _hideTip() {
      this.tip.classList.remove('on');
    }

    /* ---------------------------------------------------------------- loop */
    _loop(t) {
      const dt = Math.min(64, t - this.last);
      this.last = t;
      const now = performance.now();
      // ease insets when rails open/close
      const ti = this.targetInsets, ci = this.insets;
      let moving = false;
      for (const k of ['l', 'r', 't', 'b']) {
        const d = ti[k] - ci[k];
        if (Math.abs(d) > 0.5) {
          ci[k] += d * Math.min(1, dt / 90);
          moving = true;
        } else ci[k] = ti[k];
      }
      if (moving) this.sceneDirty = this.ovDirty = true;

      if (this.fly) {
        const f = this.fly;
        const k = U.easeInOut(U.clamp((now - f.t0) / f.dur, 0, 1));
        const v = this.mode === 'globe' ? this.gv : this.mv;
        v.lat = U.lerp(f.from.lat, f.to.lat, k);
        v.lon = U.wrapLon(f.from.lon + f.dl * k);
        // zoom out a little mid-flight for long hops on the globe
        const hop = this.mode === 'globe' ? Math.sin(Math.PI * k) * Math.min(0.35, Math.abs(f.dl) / 400) : 0;
        v.zoom = U.lerp(f.from.zoom, f.to.zoom, k) * (1 - hop);
        if (k >= 1) this.fly = null;
        this.sceneDirty = this.ovDirty = true;
      } else if (!this.drag && (Math.abs(this.vel.x) > 0.02 || Math.abs(this.vel.y) > 0.02)) {
        this._pan(this.vel.x * (dt / 16), this.vel.y * (dt / 16));
        const decay = Math.pow(0.92, dt / 16);
        this.vel.x *= decay;
        this.vel.y *= decay;
      } else if (this.autoRotate && this.mode === 'globe' && !this.drag && now > this.idleUntil) {
        this.gv.lon = U.wrapLon(this.gv.lon + dt * 0.0032);
        this.sceneDirty = this.ovDirty = true;
      }

      const animating = (this.globe && this.globe.animating) || this.map.animating;
      if (this.sceneDirty || animating) {
        const cam = this._frame();
        if (this.mode === 'globe' && this.globe) {
          const sun = cam.rot(U.toVec(this.decl, this.gv.lon - 48));
          this.globe.render(cam, this.dpr, sun);
        } else this.map.render(cam, this.dpr);
        this.sceneDirty = false;
        this.ovDirty = true;
      }
      if (this.flashes.length) this.ovDirty = true;
      if (this.ovDirty) {
        this._drawOverlay();
        this.ovDirty = false;
      }
      requestAnimationFrame((tt) => this._loop(tt));
    }

    /* ---------------------------------------------------------------- overlay */
    _drawOverlay() {
      const c = this.cOv, ctx = this.ov, dpr = this.dpr;
      const W = Math.round(this.w * dpr), H = Math.round(this.h * dpr);
      if (c.width !== W || c.height !== H) {
        c.width = W;
        c.height = H;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, this.w, this.h);
      const cam = this._frame();
      const globe = this.mode === 'globe';
      const P = (lat, lon) => cam.project(lat, lon);
      const reps = (x) => (globe ? [x] : cam.repeats(x));

      if (this.flags.graticule) this._graticule(ctx, cam, globe);

      // section arc
      const a = this.secA, b = this.secB || this.rubber;
      if (a && b) this._arc(ctx, cam, globe, a, b, !this.secB);
      const dot = (ll, label, color) => {
        const p = P(ll.lat, ll.lon);
        if (!p.vis) return;
        for (const x of reps(p.x)) {
          ctx.beginPath();
          ctx.arc(x, p.y, 5, 0, Math.PI * 2);
          ctx.fillStyle = '#0b0f14';
          ctx.fill();
          ctx.lineWidth = 2;
          ctx.strokeStyle = color;
          ctx.stroke();
          if (label) {
            ctx.font = '600 10px var(--mono, ui-monospace), ui-monospace, monospace';
            ctx.fillStyle = color;
            ctx.textAlign = 'center';
            ctx.fillText(label, x, p.y - 10);
          }
        }
      };
      if (a) dot(a, 'A', '#f0a35e');
      if (this.secB) dot(this.secB, 'B', '#f0a35e');

      // pins
      this.pinScreen = [];
      const fade = (p) => (globe ? U.clamp(p.facing * 6, 0, 1) : 1);
      if (this.flags.events) {
        for (const ev of this.events) {
          if (!U.isNum(ev.lat) || !U.isNum(ev.lon)) continue;
          if (U.isNum(this.time) && this.time !== Infinity && ev.time_myr > this.time + 1e-6) continue;
          const p = P(ev.lat, ev.lon);
          if (!p.vis) continue;
          const age = this.time === Infinity ? 0 : this.time - ev.time_myr;
          const alpha = fade(p) * (age < 25 ? 1 : 0.42);
          const color = U.eventColor(ev.kind);
          const pin = { type: 'event', data: ev, color };
          const hov = this.hoverPin && this.hoverPin.data === ev;
          for (const x of reps(p.x)) {
            ctx.globalAlpha = alpha;
            ctx.beginPath();
            ctx.arc(x, p.y, hov ? 7 : 5, 0, Math.PI * 2);
            ctx.lineWidth = 3.2;
            ctx.strokeStyle = 'rgba(5,8,12,0.65)';
            ctx.stroke();
            ctx.lineWidth = 1.5;
            ctx.strokeStyle = color;
            ctx.stroke();
            if (ev.kind === 'impact' || ev.kind === 'dynamic_impulse') {
              ctx.beginPath();
              ctx.moveTo(x - 2.5, p.y);
              ctx.lineTo(x + 2.5, p.y);
              ctx.moveTo(x, p.y - 2.5);
              ctx.lineTo(x, p.y + 2.5);
              ctx.stroke();
            }
            this.pinScreen.push({ x, y: p.y, r: 6, pin });
          }
        }
      }
      if (this.flags.sites) {
        for (const s of this.sites) {
          if (!U.isNum(s.lat) || !U.isNum(s.lon)) continue;
          if (this.time !== Infinity && U.isNum(s.formed_myr) && s.formed_myr > this.time + 1e-6) continue;
          const p = P(s.lat, s.lon);
          if (!p.vis) continue;
          const color = U.siteColor(s);
          const r = U.clamp(2.6 + Math.log10(1 + (s.tonnage_mt || 0)) * 1.25, 3, 7);
          const pin = { type: 'site', data: s, color };
          const hov = this.hoverPin && this.hoverPin.data === s;
          const rr = hov ? r + 2 : r;
          for (const x of reps(p.x)) {
            ctx.globalAlpha = fade(p);
            if (s.kind === 'fantasy_node') {
              const g = ctx.createRadialGradient(x, p.y, 0, x, p.y, rr * 3);
              g.addColorStop(0, U.rgba(color, 0.55));
              g.addColorStop(1, U.rgba(color, 0));
              ctx.fillStyle = g;
              ctx.beginPath();
              ctx.arc(x, p.y, rr * 3, 0, Math.PI * 2);
              ctx.fill();
            }
            ctx.beginPath();
            if (s.kind === 'volcano') {
              ctx.moveTo(x, p.y - rr);
              ctx.lineTo(x + rr, p.y + rr * 0.8);
              ctx.lineTo(x - rr, p.y + rr * 0.8);
            } else if (s.kind === 'crater' || s.kind === 'fantasy_node' || s.kind === 'geothermal') {
              ctx.arc(x, p.y, rr * 0.85, 0, Math.PI * 2);
            } else {
              ctx.moveTo(x, p.y - rr);
              ctx.lineTo(x + rr * 0.8, p.y);
              ctx.lineTo(x, p.y + rr);
              ctx.lineTo(x - rr * 0.8, p.y);
            }
            ctx.closePath();
            ctx.fillStyle = color;
            ctx.lineWidth = 1.25;
            ctx.strokeStyle = 'rgba(4,6,10,0.85)';
            ctx.fill();
            ctx.stroke();
            if (hov) {
              ctx.lineWidth = 1;
              ctx.strokeStyle = '#fff';
              ctx.stroke();
            }
            this.pinScreen.push({ x, y: p.y, r: rr, pin });
          }
        }
      }
      ctx.globalAlpha = 1;

      // section hover marker
      if (this.secHover) {
        const p = P(this.secHover.lat, this.secHover.lon);
        if (p.vis)
          for (const x of reps(p.x)) {
            ctx.beginPath();
            ctx.arc(x, p.y, 7, 0, Math.PI * 2);
            ctx.strokeStyle = 'rgba(255,255,255,0.9)';
            ctx.lineWidth = 1.5;
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(x, p.y, 2.5, 0, Math.PI * 2);
            ctx.fillStyle = '#f0a35e';
            ctx.fill();
          }
      }

      // inspect marker: reticle
      if (this.inspectPt) {
        const p = P(this.inspectPt.lat, this.inspectPt.lon);
        if (p.vis)
          for (const x of reps(p.x)) {
            ctx.strokeStyle = 'rgba(4,6,10,0.7)';
            ctx.lineWidth = 3.5;
            this._reticle(ctx, x, p.y);
            ctx.strokeStyle = '#7fe3f5';
            ctx.lineWidth = 1.5;
            this._reticle(ctx, x, p.y);
          }
      }

      // detonation / impact flashes
      const now = performance.now();
      this.flashes = this.flashes.filter((f) => now - f.t0 < 2200);
      for (const f of this.flashes) {
        const p = P(f.lat, f.lon);
        if (!p.vis) continue;
        const k = (now - f.t0) / 2200;
        const col = f.kind === 'impact' ? '#e6dcff' : '#c8f560';
        for (const x of reps(p.x)) {
          const core = ctx.createRadialGradient(x, p.y, 0, x, p.y, 26 * (1 - k * 0.6));
          core.addColorStop(0, `rgba(255,255,240,${0.95 * (1 - k)})`);
          core.addColorStop(0.35, U.rgba(col, 0.55 * (1 - k)));
          core.addColorStop(1, U.rgba(col, 0));
          ctx.fillStyle = core;
          ctx.beginPath();
          ctx.arc(x, p.y, 26, 0, Math.PI * 2);
          ctx.fill();
          for (let i = 0; i < 3; i++) {
            const kk = U.clamp(k * 1.4 - i * 0.18, 0, 1);
            if (kk <= 0 || kk >= 1) continue;
            ctx.beginPath();
            ctx.arc(x, p.y, 6 + kk * 70, 0, Math.PI * 2);
            ctx.strokeStyle = U.rgba(col, 0.8 * (1 - kk));
            ctx.lineWidth = 1.5;
            ctx.stroke();
          }
        }
      }
    }

    _reticle(ctx, x, y) {
      ctx.beginPath();
      ctx.arc(x, y, 8, 0, Math.PI * 2);
      ctx.moveTo(x - 14, y);
      ctx.lineTo(x - 5, y);
      ctx.moveTo(x + 5, y);
      ctx.lineTo(x + 14, y);
      ctx.moveTo(x, y - 14);
      ctx.lineTo(x, y - 5);
      ctx.moveTo(x, y + 5);
      ctx.lineTo(x, y + 14);
      ctx.stroke();
    }

    _polyline(ctx, cam, globe, pts) {
      // pts: [{lat, lon}]; breaks behind the limb (globe) or across the seam (map)
      if (globe) {
        let pen = false;
        for (const q of pts) {
          const p = cam.project(q.lat, q.lon);
          if (!p.vis) {
            pen = false;
            continue;
          }
          if (pen) ctx.lineTo(p.x, p.y);
          else ctx.moveTo(p.x, p.y);
          pen = true;
        }
        return;
      }
      const W = cam.worldW;
      for (const off of [-2 * W, -W, 0, W, 2 * W]) {
        let prev = null;
        for (const q of pts) {
          const p = cam.project(q.lat, q.lon);
          const x = p.x + off;
          if (prev && Math.abs(x - prev) < W / 2) ctx.lineTo(x, p.y);
          else ctx.moveTo(x, p.y);
          prev = x;
        }
      }
    }

    _graticule(ctx, cam, globe) {
      ctx.save();
      ctx.lineWidth = 1;
      const minor = 'rgba(190,215,240,0.10)', major = 'rgba(190,215,240,0.22)';
      if (globe) {
        for (let lat = -60; lat <= 60; lat += 30) {
          const pts = [];
          for (let lon = -180; lon <= 180; lon += 3) pts.push({ lat, lon });
          ctx.beginPath();
          ctx.strokeStyle = lat === 0 ? major : minor;
          this._polyline(ctx, cam, true, pts);
          ctx.stroke();
        }
        for (let lon = -180; lon < 180; lon += 30) {
          const pts = [];
          for (let lat = -90; lat <= 90; lat += 3) pts.push({ lat, lon });
          ctx.beginPath();
          ctx.strokeStyle = lon === 0 ? major : minor;
          this._polyline(ctx, cam, true, pts);
          ctx.stroke();
        }
      } else {
        const step = cam.ppd > 9 ? 10 : cam.ppd > 4 ? 15 : 30;
        const topY = cam.project(90, 0).y, botY = cam.project(-90, 0).y;
        ctx.font = '9.5px ui-monospace, "JetBrains Mono", monospace';
        ctx.fillStyle = 'rgba(200,215,230,0.55)';
        for (let lat = -90 + step; lat < 90; lat += step) {
          const y = Math.round(cam.project(lat, 0).y) + 0.5;
          ctx.beginPath();
          ctx.strokeStyle = lat === 0 ? major : minor;
          ctx.moveTo(0, y);
          ctx.lineTo(cam.w, y);
          ctx.stroke();
          ctx.textAlign = 'left';
          ctx.fillText(Math.abs(lat) + '°' + (lat > 0 ? 'N' : lat < 0 ? 'S' : ''), this.insets.l + 6, y - 3);
        }
        for (let lon = -180; lon < 180; lon += step) {
          const p = cam.project(0, lon);
          for (const x0 of cam.repeats(p.x, 0)) {
            const x = Math.round(x0) + 0.5;
            ctx.beginPath();
            ctx.strokeStyle = lon === 0 ? major : minor;
            ctx.moveTo(x, topY);
            ctx.lineTo(x, botY);
            ctx.stroke();
            ctx.textAlign = 'center';
            ctx.fillText(Math.abs(lon) + '°' + (lon > 0 ? 'E' : lon < 0 ? 'W' : ''), x, this.insets.t + 14);
          }
        }
      }
      ctx.restore();
    }

    _arc(ctx, cam, globe, a, b, rubber) {
      const pts = U.greatCircle(a.lat, a.lon, b.lat, b.lon, 96);
      ctx.save();
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.beginPath();
      this._polyline(ctx, cam, globe, pts);
      ctx.strokeStyle = 'rgba(4,6,10,0.7)';
      ctx.lineWidth = 4.5;
      ctx.stroke();
      ctx.beginPath();
      this._polyline(ctx, cam, globe, pts);
      ctx.strokeStyle = '#f0a35e';
      ctx.lineWidth = 2;
      if (rubber) ctx.setLineDash([6, 5]);
      ctx.stroke();
      ctx.restore();
    }
  }

  DT.Viewport = Viewport;
})();
