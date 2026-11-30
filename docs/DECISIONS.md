# Deep Time V2 Founder Decisions Log

Authoritative dated log of founder architectural and standing-policy decisions for Deep Time V2.
See [docs/PLAN.md](PLAN.md) (normative architecture blueprint) for full context.

---

## Confirmed Decisions

### D-02: Natural Wonders Guarantee Policy
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Configurable, defaulting to **no guarantees** (pure physical emergence, zero in-run steering). When a user explicitly enables a Wonders guarantee, it runs strictly as an external offline seed-selection wrapper outside the simulation, labeled with its selection criteria so it never contaminates scientific ensemble frequencies.
- **Quote:** "this should be configurable with the default being no guarentees."

### D-04: Caps, Guards, Solver Switching & Silent Fallbacks (No Auto-Rules)
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Delete the glacial buzzsaw hard elevation cap (`z_max <= ELA + 500 m`, letting physical glacial sliding erosion cap peaks), delete Spec 05 section 5.7's automatic solver switcher, and make numerical divergence, host executor errors, or GPU device errors fail explicitly with a diagnostic failure bundle rather than auto-reverting or silently falling back. Extended across all three tiers (zero silent boundary substitutions in plugin, FFI, or synth).
- **Quote:** "4) Approved."

### D-05: Runtime Target Policy
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Drop unmeasured wall-time guesses ("15 to 40 s", "120 s") and establish provisional runtime and memory targets empirically from M0's vertical-slice benchmark on the shared worker for `N = 64` (fast iteration/preview tier) and `N = 128` (high-resolution science/production tier), revisiting targets as production stages replace fixtures.
- **Quote:** "5) Yes"

### D-06: Format Version & `deeptime-noddy` Detachment Ramp Contract
- **Date:** 2026-11-29
- **Decided by:** Ben
- **Decision:** Approved. Bump planet/run container format to v3 (self-describing, content-addressed, embedded catalogs, immutable epoch refs) and update `deeptime-noddy/src/windowed.rs` to support continuous invertible detachment-ramp envelopes (`dz(z) = dz_0 * ramp((z - z_d)/T_w)`) alongside `rocks.json` `rheology.competence`.
- **Quote:** "6) Yes"

---

## Pending Decisions (Awaiting Founder Confirmation)

See [docs/PLAN.md section 7](PLAN.md#7-open-founder-decisions-before-starting-m0am0b) for options and recommendations:
- **D-01:** M1 tectonic formulation (continuum viscoplastic thin sheet with `S(x)` + Earth-now check + kinematic fixture vs. SHELLS discrete-fault hybrid).
- **D-03:** Total `ScalePolicy` for Wonders, strata apparent dips, faults, channels, and caves inside `Realization`.
- **D-07:** Planet identity (artifact content hash vs. seed), 3-tier determinism contract, and world realization compatibility across upgrades.
- **D-08:** Tier 1 crate re-draw (`deeptime-model` read model + separated kernel/physics/live) and breaking/redesigning unconsumed C ABI & `mic-native` service tables before M0.
- **D-09:** Walking-skeleton M0a/M0b split, 3 parallel delivery lanes, standing coupled run, finisher clock in M2, and early extension/non-silicate fixtures.
- **D-10:** Operational governance (world entry/failure behavior, preemption quantum, memory/disk resource-limit behavior, GPU Tier 1/2 scoping, and Studio stack/security).
