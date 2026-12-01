// SPDX-License-Identifier: MPL-2.0
// Scientific colormaps as 256-entry RGB lookup tables, plus the rules that pick one per layer.
//
// Sequential maps are the matplotlib perceptually uniform anchors (viridis, plasma, magma,
// cividis). Diverging maps are symmetric about zero so the sign of an anomaly or an A/B delta is
// never ambiguous. Topography uses a hypsometric map with an explicit break at sea level.
// Categorical codes are drawn from a fixed qualitative palette and are never interpolated.
// Packed 24-bit sRGB planes (unit "rgb8", climate.satellite_rgb) are unpacked and shown as-is.

const hex = (h) => [parseInt(h.slice(1, 3), 16), parseInt(h.slice(3, 5), 16), parseInt(h.slice(5, 7), 16)];

function lutFromStops(stops) {
  const rgb = stops.map(hex);
  const lut = new Uint8ClampedArray(256 * 3);
  for (let k = 0; k < 256; k++) {
    const t = (k / 255) * (rgb.length - 1);
    const i = Math.min(rgb.length - 2, Math.floor(t));
    const f = t - i;
    for (let c = 0; c < 3; c++) lut[k * 3 + c] = rgb[i][c] + (rgb[i + 1][c] - rgb[i][c]) * f;
  }
  return lut;
}

const STOPS = {
  viridis: ["#440154", "#482475", "#414487", "#355f8d", "#2a788e", "#21918c", "#22a884", "#44bf70", "#7ad151", "#bddf26", "#fde725"],
  plasma: ["#0d0887", "#41049d", "#6a00a8", "#8f0da4", "#b12a90", "#cc4778", "#e16462", "#f2844b", "#fca636", "#fcce25", "#f0f921"],
  magma: ["#000004", "#140e36", "#3b0f70", "#641a80", "#8c2981", "#b73779", "#de4968", "#f7705c", "#fe9f6d", "#fecf92", "#fcfdbf"],
  cividis: ["#00224e", "#123570", "#3b496c", "#575d6d", "#707173", "#8a8779", "#a69d75", "#c4b56c", "#e4cf5b", "#fee838"],
  balance: ["#053061", "#2166ac", "#4393c3", "#92c5de", "#d1e5f0", "#f7f7f7", "#fddbc7", "#f4a582", "#d6604d", "#b2182b", "#67001f"],
  seismic: ["#00004c", "#0000b3", "#1a1aff", "#7f7fff", "#e5e5ff", "#ffe5e5", "#ff7f7f", "#ff1a1a", "#b30000", "#4c0000"],
  phase: ["#a3466c", "#c0603a", "#b88a1c", "#7fa53a", "#3aa57a", "#2a8db4", "#5a6bd0", "#8f55c0", "#a3466c"],
  ice: ["#04051a", "#1d2a5a", "#2d5e8e", "#4f94b6", "#8cc4d6", "#d2ecf2", "#ffffff"],
};

export const LUTS = Object.fromEntries(Object.entries(STOPS).map(([k, v]) => [k, lutFromStops(v)]));

// Hypsometric tint: [elevation_m, colour]. Linear between anchors, hard break at 0 m.
// Ocean: trench, abyssal plain, basin, mid-ocean ridge, slope, shelf, coastal shallows.
// Land: coastal lowland, plains, foothills, dry uplands, montane ochre, alpine slate, high
// peaks, glacier and summit snow.
const HYPSO = [
  [-11000, "#040d26"], [-6000, "#092b5e"], [-4500, "#134b8a"], [-2600, "#2472ad"],
  [-1200, "#4398c9"], [-200, "#79c2dc"], [-0.0001, "#bce4ee"],
  [0, "#2d6a40"], [150, "#528e46"], [500, "#8fb054"], [1000, "#c8b468"],
  [1800, "#b8844c"], [2800, "#8d7466"], [4200, "#d6d2ce"], [6000, "#f8fafc"],
].map(([e, c]) => [e, hex(c)]);

// Shaded relief base tint: cool slate sea floor, warm stone land. Hillshade supplies the form.
const STONE = [
  [-11000, "#3c434c"], [-4000, "#59626c"], [-0.0001, "#8a939b"],
  [0, "#a39a8a"], [1000, "#bdb2a0"], [3000, "#d6ccbb"], [6000, "#f4f1ea"],
].map(([e, c]) => [e, hex(c)]);

function rampInto(stops, v, out, o) {
  let c = stops[stops.length - 1][1];
  if (v <= stops[0][0]) c = stops[0][1];
  else {
    for (let k = 1; k < stops.length; k++) {
      if (v <= stops[k][0]) {
        const e0 = stops[k - 1][0];
        const c0 = stops[k - 1][1];
        const c1 = stops[k][1];
        const f = (v - e0) / (stops[k][0] - e0);
        out[o] = c0[0] + (c1[0] - c0[0]) * f;
        out[o + 1] = c0[1] + (c1[1] - c0[1]) * f;
        out[o + 2] = c0[2] + (c1[2] - c0[2]) * f;
        return;
      }
    }
  }
  out[o] = c[0];
  out[o + 1] = c[1];
  out[o + 2] = c[2];
}

/** Hypsometric RGB of an absolute elevation in metres. */
export function hypsometric(elev) {
  const out = [0, 0, 0];
  rampInto(HYPSO, elev, out, 0);
  return out;
}

/** Warm-stone shaded relief base RGB of an absolute elevation in metres. */
export function stone(elev) {
  const out = [0, 0, 0];
  rampInto(STONE, elev, out, 0);
  return out;
}

/** Unpacks a packed 24-bit sRGB value (r << 16) | (g << 8) | b to [r, g, b]. */
export function unpackRgb8(v) {
  return [(v >>> 16) & 255, (v >>> 8) & 255, v & 255];
}

/** Qualitative palette (Tableau 20 order, colour-blind tolerant ordering first). */
export const CATEGORICAL = [
  "#4e79a7", "#f28e2b", "#e15759", "#76b7b2", "#59a14f", "#edc948", "#b07aa1", "#ff9da7",
  "#9c755f", "#bab0ac", "#a0cbe8", "#ffbe7d", "#ff9d9a", "#86bcb6", "#8cd17d", "#f1ce63",
  "#d4a6c8", "#fabfd2", "#d7b5a6", "#79706e",
].map(hex);

/** Stable categorical RGB for an integer code (codes beyond 20 are hashed, never interpolated). */
export function categorical(code) {
  const c = Math.round(code);
  if (c >= 0 && c < CATEGORICAL.length) return CATEGORICAL[c];
  let h = Math.imul(c, 2654435761) >>> 0;
  h = (h ^ (h >>> 15)) >>> 0;
  return CATEGORICAL[h % CATEGORICAL.length];
}

export const NO_DATA = [38, 42, 50];
export const MASK_SAME = [44, 52, 64];
export const MASK_DIFF = [255, 138, 30];

/** True for packed 24-bit sRGB planes (unit "rgb8", e.g. climate.satellite_rgb). */
export function isRgb8({ unit = "", si_unit = "", field = "" } = {}) {
  return unit === "rgb8" || si_unit === "rgb8" || field === "climate.satellite_rgb";
}

/**
 * Picks a rendering style for a scalar source.
 * kind: "continuous" | "categorical" | "angle" | "mask" | "rgb" | "relief"; returns
 * { name, kind, symmetric, hypso, stone, lut }. "rgb" cells are packed sRGB shown as-is;
 * "relief" is a continuous elevation drawn as warm-stone shaded relief.
 */
export function styleFor({ key = "", unit = "", kind = "continuous", isDiff = false }) {
  if (kind === "mask") return { name: "mismatch mask", kind };
  if (kind === "categorical") return { name: "categorical", kind };
  if (kind === "rgb" || (!isDiff && unit === "rgb8")) return { name: "true color (rgb8)", kind: "rgb" };
  if (kind === "relief") return { name: "shaded relief", kind: "continuous", stone: true };
  if (kind === "angle" || unit === "rad" && /angle|azimuth|bearing|wrap/.test(key)) {
    return { name: "phase (cyclic)", kind: "angle", lut: LUTS.phase, symmetric: true };
  }
  if (isDiff) return { name: "balance (diverging)", kind, lut: LUTS.balance, symmetric: true };
  const k = key.toLowerCase();
  if (/elevation|bathymetry|topograph|relief_m|sea_level|surface\.elevation/.test(k) && unit === "m") {
    return { name: "hypsometric", kind, hypso: true };
  }
  if (/anomal|residual|uplift_rate|dynamic_topo|gravity_anom|free_air|bouguer|velocity_div|strain/.test(k)) {
    return { name: "seismic (diverging)", kind, lut: LUTS.seismic, symmetric: true };
  }
  if (/temp|heat|geotherm|magma|melt|volcan/.test(k)) return { name: "magma", kind, lut: LUTS.magma };
  if (/precip|runoff|discharge|river|lake|water|moist|humid/.test(k)) {
    return { name: "viridis", kind, lut: LUTS.viridis };
  }
  if (/ice|snow|glaci|sea_ice/.test(k)) return { name: "ice", kind, lut: LUTS.ice };
  if (/thick|depth|age|crust|lith|moho/.test(k)) return { name: "plasma", kind, lut: LUTS.plasma };
  if (/density|ore|grade|mineral/.test(k)) return { name: "cividis", kind, lut: LUTS.cividis };
  return { name: "viridis", kind, lut: LUTS.viridis };
}

/** RGB of value v under style s with display range [lo, hi]. Returns NO_DATA for null/NaN. */
export function colorOf(s, v, lo, hi) {
  if (v === null || v === undefined || Number.isNaN(v)) return NO_DATA;
  if (s.kind === "mask") return v ? MASK_DIFF : MASK_SAME;
  if (s.kind === "categorical") return categorical(v);
  const out = [0, 0, 0];
  colorInto(s, v, lo, hi, out, 0);
  return out;
}

/**
 * Allocation-free colorOf for the render loop: writes the RGB of v into out[o..o + 2].
 * Handles every kind; categorical and mask codes are rounded, never blended.
 */
export function colorInto(s, v, lo, hi, out, o) {
  let c = null;
  if (v === null || v === undefined || Number.isNaN(v)) c = NO_DATA;
  else if (s.kind === "mask") c = v ? MASK_DIFF : MASK_SAME;
  else if (s.kind === "categorical") c = categorical(v);
  if (c) {
    out[o] = c[0];
    out[o + 1] = c[1];
    out[o + 2] = c[2];
    return;
  }
  if (s.kind === "rgb") {
    out[o] = (v >>> 16) & 255;
    out[o + 1] = (v >>> 8) & 255;
    out[o + 2] = v & 255;
    return;
  }
  if (s.hypso) {
    rampInto(HYPSO, v, out, o);
    return;
  }
  if (s.stone) {
    rampInto(STONE, v, out, o);
    return;
  }
  let t;
  if (s.symmetric) {
    const m = Math.max(Math.abs(lo), Math.abs(hi)) || 1;
    t = 0.5 + 0.5 * (v / m);
  } else {
    t = hi > lo ? (v - lo) / (hi - lo) : 0.5;
  }
  const k = Math.max(0, Math.min(255, Math.round(t * 255))) * 3;
  out[o] = s.lut[k];
  out[o + 1] = s.lut[k + 1];
  out[o + 2] = s.lut[k + 2];
}

// Colour bar of a true-colour plane: a representative satellite palette from deep ocean through
// shelf, rainforest, grassland and desert to tundra and ice. It is a key, not a value scale.
const TRUE_COLOR_KEY = ["#0a1f3f", "#1f4f7a", "#3f86a8", "#24502c", "#5c7a3a", "#a89a66", "#d8c38f", "#8c8478", "#f2f4f6"].map(hex);

/** Draws a horizontal colour bar for style s over [lo, hi] into a canvas. */
export function drawColorbar(canvas, s, lo, hi) {
  const ctx = canvas.getContext("2d");
  const w = canvas.width;
  const h = canvas.height;
  ctx.clearRect(0, 0, w, h);
  if (s.kind === "categorical" || s.kind === "mask") {
    const n = s.kind === "mask" ? 2 : CATEGORICAL.length;
    for (let k = 0; k < n; k++) {
      const c = s.kind === "mask" ? (k ? MASK_DIFF : MASK_SAME) : CATEGORICAL[k];
      ctx.fillStyle = `rgb(${c[0]},${c[1]},${c[2]})`;
      ctx.fillRect((k * w) / n, 0, Math.ceil(w / n), h);
    }
    return;
  }
  if (s.kind === "rgb") {
    const n = TRUE_COLOR_KEY.length;
    for (let k = 0; k < n; k++) {
      const c = TRUE_COLOR_KEY[k];
      ctx.fillStyle = `rgb(${c[0]},${c[1]},${c[2]})`;
      ctx.fillRect((k * w) / n, 0, Math.ceil(w / n), h);
    }
    return;
  }
  const img = ctx.createImageData(w, 1);
  let a = lo;
  let b = hi;
  if (s.symmetric) {
    const m = Math.max(Math.abs(lo), Math.abs(hi)) || 1;
    a = -m;
    b = m;
  }
  for (let x = 0; x < w; x++) {
    const v = a + ((b - a) * x) / Math.max(1, w - 1);
    colorInto(s, v, lo, hi, img.data, x * 4);
    img.data[x * 4 + 3] = 255;
  }
  for (let y = 0; y < h; y++) ctx.putImageData(img, 0, y);
}

/** Display range of a style: symmetric styles span [-m, m]. */
export function displayRange(s, lo, hi) {
  if (s.symmetric) {
    const m = Math.max(Math.abs(lo), Math.abs(hi)) || 1;
    return [-m, m];
  }
  return [lo, hi];
}

/** Compact engineering formatting with SI unit. */
export function fmt(v, unit = "") {
  if (v === null || v === undefined || Number.isNaN(v)) return "no data";
  const a = Math.abs(v);
  let s;
  if (a !== 0 && (a >= 1e6 || a < 1e-3)) s = v.toExponential(3);
  else if (a >= 1000) s = v.toFixed(0);
  else if (a >= 10) s = v.toFixed(1);
  else s = v.toFixed(3);
  return unit && unit !== "1" ? `${s} ${unit}` : s;
}
