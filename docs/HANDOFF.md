# Deep Time V2 & MIC Follow-On Handoff Specification

This document specifies the three out-of-scope tracks intentionally deferred from the Deep Time V2
and `mic-native` 0.2.0 rewrite so a dedicated follow-on agent can build them cleanly against the
finished Rust engine (`deeptime-*`), C-ABI plugin (`deeptime-mc-plugin`), and Fast-Bridge SDK
(`mic-native-bridge`).

**Already built and verified:**
- `mic-native` 0.2.0 (`crates/mic-native-bridge` + Java `com.minecraftindustrialcomplex.micnative.bridge`):
  `SlabPool`, `MNR1` (`RegistryTableCodec`), `MNC1` (`ChunkColumnCodec` + `MinecraftSectionSink`),
  and `MNS1` (`SoaBatchCodec`).
- `deep-time` V2 Tier 1 (`deeptime-noddy`, `deeptime-format`, `deeptime-core`, `deeptime-synth`,
  `deeptime-ffi`), Tier 2 (`deeptime-cli`, `deeptime-studio`), and Tier 3 (`deeptime-mc-plugin`
  exporting C-ABI services `deeptime.planet`, `deeptime.dynamics`, `deeptime.sites` and zero-copy
  `MNC1` chunk column & DH LOD builders).

---

## Track 1: Minecraft Java Worldgen, Fast Chunk Loading & `mic-accel`

### 1.1 `deeptime-mc` NeoForge 1.21.1 Mod (Separate Dependency on `mic_native`)
- **Packaging:** Declare a required dependency on `mic_native >= 0.2.0` in `neoforge.mods.toml`
  (no jar-in-jar). Ship `libdeeptime_mc_plugin.{so,dll,dylib}` under `natives/deeptime/` using
  `mic_native`'s schema-2 `natives.json` and load once via
  `MicNative.loadPlugin("deeptime", "deeptime_mc_plugin")` followed by
  `System.load(plugin.libraryPath().toString())` to bind JNI entry points.
- **Zero-Block Core (Data-Driven Block Resolution):**
  - `deeptime-mc` registers zero custom blocks in its core.
  - On server world load, resolve `data/deeptime/rock_class_blocks/*.json` (tag/datapack mappings
    from Deep Time's 62+ rock class IDs and ore classes to Minecraft `BlockState`s, plus biome IDs)
    into dense `u16` runtime IDs.
  - Encode the `BlockState` and `Biome` tables into an `MNR1` frame via
    `RegistryTableCodec.encode(...)` and send once to `deeptime-mc-plugin` via JNI
    (`nativeSetRegistries(sessionHandle, directBuffer, length)`).
- **Tall World Geometry (`y = -256..1023`, 1,280 blocks / 80 sections):**
  - Register a custom `DimensionType` with `min_y = -256`, `height = 1280`, `logical_height = 1280`,
    sea level `y = 128`.
  - Implement `DeepTimeChunkGenerator extends ChunkGenerator`:
    - In `fillFromNoise(...)`: acquire a thread-local direct `ByteBuffer` from `SlabPool.acquire()`,
      call `nativeFillChunkColumn(sessionHandle, chunkX, chunkZ, slabBuf, slabCapacity)`, and pass
      the returned byte count directly into `ChunkColumnCodec.decode(slabBuf, new MinecraftSectionSink(chunk, blockStates, biomes))`.
    - Because `MNC1` encodes empty sky sections (`y = 400..1023` over lowlands/oceans) as 1-byte
      `EmptyAir` markers and `MinecraftSectionSink` skips them in O(1), generating 80 sections
      costs roughly the same as 15 to 25 active sections (and avoids instantiating empty
      `PalettedContainer`s).
    - Update `WORLD_SURFACE_WG` and `OCEAN_FLOOR_WG` heightmaps directly from the `MNC1` header's
      `surfaceY[256]` and `oceanFloorY[256]` arrays without rescanning the 1,280-block column in Java.
- **Fast-Flight Velocity-Vector Prefetch:**
  - Track player position and horizontal velocity `(vx, vz)` each tick.
  - When speed exceeds fast-flight threshold (elytra, jetpack, supersonic aircraft), submit
    asynchronous `512 x 512` (32x32 chunk) region synthesis prefetch requests ahead of the
    velocity cone onto `deeptime-mc-plugin`'s `mic-native` Foreground/Background region cache so
    chunk generation workers hit warm cached `MNC1` frames instead of cold-synthesizing per chunk.
- **Cylindrical World Wrap (Pass 1 via Toroidal World):**
  - Configure Toroidal World for seamless East-West longitude wrap at world circumference
    `W_blocks` (configurable per planet; e.g., 16,384 to 65,536 blocks) with zero 90-degree
    turning seams.
  - Map Minecraft `(blockX, blockZ)` to cylindrical/equirectangular spherical coordinates:
    `lon = (blockX / W_blocks) * 2 * pi`, `lat = clamp(-(blockZ / (W_blocks / 2)) * pi/2, -pi/2, pi/2)`.
  - At the North/South polar cap boundaries (`|lat| >= 87 deg`), implement a clean polar transit
    portal / teleport handoff across the pole (flipping longitude by `pi` and reversing heading).
- **Distant Horizons LOD Bridge:**
  - Bind `com.seibel.distanthorizons.api.DhApi` reflectively at runtime (same pattern as V1).
  - Call `deeptime-mc-plugin`'s `nativeFillDhLod(...)` to synthesize coarse LOD columns directly
    from `deeptime-synth` at the requested detail level without generating full Minecraft chunks.
- **Background Multi-Planet Dimension Scheduler (Space / Exoplanets):**
  - Maintain a `PlanetRegistrySavedData` listing solar-system / exoplanet dimensions.
  - While the player plays on the home planet (e.g., ~20 hours before reaching space), schedule
    incremental background stepping via `nativeStepBackgroundPlanet(planetId, maxBudgetMs)` on
    `mic-native`'s `Pool::Background` (nice 19, governed by `/micperf`), persisting checkpoints to
    `<world>/deeptime/planets/<id>/` so planets finish baking well before launch without frame drops.
- **Lazy Live-Dynamics Chunk Catch-Up (Seasonal Ice Caps & Nuclear Fallout):**
  - Maintain a monotonically increasing `dynamicsEpoch` on `PlanetDynamics`.
  - Store `lastAppliedEpoch` per chunk in a NeoForge `AttachmentType<Long>`.
  - When a chunk loads or falls within a player's active radius and its epoch lags, query
    `deeptime-mc-plugin`'s fast diff query (`nativeQueryChunkOverlay(...)`) to apply only deltas:
    freeze/thaw surface water into sea ice, place/melt seasonal snow layers, and update surface
    fallout/ash contamination states (throttled to N chunks/tick to stay under 1 ms/tick).

### 1.2 `mic-accel`: Toggleable Rust Hot-Loop Replacements
Instead of creating 200+ single-purpose optimization mods, bundle hot-loop Minecraft / modpack
accelerators into ONE modular NeoForge mod `mic-accel` (backed by one `mic-native` plugin
`mic-accel-plugin` using `mic-native-bridge` `MNS1` SoA batches):
- Config-toggleable modules (`mic-accel.toml`, each independently disableable for bisecting):
  1. `light_engine`: Batched sky/block light BFS propagation in Rust via `MNC1` section views.
  2. `fluid_physics`: Batched water/lava/custom-fluid flow and equalization solver (`MNS1` SoA).
  3. `entity_ai_pathing`: Batched A* pathfinding and collision broadphase (`MNS1` SoA).
  4. `chunk_io_codec`: Parallel LZ4/Zstd region compression and palette packing.
  5. `mod_compat_hooks`: Optional per-mod hot-loop adapters (Create contraption/fluid networks,
     Mekanism gas/heat grids, Valkyrien Skies broadphase) enabled automatically only when the
     target mod is present.

---

## Track 2: MIC Simulation Layer Integrations

All MIC simulation mods consume Deep Time directly over `mic-native`'s lock-free C-ABI service
registry (`rt::services::lookup`), with zero Java round-trips and zero lock contention with
background ticks:

### 2.1 `deeptime.planet` Service (v1.0)
- `acquire_snapshot(planet_id) -> *const DtPlanetSnapshot` / `release_snapshot(...)`
- Exposes static/geological cubed-sphere state: elevation, bathymetry, crust thickness, tectonic
  regime, rock classes, mean annual temperature, precipitation, runoff, wind field, drainage
  basins, and mineral prospectivity.
- **Used by `mic-climate`:** Seeds baseline terrain elevation, continentality, bathymetry,
  orographic barriers, and surface albedo instead of re-scanning Minecraft chunks.
- **Used by `mic-rtsim`:** Reads tectonic provinces, river corridors, harbors, agricultural
  fertility, and `deeptime.sites` mineral deposits to place realistic civilizations, trade routes,
  mining towns, and oil/coal infrastructure.

### 2.2 `deeptime.dynamics` Service (v1.0)
- `acquire_snapshot(planet_id) -> *const DtDynamicsSnapshot` / `release_snapshot(...)`
- `push_impulse(planet_id, impulse: *const DtImpulse) -> MicStatus`
- **Used by `mic-nuclear`:**
  - On nuclear detonation, pushes TWO impulses:
    1. `DtImpulse::PointRelease` for radionuclide tracers (`fallout_cs137`, `fallout_sr90`,
       `fallout_i131`) with yield-scaled mass and mushroom-cloud injection altitude.
    2. `DtImpulse::StratosphericAerosol` for soot mass (triggering realistic regional/global
       nuclear winter cooling when total soot crosses threshold).
  - Reads back live surface deposition (Bq/m^2) and airborne plume concentrations at any `(x, z)`
    for Geiger counters, crop death, radiation sickness, and decontamination gameplay.
- **Used by `mic-climate`:**
  - Reads live seasonal temperature, snowpack, sea-ice extent, wind vectors, and solar flux
    multipliers (from nuclear winter or Dyson swarm mirrors) to drive local weather, storms,
    droughts, and biome freeze/thaw.
- **Used by `mic-rtsim`:**
  - Reacts to seasonal ice shipping lanes, nuclear fallout refugee flows, famine during nuclear
    winter, and industrial pollution plumes.

### 2.3 `deeptime.sites` Service (v1.0)
- Spatial query for generated mineral deposits, oil/gas traps, geothermal vents, impact craters,
  and geological landmarks with full causal event history (`EventLog` provenance) so prospecting
  tools, core drills, and `mic-rtsim` geological surveys explain *why* an ore body exists there.

---

## Track 3: Inflated-Cube Spherical World & Megaproject Storage Engine (Future Architecture)

Deep Time V2's native cubed-sphere mesh (`6 faces x N x N`) was chosen specifically so it aligns
1:1 with a true spherical inflated-cube Minecraft world engine capable of orbital mechanics,
skyhooks, supersonic great-circle flight, and planet-scale megaprojects.

### 3.1 Spherical Coordinate & Shell Architecture
- **Coordinates:** `(face: u8, u: i64, v: i64, r: i64)` where `face in 0..6`, `(u, v)` are face
  tangent coordinates, and `r` is radial altitude from planet center (`r = 0` at core, `r = R_surface`
  at sea level, `r = R_orbit` in low/high orbit).
- **Radial Octree Shells (LOD Shells):**
  - Because shell circumference scales as `2 * pi * r`, subdivide the world into concentric power-of-2
    shells (`r in [R/2, R]`, `[R/4, R/2]`, etc.) so voxel aspect ratios remain near 1:1 from the
    mantle up to orbit without crushed cells at the core.
- **Face-Edge Transitions & Gravity:**
  - Across cube-face edges, apply a smooth 90-degree local frame rotation for entities, physics
    bodies, rendering cameras, and block-neighbor lookups (a cleaner, bounded version of cube-net
    seam wrapping that stays strictly local to the 12 cube edges and 8 corners).
  - Gravity points radially inward (`g(r) = -G M(r) / r^2 * r_hat`), naturally weakening with
    altitude and enabling orbital velocity `v_orb = sqrt(G M / r)`, geostationary skyhooks, and
    ballistic trajectories.

### 3.2 Megaproject-Scale World Storage (Procedural Base + Sparse CSG/SVO Deltas)
Standard Minecraft Anvil `.mca` storage cannot store a disassembled, melted, or shattered planet
(a 10 km radius planet has `~4.2 * 10^12` blocks). Replace block-array storage with a layered
hybrid store:
1. **Immutable Procedural Base:** `deeptime-synth` evaluates any unmodified `(face, u, v, r)`
   down to the core in O(1) with zero disk space.
2. **Macro CSG / Analytic Megaproject Operators (O(1) bytes per megaproject):**
   - Represent giant planet-scale edits analytically before materializing voxels:
     - `ExcavationBox / ExcavationCone / StripMineVolume` (self-replicating mining swarm removing
       cubic kilometers per hour).
     - `ThermalMeltFront(r_melt(face, u, v))` (Dyson swarm solar mirror beams heating a hemisphere
       into a magma ocean; automatically emits `DtImpulse::SolarFluxMultiplier` into
       `deeptime.dynamics`).
     - `FractureCrack / ShatterField` (antimatter bomb splitting the planet into drifting rigid-body
       crustal fragments via signed distance fracture planes + radial velocity impulses).
3. **Multi-Resolution Sparse Voxel Octree (SVO) Local Deltas:**
   - Only player-built structures and fine-scale edits are stored in compressed SVO leaves
     (region-indexed by `(face, octree_morton_code)`), cutting disk usage for planetary megaprojects
     by 10^4x to 10^6x compared to Anvil chunks.
4. **Live Simulation Coupling:**
   - As megaprojects remove planetary mass `Delta M`, alter albedo/emissivity, or inject orbital
     mirror heat, feed updated `M(t)`, `g(t)`, and `DtImpulse` events back into `deeptime-core`'s
     `PlanetDynamics` so the atmosphere, oceans, and tectonic stress respond dynamically.
