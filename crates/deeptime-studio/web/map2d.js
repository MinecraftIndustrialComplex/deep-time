/* Deep Time V2 Studio: 2D equirectangular map (pan, zoom about cursor, horizontal wrap, crossfade). */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = DT.util;

  class MapCamera {
    update(view) {
      this.w = view.w;
      this.h = view.h;
      this.cx = view.cx != null ? view.cx : view.w / 2;
      this.cy = view.cy != null ? view.cy : view.h / 2;
      this.availW = view.availW || view.w;
      this.availH = view.availH || view.h;
      // fit the poles to the available height; longitude wraps, so width never letterboxes
      this.base = (this.availH / 180) * 0.98;
      this.ppd = this.base * view.zoom;
      this.lon = view.lon;
      this.lat = view.lat;
      return this;
    }
    /** Keep the poles from scrolling past the available area. Mutates and returns the view. */
    clamp(view) {
      const ppd = (this.availH / 180) * 0.98 * view.zoom;
      const halfH = this.availH / 2 / ppd;
      if (halfH >= 90) view.lat = 0;
      else view.lat = U.clamp(view.lat, -90 + halfH, 90 - halfH);
      view.lon = U.wrapLon(view.lon);
      return view;
    }
    get worldW() {
      return 360 * this.ppd;
    }
    project(lat, lon) {
      let dl = U.wrapLon(lon - this.lon);
      return { x: this.cx + dl * this.ppd, y: this.cy - (lat - this.lat) * this.ppd, vis: true, facing: 1 };
    }
    unproject(px, py) {
      const lat = this.lat - (py - this.cy) / this.ppd;
      if (lat > 90 || lat < -90) return null;
      return { lat, lon: U.wrapLon(this.lon + (px - this.cx) / this.ppd) };
    }
    /** x offsets at which a projected point repeats on screen (horizontal wrap). */
    repeats(x, pad = 60) {
      const W = this.worldW, out = [];
      for (let k = -3; k <= 3; k++) if (x + k * W > -pad && x + k * W < this.w + pad) out.push(x + k * W);
      return out;
    }
    copies() { // offsets of world copies relative to the primary world rectangle
      const W = this.worldW;
      const out = [];
      for (let k = -3; k <= 3; k++) {
        const left = this.cx - (this.lon + 180) * this.ppd + k * W;
        if (left < this.w && left + W > 0) out.push(k * W);
      }
      return out;
    }
  }

  class MapRenderer {
    constructor(canvas) {
      this.canvas = canvas;
      this.ctx = canvas.getContext('2d');
      this.img = null;
      this.prev = null;
      this.mix = 1;
      this.mixStart = 0;
    }
    setImage(img, instant) {
      if (this.img && !instant) {
        this.prev = this.img;
        this.mix = 0;
        this.mixStart = performance.now();
      } else this.mix = 1;
      this.img = img;
    }
    clearImage() {
      this.img = this.prev = null;
    }
    get animating() {
      return this.mix < 1;
    }
    render(cam, dpr) {
      const c = this.canvas, ctx = this.ctx;
      const W = Math.round(cam.w * dpr), H = Math.round(cam.h * dpr);
      if (c.width !== W || c.height !== H) {
        c.width = W;
        c.height = H;
      }
      if (this.mix < 1) this.mix = U.clamp((performance.now() - this.mixStart) / 260, 0, 1);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, cam.w, cam.h);
      const ww = cam.worldW, wh = 180 * cam.ppd;
      const top = cam.cy - (90 - cam.lat) * cam.ppd;
      const x0 = cam.cx - (cam.lon + 180) * cam.ppd;
      // ocean-dark backing so transparent/partial textures read as "no data"
      ctx.fillStyle = '#0a0f15';
      const draw = (img, alpha) => {
        ctx.globalAlpha = alpha;
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = 'high';
        for (const off of cam.copies()) {
          const x = x0 + off;
          if (img) ctx.drawImage(img, x, top, ww, wh);
          else ctx.fillRect(x, top, ww, wh);
        }
        ctx.globalAlpha = 1;
      };
      draw(null, 1);
      if (!this.img) this._placeholder(ctx, cam, x0, top, ww, wh);
      if (this.prev && this.mix < 1) draw(this.prev, 1);
      if (this.img) draw(this.img, this.mix < 1 ? this.mix : 1);
      if (this.mix >= 1) this.prev = null;
      // map frame hairline
      ctx.strokeStyle = 'rgba(255,255,255,0.10)';
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(0, Math.round(top) + 0.5);
      ctx.lineTo(cam.w, Math.round(top) + 0.5);
      ctx.moveTo(0, Math.round(top + wh) - 0.5);
      ctx.lineTo(cam.w, Math.round(top + wh) - 0.5);
      ctx.stroke();
    }
    _placeholder(ctx, cam, x0, top, ww, wh) {
      ctx.strokeStyle = 'rgba(92,200,224,0.10)';
      ctx.lineWidth = 1;
      for (const off of cam.copies()) {
        ctx.beginPath();
        for (let lon = -180; lon <= 180; lon += 15) {
          const x = x0 + off + (lon + 180) * cam.ppd;
          ctx.moveTo(x, top);
          ctx.lineTo(x, top + wh);
        }
        for (let lat = -90; lat <= 90; lat += 15) {
          const y = top + (90 - lat) * cam.ppd;
          ctx.moveTo(x0 + off, y);
          ctx.lineTo(x0 + off + ww, y);
        }
        ctx.stroke();
      }
    }
  }

  DT.MapCamera = MapCamera;
  DT.MapRenderer = MapRenderer;
})();
