# Deep Time V2 Master Architecture & Implementation Plan (Rev 2.3, Pre-M0 Frozen Baseline)

> **Status:** Normative Architecture Blueprint. Decisions D-02 through D-12 are confirmed in [docs/DECISIONS.md](DECISIONS.md); only **D-01** (M1 tectonic solver choice, isolated behind `TectonicState`/`BoundaryState`) remains pending confirmation. M0a is unblocked.
> **Authority:** This document is the single normative architecture specification for Deep Time V2. [docs/ARCHITECTURE.md](ARCHITECTURE.md) and [docs/HANDOFF.md](HANDOFF.md) are superseded where they disagree and will be brought in sync after M0a. Founder decisions are logged with dates in [docs/DECISIONS.md](DECISIONS.md).
> **License:** MPL-2.0.
> **V1 Reference Archive:** Git tag `v1.0-archive` (read-only reference; ~217,000 LOC core).
> **Peer-Reviewed Specifications:** [docs/science/01-tectonics-and-mantle.md](science/01-tectonics-and-mantle.md) through [docs/science/07-numerics-cubedsphere-sdf-gpu.md](science/07-numerics-cubedsphere-sdf-gpu.md) (7,857 lines, 658 unique DOIs indexed in [docs/science/BIBLIOGRAPHY.md](science/BIBLIOGRAPHY.md)).
> **Independent Adversarial Reviews:**
> - Round 1 (Physics & Numerics): [fable-5-2-architecture-review.md](reviews/fable-5-2-architecture-review.md) and [astra-xhigh-architecture-review.md](reviews/astra-xhigh-architecture-review.md).
> - Round 2 (High-Level Systems & Delivery): [fable-5-2-round2-high-level-architecture.md](reviews/fable-5-2-round2-high-level-architecture.md) and [astra-xhigh-round2-high-level-architecture.md](reviews/astra-xhigh-round2-high-level-architecture.md).

---

## 1. Mission, Scope & Architectural Capabilities

Deep Time V2 is an engine-agnostic, first-principles planetary geology, climate, geomorphology, and live-dynamics engine written in pure Rust. Full product scope is locked:

1. **Higher physical accuracy than V1:** continuum viscoplastic tectonics (pending D-01), full-tensor variable-Te elastic flexure, thermal-compositional isostasy, trench sediment/erosion budget, coupled 2D seasonal climate + per-basin ocean gyres + orographic moisture + implicit carbon-silicate + Milankovitch cycles, continuous-ramp detachment Biot 3D structural geology, and temporal mineral systems with real burial/exhumation survival.
2. **Emergent Natural Wonders (zero prefab stamping, default no-guarantee pure emergence):** Grand Canyon, Niagara/Victoria/Angel Falls, Tepuis/Monument Valley/Great Escarpments, Guilin/Ha Long Bay tower karst & cenotes, Yosemite granite monoliths, Zhangjiajie sandstone pillars, Giant's Causeway columnar basalt & lava tubes, Norwegian/Patagonian fjords, Channeled Scablands megafloods, Darwinian coral atolls, Salar de Uyuni salt flats, Yellowstone/Pamukkale travertine terraces. Optional guarantee runs only as an explicit external offline seed-selection wrapper outside the simulation (D-02).
3. **Standalone pure-Rust Tier 1 + Scientific Workbench Tier 2 + Tall Minecraft Tier 3:** `deeptime-ffi` C11 ABI, 58-layer Scientific Workbench with equal-time A/B split comparison, disk-persisted content-addressed `.dtrun`/`.dtplanet` archives, dual 3D inspector (`DTVA` v2 block/strata/ore slicer + in-game landscape vista), and `deeptime-mc-plugin` tall Minecraft chunks (`y = -256..1023`, sea level `y = 128`) + Distant Horizons / large-world LODs via `mic-native-bridge`.
4. **Live post-generation planetary dynamics:** fast seasonal sea-ice/snowpack cycles, stratospheric aerosols, wind-advected fallout/ash tracers, and solar-flux megaproject forcing in an isolated overlay decoupled from base geology.
5. **Mega-Scale World Support (`512k` to `2M+` Blocks Circumference) + Rapid Dev Iteration (D-12):** Designed from M0a for multiplayer worlds of `512k` to `1M` blocks and well above `2M` blocks (zero upfront chunk/heightmap baking, `i64`/`f64` coordinates, hierarchical cube-face spatial index, 14-level LOD pyramid, mmap-able `.dtplanet` artifacts, and 3 explicit bake tiers spanning rapid dev iteration up to 30 min to 8 hr unattended mega-world bakes).
6. **Multi-Era & Future-Simulation Extensibility (D-11):** First-class structural seams (`SimEra` pipeline, time-evolving `PlanetBodyParams(t)`, open `FieldCatalog`/`Anchored` registration, namespaced causal events, and derived `ProvinceGraph` export) so future simulations (early accretion/moon collisions, plant/grass biosphere spread, macro-evolution/fossils, pre-gameplay civilization history, and live `mic-rtsim` political/economic integration) plug in as clean sibling crates without modifying core engine internals.

### Architectural Fixes Absorbed Across Both Review Rounds

- **Round 1 (Physics & Numerics):** Compile-time frame contract (`Carrier`, `Anchored<T>`, `GeoField`, `Derived`) + area/volume carriers; material-frame deflection flexure `(D_op + K) dw = dq` from one `ColumnModel`; closed subduction (`S(x)` slab state + megathrust strength + slip damage + single `BoundaryState`); dual-mesh SPD energy operator factory + semi-implicit thickness stabilization + conservative vertex-streamfunction transport with per-basin Neumann closure; transactional clocks + two-tier climate + recent-epoch kyr finisher + multi-link `f64` knickpoints; chronological reference evaluator + continuous detachment ramps (`windowed.rs`) + displaced-support index + compiled `ChunkGeologyProgram`.
- **Round 2 (High-Level Systems & Delivery):** Published immutable read model (`deeptime-model`) + isolated daily overlay (`deeptime-live`) + explicit query pin `PlanetView`; typed `FieldCatalog` & validated interned `MaterialCatalog`; single self-describing content-addressed container (`run`, `planet`, `export`) with atomic manifest-last publication + Tier 1 `RunDriver`; fallible yield-aware `Executor` + zero silent boundary fallbacks across all 3 tiers; observability & forensic spine (Run Identity, State-Hash Ledger, Conservation Ledger, Failure Bundles, fork-from-checkpoint experiments); LOD reducer contract + immutable base / uncached target-state overlay split; walking-skeleton M0a/M0b split + working CI at M0a entry + store-mediated Studio.

---

## 2. Seven Hard Structural Invariants (Anti-V1 Discipline)

We budget **persistent state fields, free calibrated parameters, cross-module reads, and switches** (enforced by catalog metadata, crate boundaries, and CI checks rather than raw LOC):

1. **One native spherical mesh (`CubedSphere`, `N = 2^k * m`, supporting `N = 32, 48, 64, 96, 128, 256, 512`)** with fixed-width stencil tables (9 interior, 8 corners), `u32` cell/carrier indices, `u64` archive offsets, explicit right-handed tangent basis (`east = radial x north`), and defined conservative restriction to live dynamics for every supported `N`.
2. **Strict Frame-of-Reference Ownership & Open Catalog-Registered Columns (D-08, D-11):**
   - `Carrier`: Lagrangian SoA core columns (`f64` unit positions, area `a`, volumes `V_*`, strata stack with truncation pointer) plus stage-registered columns (age, `L`, damage, `F`, `ln Te`, simultaneous `(P, T)` assemblages, relative relief `(D, phi_c)`, extension/fantasy/future-sim channels) moved by ONE generic advection + basis-transport kernel.
   - `Anchored`: Per-kind typed tables sharing a common header table (`stable_id`, `kind`, `f64` pos, tangent basis/azimuth, birth/death time, oriented footprint reach, host carrier ancestry) and ONE transport/consumption kernel. Domain-specific provenance links live on their owning record tables.
   - `GeoField`: Mantle, geographic, climate, and future-era fields (`delta_T_m`, `h_dyn`, slab state `S`, plumes, climate backbone, ocean basins, sea level).
   - `Derived` (reconstructible vs warm-carried): Purely derived views (`h_A`, `h_mean`, `CellHypsometry`, hierarchical spatial index, `WonderRegistry`, `ProvinceGraph`, synth features) are memoized on demand by input digest; any carried state feeding the next accepted step (previous drainage graph, warm climate state, tracked boundary IDs) is explicitly checkpointed so resume is bit-identical.
3. **Zero Switch Graveyards:** Close every optional formulation to ONE canonical implementation before writing its milestone. Delete superseded skeleton modules cleanly via the strangler cutover (Section 5.1) rather than gating them behind flags.
4. **One `ColumnModel` & Single Derived Elevation / Depth:** One pure `ColumnModel` maps explicit column inputs (including preset/extension material-law channels) to `(rho(z), T(z), load q, solid thickness T_s, h_A, Gamma, integrated strength, Te, heat flow)`. Elevation is strictly `h_mean = T_s - w + h_dyn` (`h_dyn` outside Airy and flexure). Subsurface depths derive strictly from host stratigraphic stacks.
5. **No Automatic Rules or Silent Fallbacks Across ALL Three Tiers (D-04):** Zero in-run CO2 steering, zero glacial buzzsaw hard elevation caps, zero automatic solver switching, zero silent GPU-to-CPU or serial executor fallbacks, zero fabricated default planets, and zero silent rock/preset/tracer substitutions. Every numeric bound is classified in the parameter registry as physical law, numerical stability bound (CFL / semi-implicit), or founder-approved policy. Explicit errors produce a Failure Bundle.
6. **Transactional Accepted-Time Epochs, Typed Stage DAG, `SimEra` Pipeline & Keyed Determinism (D-07, D-11):** Runs execute an ordered sequence of `SimEra` phases over epoch-indexed `PlanetBodyParams(t)` (day length, obliquity, eccentricity, solar luminosity, lunar tidal heat, mass/radius, volatile budget). Every stage declares its catalog reads (with explicit time index), single writer ownership, clocks, conservation budgets, and deterministic merge order. All randomness comes from keyed counter-RNG streams `(seed, stream, canonical_key, epoch)`; all record IDs are deterministic content/key-derived stable IDs; causal event kinds are namespaced (`tectonics.*`, `climate.*`, `mineral.*`, open to future eras).
7. **Product-First Consumer Boundary, Explicit Pins & `i64`/`f64` Mega-World Precision (D-07, D-12):** Consumers never borrow mutable simulator state. Every query across CLI, Studio, C FFI, Distant Horizons, megastructure/large-world renderers, and Minecraft takes an explicit immutable pin `PlanetView = (planet_content_hash, realization_id, catalog_digest, overlay_epoch)`, computes all world/sphere projections in `i64`/`f64` shifted to chunk-local/feature-local origins before any `f32` math (preventing `f32` precision jitter at `2M+` blocks), and composes immutable cached base geology with uncached target-state live overlays.

---

## 3. Crate & Module Architecture (Approved Re-Draw, D-08)

Tier 1 separates read model, storage codecs, simulation kernel, physics stages, live overlay, and realization so the compiler enforces the stage DAG and consumers never link the simulator:

```
Tier 1: Pure Rust Scientific Engine (zero Minecraft, zero mic-native, strict SI on S^2)
├── crates/deeptime-noddy       Loop3D inverse-kinematic geology + continuous detachment-ramp windowed.rs (D-06)
├── crates/deeptime-model       Immutable ReadModel, open FieldCatalog, MaterialCatalog (validated & interned),
│                               PlanetSpec / PlanetBodyParams(t) / RunConfig / Realization, SimEra descriptors,
│                               stable IDs, namespaced EventLog types, PlanetView pin, ProvinceGraph export view,
│                               Layer kernels (58 derived layers), Error taxonomy, Observer sink
├── crates/deeptime-format      One self-describing content-addressed container (profiles: run, planet, export),
│                               u64 offsets, atomic manifest-last commit, mmap-friendly blobs, DTVA v2 voxel codec
├── crates/deeptime-kernel      CubedSphere (N=32..512, right-handed basis), dual-mesh SPD energy factory +
│                               LinearSolver (MG-PCG / sparse Cholesky under Executor), conservative sweep
│                               transport, Carrier & Anchored stores, ColumnModel, keyed RNG, fallible Executor,
│                               transactional Scheduler, State-Hash/Conservation Ledgers, FailureBundle, RunDriver
├── crates/deeptime-physics     Feature-isolated stage crates (compiler-enforced DAG; future sim eras plug alongside):
│   ├── mantle & tectonics      1D/2D mantle, h_dyn, slab state S(x), tectonic solver (D-01), BoundaryState, kinematic fixture
│   ├── flexure & hydrology     Residual-stabilized SPD tensor bending, (D_op+K)dw=dq, glacio-eustasy, Priority-Flood,
│   │                           lakes/playas, relief (D, phi_c), sub-stepped FastScape+Yuan, multi-link knickpoints,
│   │                           escarpment fronts, glaciers/fjords, megafloods, Recent-Epoch kyr Finisher clock
│   ├── climate & landforms     Two-tier climate (epoch EBM + per-basin gyres + Walin + implicit carbon + La2004;
│   │                           per-step lapse/LFPM+Smith-Barstad/evap/runoff/ELA), volcanoes, impacts, karst, reefs, domes
│   └── structure & minerals    Chronological reference evaluator, detachment folds, faults, unconformities, plutons,
│                               simultaneous P-T metamorphism, temporal mineral systems, 5-role provenance, WonderRegistry
├── crates/deeptime-core        Thin run assembly: data-driven presets -> SimEra pipeline + RunDriver + ExperimentRunner
├── crates/deeptime-live        Isolated daily PlanetDynamics (overlay-only snapshot, ~few hundred KB/day,
│                               Semtner sea ice/snow, Toon/Robock aerosols, conservative CFL tracers, solar forcing)
├── crates/deeptime-synth       i64/f64 WorldProjection + total ScalePolicy (D-03), mmap-able hierarchical cube-face
│                               displaced-support BVH/quadtree (D-12), compiled ChunkGeologyProgram (interval-first fill),
│                               certified mixed-box 3D SDF, 14-level LOD reducer contract, bit-exact cross-platform math
│                               (D-07), shared MaterialEvaluator (immutable base + uncached target-state overlay), VoxelSink
└── crates/deeptime-ffi         Versioned C11 ABI (size-prefixed structs, explicit planet/job/snapshot handles,
                                catalog-id queries, status+message, realization arg, projection fn) + Python test binding

Tier 2: Standalone Scientific Tooling (zero Minecraft)
├── crates/deeptime-cli         run, resume, export, bench (per-stage time/allocation/RSS ledger, fork-from-checkpoint
│                               experiments, multi-seed Earth scorecards as data, twin N=64/128, state-hash bisection), inspect
└── crates/deeptime-studio      Read-only viewer over Tier 1 run stores (spawns CLI child processes for runs; no shared sim locks),
                                priority/cancellable tile & DTVA v2 stream queue, generated API schema, modular frontend build,
                                loopback-only default (no CORS *), 58-layer map + equal-time A/B diff + Dual 3D Slicer/Vista

Tier 3: Minecraft 1.21.1 Bridge Plugin (depends on mic-native + mic-native-bridge)
└── crates/deeptime-mc-plugin   Multi-planet registry keyed by (save, dimension, generation), fallible MicNativeExecutor
                                (propagates inner/outer errors + governor::over_budget), memory::register budget owner,
                                pinned MNR1 palette + MNC1 tall chunk / multi-level LOD encoders, JNI entrypoints,
                                versioned C-ABI services (deeptime.planet, deeptime.dynamics, deeptime.sites,
                                deeptime.projection, deeptime.provinces; Tier 3 excludes wgpu per D-10)
```

---

## 4. Resolved Core Physics, Mega-Scale Realization & Systems Contracts

### 4.1 Numerics & Two Solver Engines (`deeptime-kernel`)
- **Engine 1 (Dual-Mesh SPD Energy Factory):** Cell-center quads + corner triangles into fixed-width stencil tables (9 interior, 8 corners): scalar Laplacian; Cartesian tangent-projected vector viscous operator (zero checkerboard nullspace, exact stress-divergence adjoint, positive basal drag `c_b > 0`, semi-implicit thickness stabilization on `div v`); residual-stabilized bending energy (`c_s * D * |r|^2 / h^4`). `LinearSolver` runs strictly under `Executor` with identical output across thread counts; GPU path at M7 is Tier 1/2 solve-only (assemble on CPU, solve on GPU, D-10).
- **Engine 2 (Conservative Ordered-Sweep Transport):** Vertex-streamfunction oriented edge fluxes (`sum outward Q = 0` to machine precision) for moisture, tracers, sediment, and Stommel gyres with **per-connected-basin Neumann closure** and tile enthalpy conservation across moving shorelines.

### 4.2 Physics Contracts (`deeptime-physics`)
- **Tectonics & Mantle:** Slab state `S(x)`, megathrust line strength (`~1e12 N/m`), slip-based crack-band damage, time-indexed `BoundaryState`, Day-1 Earth-now velocity check (NNR-MORVEL56) + coarsened PB2002 targets + kinematic fixture (solver choice pending D-01).
- **Flexure & Hydrology:** Material-frame `(D_op + K) dw = dq`, `h_mean = T_s - w + h_dyn`; single freshwater owner (`hydrology/`) with flotation-corrected glacio-eustasy; carrier relief `(D, phi_c)` relative to `h_mean`; antecedent canyon routing; sub-stepped FastScape+Yuan (`dt`-halving invariant); multi-link `f64` knickpoints; full-precision `Anchored` escarpment fronts.
- **Clocks & Two-Tier Climate:** (1) Tectonic velocity solves + CFL marker advection substeps; (2) Epoch climate backbone + per-step topography sweep; (3) Sub-stepped fluvial solver; (4) **Recent-Epoch Finisher** (final ~2 to 3 Myr at 5 to 20 kyr steps with La2004 orbital forcing, built in M2 with prescribed curves and fed by M3 climate).
- **Structure, Metamorphism & Minerals:** Chronological reference evaluator first; continuous invertible detachment ramps in `windowed.rs` (D-06); simultaneous `(P, T)` metamorphic transitions; stack-derived burial depths with separate irreversible removed mass; sub-grid structural petroleum traps + Darcy brine.

### 4.3 Mega-Scale Realization (`512k` to `2M+` Blocks), LOD & Live Overlay (`deeptime-synth`, `deeptime-live`)
- **Three Resolution / Bake Tiers (Same Code, Same `.dtplanet` Format, D-12):**
  - **Dev / Rapid Iteration (`N = 32` or `N = 64`):** Fast CPU runs (seconds to ~1 min target once measured in M0b) supporting any game circumference (`16k` to `2M+`) for rapid physics, Studio, and gameplay iteration.
  - **Standard / Singleplayer (`N = 128`):** ~72 km macro spacing, CPU bake, well suited for `64k` to `512k` worlds.
  - **Multiplayer / Mega-World Offline Bake (`N = 256` to `N = 512`, optional `wgpu` solver):** ~18 to 36 km macro spacing, 30 min to 8 hr unattended checkpointed/resumable bake producing one mmap-able `.dtplanet` artifact (`~100 MB` to `~2 GB`) serving `512k` to `4M+` block multiplayer worlds at constant `O(1)` memory per active region and world-size-independent chunk latency.
- **Hierarchical Cube-Face Spatial Index & Multi-Scale Mesoscale Bridge (D-12):** On a `2M` block world, one `N = 128` cell spans `~3,700` blocks (`230 x 230` chunks). Broad-phase feature lookup therefore uses a **per-cube-face hierarchical quadtree/BVH over displaced-support oriented footprints** (mmap-able in `.dtplanet`, `O(log K)` per chunk regardless of world circumference) instead of flat macro-cell buckets. Deterministic hierarchical mesoscale drainage/ridge refinement bridges the `18..72 km -> 10..40 m` gap without repetitive flat fBM noise.
- **Bit-Exact Cross-Platform Synthesis & Total `ScalePolicy` (D-03, D-07):** Every query uses `i64`/`f64` world coordinates shifted into chunk-local/feature-local origins and vendored IEEE math (zero platform `libm` or FMA contraction) so chunks generated months apart on different servers never form seams. `WorldProjection` supplies block-to-direction and its 2x2 Jacobian (fixing cylindrical aspect to `W x W/2` and supporting inflated-cube worlds cleanly). `ScalePolicy` declares rules for EVERY geometric class (wonders, bedding apparent dips, faults, channels, caves) pinned inside `Realization`.
- **Deep LOD Reduction Pyramid (Levels 0 to 14):** Level 0 block lattice at a pin is truth. Levels 1 through 14 (covering 1-block chunks through 8,192-block continental/orbital tiles for Distant Horizons and MIC's large-world/megastructure renderer) use declared reducers + vector feature generalizations tested against Level 0 within stated error bounds.
- **Immutable Base + Uncached Target-State Live Overlay:** `MaterialEvaluator` composes immutable cached base geology with cheap uncached target-state live overlays (`deeptime-live`). Chunk catch-up applies target state idempotently.

### 4.4 Multi-Era Extensibility Seams (D-11) & Observability
- **Five Zero-Bloat Extensibility Seams Locked at M0a:** (1) `PlanetBodyParams(t)` per epoch (evolving spin/day length, obliquity, solar luminosity, lunar tides, mass/radius, volatiles); (2) `SimEra` ordered pipeline chaining eras over `.dtrun` checkpoints (`AccretionHadean` -> `DeepTime` -> `RecentFinisher` -> `BiosphereEvolution` -> `PrehistoryCivilization` -> `LiveDynamics`); (3) open `FieldCatalog` & `Anchored` table registration with physical feedback laws (albedo, `S_c`, `f_bio`, density, heat, erodibility); (4) derived `ProvinceGraph` export (watersheds, harbors, passes, sea lanes, arable zones, mineral sites mapped through `WorldProjection`) preserving MPL-2.0 separation from AGPL consumers like `mic-rtsim`; (5) namespaced causal `EventLog` entries.
- **One Container, Three Profiles & Debugging Spine:** Self-describing content-addressed container (`run`, `planet`, `export`) with `u64` offsets, mmap-friendly blobs, embedded catalogs, and atomic manifest-last publication. Observability spine includes Run Identity hash, per-stage State-Hash Ledger, kernel Conservation Ledger, automatic Failure Bundles, columnar metrics, data-driven scorecards, and fork-from-checkpoint experiment manifests.

---

## 5. Phased Delivery Plan, Cutover & Parallel Lanes (Approved, D-09)

### 5.1 Clean Strangler Cutover From Existing Skeleton
1. Repair CI first (Nix dev shell, pinned `mic-native` checkout, `cargo fmt/clippy/test/deny`, shared-worker bench lane).
2. Introduce `deeptime-model`, `deeptime-format` container, and `deeptime-live`; port CLI, Studio, FFI, and `deeptime-mc-plugin` onto the read model + fixture planets so consumer tests stop simulating worlds.
3. Build `deeptime-kernel` and stage families alongside the walking skeleton; delete superseded skeleton modules (`lithosphere.rs`, `surface.rs`, `climate.rs`, noise-only `synth/lib.rs`, `ACTIVE_PLANET` singleton) as each milestone replaces them.

### 5.2 Parallelized Milestone Roadmap (M0a/M0b + Three Lanes + Standing Coupled Run)

After M0a completes, work runs across **three parallel lanes** joined by checked-in fixture planets and a **standing coupled run**:
- **Lane A (Physics):** M1 -> M2 -> M3 -> M4 -> M5 (each milestone ships its landforms all the way through to blocks and slicer verification).
- **Lane B (Realization, Live & Host):** Reference evaluator -> `WorldProjection`/`ScalePolicy`/14-level LODs -> `deeptime-live` -> hierarchical BVH + `ChunkGeologyProgram`/3D SDF -> `deeptime-ffi` + `deeptime-mc-plugin` + Java codec verification.
- **Lane C (Workbench, Observability & Calibration):** Store-mediated Studio, 58-layer Tier 1 kernels, A/B diff, dual 3D slicer/vista, experiment runner, fork-from-checkpoint sweeps, failure forensics UI.

| Milestone | Scope | Non-Negotiable Acceptance Gates |
|---|---|---|
| **M0a: CI, Contracts, Read Model & Walking Skeleton** | Working CI (Nix + pinned `mic-native`); `deeptime-model` (open catalogs, `PlanetBodyParams(t)`, `SimEra`, `ProvinceGraph` view, `PlanetView` pin, `PlanetSpec`/`RunConfig`/`Realization`); self-describing mmap-friendly atomic container + loadable `.dtplanet` + Tier 1 `RunDriver`; fallible `Executor` + keyed RNG + stable IDs + observability spine; redesigned C ABI & multi-planet `mic-native` services + JNI chunk entrypoint; `i64`/`f64` `WorldProjection` + `2M+` block precision tests; walking skeleton through all 5 consumers; checked-in fixtures (incl. 1 fantasy + 1 non-silicate) | **Gate #8 (Walking-Skeleton & Integration Specimen):** Interrupt a two-age moving-contact/destroyed-site fixture run on both sides of manifest commit, reopen in a fresh process, resume to matching hashes, and verify identical base + overlay output across CLI, Studio (map/slicer/vista), a linked C binary, AND Java `ChunkColumnCodec` at both `64k` and `2M` block circumferences; verify `MicNativeExecutor` fails cleanly on inner spawn refusal; verify thread-count determinism & state-hash bisection |
| **M0b: Numerics, Frame Carriers & Flexure Gates** (parallel with M0a) | Fix `mesh.rs` handedness + dual-mesh SPD energy factory + `LinearSolver` (MG-PCG vs sparse Cholesky under `Executor`) + conservative sweep transport; `Carrier`/`Anchored` stores & single advection kernel; `ColumnModel` + material-frame deflection flexure `(D_op+K)dw=dq` | **Gates #1-#7:** (1) Vector viscous symmetry `1e-12`, 3-rotation-only kernel, 2nd-order convergence incl. corners; (2) `1e4..1e6` solver benchmark under `Executor` (1 vs N threads bit-exact); (3) Stiff plateau monotonic relaxation at `dt=0.33, 2 Myr`; (4) Stabilized bending symbol vs `|k|^4` + corner L-inf + 3 km Kelvin peak/moat within 15% + 1 km erosion >=90%; (5) Rigid rotation through cube corner: `<1 m` elevation noise, `<1e-12` volume error; (6) Reference vs accelerated synthetic 200-overlap fixture parity; (7) Per-stage time/allocation/RSS ledger measured on shared worker at `N=64, 128` + memory scaling check at `N=256, 512` (D-05, D-12) |
| **M1: Tectonics & Mantle** | Tectonic solver (D-01) + `S(x)` slab state + `BoundaryState` + thermal lithosphere + delamination + Stern-Scholl trench ledger + Hoggard `h_dyn` + plumes/LIPs + kinematic fixture | Day-1 Earth-now solve matches NNR-MORVEL56 velocities; 6-seed Earth ensemble matches coarsened PB2002 boundary mix & tectonic observables (prescribed climate/erosion); Mars=stagnant, Venus=episodic; twin `N=64/128` convergence; standing coupled run green |
| **M2: Hydrology, Relief, Knickpoints, Landforms & Finisher Clock** | Transactional water/flexure coupling, flotation-corrected glacio-eustasy, sub-grid Kelvin moats, Priority-Flood + lakes/playas, carrier relief `(D, phi_c)`, sub-stepped FastScape+Yuan, multi-link `f64` knickpoints, anchored escarpments, branching river/delta/meander/fan descriptors, volcanoes/impacts/karst/glaciers/reefs/megafloods, **Recent-Epoch kyr Finisher clock** | Zero double-loading; `dt`-halving fluvial invariance; analytic migrating knickpoint + seam capture + 50 m/Myr scarp precision; Wonder fixtures verified through to blocks in 3D slicer; finisher workload measured in `bench`; non-silicate/fantasy fixture green |
| **M3: Two-Tier Climate, Per-Basin Gyres, Carbon & Full Closed Loop** | Epoch 2D seasonal EBM + per-basin vertex-streamfunction gyres + Walin overturning + implicit carbon-silicate ledger (`1e-9` closure) + per-step topography sweep + La2004 forcing into M2 finisher + coupled satellite RGB & USGS provinces | Two-basin strait-opening test, tile-enthalpy conservation, present-day Earth relief climate fixture; **first full closed-loop M1-M3 Earth scorecard** (incl. hypsometry); kyr finisher produces drowned fjords, Darwin atolls, fast waterfalls & Scablands |
| **M4: Chronological 3D Structure, Detachment Ramps & Metamorphism** | Continuous detachment-ramp `windowed.rs` (D-06), chronological reference evaluator + hierarchical displaced-support BVH/quadtree, unified age-ordered event list, simultaneous `(P, T)` metamorphism + Jaeger aureoles | Fault-displaced older ore lens across cube seam matches slow reference 100% (both sides of unconformities & detachment ramps, across reloaded historical keyframes); zero granite basement keels |
| **M5: Temporal Mineral Systems, Geothermal & `WonderRegistry`** | Temporal ore genesis with stack-derived depths & non-regrowing removed mass, 5-role mineral causal links, EASY%Ro + sub-grid trap fill-and-spill petroleum, MVT/SEDEX Darcy brine, gossans, geothermal travertine, `WonderRegistry` & `ProvinceGraph` views | Ensemble survival vs Kesler-Wilkinson; simultaneous P-T & unequal-duration oil-kitchen tests; historical "Why here?" causal chains verified after carrier resampling, erosion & restart |
| **M6: Compiled `ChunkGeologyProgram`, 3D SDF, 14-Level LODs & Live Dynamics** | Compiled interval-first `ChunkGeologyProgram`, mesoscale drainage/ridge refinement, certified mixed-box 3D SDF, 14-level LOD reducer verification (Level 0 through Level 14 for `2M+` worlds), `deeptime-live` overlay parity & idempotent catch-up, Studio full 58-layer + Dual 3D Slicer/Vista + forensics UI | Exact base & overlay parity between `DTVA` v2 slicer and Java-decoded `MNC1` chunks across 80 sections at `64k`, `512k`, and `2M+` block circumferences; LOD error envelope verified across levels 0-14; measured per-core p50/p95/p99 chunk latency + live daily overlay bytes & latency under concurrent load |
| **M7: Mega-World `N=256/512` Bakes, `wgpu` Solver, Exoplanets & Qualification** | Full exoplanet/fantasy presets, explicit `--compute gpu` Tier 1/2 solver path for `N=256/512` offline mega-world bakes (30m-8h budget) with CPU parity, cross-platform synthesis bit-exactness verification (D-07), optional external offline Wonders seed-selection CLI wrapper (D-02), `mic-climate`/`mic-rtsim` migration handoff | Full CI matrix + multi-seed Earth, Mars, Venus, Europa & fantasy ensembles + verified `N=256/512` checkpointed mega-world bake serving a `2M+` block world; clean-checkout build, C ABI link test, relocated mmap reopen, and host plugin ledger signed off |

---

## 6. Pending Founder Decision

Only **D-01** remains open (recorded in [docs/DECISIONS.md](DECISIONS.md)):
- **D-01 (M1 Tectonic Formulation):** *(Recommended)* Continuum viscoplastic thin sheet (`S(x)` slab state + megathrust strength + slip damage + Day-1 real-Earth velocity check + kinematic fixture unblocking M2-M6, with clean Option B pivot behind `TectonicState` if needed). *Alternative:* SHELLS-style discrete-fault / semi-kinematic plates.
