// Deep Time Studio: app shell wiring the In-Game 3D terrain view and the Planet & Tectonics atlas.

import { api, loadImage } from './api.js';
import { TerrainView } from './terrain3d.js';
import { PlanetView } from './planet.js';

const $ = (id) => document.getElementById(id);
const BLOCKS_PER_DEG = 65536 / 360;

const LAYERS = [
  { id: 'relief', label: 'Relief' },
  { id: 'plates', label: 'Plates' },
  { id: 'tectonics', label: 'Boundaries' },
  { id: 'age', label: 'Crust Age' },
  { id: 'climate', label: 'Climate' },
  { id: 'rivers', label: 'Rivers' },
  { id: 'rock', label: 'Rock' },
  { id: 'live_relief', label: 'Live Seasons', live: true },
  { id: 'fallout', label: 'Fallout', live: true },
];

const LM_STYLE = {
  orogeny: ['#c2703d', '<path d="M3 19l6-10 4 6 3-4 5 8z"/>'],
  tectonics: ['#d0475a', '<path d="M4 16c4-1 6-6 8-6s3 4 8 3M4 20h16"/>'],
  hydrology: ['#2f86c9', '<path d="M12 3c3 5 6 8 6 11a6 6 0 0 1-12 0c0-3 3-6 6-11z"/>'],
  strata: ['#b48a4a', '<path d="M3 8h18M3 12h18M3 16h18"/>'],
  climate: ['#5aa8d6', '<path d="M12 2v20M4 6l16 12M20 6L4 18"/>'],
  mineral: ['#8a63c9', '<path d="M6 3h12l3 6-9 12L3 9z"/>'],
  fantasy: ['#3fb6b0', '<path d="M12 2l2.5 7H22l-6 4.5 2.3 7.5L12 16l-6.3 5 2.3-7.5L2 9h7.5z"/>'],
};

const PRESET_SWATCH = {
  earthlike: 'linear-gradient(135deg,#1d4f8f 0%,#2f7fc0 45%,#5fa04a 60%,#d8c99a 80%,#f2f5f7 100%)',
  marslike: 'linear-gradient(135deg,#6b2f1d,#b5552e 50%,#d99a6c)',
  venuslike: 'linear-gradient(135deg,#7a5a2a,#d4a85a 50%,#f3d9a0)',
  europalike: 'linear-gradient(135deg,#9fb7c9,#e8eef2 50%,#c09a7a)',
  aether_fantasy: 'linear-gradient(135deg,#2a1f5c,#5f3fb0 45%,#3fd0c8 80%,#f0e6ff)',
};

const state = {
  runs: [],
  runId: null,
  run: null,
  frames: [],
  frameIdx: 0,
  mode: 'game',
  layer: 'plates',
  proj: 'globe',
  vecPref: { plates: true, tectonics: true },
  scale: 1024,
  loc: null, // {lat, lon} center of the current 3D patch
  landmarks: [],
  activeLandmark: null,
  playing: false,
  speed: 1,
  dyn: null,
  marker: null,
  sse: null,
  terrainSeq: 0,
  planetSeq: 0,
  seasonsTimer: null,
  dynBusy: false,
  focus: null,
};

const imgCache = new Map(); // key -> Promise<Image>
const vecCache = new Map(); // key -> Promise<vectors>
const hmCache = new Map(); // key -> Promise<Float32Array>
let terrain = null;
let planet = null;
let miniImg = null;

// ------------------------------------------------------------------ utils
function toast(msg, kind = 'error', ms = 4200) {
  const t = $('toast');
  t.textContent = msg;
  t.className = 'toast' + (kind === 'info' ? ' info' : '');
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.add('hidden'), ms);
}
function fmtLat(v) { return `${Math.abs(v).toFixed(1)}°${v >= 0 ? 'N' : 'S'}`; }
function fmtLon(v) { return `${Math.abs(v).toFixed(1)}°${v >= 0 ? 'E' : 'W'}`; }
function fmtM(m) { return `${m >= 0 ? '+' : '−'}${Math.round(Math.abs(m)).toLocaleString()} m`; }
function esc(s) { return String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]); }
function cap(s) { s = String(s || '').replace(/_/g, ' '); return s.charAt(0).toUpperCase() + s.slice(1); }
function lru(map, key, make, limit = 80) {
  if (map.has(key)) {
    const v = map.get(key);
    map.delete(key);
    map.set(key, v);
    return v;
  }
  const p = make();
  map.set(key, p);
  p.catch(() => map.delete(key));
  while (map.size > limit) map.delete(map.keys().next().value);
  return p;
}
function segInit(id, onPick) {
  const el = $(id);
  el.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-v]');
    if (!b || b.disabled) return;
    segSet(id, b.dataset.v);
    onPick(b.dataset.v);
  });
}
function segSet(id, v) {
  for (const b of $(id).querySelectorAll('button[data-v]')) b.classList.toggle('on', b.dataset.v === String(v));
}
function hideAllPopovers(except) {
  for (const id of ['viewPop', 'dynPop']) if (id !== except) $(id).classList.add('hidden');
  if (except !== 'infoDrawer') $('infoDrawer').classList.add('hidden');
  if (except) $('pickCard').classList.add('hidden');
  $('btnView').classList.toggle('active', except === 'viewPop');
  $('btnDyn').classList.toggle('active', except === 'dynPop');
  $('btnInfo').classList.toggle('active', except === 'infoDrawer');
}
function latestFrame() { return Math.max(0, state.frames.length - 1); }

// ------------------------------------------------------------------ boot
async function boot() {
  try {
    terrain = new TerrainView($('terrainCanvas'), {
      onHud: updateHud,
      onError: (e) => { console.error(e); toast('3D renderer error: ' + e.message); },
    });
    planet = new PlanetView($('globeCanvas'), $('globeOverlay'), {
      onPick: (lat, lon, x, y) => pickPlanet(lat, lon, x, y),
      onDrop: (lat, lon) => dropInto(lat, lon),
    });
  } catch (e) {
    const f = $('fatal');
    f.textContent = 'Deep Time Studio needs WebGL2: ' + e.message;
    f.classList.remove('hidden');
    return;
  }
  window.__deeptime = { state, terrain, planet };
  bindUi();
  setMode('game');
  try {
    const { runs } = await api.runs();
    state.runs = runs;
    renderRunSelect();
    if (!runs.length) {
      $('gameLoadingText').textContent = 'No planets yet. Create one to begin.';
      $('gameLoading').classList.remove('hidden');
      openNewModal();
      return;
    }
    const pick = runs.find((r) => r.status === 'completed') || runs[0];
    await selectRun(pick.id);
  } catch (e) {
    toast('Could not reach the Deep Time server: ' + e.message);
  }
}

// ------------------------------------------------------------------ UI wiring
function bindUi() {
  segInit('modeSeg', (v) => setMode(v));
  segInit('scaleSeg', (v) => { state.scale = +v; if (state.loc) loadTerrain(state.loc.lat, state.loc.lon); });
  segInit('styleSeg', (v) => terrain.setStyle(v));
  segInit('camSeg', (v) => setCam(v));
  segInit('todSeg', (v) => terrain.setTimeOfDay(v));
  segInit('projSeg', (v) => { state.proj = v; $('pickCard').classList.add('hidden'); planet.setMode(v); });
  segInit('speedSeg', (v) => { state.speed = +v; });

  $('exagRange').addEventListener('input', (e) => {
    const v = +e.target.value;
    terrain.setExaggeration(v);
    $('exagOut').textContent = Math.abs(v - 1) < 0.01 ? '1:1' : `${v.toFixed(1)}×`;
  });
  $('chkTrees').addEventListener('change', (e) => terrain.setShowTrees(e.target.checked));
  $('chkCut').addEventListener('change', (e) => terrain.setShowCutaway(e.target.checked));
  $('btnResetCam').addEventListener('click', () => { setCam('orbit'); terrain.resetCamera(); });
  $('btnView').addEventListener('click', () => {
    const open = $('viewPop').classList.contains('hidden');
    hideAllPopovers(open ? 'viewPop' : null);
    $('viewPop').classList.toggle('hidden', !open);
  });
  $('miniToggle').addEventListener('click', () => { $('minimap').classList.toggle('collapsed'); drawMini(); });
  $('miniCanvas').addEventListener('click', (e) => {
    const r = e.target.getBoundingClientRect();
    const lon = ((e.clientX - r.left) / r.width) * 360 - 180;
    const lat = 90 - ((e.clientY - r.top) / r.height) * 180;
    state.activeLandmark = null;
    renderLandmarks();
    loadTerrain(Math.max(-85, Math.min(85, lat)), lon);
  });

  // planet
  $('btnArrows').addEventListener('click', () => {
    const on = !vectorsOn();
    state.vecPref[state.layer] = on;
    applyVectorsToggle();
    if (on) loadVectors();
  });
  $('frameRange').addEventListener('input', (e) => { stopPlay(); setFrame(+e.target.value); });
  $('btnPlay').addEventListener('click', () => (state.playing ? stopPlay() : startPlay()));

  // top bar
  $('runSelect').addEventListener('change', (e) => selectRun(e.target.value));
  $('btnNew').addEventListener('click', openNewModal);
  $('btnDyn').addEventListener('click', () => {
    const open = $('dynPop').classList.contains('hidden');
    hideAllPopovers(open ? 'dynPop' : null);
    $('dynPop').classList.toggle('hidden', !open);
    if (open) renderDyn();
  });
  $('btnInfo').addEventListener('click', () => {
    const open = $('infoDrawer').classList.contains('hidden');
    hideAllPopovers(open ? 'infoDrawer' : null);
    $('infoDrawer').classList.toggle('hidden', !open);
    if (open) renderInfo();
  });
  for (const b of document.querySelectorAll('[data-close]')) {
    b.addEventListener('click', () => { $(b.dataset.close).classList.add('hidden'); hideAllPopovers(null); });
  }

  // dynamics
  for (const b of document.querySelectorAll('#dynPop [data-days]')) b.addEventListener('click', () => dynStep(+b.dataset.days));
  $('btnSeasons').addEventListener('click', toggleSeasons);
  $('fluxRange').addEventListener('input', (e) => { $('fluxOut').textContent = `${(+e.target.value).toFixed(2)}×`; });
  $('fluxRange').addEventListener('change', (e) => dynAct({ type: 'solar_flux', mult: +e.target.value }, 'Dyson swarm flux set'));
  $('btnNuke').addEventListener('click', () => { const p = actionPoint(); dynAct({ type: 'point_release', lat: p.lat, lon: p.lon, tracer_id: 'fallout_cs137', mass_kg: 2.5e6, spread_rad: 0.08 }, 'Fallout released'); });
  $('btnImpact').addEventListener('click', () => { const p = actionPoint(); dynAct({ type: 'impact', lat: p.lat, lon: p.lon, energy_joules: 4.2e23 }, 'Bolide impact!'); });
  $('btnVolcano').addEventListener('click', () => dynAct({ type: 'aerosol', mass_tg: 150, tau_years: 6 }, 'Stratospheric aerosol injected'));
  $('btnDynReset').addEventListener('click', async () => {
    stopSeasons();
    try { state.dyn = await api.dynReset(state.runId); $('fluxRange').value = 1; $('fluxOut').textContent = '1.00×'; afterDynamics(); } catch (e) { toast(e.message); }
  });

  // new planet
  $('btnDice').addEventListener('click', () => { $('fSeed').value = Math.floor(Math.random() * 1e6); });
  $('btnLaunch').addEventListener('click', launchRun);

  window.addEventListener('keydown', (e) => {
    const tag = (e.target && e.target.tagName) || '';
    if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return;
    if (e.code === 'Escape') {
      if (!$('newModal').classList.contains('hidden')) { $('newModal').classList.add('hidden'); return; }
      if (!$('pickCard').classList.contains('hidden')) { $('pickCard').classList.add('hidden'); return; }
      if (state.mode === 'game' && terrain.camMode === 'fly') { setCam('orbit'); return; }
      hideAllPopovers(null);
    } else if (e.code === 'Space' && state.mode === 'planet') {
      e.preventDefault();
      state.playing ? stopPlay() : startPlay();
    } else if (e.code === 'KeyF' && state.mode === 'game') {
      setCam(terrain.camMode === 'fly' ? 'orbit' : 'fly');
    }
  });
  window.addEventListener('resize', () => drawMini());
  document.addEventListener('pointerdown', (e) => {
    // click-away for popovers
    for (const id of ['viewPop', 'dynPop']) {
      const el = $(id);
      if (el.classList.contains('hidden')) continue;
      const btn = id === 'viewPop' ? $('btnView') : $('btnDyn');
      if (!el.contains(e.target) && !btn.contains(e.target)) { el.classList.add('hidden'); btn.classList.remove('active'); }
    }
  });
}

function setMode(m) {
  state.mode = m;
  segSet('modeSeg', m);
  $('gameView').classList.toggle('hidden', m !== 'game');
  $('planetView').classList.toggle('hidden', m !== 'planet');
  $('pickCard').classList.add('hidden');
  hideAllPopovers(null);
  terrain.setActive(m === 'game');
  planet.setActive(m === 'planet');
  if (m === 'planet') {
    renderLayerBar();
    if (state.focus) planet.focus(state.focus.lat, state.focus.lon);
    refreshPlanet();
  } else {
    stopPlay();
    drawMini();
  }
}

function setCam(v) {
  segSet('camSeg', v);
  terrain.setCameraMode(v);
  $('flyHint').classList.toggle('hidden', v !== 'fly');
  if (v === 'fly') {
    clearTimeout(setCam._t);
    setCam._t = setTimeout(() => $('flyHint').classList.add('hidden'), 9000);
  }
}

// ------------------------------------------------------------------ runs
function renderRunSelect() {
  const sel = $('runSelect');
  sel.innerHTML = state.runs
    .map((r) => {
      const st = r.status === 'completed' ? '' : ` · ${r.status}${r.status === 'running' ? ` ${Math.round(r.progress * 100)}%` : ''}`;
      return `<option value="${esc(r.id)}">${esc(cap(r.preset))} · seed ${r.seed}${st}</option>`;
    })
    .join('');
  if (state.runId) sel.value = state.runId;
}

async function selectRun(id) {
  stopPlay();
  stopSeasons();
  if (state.sse) { state.sse.close(); state.sse = null; }
  state.runId = id;
  state.landmarks = [];
  state.activeLandmark = null;
  state.marker = null;
  imgCache.clear(); vecCache.clear(); hmCache.clear();
  $('runSelect').value = id;
  try {
    state.run = await api.run(id);
  } catch (e) {
    toast(e.message);
    return;
  }
  state.frames = state.run.frames || [];
  state.dyn = state.run.dynamics || null;
  state.frameIdx = latestFrame();
  updateRunChrome();
  openStream(id);
  loadMini();
  if (!state.frames.length) {
    $('gameLoadingText').textContent = 'Simulating planet… waiting for the first frame';
    $('gameLoading').classList.remove('hidden');
    return;
  }
  await loadLandmarksAndGo();
  if (state.mode === 'planet') refreshPlanet();
}

async function loadLandmarksAndGo() {
  try {
    const { landmarks } = await api.landmarks(state.runId);
    state.landmarks = landmarks || [];
  } catch (e) {
    state.landmarks = [];
  }
  renderLandmarks();
  if (state.landmarks.length) {
    gotoLandmark(state.landmarks[0]);
  } else {
    const p = await highestLand().catch(() => ({ lat: 0, lon: 0 }));
    loadTerrain(p.lat, p.lon);
  }
}

async function highestLand() {
  const w = 256, h = 128;
  const hm = await api.heightmap(state.runId, 'latest', w, h);
  let best = -Infinity, bi = 0;
  for (let i = 0; i < hm.length; i++) if (hm[i] > best) { best = hm[i]; bi = i; }
  const x = bi % w, y = Math.floor(bi / w);
  return { lat: 90 - ((y + 0.5) / h) * 180, lon: -180 + ((x + 0.5) / w) * 360 };
}

function updateRunChrome() {
  const s = state.run && state.run.summary;
  const n = state.frames.length;
  const r = $('frameRange');
  r.max = Math.max(0, n - 1);
  r.value = state.frameIdx;
  const endT = n ? state.frames[n - 1].time_myr : s ? s.duration_myr : 0;
  $('tlEnd').textContent = `${Math.round(s && s.status !== 'completed' ? s.duration_myr : endT)} Myr`;
  updateTimelineLabel();
  const running = s && (s.status === 'running' || s.status === 'queued' || s.status === 'paused');
  $('runProgress').classList.toggle('hidden', !running);
  if (running) $('runProgress').firstElementChild.style.width = `${Math.round((s.progress || 0) * 100)}%`;
  const v = s && s.validation_score;
  $('scoreChip').textContent = v ? `${v.passed}/${v.total}` : '';
}

function openStream(id) {
  const es = new EventSource(`/api/runs/${id}/stream`);
  state.sse = es;
  es.addEventListener('frame', (ev) => {
    if (state.runId !== id) return;
    const f = JSON.parse(ev.data);
    const atEnd = state.frameIdx >= latestFrame();
    if (!state.frames.some((x) => x.frame_idx === f.frame_idx)) state.frames.push(f);
    if (state.run && state.run.summary) Object.assign(state.run.summary, { progress: f.progress, frame_count: state.frames.length, status: 'running' });
    if (atEnd && !state.playing) state.frameIdx = latestFrame();
    updateRunChrome();
    const rs = state.runs.find((r) => r.id === id);
    if (rs) { rs.progress = f.progress; rs.status = 'running'; renderRunSelect(); }
    if (state.frames.length === 1) loadLandmarksAndGo();
    if (state.mode === 'planet' && atEnd) refreshPlanet();
  });
  es.addEventListener('done', async () => {
    if (state.runId !== id) return;
    try {
      state.run = await api.run(id);
      state.frames = state.run.frames || state.frames;
      state.dyn = state.run.dynamics || state.dyn;
      const { runs } = await api.runs();
      state.runs = runs;
      renderRunSelect();
      updateRunChrome();
      imgCache.clear(); vecCache.clear(); hmCache.clear();
      loadMini();
      toast('Simulation complete: landmarks and live dynamics are ready.', 'info');
      await loadLandmarksAndGo();
      if (state.mode === 'planet') refreshPlanet();
    } catch (e) {
      toast(e.message);
    }
  });
  es.addEventListener('dynamics', (ev) => {
    if (state.runId !== id) return;
    state.dyn = { ...(state.dyn || {}), ...JSON.parse(ev.data), available: true };
    renderDyn();
  });
  es.onerror = () => { /* EventSource auto-reconnects */ };
}

// ------------------------------------------------------------------ landmarks & 3D
function renderLandmarks() {
  const el = $('landmarks');
  el.innerHTML = '';
  for (const lm of state.landmarks) {
    const [color, icon] = LM_STYLE[lm.category] || LM_STYLE.orogeny;
    const b = document.createElement('button');
    b.className = 'lm' + (state.activeLandmark === lm.id ? ' on' : '');
    b.innerHTML = `<span class="dot" style="background:${color}"><svg viewBox="0 0 24 24">${icon}</svg></span>
      <span class="txt"><div class="t">${esc(cap(lm.title))}</div><div class="s">Y ${lm.mc_y} · ${fmtM(lm.elev_m)} · ${esc(lm.subtitle || '')}</div></span>`;
    b.title = `${lm.title}\n${lm.subtitle || ''}\n${fmtLat(lm.lat)} ${fmtLon(lm.lon)}`;
    b.addEventListener('click', () => gotoLandmark(lm));
    el.appendChild(b);
  }
}

function gotoLandmark(lm) {
  state.activeLandmark = lm.id;
  renderLandmarks();
  loadTerrain(lm.lat, lm.lon);
}

async function loadTerrain(lat, lon, { keepCamera = false, quiet = false } = {}) {
  if (!state.runId) return;
  const seq = ++state.terrainSeq;
  state.loc = { lat, lon };
  if (!quiet) {
    $('gameLoadingText').textContent = `Synthesizing ${state.scale} × ${state.scale} blocks at ${fmtLat(lat)} ${fmtLon(lon)}…`;
    $('gameLoading').classList.remove('hidden');
  }
  try {
    const res = state.scale >= 4096 ? 160 : 128;
    const t = await api.terrain(state.runId, { lat: lat.toFixed(4), lon: lon.toFixed(4), size_blocks: state.scale, res, cutaway: 1 });
    if (seq !== state.terrainSeq) return;
    terrain.setData(t, { keepCamera });
    state.focus = { lat: t.lat, lon: t.lon };
    planet.setFootprint({ lat: t.lat, lon: t.lon, halfDeg: state.scale / 2 / BLOCKS_PER_DEG });
    drawMini();
  } catch (e) {
    if (seq === state.terrainSeq) toast('Terrain failed: ' + e.message);
  } finally {
    if (seq === state.terrainSeq) $('gameLoading').classList.add('hidden');
  }
}

function updateHud(info) {
  if (!info) return;
  const eye = info.eyeY != null ? ` · eye Y ${info.eyeY}` : '';
  $('hudY').textContent = `Y = ${info.y}`;
  $('hudElev').textContent = ` (${fmtM(info.elevM)})${eye}`;
  const tags = [];
  if (info.underwater) tags.push('Underwater');
  if (info.flags & 1) tags.push('River');
  if (info.flags & 2) tags.push('Snow');
  if (info.flags & 4) tags.push('Sea ice');
  if (info.flags & 8) tags.push('Fallout');
  if (info.flags & 16) tags.push('Arcane vein');
  const biome = info.underwater ? 'Ocean floor' : info.biome;
  $('hudSub').textContent = [biome, cap(info.rock), `${fmtLat(info.lat)} ${fmtLon(info.lon)}`, ...tags].join(' · ');
  const prev = state.focus;
  state.focus = { lat: info.lat, lon: info.lon };
  if (!prev || Math.abs(prev.lat - info.lat) > 0.05 || Math.abs(prev.lon - info.lon) > 0.05) drawMini();
}

// ------------------------------------------------------------------ minimap
async function loadMini() {
  const id = state.runId;
  try {
    const img = await loadImage(api.layerUrl(id, 'latest', 'relief', 512));
    if (id !== state.runId) return;
    miniImg = img;
    drawMini();
  } catch {
    miniImg = null;
  }
}
function drawMini() {
  const c = $('miniCanvas');
  if (!c || $('minimap').classList.contains('collapsed') || state.mode !== 'game') return;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = c.clientWidth, h = c.clientHeight;
  if (!w) return;
  c.width = Math.round(w * dpr);
  c.height = Math.round(h * dpr);
  const g = c.getContext('2d');
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.fillStyle = '#0e1622';
  g.fillRect(0, 0, w, h);
  if (miniImg) g.drawImage(miniImg, 0, 0, w, h);
  const f = state.focus || state.loc;
  if (!f) return;
  const x = ((f.lon + 180) / 360) * w, y = ((90 - f.lat) / 180) * h;
  if (state.loc) {
    const half = state.scale / 2 / BLOCKS_PER_DEG;
    const cl = Math.max(0.1, Math.cos((state.loc.lat * Math.PI) / 180));
    const bx = ((state.loc.lon + 180) / 360) * w, by = ((90 - state.loc.lat) / 180) * h;
    const bw = Math.max(4, ((2 * half) / cl / 360) * w), bh = Math.max(4, ((2 * half) / 180) * h);
    g.strokeStyle = 'rgba(255,207,92,0.9)';
    g.lineWidth = 1.2;
    g.strokeRect(bx - bw / 2, by - bh / 2, bw, bh);
  }
  g.strokeStyle = 'rgba(0,0,0,0.55)';
  g.lineWidth = 3;
  g.beginPath(); g.moveTo(x - 8, y); g.lineTo(x + 8, y); g.moveTo(x, y - 8); g.lineTo(x, y + 8); g.stroke();
  g.strokeStyle = '#fff';
  g.lineWidth = 1.3;
  g.beginPath(); g.moveTo(x - 8, y); g.lineTo(x + 8, y); g.moveTo(x, y - 8); g.lineTo(x, y + 8); g.stroke();
}

// ------------------------------------------------------------------ planet
function layerDef(id) { return LAYERS.find((l) => l.id === id) || LAYERS[0]; }
function vectorsOn() {
  const p = state.vecPref[state.layer];
  return p === undefined ? false : p;
}
function applyVectorsToggle() {
  const on = vectorsOn();
  $('btnArrows').classList.toggle('on', on);
  planet.setShowVectors(on);
  renderLegend();
}

function renderLayerBar() {
  const bar = $('layerBar');
  if (!bar.childElementCount) {
    for (const l of LAYERS) {
      const b = document.createElement('button');
      b.dataset.v = l.id;
      b.textContent = l.label;
      b.addEventListener('click', () => {
        state.layer = l.id;
        renderLayerBar();
        refreshPlanet();
      });
      bar.appendChild(b);
    }
  }
  for (const b of bar.children) b.classList.toggle('on', b.dataset.v === state.layer);
}

function imageFor(layer, frame) {
  const def = layerDef(layer);
  if (def.live) {
    const bust = state.dyn ? `${state.dyn.epoch}-${state.dyn.total_days}-${state.dyn.solar_flux_mult}-${(state.dyn.active_tracers || []).length}` : 0;
    return lru(imgCache, `live:${layer}:${bust}`, () => loadImage(api.dynLayerUrl(state.runId, layer, 1024, encodeURIComponent(bust))), 12);
  }
  return lru(imgCache, `${layer}:${frame}`, () => loadImage(api.layerUrl(state.runId, frame, layer, 1024)));
}
function vectorsFor(frame) {
  return lru(vecCache, String(frame), () => api.vectors(state.runId, frame, 180).then((r) => r.vectors || []), 40);
}
function heightsFor(frame) {
  return lru(hmCache, String(frame), () => api.heightmap(state.runId, frame, 256, 128), 40);
}

async function refreshPlanet() {
  if (!state.runId || !state.frames.length) return;
  const seq = ++state.planetSeq;
  const layer = state.layer;
  const frame = state.frameIdx;
  const def = layerDef(layer);
  $('timeline').classList.toggle('live', !!def.live);
  applyVectorsToggle();
  updateTimelineLabel();
  const vecFrame = def.live ? latestFrame() : frame;
  const jobs = [
    imageFor(layer, frame).then((img) => { if (seq === state.planetSeq) planet.setImage(img); }),
    heightsFor(vecFrame).then((h) => { if (seq === state.planetSeq) planet.setHeights(h, 256, 128); }).catch(() => {}),
  ];
  if (vectorsOn()) jobs.push(loadVectors(seq, vecFrame));
  try {
    await Promise.all(jobs);
  } catch (e) {
    if (seq === state.planetSeq) toast(e.message);
  }
  // warm the next frames while idle
  if (!def.live) for (let k = 1; k <= 2; k++) if (frame + k <= latestFrame()) imageFor(layer, frame + k).catch(() => {});
}

async function loadVectors(seq = state.planetSeq, frame = layerDef(state.layer).live ? latestFrame() : state.frameIdx) {
  try {
    const v = await vectorsFor(frame);
    if (seq === state.planetSeq) planet.setVectors(v);
  } catch (e) {
    planet.setVectors(null);
  }
}

function setFrame(i) {
  state.frameIdx = Math.max(0, Math.min(latestFrame(), i));
  $('frameRange').value = state.frameIdx;
  updateTimelineLabel();
  refreshPlanet();
}

function updateTimelineLabel() {
  const f = state.frames[state.frameIdx];
  const def = layerDef(state.layer);
  if (def.live && state.dyn) {
    $('tlLabel').innerHTML = `<b>Live</b><small>day ${Math.round(state.dyn.total_days || 0)} · ${(state.dyn.global_mean_temp_k - 273.15).toFixed(1)} °C</small>`;
    return;
  }
  $('tlLabel').innerHTML = f
    ? `<b>${f.time_myr.toFixed(0)} Myr</b><small>frame ${state.frameIdx + 1}/${state.frames.length} · ${(f.land_fraction * 100).toFixed(0)}% land</small>`
    : '<b>--</b>';
}

function startPlay() {
  if (state.frames.length < 2 || layerDef(state.layer).live) return;
  state.playing = true;
  $('btnPlay').classList.add('playing');
  if (state.frameIdx >= latestFrame()) setFrame(0);
  const tick = async () => {
    if (!state.playing) return;
    const t0 = performance.now();
    let next = state.frameIdx + 1;
    if (next > latestFrame()) next = 0;
    state.frameIdx = next;
    $('frameRange').value = next;
    await refreshPlanet().catch(() => {});
    const wait = Math.max(0, (next === latestFrame() ? 1400 : 650) / state.speed - (performance.now() - t0));
    state.playTimer = setTimeout(tick, wait);
  };
  state.playTimer = setTimeout(tick, 250);
}
function stopPlay() {
  state.playing = false;
  clearTimeout(state.playTimer);
  $('btnPlay').classList.remove('playing');
}

async function pickPlanet(lat, lon, sx, sy) {
  state.marker = { lat, lon };
  planet.setMarker(state.marker);
  const card = $('pickCard');
  const frame = layerDef(state.layer).live ? 'latest' : state.frameIdx;
  card.innerHTML = `<div class="pc-head"><b>${fmtLat(lat)} ${fmtLon(lon)}</b><button class="x" aria-label="Close">×</button></div><div class="muted small">Inspecting…</div>`;
  card.classList.remove('hidden');
  placeCard(card, sx, sy);
  card.querySelector('.x').onclick = () => { card.classList.add('hidden'); planet.setMarker(null); };
  try {
    const [d, vecs] = await Promise.all([api.inspect(state.runId, lat.toFixed(3), lon.toFixed(3), frame), vectorsFor(frame === 'latest' ? latestFrame() : frame).catch(() => [])]);
    if (!state.marker || state.marker.lat !== lat) return;
    let near = null, best = Infinity;
    for (const v of vecs) {
      const dd = (v.lat - lat) ** 2 + ((v.lon - lon) * Math.cos((lat * Math.PI) / 180)) ** 2;
      if (dd < best) { best = dd; near = v; }
    }
    const water = d.water_depth_m > 0 ? `<dt>Water depth</dt><dd>${Math.round(d.water_depth_m).toLocaleString()} m</dd>` : '';
    card.innerHTML = `
      <div class="pc-head"><b>${fmtLat(lat)} ${fmtLon(lon)}</b><button class="x" aria-label="Close">×</button></div>
      <dl>
        <dt>Elevation</dt><dd>${fmtM(d.elevation_m)}</dd>
        <dt>Minecraft Y</dt><dd>${d.tall_mc_y}</dd>
        ${water}
        <dt>Biome</dt><dd>${esc(d.koppen_name)}</dd>
        <dt>Surface rock</dt><dd>${esc(cap(d.surface_rock))}</dd>
        <dt>Plate</dt><dd>${near ? `#${near.plate_id} · ` : ''}${(d.plate_speed_cm_yr ?? 0).toFixed(1)} cm/yr</dd>
        <dt>Crust</dt><dd>${(d.crust_km ?? 0).toFixed(0)} km · ${Math.round(d.crust_age_myr ?? 0)} Myr old</dd>
        <dt>Climate</dt><dd>${((d.temp_mean_k ?? 273.15) - 273.15).toFixed(1)} °C · ${(d.precip_m_yr ?? 0).toFixed(2)} m/yr</dd>
      </dl>
      <button class="btn primary full" id="btnDropHere">Drop Into 3D World →</button>`;
    card.querySelector('.x').onclick = () => { card.classList.add('hidden'); planet.setMarker(null); };
    $('btnDropHere').onclick = () => dropInto(lat, lon);
    placeCard(card, sx, sy);
  } catch (e) {
    card.innerHTML = `<div class="pc-head"><b>${fmtLat(lat)} ${fmtLon(lon)}</b><button class="x" aria-label="Close">×</button></div><div class="muted small">${esc(e.message)}</div><button class="btn primary full" id="btnDropHere" style="margin-top:8px">Drop Into 3D World →</button>`;
    card.querySelector('.x').onclick = () => card.classList.add('hidden');
    $('btnDropHere').onclick = () => dropInto(lat, lon);
  }
}
function placeCard(card, sx, sy) {
  const host = $('planetView');
  const W = host.clientWidth, H = host.clientHeight;
  const cw = card.offsetWidth, ch = card.offsetHeight;
  let x = sx + 16, y = sy - ch / 2;
  if (x + cw > W - 10) x = sx - cw - 16;
  if (x < 10) x = Math.max(10, W - cw - 10);
  y = Math.max(56, Math.min(H - ch - 76, y));
  card.style.left = `${x}px`;
  card.style.top = `${Math.max(10, y)}px`;
}

function dropInto(lat, lon) {
  $('pickCard').classList.add('hidden');
  state.activeLandmark = null;
  renderLandmarks();
  setMode('game');
  loadTerrain(lat, lon);
}

function renderLegend() {
  const el = $('legend');
  const meta = state.run && (state.run.layers || []).find((l) => l.id === state.layer);
  if (!meta) { el.classList.add('hidden'); return; }
  el.classList.remove('hidden');
  const stops = meta.stops || [];
  const categorical = stops.some((s) => s.label);
  let body = '';
  if (categorical) {
    body = `<div class="cats">${stops.map((s) => `<span class="cat"><i style="background:${s.hex}"></i>${esc(s.label || s.value)}</span>`).join('')}</div>`;
  } else if (stops.length) {
    const lo = stops[0].value, hi = stops[stops.length - 1].value;
    const grad = stops.map((s) => `${s.hex} ${(((s.value - lo) / (hi - lo || 1)) * 100).toFixed(1)}%`).join(',');
    const unit = meta.unit ? ` ${meta.unit}` : '';
    body = `<div class="ramp" style="background:linear-gradient(90deg,${grad})"></div><div class="ramp-lbl"><span>${Math.round(lo).toLocaleString()}${unit}</span><span>${Math.round(hi).toLocaleString()}${unit}</span></div>`;
  }
  if (state.layer === 'plates') body += '<div class="note">Red ridges diverge · cyan trenches subduct · gold collisions · white transforms</div>';
  if (vectorsOn()) body += '<div class="arrows-key"><span style="--c:#ffb4a2">diverging</span><span style="--c:#a8e4ff">converging</span><span style="--c:#fff">drifting</span></div>';
  el.innerHTML = `<div class="lg-title">${esc(meta.name)}</div>${body}`;
}

// ------------------------------------------------------------------ dynamics
function actionPoint() {
  if (state.mode === 'planet' && state.marker) return state.marker;
  return state.focus || state.loc || { lat: 0, lon: 0 };
}
function renderDyn() {
  const d = state.dyn;
  const ok = d && d.available !== false;
  const p = actionPoint();
  $('dynWhere').textContent = p ? `(${fmtLat(p.lat)} ${fmtLon(p.lon)})` : '';
  for (const b of $('dynPop').querySelectorAll('.btn')) b.disabled = !ok || state.dynBusy;
  $('fluxRange').disabled = !ok;
  $('btnSeasons').disabled = !ok;
  $('btnSeasons').classList.toggle('on', !!state.seasonsTimer);
  $('btnSeasons').textContent = state.seasonsTimer ? 'Pause seasons' : 'Play seasons';
  if (!ok) {
    $('dynStats').innerHTML = '';
    $('dynNote').textContent = 'Live dynamics unlock when the simulation completes.';
    return;
  }
  $('dynNote').textContent = 'Changes re-synthesize the 3D world, so you watch snow, sea ice and fallout spread live.';
  const st = (v, l) => `<div class="st"><b>${v}</b><span>${l}</span></div>`;
  $('dynStats').innerHTML =
    st(`Day ${Math.round(d.day_of_year || 0)}`, `${Math.round(d.total_days || 0)} days run`) +
    st(`${(d.global_mean_temp_k - 273.15).toFixed(1)} °C`, 'global mean') +
    st(`${(d.solar_flux_mult || 1).toFixed(2)}×`, 'solar flux') +
    st(`${(d.north_sea_ice_pct || 0).toFixed(1)}%`, 'north sea ice') +
    st(`${(d.south_sea_ice_pct || 0).toFixed(1)}%`, 'south sea ice') +
    st(`τ ${(d.aerosol_tau || 0).toFixed(2)}`, (d.active_tracers || []).length ? 'aerosol · fallout' : 'aerosol');
}
async function dynStep(days) {
  if (state.dynBusy) return;
  state.dynBusy = true;
  renderDyn();
  try {
    state.dyn = { ...(await api.dynStep(state.runId, days)), available: true };
    await afterDynamics();
  } catch (e) {
    toast(e.message);
    stopSeasons();
  } finally {
    state.dynBusy = false;
    renderDyn();
  }
}
async function dynAct(body, msg) {
  if (state.dynBusy) return;
  state.dynBusy = true;
  renderDyn();
  try {
    state.dyn = { ...(await api.dynImpulse(state.runId, body)), available: true };
    if (body.type !== 'solar_flux') state.dyn = { ...(await api.dynStep(state.runId, 10)), available: true };
    toast(msg, 'info', 2200);
    await afterDynamics();
  } catch (e) {
    toast(e.message);
  } finally {
    state.dynBusy = false;
    renderDyn();
  }
}
async function afterDynamics() {
  renderDyn();
  if (state.mode === 'game' && state.loc) await loadTerrain(state.loc.lat, state.loc.lon, { keepCamera: true, quiet: true });
  if (state.mode === 'planet') {
    if (layerDef(state.layer).live) refreshPlanet();
    else updateTimelineLabel();
  }
}
function toggleSeasons() {
  if (state.seasonsTimer) { stopSeasons(); return; }
  const loop = async () => {
    await dynStep(15);
    if (state.seasonsTimer) state.seasonsTimer = setTimeout(loop, 700);
  };
  state.seasonsTimer = setTimeout(loop, 0);
  renderDyn();
}
function stopSeasons() {
  clearTimeout(state.seasonsTimer);
  state.seasonsTimer = null;
  if ($('btnSeasons')) renderDyn();
}

// ------------------------------------------------------------------ info drawer
async function renderInfo() {
  const run = state.run;
  if (!run) return;
  const s = run.summary;
  $('infoTitle').textContent = `${cap(s.preset)} · seed ${s.seed}`;
  const st = (v, l) => `<div class="st"><b>${v}</b><span>${l}</span></div>`;
  const val = run.validation;
  let html = `<div class="stat-grid">
    ${st(cap(s.regime || '-'), 'regime')}
    ${st(`${((s.land_fraction || 0) * 100).toFixed(0)}%`, 'land')}
    ${st(`${((s.mean_temp_k || 273.15) - 273.15).toFixed(1)} °C`, 'mean temp')}
    ${st(fmtM(s.max_elev_m || 0), 'highest')}
    ${st(fmtM(s.min_elev_m || 0), 'deepest')}
    ${st(`${Math.round(s.simulated_myr || 0)} Myr`, `${s.cell_count?.toLocaleString?.() || ''} cells`)}
  </div>`;
  if (val && val.checks) {
    html += `<div><div class="sec-title">Earth observables</div><div class="score-big"><b>${val.passed}/${val.total}</b><span class="muted">checks passed</span></div>
      <div class="checks">${val.checks.map((c) => `<div class="chk ${c.pass ? 'pass' : 'fail'}"><span class="ic">${c.pass ? '✓' : '✕'}</span><span>${esc(cap(c.name))}<div class="tg">target ${esc(c.target)}</div></span><span class="ob">${esc(c.observed)}</span></div>`).join('')}</div></div>`;
  } else {
    html += `<div class="muted">Validation appears when the run completes.</div>`;
  }
  html += `<div><div class="sec-title">Geological history</div><div class="events" id="evList"><div class="muted small">Loading…</div></div></div>`;
  html += `<div><div class="sec-title">Largest mineral deposits</div><div class="events" id="siteList"><div class="muted small">Loading…</div></div></div>`;
  $('infoBody').innerHTML = html;
  const id = state.runId;
  try {
    const [{ events }, { sites }] = await Promise.all([api.events(id), api.sites(id)]);
    if (id !== state.runId) return;
    const evs = (events || []).slice().sort((a, b) => a.time_myr - b.time_myr).slice(0, 120);
    $('evList').innerHTML = evs.length
      ? evs.map((e, i) => `<button class="ev" data-i="${i}"><span class="tm">${e.time_myr.toFixed(0)} Myr</span><span>${esc(e.summary || cap(e.kind))}<span class="k">${esc(cap(e.kind))} · ${fmtLat(e.lat)} ${fmtLon(e.lon)}</span></span></button>`).join('')
      : '<div class="muted small">No recorded events.</div>';
    for (const b of $('evList').querySelectorAll('.ev')) b.addEventListener('click', () => jumpToEvent(evs[+b.dataset.i]));
    const top = (sites || []).slice().sort((a, b) => (b.tonnage_mt || 0) - (a.tonnage_mt || 0)).slice(0, 12);
    $('siteList').innerHTML = top.length
      ? top.map((s, i) => `<button class="ev" data-i="${i}"><span class="tm">${Math.round(s.tonnage_mt || 0)} Mt</span><span>${esc(cap(s.name))}<span class="k">${esc(cap(s.host_rock || s.kind))} · ${fmtLat(s.lat)} ${fmtLon(s.lon)} · view in 3D</span></span></button>`).join('')
      : '<div class="muted small">No deposits.</div>';
    for (const b of $('siteList').querySelectorAll('.ev')) b.addEventListener('click', () => { hideAllPopovers(null); const s = top[+b.dataset.i]; dropInto(s.lat, s.lon); });
  } catch (e) {
    $('evList').innerHTML = `<div class="muted small">${esc(e.message)}</div>`;
  }
}
function jumpToEvent(ev) {
  hideAllPopovers(null);
  let best = 0, bd = Infinity;
  state.frames.forEach((f, i) => { const d = Math.abs(f.time_myr - ev.time_myr); if (d < bd) { bd = d; best = i; } });
  if (layerDef(state.layer).live) state.layer = 'plates';
  setMode('planet');
  stopPlay();
  state.marker = { lat: ev.lat, lon: ev.lon };
  planet.setMarker(state.marker);
  planet.focus(ev.lat, ev.lon);
  setFrame(best);
  toast(`${ev.time_myr.toFixed(0)} Myr: ${ev.summary || ev.kind}`, 'info', 3500);
}

// ------------------------------------------------------------------ new planet
let presets = null;
let chosenPreset = 'earthlike';
async function openNewModal() {
  hideAllPopovers(null);
  $('newModal').classList.remove('hidden');
  if (!presets) {
    try {
      presets = (await api.presets()).presets || [];
    } catch (e) {
      $('newNote').textContent = e.message;
      return;
    }
  }
  const grid = $('presetGrid');
  grid.innerHTML = '';
  for (const p of presets) {
    const b = document.createElement('button');
    b.className = 'preset' + (p.id === chosenPreset ? ' on' : '');
    b.innerHTML = `<div class="sw" style="background:${PRESET_SWATCH[p.id] || PRESET_SWATCH.earthlike}"></div><b>${esc(p.name)}</b><span>${esc(p.description)}</span>`;
    b.addEventListener('click', () => {
      chosenPreset = p.id;
      for (const x of grid.children) x.classList.toggle('on', x === b);
      applyPresetDefaults(p);
    });
    grid.appendChild(b);
  }
  const cur = presets.find((p) => p.id === chosenPreset);
  if (cur) applyPresetDefaults(cur);
}
function applyPresetDefaults(p) {
  const d = p.defaults || {};
  if (d.duration_myr) $('fMyr').value = d.duration_myr;
  if (d.face_res) $('fRes').value = String(d.face_res);
  $('fFantasy').checked = !!d.fantasy_enabled;
}
async function launchRun() {
  const btn = $('btnLaunch');
  btn.disabled = true;
  $('newNote').textContent = 'Launching…';
  try {
    const body = {
      preset: chosenPreset,
      seed: Math.floor(+$('fSeed').value || 0),
      duration_myr: +$('fMyr').value || 500,
      face_res: +$('fRes').value || 32,
      fantasy_enabled: $('fFantasy').checked,
    };
    const { id } = await api.createRun(body);
    $('newModal').classList.add('hidden');
    $('newNote').textContent = '';
    const { runs } = await api.runs();
    state.runs = runs;
    renderRunSelect();
    $('gameLoading').classList.add('hidden');
    await selectRun(id);
    toast('Simulation launched. The world appears as soon as the first frames arrive.', 'info');
  } catch (e) {
    $('newNote').textContent = e.message;
  } finally {
    btn.disabled = false;
  }
}

boot();
