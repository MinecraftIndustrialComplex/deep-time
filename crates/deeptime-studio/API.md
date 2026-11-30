# Deep Time V2 Studio Web API Contract

Base URL: `http://127.0.0.1:8642` (configurable via `deeptime-cli watch --bind <ip> --port <port>`).
Static frontend directory: `crates/deeptime-studio/web/` (`GET /` serves `index.html`; `GET /*`
serves files relative to `crates/deeptime-studio/web/` with `Cache-Control: no-cache`).

All JSON endpoints return `Content-Type: application/json; charset=utf-8` and standard HTTP status
codes (`200`, `201`, `400`, `404`, `500` with `{"error": "..."}`).

---

## 1. Presets & Runs

### `GET /api/presets`
Returns available built-in planetary presets:
```json
{
  "presets": [
    {
      "id": "earthlike",
      "name": "Earth-like (Mobile Lid)",
      "description": "Active plate tectonics, bimodal oceans & continents, seasonal climate, USGS mineral systems.",
      "defaults": {
        "face_res": 32,
        "duration_myr": 500.0,
        "dt_myr": 2.0,
        "radius_km": 6371.0,
        "gravity_m_s2": 9.81,
        "obliquity_deg": 23.44,
        "solar_constant_w_m2": 1361.0,
        "water_inventory_m": 2680.0,
        "yield_stress_mpa": 45.0,
        "initial_felsic_fraction": 0.28,
        "impact_flux_scale": 1.0,
        "fantasy_enabled": false
      }
    }
  ]
}
```
Includes `earthlike`, `marslike`, `venuslike`, `europalike`, and `aether_fantasy`.

### `GET /api/runs`
Returns `{ "runs": [ RunSummary, ... ] }` sorted newest first.
Each `RunSummary`:
```json
{
  "id": "run-1",
  "preset": "earthlike",
  "seed": 42,
  "status": "running",
  "face_res": 32,
  "cell_count": 6144,
  "simulated_myr": 240.0,
  "duration_myr": 500.0,
  "progress": 0.48,
  "frame_count": 13,
  "regime": "mobile_lid",
  "land_fraction": 0.36,
  "mean_temp_k": 285.2,
  "min_elev_m": -8400.0,
  "max_elev_m": 7210.0,
  "wall_time_s": 2.41,
  "validation_score": { "passed": 11, "total": 12 }
}
```
(`status` is one of `"queued"`, `"running"`, `"paused"`, `"completed"`, `"cancelled"`, `"failed"`;
`validation_score` is `null` until `"completed"`.)

### `POST /api/runs`
Creates and starts a new planetary simulation run on a background worker thread.
Request body (all fields optional except `preset`):
```json
{
  "preset": "earthlike",
  "seed": 42,
  "face_res": 32,
  "duration_myr": 500.0,
  "dt_myr": 2.0,
  "radius_km": 6371.0,
  "gravity_m_s2": 9.81,
  "obliquity_deg": 23.44,
  "solar_constant_w_m2": 1361.0,
  "water_inventory_m": 2680.0,
  "yield_stress_mpa": 45.0,
  "initial_felsic_fraction": 0.28,
  "impact_flux_scale": 1.0,
  "fantasy_enabled": false,
  "fantasy_density_offset": -420.0
}
```
Response `201 Created`: `{ "id": "run-2", "status": "running" }`.

### `GET /api/runs/:id`
Returns full details for one run:
```json
{
  "summary": { /* RunSummary */ },
  "manifest": { /* PlanetManifest or null while running */ },
  "validation": { /* EarthValidationReport or null while running */ },
  "frames": [
    {
      "frame_idx": 0,
      "time_myr": 0.0,
      "regime": "mobile_lid",
      "land_fraction": 0.28,
      "mean_temp_k": 286.1,
      "min_elev_m": -5200.0,
      "max_elev_m": 4100.0
    }
  ],
  "layers": [
    {
      "id": "relief",
      "name": "Shaded Relief",
      "group": "geology",
      "unit": "m",
      "min": -8000,
      "max": 8000,
      "stops": [{ "value": -8000, "hex": "#08163a" }]
    }
  ],
  "dynamics": {
    "available": true,
    "day_of_year": 0.0,
    "total_days": 0.0,
    "epoch": 0,
    "solar_flux_mult": 1.0,
    "aerosol_tau": 0.0,
    "global_mean_temp_k": 284.4,
    "north_sea_ice_pct": 4.2,
    "south_sea_ice_pct": 5.1,
    "active_tracers": ["fallout_cs137"]
  }
}
```

### Run Control
- `POST /api/runs/:id/pause` -> pauses a running sim (`{ "status": "paused" }`).
- `POST /api/runs/:id/resume` -> resumes a paused sim (`{ "status": "running" }`).
- `POST /api/runs/:id/cancel` -> cancels a running sim (`{ "status": "cancelled" }`).
- `DELETE /api/runs/:id` -> removes a completed/cancelled run from memory (`{ "deleted": true }`).

---

## 2. Live SSE Stream

### `GET /api/runs/:id/stream`
`Content-Type: text/event-stream`. Emits JSON payloads as events:
- `event: frame` -> `{ "frame_idx": 5, "time_myr": 100.0, "progress": 0.2, "regime": "mobile_lid", "land_fraction": 0.34, "mean_temp_k": 285.0, "min_elev_m": -7100.0, "max_elev_m": 6200.0, "wall_time_s": 1.2 }`
- `event: done` -> `{ "status": "completed", "frame_count": 26, "wall_time_s": 5.4, "validation_score": { "passed": 11, "total": 12 } }`
- `event: dynamics` -> `{ "day_of_year": 90.0, "total_days": 90.0, "epoch": 92, "solar_flux_mult": 1.0, "aerosol_tau": 1.8, "global_mean_temp_k": 225.4, "north_sea_ice_pct": 18.2, "south_sea_ice_pct": 21.0, "active_tracers": ["fallout_cs137"] }`

---

## 3. Map & Layer Image Endpoints

### `GET /api/runs/:id/frames/:frame_idx/layer/:layer.png?w=1024&h=512`
`frame_idx` is a zero-based integer or `"latest"`. `w` defaults to `1024` (clamped `128..2048`), `h` defaults to `w / 2`.
Available `layer` IDs:
- `relief` (hypsometric bathymetry + hillshaded topography)
- `elevation` (clean topographic elevation ramp)
- `crust` (total crustal thickness in km)
- `plates` (colored tectonic plates shaded by topography with bright divergent red ridges, cyan oceanic trenches, gold continental collisions, and white transform faults)
- `tectonics` (divergent/convergent/transform plate boundary kinematics & strain rate over dark relief)
- `climate` (Koppen-Geiger biome classification)
- `temperature` (mean annual surface temperature K)
- `precipitation` (annual rainfall m/yr)
- `age` (crustal age in Myr)
- `rivers` (hydrological drainage & river discharge over subtle relief)
- `rock` (dominant surface bedrock family)
- `fantasy` (coupled fantasy buoyancy field intensity)

### `GET /api/runs/:id/dynamics/layer/:layer.png?w=1024&h=512`
Available live dynamics `layer` IDs (available once run completes):
- `live_relief` (relief + live seasonal snowpack + sea-ice caps + fallout tint)
- `live_temp` (live daily temperature K)
- `live_ice` (snow depth & sea-ice thickness)
- `fallout` (Cs-137 / active tracer deposition & airborne plume glow over dark relief)

### `GET /api/runs/:id/frames/:frame_idx/heightmap.bin?w=256&h=128`
Returns `application/octet-stream`: `w * h` little-endian `f32` elevation values in meters (row-major, North=+90 lat to South=-90 lat, West=-180 lon to East=+180 lon) for real 3D WebGL displacement and smooth client-side shading.

---

## 4. Interactive Inspection, Cross-Sections, Sites & Events

### `GET /api/runs/:id/inspect?lat=35.0&lon=-110.0&frame=latest`
Returns detailed geological, climate, stratigraphic, and live dynamics state at `(lat, lon)`:
```json
{
  "lat": 35.0,
  "lon": -110.0,
  "frame_idx": 25,
  "time_myr": 500.0,
  "elevation_m": 2410.0,
  "water_depth_m": 0.0,
  "tall_mc_y": 384,
  "crust_km": 46.2,
  "h_felsic_m": 41200.0,
  "h_mafic_m": 3100.0,
  "h_sed_m": 1900.0,
  "crust_age_myr": 740.0,
  "plate_speed_cm_yr": 4.8,
  "strain_rate_per_myr": 0.012,
  "temp_mean_k": 286.4,
  "temp_summer_k": 299.1,
  "temp_winter_k": 273.2,
  "precip_m_yr": 0.62,
  "discharge_m3_s": 420.0,
  "koppen_code": 6,
  "koppen_name": "Mediterranean",
  "surface_rock": "sandstone",
  "surface_rock_family": "clastic_sedimentary",
  "strata": [
    { "rock": "granite", "thickness_m": 38000.0, "deposited_myr": 0.0, "peak_temp_k": 520.0 },
    { "rock": "sandstone", "thickness_m": 1900.0, "deposited_myr": 320.0, "peak_temp_k": 290.0 }
  ],
  "live_temp_k": 282.1,
  "snow_depth_m": 0.15,
  "sea_ice_m": 0.0,
  "fallout_dep": 0.0,
  "nearest_sites": [
    { "id": 4, "name": "porphyry cu mo au #4", "class_id": "porphyry_cu_mo_au", "distance_km": 185.0, "tonnage_mt": 310.0, "grade": 0.54 }
  ]
}
```

### `GET /api/runs/:id/section?lat0=20&lon0=-100&lat1=45&lon1=-70&samples=160`
Great-circle geological cross-section between `(lat0, lon0)` and `(lat1, lon1)`:
```json
{
  "total_distance_km": 3940.0,
  "sea_level_m": 0.0,
  "samples": [
    {
      "dist_km": 0.0,
      "lat": 20.0,
      "lon": -100.0,
      "elevation_m": 1420.0,
      "water_depth_m": 0.0,
      "ice_m": 0.0,
      "h_sed_m": 1200.0,
      "h_felsic_m": 36000.0,
      "h_mafic_m": 3000.0,
      "surface_rock": "limestone",
      "subsurface_rocks": ["limestone", "sandstone", "granite", "granite", "gneiss"]
    }
  ]
}
```
(`subsurface_rocks` samples 5 depth slices from 0 m to -400 m via `deeptime-noddy` 3D inverse kinematics so the UI can draw folded/intruded crustal strata!)

### `GET /api/runs/:id/sites`
Returns `{ "sites": [ { id, kind, class_id, name, lat, lon, elevation_m, depth_m, radius_km, tonnage_mt, grade, formed_myr, host_rock, cause_event_ids } ] }`.

### `GET /api/runs/:id/events`
Returns `{ "events": [ { id, time_myr, kind, lat, lon, radius_km, magnitude, summary } ] }`.

---

## 5. Live Planetary Dynamics Sandbox (Post-Completion)

### `POST /api/runs/:id/dynamics/step`
Request: `{ "days": 30.0 }` -> advances seasonal ice caps, winds, aerosols, and fallout plumes.
Returns updated `dynamics` state JSON (same shape as `GET /api/runs/:id -> dynamics`).

### `POST /api/runs/:id/dynamics/impulse`
Applies a live planetary forcing impulse:
- Solar flux (Dyson swarm): `{ "type": "solar_flux", "mult": 2.5 }`
- Stratospheric aerosol (nuclear winter / supervolcano): `{ "type": "aerosol", "mass_tg": 150.0, "tau_years": 6.0 }`
- Point tracer release (nuke fallout / volcanic ash / arcane miasma): `{ "type": "point_release", "lat": 42.0, "lon": -75.0, "tracer_id": "fallout_cs137", "mass_kg": 2500000.0, "spread_rad": 0.08 }`
- Impact event: `{ "type": "impact", "lat": 21.3, "lon": -89.5, "energy_joules": 4.2e23 }`
Returns updated `dynamics` state JSON.

### `POST /api/runs/:id/dynamics/reset`
Resets `PlanetDynamics` back to clean baseline (`day_of_year = 0`, `solar_flux_mult = 1.0`, `aerosol_tau = 0`, clears tracers). Returns updated `dynamics` state JSON.

---

## 6. In-Game 3D World Synthesis, Cutaways, Landmarks & Plate Velocity Vectors

### `GET /api/runs/:id/frames/:frame_idx/vectors?count=180`
Returns uniformly distributed Fibonacci-sphere plate motion arrows (`count` clamped `32..480`):
```json
{
  "frame_idx": 25,
  "time_myr": 500.0,
  "vectors": [
    {
      "lat": 24.5,
      "lon": -42.1,
      "ve_cm_yr": 4.2,
      "vn_cm_yr": -1.8,
      "speed_cm_yr": 4.57,
      "plate_id": 3,
      "div_per_myr": -0.045,
      "is_land": true
    }
  ]
}
```

### `GET /api/runs/:id/landmarks`
Returns curated spectacular viewpoints auto-detected on this planet so the 3D In-Game Viewer opens directly on dramatic terrain (alpine peak, subduction coast, great river canyon, layered mesa, polar fjord, mineral deposit, fantasy spire):
```json
{
  "landmarks": [
    {
      "id": "alpine_peak",
      "title": "Highest Alpine Peak",
      "category": "orogeny",
      "subtitle": "+7602 m · Y=852 collisional massif",
      "lat": 14.2,
      "lon": -78.5,
      "elev_m": 7602.0,
      "mc_y": 852,
      "size_blocks": 1024
    }
  ]
}
```

### `GET /api/runs/:id/terrain?lat=14.2&lon=-78.5&size_blocks=1024&res=128&cutaway=1`
Synthesizes a real local 3D in-game terrain patch using `deeptime-synth`'s `PlanetSynthesizer` (`y = -256..1023`, sea level `y = 128`), live `PlanetDynamics` snow/sea-ice/fallout overlays, and 4 vertical geological cutaway walls evaluated via `deeptime-noddy` 3D inverse kinematics (including underground 3D cave voids!):
- Query params: `lat` (`-88..88`), `lon` (`-180..180`), `size_blocks` (`128..8192`, e.g. `256` = 16x16 MC chunks close-up, `1024` = 64x64 chunks wide vista, `4096` = Distant Horizons mega-vista), `res` (`32..192`, default `128`), `cutaway` (`1` or `0`).
- Response JSON:
```json
{
  "lat": 14.2,
  "lon": -78.5,
  "size_blocks": 1024.0,
  "res": 128,
  "sea_level_y": 128,
  "min_y": -256,
  "max_y": 1023,
  "center_mc_y": 612.4,
  "center_elev_m": 5086.2,
  "center_rock": "gneiss",
  "center_biome": "Tundra (ET)",
  "min_mc_y": 84.0,
  "max_mc_y": 852.0,
  "land_pct": 82.4,
  "has_rivers": true,
  "has_snow": true,
  "has_ice": false,
  "has_fallout": false,
  "has_fantasy": false,
  "heights_y_f32_b64": "<base64 of res*res little-endian f32 MC Y coordinates>",
  "ocean_floor_y_f32_b64": "<base64 of res*res little-endian f32 seabed Y>",
  "rock_id_u8_b64": "<base64 of res*res u8 index into rocks[]>",
  "koppen_u8_b64": "<base64 of res*res u8 Koppen code 0..11>",
  "flags_u8_b64": "<base64 of res*res u8 bitmask: bit0=river, bit1=snow, bit2=sea_ice, bit3=fallout, bit4=fantasy>",
  "cutaway": {
    "depth_steps": 24,
    "depth_blocks": 220,
    "north_rock_u8_b64": "<base64 of depth_steps*res u8: 0..254 rock index, 255=3D cave>",
    "south_rock_u8_b64": "...",
    "east_rock_u8_b64": "...",
    "west_rock_u8_b64": "..."
  },
  "rocks": [
    { "id": 0, "key": "granite", "family": "plutonic", "hex": "#ba9288" }
  ]
}
```
Grid layout for `heights_y`, `rock_id`, `koppen`, `flags`: row-major `[iz * res + ix]`, `ix = 0..res` West-to-East, `iz = 0..res` North-to-South. Cutaway walls are `[k * res + s]` where `k = 0..depth_steps` goes top-to-bottom below the surface and `s = 0..res` runs along the edge.
