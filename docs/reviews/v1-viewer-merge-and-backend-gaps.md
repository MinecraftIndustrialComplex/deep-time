# v1 viewer merge into Studio v3, and the backend gaps it exposed

Date: 2026-12-01. Branch: `studio-v1-feature-merge`. Scope: Ben's review note that the Deep Time v1
viewer (`git show v1-archive:crates/deeptime-viewer/...`, served by the v1 `deeptime watch`
server in `v1-archive:crates/deeptime-cli/src/watch/`) was better than Studio v3
(`crates/deeptime-studio/src/v3/`). This note records what was merged, what could not be merged
and why, and separates missing backend architecture from UI polish that was only deferred.

Every number below was measured on the persisted `coupled-earth-n16-250myr` run at epoch 50 (N=16,
1,536 cells), served by this branch's `deeptime-cli v3 serve` on XiaServer.

## 1. What was merged

All new endpoints are `GET`, typed through `api_struct!`, published in `GET /api/v3/schema`, read
one immutable `ReadModel` snapshot in SI units, and go through the unchanged loopback-only server
(D-10: no CORS header, no external URL, same CSP). The client refuses to call anything the schema
does not publish, as before.

| v1 feature (v1 file) | Studio v3 now | Files | How to use it |
|---|---|---|---|
| Event ticker, kind filter (Alt-click solo, remembered), event card with "Caused by" / "Led to" (`workbench.js` lines 1822 to 1970) | Events tab: newest first, domain chips with counts, card with payload, causes, effects, full cause chain, "Turn the globe here", "Jump to epoch" | `ui/events.js`, `ui/app.js`, `api/geology.rs` `events` | Tab **Events**, or click an event marker |
| Event markers on the map that fade with age, glow when new, ring when selected (`workbench.js` lines 672 to 835) | Same, positioned events only; fade over 12 epochs | `ui/events.js` `EventMarkersOverlay` | Topbar **Events** toggle or key `m` |
| Timeline event histogram stacked by kind, sqrt height (`workbench.js` lines 1695 to 1822) | Histogram strip above the Time Player slider, stacked by event domain, current epoch outlined, honours the domain filter, click to jump | `ui/events.js` `epochHistogram`, `drawHistogram` | Always shown when the run has events |
| Deposit pins: one symbol per family, size by tonnage rank, legend with counts and toggles, hover card, footprint on hover, parent links, nudging (`deposits.js`) | Sites overlay for every anchored record: 12 mineral deposit kinds, 8 landform kinds, 7 wonder kinds, 2 structure kinds; v1 colours and shapes where the family is shared; "ended" toggle for tombstoned records | `ui/sites.js`, `api/geology.rs` `anchored` | Topbar **Sites** toggle or key `d`; legend top right |
| Site card with "Why here?" cause chain (`workbench.js` lines 1215 to 1260) | Site card: kind, status, birth and death, footprint, metrics, linked records and events, "Why here?" from the formation or source event, "Section through here" | `ui/sites.js` `siteCard` | Click a pin |
| Cross-section tool: click A then B, strata, bodies, water, legend highlight, range, stated stretch, hover readout (`sections.js`, `src/section.rs`) | Section tool along the shorter great circle in true metres: sea, lakes, ice, every surviving strata unit in its lithology colour, crystalline basement, lithospheric and asthenospheric mantle, core; Moho and LAB traces; plate boundary ticks; mineral lenses and nearby anchored records; four depth ranges; legend click to highlight; hover reads material, formation, age, peak P and T, thermal maturity | `ui/section_view.js`, `api/geology.rs` `section` | Key `s` or **Section** tool, click A then B; tab **Section**; **Large** widens the inspector |
| Rock at depth (`sections.js` lines 1 to 200, `/rock/slice.png`) | "rock at depth" selector: surface to 3,500 km below the local solid surface; strata, then basement to the Moho, then mantle and core | `api/geology.rs` `rock_at_depth`, `ui/app.js` `showRock` | Catalog panel, **rock at depth** |
| Curated, labelled categorical ramps and legends (`ramps.json`: Koppen Beck et al. 2018, USGS provinces, rock classes) | Named palettes replace hashed colours for `climate.koppen_class`, `structure.province_class`, `tectonics.boundary_class`, `surface.rock_id` and rock at depth; class legend with shares; hover names the class | `ui/legends.js`, `ui/viewport.js` | Automatic for those layers |
| Keyboard shortcuts and help sheet (`workbench.js` lines 2234 to 2420) | `?` sheet; Space, `<` `>`, `[` `]`, Home, End, Up, Down (layers), `g` `n` `e`, `o` spin, `p` plates, `r` relief, `m`, `d`, `s`, `f`, Esc | `ui/app.js` `onKey`, `SHORTCUTS` | Press `?` |
| Globe spin (`workbench.js` lines 1415 to 1545) | **Spin** button and key `o`; a drag stops it | `ui/viewport.js` `setSpin` | |
| Run tab (`workbench.js` lines 2127 to 2175) | Run tab: epoch, time, grid size and km per cell, radius, stored fields, materials, anchored records by kind (alive, ended, unborn), event kinds, planet id, job plan | `ui/app.js` `renderRunTab` | Tab **Run** |
| URL deep links (`#a=&b=&layer=&cmp=`) | Hash also keeps `events=1`, `sites=1`, `depth=`, `sec=lat0,lon0,lat1,lon1` | `ui/app.js` | Copy the URL |
| Named anchored kinds | `kind_0x00020001` and friends are now `volcano`, `mineral_body`, `canyon`, ...; the summary, probe provenance and the new endpoints share one table built from the producer crates' constants | `api/geology.rs` `anchored_kind` | |

New endpoints: `.../epochs/{epoch}/events`, `.../anchored`, `.../section?lat0&lon0&lat1&lon1[&n]`
(`n` documented as `2..=2048`, default 256, like the other documented parameter domains), and
`.../rock_at_depth?depth_m`. `EpochSummary` gained `radius_m`. Payload ids named in
`LINK_ROLES` are republished as hex `links`, because a JavaScript number cannot hold a 64-bit
`StableId` (the test uses an id above 2^53 to prove it).

Every existing capability is unchanged: the 58 layers, clamped bicubic relief and crisp z = 0
shorelines, the Plates overlay (`plates=1`), per-planet limbs, the Time Player, + New Run, A/B
Diff, Probe, the DTVA 3D slicer, failures.

Tests: `crates/deeptime-studio/src/v3/tests.rs` adds `anchored_kinds_name_every_producer_kind`,
`events_endpoint_publishes_the_causal_log_with_exact_ids_and_effects`,
`anchored_endpoint_names_kinds_links_provenance_and_reports_status`,
`section_cuts_strata_interior_and_lenses_along_the_great_circle`,
`rock_at_depth_walks_strata_then_basement_then_the_interior`,
`schema_publishes_the_merged_v1_endpoints`, and the node harness
`js_merged_v1_features_drive_the_new_endpoints_and_panels` (client calls, cause chain,
histogram, markers, symbols, rank sizes, legend, hit tests, site and event cards, section
geometry and rendering, palettes, viewport palette and overlay API) on a fixture that carries the
coupled producers' own kinds (`0x0005_0001` mineral body, `0x0002_0001` volcano).

## 2. v1 features that need backend architecture v2 does not have

Each item names the v1 source, the v1 data behind it, what v2 lacks today, and the change that
would supply it. These are not UI work: the data does not exist in a v2 `ReadModel` or Studio API.

### 2.1 Ore, intrusive contacts and dip domains never reach voxels in real runs (most severe)
- **v1:** sections and column inspect painted bodies (`section.rs` `body_class`, first body in id
  order wins) from `deeptime_format::bodies::Body` with SDF zones.
- **v2 today:** the synth evaluator renders only the fixture vocabulary
  `ANCHORED_KIND_ORE_DEPOSIT = 0x0001_0001`, `DIP_DOMAIN = 0x0001_0002`,
  `INTRUSIVE_CONTACT = 0x0001_0003` (`deeptime-synth/src/v3/evaluator.rs` lines 18 to 27 and
  517 to 523). `deeptime-core` emits mineral bodies as `MINERAL_BODY_KIND = 0x0005_0001` with a
  `Lens { host_formation_id, offset_m, thickness_m }` payload, and emits no dip domains or
  intrusive contacts. The evaluator skips every `0x0005_0001` record, so on
  `coupled-earth-n16-250myr` epoch 50 none of the 227 mineral bodies (54 alive) can make a probe
  column report `ore` or `contact` (a probe there returned `ore: null, contact: null,
  dip_offset_m: 0`), and no ore voxel can reach the 3D slicer or Minecraft.
- **Needed:** one anchored vocabulary. Either the evaluator learns `0x0005_0001` lenses (depth
  from the host formation, exactly what `api/geology.rs` `lens_depths` now computes for the
  section) or core emits the `0x0001_xxxx` shapes. Core must also produce dip domains and
  intrusive contacts from its structure stage.

### 2.2 No 3D bodies: plutons, aureoles, gossans, lithocaps, reservoirs, blankets
- **v1:** `bodies/bodies.dtb` bodies with `role`, `shape`, `axes`, `yaw`, `zones[{name,
  rock_class, d, v}]`, `drawn_scale`, drawn per role in sections (`sections.js`) and as plan and
  section SVGs per site (`viewer.js`).
- **v2 today:** a mineral body is a 1D lens inside one strata unit (offset and thickness only);
  there is no body geometry, no zoning, no host alteration halo.
- **Needed:** a body record (SDF or parametric ellipsoid with zones) in `deeptime-minerals`,
  exported as an anchored payload, and evaluated by `MaterialEvaluator::crust_host`.

### 2.3 Deposit products, grades and the mineral-system scores
- **v1:** `sites[].products[{material, grade, tonnage_t, role}]` and the forming event's
  `favourability`, `score_source`, `score_driver`, `score_pathway`, `score_trap`, `score_host`,
  `score_clock`, `limiting`, `rank` (site card in `viewer.js`).
- **v2 today:** `DepositState` has `kind`, `original_tonnage_kg`, `irreversible_eroded_kg`,
  `parent_deposit_id` and `MineralProvenance` (role ids and a preservation note). No commodity,
  no grade, no score. The site card shows tonnage and provenance only.
- **Needed:** commodity and grade per deposit kind in `deeptime-minerals` (data-driven, from
  `data/earthlike/`), and the scorecard terms recorded on the formation event payload.

### 2.4 Deposit census report
- **v1:** `report.js` `DT_REPORT.deposits` census per deposit type (target, expected survivors,
  preserved share, expected formed, formed, tracts, permissive km2, mean F, buried, truncated,
  eroded, too deep, children, guaranteed, dropped) from the deposit stage's notes.
- **v2 today:** no per-type census is stored; only individual records survive.
- **Needed:** a census record per epoch from the minerals stage (a `ReadModel` side table or a
  `cli_reports` artifact the Studio store can read), then a Studio endpoint.

### 2.5 Tectonic boundary events have no position
- **v1:** `rift_onset`, `collision`, `subduction_onset`, `ridge_birth` carried `place` and were
  drawn on the map and globe.
- **v2 today:** 1,810 of 2,992 events carry `pos_unit: null`, including every
  `tectonics.boundary_born.*` and `tectonics.boundary_ended.*` event (1,157), all 603
  `tectonics.segment_identity` and all 50 `mantle.thermal_epoch`. They appear in the Events tab
  and the histogram but cannot be placed on the map.
- **Needed:** `SegmentTracker::assign` (`deeptime-core/src/v3/state.rs`) records the segment's
  centroid (and ideally its polyline) on the event.

### 2.6 Volcanoes, impact craters and dune ergs cannot answer "Why here?"
- **v1:** every site carried `forming_event`.
- **v2 today:** 197 volcano, 115 impact crater and 20 dune erg records have no
  `formation_event` or `source_event` (their payloads lack `landform_observation`), although
  the matching `landforms.arc_volcano_formed`, `landforms.hotspot_shield_formed`,
  `landforms.impact` and `landforms.dune_erg_formed` events exist. Every other kind links
  correctly (585 formation links and 227 source links, all resolving in the log).
- **Needed:** `features.rs` passes a `LandformObservation` to `upsert` for those three kinds.

### 2.7 No plate identity or plate motion field
- **v1:** the `plates` layer (plate id per cell), `regime` (10 codes incl. back-arc and hotspot)
  and per-plate motion.
- **v2 today:** `deeptime-tectonics` holds `plate_of_cell: Vec<u16>` and per-plate
  `omega_rad_s` internally (`provider.rs` lines 648 to 727) but the export publishes only
  `tectonics.boundary_class` and `tectonics.speed_m_s`. Plates cannot be coloured, and velocity
  arrows cannot be drawn.
- **Needed:** export `tectonics.plate_id` and the Euler pole table (a small side table or
  per-cell `tectonics.velocity_east_m_s` and `tectonics.velocity_north_m_s`).

### 2.8 Final world zoomable map (block-level tiles)
- **v1:** `worldmap.js` over `GET /api/runs/<id>/tiles/<layer>/<z>/<x>/<y>.png` from the
  `deeptime-tiles` bake (`BakeMap`, L3 terrain grid with detail noise, L1 climate, L2 rock and
  ice, `rivers.dtrv`), max zoom one block per pixel, plus `world/sample?x&z`.
- **v2 today:** dense planes exist only at `face_res` (N=16: 1,536 cells, about 625 km per cell;
  N=32: about 313 km). Below that, only the evaluator's on-demand 16 x 16 chunk compile (slice)
  exists. There is no bake, no tile pyramid, no tile cache.
- **Needed:** a v2 tile service that samples `MaterialEvaluator` surface bounds per block into a
  cached pyramid (new crate or Studio module), plus higher-resolution inputs (see 2.9).

### 2.9 Resolution: what a v2 map or section can resolve
- **v1:** bundle layers up to 1,024 value columns and 2,048 px images at block scale.
- **v2 today:** a 13,933 km section of the reference run samples 256 columns but crosses only
  34 distinct cells. Every map, section and rock-at-depth view is limited by `face_res`, not by
  the UI. This is the core of Ben's resolution question.
- **Needed:** runs at N >= 64, or a mesoscale detail field exported with the snapshot. The
  evaluator's mesoscale noise is not data and cannot fill this gap.

### 2.10 River network and lake kinds
- **v1:** "Rivers & lakes" with river polylines (`rivers.dtrv` chains), discharge on a log ramp,
  and lake kinds (lake, frozen lake, salt flat) as ramp `keys`.
- **v2 today:** per-cell `hydrology.discharge_m3_s`, `hydrology.lake_depth_m`,
  `hydrology.evaporite_m` only; no channel network or lake polygons.
- **Needed:** the hydrology stage exports a drainage graph (cell to downstream cell, or river
  chains) so rivers can be drawn as lines and carried into tiles.

### 2.11 Satellite land-cover classes
- **v1:** the satellite ramp named 18 classes in groups (Land, Snow and ice, Sea), and hover said
  "looks like Boreal forest".
- **v2 today:** `climate.satellite_rgb` is packed sRGB only; no class code is stored.
- **Needed:** a categorical land-cover or biome field beside the RGB plane.

### 2.12 Column structural history
- **v1:** column inspect listed `structure_events` (fold, fault, intrusion with age, uplift,
  amplitude, throw, heave) and `landforms` with their fate.
- **v2 today:** strata units keep peak P and T and thermal maturity, and the probe gives
  anchored records and causal events near the column, but no per-column deformation history.
- **Needed:** a structural history export from `deeptime-structure` (`StructuralHistory` exists
  internally) keyed by cell or formation.

### 2.13 Live stream, progress and queue
- **v1:** SSE `api/runs/<id>/stream` (`hello`, `frame`, `events`, `progress` with permille and
  peak bytes, `status`, `bye`), a queue with positions, ETA, memory cap.
- **v2 today:** the launcher reports `committed_epochs` only; Studio polls every 1.2 s. No
  sub-epoch progress, no ETA, no memory telemetry, no queue.
- **Needed:** the CLI child writes a progress record (stage, permille, peak RSS) that
  `ChildRunLauncher` reads.

### 2.14 New-run editor depth, estimates and share codes
- **v1:** 275 editor fields in 18 sections (`editor_fields.json`), preset families, start
  configurations, log-scale length, memory cap, `POST api/preset` estimate (peak bytes, time per
  stage), problems, `DT1.` share codes and decode.
- **v2 today:** `LaunchJobRequest` has 8 fields and `deeptime-cli v3 run` takes preset, seed,
  face_res, duration, dt, finisher steps and threads. `PlanetSpec` has 14 physical parameters and
  extension channels that no CLI flag or Studio request can set. There is no estimator and no
  share code.
- **Needed:** `v3 run --spec-json` (or field overrides), a cost estimator in core, a typed
  override object in `LaunchJobRequest`, and a share-code encoding of the resolved spec.

### 2.15 Stop, continue and fork from Studio
- **v1:** "Stop / continue" (`POST api/runs/<id>/resume {stop_myr}`) from epoch checkpoints.
- **v2 today:** the CLI already supports `--stop-after`, `--resume` and `v3 fork --co2-ppm`, but
  the Studio jobs API does not expose them. This is a Studio backend gap, not a core gap.
- **Needed:** `POST /api/v3/jobs` variants for resume and fork.

### 2.16 Stage-2 3D area preview and the Mac preview runner
- **v1:** `POST api/preview` and `GET api/inspect` drove `tools/workbench/preview.py` (headless
  Minecraft server) for 256 x 256 block previews.
- **v2 today:** one chunk at a time through the DTVA slicer; no area export, no preview runner.
- **Needed:** a multi-chunk DTVA area endpoint, or an Orbis-side preview job.

## 3. UI-only polish deferred (the data exists)

- **Split and side-by-side compare** (`workbench.js` lines 407 to 670): two runs or epochs on one
  map with a divider. Studio has A/B Diff on the same planes.
- **TV mode** (`?tv`, lines 2186 to 2235).
- **Phone layout, toasts, tooltips with key hints.**
- **Grid toggle** (graticule and seam on or off).
- **Rivers & lakes derived view** from `hydrology.discharge_m3_s`, `lake_depth_m`,
  `evaporite_m` and `climate.mean_temp_k`, at cell resolution.
- **Event extents and magnitude:** v2 events have point positions and typed payloads, and a card
  could format known payload keys per kind more richly.
- **Static offline bundle** (`index.html` plus `bundle.js` from `file://`) and the bench page.
- **v1 amplify before and after view** (`report.amplify`) has no v2 counterpart to show.

## 4. Verification

Run on XiaServer with `CARGO_TARGET_DIR=/tmp/dt-studio-v1merge` and node v22 on `PATH` (the
laptop was serving a live Minecraft session): `node --check` on every `ui/*.js`,
`cargo fmt --check`, `cargo clippy -p deeptime-studio --all-targets -- -D warnings`,
`cargo nextest run -p deeptime-studio`: 31 run, 31 passed, 0 skipped, 0 "node not on PATH"
messages, so all four JS harnesses (client, render, cubic, merged) executed. The page was also
loaded in headless Chromium against the six persisted runs (Events, Sites, Section, Koppen and
rock at 2 km views): no console errors.

## 5. Wave 2A: the Wave 1 exports in Studio v3

Branch `w2a-studio-full-wiring-tiles`. What each Wave 1 export now drives, and where.

| Gap | Studio v3 now | Files | How to use it |
|---|---|---|---|
| 2.7 plate identity and motion | `tectonics.plate_id` palette (one crisp colour per persistent label, hover "Plate #N", never blended); plate motion arrows from `tectonics.velocity_east_m_s` / `velocity_north_m_s` on a zoom-following, spherically regular grid, length by cm/yr with the scale in the Plates legend, on globe, net and equirect | `ui/legends.js`, `ui/plates.js` `PlateMotionOverlay` | Layer **Plate Identity** (field layers); **Plates** toggle, its **motion** box or key `v`; hash `pv=0` hides arrows |
| 2.10 river network and lake kinds | Channels along `hydrology.downstream_cell`, width and brightness on the log `discharge_m3_s` ramp; lake, frozen lake and salt flat cells; hover names them | `ui/rivers.js` | Topbar **Rivers** or key `h`; hash `rivers=1` |
| 2.3 products, grades, scores | Site card: primary commodity, grade in its published unit, product table, scorecard bars with the limiting term, body shape, size, strike, dip and zones, depth | `ui/sites.js` | Click a mineral pin |
| 2.2 3D bodies | Section endpoint cuts Wave 1B bodies (ellipsoid, strike, dip, radial, vertical and cap zones) and intrusive contacts (pluton and aureole) into outlines in true metres (`SectionFeatureDto.zones`, `SectionZoneDto`); dip domains carry their apparent dip. The section draws them zone by zone and states how much small bodies were widened | `api/geology.rs`, `ui/section_view.js` | Section tool |
| 2.4 deposit census | `GET .../epochs/{epoch}/census` (`CensusResponse`) from the latest `mineral.deposit_census` event plus the totals history; **Census** tab | `api/geology.rs`, `ui/census.js` | Tab **Census**; click a kind to show only it on the map |
| 2.11 land-cover classes | `climate.land_cover_class` palette with v1's 18 named classes and colours; over true colour the cursor adds "looks like ..." | `ui/legends.js`, `ui/app.js` | Layer **Land Cover**, or hover the satellite layer |
| 2.12 column structural history | `ProbeResponse.structure`: fold amplitude, fault throw, deformation events, and the dip domains and intrusive contacts covering the column | `api.rs`, `api/geology.rs`, `ui/slicer_view.js` | Probe any column |
| 2.8 zoomable map | `GET .../epochs/{epoch}/tiles/{layer}/{z}/{x}/{y}.png` (terrain, rock, elevation, water; z `0..=8`, WorldCRS84Quad; z = 8 is one block per pixel of a 131072-block cylinder) rendered from `MaterialEvaluator` base columns, with a byte-bounded LRU tile cache (`v3 serve --tile-cache-mb`, default 64 MiB); **World Map** view with pan, zoom about the cursor, parent placeholders and click to probe | `api/tiles.rs`, `store.rs`, `ui/worldmap.js` | **World Map** button or key `w`; hash `view=worldmap&wm=z,lat,lon,layer` |
| 2.14, 2.15 overrides that resume and fork | `RunRecipe.spec_overrides` carries spec and body overrides, `RunRecipe::build` applies them (`deeptime-core/src/v3/overrides.rs`), so overridden runs resume and fork as the same planet; the estimator has a measured N=64 point | `presets.rs`, `spec.rs`, `jobs.rs`, CLI `run.rs` / `fork.rs` | Resume, Continue and Fork in the Run tab |

Every stored plane that no catalog layer reads is listed in the layer catalog as a field layer
(`field:<name>`), so plate identity, velocities, drainage, structure and land cover are
selectable without a new catalog entry.
