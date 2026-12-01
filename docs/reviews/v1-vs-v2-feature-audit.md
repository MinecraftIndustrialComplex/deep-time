# Deep Time v1 (`v1-archive`) vs v2 (`master` @ `79a592b18`): audit of missing and reduced features

**Method.** This audit was read-only. I used `git ls-tree`, `git show` and `git grep` on `v1-archive`, and read files on `master`. I also read, without changing anything, the live play path in `mods/orbis` (`deeptime_attach.rs`, `OrbisRuntimeBridge.java`, `OrbisChunkGenerator.java`), `mic-native-bridge`, and the downstream build files of `mic-climate` and `mic-rtsim`. No file was modified and no branch was checked out.

**Path legend** (each expands to an exact path):
- `C:` = `v1-archive:crates/deeptime-core/src/`
- `J:` = `v1-archive:neoforge/src/main/java/com/minecraftindustrialcomplex/deeptime/`
- `R:` = `v1-archive:neoforge/src/main/resources/data/deeptime/`
- `M:` = `master:crates/`

## Scale snapshot

| Measure | v1 | v2 |
|---|---|---|
| Rust | 364 files, 11.2 MB | 230 files, 4.0 MB |
| NeoForge Java | 384 main classes, 86 test classes, 45 GameTest classes | none in this repo (play goes through Orbis's native bridge) |
| Terrain grid | L0 Fibonacci sphere with 100k to 250k samples; L1 up to 2048x1024; L2 up to 4096x2048; L3 up to 16384x8192 (134M cells, 2 blocks/cell, 600 m) | cubed sphere: N=16 (1,536 cells, about 576 km), N=32 (288 km), N=64 (144 km), N=128 (72 km), N=256 (393k cells, 36 km). One macro cell is C/(4N) blocks wide. |
| Worlds actually played | 16k and 32k cube worlds baked to L3 | the persisted worlds under `worlds/*/manifest.json` (gitignored, local) are N=16, except `earth-n32`. `v3 run` defaults to `--face-res 16`. |

## Executive summary (critical blockers first)

1. **Critical: ore never reaches blocks or the sites API on a real planet.**
   - The coupled engine writes mineral bodies as kind `0x0005_0001` (`M:deeptime-minerals/src/deposits.rs:124`, emitted at `M:deeptime-core/src/v3/features.rs:1217`).
   - The `MaterialEvaluator` only renders kind `0x0001_0001` and skips every other kind (`M:deeptime-synth/src/v3/evaluator.rs:47,518-523`).
   - `deeptime.sites` filters on that same `0x0001_0001` (`M:deeptime-mc-plugin/src/v3/services.rs:247`).
   - Only test fixtures emit `0x0001_0001`, so a coupled run has no ore voxels and an empty site list.
   - Even after a fix, every ore grade would become one generic `ore_block`. Orbis binds it to `minecraft:iron_ore`.
2. **Critical: the whole world has one biome.**
   - The v3 MNC1 encoder writes `DecodedBiomes::Single(palette.biome)` everywhere (`M:deeptime-mc-plugin/src/v3/mnc1.rs:15,392`). Orbis binds it to `orbis:surface`.
   - v1's climate-to-biome system has no v2 counterpart: the five vanilla biome inputs, the placement table, pack tables (Terralith), biome rules, the geology gate, volcanic biomes and TerraBlender regions.
   - MNC1 already supports per-section biomes (`DecodedBiomes::Dense` in `mic-native-bridge/src/section.rs:58-61`). Only the channel is missing.
3. **Critical: no inland water in voxels.**
   - The evaluator fills fluid only below sea level and never reads discharge, lakes or ice.
   - v2 does compute macro lakes (Fill-Spill-Merge), playas and river/delta/meander/fan/braid descriptors. `fluvial_descriptors` (`M:deeptime-hydrology/src/fluvial.rs:493`) is called only from tests.
   - v1 had rivers drawn to the block with half-width and depth, lakes above sea level, deltas, fans, meanders, braids, playas and lake ice.
4. **Critical: terrain is the macro field plus 120 m of noise.**
   - v3 surface = bilinear macro elevation + `DETAIL_AMPLITUDE_M = 120` m value noise (20 km wavelength, 3 octaves) (`M:deeptime-synth/src/v3/evaluator.rs:51-53,775-778`).
   - v1's young-landscape, amplify and relief pipeline has no v2 counterpart: multi-scale stream-power erosion, glacial troughs, mountain character, fault scarps, volcano and crater shaping, and cliff bands.
   - On an N=16 Earth, a continent is a few dozen 576 km cells, so coastlines and ranges are smooth blobs.
5. **Critical: resolution collapse.**
   - v1 ran surface processes on a 2.4 to 4.8 km L1 grid and baked a 600 m L3.
   - v2 runs everything on the macro mesh and synthesizes only noise below it.
   - Mesoscale relief refinement and SDF modifiers exist but are unwired (`compile_chunk` passes `ChunkGeologyOptions::default()`, `M:deeptime-synth/src/v3/program.rs:431`).
6. **High: landform records are computed but have no geometry.**
   - The engine registers volcanoes, impact craters, karst fields, cenotes, reefs, granite domes, pillar fields, ergs, canyons, waterfalls, fjords, salt flats, scablands, travertine and tepuis.
   - None of them is drawn, because the evaluator renders only the ore, dip and contact kinds.
7. **High: ice sheets are not rendered.**
   - Published elevation is the bed. `hydrology.ice_thickness_m` is exported but never read by synthesis.
   - Snow comes only from the live overlay. v1 laid baked ice cover and froze lakes.
8. **High: 3D geology is flattened.**
   - Structural history is evaluated once per cell, at the cell centre, into a 48-sample 1D stack (`M:deeptime-core/src/v3/export.rs:170-262`). Strata come from the nearest cell, so they change abruptly at cell edges.
   - Computed metamorphic rocks are discarded (the protolith is kept).
   - Dip domains and intrusive contacts are rendered only for fixtures.
   - v1 undid fold and fault events per block column, with faults sharp to the block.
9. **High: volcanic gameplay is absent.** v1 had magma chambers, conduits, lava lakes, lava flows, geothermal fields, volcanic biomes and lava rules measured from the world floor.
10. **High: no in-game product layer in deep-time.**
    - No NeoForge mod, Create-World UX, commands, Java climate or planet APIs, pack compat or GameTests.
    - `mic-climate` still compiles against the v1 jar's `api.climate` and `api.planet` (`mic-climate/build.gradle:181-187`).
    - `mic-rtsim` pins v1 `deeptime-format` at rev `49c9ea51` (`mic-rtsim/Cargo.toml:41`).
11. **Medium: gameplay audits are gone.** deposit-audit, erosion-audit, strata-check, climate-dem, biome and water censuses, and Java-Rust parity fixtures were dropped. v2 gates cover numerics and a scorecard of about 10 metrics.

**What v2 does better.** These are deliberate trade-offs, not gaps:
- Continuum viscoplastic tectonics with an NNR-MORVEL56 velocity check, plus mobile, episodic and stagnant lid regimes (v1 had mobile only).
- A 1D mantle thermal history with plumes.
- Variable-Te SPD flexure, Fill-Spill-Merge lakes, and a kyr finisher with shallow-ice glaciers and megafloods.
- An implicit carbon cycle and live overlay dynamics.
- A C FFI, i64/f64 mega-world projections, and bit-exact synthesis.
- Metamorphic facies that include eclogite and blueschist (v1 deferred these).

The problem is almost entirely that this physics never reaches blocks.

## The `deeptime-synth` gap: `lib.rs` vs `v3/evaluator.rs`

| Aspect | `M:deeptime-synth/src/lib.rs` (legacy `PlanetSynthesizer`) | `M:deeptime-synth/src/v3/evaluator.rs` (`MaterialEvaluator`) |
|---|---|---|
| Who uses it | Legacy `PlanetWorld` and `SimSession` only: legacy `chunk_fill.rs` (MNC1 and DH LOD) and the legacy Studio. Nothing on the v3 JNI or Orbis path calls it. | The v3 JNI `nativeFillChunkColumn`, the Orbis live attach, the FFI and Studio v3. |
| Relief above the macro field | Noise terms weighted by macro fields: ridged alpine relief (+350 to 1,250 m) from elevation and glacial erosion; 180 m caprock terraces from sediment thickness, dip and erodibility; fBm hills; fantasy spires; crater rims; submarine fBm | 120 m value noise only |
| Rivers | Noise-warped channels where discharge exceeds 500 m3/s, with a canyon boost | none |
| Caves | Propensity set by lithology (limestone 0.55, basalt 0.35) | lithology-blind value noise 4 to 96 blocks deep (`:1330`) |
| 3D rock | Noddy `rock_at` per cell | nearest-cell `StrataStack`; crystalline basement below (`material_id = None`) |
| Features | none | anchored ore, dip and contact kinds only; all others are skipped |

**Verdict.** Neither path is a port of v1's process-based terrain. The legacy path is only cosmetic noise attached to a model slated for deletion, so porting it would add no realism. The real reference is v1's `young`, `amplify` and `bake/relief` pipeline. The attach points already exist in v3: the mesoscale refinement, the SDF modifiers and the BVH feature index.

---

## 1. Tectonics, plates and mantle

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Discrete rigid plates on Euler poles, persistent plate IDs, `meta/plate_id` layer | `C:plates/kinematics.rs`, `C:plates/state.rs`, `C:bake/meta.rs` | Continuum sheet. Plate IDs exist only in the initial network (`M:deeptime-core/src/v3/geo.rs:601-630`). | Replaced (trade-off: emergent boundaries, but no plate identity for lore, maps or "which plate") | Medium |
| Torque-balance plate forces (slab pull, suction, ridge push, drag, collision resistance) | `C:plates/forces.rs` | Sheet force balance (`M:deeptime-tectonics/src/solver.rs`) | Replaced (more physical) | Low |
| Poisson rifting into 2 to 4 fragments, rift healing | `C:plates/rifting.rs` | Damage localization in the sheet; no discrete rift events | Replaced (supercontinent breakup is emergent and unscripted; at N=16 a rift is one 576 km fault cell) | Medium |
| Subduction overlap, polarity, trench, uplift, accretion | `C:plates/subduction.rs` | Slab state S(x) and trench ledger (`M:deeptime-tectonics/src/slab.rs`, `trench.rs`) | Replaced | Low |
| Subduction propagating along passive margins | `C:plates/propagation.rs` | Absent (only a failure criterion) | Missing | Low |
| Island and continental arcs (arc crust, arc lines) | `C:plates/subduction.rs`, `C:plates/crust_budget.rs` | Felsic crust added along `arc_volcanic_line` (`M:deeptime-core/src/v3/geo.rs:2105-2114`) | Significantly reduced (no arc volcano chains drawn in voxels) | Medium |
| Collision belts: two wedges and a retro-ward plateau; real shortening | `C:plates/belts.rs`, `C:plates/shortening.rs` | Carrier merge stacking plus a neighbour share (`geo.rs:1306`) | Significantly reduced | Medium |
| Terrane transfer, docking, sutures, plate welding | `C:plates/collision.rs`, `C:plates/dock_tally.rs` | Absent (merges are anonymous) | Missing | Medium |
| Back-arc thrust: new subduction behind a narrow overriding block | `C:plates/subduction.rs` (PLT-737) | Absent | Missing | Low |
| Orogenic collapse that gives area back and converts ocean | `C:plates/collapse.rs` | Lower-crustal channel flow only (`geo.rs:2350`) | Replaced (partial) | Low |
| Lower-crustal flow | `C:plates/flow.rs` | `lower_crustal_flow` | Parity | None |
| Ocean-continent transition of rifted margins | `C:plates/transition.rs` | Absent | Missing | Low |
| Mantle-fixed hotspots with tracks, LIPs, cone budget | `C:plates/hotspots.rs` | Plumes, LIPs and hotspot-shield records (`M:deeptime-mantle/src/plumes.rs`, `features.rs:440-470`) | Replaced. Chains are records with no geometry. | Medium |
| GDH1 depth-age bathymetry | `C:params.rs:417-422` | Half-space cooling inside `ColumnModel` (`M:deeptime-kernel/src/column/model.rs`); GDH1 survives only in legacy `M:deeptime-core/src/lithosphere.rs:1245` | Replaced | Low |
| Global resampling and ridge crust generation | `C:plates/ridges.rs` | Ridge accretion into empty cells (`geo.rs:1586-1592`) | Replaced | Low |
| Sub-lattice plate outlines (level sets) | `C:plates/level_set.rs` | Absent | Missing (coastline and outline detail is lost below the cell) | Medium |
| Plate dynamics gate (largest plate, lifetimes, collisions per 100 Myr, margins, floor age) | `C:plates/check.rs`, `C:plates/stats.rs`, `C:plates/dynamics.rs` | Scorecard of about 10 metrics (`M:deeptime-core/src/v3/scorecard.rs`) | Significantly reduced | Medium |
| Lid regimes (stagnant, episodic, mobile) | Absent in v1 | `M:deeptime-tectonics/src/regime.rs` | v2 gain | None |

## 2. Geomorphology, erosion, `young` and `amplify`

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Deep-time stream power with deposition | `C:surface/spl.rs`, `C:surface/routing.rs` | FastScape and Yuan (`M:deeptime-hydrology/src/fluvial.rs`) at macro resolution | Replaced (at 36 to 576 km cells) | High |
| Hillslope and marine diffusion (multigrid) | `C:surface/diffusion.rs`, `C:surface/diffusion/multigrid.rs` | Nonlinear creep; no marine diffusion | Significantly reduced | Medium |
| Marine delivery at river mouths, slope failure, pelagic rain, carbonate growth law | `C:surface/marine.rs`, `C:surface/pelagic.rs`, `C:surface/carbonate.rs` | Sediment dumped into the sink cell; a 6-way facies rule (`M:deeptime-core/src/v3/surface.rs:963-984`) | Significantly reduced | Medium |
| Facies rules | `C:surface/facies.rs` | Same 6-way rule | Significantly reduced | Medium |
| Weathering and regolith thickness (`surface/regolith_blocks`) | `C:surface/weathering.rs`, `C:bake/surface.rs` | Absent; fixed 1 grass block over 2 dirt (`mnc1.rs:276-305`) | Missing | Medium |
| Flexural isostasy | `C:surface/flexure.rs` | Variable-Te SPD flexure | Replaced (better) | None |
| Young landscape: last Myr at 2x resolution on L2 | `C:surface/young.rs` | Kyr finisher on the macro mesh (`M:deeptime-hydrology/src/cryo_finisher.rs`) | Replaced (better time physics, no resolution gain) | Critical |
| Multi-scale terrain amplification L2 to L3 (Schott et al. 2024 port) | `C:surface/amplify.rs`, `amplify/kernels.rs`, `amplify/resample.rs`, `amplify/tiles.rs` | Absent; 120 m noise | Missing | Critical |
| Mountain character: drainage-aligned gullies, fold ridges, young peaks, cliff bands, ruggedness and drama sliders | `C:surface/amplify/character.rs` | Absent | Missing | Critical |
| Glacial U-valleys, cirques, aretes, horns | `C:surface/amplify/glacial.rs`, `C:surface/glacial.rs` | Glacial erosion at macro resolution; no block-scale troughs | Missing (block scale) | High |
| Fjords | `C:surface/glacial.rs` | `KIND_FJORD` record only | Stubbed / Unwired | High |
| Thermal slumping (talus, critical slope) | `C:surface/thermal.rs` | Absent | Missing | Medium |
| Fault scarps, rift valleys, fold-ridge terrain | `C:surface/amplify/structure.rs` | Absent | Missing | High |
| Volcano cones, calderas, craters, flood-basalt terraces, cone gullies | `C:surface/amplify/volcano.rs`, `C:bake/relief.rs` | `VolcanoEdifice` records (`M:deeptime-landforms/src/volcanoes.rs`); no geometry | Stubbed / Unwired | High |
| Steep-ground jag and lava cliff bands | `C:bake/relief.rs` | Absent | Missing | Medium |
| Impact craters: aged profiles, buried craters, L3 shaping | `C:surface/impacts/*`, `C:surface/amplify/impact.rs` | Collins-scaled crater records (`M:deeptime-landforms/src/impacts.rs`); no geometry | Stubbed / Unwired | Medium |
| Alluvial fans, deltas, meanders, braids, floodplains | `C:hydro/fan.rs`, `delta.rs`, `meander.rs`, `braid.rs` | Descriptors computed only in tests (`fluvial.rs:493`) | Stubbed / Unwired | Critical |
| Caves | Vanilla router caves plus `J:worldgen/WaterCaveShield.java` and `J:worldgen/SeaCliffGuard.java` | Lithology-blind value noise; Orbis `applyCarvers` does nothing | Significantly reduced | Medium |
| Karst | Biome gate only (`R:../../data/deeptime/tags/worldgen/biome/geology/humid_karst.json`) | Karst and cenote records (`M:deeptime-landforms/src/karst.rs`); no geometry; SDF `lava_tube` unwired (`M:deeptime-synth/src/v3/sdf.rs:200`) | Stubbed / Unwired (v2 models more than v1 did) | Medium |
| Sub-cell detail layer A·N | `C:surface/detail.rs` | `detail_m` (120 m) | Significantly reduced | High |

## 3. Climate, hydrology and biome or pack mappings

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Seasonal EBM (zonal and per-cell), Stommel gyres, overturning | `C:climate/ebm.rs`, `ebm2d.rs`, `ocean2d.rs` | `M:deeptime-climate/src/ebm.rs`, `ocean.rs` | Replaced (comparable) | None |
| Wind belts, ITCZ migration, monsoons | `C:climate/belts.rs` | `M:deeptime-climate/src/circulation.rs` | Replaced (comparable) | None |
| Orographic rain (Smith-Barstad by FFT, LFPM upwind) | `C:climate/orographic.rs`, `C:climate/upwind.rs` | `M:deeptime-climate/src/topography_sweep.rs`, at macro resolution only | Significantly reduced (rain shadows vanish at N=16 to 64) | High |
| Downscaling coarse climate to L1 with lapse and mass-elevation effect | `C:climate/percell.rs`, `C:climate/lapse.rs` | No downscaling below the mesh | Missing | High |
| Twelve monthly layers (temperature at sea level, precipitation share) baked | `C:bake/climate.rs` | Computed internally; only annual mean, precipitation, runoff, Köppen and amplitude exported (`M:deeptime-core/src/v3/export.rs:40-50`) | Significantly reduced | High |
| Köppen (31 classes) | `C:climate/koppen.rs` | `M:deeptime-climate/src/koppen.rs` | Parity | None |
| Five vanilla biome inputs on L2, placement table, band edges | `C:bake/biomes.rs`, `C:bake/placement.rs`, `v1-archive:crates/deeptime-core/data/climate_mapping/{default,placement}.json` | Absent; single biome (`mnc1.rs:392`) | Missing | Critical |
| Pack placement tables (Terralith) and biome rules (Expanded Ecosphere, peatland, rock-named, salt flat, snow line) | `v1-archive:crates/deeptime-core/data/climate_mapping/packs/terralith.json`, `R:deeptime/biome_rules/*.json`, `J:climate/BiomeRuleSet.java` | Absent | Missing | Critical |
| Geology gate, volcanic biomes, TerraBlender regions by province, wetland and peatland | `J:climate/GeologyBiomes.java`, `VolcanicBiomes.java`, `ProvinceRegions.java`, `Peatland.java` | Absent | Missing | High |
| Glaciers from ELA, Nye thickness, ice-sheet SIA, ice-linked sea level | `C:climate/glaciers.rs`, `ice.rs`, `sheet.rs` | Nye sheets, finisher SIA and glacio-eustasy | Replaced (comparable) | None |
| Ice cover laid in-game and lake ice | `C:bake/ice.rs`, `J:worldgen/IcePass.java`, `J:worlddata/LakeIce.java`, `J:worldgen/LakeFreeze.java` | `hydrology.ice_thickness_m` exported, never voxelized; snow from overlay only | Stubbed / Unwired | High |
| Carbon cycle, CO2 forcing, faint Sun, orbital window | `C:climate/carbon.rs`, `co2.rs`, `clock.rs`, `orbit.rs` | `M:deeptime-climate/src/carbon.rs`, `olr.rs`, `orbit.rs` (La2004) | Replaced (comparable) | None |
| River network on the terrain raster (half-width, depth, discharge vectors) | `C:hydro/network.rs`, `C:bake/water.rs`, `v1-archive:crates/deeptime-format/src/rivers.rs` | Macro routing only | Missing (block scale) | Critical |
| Lakes above sea level, banks, closed basins, `water_level` | `C:surface/closed.rs`, `C:surface/lakes.rs`, `J:worldgen/WaterBodies.java`, `J:worldgen/WaterPass.java` | Fill-Spill-Merge lakes and `lake_depth_m` exist; never voxelized | Stubbed / Unwired | Critical |
| Playas and salt flats in-game | `J:worldgen/PlayaPass.java`, `J:worlddata/Playa.java` | Evaporites and `KIND_SALT_FLAT` record | Stubbed / Unwired | Medium |
| Earth-relief climate validation | `v1-archive:crates/deeptime-cli/src/climate_dem.rs`, `v1-archive:tools/validation/climate_vs_obs.py` | Absent | Missing | Medium |

## 4. Lithology, stratigraphy, metamorphism and structural geology

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| 62-class rock catalog | `R:deeptime/rock_class/*.json` | `master:data/earthlike/rocks.json` (62 classes) | Replaced (consolidated) | None |
| Datapack rock-to-block palette (tags, `rock_states`, fallbacks, pack overrides) | `J:rock/RockPalette.java`, `J:rock/PaletteRules.java`, `R:tags/block/rock/*.json` | `PaletteBindings` JSON (`mnc1.rs:14-48`); Orbis hardcodes a vanilla map with default `minecraft:stone` (`orbis/.../OrbisRuntimeBridge.java:140-260`) | Significantly reduced | High |
| Strata log (K layers: age, thickness, class, provenance) | `C:surface/strata_log.rs` | `StrataStack` per carrier | Replaced | None |
| Horizon bake: rock rises with terrain, mountain fill, 4x4 B-spline blend | `C:structure/bake_horizons.rs`, `C:bake/strata.rs`, `C:bake/strata_census.rs` | Nearest-cell stack, no lateral blending (`evaluator.rs` `stratum()`) | Significantly reduced (stair steps at cell edges) | High |
| Fold trains, thrusts, normal and strike-slip faults undone per block column (sharp to the block) | `C:structure/deform/*`, `v1-archive:crates/deeptime-format/src/structure.rs`, `J:worlddata/Structure.java` | History evaluated at the cell centre into a 1D stack (`export.rs:170-262`); one buckle fold and one reverse fault per collision (`geo.rs:2489`) | Significantly reduced | High |
| Dip domains and intrusive contacts in voxels | (implicit in the v1 events) | Evaluator supports them (`evaluator.rs:47-49`); the engine never emits them | Stubbed / Unwired | High |
| Plutons as bodies, aureoles, dykes, plugs, stocks | `C:structure/plutons.rs`, `C:structure/deform/intrude.rs` | Jaeger thermal sheets in `M:deeptime-structure/src/metamorphism.rs`; no bodies | Missing (as geometry) | High |
| Metamorphic class progression (shale to slate to schist to gneiss, ...) | `C:structure/metamorphism.rs` | P-T assemblage computed, then the protolith is kept (`export.rs:219-250`) | Stubbed / Unwired | High |
| Realism check (grade inversions, slivers) | `C:structure/realism.rs` | Absent | Missing | Low |
| Host-rock fractions and structural traps | `C:structure/hosts.rs`, `C:structure/traps.rs` | Petroleum fill-and-spill (`M:deeptime-minerals/src/petroleum.rs`) | Replaced | Low |
| Noddy port | `v1-archive:crates/deeptime-noddy` | Same crate; v2 uses only `windowed::bump` and ramps | Significantly reduced (use) | Medium |

## 5. Ore deposits and USGS calibration

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Deposit voxels in-game (body SDF, zones, per-block draws) | `J:worldgen/DepositFeature.java`, `J:worldgen/OreDraws.java`, `v1-archive:crates/deeptime-format/src/bodies.rs` | Kind mismatch, so zero ore voxels | Stubbed / Unwired | Critical |
| Material-specific ore blocks (Excavated Variants ore-in-rock, `c:ores` tags) | `J:ore/OreBlockResolver.java`, `J:compat/ev/*` | Single `ore_block` (`mnc1.rs:163-168`) | Missing | Critical |
| Site registry API with products, grade, extent and forming event; `/deeptime why` | `J:api/DeepTimeSites.java`, `J:server/SiteCommands.java` | `DtMcSite {id, dir, radius_m}` only, and empty on real runs (`services.rs:247`); Studio probe has provenance | Significantly reduced | High |
| 12 deposit types | `R:deeptime/deposit_type/*.json` | `master:data/earthlike/deposits.json` shipped. v3 emits porphyry, orogenic Au, MVT, VMS, impact Ni-Cu, coal, BIF, travertine, placers and petroleum (`features.rs:1255-1600`). Not emitted: SEDEX, supergene blanket, gossan, impact diamond, impact hydrothermal Cu-Zn-Au, impact U. | Significantly reduced | High |
| USGS grade-tonnage sizing, Poisson tract counts, Thomas clusters, separation | `C:deposits/usgs.rs`, `sizing.rs`, `count.rs`, `cluster.rs`, `tracts.rs` | `master:data/earthlike/usgs/*.json` read by no code; physical tonnage; cap of 4 new deposits per epoch on Earth (`M:deeptime-core/src/v3/presets.rs:1013`) | Missing | High |
| Favourability rules engine, secular clocks, inherited BIF basins | `C:deposits/rules.rs`, `clocks.rs`, `bif_basins.rs` | Fixed `oxygen_pa` per preset; no clocks; no inherited BIF (modern Earth gets no BIF iron) | Significantly reduced | High |
| Preservation ledger, children (supergene, placers) | `C:deposits/ledger.rs`, `children.rs` | Erosion tombstoning plus placers | Replaced (partial) | Medium |
| Placers in river channels; panning | `C:deposits/placer_channels.rs`, `J:ore/PlacerPanning.java` | Placer records only | Missing (in-game) | Medium |
| Gossan surface skin | `J:worldgen/GossanSkin.java` | `IronGossan` enum value never emitted | Missing | Medium |
| MVT regional brine flow; petroleum TTI | `C:deposits/regional.rs`, `C:deposits/petroleum.rs` | Darcy brine; EASY%Ro | Replaced | Low |
| Playability essentials, background scatter, vanilla ore claims | `C:deposits/playability.rs`, `anchor.rs`, `J:worldgen/BackgroundScatterFeature.java`, `J:ore/ClaimOresBiomeModifier.java` | Absent | Missing (needs a founder decision, see below) | High |
| Create Ore Excavation veins and Create Diesel Generators oil chunks from sites | `J:compat/coe/*`, `J:compat/cdg/*` | Absent | Missing | High |

## 6. Resolution: multi-LOD bake vs on-demand synthesis

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| L0, L1, L2, L3 ladder with streamed L3 tiles | `v1-archive:docs/deeptime-implementation-plan.md` §5.2, `C:surface/amplify/tiles.rs`, `v1-archive:crates/deeptime-format/src/tilepack.rs` | One macro mesh plus point synthesis | Replaced (trade-off: tiny RAM, 3.7 ms chunks, 2M+ block worlds, but no detail between the macro cell and the block) | Critical |
| Block-scale physics between the macro mesh and blocks | `C:surface/young.rs`, `C:surface/amplify.rs` | Mesoscale and SDF unwired (`program.rs:431`) | Stubbed / Unwired | Critical |
| 14-level LOD reducer and DH LOD | `J:farterrain/*`, `J:compat/dh/DhLodGenerator.java` | `M:deeptime-synth/src/v3/lod.rs` unused outside synth; legacy `fill_dh_lod` unreachable; Orbis uses only `surface_bounds` | Stubbed / Unwired | Medium |

## 7. Projections and world shapes

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Lambert cylindrical equal-area world | `v1-archive:crates/deeptime-format/src/projection.rs` | Cylindrical W x W/2 (`M:deeptime-synth/src/v3/projection.rs`) | Replaced | Low |
| Conformal cube world map (`conformal-n513`) and Moser equal-area simulation map | `v1-archive:crates/deeptime-format/src/cube_map.rs`, `.../data/cube-map-*.bin` | Equiangular gnomonic cross-net 4s x 3s | Replaced (simpler and exact; trade-off: mild shape and area distortion) | Low |
| Cube turn that pushes the 8 corners into ocean | `C:bake/cube_turn.rs` | SO(3) optimizer computed (`engine.rs:720`), but the Orbis attach passes identity and refuses rotated faces (`deeptime_attach.rs:364`) | Stubbed / Unwired | Medium |
| Rust, Java and JS projection parity fixture | `v1-archive:crates/deeptime-format/tests/data/projection_parity.json`, `J:worlddata/PortableMath.java` | Rust bit-exact only; no Java or JS twin | Significantly reduced | Low |
| Quincuncial | Researched and prototyped only (`v1-archive:docs/deeptime-design-decisions.md:274-312`) | Absent | Never shipped | None |
| Edge borders, wrap engine, Sable border, Create seams | `J:wrap/*`, `J:wrapengine/*`, `J:compat/sable/*`, `J:compat/create/wrap/*` | Moved to Orbis | Replaced (now owned by Orbis) | Low |

## 8. Minecraft, NeoForge and in-game integration

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| NeoForge mod, `GeologicChunkGenerator` on the vanilla router (features, aquifers, pack surface rules) | `J:worldgen/GeologicChunkGenerator.java`, `R:worldgen/noise_settings/planet.json` | No mod. `OrbisChunkGenerator` blits MNC1 frames; `buildSurface` and `applyCarvers` do nothing | Replaced (Orbis) | High |
| Strata pass, water pass, magma, lava flows, geothermal, sea cliffs, structure burial | `J:worldgen/StrataPass.java`, `MagmaPass.java`, `LavaFlowPass.java`, `GeothermalPass.java`, `SeaCliffPass.java`, `StructureBurialPass.java` | Absent | Missing | High |
| World presets and dimension | `R:worldgen/world_preset/planet_cube*.json`, `R:dimension_type/planet_overworld.json` | Orbis world type | Replaced | Low |
| Create-World UX (editor, customize, timelapse, globe, review, guidance), staging | `J:screen/*` (40 classes) | Prebaked worlds plus `scripts/play-orbis-deeptime.sh` | Missing | High |
| Dedicated server first-start bake, server config, share codes | `J:server/FirstStartGenerator.java`, `J:preset/ShareCode.java`, `C:share_code.rs` | Absent | Missing | Medium |
| Commands (`/deeptime probe`, `climate`, `sites`, `why`, `far`, `magma`, `geothermal`, `coe`, `cdg`) | `J:server/*Command*.java`, `J:server/*Probe.java` | Absent (Orbis has `/orbis debug deeptime status`) | Missing | Medium |
| Java climate and planet APIs (monthly temperature at block height, lat/lon, local frame) | `J:api/climate/*`, `J:api/planet/*` | No climate service in `services_v3.h`; `mic-climate` broken | Missing | High |
| Spawn candidates, F3 lat/lon line, DH curvature | `J:server/SpawnHandler.java`, `J:net/*`, `J:client/*` | Absent in deep-time | Missing | Low |
| Devmap mod (map screen, HUD minimap, teleport) | `v1-archive:devmap/` | Absent | Missing | Low |
| GameTests (45 classes), planet harness, smoke harness | `J:gametest/*`, `v1-archive:gametest-planet.sh`, `v1-archive:tools/planet/run_planet.py`, `v1-archive:tools/smoke/*` | Rust end-to-end tests (`M:deeptime-mc-plugin/tests/coupled_planet_e2e.rs`) plus Orbis verify scripts | Significantly reduced | High |

## 9. Viewer and workbench

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| Live workbench (editor, queue, pause, step, rewind, compare runs) | `v1-archive:crates/deeptime-cli/src/watch/*`, `v1-archive:crates/deeptime-viewer/assets/workbench.js` | Studio v3 jobs, time player, A/B diff, failure bundles (`M:deeptime-studio/src/v3/*`) | Replaced (comparable) | Low |
| Deposits overlay on the map | `v1-archive:crates/deeptime-cli/src/watch/deposits.rs`, `.../assets/deposits.js` | Anchored counts and probe only | Significantly reduced | Medium |
| Planet-scale depth slices and arbitrary-line cross-sections | `v1-archive:crates/deeptime-cli/src/watch/sections/*`, `v1-archive:crates/deeptime-viewer/src/section.rs` | DTVA slicer of one 16x16 chunk column | Significantly reduced | Medium |
| Final-world deep-zoom tiles | `v1-archive:crates/deeptime-tiles/src/lib.rs` | Absent | Missing | Low |
| 3D block preview from a headless MC server | `v1-archive:crates/deeptime-cli/src/watch/stage2.rs`, `v1-archive:tools/workbench/preview.py` | Absent | Missing | Medium |
| Region-file inspector and census | `v1-archive:crates/deeptime-inspect/*` | Absent | Missing | Medium |

## 10. CLI, presets, GPU and gates

| Feature | v1 evidence | v2 state | Status | Impact |
|---|---|---|---|---|
| deposit-audit, erosion-audit, strata-check, structure-sections, inspect-column, plate-check, margins, provinces, satellite, volcano-view and census, heightmap, world-map, hydro, lem, parity, dump-* | `v1-archive:crates/deeptime-cli/src/main.rs:47-703` | v3 has 11 subcommands (`M:deeptime-cli/src/v3/mod.rs:127-137`) plus legacy run, validate, dynamics, export, watch | Significantly reduced | Medium |
| Per-key `--set` overrides, stage iteration, memory cap and spill | `v1-archive:crates/deeptime-cli/src/main.rs:708-731`, `C:alloc.rs` | `fork` overrides only seed, CO2, duration and solar | Significantly reduced | Medium |
| JSON presets (16k and 32k quick and full) with the young, amplify, ruggedness and drama knobs | `v1-archive:crates/deeptime-core/presets/*.json` | Code recipes for Earth, Mars, Venus, Europa and Aether (`M:deeptime-core/src/v3/presets.rs`) | Replaced (more planets, no game-facing terrain knobs) | Medium |
| Synthetic test terrains (river, lake, delta, meander, fan) | `v1-archive:crates/deeptime-cli/src/main.rs:756-784` | Fixture planets | Significantly reduced | Low |
| GPU kernels (climate, L1 relink, amplifier, multigrid, slope failure) | `C:compute.rs`, `C:climate/gpu.rs`, `C:surface/amplify/gpu.rs` | Jacobi PCG solver, behind a feature, used only by `v3 bench` | Stubbed / Unwired | Low |
| Native variants and CPU probe | `v1-archive:crates/deeptime-cpuprobe` | Absent | Missing | Low |

## Choices that need a founder decision before anyone restores them

- **End-weighted steering** (`C:steering.rs`, from v1's 2026-10-05 decision). v2 D-04 removed in-run steering. It stays removed unless Ben decides otherwise.
- **Playability ore minimums per region** (`C:deposits/playability.rs`). This was v1's "Playability overrides" decision. It conflicts with the spirit of D-02 (pure emergence). Ben needs to decide.
- **Silent GPU-to-CPU fallback** (`C:compute.rs`). D-04 forbids it.

## Prioritized roadmap (highest leverage first)

1. **Make ore render.** Map `MINERAL_BODY_KIND` into the evaluator's ore shape with top and bottom depth, grade and material. Add a per-product block binding taken from `deposits.json` products. Extend `deeptime.sites` with type, grade, products and forming event. This is mostly wiring.
2. **Add a biome channel.** Emit `DecodedBiomes::Dense` from Köppen plus ground. Port v1's placement data and the Terralith table as Tier 3 data.
3. **Voxelize water and ice.** Lakes from `lake_depth_m`, ice from `ice_thickness_m`, rivers from `fluvial_descriptors` on a block-scale network (port `C:hydro/*`).
4. **Build an on-demand amplifier.** A cached, tiled, D-07-exact port of v1's young and amplify pipeline (Schott multi-scale erosion), conditioned on the macro incision fields, uplift age and erodibility. Attach it through the existing mesoscale and SDF hooks, and play at N of 128 or more.
5. **Render landform records** through the BVH as SDF or heightfield modifiers: volcanoes, craters, karst, reefs and the wonders.
6. **3D structure.** Evaluate `StructuralHistory` per block column, emit dips and contacts, keep metamorphic rocks, and blend strata laterally.
7. **Volcanic gameplay and the climate service** (unblocks `mic-climate`), then the province and planet APIs.
8. **Gameplay gates.** Port deposit-audit, biome census, water checks and strata-check, and add Orbis GameTests.
9. **Pack compat and UX.** COE, CDG, EV, the TerraBlender pack tables, the HANDOFF Track 1 mod, share codes, and wiring the SO(3) orientation into the Orbis attach.
