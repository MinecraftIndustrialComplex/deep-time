# Deep Time V2 Master Architecture & Implementation Plan (Rev 2.2, Post Round 2 Review)

> **Status:** Normative Architecture Blueprint (Post Round 1 Physics/Numerics Review + Post Round 2 High-Level Systems Review).
> **Authority:** This document is the single normative architecture specification for Deep Time V2. [docs/ARCHITECTURE.md](ARCHITECTURE.md) and [docs/HANDOFF.md](HANDOFF.md) are superseded where they disagree and will be brought in sync after M0a. Founder decisions are logged with dates in [docs/DECISIONS.md](DECISIONS.md).
> **License:** MPL-2.0.
> **V1 Reference Archive:** Git tag `v1.0-archive` (read-only reference; ~217,000 LOC core).
> **Peer-Reviewed Specifications:** [docs/science/01-tectonics-and-mantle.md](science/01-tectonics-and-mantle.md) through [docs/science/07-numerics-cubedsphere-sdf-gpu.md](science/07-numerics-cubedsphere-sdf-gpu.md) (7,857 lines, 658 unique DOIs indexed in [docs/science/BIBLIOGRAPHY.md](science/BIBLIOGRAPHY.md)).
> **Independent Adversarial Reviews:**
> - Round 1 (Physics & Numerics): [fable-5-2-architecture-review.md](reviews/fable-5-2-architecture-review.md) and [astra-xhigh-architecture-review.md](reviews/astra-xhigh-architecture-review.md).
> - Round 2 (High-Level Systems & Delivery): [fable-5-2-round2-high-level-architecture.md](reviews/fable-5-2-round2-high-level-architecture.md) and [astra-xhigh-round2-high-level-architecture.md](reviews/astra-xhigh-round2-high-level-architecture.md).

---

## 1. Mission, Scope & What Two Rounds of Adversarial Review Changed

Deep Time V2 is an engine-agnostic, first-principles planetary geology, climate, geomorphology, and live-dynamics engine written in pure Rust. Full product scope is locked:

1. **Higher physical accuracy than V1:** continuum viscoplastic tectonics, full-tensor variable-Te elastic flexure, thermal-compositional isostasy, trench sediment/erosion budget, coupled 2D seasonal climate + per-basin ocean gyres + orographic moisture + implicit carbon-silicate + Milankovitch cycles, continuous-ramp detachment Biot 3D structural geology, and temporal mineral systems with real burial/exhumation survival.
2. **Emergent Natural Wonders (zero prefab stamping, default no-guarantee pure emergence):** Grand Canyon, Niagara/Victoria/Angel Falls, Tepuis/Monument Valley/Great Escarpments, Guilin/Ha Long Bay tower karst & cenotes, Yosemite granite monoliths, Zhangjiajie sandstone pillars, Giant's Causeway columnar basalt & lava tubes, Norwegian/Patagonian fjords, Channeled Scablands megafloods, Darwinian coral atolls, Salar de Uyuni salt flats, Yellowstone/Pamukkale travertine terraces. Optional guarantee runs only as an explicit external offline seed-selection wrapper outside the simulation (Decision D-02).
3. **Standalone pure-Rust Tier 1 + Scientific Workbench Tier 2 + Tall Minecraft Tier 3:** `deeptime-ffi` C11 ABI, 58-layer Scientific Workbench with equal-time A/B split comparison, disk-persisted content-addressed `.dtrun`/`.dtplanet` archives, dual 3D inspector (`DTVA` v2 block/strata/ore slicer + in-game landscape vista), and `deeptime-mc-plugin` tall Minecraft chunks (`y = -256..1023`, sea level `y = 128`) + Distant Horizons LODs via `mic-native-bridge`.
4. **Live post-generation planetary dynamics:** fast seasonal sea-ice/snowpack cycles, stratospheric aerosols, wind-advected fallout/ash tracers, and solar-flux megaproject forcing in an isolated overlay decoupled from base geology.

### Architectural Fixes Absorbed Across Both Review Rounds

- **Round 1 (Physics & Numerics):** Compile-time frame contract (`Carrier`, `Anchored<T>`, `GeoField`, `Derived`) + area/volume carriers; material-frame deflection flexure `(D_op + K) dw = dq` from one `ColumnModel`; closed subduction (`S(x)` slab state + megathrust strength + slip damage + single `BoundaryState`); dual-mesh SPD energy operator factory + semi-implicit thickness stabilization + conservative vertex-streamfunction transport with per-basin Neumann closure; transactional clocks + two-tier climate + recent-epoch kyr finisher + multi-link `f64` knickpoints; chronological reference evaluator + continuous detachment ramps (`windowed.rs`) + displaced-support index + compiled `ChunkGeologyProgram`.
- **Round 2 (High-Level Systems & Delivery):**
  1. **Published Immutable Read Model & Split Live Overlay:** Separate producer (`deeptime-core`/`kernel`/`physics`) from published product (`deeptime-model`) and live overlay (`deeptime-live`). Every consumer query takes an explicit immutable pin `PlanetView = (planet_content_hash, realization_id, catalog_digest, overlay_epoch)` under a reader lease; daily live steps publish a small overlay (hundreds of KB), never cloning base geology; per-planet registry replaces process-wide singletons so chunks and services never diverge.
  2. **Typed Field & Material Catalogs (Anti-God-Object):** One schema catalog in `deeptime-model` defines field IDs, dtypes, SI units, frame classes, advection/split/merge rules, diff/resample semantics, and owning stages. Carriers hold core columns + registered domain columns; `Anchored` uses per-kind tables sharing one header table; material catalogs validate on load, intern stable namespaced keys, and embed into artifacts (zero silent index-0 fallback).
  3. **One Self-Describing Container & Tier 1 Run Driver:** Unify archive/checkpoint/export onto one content-addressed container with three profiles (`run`, `planet`, `export`), atomic manifest-last publication (objects written and flushed before manifest swap), and one Tier 1 `RunDriver` (`step(budget)`, `checkpoint`, `resume`, `cancel`, observer sink). `.dtplanet` is loadable from day one; background Minecraft generation uses the exact same checkpoint/resume engine with zero Studio dependency.
  4. **Fallible, Yield-Aware `Executor` & Zero Boundary Fallbacks:** Replace unused `Executor::par_range` with fallible scoped execution covering 4 deterministic patterns (map, fixed-order reduction, level-sweep, ordered scatter-merge) + cooperative cancel/yield tokens (`mic-native::governor::over_budget`), propagating both inner and outer host errors. Extend Invariant 5 across ALL 3 tiers (eliminating all 9 silent boundary substitutions in plugin/FFI/synth).
  5. **Observability, Forensics & Experiment Spine:** Keyed counter-RNG streams `(seed, stream, canonical_key, epoch)` + stable deterministic record IDs + Run Identity hash + per-stage State-Hash Ledger (mechanical bisection to first divergent `(epoch, stage, field)`) + kernel Conservation Ledger + automatic Failure Bundles on divergence/NaN/error + columnar per-epoch metrics + data-driven scorecards + fork-from-checkpoint experiment manifests.
  6. **LOD Reduction Contract & Base-vs-Overlay Split:** Level 0 block lattice at a pin is truth; coarser LODs (DH, vista, tiles) are declared reducers + vector feature generalizations tested against Level 0. `MaterialEvaluator` composes immutable cacheable base material with cheap uncached target-state live overlays (making chunk catch-up idempotent and preventing daily cache invalidation).
  7. **Walking-Skeleton Delivery Order & Working CI at M0 Entry:** Fix CI before M0 (Nix shell + pinned `mic-native` + `fmt/clippy/test/deny` + worker bench lane). Split M0 into parallel **M0a (Contracts, CI & Walking Skeleton through all 5 consumers including Java `ChunkColumnCodec`)** and **M0b (Numerics & Flexure Gates)**, followed by 3 parallel lanes joined by checked-in fixture planets and a standing coupled run from M0 onward. Move the finisher clock into M2. Studio runs simulations as child CLI processes over the run store (no shared locks, no `CORS: *`).

---

## 2. Seven Hard Structural Invariants (Anti-V1 Discipline)

We budget **persistent state fields, free calibrated parameters, cross-module reads, and switches** (enforced by catalog metadata, crate boundaries, and CI checks rather than raw LOC):

1. **One native spherical mesh (`CubedSphere`, `N = 2^k * m`, supporting `N = 32, 48, 64, 96, 128`)** with fixed-width stencil tables (9 interior, 8 corners) and explicit right-handed tangent basis (`east = radial x north`), plus defined conservative restriction to live dynamics for every supported `N` (including `N = 48, 96`).
2. **Strict Frame-of-Reference Ownership & Catalog-Registered Columns:**
   - `Carrier`: Lagrangian SoA core columns (`f64` unit positions, area `a`, volumes `V_*`, strata stack with truncation pointer) plus stage-registered columns (age, `L`, damage, `F`, `ln Te`, simultaneous `(P, T)` assemblages, relative relief `(D, phi_c)`, extension/fantasy channels) moved by ONE generic advection + basis-transport kernel.
   - `Anchored`: Per-kind typed tables sharing a common header table (`stable_id`, `kind`, `f64` pos, tangent basis/azimuth, birth/death time, oriented footprint reach, host carrier ancestry) and ONE transport/consumption kernel. Mineral provenance roles live on mineral records, not as empty slots on unrelated landforms.
   - `GeoField`: Mantle, geographic, and climate fields (`delta_T_m`, `h_dyn`, slab state `S`, plumes, climate backbone, ocean basins, sea level).
   - `Derived` (reconstructible vs warm-carried): Purely derived views (`h_A`, `h_mean`, `CellHypsometry`, compiled spatial index, `WonderRegistry`, synth features) are memoized on demand by input digest; any multi-step carried state that feeds the next accepted step (previous drainage graph, warm climate state, tracked boundary IDs) is explicitly checkpointed so resume is bit-identical.
3. **Zero Switch Graveyards:** Close every optional formulation to ONE canonical implementation before writing its milestone. Delete superseded skeleton modules cleanly via the strangler cutover (Section 5.1) rather than gating them behind flags.
4. **One `ColumnModel` & Single Derived Elevation / Depth:** One pure `ColumnModel` maps explicit column inputs (including preset material-law extension channels) to `(rho(z), T(z), load q, solid thickness T_s, h_A, Gamma, integrated strength, Te, heat flow)`. Elevation is strictly `h_mean = T_s - w + h_dyn` (`h_dyn` outside Airy and flexure). Subsurface depths derive strictly from host stratigraphic stacks.
5. **No Automatic Rules or Silent Fallbacks Across ALL Three Tiers (Decision D-04):** Zero in-run CO2 steering, zero glacial buzzsaw hard elevation caps, zero automatic solver switching, zero silent GPU-to-CPU or serial executor fallbacks, zero fabricated default planets, and zero silent rock/preset/tracer substitutions. Every numeric bound is classified in the parameter registry as physical law, numerical stability bound (CFL / semi-implicit), or founder-approved policy. Explicit errors produce a Failure Bundle instead of silently substituting bad data.
6. **Transactional Accepted-Time Epochs, Typed Stage DAG & Keyed Determinism:** Every stage declares its catalog reads (with explicit time index: previous accepted, current trial, or prescribed forcing), single writer ownership, clocks, conservation budgets, and deterministic merge order. Coupled loops (water/flexure) run as pure trials inside one coupled stage against a frozen baseline. All randomness comes from keyed counter-RNG streams `(seed, stream, canonical_key, epoch)`; all record IDs are deterministic content/key-derived stable IDs (never `len + 1`).
7. **Product-First Consumer Boundary & Explicit Query Pins:** Consumers never borrow mutable simulator state. Every query across CLI, Studio, C FFI, Distant Horizons, and Minecraft takes an explicit immutable pin `(planet_content_hash, realization_id, catalog_digest, overlay_epoch)` and composes immutable cached base geology with uncached target-state live overlays.

---

## 3. Crate & Module Architecture (Three Tiers, Clean Seams)

Pending founder confirmation of Decision D-08 (recommended re-draw below), Tier 1 separates read model, storage codecs, simulation kernel, physics stages, live overlay, and realization so the compiler enforces the DAG and consumers never link the simulator:

```
Tier 1: Pure Rust Scientific Engine (zero Minecraft, zero mic-native, strict SI on S^2)
├── crates/deeptime-noddy       Loop3D inverse-kinematic geology + continuous detachment-ramp windowed.rs (D-06)
├── crates/deeptime-model       Immutable ReadModel, FieldCatalog, MaterialCatalog (validated & interned),
│                               PlanetSpec / RunConfig / Realization, stable IDs, PlanetView pin,
│                               Layer kernels (58 derived layers), Error taxonomy, Observer sink
├── crates/deeptime-format      One self-describing content-addressed container (profiles: run, planet, export),
│                               atomic manifest-last commit, mmap-friendly blobs, DTVA v2 voxel codec (zero domain types)
├── crates/deeptime-kernel      CubedSphere (N=2^k*m, right-handed basis), dual-mesh SPD energy factory +
│                               LinearSolver (MG-PCG / sparse Cholesky under Executor), conservative sweep
│                               transport, Carrier & Anchored stores, ColumnModel, keyed RNG, fallible Executor,
│                               transactional Scheduler, State-Hash/Conservation Ledgers, FailureBundle, RunDriver
├── crates/deeptime-physics     Stage crates / feature-isolated stage families (enforcing DAG edges at compile time):
│   ├── mantle & tectonics      1D/2D mantle, h_dyn, slab state S(x), viscoplastic sheet (semi-implicit thickness,
│   │                           positive basal drag, megathrust strength, slip damage), BoundaryState, kinematic fixture
│   ├── flexure & hydrology     Residual-stabilized SPD tensor bending, (D_op+K)dw=dq, glacio-eustasy, Priority-Flood,
│   │                           lakes/playas, relief (D, phi_c), sub-stepped FastScape+Yuan, multi-link knickpoints,
│   │                           escarpment fronts, glaciers/fjords, megafloods, Recent-Epoch kyr Finisher clock
│   ├── climate & landforms     Two-tier climate (epoch EBM + per-basin gyres + Walin + implicit carbon + La2004;
│   │                           per-step lapse/LFPM+Smith-Barstad/evap/runoff/ELA), volcanoes, impacts, karst, reefs, domes
│   └── structure & minerals    Chronological reference evaluator, detachment folds, faults, unconformities, plutons,
│                               simultaneous P-T metamorphism, temporal mineral systems, 5-role provenance, WonderRegistry
├── crates/deeptime-core        Thin run assembly: data-driven presets -> stage pipeline + RunDriver + ExperimentRunner
├── crates/deeptime-live        Isolated daily PlanetDynamics (overlay-only snapshot, ~few hundred KB/day,
│                               Semtner sea ice/snow, Toon/Robock aerosols, conservative CFL tracers, solar forcing)
├── crates/deeptime-synth       WorldProjection + total ScalePolicy, displaced-support index, compiled ChunkGeologyProgram
│                               (interval-first fill), certified mixed-box 3D SDF, LOD reducer contract,
│                               shared MaterialEvaluator (immutable base + uncached target-state overlay), VoxelSink
└── crates/deeptime-ffi         Versioned C11 ABI (size-prefixed structs, explicit planet/job/snapshot handles,
                                catalog-id queries, status+message, realization arg, projection fn) + Python test binding

Tier 2: Standalone Scientific Tooling (zero Minecraft)
├── crates/deeptime-cli         run, resume, export, bench (per-stage time/allocation/RSS ledger, fork-from-checkpoint
│                               experiments, multi-seed Earth scorecards as data, twin N=64/128, state-hash bisection), inspect
└── crates/deeptime-studio      Read-only viewer over Tier 1 run stores (spawns CLI child processes for runs; no shared sim locks),
                                priority/cancellable tile & DTVA v2 stream queue, generated API schema, loopback-only default
                                (no CORS *), 58-layer map + equal-time A/B diff + Dual 3D Slicer/Vista + failure forensics UI

Tier 3: Minecraft 1.21.1 Bridge Plugin (depends on mic-native + mic-native-bridge)
└── crates/deeptime-mc-plugin   Multi-planet registry keyed by (save, dimension, generation), fallible MicNativeExecutor
                                (propagates inner/outer errors + governor::over_budget), memory::register budget owner,
                                pinned MNR1 palette + MNC1 tall chunk / DH LOD encoders, JNI entrypoints,
                                versioned C-ABI services (deeptime.planet, deeptime.dynamics, deeptime.sites + projection)
```

---

## 4. Resolved Core Physics, Query & Systems Contracts

### 4.1 Numerics & Two Solver Engines (`deeptime-kernel`)
- **Engine 1 (Dual-Mesh SPD Energy Factory):** Cell-center quads + corner triangles into fixed-width stencil tables (9 interior, 8 corners): scalar Laplacian; Cartesian tangent-projected vector viscous operator (zero checkerboard nullspace, exact stress-divergence adjoint, positive basal drag `c_b > 0`, semi-implicit thickness stabilization `dt * rho_c * g * (1 - rho_c/rho_m) * H^2` on `div v`); residual-stabilized bending energy (`c_s * D * |r|^2 / h^4`). `LinearSolver` runs strictly under `Executor` with identical output across thread counts (device boundary at M7 is solve-only: assemble on CPU, solve on GPU).
- **Engine 2 (Conservative Ordered-Sweep Transport):** Vertex-streamfunction oriented edge fluxes (`sum outward Q = 0` to machine precision) for moisture, tracers, sediment, and Stommel gyres with **per-connected-basin Neumann closure** and tile enthalpy conservation across moving shorelines.

### 4.2 Physics Contracts (`deeptime-physics`)
- **Tectonics & Mantle:** Slab state `S(x)` drives pull, polarity, persistence, break-off, arc line, back-arc heating, and cold mantle downwelling from one equation; megathrust line strength (`~1e12 N/m`) replaces `lambda_r`/`r_ocean`; slip-based crack-band damage; one time-indexed `BoundaryState` contract; Day-1 Earth-now velocity test (NNR-MORVEL56) + coarsened PB2002 targets + kinematic test fixture.
- **Flexure & Hydrology:** Material-frame `(D_op + K) dw = dq`, `h_mean = T_s - w + h_dyn`; single freshwater owner (`hydrology/`) with flotation-corrected glacio-eustasy; carrier relief `(D, phi_c)` relative to `h_mean` with one profile closure; antecedent canyon routing on previous graph first; sub-stepped FastScape+Yuan (`dt`-halving invariant); multi-link `f64` knickpoints with single height ownership; full-precision `Anchored` escarpment fronts.
- **Clocks & Two-Tier Climate:** (1) Tectonic velocity solves + CFL marker advection substeps; (2) Epoch climate backbone (2D seasonal EBM, per-basin ocean gyres, Walin overturning, implicit carbon-silicate ledger) + per-step topography sweep (lapse, LFPM+Smith-Barstad moisture, evap, runoff, ELA); (3) Sub-stepped fluvial solver; (4) **Recent-Epoch Finisher** (final ~2 to 3 Myr at 5 to 20 kyr steps with La2004 orbital forcing, built in M2 with prescribed curves and fed by M3 climate) where Niagara waterfalls, Scablands megafloods, drowned fjords, Darwinian atolls, and travertine emerge.
- **Structure, Metamorphism & Minerals:** Chronological reference evaluator first (unconformity checks before undo, typed channels `[host, intrusion, alteration_facies, ore, causal_ids]`); continuous invertible detachment ramps in `windowed.rs` (D-06); simultaneous `(P, T)` metamorphic transitions; stack-derived burial depths with separate irreversible removed mass; sub-grid structural petroleum traps + Darcy brine.

### 4.3 Multi-Consumer Realization, LOD & Live Overlay (`deeptime-synth`, `deeptime-live`)
- **Explicit Pin & Two-Layer Evaluation:** Every query pins `(planet_content_hash, realization_id, catalog_digest, overlay_epoch)`. `MaterialEvaluator` evaluates **immutable base geology** (cached per pin + region/chunk) composed with **cheap uncached target-state live overlay** (snow, sea ice, temperature, fallout). Chunk catch-up applies target state for `overlay_epoch` idempotently rather than replaying diffs.
- **Total `ScalePolicy` & `WorldProjection`:** All Tier 1 records stay strictly SI on `S^2` (no `minecraft_tall()` in Tier 1). `WorldProjection` supplies block-to-direction and its 2x2 Jacobian (fixing `cylindrical_to_dir` to `W x W/2`, enabling future inflated-cube worlds cleanly, and publishing projection in the `mic-native` service table so `mic-climate`/`mic-rtsim` never reimplement it). `ScalePolicy` declares rules for EVERY geometric class (wonders, strata/apparent dips, faults, channels, caves).
- **LOD Reduction Contract:** Level 0 block lattice at a pin is truth. Coarser LODs (Distant Horizons columns, Studio vista, zoom tiles) use declared reducers + vector feature generalizations tested against Level 0 within stated bounds, with canonical noise phase invariant across chunk/tile/seam borders.
- **Compiled Fast Path (`ChunkGeologyProgram`):** Displaced-support oriented footprints across full chunk bounds + depth interval; compiled interval-first fill across all 80 sections; certified height + warp bounds for mixed-box 3D SDF; shared `MaterialEvaluator` feeding both `DTVA` v2 slicer and `MNC1` chunk encoder.

### 4.4 Observability, Forensics, Storage & Calibration
- **One Container, Three Profiles (`deeptime-format`):** Self-describing content-addressed blobs with embedded catalogs; atomic manifest-last publication (write blobs -> fsync -> atomic manifest rename) so crashes never expose half-written saves; profiles for `run` (history + checkpoints + ledgers + metrics), `planet` (published single-epoch immutable read model, mmap-friendly), and `export` (portable self-contained bundle). Explicit checkpoint cadence and user-invoked retention.
- **Debugging Spine (`deeptime-kernel`, `deeptime-cli`, `deeptime-studio`):**
  - Run Identity hash over build, parameters, catalogs, `PlanetSpec`, `RunConfig`, seed, platform, CPU features, thread count, and solver.
  - Per-stage State-Hash Ledger (mechanical bisection to first divergent `(epoch, stage, field)`).
  - Kernel Conservation Ledger (rock volume, water, carbon, energy, area checked at commit).
  - Automatic Failure Bundle on any divergence, NaN, or budget error (frozen baseline ref, failing stage inputs, residuals, offending cells, replay CLI command).
  - Experiment manifests + content-addressed run cache + **fork from checkpoint** (sweeping late-stage parameters from the last unaffected checkpoint) + three CI regression tiers (per-commit state-hash checks, per-commit stage fixtures, nightly worker ensembles against data-driven scorecards).

---

## 5. Phased Delivery Plan, Cutover & Parallel Lanes

### 5.1 Clean Strangler Cutover From Existing Skeleton (Zero Long-Lived Dual Engines)
1. Repair CI first (Nix dev shell, pinned `mic-native` checkout, `cargo fmt/clippy/test/deny`, separate shared-worker bench lane).
2. Introduce `deeptime-model`, `deeptime-format` container, and `deeptime-live`; port CLI, Studio, FFI, and `deeptime-mc-plugin` onto the read model + fixture planets so consumer tests stop simulating worlds.
3. Build `deeptime-kernel` and stage families alongside the walking skeleton; delete superseded skeleton modules (`lithosphere.rs`, `surface.rs`, `climate.rs`, noise-only `synth/lib.rs`, `ACTIVE_PLANET` singleton) as each milestone replaces them (zero flags, zero dead code).

### 5.2 Parallelized Milestone Roadmap (M0a/M0b + Three Lanes + Standing Coupled Run)

After M0a completes, work runs across **three parallel lanes** joined by checked-in fixture planets and a **standing coupled run** (with fixture providers standing in for unbuilt stages, deleted as real stages arrive):
- **Lane A (Physics):** M1 -> M2 -> M3 -> M4 -> M5 (each milestone ships its landforms all the way through to blocks and slicer verification).
- **Lane B (Realization, Live & Host):** Reference evaluator -> `WorldProjection`/`ScalePolicy`/LODs -> `deeptime-live` -> `ChunkGeologyProgram`/3D SDF -> `deeptime-ffi` + `deeptime-mc-plugin` + Java codec verification.
- **Lane C (Workbench, Observability & Calibration):** Store-mediated Studio, 58-layer Tier 1 kernels, A/B diff, dual 3D slicer/vista, experiment runner, fork-from-checkpoint sweeps, failure forensics UI.

| Milestone | Scope | Non-Negotiable Acceptance Gates |
|---|---|---|
| **M0a: CI, Contracts, Read Model & Walking Skeleton** | Working CI (Nix + pinned `mic-native`); `deeptime-model` (field/material catalogs, `PlanetView` pin, `PlanetSpec`/`RunConfig`/`Realization`, extension channel slot); self-describing atomic container + loadable `.dtplanet` + Tier 1 `RunDriver`; fallible `Executor` + keyed RNG + stable IDs + observability spine (state-hash/conservation ledgers, Failure Bundle); redesigned C ABI & multi-planet `mic-native` service registry + JNI chunk entrypoint; walking skeleton through all 5 consumers; checked-in fixture planets (incl. 1 fantasy channel + 1 non-silicate fixture); `bench` per-stage time/allocation/RSS ledger | **Walking-Skeleton & Integration Gate (Gate #8):** Interrupt a two-age moving-contact/destroyed-site fixture run on both sides of manifest commit, reopen in a fresh process with no warm cache, resume to matching hashes, and verify identical base + overlay material output across CLI, Studio (map/slicer/vista), a linked C binary, AND Java `ChunkColumnCodec`; verify `MicNativeExecutor` fails cleanly on inner spawn refusal without silent fallback; verify thread-count determinism & automated state-hash bisection |
| **M0b: Numerics, Frame Carriers & Flexure Gates** (parallel with M0a) | Fix `mesh.rs` handedness + dual-mesh SPD energy factory + `LinearSolver` (MG-PCG vs sparse Cholesky benchmarked under `Executor`) + conservative sweep transport; `Carrier`/`Anchored` stores & single advection kernel; `ColumnModel` + material-frame deflection flexure `(D_op+K)dw=dq` | **7 Hard Numerics Gates (Gates #1-#7):** (1) Vector viscous symmetry `1e-12`, 3-rotation-only kernel, 2nd-order convergence incl. corners; (2) High-contrast `1e4..1e6` solver benchmark under `Executor` (1 vs N threads bit-exact); (3) Stiff thick plateau monotonic relaxation at `dt=0.33, 2 Myr`; (4) Stabilized bending symbol vs `|k|^4` + corner L-inf + 3 km load Kelvin peak/moat within 15% + 1 km erosion lowers cell >=90%; (5) Rigid rotation through cube corner: `<1 m` elevation noise, `<1e-12` volume error; (6) Reference vs accelerated synthetic 200-overlap fixture parity; (7) Per-stage time, per-owner allocation & RSS ledger measured on shared worker (sets provisional `N=64/128` budgets, D-05) |
| **M1: Continuum Viscoplastic Tectonics, `S(x)` & Mantle** | Thin-sheet viscoplastic solver + `S(x)` slab state + megathrust trench strength + slip damage + time-indexed `BoundaryState` + thermal lithosphere + delamination + Stern-Scholl trench ledger + Hoggard `h_dyn` + plumes/LIPs + kinematic fixture | Day-1 Earth-now solve matches NNR-MORVEL56 velocities; 6-seed Earth ensemble matches coarsened PB2002 boundary mix & tectonic observables (with prescribed climate/erosion fixtures; hypsometry deferred to M3 closed loop); Mars=stagnant, Venus=episodic; twin `N=64/128` convergence; standing coupled run green |
| **M2: Transactional Hydrology, Relief, Knickpoints, Landforms & Finisher Clock** | Transactional water/flexure coupling, flotation-corrected glacio-eustasy, sub-grid Kelvin moats, Priority-Flood + water-balance lakes/playas, carrier relief `(D, phi_c)`, sub-stepped FastScape+Yuan, multi-link `f64` knickpoints, anchored escarpments, branching river/delta/meander/fan descriptors, volcanoes/impacts/karst/glaciers/reefs/megafloods, **Recent-Epoch kyr Finisher clock** (prescribed sea-level/climate curve until M3) | Zero double-loading; `dt`-halving fluvial `K_f` invariance; analytic migrating knickpoint + seam capture + 50 m/Myr scarp precision; fixture tests for Grand Canyon, Niagara, Tepui, Atoll, Volcano, Salt Flat verified all the way through to blocks in the 3D slicer; finisher workload measured in `bench`; non-silicate/fantasy fixture green |
| **M3: Two-Tier Climate, Per-Basin Gyres, Implicit Carbon & Full Closed Loop** | Epoch 2D seasonal EBM + per-basin vertex-streamfunction gyres + Walin overturning + implicit carbon-silicate ledger (`1e-9` closure, zero CO2 steering) + per-step topography sweep (lapse, LFPM+Smith-Barstad moisture, Priestley-Taylor evap, ELA) + La2004 forcing into M2 finisher + coupled satellite RGB & USGS provinces | Two-basin strait-opening test, tile-enthalpy conservation across moving shorelines, present-day Earth relief climate fixture (Gulf Stream + Atacama + polar ice); **first full closed-loop M1-M3 Earth scorecard** (incl. hypsometry) evaluated as data; kyr finisher produces drowned fjords, Darwin atolls, fast waterfalls & Scablands |
| **M4: Chronological 3D Structure, Detachment Ramps & Simultaneous P-T Metamorphism** | Continuous detachment-ramp `windowed.rs` (D-06), full chronological reference evaluator + displaced-support index, unified age-ordered event list, simultaneous `(P, T)` metamorphism + Jaeger aureoles | Fault-displaced older ore lens across cube seam matches slow reference 100% (both sides of unconformities & detachment ramps, across historical keyframes reloaded from `.dtrun`); zero granite basement keels |
| **M5: Temporal Mineral Systems, Geothermal & `WonderRegistry`** | Temporal ore genesis with stack-derived depths & non-regrowing removed mass, 5-role mineral causal links, EASY%Ro + sub-grid trap fill-and-spill petroleum, MVT/SEDEX Darcy brine, gossans, geothermal travertine, `WonderRegistry` view | Ensemble survival checked against Kesler-Wilkinson; simultaneous P-T & unequal-duration oil-kitchen tests; historical "Why here?" causal chains verified after carrier resampling, site erosion & restart |
| **M6: Compiled `ChunkGeologyProgram`, Bounded 3D SDF, LOD Parity & Live Dynamics** | Compiled interval-first `ChunkGeologyProgram`, certified mixed-box 3D SDF (overhangs, plunge pools, caves, cenotes, karst, lava tubes), LOD reducer verification (Level 0 vs DH/vista/tiles), `deeptime-live` overlay parity & idempotent chunk catch-up, Studio full 58-layer + Dual 3D Slicer/Vista + failure forensics UI | Exact base & overlay parity between `DTVA` v2 slicer and Java-decoded `MNC1` chunks across all 80 sections (empty ocean, dipping strata, karst over ore, dense orogen, seam/corner); LOD error envelope verified; measured per-core p50/p95/p99 chunk latency + live daily overlay bytes & latency under concurrent load |
| **M7: Full Exoplanet/Fantasy Presets, Optional `wgpu` Solver & Release Qualification** | Full exoplanet/fantasy presets, explicit `--compute gpu` solver path (`N>=256`, Tier 1/2 feature-gated) with CPU parity, cross-platform synthesis bit-exactness verification, optional external offline Wonders seed-selection CLI wrapper (D-02), `mic-climate`/`mic-rtsim` migration handoff | Full CI matrix + multi-seed Earth, Mars, Venus, Europa & fantasy ensemble reports published; clean-checkout build, C ABI link test, relocated archive reopen, and host plugin integration ledger signed off |

---

## 6. Cross-Spec Contradictions & Systems Gaps Resolved

All 34 contradictions from Round 1 Fable, 12 from Round 1 Astra, 32 missing contracts from Round 2 Fable, and 12 from Round 2 Astra are locked to one canonical contract in Sections 2 through 5 above (full traceability in `docs/reviews/*.md`).

---

## 7. Open Founder Decisions Before Starting M0a/M0b

Confirmed decisions (**D-02** configurable Wonders guarantee default off, **D-04** zero auto-rules / explicit failures, **D-05** empirical M0 runtime budgets, **D-06** `.dtplanet` v3 + `windowed.rs` detachment ramps) are logged in [docs/DECISIONS.md](DECISIONS.md). Six architectural decisions remain for your confirmation (recommended option first):

1. **D-01 (M1 Tectonic Formulation):** **(Recommended)** Continuum viscoplastic thin sheet with `S(x)` slab state, megathrust strength, slip damage, Day-1 Earth-now velocity check, and a kinematic fixture unblocking M2-M6. *Alternative:* SHELLS-style discrete-fault / semi-kinematic plates.
2. **D-03 (Total `ScalePolicy` for Wonders, Strata Dips & Geometry Classes):** **(Recommended)** Evaluate local wonders in an isotropic game-block chart via `WorldProjection` + `ScalePolicy` AND declare explicit vertical-exaggeration rules per geometric class (wonders, bedding dips, faults, channels, caves) inside a pinned `Realization`, keeping all Tier 1 data strictly SI on `S^2`. *Alternative:* Push spherical SI shapes directly through the cylindrical map (accepting 2x to 4x polar stretch and 45 to 72 deg apparent dips).
3. **D-07 (Planet Identity, Determinism Tiers & World Compatibility):** **(Recommended)** A world save pins `(planet_content_hash, realization_version)` and never re-simulates from seed (offline D-02 seed-selection ships an artifact or platform-locked recipe). Simulation is bit-reproducible per build/platform class across thread counts; chunk synthesis (`deeptime-synth`) is bit-exact across ALL platforms (no platform `libm`/FMA contraction); block-changing realization updates are versioned so existing worlds stay on their pinned version until opted in. *Alternative:* Seed-only identity requiring bit-identical 500 Myr simulation across all OS/CPUs and engine versions.
4. **D-08 (Crate Re-Draw & Redesigning Unconsumed ABIs Before M0):** **(Recommended)** Re-draw Tier 1 around `deeptime-model`, `deeptime-format`, `deeptime-kernel`, `deeptime-physics`, `deeptime-core`, `deeptime-live`, `deeptime-synth`, `deeptime-ffi` (Section 3) AND break/redesign both `deeptime.h` and the three `mic-native` service tables now (while zero external mods call them) to add `planet_id`/generation leases, size-prefixed structs, status messages, catalog-id queries, and projection lookup. *Alternative:* Keep the current 8 crates and preserve v1 ABI shapes alongside v2.
5. **D-09 (Walking-Skeleton Roadmap Re-Order & Early Extension Seam):** **(Recommended)** Split M0 into parallel M0a (CI, contracts, walking skeleton through CLI + Studio + C ABI + Java `ChunkColumnCodec`) and M0b (numerics gates), run 3 parallel lanes + a standing coupled run from M0 onward, move the finisher clock to M2, and test 1 fantasy channel + 1 non-silicate preset in M0/M2. *Alternative:* Keep sequential M0-M7 order with consumers integrated at M6/M7.
6. **D-10 (Operational Governance: World Entry, Preemption, Memory/Disk Limits, GPU Scope & Studio Stack):** **(Recommended)**
   - **World entry & failure:** Require a completed planet artifact before player entry; on explicit generation failure, refuse dimension load and show the failure bundle path.
   - **Preemption quantum:** Measure longest epoch in M0; add cooperative sub-step yields tied to `mic-native::governor::over_budget` if epochs exceed ~100 ms.
   - **Resource limits (standing behavior):** Explicit configured budgets for plugin per-planet memory and Studio pinned historical epochs; exceeding pinned memory returns an explicit error, recomputable caches evict LRU, and run stores on disk are deleted only by explicit user command.
   - **GPU (`wgpu`) scope:** Tier 1 & Tier 2 only behind a Cargo feature not compiled into `deeptime-mc-plugin` (avoiding GPU contention with Minecraft's renderer).
   - **Studio stack & safety:** Store-mediated architecture (Studio spawns `deeptime-cli` child processes, layer kernels in Tier 1, generated API schema, modular frontend build step, loopback-only default without `CORS: *`).
