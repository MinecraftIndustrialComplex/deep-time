// SPDX-License-Identifier: MPL-2.0
// Curated categorical palettes and labels, merged from the v1 viewer's ramps.json.
//
// v1 drew every categorical layer with a named, labelled palette (Beck et al. 2018 for
// Koppen-Geiger, the USGS "Geologic provinces of the world" colours for provinces, a lithology
// palette for rock classes) and read class names back in the legend and under the pointer. The
// v3 map otherwise hashes categorical codes into a 20-colour qualitative table with no names.
// paletteFor(field) restores the named palettes for the stored v2 categorical planes:
//
//   climate.koppen_class      Koppen-Geiger code (deeptime-core export KOPPEN_ALL order)
//   climate.land_cover_class  v1's 18 satellite land-cover classes (deeptime-climate
//                             LandCoverClass code order, names and legend colours)
//   structure.province_class  structural province code (deeptime-core province_code)
//   tectonics.boundary_class  plate boundary code (plates.js PLATE_CLASSES)
//   tectonics.plate_id        persistent plate label: one crisp colour per plate, "Plate #N"
//   surface.rock_id           catalog material id (labels from the snapshot's material list)
//   rock at depth             material ids plus reserved interior codes (DTVA wire codes)
//
// Lithology colours follow v1's convention: intrusives pink and red, volcanics grey and
// purple, clastics tan (diamictite plum), carbonates blue, evaporites white, coal black,
// metamorphics green and grey, impact rocks dusty rose and dark teal, regolith brown and red.

import { PLATE_CLASSES } from "./plates.js";

const hex = (h) => [parseInt(h.slice(1, 3), 16), parseInt(h.slice(3, 5), 16), parseInt(h.slice(5, 7), 16)];

/** Koppen-Geiger classes in v2 code order, Beck et al. 2018 colours (v1 ramps.json "koppen"). */
export const KOPPEN = [
  ["Af", "#0000ff"], ["Am", "#0078ff"], ["Aw", "#46aafa"], ["BWh", "#ff0000"], ["BWk", "#ff9696"],
  ["BSh", "#f5a500"], ["BSk", "#ffdc64"], ["Csa", "#ffff00"], ["Csb", "#c8c800"], ["Csc", "#969600"],
  ["Cwa", "#96ff96"], ["Cwb", "#64c864"], ["Cwc", "#329632"], ["Cfa", "#c8ff50"], ["Cfb", "#64ff50"],
  ["Cfc", "#32c800"], ["Dsa", "#ff00ff"], ["Dsb", "#c800c8"], ["Dsc", "#963296"], ["Dsd", "#966496"],
  ["Dwa", "#aaafff"], ["Dwb", "#5a78dc"], ["Dwc", "#4b50b4"], ["Dwd", "#320087"], ["Dfa", "#00ffff"],
  ["Dfb", "#37c8ff"], ["Dfc", "#007d7d"], ["Dfd", "#00465f"], ["ET", "#b2b2b2"], ["EF", "#666666"],
  ["Ocean", "#0b1d3a"],
];

/**
 * Land-cover classes in deeptime-climate LandCoverClass code order: [name, v1 legend colour,
 * group]. v1's satellite ramp named these 18 classes in three groups and its hover said "looks
 * like Boreal forest".
 */
export const LAND_COVER = [
  ["Tropical rainforest", "#24461b", "Land"], ["Temperate forest", "#3a5a2a", "Land"],
  ["Boreal forest", "#2a3f26", "Land"], ["Savanna and shrubland", "#7a7845", "Land"],
  ["Grassland and steppe", "#9c9460", "Land"], ["Hot desert", "#d4b483", "Land"],
  ["Cold desert", "#a89a7c", "Land"], ["Tundra", "#6f6a50", "Land"],
  ["Bare rock and high mountains", "#8a8070", "Land"], ["Volcanic rock", "#57514b", "Land"],
  ["Salt flat", "#e3ddd0", "Land"], ["Snow", "#dfe5ec", "Snow and ice"],
  ["Glacier ice", "#f4f7fb", "Snow and ice"], ["Sea ice", "#e2eaf2", "Snow and ice"],
  ["Shallow sea", "#3fa5b5", "Sea"], ["Continental shelf", "#25649a", "Sea"],
  ["Ocean", "#113a78", "Sea"], ["Deep ocean", "#071a42", "Sea"],
];

/** Land-cover class name of a stored code, or null. */
export function landCoverName(code) {
  if (!Number.isFinite(code)) return null;
  const row = LAND_COVER[Math.round(code)];
  return row ? row[0] : null;
}

/** sRGB of an HSL colour (h degrees, s and l in 0..1). */
function hslRgb(h, s, l) {
  const k = (n) => (n + h / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return [Math.round(255 * f(0)), Math.round(255 * f(8)), Math.round(255 * f(4))];
}

/**
 * Colour of a persistent plate label: hues step by the golden angle, so consecutive labels
 * (plates born together, usually neighbours) are far apart on the colour wheel, at one soft
 * saturation with two alternating lightness levels so the map reads as a calm political map.
 */
export function plateRgb(label) {
  const id = Math.round(label);
  const hue = (id * 137.50776405 + 28) % 360;
  return id % 2 ? hslRgb(hue, 0.46, 0.7) : hslRgb(hue, 0.55, 0.58);
}

/** Palette of tectonics.plate_id: one colour per plate label, named "Plate #N". */
export function platePalette() {
  return {
    name: "plate identity",
    rgb: (v) => (Number.isFinite(v) && v >= 0 ? plateRgb(v) : null),
    label: (v) => (Number.isFinite(v) && v >= 0 ? `Plate #${Math.round(v)}` : null),
    codes: [],
  };
}

/** Structural provinces by deeptime-core province_code (v1 "provinces" colours where shared). */
export const PROVINCES = {
  1: ["Shield", "#f7955b"],
  2: ["Platform", "#f59bcb"],
  3: ["Orogen", "#8fe8c8"],
  4: ["Basin", "#9cc8f0"],
  5: ["Extended crust", "#f6f09a"],
  6: ["Igneous province", "#9b5fa5"],
  7: ["Oceanic crust", "#a3b4c6"],
  8: ["Accretionary wedge", "#c9a27e"],
  9: ["Passive margin", "#d6e6a8"],
  10: ["Magmatic arc", "#e0603a"],
  11: ["Continental basement", "#c78a6a"],
};

/** Reserved interior codes (DTVA wire codes) below the described strata stack. */
export const INTERIOR = {
  0xfffb: ["Crystalline basement", "#6b5a6e"],
  0xfffa: ["Mantle", "#a8432b"],
  0xfff9: ["Outer core (liquid)", "#e8892a"],
  0xfff8: ["Inner core (solid)", "#f5d36b"],
};

/** Lithology colours per catalog material key (without the namespace). */
export const LITHOLOGY = {
  // intrusive igneous: pink and red
  granite: "#f4a3b4", granodiorite: "#e88aa0", diorite: "#c9707f", gabbro: "#8f3b4a",
  anorthosite: "#f2d0d8", peridotite: "#6b2a35",
  // volcanic: grey and purple
  basalt: "#4b4a5a", andesite: "#7d7690", rhyolite: "#b7a7c9", obsidian: "#2a2433",
  pumice: "#d8d2e0", scoria: "#6a3c4a",
  // clastic sedimentary: tan, diamictite plum
  sandstone: "#e3c48c", shale: "#8c7b63", mudstone: "#a08d70", conglomerate: "#c9a86b",
  black_shale: "#3d362d", red_bed: "#b5583a", diamictite: "#7d4a6e",
  // carbonates blue, evaporites white, coal black, iron formations red-brown
  limestone: "#8fb4d9", dolostone: "#6f9cc4", chalk: "#d6e6f5", chert: "#9a8f7e",
  travertine: "#e9dcb8", coal: "#121212", halite: "#ffffff", gypsum: "#f2f2ee",
  anhydrite: "#e6e6f0", banded_iron_formation: "#a0382e", ironstone: "#8a4b2c",
  phosphorite: "#5f6b4a",
  // metamorphic: green and grey
  amphibolite: "#3e5e48", blueschist: "#4a6a9a", eclogite: "#2f6b52", gneiss: "#8a9a8a",
  greenstone: "#5f8a5a", hornfels: "#4f5a52", marble: "#e8eef0", phyllite: "#7a8f7a",
  quartzite: "#d8d8c8", schist: "#9aa88a", serpentinite: "#3f7a58", skarn: "#9a7a3a",
  slate: "#4c5560",
  // special hosts and impact rocks
  carbonatite: "#ff9e3d", greisen: "#c0b0a0", impact_breccia: "#c48f8f", impact_melt: "#1f5a5a",
  kimberlite: "#3a4a3a", pegmatite: "#ffd0b0",
  // unconsolidated regolith: brown and red
  bauxite: "#c06a3a", clay: "#b59a78", gravel: "#a39a8a", laterite: "#a84a2a", loess: "#e0cc98",
  mud: "#7a6a55", sand: "#f0dca0", saprolite: "#b07a50", soil: "#6e5236", till: "#9a8f80",
};

/** Family fallback hues when a catalog adds a material the table does not name. */
const FAMILY_COLOURS = {
  intrusive_igneous: "#e07a8e", volcanic: "#6e6880", clastic_sedimentary: "#c9a87a",
  chemical_sedimentary: "#8fb4d9", metamorphic: "#6f8f72", special_host: "#ff9e3d",
  unconsolidated: "#b08a60", interior: "#6b5a6e",
};

/** Short material name: "deeptime:black_shale" becomes "black shale". */
export function materialName(key) {
  const k = String(key || "");
  const i = k.indexOf(":");
  return (i >= 0 ? k.slice(i + 1) : k).replace(/_/g, " ");
}

/** RGB of a catalog material { key, family } (lithology table, then family, then grey). */
export function materialRgb(m) {
  if (!m) return [120, 120, 130];
  const bare = String(m.key || "").replace(/^.*:/, "");
  const h = LITHOLOGY[bare] || FAMILY_COLOURS[m.family] || "#78787f";
  return hex(h);
}

function fromTable(name, table) {
  const rgb = new Map();
  const labels = new Map();
  for (const [code, [label, colour]] of table) {
    rgb.set(code, hex(colour));
    labels.set(code, label);
  }
  return {
    name,
    rgb: (v) => rgb.get(Math.round(v)) || null,
    label: (v) => labels.get(Math.round(v)) ?? null,
    codes: [...labels.keys()],
  };
}

/** Palette of the rock-at-depth plane: catalog materials plus reserved interior codes. */
export function rockPalette(materials) {
  const entries = [];
  for (const m of materials || []) entries.push([m.id, [materialName(m.key), null, m]]);
  const rgb = new Map();
  const labels = new Map();
  for (const [code, [label, , m]] of entries) {
    rgb.set(code, materialRgb(m));
    labels.set(code, label);
  }
  for (const [code, [label, colour]] of Object.entries(INTERIOR)) {
    rgb.set(Number(code), hex(colour));
    labels.set(Number(code), label);
  }
  return {
    name: "lithology (v1 rock palette)",
    rgb: (v) => rgb.get(Math.round(v)) || null,
    label: (v) => labels.get(Math.round(v)) ?? null,
    codes: [...labels.keys()],
  };
}

/**
 * Named palette of a stored categorical field, or null when the field has none (the map then
 * keeps its hashed qualitative colours). materials: the snapshot summary's material list.
 */
export function paletteFor(field, materials) {
  switch (field) {
    case "climate.koppen_class":
      return fromTable("Koppen-Geiger (Beck et al. 2018)", KOPPEN.map((x, i) => [i, x]));
    case "structure.province_class":
      return fromTable("structural provinces (after USGS)", Object.entries(PROVINCES).map(([k, v]) => [Number(k), v]));
    case "tectonics.boundary_class":
      return fromTable("plate boundaries", [
        [0, ["Plate interior", "#20262f"]],
        ...PLATE_CLASSES.map((c) => [c.code, [c.label, `#${c.rgb.map((x) => x.toString(16).padStart(2, "0")).join("")}`]]),
      ]);
    case "surface.rock_id":
      return { ...rockPalette(materials), name: "lithology (v1 rock palette)" };
    case "tectonics.plate_id":
      return platePalette();
    case "climate.land_cover_class":
      return fromTable("land cover (v1 satellite classes)", LAND_COVER.map(([label, colour], i) => [i, [label, colour]]));
    default:
      return null;
  }
}

/**
 * Legend rows of a categorical plane: [{ code, label, rgb, cells, share }] for every code
 * present, most common first. values: Float64Array (NaN = no data).
 */
export function categoryRows(values, palette) {
  const counts = new Map();
  let total = 0;
  for (const v of values) {
    if (!Number.isFinite(v)) continue;
    const c = Math.round(v);
    counts.set(c, (counts.get(c) || 0) + 1);
    total++;
  }
  const rows = [...counts.entries()].map(([code, cells]) => ({
    code,
    cells,
    share: total ? cells / total : 0,
    label: (palette && palette.label(code)) ?? `code ${code}`,
    rgb: palette ? palette.rgb(code) : null,
  }));
  rows.sort((a, b) => b.cells - a.cells || a.code - b.code);
  return rows;
}
