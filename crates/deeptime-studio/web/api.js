/* Deep Time V2 Studio: thin client for the HTTP/SSE contract in ../API.md. */
(function () {
  'use strict';
  const DT = (window.DT = window.DT || {});

  // Relative to the page by default; `?api=http://127.0.0.1:8642` points a file:// or dev copy at a server.
  const params = new URLSearchParams(location.search);
  let base = params.get('api') || '';
  if (!base && location.protocol === 'file:') base = 'http://127.0.0.1:8642';
  base = base.replace(/\/+$/, '');

  class ApiError extends Error {
    constructor(status, message) {
      super(message);
      this.status = status;
    }
  }

  async function request(method, path, body) {
    let res;
    try {
      res = await fetch(base + path, {
        method,
        headers: body !== undefined ? { 'Content-Type': 'application/json' } : undefined,
        body: body !== undefined ? JSON.stringify(body) : undefined,
      });
    } catch (e) {
      throw new ApiError(0, 'Studio server unreachable');
    }
    const text = await res.text();
    let data = null;
    if (text) {
      try {
        data = JSON.parse(text);
      } catch (e) {
        if (res.ok) throw new ApiError(res.status, 'Malformed JSON from ' + path);
      }
    }
    if (!res.ok) throw new ApiError(res.status, (data && data.error) || `${res.status} ${res.statusText || ''}`.trim());
    return data;
  }

  const enc = encodeURIComponent;
  const r = (id) => '/api/runs/' + enc(id);

  DT.api = {
    base,
    ApiError,
    presets: () => request('GET', '/api/presets'),
    runs: () => request('GET', '/api/runs'),
    run: (id) => request('GET', r(id)),
    createRun: (body) => request('POST', '/api/runs', body),
    control: (id, action) => request('POST', `${r(id)}/${action}`, {}),
    deleteRun: (id) => request('DELETE', r(id)),
    inspect: (id, lat, lon, frame) =>
      request('GET', `${r(id)}/inspect?lat=${lat.toFixed(4)}&lon=${lon.toFixed(4)}&frame=${enc(frame)}`),
    section: (id, a, b, samples = 200) =>
      request(
        'GET',
        `${r(id)}/section?lat0=${a.lat.toFixed(4)}&lon0=${a.lon.toFixed(4)}&lat1=${b.lat.toFixed(4)}&lon1=${b.lon.toFixed(4)}&samples=${samples}`
      ),
    sites: (id) => request('GET', `${r(id)}/sites`),
    events: (id) => request('GET', `${r(id)}/events`),
    dynStep: (id, days) => request('POST', `${r(id)}/dynamics/step`, { days }),
    dynImpulse: (id, body) => request('POST', `${r(id)}/dynamics/impulse`, body),
    dynReset: (id) => request('POST', `${r(id)}/dynamics/reset`, {}),

    /** Geological frame layers and live dynamics layers share one call site. `v` busts caches for live layers. */
    layerUrl(id, frame, layer, w, v) {
      const h = Math.round(w / 2);
      if (DT.api.isDynamicLayer(layer)) return `${base}${r(id)}/dynamics/layer/${enc(layer)}.png?w=${w}&h=${h}&v=${v || 0}`;
      return `${base}${r(id)}/frames/${enc(frame)}/layer/${enc(layer)}.png?w=${w}&h=${h}`;
    },
    isDynamicLayer: (layer) => /^(live_|fallout$)/.test(layer),

    async heightmap(id, frame, w = 256, h = 128) {
      let res;
      try {
        res = await fetch(`${base}${r(id)}/frames/${enc(frame)}/heightmap.bin?w=${w}&h=${h}`);
      } catch (e) {
        throw new ApiError(0, 'Studio server unreachable');
      }
      if (!res.ok) throw new ApiError(res.status, 'heightmap ' + res.status);
      const buf = await res.arrayBuffer();
      if (buf.byteLength !== w * h * 4) throw new ApiError(500, `heightmap size ${buf.byteLength} != ${w * h * 4}`);
      const out = new Float32Array(w * h);
      const dv = new DataView(buf);
      for (let i = 0; i < out.length; i++) out[i] = dv.getFloat32(i * 4, true);
      return { data: out, w, h };
    },

    /** EventSource wrapper. handlers: {frame, done, dynamics, open, error}. Returns {close}. */
    stream(id, handlers) {
      const es = new EventSource(`${base}${r(id)}/stream`);
      const wrap = (fn) => (ev) => {
        let data = null;
        try {
          data = JSON.parse(ev.data);
        } catch (e) {
          return;
        }
        fn(data);
      };
      ['frame', 'done', 'dynamics'].forEach((k) => handlers[k] && es.addEventListener(k, wrap(handlers[k])));
      if (handlers.open) es.addEventListener('open', handlers.open);
      if (handlers.error) es.addEventListener('error', handlers.error);
      return { close: () => es.close(), es };
    },
  };
})();
