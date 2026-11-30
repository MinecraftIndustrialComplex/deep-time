/* Deep Time V2 Studio: application core. State, run lifecycle + SSE, texture/heightmap pipeline,
 * time scrubber, tools (inspect / slice / nuke / impact), live dynamics sandbox, rails, keyboard,
 * and URL-hash deep links. Panel markup lives in panels.js. */
(function () {
  'use strict';
  const DT = window.DT;
  const U = DT.util, api = DT.api, P = DT.panels;
  const $ = (id) => document.getElementById(id);
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  const S = {
    online: null,
    presets: [],
    runs: [],
    runId: null,
    detail: null,
    frames: [],
    layers: P.mergeLayers([]),
    layer: 'relief',
    frame: -1,
    follow: true,
    playing: false,
    speed: 1,
    sites: [],
    events: [],
    validation: null,
    dyn: null,
    dynHist: [],
    obliquity: 23.44,
    tool: 'inspect',
    secA: null,
    secB: null,
    section: null,
    sectionErr: null,
    sectionSamples: 200,
    inspectPt: null,
    inspect: null,
    inspectErr: null,
    inspectLoading: false,
    leftTab: 'runs',
    rightTab: 'inspect',
    leftOpen: true,
    rightOpen: false,
    drawerOpen: false,
    drawerTall: false,
    seasons: false,
    seasonDays: 10,
    dyson: 1,
    nukeScale: 'regional',
    impactPreset: 'chicxulub',
    exag: 30,
    overlays: { graticule: true, sites: true, events: true, light: true, atmosphere: true, stars: true, autoRotate: true, relief3d: true },
    historyTab: 'events',
    eventFilter: new Set(),
    siteQuery: '',
    siteClass: '',
    selEvent: null,
    selSite: null,
    form: { preset: 'earthlike', seed: 42, face_res: 32 },
    creating: false,
  };

  const app = (DT.app = { S });
  const cache = new U.ImageCache(120);
  const hmCache = new Map();
  let stream = null;
  let texToken = 0;
  let hmToken = 0;
  let pollTimer = 0;
  let hdTimer = 0;
  let playGen = 0;
  let loadsInFlight = 0;

  /* ================================================================ helpers */
  app.summary = () => (S.detail && S.detail.summary) || S.runs.find((r) => r.id === S.runId) || null;
  app.currentTime = () => (S.frames[S.frame] ? S.frames[S.frame].time_myr : Infinity);
  const isActive = () => {
    const s = app.summary();
    return !!s && (s.status === 'running' || s.status === 'queued');
  };
  const isDyn = (layer) => api.isDynamicLayer(layer);
  const frameRef = () => (S.frames[S.frame] ? S.frames[S.frame].frame_idx : 'latest');

  function hydrateIcons(root) {
    U.$$('[data-icon]', root || document).forEach((el) => {
      if (el.dataset.hydrated) return;
      el.innerHTML = U.icon(el.dataset.icon);
      el.classList.add('ico-wrap');
      el.dataset.hydrated = '1';
    });
  }
  function busy(delta) {
    loadsInFlight = Math.max(0, loadsInFlight + delta);
    $('loadbar').classList.toggle('on', loadsInFlight > 0);
  }

  /* ================================================================ connection + polling */
  function setOnline(v) {
    if (S.online === v) return;
    S.online = v;
    const c = $('conn');
    c.className = 'conn ' + (v ? 'ok' : 'down');
    c.querySelector('span').textContent = v ? (stream ? 'Live' : 'Online') : 'Offline';
    renderEmpty();
    P.runs(app);
    if (v && !S.presets.length) loadPresets();
  }
  function setStreamState(state) {
    const c = $('conn');
    if (!S.online) return;
    c.className = 'conn ' + (state === 'live' ? 'live' : 'ok');
    c.querySelector('span').textContent = state === 'live' ? 'Live' : 'Online';
  }

  app.refreshRuns = async function (manual) {
    clearTimeout(pollTimer);
    try {
      const res = await api.runs();
      setOnline(true);
      const prev = new Map(S.runs.map((r) => [r.id, r]));
      S.runs = (res && res.runs) || [];
      // a selected run that was removed elsewhere
      if (S.runId && !S.runs.find((r) => r.id === S.runId)) {
        U.toast(`${S.runId} is no longer on the server.`, 'warn');
        S.runId = null;
        clearRun();
      }
      if (!S.runId && S.runs.length && !app._choosing) {
        const want = app._hashRun && S.runs.find((r) => r.id === app._hashRun);
        const pick = want || S.runs.find((r) => r.status === 'running') || S.runs[0];
        app._hashRun = null;
        app.selectRun(pick.id);
      }
      // selected run changed state without an SSE `done` (missed event): refresh detail
      const cur = S.runs.find((r) => r.id === S.runId);
      const was = cur && prev.get(cur.id);
      if (cur && was && was.status !== cur.status && cur.status !== 'running') loadDetail();
      if (cur && S.detail) S.detail.summary = Object.assign({}, S.detail.summary, cur);
      P.runs(app);
      renderChip();
      renderEmpty();
      if (manual) U.toast('Runs refreshed', 'info', 1400);
    } catch (e) {
      setOnline(false);
    }
    const anyActive = S.runs.some((r) => r.status === 'running' || r.status === 'queued');
    pollTimer = setTimeout(() => app.refreshRuns(), S.online === false ? 4000 : anyActive ? 2000 : 8000);
  };

  async function loadPresets() {
    try {
      const res = await api.presets();
      S.presets = (res && res.presets) || [];
      if (S.presets.length) app.choosePreset(S.presets.find((p) => p.id === S.form.preset) ? S.form.preset : S.presets[0].id, true);
      P.runs(app);
    } catch (e) {
      /* offline; retried when we come back online */
    }
  }

  /* ================================================================ run selection & detail */
  function clearRun() {
    if (stream) stream.close();
    stream = null;
    stopPlay();
    S.seasons = false;
    S.detail = null;
    S.frames = [];
    S.sites = [];
    S.events = [];
    S.validation = null;
    S.dyn = null;
    S.dynHist = [];
    S.frame = -1;
    S.inspect = null;
    S.inspectPt = null;
    S.section = null;
    S.secA = S.secB = null;
    S.selEvent = S.selSite = null;
    app.vp.setInspect(null);
    app.vp.setSection(null, null);
    app.vp.setSites([]);
    app.vp.setEvents([]);
    app.vp.clearImage();
    app.vp.setHeightmap(null);
    app.sectionView.setData(null);
    setDrawer(false);
    renderAll();
  }

  app.selectRun = async function (id) {
    if (id === S.runId && S.detail) return;
    clearRun();
    S.runId = id;
    S.follow = true;
    renderAll();
    updateHash();
    openStream(id);
    await loadDetail();
    loadSitesEvents();
  };

  async function loadDetail() {
    const id = S.runId;
    if (!id) return;
    busy(1);
    try {
      const d = await api.run(id);
      if (id !== S.runId) return;
      S.detail = d;
      mergeFrames(d.frames || []);
      S.layers = P.mergeLayers(d.layers);
      S.validation = d.validation || null;
      if (d.dynamics) setDyn(d.dynamics, true);
      const preset = S.presets.find((p) => p.id === (d.summary && d.summary.preset));
      if (preset && preset.defaults) S.obliquity = preset.defaults.obliquity_deg;
      if (isDyn(S.layer) && !(S.dyn && S.dyn.available)) S.layer = 'relief';
      if (!S.layers.find((l) => l.id === S.layer)) S.layer = 'relief';
      const hashFrame = app._hashFrame;
      app._hashFrame = null;
      if (hashFrame != null && S.frames.length) {
        S.follow = false;
        setFrame(U.clamp(hashFrame, 0, S.frames.length - 1), { quiet: true });
      } else if (S.follow || S.frame < 0 || S.frame >= S.frames.length) setFrame(S.frames.length - 1, { quiet: true });
      updateTexture();
      updateHeightmap();
      renderAll();
    } catch (e) {
      if (e.status === 404) {
        U.toast(`Run ${id} not found`, 'error');
        S.runId = null;
        clearRun();
      } else U.toast('Could not load run: ' + e.message, 'error');
    } finally {
      busy(-1);
    }
  }

  async function loadSitesEvents() {
    const id = S.runId;
    if (!id) return;
    const [s, e] = await Promise.allSettled([api.sites(id), api.events(id)]);
    if (id !== S.runId) return;
    if (s.status === 'fulfilled') S.sites = (s.value && s.value.sites) || [];
    if (e.status === 'fulfilled') S.events = (e.value && e.value.events) || [];
    app.vp.setSites(S.sites);
    app.vp.setEvents(S.events);
    P.history(app);
    renderTrack();
  }

  function mergeFrames(list) {
    const byIdx = new Map(S.frames.map((f) => [f.frame_idx, f]));
    list.forEach((f) => byIdx.set(f.frame_idx, Object.assign({}, byIdx.get(f.frame_idx), f)));
    S.frames = [...byIdx.values()].sort((a, b) => a.frame_idx - b.frame_idx);
  }

  function openStream(id) {
    if (stream) stream.close();
    let frameCount = 0;
    stream = api.stream(id, {
      open: () => setStreamState('live'),
      error: () => setStreamState('down'),
      frame: (f) => {
        if (id !== S.runId) return;
        const wasLast = S.frame === S.frames.length - 1;
        mergeFrames([f]);
        if (S.detail && S.detail.summary) {
          const s = S.detail.summary;
          Object.assign(s, {
            progress: f.progress != null ? f.progress : s.progress,
            simulated_myr: f.time_myr,
            regime: f.regime,
            land_fraction: f.land_fraction,
            mean_temp_k: f.mean_temp_k,
            min_elev_m: f.min_elev_m,
            max_elev_m: f.max_elev_m,
            wall_time_s: f.wall_time_s != null ? f.wall_time_s : s.wall_time_s,
            frame_count: S.frames.length,
          });
        }
        if (S.follow && !S.playing) setFrame(S.frames.length - 1, { live: true });
        else if (S.follow && wasLast) setFrame(S.frames.length - 1, { live: true });
        renderTrack();
        renderChip();
        P.dockStats(app);
        if (++frameCount % 3 === 0) loadSitesEvents();
      },
      done: (d) => {
        if (id !== S.runId) return;
        const sc = d.validation_score;
        U.toast(`${id} ${d.status || 'completed'}${sc ? ` · ${sc.passed}/${sc.total} Earth observables` : ''}`, d.status === 'failed' ? 'error' : 'ok', 5200);
        loadDetail();
        loadSitesEvents();
        app.refreshRuns();
      },
      dynamics: (d) => {
        if (id !== S.runId) return;
        const prevEpoch = S.dyn && S.dyn.epoch;
        setDyn(Object.assign({}, S.dyn || {}, d, { available: true }));
        if (isDyn(S.layer) && d.epoch !== prevEpoch && !S.seasons) updateTexture();
      },
    });
  }

  /* ================================================================ frames, textures, heightmaps */
  function setFrame(i, opts = {}) {
    if (!S.frames.length) {
      S.frame = -1;
      renderTrack();
      return;
    }
    i = U.clamp(i, 0, S.frames.length - 1);
    const changed = i !== S.frame;
    S.frame = i;
    app.vp.setTime(S.frames[i].time_myr);
    if (!opts.quiet && changed) {
      if (!isDyn(S.layer)) updateTexture({ playback: opts.playback });
      updateHeightmapSoon();
      if (S.inspectPt) reinspectSoon();
      if (S.rightTab === 'history' && S.rightOpen) historySoon();
    }
    renderTrack();
    P.dockStats(app);
    updateHash();
  }
  app.setFrame = (i) => {
    S.follow = false;
    renderLive();
    setFrame(i);
  };

  function textureUrl(w) {
    if (!S.runId) return null;
    if (isDyn(S.layer)) {
      if (!S.dyn || !S.dyn.available) return null;
      return api.layerUrl(S.runId, 'latest', S.layer, w, `${S.dyn.epoch}-${Math.round((S.dyn.total_days || 0) * 10)}`);
    }
    if (!S.frames.length) return null;
    return api.layerUrl(S.runId, frameRef(), S.layer, w);
  }

  /** Load the current layer texture; resolves once it is on screen (or superseded). */
  function updateTexture(opts = {}) {
    const url = textureUrl(1024);
    clearTimeout(hdTimer);
    if (!url) return Promise.resolve();
    const tok = ++texToken;
    busy(1);
    const p = cache
      .get(url)
      .then((img) => {
        if (tok !== texToken) return;
        app.vp.setImage(img, opts.instant);
        // idle upgrade to a sharper texture when not animating
        if (!S.playing && !S.seasons) {
          hdTimer = setTimeout(() => {
            const hd = textureUrl(2048);
            if (!hd || tok !== texToken) return;
            cache.get(hd).then((im) => tok === texToken && app.vp.setImage(im, true)).catch(() => {});
          }, 900);
        }
      })
      .catch(() => {
        if (tok === texToken) U.toast(`Layer “${S.layer}” failed to load`, 'error', 2400);
      })
      .finally(() => busy(-1));
    if (opts.playback && !isDyn(S.layer)) {
      // warm the next keyframes so playback stays smooth
      for (let k = 1; k <= 2; k++) {
        const f = S.frames[S.frame + k];
        if (f) cache.get(api.layerUrl(S.runId, f.frame_idx, S.layer, 1024)).catch(() => {});
      }
    }
    app._texPromise = p;
    return p;
  }

  async function updateHeightmap() {
    if (!S.runId || !S.frames.length || !S.overlays.relief3d) {
      app.vp.setHeightmap(null);
      return;
    }
    const fr = isDyn(S.layer) ? S.frames[S.frames.length - 1].frame_idx : frameRef();
    const key = `${S.runId}|${fr}`;
    const tok = ++hmToken;
    try {
      let hm = hmCache.get(key);
      if (!hm) {
        hm = await api.heightmap(S.runId, fr, 256, 128);
        hmCache.set(key, hm);
        if (hmCache.size > 48) hmCache.delete(hmCache.keys().next().value);
      }
      if (tok !== hmToken) return;
      const radius = S.detail && S.detail.manifest && S.detail.manifest.radius_m;
      app.vp.setHeightmap(hm, radius || 6371000);
    } catch (e) {
      if (tok === hmToken) app.vp.setHeightmap(null);
    }
  }
  const updateHeightmapSoon = U.debounce(updateHeightmap, 120);
  const reinspectSoon = U.debounce(() => doInspect(), 280);
  const historySoon = U.debounce(() => P.history(app), 200);

  /* ================================================================ playback */
  app.togglePlay = () => (S.playing ? stopPlay() : startPlay());
  function startPlay() {
    if (S.frames.length < 2) {
      U.toast('Need at least two keyframes to animate.', 'warn', 2000);
      return;
    }
    if (S.frame >= S.frames.length - 1 && !isActive()) setFrame(0);
    S.playing = true;
    S.follow = false;
    renderLive();
    renderPlay();
    playLoop(++playGen);
  }
  function stopPlay() {
    S.playing = false;
    playGen++;
    renderPlay();
  }
  async function playLoop(gen) {
    while (S.playing && gen === playGen) {
      const t0 = performance.now();
      const next = S.frame + 1;
      if (next >= S.frames.length) {
        if (isActive()) {
          await sleep(400);
          continue;
        }
        stopPlay();
        updateTexture();
        break;
      }
      setFrame(next, { playback: true });
      try {
        await app._texPromise;
      } catch (e) {
        /* keep going */
      }
      await sleep(Math.max(0, 620 / S.speed - (performance.now() - t0)));
    }
  }
  app.step = (d) => {
    stopPlay();
    app.setFrame(S.frame + d);
  };
  app.setFollow = (v) => {
    S.follow = v;
    if (v) {
      stopPlay();
      setFrame(S.frames.length - 1);
    }
    renderLive();
  };
  const SPEEDS = [0.5, 1, 2, 4];
  app.cycleSpeed = () => {
    S.speed = SPEEDS[(SPEEDS.indexOf(S.speed) + 1) % SPEEDS.length];
    $('btnSpeed').textContent = S.speed + '×';
  };

  /* ================================================================ layers & overlays */
  app.setLayer = (id) => {
    if (id === S.layer) return;
    if (isDyn(id) && !(S.dyn && S.dyn.available)) {
      U.toast('Live dynamics layers unlock when the run completes.', 'warn');
      return;
    }
    const wasDyn = isDyn(S.layer);
    S.layer = id;
    updateTexture();
    if (wasDyn !== isDyn(id)) updateHeightmap();
    updateSun();
    P.layers(app);
    P.legend(app);
    updateHash();
  };
  app.setOverlay = (k, v) => {
    S.overlays[k] = v;
    const O = S.overlays;
    app.vp.setFlags({ graticule: O.graticule, sites: O.sites, events: O.events });
    app.vp.setOptions({ light: O.light, atmosphere: O.atmosphere, stars: O.stars, autoRotate: O.autoRotate });
    if (k === 'relief3d') {
      updateHeightmap();
      P.layers(app);
    }
  };
  app.setExaggeration = (x) => {
    S.exag = x;
    app.vp.setExaggeration(x);
  };
  function updateSun() {
    let decl = 18;
    if (isDyn(S.layer) && S.dyn && S.dyn.available) decl = S.obliquity * Math.sin((2 * Math.PI * ((S.dyn.day_of_year || 0) - 80)) / 365);
    app.vp.setDeclination(decl);
  }

  /* ================================================================ tools */
  const HINTS = {
    section: () => (S.secA && !S.secB ? 'Click the end point <b>B</b>' : 'Click the start point <b>A</b>'),
    nuke: () => {
      const n = P.NUKE[S.nukeScale];
      return `Click a target · Cs-137 ${U.fmtSci(n.mass_kg, 1)} kg + ${n.soot_tg} Tg soot`;
    },
    impact: () => `Click an impact site · ${U.fmtSci(P.IMPACT[S.impactPreset].energy, 1)} J (${P.IMPACT[S.impactPreset].label})`,
  };
  const HINT_LABEL = { section: 'SLICE', nuke: 'NUKE', impact: 'IMPACT' };

  app.setTool = (t) => {
    if ((t === 'nuke' || t === 'impact') && !(S.dyn && S.dyn.available)) {
      U.toast(S.runId ? 'Nuke and impact tools need live dynamics, which unlock when the run completes.' : 'Select a completed run first.', 'warn');
      t = 'inspect';
    }
    if (t === 'section' && S.tool !== 'section') {
      S.secA = S.secB = null;
      app.vp.setSection(null, null);
    }
    S.tool = t;
    app.vp.setTool(t);
    U.$$('#tools button').forEach((b) => b.classList.toggle('on', b.dataset.tool === t));
    renderHint();
    if (S.leftTab === 'dynamics') P.dynamics(app);
    if (S.rightTab === 'section') P.section(app);
  };
  function renderHint() {
    const el = $('toolHint');
    const t = S.tool;
    if (t === 'inspect') {
      el.classList.remove('on');
      return;
    }
    el.className = 'tool-hint glass on t-' + t;
    el.innerHTML = `<span class="th-tag">${HINT_LABEL[t]}</span><span>${HINTS[t]()}</span><kbd>Esc</kbd>`;
  }

  function onPick(ll) {
    if (!S.runId) {
      U.toast('Select or create a run first.', 'info', 2000);
      return;
    }
    switch (S.tool) {
      case 'inspect':
        S.inspectPt = ll;
        app.vp.setInspect(ll);
        app.openRight('inspect');
        doInspect();
        break;
      case 'section':
        if (!S.secA || S.secB) {
          S.secA = ll;
          S.secB = null;
          S.section = null;
          app.vp.setSection(ll, null);
          renderHint();
          if (S.rightTab === 'section') P.section(app);
        } else {
          S.secB = ll;
          app.vp.setSection(S.secA, S.secB);
          app.setTool('inspect');
          app.openRight('section');
          doSection();
        }
        break;
      case 'nuke':
        doNuke(ll);
        break;
      case 'impact':
        app.impactAt(ll);
        app.setTool('inspect');
        break;
    }
  }

  async function doInspect() {
    if (!S.runId || !S.inspectPt) return;
    const pt = S.inspectPt, id = S.runId;
    S.inspectLoading = true;
    S.inspectErr = null;
    P.inspect(app);
    try {
      const d = await api.inspect(id, pt.lat, pt.lon, frameRef());
      if (pt !== S.inspectPt || id !== S.runId) return;
      S.inspect = d;
    } catch (e) {
      if (pt !== S.inspectPt) return;
      S.inspectErr = e.status === 0 ? 'Server unreachable' : 'Inspect failed: ' + e.message;
    } finally {
      if (pt === S.inspectPt) {
        S.inspectLoading = false;
        P.inspect(app);
      }
    }
  }
  app.clearInspect = () => {
    S.inspectPt = null;
    S.inspect = null;
    app.vp.setInspect(null);
    P.inspect(app);
  };

  async function doSection() {
    if (!S.runId || !S.secA || !S.secB) return;
    S.sectionErr = null;
    busy(1);
    try {
      const d = await api.section(S.runId, S.secA, S.secB, S.sectionSamples);
      S.section = d;
      app.sectionView.setData(d);
      renderDrawerMeta();
      setDrawer(true);
    } catch (e) {
      S.sectionErr = 'Section failed: ' + e.message;
      U.toast(S.sectionErr, 'error');
    } finally {
      busy(-1);
      P.section(app);
    }
  }
  app.setSectionSamples = (n) => {
    S.sectionSamples = n;
    P.section(app);
    if (S.secA && S.secB) doSection();
  };

  /* ================================================================ live dynamics */
  function setDyn(d, fromDetail) {
    S.dyn = d;
    if (d && d.available !== false && U.isNum(d.global_mean_temp_k)) {
      const last = S.dynHist[S.dynHist.length - 1];
      if (!last || last.d !== d.total_days || last.t !== d.global_mean_temp_k) S.dynHist.push({ d: d.total_days || 0, t: d.global_mean_temp_k });
      if (S.dynHist.length > 600) S.dynHist.splice(1, S.dynHist.length - 600);
    }
    if (d && U.isNum(d.solar_flux_mult) && fromDetail) S.dyson = d.solar_flux_mult;
    updateSun();
    if (S.leftTab === 'dynamics') P.dynamics(app);
    P.layers(app);
  }
  function markHist(kind) {
    const last = S.dynHist[S.dynHist.length - 1];
    if (last) last.mark = kind;
  }

  app.stepDynamics = async (days) => {
    if (!S.runId) return;
    try {
      const d = await api.dynStep(S.runId, days);
      setDyn(Object.assign({ available: true }, d));
      if (!isDyn(S.layer)) app.setLayer('live_relief');
      else await updateTexture();
    } catch (e) {
      U.toast('Step failed: ' + e.message, 'error');
      throw e;
    }
  };
  app.toggleSeasons = () => {
    if (!(S.dyn && S.dyn.available)) {
      U.toast('Seasons run once the planet has finished generating.', 'warn');
      return;
    }
    S.seasons = !S.seasons;
    P.dynamics(app);
    if (S.seasons) seasonLoop();
  };
  async function seasonLoop() {
    if (!isDyn(S.layer)) app.setLayer('live_relief');
    while (S.seasons && S.runId) {
      const t0 = performance.now();
      try {
        await app.stepDynamics(S.seasonDays);
      } catch (e) {
        S.seasons = false;
        break;
      }
      await sleep(Math.max(60, 260 - (performance.now() - t0)));
    }
    P.dynamics(app);
  }
  app.setSeasonDays = (n) => {
    S.seasonDays = n;
    P.dynamics(app);
  };
  const sendDyson = U.debounce(async (v) => {
    try {
      const d = await api.dynImpulse(S.runId, { type: 'solar_flux', mult: v });
      setDyn(Object.assign({ available: true }, d));
      if (isDyn(S.layer) && !S.seasons) updateTexture();
    } catch (e) {
      U.toast('Solar flux change failed: ' + e.message, 'error');
    }
  }, 260);
  app.setDyson = (v) => {
    S.dyson = v;
    sendDyson(v);
  };
  app.setNukeScale = (k) => {
    S.nukeScale = k;
    P.dynamics(app);
    renderHint();
  };
  app.setImpactPreset = (k) => {
    S.impactPreset = k;
    P.dynamics(app);
    renderHint();
  };

  async function doNuke(ll) {
    const n = P.NUKE[S.nukeScale];
    app.vp.flash(ll.lat, ll.lon, 'nuke');
    try {
      await api.dynImpulse(S.runId, { type: 'point_release', lat: ll.lat, lon: ll.lon, tracer_id: 'fallout_cs137', mass_kg: n.mass_kg, spread_rad: 0.08 });
      const d = await api.dynImpulse(S.runId, { type: 'aerosol', mass_tg: n.soot_tg, tau_years: 6 });
      setDyn(Object.assign({ available: true }, d));
      markHist('nuke');
      U.toast(`Detonation at ${U.fmtLatLon(ll.lat, ll.lon, 1)} · τ ${U.fmt(d.aerosol_tau, 2)}`, 'rad');
      if (!isDyn(S.layer) || S.layer === 'live_relief') app.setLayer('fallout');
      else updateTexture();
      if (!S.seasons) {
        S.seasons = true;
        P.dynamics(app);
        seasonLoop();
        U.toast('Seasons running so the plume advects. Pause in the Live panel.', 'info', 4200);
      }
      loadSitesEvents();
    } catch (e) {
      U.toast('Nuke failed: ' + e.message, 'error');
    }
  }
  app.impactAt = async (ll) => {
    if (!(S.dyn && S.dyn.available)) {
      U.toast('Impacts need live dynamics, which unlock when the run completes.', 'warn');
      return;
    }
    const imp = P.IMPACT[S.impactPreset];
    app.vp.flash(ll.lat, ll.lon, 'impact');
    if (app.vp.mode === 'globe') app.vp.flyTo(ll.lat, ll.lon);
    try {
      const d = await api.dynImpulse(S.runId, { type: 'impact', lat: ll.lat, lon: ll.lon, energy_joules: imp.energy });
      setDyn(Object.assign({ available: true }, d));
      markHist('impact');
      U.toast(`${imp.label}-class impact at ${U.fmtLatLon(ll.lat, ll.lon, 1)} · ${U.fmtSci(imp.energy, 1)} J`, 'warn');
      if (!isDyn(S.layer)) app.setLayer('live_temp');
      else updateTexture();
      loadSitesEvents();
    } catch (e) {
      U.toast('Impact failed: ' + e.message, 'error');
    }
  };
  app.resetDynamics = async () => {
    try {
      S.seasons = false;
      const d = await api.dynReset(S.runId);
      S.dynHist = [];
      S.dyson = 1;
      setDyn(Object.assign({ available: true }, d), true);
      if (isDyn(S.layer)) updateTexture();
      U.toast('Dynamics reset to baseline', 'ok', 1800);
    } catch (e) {
      U.toast('Reset failed: ' + e.message, 'error');
    }
  };

  /* ================================================================ runs: create / control */
  app.choosePreset = (id, quiet) => {
    const p = S.presets.find((x) => x.id === id);
    if (!p) return;
    const seed = S.form.seed;
    S.form = Object.assign({ fantasy_density_offset: -420, fantasy_enabled: false }, p.defaults || {}, { preset: id, seed: seed != null ? seed : 42 });
    if (S.form.face_res == null) S.form.face_res = 32;
    if (!quiet || S.leftTab === 'create') P.create(app);
    else P.create(app);
  };
  app.createRun = async () => {
    if (S.creating) return;
    S.creating = true;
    P.create(app);
    try {
      const body = Object.assign({}, S.form);
      Object.keys(body).forEach((k) => body[k] == null && delete body[k]);
      const res = await api.createRun(body);
      U.toast(`Generating ${res.id} · ${P.presetName(app, body.preset)} · seed ${body.seed}`, 'ok');
      await app.refreshRuns();
      await app.selectRun(res.id);
      app.openLeft('runs');
    } catch (e) {
      U.toast('Could not start run: ' + e.message, 'error', 5000);
    } finally {
      S.creating = false;
      P.create(app);
    }
  };
  app.controlRun = async (id, action) => {
    try {
      await api.control(id, action);
      U.toast(`${id}: ${action === 'cancel' ? 'cancelled' : action === 'pause' ? 'paused' : 'resumed'}`, 'info', 1800);
    } catch (e) {
      U.toast(`${action} failed: ${e.message}`, 'error');
    }
    app.refreshRuns();
  };
  app.deleteRun = async (id) => {
    if (!confirm(`Delete ${id} from server memory? This cannot be undone.`)) return;
    try {
      await api.deleteRun(id);
      U.toast(`${id} deleted`, 'info', 1800);
      if (id === S.runId) {
        S.runId = null;
        clearRun();
      }
    } catch (e) {
      U.toast('Delete failed: ' + e.message, 'error');
    }
    app.refreshRuns();
  };

  /* ================================================================ history focus */
  app.focusSite = (s) => {
    S.selSite = s.id;
    app.vp.flyTo(s.lat, s.lon);
    S.inspectPt = { lat: s.lat, lon: s.lon };
    app.vp.setInspect(S.inspectPt);
    doInspect();
    if (S.rightTab === 'history') P.history(app);
  };
  app.focusEvent = (e) => {
    S.selEvent = e.id;
    if (U.isNum(e.lat) && U.isNum(e.lon)) app.vp.flyTo(e.lat, e.lon);
    // jump to the first keyframe at or after the event so its pin is visible
    let idx = S.frames.findIndex((f) => f.time_myr >= e.time_myr - 1e-6);
    if (idx < 0) idx = S.frames.length - 1;
    if (idx >= 0 && !(e.kind === 'dynamic_impulse')) app.setFrame(idx);
    P.history(app);
  };
  app.setHistoryTab = (t) => {
    S.historyTab = t;
    P.history(app);
  };
  app.toggleEventKind = (k) => {
    if (S.eventFilter.has(k)) S.eventFilter.delete(k);
    else S.eventFilter.add(k);
    const hidden = S.eventFilter;
    app.vp.setEvents(S.events.filter((e) => !hidden.has(e.kind)));
    P.history(app);
  };
  app.setSiteQuery = U.debounce((q) => {
    S.siteQuery = q;
    const el = document.activeElement;
    const pos = el && el.selectionStart;
    P.history(app);
    const inp = document.querySelector('#tab-history .search');
    if (inp) {
      inp.focus();
      try {
        inp.setSelectionRange(pos, pos);
      } catch (e) {
        /* type=search may not support it */
      }
    }
  }, 160);
  app.setSiteClass = (c) => {
    S.siteClass = c;
    P.history(app);
  };

  /* ================================================================ rails, drawer, layout */
  const LEFT_TITLES = { runs: 'Runs', create: 'New planet', layers: 'Layers & legend', dynamics: 'Live dynamics' };
  const RIGHT_TITLES = { inspect: 'Point inspector', section: 'Cross-section', history: 'Sites & history', validation: 'Earth scorecard' };
  const narrow = () => window.innerWidth < 980;
  // below this width two open rails squeeze the planet, so opening one closes the other
  const exclusive = () => window.innerWidth < 1180;

  app.openLeft = (tab, toggle) => {
    if (toggle && S.leftOpen && S.leftTab === tab) S.leftOpen = false;
    else {
      S.leftTab = tab;
      S.leftOpen = true;
      if (exclusive()) S.rightOpen = false;
    }
    renderRails();
    renderLeftTab();
  };
  app.openRight = (tab, toggle) => {
    if (toggle && S.rightOpen && S.rightTab === tab) S.rightOpen = false;
    else {
      S.rightTab = tab;
      S.rightOpen = true;
      if (exclusive()) S.leftOpen = false;
    }
    renderRails();
    renderRightTab();
  };
  function renderLeftTab() {
    const t = S.leftTab;
    ({ runs: P.runs, create: P.create, layers: P.layers, dynamics: P.dynamics })[t](app);
  }
  function renderRightTab() {
    const t = S.rightTab;
    ({ inspect: P.inspect, section: P.section, history: P.history, validation: P.validation })[t](app);
  }
  function renderRails() {
    const appEl = $('app');
    appEl.classList.toggle('left-open', S.leftOpen);
    appEl.classList.toggle('right-open', S.rightOpen);
    U.$$('#leftStrip button').forEach((b) => b.classList.toggle('on', S.leftOpen && b.dataset.tab === S.leftTab));
    U.$$('#rightStrip button').forEach((b) => b.classList.toggle('on', S.rightOpen && b.dataset.tab === S.rightTab));
    U.$$('#leftRail .tab').forEach((t) => t.classList.toggle('on', t.id === 'tab-' + S.leftTab));
    U.$$('#rightRail .tab').forEach((t) => t.classList.toggle('on', t.id === 'tab-' + S.rightTab));
    $('leftTitle').textContent = LEFT_TITLES[S.leftTab];
    $('rightTitle').textContent = RIGHT_TITLES[S.rightTab];
    layout();
    updateHash();
  }
  function setDrawer(open) {
    S.drawerOpen = open;
    $('app').classList.toggle('drawer-open', open);
    $('app').classList.toggle('drawer-tall', S.drawerTall);
    if (open) app.sectionView.draw();
    if (!open) app.vp.setSectionHover(null);
    layout();
  }
  app.toggleDrawer = () => {
    setDrawer(!S.drawerOpen);
    P.section(app);
  };
  function renderDrawerMeta() {
    const d = S.section;
    if (!d) return;
    $('drawerMeta').textContent = `${U.fmtLatLon(S.secA.lat, S.secA.lon, 1)}  →  ${U.fmtLatLon(S.secB.lat, S.secB.lon, 1)}  ·  ${U.fmtInt(d.total_distance_km)} km`;
    const leg = U.clear($('drawerLegend'));
    const chip = (c, t) => leg.appendChild(U.h('span.chip', U.h('i.sw', { style: { background: c } }), t));
    chip('#1d5a8c', 'Ocean');
    chip('#eaf5ff', 'Ice');
    chip('#cfae6e', 'Sediment');
    chip('#c08a7c', 'Felsic');
    chip('#4d6b5f', 'Mafic');
    chip('#5a3d2b', 'Mantle');
    app.sectionView.rocks().slice(0, 3).forEach((r) => chip(U.rockColor(r), U.pretty(r)));
  }

  /** Measure the floating chrome and tell the viewport which area the planet should centre in. */
  function layout() {
    const appEl = $('app');
    const W = appEl.clientWidth;
    const strip = 60;
    const railW = Math.min(340, Math.max(280, W * 0.24));
    appEl.style.setProperty('--rail-w', railW + 'px');
    const lw = S.leftOpen ? strip + railW + 10 : strip;
    const rw = S.rightOpen ? strip + railW + 10 : strip;
    appEl.style.setProperty('--lw', lw + 'px');
    appEl.style.setProperty('--rw', rw + 'px');
    const dockH = $('dock').offsetHeight || 84;
    const drawerH = S.drawerOpen ? (S.drawerTall ? Math.min(520, window.innerHeight * 0.55) : 300) : 0;
    appEl.style.setProperty('--drawer-h', drawerH + 'px');
    appEl.style.setProperty('--dock-h', dockH + 'px');
    appEl.style.setProperty('--chrome-b', dockH + 22 + (drawerH ? drawerH + 10 : 0) + 'px');
    const narrowMode = narrow();
    app.vp.setInsets({
      l: narrowMode ? strip : lw,
      r: narrowMode ? strip : rw,
      t: 60,
      b: dockH + 24 + (drawerH ? drawerH + 10 : 0),
    });
  }

  /* ================================================================ render: chrome */
  function renderAll() {
    renderRails();
    renderLeftTab();
    renderRightTab();
    if (S.leftTab !== 'layers') P.layers(app);
    P.legend(app);
    P.dockStats(app);
    renderTrack();
    renderChip();
    renderPlay();
    renderLive();
    renderEmpty();
    renderHint();
  }
  function renderChip() {
    const c = $('runChip');
    const s = app.summary();
    c.className = 'run-chip ' + (s ? 'st-' + s.status : '');
    c.querySelector('.rc-id').textContent = s ? s.id : 'No run';
    c.querySelector('.rc-meta').textContent = s ? `${P.presetName(app, s.preset)} · seed ${s.seed}` : '';
    c.querySelector('.rc-prog i').style.width = s ? U.clamp((s.progress || 0) * 100, 0, 100) + '%' : '0';
  }
  function renderPlay() {
    const b = $('btnPlay');
    b.innerHTML = U.icon(S.playing ? 'pause' : 'play');
    b.classList.toggle('on', S.playing);
  }
  function renderLive() {
    $('btnLive').classList.toggle('on', S.follow);
    $('btnLive').classList.toggle('pulse', S.follow && isActive());
  }
  function renderEmpty() {
    const el = U.clear($('empty'));
    let show = false;
    if (S.online === false) {
      show = true;
      el.appendChild(
        U.h('div.empty-card.glass', U.iconEl('alert', 'big warn'), U.h('h2', 'Studio server unreachable'),
          U.h('p', 'Start the backend with ', U.h('code', 'deeptime-cli watch'), ', then this page reconnects on its own.'),
          U.h('p.mono.small.muted', api.base || location.origin),
          U.h('button.btn.primary', { onclick: () => app.refreshRuns(true) }, 'Retry now'))
      );
    } else if (S.online && !S.runs.length) {
      show = true;
      el.appendChild(
        U.h('div.empty-card.glass', U.iconEl('planet', 'big'), U.h('h2', 'Forge a world'),
          U.h('p', 'Pick a preset, tune water, sunlight and lithosphere strength, then watch 500 million years of plate tectonics, climate and mineral systems stream in.'),
          U.h('button.btn.primary.big', { onclick: () => app.openLeft('create') }, U.iconEl('plus'), U.h('span', 'New planet')))
      );
    }
    el.classList.toggle('on', show);
  }

  /* ---------------------------------------------------------------- time track */
  const track = { canvas: null, ctx: null };
  function durationMyr() {
    const s = app.summary();
    const last = S.frames.length ? S.frames[S.frames.length - 1].time_myr : 0;
    return Math.max((s && s.duration_myr) || 0, last, 1);
  }
  function renderTrack() {
    const c = track.canvas;
    if (!c) return;
    const rect = c.getBoundingClientRect();
    const w = Math.max(10, rect.width), ht = Math.max(10, rect.height);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(ht * dpr)) {
      c.width = Math.round(w * dpr);
      c.height = Math.round(ht * dpr);
    }
    const ctx = track.ctx;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, ht);
    const dur = durationMyr();
    const X = (t) => 8 + (U.clamp(t / dur, 0, 1)) * (w - 16);
    const mid = ht * 0.62;
    // base rail
    ctx.fillStyle = 'rgba(255,255,255,0.08)';
    ctx.fillRect(8, mid - 1, w - 16, 2);
    const s = app.summary();
    const simT = s ? (s.simulated_myr != null ? s.simulated_myr : (s.progress || 0) * dur) : 0;
    ctx.fillStyle = 'rgba(232,162,90,0.38)';
    ctx.fillRect(8, mid - 1, X(simT) - 8, 2);
    // era ticks every 50/100 Myr
    const step = dur > 600 ? 100 : 50;
    ctx.font = '9px ui-monospace, monospace';
    ctx.textAlign = 'center';
    for (let t = 0; t <= dur + 1e-6; t += step) {
      const x = Math.round(X(t)) + 0.5;
      ctx.fillStyle = 'rgba(200,214,230,0.22)';
      ctx.fillRect(x, mid + 4, 1, 4);
      ctx.fillStyle = 'rgba(200,214,230,0.4)';
      ctx.fillText(String(t), x, ht - 1);
    }
    // sparklines: land fraction (amber) and mean temperature (cyan), above the rail
    if (S.frames.length > 1) {
      const top = 3, bot = mid - 5;
      const line = (key, color) => {
        let lo = Infinity, hi = -Infinity;
        S.frames.forEach((f) => {
          if (U.isNum(f[key])) {
            lo = Math.min(lo, f[key]);
            hi = Math.max(hi, f[key]);
          }
        });
        if (!isFinite(lo)) return;
        if (hi - lo < 1e-9) {
          lo -= 1;
          hi += 1;
        }
        ctx.beginPath();
        S.frames.forEach((f, i) => {
          const y = bot - ((f[key] - lo) / (hi - lo)) * (bot - top);
          i ? ctx.lineTo(X(f.time_myr), y) : ctx.moveTo(X(f.time_myr), y);
        });
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.2;
        ctx.stroke();
      };
      line('land_fraction', 'rgba(232,162,90,0.75)');
      line('mean_temp_k', 'rgba(92,200,224,0.65)');
    }
    // event dots
    S.events.forEach((e) => {
      if (!U.isNum(e.time_myr)) return;
      ctx.fillStyle = U.eventColor(e.kind);
      ctx.globalAlpha = 0.85;
      ctx.fillRect(Math.round(X(e.time_myr)) - 1, mid - 9, 2, 3);
    });
    ctx.globalAlpha = 1;
    // keyframe ticks
    S.frames.forEach((f, i) => {
      const x = Math.round(X(f.time_myr)) + 0.5;
      ctx.fillStyle = i === S.frame ? '#fff' : 'rgba(220,230,240,0.55)';
      ctx.fillRect(x - 0.5, mid - 3, 1, 6);
    });
    // thumb + labels
    const f = S.frames[S.frame];
    const thumb = $('thumb');
    if (f) {
      thumb.style.display = '';
      thumb.style.left = X(f.time_myr) + 'px';
      $('clockT').textContent = U.fmt(f.time_myr, 1);
      $('clockF').textContent = `frame ${S.frame + 1} / ${S.frames.length}`;
    } else {
      thumb.style.display = 'none';
      $('clockT').textContent = '—';
      $('clockF').textContent = S.runId ? 'awaiting first keyframe' : 'no run';
    }
    $('trackProgress').style.width = '0';
  }
  function bindTrack() {
    const el = $('track');
    track.canvas = $('trackCanvas');
    track.ctx = track.canvas.getContext('2d');
    let dragging = false;
    const seek = (e) => {
      if (!S.frames.length) return;
      const r = track.canvas.getBoundingClientRect();
      const t = ((e.clientX - r.left - 8) / (r.width - 16)) * durationMyr();
      let best = 0;
      S.frames.forEach((f, i) => Math.abs(f.time_myr - t) < Math.abs(S.frames[best].time_myr - t) && (best = i));
      if (best !== S.frame) {
        stopPlay();
        app.setFrame(best);
      }
    };
    el.addEventListener('pointerdown', (e) => {
      dragging = true;
      el.setPointerCapture(e.pointerId);
      el.classList.add('dragging');
      seek(e);
    });
    el.addEventListener('pointermove', (e) => dragging && seek(e));
    const up = () => {
      dragging = false;
      el.classList.remove('dragging');
    };
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
    new ResizeObserver(() => renderTrack()).observe(el);
  }

  /* ================================================================ URL hash */
  const updateHash = U.debounce(() => {
    const p = new URLSearchParams();
    if (S.runId) p.set('run', S.runId);
    if (S.layer !== 'relief') p.set('layer', S.layer);
    if (!S.follow && S.frame >= 0) p.set('frame', String(S.frame));
    if (app.vp && app.vp.mode === 'map') p.set('view', 'map');
    p.set('left', S.leftOpen ? S.leftTab : '-');
    p.set('right', S.rightOpen ? S.rightTab : '-');
    const str = '#' + p.toString();
    if (location.hash !== str) history.replaceState(null, '', str);
  }, 250);
  function readHash() {
    const p = new URLSearchParams(location.hash.replace(/^#/, ''));
    if (p.get('run')) app._hashRun = p.get('run');
    if (p.get('layer')) S.layer = p.get('layer');
    if (p.get('frame') != null && p.get('frame') !== '') {
      const f = parseInt(p.get('frame'), 10);
      if (isFinite(f)) app._hashFrame = f;
    }
    const L = p.get('left'), R = p.get('right');
    if (L === '-') S.leftOpen = false;
    else if (L && LEFT_TITLES[L]) {
      S.leftTab = L;
      S.leftOpen = true;
    }
    if (R === '-') S.rightOpen = false;
    else if (R && RIGHT_TITLES[R]) {
      S.rightTab = R;
      S.rightOpen = true;
    }
    return p;
  }

  /* ================================================================ keyboard */
  function onKey(e) {
    const tag = (e.target && e.target.tagName) || '';
    const typing = /INPUT|TEXTAREA|SELECT/.test(tag) && e.target.type !== 'range';
    if (e.key === 'Escape') {
      if ($('help').classList.contains('on')) $('help').classList.remove('on');
      else if (S.tool !== 'inspect') app.setTool('inspect');
      else if (S.drawerOpen) setDrawer(false);
      if (typing) e.target.blur();
      return;
    }
    if (typing || e.metaKey || e.ctrlKey || e.altKey) return;
    const k = e.key;
    if (k === ' ') {
      e.preventDefault();
      if (e.shiftKey) app.toggleSeasons();
      else app.togglePlay();
    } else if (k === 'ArrowLeft') {
      e.preventDefault();
      app.step(-1);
    } else if (k === 'ArrowRight') {
      e.preventDefault();
      app.step(1);
    } else if (k === 'g' || k === 'G') app.vp.toggleMode();
    else if (k === 'l' || k === 'L') app.setFollow(!S.follow);
    else if (k === 'i' || k === 'I') app.setTool('inspect');
    else if (k === 's' || k === 'S') app.setTool(S.tool === 'section' ? 'inspect' : 'section');
    else if (k === 'n' || k === 'N') app.setTool(S.tool === 'nuke' ? 'inspect' : 'nuke');
    else if (k === 'm' || k === 'M') app.setTool(S.tool === 'impact' ? 'inspect' : 'impact');
    else if (k === 'r' || k === 'R') {
      app.setOverlay('autoRotate', !S.overlays.autoRotate);
      U.toast('Auto-rotate ' + (S.overlays.autoRotate ? 'on' : 'off'), 'info', 1200);
      if (S.leftTab === 'layers') P.layers(app);
    } else if (k === '[') {
      S.leftOpen = !S.leftOpen;
      renderRails();
    } else if (k === ']') {
      S.rightOpen = !S.rightOpen;
      renderRails();
      renderRightTab();
    } else if (k === '?') $('help').classList.toggle('on');
    else if (k === '+' || k === '=') app.vp.zoomBy(1.25);
    else if (k === '-' || k === '_') app.vp.zoomBy(0.8);
    else if (/^[1-9]$/.test(k)) {
      const geo = S.layers.filter((l) => !isDyn(l.id));
      const l = geo[parseInt(k, 10) - 1];
      if (l) app.setLayer(l.id);
    }
  }

  /* ================================================================ boot */
  function bindChrome() {
    U.$$('#tools button').forEach((b) => b.addEventListener('click', () => app.setTool(S.tool === b.dataset.tool && b.dataset.tool !== 'inspect' ? 'inspect' : b.dataset.tool)));
    U.$$('#viewSeg button').forEach((b) => b.addEventListener('click', () => app.vp.setMode(b.dataset.mode)));
    U.$$('#leftStrip button').forEach((b) => b.addEventListener('click', () => app.openLeft(b.dataset.tab, true)));
    U.$$('#rightStrip button').forEach((b) => b.addEventListener('click', () => app.openRight(b.dataset.tab, true)));
    U.$$('[data-close]').forEach((b) =>
      b.addEventListener('click', () => {
        const w = b.dataset.close;
        if (w === 'left') S.leftOpen = false;
        else if (w === 'right') S.rightOpen = false;
        else if (w === 'help') $('help').classList.remove('on');
        renderRails();
      })
    );
    $('help').addEventListener('click', (e) => e.target === $('help') && $('help').classList.remove('on'));
    $('helpBtn').addEventListener('click', () => $('help').classList.toggle('on'));
    $('runChip').addEventListener('click', () => app.openLeft('runs'));
    $('btnPlay').addEventListener('click', () => app.togglePlay());
    $('btnPrev').addEventListener('click', () => app.step(-1));
    $('btnNext').addEventListener('click', () => app.step(1));
    $('btnLive').addEventListener('click', () => app.setFollow(!S.follow));
    $('btnSpeed').addEventListener('click', () => app.cycleSpeed());
    $('drawerClose').addEventListener('click', () => {
      setDrawer(false);
      P.section(app);
    });
    $('drawerTall').addEventListener('click', () => {
      S.drawerTall = !S.drawerTall;
      $('drawerTall').innerHTML = U.icon(S.drawerTall ? 'collapse' : 'expand');
      setDrawer(true);
    });
    U.$$('#zoomCtl button').forEach((b) =>
      b.addEventListener('click', () => {
        const z = b.dataset.zoom;
        if (z === 'in') app.vp.zoomBy(1.3);
        else if (z === 'out') app.vp.zoomBy(1 / 1.3);
        else app.vp.resetView();
      })
    );
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', U.debounce(layout, 80));
  }

  function boot() {
    hydrateIcons();
    app.vp = new DT.Viewport($('viewport'), {
      onPick,
      onPin: (pin) => (pin.type === 'site' ? app.focusSite(pin.data) : app.focusEvent(pin.data)),
      onHover: (ll) => {
        if (!ll) {
          $('hud').classList.add('idle');
          $('hudElev').textContent = '';
          return;
        }
        $('hud').classList.remove('idle');
        $('hudPos').textContent = U.fmtLatLon(ll.lat, ll.lon, 2);
        const e = app.vp.sampleElevation(ll.lat, ll.lon);
        $('hudElev').textContent = e == null ? '' : U.fmtElev(e);
      },
      onMode: (m) => {
        U.$$('#viewSeg button').forEach((b) => b.classList.toggle('on', b.dataset.mode === m));
        updateHash();
      },
    });
    if (!app.vp.webgl) U.$$('#viewSeg button[data-mode="globe"]').forEach((b) => b.classList.add('disabled'));
    app.vp.setExaggeration(S.exag);
    app.sectionView = new DT.SectionView($('sectionCanvas'), $('sectionReadout'), {
      onHover: (s) => app.vp.setSectionHover(s ? { lat: s.lat, lon: s.lon } : null),
    });
    bindChrome();
    bindTrack();
    const hp = readHash();
    if (hp.get('view') === 'map') app.vp.setMode('map');
    U.$$('#viewSeg button').forEach((b) => b.classList.toggle('on', b.dataset.mode === app.vp.mode));
    renderAll();
    loadPresets();
    app.refreshRuns();
    requestAnimationFrame(() => $('app').classList.remove('booting'));
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
