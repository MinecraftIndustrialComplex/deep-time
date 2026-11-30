/* Deep Time V2 Studio: shared utilities (DOM, formatting, palettes, geodesy, icons). */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = (DT.util = {});

  /* ---------- DOM ---------- */
  U.$ = (sel, root) => (root || document).querySelector(sel);
  U.$$ = (sel, root) => Array.from((root || document).querySelectorAll(sel));

  /** Hyperscript: h('div.card#x', {onclick, style, title}, child, [children], 'text') */
  U.h = function h(tag, attrs, ...children) {
    let tagName = tag;
    let id = null;
    const classes = [];
    const m = tag.match(/^[a-zA-Z0-9-]+/);
    tagName = m ? m[0] : 'div';
    tag.replace(/([.#])([\w-]+)/g, (_, p, n) => {
      if (p === '.') classes.push(n);
      else id = n;
    });
    const svgTags = ['svg', 'path', 'circle', 'line', 'rect', 'g', 'text', 'polyline', 'polygon'];
    const el = svgTags.includes(tagName)
      ? document.createElementNS('http://www.w3.org/2000/svg', tagName)
      : document.createElement(tagName);
    if (id) el.id = id;
    if (classes.length) el.setAttribute('class', classes.join(' '));
    if (attrs && (typeof attrs !== 'object' || attrs instanceof Node || Array.isArray(attrs))) {
      children.unshift(attrs);
      attrs = null;
    }
    if (attrs) {
      for (const k in attrs) {
        const v = attrs[k];
        if (v == null || v === false) continue;
        if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
        else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
        else if (k === 'class') el.setAttribute('class', (el.getAttribute('class') ? el.getAttribute('class') + ' ' : '') + v);
        else if (k === 'html') el.innerHTML = v;
        else if (k === 'dataset') Object.assign(el.dataset, v);
        else if (k in el && !svgTags.includes(tagName) && typeof v !== 'string') el[k] = v;
        else el.setAttribute(k, v === true ? '' : v);
      }
    }
    const add = (c) => {
      if (c == null || c === false) return;
      if (Array.isArray(c)) c.forEach(add);
      else el.appendChild(c instanceof Node ? c : document.createTextNode(String(c)));
    };
    children.forEach(add);
    return el;
  };

  U.clear = (el) => {
    while (el.firstChild) el.removeChild(el.firstChild);
    return el;
  };

  /* ---------- math ---------- */
  U.clamp = (v, a, b) => (v < a ? a : v > b ? b : v);
  U.lerp = (a, b, t) => a + (b - a) * t;
  U.easeInOut = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
  U.wrapLon = (lon) => ((((lon + 180) % 360) + 360) % 360) - 180;
  U.isNum = (v) => typeof v === 'number' && isFinite(v);

  U.debounce = (fn, ms) => {
    let t = 0;
    const d = (...a) => {
      clearTimeout(t);
      t = setTimeout(() => fn(...a), ms);
    };
    d.cancel = () => clearTimeout(t);
    return d;
  };

  /* ---------- formatting ---------- */
  const NB = ' '; // narrow no-break space
  U.fmt = (v, d = 1) => (U.isNum(v) ? v.toFixed(d) : '—');
  U.fmtInt = (v) => {
    if (!U.isNum(v)) return '—';
    const s = Math.round(Math.abs(v)).toString().replace(/\B(?=(\d{3})+(?!\d))/g, ',');
    return (v < 0 ? '−' : '') + s;
  };
  U.fmtSigned = (v, d = 0) => {
    if (!U.isNum(v)) return '—';
    const s = d ? Math.abs(v).toFixed(d) : U.fmtInt(Math.abs(v));
    return (v < 0 ? '−' : v > 0 ? '+' : '') + s;
  };
  U.fmtLat = (lat, d = 2) => (U.isNum(lat) ? Math.abs(lat).toFixed(d) + '°' + NB + (lat >= 0 ? 'N' : 'S') : '—');
  U.fmtLon = (lon, d = 2) => (U.isNum(lon) ? Math.abs(lon).toFixed(d) + '°' + NB + (lon >= 0 ? 'E' : 'W') : '—');
  U.fmtLatLon = (lat, lon, d = 2) => U.fmtLat(lat, d) + '  ' + U.fmtLon(lon, d);
  U.kToC = (k) => k - 273.15;
  U.fmtK = (k, d = 1) => (U.isNum(k) ? k.toFixed(d) + NB + 'K' : '—');
  U.fmtC = (k, d = 1) => (U.isNum(k) ? U.fmtSigned(k - 273.15, d) + NB + '°C' : '—');
  U.fmtPct = (f, d = 1) => (U.isNum(f) ? (f * 100).toFixed(d) + '%' : '—');
  U.fmtKm = (m, d = 1) => (U.isNum(m) ? (m / 1000).toFixed(d) + NB + 'km' : '—');
  U.fmtM = (m) => (U.isNum(m) ? U.fmtInt(m) + NB + 'm' : '—');
  U.fmtElev = (m) => (U.isNum(m) ? U.fmtSigned(m) + NB + 'm' : '—');
  U.fmtMyr = (t, d = 1) => (U.isNum(t) ? t.toFixed(d) + NB + 'Myr' : '—');
  U.fmtSci = (v, d = 2) => {
    if (!U.isNum(v)) return '—';
    if (v === 0) return '0';
    const e = Math.floor(Math.log10(Math.abs(v)));
    if (e >= -2 && e < 5) return v.toFixed(Math.max(0, d - Math.max(0, e)));
    const sup = { '-': '⁻', 0: '⁰', 1: '¹', 2: '²', 3: '³', 4: '⁴', 5: '⁵', 6: '⁶', 7: '⁷', 8: '⁸', 9: '⁹' };
    const exp = String(e).split('').map((c) => sup[c] || c).join('');
    return (v / Math.pow(10, e)).toFixed(d) + '×10' + exp;
  };
  U.fmtDuration = (s) => (U.isNum(s) ? (s < 60 ? s.toFixed(1) + 's' : Math.floor(s / 60) + 'm ' + Math.round(s % 60) + 's') : '—');

  const ACRONYMS = {
    cu: 'Cu', mo: 'Mo', au: 'Au', ag: 'Ag', fe: 'Fe', zn: 'Zn', pb: 'Pb', ni: 'Ni', pge: 'PGE', u: 'U', sn: 'Sn', w: 'W',
    li: 'Li', ree: 'REE', mvt: 'MVT', bif: 'BIF', lip: 'LIP', vms: 'VMS', sedex: 'SEDEX', iocg: 'IOCG', mc: 'MC',
  };
  /** 'porphyry_cu_mo_au' -> 'Porphyry Cu-Mo-Au' */
  U.pretty = (id) => {
    if (!id) return '—';
    const parts = String(id).replace(/^.*:/, '').split(/[_\s]+/);
    const out = [];
    let elemRun = [];
    const flush = () => {
      if (elemRun.length) out.push(elemRun.join('-'));
      elemRun = [];
    };
    parts.forEach((p, i) => {
      const a = ACRONYMS[p.toLowerCase()];
      if (a && i > 0 && /^[A-Z][a-z]?$|^PGE$|^REE$/.test(a)) elemRun.push(a);
      else {
        flush();
        out.push(a || p.charAt(0).toUpperCase() + p.slice(1));
      }
    });
    flush();
    return out.join(' ');
  };

  U.escape = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

  /* ---------- colour ---------- */
  U.hexToRgb = (hex) => {
    let h = String(hex || '#000').replace('#', '');
    if (h.length === 3) h = h.split('').map((c) => c + c).join('');
    const n = parseInt(h.slice(0, 6), 16) || 0;
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  };
  U.rgba = (hex, a) => {
    const [r, g, b] = U.hexToRgb(hex);
    return `rgba(${r},${g},${b},${a})`;
  };
  U.hsl = (h, s, l) => `hsl(${h},${s}%,${l}%)`;
  U.hash = (s) => {
    let x = 2166136261;
    for (let i = 0; i < s.length; i++) {
      x ^= s.charCodeAt(i);
      x = Math.imul(x, 16777619);
    }
    return x >>> 0;
  };

  /** CSS linear-gradient for a stop list. */
  U.rampCss = (stops, min, max, dir = 'to right') => {
    if (!stops || !stops.length) return 'linear-gradient(to right,#222,#888)';
    const lo = U.isNum(min) ? min : stops[0].value;
    const hi = U.isNum(max) ? max : stops[stops.length - 1].value;
    const span = hi - lo || 1;
    const parts = stops.map((s) => `${s.hex} ${U.clamp(((s.value - lo) / span) * 100, 0, 100).toFixed(2)}%`);
    return `linear-gradient(${dir},${parts.join(',')})`;
  };

  /* USGS-flavoured lithology palette (FGDC-inspired), unknown rocks hash to a muted hue. */
  const ROCK = {
    granite: '#e3a59b', granodiorite: '#d99a8c', diorite: '#b98a7a', tonalite: '#d6a08a', rhyolite: '#ef9aa8',
    andesite: '#a9786a', dacite: '#c58b7d', basalt: '#4e5d63', gabbro: '#3f6a59', dolerite: '#566f66',
    peridotite: '#6c8f3e', komatiite: '#7c9a44', dunite: '#7fa04a', eclogite: '#7c5a6a', tuff: '#cdb68e',
    obsidian: '#2a2630', pumice: '#ddd2bd', gneiss: '#b28fb2', schist: '#9188ad', slate: '#6a7282', phyllite: '#8c8fa6',
    marble: '#dfe6ee', quartzite: '#f0e2c6', migmatite: '#c39ab0', amphibolite: '#557466', granulite: '#a37f98',
    sandstone: '#e9c47c', siltstone: '#cdb58a', mudstone: '#a6977c', shale: '#8a9a7c', claystone: '#a59a84',
    conglomerate: '#dba366', breccia: '#c79262', limestone: '#9fc3e6', dolostone: '#87b0d4', dolomite: '#87b0d4',
    chalk: '#e4eef5', chert: '#c5a07c', evaporite: '#efd2ef', halite: '#f4dcf4', gypsum: '#ead7ee', coal: '#2c2723',
    lignite: '#4a3c2e', ironstone: '#9c4b3a', bif: '#9c4b3a', banded_iron: '#9c4b3a', laterite: '#b5543a',
    alluvium: '#ead9a6', regolith: '#c3ae90', ice: '#e9f4ff', impactite: '#b9a6d9', suevite: '#a99bc9',
    anhydrite: '#e6d3f0', anorthosite: '#d8d4cc', bauxite: '#c66a3c', black_shale: '#4c5448', blueschist: '#5f7fb0',
    carbonatite: '#e0c8a8', clay: '#b8a58a', diamictite: '#a8a090', gravel: '#d6c08e', greenstone: '#5f8f6a',
    greisen: '#c9b9d6', hornfels: '#6f6378', impact_melt: '#8e7cc3', kimberlite: '#3e5a4a', loess: '#e6d29a',
    mud: '#8f826c', pegmatite: '#f2b8b0', phosphorite: '#9fb07a', red_bed: '#c8644a', sand: '#efd896',
    saprolite: '#c9925e', scoria: '#5a3a36', serpentinite: '#4f8f78', skarn: '#9a6f8f', soil: '#8a6a48',
    till: '#b4aa96', travertine: '#efe6cf', volcanic_ash: '#bdb3a6', greywacke: '#8e8a7c',
    aetherstone: '#c48cff', arcane: '#c48cff', crystal: '#b8f2ff', mantle: '#5b4433',
  };
  U.rockColor = (name) => {
    if (!name) return '#555b66';
    const k = String(name).toLowerCase().replace(/\s+/g, '_');
    if (ROCK[k]) return ROCK[k];
    for (const key in ROCK) if (k.includes(key)) return ROCK[key];
    const hh = U.hash(k);
    return U.hsl(hh % 360, 28 + (hh >> 9) % 18, 52 + (hh >> 17) % 14);
  };

  const DEPOSIT = {
    porphyry_cu_mo_au: '#ef7d3c', bif_fe: '#c4473a', coal_seam: '#9a9389', petroleum_trap: '#3cc2a5',
    mvt_zn_pb: '#7fb2ea', placer_au: '#f6c945', impact_ni_cu_pge: '#b79cff', vms: '#ef6f9a', iocg: '#d9663b',
    sedex: '#88a8e0', sedex_zn_pb: '#88a8e0', impact_basin_u: '#d4f25a', impact_diamond: '#e8f4ff',
    impact_hydrothermal_cu_zn_au: '#ff9f80', supergene_cu_blanket: '#4fd1a5', orogenic_au: '#ffd166', kimberlite: '#e6f0ff', laterite_ni: '#9fcf6a',
  };
  const SITE_KIND = { crater: '#d7c7ff', volcano: '#ff5a36', geothermal: '#ff8fb7', landmark: '#e8e8e8', fantasy_node: '#c77dff', deposit: '#f0b35a' };
  U.siteColor = (site) => {
    if (!site) return '#f0b35a';
    if (site.kind && site.kind !== 'deposit' && SITE_KIND[site.kind]) return SITE_KIND[site.kind];
    const cls = site.class_id ? String(site.class_id).replace(/^.*:/, '') : '';
    if (cls && DEPOSIT[cls]) return DEPOSIT[cls];
    if (site.class_id) return U.hsl(U.hash(site.class_id) % 360, 70, 62);
    return SITE_KIND[site.kind] || '#f0b35a';
  };
  U.classColor = (c) => {
    const cls = String(c || '').replace(/^.*:/, '');
    return DEPOSIT[cls] || SITE_KIND[cls] || U.hsl(U.hash(cls) % 360, 70, 62);
  };

  const EVENT = {
    orogeny: '#e8a25a', subduction: '#d0674a', rifting: '#f2c14e', lip_eruption: '#ff4d3d', impact: '#d9c8ff',
    ice_age: '#7fd6f2', mineralization: '#f6c945', supercontinent_breakup: '#ff9a4d', regime_transition: '#e879f9',
    dynamic_impulse: '#b6f04a',
  };
  U.eventColor = (kind) => EVENT[kind] || '#c9d2dc';

  /* Koppen-ish names for codes, used only when the server omits a name. */
  U.regimeName = (r) => (r ? U.pretty(r).replace('Lid', 'lid') : '—');

  /* ---------- geodesy ---------- */
  const D2R = Math.PI / 180;
  U.D2R = D2R;
  U.toVec = (lat, lon) => {
    const p = lat * D2R, l = lon * D2R;
    return [Math.cos(p) * Math.sin(l), Math.sin(p), Math.cos(p) * Math.cos(l)];
  };
  U.toLatLon = (v) => {
    const n = Math.hypot(v[0], v[1], v[2]) || 1;
    return { lat: Math.asin(U.clamp(v[1] / n, -1, 1)) / D2R, lon: Math.atan2(v[0], v[2]) / D2R };
  };
  U.angDist = (lat0, lon0, lat1, lon1) => {
    const a = U.toVec(lat0, lon0), b = U.toVec(lat1, lon1);
    return Math.acos(U.clamp(a[0] * b[0] + a[1] * b[1] + a[2] * b[2], -1, 1));
  };
  /** Points along the great circle from A to B (slerp), n+1 points. */
  U.greatCircle = (lat0, lon0, lat1, lon1, n = 64) => {
    const a = U.toVec(lat0, lon0), b = U.toVec(lat1, lon1);
    const w = Math.acos(U.clamp(a[0] * b[0] + a[1] * b[1] + a[2] * b[2], -1, 1));
    const out = [];
    if (w < 1e-6) return [{ lat: lat0, lon: lon0 }, { lat: lat1, lon: lon1 }];
    const s = Math.sin(w);
    for (let i = 0; i <= n; i++) {
      const t = i / n;
      const ka = Math.sin((1 - t) * w) / s, kb = Math.sin(t * w) / s;
      out.push(U.toLatLon([a[0] * ka + b[0] * kb, a[1] * ka + b[1] * kb, a[2] * ka + b[2] * kb]));
    }
    return out;
  };

  /* ---------- toasts ---------- */
  U.toast = (msg, kind = 'info', ms = 3600) => {
    const host = document.getElementById('toasts');
    if (!host) return;
    const t = U.h('div.toast.' + kind, U.h('span.toast-dot'), U.h('span', msg));
    host.appendChild(t);
    requestAnimationFrame(() => t.classList.add('in'));
    setTimeout(() => {
      t.classList.remove('in');
      setTimeout(() => t.remove(), 350);
    }, ms);
  };

  /* ---------- icons (16px, 1.5 stroke) ---------- */
  const P = {
    globe: '<circle cx="8" cy="8" r="6.25"/><path d="M1.75 8h12.5M8 1.75c1.9 1.8 2.8 3.9 2.8 6.25S9.9 12.45 8 14.25C6.1 12.45 5.2 10.35 5.2 8S6.1 3.55 8 1.75z"/>',
    map: '<path d="M1.75 3.5l4-1.5 4.5 1.5 4-1.5v10.5l-4 1.5-4.5-1.5-4 1.5z"/><path d="M5.75 2v10.5M10.25 3.5V14"/>',
    play: '<path d="M4.5 2.75v10.5l8.5-5.25z" fill="currentColor" stroke="none"/>',
    pause: '<rect x="3.75" y="2.75" width="3" height="10.5" rx=".6" fill="currentColor" stroke="none"/><rect x="9.25" y="2.75" width="3" height="10.5" rx=".6" fill="currentColor" stroke="none"/>',
    prev: '<path d="M12 3L6 8l6 5zM4 3v10"/>',
    next: '<path d="M4 3l6 5-6 5zM12 3v10"/>',
    live: '<circle cx="8" cy="8" r="2" fill="currentColor"/><path d="M4.4 4.4a5.1 5.1 0 000 7.2M11.6 4.4a5.1 5.1 0 010 7.2M2.3 2.3a8 8 0 000 11.4M13.7 2.3a8 8 0 010 11.4"/>',
    layers: '<path d="M8 1.75L14.25 5 8 8.25 1.75 5z"/><path d="M1.75 8L8 11.25 14.25 8M1.75 11L8 14.25 14.25 11"/>',
    runs: '<rect x="2" y="2.25" width="12" height="3.5" rx="1"/><rect x="2" y="7.25" width="12" height="3.5" rx="1"/><path d="M4.5 12.75h7"/>',
    plus: '<path d="M8 2.5v11M2.5 8h11"/>',
    planet: '<circle cx="8" cy="8" r="4.25"/><path d="M2.1 10.6c-1.1 1.6-.9 2.6 1 2.6 2.4 0 6.6-1.9 9.3-4.2 2.7-2.3 3.3-4.4 1.1-4.6"/>',
    sun: '<circle cx="8" cy="8" r="3"/><path d="M8 1v1.6M8 13.4V15M1 8h1.6M13.4 8H15M3.05 3.05l1.13 1.13M11.82 11.82l1.13 1.13M3.05 12.95l1.13-1.13M11.82 4.18l1.13-1.13"/>',
    inspect: '<circle cx="8" cy="8" r="4.5"/><path d="M8 1v3M8 12v3M1 8h3M12 8h3"/><circle cx="8" cy="8" r=".8" fill="currentColor"/>',
    slice: '<circle cx="3" cy="12.5" r="1.6"/><circle cx="13" cy="3.5" r="1.6"/><path d="M4.4 11.4C6 7 9 5.6 11.6 4.6" stroke-dasharray="1.6 1.8"/>',
    section: '<path d="M1.5 6.5l3-2.5 3 1.5 3-3 4 2.5"/><path d="M1.5 9.5h13M1.5 12.5h13" opacity=".7"/><rect x="1.5" y="2" width="13" height="12" rx="1" opacity=".45"/>',
    sites: '<path d="M8 1.75l3.75 4.5L8 14.25 4.25 6.25z"/><path d="M4.25 6.25h7.5"/>',
    history: '<path d="M2 8a6 6 0 106-6 6.2 6.2 0 00-4.5 2"/><path d="M2.75 1.75V4.5H5.5M8 4.75V8l2.25 1.5"/>',
    check: '<path d="M8 1.5l5.5 2v4.2c0 3.3-2.3 5.7-5.5 6.8-3.2-1.1-5.5-3.5-5.5-6.8V3.5z"/><path d="M5.4 8.1l1.8 1.8 3.5-3.6"/>',
    nuke: '<circle cx="8" cy="8" r="1.4" fill="currentColor"/><path d="M8 6.2L5.6 2.1a6.6 6.6 0 014.8 0zM9.6 8.9l4.7.2a6.6 6.6 0 01-2.4 4.1zM6.4 8.9l-2.3 4.3A6.6 6.6 0 011.7 9.1z" fill="currentColor" stroke="none"/>',
    impact: '<circle cx="11" cy="11" r="3"/><path d="M2 2l6 6M4.5 1.75L8.5 6M1.75 4.5L6 8.5"/>',
    reset: '<path d="M2.5 8a5.5 5.5 0 109.6-3.7"/><path d="M12.6 1.75v3h-3"/>',
    trash: '<path d="M2.5 4h11M6 4V2.5h4V4M3.75 4l.75 9.5h7l.75-9.5"/>',
    x: '<path d="M3.5 3.5l9 9M12.5 3.5l-9 9"/>',
    pauseSm: '<path d="M5.5 3.5v9M10.5 3.5v9"/>',
    stop: '<rect x="3.5" y="3.5" width="9" height="9" rx="1"/>',
    chevL: '<path d="M10 3L5 8l5 5"/>',
    chevR: '<path d="M6 3l5 5-5 5"/>',
    chevD: '<path d="M3 6l5 5 5-5"/>',
    dice: '<rect x="2" y="2" width="12" height="12" rx="2.5"/><circle cx="5.5" cy="5.5" r=".9" fill="currentColor"/><circle cx="10.5" cy="10.5" r=".9" fill="currentColor"/><circle cx="8" cy="8" r=".9" fill="currentColor"/>',
    grid: '<circle cx="8" cy="8" r="6.25"/><path d="M1.75 8h12.5M8 1.75v12.5M3 4.5h10M3 11.5h10"/>',
    rotate: '<path d="M13.5 8A5.5 5.5 0 113.9 4.3"/><path d="M2.75 1.5v3.25H6"/>',
    mountain: '<path d="M1.5 13.5l4.5-8 2.75 4.5 1.75-2.5 4 6z"/>',
    search: '<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5l3.5 3.5"/>',
    alert: '<path d="M8 2l6.5 11.5h-13z"/><path d="M8 6.5v3.25M8 11.5v.5"/>',
    keyboard: '<rect x="1.5" y="4" width="13" height="8" rx="1.5"/><path d="M4 6.5h.5M6.5 6.5h.5M9 6.5h.5M11.5 6.5h.5M5 9.5h6"/>',
    target: '<circle cx="8" cy="8" r="6"/><circle cx="8" cy="8" r="3"/><circle cx="8" cy="8" r=".7" fill="currentColor"/>',
    drop: '<path d="M8 1.75c2.6 3.2 4.25 5.6 4.25 7.6a4.25 4.25 0 11-8.5 0c0-2 1.65-4.4 4.25-7.6z"/>',
    snow: '<path d="M8 1.5v13M2.4 4.75l11.2 6.5M2.4 11.25l11.2-6.5M6.2 2.6L8 4l1.8-1.4M6.2 13.4L8 12l1.8 1.4"/>',
    thermo: '<path d="M6.5 9.6V3a1.5 1.5 0 013 0v6.6a3 3 0 11-3 0z"/><path d="M8 7v4.4"/>',
    help: '<circle cx="8" cy="8" r="6.25"/><path d="M6.2 6.2a1.9 1.9 0 113 1.5c-.8.5-1.2.9-1.2 1.8M8 11.4v.4"/>',
    eye: '<path d="M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/>',
    expand: '<path d="M9.5 2.5h4v4M6.5 13.5h-4v-4M13.5 2.5L9 7M2.5 13.5L7 9"/>',
    collapse: '<path d="M13.5 6.5h-4v-4M2.5 9.5h4v4M9.5 6.5l4-4M6.5 9.5l-4 4"/>',
    flux: '<circle cx="8" cy="8" r="2.4"/><circle cx="8" cy="8" r="5.6" stroke-dasharray="1.2 2.2"/>',
  };
  U.icon = (name, cls = '') =>
    `<svg class="ico ${cls}" viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${P[name] || ''}</svg>`;
  U.iconEl = (name, cls) => {
    const span = document.createElement('span');
    span.className = 'ico-wrap';
    span.innerHTML = U.icon(name, cls);
    return span;
  };

  /* ---------- tiny LRU image cache ---------- */
  U.ImageCache = class {
    constructor(limit = 96) {
      this.limit = limit;
      this.map = new Map();
    }
    get(url) {
      let e = this.map.get(url);
      if (e) {
        this.map.delete(url);
        this.map.set(url, e);
        return e.promise;
      }
      const img = new Image();
      img.decoding = 'async';
      const promise = new Promise((res, rej) => {
        img.onload = () => res(img);
        img.onerror = () => {
          this.map.delete(url);
          rej(new Error('image failed: ' + url));
        };
      });
      img.src = url;
      e = { promise };
      this.map.set(url, e);
      while (this.map.size > this.limit) this.map.delete(this.map.keys().next().value);
      return promise;
    }
    has(url) {
      return this.map.has(url);
    }
  };
})();
