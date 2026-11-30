// Thin fetch wrappers around the Deep Time Studio HTTP API (see ../API.md).

async function req(method, path, body) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  const text = await res.text();
  let data = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = null;
  }
  if (!res.ok) {
    const msg = (data && data.error) || `${res.status} ${res.statusText}`;
    throw new Error(`${method} ${path}: ${msg}`);
  }
  return data;
}

const q = (o) =>
  Object.entries(o)
    .filter(([, v]) => v !== undefined && v !== null)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
    .join('&');

export const api = {
  presets: () => req('GET', '/api/presets'),
  runs: () => req('GET', '/api/runs'),
  run: (id) => req('GET', `/api/runs/${id}`),
  createRun: (body) => req('POST', '/api/runs', body),
  landmarks: (id) => req('GET', `/api/runs/${id}/landmarks`),
  terrain: (id, p) => req('GET', `/api/runs/${id}/terrain?${q(p)}`),
  vectors: (id, frame, count = 180) => req('GET', `/api/runs/${id}/frames/${frame}/vectors?count=${count}`),
  inspect: (id, lat, lon, frame = 'latest') => req('GET', `/api/runs/${id}/inspect?${q({ lat, lon, frame })}`),
  events: (id) => req('GET', `/api/runs/${id}/events`),
  sites: (id) => req('GET', `/api/runs/${id}/sites`),
  dynStep: (id, days) => req('POST', `/api/runs/${id}/dynamics/step`, { days }),
  dynImpulse: (id, body) => req('POST', `/api/runs/${id}/dynamics/impulse`, body),
  dynReset: (id) => req('POST', `/api/runs/${id}/dynamics/reset`, {}),
  layerUrl: (id, frame, layer, w = 1024) => `/api/runs/${id}/frames/${frame}/layer/${layer}.png?w=${w}&h=${w / 2}`,
  dynLayerUrl: (id, layer, w = 1024, bust = 0) => `/api/runs/${id}/dynamics/layer/${layer}.png?w=${w}&h=${w / 2}&t=${bust}`,
  async heightmap(id, frame, w = 256, h = 128) {
    const res = await fetch(`/api/runs/${id}/frames/${frame}/heightmap.bin?w=${w}&h=${h}`);
    if (!res.ok) throw new Error(`heightmap: ${res.status}`);
    return new Float32Array(await res.arrayBuffer());
  },
};

export function b64ToBytes(b64) {
  const bin = atob(b64 || '');
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function b64ToF32(b64) {
  const bytes = b64ToBytes(b64);
  return new Float32Array(bytes.buffer, 0, bytes.length >> 2);
}

export function loadImage(url) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = 'async';
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('image failed: ' + url));
    img.src = url;
  });
}
