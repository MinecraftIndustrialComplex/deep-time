# Deep Time V2 Round 2: High-Level Architecture and Delivery Review (Claude Fable 5.2)

Target: `docs/PLAN.md` Rev 2.1, read against `docs/ARCHITECTURE.md`, `docs/HANDOFF.md`, the eight
crates at `b4139c8fc`, and `../mic-native/crates/mic-native-rt`.

Round 1 asked whether the physics and numerics are sound. This round asks a different question:
if every equation in Rev 2.1 is right, does the system around the equations get built, stay
debuggable, and reach a Minecraft chunk without a late rewrite? Full product scope is assumed
throughout. Nothing below recommends removing a feature.

---

## 0. What was checked, and how far to trust it

- **Read in full:** `docs/PLAN.md`, `docs/ARCHITECTURE.md`, `docs/HANDOFF.md`, the workspace and all
  eight crate manifests, `deeptime-core/src/{lib,exec,rng,session,planet,structure}.rs`,
  `deeptime-format/src/{lib,layer}.rs`, `deeptime-synth/src/lib.rs`, `deeptime-ffi/src/lib.rs` and
  `include/deeptime.h`, `deeptime-mc-plugin/src/{lib,services,chunk_fill}.rs`,
  `deeptime-cli/src/main.rs`, `.github/workflows/ci.yml`.
- **Read in part:** `deeptime-studio/src/server.rs` (run data, router, run worker),
  `render.rs` (keyframe and layer catalog), spec 07 sections 3.6, 4, 5.3 to 5.6 and 6, the
  Round 1 reviews (to avoid repeating them), `mic-native-rt` `snapshot.rs`, `services.rs`,
  `scope.rs`.
- **Not done:** nothing was compiled or run. Line numbers are from the working tree at
  `b4139c8fc`. Sizes marked [estimate] are arithmetic on figures already in the specs or in
  Round 1, not measurements.
- **Not read:** any other reviewer's Round 2 file.
- **Out of scope by instruction:** discretizations, quadrature, constants. Where a numerical
  choice appears below it is because it forces a system-level decision.

---

## 1. Executive Verdict

Rev 2.1 is a good physics plan and an incomplete system plan. Its six invariants govern the
simulator. They say almost nothing about the three things that surround the simulator and that
decide whether the project ships: the **product boundary** (what a consumer loads), the
**delivery order** (when the consumers first run), and the **debugging spine** (how a wrong
planet gets explained).

Five findings carry most of the weight.

1. **There is no published planet.** The simulator's working state is the thing every consumer
   holds. `.dtplanet` is write-only today (`session.rs:94` saves, nothing loads), so the CLI,
   the FFI, Studio and the Minecraft plugin each re-simulate from a seed. Rev 2.1 keeps that
   shape and makes the state fifty times larger.
2. **The consumer half of the system is first integrated at M6 and M7.** `WorldProjection`,
   `ScalePolicy`, `MaterialEvaluator`, the 3D slicer, live dynamics, the FFI and the plugin all
   land after five milestones of physics. No Java entry point exists in the plugin today, so no
   Minecraft chunk has ever been produced by V2. A wonder cannot be seen in blocks until M6.
3. **There is no schema authority.** `Carrier`, `Anchored<T>`, the stage DAG, three file
   formats, 58 layers, the C ABI, the A/B diff and the exoplanet extension points all need one
   typed field catalog. The plan has none, so `Carrier` is on course to be the new god object
   and `.dtplanet` v3 is frozen at M0 before the fields that fill it exist.
4. **"Fail explicitly" has no forensic path.** Decision #4 removes the caps and fallbacks that
   hid V1's problems. Nothing replaces them with the tools that find those problems: run
   identity, per-stage state hashes, a conservation ledger, a failure bundle, a metrics table.
5. **Determinism and world compatibility are undecided**, at three levels (thread count,
   platform, engine version). The current code treats the seed as the world's identity. An
   engine update or a server move then changes the planet under a half-generated world.

A sixth finding is small and urgent: V2 has no working CI, and the plan lists a green workspace
as the last gate of the last milestone.

None of these needs less scope. They need about a dozen contracts written before M0, a
re-ordering of what M0 contains, and one thin end-to-end path built first.

---

## 2. P0 Strategic and Architectural Gaps

### P0-1. The simulator's state is the product. There is no published planet artifact.

**What Rev 2.1 says.** `.dtplanet` v3 holds "carriers, `Anchored<T>`, SI-only records, immutable
epoch refs" (section 7 item 6). That is a dump of simulation state. Nowhere does the plan define
what a consumer needs in order to answer a query, as distinct from what the solver needs in
order to take a step.

**What the code shows.**

- `PlanetWorld` (`session.rs:26`) holds mantle, lithosphere, surface, climate, structure,
  events, sites and the mutable live `dynamics` in one struct of public fields.
- Every consumer borrows it whole: `PlanetSynthesizer<'a> { world: &'a PlanetWorld }`
  (`synth/lib.rs:189`), and `deeptime-synth` depends on `deeptime-core` for that reason alone.
- `.dtplanet` cannot be loaded. `save_archive` writes twelve layers, events and sites. It does
  not write strata, structure, mantle or dynamics, and no function rebuilds a `PlanetWorld`.
  `deeptime_planet_create` (`ffi/lib.rs:89`), `McWorldBridge::generate`
  (`mc-plugin/lib.rs:82`) and every CLI subcommand run the full simulation instead.
- Because dynamics is a field of the world, one daily step copies the world:
  `mutate_dynamics` clones `cur.world` and republishes it (`services.rs:115` to `128`). At the
  skeleton's N=16 that is small. With Rev 2.1 carriers (Round 1 priced them near 100 MB at
  N=128) it is a 100 MB copy per game day under a mutex, and every reader mid-query pins the
  previous copy.
- The plugin already holds two planets that drift apart. `generate` publishes a clone to the
  service cell and keeps a second `Arc` for chunk fill (`lib.rs:85`, `88`). The dynamics service
  steps the first; `fill_chunk_column` reads the second, whose dynamics never advance.

**Why it derails.** A Minecraft server must link and load the whole simulator, with its solver
hierarchies and carrier arrays, to place one block. Any change to a solver's internal state
changes the game-facing format. The C ABI exposes simulation rather than a planet. And the
three-tier rule is weaker than it looks: Tier 1 is one indivisible lump from the consumer's side.

**Fix.** Split producer from product.

1. A small bottom crate (call it `deeptime-model`) defines the immutable **read model**: the
   derived surface fields, strata stacks, anchored records, catalogs and provenance that a
   query needs, plus the query traits. It depends on nothing but `deeptime-noddy`.
2. `deeptime-core` (the simulator) produces a read model at each published epoch. `deeptime-synth`,
   `deeptime-ffi`, `deeptime-studio` and the chunk path of `deeptime-mc-plugin` depend on the
   model, not on the simulator.
3. Live dynamics moves out of the world into its own small crate with its own snapshot type. A
   daily step then publishes a few hundred kilobytes, not the planet.
4. Every query, from every consumer, takes one explicit pin:
   `PlanetView = (planet content hash, realization id, overlay epoch)`. There is no ambient
   "current world". Caches key on the pin. The M6 parity gate is stated at a pin.
5. A planet's identity is the content hash of its artifact. The seed is an input to a run.

This is the single change that most reduces coupling, and it has to precede the format work.

### P0-2. The consumers are integrated last. The plan has an integration cliff at M6 and M7.

**The roadmap as written.** M0 to M5 build numerics and physics. M6 introduces `WorldProjection`,
`ScalePolicy`, `ChunkGeologyProgram`, `MaterialEvaluator`, `PlanetDynamics` and the 3D slicer
together. M7 syncs `deeptime-mc-plugin` and `deeptime-ffi`.

**Why that is a cliff.**

- **Nobody sees a wonder until M6.** M2 gates on "fixture tests for Grand Canyon, Niagara, Tepui,
  Atoll, Volcano, Salt Flat". Without a realization path those tests can only inspect macro
  descriptors (`D`, `phi_c`, knickpoint records). Whether a descriptor set makes a convincing
  canyon in blocks is a judgment that needs blocks. When M6 discovers that synth needs a field
  the macro model does not carry (terrace count, recession profile per unit, meander phase),
  the carrier layout, the stage outputs and `.dtplanet` v3 are five milestones old.
- **The end consumer has never run.** `deeptime-mc-plugin` declares `jni` and exports no JNI
  function. `HANDOFF.md` section 1.1 names `nativeFillChunkColumn`, `nativeSetRegistries`,
  `nativeFillDhLod`, `nativeStepBackgroundPlanet` and `nativeQueryChunkOverlay`; none exists,
  and the Java mod is a follow-on track. `HANDOFF.md` nonetheless lists the plugin under
  "Already built and verified".
- **M0 gates on M4 and M6 deliverables.** M0 gate 6, "Reference vs accelerated synthetic
  200-overlap chunk test", needs the chronological reference evaluator (scoped to M4) and the
  displaced-support index and compiled program (scoped to M6). The M0 row also says
  "8 Hard M0 Gates" and lists seven.
- **Section 4.5 says "Reference Evaluator First" and section 5 schedules it fourth.**

**Fix: build the thin path first, then widen it at every milestone.**

1. **A walking skeleton inside M0.** Kinematic tectonics fixture, a trivial `ColumnModel`, one
   carrier strata stack, the run store, the read model, the slow exact `MaterialEvaluator`, a
   version 0 `WorldProjection` and `ScalePolicy`, one `VoxelSink` feeding both `DTVA` v2 and
   `MNC1`, the Studio slicer, a C program calling `deeptime.h`, and a real chunk through the
   plugin. Every piece is the simplest correct version. The optimizer (`ChunkGeologyProgram`)
   stays at M6, because the reference evaluator defines what it must equal.
2. **Each milestone ships its landforms through to blocks.** A landform is done when it has a
   macro descriptor, a reference realization, and a fixture image in the slicer.
3. **Three lanes after M0**, joined by fixtures rather than by each other:
   - Lane A, physics: M1 to M5.
   - Lane B, query and realization: evaluator, projection, LOD, `DTVA`, `MNC1`, FFI, plugin,
     live dynamics. Live dynamics needs only a climate backbone and can start from the
     present-day Earth relief fixture that M3 already plans to use.
   - Lane C, workbench, observability, calibration.
4. **Fixture planets are the seam.** A handful of tiny checked-in artifacts (flat strata, dipping
   strata with one fault, a canyon descriptor, an atoll, karst over ore, a cube corner) that
   Lane B consumes and Lane A must keep producing. This generalizes the kinematic fixture, which
   is the best idea in Rev 2.1, from one interface to all of them: prescribed climate,
   prescribed sea-level curve, prescribed strata.

### P0-3. No field and column registry. `Carrier` becomes the god object and the format freezes early.

**The pressure.** Invariant 2 lists what a carrier holds: area, volumes, age, `L`, damage, `F`,
`ln Te`, a strata stack with truncation pointer, P-T assemblage records, relief descriptors,
karst and glacial integrals. Each milestone adds more. `Anchored<T>` has about twenty payload
kinds from every landform and mineral module. Both live in `deeptime-core/carrier/`, so every
module edits one central type.

**What needs the same description of a field.** At least eight systems:

| System | What it needs to know about a field |
|---|---|
| Carrier and grid storage | type, frame class, how it advects (scalar, tangent vector, stack handle) |
| Carrier population control | split and merge rule (sum, area-weighted mean, max, custom) |
| Stage DAG | which stage writes it, which stages read it, same-step or lagged |
| `.dtrun` and `.dtplanet` | id, dtype, units, codec, hash |
| Studio layers | dependencies, range policy, ramp |
| A/B diff | whether subtraction, resampling or interpolation has meaning (it does not for rock ids) |
| FFI and services | query by id, so the ABI does not grow a function per field |
| State-hash ledger (P0-4) | what to hash, per stage |

Rev 2.1 has none of these as data. Today the manifest's layer list is a hand-written `vec!`
(`session.rs:76`), the layer catalog is hand-written match arms (`render.rs:294`), and the
service table has one function pointer per field (`services.rs:52` to `58`).

**Two consequences already visible.**

- **Premature freeze.** M0 delivers the "58-layer registry" and `.dtplanet` v3. Most of those
  layers name fields that M1 to M5 create. Either the format is frozen empty and bumped every
  milestone, or it is designed without knowing its contents.
- **Extension arrives last.** Exoplanet and fantasy presets are M7. The skeleton already couples
  `FantasyFieldSpec` into density, heat and erodibility (`planet.rs:9`), and fakes Europa by
  setting `mantle_density_kg_m3: 1000.0` and `felsic_density_kg_m3: 917.0`. Rev 2.1's
  `ColumnModel` signature has no slot for either. Added at M7, a fantasy field touches the
  carrier, the column model, every stage that reads density, and the format: a retrofit through
  frozen contracts, which is how a switch graveyard starts.

**Fix.**

1. **One typed field catalog** in `deeptime-model`: stable numeric id, name, dtype, SI unit,
   frame class (`Carrier`, `Anchored`, `GeoField`, `Derived`), advection behavior, split and
   merge rule, diff and resample semantics, owning stage.
2. **Carriers are core columns plus registered columns.** The one advection kernel handles all
   columns generically from the catalog. A module adds state by registering a column. No kernel
   edit, no format version bump.
3. **`Anchored` is per-kind tables sharing a header table and one kernel**, registered the same
   way. A central enum of twenty payloads would make every module depend on every other.
4. **The container is self-describing** (a field directory, as spec 07 section 6.2 already
   sketches for `.dtf`). Then the format is never frozen against missing physics; only the
   container and the catalog rules are.
5. **The extension seam is defined at M0 and exercised early.** A preset declares extra carrier
   channels and a material-law table giving each channel's contribution to density, heat and
   erodibility. Mars is already in the M1 gate. Add one fantasy channel and one non-silicate
   preset to the M0 and M2 fixture gates, so Earth-only assumptions surface while they are cheap.

### P0-4. "Fail explicitly" without forensics. The debugging spine is missing.

V1 reached 217k lines mostly because coupled emergent output is hard to explain. Decision #4
removes caps, solver switching and fallbacks, which is right. It also removes what used to keep
runs alive, and Rev 2.1 adds nothing that makes a failure, or a quietly wrong planet, cheap to
diagnose. The plan's observability is a per-stage time and RSS ledger, 58 map layers and an A/B
diff. Maps are the least useful instrument for this class of bug.

**Missing, in order of value.**

1. **Run identity.** One hash over engine build, parameter registry, catalogs, planet spec, run
   configuration, seed, platform and CPU feature level, thread count, solver choice. Spec 07's
   `.dtrun` manifest has `build:{git,features}` and the spec only. Without the rest an A/B diff
   cannot say what differs between A and B.
2. **A state-hash ledger.** Each stage, each accepted epoch, records a hash of every output it
   wrote. Two runs then bisect mechanically to the first divergent `(epoch, stage, field)`.
   This turns "the planet changed after that commit" from a day into a minute. It costs one
   pass over data the stage just produced.
3. **A conservation ledger as a kernel service.** Every stage declares the budgets it moves
   (rock volume, water, carbon, energy, area). The scheduler checks closure at commit and stores
   the series. Rev 2.1 names closures one at a time (carbon to `1e-9`, marker volume to
   `1e-12`). V1's leaks were the ones nobody had named.
4. **A failure bundle.** The transactional epoch already holds a frozen baseline. On divergence,
   a non-finite value or a ledger violation, the scheduler writes the baseline reference, the
   failing stage's inputs, residual history and offending cells to the run store, and the
   replay harness opens it. Without this, every explicit failure is a full re-run.
5. **A metrics table.** Per-epoch scalars (land fraction, hypsometry moments, plate count, RMS
   speed, `pCO2`, iteration and sub-step counts, ledger residuals, stage times, RSS) in a
   columnar file in the run. Studio charts them; ensembles overlay them. Today the stream
   carries six scalars per frame (`server.rs:1831`).
6. **Scorecards as data.** `validate_earth_observables` (`session.rs:160`) hard-codes twelve
   bands inside the simulator crate. The Earth scorecard should be a data file evaluated by a
   tool, per seed and per ensemble, and tracked per commit.

**Three prerequisites the kernel must meet, or none of this works.**

- **No hidden state.** `SimSession` threads one `&mut Rng` through every stage
  (`session.rs:353`, then `435`, `445`, `466`, `527`). A stage that draws one more number
  changes every later stage, so stages cannot be replayed or bisected alone. The RNG must be
  keyed: `(seed, stream, stable entity id, epoch)`, never a shared sequence. Stochastic births
  that must agree between N=64 and N=128 twin tests should be drawn in physical space, not per
  cell, or the twin test compares two different histories.
- **Stable ids.** `EventLog::push` and `SiteRegistry::add` assign `len + 1`
  (`format/lib.rs:88`, `170`). Ids then depend on execution order, parallel stages cannot
  create records deterministically, and comparing ids across two runs means nothing.
- **One observer sink.** A single trait for progress, logs, metrics, ledger entries and
  failures, implemented by the CLI, Studio, the FFI and the plugin. Tier 1 has no logging
  facility today.

### P0-5. Determinism and world compatibility are undecided at three levels.

Spec 07 section 3.6 promises identical results at any thread count. That is one level of three,
and the other two are product decisions.

| Level | Question | State in Rev 2.1 |
|---|---|---|
| Thread count | Same result on 1 or 16 threads? | Promised in spec 07. Not expressible in the current `Executor` (P1-3). |
| Platform | Same result on Linux x86-64-v3, baseline x86-64, aarch64, macOS, Windows? | Silent. `natives.yml` describes eight platforms plus v3 variants. |
| Engine version | Same seed, same planet, after a physics fix? | Silent. |

**Why platform matters.** `f64::sin`, `exp`, `ln` and `powf` call the platform math library and
are not bit-identical across operating systems. Fused multiply-add differs by CPU level.
Iteration counts for "sub-step to a tolerance" loops depend on those last bits.

**Why it reaches the player.** A Minecraft world generates chunks lazily, over months.

- If the server re-simulates the planet from the seed on each start (what the code does now),
  a platform change or an engine patch produces a different planet. Old chunks keep the old
  terrain and new chunks get the new one: a cliff at every boundary.
- If the planet is loaded from an artifact, the simulation need not be reproducible across
  platforms. But chunk synthesis still must be, because two adjacent chunks may be generated
  months apart on different hardware.
- If the synth code changes between versions, the same seam appears even with a fixed artifact.

**Why it reaches Decision #2.** The offline seed-selection wrapper returns a seed that was
checked to contain every wonder. If the player's server re-simulates that seed on a different
platform or build, the guarantee is void. The wrapper's output has to be either an artifact, or
a seed under a determinism guarantee strong enough to reproduce it.

**Recommended contract** (the founder questions in section 8 ask for confirmation).

1. **Simulation:** bit-reproducible for the same build, platform class and run configuration,
   at any thread count. No promise across platforms or engine versions.
2. **The artifact is the source of truth.** A world save pins the planet by content hash. It is
   never re-simulated.
3. **Synthesis:** bit-exact across platforms. In practice: IEEE basic operations plus one
   vendored math library, no contraction, no platform `libm` on that path.
4. **Realization version** is pinned in the world save next to the artifact hash.

Items 3 and 4 constrain code written in M0 (the RNG, the math calls, the hashing). They are
close to free now and very expensive after M6.

### P0-6. V2 has no working CI, and no cutover plan from the skeleton.

**CI.** `.github/workflows/ci.yml` is V1's. Its `gradle` job runs in `neoforge/` and calls
`tools/ci/junit-summary.py`; neither directory exists at `b4139c8fc`. Its header describes a
`mic-viewer` git dependency that is no longer in `Cargo.toml`. The `rust` job checks out this
repository alone, while the workspace resolves `mic-native-*` from `../mic-native`
(`Cargo.toml` workspace dependencies), so it cannot load the workspace unless the runner
happens to have a sibling checkout. It installs Rust with `rustup`, not the Nix shell, and the
FFI test shells out to `clang`. Rev 2.1 lists "Full workspace `fmt`, `clippy`, `test`,
`cargo-deny`" as the M7 gate. That is the entry condition for M0, not the exit of M7.

**Cutover.** The workspace holds 14,883 lines of a V2 that Rev 2.1 largely supersedes
(`lithosphere.rs` 1,251 lines, `surface.rs`, `climate.rs`, the noise-based `synth/lib.rs`,
`chunk_fill.rs`). Four consumers read its public fields directly
(`world.surface.elevation_m`, `world.lithosphere.h_felsic_m` and so on). The plan does not say
whether M0 is built beside the old engine, replaces it module by module, or starts clean. Left
unstated, the default is two engines in one crate with the old tests kept green.

**Test cost compounds it.** Because no artifact can be loaded, every crate's tests simulate a
planet: four tests in `core/lib.rs`, one each in synth, ffi, the plugin and the Studio server.
As the physics gets heavier, every consumer's test time grows with it.

**Fix.**

1. Repair CI before M0: Nix shell, a `mic-native` checkout pinned by revision, the four
   commands in `CLAUDE.md`, and a separate lane on the shared worker for benches and ensembles.
2. State the cutover: introduce the read model facade (P0-1), port the four consumers onto it
   while the old simulator still feeds it, build the new kernel in new crates, switch the
   producer, delete the old modules in the same series. No flag, no long overlap.
3. Consumer tests load fixture planets (P0-2) instead of simulating.

---

## 3. P1 Major System Design Risks

### P1-1. The kernel is described in one sentence

Invariant 6 is the whole specification of the scheduler: stages take typed read-only views and
return typed deltas. Section 4.4 adds four clocks. What is not designed:

- **What a stage is.** A trait, its declared reads and writes (from the catalog), its clock, and
  how a preset removes or replaces it. Mars has no plate boundaries; Europa has an ice shell.
  The plan notes the borrow checker enforces the DAG. It enforces aliasing. Which stage may read
  which field is a dependency rule, and inside one crate nothing enforces it (P1-2).
- **The commit protocol and its memory cost.** "Typed output deltas" for a 100 MB carrier set
  are either a second copy (double the peak) or an in-place write with an undo journal. This is
  the largest single line in the RAM budget and it is undecided.
- **Abort.** On an explicit failure the accepted state must be untouched and a bundle written
  (P0-4). That needs the same decision.
- **The preemption quantum.** `HANDOFF.md` promises `nativeStepBackgroundPlanet(planetId,
  maxBudgetMs)`, and `step_budget` (`session.rs:496`) checks the clock between steps. One Rev
  2.1 epoch contains a viscoplastic Picard solve that may run for seconds. Either the epoch is
  the quantum, or stages poll a yield token at sub-step boundaries. `mic-native` already offers
  `governor::over_budget(pool)` for exactly this; nothing calls it.
- **Three regime handoffs.** Deep time, to the kyr finisher under kinematic drift, to daily live
  dynamics at `N_d = 32`. Each is a state transfer with a conservation requirement and an owner
  for every reservoir. Who owns grounded ice at day zero of gameplay: the finisher's ice sheet
  or the live model's snowpack? The plan does not say.
- **`N_d` against the mesh list.** `N_d = 32` is called "an exact divisor of 64/128". Invariant 1
  also supports N = 48 and 96, which 32 does not divide. The restriction operator for those
  cases is unspecified.
- **`Derived` is rebuilt every epoch**, including the compiled spatial index, `WonderRegistry`
  and synth features. Nobody queries those between epochs of an unattended run. They should be
  built on demand and memoized by input version: the same mechanism as the layer cache.

### P1-2. `deeptime-core` is one crate holding twelve subsystems

Section 3 puts mesh, solver, column, carrier, mantle, tectonics, flexure, hydrology, climate,
landforms, structure, minerals and dynamics in one crate.

- **The plan budgets "cross-module reads" and has no instrument to count them.** Inside a crate
  every module can reach every other. Today every state struct has public fields.
- **Rebuild and merge contention.** One edit recompiles all twelve. Parallel lanes (P0-2) meet in
  one `lib.rs` and one set of central types.
- **A hidden cycle.** `EventLog`, `GeoEvent`, `SiteRegistry` and `GeoSite` are defined in
  `deeptime-format` (`format/lib.rs`, from line 44), and core depends on format. Rev 2.1 defines
  `Anchored<T>` in core and its serialization in format. Then either format depends on core (a
  cycle), or the domain types stay in the I/O crate (the present leak), or core serializes
  itself (and format has no job). The plan does not choose.
- **I/O inside the simulator.** `PlanetWorld::save_archive` lives in `session.rs`.

**Recommended crate map** (same tiers, seams moved; a founder decision, section 8).

| Crate | Holds | Depends on |
|---|---|---|
| `deeptime-noddy` | unchanged | nothing |
| `deeptime-model` | field catalog, record and read-model types, ids, units, errors, observer trait | noddy |
| `deeptime-format` | codecs and the container only | model |
| `deeptime-kernel` | mesh, the two solver engines, carrier and anchored stores, scheduler, clocks, RNG, executor | model |
| `deeptime-physics` (or one crate per stage family) | stages only | kernel, model |
| `deeptime-core` | wiring: presets to stage set, run driver | kernel, physics, format |
| `deeptime-live` | daily dynamics and its snapshot | model |
| `deeptime-synth` | evaluator, projection, realization, voxel sinks | model, live |
| `deeptime-ffi`, `-studio`, `-cli`, `-mc-plugin` | as now | synth, model; core only where they run simulations |

With stage families in separate crates, the manifest's dependency edges are the stage DAG and
the compiler enforces Invariant 6.

### P1-3. The executor contract is unproven and too small

- **Nothing uses it.** `Executor` has one method, `par_range(len, min_chunk, f)` (`exec.rs:14`).
  The only stage that receives it names the parameter `_exec` (`lithosphere.rs:408`). No
  parallel code in the simulator has ever run through the abstraction that `CLAUDE.md` makes the
  basis of the Tier 3 threading rule.
- **It cannot express Rev 2.1's four patterns:** a map over cells; an order-fixed reduction (PCG
  dot products, ledger sums), which determinism requires; level-scheduled sweeps for Engine 2
  (parallel within a topological level, ordered across levels); scatter with per-range
  accumulators merged in index order (particle to grid).
- **The Tier 3 adapter has a silent fallback and a silent skip.** In `MicNativeExecutor::par_range`
  (`mc-plugin/lib.rs:48` to `71`), if `rt::scope` fails the closure runs serially on the calling
  thread, with the comment "Safe fallback". If instead a `spawn` inside the scope is refused, the
  body returns early and `scope` yields `Ok(Err(_))`, which `res.is_err()` does not see: the
  remaining ranges never run and nothing is reported. A priority-inversion refusal is the
  expected result of asking the background pool from a Java thread. Decision #4 forbids this
  for GPU errors; the same reasoning applies here.
- **The solver choice has a tier consequence.** M0 benchmarks MG-PCG against sparse Cholesky. A
  third-party sparse factorization usually brings its own thread pool, which the Tier 3 rule
  forbids, and may not be bit-stable across thread counts. Add two selection criteria to that
  benchmark: runs under `Executor`, and identical output at 1 and N threads.
- **Studio has no pool policy.** One OS thread per run (`server.rs:1767`), one per connection
  (`server.rs:312`), the global Rayon pool for all of them. Add a tile renderer, a voxel
  streamer and a store writer and they all compete without priorities.

**Fix.** Design the executor from the four patterns and three contexts (CLI, Studio, plugin).
Return errors; never substitute a different execution. Carry a cancel and yield token.

### P1-4. Run lifecycle is implemented per front end, and checkpoints live in the wrong tier

Start, pause, resume, cancel, progress and checkpoint are needed by four front ends:

| Front end | Today |
|---|---|
| Studio | `spawn_run_worker`: an atomic flag polled between steps, pause by 40 ms sleeps (`server.rs:1813`), no checkpoint |
| CLI | `run_to_completion`, no progress, no resume |
| FFI | `deeptime_planet_create` blocks until done; no progress, no cancel |
| Plugin | `generate` blocks; `HANDOFF.md` promises budgeted background stepping with checkpoints under `<world>/deeptime/planets/<id>/` |

`SimSession` cannot be serialized, so none of them can resume after a restart. Section 3 lists
`.dtrun` under both `deeptime-format` and `deeptime-studio`. A server that restarts halfway
through a background exoplanet needs the same checkpoint and resume as the workbench, and Tier 3
cannot depend on Tier 2.

**Fix.** One Tier 1 run driver: `step(budget) -> Progress`, `checkpoint`, `resume`, `cancel`, and
the observer sink. The run store is Tier 1. A Minecraft world's planet directory is then an
ordinary run store that Studio can open, which is also the best debugging tool for player
reports.

### P1-5. Service and C ABIs are single-planet, unversionable, and free to break today

- **One planet per process.** `static ACTIVE_PLANET` (`services.rs:24`); `acquire_snapshot` takes
  no argument (`services.rs:53`). `HANDOFF.md` sections 2.1 and 2.2 specify
  `acquire_snapshot(planet_id)` and a multi-planet dimension scheduler.
- **A fabricated default.** `planet_cell()` (`services.rs:27` to `41`) simulates an Earth-like
  planet with seed 1 if nothing has been published. A consumer that calls early gets plausible
  data from a planet that does not exist. A null snapshot returns `288.0` K (`services.rs:97`).
- **No thread model in the C ABI.** `deeptime_dynamics_step(DtPlanet *)` mutates while
  `deeptime_query_column(const DtPlanet *)` reads. The header states no rule. In a job-threaded
  engine that is a data race.
- **Structs cannot grow.** No size or version field. Errors are a bare `-1` or `-2`. An unknown
  preset becomes `"earthlike"` (`ffi/lib.rs:79`, `82`), an invalid tracer id becomes
  `"fallout_cs137"` (`ffi/lib.rs:284`, `services.rs:157`), and `face_res < 8` is ignored.
- **Minecraft inside Tier 1.** Every FFI query builds a synthesizer with
  `HeightMapping::minecraft_tall()` (`ffi/lib.rs:156`, `194`). A Unity or Godot user receives
  `surface_y` in Minecraft's tall-world range.
- **The header is maintained by hand** and tested for struct sizes only.

**The opportunity.** No other mod in the workspace references `deeptime.planet`,
`deeptime.dynamics` or `deeptime.sites`. Spec 07 section 4.6 says "keep v1 symbols for ABI
stability". There is no one to keep them for. Redesign both surfaces once, now: a planet handle
on every call, size-prefixed structs, a status code with a retrievable message, snapshot acquire
and release mirroring `mic-native`'s snapshot rule, asynchronous job handles, field queries by
catalog id, and a realization argument. Then use the C ABI from M0 as a test and analysis
surface (a Python binding for calibration notebooks), so it is exercised for seven milestones
before it is frozen.

### P1-6. Five consumers, no level-of-detail contract

**Today the surface is a family of surfaces.** `sample_column(dir, detail_scale_m)` rolls noise
octaves off by sample spacing (`synth/lib.rs:47`, `84`). Each consumer passes a different
spacing: chunks pass 16 blocks (`synth/lib.rs:562`), Distant Horizons passes `step * 4`
(`chunk_fill.rs:376`), the 3D point query passes a fixed 1,500 m (`synth/lib.rs:450`), Studio
passes its own, and FFI callers pass anything. A coarser level is not a reduction of a finer
one. Rivers are a threshold on that noise, so a channel present at one spacing is absent at
another, and distant terrain changes shape as chunks load.

**Rev 2.1 fixes the cause for one consumer.** Features become records and the fill becomes a
compiled program "once per chunk". That defines block resolution. The plan does not say what a
Distant Horizons column at 64 blocks, a vista pixel, or a zoom-3 map tile contains. Is a karst
tower ten blocks wide in the far view? Spec 04 line 1076 records that V1 had exactly this
disagreement for flows and craters.

**Fix: one definition, one test.**

1. Level 0, the block lattice at a pin, is the truth.
2. Level k is a declared reducer of level 0 over its footprint (for example highest surface and
   modal top material).
3. Features are vector data, generalized per level like a map: each kind states how it draws at
   scale k (a river keeps at least one sample of width at every level; a canyon narrower than a
   sample becomes a trough of the same depth).
4. Gate: for random regions, level k differs from the reducer applied to level 0 by less than a
   stated bound, and no feature with relief above a stated threshold vanishes.
5. A Studio tile declares its chart, SI or game. Spec 07 section 6.3 switches from macro fields
   to synth at zoom 3 with no label.

**`ScalePolicy` must be total, not only about wonders.** Decision #3 is framed around wonder
geometry. The same policy governs every sub-cell shape, including bedding. With 10.5 m per block
vertically, vertical exaggeration is 19.4 at a circumference of 196,608 blocks (spec 07 section
4.1) and about 58 at 65,536. Apparent dip follows `tan(dip_block) = VE * tan(dip)`, so a 3
degree regional dip draws at about 45 degrees in the first world and about 72 in the second.
Whatever the founders decide for wonders, the policy needs a stated rule for each geometric
class (strata, folds, faults, channels, caves), and it belongs in the pinned realization.

### P1-7. Cache and overlay architecture is unspecified

At least eight caches are implied: region prefetch (`HANDOFF.md` section 1.1), compiled chunk
programs, the spatial index, Distant Horizons columns, Studio tiles on disk, Studio PNGs in
memory, derived layer planes, voxel streams. None has a key, a budget or an owner.

- **Live cover is baked into base material.** `ColumnSample` carries live temperature, snow, ice
  and fallout (`synth/lib.rs:160` to `166`), and `chunk_fill` turns them into blocks. If that
  survives into Rev 2.1, every cached region is stale after one game day. A 32 by 32 chunk
  region at the 15 to 45 KB per chunk in `ARCHITECTURE.md` section 6 is 15 to 46 MB of encoded
  frames discarded daily.
- **Fix: `MaterialEvaluator` is base composed with overlay.** Base is immutable and cacheable
  for the life of the pin. Overlay is a cheap pass per epoch and is never cached. The M6 parity
  gate tests each separately.
- **Chunk catch-up should apply a target state, not a delta.** `HANDOFF.md` describes a diff
  between a chunk's last applied epoch and now. A diff needs the old dynamics state, which
  nobody keeps. "The cover this column should have at epoch E" needs no history, is idempotent,
  and cannot race a prefetch made at an older epoch.
- **Memory inside the Minecraft process is not owned.** The plugin's allocations sit outside the
  Java heap. `mic-native-rt` has `memory::register` and `governor::set_mem_budget`; the plugin
  calls neither. With several planets loaded the plan needs a stated byte budget per planet and
  a stated behavior at the limit. That behavior is a founder-visible rule (section 8).
- **Studio's PNG cache** clears itself wholesale at 256 entries of any size
  (`server.rs:697`), so it is bounded in count and unbounded in bytes.
- **Historical 3D queries are expensive by design.** Reconstructing 200 Ma geology means loading
  a checkpoint and building that epoch's read model. Scrubbing a timeline in the dual slicer
  pins several. Peak memory is live state plus K historical models, and K is unstated.

### P1-8. A format zoo with no evolution policy

**Versioned surfaces in play** (at least eleven): `.dtplanet`, the `.dtl` layer codec, `.dtrun`
with its `.dtf` frames, `.dtck` checkpoints and `.dtm` marker files, `features.dtf`, `DTVA`,
`MNC1` and `MNR1` (owned by `mic-native-bridge`), `deeptime.h`, three service tables, the data
catalogs, the parameter registry.

- **Version constants are scattered and duplicated.** `FORMAT_VERSION = 2` (`format/lib.rs:20`),
  `LAYER_VERSION = 2` (`layer.rs:10`), `format_version = "2.0"` in workspace metadata,
  `DEEPTIME_ABI_VERSION` once in Rust and once in the header.
- **No reader accepts an older version.** `read_manifest` rejects anything but the current
  number. Under P0-5 a world save pins an artifact for years.
- **A name collision in the spec.** Spec 07 uses `.dtf` for keyframes (section 6.2) and for
  `features.dtf` (section 4.2).
- **`.dtplanet` and `.dtrun` overlap.** A published planet is one epoch of a run without the
  checkpoints.
- **Material ids are positions in a JSON array.** `rock_id` is an index into `rocks.json`.
  Reordering the file changes the meaning of every stored planet. `index_of` returns rock 0 for
  an unknown name (`planet.rs:79`).
- **Disk growth is unowned.** Section 4.6 has each keyframe reference an immutable checkpoint.
  If every one of 250 to 500 epochs carried a full N=128 carrier set, a run is 25 to 50 GB raw
  [estimate, from Round 1's 100 MB]. Six seeds, two resolutions and a sweep multiply that.
- **The runtime wants to map, not decompress.** A game server should map the read model and page
  it in. LZ4 blobs must be inflated onto the heap.

**Fix.**

1. One container, three profiles: `run` (history and checkpoints), `planet` (one epoch, read
   model only), `export`.
2. Content-addressed blobs, so catalogs, mesh tables and unchanged fields are stored once.
3. The artifact embeds its catalogs. Material ids are stable names interned per artifact.
4. A written compatibility promise per surface: which are stable, from which milestone, and how
   old versions are read.
5. Checkpoint cadence, keyframe cadence and retention are explicit run configuration. Deletion
   is a command a person runs.

### P1-9. Calibration at scale has no architecture

Round 1 asked for a parameter registry, stage replay, twin tests and ensemble gates. Rev 2.1
adopted them as `deeptime-cli bench` features. The volume is the problem: Round 1 counted 165
calibration tags. One-at-a-time sensitivity, two directions, six seeds is about 2,000 runs
[165 x 2 x 6 = 1,980] of a simulation whose length is not yet measured. `CLAUDE.md` forbids
heavy runs on the laptop.

**Missing.**

- **An experiment manifest.** A matrix of overrides over spec, parameters, seed and N, expanding
  to runs.
- **A content-addressed run store.** Run id is the identity hash (P0-4). Re-running an experiment
  computes only the cells that are missing.
- **Fork from checkpoint.** A sweep over a late-stage parameter (a karst constant, a finisher
  rate) should start from the last epoch before that parameter first matters, not repeat 500
  Myr of tectonics. This needs the registry to record which stages read which parameter, and
  checkpoints that hold state but not parameters. It is the largest available multiplier on
  calibration speed and it constrains the checkpoint format now.
- **Remote execution.** A way to submit an experiment to the shared worker and browse the
  results from a laptop.
- **Three regression levels**, because bit-exact goldens break on every intended physics change
  and ensemble gates are slow:
  1. State-hash equality for refactors that must not change results. Per commit.
  2. Stage fixtures with tolerances. Per commit.
  3. Ensemble scorecards. Nightly, on the worker, reported and compared, never acted on
     automatically.
- **A named act for physics changes:** a commit that is meant to change hashes re-blesses them
  and records the scorecard delta.

### P1-10. Studio back end and front end have no architecture

**Back end today.** A hand-written HTTP/1.1 server on `std::net`; `server.rs` is 2,186 lines of
routing, handlers, the run worker and tests; the simulation runs as a thread in the server
process; state sits behind one `RwLock<RunData>`, and `broadcast` takes the write lock to send
an event (`server.rs:150`).

**Front end today.** 3,539 lines of unbundled JavaScript, HTML and CSS, no types, no tests, no
shared schema with the Rust side, which emits ad hoc `json!` values.

**Rev 2.1 adds** a disk store, a tile pyramid, 58 layers, A/B diff, a chunked voxel stream with
cancellation, a dual slicer, historical reconstruction, and (from P0-4) time series, scorecards
and failure bundles. The plan gives all of this one phrase in the crate tree.

**Recommended shape.**

1. **The run store is the only channel between a simulation and a viewer.** The simulator writes
   immutable epochs. Studio reads stores. "Start a run" launches the CLI as a child process.
   A simulation that diverges, panics or exhausts memory cannot take the workbench down;
   cancel is a signal; a run on the shared worker and a run on the laptop look the same;
   progressive display is reading the newest committed epoch; there is no lock shared between
   simulation and UI.
2. **Layer kernels move to Tier 1.** A layer is a function from stored fields to a plane. The
   CLI can then export any layer without a server, CI can snapshot-test layers, and the C ABI
   can serve them. Studio keeps tiles, PNG encoding and HTTP.
3. **A job queue with priorities and cancellation** for tiles, voxel streams and historical
   reconstruction. An interactive tile should not wait behind a 500-tile overview.
4. **One API schema**, generated from Rust types, consumed by the front end.
5. **A front end structure decided before it triples in size.** Whether to keep zero
   dependencies and no build step is a founder decision (section 8).
6. **Network safety.** The server sends `Access-Control-Allow-Origin: *` (`server.rs:395`, `1974`) and
   accepts POSTs that start runs. With a disk store, any web page open in the same browser can
   start simulations and fill the disk on localhost. Bound to a worker's public interface it has
   no authentication at all.

### P1-11. Sequencing defects inside the physics milestones

- **M0 mixes three risk classes:** numerical research (operators and solvers), kernel contracts
  (types, scheduler, formats), and tooling (store, layers, A/B, bench). A slip in the bending
  operator blocks the store. Split it: **M0a** contracts, CI and the walking skeleton;
  **M0b** the numerics gates. They can run in parallel.
- **M2 needs M3's clock.** M2 gates on Niagara and atoll fixtures and builds karst, glaciers,
  reefs and megafloods. Section 4.4 says those form in the recent-epoch finisher under
  Milankovitch sea level, which is M3. Build the finisher clock in M2, driven by a prescribed
  sea-level and climate curve, and let M3 replace the curve.
- **M1 gates on hypsometry** ("M1-M7") before erosion, flexural coupling and sea level exist.
  Astra raised this in Round 1 and Rev 2.1 kept it, with a prescribed climate fixture only.
  State which of the seven metrics M1 can own.
- **M2 does not say what supplies runoff.** M1 names its prescribed climate fixture; M2 should.
- **M4 contains hydrology** ("branching river/delta/meander/fan descriptors") inside the
  structure milestone.
- **The first closed-loop run is at M3.** Tectonics to erosion to flexure and back, and uplift to
  weathering to carbon to climate and back, first close together there. That is where "passes in
  fixtures, fails when coupled" lands. Keep a **standing coupled run from the end of M0**, with
  fixture providers standing in for stages not yet built. Every commit keeps it finite with
  ledgers closed; its scorecard is recorded and not gated until the real stages exist. The
  fixtures are test providers of the same trait and are deleted when replaced, so this adds no
  switch.
- **The finisher is absent from the M0 cost slice.** Two to three Myr at 5 to 20 kyr is 100 to
  600 steps of hydrology, ice, sea level, karst and reefs. Its stages arrive at M2 and M3, so
  the "honest measured budget" of M0 cannot include what may be the most expensive clock. Add a
  workload count for it now and measure it at M2.
- **Device residency must shape the solver trait at M0.** The `wgpu` path is M7. If
  `LinearSolver` hands out host slices per iteration, M7 rewrites the trait. Decide at M0 that
  the GPU boundary is the solve (coefficients assembled on the CPU, solve on the device), so no
  physics is written twice.

---

## 4. P2 Important High-Level Clarifications

1. **The top-level state object has no name.** Rev 2.1 never mentions `PlanetWorld` or
   `SimSession`, or what replaces them.
2. **Four overlapping record stores.** `EventLog`, `Anchored<T>` provenance, `SiteRegistry`,
   `WonderRegistry`. State it once: anchored tables are the store; the event log is a typed
   journal of their births, deaths and transitions plus global events; sites and wonders are
   views. Events carry typed payloads, not prose written at simulation time
   (`session.rs:486` formats English into the log), and are merged by the scheduler in a fixed
   key order. Four stages currently share `&mut EventLog`.
3. **`PlanetSpec` holds three things.** Physical description, numerics (`face_res`, `dt_myr`,
   `planet.rs:93`, `97`), and nothing yet for the game projection. Split into `PlanetSpec`,
   `RunConfig` and `Realization`, three hashes. Presets become data, as `CLAUDE.md` already
   requires; today they are five Rust functions.
4. **Tier 1 contains Minecraft.** `HeightMapping::minecraft_tall()` (`synth/lib.rs:125`),
   `surface_y`, block-unit `cylindrical_to_dir`. The realization should be a value supplied by
   the consumer; the named Minecraft preset belongs in Tier 3.
5. **Invariant 5 stops at the simulator's edge.** The skeleton's boundary code has at least nine
   silent substitutions: the serial executor fallback, the fabricated default planet, preset to
   Earth, tracer to caesium, rock name to index 0, unmapped rock to `minecraft:stone`
   (`chunk_fill.rs:109`), elevation clamped into the height range
   (`synth/lib.rs:142`), latitude clamped at 0.498 pi, `face_res < 8` ignored. The invariant
   already says every guard is classified in the registry. Extend the classification to these
   crates.
6. **Palette totality should be declared in data.** A datapack that maps no block for a rock
   class currently yields stone without a word. Either the world fails to load with the list of
   unmapped classes, or the datapack names its own default. Both are explicit.
7. **Catalogs have no load phase.** Parse, validate (schema, ranges, cross-references such as
   `weathers_to`, units), intern, hash; report every error at once. The embedded default parses
   with `expect` (`planet.rs:44`).
8. **Terrain-altering impulses need a home.** `Impulse::ImpactEvent` and `HANDOFF.md` Track 3
   megaprojects change geometry after generation. Decide whether such edits are overlay records
   in Tier 1 that the evaluator composes, or world storage in Tier 3. Cache keys (P1-7) depend
   on the answer.
9. **Game time to planet time is unspecified.** How many planet seconds one tick represents, what
   `/time set` and sleeping do, how a planet with no players catches up, and what day zero is
   when several planets share a calendar. This belongs in the realization.
10. **The projection should be a published service.** `mic-climate` and `mic-rtsim` work in block
    coordinates; the services take unit vectors; `HANDOFF.md` section 2.2 describes queries "at
    any `(x, z)`". Without a projection function in the service table each mod reimplements
    `cylindrical_to_dir`.
11. **What Minecraft does when generation fails explicitly** is not stated. A chunk generator
    cannot return an error per chunk. The plugin needs a defined behavior at world load.
12. **GPU ownership inside the Minecraft process.** If the `wgpu` path can run in Tier 3 it shares
    the device with the game's renderer. State whether it is Tier 1 and Tier 2 only, and put it
    behind a cargo feature so the plugin's natives do not link it.
13. **Units at boundaries.** Field names mix `_myr`, `_cm_yr`, `_m_yr`, `per_myr` and degrees
    with "strict SI". With units in the catalog, conversion happens once, at the edges.
14. **Reference data governance.** PB2002, NNR-MORVEL56, La2004 tables and an Earth relief grid
    are test inputs. Record source, license, checksum and size for each, and where they live.
15. **Three documents disagree.** `ARCHITECTURE.md` still states a 120 s target, `N = 24`
    dynamics, upwind advection and format version 2. `HANDOFF.md` lists unbuilt pieces as
    verified. `PLAN.md` is "Rev 2.1" with founder decisions made since. Name one normative
    document, mark the others historical or rewrite them, and keep the founder decisions in a
    dated log in the repository.

---

## 5. Missing Cross-Cutting Contracts Table

| Contract | State in Rev 2.1 | Evidence in the repository | Needed first by |
|---|---|---|---|
| Planet identity | absent; seed is the identity | every consumer re-simulates; no loader | P0-1, world saves |
| Read model and query pin | absent | `PlanetSynthesizer` borrows `PlanetWorld` | all five consumers |
| Field and column catalog | absent | hand-written layer lists in three places | carrier, formats, DAG, layers, ABI |
| RNG hierarchy | one line in spec 07 section 3.6 | one shared `Rng`, 31 draw sites | replay, bisection, twin tests |
| Stable record ids | "tracked persistent IDs" for boundaries only | `len + 1` in `format/lib.rs:88`, `170` | A/B diff, provenance, parallel stages |
| Determinism tiers | thread count only | platform `libm` on the synth path | P0-5 |
| World and engine compatibility | absent | `read_manifest` rejects other versions | first shipped world |
| Error taxonomy | Decision #4 names two failure classes | `expect`, `panic!`, `io::Result`, `-1`, `-2`, poisoned locks | scheduler, four front ends |
| Cancellation, yield, progress | absent | flag polled between steps; FFI blocks | background planets, Studio |
| Run driver and checkpoint | `.dtrun` listed in two tiers | `SimSession` not serializable | P1-4 |
| Run identity and provenance | git hash and spec | no parameter or catalog hash | every comparison |
| State-hash ledger | absent | none | regression triage |
| Conservation ledger | named per quantity | none as a kernel service | every stage |
| Failure bundle | absent | none | Decision #4 in practice |
| Metrics and scorecards | time and RSS ledger | twelve bands hard-coded in `session.rs` | calibration |
| Observer and logging sink | absent in Tier 1 | `eprintln!` in tools, `rt::info` in Tier 3 | all tiers |
| Thread ownership | `Executor` in `CLAUDE.md` | unused in core; silent fallback in Tier 3 | solvers, Studio |
| Memory budget ownership | "measured at M0" | plugin registers nothing with `mic-native` | Tier 3, historical queries |
| Disk budget and retention | absent | none | ensembles, sweeps |
| Schema evolution | version bump to v3 | four scattered version constants | formats, ABI |
| Catalog validation | absent | `index_of` returns 0 on a miss | every run |
| Parameter to stage binding | registry (Round 1) | none | fork from checkpoint |
| Level-of-detail contract | absent | five different `detail_scale_m` | Distant Horizons, vista, tiles |
| Base and overlay split | implied by Round 1, not in plan | live cover inside `ColumnSample` | caches, parity gate |
| Game time mapping | absent | `step_days` called ad hoc | live dynamics |
| Extension seam | M7 | `FantasyFieldSpec`, Europa by density override | `ColumnModel`, carrier layout |
| ABI stability policy | "keep v1 symbols" | no external callers exist | M0 redesign |
| CI and bench governance | M7 gate | stale V1 workflows | M0 entry |
| Skeleton cutover | absent | 14,883 lines, consumers bound to public fields | M0 |
| Studio network safety | run id check in spec 07 | CORS `*`, unauthenticated POST | disk store |
| Reference data governance | absent | no `data/` entries for fixtures | M1 and M3 gates |
| Document authority | absent | three documents disagree | everyone |

---

## 6. Recommended Pre-M0 Architectural Amendments (ordered)

Each item is a written contract or a small build. Together they are the content of M0a.

1. **Restore CI and declare the cutover.** Nix shell, pinned `mic-native`, the four checks, a
   worker lane for benches. State the strangler sequence and the deletion point for the old
   modules. (P0-6)
2. **Name the identities.** `PlanetSpec`, `RunConfig`, `Realization`; run identity hash; artifact
   content hash; the three determinism tiers; what a world save pins. (P0-5, P2 item 3)
3. **Write the field and column catalog** and the registered-column design for carriers and
   anchored tables, including the extension channels. (P0-3)
4. **Re-draw the crates** around `deeptime-model` at the bottom, the kernel and stage families
   above it, live dynamics on its own. Move domain types out of `deeptime-format` and I/O out of
   the simulator. (P1-2)
5. **Specify the kernel.** Stage trait with declared reads and writes, the clocks, the commit and
   abort protocol with its memory decision, the three regime handoffs, the yield token, keyed
   RNG, stable ids, typed errors, the observer sink. (P1-1, P0-4)
6. **Define the read model and the query pin**, the reference `MaterialEvaluator`, and the base
   and overlay split. (P0-1, P1-7)
7. **Define one container with three profiles**, self-describing, content-addressed, with
   embedded catalogs and a compatibility statement per surface. Make `.dtplanet` loadable. (P1-8)
8. **Design the observability spine** into the run store: state hashes, conservation ledger,
   metrics table, failure bundle, scorecards as data. (P0-4)
9. **Redesign the C ABI and the three service tables** while nothing depends on them: handles,
   size-prefixed structs, status and message, snapshots, jobs, catalog-id queries, realization
   argument, projection function. Bind Python to it for analysis. (P1-5)
10. **Build the walking skeleton** through all five consumers and check in the fixture planets.
    (P0-2)
11. **Write the level-of-detail contract** and a total `ScalePolicy` covering every geometric
    class. (P1-6)
12. **Re-cut the roadmap.** Split M0 into contracts and numerics; three lanes; every milestone
    through to blocks; the finisher clock in M2; the standing coupled run; the finisher in the
    cost model; correct the M0 gate list (seven listed, eight claimed, one dependent on M4 and
    M6). (P1-11)
13. **Design the experiment layer:** manifest, content-addressed runs, fork from checkpoint,
    remote execution, three regression levels. (P1-9)
14. **Replace the executor contract** with one built from the four parallel patterns, returning
    errors and carrying the yield token; add the two solver selection criteria. (P1-3)
15. **Decide Studio's shape:** store-mediated, simulation as a child process, layer kernels in
    Tier 1, job queue, generated API schema, network safety. (P1-10)
16. **Name the normative document** and move the founder decisions into a dated log. (P2 item 15)

Items 1 to 9 are prerequisites for writing M0 code that will not be rewritten. Items 10 to 16
can proceed alongside the numerics gates.

---

## 7. What Rev 2.1 Gets Right at This Level

So the list above is read in proportion:

- The four frame classes are the right top-level partition of state.
- The kinematic tectonics fixture is the right decoupling idea. Most of this review asks for it
  to be applied to every other interface.
- "Reference evaluator first" and the shared `MaterialEvaluator` with a parity gate are the
  right way to keep two voxel consumers honest.
- Budgeting state fields, parameters, cross-module reads and switches instead of lines is the
  right budget. It needs instruments (the catalog, the crate edges, the registry).
- Measured budgets from M0 instead of promised ones.
- `mic-native`'s snapshot rule is a sound concurrency model. The plan should adopt it for the
  C ABI and Studio as well as for Tier 3.

---

## 8. Questions for the Founder (recommended option first)

1. **Is a planet an artifact or a seed?**
   Recommended: a world save pins the planet artifact by content hash and never re-simulates it;
   the seed is only an input to generation. Alternative: seed plus build is the identity, which
   requires bit-identical simulation across platforms and versions.
   This also decides what the Decision #2 seed-selection wrapper hands over: an artifact to
   ship, or a seed that every server must reproduce exactly.

2. **How far must determinism reach?**
   Recommended: simulation reproducible for the same build and platform class at any thread
   count; chunk synthesis bit-exact across all platforms. Alternative: everything bit-exact
   everywhere, at a real cost in math-library and compiler constraints on the solvers.

3. **What happens to an existing world when the engine changes?**
   Recommended: the save pins a realization version as well as the artifact; a version change
   that alters blocks is a deliberate, named release, and the world keeps its old version until
   the owner opts in. Alternative: always latest, accepting seams between old and new chunks.
   The recommended option means older realization code stays loadable for some period; how long
   is yours to set.

4. **May the crates be re-drawn before M0?**
   Recommended: yes, as in P1-2: add `deeptime-model` beneath everything, separate kernel from
   stages, move live dynamics out, keep the three tiers. Alternative: keep eight crates and
   enforce the stage graph by review.

5. **May the C ABI and the three service tables be broken now?**
   Recommended: yes. Nothing outside this repository calls them. Declare both unstable until a
   milestone you name, then freeze. Alternative: keep the v1 shapes and add v2 beside them.

6. **Should the roadmap be re-ordered so every milestone reaches blocks?**
   Recommended: yes: a walking skeleton through all five consumers in M0, three parallel lanes,
   the optimizer still at M6. Same scope, different order. Alternative: keep M0 to M7 as
   written and accept that realization feedback arrives at M6.

7. **Should the extension seam and a non-Earth preset move forward?**
   Recommended: define carrier extension channels and the material-law table at M0, and put one
   fantasy channel and one non-silicate preset in the M0 and M2 fixture gates. Full exoplanet
   presets stay at M7. Alternative: leave all of it at M7.

8. **Can a player enter a planet before its generation completes, and what does the game do if
   generation fails?**
   Recommended: no entry before a completed artifact exists, because the finisher creates the
   youngest landforms last; on an explicit failure the dimension refuses to load and shows the
   failure bundle's location. Alternative: progressive entry, which needs a defined rule for
   terrain that changes after a player has seen it.

9. **What is the preemption quantum for background generation inside Minecraft?**
   Recommended: measure the longest epoch at M0; if it is seconds, add yield points at sub-step
   boundaries tied to `mic-native`'s governor rather than promise a millisecond budget.
   Alternative: accept the epoch as the quantum.

10. **Which behaviors at a resource limit do you want?**
    Three limits have no owner: plugin memory per planet inside the Minecraft process, Studio
    memory for pinned historical epochs, and disk for run stores. Recommended: each is an
    explicit configured budget; exceeding it is a reported error for pinned data and ordinary
    eviction for recomputable caches; run stores are deleted only by a command a person runs.
    These are standing behaviors, so they are yours to set.

11. **Studio's stack.**
    Recommended: keep the server dependency-light but run simulations as child processes over
    the run store, generate the API schema from Rust types, and give the front end a module
    structure and a build step before it grows past its present 3,500 lines. Alternative: stay
    with zero dependencies and no build step, and accept slower front-end growth.

12. **Where may the GPU path run?**
    Recommended: Tier 1 and Tier 2 only, at the solver boundary, behind a cargo feature that the
    plugin's natives do not enable. Alternative: also inside the Minecraft process, sharing the
    device with the renderer.

13. **Which document is normative?**
    Recommended: `PLAN.md`, with `ARCHITECTURE.md` rewritten from it after M0a and `HANDOFF.md`
    corrected where it lists unbuilt work as verified, and your decisions kept in a dated log in
    the repository.
