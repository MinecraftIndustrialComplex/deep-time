# Deep Time V2 Science Spec 04: Volcanoes, Impacts, Karst, Granite Monoliths, Sandstone and Dune Landforms, Glaciers and Fjords, Coral Reefs

Status: research specification, Agent #4 of the Deep Physics Research set, written 2026-11-29.
Audience: the engineer who will implement `deeptime-core` (grid solvers, registries) and `deeptime-synth`
(local 3D synthesis) for these landforms. No Rust was changed to produce this file.

Companion documents: `docs/ARCHITECTURE.md` (V2 crate tiers, cubed-sphere mesh, `SiteRegistry`, `EventLog`,
`deeptime-synth` 512 x 512 local synthesis) and `docs/HANDOFF.md`. V1 evidence was read from git tag
`v1.0-archive`: `docs/science/volcanoes-and-magma.md`, `impacts.md`, `glacial-landforms.md` (a stub that
carries the Ohmura flag), `geothermal-features.md` and `round-features.md` (neither holds material for these
regimes beyond projection notes), plus V1's `bibliography.md` for DOIs.

## 0. How to read this file

**Units.** SI throughout: metres, seconds, kilograms, pascals, kelvin. Geological rates are written in the unit
that makes them readable and the SI conversion is given: `1 m/Myr = 1 mm/kyr = 3.17e-14 m/s`. Temperatures in
degrees Celsius are written `degC`; every formula that needs kelvin says so. Time `yr`, `kyr`, `Myr`.

**Two kinds of tag.**

1. *Citation tags* (section 6, and where a reference key is used in the text):
   - `verified-web`: the bibliographic record (authors, year, venue, DOI where one exists) was confirmed this
     session against Crossref, OpenAlex or the publisher or archive page. This does **not** mean the full text was
     read. Where a number comes from the paper it is marked in the provenance column.
   - `from-v1-bib`: taken from V1's `bibliography.md` (which carries a DOI or a stage-2 reading note) and not
     re-confirmed here. Several V1 entries are `verified-web` as well; the stronger tag wins.
   - `needs-doi-check`: the work exists to the author's knowledge but no DOI or record was confirmed. Do not
     paste a DOI for these without checking. No DOI in this file was invented.
2. *Provenance tags* on numbers and equations (column "Prov" in the tables):
   - `read`: V1 stage 2 read the source text for this value (recorded in V1's ledger).
   - `web`: confirmed from a search summary or abstract page this session; the paper's full text was not opened.
   - `derived`: derived in this file from first principles or from other tabled values; the derivation is shown.
   - `design`: a game or engine choice with no Earth counterpart. Tunable. Never present these as measured.
   - `calib`: a plausible literature-consistent value that must be calibrated against data before it is trusted.

**Design bar** (from the project rules): simple, scales to a full cubed-sphere run in minutes, generalises
across planets (any `g`, any climate, stagnant or mobile lid). Where a formula depends on Earth-only constants
the spec says so and gives the planetary scaling.

**What is registry, field or descriptor** is decided per feature in section 3. The short version: things that
are born, ride a plate and die (volcanoes, craters, reef-capped edifices) are registry entries; things that are a
continuous function of climate and lithology (ELA, karst dissolution, dune regime, reef habitat) are grid fields;
the shape of the landform inside a 512 x 512 patch is a descriptor that `deeptime-synth` turns into a signed
distance function (SDF) or height function on demand.

---

## 1. Scope and Landform Catalog

Seven regimes, 38 landforms. "Rep" is the representation chosen in section 3: **R** registry, **G** grid field,
**S** local SDF/height synthesis descriptor (a feature can use several).

### 1.1 Regime A: Volcanoes as tracked landforms

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| A1 | Arc stratovolcano with summit crater | Fuji, Rainier, Cotopaxi, Merapi | subduction flux, spacing along volcanic front, crust thickness, age | R, S |
| A2 | Radially gullied older flanks | Kilimanjaro-type dissected cones, Cascades | age-dependent erosion share, climate runoff | S (age from R) |
| A3 | Caldera (silicic collapse) | Crater Lake, Long Valley, Yellowstone | chamber size, eruption volume, crust thickness | R, S |
| A4 | Hotspot shield volcano | Mauna Loa, Olympus Mons (other planets) | plume flux, plate speed, `g` ceiling | R, S |
| A5 | Island or seamount chain (age progressive) | Hawaii-Emperor | plate velocity over fixed plume | R |
| A6 | Flexural moat and drowned seamount or guyot | Hawaiian Deep, Emperor seamounts | plate elastic thickness, thermal subsidence | G (moat), R (state) |
| A7 | Large igneous province flood basalt plateau | Deccan, Columbia River | plume head, rifting | R, S |
| A8 | Columnar basalt jointing | Giant's Causeway, Fingal's Cave, Studlagil, Devils Postpile | flow thickness, cooling-front speed | S |
| A9 | Lava tube cave | Kazumura Cave (Hawaii), Jeju tubes | pahoehoe flow field, gentle slope, sustained supply | S (R for named long systems) |

### 1.2 Regime B: Impact cratering

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| B1 | Simple bowl crater | Meteor Crater (1.2 km), Barringer-type | impactor size, `g`, target | R, S |
| B2 | Complex crater with flat floor and central peak | Ries (24 km), Haughton | `g`-scaled transition `D_c` | R, S |
| B3 | Peak-ring basin | Chicxulub (about 180 km), Schrodinger (Moon) | basin-scale impacts | R, S |
| B4 | Melt sheet and breccia lens | Sudbury, Manicouagan | impact energy | R (state), strata |
| B5 | Ejecta blanket | lunar and Martian craters | `D_tc`, distance | S |
| B6 | Eroded, buried or exhumed crater (erasure state) | Gosses Bluff roots, Vredefort | lid regime, erosion, burial, subduction | R (state) |

### 1.3 Regime C: Carbonate karst

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| C1 | Tower karst (fenglin) | Guilin, Yangshuo, Ha Long Bay (drowned) | warm humid, thick pure limestone, stable base level | G, S |
| C2 | Cockpit and cone karst (fengcong) | Jamaica Cockpit Country, South China | warm humid, uplift, steep head | G, S |
| C3 | Doline and uvala karst | Dinaric "classical Karst", Kentucky | temperate humid | G, S |
| C4 | Limestone pavement (clints and grikes) | Malham, Burren | glacially stripped carbonate, temperate | G, S |
| C5 | Multi-level phreatic cave network | Mammoth, Yucatan, Bahamas blue holes | sea-level history, mixing corrosion | G, S |
| C6 | Cenote (collapse doline over flooded cave) | Yucatan cenotes, Chicxulub cenote ring | young porous platform, shallow water table | R (named), S |
| C7 | Drowned karst (Ha Long type) and atoll lagoon | Ha Long Bay, Bikini lagoon | transgression, lowstand dissolution | G, S |

### 1.4 Regime D: Exhumed granite batholiths and exfoliation monoliths

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| D1 | Exfoliation dome with sheeting joints | Half Dome, Sugarloaf (Rio), Enchanted Rock | surface-parallel compression x curvature, unroofing | G (susceptibility), S |
| D2 | Glacially quarried vertical-wall monolith | Half Dome face, El Capitan, Torres del Paine horns | joint spacing, ice flux | S |
| D3 | Hanging valley beside a trunk trough | Yosemite Falls, Bridalveil | tributary vs trunk ice flux | S |

### 1.5 Regime E: Sandstone pillars and aeolian landforms

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| E1 | Joint-controlled quartz-sandstone pillar forest | Zhangjiajie / Wulingyuan, Elbe Sandstone | vertical joint spacing, bed thickness, humid climate | G (susceptibility), S |
| E2 | Mesa, butte and caprock bench in flat strata | Colorado Plateau | dip, erodibility contrast | S (from V2 strata) |
| E3 | Sand sea (erg) with barchan, transverse, linear and star dunes | Rub' al Khali, Grand Erg Oriental, Namib | wind regime, sand supply, aridity | G, S |
| E4 | Megadune (draa) | Badain Jaran (to about 460 m), Namib star dunes | boundary-layer depth, long timescales | G, S |

### 1.6 Regime F: Glaciers, ELA, fjords

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| F1 | Equilibrium-line altitude surface and glaciation mask | everywhere | snowfall, melt (degree-days), sublimation | G |
| F2 | U-shaped trough | Yosemite, Lauterbrunnen | ice flux x time, rock strength | G, S |
| F3 | Cirque, arete, horn | Matterhorn, Lake District | ELA-pinned headwall retreat | G, S |
| F4 | Fjord (drowned overdeepened trough) | Sognefjord (1,308 m deep), Patagonian fjords, Milford Sound | ice thickness, topographic steering, sea level | G, R (named) |
| F5 | Till, moraine, diamictite (not specced here, see V1 glacial stub) | | | G |

### 1.7 Regime G: Biogenic reefs

| # | Landform | Earth exemplars | Primary controls | Rep |
|---|---|---|---|---|
| G1 | Fringing reef | Hawaii, Reunion | SST, Omega_arag, light, turbidity | G |
| G2 | Barrier reef | Great Barrier Reef, Belize, Tahiti | island subsidence vs accretion, glacial sea level | G, R |
| G3 | Atoll with turquoise lagoon | Bikini, Maldives, Aitutaki | subsidence, lowstand lagoon dissolution | R, S |
| G4 | Drowned reef and guyot | Hawaiian Emperor guyots | give-up: subsidence beyond accretion, cold or turbid water | R |

---
## 2. Governing Equations, Thresholds and Calibration Hooks (SI)

Each regime gives: inputs from other V2 solvers, equations, threshold logic, outputs. Symbols are local to the
regime. `g` is surface gravity (m/s^2), `rho` densities (kg/m^3). A line tagged `[ZZ]` cites a key from section 6.

Cross-regime couplings are collected in 2.8 so no solver needs to guess who feeds whom.

### 2.1 Regime A: Volcanoes as tracked landforms

**Inputs** (from V1-successor V2 solvers): arc flags and convergence rate from `lithosphere.rs`; hotspot
positions and plume strength from `mantle.rs`; crust thickness `h_c`, plate age `a`, effective elastic thickness
`T_e`; climate runoff for gullying; sea level.

#### A.1 Arc stratovolcano (A1, A2, A3)

*Placement.* On the volcanic front (the line of arc cells above slab depth of order 100 km) volcanoes are born as a
marked point process. V1 used a least spacing with a uniform random factor and recorded that the cited paper says
spacing is Gamma distributed, i.e. close to random [BremondDArs1995, abstract only] and that large Cascade centres
stand 27 to 42 km apart on average [Hildreth2007, V1 read, tables 4 and 10]. V2 rule: spacing along the front
`s ~ Gamma(k = 2, mean = s_bar)` with `s_bar = 40 km` (`design`, inside the 27 to 87 km range V1 read), a hard
minimum `s_min = 6 km` so two edifices never merge below the grid, and birth probability per step proportional to
an arc flux `F in [0,1]`:

```
F = clamp(v_conv / v_ref, 0, 1) * f_crust      v_ref = 80 mm/yr (V1, uncited: design)
                                               f_crust = 0.7 on oceanic crust (V1 design)
```

`F` has no published form; it is carried over as a documented design variable. A volcano is born only if
`F >= F_min = 0.25` (V1 design).

*Size.* Earth's measured composite-volcano population [Grosse2014, V1 read]:

| Quantity | Median | Mean | Spread | Prov |
|---|---|---|---|---|
| Height above base `H` | 1.02 km | 1.13 km | s.d. 0.55 km, range 0.17 to 4.57 km (512 subaerial stratovolcanoes) | read |
| Basal width `W_b` | 7.9 km | | range 2 to 66 km | read |
| `H / W_b` | 0.13 | | range 0.02 to 0.30; 0.11 or less when `W_b > 20` km | read |
| Mean flank slope | 17.7 deg | | steepest average 27.7 deg at 0.79 of `H` (medians) | read |
| Summit crater width / depth | 2.2 km / 240 m | | crater width 0.6 to 11 km, depth under 100 to 860 m, depth/width 0.01 to 0.29 | read |

Sample `H` log-normally. The lognormal that reproduces the mean 1.13 km and s.d. 0.55 km is
`sigma_ln = sqrt(ln(1 + (0.55/1.13)^2)) = 0.461`, `mu_ln = ln(1.13) - sigma_ln^2 / 2`, whose median is 1.02 km
(`derived`, matches the published median). Truncate to `[0.17, 4.6] km`; scale the upper cap by the gravity law in
A.2. **Do not** reuse V1's uniform 0.6 to 2.0 km draw: it was a calibrated patch (V1 stood cones at about 1.5 times
Earth's height before 2026-10-02, VOL-019) and has the wrong shape. `W_b = H / s_HW` with
`s_HW` lognormal (median 0.13, 5th to 95th percentile 0.07 to 0.22, `calib` from the published range).

*Profile.* Karatson et al. 2010 find stratovolcano edifices share a "regular" concave-up flank profile
[Karatson2010; profile functional form not re-read here, `calib`]. Spec profile for the SDF, with `rho = r / R_b`:

```
z_cone(rho) = H * (1 - rho)^p          p = 1.5   (V1 VOL-016, design)  ; steepest slope p H / R_b at the summit
```

Check against the Earth benchmark: `H = 1.02 km`, `W_b = 7.9 km` gives `R_b = 3.95 km` and a summit slope
`atan(1.5 * 1.02 / 3.95) = 21 deg`, a mean slope `atan(0.8 * 1.02 / 3.95) = 11.7 deg` (below Earth's 17.7 deg mean
flank slope, so `p` may be raised toward 2 for small cones; `calib`). Grosse also finds slope peaks lower down, at
0.79 of the height, because the summit is truncated by the crater; the crater below fixes that.

*Summit crater.* `R_c = max(0.3 km, 0.12 R_b)` capped so that `R_c <= 0.4 R_b`; depth
`d_c = min(240 m, 0.37 H)` (the 0.37 cap is Pike and Clow's crater-depth to cone-height limit, V1 read
[PikeClow1981]); floor flat, wall slope up to 35 deg.

*Caldera.* A silicic centre (`h_c >= 42 km` felsic crust in V1, `design`) can collapse. Analogue models show collapse
needs a roof thin relative to the chamber, with aspect ratio `T_roof / D_chamber` of order 1 or less
[Roche2000, Acocella2007, Cole2005]; the caldera diameter tracks the chamber diameter, and ring faults make a
flat floor with steep walls. Earth sizes (V1 read): Crater Lake 8 x 10 km, Long Valley 16 x 32 km, Yellowstone
45 x 85 km with three caldera-forming eruptions at 2.1, 1.3 and 0.64 Ma [Christiansen2001]. Spec:

```
D_cal ~ lognormal(median 10 km, range 3 to 80 km)  limited by  D_cal <= 0.6 * W_b for a cone,  <= 85 km for a hotspot centre
d_cal = min(0.5 H, 400 m + 0.05 * R_cal)           (V1 VOL-030, uncited: design)
P_cal per Myr: 0.04 (cone), 1.0 (continental hotspot centre; V1 decision 2026-10-02, Yellowstone repose 0.66 to 0.8 Myr)
```

After collapse a tuff sheet carries about half the removed volume, thinning outward (V1 VOL-046, `design`).

*Gullying (A2).* O'Hara et al. 2024 (Earth Surface Dynamics, DEM study of volcanic edifices of known age,
V1 read Fig. 4h, sections 4.1 and 4.3 [OHara2024]) give the eroded share of the edifice volume as a function of age
`t` (years):

```
f_er(t) = clamp( 5.36 * log10(t) - 1.56 , 5 , 40 )   [percent of cone volume]
```

Evaluated: 14.5 % at 1 kyr, 19.9 % at 10 kyr, 25.2 % at 100 kyr, 30.6 % at 1 Myr, 36.0 % at 10 Myr, 41.3 % at
100 Myr (cap 40). *Trap:* V1's prose says "30 to 40 % at 10 to 100 kyr"; its own formula gives 20 to 25 % there,
and 30 % only near 1 Myr. Use the formula. Age is the log-mean of time since first and last activity:
`t = 10^((log10 t_first + log10 t_last) / 2)`; an active cone last erupted 1 kyr ago (V1, `design`).

Morphology to reproduce (O'Hara, read): upper 30 % of the height is not gullied (summit region); young cones have
many narrow V-cuts between rounded ribs (V1 used 16 basins, drainage density about 1 km^-1), old cones fewer, wider
valleys between sharp divides (8 basins, about 0.5 km^-1), with width angle 20 deg at 10 % eroded to 50 deg at
35 %. SDF recipe, polar around the vent, `theta` azimuth:

```
depth(rho, theta) = A(t) * w(rho) * c_N(theta)
w(rho)   = smoothstep(0.70, 0.55, rho_h)   where rho_h = (z / H)  fraction of height ; zero above 0.70 H, full below 0.55 H
c_N      = (1 - |2 * frac(N theta / 2 pi) - 1|)^q      N = 16 (young) to 8 (old); q = 1.5 (young) to 0.7 (old)
A(t)     solved so that  integral(depth dA) = f_er(t) * V_cone     (one 1-D root find per volcano, cached in the registry)
```

Dead cones fade as `exp(-t_dead / 5 Myr)` (V1 `design`; in V2 prefer driving the fade from the regional erosion
rate so wet climates erase edifices faster). Karatson et al. 2012 give erosion rates and patterns for Andean
stratovolcanoes from SRTM [Karatson2012]; use them to calibrate the runoff dependence once the numbers are read
(not read in this session).

#### A.2 Hotspot shield volcano and island chain (A4, A5, A6)

*Shield profile* (V1 VOL-017, design): `z(rho) = H_sh * (1 - rho^2)^1.5`, steepest slope `1.5 H_sh / R_sh` at
`rho = 0.71`. Mauna Loa stands about 9 km above its seafloor base (4.17 km subaerial, 5 km submarine flank) and
presses the seafloor down by about another 8 km [USGS Mauna Loa page, V1 read]; subaerial shield flanks average
8.1 deg (median of 89) and lava flows dip 2 to 10 deg [Grosse2014, ClagueSherrod2014, V1 read]. Radius for the
strongest plume about 80 km; V1 used `R_sh = 40 km * (H / 6.5 km)^0.8` before widening (design).

*Height cap scales as 1/g.* Mauna Loa's 9 km relative to its base times `g_E / g_Mars` is
`9 * 9.81 / 3.71 = 23.8 km`, close to Olympus Mons' roughly 22 km (value from general knowledge, `needs-doi-check`).
Spec: `H_max = 9 km * (9.81 / g) * (sigma_ref ratio)`, with the strength ratio 1 on Earth-like crust; use for every
planet so shield and edifice heights are `g`-aware (`derived`, consistent with the one cross-planet datum).

*Growth.* Principal shield growth lasts 1 to 2 Myr [ClagueSherrod2014, read, via abstract: "principal growth in the
first 1 to 2 Myr"]. `dH/dt = (H_target - H) / tau_g`, `tau_g = 1 Myr` (V1 design consistent with that).

*Chain spacing.* A new shield every `s = v_plate * tau_new`; V1 used 70 km. `v_plate = 25 to 100 mm/yr` gives
`tau_new = 0.7 to 2.8 Myr`. The Hawaiian-Emperor chain bends at about 47 to 50 Ma [Sharp2006].

*Vertical motion: one authoritative budget (V1 double-sinking fix).* The elevation of an ocean-island summit is

```
z_summit(t) = z_basement(t)  +  H_ed(t)  -  E(t)
z_basement(t) = z_basement(t0) - [d_th(a0 + t) - d_th(a0)] - w_flex(t)            (A.2.1)
d_th(a) = 2500 + 350 sqrt(a)  m           a < 70 Myr          [ParsonsSclater1977, V1 read, a in Myr]
d_th(a) = 6400 - 3200 exp(-a / 62.8)  m   a > 20 Myr          [ParsonsSclater1977, V1 read]
```

Thermal subsidence rate `d d_th / d a = 175 / sqrt(a)` m/Myr (young), `(3200 / 62.8) exp(-a / 62.8)` m/Myr
(old): 55 m/Myr at 10 Myr, 32 at 30, 25 at 50, 16.7 at 70, 10.4 at 100, 4.7 at 150 (`derived`; the V1 note of "about 10 m/Myr
as the plate cools" is this rate at 100 Myr). Flexural term for an axisymmetric load on a thin elastic plate over
fluid, `D = E T_e^3 / (12 (1 - nu^2))`, `alpha = (D / (Delta_rho g))^(1/4)`:

```
w_flex(r) = (P alpha^2 / (2 pi D)) * | kei(r / alpha) |        centre: w0 = P alpha^2 / (8 D)           (A.2.2)
```

with `P = g * M_edifice`. For `T_e = 30 km`, `E = 70 GPa`, `nu = 0.25`, `Delta_rho = 2270` it gives
`alpha = 52 km` and a moat out to about `3.9 alpha = 200 km` (`derived`), the right order for the Hawaiian arch;
Hawaii itself subsides by over 1 km in about 1 Myr under its growing load (2.6 m/kyr) [ClagueSherrod2014, V1 read].
Form of the Green function from standard flexure texts [TurcotteSchubert2014, `needs-doi-check`]; effective
elastic thickness fits for Hawaii in [WattsTenBrink1989, Wessel1993, `web`]. The hotspot swell (thermal rejuvenation and lithospheric
thinning) also enters the island subsidence history [DetrickCrough1978]; in V2 that effect belongs to the lithosphere solver's
thermal state, not to the volcano registry.

**Rule (fix of V1's double sinking):** the registry stores the edifice only as `H_ed` above its own basement
(plus its birth basement elevation for reference) and **never** carries its own subsidence integral. Everything in
A.2.1 other than `H_ed` and `E` already lives in the grid fields (lithosphere elevation after flexure and
thermal subsidence). V1 counted the flexure, the plate model's old-ocean-floor deepening **and** an extra fixed
25 m/Myr (cap 1.5 km) on dead ocean volcanoes; Ben set the extra term to 0 on 2026-10-02 and no measurable
effect on hypsometry followed. In V2 there is no extra term; a debug assertion should check that a dead
edifice's summit sinks at no more than `|d z_basement / dt| + E`.

*Seamount state machine.* `Active -> Dormant -> Subaerial-eroding -> Planed (wave-cut at sea level) -> Guyot
(summit below sea level, flat top) -> Drowned (summit below reef photic zone)`; a reef-capped edifice follows G.3.
Hawaiian-style islands outlast about 5 to 20 Myr subaerially at the rates above (`calib`).

#### A.3 Large igneous province and columnar basalt (A7, A8)

*LIP definition.* Areal extent above 0.1 Mkm^2, volume above 0.1 Mkm^3, life up to about 50 Myr, with the bulk
(over 75 %) erupted in one or more pulses of 1 to 5 Myr [BryanErnst2008, from the abstract as recalled;
`needs-doi-check` on the thresholds]. Deccan: section 2.5 km thick, bulk in about 1 Myr [Courtillot2003, V1 read].
Earth's rate: 16 provinces in about 345 Myr (1 per 22 Myr, V1 read, division is V1's). Dimension compilation
[CoffinEldholm1994]. V1 laid 8 flows (88 % basalt, 12 % tuff) with 80 m steps; V2 should instead draw flow units of
20 to 100 m thickness with thin weak interbeds so that differential erosion produces the "trap" staircase
(`design`; the step height is the flow-unit thickness).

*Columnar jointing.* Goehring and Morris 2008 (Columbia River Basalt field data) find column radius and stria
size proportional to each other and inversely proportional to the cooling rate; the later PNAS mechanism paper
gives column scale `L` proportional to `D/v` (thermal diffusivity over front speed), with field data best fit by a
Peclet number of about 0.3 [GoehringMorris2008, GoehringMahadevanMorris2009, `web`]. Use:

```
x_front(t) = 2 lambda sqrt(kappa t)         kappa = 7e-7 m^2/s (basalt, calib)      (Stefan problem; lambda from the Stefan number, calib)
v_front    = lambda sqrt(kappa / t)
a          = Pe_a * kappa / v_front   ->   a = Pe_a * sqrt(kappa t) / lambda        Pe_a ~ 0.3 (read as per paper's definition; verify radius vs width)
```

so column width grows with depth below the cooling surface and with flow age at solidification. **Calibrate the
constant to field widths, not to the Peclet number alone**: typical colonnade columns 0.3 to 2 m wide,
entablature (upper, water-cooled, chaotic) smaller. Giant's Causeway: about 40,000 columns, mostly hexagonal, up
to 12 m tall within basalt up to 28 m thick [Wikipedia summary of the site, `web`]; columns are 3 cm to 3 m wide
in the literature overview (`web`). Hetenyi et al. 2012 measured scales and controlling factors across igneous
bodies [Hetenyi2012]. Mean sides per polygon approach 6 with age of the pattern (Goehring: 5.3 to 6, `calib`).

*SDF use.* Columnar basalt is a **texture** in the flow-unit: `deeptime-synth` tessellates a Voronoi/hexagonal
lattice of mean spacing `a`, with joint-plane thickness `0.02 a`, oriented perpendicular to the cooling surfaces
(vertical in a horizontal flow); entablature above the colonnade where `water_cooling` (local flag from river or
sea contact at emplacement, `design`). Studlagil-type canyons (Jokulsa a Bru) arise when a river incises the
colonnade: no special code, the canyon is the fluvial solver's incision into a rock id that carries the
columnar texture.

#### A.4 Lava tubes (A9)

Formation needs sustained pahoehoe supply on gentle ground: tubes roof over channels and inflating sheet flows
[Hon1994, CalvariPinkerton1998, Kauahikaua1998]. Aa transitions occur above about 5 to 10 m^3/s effusion (V1,
`Rowland & Walker 1990` search summary only, `design` here). Size: Earth tubes are mostly 10 to 30 m across;
Kazumura Cave (Hawaii) is about 65.5 km long, 1,102 m deep in total vertical drop, and in places 21 m wide and
18 m tall [Kazumura Wikipedia, `web`]. Sauro et al. 2020 review sizes on Earth, Moon and Mars and find that the
low-`g` bodies host far larger tubes [Sauro2020]; the secondary reports disagree on the ratio (100x and 1,000x
versus absolute figures of about 250 m and 1 km), so **do not hard-code a ratio from a summary**.

First-order stability cap (`derived`, beam of span `w` and roof thickness `t_r`, fixed ends, uniform self-weight,
tensile strength `sigma_t`):

```
sigma_max = rho g w^2 / (2 t_r)     =>    w_max = sqrt( 2 sigma_t t_r / (rho g) )
```

For `sigma_t = 2 MPa`, `t_r = 5 m`, `rho = 2800` this gives `w_max = 27.5 m`, matching Earth's 10 to 30 m, and scales
as `g^(-1/2)` (Mars: 1.6x Earth, Moon: 2.5x). It under-predicts the large lunar and Martian tubes, so treat it as
a lower bound and expose the exponent. Synthesis: tube centreline follows the steepest-descent line of the flow
surface from a vent; D-shaped cross-section `w x h`, `h / w` 0.6 to 0.9, roof thickness 1 to 10 m, floor flat;
skylights where `t_r < t_crit = rho g w^2 / (2 sigma_t)`. Preservation (survives while overlying flow stays
unerased): `design` 1 to 5 Myr in humid climates, longer in arid; there is no calibrated source.

**Outputs of regime A to other solvers:** `H_ed` and gully state to `deeptime-synth`; `ash_thickness`
and `SO2` pulses to climate (`Impulse::StratosphericAerosol`); flood-basalt volume to the carbonate-silicate
thermostat (outgassing); columnar and tube texture flags to strata.

### 2.2 Regime B: Impact cratering

**Inputs:** gravity `g`, lid regime (`Mobile`, `Episodic`, `Stagnant`) from `mantle.rs`, atmosphere density,
water depth, target lithology, erosion/burial from surface solver.

#### B.1 Rate and size distribution

Rate of craters of at least `D` on stable Earth continents [Hughes2000, V1 read in full text]:

| `D` (km) | 2.4 | 5 | 12 | 20 | 22 | unit |
|---|---|---|---|---|---|---|
| `N(>D)` | 12.0 | 9.5 | 6.5 | 3.46 | 3.0 | 1e-15 km^-2 yr^-1 |

Grieve and Shoemaker 1994 give the higher 5.6e-15 for `D >= 20 km` (as quoted by Hughes, V1 read) and a slope
`N(>D) ~ D^-1.8` above 20 km [Grieve1987]. **Do not extend that slope below 20 km**: V1 did and made 17x too many
2 to 20 km craters (V1 impacts.md, "rate"); Hughes's shape is the measured one. Recent flux changes: Mazrouei et al.
2019 conclude from lunar craters that the Earth-Moon impact flux increased at the end of the Paleozoic (title confirmed; the size of the
increase, recalled as a factor of 2 to 3 within roughly the last 300 Myr, is `needs-doi-check`)
[Mazrouei2019; contested by Hergarten and Kenkmann 2019, same journal, Hergarten2019]. Preferred V2 rate:
Hughes 3.46e-15 at 20 km scaled by an explicit `flux_scale` (V1 default 3 for gameplay, `design`).
Impactor diameter from crater diameter by inverting B.2 at Earth's gravity, sample position uniformly on the
sphere; number per step Poisson with mean `rate x area x dt`. Per-planet: scale by area; for non-Earth worlds
multiply by a heliocentric flux factor (`design`).

#### B.2 Scaling laws (verified by V1 against the program's own worked examples) [Collins2005]

```
D_tc  = 1.161 (rho_i / rho_t)^(1/3) L^0.78 v^0.44 g^-0.22 sin(theta)^(1/3)       transient crater diameter (m)   eq. 21
D     = 1.25 D_tc                                                              simple final diameter           eq. 22
D     = 1.17 D_tc^1.13 / D_c^0.13                                              complex final diameter          eq. 27
D_c   = 3.2 km * (9.81 / g)        (Earth 3.2 km; sedimentary targets about 2 km, crystalline about 4 km [Grieve1987, V1 read])
d_tc  = D_tc / (2 sqrt 2);   simple depth  d ~ D / 4.7 (lens model, eq. 26);   complex depth d = 0.4 D^0.3  (D in km, d in km, eq. 28)
rim   h = 0.07 D_tc^4 / D^3  (simple craters only, eq. 48);   ejecta thickness t(r) = D_tc^4 / (112 r^3)  (eq. 47)
breccia lens V_b = 0.032 D^3   (eq. 23);    melt volume V_m = 8.9e-12 E sin(theta)  (m^3, E in J, eq. 30);  melt sheet t_m = 4 V_m / (pi D_tc^2)
```

Take `rho_i = 3000`, `rho_t = 2700`, `v = 20 km/s` (stones 12 to 20 km/s), `theta = 45 deg` as the default
projectile (V1). Worked values (`derived`, executed this session; Earth, `g = 9.81`):

| Impactor `L` | `D_tc` | final `D` | type | depth |
|---|---|---|---|---|
| 50 m | 1.07 km | 1.3 km | simple | 0.38 km |
| 100 m | 1.84 km | 2.3 km | simple | 0.65 km |
| 500 m | 6.5 km | 8.3 km | complex | 0.75 km |
| 1 km | 11.1 km | 15.2 km | complex | 0.91 km |
| 5 km | 38.9 km | 62.9 km | complex | 1.39 km |
| 10 km | 66.7 km | 115.8 km | complex | 1.66 km |

A 1 km stony impactor melts about 2 km^3 (`E = 3.1e20 J`). Gravity dependence: a 1 km body makes a 15.2 km crater
on Earth, 17.1 km on Mars, 20.6 km on the Moon (`g^-0.22` in `D_tc`), and the simple-complex transition scales as
`1/g`: model `D_c` = 3.2 (Earth), 3.5 (Venus), 8.5 (Mars, Mercury), 19.4 km (Moon). Observed transitions (Pike 1980,
via V1): Moon 18.7, Mars 6, Mercury 16 km [Pike1980]. Mercury is a factor 2 above the `1/g` law, Mars 30 % below:
`1/g` is a first-order law, exposed as `D_c = D_c0 (g_E / g)^beta`, `beta = 1` default.

**Peak rings.** V1 put the onset at `40 km * 8.87 / g` (36 km on Earth) from a Venus datum with a `1/g` law, labelled
`from-memory` and "not supported" by the basin data it checked (Wood & Head 1976: onset 145 km on Mars and 175 km
on the Moon, which contradict `1/g` from an Earth anchor). V2: treat the peak-ring onset as a free parameter
`D_pr(g)` with Earth in the 50 to 90 km range (calibration: Chicxulub about 180 km has a peak ring; the 100 km
Popigai and Manicouagan intermediate cases need checking), and note that Baker et al. 2011 set the complex-crater
to peak-ring transition on Mercury from MESSENGER data [Baker2011]. Mechanism (dynamic collapse of the central
uplift, with strength weakening) in [MeloshMcKinnon1978, Morgan2016]. Central peak diameter 0.20 to 0.25 D
(Pike 1985, V1 read). Grieve and Therriault 2000 compare the three largest well-studied terrestrial structures (Vredefort, Sudbury,
Chicxulub) as members of one morphological family, and Grieve and Therriault 2004 use field observations at terrestrial structures to
constrain crater-formation models [GrieveTherriault2000, Grieve2004; abstracts and titles only, not read]; use them as the
sanity check for the `D >= 100 km` branch (melt sheet and central uplift). Melosh 1989 is the textbook source of the excavation,
collapse and transition framework that Collins et al. implement [Melosh1989, not re-read].

#### B.3 Oceans and atmosphere

Water of depth `d_w` over an impactor of diameter `L`, `R_w = d_w / L`: crater diameter `D_wet = D_dry (1 - 0.14 R_w)`, none
for `R_w >= 8`, and a dry-complex impact leaves only a resurge feature for `R_w > 3.5` [DavisonCollins2007,
from-v1-bib, V1 read full text]. Atmosphere: stony bodies smaller than about 100 m are significantly affected by
entry [BlandArtemieva2006, V1]; at the 2 km minimum crater (L about 85 m on Earth, outside Collins's stated range
of a couple of hundred metres) V1 flagged the scaling as extrapolated.

#### B.4 Crater lifetime and erasure (B6)

Degradation by diffusive creep: `dh/dt = kappa laplacian(h)`; a relief mode of wavelength `lambda` decays with
`exp(-kappa (2 pi / lambda)^2 t)`, so a crater of diameter `D` (`lambda ~ D`) has relief e-folding time

```
tau_D = D^2 / (pi^2 kappa)                                      (derived)
```

For `kappa = 0.01 m^2/yr`: 2 km craters last 41 Myr, 10 km craters 1.0 Gyr, 50 km craters 25 Gyr (`kappa` of
`1e-3 to 1e-1` multiplies these by 10 to 0.1). V1 used `0.01 m^2/yr` times a rock factor with **no source read**;
published hillslope diffusivities are of order 1e-3 to 1e-2 m^2/yr [Fernandes1997, Roering1999, V1, values not
re-read], lunar mare diffusion is very much slower (about 5.5 m^2/Myr = 5.5e-6 m^2/yr, Fassett and Thomson 2014,
quoted from memory, `needs-doi-check` on the number) [FassettThomson2014]. Make `kappa` a function of climate
runoff and slope, not a constant.

State machine per registry crater: `Fresh (relief >= 0.75 d) -> Degraded -> Buried (overlying sediment/flows >= d)
-> Exhumed (cover stripped) -> Roots (only breccia lens and shock features remain)`, plus `Subducted` on ocean crust
and `Flooded` (lake) in closed basins. A new larger crater destroys smaller ones inside its transient cavity (V1
IMP-060). The breccia lens (`V_b = 0.032 D^3`) and melt sheet are written into the `strata` column as units with
`origin = Impact`, so an eroded or buried crater survives as geology.

*Regime consequences.* Stagnant-lid worlds (Moon, Mars, Mercury; no subduction, little erosion) retain craters
for Gyr and `N` follows the production function times the surface age (Mars: cratering chronology
[HartmannNeukum2001]). Mobile-lid Earth erases by subduction (ocean crust mean age about 60 to 100 Myr), erosion
and burial: 71 confirmed structures of at least 2 km younger than 130 Myr against 395 predicted to have formed on
land, a known fraction of about 0.18 at every size [V1, from the Earth Impact Database via Wikipedia]; the whole
Earth record is incomplete and biased [Hergarten2015, Johnson2014]. Venus: about 940 craters, spatially nearly
random, interpreted as a surface age of a few hundred Myr by global or equilibrium resurfacing
[Phillips1992, Strom1994]; model episodic-lid worlds with a resurfacing clock that deletes registry craters
inside the flooded area. Recommended ages and sizes of terrestrial impact structures: [Schmieder2020].

*Impact deposits* (ore) are out of scope here; V1's placeholders were flagged as invented grades and tonnages.

**Outputs:** registry craters with `state` and `relief_fraction(t)`; strata units; `Impulse::ImpactEvent` for
climate/dust; cenote-ring and hydrothermal flags (the **Chicxulub cenote ring** of 90 km radius sits on the
buried rim: coupling to C.5).

### 2.3 Regime C: Carbonate karst (limestone dissolution) and tower karst

**Inputs:** carbonate lithology fraction and purity from `strata`; limestone thickness `t_L`; mean annual
precipitation `P`; actual evapotranspiration `AET`; mean annual temperature `T`; runoff `Q = max(P - AET, 0)`;
relief to local base level; sea-level history; glacial cover; crustal age and porosity (eogenetic or telogenetic).
**Why this matters:** karst is chemistry, not just climate. Warm water holds *less* CO2 and *less* calcite;
tropical karst wins through runoff and biologically enhanced soil CO2, not through temperature.

#### C.1 Calcite equilibrium and soil CO2 (exact)

Open-system equilibrium (water in contact with a CO2 reservoir `P_CO2`, dissolved Ca balanced by bicarbonate,
`2 [Ca2+] = [HCO3-]`):

```
K_H = [CO2(aq)] / P_CO2          K_1 = a_H a_HCO3 / [CO2(aq)]       K_2 = a_H a_CO3 / a_HCO3       K_c = a_Ca a_CO3
c_eq^3 = K_c K_1 K_H P_CO2 / ( 4 K_2 gamma_Ca gamma_HCO3^2 )       (mol/L; iterate gamma by Davies with I = 3 c_eq)
```

Temperature-dependent constants (`T_K` in kelvin; Plummer and Busenberg 1982, standard polynomials as used in
PHREEQC, recomputed and checked this session against the 25 degC anchors `log K_c = -8.48`, `log K_1 = -6.35`,
`log K_2 = -10.33`, `log K_H = -1.47`) [PlummerBusenberg1982]:

```
log K_c = -171.9065 - 0.077993 T_K + 2839.319 / T_K + 71.595 log10 T_K
log K_1 = -356.3094 - 0.06091964 T_K + 21834.37 / T_K + 126.8339 log10 T_K - 1684915 / T_K^2
log K_2 = -107.8871 - 0.03252849 T_K + 5151.79 / T_K + 38.92561 log10 T_K - 563713.9 / T_K^2
log K_H = 108.3865 + 0.01985076 T_K - 6919.53 / T_K - 40.45154 log10 T_K + 669365 / T_K^2
```

Resulting `c_eq` in mmol/L (`derived`, computed this session):

| `T` degC | atm 10^-3.4 | 1e-3 | 3e-3 | 1e-2 | 3e-2 | 1e-1 atm |
|---|---|---|---|---|---|---|
| 0 | 0.79 | 1.09 | 1.61 | 2.48 | 3.70 | 5.77 |
| 10 | 0.66 | 0.92 | 1.35 | 2.08 | 3.10 | 4.82 |
| 20 | 0.56 | 0.78 | 1.14 | 1.75 | 2.60 | 4.05 |
| 25 | 0.52 | 0.71 | 1.05 | 1.61 | 2.39 | 3.71 |
| 30 | 0.48 | 0.66 | 0.97 | 1.48 | 2.20 | 3.41 |

Sanity: 25 degC at atmospheric CO2 gives 0.52 mM (about 21 mg/L Ca, the familiar ~50 mg/L CaCO3), and 10 degC at
1 % CO2 gives about 2.1 mM, the value Dreybrodt-type models use. `c_eq` falls about 1 % per kelvin and rises as
`P_CO2^(1/3)`.

Soil CO2 follows evapotranspiration, not temperature alone [BrookFolkoffBox1983, abstract]:

```
log10 P_CO2_soil(atm) = -3.47 + 2.09 * (1 - exp(-0.00172 * AET_mm))        (cap about 3.5 % = 10^-1.45 at AET >= 2000 mm)
```

Values: AET 200 mm 0.14 %, 400 mm 0.37 %, 700 mm 0.98 %, 1,000 mm 1.8 %, 1,500 mm 2.9 %, 2,000 mm 3.6 %.
*Trap:* the abstract as indexed prints the exponent coefficient as `0.0172`; later papers and the stated 3.5 % cap
confirm `0.00172`.

#### C.2 Kinetics (what limits how deep the water becomes saturated)

Plummer-Wigley-Parkhurst (PWP) rate law for calcite dissolution in CO2-H2O (5 to 60 degC, 0 to 1 atm CO2)
[PWP1978], with the coefficients as coded in PHREEQC (`web`, USGS documentation):

```
R = k_1 a_H+ + k_2 a_CO2 + k_3 a_H2O - k_4 a_Ca a_HCO3                   (mmol cm^-2 s^-1)
log k_1 = 0.198 - 444 / T_K ;   log k_2 = 2.84 - 2177 / T_K
log k_3 = -5.86 - 317 / T_K   (T <= 25 degC) ;   log k_3 = -1.10 - 1737 / T_K   (T > 25 degC)
net rate used by PHREEQC:  R_net = (k_1 a_H+ + k_2 a_CO2 + k_3 a_H2O)(1 - 10^(2 SI / 3))
```

For landscape work use the Dreybrodt reduction (linear far from saturation, nonlinear near it)
[Dreybrodt1990, Gabrovsek2001, constants from search summaries of Dreybrodt-group papers, `web`]:

```
F(c) = k_1 (1 - c / c_eq)            c <= c_s = 0.9 c_eq        k_1 = 4e-11 mol cm^-2 s^-1 (about 10 degC, laminar)
F(c) = k_4 (1 - c / c_eq)^4          c  > c_s                  k_4 = k_1 / (1 - c_s/c_eq)^3 = 4e-8 mol cm^-2 s^-1 (continuity at c_s)
wall retreat  v = F M_c / rho_c       M_c = 100.09 g/mol, rho_c = 2.7 g/cm^3
```

Far from equilibrium `v = 4.7e-4 m/yr = 0.47 mm/yr` (`derived`). Turbulent flow is about an order of magnitude
faster than laminar. The nonlinear branch is the **reason conduits become caves**: a fracture of aperture `a_0`
and length `L` stays slow, then breakthrough raises flow and the dissolution rate at the exit (positive feedback).
Breakthrough times range from 1e4 to several 1e6 yr depending mainly on `L`, `a_0` and hydraulic gradient, scaling
very steeply with initial aperture (exponent related to `2n`) [Gabrovsek2001, `web`]; extra CO2 of 0.002 atm
from a continuous subsurface source roughly halves the breakthrough time in one reported model (`web`).
Kinetics decide *when* a cave forms; the long-run *surface lowering* is limited by the solute budget in C.3.

#### C.3 Surface denudation by solution (the grid field)

Solute budget (all dissolved calcium leaves with runoff): lowering rate

```
D_k = f_sat * Q * c_eq * M_c / rho_rock        (m/yr; Q in m/yr, c_eq in mol/m^3 = mmol/L, M_c = 0.10009 kg/mol)
```

`f_sat` (0.6 to 1) is the fraction of equilibrium reached, higher for long contact times through soil. Examples
(`derived`): `Q = 1.0 m/yr`, `c = 2.0 mM` gives 74 m/Myr; `Q = 1.5`, `c = 3.0` gives 167 m/Myr (humid tropics);
`Q = 0.3`, `c = 1.5` gives 17 m/Myr (semi-arid); `Q = 0.05`, `c = 1` gives 1.9 m/Myr (desert). This is the
classical Corbel/Smith-Atkinson solute-denudation logic that Ford and Williams describe [FordWilliams2007,
`needs-doi-check`; Drake and Wigley 1975 on the climate effect, `needs-doi-check`]. Temperate Holocene bare
limestone lowers more slowly than the full-soil rate: 20 to 50 m/Myr (`calib`, from limestone-pavement literature,
to be checked).

Lithology multiplier `f_lith`: 1 for >=90 % calcite, scaling down with dolomite (kinetically 10 to 100 times
slower, `calib`), up to 100 times for gypsum and halite (evaporite karst, out of scope).

#### C.4 Landform classification thresholds

The carbonate-rock mask itself (about 15 % of ice-free land on Earth is carbonate outcrop, per global karst mapping, figure not
re-read) comes from `strata`; Goldscheider et al. 2020 give the Earth map to compare against [Goldscheider2020]. Use `D_k` and its history to decide the *form*; the thresholds below are literature-consistent (`calib`) and the
points where they come from are named so they can be re-read.

| Class | Climate | Lithology and setting | Typical size | Source support |
|---|---|---|---|---|
| **C1 Tower karst (fenglin)** | `P > 1,300 mm`, `Q > 700 mm`, `T > 15 degC`, no frost | pure, thick limestone `t_L >= 200 to 300 m`; stable base level (or slow uplift) so a corrosion plain forms; age several Myr | towers 50 to 200 m high, steep walls (70 to 90 deg), relief to width up to about 6 | Waltham 2008 [needs-doi-check]; Ha Long: fenglin towers 50 to 100 m, height/width up to 6; fengcong cones about 100 m, tallest above 200 m; 20 Myr tropical wet evolution (`web`) |
| **C2 Cockpit / cone karst (fengcong)** | as C1 | as C1 with steeper hydraulic head and continuing uplift | polygonal closed depressions, cones 50 to 200 m | same; polygonal karst morphometry [Williams1972] |
| **C3 Doline / uvala karst** | `600 < P < 1,500`, `5 < T < 15 degC` | limestone `t_L >= 50 m`, any relief | dolines 20 to 500 m wide, 5 to 100 m deep (`calib`) | White 1988 and Ford and Williams (needs-doi-check) |
| **C4 Limestone pavement** | temperate or boreal, recently deglaciated (soil stripped) | exposed bedding-plane surface with joints | grikes 0.5 to 2 m deep, clints 0.5 to 3 m wide (`calib`) | grike depth ~ `D_bare * t_since_ice * f_conc`, `f_conc` 2 to 3 |
| **C5 Phreatic network, multi-level** | any, but needs water-table stillstands | carbonate with fractures; coastal mixing zone | levels at past sea stands | Palmer 1991 [Palmer1991] |
| **C6 Cenote field** | `500 < P < 1,500`, no surface rivers | young (Cenozoic), porous, flat platform; shallow water table; coast within about 100 km | 50 to 500 m wide, 2 to over 120 m deep | Yucatan [BauerGottwein2011]; ring [Hildebrand1995, Perry1995] |
| **C7 Drowned karst / atoll lagoon** | transgression over C1/C2 | | Ha Long: 1,553 km^2, 1,969 islets (`web`) | Purdy and Winterer 2001 [PurdyWinterer2001] |
| none | `Q < 50 mm` or carbonate fraction < 0.3 or ice-covered | | | |

Tower versus cockpit is decided by drainage: a **corrosion plain at a stable base level** (allogenic rivers cross the
plain, swamp-edge notches undercut walls) gives isolated fenglin towers; **continuing uplift and internal drainage**
gives fengcong clusters [Waltham2008]. Minimum maturity: integrated lowering `M = integral D_k dt` must exceed the
target relief: `M >= 1.5 * h_tower`, so 100 m towers need about 2 Myr at 75 m/Myr (derived from C.3). Relief growth
by differential corrosion:
`dh/dt = (kappa_b - 1) * D_k,top`, `kappa_b` 3 to 10 ratio of base-level to top corrosion (`calib`), saturating when
wall slope exceeds the angle-of-repose of cohesive rock (rockfall removes overhang).

#### C.5 Cenotes, mixing corrosion and multi-level caves

*Mixing corrosion.* Mixing two waters each saturated with calcite but with different `P_CO2` or salinity yields an
undersaturated mix because `c_eq` is a convex function of the mixing fraction (Bogli 1964, Plummer 1975, Dreybrodt):
fresh-salt mixtures dissolve rock at the halocline and the coastal mixing zone [HanshawBack1980 and Smart 2006,
both `needs-doi-check`; flank margin model [MylroieCarew1990]]. The magnitude (order 0.1 to 0.3 mmol/L at peak,
`calib`) is not read; gate caves to be *wider within the mixing zone depth range `z_halo +- 20 m`*.

*Levels.* Cave density versus elevation is the sum of past water-table stillstands weighted by time at that level
and by dissolution capacity `D_k` then:

```
rho_cave(z) = sum_k  w_k exp( -(z - z_k)^2 / (2 sigma_z^2) )       w_k ~ (duration_k) * D_k(P_k, T_k) ,  sigma_z ~ 5 to 15 m
```

with `z_k` drawn from the sea-level curve `h_sl(t)` (glacial cycles to -120 m; use Lambeck 2014 [Lambeck2014] for the
shape of the last cycle) and from regional base-level history.

*Collapse.* A void of width `w` with roof thickness `t_r` fails when `t_r < rho g w^2 / (2 sigma_t)` (same beam
argument as tubes, `derived`): `w = 20 m`, `sigma_t = 0.5 MPa`, `rho = 2200` gives `t_r < 8.6 m`, comparable to the
shallow water table of the Yucatan platform. Cenote = collapsed void with surface expression; wide cenotes
form after chamber coalescence. Cenote ring: Chicxulub's buried rim concentrates cenotes in a 5 to 20 km wide band of
about 90 km radius, with over 200 cenotes 50 to 500 m wide in the ring (`web`) [Hildebrand1995, Perry1995]; V2 can
add a **rim-fault weakness multiplier** `1 + 4 exp(-(r - R_rim)^2 / (2 (8 km)^2))` to `p_collapse` wherever an
impact registry crater is buried under carbonate platform (`design`, motivated by the observation).

*Coupling to reefs.* Exposed carbonate platforms at sea-level lowstands dissolve: a lagoon floor lowers by
`sum D_k * t_exposed`; with `D_k = 50 m/Myr` and about 0.7 Myr of exposure above the dissolution zone this is about
35 m, the order of atoll lagoon depths. That is the Purdy-Winterer origin of atoll lagoons [PurdyWinterer2001] and it uses
the same `D_k`.

**Outputs:** `karst_class` (u8), `karst_maturity` (f32), `D_k` (m/Myr), `t_L_remaining`; cenote and tower
registries are derived, not stored, unless named for lore.

### 2.4 Regime D: Exhumed granite batholiths and exfoliation monoliths

**Inputs:** surface granitoid unit and its former burial depth, joint spacing `s_j` (strata-derived, `design`
default 5 to 50 m for plutonic bodies), glacial erosion field (F), relief, regional compression.

*Why unfractured granite makes domes and cliffs.* Sheeting joints are surface-parallel cracks. Martel 2011 shows that
compression parallel to a curved free surface produces tension normal to it, with gravity also contributing;
broad gently curved surfaces carry sheeting deeper than small sharp bumps [Martel2011, `web` abstract]. Form
(boundary-layer equilibrium; confirm the coefficients against the paper before coding): for surface-parallel
compressive stress `sigma_par` (tension negative) on a surface of principal curvatures `kappa_1, kappa_2`
(convex positive) and slope `alpha`, the surface-normal stress at depth `d` is approximately

```
sigma_nn(d) ~ d * ( rho g cos(alpha) - sigma_par (kappa_1 + kappa_2) )        (positive: compression across the layer)
joints open when  sigma_par (kappa_1 + kappa_2) > rho g cos(alpha)            (derived, equilibrium; needs coefficient check)
```

On a dome of curvature radius `R_d = 1 km`, `rho g R_d = 26 MPa` for `rho = 2,650`, so the surface-parallel compression must be of
that order (tectonic plus topography-induced) for tension to open across the sheets; a smaller radius needs proportionally less
(`R_d = 400 m` needs 10 MPa). The condition therefore favours *small* `R_d`, while Martel 2011 notes that the *depth* the tension
zone reaches grows with the size of the curved surface: broad, gently curved surfaces carry sheeting to greater depths than small
bumps. Treat the stress values as inputs to calibrate, not as facts. Sheeting thickness grows with depth (centimetres to
decimetres near the surface to metres at depth of tens of metres) and dies out at about 30 to 100 m [Jahns1943, `web`
secondary; Jahns used the loss of sheets to estimate glacial erosion depth in New England]; recent review:
[Martel2017, `needs-doi-check` on the DOI, listed as J. Struct. Geol. 94:68 to 86]. Thickness profile for the SDF:

```
t_sheet(z) = t_0 + (t_inf - t_0) (1 - exp(-z / z_s))          t_0 0.1 to 0.5 m, t_inf 5 to 15 m, z_s 8 to 20 m   (calib)
```

Stock et al. 2012 is a *rockfall* study, not a landform-origin paper: the 2009 to 2010 Rhombus Wall sequence
(at least 14 falls, 736 m^3 then 187 m^3) progressed along sheeting joints that run subparallel to the cliff
[Stock2012, `web`]. Use it for the mass-wasting rate of sheeted cliffs (talus apron, headwall retreat), not for
dome shape.

*Glacial quarrying makes the vertical walls.* Glaciers erode granite mainly by plucking along existing fractures:
erosion rate increases with fracture density [Duhnforth2010, Krabbendam2011]. A massive pluton with large `s_j`
resists, so trough walls remain near-vertical where a joint set parallels the valley; the Half Dome face formed along
a vertical joint, and Matthes (USGS Prof. Paper 160, as summarised by the Park Service) wrote that the Yosemite glacier plucked
away the lower parts of shells that exfoliation had already loosened (`web`, secondary; Matthes not in the reference list:
`needs-doi-check`). The Half Dome Granodiorite is about 84 to 87 Ma (sources disagree), the visible dome rises over a trough
that ice deepened; it is *not* a sphere cut in half. Torres del Paine: a Miocene laccolith assembled over about 90 kyr
at about 12.5 Ma (title of [Michel2008]), exhumed and glaciated, so the pluton's former overburden was only a few km.

**Quantitative synthesis rules** (`design`/`calib`):

1. *Susceptibility field* `S_dome` in [0,1]: unfractured granitoid at surface (fraction `>= 0.6`), exhumation depth
   `>= 3 km`, `s_j` large, plus relief. `S = clamp((s_j - 5 m)/45 m, 0, 1) * 1[felsic] * 1[exhumed >= 3 km]`.
2. *Dome SDF*: superellipsoid cap, semi-axes `(a, b, c)` with `c` the height 200 to 1,200 m, `a, b` the plan radii,
   plan shape elongated along the strike of the dominant master joint; surface carries `n_sheets` concentric shells
   with the profile above; sheeting joint SDF `max_k |dist_to_shell_k| - 0.02 t_k` gives plates for the 3D cave
   and rockfall pass.
3. *Vertical wall*: `phi_wall = 80 to 90 deg` where a glaciated trough (F) is deeper than `Z_t >= 400 m` and `s_j >= 20 m`;
   the wall height is the local trough depth, bounded by `rho g h / UCS`: a granite with 150 MPa strength supports
   `h_max = UCS/(rho g) = 5.8 km`, never limiting; failures are by sheeting, not compression. Talus
   apron below with 33 to 37 degree slope.
4. *Hanging valleys*: erosion `E = K u_s^l` (F.3) responds to ice flux; because `u_s` rises steeply with ice thickness
   a trunk glacier with a 4x larger flux erodes much deeper than a tributary, leaving the tributary valley floor
   `Delta z = Z_trunk - Z_trib` above the trunk floor (50 to 700 m; Yosemite Falls about 740 m in total drop, from
   popular sources, `needs-doi-check`).

**Outputs:** `granite_dome_susceptibility` (f32), glacial-trough descriptors for the wall pass.

---
### 2.5 Regime E: Jointed quartz-sandstone pillars and aeolian dune ergs

#### E.1 Joint-controlled sandstone pillar forests (E1, E2)

**Inputs:** quartz-rich sandstone unit thickness `t_ss`, cement type, bedding dip (near horizontal), vertical joint
set spacing `s_j1, s_j2` and orientations from `deeptime-noddy` structure events, incision/relief, `P`, `T`.

The textbook is Young, Wray and Young, *Sandstone Landforms* [YoungWrayYoung2009, `needs-doi-check`]. Mechanism: a
thick, flat, silica-cemented sandstone with a dense orthogonal vertical joint network is attacked along the joints
(water penetrates, freeze-thaw where it applies, biological and chemical loosening); joints widen into slots, slots
into corridors, leaving pillars. Bruthans et al. 2014 show that sandstone landforms are shaped by a negative
feedback between stress and erosion (erosion rate responds to the stress in the rock), a mechanism
that helps pillars, arches and steep walls persist [Bruthans2014, `web`; mechanism summarised from the title and abstract only].

Zhangjiajie / Wulingyuan facts (`web`): Devonian quartz sandstone; more than 3,000 pillars and peaks covering
397 km^2; heights from a few tens of metres to over 300 m (up to about 350 m); a resistant ferruginous sandstone cap
(5 to 40 m thick with hematite oolites); vertical joint network from tectonic activity; wall erosion rates about
30 to 84 mm/kyr. Key references: the Geomorphology pattern and constraints paper (title only seen; no DOI
confirmed: `needs-doi-check`) and the CORE-hosted "Evolution of sandstone peak-forest landscapes" (also unchecked).

Rules (`calib`, to be confirmed on the Wulingyuan data):

```
susceptibility S_pil = 1[quartz sandstone, t_ss >= 100 m, near-flat] * clamp((P - 800 mm)/800 mm, 0, 1) * Joint(s_j in 10..60 m)
pillar width  w(t) = s_j - 2 e_j(t),     e_j  = E_wall * t   (joint widening, E_wall 30 to 84 mm/kyr = 30 to 84 m/Myr)
height        h = min(t_ss_remaining, relief_to_base_level)
slenderness   lambda = h / w  <= lambda_max = 6 to 15   (Ha Long towers up to about 6; sandstone pillars tens of m wide, 300 m tall)
base stress   sigma_b = rho g h   (about 7 MPa at 300 m for rho 2,400)   << UCS 50 to 150 MPa: compression never limits; toppling and base notch do
removal time  to carve 300 m of relief at 50 m/Myr:  6 Myr   (derived)
```

Pillar tops carry the caprock bench; E2 mesas and buttes are the same process with wide joint spacing and a hard cap.
The SDF is a field of vertical prisms on a perturbed lattice (lattice axes = joint azimuths, cell = `s_j1 x s_j2`,
jitter 0.15 cell), each pillar a rounded-rectangle or ellipse of half-width `w/2`, walls with 85 to 90 deg slope and
a flared base, heights drawn from the remaining relief, with the cap plate `t_cap = 5 to 40 m` on top.

#### E.2 Aeolian dune ergs and megadunes (E3, E4)

**Inputs:** near-surface wind vectors with directional statistics (from the climate model: monthly mean winds plus
a variance), mean annual precipitation, vegetation cover, **sand supply** (grain-size and sand-sized sediment
thickness from the surface solver), topography.

*Sand transport.* Threshold friction velocity for grains of diameter `d`:
`u*_t = A sqrt((rho_s - rho_a) g d / rho_a)`, `A ~ 0.1` (Bagnold), or Shao and Lu's form with an interparticle
cohesion term [Shao and Lu 2000, `needs-doi-check`]; for `d = 250 um`, `rho_s = 2650` this gives 0.18 m/s (`derived`).
Saturated flux `q = C (rho_a / g) sqrt(d / D_ref) u*^3` for `u* > u*_t` (Bagnold/Lettau), reviewed with modern
saltation physics in [Kok2012]. Drift potential `DP = sum_i U_i^2 (U_i - U_t) f_i` and resultant drift potential `RDP`
(vector sum) with `RDP/DP` as a directional-variability index [Fryberger and Dean 1979, `needs-doi-check`].

*Aridity and mobility.* Ergs lie where moisture is too low to hold vegetation; a common bound is annual rainfall
below roughly 150 mm, but this threshold was **not confirmed** in this session's searches (`needs-doi-check`).
Use a dune mobility index (Lancaster's index; exact source not identified this session, `needs-doi-check`)
`M = (percentage of days with wind above threshold) / (P/PET)`: active dunes `M > 200`, stable `M < 50` (recalled thresholds, `calib`). Sand-sea occurrence needs sand supply
(sand-sized sediment, arid fluvial or lacustrine source, or exposed sandstone) *and* transport capacity: use the
sediment-state concept: supply-limited, availability-limited or transport-limited
[KocurekLancaster1999].

*Dune type and orientation* [WassonHyde1983; Courrech du Pont et al. 2014; Gao et al. 2015]. Sand availability and wind
directional variability together set the type; orientation follows two modes.

```
Bed-instability mode (abundant sand):    crest azimuth theta_c = arg max_theta  sum_i q_i |sin(theta_i - theta)|
                                          (maximum gross bedform-normal transport; transverse to the resultant for unimodal wind)
Fingering mode (limited sand):            crest elongates along the resultant sand-flux direction (linear dunes)
```
Here `q_i` and `theta_i` are the sand-flux magnitude and direction of wind bin `i`. The dominant mode is the one with the larger growth
rate for the local wind distribution and sand availability [CourrechDuPont2014]; the transition is mapped as a phase diagram of sand
availability versus wind divergence angle in [Gao2015].

Wind classes (approximate; the divergence-angle rules are in [CourrechDuPont2014, Gao2015]; the RDP/DP ranges are the
conventional Fryberger classes, `calib`):

| Wind regime | `RDP/DP` | Sand low | Sand high |
|---|---|---|---|
| Unimodal | > 0.7 (approx.) | barchan / barchanoid field | transverse dunes |
| Bimodal, divergence angle 90 to 180 deg | 0.3 to 0.7 | linear (seif) dunes elongating | linear or oblique |
| Multidirectional | < 0.3 | star dunes (accumulation) | star or complex dunes |

*Wavelength and height.* Small dunes: wavelength set by the saturation length of the flux (tens of metres, `calib`);
giant dunes (draa, megadunes): size set by the depth of the atmospheric boundary layer, so wavelength is of order
the boundary-layer depth `h_ABL` (1 to 3 km) rather than growing without bound [Andreotti2009, `web`]. Earth data:
Namib Sand Sea about 34,000 km^2, 50 to 160 km wide, linear dunes above 150 m and star dunes above 300 m (up to
300 to 400 m at Sossusvlei), measured wavelengths of 2.3 to 2.6 km for Namib linear dunes at two sites;
Badain Jaran megadunes mostly 200 to 300 m, tallest about 460 m (`web`, sources differ: 400 to 500 m); the Sahara is
about 20 % erg (popular source, `needs-doi-check`). Reviews: [Livingstone2007, `needs-doi-check`] and [KocurekEwing2005, `needs-doi-check`].

```
lambda_dune = clamp( lambda_0 , 20 m , c_lambda * h_ABL )     lambda_0 = pattern-selection wavelength (dune-field age and sand supply);  c_lambda 0.8 to 2;  h_ABL 1 to 3 km (calib)
H_dune      = r_H * lambda_dune     r_H 0.05 to 0.15 for small dunes (barchans about 0.1); 0.1 to 0.25 for star and megadunes (Namib 300 m / 2.5 km = 0.12)
migration   c = q / (rho_b H) ;  rho_b about 1,600 kg/m^3 bulk density      (derived from flux conservation, crest speed from sand flux over crest mass)
```

**Outputs:** `dune_class` (u8), `dune_orientation` (rad), `dune_wavelength` (m), `dune_height` (m), `sand_thickness`
(m) for the 3D synth; migration vector for the live dynamics overlay (wind-driven).

### 2.6 Regime F: Glacial erosion, ELA and drowned fjords

**Inputs:** monthly surface temperature and precipitation (snowfall fraction), topography, bedrock strength and
fracture density, sea level, ice thickness from the previous step.

#### F.1 Mass balance and the ELA (replace the V1 gate)

The ELA is the altitude `z_E` at which net annual mass balance is zero. Compute it from a mass-balance model, not
from a single regression:

```
b(z) = A(z) - M(z) - S(z)          (m w.e. per year)
A(z) = integral over year of  P(z) f_snow(T(z)) dt         f_snow: 1 for T < 0, 0 for T > 2 degC (design ramp)
M(z) = DDF * PDD(z)                                        DDF_snow 3 to 5, DDF_ice 6 to 10 mm w.e. per K per day [Hock2003]
PDD(T_a, sigma) = sigma/sqrt(2 pi) exp(-T_a^2/2 sigma^2) + (T_a/2) erfc(-T_a/(sqrt(2) sigma))   (per day, Calov and Greve 2005)
S(z) = sublimation and wind scour, capped at A:   S = min(A, S_max(RH, wind))     S_max 10 to 50 mm w.e./yr on cold dry plateaus (calib)
T(z) = T_0 - Gamma (z - z_0)         Gamma = 6.5 K/km;  P(z) = P_0 (1 + gamma_P (z - z_0)) for z below 3 to 4 km
```

PDD per day (computed): `T_a = -5 degC` 0.30; `-2` 0.97; 0 1.80; `+2` 2.97; `+5` 5.3; `+8` 8.07 (`sigma = 4.5 K`).
Braithwaite 2008 shows that the temperature-precipitation climate at the ELA is *expressed* by the degree-day
factor: the Ohmura-type curve is a consequence of the mass balance, not a causal law [Braithwaite2008, `web`
title; Ohmura and Boettcher 2018 give the theoretical background to Ahlmann's P/T diagram, `web`].

#### F.2 The Ohmura, Kasser and Funk (1992) relation and its validity limits (the V1 arid-polar bug)

[Ohmura1992] compiled climate at the ELA of 70 glaciers (Table 3 includes Greenland ice-sheet sites). The relation V1 coded
(read in V1 stage 1; **not re-read this session**: the Cambridge PDF returned 403, so the coefficients are V1's) is

```
P_ELA = 645 + 296 T + 9 T^2        P_ELA: annual precipitation (mm w.e.) at the ELA;  T: JJA mean temperature (degC)
```

where `T` is the mean summer temperature in the **free atmosphere** at the ELA, **not** surface temperature and not
sea-level temperature (V1's reading of the paper). Properties of the polynomial (`derived`, computed this session):
`P(0) = 645`, `P(1) = 950`, `P(3) = 1,614`, `P(5) = 2,350`; it falls through zero at `T = -2.4 degC`
(`P(-2) = 89`, `P(-3) = -162`, `P(-5) = -610`) and bottoms at `-1,789 mm` at `T = -16.4 degC`.

**The bug.** V1 applied the fit to every cell, including summer temperatures far below -2 degC. There the "required
precipitation" is negative, so any cell with any (even negligible) snowfall satisfied `P_annual >= P_ELA(T)`:
85.5 % of polar-ice-climate cells came out glaciated, some with under 30 mm of precipitation a year (V1 stub).
Two separate errors are mixed in that result:

1. *Extrapolation*: the polynomial has no meaning below the lowest data temperature (`T_s < -2 degC` is already at zero precipitation). Do not
   evaluate it there; clamp `T` to `[-2, +6]` degC or, better, drop the fit and use F.1.
2. *Wrong physics for hyper-arid cells*: below freezing the melt term vanishes, so *every* cell with positive net snowfall accumulates, but
   hyper-arid polar cells **do not** glaciate in reality: the McMurdo Dry Valleys receive 3 to 50 mm w.e. of snowfall
   (as little as 7 mm in some measurements), mostly sublimated or blown away, and are ice-free [Doran2002, Fountain2010,
   `web`]; the East Antarctic plateau by contrast accumulates tens of mm (Dome Fuji about 27 mm w.e./yr, `web`) and
   *is* ice-covered because ice already exists (a self-sustaining ice sheet).

**V2 gate (design; hysteresis between nucleation and persistence):** an ice mask uses

```
nucleate (new ice):      A_net = A - S - M  >=  A_nuc ~ 100 to 200 mm w.e./yr   (cell has no ice)       -> design: Dry Valleys 3-50 mm stay free
persist  (existing ice): A_net >= A_min ~ 20 to 30 mm w.e./yr                                           -> design: Dome Fuji 27 mm persists
```

Report this as a **parameter pair to calibrate** (`calib`, not measured). Keep the Ohmura polynomial only as a *cross-check
curve plotted against the model output* for `T in [-2, +6]` degC, never as a gate. `A_nuc` and `A_min` are physical calibration
parameters of the ice mask, not refusal or retry rules; they should still be reviewed before the defaults ship.

#### F.3 Glacial erosion

Sliding velocity from ice flux balance: `u_b = f_s * Q_ice / (W H)`, `Q_ice = integral_ELA^terminus b W dx` (balance
flux), `f_s` sliding fraction (0.3 to 0.9, `calib`). Ice thickness for plastic-yield profiles: `H = sqrt(2 tau_y x / (rho_i g))`,
`tau_y = 100 kPa` (Nye; Cuffey and Paterson [CuffeyPaterson2010, `needs-doi-check`]): `x = 5` km gives `H = 333 m`, 20 km 667 m,
100 km 1,490 m (`derived`).

Erosion law [Hallet1979 abrasion theory, Hallet1996, KoppesMontgomery2009, Herman2015]:

```
E = K_g * u_s^l             E in m/yr, u_s in m/yr, K_g in m^(1-l) yr^(l-1)
Herman et al. 2015 (Franz Josef Glacier, RSCM thermometry): l = 2.02, K_g = 2.7e-7   ;  alternative l = 1, K_g = 1e-4       [web, figure caption via search]
```

| `u_s` (m/yr) | `l=1, 1e-4` | `l=2.02, 2.7e-7` |
|---|---|---|
| 10 | 1.0 mm/yr | 0.03 mm/yr |
| 100 | 10 mm/yr | 3.0 mm/yr |
| 1,000 | 100 mm/yr | 310 mm/yr |

*Trap (V1 GLA-002):* V1 paired `K_g = 1e-5` with `l = 1` and its fastest cell eroded only 1.1 to 1.4 mm/yr while claiming 10 to 100 mm/yr
under fast glaciers. `K_g = 1e-5` belongs to `l = 2` in later modelling (`web`), i.e. a different pair; pick one published
pair, **do not mix**. Koppes and Montgomery 2009 compile over 900 rivers and glaciers: both range from 1 to over 10 mm/yr in
rapidly uplifting regions, with glacial rates declining by 1 to 2 orders of magnitude over longer timescales
(`web`; a 2024 to 2025 critique disputes the timescale dependence). Lithology modifier from fracture density:
`f_lith = clamp(s_ref / s_j, 0.25, 4)` with `s_ref = 2 m` (design; plucking rises with fracture density
[Duhnforth2010, Krabbendam2011]).

*Glacial buzzsaw.* Glacial erosion caps mountain height near the ELA: summits and ridges stand preferentially a few hundred metres
above the ELA [Egholm2009] (rule: `z_max <= ELA + 500 m` over ice-covered ranges, an upper-bound regulator with `calib` slack).

#### F.4 Cross-section, cirque, arete

*Trough.* A power law `z(x) = z_0 + a |x|^b`, `b = 2` for a perfect parabola; `b` between 1 (V) and 2.5 depending on rock
strength and glacier dynamics [HiranoAniya1988, Anderson2006 (explains valley profile features from a simple ice-flux
model)]; Harbor et al. 1988 modelled landform development by glacial erosion [Harbor1988]. Depth `Z_t = integral E dt` over
glaciation, with width `W_t` set by the ice surface profile: `W_t ~ 3 to 6 H_ice` (`calib`).

*Cirque* floors sit near the ELA; headwall retreat dominates alpine relief production [Oskin2005, `web`]; cirque morphometry and its use as an
ELA proxy reviewed in [BarrSpagnolo2015]. Parameters: floor radius 0.3 to 1.5 km, headwall height 100 to 600 m,
headwall slope 40 to 65 deg, floor lip with an overdeepening of 5 to 50 m (`calib`). *Arete* where two cirque headwalls
or troughs meet back to back: divide thinned to below `w_a = 50 m` by SDF smooth-min of the two surfaces with a sharpness
parameter; *horn* where three or more cirques meet: a pyramid from the min of three half-spaces.

#### F.5 Fjords (F4): drowning of overdeepened troughs

Condition set (all must hold):

1. *Topographic steering and discharge*: ice is concentrated into passes and erosion scales with ice discharge, a positive feedback that cuts the
   pass deeper in under 1 Myr in a 2-D model [Kessler2008, `web` abstract].
2. *Grounding limit*: the trough floor can be eroded below sea level only while the ice stays grounded: depth below sea level
   `d <= (rho_i / rho_w) H_ice = 0.892 H_ice`; 1,000 m of ice allows 892 m, 1,500 m allows 1,338 m, 2,000 m allows 1,784 m (`derived`).
3. *Thalweg below sea level after rebound*: `z_th = z_0 - Z_t + u_iso`, `u_iso = (rho_i/rho_m) H_ice (1 - exp(-t/tau_iso)) ~ 0.27 H_ice`
   for full rebound (`derived`; `tau_iso` of a few kyr, `calib`) and eustatic rise of about 120 m (LGM to Holocene, [Lambeck2014]).
4. *Sill*: at the mouth the ice spreads and thins, erosion falls and a bedrock sill remains; Sognefjord is 204 km long and 1,308 m deep, deeper
   than 1,000 m over about 100 km, with a sill roughly 100 to 200 m deep; its inner ice exceeded 2,000 m thickness (`web`) [NesjeWhillans1994].

So `z_th_final < -d_sill` with `d_sill` 50 to 250 m defines a fjord reach; where ice was thick but the margin is a plain or the thalweg stays above
`-h_sl`, the trough is an inland valley or a lake (fjord lake). Patagonian fjords are tidewater ice-sheet outlets of the same type
(Patagonian glacial geomorphology: [Glasser2008], `needs-doi-check`). Fjord infill: head-delta sediment fills fjords on 1e5 to 1e6 yr, linear in sediment
supply (`calib`), so a fjord is a *transient* of the glacial cycle on tectonically stable margins.

### 2.7 Regime G: Biogenic coral reefs, barrier reefs and atolls

**Inputs:** SST (monthly), surface salinity, aragonite saturation `Omega_arag` (from `pCO2` and alkalinity or from SST), water
turbidity (river sediment plumes), bathymetry on shelves and around volcanic edifices, edifice subsidence history
(from A.2), glacial sea level.

#### G.1 Habitat window (the grid field `reef_potential`)

Kleypas, McManus and Menez 1999 redraw the limits using global data on temperature, salinity, light, aragonite saturation and
nutrients [Kleypas1999]. Confirmed: the cool limit is about 18 degC; temperature is a primary control with light and aragonite saturation
(`web`). Other numbers seen only in secondary summaries: tolerance of annual means 21.7 to 29.6 degC, salinity 28.7 to 40.4 psu,
aragonite saturation about 2.8 to 3.3 (`web`, attribution unclear: `calib`). Spec window:

```
G_potential = f_T(SST_min_month) * f_S(S) * f_Omega(Omega_arag) * f_turb(K_d, river_sed) * f_depth(z)
f_T      = smoothstep(18, 23, SST_min_month) * (1 - smoothstep(30.5, 33, SST_max))      (thermal stress cap; bleaching not modelled in V2 geology)
f_Omega  = smoothstep(2.8, 3.8, Omega_arag)
f_turb   = 0 within the plume of rivers above a sediment flux threshold (Amazon, Ganges: no reef)
```

#### G.2 Reef accretion (depth-dependent production)

The Bosscher-Schlager light model: [BosscherSchlager1992]

```
G(z) = G_m * tanh( I_0 exp(-k z) / I_k )          z water depth to the reef surface;  k light-attenuation coefficient (0.04 to 0.5 m^-1 for clear to turbid water)
```

Parameter ranges seen: `G_m` 3 mm/yr (a thesis implementation), 5 to 20 mm/yr (Pastier et al. 2019, default 10), maximum rates of 100 to 500 m/Myr
in CarboKitten (`web`). Holocene reefs accrete 1 to 10 mm/yr, with keep-up above about 10 mm/yr [Montaggioni2005, Dullo2005,
numbers recalled, `needs-doi-check`]. Spec: `G_m = 8 mm/yr` (calibrate), `k` from turbidity.

#### G.3 Darwin's progression with glacial sea level (G1 to G4)

State of a reef on a subsiding edifice, `zeta` = depth of the reef top below sea level:

```
d zeta / dt = s(t) + d h_sl / dt - G(zeta)
s(t) = -d z_basement / dt  (thermal + flexural subsidence from A.2.1; 175/sqrt(a) m/Myr thermal for a < 70 Myr)
```

*Keep-up* when `G(zeta ~ 0) > s + d h_sl/dt`, *catch-up* when it grows once `zeta` shallows, *give-up* (drowning) when the
sum exceeds `G_m` for long enough. Thermal subsidence of old ocean floor (25 m/Myr at 50 Myr) is far below `G_m` (8,000 m/Myr), so
any warm shallow reef keeps up with tectonic subsidence; drowning needs cold water or turbidity, or a fast sea-level rise.
Calibration: Eniwetok drilling reached basaltic basement at depth of order 1.3 km (Ladd and Schlanger 1960, USGS PP 260-Y,
pages 863 to 903/905 per sources; the 1,283 m depth was not confirmed here, `needs-doi-check`), averaging about 26 m/Myr over
50 Myr, consistent with thermal subsidence (`derived`).

*Darwin point.* Poleward limit where reef growth equals subsidence plus other loss; Grigg 1982 puts it near the northwest Hawaiian
Ridge (Kure Atoll at about 28 degN) [Grigg1982]. In V2 it falls out automatically from `G_potential(SST)`: atolls on
subsiding islands drown past the latitude where `G_m f_T` equals `s`.

*Fringing, barrier, atoll.* The classic sequence follows island subsidence, but Toomey, Ashton and Perron 2013 (`web`) show it
only appears for a narrow range ("Goldilocks zone") of subsidence and accretion rates once **glacial sea-level cycles**
(oscillating 0 to -120 m every 100 kyr) are included, and that parameter set matches Tahiti; Hawaii and many other islands do not
follow the sequence [Toomey2013]. Ramalho et al. 2013 review the whole coastal evolution of volcanic islands (volcanism, erosion,
sedimentation, sea level, biogenic production) [Ramalho2013]. Spec as a classifier over the edifice's `s_eff`, island relief `H_i`,
distance of reef from the shore, and lowstand exposure:

| State | Condition (design, `calib`) |
|---|---|
| Fringing | `H_i > 100 m` above sea level, young (shield-stage or recently dead), `s_eff < G_m`, no lagoon: `lagoon_width < 0.3 km` |
| Barrier | reef trails the island as the island subsides: `lagoon_width = W_reef - W_island(t)` grows with `s_eff * t`; island still emerges; lagoon 0.5 to 20 km wide; passes where rivers or tides keep channels open |
| Atoll | island summit below sea level after erosion plus subsidence (`z_summit < 0`), reef ring persists at the rim; lagoon depth `h_lag ~ integral D_k dt_lowstand` (G.4 / C.5) plus subsidence infill balance; diameter 1 to 100 km |
| Drowned / guyot | `G_potential < ~0` (SST, turbidity) or `s_eff + dh_sl/dt > G_m` for `> 1 Myr`: summit below the photic zone |

#### G.4 Atoll lagoon origin (Purdy-Winterer)

Lagoons deepen by subaerial karst dissolution of the exposed platform interior during lowstands more than by ever-lower
reef growth, which explains why atoll lagoon depth correlates with rim relief and exposure [PurdyWinterer2001]; the depth rule
in C.5 uses the same `D_k(P, T)` field (an arid atoll dissolves little), closing the loop between regime C and G.

### 2.8 Cross-regime couplings (who feeds whom)

| From | To | Variable | Why |
|---|---|---|---|
| A.2 (edifice, basement subsidence) | G.3 | `s(t)`, `H_i`, `W_island` | reefs drown or become atolls |
| C.3 (`D_k`) | G.4 | lowstand dissolution | atoll lagoon depth |
| B (impact crater state) | C.5 | buried rim fault ring | cenote ring |
| F (glacial trough depth) | D | wall height, hanging valleys | granite monoliths |
| F (sea level, ice volume) | C.5, G.3, F.5 | `h_sl(t)` | cave levels, reef drowning, fjord drowning |
| A.3 (flood basalt, ash, SO2) | climate | forcing pulses | cooling and aerosol impulses |
| E.2 (wind, aridity) | F.2 | arid gate | Dry Valleys vs plateau ice |
| A (columnar basalt) | strata | texture flag | canyon rock type |

---
## 3. Discrete Registries vs Grid Fields vs Local 3D SDF Synthesis Descriptors

**Decision rule.** (1) Does the thing have an identity, an age, a plate to ride, a birth and a death? **Registry.**
(2) Is it a continuous function of climate, lithology, topography and time that a solver can evaluate in every cell?
**Grid field** (cubed-sphere layer, `N = 48` is about 192 km per cell, far coarser than any landform here, so fields are
*potentials and classes*, never shapes). (3) Is it the 3D shape inside a patch? **Descriptor**: a small struct handed to
`deeptime-synth`, which builds an SDF or height function on demand in a `512 x 512` patch. A feature normally uses all three:
the registry says it exists, the field says how strongly the climate and rock favour it, the descriptor draws it.

All descriptor quantities are SI and *physical*. Any vertical remapping (macro elevation to a `y = -256..1023` budget) is applied
once, uniformly, in the synth layer. V1 drew every slope 15 times steeper (300 m wide, 20 m tall blocks) and sized features
for that; do not carry V1 block-unit numbers into descriptors (see traps).

### 3.1 Registries (persisted in `SiteRegistry` / `EventLog`, ride plates)

| Registry | Key fields | Born | Lifetime updates | Dies | Notes |
|---|---|---|---|---|---|
| `Volcano` | `id, kind {Arc, Shield, SilicicCentre}, pos (unit vec), plate_id, t_birth, t_last_active, t_dead, H_ed, R_b, composition, flux, caldera{R,depth,t}, V_cone, basement_z_at_birth` | arc: per step on volcanic front with `F >= 0.25`; shield: per `s = v tau_new` along a plume | `H_ed` grows toward target with `tau_g = 1 Myr`; eroded by `E`; gully state **derived** from ages (not stored) | worn below 0.1 of peak, 250 Myr, or carried into a trench | stores only edifice height above its own basement; never a private subsidence integral (A.2). A resampling step (arc flags cleared) must not birth or kill (V1 VOL-011) |
| `FlowProvince` (LIP) | `id, centre, area, thickness, n_units, t, v_erupted, texture flags` | plume head arrival | none (a stratigraphic unit afterward) | eroded away | columnar and tube textures are derived at synth time from age, slope, flow type |
| `Crater` | `id, t, D, D_tc, L, v, theta, g, target, melt_t, lens, state, relief_fraction` | Poisson per step | diffusion `tau_D`, burial, exhumation, subduction | `Roots` or subducted | breccia and melt written to strata |
| `ReefEdifice` | `edifice_id, state {Fringing,Barrier,Atoll,Drowned}, W_reef, lagoon_depth, rim_z, t_state` | volcano on warm ocean crust | state machine of G.3 driven by `s(t)`, `h_sl`, `G_potential` | drowned or subducted | 1:1 with an ocean `Volcano`; derives from field + registry |
| `FjordReach` (derived) | `thalweg polyline, depth, sill depth, length, outlet` | extracted when glacial field + sea level change | recompute per glacial cycle | filled by sediment | named features for lore |
| `Cenote` / `TowerKarstSite` (derived, optional) | `pos, class` | extracted on demand | none | none | not persisted unless named; the field decides density |

### 3.2 Grid fields (layers `layers/*.dtl`, `[face][v][u]`)

| Field | dtype | Units | Producer | Consumer | Spec section |
|---|---|---|---|---|---|
| `ice_mask`, `ice_thickness` | u8, f32 | -, m | glacial solver (F.1, F.3) | surface, synth | 2.6 |
| `ela` | f32 | m a.s.l. | mass balance (F.1) | glacier, cirque placement | 2.6 |
| `glacial_erosion_rate` | f32 | m/yr | `E = K_g u_s^l` | surface solver | 2.6 |
| `trough_depth`, `trough_width_exponent` | f32 | m, - | integrated `E`, rock strength | synth (F2, D) | 2.6 |
| `soil_pco2` | f32 | atm | Brook relation from `AET` | karst | 2.3 |
| `karst_denudation` (`D_k`) | f32 | m/Myr | `f_sat Q c_eq M/rho` | karst, reef lagoon rule | 2.3 |
| `karst_class`, `karst_maturity` | u8, f32 | -, - | C.4 | synth | 2.3 |
| `carbonate_thickness` | f32 | m | strata | karst | 2.3 |
| `granite_dome_susceptibility` | f32 | - | D rules | synth | 2.4 |
| `sandstone_pillar_susceptibility` | f32 | - | E.1 | synth | 2.5 |
| `drift_potential`, `rdp_dp`, `sand_supply`, `mobility_index` | f32 | m/s^2 or knots, -, m, - | wind and surface solvers | dune solver | 2.5 |
| `dune_class`, `dune_orientation`, `dune_wavelength`, `dune_height` | u8, f32 | -, rad, m, m | E.2 | synth, live dynamics | 2.5 |
| `reef_potential` | f32 | [0,1] | G.1 | reef registry, coast synth | 2.7 |
| `flexural_moat` | f32 | m | elastic plate | surface | 2.1 |
| `crater_relief_stamp` | f32 | m | rasterised `Crater` registry | coarse terrain | 2.2 |

`flexural_moat` and `crater_relief_stamp` exist so the macro terrain sees registry objects; they must not be added a second
time at synth time (see trap on double counting).

### 3.3 Local 3D synthesis descriptors (illustrative field lists, not to be committed as code)

Each descriptor is constructed by a "landform picker" that reads the registry plus fields at the patch location, then the synth
builds one implicit function. Smooth min/max (`smin`, `smax` with blend radius `k`) combines features; `d` below is signed
distance (negative inside rock).

```text
StratoCone      { c: Vec3, axis: Vec3, H_m, R_b_m, p, crater{R_c_m, depth_m, floor_flat}, caldera{R_m, depth_m, floor_m},
                  age_yr, gully{N, q, depth_amp_m, onset_rho, width_rad}, rock{lava, tuff, ash_cover} }
                  height h(rho) = H (1 - rho)^p;  gullies subtract depth(rho, theta); crater = smax(h, floor)
ShieldEdifice   { c, H_m, R_m, rift_azimuths[2], summit_caldera, lava_lake_flag, flow_dir_field }
FlowUnit        { surface_z, thickness_m, a_col_m, entablature_frac, joint_axes (vertical), water_cooled, age_yr, tube_prob }
LavaTube        { polyline[], w_m, h_m, roof_t_m, floor_z, skylight_flags, wall_sdf: D-shape }
Crater          { c, D_m, D_tc_m, type {Simple, Complex, PeakRing}, depth_m, rim_h_m, peak{w_m, h_m}, ring{R_m, h_m},
                  lens_V_m3, melt_t_m, relief_fraction, ejecta{D_tc, r_cont = 2.3 R} }
                  z(r): bowl (parabolic cap) or flat floor + peak; ejecta t(r) = D_tc^4 / (112 r^3)
KarstPatch      { class, D_k_m_per_Myr, maturity,
                  tower{spacing_m, height_m, wall_deg, plan_aspect, base_plain_z}, cockpit{depression_density, depth_m},
                  doline{density_per_km2, d_m, depth_m}, pavement{grike_spacing_m, grike_depth_m},
                  cave_levels[z_k, w_k, sigma_z], cenote{pos[], R_m, depth_m, water_table_z, roof_t_m} }
GraniteMonolith { c, axes(a,b,c_m), strike_rad, sheet_t(z){t0,tinf,z_s}, wall{azimuth, phi_deg, h_m}, hanging_valley{z_lip_m, w_m},
                  talus_slope_deg, s_j_m }
SandstonePillars{ lattice_az_rad[2], spacing_m[2], jitter, w_m_dist, h_m, cap_t_m, wall_deg, flare, relief_to_base_m }
DuneField       { class, crest_az_rad, wavelength_m, height_m, sand_thickness_m, migration_vec, slipface_deg = 32 }
GlacialTrough   { thalweg(s), z_th_m, b, W_m, depth_m, floor_lip_m, cirques[{c, R_m, wall_h_m, floor_z}], arete_sharpness,
                  fjord{sill_z_m, below_sea_level_flag, water_z} }
ReefProfile     { ring_center, rim_R_m (atoll), W_reef_m, rim_crest_z_m, lagoon_depth_m, passes[{az, w_m, depth_m}], spur_and_groove{wavelength_m, depth_m} }
```

**Why local descriptors rather than fields:** every shape here has scale below the 192 km cell: a 90 m wide gully set, a 25 m lava tube,
a 0.5 m basalt column, a 20 m dune, a 150 m limestone tower. The registry or field supplies parameters (age, rate, class, strength)
and `deeptime-synth` supplies the geometry by evaluating a deterministic function of `(position, seed, descriptor)`. Determinism is
required so chunk borders and Distant Horizons LOD agree; V1 had far-terrain disagreement for flows and craters at coarse LOD.
Provide a `min_resolved_feature_m` in each descriptor so the synth can fade features below its horizontal resolution instead of aliasing.

---

## 4. Quantitative Calibration Table and Earth Benchmarks

"Target" is what a model run should reproduce in distribution or typical value; "tol." the acceptance band (a single run scatters
widely: V1 measured land above 2 km to vary 0.092 to 0.149 across four identical runs, so judge ensembles, not one seed).

### 4.1 Volcanoes

| # | Quantity | Earth benchmark | Target | Tol. | Source | Prov |
|---|---|---|---|---|---|---|
| V1 | Stratovolcano height | median 1.02 km, mean 1.13, s.d. 0.55, range 0.17 to 4.57 km (n = 512) | lognormal `mu = ln 1.016`, `sigma = 0.461` | median +-10 % | Grosse2014 | read |
| V2 | Basal width | median 7.9 km, 2 to 66 km | `H / s_HW` | median +-15 % | Grosse2014 | read |
| V3 | `H / W_b` | median 0.13, range 0.02 to 0.30, <=0.11 above 20 km | lognormal | | Grosse2014 | read |
| V4 | Mean flank slope | 17.7 deg; steepest average 27.7 deg at 0.79 H | `p` 1.5 to 2 | +-3 deg | Grosse2014 | read |
| V5 | Summit crater | width median 2.2 km (0.6 to 11); depth median 240 m (under 100 to 860) | `d_c = min(240 m, 0.37 H)` | | Grosse2014; PikeClow1981 | read |
| V6 | Gullied volume vs age | 14.5 / 19.9 / 25.2 / 30.6 / 36.0 % at 1 kyr / 10 kyr / 100 kyr / 1 Myr / 10 Myr; cap 40 % | `f_er = 5.36 log10 t - 1.56`, 5 to 40 % | +-5 pts | OHara2024 | read |
| V7 | Calderas | Crater Lake 8 x 10 km; Long Valley 16 x 32; Yellowstone 45 x 85 km, 3 eruptions at 2.1, 1.3, 0.64 Ma | `D_cal` 3 to 85 km | | Christiansen2001 | read |
| V8 | Arc spacing | mean 27 km (Alaska Peninsula), 42 km (Cascades, S. Andes); 87 km among 17 largest Cascade centres | Gamma `k = 2`, mean 40 km | | Hildreth2007; BremondDArs1995 | read / abstract |
| V9 | Shield height | Mauna Loa about 9 km above seafloor; 4.17 km subaerial | `H_max = 9 km (g_E/g)` | | USGS via V1 | read |
| V10 | Shield flank | subaerial mean 8.1 deg (median of 89); flows 2 to 10 deg | | | Grosse2014; ClagueSherrod2014 | read |
| V11 | Loaded subsidence | over 1 km in about 1 Myr (2.6 m/kyr), then tens of m/Myr | thermal + flexure only | | ClagueSherrod2014 | read |
| V12 | Thermal subsidence | 25 m/Myr at 50 Myr; 10.4 at 100 Myr | `175/sqrt(a)`, `3200/62.8 exp(-a/62.8)` | | ParsonsSclater1977 | read |
| V13 | Flexural moat | Hawaiian arch order 200 to 300 km from load | `T_e = 30 km` gives `alpha` 52 km, moat 200 km | | WattsTenBrink1989; Wessel1993 | web / derived |
| V14 | Hawaiian-Emperor bend | about 47 to 50 Ma | chain geometry | | Sharp2006 | web |
| V15 | Flood basalt | Deccan 2.5 km, bulk in about 1 Myr; 16 LIPs in about 345 Myr (1 per 22 Myr) | flow-unit 20 to 100 m | | Courtillot2003 | read |
| V16 | Columnar widths | colonnade 0.3 to 2 m; Giant's Causeway about 40,000 columns, up to 12 m tall, lava up to 28 m | `a = Pe kappa / v`, `Pe ~ 0.3` | factor 2 | GoehringMorris2008; GoehringMahadevanMorris2009 | web |
| V17 | Lava tube size | 10 to 30 m across; Kazumura 65.5 km long, 1,102 m total drop, 21 x 18 m max | `w_max = sqrt(2 sigma_t t_r / (rho g))` | | Sauro2020; Kazumura (web) | web / derived |

### 4.2 Impacts

| # | Quantity | Earth benchmark | Target | Tol. | Source | Prov |
|---|---|---|---|---|---|---|
| I1 | Crater rate | `N(>D)` 12.0, 9.5, 6.5, 3.46, 3.0 (x 1e-15 km^-2 yr^-1) at 2.4, 5, 12, 20, 22 km | Hughes shape; level at 20 km 3.46 (or 5.6) | factor 1.6 between sources | Hughes2000; Grieve1987 | read |
| I2 | Size slope above 20 km | `D^-1.8` | | | Grieve1987 | read |
| I3 | `D_c` | Earth 3.2 km (2 sed., 4 crystalline); Moon 18.7; Mars 6; Mercury 16 | `3.2 (9.81 / g)^beta`, model 19.4, 8.5, 8.5 | Mars -30 %, Mercury -50 % | Pike1980; Grieve1987 | read |
| I4 | 1 km impactor on Earth | `D_tc` 11.1 km, final 15.2 km, depth 0.91 km, 2 km^3 melt | CMM05 | | Collins2005 | derived |
| I5 | CMM05 worked table | stony bodies give 1.75 and 18 km; 40 m iron bodies 1.2, 23.7, 186 km | 1.18, 23.8, 185.6 | 2 % | Collins2005 | read |
| I6 | Complex depth law | `0.4 D^0.3` km (23.8 km crater: 1,035 m); terrestrial measured law `0.27 D^0.16` (0.44 km at 20 km) | use CMM05, flag eroded terrestrial set | 2x | Collins2005; Grieve1987 | read |
| I7 | Central peak width | 0.20 to 0.25 D | 0.22 | | Pike1985 | read |
| I8 | Ejecta | continuous blanket 2.3 R (Moon 2.348); `t = D_tc^4 / (112 r^3)` | | | Collins2005 | read |
| I9 | Ocean | no crater for `d_w / L >= 8`; resurge for `> 3.5` (complex); `D_wet = D (1 - 0.14 R)` | | | DavisonCollins2007 | read |
| I10 | Record completeness | 71 known (>= 2 km, < 130 Myr) of 395 predicted: 0.18, flat in size | survival model must give 0.15 to 0.25 for a mobile-lid run | | V1 from EID/Wikipedia | read (secondary) |
| I11 | Largest | Vredefort 150 +- 10 km (up to 300 estimated); Chicxulub about 180 km, peak ring | `D <= 300 km` cap | | Pike1985; GrieveTherriault2000 | read / web |
| I12 | Venus | about 900 to 1,000 craters, near random, resurfacing age of a few hundred Myr | stagnant/episodic lid test | | Phillips1992; Strom1994 | web |
| I13 | Diffusive erase | `tau_D = D^2/(pi^2 kappa)`: 41 Myr (2 km), 1 Gyr (10 km) at `kappa = 0.01` | `kappa` 1e-3 to 1e-1 (calib) | | derived | derived |

### 4.3 Karst, granite, sandstone, dunes

| # | Quantity | Earth benchmark | Target | Tol. | Source | Prov |
|---|---|---|---|---|---|---|
| K1 | `c_eq` | 0.52 mM at 25 degC, 10^-3.4 atm; 2.08 mM at 10 degC, 1 % CO2 | PB82 + Davies | 3 % | PlummerBusenberg1982 | derived (anchors reproduced) |
| K2 | Soil CO2 | 3.5 % cap at AET >= 2,000 mm; `log P = -3.47` at AET 0 | Brook relation | +-0.3 log | BrookFolkoffBox1983 | web |
| K3 | Dissolution rate far from equilibrium | `k_1 = 4e-11 mol cm^-2 s^-1` gives 0.47 mm/yr wall retreat; `k_4 = 4e-8` | Dreybrodt reduction | 2x | Dreybrodt1990; PWP1978 | web |
| K4 | Breakthrough time | 1e4 to several 1e6 yr | | | Gabrovsek2001 | web |
| K5 | Solute denudation | humid tropical 100 to 170, temperate 20 to 75, arid 1 to 10 m/Myr (this file's `D_k` values) | `D_k = f_sat Q c M / rho` | factor 2 | derived; FordWilliams2007 (check) | derived / calib |
| K6 | Ha Long Bay | 1,553 km^2, 1,969 islets; fenglin 50 to 100 m, fengcong about 100 m (max above 200 m); 20 Myr tropical wet | tower height 50 to 200 m | | UNESCO / Wikipedia (web) | web |
| K7 | Cenote ring (Chicxulub) | radius about 90 km, band 5 to 20 km, over 200 cenotes 50 to 500 m wide, 2 to over 120 m deep; 2,241 registered cenotes in Yucatan state (about 70 % of total) | ring radius `R_rim`; roof criterion `t_r < rho g w^2 / 2 sigma_t` | | Hildebrand1995; Perry1995 | web |
| K8 | Cenote roof | 20 m void, `sigma_t` 0.5 MPa: 8.6 m | | | derived | derived |
| G1 | Sheeting thickness | cm near surface to m at depth, dies out at 30 to 100 m | profile `t_0 -> t_inf` | | Jahns1943 | web (secondary) |
| G2 | Half Dome | 84 to 87 Ma granodiorite; rises over glacially deepened valley; vertical face on joint | | | NPS / USGS PP 160 (web) | web |
| G3 | Rockfall | Rhombus Wall: at least 14 falls, 736 m^3 then 187 m^3 along sheeting joints | | | Stock2012 | web |
| G4 | Torres del Paine | laccolith assembled over about 90 kyr (about 12.5 Ma recalled) | | | Michel2008 | web (title) |
| S1 | Zhangjiajie | over 3,000 pillars, 397 km^2, tens of m to over 300 m (up to 350), cap 5 to 40 m, wall erosion 30 to 84 mm/kyr | `E_wall` 30 to 84 m/Myr | | web summaries | web |
| E1 | Threshold friction velocity | 0.18 m/s for 250 um quartz sand | Bagnold `A = 0.1` | | derived | derived |
| E2 | Namib | 34,000 km^2; linear dunes above 150 m, star above 300 m (to 300-400 m); wavelengths 2.3 to 2.6 km | | | web | web |
| E3 | Badain Jaran | to about 460 m (sources 400 to 500) | | | Dong et al. (via web summary) | web |

### 4.4 Glaciers, reefs

| # | Quantity | Earth benchmark | Target | Tol. | Source | Prov |
|---|---|---|---|---|---|---|
| L1 | Ohmura fit | `P(0) = 645`, `P(3) = 1,614`, zero at `-2.4 degC`; valid `T >= -2 degC` | cross-check curve only | | Ohmura1992 (V1 coefficients) | derived |
| L2 | PDD per day (sigma 4.5 K) | `-5`: 0.30; `0`: 1.80; `+5`: 5.3 | | | Calov and Greve 2005 | derived |
| L3 | Degree-day factors | snow 3 to 5, ice 6 to 10 mm w.e. K^-1 d^-1 | | | Hock2003 | web |
| L4 | Polar deserts | Dry Valleys snowfall 3 to 50 mm w.e./yr, ice-free; Dome Fuji 27.3 mm w.e./yr, ice-covered | nucleate 100 to 200, persist 20 to 30 mm w.e./yr | calib | Doran2002; Fountain2010 | web |
| L5 | Nye thickness | `H = sqrt(2 tau_y x / rho g)`: 333 m (5 km), 667 m (20 km), 1,490 m (100 km) | `tau_y = 100 kPa` | | CuffeyPaterson2010 | derived |
| L6 | Erosion law | `l = 2.02, K = 2.7e-7` or `l = 1, K = 1e-4`: 10 mm/yr or 3 mm/yr at 100 m/yr | one pair | | Herman2015 | web |
| L7 | Basin erosion | glacial and fluvial 1 to over 10 mm/yr in fast-uplift regions | | | KoppesMontgomery2009 | web |
| L8 | Sognefjord | 204 km long, 1,308 m deep, over 1,000 m for 100 km, sill 100 to 200 m, ice over 2,000 m | grounding limit `0.892 H_ice` | | NesjeWhillans1994; web | web |
| L9 | Fjord timescale | cut in under 1 Myr (2-D model) | | | Kessler2008 | web |
| L10 | Sea level | LGM about 120 to 135 m below present | `h_sl(t)` | | Lambeck2014; Toomey2013 | web |
| R1 | Cool limit | about 18 degC for reef development | `f_T` | | Kleypas1999 | web |
| R2 | Accretion | 1 to 10 mm/yr, keep-up above 10 mm/yr; models use 3, 5 to 20 | `G_m = 8 mm/yr` | factor 2 | Montaggioni2005; Dullo2005 | calib |
| R3 | Eniwetok | basement at order 1.3 km; about 26 m/Myr over 50 Myr | thermal subsidence | | LaddSchlanger1960 (check) | calib |
| R4 | Darwin point | northwest Hawaiian Ridge, Kure at about 28 degN | latitude of `G_m f_T = s` | | Grigg1982 | web |
| R5 | Darwin sequence | only in a narrow `(s, G)` window with glacial cycles; matches Tahiti | | | Toomey2013 | web |
| R6 | Lagoon dissolution | `D_k` 50 m/Myr x 0.7 Myr exposure = 35 m | lagoon depth order 30 to 60 m | | PurdyWinterer2001 | derived |

---

## 5. Known Traps and V1 Pitfalls

**T1. The Ohmura arid-polar bug (V1 `glacial-landforms.md` flag).** Cause: the V1 gate evaluated
`P_ELA(T) = 645 + 296 T + 9 T^2` at every cell. The polynomial crosses zero at `T = -2.4 degC` and is negative below it
(`-1,789 mm` at `-16.4 degC`), so every cold cell "needs" negative precipitation and passes: V1 glaciated 85.5 % of polar-ice-climate
cells, some with under 30 mm/yr. Second, `T` in the paper is the free-atmosphere JJA temperature at the ELA, not sea-level or
surface temperature. Third, the real polar contrast (Dry Valleys 3 to 50 mm w.e. ice-free versus Dome Fuji 27 mm w.e. ice-covered)
is an ice-sheet *hysteresis* effect, not a regression. Fix: F.1 and F.2. Do not use the polynomial as a gate.
The coefficients are V1's reading (this session could not open the PDF); recheck them against Table 3 of the paper before use.

**T2. V1 volcano double sinking.** Extinct ocean volcanoes were sunk by (1) flexure under their own load (surface stage,
added 2026-10-02), (2) the plate model's deepening of old oceanic crust, and (3) an extra fixed `island_subsidence_m_myr` (25 m/Myr, cap 1.5 km);
Ben set (3) to 0 on 2026-10-02. In V2 (3) does not exist; registries hold `H_ed` relative to basement and the
grid carries basement motion once (A.2.1). The stratovolcano was also pre-2026-10-02 1.5 times Earth's median height: the uniform 1.2 to 3.0 km range
was a decision, not a measurement.

**T3. V1 prose vs formula for gullies.** V1's table says "30 to 40 % at 10 to 100 kyr"; its own formula gives 19.9 to 25.2 %. The formula
(`5.36 log10 t - 1.56`) reproduces V1's quoted 23 to 24 % for a 2 Myr active cone using the log-mean age 44.7 kyr: trust the formula.

**T4. Erosion constant pairing.** `K_g = 1e-5` with `l = 1` gave 1.1 to 1.4 mm/yr in V1 while the text claimed 10 to 100 mm/yr. Published pairs are `(1e-4, 1)`
and `(2.7e-7, 2.02)` (Herman et al. 2015), and `(1e-5, 2)` appears in follow-up modelling.

**T5. Peak-ring onset.** V1's `40 km x 8.87/g` (36 km on Earth) had a `1/g` law "not supported" by basin data and is
`from-memory`. Treat `D_pr` as a calibration input.

**T6. Production function slope.** V1's first coding carried `D^-1.8` (valid above 20 km) down to 2 km and made craters in the 2 to 20 km range
17 times too frequent; the measured shape is much flatter (about `D^-0.3` at 2 to 5 km). The V1 "known/formed" ratio fell from 0.18 at 20 km
to 0.002 at 2 km under the wrong slope.

**T7. Transition-to-complex scaling.** Pike's `1/g` law is a first-order fit; Mercury (16 km observed vs 8.5 model) and Mars (6 vs 8.5) deviate.
Expose the exponent `beta`.

**T8. Hillslope diffusivity unsourced.** V1's `kappa = 0.01 m^2/yr` had no source read. Crater lifetimes scale linearly with `1/kappa`.

**T9. Soil-CO2 exponent typo.** The Brook, Folkoff and Box abstract as indexed reads `0.0172`; correct is `0.00172` (later papers, and the 3.5 % cap at AET 2,000).

**T10. Temperature does not raise limestone dissolution.** `c_eq` falls about 1 % per kelvin (retrograde). Tropical karst is fast because of
runoff and biologically enhanced soil CO2. Do not scale `D_k` with temperature; scale with `Q` and `P_CO2_soil`.

**T11. Sheeting stress form.** The criterion in 2.4 is an equilibrium argument consistent with Martel 2011's key points; the exact coefficients were not read this session
(the paper PDF was unreachable). Also, the tension condition favours *small* radius of curvature while the *depth* of sheeting grows with radius:
do not invert that.

**T12. Stock et al. 2012 is a rockfall paper.** It documents the Rhombus Wall falls in Yosemite Valley and sheeting-joint propagation.
It does not explain dome shape. The "missing half" of Half Dome is a popular myth: more than half remains; exfoliation rounded the summit and
glacial erosion steepened the cliffs.

**T13. Sauro et al. 2020 ratios.** Secondary reports disagree (100x / 1,000x wider on Mars / Moon vs absolute maxima of about 250 m and 1 km).
Read the paper before hard-coding a `g`-ratio.

**T14. Kleypas limits are not one number.** The cool limit near 18 degC is for the coldest month; the "21.7 to 29.6 degC" tolerance applies to annual
means and comes from secondary sources. Use `SST_min_month` for the cool gate.

**T15. Darwin's progression is not universal.** Reefs follow fringing, barrier, atoll only in a narrow window of subsidence and accretion rates *with* glacial sea-level
cycles (Toomey et al. 2013); many Hawaiian reefs do not. A pure `s`-driven state machine would fail on Hawaii.

**T16. Double counting registry objects in macro terrain.** Craters and edifices appear as registry entries *and* stamped into the macro elevation.
Decide one owner of each term. V1 flagged a possible double count of crater erosion (IMP flag 17). V2 rule: the grid carries load and flexure; the
registry carries only the edifice relative to basement; the synth never re-adds the stamp already in macro elevation.

**T17. Units and scale.** `1 mm/kyr = 1 m/Myr`. Mixed mm/yr and m/Myr between solvers was a V1 source of 1,000x slips. V1 block scales
(300 m wide, 20 m tall) drew every slope 15x steeper; V2 descriptors are physical and vertical remapping is one global operation.

**T18. Regime blindness of `D_c` and rates.** Impact rate is per unit area; a planet with 1.5 % of Earth's area collects 1.5 % of its impacts, but crater sizes
do not shrink. V1 documented this; keep `flux_scale` explicit and visible.

**T19. Flows only on active volcanoes (V1).** The bake exported only active volcanoes, so young extinct cones showed no lava flows. V2 registry
should keep `t_last_active` and generate flows for `t - t_last_active` less than the arid or humid visibility window.

**T20. Resampling steps clear arc flags.** V1 had to suppress birth and death in the plate model's blind step (VOL-011). If V2's lithosphere solver
re-meshes, the volcano stage must be told.

**T21. Reef and karst coupling uses the lowstand climate.** An atoll lagoon deepens while the platform is exposed at a lowstand, so the
dissolution rate must use the palaeoclimate (`P_k`, `T_k`) of those lowstands, not today's climate. Read the climate model's stored glacial-time
fields, or fall back to a documented offset, and say which one was used.

**T22. Pillar compression is not the constraint.** Base stress `rho g h` at 300 m is about 7 MPa against 50 to 150 MPa strength; slenderness (toppling, base notch, joint
widening) limits pillars. Do not cap height by UCS.

---

## 6. Full Peer-Reviewed References List (with verification tags)

Tag meaning (see section 0): **verified-web** = record confirmed this session by Crossref, OpenAlex or the publisher or archive page (full text not necessarily read);
**from-v1-bib** = DOI or reading note taken from V1 `bibliography.md`, not re-confirmed; **needs-doi-check** = exists to the author's knowledge, DOI not confirmed
here, and no DOI is invented. "Used in" gives the spec section.

### 6.1 Volcanoes

| Key | Reference | DOI / locator | Tag | Used in |
|---|---|---|---|---|
| Grosse2014 | Grosse, P., Euillades, P. A., Euillades, L. D., van Wyk de Vries, B. (2014). A global database of composite volcano morphometry. *Bull. Volcanol.* 76:784 | 10.1007/s00445-013-0784-4 | verified-web | 2.1, 4.1 |
| OHara2024 | O'Hara, D., Goren, L., van Wees, R. M. J., Campforts, B., Grosse, P., Lahitte, P., Kereszturi, G., Kervyn, M. (2024). Time-varying drainage basin development and erosion on volcanic edifices. *Earth Surf. Dynam.* 12:709-726 | 10.5194/esurf-12-709-2024 | verified-web | 2.1, 4.1, 5 |
| Karatson2010 | Karatson, D., Favalli, M., Tarquini, S., Fornaciai, A., Worner, G. (2010). The regular shape of stratovolcanoes: A DEM-based morphometrical approach. *J. Volcanol. Geotherm. Res.* 193:171-181 | 10.1016/j.jvolgeores.2010.03.012 | verified-web | 2.1 |
| Karatson2012 | Karatson, D., Telbisz, T., Worner, G. (2012). Erosion rates and erosion patterns of Neogene to Quaternary stratovolcanoes in the Western Cordillera of the Central Andes: An SRTM DEM based analysis. *Geomorphology* 139-140:122-135 | 10.1016/j.geomorph.2011.10.010 | verified-web | 2.1 |
| Hildreth2007 | Hildreth, W. (2007). Quaternary magmatism in the Cascades: geologic perspectives. USGS Prof. Paper 1744 | 10.3133/pp1744 | from-v1-bib | 2.1, 4.1 |
| BremondDArs1995 | de Bremond d'Ars, J., Jaupart, C., Sparks, R. S. J. (1995). Distribution of volcanoes in active margins. *J. Geophys. Res.* 100(B10):20421-20432 | 10.1029/95JB02153 | from-v1-bib (abstract only read by V1) | 2.1 |
| PikeClow1981 | Pike, R. J., Clow, G. D. (1981). Revised classification of terrestrial volcanoes and catalog of topographic dimensions. USGS Open-File Report 81-1038 | 10.3133/ofr811038 (V1: pattern, not resolved) | from-v1-bib | 2.1 |
| Roche2000 | Roche, O., Druitt, T. H., Merle, O. (2000). Experimental study of caldera formation. *J. Geophys. Res.* 105(B1):395-416 | 10.1029/1999jb900298 | verified-web | 2.1 |
| Acocella2007 | Acocella, V. (2007). Understanding caldera structure and development: An overview of analogue models compared to natural calderas. *Earth-Sci. Rev.* 85:125-160 | 10.1016/j.earscirev.2007.08.004 | verified-web | 2.1 |
| Cole2005 | Cole, J. W., Milner, D. M., Spinks, K. D. (2005). Calderas and caldera structures: a review. *Earth-Sci. Rev.* 69:1-26 | 10.1016/j.earscirev.2004.06.004 | verified-web | 2.1 |
| Christiansen2001 | Christiansen, R. L. (2001). The Quaternary and Pliocene Yellowstone Plateau volcanic field of Wyoming, Idaho, and Montana. USGS Prof. Paper 729-G | 10.3133/pp729G | from-v1-bib | 2.1, 4.1 |
| ClagueSherrod2014 | Clague, D. A., Sherrod, D. R. (2014). Growth and degradation of Hawaiian volcanoes. In *Characteristics of Hawaiian Volcanoes*, USGS Prof. Paper 1801, ch. 3, pp. 97-146 | 10.3133/pp18013 | from-v1-bib | 2.1, 4.1 |
| Sharp2006 | Sharp, W. D., Clague, D. A. (2006). 50-Ma initiation of Hawaiian-Emperor bend records major change in Pacific plate motion. *Science* 313:1281-1284 | 10.1126/science.1128489 | verified-web | 2.1 |
| ParsonsSclater1977 | Parsons, B., Sclater, J. G. (1977). An analysis of the variation of ocean floor bathymetry and heat flow with age. *J. Geophys. Res.* 82(5):803-827 | 10.1029/JB082i005p00803 | from-v1-bib | 2.1, 2.7 |
| DetrickCrough1978 | Detrick, R. S., Crough, S. T. (1978). Island subsidence, hot spots, and lithospheric thinning. *J. Geophys. Res.* 83(B3):1236-1244 | 10.1029/jb083ib03p01236 | verified-web | 2.1 |
| WattsTenBrink1989 | Watts, A. B., ten Brink, U. S. (1989). Crustal structure, flexure, and subsidence history of the Hawaiian Islands. *J. Geophys. Res.* 94(B8):10473-10500 | 10.1029/jb094ib08p10473 | verified-web | 2.1 |
| Wessel1993 | Wessel, P. (1993). A reexamination of the flexural deformation beneath the Hawaiian Islands. *J. Geophys. Res.* 98(B7):12177-12190 | 10.1029/93jb00523 | verified-web | 2.1 |
| TurcotteSchubert2014 | Turcotte, D. L., Schubert, G. (2014). *Geodynamics*, 3rd ed. Cambridge Univ. Press (flexure of thin elastic plates) | no DOI confirmed | needs-doi-check | 2.1 |
| BryanErnst2008 | Bryan, S. E., Ernst, R. E. (2008). Revised definition of Large Igneous Provinces (LIPs). *Earth-Sci. Rev.* 86:175-202 | 10.1016/j.earscirev.2007.08.008 | verified-web | 2.1 |
| CoffinEldholm1994 | Coffin, M. F., Eldholm, O. (1994). Large igneous provinces: Crustal structure, dimensions, and external consequences. *Rev. Geophys.* 32:1-36 | 10.1029/93rg02508 | verified-web | 2.1 |
| Courtillot2003 | Courtillot, V. E., Renne, P. R. (2003). On the ages of flood basalt events. *C. R. Geoscience* 335:113-140 | 10.1016/S1631-0713(03)00006-3 | from-v1-bib | 2.1, 4.1 |
| GoehringMorris2008 | Goehring, L., Morris, S. W. (2008). Scaling of columnar joints in basalt. *J. Geophys. Res.* 113:B10203 | 10.1029/2007jb005018 | verified-web | 2.1, 4.1 |
| GoehringMahadevanMorris2009 | Goehring, L., Mahadevan, L., Morris, S. W. (2009). Nonequilibrium scale selection mechanism for columnar jointing. *Proc. Natl. Acad. Sci. USA* 106:387-392 | 10.1073/pnas.0805132106 | verified-web | 2.1 |
| Hetenyi2012 | Hetenyi, G., Taisne, B., Garel, F., Medard, E., Bosshard, S., Mattsson, H. B. (2012; online 2011). Scales of columnar jointing in igneous rocks: field measurements and controlling factors. *Bull. Volcanol.* 74:457-482 | 10.1007/s00445-011-0534-4 | verified-web | 2.1 |
| Hon1994 | Hon, K., Kauahikaua, J., Denlinger, R., Mackay, K. (1994). Emplacement and inflation of pahoehoe sheet flows: Observations and measurements of active lava flows on Kilauea Volcano, Hawaii. *Geol. Soc. Am. Bull.* 106:351-370 | 10.1130/0016-7606(1994)106<0351:eaiops>2.3.co;2 | verified-web | 2.1 |
| CalvariPinkerton1998 | Calvari, S., Pinkerton, H. (1998). Formation of lava tubes and extensive flow field during the 1991-1993 eruption of Mount Etna. *J. Geophys. Res.* 103(B11):27291-27301 | 10.1029/97jb03388 | verified-web | 2.1 |
| Kauahikaua1998 | Kauahikaua, J., Cashman, K. V., Mattox, T. N., et al. (1998). Observations on basaltic lava streams in tubes from Kilauea Volcano, island of Hawai'i. *J. Geophys. Res.* 103(B11):27303-27323 | 10.1029/97jb03576 | verified-web | 2.1 |
| Sauro2020 | Sauro, F., Pozzobon, R., Massironi, M., De Berardinis, P., Santagata, T., De Waele, J. (2020). Lava tubes on Earth, Moon and Mars: A review on their size and morphology revealed by comparative planetology. *Earth-Sci. Rev.* 209:103288 | 10.1016/j.earscirev.2020.103288 | verified-web | 2.1, 5 |
| RowlandWalker1990 | Rowland, S. K., Walker, G. P. L. (1990). Pahoehoe and aa in Hawaii: volumetric flow rate controls the lava structure. *Bull. Volcanol.* 52:615-628 | no DOI confirmed (V1 saw only a search summary) | needs-doi-check | 2.1 |

### 6.2 Impact cratering

| Key | Reference | DOI / locator | Tag | Used in |
|---|---|---|---|---|
| Collins2005 | Collins, G. S., Melosh, H. J., Marcus, R. A. (2005). Earth Impact Effects Program. *Meteorit. Planet. Sci.* 40(6):817-840 | 10.1111/j.1945-5100.2005.tb00157.x | verified-web | 2.2, 4.2 |
| Melosh1989 | Melosh, H. J. (1989). *Impact Cratering: A Geologic Process*. Oxford Univ. Press, 245 pp | book, no DOI | from-v1-bib | 2.2 |
| GrieveTherriault2000 | Grieve, R. A. F., Therriault, A. M. (2000). Vredefort, Sudbury, Chicxulub: Three of a kind? *Annu. Rev. Earth Planet. Sci.* 28:305-338 | 10.1146/annurev.earth.28.1.305 | verified-web | 2.2 |
| Grieve2004 | Grieve, R. A. F., Therriault, A. M. (2004). Observations at terrestrial impact structures: Their utility in constraining crater formation. *Meteorit. Planet. Sci.* 39:199-216 | 10.1111/j.1945-5100.2004.tb00336.x | verified-web | 2.2 |
| Grieve1987 | Grieve, R. A. F. (1987). Terrestrial impact structures. *Annu. Rev. Earth Planet. Sci.* 15:245-270 | 10.1146/annurev.ea.15.050187.001333 | from-v1-bib (Crossref-verified by V1) | 2.2 |
| GrieveShoemaker1994 | Grieve, R. A. F., Shoemaker, E. M. (1994). The record of past impacts on Earth. In Gehrels, T. (ed.), *Hazards Due to Comets and Asteroids*, Univ. Arizona Press, 417-462 | chapter, no DOI | from-v1-bib | 2.2 |
| Hughes2000 | Hughes, D. W. (2000). A new approach to the calculation of the cratering rate of the Earth over the last 125 +- 20 Myr. *Mon. Not. R. Astron. Soc.* 317:429-437 | bibcode 2000MNRAS.317..429H (no DOI checked) | from-v1-bib | 2.2, 4.2 |
| Pike1980 | Pike, R. J. (1980). Control of crater morphology by gravity and target type: Mars, Earth, Moon. *Proc. 11th Lunar Planet. Sci. Conf.*, 2159-2189 | none found | from-v1-bib | 2.2 |
| Pike1985 | Pike, R. J. (1985). Some morphologic systematics of complex impact structures. *Meteoritics* 20(1):49-68 | 10.1111/j.1945-5100.1985.tb00846.x | from-v1-bib (Crossref-verified by V1) | 2.2, 4.2 |
| MeloshMcKinnon1978 | Melosh, H. J., McKinnon, W. B. (1978). The mechanics of ringed basin formation. *Geophys. Res. Lett.* 5(11):985-988 | 10.1029/gl005i011p00985 | verified-web | 2.2 |
| Morgan2016 | Morgan, J. V., Gulick, S. P. S., Bralower, T., et al. (2016). The formation of peak rings in large impact craters. *Science* 354:878-882 | 10.1126/science.aah6561 | verified-web | 2.2 |
| Baker2011 | Baker, D. M. H., Head, J. W., Schon, S. C., et al. (2011). The transition from complex crater to peak-ring basin on Mercury: New observations from MESSENGER flyby data and constraints on basin formation models. *Planet. Space Sci.* 59:1932-1948 | 10.1016/j.pss.2011.05.010 | verified-web | 2.2 |
| DavisonCollins2007 | Davison, T., Collins, G. S. (2007). The effect of the oceans on the terrestrial crater size-frequency distribution. *Meteorit. Planet. Sci.* 42(11):1915-1927 | 10.1111/j.1945-5100.2007.tb00550.x | from-v1-bib | 2.2 |
| BlandArtemieva2006 | Bland, P. A., Artemieva, N. A. (2006). The rate of small impacts on Earth. *Meteorit. Planet. Sci.* 41(4):607-631 | 10.1111/j.1945-5100.2006.tb00485.x | from-v1-bib (Crossref-verified by V1) | 2.2 |
| FassettThomson2014 | Fassett, C. I., Thomson, B. J. (2014). Crater degradation on the lunar maria: Topographic diffusion and the rate of erosion on the Moon. *J. Geophys. Res. Planets* 119:2255-2271 | 10.1002/2014JE004698 | from-v1-bib (Crossref-verified by V1) | 2.2 |
| Fernandes1997 | Fernandes, N. F., Dietrich, W. E. (1997). Hillslope evolution by diffusive processes: The timescale for equilibrium adjustments. *Water Resour. Res.* 33:1307-1318 | 10.1029/97WR00534 | from-v1-bib (Crossref-verified by V1) | 2.2 |
| Roering1999 | Roering, J. J., Kirchner, J. W., Dietrich, W. E. (1999). Evidence for nonlinear, diffusive sediment transport on hillslopes and implications for landscape morphology. *Water Resour. Res.* 35:853-870 | 10.1029/1998WR900090 | from-v1-bib (Crossref-verified by V1) | 2.2 |
| Mazrouei2019 | Mazrouei, S., Ghent, R. R., Bottke, W. F., Parker, A. H., Gernon, T. M. (2019). Earth and Moon impact flux increased at the end of the Paleozoic. *Science* 363:253-257 | 10.1126/science.aar4058 | verified-web | 2.2 |
| Hergarten2019 | Hergarten, S., Kenkmann, T. (2019). Comment on "Earth and Moon impact flux increased at the end of the Paleozoic". *Science* (2019), eaaw7471 | 10.1126/science.aaw7471 | verified-web | 2.2 |
| Hergarten2015 | Hergarten, S., Kenkmann, T. (2015). The number of impact craters on Earth: Any room for further discoveries? *Earth Planet. Sci. Lett.* 425:187-192 | 10.1016/j.epsl.2015.06.009 | verified-web | 2.2 |
| Johnson2014 | Johnson, B. C., Bowling, T. J. (2014). Where have all the craters gone? Earth's bombardment history and the expected terrestrial cratering record. *Geology* 42:587-590 | 10.1130/g35754.1 | verified-web | 2.2 |
| Schmieder2020 | Schmieder, M., Kring, D. A. (2020). Earth's impact events through geologic time: A list of recommended ages for terrestrial impact structures and deposits. *Astrobiology* 20:91-141 | 10.1089/ast.2019.2085 | verified-web | 2.2 |
| Phillips1992 | Phillips, R. J., Raubertas, R. F., Arvidson, R. E., et al. (1992). Impact craters and Venus resurfacing history. *J. Geophys. Res.* 97(E10):15923-15948 | 10.1029/92je01696 | verified-web | 2.2 |
| Strom1994 | Strom, R. G., Schaber, G. G., Dawson, D. D. (1994). The global resurfacing of Venus. *J. Geophys. Res.* 99(E5):10899-10926 | 10.1029/94je00388 | verified-web | 2.2 |
| HartmannNeukum2001 | Hartmann, W. K., Neukum, G. (2001). Cratering chronology and the evolution of Mars. *Space Sci. Rev.* 96:165-194 | 10.1023/a:1011945222010 | verified-web | 2.2 |

### 6.3 Karst, granite, sandstone, aeolian

| Key | Reference | DOI / locator | Tag | Used in |
|---|---|---|---|---|
| Dreybrodt1990 | Dreybrodt, W. (1990). The role of dissolution kinetics in the development of karst aquifers in limestone: a model simulation of karst evolution. *J. Geol.* 98:639-655 | 10.1086/629431 | verified-web | 2.3 |
| Gabrovsek2001 | Gabrovsek, F., Dreybrodt, W. (2001). A model of the early evolution of karst aquifers in limestone in the dimensions of length and depth. *J. Hydrol.* 240:206-224 | 10.1016/s0022-1694(00)00323-1 | verified-web | 2.3 |
| PWP1978 | Plummer, L. N., Wigley, T. M. L., Parkhurst, D. L. (1978). The kinetics of calcite dissolution in CO2-water systems at 5 to 60 degC and 0.0 to 1.0 atm CO2. *Am. J. Sci.* 278:179-216 | 10.2475/ajs.278.2.179 | verified-web | 2.3 |
| PlummerBusenberg1982 | Plummer, L. N., Busenberg, E. (1982). The solubilities of calcite, aragonite and vaterite in CO2-H2O solutions between 0 and 90 degC. *Geochim. Cosmochim. Acta* 46:1011-1040 | 10.1016/0016-7037(82)90056-4 | verified-web | 2.3 |
| BrookFolkoffBox1983 | Brook, G. A., Folkoff, M. E., Box, E. O. (1983). A world model of soil carbon dioxide. *Earth Surf. Process. Landforms* 8:79-88 | 10.1002/esp.3290080108 | verified-web | 2.3 |
| FordWilliams2007 | Ford, D. C., Williams, P. W. (2007). *Karst Hydrogeology and Geomorphology*. Wiley, Chichester | no DOI confirmed | needs-doi-check | 2.3 |
| White1988 | White, W. B. (1988). *Geomorphology and Hydrology of Karst Terrains*. Oxford Univ. Press | book, no DOI | needs-doi-check | 2.3 |
| Waltham2008 | Waltham, T. (2008). Fengcong, fenglin, cone karst and tower karst. *Cave and Karst Science* 35(3):77-88 | no DOI confirmed (not found via OpenAlex title search) | needs-doi-check | 2.3 |
| Williams1972 | Williams, P. W. (1972). Morphometric analysis of polygonal karst in New Guinea. *Geol. Soc. Am. Bull.* 83:761-796 | 10.1130/0016-7606(1972)83[761:maopki]2.0.co;2 | verified-web | 2.3 |
| Palmer1991 | Palmer, A. N. (1991). Origin and morphology of limestone caves. *Geol. Soc. Am. Bull.* 103:1-21 | 10.1130/0016-7606(1991)103<0001:oamolc>2.3.co;2 | verified-web | 2.3 |
| DrakeWigley1975 | Drake, J. J., Wigley, T. M. L. (1975). The effect of climate on the chemical erosion of carbonate rocks. *Quaternary Research* 5:77-82 (as recalled) | no DOI confirmed | needs-doi-check | 2.3 |
| Goldscheider2020 | Goldscheider, N., Chen, Z., Auler, A. S., et al. (2020). Global distribution of carbonate rocks and karst water resources. *Hydrogeol. J.* 28:1661-1677 | 10.1007/s10040-020-02139-5 | verified-web | 2.3 |
| BauerGottwein2011 | Bauer-Gottwein, P., Gondwe, B. R. N., Charvet, G., Marin, L. E., Rebolledo-Vieyra, M., Merediz-Alonso, G. (2011). Review: The Yucatan Peninsula karst aquifer, Mexico. *Hydrogeol. J.* 19:507-524 | 10.1007/s10040-010-0699-5 | verified-web | 2.3 |
| MylroieCarew1990 | Mylroie, J. E., Carew, J. L. (1990). The flank margin model for dissolution cave development in carbonate platforms. *Earth Surf. Process. Landforms* 15:413-424 | 10.1002/esp.3290150505 | verified-web | 2.3 |
| Hildebrand1995 | Hildebrand, A. R., Pilkington, M., Connors, M., Ortiz-Aleman, C., Chavez, R. E. (1995). Size and structure of the Chicxulub crater revealed by horizontal gravity gradients and cenotes. *Nature* 376:415-417 | 10.1038/376415a0 | verified-web | 2.3 |
| Perry1995 | Perry, E., Marin, L., McClain, J., Velazquez, G. (1995). Ring of cenotes (sinkholes), northwest Yucatan, Mexico: Its hydrogeologic characteristics and possible association with the Chicxulub impact crater. *Geology* 23:17-20 | 10.1130/0091-7613(1995)023<0017:rocsny>2.3.co;2 | verified-web | 2.3 |
| HanshawBack1980 | Hanshaw, B. B., Back, W. (1980). Chemical mass-wasting of the northern Yucatan Peninsula by groundwater dissolution. *Geology* 8:222-224 | no DOI confirmed | needs-doi-check | 2.3 |
| Smart2006 | Smart, P. L., Beddows, P. A., Coke, J., Doerr, S., Smith, S., Whitaker, F. F. (2006). Cave development on the Caribbean coast of the Yucatan Peninsula, Quintana Roo, Mexico. *GSA Special Paper* 404 (as recalled; mixing-zone dissolution) | no DOI confirmed | needs-doi-check | 2.3 |
| PurdyWinterer2001 | Purdy, E. G., Winterer, E. L. (2001). Origin of atoll lagoons. *Geol. Soc. Am. Bull.* 113:837-854 | 10.1130/0016-7606(2001)113<0837:ooal>2.0.co;2 | verified-web | 2.3, 2.7 |
| Lambeck2014 | Lambeck, K., Rouby, H., Purcell, A., Sun, Y., Sambridge, M. (2014). Sea level and global ice volumes from the Last Glacial Maximum to the Holocene. *Proc. Natl. Acad. Sci. USA* 111:15296-15303 | 10.1073/pnas.1411762111 | verified-web | 2.3, 2.6 |
| Jahns1943 | Jahns, R. H. (1943). Sheet structure in granites: its origin and use as a measure of glacial erosion in New England. *J. Geol.* 51:71-98 | 10.1086/625130 | verified-web | 2.4 |
| Martel2011 | Martel, S. J. (2011). Mechanics of curved surfaces, with application to surface-parallel cracks. *Geophys. Res. Lett.* 38:L20303 | 10.1029/2011GL049354 | verified-web | 2.4 |
| Martel2017 | Martel, S. J. (2017). Progress in understanding sheeting joints over the past two centuries. *J. Struct. Geol.* 94:68-86 | no DOI confirmed (OpenAlex title search found nothing) | needs-doi-check | 2.4 |
| Stock2012 | Stock, G. M., Martel, S. J., Collins, B. D., Harp, E. L. (2012). Progressive failure of sheeted rock slopes: the 2009-2010 Rhombus Wall rock falls in Yosemite Valley, California, USA. *Earth Surf. Process. Landforms* 37:546-561 | 10.1002/esp.3192 | verified-web | 2.4, 5 |
| Duhnforth2010 | Duhnforth, M., Anderson, R. S., Ward, D., Anderson, S. P. (2010). Bedrock fracture control of glacial erosion processes and rates. *Geology* 38:423-426 | 10.1130/g30576.1 | verified-web | 2.4, 2.6 |
| Krabbendam2011 | Krabbendam, M., Glasser, N. F. (2011). Glacial erosion and bedrock properties in NW Scotland: Abrasion and plucking, hardness and joint spacing. *Geomorphology* 130:374-383 | 10.1016/j.geomorph.2011.04.022 | verified-web | 2.4, 2.6 |
| Michel2008 | Michel, J., Baumgartner, L., Putlitz, B., Schaltegger, U., Ovtcharova, M. (2008). Incremental growth of the Patagonian Torres del Paine laccolith over 90 k.y. *Geology* 36:459-462 | 10.1130/g24546a.1 | verified-web | 2.4 |
| YoungWrayYoung2009 | Young, R. W., Wray, R. A. L., Young, A. R. M. (2009). *Sandstone Landforms*. Cambridge Univ. Press | no DOI confirmed | needs-doi-check | 2.5 |
| Bruthans2014 | Bruthans, J., Soukup, J., Vaculikova, J., et al. (2014). Sandstone landforms shaped by negative feedback between stress and erosion. *Nature Geosci.* 7:597-601 | 10.1038/ngeo2209 | verified-web | 2.5 |
| ZhangjiajieGeomorph | "Quartz sandstone peak forest landforms of Zhangjiajie Geopark, northwest Hunan Province, China: Pattern, constraints and comparison" (title seen on ResearchGate; authors and DOI not captured) | | needs-doi-check | 2.5 |
| ShaoLu2000 | Shao, Y., Lu, H. (2000). A simple expression for wind erosion threshold friction velocity. *J. Geophys. Res.* 105(D17):22437-22443 | no DOI confirmed | needs-doi-check | 2.5 |
| FrybergerDean1979 | Fryberger, S. G., Dean, G. (1979). Dune forms and wind regime. In McKee, E. D. (ed.), *A Study of Global Sand Seas*, USGS Prof. Paper 1052, 137-169 | no DOI confirmed | needs-doi-check | 2.5 |
| Lancaster1988 | Lancaster, N. (1988), source of the dune mobility index `M` (exact title and venue not identified this session) | not identified | needs-doi-check | 2.5 |
| Dong2009 | Dong, Z., et al. (2009). Geomorphological hierarchies for complex mega-dunes and their implications for mega-dune evolution in the Badain Jaran Desert (title seen on ResearchGate; authors and DOI not captured) | not captured | needs-doi-check | 4.3 |
| Bogli1964 | Bogli, A. (1964). Mischungskorrosion: ein Beitrag zum Verkarstungsproblem. *Erdkunde* 18:83-92 (as recalled) | no DOI confirmed | needs-doi-check | 2.3 |
| Plummer1975 | Plummer, L. N. (1975). Mixing of sea water with calcium carbonate ground water. *Geol. Soc. Am. Mem.* 142:219-236 (as recalled) | no DOI confirmed | needs-doi-check | 2.3 |
| Matthes1930 | Matthes, F. E. (1930). Geologic history of the Yosemite Valley. USGS Prof. Paper 160 (read only through the NPS web copy summary) | USGS series | needs-doi-check | 2.4 |
| WoodHead1976 | Wood, C. A., Head, J. W. (1976). Comparison of impact basins on Mercury, Mars and the Moon. *Proc. 7th Lunar Sci. Conf.*, 3629-3651 (V1 marks this a recollection, not verified; V1 read one table from a scan) | none found | needs-doi-check | 2.2 |
| Moore1974 | Moore, H. J., Hodges, C. A., Scott, D. H. (1974). Multiringed basins: illustrated by Orientale and associated features. *Proc. 5th Lunar Sci. Conf.*, 71-100 (V1: recollection, not verified; V1 notes this may not be the source of the 2.3-radii blanket limit for ordinary craters) | none found | needs-doi-check | 4.2 |
| Kok2012 | Kok, J. F., Parteli, E. J. R., Michaels, T. I., Karam, D. B. (2012). The physics of wind-blown sand and dust. *Rep. Prog. Phys.* 75:106901 | 10.1088/0034-4885/75/10/106901 | verified-web | 2.5 |
| KocurekLancaster1999 | Kocurek, G., Lancaster, N. (1999). Aeolian system sediment state: theory and Mojave Desert Kelso dune field example. *Sedimentology* 46:505-515 | 10.1046/j.1365-3091.1999.00227.x | verified-web | 2.5 |
| KocurekEwing2005 | Kocurek, G., Ewing, R. C. (2005). Aeolian dune field self-organization: implications for the formation of simple versus complex dune-field patterns. *Geomorphology* 72:94-105 | no DOI confirmed | needs-doi-check | 2.5 |
| WassonHyde1983 | Wasson, R. J., Hyde, R. (1983). Factors determining desert dune type. *Nature* 304:337-339 | 10.1038/304337a0 | verified-web | 2.5 |
| CourrechDuPont2014 | Courrech du Pont, S., Narteau, C., Gao, X. (2014). Two modes for dune orientation. *Geology* 42:743-746 | 10.1130/g35657.1 | verified-web | 2.5 |
| Gao2015 | Gao, X., Narteau, C., Rozier, O., Courrech du Pont, S. (2015). Phase diagrams of dune shape and orientation depending on sand availability. *Sci. Rep.* 5:14677 | 10.1038/srep14677 | verified-web | 2.5 |
| Andreotti2009 | Andreotti, B., Fourriere, A., Ould-Kaddour, F., Murray, B., Claudin, P. (2009). Giant aeolian dune size determined by the average depth of the atmospheric boundary layer. *Nature* 457:1120-1123 | 10.1038/nature07787 | verified-web | 2.5 |
| Livingstone2007 | Livingstone, I., Wiggs, G. F. S., Weaver, C. M. (2007). Geomorphology of desert sand dunes: A review of recent progress. *Earth-Sci. Rev.* 80:239-257 | no DOI confirmed | needs-doi-check | 2.5 |

### 6.4 Glaciers, fjords

| Key | Reference | DOI / locator | Tag | Used in |
|---|---|---|---|---|
| Ohmura1992 | Ohmura, A., Kasser, P., Funk, M. (1992). Climate at the equilibrium line of glaciers. *J. Glaciol.* 38(130):397-411 | 10.3189/S0022143000002276 | verified-web (record); coefficients `from-v1-bib`, not re-read | 2.6, 5 |
| OhmuraBoettcher2018 | Ohmura, A., Boettcher, M. (2018). Climate on the equilibrium line altitudes of glaciers: theoretical background behind Ahlmann's P/T diagram. *J. Glaciol.* | DOI not captured | verified-web (record only) | 2.6 |
| Braithwaite2008 | Braithwaite, R. J. (2008). Temperature and precipitation climate at the equilibrium-line altitude of glaciers expressed by the degree-day factor for melting snow. *J. Glaciol.* 54:437-444 | 10.3189/002214308785836968 | verified-web | 2.6 |
| Hock2003 | Hock, R. (2003). Temperature index melt modelling in mountain areas. *J. Hydrol.* 282:104-115 | 10.1016/s0022-1694(03)00257-9 | verified-web | 2.6 |
| CalovGreve2005 | Calov, R., Greve, R. (2005). A semi-analytical solution for the positive degree-day model with stochastic temperature variations. *J. Glaciol.* 51:173-175 | 10.3189/172756505781829601 | verified-web | 2.6 |
| Doran2002 | Doran, P. T., McKay, C. P., Clow, G. D., et al. (2002). Valley floor climate observations from the McMurdo dry valleys, Antarctica, 1986-2000. *J. Geophys. Res.* 107(D24):4772 | 10.1029/2001JD002045 | verified-web | 2.6 |
| Fountain2010 | Fountain, A. G., Nylen, T. H., Monaghan, A., Basagic, H. J., Bromwich, D. (2010). Snow in the McMurdo Dry Valleys, Antarctica. *Int. J. Climatol.* 30:633-642 | 10.1002/joc.1933 | verified-web | 2.6 |
| CuffeyPaterson2010 | Cuffey, K. M., Paterson, W. S. B. (2010). *The Physics of Glaciers*, 4th ed. Butterworth-Heinemann | book, no DOI confirmed | needs-doi-check | 2.6 |
| Hallet1979 | Hallet, B. (1979). A theoretical model of glacial abrasion. *J. Glaciol.* 23(89):39-50 | 10.3189/s0022143000029725 | verified-web | 2.6 |
| Hallet1996 | Hallet, B., Hunter, L., Bogen, J. (1996). Rates of erosion and sediment evacuation by glaciers: a review of field data and their implications. *Global Planet. Change* 12:213-235 | 10.1016/0921-8181(95)00021-6 | from-v1-bib | 2.6 |
| KoppesMontgomery2009 | Koppes, M. N., Montgomery, D. R. (2009). The relative efficacy of fluvial and glacial erosion over modern to orogenic timescales. *Nature Geosci.* 2:644-647 | 10.1038/ngeo616 | verified-web | 2.6 |
| Herman2015 | Herman, F., Beyssac, O., Brughelli, M., et al. (2015). Erosion by an Alpine glacier. *Science* 350:193-195 | 10.1126/science.aab2386 | verified-web | 2.6 |
| Egholm2009 | Egholm, D. L., Nielsen, S. B., Pedersen, V. K., Lesemann, J.-E. (2009). Glacial effects limiting mountain height. *Nature* 460:884-887 | 10.1038/nature08263 | verified-web | 2.6 |
| HiranoAniya1988 | Hirano, M., Aniya, M. (1988). A rational explanation of cross-profile morphology for glacial valleys and of glacial valley development. *Earth Surf. Process. Landforms* 13:707-716 | 10.1002/esp.3290130805 | verified-web | 2.6 |
| Anderson2006 | Anderson, R. S., Molnar, P., Kessler, M. A. (2006). Features of glacial valley profiles simply explained. *J. Geophys. Res.* 111:F01004 | 10.1029/2005jf000344 | verified-web | 2.6 |
| Harbor1988 | Harbor, J. M., Hallet, B., Raymond, C. F. (1988). A numerical model of landform development by glacial erosion. *Nature* 333:347-349 | 10.1038/333347a0 | verified-web | 2.6 |
| Oskin2005 | Oskin, M., Burbank, D. W. (2005). Alpine landscape evolution dominated by cirque retreat. *Geology* 33:933-936 | 10.1130/g21957.1 | verified-web | 2.6 |
| BarrSpagnolo2015 | Barr, I. D., Spagnolo, M. (2015). Glacial cirques as palaeoenvironmental indicators: Their potential and limitations. *Earth-Sci. Rev.* 151:48-78 | 10.1016/j.earscirev.2015.10.004 | verified-web | 2.6 |
| Kessler2008 | Kessler, M. A., Anderson, R. S., Briner, J. P. (2008). Fjord insertion into continental margins driven by topographic steering of ice. *Nature Geosci.* 1:365-369 | 10.1038/ngeo201 | verified-web | 2.6 |
| NesjeWhillans1994 | Nesje, A., Whillans, I. M. (1994). Erosion of Sognefjord, Norway. *Geomorphology* 9:33-45 | 10.1016/0169-555x(94)90029-9 | verified-web | 2.6 |
| Glasser2008 | Glasser, N. F., Jansson, K. N., Harrison, S., Kleman, J. (2008). The glacial geomorphology and Pleistocene history of South America between 38 degS and 56 degS. *Quat. Sci. Rev.* 27:365-390 | no DOI confirmed | needs-doi-check | 2.6 |

### 6.5 Reefs

| Key | Reference | DOI / locator | Tag | Used in |
|---|---|---|---|---|
| Darwin1842 | Darwin, C. R. (1842). *The Structure and Distribution of Coral Reefs*. London: Smith, Elder and Co. (Darwin Online: darwin-online.org.uk, item F271) | book, no DOI | verified-web | 2.7 |
| Kleypas1999 | Kleypas, J. A., McManus, J. W., Menez, L. A. B. (1999). Environmental limits to coral reef development: Where do we draw the line? *Am. Zool.* 39:146-159 | 10.1093/icb/39.1.146 | verified-web | 2.7 |
| Toomey2013 | Toomey, M., Ashton, A., Perron, J. T. (2013). Profiles of ocean island coral reefs controlled by sea-level history and carbonate accumulation rates. *Geology* 41:731-734 | 10.1130/G34109.1 | verified-web | 2.7, 5 |
| BosscherSchlager1992 | Bosscher, H., Schlager, W. (1992). Computer simulation of reef growth. *Sedimentology* 39:503-512 | 10.1111/j.1365-3091.1992.tb02130.x | verified-web | 2.7 |
| Montaggioni2005 | Montaggioni, L. F. (2005). History of Indo-Pacific coral reef systems since the last glaciation: Development patterns and controlling factors. *Earth-Sci. Rev.* 71:1-75 | 10.1016/j.earscirev.2005.01.002 | verified-web (numbers used here are recalled: needs-doi-check on the cited rates) | 2.7 |
| Dullo2005 | Dullo, W.-C. (2005). Coral growth and reef growth: a brief review. *Facies* 51:33-48 | 10.1007/s10347-005-0060-y | verified-web (rates recalled) | 2.7 |
| Ramalho2013 | Ramalho, R. S., Quartau, R., Trenhaile, A. S., Mitchell, N. C., Woodroffe, C. D., Avila, S. P. (2013). Coastal evolution on volcanic oceanic islands: A complex interplay between volcanism, erosion, sedimentation, sea-level change and biogenic production. *Earth-Sci. Rev.* 127:140-170 | 10.1016/j.earscirev.2013.10.007 | verified-web | 2.7 |
| Grigg1982 | Grigg, R. W. (1982). Darwin Point: A threshold for atoll formation. *Coral Reefs* 1:29-34 | 10.1007/bf00286537 | verified-web | 2.7 |
| LaddSchlanger1960 | Ladd, H. S., Schlanger, S. O. (1960). Drilling operations on Eniwetok Atoll. USGS Prof. Paper 260-Y, 863-903 (end page differs by source) | no DOI confirmed | verified-web (citation record via Springer encyclopedia entries); depth figure unconfirmed | 2.7 |

---

### 6.6 Non-peer-reviewed web sources consulted (context only; every number taken from them is tagged `web`)

| Source | Used for |
|---|---|
| USGS Mauna Loa and Active Volcanoes pages (via V1) | Mauna Loa height, subaerial/submarine split |
| Wikipedia: Kazumura Cave, Giant's Causeway, Columnar jointing, Sognefjord, Namib, Wulingyuan, Half Dome Granodiorite, Ha Long Bay | site dimensions (flagged `web`; replace by primary sources before use as calibration targets) |
| UNESCO World Heritage documents (Ha Long Bay, Chicxulub ring of cenotes tentative list) | island counts, cenote counts and ring radius |
| NPS Yosemite geology pages; USGS Prof. Paper 160 (NPS web copy) | Half Dome shape history |
| USGS PHREEQC documentation, RATES section (water.usgs.gov) | PWP rate constants as coded |
| Darwin Online (darwin-online.org.uk) | record of Darwin 1842 |

### 6.7 Count

verified-web 88, from-v1-bib 19, needs-doi-check 24 reference entries (cells counted in the tables of 6.1 to 6.5, 2026-11-29). Total 131.

---

## 7. Hand-off checklist for the implementing agent

1. Choose one published `(K_g, l)` pair for glacial erosion; do not mix. Prefer `l = 2.02, K_g = 2.7e-7` (Herman et al. 2015) or the linear pair for stability.
2. Replace the Ohmura gate by mass balance (F.1) plus the nucleation/persistence pair (F.2); have `A_nuc` and `A_min` reviewed.
3. Implement registries without private subsidence; check the assertion in A.2.
4. Implement `c_eq` from the Plummer-Busenberg polynomials once at start-up (a 4-column lookup `(T, log P_CO2)` is enough) and use Brook's relation for `P_CO2`.
5. Read before coding: Ohmura 1992 Table 3 (coefficients, data range), Martel 2011 (exact stress form), Sauro 2020 (size ratios), Karatson 2010 (profile form), Toomey 2013 (the `(s, G)` window numbers), Kleypas 1999 Table (the limits), Waltham 2008 (tower vs cone discrimination). None of these full texts were opened in this session.
6. Calibrate all `calib` values listed in section 4 against an ensemble, not a single seed.
