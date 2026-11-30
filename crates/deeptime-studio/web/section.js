/* Deep Time V2 Studio: geological cross-section diagram.
 * Two stacked panels sharing a distance axis:
 *   1. Surface profile (topography, bathymetry, ice) with the deeptime-noddy 0..400 m strata drape.
 *   2. Lithospheric column to the Moho (sediment, felsic upper crust, mafic lower crust, mantle).
 * Hover gives a depth readout and reports the sample so the globe can mirror the cursor. */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = DT.util;

  const C = {
    sky0: '#0b111a', sky1: '#070a10', water0: '#1d5a8c', water1: '#0a2645', ice: '#eaf5ff',
    sed: '#cfae6e', felsic: '#c08a7c', mafic: '#4d6b5f', mantle0: '#5a3d2b', mantle1: '#3a271c',
    axis: 'rgba(200,214,230,0.55)', grid: 'rgba(200,214,230,0.08)', text: '#c9d3de',
  };

  function pattern(kind, base) {
    const s = 12;
    const c = document.createElement('canvas');
    c.width = c.height = s;
    const x = c.getContext('2d');
    x.fillStyle = base;
    x.fillRect(0, 0, s, s);
    x.strokeStyle = 'rgba(0,0,0,0.22)';
    x.fillStyle = 'rgba(0,0,0,0.22)';
    x.lineWidth = 1;
    if (kind === 'plus') {
      // granite-style crosses
      x.beginPath();
      x.moveTo(3, 1);
      x.lineTo(3, 5);
      x.moveTo(1, 3);
      x.lineTo(5, 3);
      x.moveTo(9, 7);
      x.lineTo(9, 11);
      x.moveTo(7, 9);
      x.lineTo(11, 9);
      x.stroke();
    } else if (kind === 'vee') {
      // basaltic 'v' ticks
      x.beginPath();
      x.moveTo(1, 2);
      x.lineTo(3, 5);
      x.lineTo(5, 2);
      x.moveTo(7, 8);
      x.lineTo(9, 11);
      x.lineTo(11, 8);
      x.stroke();
    } else if (kind === 'dots') {
      [[2, 3], [8, 2], [5, 8], [11, 10]].forEach(([a, b]) => {
        x.beginPath();
        x.arc(a, b, 0.8, 0, Math.PI * 2);
        x.fill();
      });
    } else if (kind === 'diag') {
      x.strokeStyle = 'rgba(0,0,0,0.18)';
      x.beginPath();
      x.moveTo(0, s);
      x.lineTo(s, 0);
      x.stroke();
    }
    return c;
  }

  class SectionView {
    constructor(canvas, readout, cb) {
      this.canvas = canvas;
      this.ctx = canvas.getContext('2d');
      this.readout = readout;
      this.cb = cb || {};
      this.data = null;
      this.hoverX = null;
      this.hoverY = null;
      this.pat = null;
      canvas.addEventListener('mousemove', (e) => {
        this.hoverX = e.offsetX;
        this.hoverY = e.offsetY;
        this.draw();
      });
      canvas.addEventListener('mouseleave', () => {
        this.hoverX = this.hoverY = null;
        this.draw();
        if (this.cb.onHover) this.cb.onHover(null);
      });
      new ResizeObserver(() => this.draw()).observe(canvas);
    }

    setData(d) {
      this.data = d && d.samples && d.samples.length ? d : null;
      this.draw();
    }

    /** Rocks used by the noddy drape, for the legend. */
    rocks() {
      const set = new Map();
      if (!this.data) return [];
      for (const s of this.data.samples) for (const r of s.subsurface_rocks || []) set.set(r, (set.get(r) || 0) + 1);
      return [...set.entries()].sort((a, b) => b[1] - a[1]).map((e) => e[0]);
    }

    draw() {
      const c = this.canvas, ctx = this.ctx;
      const rect = c.getBoundingClientRect();
      const w = Math.max(10, rect.width), h = Math.max(10, rect.height);
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr);
        c.height = Math.round(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      if (!this.pat) {
        this.pat = {
          felsic: ctx.createPattern(pattern('plus', C.felsic), 'repeat'),
          mafic: ctx.createPattern(pattern('vee', C.mafic), 'repeat'),
          sed: ctx.createPattern(pattern('dots', C.sed), 'repeat'),
          mantle: ctx.createPattern(pattern('diag', C.mantle0), 'repeat'),
        };
      }
      const d = this.data;
      if (!d) {
        ctx.fillStyle = 'rgba(200,214,230,0.45)';
        ctx.font = '12px system-ui, sans-serif';
        ctx.textAlign = 'center';
        ctx.fillText('Pick two points on the planet to slice a cross-section', w / 2, h / 2);
        return;
      }
      const S = d.samples;
      const n = S.length;
      const total = d.total_distance_km || S[n - 1].dist_km || 1;
      const sea = d.sea_level_m || 0;
      const L = 58, R = 14, T = 10, B = 22, GAP = 16;
      const plotW = w - L - R;
      const availH = h - T - B - GAP;
      const h1 = Math.round(availH * 0.44), h2 = availH - h1;
      const y1 = T, y2 = T + h1 + GAP;
      const X = (km) => L + (km / total) * plotW;
      // solid-earth surface: the seafloor under water whichever way the server reports elevation
      const surf = (s) => {
        const e = U.isNum(s.elevation_m) ? s.elevation_m : 0;
        return s.water_depth_m > 0 ? Math.min(e, sea - s.water_depth_m) : e;
      };

      /* ---------- panel 1: surface profile ---------- */
      const DRAPE = 26; // px for the 0..400 m noddy strip
      let zMax = -Infinity, zMin = Infinity;
      for (const s of S) {
        const top = Math.max(surf(s) + (s.ice_m || 0), sea);
        zMax = Math.max(zMax, top);
        zMin = Math.min(zMin, surf(s));
      }
      const zPad = Math.max(200, (zMax - zMin) * 0.08);
      zMax += zPad;
      zMin -= zPad;
      const pH = h1 - DRAPE;
      const Y1 = (z) => y1 + ((zMax - z) / (zMax - zMin || 1)) * pH;
      this._frame(ctx, L, y1, plotW, h1);
      ctx.save();
      ctx.beginPath();
      ctx.rect(L, y1, plotW, h1);
      ctx.clip();
      const sky = ctx.createLinearGradient(0, y1, 0, y1 + h1);
      sky.addColorStop(0, C.sky0);
      sky.addColorStop(1, C.sky1);
      ctx.fillStyle = sky;
      ctx.fillRect(L, y1, plotW, h1);
      // water body
      const wg = ctx.createLinearGradient(0, Y1(sea), 0, Y1(zMin));
      wg.addColorStop(0, C.water0);
      wg.addColorStop(1, C.water1);
      ctx.fillStyle = wg;
      ctx.beginPath();
      ctx.moveTo(X(S[0].dist_km), Y1(sea));
      for (const s of S) ctx.lineTo(X(s.dist_km), Y1(sea));
      for (let i = n - 1; i >= 0; i--) ctx.lineTo(X(S[i].dist_km), Y1(Math.min(surf(S[i]), sea)));
      ctx.closePath();
      ctx.fill();
      // sea level line
      ctx.strokeStyle = 'rgba(127,227,245,0.55)';
      ctx.setLineDash([3, 4]);
      ctx.beginPath();
      ctx.moveTo(L, Math.round(Y1(sea)) + 0.5);
      ctx.lineTo(L + plotW, Math.round(Y1(sea)) + 0.5);
      ctx.stroke();
      ctx.setLineDash([]);
      // ground body (shaded by surface rock) down to the drape
      const colW = plotW / Math.max(1, n - 1);
      for (let i = 0; i < n; i++) {
        const s = S[i];
        const x = X(s.dist_km) - colW / 2;
        const ys = Y1(surf(s));
        ctx.fillStyle = U.rgba(U.rockColor(s.surface_rock), 0.85);
        ctx.fillRect(x, ys, colW + 0.6, y1 + pH - ys);
        // noddy drape: 5 slices from 0 to -400 m, pinned under the profile floor
        const rocks = s.subsurface_rocks || [];
        const sl = DRAPE / Math.max(1, rocks.length);
        rocks.forEach((r, k) => {
          ctx.fillStyle = U.rockColor(r);
          ctx.fillRect(x, y1 + pH + k * sl, colW + 0.6, sl + 0.4);
        });
      }
      // vertical shading gradient over the ground for depth
      const sh = ctx.createLinearGradient(0, y1, 0, y1 + pH);
      sh.addColorStop(0, 'rgba(0,0,0,0)');
      sh.addColorStop(1, 'rgba(0,0,0,0.35)');
      ctx.fillStyle = sh;
      ctx.beginPath();
      ctx.moveTo(X(S[0].dist_km), Y1(surf(S[0])));
      for (const s of S) ctx.lineTo(X(s.dist_km), Y1(surf(s)));
      ctx.lineTo(L + plotW, y1 + pH);
      ctx.lineTo(L, y1 + pH);
      ctx.closePath();
      ctx.fill();
      // ice
      ctx.fillStyle = C.ice;
      ctx.beginPath();
      let inIce = false;
      for (const s of S) {
        if ((s.ice_m || 0) > 1) {
          const top = Math.max(surf(s), sea) + s.ice_m;
          if (!inIce) {
            ctx.moveTo(X(s.dist_km), Y1(Math.max(surf(s), sea)));
            inIce = true;
          }
          ctx.lineTo(X(s.dist_km), Y1(top));
        } else if (inIce) {
          ctx.lineTo(X(s.dist_km), Y1(Math.max(surf(s), sea)));
          inIce = false;
        }
      }
      if (inIce) ctx.lineTo(X(S[n - 1].dist_km), Y1(Math.max(surf(S[n - 1]), sea)));
      ctx.fill();
      // surface line
      ctx.strokeStyle = 'rgba(255,240,220,0.9)';
      ctx.lineWidth = 1.25;
      ctx.beginPath();
      S.forEach((s, i) => (i ? ctx.lineTo(X(s.dist_km), Y1(surf(s))) : ctx.moveTo(X(s.dist_km), Y1(surf(s)))));
      ctx.stroke();
      // drape separator
      ctx.fillStyle = 'rgba(5,8,12,0.65)';
      ctx.fillRect(L, y1 + pH - 0.5, plotW, 1);
      ctx.restore();
      // labels
      this._label(ctx, L + 6, y1 + 12, 'SURFACE PROFILE');
      this._label(ctx, L + 6, y1 + pH + 11, 'NODDY 0–400 m', 'rgba(5,8,12,0.75)', '#eee');
      this._yAxis(ctx, L, y1, pH, zMin, zMax, (z) => (Math.abs(z) >= 1000 ? (z / 1000).toFixed(1) + ' km' : Math.round(z) + ' m'), Y1);
      const kmPerPx = total / plotW, mPerPx = (zMax - zMin) / pH;
      const ve1 = (kmPerPx * 1000) / mPerPx;

      /* ---------- panel 2: crust to Moho ---------- */
      let mohoMin = Infinity, topMax = -Infinity;
      const col = S.map((s) => {
        const z0 = surf(s);
        const zs = z0 - (s.h_sed_m || 0), zf = zs - (s.h_felsic_m || 0), zm = zf - (s.h_mafic_m || 0);
        mohoMin = Math.min(mohoMin, zm);
        topMax = Math.max(topMax, Math.max(z0, sea));
        return { z0, zs, zf, zm, s };
      });
      const zTop2 = topMax + 2000, zBot2 = mohoMin - Math.max(6000, (topMax - mohoMin) * 0.12);
      const Y2 = (z) => y2 + ((zTop2 - z) / (zTop2 - zBot2 || 1)) * h2;
      this._frame(ctx, L, y2, plotW, h2);
      ctx.save();
      ctx.beginPath();
      ctx.rect(L, y2, plotW, h2);
      ctx.clip();
      ctx.fillStyle = C.sky1;
      ctx.fillRect(L, y2, plotW, h2);
      const mg = ctx.createLinearGradient(0, Y2(mohoMin), 0, y2 + h2);
      mg.addColorStop(0, C.mantle0);
      mg.addColorStop(1, C.mantle1);
      ctx.fillStyle = mg;
      ctx.fillRect(L, y2, plotW, h2);
      ctx.fillStyle = this.pat.mantle;
      ctx.globalAlpha = 0.5;
      ctx.fillRect(L, y2, plotW, h2);
      ctx.globalAlpha = 1;
      const band = (upper, lower, fill) => {
        ctx.beginPath();
        col.forEach((q, i) => (i ? ctx.lineTo(X(q.s.dist_km), Y2(upper(q))) : ctx.moveTo(X(q.s.dist_km), Y2(upper(q)))));
        for (let i = n - 1; i >= 0; i--) ctx.lineTo(X(col[i].s.dist_km), Y2(lower(col[i])));
        ctx.closePath();
        ctx.fillStyle = fill;
        ctx.fill();
      };
      band((q) => Math.max(q.z0, sea), (q) => q.z0, C.water0);
      band((q) => q.z0, (q) => q.zs, this.pat.sed);
      band((q) => q.zs, (q) => q.zf, this.pat.felsic);
      band((q) => q.zf, (q) => q.zm, this.pat.mafic);
      // Moho line
      ctx.strokeStyle = 'rgba(255,190,120,0.9)';
      ctx.lineWidth = 1.5;
      ctx.setLineDash([5, 3]);
      ctx.beginPath();
      col.forEach((q, i) => (i ? ctx.lineTo(X(q.s.dist_km), Y2(q.zm)) : ctx.moveTo(X(q.s.dist_km), Y2(q.zm))));
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.strokeStyle = 'rgba(255,240,220,0.85)';
      ctx.lineWidth = 1;
      ctx.beginPath();
      col.forEach((q, i) => (i ? ctx.lineTo(X(q.s.dist_km), Y2(q.z0)) : ctx.moveTo(X(q.s.dist_km), Y2(q.z0))));
      ctx.stroke();
      ctx.restore();
      this._label(ctx, L + 6, y2 + 12, 'LITHOSPHERE TO MOHO');
      // Moho label at the deepest point
      let deepest = 0;
      col.forEach((q, i) => q.zm < col[deepest].zm && (deepest = i));
      ctx.font = '600 9.5px ui-monospace, monospace';
      ctx.fillStyle = 'rgba(255,200,140,0.95)';
      ctx.textAlign = 'center';
      ctx.fillText('MOHO', U.clamp(X(col[deepest].s.dist_km), L + 24, L + plotW - 24), Y2(col[deepest].zm) + 13);
      this._yAxis(ctx, L, y2, h2, zBot2, zTop2, (z) => (z / 1000).toFixed(0) + ' km', Y2);
      const ve2 = (kmPerPx * 1000) / ((zTop2 - zBot2) / h2);

      /* ---------- x axis + VE badges ---------- */
      ctx.fillStyle = C.axis;
      ctx.font = '9.5px ui-monospace, monospace';
      ctx.textAlign = 'center';
      const step = niceStep(total / 7);
      for (let km = 0; km <= total + 1e-6; km += step) {
        const x = X(km);
        ctx.fillText(U.fmtInt(km) + (km === 0 ? '' : ''), x, h - 7);
        ctx.fillStyle = C.grid;
        ctx.fillRect(Math.round(x), y1, 1, h1);
        ctx.fillRect(Math.round(x), y2, 1, h2);
        ctx.fillStyle = C.axis;
      }
      ctx.textAlign = 'right';
      ctx.fillText('km', L - 8, h - 7);
      this._badge(ctx, L + plotW - 6, y1 + 6, 'V.E. ×' + fmtVE(ve1));
      this._badge(ctx, L + plotW - 6, y2 + 6, 'V.E. ×' + fmtVE(ve2));
      // A / B endpoints
      ctx.font = '700 10px ui-monospace, monospace';
      ctx.fillStyle = '#f0a35e';
      ctx.textAlign = 'left';
      ctx.fillText('A', L + 2, h - 7);
      ctx.textAlign = 'right';
      ctx.fillText('B', L + plotW - 2, h - 7);

      /* ---------- hover ---------- */
      if (this.hoverX != null && this.hoverX >= L && this.hoverX <= L + plotW) {
        const km = ((this.hoverX - L) / plotW) * total;
        let idx = 0;
        for (let i = 1; i < n; i++) if (Math.abs(S[i].dist_km - km) < Math.abs(S[idx].dist_km - km)) idx = i;
        const s = S[idx], q = col[idx];
        const x = Math.round(X(s.dist_km)) + 0.5;
        ctx.strokeStyle = 'rgba(255,255,255,0.75)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(x, y1);
        ctx.lineTo(x, y1 + h1);
        ctx.moveTo(x, y2);
        ctx.lineTo(x, y2 + h2);
        ctx.stroke();
        // what lies under the cursor
        let under = null;
        const hy = this.hoverY;
        if (hy >= y1 && hy <= y1 + pH) {
          const z = zMax - ((hy - y1) / pH) * (zMax - zMin);
          under = { label: 'Elevation', value: U.fmtElev(z), what: z > Math.max(surf(s), sea) + (s.ice_m || 0) ? 'Atmosphere' : z > surf(s) + (s.ice_m || 0) ? 'Ocean' : z > surf(s) ? 'Ice' : U.pretty(s.surface_rock) };
        } else if (hy > y1 + pH && hy <= y1 + h1) {
          const rocks = s.subsurface_rocks || [];
          const k = U.clamp(Math.floor(((hy - y1 - pH) / DRAPE) * rocks.length), 0, rocks.length - 1);
          under = { label: 'Depth', value: Math.round((k / Math.max(1, rocks.length - 1)) * 400) + ' m', what: U.pretty(rocks[k]) };
        } else if (hy >= y2 && hy <= y2 + h2) {
          const z = zTop2 - ((hy - y2) / h2) * (zTop2 - zBot2);
          const depth = Math.max(surf(s), sea) - z;
          const what = z > Math.max(q.z0, sea) ? 'Atmosphere' : z > q.z0 ? 'Ocean' : z > q.zs ? 'Sediment' : z > q.zf ? 'Felsic crust' : z > q.zm ? 'Mafic crust' : 'Mantle';
          under = { label: 'Depth', value: U.fmtKm(Math.max(0, depth), 1), what };
        }
        this._readout(s, q, under);
        if (this.cb.onHover) this.cb.onHover(s);
      } else this._readout(null);
    }

    _readout(s, q, under) {
      const el = this.readout;
      if (!el) return;
      if (!s) {
        el.innerHTML = `<span class="muted">Hover the section for a depth readout</span>`;
        return;
      }
      const moho = Math.max(0, -(q.zm - Math.max(q.z0, this.data.sea_level_m || 0)));
      el.innerHTML = `
        <span><em>DIST</em>${U.fmtInt(s.dist_km)} km</span>
        <span><em>POS</em>${U.fmtLatLon(s.lat, s.lon, 1)}</span>
        <span><em>ELEV</em>${U.fmtElev(s.elevation_m)}</span>
        ${s.water_depth_m > 0 ? `<span><em>WATER</em>${U.fmtM(s.water_depth_m)}</span>` : ''}
        ${s.ice_m > 0 ? `<span><em>ICE</em>${U.fmtM(s.ice_m)}</span>` : ''}
        <span><em>SED</em>${U.fmtKm(s.h_sed_m, 2)}</span>
        <span><em>FELSIC</em>${U.fmtKm(s.h_felsic_m)}</span>
        <span><em>MAFIC</em>${U.fmtKm(s.h_mafic_m)}</span>
        <span><em>MOHO</em>${U.fmtKm(moho)}</span>
        <span><em>ROCK</em><i class="sw" style="background:${U.rockColor(s.surface_rock)}"></i>${U.escape(U.pretty(s.surface_rock))}</span>
        ${under ? `<span class="hl"><em>${under.label}</em>${under.value} · ${U.escape(under.what || '—')}</span>` : ''}`;
    }

    _frame(ctx, x, y, w, h) {
      ctx.strokeStyle = 'rgba(255,255,255,0.10)';
      ctx.lineWidth = 1;
      ctx.strokeRect(Math.round(x) - 0.5, Math.round(y) - 0.5, Math.round(w) + 1, Math.round(h) + 1);
    }
    _label(ctx, x, y, text, bg, fg) {
      ctx.font = '600 9px ui-monospace, monospace';
      const tw = ctx.measureText(text).width;
      ctx.fillStyle = bg || 'rgba(7,10,16,0.6)';
      ctx.fillRect(x - 3, y - 9, tw + 6, 12);
      ctx.fillStyle = fg || 'rgba(200,214,230,0.8)';
      ctx.textAlign = 'left';
      ctx.fillText(text, x, y);
    }
    _badge(ctx, xr, y, text) {
      ctx.font = '600 9px ui-monospace, monospace';
      const tw = ctx.measureText(text).width;
      ctx.fillStyle = 'rgba(7,10,16,0.7)';
      ctx.fillRect(xr - tw - 8, y, tw + 8, 14);
      ctx.strokeStyle = 'rgba(240,163,94,0.5)';
      ctx.strokeRect(xr - tw - 8 + 0.5, y + 0.5, tw + 7, 13);
      ctx.fillStyle = '#f0a35e';
      ctx.textAlign = 'right';
      ctx.fillText(text, xr - 4, y + 10);
    }
    _yAxis(ctx, L, y, h, zMin, zMax, fmt, Y) {
      const step = niceStep((zMax - zMin) / 4);
      ctx.font = '9.5px ui-monospace, monospace';
      ctx.textAlign = 'right';
      for (let z = Math.ceil(zMin / step) * step; z <= zMax; z += step) {
        const yy = Y(z);
        if (yy < y + 4 || yy > y + h - 2) continue;
        ctx.fillStyle = C.axis;
        ctx.fillText(fmt(z), L - 7, yy + 3);
        ctx.fillStyle = 'rgba(200,214,230,0.25)';
        ctx.fillRect(L - 4, Math.round(yy), 4, 1);
      }
    }
  }

  function niceStep(raw) {
    const p = Math.pow(10, Math.floor(Math.log10(Math.max(raw, 1e-9))));
    const m = raw / p;
    return (m < 1.5 ? 1 : m < 3.5 ? 2 : m < 7.5 ? 5 : 10) * p;
  }
  function fmtVE(v) {
    return v >= 10 ? Math.round(v).toString() : v.toFixed(1);
  }

  DT.SectionView = SectionView;
})();
