# Deep Time V2 Architecture & Physics Specification

Deep Time V2 is an engine-agnostic, first-principles planetary geology, climate, and live dynamics
engine written in pure Rust under MPL-2.0. It simulates arbitrary terrestrial, icy, super-Earth,
and fantasy-coupled planets at true physical scale in SI units, generates a full 500 Myr Earth-like
history in well under 15 minutes (target 1 to 5 minutes, <1 GB RAM), and supports both standalone
worldbuilding and fast Minecraft world generation via `mic-native`.

---

## 1. Strict Three-Tier Crate Architecture

```
Tier 1: Pure Rust Engine (zero Minecraft, zero mic-native, pure SI)
  crates/deeptime-noddy    Salvaged Loop3D Noddy inverse kinematics (folds, faults, dykes, tilts)
  crates/deeptime-format   Cubed-sphere tiled binary layers (LZ4), checkpoints, EventLog, SiteRegistry, GIS export
  crates/deeptime-core     First-principles mantle, lithosphere, surface, climate, deposits, live dynamics
  crates/deeptime-synth    3D spherical point queries + on-demand 512x512 local geomorphology synthesis
  crates/deeptime-ffi      Stable C ABI (include/deeptime.h + cdylib) for C++/Godot/Unity/Unreal/Python/WASM

Tier 2: Standalone Worldbuilding Tools (zero Minecraft)
  crates/deeptime-studio   Interactive self-contained HTML5/WebGL-free 3D globe + atlas bundle generator
  crates/deeptime-cli      CLI: run, validate (academic Earth suite), dynamics, export

Tier 3: Minecraft Bridge Plugin (depends on mic-native + mic-native-bridge)
  crates/deeptime-mc-plugin  Adapts mic-native Foreground/Background pools to Executor, publishes C-ABI
                             services (deeptime.planet, deeptime.dynamics, deeptime.sites), encodes
                             zero-copy MNC1 tall chunk columns (y = -256..1023) & DH LOD slabs.
```

---

## 2. Unified Equal-Area Cubed-Sphere Finite-Volume Mesh (`deeptime-core::mesh`)

All planetary solvers share one equal-area gnomonic cubed-sphere finite-volume grid:
- 6 faces (`+X, -X, +Y, -Y, +Z, -Z`), each an `N x N` cell grid (`N_total = 6 * N^2`).
- Cell coordinates `(u, v) in [-1, 1]^2` map via equal-angle tangent projection
  `alpha = u * pi/4`, `beta = v * pi/4`, `X = tan(alpha)`, `Y = tan(beta)`, projected onto the unit
  sphere `n = normalize(face_point(X, Y))`.
- Exact spherical cell area `A_i` is computed by integrating the exact gnomonic Jacobian over each
  cell's 4 corners using spherical excess (Girard's theorem), guaranteeing `sum_i A_i = 4 * pi * R^2`
  to machine precision.
- Explicit 4-neighbor (cardinal) and 8-neighbor adjacency across face edges eliminates polar
  singularities, seam artifacts, and split-mesh re-interpolation.
- 2x2 multigrid coarsening/prolongation aligns directly with future inflated-cube spherical world
  shells (`(face, u, v, r)`).
- Typical resolutions:
  - Coarse / Live Dynamics / Fast validation: `N = 24` (3,456 cells, ~385 km spacing on Earth).
  - Standard Earth-like full history: `N = 48` (13,824 cells, ~192 km spacing) or `N = 64` (24,576
    cells, ~144 km spacing), running 500 Myr in tens of seconds to ~2 minutes with <256 MB RAM.

---

## 3. First-Principles Planetary Physics (`deeptime-core`)

Every simulation runs at true physical radius `R` (m), gravity `g` (m/s^2), core radius fraction,
rotation period, obliquity, insolation, and volatile budget.

### 3.1 Mantle Thermal Evolution & Convective Buoyancy Shell (`mantle.rs`)
- **1D Parameterized Core-Mantle Thermal Evolution** (Stevenson et al. 1983; Korenaga 2008;
  Nimmo 2015):
  - Tracks mean upper-mantle potential temperature `T_m(t)`, core-mantle boundary temperature
    `T_cmb(t)`, and 4 radiogenic heat-producing isotopes (`238U, 235U, 232Th, 40K`) decaying
    exponentially over geological time.
  - Convective Rayleigh number:
    `Ra = (rho_m * g * alpha_m * delta_T * D_m^3) / (kappa_m * eta(T_m))`
    with Arrhenius viscosity `eta(T_m) = eta_0 * exp((E_a / R_g) * (1/T_m - 1/T_ref))`.
  - **Endogenous Tectonic Regime** (Moresi & Solomatov 1998; Foley & Driscoll 2016):
    Compares convective stress `tau_conv` against lithosphere yield stress `tau_yield(water, g, h)`:
    - `tau_conv / tau_yield >= 1.0`: **Mobile-lid** (Earth-like plate tectonics).
    - `0.45 <= tau_conv / tau_yield < 1.0`: **Episodic-lid** (Venus-like periodic global overturns).
    - `tau_conv / tau_yield < 0.45`: **Stagnant-lid** (Mars-like single-plate volcanism + plumes).
- **2D Spherical Convective Mantle Buoyancy Shell:**
  - Evolves a scalar mantle temperature anomaly `delta_T_m(x, t)` and dynamic topography
    `h_dyn = (alpha_m * rho_m * D_eff / (rho_m - rho_w)) * delta_T_m`.
  - Thermal blanketing beneath thick continents raises sub-continental mantle temperature over
    ~50 to 150 Myr (supercontinent breakup driver), while cold subducted slabs chill the mantle
    downwelling zones.
  - Discrete mantle plumes nucleate at hot CMB anomalies, generating Large Igneous Provinces (LIPs)
    and hotspot tracks as the lithosphere drifts over them.

### 3.2 Thin-Shell Viscoplastic Lithosphere (`lithosphere.rs`)
Replaces heuristic plate-polygon rules with a continuum 2D spherical thin-shell solver
(England & McKenzie 1982; Houseman & England 1986; Bird 1999 `SHELLS`):
- **State fields per cell:**
  - Felsic (continental) crustal thickness `h_felsic` (m), mafic (oceanic/arc) crustal thickness
    `h_mafic` (m), sedimentary cover `h_sed` (m), total crust `h_c = h_felsic + h_mafic + h_sed`.
  - Thermal lithosphere thickness `L(x)` (m) via half-space / plate cooling
    `L = min(L_max, 2.32 * sqrt(kappa * age))`, plus buoyant cratonic keel thickness `h_keel` (m).
  - Crustal age `age` (Myr), accumulated plastic strain / damage `D in [0, 1]`, slab-pull buoyancy
    vector `f_slab`, and optional coupled fantasy field values `F_k(x)`.
- **Velocity & Stress Solver:**
  - Driving body forces per unit area combine Gravitational Potential Energy (GPE) gradients
    (from crustal thickness & elevation differences), mantle convection basal drag
    (`tau_drag ~ grad(delta_T_m)`), ridge push (thermal lithosphere thickening gradient), and
    negative buoyancy slab pull at dense old oceanic convergence zones.
  - Effective viscosity `eta_eff` obeys viscoplastic rheology:
    `eta_eff = min(eta_ductile(T), tau_yield(D) / (2 * eps_dot_II))`
    where Byerlee/Drucker-Prager yield stress weakens with accumulated damage `D`, naturally
    localizing narrow plate boundaries (rifts, ridges, subduction trenches, transforms) separating
    rigid interiors.
  - Solved iteratively in 3D tangent-plane Cartesian velocity `v_i` (projected onto the sphere
    tangent plane `v_i . n_i = 0`) using damped Picard-Gauss-Seidel / Jacobi relaxation on the
    cubed-sphere stencil.
- **Conservative Finite-Volume Advection & Crustal Budget:**
  - Upwind flux-form FV advection on the cubed-sphere conserves felsic mass and tracks divergence
    `div(v)`:
    - **Divergence (`div(v) > 0`):** Seafloor spreading generates new mafic crust (`~7 km`, age = 0,
      `h_sed = 0`); continental rifting thins felsic crust and emplaces rift volcanics.
    - **Convergence (`div(v) < 0`):** Dense old oceanic crust subducts (generating calc-alkaline
      arc magmatism that grows new felsic crust and records subduction polarity); continental
      collision thickens felsic crust (`h_felsic` up to 60 to 75 km, Himalayan-scale orogens).
- **Coupled Fantasy Fields (`FantasyFieldSpec`):**
  - Arbitrary user-defined scalar fields (e.g., `aether_density`, `mana_flux`, `ley_heat`) couple
    directly into the physics: density/buoyancy offset `delta_rho` (enabling floating landmasses or
    abnormally tall arches), radiogenic heat flux `Q_fantasy`, and erodibility/solubility
    multipliers.

### 3.3 Surface Processes, Flexural Isostasy & Stratigraphy (`surface.rs`)
- **Airy + Spherical Flexural Isostasy** (Burov & Diament 1995):
  - Computes Airy equilibrium elevation from multi-layer column buoyancy (mantle, keel, mafic,
    felsic, sediment, ice, water, fantasy buoyancy offset) + dynamic topography `h_dyn`.
  - Applies spherical flexural smoothing with effective elastic thickness `T_e(T_m, h_c, age)` so
    mountain belts produce realistic foreland basins and volcanic loads form flexural moats.
- **Priority-Flood Depression Filling & FastScape Implicit Stream-Power** (Barnes et al. 2014;
  Braun & Willett 2013; Yuan et al. 2019):
  - Exact `O(N log N)` Priority-Flood assigns endorheic lakes and drainage connectivity across the
    sphere with zero polar hacks.
  - Implicit `O(N)` upstream-to-downstream stream-power incision + sediment transport-deposition:
    `dh/dt = U - K_lith * Q^m * S^n + (G / Q) * Q_s`
    with lithology-controlled erodibility `K_lith` from the data-driven rock catalog and runoff `Q`
    from the climate model.
- **Hillslope, Glacial, Aeolian, Marine & Impact Processes:**
  - Nonlinear hillslope diffusion (`S_c` critical slope) and depth-dependent marine shelf/slope
    sediment diffusion.
  - Shallow-ice glacial erosion (`E_ice ~ k_g * sliding_speed`) wherever annual ice mass balance
    is positive.
  - Collins et al. (2005) impact crater scaling (transient cavity, simple-to-complex transition
    `D_sc ~ 3.2 km * (g_earth / g)`, central peak, ejecta blanket, impact melt sheet) active on
    airless/thin-atmosphere or early-bombardment worlds.
- **Compact Stratigraphic Column:**
  - Each cell maintains a bounded stack of merged sedimentary/volcanic/metamorphic units (rock id,
    thickness, burial depth, peak temperature, deposition time) for 3D synthesis and mineral systems.

### 3.4 Generalized Planetary Climate (`climate.rs`)
- **2D Spherical Seasonal Energy Balance Model (EBM):**
  - Solves heat balance over 12 monthly steps per climate equilibrium using orbital insolation
    (semi-major axis / solar constant `S_0`, obliquity, eccentricity), ice-albedo feedback, ocean
    thermal inertia, and lateral atmospheric + oceanic heat transport `div(D * grad(T))`.
- **Rossby-Number-Scaled Circulation** (Held & Hou 1980; Kaspi & Showman 2015):
  - Computes thermal Rossby number `Ro_T` from rotation rate `Omega`, radius `R`, and equator-pole
    gradient to determine Hadley cell extent (slow rotators like Venus -> pole-to-pole Hadley;
    Earth -> ~30 deg; fast rotators -> multi-band jets), trade winds, westerlies, and monsoon
    land-sea thermal contrasts.
- **2D Moisture Advection & Orographic Precipitation** (Smith & Barstad 2004):
  - Advects atmospheric moisture downwind from ocean evaporation, condensing via upslope lifting
    (`w = v_wind . grad(z)`) and convective instability, naturally creating rain shadows behind
    orogens, wet windward slopes, subtropical desert belts, and coastal rainforests.
- **Carbonate-Silicate Thermostat & Volatile Phase State:**
  - Tracks atmospheric `pCO2` via volcanic outgassing vs. temperature/runoff-dependent silicate
    weathering (Walker et al. 1981) and classifies planetary volatile phase (`Frozen`, `Temperate`,
    `Greenhouse`, `RunawaySteam`, `MagmaOcean`, `Airless`).

### 3.5 Live Planetary Dynamics (`dynamics.rs`)
Runs in **<1 ms per step** on the coarse cubed-sphere (`N = 20..24`, 2,400 to 3,456 cells),
enabling real-time planetary changes during gameplay:
- **Seasonal Cycles:** Advances solar declination daily/seasonally, updating surface temperature,
  snowpack thickness `h_snow`, sea-ice thickness `h_sea_ice` (growing & retreating arctic/antarctic
  caps), and snowline altitude.
- **Radiative Forcing & Megaprojects:**
  - `Impulse::SolarFluxMultiplier(f)` (Dyson swarm dimming/mirroring, solar flares).
  - `Impulse::StratosphericAerosol { mass_tg, tau_years }` (nuclear winter soot, supervolcano
    sulfate; dims shortwave insolation and cools the planet globally with exponential stratospheric
    clearance).
  - `Impulse::PointRelease { pos, tracer_id, mass_kg }` (nuclear fallout, volcanic ash, industrial
    pollution, fantasy corruption/mana bloom).
  - `Impulse::ImpactEvent { pos, energy_joules }` (localized cratering + dust injection + thermal
    pulse).
- **Generic 2D Spherical Tracer Advection-Diffusion-Decay-Washout Solver:**
  - Any number of named tracers (e.g., `fallout_cs137`, `volcanic_ash`, `so2_aerosol`,
    `aether_miasma`) are advected by the live wind field, diffused isotropically across cubed-sphere
    faces, decayed with half-life `t_half`, and scavenged onto ground deposition maps by dry
    settling + precipitation washout (`lambda_wet * precip_rate`).

### 3.6 3D Structural Geology (`deeptime-noddy` + `structure.rs`) & Mineral Systems (`deposits.rs`)
- **Macro-to-Meso Structure:** Converts finite tectonic deformation history (folding, thrusting,
  rifting, intrusions, unconformities) into windowed `deeptime-noddy` event sequences per tectonic
  province.
- **Data-Driven Mineral Systems:** Evaluates Skirrow/McCuaig 4-factor prospectivity
  (Source x Energy/Driver x Pathway x Trap x Preservation) using `data/earthlike/deposits.json` and
  public-domain USGS grade-tonnage distributions (`data/earthlike/usgs/*.json`).
- **Causal Audit Trail:** Emits append-only `EventLog` entries (orogenies, LIPs, rifts, impacts,
  ice ages, mineralization events) and a spatially indexed `SiteRegistry` for exploration,
  prospecting, and world lore.

---

## 4. On-Demand 3D & Local Geomorphology Synthesis (`deeptime-synth`)

Instead of V1's 134M-cell upfront raster bake, V2 synthesizes high-detail terrain on demand in
local `512 x 512` (or chunk-sized `16 x 16`) patches conditioned directly on macro physics:
- **True-Scale Vertical Relief:** Maps macro elevation (`-11 km` to `+9 km`) into arbitrary engine
  height budgets (e.g., Minecraft `y = -256..1023`, sea level `y = 128`, peaks soaring to `y = 750..960`,
  oceans down to `y = -180`, deep crust down to `y = -256`).
- **Process-Conditioned Landforms:**
  - *Alpine Glacial Zones:* Ridged multifractal horns, knife-edge aretes, cirques, and U-shaped
    glacial valleys where macro glacial erosion is high.
  - *Sedimentary / Folded Strata:* Terraced caprock step-cliffs, mesas, cuestas, and overhangs
    driven by `deeptime-noddy` bedding dips and rock-class erodibility contrasts.
  - *Fluvial Floodplains & Deltas:* Smoothly carved navigable river channels, meanders, incised
    canyons in uplifted plateaus, and multi-channel coastal deltas where macro discharge `Q` is high.
  - *3D Underground Geology:* Evaluates rock class, bedding orientation, metamorphic grade,
    karst/lava-tube/structural fracture caves, and mineral deposit grade at any 3D coordinate
    `(unit_vec, radius_m)` down to the core.
  - *Live Overlay Integration:* Applies current `PlanetDynamics` state (seasonal snow/ice caps,
    surface fallout/ash deposition, thermal melting) directly at query time.

---

## 5. Binary Format (`deeptime-format`) & C FFI (`deeptime-ffi`)

- **`.dtplanet` Directory / Archive Format (`FORMAT_VERSION = 2`):**
  - `manifest.json`: PlanetSpec, seed, mesh `N`, physical stats, checksums, timestamp.
  - `layers/*.dtl`: LZ4-compressed float32/u16 cubed-sphere layer blobs (`[face][v][u]`).
  - `events.jsonl` & `sites.json`: Causal geological history and spatial mineral/landmark registry.
  - `dynamics.bin`: Optional live `PlanetDynamics` snapshot for instant save/resume.
  - Standard GIS / Worldbuilder exports: 16-bit/8-bit PNG equirectangular heightmaps, normal maps,
    shaded relief, biome/climate maps, raw f32 binary grids, and self-contained HTML5 Studio atlas.
- **Stable C ABI (`include/deeptime.h`):**
  - Opaque handles (`DtPlanet*`, `DtDynamics*`, `DtSynth*`) with explicit create/step/query/free
    calls and zero Rust-specific types across the boundary.

---

## 6. Performance & Resource Targets

- **Upfront 500 Myr Earth-like simulation (`N = 48`, 13,824 cells):** Target <120 seconds on
  modern multi-core CPUs (<256 MB RAM); fast `N = 24` validation runs in <10 seconds.
- **Live Planetary Dynamics (`N = 20`, 2,400 cells):** <1 ms per daily step (single-threaded).
- **On-Demand Tall Minecraft Chunk Synthesis (`y = -256..1023`, 80 sections):** <1.5 ms/chunk per
  worker core, encoding to ~15 to 45 KB per chunk via `mic-native-bridge` `MNC1` compaction
  (skipping all empty sky sections in 1 byte each).
