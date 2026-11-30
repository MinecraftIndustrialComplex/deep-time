# Deep Time V2 Master Architecture & Implementation Plan (Rev 2.4, Frozen Pre-M0 Baseline)

> **Status:** All Founder Decisions **D-01 through D-13 Confirmed** in [docs/DECISIONS.md](DECISIONS.md). Ready to execute M0a & M0b in parallel.
> **Authority:** This document is the single normative architecture specification for Deep Time V2. [docs/ARCHITECTURE.md](ARCHITECTURE.md) and [docs/HANDOFF.md](HANDOFF.md) are superseded where they disagree and will be brought in sync after M0a.
> **License:** MPL-2.0.
> **V1 Reference Archive:** Git tag `v1.0-archive` (read-only reference; ~217,000 LOC core).
> **Peer-Reviewed Specifications:** [docs/science/01-tectonics-and-mantle.md](science/01-tectonics-and-mantle.md) through [docs/science/07-numerics-cubedsphere-sdf-gpu.md](science/07-numerics-cubedsphere-sdf-gpu.md) (7,857 lines, 658 unique DOIs indexed in [docs/science/BIBLIOGRAPHY.md](science/BIBLIOGRAPHY.md)).
> **Independent Adversarial Reviews:**
> - Round 1 (Physics & Numerics): [fable-5-2-architecture-review.md](reviews/fable-5-2-architecture-review.md) and [astra-xhigh-architecture-review.md](reviews/astra-xhigh-architecture-review.md).
> - Round 2 (High-Level Systems & Delivery): [fable-5-2-round2-high-level-architecture.md](reviews/fable-5-2-round2-high-level-architecture.md) and [astra-xhigh-round2-high-level-architecture.md](reviews/astra-xhigh-round2-high-level-architecture.md).

---

## 1. Mission, Scope & Ecosystem Role

Deep Time V2 is an engine-agnostic, first-principles planetary geology, climate, geomorphology, and live-dynamics engine written in pure Rust. Full product scope is locked:

1. **Higher physical accuracy than V1:** continuum viscoplastic tectonics (D-01), full-tensor variable-Te elastic flexure, thermal-compositional isostasy, trench sediment/erosion budget, coupled 2D seasonal climate + per-basin ocean gyres + orographic moisture + implicit carbon-silicate + Milankovitch cycles, continuous-ramp detachment Biot 3D structural geology, and temporal mineral systems with real burial/exhumation survival.
2. **Emergent Natural Wonders (zero prefab stamping, default no-guarantee pure emergence):** Grand Canyon, Niagara/Victoria/Angel Falls, Tepuis/Monument Valley/Great Escarpments, Guilin/Ha Long Bay tower karst & cenotes, Yosemite granite monoliths, Zhangjiajie sandstone pillars, Giant's Causeway columnar basalt & lava tubes, Norwegian/Patagonian fjords, Channeled Scablands megafloods, Darwinian coral atolls, Salar de Uyuni salt flats, Yellowstone/Pamukkale travertine terraces. Optional guarantee runs only as an explicit external offline seed-selection wrapper outside the simulation (D-02).
3. **Standalone Tier 1 + Scientific Workbench Tier 2 + Orbis / Minecraft Tier 3 (D-13):**
   - Clean responsibility boundary with **Orbis** (`mods/orbis`, MPL-2.0, `Head ∘ Stamps ∘ Base(epoch)` + `Dressings`):
     - **Deep Time V2 owns:** `Base(epoch)` bit-exact procedural geology & surface/subsurface synthesis (running identically on BOTH server chunk fill and client-side **Planetarium** GPU far-field rendering!), `Dressings` (`deeptime-live` seasonal snow/ice/ash/fallout + ~50 KB GPU cubemap snapshots), per-column geophysical interior depth profiles (`moho`, `LAB`, `CMB`, `ICB`, `T(r)`, `P(r)`, `g(r)`, hardness, melt fraction), coarse supercruise heightfield bounds, `deeptime-ffi` C11 ABI, and the 58-layer Scientific Workbench + dual 3D inspector (`DTVA` v2 slicer + vista).
     - **Orbis owns:** `Stamps` (post-generation craters, megaprojects, unloaded `mic-rtsim` quarries/colonies), `Head` (touched Anvil chunks only; pristine chunks & mirrors unsaved), `Snapshots` (section-level CAS rollback), the One-Canonical-Copy + Folded-Access + `BandBlockEntities` + Create seam engine, and the client Planetarium far-field GPU renderer (retiring Distant Horizons on Orbis worlds).
4. **Live post-generation planetary dynamics:** fast seasonal sea-ice/snowpack cycles, stratospheric aerosols, wind-advected fallout/ash tracers, and solar-flux megaproject forcing in an isolated overlay (`deeptime-live`) decoupled from base geology.
5. **Mega-Scale World Support (`512k` to `2M+` Blocks Circumference) + Rapid Dev Iteration (D-12):** Designed from M0a for multiplayer worlds of `512k` to `1M` blocks and well above `2M` blocks (`i64`/`f64` coordinates, hierarchical cube-face BVH, 14-level LOD pyramid, mmap-able `.dtplanet` artifacts, and 3 explicit bake tiers spanning rapid dev iteration up to 30 min to 8 hr unattended mega-world bakes).
6. **Multi-Era & Future-Simulation Extensibility (D-11):** First-class structural seams (`SimEra` pipeline, time-evolving `PlanetBodyParams(t)`, open `FieldCatalog`/`Anchored` registration, namespaced causal events, and derived `ProvinceGraph` export) so future simulations (early accretion/moon collisions, plant/grass biosphere spread, macro-evolution/fossils, pre-gameplay civilization history, and live `mic-rtsim` political/economic sims) plug in as clean sibling crates without modifying core internals.

---

## 2. Seven Hard Structural Invariants (Anti-V1 Discipline)

We budget **persistent state fields, free calibrated parameters, cross-module reads, and switches** (enforced by catalog metadata, crate boundaries, and CI checks rather than raw LOC):

1. **One native spherical mesh (`CubedSphere`, `N = 2^k * m`, supporting `N = 32, 48, 64, 96, 128, 256, 512`)** with fixed-width stencil tables (9 interior, 8 corners), `u32` cell/carrier indices, `u64` archive offsets, explicit right-handed tangent basis (`east = radial x north`), and defined conservative restriction to live dynamics for every supported `N`.
2. **Strict Frame-of-Reference Ownership & Open Catalog-Registered Columns (D-08, D-11):**
   - `Carrier`: Lagrangian SoA core columns (`f64` unit positions, area `a`, volumes `V_*`, strata stack with truncation pointer) plus stage-registered columns (age, `L`, damage, `F`, `ln Te`, simultaneous `(P, T)` assemblages, relative relief `(D, phi_c)`, extension/fantasy/future-sim channels) moved by ONE generic advection + basis-transport kernel.
   - `Anchored`: Per-kind typed tables sharing a common header table (`stable_id`, `kind`, `f64` pos, tangent basis/azimuth, birth/death time, oriented footprint reach, host carrier ancestry) and ONE transport/consumption kernel. Domain-specific provenance links live on their owning record tables.
   - `GeoField`: Mantle, geographic, climate, and future-era fields (`delta_T_m`, `h_dyn`, slab state `S`, plumes, climate backbone, ocean basins, sea level).
   - `Derived` (reconstructible vs warm-carried): Purely derived views (`h_A`, `h_mean`, `CellHypsometry`, hierarchical spatial BVH, `WonderRegistry`, `ProvinceGraph`, synth features) are memoized on demand by input digest; any carried state feeding the next accepted step (previous drainage graph, warm climate state, tracked boundary IDs) is explicitly checkpointed so resume is bit-identical.
3. **Zero Switch Graveyards:** Close every optional formulation to ONE canonical implementation before writing its milestone. Delete superseded skeleton modules cleanly via the strangler cutover (Section 5.1) rather than gating them behind flags.
4. **One `ColumnModel` & Single Derived Elevation / Interior Depth Profile:** One pure `ColumnModel` maps explicit column inputs (including preset/extension material-law channels) to `(rho(z), T(z), P(z), g(z), hardness(z), melt(z), moho, LAB, CMB, ICB, load q, solid thickness T_s, h_A, Gamma, integrated strength, Te, heat flow)`. Elevation is strictly `h_mean = T_s - w + h_dyn` (`h_dyn` outside Airy and flexure). Subsurface depths derive strictly from host stratigraphic stacks.
5. **No Automatic Rules or Silent Fallbacks Across ALL Three Tiers (D-04):** Zero in-run CO2 steering, zero glacial buzzsaw hard elevation caps, zero automatic solver switching, zero silent GPU-to-CPU or serial executor fallbacks, zero fabricated default planets, and zero silent rock/preset/tracer/stone substitutions. Every numeric bound is classified in the parameter registry as physical law, numerical stability bound (CFL / semi-implicit), or founder-approved policy. Explicit errors produce a Failure Bundle.
6. **Transactional Accepted-Time Epochs, Typed Stage DAG, `SimEra` Pipeline & Keyed Determinism (D-07, D-11):** Runs execute an ordered sequence of `SimEra` phases over epoch-indexed `PlanetBodyParams(t)` (day length, obliquity, eccentricity, solar luminosity, lunar tidal heat, mass/radius, volatile budget). Every stage declares its catalog reads (with explicit time index), single writer ownership, clocks, conservation budgets, and deterministic merge order. All randomness comes from keyed counter-RNG streams `(seed, stream, canonical_key, epoch)`; all record IDs are deterministic content/key-derived stable IDs; causal event kinds are namespaced (`tectonics.*`, `climate.*`, `mineral.*`, open to future eras).
7. **Product-First Consumer Boundary, Explicit Pins & `i64`/`f64` Mega-World Precision (D-07, D-12, D-13):** Consumers never borrow mutable simulator state. Every query across CLI, Studio, C FFI, Orbis server chunks, and Orbis client Planetarium takes an explicit immutable pin `PlanetView = (planet_content_hash, realization_id, catalog_digest, overlay_epoch)`, computes all world/sphere projections in `i64`/`f64` shifted to chunk-local/feature-local origins before any `f32` math, uses vendored cross-platform bit-exact IEEE math (zero platform `libm`/FMA contraction), guarantees isometry-equivariant synthesis across rotated seam bands, and composes immutable cached base geology with uncached target-state live overlays.

---

## 3. Crate & Module Architecture (Approved Re-Draw, D-08)

Tier 1 separates read model, storage codecs, simulation kernel, physics stages, live overlay, and realization so the compiler enforces the stage DAG and consumers (including Orbis Minecraft clients!) never link the simulator:

```
Tier 1: Pure Rust Scientific Engine (zero Minecraft, zero mic-native, strict SI on S^2)
├── crates/deeptime-noddy       Loop3D inverse-kinematic geology + continuous detachment-ramp windowed.rs (D-06)
├── crates/deeptime-model       Immutable ReadModel (incl. per-column interior moho/LAB/CMB/ICB profiles),
│                               open FieldCatalog, validated interned MaterialCatalog, PlanetSpec /
│                               PlanetBodyParams(t) / RunConfig / Realization (incl. VerticalBudget & SO(3)
│                               cube orientation), SimEra descriptors, stable IDs, namespaced EventLog types,
│                               PlanetView pin, ProvinceGraph export view, Layer kernels (58), Error taxonomy, Observer
├── crates/deeptime-format      One self-describing content-addressed container with 4 profiles:
│                               `run` (history + checkpoints), `planet` (full server mmap-able read model),
│                               `planet-client` (slim content-addressed sync bundle for Orbis Planetarium),
│                               `export` (portable GIS/archive); u64 offsets, atomic manifest-last commit, DTVA v2
├── crates/deeptime-kernel      CubedSphere (N=32..512, right-handed basis), dual-mesh SPD energy factory +
│                               LinearSolver (MG-PCG / sparse Cholesky under Executor), conservative sweep
│                               transport, Carrier & Anchored stores, ColumnModel, keyed RNG, fallible Executor,
│                               transactional Scheduler, State-Hash/Conservation Ledgers, FailureBundle, RunDriver
├── crates/deeptime-physics     Feature-isolated stage crates (compiler-enforced DAG; future sim eras plug alongside):
│   ├── mantle & tectonics      1D/2D mantle, h_dyn, slab state S(x), continuum viscoplastic sheet (D-01),
│   │                           megathrust strength, slip damage, BoundaryState, kinematic fixture
│   ├── flexure & hydrology     Residual-stabilized SPD tensor bending, (D_op+K)dw=dq, glacio-eustasy, Priority-Flood,
│   │                           lakes/playas, relief (D, phi_c), sub-stepped FastScape+Yuan, multi-link knickpoints,
│   │                           escarpment fronts, glaciers/fjords, megafloods, Recent-Epoch kyr Finisher clock
│   ├── climate & landforms     Two-tier climate (epoch EBM + per-basin gyres + Walin + implicit carbon + La2004;
│   │                           per-step lapse/LFPM+Smith-Barstad/evap/runoff/ELA), volcanoes, impacts, karst, reefs, domes
│   └── structure & minerals    Chronological reference evaluator, detachment folds, faults, unconformities, plutons,
│                               simultaneous P-T metamorphism, temporal mineral systems, 5-role provenance, WonderRegistry
├── crates/deeptime-core        Thin run assembly: data-driven presets -> SimEra pipeline + Ocean-Aligned SO(3)
│                               Orientation Optimizer + RunDriver + ExperimentRunner
├── crates/deeptime-live        Isolated daily PlanetDynamics (overlay-only snapshot, ~few hundred KB/day,
│                               Semtner sea ice/snow, Toon/Robock aerosols, conservative CFL tracers, solar forcing)
│                               + ~50 KB GPU cubemap texture snapshot export for Orbis Planetarium
├── crates/deeptime-synth       i64/f64 WorldProjection (CubeCrossNet 4s x 3s, EquatorialStrip, Cylindrical) +
│                               total ScalePolicy (D-03) + arbitrary VerticalBudget (80..191+ sections or multi-shell
│                               (shell_level, r)), mmap-able hierarchical cube-face displaced-support BVH/quadtree (D-12),
│                               compiled ChunkGeologyProgram (deep SingleValue interval fast-skip), certified 3D SDF,
│                               14-level LOD reducer contract + coarse Sky-supercruise heightfield bounds,
│                               isometry-equivariant seam synthesis, bit-exact cross-platform IEEE math (D-07),
│                               shared MaterialEvaluator (immutable base + uncached target-state overlay), VoxelSink
└── crates/deeptime-ffi         Versioned C11 ABI (size-prefixed structs, explicit planet/job/snapshot handles,
                                catalog-id queries, status+message, realization arg, projection fn) + Python test binding

Tier 2: Standalone Scientific Tooling (zero Minecraft)
├── crates/deeptime-cli         run, resume, export, pack-client, bench (per-stage time/allocation/RSS ledger,
│                               fork-from-checkpoint experiments, multi-seed Earth scorecards as data, twin N=64/128,
│                               state-hash bisection), inspect
└── crates/deeptime-studio      Read-only viewer over Tier 1 run stores (spawns CLI child processes for runs; no shared sim locks),
                                priority/cancellable tile & DTVA v2 stream queue, generated API schema, modular frontend build,
                                loopback-only default (no CORS *), 58-layer map + equal-time A/B diff + Dual 3D Slicer/Vista

Tier 3: Minecraft 1.21.1 / Orbis Bridge Plugin (depends on mic-native + mic-native-bridge)
└── crates/deeptime-mc-plugin   Multi-planet registry keyed by (save, dimension, generation), fallible MicNativeExecutor
                                (propagates inner/outer errors + governor::over_budget), memory::register budget owner,
                                pinned MNR1 palette + MNC1 variable-height chunk / Planetarium LOD / supercruise-bounds
                                encoders (usable on both server & client!), JNI entrypoints, versioned C-ABI services
                                (deeptime.planet, deeptime.dynamics, deeptime.sites, deeptime.projection,
                                deeptime.provinces, deeptime.interior; Tier 3 excludes wgpu per D-10)
```

---

## 4. Resolved Core Physics, Orbis Realization & Systems Contracts

### 4.1 Numerics & Two Solver Engines (`deeptime-kernel`)
- **Engine 1 (Dual-Mesh SPD Energy Factory):** Cell-center quads + corner triangles into fixed-width stencil tables (9 interior, 8 corners): scalar Laplacian; Cartesian tangent-projected vector viscous operator (zero checkerboard nullspace, exact stress-divergence adjoint, positive basal drag `c_b > 0`, semi-implicit thickness stabilization on `div v`); residual-stabilized bending energy (`c_s * D * |r|^2 / h^4`). `LinearSolver` runs strictly under `Executor` with identical output across thread counts; GPU path at M7 is Tier 1/2 solve-only (assemble on CPU, solve on GPU, D-10).
- **Engine 2 (Conservative Ordered-Sweep Transport):** Vertex-streamfunction oriented edge fluxes (`sum outward Q = 0` to machine precision) for moisture, tracers, sediment, and Stommel gyres with **per-connected-basin Neumann closure** and tile enthalpy conservation across moving shorelines.

### 4.2 Physics Contracts (`deeptime-physics`)
- **Tectonics & Mantle (D-01):** Continuum viscoplastic thin sheet with mantle-frame slab state `S(x)`, megathrust line strength (`~1e12 N/m`), slip-based crack-band damage, time-indexed `BoundaryState`, Day-1 Earth-now velocity check (NNR-MORVEL56) + coarsened PB2002 targets + kinematic fixture (Option B discrete-fault hybrid isolated behind the same `TectonicState` seam if ever needed).
- **Flexure & Hydrology:** Material-frame `(D_op + K) dw = dq`, `h_mean = T_s - w + h_dyn`; single freshwater owner (`hydrology/`) with flotation-corrected glacio-eustasy; carrier relief `(D, phi_c)` relative to `h_mean`; antecedent canyon routing; sub-stepped FastScape+Yuan (`dt`-halving invariant); multi-link `f64` knickpoints; full-precision `Anchored` escarpment fronts.
- **Clocks & Two-Tier Climate:** (1) Tectonic velocity solves + CFL marker advection substeps; (2) Epoch climate backbone + per-step topography sweep; (3) Sub-stepped fluvial solver; (4) **Recent-Epoch Finisher** (final ~2 to 3 Myr at 5 to 20 kyr steps with La2004 orbital forcing, built in M2 with prescribed curves and fed by M3 climate).
- **Structure, Metamorphism & Minerals:** Chronological reference evaluator first; continuous invertible detachment ramps in `windowed.rs` (D-06); simultaneous `(P, T)` metamorphic transitions; stack-derived burial depths with separate irreversible removed mass; sub-grid structural petroleum traps + Darcy brine.

### 4.3 Mega-Scale Realization (`512k` to `2M+` Blocks) & Orbis Integration (`deeptime-synth`, `deeptime-live`)
- **Three Resolution / Bake Tiers (Same Code, Same `.dtplanet` Format, D-12):**
  - **Dev / Rapid Iteration (`N = 32` or `N = 64`):** Fast CPU runs supporting any circumference (`16k` to `2M+`).
  - **Standard / Singleplayer (`N = 128`, ~72 km cells):** Minutes on CPU (`64k` to `512k` worlds).
  - **Multiplayer / Mega-World Offline Bake (`N = 256` to `N = 512`, ~18 to 36 km cells, optional Tier 1/2 `wgpu` solver):** 30 min to 8 hr unattended checkpointed/resumable bake producing one mmap-able `.dtplanet` artifact (`~100 MB` to `~2 GB`) plus a compact `planet-client` bundle for Orbis clients.
- **First-Class Orbis Projections & Ocean-Aligned Orientation (D-13):**
  - `WorldProjection` implements **`CubeCrossNetProjection` (`4s x 3s`)** (matching Orbis's 1-Level cube cross-net and MPL-2.0 `Glued`/`CellIsometry` algebra) and **`EquatorialStripProjection`** (Orbis Era 1 belt / O'Neill strip) alongside corrected `W x W/2` cylindrical.
  - Finalization runs a deterministic **`SO(3)` Ocean-Aligned Orientation Optimizer** that rotates the cubed-sphere so the 7 glued seam edges and 8 `CORNER_KEEP_OUT = 2` cube corners sit in ocean or polar ice whenever possible, storing the rotation in `Realization`.
  - Chunk/band synthesis is **100% isometry-equivariant** under `0/90/180/270 deg` turns so Orbis's mirrored band chunks match canonical blocks exactly.
- **Arbitrary Vertical Budget & Geophysical Interior Queries (D-13):**
  - `VerticalBudget` inside `Realization` parameterizes `(min_y, max_y, sea_level_y, depth_mapping)` with ZERO hardcoded 80-section / `-256..1023` assumptions, seamlessly supporting Orbis's **191-section Single Tall Radial Column (`-2032..+1023`)** as well as multi-shell `(shell_level, r)` queries (`S0/S1/S2`).
  - `deeptime.interior` & `MaterialEvaluator` expose per-column `moho`, `LAB`, `CMB`, `ICB`, `T(r)`, `P(r)`, `g(r)`, rock hardness, and melt fraction for Create drill hazards, while `ChunkGeologyProgram` fast-skips uniform deep mantle/core sections into 3-byte `SingleValue` `MNC1` blocks.
- **Hierarchical Cube-Face BVH, Mesoscale Bridge, 14-Level Planetarium LODs & Supercruise Bounds (D-12, D-13):**
  - Per-cube-face mmap-able displaced-support quadtree/BVH (`O(log K)` per chunk regardless of circumference) + deterministic mesoscale drainage/ridge refinement.
  - Level 0 block lattice at a pin is truth; Levels 1 through 14 feed **Orbis's client-side Planetarium GPU renderer** directly (with DH as temporary scaffolding only) using bit-exact cross-platform IEEE math so client far terrain matches server chunks to the exact block.
  - Fast zero-allocation `query_surface_bounds(pin, face, u_range, v_range) -> (min_y, max_y)` supports Orbis's void `Sky` supercruise collision without loading full 3D chunks.
- **Immutable Base + Uncached Target-State Live Overlay (`Dressings`):** `MaterialEvaluator` composes cached base geology with uncached `deeptime-live` overlays; `deeptime-live` publishes ~50 KB packed cubemap snapshots (`snow, sea_ice, ash, fallout, magma_glow`) for Orbis Planetarium shaders. Post-gen terrain edits live strictly in Orbis's `Stamps`, eliminating dual terrain-edit stores.

### 4.4 Multi-Era Extensibility Seams (D-11) & Observability
- **Five Zero-Bloat Extensibility Seams Locked at M0a:** (1) `PlanetBodyParams(t)` per epoch; (2) ordered `SimEra` pipeline chaining eras over `.dtrun` checkpoints; (3) open `FieldCatalog` & `Anchored` table registration with physical feedback hooks; (4) derived `ProvinceGraph` export preserving MPL-2.0 separation from AGPL consumers like `mic-rtsim`; (5) namespaced causal `EventLog` entries.
- **One Container, Four Profiles & Debugging Spine:** Self-describing content-addressed container (`run`, `planet`, `planet-client`, `export`) with `u64` offsets, mmap-friendly blobs, embedded catalogs, and atomic manifest-last publication. Observability spine includes Run Identity hash, per-stage State-Hash Ledger, kernel Conservation Ledger, automatic Failure Bundles, columnar metrics, data-driven scorecards, and fork-from-checkpoint experiment manifests.

---

## 5. Phased Delivery Plan, Cutover & Parallel Lanes (Approved, D-09)

### 5.1 Clean Strangler Cutover From Existing Skeleton
1. Repair CI first (Nix dev shell, pinned `mic-native` checkout, `cargo fmt/clippy/test/deny`, shared-worker bench lane) and fix `mic-native`'s `MinecraftSectionSink.java` (fast `SingleValue`/`Paletted` bulk fill + remove silent `Blocks.STONE` fallback per D-04).
2. Introduce `deeptime-model`, `deeptime-format` container, and `deeptime-live`; port CLI, Studio, FFI, and `deeptime-mc-plugin` onto the read model + fixture planets so consumer tests stop simulating worlds.
3. Build `deeptime-kernel` and stage families alongside the walking skeleton; delete superseded skeleton modules (`lithosphere.rs`, `surface.rs`, `climate.rs`, noise-only `synth/lib.rs`, `ACTIVE_PLANET` singleton) as each milestone replaces them.

### 5.2 Parallelized Milestone Roadmap (M0a/M0b + Three Lanes + Standing Coupled Run)

After M0a completes, work runs across **three parallel lanes** joined by checked-in fixture planets and a **standing coupled run**:
- **Lane A (Physics):** M1 -> M2 -> M3 -> M4 -> M5 (each milestone ships its landforms all the way through to blocks and slicer verification).
- **Lane B (Realization, Orbis Bridge & Live):** Reference evaluator -> `CubeCrossNet`/`EquatorialStrip`/`ScalePolicy`/14-level Planetarium LODs -> `deeptime-live` + 50 KB GPU cubemaps -> hierarchical BVH + variable-height `ChunkGeologyProgram`/3D SDF -> `deeptime-ffi` + `deeptime-mc-plugin` + Java codec verification.
- **Lane C (Workbench, Observability & Calibration):** Store-mediated Studio, 58-layer Tier 1 kernels, A/B diff, dual 3D slicer/vista, experiment runner, fork-from-checkpoint sweeps, failure forensics UI.

| Milestone | Scope | Non-Negotiable Acceptance Gates |
|---|---|---|
| **M0a: CI, Contracts, Read Model & Walking Skeleton** | Working CI (Nix + pinned `mic-native`); `MinecraftSectionSink.java` bulk-fill/no-silent-fallback fix; `deeptime-model` (open catalogs, interior profiles, `PlanetBodyParams(t)`, `SimEra`, `ProvinceGraph`, `PlanetView`, `PlanetSpec`/`RunConfig`/`Realization` w/ `VerticalBudget`); self-describing mmap-friendly atomic container (`run`, `planet`, `planet-client`, `export`) + `RunDriver`; fallible `Executor` + keyed RNG + stable IDs + observability spine; redesigned C ABI & multi-planet `mic-native` services + JNI chunk entrypoint; `i64`/`f64` `CubeCrossNet` + `EquatorialStrip` + `Cylindrical` projections; walking skeleton through all 5 consumers; checked-in fixtures (incl. 1 fantasy + 1 non-silicate) | **Gate #8 (Walking-Skeleton & Integration Specimen):** Interrupt a two-age moving-contact/destroyed-site fixture run on both sides of manifest commit, reopen in a fresh process, resume to matching hashes, and verify identical base + overlay output across CLI, Studio (map/slicer/vista), a linked C binary, AND Java `ChunkColumnCodec` at both `64k` (`80` sections) and `2M` (`191` sections `-2032..+1023`, `4s x 3s` cross-net + rotated seam band isometry test); verify `MicNativeExecutor` fails cleanly on inner spawn refusal; verify thread-count determinism & state-hash bisection |
| **M0b: Numerics, Frame Carriers & Flexure Gates** (parallel with M0a) | Fix `mesh.rs` handedness + dual-mesh SPD energy factory + `LinearSolver` (MG-PCG vs sparse Cholesky under `Executor`) + conservative sweep transport; `Carrier`/`Anchored` stores & single advection kernel; `ColumnModel` (with interior profiles) + material-frame deflection flexure `(D_op+K)dw=dq` | **Gates #1-#7:** (1) Vector viscous symmetry `1e-12`, 3-rotation-only kernel, 2nd-order convergence incl. corners; (2) `1e4..1e6` solver benchmark under `Executor` (1 vs N threads bit-exact); (3) Stiff plateau monotonic relaxation at `dt=0.33, 2 Myr`; (4) Stabilized bending symbol vs `|k|^4` + corner L-inf + 3 km Kelvin peak/moat within 15% + 1 km erosion >=90%; (5) Rigid rotation through cube corner: `<1 m` elevation noise, `<1e-12` volume error; (6) Reference vs accelerated synthetic 200-overlap fixture parity; (7) Per-stage time/allocation/RSS ledger measured on shared worker at `N=64, 128` + memory scaling check at `N=256, 512` (D-05, D-12) |
| **M1: Continuum Viscoplastic Tectonics, `S(x)` & Mantle** | Continuum viscoplastic sheet (D-01) + `S(x)` slab state + megathrust strength + slip damage + `BoundaryState` + thermal lithosphere + delamination + Stern-Scholl trench ledger + Hoggard `h_dyn` + plumes/LIPs + kinematic fixture | Day-1 Earth-now solve matches NNR-MORVEL56 velocities; 6-seed Earth ensemble matches coarsened PB2002 boundary mix & tectonic observables (prescribed climate/erosion); Mars=stagnant, Venus=episodic; twin `N=64/128` convergence; standing coupled run green |
| **M2: Hydrology, Relief, Knickpoints, Landforms & Finisher Clock** | Transactional water/flexure coupling, flotation-corrected glacio-eustasy, sub-grid Kelvin moats, Priority-Flood + lakes/playas, carrier relief `(D, phi_c)`, sub-stepped FastScape+Yuan, multi-link `f64` knickpoints, anchored escarpments, branching river/delta/meander/fan descriptors, volcanoes/impacts/karst/glaciers/reefs/megafloods, **Recent-Epoch kyr Finisher clock** | Zero double-loading; `dt`-halving fluvial invariance; analytic migrating knickpoint + seam capture + 50 m/Myr scarp precision; Wonder fixtures verified through to blocks in 3D slicer; finisher workload measured in `bench`; non-silicate/fantasy fixture green |
| **M3: Two-Tier Climate, Per-Basin Gyres, Carbon & Full Closed Loop** | Epoch 2D seasonal EBM + per-basin vertex-streamfunction gyres + Walin overturning + implicit carbon-silicate ledger (`1e-9` closure) + per-step topography sweep + La2004 forcing into M2 finisher + coupled satellite RGB & USGS provinces | Two-basin strait-opening test, tile-enthalpy conservation, present-day Earth relief climate fixture; **first full closed-loop M1-M3 Earth scorecard** (incl. hypsometry); kyr finisher produces drowned fjords, Darwin atolls, fast waterfalls & Scablands |
| **M4: Chronological 3D Structure, Detachment Ramps & Metamorphism** | Continuous detachment-ramp `windowed.rs` (D-06), chronological reference evaluator + hierarchical displaced-support BVH/quadtree, unified age-ordered event list, simultaneous `(P, T)` metamorphism + Jaeger aureoles | Fault-displaced older ore lens across cube seam matches slow reference 100% (both sides of unconformities & detachment ramps, across reloaded historical keyframes); zero granite basement keels |
| **M5: Temporal Mineral Systems, Geothermal & `WonderRegistry`** | Temporal ore genesis with stack-derived depths & non-regrowing removed mass, 5-role mineral causal links, EASY%Ro + sub-grid trap fill-and-spill petroleum, MVT/SEDEX Darcy brine, gossans, geothermal travertine, `WonderRegistry`, `ProvinceGraph`, & `SO(3)` Ocean-Aligned Orientation Optimizer | Ensemble survival vs Kesler-Wilkinson; simultaneous P-T & unequal-duration oil-kitchen tests; historical "Why here?" causal chains verified after carrier resampling, erosion & restart; ocean-aligned orientation verified on 6-seed Earth ensemble |
| **M6: Compiled `ChunkGeologyProgram`, 3D SDF, 14-Level Planetarium LODs & Live Dynamics** | Compiled interval-first `ChunkGeologyProgram` (deep `SingleValue` core/mantle fast-skip), mesoscale drainage/ridge refinement, certified mixed-box 3D SDF, 14-level Planetarium LOD reducer + supercruise `query_surface_bounds`, `deeptime-live` overlay parity + ~50 KB GPU cubemap snapshots + idempotent catch-up, Studio full 58-layer + Dual 3D Slicer/Vista + forensics UI | Exact base & overlay parity between `DTVA` v2 slicer, client `planet-client` Planetarium synthesis, and Java-decoded `MNC1` chunks across both 80-section and 191-section (`-2032..+1023`) worlds at `64k`, `512k`, and `2M+` circumferences (including rotated `4s x 3s` seam bands); LOD error envelope verified levels 0-14; measured chunk latency & live cubemap bytes under load |
| **M7: Mega-World `N=256/512` Bakes, `wgpu` Solver, Exoplanets & Qualification** | Full exoplanet/fantasy presets, explicit `--compute gpu` Tier 1/2 solver path for `N=256/512` offline mega-world bakes (30m-8h budget) with CPU parity, cross-platform synthesis bit-exactness verification (D-07), optional external offline Wonders seed-selection CLI wrapper (D-02), Orbis/`mic-climate`/`mic-rtsim` integration sign-off | Full CI matrix + multi-seed Earth, Mars, Venus, Europa & fantasy ensembles + verified `N=256/512` checkpointed mega-world bake + slim `planet-client` bundle serving a `2M+` block Orbis world; clean-checkout build, C ABI link test, relocated mmap reopen, and host plugin ledger signed off |
