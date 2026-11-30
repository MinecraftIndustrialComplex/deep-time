# Deep Time V2 Master Architecture: Adversarial Review (Claude Fable 5.2)

Date: 2026-11-29 (PT). Reviewer: Claude Fable 5.2, review sub-agent.
Subject: `docs/PLAN.md` plus science specs `docs/science/01` to `07`, and the code contracts in
`crates/deeptime-core/src/mesh.rs`, `crates/deeptime-noddy/src/windowed.rs`,
`crates/deeptime-synth/src/lib.rs`.

Mandate: find architectural decisions that will kill the project while it tries to reach full scope.
Nothing here drops or shrinks a feature. Every fix keeps all Natural Wonders, full geology, climate
and mineral realism, tall chunks plus the C FFI, live dynamics, and the 58-layer Workbench with the
dual 3D slicer.

Independence: written without reading `docs/reviews/astra-xhigh-architecture-review.md`.

## 0. What was checked, and how far to trust it

- Read in full: `PLAN.md`; spec 01 sections 1 to 5; spec 02 sections 1 to 5 and appendix A; spec 03
  all sections except the reference list; spec 07 sections 0 to 5.2, 6 and 8 (the `wgpu` dispatch
  sections 5.3 to 5.6 were not read).
- Read in part: spec 04 (catalog, A.1, glaciers F.1 to F.5, reefs G.1 to G.3, couplings 2.8,
  registries 3, traps 5); spec 05 (1.3, 1.4, 2.0, 2.2 to 2.6, 2.8, coupling contract 3, traps 5,
  decisions 5b); spec 06 (1, 2.1, 2.4, 2.6, 2.7, 2.9, 2.10, data model 3). Not read line by line:
  spec 04 sections 2.2 to 2.5, spec 05 sections 2.1 and 2.7, spec 06 sections 2.2, 2.3, 2.5, 2.8,
  2.11, 2.12, and every reference list. A contradiction that lives only in those parts is not in
  this review.
- Code: `mesh.rs` operators and sampling (lines 284 to 383), `windowed.rs` lines 1 to 150,
  `synth/lib.rs` lines 213 to 312 and 444 to 573. No Rust was built or run.
- Numbers tagged **[checked]** were computed in a throwaway NumPy script during this review (not
  committed; the recipes are in appendix A). Numbers tagged **[derived]** are hand algebra shown in
  place. Everything else is reasoning from the documents and is a design claim until measured.
- Nothing in this review is a standing rule. Items that are the founders' to decide are listed in
  section 7.

## 1. Verdict

The science specs are individually strong. The plan that joins them is not yet an architecture: it
is seven designs written against seven different models of the same planet, plus a summary that
picks one sentence from each. Three things decide whether V2 ships or repeats V1:

1. **There is no frame-of-reference contract.** Continents cross the mesh at 0.6 to 2.6 cells per
   step, about 160 cells in a run, and most of the state that makes Natural Wonders (strata, canyon
   relief, cap fraction, exposure times, flexural offset, karst maturity) is specified on Eulerian
   cells with no advection scheme at all. Spec 03 does not contain the word "advect".
2. **The tectonic engine is still a research question with a hard gate in front of everything.**
   The plane-stress closure does not do what the plan says it does, slab pull needs a plate identity
   the continuum model does not have, and "boundaries are diagnostics only" is contradicted by six
   subsystems that consume boundaries as inputs.
3. **The numerical foundation is gated on the wrong tests.** M0 passes on smooth scalar harmonics,
   while the hard operators (the vector viscous operator, the plate-bending energy, the stiff
   thickness-velocity coupling) have no sound specified discretisation, and two of the three have
   demonstrable defects today.

All three are cheap to fix on paper before Milestone 0 and very expensive to fix after M2. The
fixes below remove state, remove parameters and remove code. None of them removes a feature.

Finding count: 5 at P0, 11 at P1, 20 at P2, 34 cross-spec contradictions.

---

## 2. P0: Will Kill Project

### P0-1. No frame contract: material state on an Eulerian mesh that the continents cross

**Evidence.**

- Plate travel per 2 Myr step: 100 km at 5 cm/yr and 200 km at 10 cm/yr. That is 0.64 and 1.28
  cells at `N=64`, 1.28 and 2.56 cells at `N=128`. Over 500 Myr at 5 cm/yr a continent travels
  25,000 km, about 160 cells at `N=64` **[checked]**.
- Spec 06 section 1.2 states `StrataColumn` is "Eulerian, one per cubed-sphere cell" with
  "conservative finite-volume advection". Spec 03 specifies `b`, `s`, `c`, `t_exp[u]`,
  `closed_fraction`, basin ids, `H_evap` and knickpoints on links, and never mentions plate motion.
  Spec 02 section 3.3 says the flexural offset `F` may be advected by "semi-Lagrangian remap or
  markers, either is fine". Spec 04 gives volcanoes a `plate_id` that the continuum model does not
  have. `PLAN.md` section 4 lists all of these as plain stage writes and asks the question itself
  in section 8 item 3.
- First-order remap of a field carried 25,000 km at CFL 0.64 smears it over roughly 1,200 km at
  `N=64` and 840 km at `N=128` **[checked]**. The physical signals are far smaller: escarpment
  retreat is 25 to 50 km in the whole run (spec 03 section 2.6), a canyon is 15 km wide.
- A stratigraphic column is a categorical stack. Finite-volume advection moves 64 percent of each
  column into its neighbour every step and has to merge two unlike stacks 250 times. The 32-unit
  cap then forces coalescing, which destroys exactly the thin hard-over-soft contrasts that drive
  cliff-and-bench walls (03 section 2.3), knickpoint nucleation (`R_min` about 5), fold detachment
  horizons (06 section 2.1), MVT hosts and petroleum seals.

**Why it kills.** Every remap needs its own scheme: scalars, VOF fractions, exposure-time arrays,
unit stacks, link-attached particles, registry points. That is V1's pattern of many state stores
with separate motion code, and each one diffuses or corrupts a different wonder. The damage is
silent: mass ledgers still close while canyons, caprock and strata dissolve. It also makes results
depend on `N` (twice the cells crossed at `N=128`).

**Fix (scope-preserving): one rule and two carriers.**

Add a sixth structural rule: **if a quantity must survive plate motion it lives on a Lagrangian
carrier; grids hold only geographic-frame fields and fields recomputed every step.** Make the
three kinds distinct types so a material-frame grid field cannot be declared:

| Kind | Frame | Examples | Motion code |
|---|---|---|---|
| `Carrier` markers | material | crust volumes and area, age, `L`, `K`, damage, `T_peak`, `F` and `ln Te`, the strata stack with per-unit `T_peak`, `P_peak`, `t_exp`, sub-grid relief descriptors, karst and glacial erosion integrals, evaporite units | the one marker advection kernel |
| `Anchored<T>` records | material | volcanoes, craters, plutons, structures, swarms, deposits, escarpment fronts, knickpoints, reef edifices, geothermal sites, wonders | the same kernel, applied to points |
| `GeoField` | mantle and geographic | `delta_T_m`, `h_dyn`, slab state, plumes, climate, ocean, sea level, live dynamics | none |
| `Derived` | rebuilt each step | `h_A`, `h_mean`, drainage graph, lakes, discharge, ice, boundary classes, feature buckets | none |

Consequences that simplify the design:

- **Strata ride on continental markers and are never averaged.** Continental markers are split
  (the stack is copied, volumes halve) but never merged; convergence simply raises marker density,
  which is what thickening is. Oceanic markers carry a one to three unit stack and are created and
  consumed. Grid stages deposit or erode through the P2G weights: deposition appends to the top
  unit (coalesced by facies and an age band), erosion moves a truncation pointer. At finalize the
  marker stacks are exported once as irregular column sites for `deeptime-synth`; at 4 markers per
  cell that is a finer stratigraphic sampling than the cells give.
- **Grid stages work on a view and write back increments** (FLIP style): `marker.x += interp(dX)`.
  Increments do not accumulate interpolation error, so no history field diffuses.
- **Escarpments are fronts, not a VOF field.** `PLAN.md` section 4 already lists
  `escarpment_fronts[]` next to `cap_frac c`. Keep the fronts as the truth (anchored polylines that
  retreat along their normal by `v_e dt`); `c` becomes a derived raster. One state instead of two.
- **Knickpoints are anchored points that re-home to the nearest river link each step.** A
  knickpoint with no link within tolerance becomes a dry fall, which is a real landform.
- **Orientation rides too.** Spec 06 section 1.4 already has the right rule (rotate azimuth by half
  the vertical vorticity). Apply it in the shared kernel to fold axes, fault strike, joint sets,
  dune and canyon headings alike.

**Test that proves it.** Rotate a 2,000 km continent rigidly through a cube corner for 250 steps
with all surface processes off: every strata stack, relief descriptor, front, knickpoint and `F`
value is bit-identical in the material frame, and `h_mean` changes by less than 1 m.

### P0-2. The "single derived elevation" equation is wrong for every load that has thickness

**Evidence.** Spec 02 section 2.3 writes the plate equation in elevation form, `(D_op + K) h = K h_A`
(E3) and `(D_op + K) dh = K dh_A` (E4), and states "the elevation is a low-pass filter of the Airy
elevation". `PLAN.md` section 5.2 adopts (E4) as the one law. The derivation sets `h = h_ref - w`
and `h_A = h_ref - w_A` and drops `h_ref` "because `D_op` annihilates constants". But the Airy
function (E6) includes the solid thickness `T_s`, so `h_ref` contains the load's own geometry and
is not a constant. The correct statement is `h = T_s - w` up to a constant, so

```
(D_op + K) dw = dq                     dq = load increment [Pa];  dw_A = dq / K
dF = dw_A - dw = (D_op + K)^-1 D_op dw_A              (held offset, positive at the load)
equivalently   (D_op + K) dh = K dh_A + D_op dT_s     (the missing term)
```

(E3) and the correct form agree only when `dT_s = 0`: thermal subsidence and water loading. They
disagree for crustal thickening, sedimentation, erosion, volcanic edifices and ice, which is every
load that matters for forelands, moats, orogens and canyons. Spec 02's own sign convention ("`F`
positive: plate holds the ground above Airy") is violated by (E5) for a rock load.

**Size of the error [checked]** (1-D periodic plate, air infill, 3 km of rock piled on top, Airy
peak 455 m in all cases):

| Te | load width (FWHM) | correct peak / moat | (E3) peak / deepest point |
|---|---|---|---|
| 10 km | 50 km | 1,263 m / -379 m | 310 m / -11 m |
| 30 km | 150 km | 992 m / -243 m | 359 m / -10 m |
| 90 km | 150 km | 1,825 m / -531 m | 210 m / -9 m |
| 90 km | 400 km | 856 m / -164 m | 383 m / -8 m |

(E3) flattens supported topography by 2 to 10 times and can never make a foredeep or a moat deeper
than about 10 m. It also cancels erosion: carving 1 km from a cell on a stiff plate lowers `h_A` by
about 150 m, and the filter then removes most of that, so the surface barely moves while the
ledger has lost a kilometre of rock.

**Why it kills.** This is the one equation every module trusts. The error is invisible at `N=64`,
where most plates are Airy-dominated, and appears at `N=128` and on cratons, so it would surface as
"results change with resolution" and be patched downstream. Foreland basins feed MVT and petroleum
(02 section 1.2); moats feed atolls; supported orogens feed hypsometry gate M4.

**Fix.** Keep `h = h_A + F` and the single-owner rule, but make the ledger hand flexure two
derived quantities per column, the load `q` and the solid thickness `T_s`, and solve for the
deflection increment. Compute the increments in the material frame (per marker, then P2G) so plate
motion produces no load. Add tests that (E3) fails: a rock disk on a stiff plate must stand above
Airy with a moat within 15 percent of the Kelvin solution; eroding one cell on a 90 km plate must
lower that cell by at least 90 percent of the eroded thickness; thermal subsidence alone must still
reproduce the age-depth curve (the case where both forms agree).

### P0-3. Subduction inside the sheet is not specified, and the piece that is specified is nearly inert

**Evidence.**

- **`lambda_r` does almost nothing [derived].** With `sigma = 2 eta_bar (eps + lambda_r (div v) P)`,
  uniaxial convergence gives `sigma_xx = 2 eta_bar (1 + lambda_r) e`. Taking `lambda_r` from 1 to 0
  halves the resistance and no more; shear is untouched. `PLAN.md` section 5.1 says this "resolves
  the fundamental plane-stress plane-area conservation trap". It does not. Area conservation is
  solved by bookkeeping (oceanic columns do not thicken, markers are consumed). The mechanical
  question, what resists convergence at a trench, is set by `eta_bar` in the trench cell, and spec
  01 computes that from the in-plane sheet strength integral. That is the wrong quantity. Old
  oceanic lithosphere is the strongest sheet on the planet (spec 01 quotes 1e12 to 1e13 N/m for
  continents; cold thick ocean is at or above the top of that). A trench then opens only if the
  calibrated pull `eff * F_sp` exceeds it, in which case the pull also exceeds the strength of
  everything weaker in the same plate, and `eff` ends up calibrated against an artefact. Real
  trenches are weak because the plate leaves the sheet along a megathrust, a resistance of order
  1e12 N/m that the sheet integral does not contain.
- **Slab pull needs a plate identity.** Spec 01 section 2.7 points the force along
  `-grad(psi)`, "the smoothed subducting-plate indicator". The continuum model has no plates and no
  such indicator is defined anywhere. Polarity is a per-step rule ("the denser column subducts,
  ties to the older"), so it can flip between steps, and slab length is a constant 660 km.
- **Initiation is circular.** Initiation is "emergent when `F_sp` exceeds the local strength", but
  `F_sp` exists only once a slab exists. With no nucleation law, the starting trenches consume
  their oceans, continents collide, and nothing starts new subduction. The second half of the run
  drifts toward one stagnant supercontinent, failing M7 and the boundary mix, and the cheapest
  repair is a hazard rule, which spec 01 forbids.
- **"Boundaries are diagnostics, not inputs" is contradicted six times.** Slab pull (trench and
  polarity), the trench ledger (segment length, convergence rate, trench sediment), arc volcano
  placement (04 A.1: the volcanic front), back-arc heating (01 section 2.4), degassing (05 section
  2.6.4: ridge length times rate) and the causal EventLog (06 section 3.2: `orogeny#37` with a start
  and end) all consume boundary objects. A per-step threshold on a noisy strain-rate field
  (`eps_II > 3 median`) flickers, and six consumers will each debounce it differently.
- **The gate cannot be met as written at this resolution.** Spec 01 section 2.9 admits the median
  ridge segment (75 km) and transform (36 km) are below both cell sizes. A 144 km mesh cannot tell a
  ridge-transform staircase from an oblique ridge, yet M1 gates on Bird's class fractions measured
  at full resolution. Localisation of strike-slip motion in a pseudo-plastic sheet is itself an
  open problem that spec 01 cites (Foley and Driscoll 2016).

**Why it kills.** M1 is a hard gate and every later milestone stands behind it. V1 spent 860 ledger
rules on exactly this layer. A formulation with an inert control, an undefined input and a missing
nucleation law will be tuned by adding geometry rules, which is the failure the plan exists to
avoid.

**Fix: one physical state field instead of flags, and three de-risking moves.**

1. **Slab state field `S(x)`** in the mantle frame, kg per m^2 of negatively buoyant slab in the
   upper mantle: `dS/dt = (thermal mass deficit of the oceanic lithosphere entering) - S / tau_sink
   + nucleation`. It is physical memory, not a rule. It supplies, from one equation: slab pull
   magnitude (from mass actually subducted, replacing the constant 660 km and most of `eff`),
   polarity and one-sidedness (the slab lies under the overriding plate), trench persistence,
   break-off after collision (the feed stops and `S` decays), the arc line (where `S` passes arc
   depth), the back-arc heating trigger, and the cold source that spec 01 section 2.12 already
   needs for `delta_T_m` and dynamic subsidence.
2. **Interface strength in trench cells.** Where `S` is being fed, the convergence-normal strength
   is the megathrust and bending resistance as a line force (order 1e12 N/m), not the sheet
   integral. Then delete `lambda_r` and `r_ocean`: one operator, `lambda_r = 1` everywhere, one
   fewer calibrated parameter, and the continent-only benchmarks stay exact.
3. **Nucleation as a continuous criterion** on the same field: seed `S` where the negative buoyancy
   of old lithosphere plus the solved compressive stress exceeds the damaged strength. Induced
   initiation after a collision then follows from the stress field, with no hazard draw.
4. **Mesh-independent weakening.** Damage defined as accumulated plastic strain grows twice as fast
   at `N=128` because the band is one cell wide. Define damage by accumulated slip,
   `integral(eps_II * dx) dt / D_c`, so the energy dissipated per metre of boundary does not depend
   on `N` (the crack-band regularisation).
5. **One `BoundaryState` contract.** Produced once per solve by one classifier in `tectonics/`:
   per-cell class, normal, rate, polarity from `S`, and persistent ids tracked in space and time for
   the EventLog. All six consumers read it. Nothing else classifies boundaries.

De-risking, to do before M1 work starts:

- **Earth-now instantaneous test.** Load present-day age grid, crustal thickness, boundary map and
  slab geometry onto the mesh and require the sheet to predict plate velocities close to a
  no-net-rotation plate model. This tests the force balance (ridge push inside `grad Gamma`, slab
  pull, drag) in one solve, without needing 500 Myr of emergent behaviour.
- **Resolution-matched Earth targets.** Coarsen PB2002 onto the run's own mesh and classify it with
  the run's own classifier. Compare like with like; report the full-resolution Bird table beside it.
- **A kinematic fixture driver.** A test fixture (not a second production formulation) that feeds
  prescribed velocities and sources through the same `TectonicState` interface, so M2 to M6 can be
  built and tested while M1 is being won. Without it the roadmap is serial behind an open research
  problem.

### P0-4. The hard operators have no sound discretisation, and M0 gates on the easy one

**Evidence.**

- **Three discretisations of the sheet.** Spec 01 section 2.13: nodal Q1 finite elements, `6N^2+2`
  nodes. Spec 07 section 2.3: cell-centred, strain from the least-squares gradient of each
  Cartesian component, stress divergence by face flux. `PLAN.md` section 3.1: cell-centred storage
  and a list of four scalar operators with no vector viscous operator at all.
- **Spec 07's construction is unsound as written [derived].** The least-squares gradient over a
  symmetric 3 by 3 stencil is exactly zero for every grid-scale mode (`(-1)^i`, `(-1)^j`,
  `(-1)^(i+j)`). Strain, stress and force are therefore zero for checkerboard velocities: a
  family of spurious near-zero-energy modes (three patterns per velocity component) besides the
  three rigid rotations, which no smoother or coarse grid can remove. And a least-squares gradient composed with a face-flux divergence is not self-adjoint,
  so the operator is not symmetric and CG is not valid. Spec 07 demands symmetry tests only for the
  scalar Laplacian.
- **The solve budget rests on an untested assumption.** Spec 07 section 5.2 assumes 8 PCG iterations
  per Picard step with a rediscretised geometric V-cycle and a Chebyshev smoother, at viscosity
  contrasts of 1e4 to 1e6. A plate-like field is the worst case for that method: rigid blocks
  separated by one-cell weak zones that vanish on every coarser level, with three near-zero-energy
  modes per plate.
- **The thickness-velocity coupling is stiff [derived, checked].** A thin viscous sheet relaxes a
  thickness perturbation at rate `r = rho_c g (1 - rho_c/rho_m) H^2 / (4 eta_bar)`, independent of
  wavelength. For `H = 50 km`: 12 Myr at `eta_bar = 1e27 Pa s m`, 1.2 Myr at 1e26. For `H = 60 km`:
  0.085 Myr at 1e25, 0.0085 Myr at 1e24. Explicit coupling is stable only for `dt < 2/r`. Spec 01's
  own boundary-zone numbers (strength 1e12 N/m at strain rate 1e-14 per second, so `eta_bar` 5e25)
  with 60 km crust give a limit of about 0.9 Myr: inside the 2 Myr macro step, and inside the 0.16
  to 0.33 Myr CFL step once damage weakens the zone by a further factor of 3 to 5. At the clamp
  floor (1e24) the limit is 0.017 Myr, 10 to 120 times below any step in the plan. Hot thick
  orogens are exactly where gravitational collapse (V1 gap G1) has to work. Neither spec mentions
  it; `PLAN.md` allows sub-stepping "only for numerical CFL".
- **No-net-rotation and basal drag are both specified.** With `c_b > 0` the operator is not singular
  and drag fixes the frame physically; projecting net rotation out then changes the momentum
  balance.
- **The M0 gate** is second-order convergence of scalar spherical harmonics. It exercises none of
  the above.

**Fix.**

1. **One operator factory.** Build every elliptic operator as an assembled symmetric energy form on
   the dual mesh (linear elements on the quads of cell centres, a triangle at each cube corner),
   which is what spec 07 already recommends for the scalar Laplacian and what V1 ran in production.
   The scalar Laplacian, the vector viscous operator (Cartesian components, tangent projection) and
   the bending energy all come from one assembly routine into fixed-width stencil tables. Symmetry,
   conservation and corner handling are properties of the construction, not of per-operator care.
   All unknowns stay cell-centred, so one multigrid hierarchy with Galerkin coarse operators serves
   everything, which is the only reading of "one shared multigrid" that survives.
2. **Semi-implicit thickness coupling.** Add the linearised change of `Gamma` over the step to the
   operator: an extra isotropic term `dt * rho_c g (1 - rho_c/rho_m) H^2` on `div v` (5e25 to
   9e26 Pa s m for `dt` 0.33 to 2 Myr **[checked]**). It is positive, keeps the operator SPD, and is
   the standard free-surface stabilisation of geodynamic codes. It is a numerical bound, not a
   behavioural rule.
3. **Keep drag as the frame; use the three rotations as a coarse space**, not as a gauge.
4. **A `LinearSolver` trait with two implementations chosen by measurement**: MG-PCG, and a sparse
   Cholesky factor reused as a preconditioner across Picard iterations and sub-steps (a pure-Rust
   sparse Cholesky such as the one in `faer` should be checked for capability and licence before it
   is relied on). At 50k to 200k unknowns in 2-D the direct route is feasible and insensitive to
   contrast.
5. **Replace the M0 gate set** (section 6.2 below).

### P0-5. Three incompatible marker designs, and the chosen one turns elevation into noise

**Evidence.**

| | Spec 01 | Spec 07 | `PLAN.md` |
|---|---|---|---|
| Carries | volume per material | area plus thickness | "exact volume (not area)" |
| Count | 16 per cell target, 6 to 40 | 4 per cell | 4 per cell |
| Motion | RK2 in a continuum velocity field | rigid Rodrigues rotation per `plate` id | continuum |
| Merge rule | closest pair | only if `plate` and class match | "label-preserving" |
| Memory at `N=128` | about 100 MB | 23 MB | 26 MB |

Spec 07 section 8 item 4 leaves "rigid plates or continuum" open as a founder decision; the plan
silently chose continuum but kept spec 07's budget, layout and plate-keyed rules.

A volume-only deposit has no area to divide by, so thickness is `sum(w V) / A_cell` and inherits
sampling noise. For a uniform 35 km crust **[checked]**:

| Markers per cell | Distribution | Thickness noise (std) | Airy elevation noise |
|---|---|---|---|
| 4 | stratified jitter | 3.9 km | about 580 m |
| 4 | random (after deformation, split and merge) | 11.5 km | about 1,700 m |
| 16 | stratified jitter | 1.0 km | about 150 m |
| 16 | random | 5.9 km | about 890 m |
| any | ratio estimator `sum(w V) / sum(w a)` | 1e-11 m | 0 |

Continental interiors slope at about 1e-4, 15 m across a cell. Noise of 150 to 600 m that changes
every step, fed straight into the "single derived elevation", means drainage that reroutes every
step, lakes that flicker, spurious `grad Gamma` forces and spurious flexural increments. The
exotic-river and antecedence physics that the Grand Canyon needs cannot hold a course through it.

**Fix.** Markers carry area and volumes; area evolves with `div v` and is re-estimated at keyframes
with the Voronoi diagnostic spec 07 already describes. The grid view is the ratio estimator, which
is exact for uniform columns whatever the marker pattern. Conservation is asserted on the markers,
where it is exact; the grid is a view with bounded, non-accumulating error. Grid-to-marker writes
close their residual so the sediment budget stays exact (spec 07 section 3.4 has the method). All
column physics (isostasy, thermal state, strength, `Gamma`, load increments) is evaluated per
marker and then deposited. Decide the count by a measured noise test, not by memory budget.

---

## 3. P1: Major Architectural Risk

### P1-1. The run-time budget is internally inconsistent by a factor of 5 to 20

| Source | Claim |
|---|---|
| `PLAN.md` section 6 | 15 to 40 s at `N=64`, 1.5 to 4 min at `N=128`, for everything |
| Spec 07 section 5.2 | tectonics alone: 25 s (8 cores) at `N=64`, assuming 250 velocity solves, 5 Picard, 8 PCG |
| Spec 01 section 2.13 | CFL needs about 1,500 steps at `N=64` and 3,000 at `N=128` |
| Spec 05 section 2.6.3 | one climate epoch 1.5 to 6 s on one core at `N=64`; "3 to 10 minutes" per 100 epochs, "within the 15-minute V2 target" |
| Spec 06 section 3.5 | sized for `N=48`, 500 steps of 1 Myr |
| Spec 04 section 3 | sized for `N=48` and 512 by 512 synth patches |

Fifty climate epochs alone are 75 to 300 s on one core. Surface, landforms, structure and minerals
are not in any estimate. A realistic first number is minutes at `N=64` and tens of minutes at
`N=128`.

This matters beyond comfort. The specs carry about 165 calibration tags, 56 design choices and 17
game choices, and the gates are ensembles (6 seeds, V1's 24, convergence at four resolutions). Loop
time decides whether calibration is physics or folklore.

**Fix.** (a) Separate the three clocks that the plan conflates: velocity solves (as many as
boundary migration needs, with viscosity lagged one Picard per solve), marker advection sub-steps
(CFL, frozen velocity, cheap), and macro stages. The semi-implicit term in P0-4 is what makes this
split stable. (b) Split climate as in P1-2. (c) Put a per-stage time ledger into `bench` at M0 and
track it as an artifact, starting from honest numbers. (d) Restate the budget table from
measurements, per stage, and stop quoting 15 to 40 s until it is measured.

### P1-2. Climate every 10 Myr is stale against continents that move 3 to 7 cells in that time

Full climate runs every 5 steps (`PLAN.md` section 4); spec 05 section 3.1 delivers feedback "one
epoch late by design". In 10 Myr a plate at 5 cm/yr moves 500 km: 3.2 cells at `N=64`, 6.4 at
`N=128`. For four steps out of five, orographic rain falls where the range used to be, the lee
desert is on the wrong side, new land has ocean runoff, and the ice load (held for the epoch) sits
on open sea while the continent that carried it has left. Erosion, weathering supply, glaciation
and flexure all read these fields. The error doubles in cells at `N=128`.

**Fix.** Two tiers by what moves. The geographic backbone (EBM, wind belts, gyres, overturning,
carbon) stays on the epoch cadence, warm-started. The topography-bound diagnostics (lapse to
surface temperature, orographic moisture sweep, runoff, snowline, ELA, ice extent and load) run
every step on current topography with the backbone's winds and sea-surface temperature. The
moisture solve is an ordered sweep over 25k to 98k cells and costs milliseconds.

### P1-3. Flexure has three operators in three documents, and the adopted one is soft where the signal lives

- Spec 02: tensor energy form, least-squares Hessian, Galerkin coarse operators, cubic
  prolongation; proves the scalar form is wrong by 2.1 times at a 9:1 Te step.
- Spec 07 section 2.4: the scalar product `L (D L w)`, rediscretised, Chebyshev CG, "acceptable".
- `PLAN.md`: spec 02's operator on spec 07's multigrid (bilinear prolongation), quoting spec 02's
  "3 to 21 iterations" as fact. That count was measured on a flat periodic proxy with 3-point
  second differences, Galerkin operators and cubic transfer. None of the three matches the plan.

"Provably SPD" (plan section 8 item 2) is the wrong question: a Gram matrix plus a positive
diagonal is SPD on any mesh. The real defect is the symbol **[checked]**. The quadratic
least-squares fit on a 3 by 3 stencil gives `f_xx` as the average of the three row second
differences, a factor `(1 + 2 cos k_y) / 3` that vanishes at a wavelength of three cells:

| Mode `(k_x h, k_y h)` | LSQ 9-point energy | 3-point proxy (spec 02) | exact `|k|^4` |
|---|---|---|---|
| `(pi, pi)` | 4.4 | 40 | 390 |
| `(2pi/3, 2pi/3)` | 0.84 | 23 | 77 |
| `(pi, 2pi/3)` | 1.0 | 31 | 203 |
| `(pi/2, pi/2)` | 2.6 | 11.5 | 24 |

The least-squares plate is 4 to 30 times softer than the operator spec 02 measured, at exactly the
2 to 4 cell wavelengths that hold all flexural signal on this mesh (spec 07: a 25 km plate is 2.6
cells per wavelength at `N=64`). It will make forelands and moats too narrow and too deep. Its
symbol is also non-monotone: the softest modes that a coarse grid cannot represent sit at 4.6
percent of the largest eigenvalue, far below a Chebyshev window of `[lambda_max / 4, 1.1 lambda_max]`,
so they are neither smoothed nor corrected. Distance weighting moves the weak spot (the
checkerboard falls to 0.8) and does not remove it. At the 8-point cube corners the fit is only
first-order consistent. None of this has been measured on the sphere, as spec 02 section 5.4 says.

**Fix.** Pick one operator before M0 and prove it by its symbol. The cheapest that keeps the single
corner-proof code path: keep the least-squares Hessian and add a consistent stabilisation,
`c_s * D * |r|^2 / h^4`, where `r` is the residual of the same quadratic fit. It is zero for
quadratics (consistency intact), a Gram term (SPD intact), and it restores stiffness at grid
scale. Gate on: the discrete symbol within a stated factor of `|k|^4` up to the grid limit, line
and point loads across a seam and a corner within 3 percent, iteration counts on the real stencil.

Resolution honesty also needs a contract, not a note: at `N=64` forelands are one to two cells
wide. See P1-10 for the twin-test rule that keeps `N=64` and `N=128` from diverging.

### P1-4. The two-state fluvial column re-introduces independent elevations

- **Elevation is derived, except here.** Spec 03 evolves `b` and `s` as elevations with an uplift
  rate `U`. V2 has no `U` field: uplift is what the ledger and flexure produce next step. Three
  elevation states (`h_mean` derived, `b` and `s` prognostic) then share one constraint, with no
  statement of which yields. After P0-2 is fixed, erosion lowers `h_mean` locally and rebound
  raises it regionally, and `b`, `s` must follow both.
- **Two closures.** `PLAN.md` section 5.3 uses a two-level step,
  `f (h_mean - b) = (1 - f)(s - h_mean)`. Spec 03 section 2.2 uses a V shape,
  `<h> = s - D phi_c / 2`. They differ by a factor of two in canyon volume.
- **Knickpoint height has two owners.** The nodal slope `(b_i - b_r) / L` includes the waterfall
  drop that the particle also carries, so stream power erodes the step while the particle moves
  it. Nothing says what happens to the held height when a capture deletes the link.
- **Antecedence is a routing override** (`Psi >= 1` exempts cells from Priority-Flood), which
  needs the previous course as hidden state.
- **Calibration is tied to the step.** Spec 03 lesson 3: the implicit scheme erodes -15.1 versus
  -8.0 blocks for four short steps versus one long one, "do not change the step without re-fitting".
  That is one `K_f` per `dt` and per `N`.
- **An arithmetic slip hides a design gap.** Spec 03 section 2.5 says a 1 m/yr knickpoint moves
  "2 km per 2 Myr step". It moves 2,000 km **[checked]**. Niagara-class knickpoints cross a whole
  river inside one macro step.

**Fix.**

1. Store **relief descriptors relative to `h_mean`** on the carrier: `D`, `phi_c`, wall profile
   inputs. Reconstruct `s` and `b` each step from `h_mean` and one closure, defined in one function
   that `deeptime-synth` also calls. Elevation stays derived.
2. **Ownership contract for knickpoints.** A particle holds a pending lowering. The upstream node's
   effective base level is `b_r + sum(H on the link)`. When the particle passes a node, that node
   drops by `H` and the excavated volume enters `Q_s`. If the link disappears, the held `H` is
   released to the nodal solver. Mass lives in nodes only.
3. **Route on the thalweg with last step's graph first**, then re-route only where `b` has a true
   pit. A river that keeps incising keeps its course, a river that cannot ponds: antecedence
   emerges and the `Psi` override is deleted.
4. **Sub-step the fluvial solve to a convergence tolerance** (a `dt`-halving test in CI), so `K_f`
   is a physical constant.
5. Treat fast knickpoints as what they are at this step length (P1-5).

### P1-5. Most Natural Wonders are young transients, and the plan has no clock for them

Niagara is 12 kyr old. The Scablands are 15 kyr. Fjords are the last few glacial cycles. Atolls
need 100 kyr sea-level oscillations (spec 04 G.3, citing Toomey et al. 2013: the Darwin sequence
appears only with glacial cycles). Cenote levels follow lowstands, and lagoon dissolution needs
the lowstand climate (04 trap T21). A reef accretes at up to 8,000 m/Myr against 25 m/Myr of
subsidence, so at 2 Myr steps its state machine never leaves keep-up. Travertine terraces are
kyr features.

`PLAN.md` contradicts itself on the only provision: section 4 turns Milankovitch on for "the final
5 Myr", section 5.4 for "the final 50 Myr", and neither says how a 23 to 100 kyr cycle acts inside
a 2 Myr step. Spec 05 section 2.6.7 offers an anomaly emulator and envelopes; specs 03 and 04 ask
for time series.

**Fix.** Make it explicit architecture: a **deep-time clock** (2 Myr) and a **recent-epoch
finisher** that runs the last few Myr at kyr resolution with tectonics reduced to kinematic drift.
Same operators, same state, different step; no new physics and no flag. It owns: ice-sheet and
sea-level cycles, megaflood events, fjord drowning, reef state machines, cave levels, fast
knickpoints (created by deglaciation and base-level pulses and caught mid-run), travertine. Deep
time needs only slow knickpoints and escarpments, plus a `GlacialEnvelope` product (lowstand and
highstand sea level, ice maximum, glacial climate) for the consumers that integrate over cycles.

### P1-6. The unified event list is not O(1) or seam-free as specified

- **Candidate blow-up.** Spec 06 files a record in every cell that its reach cap touches, and
  allows caps to 0.15 rad (950 km). A 900 km by 20 km thrust segment has a cap about 35 times its
  footprint and lands in about 120 cells at `N=128` **[derived]**. In an old orogen every chunk
  sees tens to hundreds of candidates of which a few apply.
- **The unconformity test is evaluated at the wrong point.** Section 1.3 tests
  `age_of_rock(column, q')` after undoing the event. A cover point just above the unconformity,
  shifted by a fold undo, lands in basement and is treated as folded. The test belongs before the
  undo, in the frame where the unconformity is flat.
- **Erosion cannot pop units.** A syncline looks upward into strata that erosion removed from the
  cell-mean stack. If eroded units are deleted, synclines extrapolate the top unit. The stack needs
  a truncation pointer with the removed section retained.
- **The detachment cut is discontinuous.** "Full displacement above the horizon, zero below"
  leaves a gap under anticlines and an overlap under synclines, needs a fill rule, and breaks the
  `Step::Moved` point-map contract in `windowed.rs` (whose weight is height-independent by design,
  lines 24 to 27).
- **No vertical datum.** Spec 06 uses radial `z` for geometry and "depth below the local surface"
  for the ledger. The current code looks strata up by depth below the synthesised surface, noise
  included (`synth/lib.rs:514` to `521`), so layers drape parallel to every bump and a canyon can
  never expose them. It also uses a per-cell structure in a per-cell tangent frame
  (`structure.cells[cell]`, `mesh.east[cell]`), a hard seam at every cell edge.
- **Two integrators for depth.** The burial ledger integrates cell-mean erosion and burial; the
  strata stack integrates the same thing. Cell-mean erosion is also wrong for a body under a canyon
  versus under the rim, so the ledger and the synthesised geometry can disagree about exposure.
- **A per-voxel API.** `voxel_material(col, x, y, z, view)` is 327,680 calls for a tall chunk; at
  5 ns each that is the whole 1.5 ms budget.

**Fix.**

1. **Compile once per chunk.** A `ChunkGeologyProgram`: candidates culled by their oriented
   footprint against the chunk, sorted by age, with the strata columns prolonged to a small corner
   lattice (with a margin for fault heave). Per column the program yields an interval list; fill is
   by interval and by section. Per-voxel evaluation happens only in mixed sections inside feature
   boxes.
2. **Index by oriented footprint**, and split long segments so no record is filed far outside its
   footprint.
3. **A continuous envelope for detachment folds.** Ramp the displacement linearly across the weak
   unit: `dz(z) = dz_0 * ramp((z - z_d) / T_w)`. It is continuous and invertible in closed form
   whenever `|dz_0| < T_w`, which is the constraint spec 06 already imposes. No gap, no overlap, no
   fill rule; the column rule gains one affine interval.
4. **One datum.** The stack top is the rim surface `s` of the two-state column in absolute radial
   coordinates. Canyon walls then expose units by construction.
5. **Single derived depth.** Anchor every body in stratigraphic coordinates of its host column
   (unit and offset). Depth is derived from the stack, the way elevation is derived from the
   ledger. The separate ledger integrator and its drift disappear; survival statistics use the same
   geometry the game shows.

### P1-7. The scale bridge has three frames, and Tier 1 data is written in block units

| Source | Feature frame |
|---|---|
| Spec 03 section 3.3 | physical metres, with cross-channel inflation `f_x` and `w_min` |
| Spec 06 rule S3 | physical metres in an azimuthal-equidistant chart about the record |
| Spec 07 section 4.2 | `aabb: [i32; 6]` in block space, anchor in latitude and longitude |
| `PLAN.md` section 5.6 | "local tangent isotropic chart (zero polar stretching)" |

The game world itself is cylindrical (`cylindrical_to_dir`, `synth/lib.rs:218`), with the stretch
and pole singularity that rule 1 says V2 does not have. In the current code latitude spans `w`
blocks for 180 degrees while longitude spans `w` blocks for 360 degrees
(`synth/lib.rs:220` to `221`), so north-south metres per block are half the east-west value at the
equator and the map is isotropic only at 60 degrees. A feature drawn isotropic in blocks therefore
sits on macro terrain that is stretched 2:1 under it, and by `1/cos(lat)` more toward the poles: a
gorge that does not fit its river.

Block-space boxes inside `features.dtf` also tie a Tier 1 artifact to one circumference and one
height mapping, so each game scale and each Studio vista scale needs its own bake. Rule 5 says no
upfront bakes. And spec 03 makes river centrelines a stateless hash spline while spec 07 stores
them as baked per-cell polylines.

Related: `PLAN.md` puts 10 to 15 percent of chunks inside feature boxes; spec 07 section 4.3 says
"well under 0.1 percent". The mean-throughput claim depends on which is true.

**Fix.** One `WorldProjection` object owns block to direction and the local 2 by 2 Jacobian. One
`ScalePolicy` owns the game widening choices. Records are SI on the sphere, always. Boxes and
buckets are derived at load for a given projection and policy. Every recipe is written once in
metres and evaluated through the Jacobian. A cube-face world later is a second projection, not a
rewrite. Whether wonders are isotropic in blocks or true on the sphere is the founders' call
(spec 07 section 8 item 1); the architecture should make it one switch in `ScalePolicy`, decided
once.

### P1-8. Registry sprawl: twenty record types, four position encodings, three ways to ride

Records across the specs: `Volcano`, `FlowProvince`, `Crater`, `ReefEdifice`, `FjordReach`,
`Cenote`, `TowerKarstSite`, `Structure`, `Pluton`, `Swarm`, `Deposit`, `Tombstone`, `EventLog`,
knickpoints, escarpment fronts, delta and fan records, megaflood events, lakes, geothermal sites,
`Wonder`, `Site`, and the synth `Feature`. Positions are `f32` unit vectors (06), `f64` unit
vectors (01, 07), latitude and longitude (07), link plus distance (03), cell ids (04 fields).
Riding is by `plate_id` (04), by flow with a probability of death (06), or unspecified (03).
Indexes are reach caps in 3-D (06) and block boxes through the cylindrical map (07). Deaths are
"250 Myr", "worn below 0.1", "carried into a trench", a probability draw.

Spec 06's tombstone draw is also wrong for the place it matters: a trench cell at 144 km holds both
the subducting floor and the overriding forearc, and a death probability equal to the crust mass
fraction leaving the cell kills arc and forearc bodies at the oceanic consumption rate. Porphyry
survival, which spec 06 wants as an independent validation against Kesler and Wilkinson, would be
set by that artefact.

**Fix.** One generic `Anchored<T>` store: a common header (id, kind, `f64` position, azimuth, birth
and death time, reach, host anchor, cause) and a typed payload. One advection call, one spatial
index, one serialiser, one consumption rule: a body is consumed when its host material is, tracked
as a survival fraction against a fixed per-record threshold drawn from a hash, which is
deterministic and independent of step length. The synth `Feature` and the `WonderRegistry` are
views built at load, not stores.

### P1-9. Three isostasy functions, three geotherms, two strength models

- **Isostasy:** spec 01 section 2.4 (the whole-column buoyancy law, "reuse verbatim") and the
  prescribed GDH1 depth; spec 02 (E6) with a fitted `M_th(age)`. `PLAN.md` promises "one function".
  Spec 01 notes GDH1's 95 km plate against a 125 km thermal thickness and leaves it open.
- **Geotherm:** spec 01 (conductive with 1350 C at `L`), spec 06 section 2.4 (Chapman with
  radiogenic decay, plus a transient 64-node solver), and `synth/lib.rs:535` (25 K/km).
- **Strength:** spec 01 integrates a yield envelope for `eta_bar`; spec 02 takes Te from an age law
  and a composite rule. A column can be weak for the sheet and stiff for the plate.
- **`Gamma` needs the same density profile as elevation.** If ridge depth comes from one model and
  ridge push from another, continents sit under a spurious net tension or compression that feeds
  straight into land area (M1) and high ground (M4).
- **Dynamic topography:** inside the ledger and filtered by flexure (`PLAN.md` sections 4 and 5.2)
  or "added once, outside Airy and outside flexure" (01 trap T15).

**Fix.** One pure `ColumnModel`: marker state in; density and temperature profiles, load, solid
thickness, Airy height, `Gamma`, strength, Te and heat flow out. Tectonics, flexure, mantle heat
loss, metamorphism, minerals and synth all call it. Spec 01 section 2.10 states the principle
("the single source of heat flow, Airy height and rheology"); the plan has to enforce it across
specs 02 and 06.

### P1-10. Calibration and gates: a couple of hundred free constants behind coupled, serial, per-seed gates

Tag counts in the specs (mentions, not distinct parameters): 165 `calib`, 56 design choices, 17
`game-choice`, and 211 `needs-doi-check`. The hypsometry gates depend on tectonics, flexure, erosion, sea level and ice at
once; spec 01 trap T13 records that in V1 "the three must land together". The milestones are
serial. Several gates are existence tests per world ("emergent Grand Canyon, Niagara-class
waterfalls, Tepuis, atolls ... verified"), which are stochastic per seed and invite quiet tuning
until each seed complies. That is steering by another name, and it collides with rule 4.

**Fix.**

1. **A parameter registry in data**, one entry per constant: value, range, provenance tag, owning
   module, the benchmark that constrains it. Report a one-at-a-time sensitivity table against every
   gate from `bench`, so unidentifiable and cross-coupled parameters are visible.
2. **A stage replay harness.** Stage inputs and outputs are serialisable from a `.dtrun`
   checkpoint, so any stage re-runs alone from recorded inputs. Each module is calibrated against
   fixtures first: analytic loads for flexure, present-day Earth relief for climate (spec 05
   section 4.2 already assumes it), the Earth-now solve for tectonics, the eight scenario tests of
   spec 03 section 4.4 for the wonders.
3. **Twin tests for every sub-grid closure.** The closure at `N=64` must match the resolved physics
   at `N=256` on a fixture, in the integrated quantities it claims. This is the general answer to
   plan section 8 item 5, and it covers flexural moats, forelands, closed basins, sub-grid relief,
   orographic rain and trap capacity.
4. **Gate wonders on fixtures plus ensemble frequency bands**, never on one seed.

### P1-11. "One shared multigrid" hides at least five solvers

Spec 05 specifies BiCGStab with AMG for the gyres (twelve solves per epoch), block Gauss-Seidel in
strongly-connected-component order for moisture with an automatic switch to BiCGStab after 200
sweeps, CG or BiCGStab for the EBM (upwind advection makes it non-symmetric, so the plan's claim
that MG-PCG serves the EBM is false as stated), Brent for carbon, Newton for ice. Spec 02 wants
Galerkin with cubic transfer; spec 07 rediscretisation with bilinear. `solver/` is budgeted at
1.8k lines.

Spec 05 section 5.4 also calibrates `beta_T` against the numerical diffusion of first-order
upwind, `u dx / 2`, which halves from `N=64` to `N=128`. That is a resolution-dependent constant
by construction.

**Fix.** Two engines. (1) The energy-form SPD operator with MG-PCG (P0-4). (2) One ordered-sweep
transport engine for everything advection-dominated: moisture, tracers, sediment routing, and the
gyre problem too (with `R_s = 1.5 beta dx` the Stommel equation is a westward characteristic
problem and a downstream-ordered sweep converges in a few passes). No AMG. Where numerical
diffusion is being relied on, replace it with explicit diffusion in physical units so the constant
does not depend on `N`.

---

## 4. P2: Important Simplification and Clarification

1. **Sub-grid relief has four definitions.** `R_sub` and `phi_c` (03), `sigma_z` "from Tectonics"
   (05 sections 2.5.3 and 3.2), an `erfc` land fraction (05 section 5.6), and glacier hypsometry by
   lapse (04 F.1). Define one `CellHypsometry` built from the two-state relief; orographic rain,
   ELA area, coastline fraction, the sea-level volume integral and synth all read it. Synth's
   mean-preservation invariant (03 section 3.1) then has something to be tested against; the
   current bilinear `sample_f32` plus up to 1,150 m of weight-driven noise (`synth/lib.rs:261` to
   `285`) does not preserve cell means.
2. **Ice has three owners.** "climate" (02 section 3.1, `PLAN.md` stage 4), "Hydrology" (05 section
   3.4), `landforms/` glaciers (04 section 3.2). No `hydrology/` module exists in the crate layout.
3. **Sediment is stored three times**: marker `V_s` (01), ledger `h_sed` (02), `StrataColumn`
   units (06). Make the stack the store and the others views.
4. **The moat has three owners**: a core sub-grid correction (02 section 2.6), a stored grid field
   `flexural_moat` (04 section 3.2), an analytic term in synth (`PLAN.md` section 5.2). Derive it in
   one place. `crater_relief_stamp` likewise.
5. **Edifice volume versus the arc ledger.** `volcano_mass` is a ledger channel and `V_cone` a
   registry value; spec 01 adds arc crust as felsic volume. State that edifice volume is a
   sub-account of the ledgered flux, or the 1e-11 felsic closure fails or the cone is extra mass.
6. **Halo width and storage model.** `PLAN.md`: `(6, N+2, N+2)`, one ghost cell. Spec 07: `H = 2`.
   Spec 02: adjacency lists, "no halo exchange special cases". Fixed-width stencil tables (nine
   entries, eight at corners) give one code path and make the corner unremarkable.
7. **Mesh sizes.** Specs 01 and 05 require convergence tests at `N = 48, 64, 96, 128`; the plan
   names only the power-of-two chain. Support `N = 2^k m`.
8. **Live mesh.** "`N_d` = 24 or 32", "exact 1/2 or 1/4 divisor of macro `N`" (24 divides neither
   64 nor 128), and under 1 ms at `N_d = 32` where spec 05 says about 1.5 ms.
9. **Carbon sub-clock.** The plan's "fast 200 kyr 1D carbon surrogate each step" is not in spec 05,
   whose implicit solve needs none.
10. **About 50 open switches.** The specs contain 20 "optional", 13 "alternative", 11 fallbacks and
    13 "either": healing, RK4, GDH1 or PSM, `E` convention, thermal pace, `k_mem`, island rule in
    "v2.1", organic carbon, moist-static scaling, the T3 fallback formulation. Rule 2 forbids a
    switch graveyard. Close each to one answer before M0 and delete the other from the spec.
11. **Bounds, caps and guards need one classification.** The glacial buzzsaw `z_max <= ELA + 500 m`
    (04 F.3) is a height cap. Volcano death at 250 Myr and the `F >= 0.25` birth gate are rules of
    thumb. Spec 02 I9 mandates a run-stop guard that spec 01 trap T20 says needs founder approval.
    Spec 05 section 5.7 switches solver automatically. Iteration caps appear in 02 and 05. Each is
    either a physical bound, a numerical parameter, or an automatic behaviour; only the founders
    can settle the third kind.
12. **The stage DAG is not disjoint as drawn.** `strata_columns` is read and written by stage 5 and
    read by 6; ledger deltas are written by 2 and 5; tectonics reads elevation-dependent `Gamma`,
    trench sediment and surface temperature that are not in its input list. Give each stage typed
    input and output structs built by the scheduler, so the borrow checker enforces the DAG, and
    publish the lag table (which reads are same-step, which are one step old).
13. **Parity gate wording.** "100 percent block parity" cannot be tested in Tier 2, which has no
    block ids. Define it as an identical `Material` stream through the same sink, with Tier 3 a
    total lookup table with no positional logic (spec 07 section 4.6 notes `chunk_fill.rs`
    currently decides surface layering).
14. **Line count is the wrong budget.** The workspace is already 28k lines for a small part of the
    scope, and the specs list well over a hundred acceptance tests. A line cap rewards dense code
    and fewer tests. Budget what actually killed V1: persistent state fields, free parameters,
    cross-module reads, and switches.
15. **Petroleum traps are sub-grid at both resolutions.** Priority-Flood on the inverted carrier
    surface per cell (06 section 2.10) cannot see anticlines 3 to 16 km across. Trap capacity has to
    come from the structure records, with the macro flood routing charge between cells.
16. **Mineral favourability is nonlinear in cell means**, so deposit counts shift with `N`. Include
    it in the twin tests.
17. **Position precision.** Spec 06 advects `f32` centres, specs 01 and 07 `f64`. One kernel, one
    type in memory; `f32` on disk is fine.
18. **Initial condition is part of the architecture.** Spec 01 says Earth must start mobile and the
    regime has hysteresis. Starting slabs, ridges and damage need a specified generator.
19. **Spec 04 still assumes `N = 48` and 512 by 512 patches; spec 06 assumes 500 steps of 1 Myr.**
    Re-base both on the plan's numbers.
20. **Workbench tiles are equirectangular** (07 section 6.3), which is fine for a view, but the
    "plates" and "boundary type" layers presuppose the tracked identities of P0-3.

---

## 5. Cross-Spec Contradictions Table

| # | Topic | Position A | Position B | Resolve by |
|---|---|---|---|---|
| 1 | Strata frame | 06 s1.2: Eulerian per cell, FV advection | 01 s2.8, 02 s3.3: history rides markers | P0-1: on carriers |
| 2 | Fluvial state under plate motion | 03: `b`, `s`, `c`, `t_exp` per cell, motion never mentioned | PLAN s8.3 asks how | P0-1 |
| 3 | Flexural offset `F` | PLAN s4: grid write of stage 3 | 02 s3.3: must move with the plate | P0-1: on carriers |
| 4 | Damage | PLAN s4: grid field | 01 s3.1: marker attribute | on carriers |
| 5 | Elevation law | 02 (E3/E4), PLAN s5.2: filter of Airy elevation | plate mechanics: `h = T_s - w` | P0-2 |
| 6 | Plates | 01 T1, PLAN: none | 07 s3: `plate: u16`, rigid rotation; 04: `plate_id`; 07 s6.3 layers | P0-3, P0-5 |
| 7 | Marker payload | 01, PLAN: volume | 07: area plus thickness | P0-5: both |
| 8 | Marker count | 01: 16 per cell | 07, PLAN: 4 per cell | measured noise test |
| 9 | Sheet discretisation | 01 s2.13: nodal Q1 FE | 07 s2.3: cell-centred LSQ; PLAN: unspecified | P0-4 |
| 10 | Oceanic closure | PLAN s5.1: `lambda_r` resolves the trap | algebra: at most a factor 2 | P0-3 |
| 11 | Boundaries | 01 s2.9: outputs only | 01 s2.7, s2.11, 04 A.1, 05 s2.6.4, 06 s3.2 consume them | `BoundaryState` |
| 12 | Net rotation | 01: project it out | 01: basal drag `c_b (v - v_b)` | drag sets the frame |
| 13 | Tectonic step | PLAN: 250 steps of 2 Myr | 01 s2.13: 1,500 to 3,000 CFL steps | P1-1 |
| 14 | Run time | PLAN: 15 to 40 s | 05: minutes for climate alone; 07: 25 s tectonics alone | measure |
| 15 | Flexure operator | 02, PLAN: tensor energy | 07 s2.4: scalar `L(D L w)` | P1-3 |
| 16 | Multigrid transfer | 02: Galerkin, cubic | 07, PLAN: rediscretise, bilinear | Galerkin, one hierarchy |
| 17 | Halo | PLAN: 1 cell | 07: 2 cells; 02: none | stencil tables |
| 18 | Isostasy function | 01 s2.4: buoyancy law and GDH1 | 02 (E6) | `ColumnModel` |
| 19 | Ocean plate thickness | GDH1 95 km | thermal `L` to 125 km | pick one (01 T18) |
| 20 | Dynamic topography | PLAN: in ledger, filtered | 01 T15: outside Airy and flexure | one statement |
| 21 | Two-state closure | PLAN: two-level step | 03: V shape, `D phi_c / 2` | one function |
| 22 | Escarpments | 03: VOF fraction `c` | PLAN s4: `escarpment_fronts[]` | fronts; `c` derived |
| 23 | River centreline | 03 s3.4: stateless hash spline | 07 s4.2: baked polyline records | stateless |
| 24 | Feature frame | 03, 06: SI metres | 07: block-space box, lat/lon anchor | P1-7 |
| 25 | World map | PLAN rule 1: no cylindrical seam | synth: cylindrical, 2:1 at equator | `WorldProjection` |
| 26 | Wonder chunk share | PLAN: 10 to 15 percent | 07: under 0.1 percent | measure |
| 27 | Milankovitch window | PLAN s4: final 5 Myr | PLAN s5.4: final 50 Myr; 05: last 2 to 5 Myr on request | P1-5 |
| 28 | Climate cadence | PLAN: every 10 Myr, feedback one epoch late | continents move 3 to 7 cells per epoch | P1-2 |
| 29 | Ice owner | 02, PLAN: climate | 05: Hydrology; 04: glacial solver | one owner |
| 30 | EBM solver | PLAN s3.2: shared SPD MG-PCG | 05: non-symmetric, BiCGStab | P1-11 |
| 31 | Body depth | 06 s2.9: separate burial ledger | strata stack integrates the same | derive from stack |
| 32 | Feature death | 04: 250 Myr, wear; 06: probability draw | conservation of host material | P1-8 |
| 33 | Run-stop guard | 02 I9: keep the guard | 01 T20, PLAN rule 4: needs founder approval | founders |
| 34 | Height cap | 04 F.3: `z_max <= ELA + 500 m` | PLAN rule 4: no cap-clamps | erosion law or founders |

---

## 6. Top Architectural Fixes Before Milestone 0

### 6.1 In order

1. **Adopt the frame rule and the two carriers** (P0-1). It decides the shape of `WorldState`,
   the format, and every stage signature. Deletes: every per-field remap, the VOF state, the
   tombstone draw, `plate_id`.
2. **Fix the elevation law and build `ColumnModel`** (P0-2, P1-9). Deletes: two isostasy functions,
   two geotherms, the separate Te law.
3. **Settle the marker contract** (P0-5): area plus volume, ratio view, conservation on markers.
4. **Decide the subduction formulation with a spike** (P0-3): slab state field, interface
   strength, nucleation criterion, slip-based damage, `BoundaryState`. Deletes: `lambda_r`,
   `r_ocean`, the polarity rule, constant slab length, the `psi` indicator. Build the Earth-now
   test and the kinematic fixture alongside.
5. **Build the operator factory and the solver trait** (P0-4, P1-11): energy forms on the dual
   mesh, stencil tables, Galerkin multigrid, semi-implicit thickness term, ordered-sweep transport.
   Deletes: AMG, BiCGStab for the ocean, the net-rotation gauge, the scalar flexure variant.
6. **Fix the clocks** (P1-1, P1-2, P1-5): velocity solves versus advection sub-steps, climate
   backbone versus per-step diagnostics, deep time versus the recent-epoch finisher. Put the time
   ledger in `bench`.
7. **Choose and prove the bending operator** (P1-3).
8. **Rewrite the fluvial state as relief descriptors with the knickpoint ownership contract**
   (P1-4). Deletes: absolute `b` and `s` as state, the `Psi` override, per-`dt` calibration.
9. **Define the scale bridge once** (P1-6, P1-7): `WorldProjection`, `ScalePolicy`, SI-only
   records, the vertical datum, the per-chunk geology program, interval-first fill.
10. **Stand up the calibration architecture** (P1-10): parameter registry, stage replay, fixtures,
    twin tests, ensemble gates.
11. **Close the roughly 50 open switches and classify every bound, cap and guard** (P2 items 10
    and 11).
12. **Type the stage DAG and publish the lag table** (P2 item 12).

### 6.2 Tests M0 should gate on, in addition to the scalar harmonics

1. Vector viscous operator: symmetric to 1e-12; kernel is the three rotations only (checkerboard
   velocity has nonzero energy); second-order on a manufactured tangent field including corners.
2. Plate-like coefficient benchmark: rigid caps separated by one-cell weak zones at contrasts 1e4,
   1e5, 1e6; record iterations and time for each solver implementation.
3. Stiffness: a thick weak plateau at `dt` = 0.33 and 2 Myr relaxes monotonically, no sign-flipping
   thickness oscillation.
4. Bending operator: discrete symbol against `|k|^4`; point and line loads across a seam and a
   corner; the three thickness-load tests of P0-2.
5. Marker view: uniform crust under rigid rotation through a corner gives elevation noise under
   1 m; volume conserved to 1e-12 on markers.
6. Frame: the material-frame bit-identity test of P0-1.
7. Chunk path: a synthetic orogen with 200 overlapping records per cell stays inside the chunk
   budget; two chunk windows over one feature give identical output.
8. Per-stage time ledger emitted by `bench` and stored with the run.

---

## 7. Decisions that belong to the founders (recommended option first)

1. **Tectonic formulation for M1.** Recommended: continuum sheet with the slab state field and
   interface strength (P0-3), proven first on the Earth-now test. Alternative: the SHELLS-like
   fallback in spec 01 trap T3. Either way, one formulation, chosen before M1.
2. **Guaranteed wonders per world versus no steering.** The mission lists the wonders as products;
   rule 4 forbids in-run steering; per-seed existence is stochastic. Recommended: fixtures plus
   ensemble bands as gates, and a separate, explicitly approved world-selection step outside the
   simulation if every shipped world must contain every wonder (spec 05 section 5.1 already flags
   that such a step needs approval).
3. **Wonder frame.** True on the sphere or isotropic in blocks (spec 07 section 8 item 1). The
   architecture should make it one policy value.
4. **Classification of bounds, caps and guards** (P2 item 11), including the run-stop guard of
   spec 02 I9.
5. **Public data format.** Carriers, anchored records and SI-only features change `.dtplanet` and
   `.dtrun`. Fix the format once, after items 1 to 3 of section 6.1.
6. **Budget target.** Replace the 15 to 40 s figure with a measured per-stage budget, and choose
   whether `N=64` is a science resolution or a preview tier with declared unresolved processes.

---

## 8. Short answers to the six questions in `PLAN.md` section 8

1. **Plane-stress sheet with an area source and sink.** Not as written. `lambda_r` is close to
   inert, slab pull has an undefined input, and there is no nucleation law. The cleanest form is a
   uniform operator, a slab state field, and a megathrust interface strength (P0-3). Blow-ups will
   come from the stiff thickness coupling unless it is made semi-implicit (P0-4). Sharp transforms
   at 144 km are not a reasonable gate; compare against Earth coarsened to the same mesh.
2. **Least-squares Hessian at corners.** SPD yes, trivially. The problems are a soft, non-monotone
   symbol at 2 to 4 cell wavelengths, first-order consistency at corners, and no evidence on the
   real stencil (P1-3). Separately, the load equation it is meant to solve is wrong (P0-2).
3. **Two-state column under moving plates.** It does not stay consistent as specified, because
   nothing advects it. Store relief relative to `h_mean` on carriers, fronts and knickpoints as
   anchored records, and give knickpoint height one owner (P0-1, P1-4).
4. **Event list and SDF at run time.** Not O(1) with reach caps to 950 km and per-voxel calls. It is
   with footprint culling and a per-chunk compiled program. Seams come from the per-cell frames in
   the current code and from the missing datum, both fixable (P1-6).
5. **`N=64` versus `N=128`.** Breaks or shifts: flexure for Te under 80 km, the elevation law
   (P0-2), damage rate (P0-3), climate staleness in cells (P1-2), upwind-calibrated heat transport
   (P1-11), fluvial `K_f` (P1-4), remap diffusion (P0-1), mineral favourability and petroleum traps
   (P2). The general cure is the twin test for every closure (P1-10).
6. **Where V1 is creeping back.** Many state stores with separate motion code (P0-1, P1-8), three
   column models (P1-9), boundaries re-derived by each consumer (P0-3), about 50 open switches and
   several caps (P2), coupled gates over a couple of hundred free constants (P1-10), and a solver
   per module (P1-11).

---

## Appendix A. Recipes for the numbers tagged [checked]

All were computed with NumPy in a scratch directory and discarded. Each is a few lines.

- **Advection distances.** `v * dt / dx` with `dx` 156.4 km (`N=64`) and 78.2 km (`N=128`);
  first-order upwind smear `sqrt(X * dx * (1 - c))` for travel `X` at Courant number `c`.
- **Elevation law (P0-2).** 1-D periodic plate, 4,096 points over 4,000 km, `E = 70 GPa`,
  `nu = 0.25`, `K = rho_m g`, `rho_m = 3300`, `rho_c = 2800`. Gaussian rock pile of 3 km, thickness
  `T`. `w_A = rho_c T / rho_m`, `h_A = T - w_A`, filter `K / (D k^4 + K)` in Fourier space. Correct:
  `h = T - filter(w_A)`. Spec (E3): `h = filter(h_A)`.
- **Least-squares Hessian symbol (P1-3).** Fit `1, x, y, x^2/2, xy, y^2/2` to the nine points of
  a unit 3 by 3 stencil by (weighted) least squares; take the rows for `f_xx`, `f_xy`, `f_yy`;
  evaluate each on `exp(i (k_x x + k_y y))`; energy
  `(1 - nu)(|H_xx|^2 + 2 |H_xy|^2 + |H_yy|^2) + nu |H_xx + H_yy|^2`. Proxy operator of spec 02:
  `H_xx = 2 cos k_x - 2`, `H_yy = 2 cos k_y - 2`, `H_xy = -sin k_x sin k_y`.
- **Marker noise (P0-5).** 64 by 64 periodic cells, bilinear (cloud-in-cell) deposit of equal-volume
  markers standing for a uniform 35 km crust; standard deviation of `sum(w V) / A_cell` and of
  `sum(w V) / sum(w a)`; elevation noise taken as `(1 - rho_c / rho_m)` times thickness noise.
- **Sheet relaxation (P0-4).** `r = rho_c g (1 - rho_c/rho_m) H^2 / (4 eta_bar)` from the 1-D
  balance `4 eta_bar u_xx = Gamma_x` with `Gamma = rho_c g (1 - rho_c/rho_m) H^2 / 2` and
  `H_t = -H u_x`.
- **Counts.** Tag and switch counts are `grep -o -i` counts over `docs/science/0[1-7]-*.md`.
