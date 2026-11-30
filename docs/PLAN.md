# Deep Time V2 Master Architecture & Implementation Plan (Rev 2.1, Post-Review)

> **Status:** Post-Adversarial-Review Architecture Blueprint (Ready for Milestone 0 once the 6 open founder decisions in Section 7 are confirmed).
> **License:** MPL-2.0.
> **V1 Reference Archive:** Git tag `v1.0-archive` (read-only reference; ~217,000 LOC core).
> **Peer-Reviewed Specifications:** [docs/science/01-tectonics-and-mantle.md](science/01-tectonics-and-mantle.md) through [docs/science/07-numerics-cubedsphere-sdf-gpu.md](science/07-numerics-cubedsphere-sdf-gpu.md) (7,857 lines, 658 unique DOIs indexed in [docs/science/BIBLIOGRAPHY.md](science/BIBLIOGRAPHY.md)).
> **Independent Adversarial Reviews:** [docs/reviews/fable-5-2-architecture-review.md](reviews/fable-5-2-architecture-review.md) (Claude Fable 5.2 XHigh) and [docs/reviews/astra-xhigh-architecture-review.md](reviews/astra-xhigh-architecture-review.md) (Astra XHigh).

---

## 1. Mission, Scope & What Adversarial Review Changed

Deep Time V2 is an engine-agnostic, first-principles planetary geology, climate, geomorphology, and live-dynamics engine written in pure Rust. Full scope is locked:

1. **Higher physical accuracy than V1**: continuum viscoplastic tectonics, full-tensor variable-Te elastic flexure, thermal-compositional isostasy, trench sediment/erosion budget, coupled 2D seasonal climate + ocean gyres + orographic moisture + implicit carbon-silicate + Milankovitch cycles, detachment-bounded Biot 3D structural geology, and temporal mineral systems with real burial/exhumation survival.
2. **Emergent Natural Wonders (zero prefab stamping)**: Grand Canyon, Niagara/Victoria/Angel Falls, Tepuis/Monument Valley/Great Escarpments, Guilin/Ha Long Bay tower karst & cenotes, Yosemite granite monoliths, Zhangjiajie sandstone pillars, Giant's Causeway columnar basalt & lava tubes, Norwegian/Patagonian fjords, Channeled Scablands megafloods, Darwinian coral atolls, Salar de Uyuni salt flats, Yellowstone/Pamukkale travertine terraces.
3. **Standalone pure-Rust Tier 1 + Scientific Workbench Tier 2 + Tall Minecraft Tier 3**: `deeptime-ffi` C11 ABI, 58-layer Scientific Workbench with A/B split comparison, disk-persisted `.dtrun` archives, dual 3D inspector (`DTVA` v2 block/strata/ore slicer + in-game landscape vista), and `deeptime-mc-plugin` tall Minecraft chunks (`y = -256..1023`, sea level `y = 128`) via `mic-native-bridge`.
4. **Live post-generation planetary dynamics**: fast seasonal sea-ice/snowpack cycles, stratospheric aerosols, wind-advected fallout/ash tracers, and solar-flux megaproject forcing.

### Summary of Critical Pre-M0 Fixes Absorbed From Both Reviews
Both independent reviews converged on the same six architectural flaws that would have broken V2 if coded as originally drafted in Rev 2.0. Every one is fixed structurally below:

1. **Compile-Time Frame Contract (`Carrier`, `Anchored<T>`, `GeoField`, `Derived`)**: Eliminates Eulerian advection smearing of strata, canyons, caprock, and flexural offset over 160 cells of plate motion, and eliminates 150-1,700 m volume-only marker elevation noise via area+volume ratio estimation (`sum(w V) / sum(w a)`).
2. **Corrected Thickness-Load Flexure Law & Single `ColumnModel`**: Replaces the flawed Airy-top filter `(D_op + K) dh = K dh_A` (which drops `D_op dT_s` and misses rock/sediment loads by 2-10x) with basement deflection `(D_op + K) dw = dq`, `h_mean = T_s - w + h_dyn`, computed in the material frame from one pure `ColumnModel`.
3. **Closed Physical Subduction (`S(x)` Slab State) + Interface Strength + One `BoundaryState`**: Deletes inert `lambda_r`/`r_ocean`, fixes the basal-drag sign in Spec 01, replaces strain-rate damage with grid-independent slip damage, and unifies all six boundary consumers on one `BoundaryState` contract plus a kinematic fixture so M2-M6 never block serially on M1.
4. **Two Sound Solver Engines + Semi-Implicit Thickness Stabilization**: Replaces checkerboard-prone LSQ vector operators, soft LSQ bending symbols, and 5 ad-hoc solvers with (a) one dual-mesh SPD energy operator factory (Galerkin MG-PCG + optional sparse Cholesky preconditioner, residual-stabilized bending energy, semi-implicit thickness term preventing 0.017-0.9 Myr stiffness blowups) and (b) one conservative ordered-sweep transport engine (with per-basin ocean Neumann compatibility).
5. **Transactional Clocks + Recent-Epoch Finisher (kyr) + Multi-Link Knickpoints**: Splits tectonic velocity solves, CFL advection substeps, two-tier climate (epoch backbone + per-step topography sweep), and a **recent-epoch finisher** (final ~2-3 Myr at kyr steps) where Niagara-class waterfalls, Scablands megafloods, drowned fjords, Darwinian atolls, and travertine actually form. Fixes the 1,000x knickpoint distance bug (2,000 km per 2 Myr at 1 m/yr) and pins knickpoint ownership to one authority.
6. **Chronological Reference Evaluator + Displaced-Support Index + Compiled `ChunkGeologyProgram`**: Fixes the spatial-index miss on fault-displaced older ore bodies, replaces discontinuous detachment cuts with continuous invertible ramps across weak beds, places the unconformity test *before* undo, fixes `mesh.rs` tangent handedness and cylindrical 2:1 equator stretch via one `WorldProjection` + `ScalePolicy`, and compiles per-chunk interval programs instead of 327k per-voxel calls.

---

## 2. Six Hard Structural Invariants (Anti-V1 Discipline)

We budget **persistent state fields, free calibrated parameters, cross-module reads, and switches** (not raw LOC, which incentivizes skipping tests):

1. **One native spherical mesh (`CubedSphere`, `N = 2^k * m`, supporting `N = 32, 48, 64, 96, 128`)** with fixed-width stencil tables (9 entries interior, 8 at corners) and explicit declared right-handed tangent basis (`east = radial x north`, verified by round-trip tests at `+X` and poles).
2. **Strict Frame-of-Reference Ownership (4 disjoint types enforced by the scheduler)**:
   - `Carrier`: Lagrangian SoA markers (`f64` unit positions, carrying BOTH area `a` and material volumes `V_*`, `age`, `L`, `damage`, `F`, `ln Te`, `StrataStack` with truncation pointer retaining eroded units for synclines, simultaneous `(P, T)` metamorphic assemblage records, relative sub-grid relief descriptors `D, phi_c`, karst/glacial integrals). One single advection + basis-transport kernel moves all carriers.
   - `Anchored<T>`: ONE generic store for all discrete moving geological records (volcanoes, craters, plutons, structures, swarms, deposits, escarpment fronts, knickpoints, reef edifices, geothermal sites). Common header (`id`, `kind`, `f64` pos, tangent basis/azimuth, birth/death time, oriented footprint reach, host carrier ancestry, 5-slot causal provenance) + typed payload. One advection call, one consumption survival rule (tied to host material consumption with deterministic hash threshold, never cell-wide random draws).
   - `GeoField`: Mantle & geographic fields (`delta_T_m`, `h_dyn`, slab state `S`, plumes, climate backbone, ocean basins, sea level, live dynamics).
   - `Derived`: Rebuilt cleanly per accepted epoch (`h_A`, `h_mean`, `CellHypsometry`, drainage graph, lakes, discharge, `BoundaryState`, compiled spatial index, `WonderRegistry`, synth features).
3. **Zero Switch Graveyards**: Close every open optional/alternative choice in specs 01-07 to ONE canonical formulation before writing its milestone. Delete superseded paths instead of gating them with flags.
4. **One `ColumnModel` & Single Derived Elevation / Depth**:
   - One pure `ColumnModel` maps carrier state -> `(rho(z), T(z), load q, solid thickness T_s, h_A, Gamma, integrated strength, Te, surface heat flow)`. Tectonics, flexure, mantle cooling, metamorphism, minerals, and synth all call it.
   - Elevation is derived strictly from `h_mean = T_s - w + h_dyn` (with `h_dyn` outside Airy and flexure).
   - Every subsurface body is anchored in stratigraphic coordinates (host unit ID + offset); its burial depth is derived from the host stack, never a second drifting integrator.
5. **No Automatic Steering, Auto-Refusal, Retry Caps, or Silent Auto-Fallbacks**: Per founder standing rules, zero in-run CO2 multipliers, zero silent GPU-to-CPU fallback, zero arbitrary elevation caps hiding conservation leaks. Every bound/guard in the codebase is explicitly classified in the parameter registry as either (a) physical law, (b) numerical stability bound (CFL / semi-implicit stabilization), or (c) founder-approved behavior.
6. **Transactional Accepted-Time Epochs & Typed Stage DAG**: Every stage takes typed read-only input views and returns typed output deltas/trials built by the scheduler (enforced by Rust's borrow checker). Water/flexure coupling uses pure trial evaluations against a frozen baseline, publishing one time-consistent epoch where bed, sea level, grounded ice, drainage graph, and snapshot agree.

---

## 3. Crate & Module Architecture

```
Tier 1: Pure Rust Scientific Engine (zero Minecraft, zero mic-native, strict SI on S^2)
├── crates/deeptime-noddy       Loop3D inverse-kinematic geology + continuous detachment-ramp windowed.rs
├── crates/deeptime-format      .dtplanet v3 + .dtrun immutable epoch archives (LZ4) + DTVA v2 voxel stream
├── crates/deeptime-core
│   ├── mesh/                   CubedSphere (N=2^k*m), right-handed tangent basis, dual-mesh topology, stencil tables
│   ├── solver/                 Engine 1: Dual-mesh SPD energy factory + LinearSolver (Galerkin MG-PCG / sparse Cholesky)
│   │                           Engine 2: Conservative ordered-sweep transport (vertex streamfunction, per-basin Neumann)
│   ├── column/                 Single pure ColumnModel (buoyancy, Gamma, geotherm, rheology, Te, heat flow) + CellHypsometry
│   ├── carrier/                SoA Carrier markers (area+volume ratio view, FLIP increments, truncation strata) + Anchored<T> store + single motion/basis-transport kernel
│   ├── mantle/                 1D core-mantle thermal evolution, lid regime, 2D convective shell, h_dyn, slab state S(x), plumes/LIPs
│   ├── tectonics/              Dual-mesh viscoplastic thin-sheet (semi-implicit thickness term, positive basal drag, megathrust trench strength, slip damage) + BoundaryState + kinematic test fixture
│   ├── flexure/                Residual-stabilized SPD tensor bending energy, material-frame incremental deflection (D_op+K)dw=dq, glacio-eustasy (flotation-corrected), analytic sub-grid Kelvin moats
│   ├── hydrology/              Single freshwater owner: Priority-Flood, water-balance lakes/evaporite playas, relief descriptors (D, phi_c), sub-stepped FastScape+Yuan (m/n=0.35-0.45), multi-link knickpoint particles, escarpment fronts, degree-day glaciers & fjords, outburst megafloods
│   ├── climate/                Two-tier climate: (1) Epoch backbone (2D seasonal EBM, wind belts, per-basin 2D ocean gyres + Walin overturning, implicit carbon-silicate ledger, La2004 orbit); (2) Per-step topography sweep (lapse, LFPM+Smith-Barstad orographic moisture, Priestley-Taylor evap, runoff, ELA), Koppen, coupled satellite RGB
│   ├── landforms/              Anchored<T> landforms: volcanoes (height above own basement, O'Hara gullies, hotspot chains, LIP columnar basalts), Collins impacts, Plummer-Busenberg karst, Darwinian coral reefs, granite domes, sandstone pillars, dune ergs
│   ├── structure/              Chronological reference evaluator + unified age-ordered event list (Biot/Schmalholz-Mancktelow detachment folds, faults, unconformities, plutons, Jaeger aureoles), simultaneous P-T metamorphism, Penrose ocean crust, USGS provinces
│   ├── minerals/               Temporal mineral systems (BIF, porphyry+gossan, orogenic Au, VMS, MVT/SEDEX Darcy brine, coal, EASY%Ro + sub-grid trap petroleum migration, paleo-placers, impact Ni-Cu), geothermal travertine, 5-slot causal provenance, WonderRegistry view
│   └── dynamics/               Live post-gen PlanetDynamics (N_d = 32, exact divisor of 64/128): Semtner sea ice/snow, Toon/Robock aerosols, conservative CFL tracer transport, Dyson solar forcing
├── crates/deeptime-synth       WorldProjection + ScalePolicy (SI -> block/globe), displaced-support spatial index, compiled ChunkGeologyProgram (interval-first fill), bounded local 3D SDF modifier, shared MaterialEvaluator
└── crates/deeptime-ffi         Stable C11 ABI (include/deeptime.h + cdylib) with explicit datum, handedness, and daily dynamics handle lifetime

Tier 2: Standalone Scientific Tooling (zero Minecraft)
├── crates/deeptime-studio      .dtrun disk store (immutable epoch refs/checkpoints), 58-layer derived tile/PNG renderer, equal-time A/B diff API, DTVA v2 stream, Scientific Workbench + Dual 3D Slicer/Vista frontend
└── crates/deeptime-cli         run, bench (multi-seed Earth M1-M7, twin N=64/128 tests, stage replay, parameter sensitivity & per-stage time/RSS ledger), watch, export, inspect-column

Tier 3: Minecraft 1.21.1 Bridge Plugin
└── crates/deeptime-mc-plugin   Thin total palette lookup over MaterialEvaluator -> MNC1 tall chunks (y=-256..1023), MNR1 registries, DH LODs, SnapshotCell C-ABI services
```

---

## 4. Resolved Core Physics & Numerical Contracts

### 4.1 Dual-Mesh Energy Operator Factory & Two Solvers (`mesh/`, `solver/`)
- **Engine 1 (SPD Elliptic Systems)**: Every elliptic operator is assembled from a symmetric positive-definite energy functional on the **dual mesh** (linear elements on cell-center quads + triangles at the 8 cube corners) into fixed-width stencil tables (9 entries interior, 8 at corners):
  - Scalar Laplacian (diffusion, EBM conduction).
  - Tangent vector viscous operator (Cartesian components with tangent projection -> **zero checkerboard null space**, exact stress-divergence adjoint, positive basal drag `c_b > 0` fixing the frame without indiscriminately projecting out rigid rotations, plus **semi-implicit thickness stabilization** `dt * rho_c * g * (1 - rho_c/rho_m) * H^2` on `div v` making `dt = 0.33..2.0 Myr` unconditionally non-oscillatory in hot 60 km orogens).
  - Bending energy: least-squares Hessian + consistent quadratic-residual stabilization `c_s * D * |r|^2 / h^4` (keeps SPD, eliminates the 4-30x softness at 2-4 cell wavelengths, verified against `|k|^4` symbol and corner accuracy before M0 closes!).
  - **`LinearSolver` trait**: Galerkin MG-PCG (using the 3 rotation modes as a coarse space for the sheet) AND sparse Cholesky preconditioner reuse across Picard/sub-steps (chosen by M0 benchmark on high-contrast `1e4..1e6` plate coefficients!).
- **Engine 2 (Conservative Ordered-Sweep Transport)**: Vertex-streamfunction oriented edge fluxes (`sum outward Q` conserved to machine precision) driving moisture (LFPM + Smith-Barstad), atmospheric/live tracers, sediment routing, and Stommel westward ocean gyres (with **per-connected-basin Neumann source closure** and tile enthalpy conservation across moving shorelines). Explicit physical diffusion replaces grid-dependent upwind diffusion.

### 4.2 Tectonics, Subduction `S(x)` & `BoundaryState` (`tectonics/`, `mantle/`)
- **Slab State Field `S(x)`** (`GeoField`, kg/m^2 of negatively buoyant upper-mantle slab):
  `dS/dt = entering_thermal_mass_deficit - S / tau_sink + nucleation_rate`.
  Drives slab pull magnitude, one-sided polarity (slab sits beneath overriding plate), trench persistence, post-collision slab break-off, volcanic arc line, back-arc heating, and cold mantle downwelling in `delta_T_m` from ONE equation.
- **Megathrust Trench Strength**: Where `S` is fed, normal convergent resistance is the megathrust + bending line force (`~1e12 N/m`), NOT the intact sheet strength integral. `lambda_r = 1` everywhere (`r_ocean` deleted).
- **Slip-Based Damage**: `D` integrates `eps_II * dx * dt / D_c` so fracture energy per meter of plate boundary is independent of `N`.
- **Single `BoundaryState` Contract**: Produced once per tectonic solve (cell class, normal, convergence rate, polarity from `S`, tracked persistent IDs for `EventLog`). Consumed by slab pull, trench ledger, arc volcanoes, back-arc heating, volcanic degassing, and causal logs.
- **De-Risking Fixtures (M1 Entry)**: (1) Present-day Earth instantaneous velocity solve against NNR-MORVEL56; (2) Bird (2003) PB2002 targets coarsened onto the run's own mesh alongside full-res targets; (3) Kinematic velocity fixture implementing the same `TectonicState` trait so M2-M6 develop and test in parallel.

### 4.3 Flexure, `ColumnModel` & Transactional Water Balance (`column/`, `flexure/`, `hydrology/`)
- **Material-Frame Deflection Solve**: `ColumnModel` computes per-carrier load `q` and solid thickness `T_s`. Material-frame increments `dq` and `dT_s` deposit via P2G; flexure solves `(D_op + K) dw = dq`, updates `F = w_A - w` on carriers via FLIP increment, and derives `h_mean = T_s - w + h_dyn` (`h_dyn` strictly outside Airy & flexure).
- **One Freshwater Owner (`hydrology/`)**: Owns snow, grounded ice, lakes, playas, soil water, and ocean capacity coupling. Climate supplies radiative/moisture fluxes and potential rates only. Above-flotation ice correction matches ocean capacity beneath grounded marine ice; steric volume is tracked separately from freshwater mass.
- **Sub-Grid Relief Relative to `h_mean`**: Carriers hold incised depth `D` and width fraction `phi_c` relative to `h_mean` using ONE shared profile closure (`<h> = s - f(D, phi_c)` called by both hydrology and synth). Routing runs on the thalweg with the previous graph first, re-routing only at true pits -> **antecedent canyons emerge without a `Psi` routing override**!
- **Multi-Link Knickpoints & Escarpment Fronts**: Knickpoints are `Anchored<Knickpoint>` records with full-precision `f64` along-reach meters and a single height-ownership contract (`b_eff = b_r + sum(H on link)`; passing a node lowers it by `H` and charges excavated grain mass to `Q_s`; capturing/deleting a link releases `H` cleanly to nodal incision). Escarpments are `Anchored<EscarpmentFront>` polylines advancing in full `f64` precision (cap-coverage `c` is a derived view, never quantized to `u8` in state!).

### 4.4 Clocks: Deep Time (2 Myr), Two-Tier Climate & Recent-Epoch Finisher (kyr)
Four explicit clocks replace Rev 2.0's conflated 250-step assumption:
1. **Tectonic velocity solves** (~250-500 solves over 500 Myr, semi-implicit thickness term keeping `dt` large) with cheap **CFL marker advection substeps** under frozen velocity.
2. **Two-tier climate**: Warm-started geographic backbone (2D EBM, winds, per-basin ocean gyres, implicit carbon ledger) on epoch cadence (e.g. 5-10 Myr) + **per-step topography sweep** (lapse, LFPM+Smith-Barstad orographic moisture, Priestley-Taylor evaporation, runoff, ELA, ice load) every 2 Myr step so rain shadows and glaciers never lag 3-7 cells behind moving mountains!
3. **Sub-stepped fluvial integration** to a convergence tolerance (`dt`-halving CI test -> `K_f` is a physical constant independent of `dt` and `N`!).
4. **Recent-Epoch Finisher (final ~2-3 Myr at 5-20 kyr steps, kinematic plate drift)**: Runs the EXACT same hydrology, glacier, sea-level, karst, reef, knickpoint, and travertine operators at kyr resolution with La2004 Milankovitch forcing. This is where young transient Natural Wonders physically form: Niagara-class fast waterfalls caught mid-retreat, Channeled Scablands ice-dam outburst floods, drowned glacial fjords, Darwinian fringing/barrier/atoll reef sequences (Toomey et al. 2013), lowstand cenote levels, and travertine terraces!

### 4.5 Chronological Geology, Simultaneous P-T & Compiled `ChunkGeologyProgram` (`structure/`, `minerals/`, `synth/`)
- **Reference Evaluator First**: Exact slow chronological replay over all `Anchored<GeoEvent>` records (structures, plutons, deposits) returning distinct typed channels `[host_rock, intrusion, alteration_facies, ore_body, causal_ids]`. Unconformity age tests run *before* undoing older folds/faults.
- **Continuous Detachment Ramp in `windowed.rs`**: `dz(z) = dz_0 * ramp((z - z_d) / T_w)` (continuous & closed-form invertible for `|dz_0| < T_w` -> zero gaps/overlaps, preserves height-independent interval fast paths outside the ramp).
- **Simultaneous `(P, T)` Metamorphism & Non-Regrowing Bodies**: Facies transitions evaluate on actual simultaneous `(P, T)` using the common column thermal model (for both orogens and passive oil basins); eroded ore bodies track irreversible removed mass separately from reversible burial depth; petroleum migration uses sub-grid trap capacities from structure records + macro Priority-Flood routing.
- **Accelerated Query (`ChunkGeologyProgram`)**:
  - Spatial index stores **conservative displaced-support oriented footprints** (covering accumulated younger fault heave across the full chunk footprint + depth interval, eliminating the missed-ore-lens bug!).
  - Compiled once per chunk -> interval-first fill across all 80 sections; per-voxel SDF evaluation runs ONLY inside certified mixed sections (using certified height + warp bounds, never an unsafe unit-Lipschitz shortcut!).
  - **One `WorldProjection` + `ScalePolicy`**: All Tier 1 records are strictly SI on S^2. Fixes `synth/lib.rs`'s 2:1 equatorial cylindrical stretch; cube-face inflated worlds plug in as a second `WorldProjection` with zero core changes.
  - **Shared `MaterialEvaluator`**: Tier 2 `DTVA` v2 slicer and Tier 3 `MNC1` chunk encoder consume the exact same material stream (Tier 3 is a pure palette lookup table with zero positional geology logic!).

### 4.6 Scientific Workbench & Honest Performance Benchmarking (`studio/`, `cli/`)
- **Immutable Epoch Snapshots (`.dtrun`)**: Each committed keyframe references an immutable checkpoint/material snapshot (or checkpoint + ordered replay delta) so historical 200 Ma Workbench & 3D slicer queries reconstruct true 200 Ma faulted geology, never final state. Derived 58-layer planes and tiles cache lazily by dependency key.
- **Honest Measured Budgets (No Unmeasured Claims)**: Rev 2.0's "15-40 s" estimate conflicted with Spec 01/05 workloads by 5-20x. Milestone 0 installs a **per-stage time & RSS ledger** in `deeptime-cli bench` plus a **stage replay harness** and **twin resolution tests (`N=64` vs `N=128` vs `N=256` fixtures)**. All runtime/RAM targets are set from real measured vertical-slice numbers on the shared worker, not guesses.

---

## 5. Phased Milestone Roadmap & Upgraded Hard Gates

| Milestone | Scope | Non-Negotiable Acceptance Gates |
|---|---|---|
| **M0: Numerics, Frame Types, Bench Harness & Workbench Store** | Fix `mesh.rs` handedness + dual-mesh SPD energy operator factory + `LinearSolver` (MG-PCG & sparse Cholesky benchmark) + conservative sweep transport; `Carrier`/`Anchored<T>` types & single advection kernel; `ColumnModel` + corrected deflection flexure; `.dtrun` immutable store, 58-layer registry, A/B diff, `bench` stage-time/RSS ledger & replay harness | **8 Hard M0 Gates**: (1) Vector viscous symmetry `1e-12`, 3-rotation-only kernel (checkerboard nonzero!), 2nd-order convergence incl. corners; (2) Plate contrast `1e4..1e6` solver benchmark; (3) Stiff thick plateau monotonic relaxation at `dt=0.33, 2 Myr`; (4) Stabilized bending symbol vs `|k|^4` + corner L-inf + P0-2 thickness-load tests (3 km rock disk peak/moat within 15% of Kelvin, 1 km erosion lowers cell >=90%); (5) Uniform crust rigid rotation through cube corner: `<1 m` elevation noise, `<1e-12` marker volume error, bit-identical material frame; (6) Reference vs accelerated synthetic 200-overlap chunk test; (7) Per-stage time & RSS ledger live |
| **M1: Continuum Viscoplastic Tectonics, Slab State `S(x)` & Mantle** | Thin-sheet viscoplastic solver + `S(x)` slab state + megathrust interface strength + slip damage + `BoundaryState` + thermal lithosphere + delamination + Stern-Scholl trench ledger + Hoggard `h_dyn` + plumes/LIPs + **kinematic test fixture** (unblocks M2-M6!) | Earth-now instantaneous solve matches NNR plate velocities; 6-seed Earth ensemble matches coarsened PB2002 boundary mix & M1-M7 (with prescribed climate fixture); Mars=stagnant, Venus=episodic; twin `N=64/128` convergence |
| **M2: Transactional Hydrology, Two-State Relief, Knickpoints & Landforms** | Transactional water/flexure coupling, flotation-corrected glacio-eustasy, sub-grid Kelvin moats, Priority-Flood + water-balance lakes/playas, carrier relief descriptors (`D, phi_c`), sub-stepped FastScape+Yuan, multi-link knickpoints, anchored escarpment fronts, volcanoes/impacts/karst/glaciers/reefs/megafloods | Zero double-loading; `dt`-halving invariance for fluvial `K_f`; analytic migrating knickpoint + capture across cube seam + 50 m/Myr scarp precision test; fixture tests for Grand Canyon, Niagara, Tepui, Atoll, Volcano, Salt Flat |
| **M3: Two-Tier Climate, Per-Basin Ocean Gyres, Implicit Carbon & Finisher** | Epoch 2D seasonal EBM + per-basin vertex-streamfunction ocean gyres + Walin overturning + implicit carbon-silicate ledger (`1e-9` closure, zero CO2 steering) + per-step topography lapse/LFPM+Smith-Barstad moisture/Priestley-Taylor evap/ELA + **Recent-Epoch kyr Finisher** (La2004) + coupled satellite RGB & USGS provinces | Two-basin strait-opening test, tile-enthalpy conservation across moving shorelines, present-day Earth relief climate fixture (Gulf Stream + Atacama + polar hyper-arid ice fixed), kyr finisher produces drowned fjords, Darwin atolls, fast waterfalls & Scablands |
| **M4: Chronological 3D Structure, Detachment Folds, Metamorphism & Branching Hydro** | Continuous detachment-ramp `windowed.rs`, chronological reference evaluator + displaced-support index, unified age-ordered event list, simultaneous `(P, T)` metamorphism + Jaeger aureoles, branching river/delta/meander/fan descriptors | Fault-displaced older ore lens across cube seam matches slow reference 100% (both sides of unconformities & detachments, across historical keyframes); zero granite basement keels |
| **M5: Temporal Mineral Systems, Geothermal & `WonderRegistry`** | Temporal ore genesis with stack-derived depths & non-regrowing removed mass, 5-slot causal provenance, EASY%Ro + sub-grid structural trap fill-and-spill petroleum, MVT/SEDEX Darcy brine, iron gossans, geothermal travertine, `WonderRegistry` view | Ensemble survival checked against Kesler-Wilkinson; simultaneous-P-T & unequal-duration oil-kitchen tests; all USGS classes & Workbench "Why here?" causal chains verified |
| **M6: Compiled `ChunkGeologyProgram`, Bounded 3D SDF, `DTVA` v2 Slicer & Live Dynamics** | `WorldProjection` + `ScalePolicy`, compiled interval-first `ChunkGeologyProgram`, certified mixed-box 3D SDF (overhangs, plunge pools, caves, cenotes, karst, lava tubes), shared `MaterialEvaluator`, `PlanetDynamics` (`N_d=32`), Studio `DTVA` v2 3D Block/Strata/Ore Slicer + In-Game Vista | Exact material-stream parity between `DTVA` v2 slicer and decoded `MNC1` chunks across 80 sections (empty ocean, dipping strata, karst over ore, dense orogen, seam/corner); measured p50/p95/p99 chunk latency + live `<1 ms/day` dynamics |
| **M7: `mic-native` Plugin Sync, Exoplanets & Optional `wgpu` (`N>=256`)** | Updated `deeptime-mc-plugin` & `deeptime-ffi` (declared handedness & daily snapshot lifetime), exoplanet/fantasy presets, explicit `--compute gpu` path for `N>=256` with CPU parity | Full workspace `fmt`, `clippy -D warnings`, `test`, `cargo-deny`, and multi-seed Earth + Mars/Venus/Europa/Aether benchmarks green |

---

## 6. Cross-Spec Contradictions Resolved (Summary)

All 34 contradictions identified by Fable 5.2 and 12 identified by Astra XHigh are locked to one canonical choice above:
- **Material frame**: Everything surviving plate motion lives on `Carrier` (area + volume, strata stack with truncation pointer, `F`, damage, relief `D/phi_c`, simultaneous P-T) or `Anchored<T>`; grids hold only `GeoField` and `Derived`.
- **Elevation & flexure**: `h_mean = T_s - w + h_dyn` from `(D_op + K) dw = dq` via ONE `ColumnModel`; `h_dyn` strictly outside Airy & flexure; single sub-grid Kelvin moat derivation.
- **Tectonics**: Dual-mesh cell-centered energy form + semi-implicit thickness term + positive basal drag (no blind NNR projection) + slab state `S(x)` + megathrust strength + slip damage + `BoundaryState`; `lambda_r = 1`.
- **Climate & hydrology**: Two-tier climate (epoch backbone + per-step topography sweep); per-basin ocean Neumann closure; single freshwater owner (`hydrology/`); ordered-sweep transport + explicit physical diffusion; kyr recent-epoch finisher for Milankovitch wonders; zero CO2 steering.
- **Geology & synth**: Continuous detachment ramp in `windowed.rs`; chronological reference evaluator + displaced-support spatial index + compiled `ChunkGeologyProgram`; SI-only Tier 1 records via `WorldProjection` + `ScalePolicy`; immutable per-epoch `.dtrun` frames; `N_d = 32` for live dynamics.

---

## 7. Decisions That Belong to the Founders (Recommended Option First)

Before locking Milestone 0's public contracts and starting implementation, please confirm these 6 items surfaced by the reviews (we can proceed on the recommended defaults if none need changes):

1. **M1 Tectonic Formulation:** **(Recommended)** Continuum viscoplastic thin sheet with `S(x)` slab state, megathrust interface strength, and slip damage, de-risked first via the present-day Earth instantaneous velocity benchmark and unblocked for M2-M6 via a kinematic test fixture. *Alternative:* SHELLS-style discrete-fault/kinematic fallback (Spec 01 Trap T3).
2. **Natural Wonders Guarantee vs No-Steering Rule:** **(Recommended)** Gate Wonders on deterministic scenario fixtures + multi-seed ensemble frequency bands (zero in-run steering). If shipped player worlds ever need a guarantee that every single world contains every wonder, handle it as an explicit, separate offline seed-selection step outside the simulation.
3. **Natural Wonder Coordinate Frame (`ScalePolicy`):** **(Recommended)** Author Natural Wonders in a game-isotropic block chart on `WorldProjection` (so waterfalls, canyons, and craters never stretch 1/cos(lat) near poles on cylindrical worlds, while seamlessly aligning 1:1 with inflated-cube worlds later), keeping all Tier 1 data strictly SI on S^2.
4. **Classification of Bounds, Caps & Guards (No Auto-Rules Compliance):** **(Recommended)** Delete the glacial buzzsaw hard height cap (`z_max <= ELA + 500 m`, let physical glacial sliding erosion cap peaks instead), delete automatic solver switching in Spec 05 §5.7, and make numerical divergence / GPU device errors fail explicitly with a diagnostic error rather than auto-reverting or silently falling back.
5. **Runtime Target Policy:** **(Recommended)** Drop unmeasured wall-time guesses ("15-40 s") and let Milestone 0's empirical vertical-slice benchmark establish measured per-stage targets for `N=64` (fast iteration/preview tier with declared sub-grid closures) and `N=128` (high-res science/production tier).
6. **Public Format & `deeptime-noddy` Contract Changes:** **(Recommended)** Bump `.dtplanet` to v3 (carriers, `Anchored<T>`, SI-only records, immutable epoch refs) and update `deeptime-noddy/src/windowed.rs` to support continuous detachment-ramp envelopes (`dz(z) = dz_0 * ramp((z - z_d)/T_w)`) and `rocks.json` `rheology.competence`.
