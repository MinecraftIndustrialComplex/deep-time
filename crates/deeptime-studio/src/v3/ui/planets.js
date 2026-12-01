// SPDX-License-Identifier: MPL-2.0
// Per-world globe looks: atmospheric limb tint and halo, keyed by the run's planet preset.
//
// The look is cosmetic only (it never touches plane values). A run's world is taken from the
// job that produced it when this server launched it, else from a preset token in its run id
// (the + New Run default ids start with earth, mars, venus, europa or aether), else from fields
// only one preset stores (the aether flux channel, Europa's ice shell), else Earth.

/**
 * limb: sRGB mixed into the planet disc towards the rim; limbStrength: peak mix at the rim;
 * halo: radial stops [offset 0..1, r, g, b, alpha] of the glow outside the limb; haloWidth:
 * outer halo radius as a fraction of the globe radius.
 */
export const PLANET_LOOKS = {
  earth: {
    label: "Earth", limb: [118, 182, 255], limbStrength: 0.6, haloWidth: 1.09,
    halo: [[0, 150, 205, 255, 0.55], [0.18, 105, 170, 255, 0.3], [0.5, 70, 125, 235, 0.1], [1, 40, 80, 200, 0]],
  },
  mars: {
    label: "Mars", limb: [232, 132, 82], limbStrength: 0.42, haloWidth: 1.05,
    halo: [[0, 246, 160, 112, 0.5], [0.22, 214, 112, 64, 0.24], [0.6, 160, 70, 40, 0.06], [1, 120, 50, 30, 0]],
  },
  venus: {
    label: "Venus", limb: [246, 204, 120], limbStrength: 0.75, haloWidth: 1.13,
    halo: [[0, 255, 226, 150, 0.68], [0.2, 244, 190, 96, 0.38], [0.55, 214, 148, 60, 0.12], [1, 170, 110, 40, 0]],
  },
  europa: {
    label: "Europa", limb: [160, 234, 255], limbStrength: 0.32, haloWidth: 1.04,
    halo: [[0, 200, 246, 255, 0.45], [0.25, 140, 220, 255, 0.18], [0.65, 90, 180, 240, 0.05], [1, 60, 140, 220, 0]],
  },
  aether: {
    label: "Aether", limb: [150, 116, 255], limbStrength: 0.65, haloWidth: 1.11,
    halo: [[0, 196, 160, 255, 0.6], [0.2, 140, 100, 255, 0.34], [0.55, 96, 64, 220, 0.12], [1, 60, 36, 180, 0]],
  },
};

/** Planet look key of a run preset name (earthlike, marslike, venuslike, europa_ice, aether_fantasy). */
const PRESET_PLANET = {
  earthlike: "earth", marslike: "mars", venuslike: "venus", europa_ice: "europa", aether_fantasy: "aether",
};

/** Fields stored only by one preset. */
const SIGNATURE_FIELDS = [["fantasy.aether_flux", "aether"], ["interior.ice_shell_m", "europa"]];

/**
 * Look key of a run: { preset } (the launching job's preset), { runId }, { fields } (an epoch
 * summary's field list) are tried in that order; Earth when nothing identifies the world.
 */
export function resolvePlanet({ preset = null, runId = "", fields = [] } = {}) {
  if (preset && PRESET_PLANET[preset]) return PRESET_PLANET[preset];
  const tokens = String(runId || "").toLowerCase().split(/[^a-z]+/);
  for (const t of tokens) {
    if (t in PLANET_LOOKS) return t;
    if (PRESET_PLANET[t]) return PRESET_PLANET[t];
  }
  for (const [name, key] of SIGNATURE_FIELDS) {
    if (fields.some((f) => f.name === name && f.present)) return key;
  }
  return "earth";
}

/** Look of a key (Earth for unknown keys). */
export function planetLook(key) {
  return PLANET_LOOKS[key] || PLANET_LOOKS.earth;
}
