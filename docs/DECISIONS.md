# Deep Time V2 Founder Decisions Log

Authoritative dated log of founder architectural and standing-policy decisions for Deep Time V2.
See [docs/PLAN.md](PLAN.md) (normative architecture blueprint) for full context.

---

## Confirmed Decisions

### D-01: M1 Tectonic Formulation
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved Option A: continuum viscoplastic thin sheet with mantle-frame slab state `S(x)`, megathrust trench strength, slip-based crack-band damage, Day-1 real-Earth instantaneous velocity check (NNR-MORVEL56), and a kinematic test fixture unblocking M2 through M6 in parallel. Option B (SHELLS discrete-fault hybrid) remains a clean isolated pivot inside `tectonics` behind the same `TectonicState`/`BoundaryState` contract if needed.
- **Quote:** "I'll approve D-01."

### D-02: Natural Wonders Guarantee Policy
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Configurable, defaulting to **no guarantees** (pure physical emergence, zero in-run steering). When a user explicitly enables a Wonders guarantee, it runs strictly as an external offline seed-selection wrapper outside the simulation, labeled with its selection criteria so it never contaminates scientific ensemble frequencies.
- **Quote:** "this should be configurable with the default being no guarentees."

### D-03: Total `ScalePolicy` for Wonders, Strata Dips & Geometry Classes
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved. Author local wonders in an isotropic game-block chart via `WorldProjection` + `ScalePolicy`, AND declare explicit vertical-exaggeration rules per geometric class (wonders, bedding apparent dips, faults, channels, caves) inside a pinned `Realization`, keeping all Tier 1 data strictly SI on `S^2`.
- **Quote:** "D-03) Approved"

### D-04: Caps, Guards, Solver Switching & Silent Fallbacks (No Auto-Rules)
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Delete the glacial buzzsaw hard elevation cap (`z_max <= ELA + 500 m`, letting physical glacial sliding erosion cap peaks), delete Spec 05 section 5.7's automatic solver switcher, and make numerical divergence, host executor errors, or GPU device errors fail explicitly with a diagnostic failure bundle rather than auto-reverting or silently falling back. Extended across all three tiers (zero silent boundary substitutions in plugin, FFI, or synth).
- **Quote:** "4) Approved."

### D-05: Runtime Target Policy
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Drop unmeasured wall-time guesses ("15 to 40 s", "120 s") and establish provisional runtime and memory targets empirically from M0's vertical-slice benchmark on the shared worker, revisiting targets as production stages replace fixtures.
- **Quote:** "5) Yes"

### D-06: Format Version & `deeptime-noddy` Detachment Ramp Contract
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Bump planet/run container format to v3 (self-describing, content-addressed, embedded catalogs, immutable epoch refs) and update `deeptime-noddy/src/windowed.rs` to support continuous invertible detachment-ramp envelopes (`dz(z) = dz_0 * ramp((z - z_d)/T_w)`) alongside `rocks.json` `rheology.competence`.
- **Quote:** "6) Yes"

### D-07: Planet Identity, Determinism Tiers & World Compatibility
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved. A world save pins `(planet_content_hash, realization_version)` and never re-simulates from seed (so D-02's optional offline wonder wrapper ships an artifact or platform-locked recipe). Simulation is bit-reproducible per build/platform class across thread counts; chunk synthesis (`deeptime-synth`) is bit-exact across ALL platforms (no platform `libm`/FMA contraction); block-changing realization updates are versioned so existing worlds stay on their pinned version until opted in.
- **Quote:** "D-07) Approved"

### D-08: Crate Re-Draw & Redesigning Unconsumed ABIs Before M0
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved. Re-draw Tier 1 around `deeptime-model`, `deeptime-format`, `deeptime-kernel`, `deeptime-physics`, `deeptime-core`, `deeptime-live`, `deeptime-synth`, and `deeptime-ffi`, AND break/redesign both `deeptime.h` and the `mic-native` service tables before M0 (while zero external mods call them) to add `planet_id`/generation leases, size-prefixed structs, status messages, catalog-id queries, and projection/province lookups.
- **Quote:** "D-08) Approved"

### D-09: Walking-Skeleton Roadmap Re-Order & Early Extension Seam
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved. Split M0 into parallel M0a (CI, contracts, walking skeleton through CLI + Studio + C ABI + Java `ChunkColumnCodec`) and M0b (numerics gates), run 3 parallel lanes + a standing coupled run from M0 onward, move the finisher clock to M2, and test 1 fantasy channel + 1 non-silicate preset in M0/M2.
- **Quote:** "D-09) Approved"

### D-10: Operational Governance Bundle
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Approved.
  - World entry requires a completed planet artifact; on explicit failure, refuse dimension load and surface the failure bundle path.
  - Measure longest epoch in M0; add cooperative sub-step yields tied to `mic-native::governor::over_budget` if epochs exceed ~100 ms.
  - Explicit configured budgets for plugin per-planet memory and Studio pinned historical epochs; exceeding pinned memory returns an explicit error, recomputable caches evict LRU, and run stores on disk are deleted only by explicit user command.
  - GPU (`wgpu`) solver path is Tier 1 and Tier 2 only behind a Cargo feature excluded from `deeptime-mc-plugin`.
  - Studio is store-mediated (spawns `deeptime-cli` child processes, layer kernels in Tier 1, generated API schema, modular frontend build step, loopback-only default without `CORS: *`).
- **Quote:** "D-10) Approved"

### D-11: Multi-Era & Future-Simulation Extensibility Seams
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Build five zero-bloat extensibility seams into M0a (`PlanetBodyParams(t)` per epoch, ordered `SimEra` pipeline chaining over `.dtrun` checkpoints, open `FieldCatalog`/`Anchored` registration with physical feedback hooks, derived `ProvinceGraph` export preserving MPL-2.0 separation from AGPL consumers like `mic-rtsim`, and namespaced causal `EventLog` entries) so future simulations (early accretion/moon collisions, plant/grass biosphere spread, macro-evolution/fossils, civilization/political sims) plug in without rewriting Deep Time core.
- **Quote:** "Make sure the architecture can easily be extended for additional simulations I might want to add on later down the road."

### D-12: Mega-Scale Worlds (`512k` to `2M+` Blocks) & 3 Bake Tiers
- **Date:** 2026-11-30
- **Decided by:** Ben
- **Decision:** Support multiplayer worlds of `512k` to `1M` blocks and well above `2M` blocks circumference without architectural ceilings, while preserving fast iteration during development:
  - Support cubed-sphere resolutions `N = 32, 48, 64` (fast dev iteration), `N = 128` (standard), and `N = 256, 512` (offline multiplayer mega-world bakes; 30 min to 8 hr unattended checkpointed bake budget acceptable, faster ideal via CPU + optional Tier 1/2 `wgpu` solver).
  - Use `i64`/`f64` world coordinates (chunk-local shift before `f32`), `u32` cell/carrier indices, `u64` archive offsets, mmap-able `.dtplanet` artifacts, a hierarchical per-cube-face displaced-support spatial BVH/quadtree (`O(log K)` per chunk regardless of circumference), deterministic mesoscale drainage/ridge refinement, and a 14-level LOD reducer pyramid (Level 0 through Level 14).
- **Quote:** "for the goals of the pack multiplayer worlds should have sizes of ~512k-1M blocks, make sure that deeptime is built with the ability to generate worlds well above 2M blocks. (For these much large worlds longer bakes in the magnitude of 30 mins - 8 hours is acceptable, though ideally they can still be done in much faster speeds, especially given the fact that during development we will need rapid idiation &testing.)"

### D-13: Orbis World-Loading & Rendering Engine Alignment
- **Date:** 2026-11-30
- **Decided by:** Ben (cross-repo architectural alignment with `orbis`, MPL-2.0)
- **Decision:** Align Deep Time V2's contracts directly with the updated **Orbis** architecture (`Head ∘ Stamps ∘ Base(epoch)` + `Dressings`, `4s x 3s` cubed-sphere cross-net + 1-strip Era 1, client-side local "Planetarium" GPU renderer, One-Canonical-Copy + Folded-Access seam engine, and parameterized radial interior height up to `-2032..+1023` / 191 sections or multi-shell `S0/S1/S2`).
  - Deep Time owns `Base(epoch)` + `Dressings` (`deeptime-live`) + geophysical interior profiles (`moho`, `LAB`, `CMB`, `ICB`, `T(r)`, `P(r)`, `g(r)`, hardness, melt fraction) + coarse supercruise heightfield bounds.
  - Orbis owns `Stamps` (post-gen craters/megaprojects/quarries), `Head` (Anvil touched chunks), `Snapshots` (section CAS rollback), Seam Engine, and Planetarium GPU LOD renderer (retiring DH on Orbis worlds).
  - `deeptime-format` includes a slim content-addressed `planet-client` profile for fast client download/local Planetarium synth, and `deeptime-live` exports ~50 KB GPU-ready cubemap overlay snapshots.
  - `WorldProjection` ships `CubeCrossNetProjection` (`4s x 3s`) + `EquatorialStripProjection` as first-class projections alongside cylindrical, plus a bake-time `SO(3)` Ocean-Aligned Cube Orientation Optimizer and isometry-equivariant seam synthesis.
- **Note:** As of 2026-11-30, `/home/greencheetah/Projects/mic/Docs/spherical-world-engine-plan.md` still reflects the pre-review Nov 29 draft; the updated Orbis architecture is tracked in the Orbis planning thread awaiting its interior choice before rewriting that doc.
