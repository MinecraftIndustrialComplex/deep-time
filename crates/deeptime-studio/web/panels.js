/* Deep Time V2 Studio: rail panel renderers. Each renderer rebuilds its own container from app state
 * (DT.app.S) and calls back into app actions; nothing here talks to the network directly. */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});
  const U = DT.util;
  const h = U.h;

  /* Fallback layer catalogue, merged under whatever the server reports in GET /api/runs/:id -> layers. */
  const LAYERS = [
    { id: 'relief', name: 'Shaded relief', group: 'geology', unit: 'm', min: -8000, max: 8000, stops: [{ value: -8000, hex: '#08163a' }, { value: -3000, hex: '#1d4f86' }, { value: -50, hex: '#5aa0c8' }, { value: 0, hex: '#3f7d4a' }, { value: 1500, hex: '#b9a36a' }, { value: 4000, hex: '#8a6a52' }, { value: 8000, hex: '#f4f1ec' }] },
    { id: 'elevation', name: 'Elevation', group: 'geology', unit: 'm', min: -8000, max: 8000, stops: [{ value: -8000, hex: '#0b1d4a' }, { value: 0, hex: '#7fb6d4' }, { value: 1, hex: '#2f6b3a' }, { value: 3000, hex: '#c9a35e' }, { value: 8000, hex: '#ffffff' }] },
    { id: 'crust', name: 'Crustal thickness', group: 'geology', unit: 'km', min: 0, max: 70, stops: [{ value: 0, hex: '#0d1b2a' }, { value: 10, hex: '#2b4c7e' }, { value: 35, hex: '#c08a7c' }, { value: 70, hex: '#ffe2b8' }] },
    { id: 'tectonics', name: 'Tectonics & strain', group: 'geology', unit: '/Myr', min: 0, max: 0.05, stops: [{ value: 0, hex: '#0b1320' }, { value: 0.01, hex: '#7a3b2e' }, { value: 0.03, hex: '#e8a25a' }, { value: 0.05, hex: '#fff1c4' }] },
    { id: 'age', name: 'Crustal age', group: 'geology', unit: 'Myr', min: 0, max: 500, stops: [{ value: 0, hex: '#ff4d3d' }, { value: 100, hex: '#f2c14e' }, { value: 250, hex: '#4fb38a' }, { value: 500, hex: '#2b4c7e' }] },
    { id: 'rock', name: 'Surface bedrock', group: 'geology', categorical: true },
    { id: 'climate', name: 'Köppen climate', group: 'climate', categorical: true },
    { id: 'temperature', name: 'Mean temperature', group: 'climate', unit: 'K', min: 220, max: 320, stops: [{ value: 220, hex: '#2c3e8f' }, { value: 255, hex: '#5cc8e0' }, { value: 280, hex: '#f2e8a0' }, { value: 300, hex: '#e8743b' }, { value: 320, hex: '#8f1d1d' }] },
    { id: 'precipitation', name: 'Precipitation', group: 'climate', unit: 'm/yr', min: 0, max: 3, stops: [{ value: 0, hex: '#f2e3c2' }, { value: 0.5, hex: '#8cc28a' }, { value: 1.5, hex: '#2f8f9d' }, { value: 3, hex: '#1b2f7a' }] },
    { id: 'rivers', name: 'Rivers & drainage', group: 'hydrology', unit: 'm³/s', min: 0, max: 100000, stops: [{ value: 0, hex: '#1a2230' }, { value: 1000, hex: '#2f7fb8' }, { value: 100000, hex: '#9ff0ff' }] },
    { id: 'fantasy', name: 'Fantasy buoyancy', group: 'fantasy', unit: '', min: 0, max: 1, stops: [{ value: 0, hex: '#120a1f' }, { value: 0.5, hex: '#7b3fd1' }, { value: 1, hex: '#f0c8ff' }] },
    { id: 'live_relief', name: 'Live relief + ice', group: 'dynamics', unit: 'm', min: -8000, max: 8000, stops: [{ value: -8000, hex: '#08163a' }, { value: 0, hex: '#3f7d4a' }, { value: 4000, hex: '#8a6a52' }, { value: 8000, hex: '#ffffff' }] },
    { id: 'live_temp', name: 'Live temperature', group: 'dynamics', unit: 'K', min: 200, max: 320, stops: [{ value: 200, hex: '#2c3e8f' }, { value: 250, hex: '#5cc8e0' }, { value: 280, hex: '#f2e8a0' }, { value: 320, hex: '#b3261e' }] },
    { id: 'live_ice', name: 'Snow & sea ice', group: 'dynamics', unit: 'm', min: 0, max: 5, stops: [{ value: 0, hex: '#0d1420' }, { value: 0.5, hex: '#5f86b5' }, { value: 5, hex: '#f4fbff' }] },
    { id: 'fallout', name: 'Fallout & plumes', group: 'dynamics', unit: 'Bq/m²', min: 0, max: 1, stops: [{ value: 0, hex: '#0d1210' }, { value: 0.3, hex: '#3f8f2f' }, { value: 0.7, hex: '#c8f560' }, { value: 1, hex: '#fff6a0' }] },
  ];
  const GROUPS = [
    { id: 'geology', name: 'Geology', accent: 'amber' },
    { id: 'climate', name: 'Climate & hydrology', accent: 'cyan', also: ['hydrology'] },
    { id: 'fantasy', name: 'Fantasy', accent: 'violet' },
    { id: 'dynamics', name: 'Live dynamics', accent: 'emerald' },
  ];

  const P = (DT.panels = { LAYERS, GROUPS });

  P.mergeLayers = (server) => {
    const byId = new Map(LAYERS.map((l) => [l.id, Object.assign({}, l)]));
    (server || []).forEach((l) => {
      if (!l || !l.id) return;
      const base = byId.get(l.id) || {};
      const m = Object.assign({}, base, l);
      if (!l.stops || !l.stops.length) m.stops = base.stops;
      if (l.stops && l.stops.some((s) => s.label)) m.categorical = true;
      byId.set(l.id, m);
    });
    const order = LAYERS.map((l) => l.id);
    return [...byId.values()].sort((a, b) => {
      const ia = order.indexOf(a.id), ib = order.indexOf(b.id);
      return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib);
    });
  };
  P.groupOf = (layer) => {
    const g = layer.group === 'hydrology' ? 'climate' : layer.group;
    return GROUPS.find((x) => x.id === g) || GROUPS[0];
  };

  const ico = (n, cls) => U.iconEl(n, cls);
  const kv = (k, v, cls) => h('div.kv' + (cls ? '.' + cls : ''), h('span.k', k), h('span.v.mono', v));
  const sectionTitle = (t, extra) => h('div.sec-title', h('span', t), extra || null);
  const btn = (label, onclick, cls = '', icon, title) =>
    h('button.btn' + (cls ? '.' + cls.split(' ').join('.') : ''), { onclick, title: title || null }, icon ? ico(icon) : null, label ? h('span', label) : null);
  const statusClass = (st) => 'st-' + (st || 'unknown');
  const presetName = (app, id) => {
    const p = app.S.presets.find((x) => x.id === id);
    return p ? p.name.replace(/\s*\(.*\)$/, '') : U.pretty(id);
  };
  P.presetName = presetName;

  /* ================================================================== RUNS */
  P.runs = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-runs'));
    root.appendChild(
      h('div.row.gap', btn('New planet', () => app.openLeft('create'), 'primary grow', 'plus'), btn('', () => app.refreshRuns(true), 'ghost', 'reset', 'Refresh'))
    );
    if (S.online === false) {
      root.appendChild(h('div.notice.warn', ico('alert'), h('div', h('b', 'Server unreachable'), h('p', 'Start it with ', h('code', 'deeptime-cli watch'), ' and this list refreshes on its own.'))));
      return;
    }
    if (!S.runs.length) {
      root.appendChild(h('div.empty-mini', ico('planet', 'big'), h('p', 'No runs yet.'), h('p.muted', 'Generate a planet to start streaming keyframes.')));
      return;
    }
    const list = h('div.run-list');
    S.runs.forEach((r) => {
      const active = r.status === 'running' || r.status === 'queued';
      const sel = r.id === S.runId;
      const actions = h('div.run-actions');
      const ctl = (icon, title, fn, cls = '') => {
        const b = h('button.icon-btn.sm' + (cls ? '.' + cls : ''), { title, onclick: (e) => (e.stopPropagation(), fn()) }, ico(icon));
        actions.appendChild(b);
      };
      if (r.status === 'running' || r.status === 'queued') ctl('pauseSm', 'Pause', () => app.controlRun(r.id, 'pause'));
      if (r.status === 'paused') ctl('play', 'Resume', () => app.controlRun(r.id, 'resume'));
      if (active || r.status === 'paused') ctl('stop', 'Cancel', () => app.controlRun(r.id, 'cancel'), 'danger');
      if (!active && r.status !== 'paused') ctl('trash', 'Delete', () => app.deleteRun(r.id), 'danger');
      const prog = U.clamp(r.progress != null ? r.progress : r.duration_myr ? r.simulated_myr / r.duration_myr : 0, 0, 1);
      const score = r.validation_score;
      list.appendChild(
        h(
          'div.run-card.' + statusClass(r.status) + (sel ? '.sel' : ''),
          { onclick: () => app.selectRun(r.id), tabindex: 0, onkeydown: (e) => e.key === 'Enter' && app.selectRun(r.id) },
          h('div.run-top', h('i.status-dot'), h('b.mono', r.id), h('span.tag', presetName(app, r.preset)), h('span.muted.mono.small', 'seed ' + r.seed), h('div.flex1'), actions),
          h('div.bar', h('i', { style: { width: (prog * 100).toFixed(1) + '%' } })),
          h(
            'div.run-sub.mono',
            h('span', `${U.fmt(r.simulated_myr, 0)} / ${U.fmt(r.duration_myr, 0)} Myr`),
            h('span', `${r.frame_count || 0} kf`),
            h('span', `N=${r.face_res}`),
            h('span.status-txt', r.status)
          ),
          h(
            'div.run-stats.mono',
            h('span', { title: 'Land fraction' }, U.fmtPct(r.land_fraction, 0) + ' land'),
            h('span', { title: 'Mean surface temperature' }, U.fmtC(r.mean_temp_k)),
            h('span', { title: 'Tectonic regime' }, U.regimeName(r.regime)),
            score ? h('span.score' + (score.passed === score.total ? '.ok' : ''), { title: 'Earth observables passed' }, `${score.passed}/${score.total} ✓`) : null
          )
        )
      );
    });
    root.appendChild(list);
  };

  /* ================================================================== CREATE */
  const FIELDS = [
    { k: 'duration_myr', label: 'Duration', unit: 'Myr', min: 20, max: 1000, step: 10, d: 0 },
    { k: 'dt_myr', label: 'Timestep', unit: 'Myr', min: 0.5, max: 10, step: 0.5, d: 1 },
    { k: 'water_inventory_m', label: 'Water inventory', unit: 'm GEL', min: 0, max: 6000, step: 20, d: 0, accent: 'cyan' },
    { k: 'solar_constant_w_m2', label: 'Solar flux', unit: 'W/m²', min: 200, max: 3200, step: 5, d: 0, accent: 'amber' },
    { k: 'obliquity_deg', label: 'Obliquity', unit: '°', min: 0, max: 90, step: 0.1, d: 1 },
    { k: 'yield_stress_mpa', label: 'Lithosphere yield stress', unit: 'MPa', min: 5, max: 400, step: 1, d: 0, accent: 'amber' },
    { k: 'initial_felsic_fraction', label: 'Initial felsic fraction', unit: '', min: 0, max: 0.8, step: 0.01, d: 2 },
    { k: 'impact_flux_scale', label: 'Impact flux', unit: '×', min: 0, max: 5, step: 0.1, d: 1 },
    { k: 'radius_km', label: 'Radius', unit: 'km', min: 1000, max: 12000, step: 10, d: 0 },
    { k: 'gravity_m_s2', label: 'Gravity', unit: 'm/s²', min: 0.5, max: 25, step: 0.01, d: 2 },
  ];
  const PRESET_GLYPH = { earthlike: ['#5cc8e0', '#4fb38a'], marslike: ['#d0674a', '#e8a25a'], venuslike: ['#f2c14e', '#c4473a'], europalike: ['#e9f4ff', '#7fb2ea'], aether_fantasy: ['#c77dff', '#5cc8e0'] };

  P.create = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-create'));
    if (!S.presets.length) {
      root.appendChild(h('div.empty-mini', h('p.muted', S.online === false ? 'Presets unavailable while the server is unreachable.' : 'Loading presets…')));
      return;
    }
    const F = S.form;
    root.appendChild(sectionTitle('Preset'));
    const grid = h('div.preset-grid');
    S.presets.forEach((p) => {
      const g = PRESET_GLYPH[p.id] || ['#9aa7b4', '#5d6b78'];
      grid.appendChild(
        h(
          'button.preset' + (F.preset === p.id ? '.on' : ''),
          { onclick: () => app.choosePreset(p.id), title: p.description || '' },
          h('span.pglyph', { style: { background: `radial-gradient(circle at 35% 30%, ${g[0]}, ${g[1]} 60%, #05070a 100%)` } }),
          h('span.pname', p.name.replace(/\s*\(.*\)$/, '')),
          h('span.pdesc', (p.name.match(/\((.*)\)/) || [])[1] || '')
        )
      );
    });
    root.appendChild(grid);
    const cur = S.presets.find((p) => p.id === F.preset);
    if (cur && cur.description) root.appendChild(h('p.preset-desc', cur.description));

    root.appendChild(sectionTitle('Identity & resolution'));
    const seed = h('input.num.mono', { type: 'number', value: F.seed, min: 0, step: 1, oninput: (e) => (F.seed = parseInt(e.target.value, 10) || 0) });
    root.appendChild(
      h('div.field', h('label', 'Seed'), h('div.row.gap', seed, btn('', () => {
        F.seed = Math.floor(Math.random() * 2 ** 31);
        seed.value = F.seed;
      }, 'ghost', 'dice', 'Random seed')))
    );
    const cells = h('span.mono.muted.small');
    const setCells = () => (cells.textContent = `6 × ${F.face_res}² = ${U.fmtInt(6 * F.face_res * F.face_res)} cells`);
    const res = h('div.seg.full');
    [16, 24, 32, 48].forEach((n) =>
      res.appendChild(
        h('button' + (F.face_res === n ? '.on' : ''), {
          onclick: (e) => {
            F.face_res = n;
            U.$$('button', res).forEach((b) => b.classList.toggle('on', b === e.currentTarget));
            setCells();
          },
        }, 'N=' + n)
      )
    );
    setCells();
    root.appendChild(h('div.field', h('label', 'Cube-sphere resolution', cells), res));

    root.appendChild(sectionTitle('Physics'));
    FIELDS.forEach((f) => {
      if (F[f.k] == null) return;
      const out = h('span.val.mono', fmtField(F[f.k], f));
      const input = h('input.range' + (f.accent ? '.' + f.accent : ''), {
        type: 'range', min: f.min, max: f.max, step: f.step, value: F[f.k],
        oninput: (e) => {
          F[f.k] = parseFloat(e.target.value);
          out.textContent = fmtField(F[f.k], f);
          paintRange(e.target);
        },
      });
      paintRange(input);
      root.appendChild(h('div.field.slider', h('label', f.label, out), input));
    });

    root.appendChild(sectionTitle('Coupled fantasy field'));
    const dens = h('div.field.slider' + (F.fantasy_enabled ? '' : '.disabled'));
    const densOut = h('span.val.mono', fmtField(F.fantasy_density_offset, { unit: 'kg/m³', d: 0 }));
    const densIn = h('input.range.violet', {
      type: 'range', min: -1200, max: 0, step: 10, value: F.fantasy_density_offset, disabled: !F.fantasy_enabled,
      oninput: (e) => {
        F.fantasy_density_offset = parseFloat(e.target.value);
        densOut.textContent = fmtField(F.fantasy_density_offset, { unit: 'kg/m³', d: 0 });
        paintRange(e.target);
      },
    });
    paintRange(densIn);
    dens.append(h('label', 'Buoyancy density offset', densOut), densIn);
    root.appendChild(
      toggle('Fantasy buoyancy (aether) coupled to mantle', F.fantasy_enabled, (v) => {
        F.fantasy_enabled = v;
        densIn.disabled = !v;
        dens.classList.toggle('disabled', !v);
      }, 'violet')
    );
    root.appendChild(dens);

    const est = Math.round((6 * F.face_res * F.face_res * (F.duration_myr / (F.dt_myr || 2))) / 1000);
    root.appendChild(
      h('div.create-foot',
        h('div.mono.small.muted', `${U.fmtInt(F.duration_myr / (F.dt_myr || 2))} steps · ~${U.fmtInt(est)}k cell-steps`),
        btn(S.creating ? 'Starting…' : 'Generate planet', () => app.createRun(), 'primary big' + (S.creating ? ' busy' : ''), 'planet'))
    );
  };
  function fmtField(v, f) {
    return (U.isNum(v) ? v.toFixed(f.d || 0) : '—') + (f.unit ? ' ' + f.unit : '');
  }
  function paintRange(el) {
    const min = parseFloat(el.min), max = parseFloat(el.max), v = parseFloat(el.value);
    el.style.setProperty('--p', (((v - min) / (max - min || 1)) * 100).toFixed(2) + '%');
  }
  P.paintRange = paintRange;
  function toggle(label, on, fn, accent) {
    const t = h('button.toggle' + (on ? '.on' : '') + (accent ? '.' + accent : ''), { role: 'switch', 'aria-checked': String(!!on) }, h('i'), h('span', label));
    t.addEventListener('click', () => {
      const v = !t.classList.contains('on');
      t.classList.toggle('on', v);
      t.setAttribute('aria-checked', String(v));
      fn(v);
    });
    return t;
  }
  P.toggle = toggle;

  /* ================================================================== LAYERS */
  P.layers = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-layers'));
    const dynOk = !!(S.dyn && S.dyn.available);
    let n = 0;
    GROUPS.forEach((g) => {
      const items = S.layers.filter((l) => P.groupOf(l).id === g.id);
      if (!items.length) return;
      if (g.id === 'fantasy' && !S.fantasy && S.layer !== 'fantasy') {
        // keep the fantasy layer available but quiet for non-fantasy runs
      }
      const locked = g.id === 'dynamics' && !dynOk;
      root.appendChild(sectionTitle(g.name, locked ? h('span.tag.dim', 'after completion') : null));
      const list = h('div.layer-list.' + g.accent);
      items.forEach((l) => {
        const idx = g.id !== 'dynamics' ? ++n : null;
        const sw = l.categorical ? h('span.lsw.cat', { style: { background: catSwatch(l) } }) : h('span.lsw', { style: { background: U.rampCss(l.stops, l.min, l.max) } });
        list.appendChild(
          h(
            'button.layer' + (S.layer === l.id ? '.on' : '') + (locked ? '.locked' : ''),
            { onclick: () => (locked ? U.toast('Live dynamics layers unlock when the run completes.', 'warn') : app.setLayer(l.id)), title: l.name },
            sw,
            h('span.lname', l.name),
            h('span.lunit.mono', l.unit || ''),
            idx && idx <= 9 ? h('kbd', String(idx)) : null
          )
        );
      });
      root.appendChild(list);
    });

    root.appendChild(sectionTitle('Overlays'));
    const O = S.overlays;
    const grid = h('div.toggle-grid');
    const t = (k, label, accent) => grid.appendChild(toggle(label, O[k], (v) => app.setOverlay(k, v), accent));
    t('graticule', 'Graticule');
    t('sites', 'Mineral sites', 'amber');
    t('events', 'Causal events', 'amber');
    t('light', 'Sun shading');
    t('atmosphere', 'Atmosphere');
    t('stars', 'Starfield');
    t('autoRotate', 'Auto-rotate');
    t('relief3d', '3D relief', 'amber');
    root.appendChild(grid);
    const out = h('span.val.mono', S.exag + '×');
    const r = h('input.range.amber', {
      type: 'range', min: 0, max: 100, step: 1, value: S.exag, disabled: !O.relief3d,
      oninput: (e) => {
        out.textContent = e.target.value + '×';
        paintRange(e.target);
        app.setExaggeration(parseFloat(e.target.value));
      },
    });
    paintRange(r);
    root.appendChild(h('div.field.slider' + (O.relief3d ? '' : '.disabled'), h('label', 'Vertical exaggeration', out), r));
    if (!app.vp.webgl) root.appendChild(h('div.notice', ico('alert'), h('div', 'WebGL is unavailable, so the studio runs on the 2D map.')));
  };
  function catSwatch(l) {
    const s = (l.stops || []).slice(0, 8);
    if (!s.length) return 'conic-gradient(#e3a59b 0 25%, #9fc3e6 0 50%, #4e5d63 0 75%, #e9c47c 0)';
    const step = 100 / s.length;
    return 'linear-gradient(to right,' + s.map((x, i) => `${x.hex} ${(i * step).toFixed(1)}% ${((i + 1) * step).toFixed(1)}%`).join(',') + ')';
  }

  /* ================================================================== LEGEND */
  P.legend = (app) => {
    const S = app.S;
    const el = U.clear(document.getElementById('legend'));
    const l = S.layers.find((x) => x.id === S.layer);
    if (!l || !S.runId) {
      el.classList.add('hidden');
      return;
    }
    el.classList.remove('hidden');
    const g = P.groupOf(l);
    el.appendChild(h('div.lg-head', h('span.dot.' + g.accent), h('b', l.name), h('span.muted.small', g.name)));
    if (l.categorical) {
      const stops = (l.stops || []).slice(0, 14);
      const grid = h('div.lg-cats');
      stops.forEach((s) => grid.appendChild(h('span.lg-cat', { title: s.label || String(s.value) }, h('i', { style: { background: s.hex } }), h('span', s.label || String(s.value)))));
      if (!stops.length) grid.appendChild(h('span.muted.small', 'Categorical'));
      el.appendChild(grid);
      return;
    }
    el.appendChild(h('div.lg-bar', { style: { background: U.rampCss(l.stops, l.min, l.max) } }));
    const fmt = (v) => {
      if (!U.isNum(v)) return '—';
      const a = Math.abs(v);
      if (Number.isInteger(v) || a >= 100) return U.fmtInt(v);
      return a >= 1 ? v.toFixed(1) : v.toFixed(2);
    };
    const mid = U.isNum(l.min) && U.isNum(l.max) ? (l.min + l.max) / 2 : null;
    el.appendChild(h('div.lg-ticks.mono', h('span', fmt(l.min)), h('span', fmt(mid)), h('span', fmt(l.max) + (l.unit ? ' ' + l.unit : ''))));
  };

  /* ================================================================== DYNAMICS */
  const NUKE = {
    single: { label: 'Single', mass_kg: 2.5e5, soot_tg: 1, note: 'one warhead' },
    regional: { label: 'Regional', mass_kg: 2.5e6, soot_tg: 15, note: 'regional exchange' },
    global: { label: 'Global', mass_kg: 2.5e7, soot_tg: 150, note: 'full nuclear winter' },
  };
  const IMPACT = {
    tunguska: { label: 'Tunguska', energy: 4.2e16 },
    chicxulub: { label: 'Chicxulub', energy: 4.2e23 },
    sudbury: { label: 'Sudbury', energy: 1.0e24 },
  };
  P.NUKE = NUKE;
  P.IMPACT = IMPACT;

  P.dynamics = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-dynamics'));
    const d = S.dyn;
    if (!S.runId) {
      root.appendChild(h('div.empty-mini', h('p.muted', 'Select a run first.')));
      return;
    }
    if (!d || !d.available) {
      const r = app.summary() || {};
      root.appendChild(
        h('div.locked-card', ico('sun', 'big'), h('b', 'Live dynamics unlock when the run completes'),
          h('p.muted', 'Seasons, sea-ice, winds, aerosols and tracer plumes run on the finished planet.'),
          h('div.bar', h('i', { style: { width: U.clamp((r.progress || 0) * 100, 0, 100).toFixed(1) + '%' } })),
          h('span.mono.small.muted', `${U.fmt(r.simulated_myr, 0)} / ${U.fmt(r.duration_myr, 0)} Myr`))
      );
      return;
    }
    // ---- status block
    const base = S.dynHist.length ? S.dynHist[0].t : d.global_mean_temp_k;
    const dT = d.global_mean_temp_k - base;
    root.appendChild(
      h('div.dyn-status',
        seasonDial(d.day_of_year, S.obliquity),
        h('div.dyn-temp',
          h('span.k', 'Global mean'),
          h('span.big.mono', U.fmt(d.global_mean_temp_k, 1), h('small', ' K')),
          h('span.mono.small', U.fmtC(d.global_mean_temp_k), ' ', U.isNum(dT) && Math.abs(dT) > 0.05 ? h('b.' + (dT < 0 ? 'cold' : 'hot'), ` ${dT > 0 ? '▲' : '▼'} ${Math.abs(dT).toFixed(1)} K`) : null)))
    );
    root.appendChild(tempSpark(S.dynHist));
    root.appendChild(
      h('div.kv-grid',
        kv('N sea ice', U.fmt(d.north_sea_ice_pct, 1) + '%', 'cyan'),
        kv('S sea ice', U.fmt(d.south_sea_ice_pct, 1) + '%', 'cyan'),
        kv('Aerosol τ', U.fmt(d.aerosol_tau, 2)),
        kv('Solar', U.fmt(d.solar_flux_mult, 2) + '×'),
        kv('Elapsed', U.fmtInt(d.total_days) + ' d'),
        kv('Epoch', U.fmtInt(d.epoch)))
    );
    if (d.active_tracers && d.active_tracers.length)
      root.appendChild(h('div.chips', d.active_tracers.map((t) => h('span.chip.rad', ico('nuke'), U.pretty(t)))));

    // ---- seasons
    root.appendChild(sectionTitle('Seasonal cycle'));
    root.appendChild(
      h('div.row.gap',
        btn(S.seasons ? 'Pause seasons' : 'Play seasons', () => app.toggleSeasons(), 'grow ' + (S.seasons ? 'active cyan' : 'cyan'), S.seasons ? 'pause' : 'play', 'Shift+Space'),
        btn('+30 d', () => app.stepDynamics(30), 'ghost'))
    );
    const seg = h('div.seg.full.small');
    [2, 5, 10, 30].forEach((n) => seg.appendChild(h('button' + (S.seasonDays === n ? '.on' : ''), { onclick: () => app.setSeasonDays(n) }, n + ' d/tick')));
    root.appendChild(seg);

    // ---- dyson swarm
    root.appendChild(sectionTitle('Dyson swarm · solar flux'));
    const out = h('span.val.mono', S.dyson.toFixed(2) + '× S₀');
    const r = h('input.range.flux', {
      type: 'range', min: 0.1, max: 5, step: 0.05, value: S.dyson,
      oninput: (e) => {
        const v = parseFloat(e.target.value);
        out.textContent = v.toFixed(2) + '× S₀';
        paintRange(e.target);
        app.setDyson(v);
      },
    });
    paintRange(r);
    root.appendChild(h('div.field.slider', h('label', 'Flux multiplier', out), r, h('div.range-labels.mono', h('span', '0.1× shade'), h('span', '1×'), h('span', '5× melt'))));

    // ---- nuke
    root.appendChild(sectionTitle('Nuclear winter & fallout'));
    const ns = h('div.seg.full.small');
    Object.entries(NUKE).forEach(([k, v]) => ns.appendChild(h('button' + (S.nukeScale === k ? '.on' : ''), { onclick: () => app.setNukeScale(k), title: v.note }, v.label)));
    const nk = NUKE[S.nukeScale];
    root.appendChild(ns);
    root.appendChild(h('div.mono.small.muted.pad', `Cs-137 ${U.fmtSci(nk.mass_kg, 1)} kg · soot ${nk.soot_tg} Tg · τ 6 yr`));
    root.appendChild(btn(S.tool === 'nuke' ? 'Nuke armed: click the planet' : 'Arm nuke tool', () => app.setTool(S.tool === 'nuke' ? 'inspect' : 'nuke'), 'full rad' + (S.tool === 'nuke' ? ' active' : ''), 'nuke', 'N'));

    // ---- impact
    root.appendChild(sectionTitle('Asteroid impact'));
    const is = h('div.seg.full.small');
    Object.entries(IMPACT).forEach(([k, v]) => is.appendChild(h('button' + (S.impactPreset === k ? '.on' : ''), { onclick: () => app.setImpactPreset(k) }, v.label)));
    root.appendChild(is);
    root.appendChild(h('div.mono.small.muted.pad', `${U.fmtSci(IMPACT[S.impactPreset].energy, 1)} J`));
    root.appendChild(
      h('div.row.gap',
        btn(S.tool === 'impact' ? 'Armed: click a target' : 'Arm impact tool', () => app.setTool(S.tool === 'impact' ? 'inspect' : 'impact'), 'grow violet' + (S.tool === 'impact' ? ' active' : ''), 'impact', 'M'),
        btn('Yucatán', () => app.impactAt({ lat: 21.3, lon: -89.5 }), 'ghost', 'target', 'Strike the Chicxulub site (21.3° N, 89.5° W)'))
    );

    root.appendChild(h('div.sep'));
    root.appendChild(btn('Reset dynamics to baseline', () => app.resetDynamics(), 'full danger-ghost', 'reset'));
  };

  function seasonDial(day, obliq) {
    const size = 92, c = size / 2, r = 36;
    const svg = h('svg.dial', { viewBox: `0 0 ${size} ${size}`, width: size, height: size });
    svg.appendChild(h('circle', { cx: c, cy: c, r, fill: 'none', stroke: 'rgba(255,255,255,0.1)', 'stroke-width': 6 }));
    const months = 'JFMAMJJASOND';
    for (let m = 0; m < 12; m++) {
      const a = (m / 12) * Math.PI * 2 - Math.PI / 2;
      svg.appendChild(h('line', { x1: c + Math.cos(a) * (r - 3), y1: c + Math.sin(a) * (r - 3), x2: c + Math.cos(a) * (r + 3), y2: c + Math.sin(a) * (r + 3), stroke: 'rgba(255,255,255,0.25)', 'stroke-width': 1 }));
      const t = h('text', { x: c + Math.cos(a + 0.26) * (r + 9.5), y: c + Math.sin(a + 0.26) * (r + 9.5) + 2.5, 'text-anchor': 'middle', 'font-size': 6.5, fill: 'rgba(200,214,230,0.5)' });
      t.textContent = months[m];
      svg.appendChild(t);
    }
    const f = (((day || 0) % 365) + 365) % 365 / 365;
    const a = f * Math.PI * 2 - Math.PI / 2;
    const large = f > 0.5 ? 1 : 0;
    if (f > 0.001)
      svg.appendChild(h('path', { d: `M ${c} ${c - r} A ${r} ${r} 0 ${large} 1 ${c + Math.cos(a) * r} ${c + Math.sin(a) * r}`, fill: 'none', stroke: 'var(--cyan)', 'stroke-width': 6, 'stroke-linecap': 'butt', opacity: 0.85 }));
    svg.appendChild(h('circle', { cx: c + Math.cos(a) * r, cy: c + Math.sin(a) * r, r: 4.2, fill: '#fff' }));
    const decl = (obliq || 23.44) * Math.sin(2 * Math.PI * ((day || 0) - 80) / 365);
    const season = decl > 8 ? 'N summer' : decl < -8 ? 'N winter' : (((day || 0) % 365) < 180 ? 'N spring' : 'N autumn');
    const t1 = h('text', { x: c, y: c - 1, 'text-anchor': 'middle', 'font-size': 13, fill: '#e8eef4', 'font-family': 'var(--mono)' });
    t1.textContent = 'd' + Math.round(((day || 0) % 365 + 365) % 365);
    const t2 = h('text', { x: c, y: c + 11, 'text-anchor': 'middle', 'font-size': 6.8, fill: 'rgba(200,214,230,0.65)', 'letter-spacing': '0.06em' });
    t2.textContent = season.toUpperCase();
    svg.appendChild(t1);
    svg.appendChild(t2);
    return h('div.dial-wrap', svg);
  }

  function tempSpark(hist) {
    const w = 288, ht = 46;
    const svg = h('svg.spark', { viewBox: `0 0 ${w} ${ht}`, preserveAspectRatio: 'none' });
    if (hist.length < 2) {
      const t = h('text', { x: w / 2, y: ht / 2 + 3, 'text-anchor': 'middle', 'font-size': 9, fill: 'rgba(200,214,230,0.4)' });
      t.textContent = 'temperature trace appears as days advance';
      svg.appendChild(t);
      return h('div.spark-wrap', svg);
    }
    let lo = Infinity, hi = -Infinity;
    hist.forEach((p) => {
      lo = Math.min(lo, p.t);
      hi = Math.max(hi, p.t);
    });
    if (hi - lo < 2) {
      const m = (hi + lo) / 2;
      lo = m - 1;
      hi = m + 1;
    }
    const x0 = hist[0].d, x1 = hist[hist.length - 1].d || x0 + 1;
    const X = (d) => ((d - x0) / (x1 - x0 || 1)) * (w - 4) + 2;
    const Y = (t) => ht - 4 - ((t - lo) / (hi - lo)) * (ht - 10);
    const pts = hist.map((p) => `${X(p.d).toFixed(1)},${Y(p.t).toFixed(1)}`).join(' ');
    svg.appendChild(h('polyline', { points: `2,${ht} ${pts} ${w - 2},${ht}`, fill: 'rgba(92,200,224,0.10)', stroke: 'none' }));
    svg.appendChild(h('polyline', { points: pts, fill: 'none', stroke: 'var(--cyan)', 'stroke-width': 1.4, 'vector-effect': 'non-scaling-stroke' }));
    hist.forEach((p) => p.mark && svg.appendChild(h('line', { x1: X(p.d), x2: X(p.d), y1: 0, y2: ht, stroke: p.mark === 'impact' ? '#d9c8ff' : '#c8f560', 'stroke-width': 1, 'stroke-dasharray': '2 2', 'vector-effect': 'non-scaling-stroke' })));
    const lab = h('div.spark-lab.mono', h('span', U.fmt(hi, 1) + ' K'), h('span', U.fmt(lo, 1) + ' K'));
    return h('div.spark-wrap', svg, lab);
  }

  /* ================================================================== INSPECT */
  P.inspect = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-inspect'));
    if (!S.inspectPt) {
      root.appendChild(h('div.empty-mini', ico('inspect', 'big'), h('p', 'Click anywhere on the planet'), h('p.muted', 'Drill into elevation, crust, climate, strata, live state and nearby deposits at that point.')));
      return;
    }
    const d = S.inspect;
    root.appendChild(
      h('div.insp-head',
        h('div', h('div.coord.mono', U.fmtLatLon(S.inspectPt.lat, S.inspectPt.lon, 2)),
          h('div.muted.small.mono', d ? `frame ${d.frame_idx} · t = ${U.fmtMyr(d.time_myr)}` : S.inspectLoading ? 'sampling…' : '')),
        h('div.row', btn('', () => app.vp.flyTo(S.inspectPt.lat, S.inspectPt.lon), 'ghost sm', 'target', 'Centre on point'), btn('', () => app.clearInspect(), 'ghost sm', 'x', 'Clear')))
    );
    if (S.inspectErr) root.appendChild(h('div.notice.warn', ico('alert'), h('div', S.inspectErr)));
    if (!d) {
      root.appendChild(h('div.skeleton', h('i'), h('i'), h('i.short')));
      return;
    }
    if (S.inspectLoading) root.classList.add('stale');
    else root.classList.remove('stale');

    const ocean = d.water_depth_m > 0;
    // hero
    const mcY = d.tall_mc_y;
    const mcFrac = U.isNum(mcY) ? U.clamp((mcY + 256) / 1280, 0, 1) : null;
    root.appendChild(
      h('div.hero',
        h('div', h('span.k', ocean ? 'Seafloor' : 'Elevation'), h('div.big.mono', U.fmtSigned(d.elevation_m), h('small', ' m')),
          ocean ? h('span.mono.small.cyan-t', 'water depth ' + U.fmtM(d.water_depth_m)) : null),
        U.isNum(mcY)
          ? h('div.mcy', { title: 'Tall-world Minecraft Y (−256 to 1023)' }, h('span.k', 'Tall-world Y'), h('div.mid.mono', String(mcY)),
              h('div.mcbar', h('i', { style: { bottom: (mcFrac * 100).toFixed(1) + '%' } }), h('b', { style: { bottom: ((256 / 1280) * 100).toFixed(1) + '%' } })))
          : null)
    );

    // crust
    const tot = (d.h_sed_m || 0) + (d.h_felsic_m || 0) + (d.h_mafic_m || 0);
    const pct = (v) => ((v / (tot || 1)) * 100).toFixed(2) + '%';
    root.appendChild(sectionTitle('Crust', h('span.mono.small', U.fmt(d.crust_km, 1) + ' km')));
    root.appendChild(
      h('div.stack',
        h('i.sed', { style: { width: pct(d.h_sed_m || 0) }, title: 'Sediment' }),
        h('i.fel', { style: { width: pct(d.h_felsic_m || 0) }, title: 'Felsic' }),
        h('i.maf', { style: { width: pct(d.h_mafic_m || 0) }, title: 'Mafic' }))
    );
    root.appendChild(
      h('div.stack-leg.mono',
        h('span', h('i.sed'), 'sed ', U.fmtKm(d.h_sed_m, 1)),
        h('span', h('i.fel'), 'felsic ', U.fmtKm(d.h_felsic_m, 1)),
        h('span', h('i.maf'), 'mafic ', U.fmtKm(d.h_mafic_m, 1)))
    );
    root.appendChild(
      h('div.kv-grid',
        kv('Crust age', U.fmtMyr(d.crust_age_myr, 0)),
        kv('Plate speed', U.fmt(d.plate_speed_cm_yr, 1) + ' cm/yr', 'amber'),
        kv('Strain rate', U.fmtSci(d.strain_rate_per_myr, 2) + ' /Myr'),
        kv('Discharge', U.fmtInt(d.discharge_m3_s) + ' m³/s', 'cyan'))
    );

    // climate
    root.appendChild(sectionTitle('Climate', d.koppen_name ? h('span.chip.cyan', (d.koppen_code != null ? d.koppen_code + ' · ' : '') + d.koppen_name) : null));
    root.appendChild(tempRange(d.temp_winter_k, d.temp_mean_k, d.temp_summer_k));
    root.appendChild(h('div.kv-grid', kv('Precipitation', U.fmt(d.precip_m_yr, 2) + ' m/yr', 'cyan'), kv('Mean', U.fmtC(d.temp_mean_k))));

    // strata
    root.appendChild(sectionTitle('Surface & strata', h('span.chip', h('i.sw', { style: { background: U.rockColor(d.surface_rock) } }), U.pretty(d.surface_rock))));
    if (d.surface_rock_family) root.appendChild(h('div.muted.small.pad', U.pretty(d.surface_rock_family)));
    if (d.strata && d.strata.length) root.appendChild(strataColumn(d.strata));

    // live
    const live = [d.live_temp_k, d.snow_depth_m, d.sea_ice_m, d.fallout_dep].some((v) => U.isNum(v));
    if (live) {
      root.appendChild(sectionTitle('Live state'));
      root.appendChild(
        h('div.kv-grid',
          kv('Live temp', U.fmtK(d.live_temp_k) + ' · ' + U.fmtC(d.live_temp_k, 0), 'emerald'),
          kv('Snow', U.fmt(d.snow_depth_m, 2) + ' m', 'cyan'),
          kv('Sea ice', U.fmt(d.sea_ice_m, 2) + ' m', 'cyan'),
          kv('Fallout', U.fmtSci(d.fallout_dep, 2), d.fallout_dep > 0 ? 'rad' : ''))
      );
    }

    // nearest sites
    if (d.nearest_sites && d.nearest_sites.length) {
      root.appendChild(sectionTitle('Nearest deposits'));
      const list = h('div.site-list');
      d.nearest_sites.forEach((s) => {
        const full = app.S.sites.find((x) => x.id === s.id);
        list.appendChild(
          h('button.site-row', { onclick: () => full && app.focusSite(full), disabled: !full },
            h('i.dot', { style: { background: U.classColor(s.class_id) } }),
            h('span.sname', h('b', U.pretty(s.class_id)), h('span.muted.small', s.name || '')),
            h('span.mono.small.r', U.fmtInt(s.distance_km) + ' km', h('br'), h('span.muted', U.fmt(s.tonnage_mt, 0) + ' Mt'))))
      });
      root.appendChild(list);
    }
  };

  function tempRange(w, m, s) {
    const lo = 200, hi = 330;
    const X = (k) => U.clamp(((k - lo) / (hi - lo)) * 100, 0, 100).toFixed(2) + '%';
    const ok = [w, m, s].every(U.isNum);
    return h('div.trange',
      h('div.trange-bar', ok ? h('i', { style: { left: X(Math.min(w, s)), width: `calc(${X(Math.max(w, s))} - ${X(Math.min(w, s))})` } }) : null, ok ? h('b', { style: { left: X(m) } }) : null, h('em', { style: { left: X(273.15) } })),
      h('div.trange-lab.mono', h('span', 'winter ' + U.fmtC(w, 0)), h('span', 'mean ' + U.fmtC(m, 1)), h('span', 'summer ' + U.fmtC(s, 0))));
  }

  function strataColumn(strata) {
    const layers = strata.slice().sort((a, b) => (b.deposited_myr || 0) - (a.deposited_myr || 0)); // youngest on top
    const total = layers.reduce((a, l) => a + Math.sqrt(Math.max(1, l.thickness_m || 0)), 0);
    const col = h('div.strata');
    layers.forEach((l) => {
      const hpx = Math.max(18, (Math.sqrt(Math.max(1, l.thickness_m || 0)) / (total || 1)) * 220);
      col.appendChild(
        h('div.stratum', { style: { height: hpx.toFixed(0) + 'px' } },
          h('i', { style: { background: U.rockColor(l.rock) } }),
          h('span.sn', U.pretty(l.rock)),
          h('span.sm.mono', U.thk(l.thickness_m), h('em', ' · ' + U.fmt(l.deposited_myr, 0) + ' Myr'), U.isNum(l.peak_temp_k) ? h('em', ' · ' + U.fmt(l.peak_temp_k, 0) + ' K') : null))
      );
    });
    return h('div.strata-wrap', h('div.strata-axis.mono', h('span', 'base'), h('span', 'surface')), col);
  }
  U.thk = (m) => (!U.isNum(m) ? '—' : m >= 1000 ? (m / 1000).toFixed(m >= 10000 ? 0 : 1) + ' km' : Math.round(m) + ' m');

  /* ================================================================== SECTION (rail) */
  P.section = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-section'));
    root.appendChild(h('p.muted.small', 'Click two points on the planet. The slice follows the great circle between them and reports surface, noddy strata to 400 m, and crust down to the Moho.'));
    root.appendChild(
      h('div.row.gap',
        btn(S.tool === 'section' ? (S.secA && !S.secB ? 'Pick point B…' : 'Pick point A…') : 'Pick endpoints', () => app.setTool(S.tool === 'section' ? 'inspect' : 'section'), 'grow amber' + (S.tool === 'section' ? ' active' : ''), 'slice', 'S'),
        S.section ? btn('', () => app.toggleDrawer(), 'ghost', S.drawerOpen ? 'collapse' : 'expand', S.drawerOpen ? 'Hide diagram' : 'Show diagram') : null)
    );
    if (S.secA)
      root.appendChild(
        h('div.endpoints.mono',
          h('div', h('b', 'A'), U.fmtLatLon(S.secA.lat, S.secA.lon, 2)),
          h('div', h('b', 'B'), S.secB ? U.fmtLatLon(S.secB.lat, S.secB.lon, 2) : h('span.muted', 'awaiting click')))
      );
    const segs = h('div.seg.full.small');
    [100, 200, 400].forEach((n) => segs.appendChild(h('button' + (S.sectionSamples === n ? '.on' : ''), { onclick: () => app.setSectionSamples(n) }, n + ' samples')));
    root.appendChild(h('div.field', h('label', 'Sampling'), segs));
    if (S.sectionErr) root.appendChild(h('div.notice.warn', ico('alert'), h('div', S.sectionErr)));
    const d = S.section;
    if (!d || !d.samples || !d.samples.length) return;
    const ss = d.samples;
    let maxE = -Infinity, minE = Infinity, moho = 0, crust = 0, wet = 0;
    const rocks = new Map();
    ss.forEach((s) => {
      maxE = Math.max(maxE, s.elevation_m);
      minE = Math.min(minE, s.elevation_m - (s.water_depth_m > 0 && s.elevation_m >= 0 ? s.water_depth_m : 0));
      const c = (s.h_sed_m || 0) + (s.h_felsic_m || 0) + (s.h_mafic_m || 0);
      crust += c;
      moho = Math.max(moho, c - Math.min(0, s.elevation_m));
      if (s.water_depth_m > 0) wet++;
      rocks.set(s.surface_rock, (rocks.get(s.surface_rock) || 0) + 1);
    });
    root.appendChild(sectionTitle('Profile'));
    root.appendChild(
      h('div.kv-grid',
        kv('Length', U.fmtInt(d.total_distance_km) + ' km', 'amber'),
        kv('Samples', String(ss.length)),
        kv('Highest', U.fmtElev(maxE)),
        kv('Deepest', U.fmtElev(minE)),
        kv('Mean crust', U.fmtKm(crust / ss.length)),
        kv('Max Moho', U.fmtKm(moho)),
        kv('Under water', ((wet / ss.length) * 100).toFixed(0) + '%', 'cyan'))
    );
    root.appendChild(sectionTitle('Surface rock along slice'));
    const bar = h('div.stack.rock');
    const leg = h('div.rock-leg');
    [...rocks.entries()].sort((a, b) => b[1] - a[1]).forEach(([r, n]) => {
      bar.appendChild(h('i', { style: { width: ((n / ss.length) * 100).toFixed(2) + '%', background: U.rockColor(r) }, title: `${U.pretty(r)} ${((n / ss.length) * 100).toFixed(0)}%` }));
      leg.appendChild(h('span', h('i.sw', { style: { background: U.rockColor(r) } }), U.pretty(r), h('em.mono', ((n / ss.length) * 100).toFixed(0) + '%')));
    });
    root.appendChild(bar);
    root.appendChild(leg);
  };

  /* ================================================================== HISTORY */
  P.history = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-history'));
    const t = app.currentTime();
    const dur = (app.summary() || {}).duration_myr || (S.frames.length ? S.frames[S.frames.length - 1].time_myr : 500) || 500;
    root.appendChild(timeline(app, S.events, t, dur));
    const seg = h('div.seg.full');
    seg.appendChild(h('button' + (S.historyTab === 'events' ? '.on' : ''), { onclick: () => app.setHistoryTab('events') }, `Events · ${S.events.length}`));
    seg.appendChild(h('button' + (S.historyTab === 'sites' ? '.on' : ''), { onclick: () => app.setHistoryTab('sites') }, `Mineral sites · ${S.sites.length}`));
    root.appendChild(seg);

    if (S.historyTab === 'events') {
      const kinds = [...new Set(S.events.map((e) => e.kind))];
      const chips = h('div.chips.filter');
      kinds.forEach((k) =>
        chips.appendChild(
          h('button.chip' + (S.eventFilter.has(k) ? '.off' : ''), { onclick: () => app.toggleEventKind(k), style: { '--c': U.eventColor(k) } }, h('i.dot', { style: { background: U.eventColor(k) } }), U.pretty(k))
        )
      );
      root.appendChild(chips);
      const list = h('div.event-list');
      const evs = S.events.filter((e) => !S.eventFilter.has(e.kind)).slice().sort((a, b) => a.time_myr - b.time_myr);
      if (!evs.length) list.appendChild(h('div.empty-mini', h('p.muted', S.events.length ? 'All kinds filtered out.' : 'No events recorded yet.')));
      evs.forEach((e) => {
        list.appendChild(
          h('button.event-row' + (e.time_myr > t + 1e-6 ? '.future' : '') + (S.selEvent === e.id ? '.sel' : ''), { onclick: () => app.focusEvent(e) },
            h('span.et.mono', U.fmt(e.time_myr, 0)),
            h('i.dot', { style: { background: U.eventColor(e.kind) } }),
            h('span.eb', h('b', U.pretty(e.kind)), h('span.muted', e.summary || '')),
            h('span.em.mono.muted', 'M' + U.fmt(e.magnitude, 1)))
        );
      });
      root.appendChild(list);
    } else {
      const classes = [...new Set(S.sites.map((s) => s.class_id || s.kind))].sort();
      const search = h('input.search', { type: 'search', placeholder: 'Filter sites…', value: S.siteQuery, oninput: (e) => app.setSiteQuery(e.target.value) });
      const sel = h('select.sel', { onchange: (e) => app.setSiteClass(e.target.value) }, h('option', { value: '' }, 'All classes'), classes.map((c) => h('option', { value: c, selected: S.siteClass === c }, U.pretty(c))));
      root.appendChild(h('div.row.gap', h('div.search-wrap', ico('search'), search), sel));
      const q = S.siteQuery.trim().toLowerCase();
      const rows = S.sites
        .filter((s) => (!S.siteClass || (s.class_id || s.kind) === S.siteClass) && (!q || `${s.name} ${s.class_id} ${s.host_rock} ${s.kind}`.toLowerCase().includes(q)))
        .sort((a, b) => (b.tonnage_mt || 0) - (a.tonnage_mt || 0));
      const table = h('div.site-table');
      table.appendChild(h('div.st-head.mono', h('span', 'Deposit'), h('span.r', 'Mt'), h('span.r', 'Grade'), h('span.r', 'Myr')));
      rows.forEach((s) =>
        table.appendChild(
          h('button.st-row' + (U.isNum(s.formed_myr) && s.formed_myr > t + 1e-6 ? '.future' : '') + (S.selSite === s.id ? '.sel' : ''), { onclick: () => app.focusSite(s) },
            h('span.sname', h('i.dot', { style: { background: U.siteColor(s) } }), h('span', h('b', U.pretty(s.class_id || s.kind)), h('span.muted.small', (s.host_rock ? U.pretty(s.host_rock) + ' · ' : '') + U.fmtLatLon(s.lat, s.lon, 0)))),
            h('span.r.mono', U.fmt(s.tonnage_mt, s.tonnage_mt < 10 ? 1 : 0)),
            h('span.r.mono', U.fmt(s.grade, 2)),
            h('span.r.mono', U.fmt(s.formed_myr, 0)))
        )
      );
      if (!rows.length) table.appendChild(h('div.empty-mini', h('p.muted', S.sites.length ? 'No sites match.' : 'No mineral sites yet.')));
      root.appendChild(table);
    }
  };

  function timeline(app, events, t, dur) {
    const w = 300, ht = 70, pad = 6;
    const kinds = [...new Set(events.map((e) => e.kind))];
    const lane = (ht - 18) / Math.max(1, kinds.length);
    const X = (tm) => pad + (U.clamp(tm / (dur || 1), 0, 1)) * (w - pad * 2);
    const svg = h('svg.timeline', { viewBox: `0 0 ${w} ${ht}`, width: '100%', height: ht });
    svg.appendChild(h('rect', { x: pad, y: 2, width: X(Math.min(t, dur)) - pad, height: ht - 18, fill: 'rgba(232,162,90,0.06)' }));
    kinds.forEach((k, i) => svg.appendChild(h('line', { x1: pad, x2: w - pad, y1: 4 + lane * (i + 0.5), y2: 4 + lane * (i + 0.5), stroke: 'rgba(255,255,255,0.05)' })));
    events.forEach((e) => {
      const i = kinds.indexOf(e.kind);
      const c = h('circle', { cx: X(e.time_myr), cy: 4 + lane * (i + 0.5), r: Math.min(3.2, lane * 0.42 + 1), fill: U.eventColor(e.kind), opacity: e.time_myr > t ? 0.3 : 0.95, style: 'cursor:pointer' });
      const tt = h('title');
      tt.textContent = `${U.pretty(e.kind)} · ${U.fmt(e.time_myr, 0)} Myr\n${e.summary || ''}`;
      c.appendChild(tt);
      c.addEventListener('click', () => app.focusEvent(e));
      svg.appendChild(c);
    });
    if (U.isNum(t) && t !== Infinity) svg.appendChild(h('line', { x1: X(t), x2: X(t), y1: 0, y2: ht - 14, stroke: 'var(--amber)', 'stroke-width': 1.2 }));
    const step = dur > 600 ? 200 : dur > 250 ? 100 : 50;
    for (let m = 0; m <= dur + 1e-6; m += step) {
      const tx = h('text', { x: X(m), y: ht - 3, 'text-anchor': m === 0 ? 'start' : 'middle', 'font-size': 8, fill: 'rgba(200,214,230,0.45)', 'font-family': 'var(--mono)' });
      tx.textContent = m;
      svg.appendChild(tx);
    }
    return h('div.timeline-wrap', svg);
  }

  /* ================================================================== VALIDATION */
  P.normalizeChecks = (v) =>
    ((v && v.checks) || []).map((c) => {
      const pass = c.pass != null ? !!c.pass : !!c.passed;
      const unit = c.unit ? ' ' + c.unit : '';
      const observed = c.observed != null ? String(c.observed) : U.isNum(c.value) ? +c.value.toFixed(3) + unit : '—';
      const target = c.target != null ? String(c.target) : U.isNum(c.target_min) || U.isNum(c.target_max) ? `${c.target_min ?? '−∞'} – ${c.target_max ?? '∞'}${unit}` : '—';
      return { name: c.name || U.pretty(c.id), pass, observed, target };
    });

  P.validation = (app) => {
    const S = app.S;
    const root = U.clear(document.getElementById('tab-validation'));
    const v = S.validation;
    const sum = app.summary();
    if (!v) {
      root.appendChild(h('div.empty-mini', ico('check', 'big'), h('p', 'Earth observables scorecard'), h('p.muted', sum && sum.status !== 'completed' ? 'Appears when the run completes.' : 'No validation report for this run.')));
      return;
    }
    const checks = P.normalizeChecks(v);
    const passed = v.passed != null ? v.passed : checks.filter((c) => c.pass).length;
    const total = v.total != null ? v.total : checks.length;
    const f = total ? passed / total : 0;
    const R = 34, C = 2 * Math.PI * R;
    const ring = h('svg.ring', { viewBox: '0 0 84 84', width: 84, height: 84 },
      h('circle', { cx: 42, cy: 42, r: R, fill: 'none', stroke: 'rgba(255,255,255,0.08)', 'stroke-width': 7 }),
      h('circle', { cx: 42, cy: 42, r: R, fill: 'none', stroke: f === 1 ? 'var(--emerald)' : f > 0.75 ? 'var(--cyan)' : 'var(--terra)', 'stroke-width': 7, 'stroke-dasharray': `${(C * f).toFixed(2)} ${C.toFixed(2)}`, transform: 'rotate(-90 42 42)', 'stroke-linecap': 'round' }));
    const t = h('text', { x: 42, y: 47, 'text-anchor': 'middle', 'font-size': 16, fill: '#e8eef4', 'font-family': 'var(--mono)' });
    t.textContent = `${passed}/${total}`;
    ring.appendChild(t);
    root.appendChild(
      h('div.score-head', ring,
        h('div', h('b', 'Earth observables'), h('div.muted.small', `${passed} of ${total} within observed Earth ranges`),
          h('div.mono.small.muted', `${presetName(app, v.preset || (sum && sum.preset))} · seed ${v.seed ?? (sum && sum.seed)} · ${U.fmtInt(v.cell_count || (sum && sum.cell_count))} cells`),
          h('div.mono.small.muted', `${U.fmtMyr(v.simulated_myr || (sum && sum.simulated_myr), 0)} in ${U.fmtDuration(v.wall_time_s || (sum && sum.wall_time_s))}`)))
    );
    const list = h('div.checks');
    checks.forEach((c) =>
      list.appendChild(
        h('div.check' + (c.pass ? '.pass' : '.fail'),
          h('span.badge', c.pass ? 'PASS' : 'FAIL'),
          h('div.cbody', h('b', c.name), h('div.cvals.mono', h('span', h('em', 'obs '), c.observed), h('span', h('em', 'target '), c.target))))
      )
    );
    root.appendChild(list);
  };

  /* ================================================================== DOCK STATS */
  P.dockStats = (app) => {
    const el = U.clear(document.getElementById('dockStats'));
    const S = app.S;
    const f = S.frames[S.frame];
    const sum = app.summary();
    if (!f && !sum) {
      el.appendChild(h('span.muted', 'No run selected'));
      return;
    }
    const src = f || sum;
    const stat = (k, v, cls) => h('span.stat' + (cls ? '.' + cls : ''), h('em', k), h('b.mono', v));
    el.append(
      stat('LAND', U.fmtPct(src.land_fraction, 1), 'amber'),
      stat('MEAN T', `${U.fmtC(src.mean_temp_k)}  ${U.fmtK(src.mean_temp_k)}`, 'cyan'),
      stat('REGIME', U.regimeName(src.regime)),
      stat('RELIEF', `${U.fmtKm(src.min_elev_m, 1)} → ${U.fmtSigned((src.max_elev_m || 0) / 1000, 1)} km`)
    );
    if (sum) {
      el.appendChild(h('span.flex1'));
      el.appendChild(stat(sum.status.toUpperCase(), `${U.fmt((sum.progress || 0) * 100, 0)}% · ${U.fmtDuration(sum.wall_time_s)}`, statusClass(sum.status)));
    }
  };
})();
