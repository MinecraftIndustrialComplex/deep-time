# 03 - Fluvial Geomorphology, Stratified Incision, Knickpoint Waterfalls, Escarpment Retreat and Natural Wonders

Status: research specification, Deep Time V2 (Deep Physics Research Agent #3), 2026-11-29.
Scope: how Grand Canyon, Niagara, Victoria, Angel Falls, tepuis, Monument Valley, great escarpments,
deltas, meanders, alluvial fans, endorheic salt flats and the Channeled Scablands emerge from
physics on the cubed-sphere macro mesh (`N = 64..128`, 78 to 156 km cells) plus on-demand
`deeptime-synth`, without an L3 raster bake.
Companion docs: `docs/ARCHITECTURE.md` (sections 3.3 and 4), V1 archive tag `v1.0-archive`.
No Rust source was changed for this document.

## 0. How to read this document

### 0.1 Citation tags (applied to every reference in section 6 and to inline claims)

| Tag | Meaning |
|---|---|
| `verified-web` | Title, authors, venue, volume, pages and DOI matched in Crossref (queried 2026-11-29), and/or the claim was read in a publisher, agency or repository abstract/page returned by web search in this session. A tag on a numeric claim means a web page quoting the paper was read, not that the paper's PDF was read. |
| `from-v1-bib` | Entry and claim carried from the V1 bibliography (`v1.0-archive:docs/science/bibliography.md`), whose stage 1 had checked most entries against Crossref. Where V1 recorded "DOI from memory" it is repeated here as `needs-doi-check`. |
| `needs-doi-check` | The work is real to the best of my knowledge but no DOI or metadata could be matched this session, or a coefficient is quoted from memory. Do not cite a DOI or a number tagged this way in code comments before checking. |

Numbers with no source in the text are either derived here (marked "derived") or Earth facts from
memory (marked "memory", approximate; to be re-checked before they become test thresholds).
Nothing in this document is a founder rule: every threshold is a physical or calibration parameter,
and every choice that changes an architecture or interface is listed in section 7 for Ben.

### 0.2 Corrections to the research brief (found while verifying)

- Haviv et al. 2010 (waterfalls with resistant caprock) is Haviv, Enzel, **Whipple**, Zilberman,
  Stone, Matmon, Fifield, not Pelletier/Jaiswara. `verified-web`.
- "Forte et al. 2016" is Forte, **Yanites**, Whipple, "Complexities of landscape evolution during
  incision through layered stratigraphy with contrasts in rock strength", ESPL 41. "Perne et al.
  2017" is Perne, Covington, Thaler, Myre, "Steady state, erosional continuity, and the topography
  of landscapes developed in layered rocks", ESurf 5. Both `verified-web`.
- Hayakawa and Matsukura 2003 is "Recession rates of waterfalls in Boso Peninsula, Japan, and a
  predictive equation" (ESPL 28:675-684). Its equation is an empirical force/resistance regression
  (variables: drainage area, annual precipitation, fall width and height, unconfined compressive
  strength). **The coefficients and exponents could not be read this session**, so this document
  does not quote them (section 2.5 gives the dimensional form and says how to fit it).
- Larsen and Lamb 2016 is about **Moses Coulee**, and its result is that erosion thresholds make
  the inferred megaflood discharge 5 to 10 times smaller than "bank-full" estimates. It is not a
  Palouse cataract retreat law. `verified-web` (abstract-level).
- Scheingross and Lamb 2017 is a plunge-pool erosion model (vertical drilling dominates in
  homogeneous rock; roughly 10 times faster than lateral erosion). It is **not** a retreat-velocity
  formula; the retreat law used below comes from Haviv et al. 2010 plus a dimensional force/resistance
  law (section 2.5). `verified-web`.
- Ollier 1985 could not be matched to a DOI; treated `needs-doi-check`.

### 0.3 Lessons carried from V1 (read first; they set the design)

These are measured V1 outcomes (`v1.0-archive:docs/science/erosion-and-sediment.md`, `rivers-and-lakes.md`,
`young-landscape-and-amplifier.md`, `crates/deeptime-core/src/hydro/mod.rs`), not opinions.

1. **The plateau problem.** With calibrated stream power (K = 1.5e-9 m^-1 yr^-1, n = 2, m = 1,
   S_c = 0.15 on 4.8 km cells, chosen against Montgomery and Brandon 2002 rates, RMS log error 0.25),
   flat high ground still wore at 63 to 141 m/Myr against under 10 m/Myr for southern Tibet and the
   Altiplano interiors. Controlled plateau tests showed: the escarpment's knickpoint crosses the
   whole plateau inside one 2 Myr step (celerity C = n K A^m S^(n-1) grows with the large area the
   escarpment rivers collect); diffusion protects the plateau by rounding the lip (125 vs 305 m/Myr
   without it); the critical slope cut nothing on the plateau; a terminal lake at the centre saved
   almost nothing (132 vs 125 m/Myr). Only less runoff slowed it. Closing basins (internally
   drained fraction 0.13 of land vs Earth's about 0.20) lowered closed-catchment wear to 53 m/Myr,
   still 3 to 5 times Tibet. **Implication: plateau and escarpment survival cannot come from tuning
   K, kappa or S_c. It needs (a) an erosion threshold, (b) discrete caprock escarpment retreat
   decoupled from the plateau's own wear, (c) closed-basin hydrology with transmission losses, and
   (d) frozen ground that does not generate liquid runoff.**
2. **Resolution laws.** With m = 1, n = 2 a self-similar landform erodes at the same m/Myr at any
   cell width (A grows as L^2, S^2 falls as 1/L^2), but knickpoint celerity grows with L and
   diffusion grows as 1/L^2. The critical slope is relief over a window, so a fixed S_c is scale
   dependent (DiBiase et al. 2010 read: about 0.13 to 0.20 over 10 km, 0.25 to 0.29 over 5 km, 0.34
   to 0.40 over 2 km). `from-v1-bib`.
3. **Step length matters.** Implicit n = 2 stream power erodes fast-eroding ground less in one long
   step than in several short ones (V1 young stage: -15.1 blocks in four steps vs -8.0 in one). K is
   calibrated against one fixed step; do not change the step without re-fitting.
4. **Hydrology on a lake chain.** V1's water-balance lakes (open overflowing, closed terminal,
   playa, dry, frozen) with a basin hypsometry solve worked and are kept: an upstream lake that does
   not spill passes nothing on, so lakes are solved in upstream-first order.
5. **Branching forms worked as procedural overlays.** V1 delivered floodplains, sine-generated
   meanders (lambda = 10.9 w, sinuosity from the Leopold and Wolman slope line), braids (two threads
   per island, thread width 0.9, depth 0.75), Bull-law fans and BQART-supplied deltas as
   *post-process geometry that does not change the solver*. That separation is kept; the cost to
   remove is the raster bake (V1: 0.2 to 0.4 s per steep-texture pass, 2.87 GB peak).
6. **Steep ground in a heightfield.** V1's jag and cliff bands needed 24 blocks of run so that the
   4-block density corners could draw a cliff; heightfields cannot make overhangs. V2's tall
   `y = -256..1023` column and `sample_point_3d` can.
7. **Rivers drawn wider than true scale by design** (2.2 to 2.6 % of land vs Earth's 0.58 %,
   Allen and Pavelsky 2018). Keep the principle: widen *across* the channel only, keep depth and
   along-channel length true, record the physical width.

## 1. Scope and natural-wonders mapping

Game scale (read from `crates/deeptime-synth/src/lib.rs` `HeightMapping::minecraft_tall` and
`docs/HANDOFF.md`): vertical 10.5 m per block above sea level (30 m below), horizontal
`W_blocks = 16,384..65,536` around the equator, that is **2.44 to 0.61 km per block**. Macro cell
spacing is `dx = (pi/2) R / N`: 156.4 km (N = 64), 104.2 km (96), 78.2 km (128); cell area 20,755,
9,224, 5,189 km^2; 24,576 to 98,304 cells. A cell is 64 to 256 blocks wide at 611 m per block.
The vertical-to-horizontal anisotropy is 58 : 1 (true slope 0.0172 reads as 1 block per block).

| Wonder | Governing physical law (section) | Macro data stored (per cell/link) | Synth representation (on demand) | Earth benchmark (tag in section 4) |
|---|---|---|---|---|
| Grand Canyon | Antecedent incision by an exotic high-Q river across a slowly eroding arid layered plateau; K(z) series incision; cliff retreat `v = E_weak / S_weak` per unit (2.3, 2.4, 2.6) | rim elevation `s`, thalweg `b`, depth `D = s - b`, per-unit first-exposure time `t_exp[u]`, column units and strengths, Q | Canyon cross-section from the strata stack: vertical cliffs, benches of width `R_u - R_(u+1)`, inner gorge, distance-to-centreline field | 1.6 to 1.8 km deep, 0.1 to 0.2 mm/yr, rim-to-rim 0.2 to 29 km |
| Niagara Falls | Caprock over weak shale, undercutting-limited retreat `v_k = r_s`, bounded overhang `L_c` (2.5) | knickpoint record `{s, s_birth, H, t_cap, unit ids, w_crest}` on the river link | Vertical 51 m face, overhang up to `L_c`, plunge pool, gorge polyline from `s` to `s_birth` | 11 km in 12.5 ka, about 1 m/yr, now about 0.1 m/yr |
| Victoria Falls | Jointed basalt, plucking along fractures, zigzag gorges (2.5 class C) | knickpoint record + joint azimuth set `{phi_1, phi_2}`, `H`, `w_crest` | Wide 108 m curtain, gorge polyline with joint-controlled zigzag (heading flips between two azimuths) | 42 to 80 mm/yr, 1.7 km wide |
| Angel Falls | Hanging stream over a tall massive-quartzite escarpment; tiny plateau catchment, weathering-limited scarp (2.6) | escarpment record `{c, n, H_s, t_cap, v_e}`, catchment area above lip `A_top`, lip Q | Free-fall height `H_f = H_s - H_talus`, mist/wind-sheared sheet when Q below threshold, deep alcove at base | 979 m total, 807 m uninterrupted |
| Tepuis | Threshold-limited plateau top + parallel scarp retreat of a very resistant cap + closed/karstic top drainage (2.2, 2.6) | cap-coverage fraction `c`, `n`, `v_e`, top-surface erosion threshold | Flat tops, 400 to 1,000 m vertical walls, talus skirts, isolated outliers | summits 900 to 1,600 m above surroundings |
| Monument Valley | Resistant sandstone over weak shale; scarp retreat past a dissected cap leaves isolated buttes with lifetime `W_0 / (2 v_e)` (2.6) | `c`, remnant statistics (number density `n_b`, width `W_b`), `H_s` | Mesas and buttes sampled from a remnant point process, cliff-talus-cliff profile | buttes 100 to 300 m high (memory) |
| Great escarpments | Passive-margin coastal base-level contrast, divide migration, caprock-stripped scarp (2.6) | `c`, `n`, `v_e`, divide-contrast `E_coast - E_inland`, chi | Escarpment line from interface reconstruction of `c`, amphitheatre heads at river crossings | Drakensberg retreat 50 to 95 m/Myr |
| River deltas | BQART load, avulsion at backwater length `L_b = h/S`, mouth-bar bifurcation (2.7) | per-mouth `{Q, Q_s, T, relief, lake-trap, outflow azimuth}`, apex id | Lobe plan form, distributaries as chains, shoreline from `Q_s` accommodation | delta land about 0.57 % of land |
| Meanders and oxbows | Sine-generated curve, `lambda = 10.9 w`, Leopold-Wolman pattern threshold, Howard-Knutson / Ikeda-Parker-Sawai migration (2.7) | per-link sinuosity class, valley slope, `Q_bf`, belt width | Hash-deterministic centreline displacement, scroll bars, oxbow lakes at neck cutoff | sinuosity 1.1 to 2.0 |
| Alluvial fans | Bull laws, apex at abrupt slope break, supply-limited deposit (2.7) | apex flag, `A_D`, fan axis azimuth | Cone of slope `S_F`, fan area `A_F`, braided distributaries | `A_F = 1.3 A_D^0.88`, `S_F = 0.022 A_D^-0.32` (mi^2) |
| Endorheic salt flats | Closed-basin water balance `I + P A_L = E A_L` (Langbein), solute mass balance, evaporite accumulation (2.1) | `closed_fraction`, basin id, level, `H_evap`, brine class | Dead-flat pan, polygonal crust, shallow sheet-flood skin, fringing alluvial fan and playa | Uyuni about 10,000 km^2, near-zero relief |
| Channeled Scablands | Ice-dam breach flood `Q_p`, threshold plucking, cataract retreat in jointed basalt (2.8) | event record `{V, H_d, W_b, path, peak unit power per link}`, `scabland_intensity` | Coulees, dry falls, rock basins, giant bars from stored per-link peak power and cataract positions | 2,184 km^3, 17 Mm^3/s near the dam |

## 2. Governing equations (SI; symbols in 2.0)

### 2.0 Notation

`h` surface height (m); `b` thalweg (channel bed) height; `s` rim or plateau-surface height;
`D = s - b` incision depth; `U` rock uplift rate (m/s or m/yr, stated per use); `A` drainage area
(m^2); `Q` water discharge (m^3/s); `S` channel slope (-); `L` link length (m); `a_i` cell area;
`K_f` fluvial erodibility (units depend on m); `m`, `n` stream-power exponents; `G` deposition
coefficient (-); `kappa` hillslope diffusivity (m^2/yr); `S_c` critical hillslope slope;
`rho`, `rho_w` rock and water density (2,650 to 2,700 and 1,000 kg/m^3); `g` 9.81 m/s^2 (scaled by
planet `g`); `sigma_t` rock tensile strength (Pa); `t_u` unit thickness (m); `E` vertical erosion
rate (m/yr unless stated).

### 2.1 Drainage routing, lakes, playas and evaporite pans

**Routing.** Priority-Flood with epsilon (Barnes, Lehman and Mulla 2014; `O(N log N)`; V1 used
Algorithm 3 with the pit queue of Algorithm 4) gives each cell its spill level `F_i` and receiver.
Each cell drains to its steepest strictly lower neighbour on `F`, else (flats, lakes) to the cell it
was reached from. Flat resolution follows Barnes, Lehman and Mulla 2014 part 2 (`from-v1-bib`). For
lake hierarchies use Fill-Spill-Merge (Barnes, Callaghan and Wickert 2021): depressions fill with
local runoff, spill, and merge, so a closed lake receives exactly the water that reaches it. At
24,576 to 98,304 cells all of this is milliseconds per call; the guard is correctness at face seams
(use the cubed-sphere 8-neighbour adjacency of ARCHITECTURE section 2). Cordonnier, Bovy and Braun
2019 is the linear-complexity alternative.

**Discharge.** `Q_i = r_i a_i + sum_(donors d) T_d Q_d` where `r_i` is liquid runoff (rain and melt
less evapotranspiration; V1: Fu/Budyko; zero where the warmest month is below freezing) and `T_d in
[0,1]` is a *transmission factor*. `T_d = 1` for through-flowing exotic rivers (Colorado, Nile). Loss
over a reach is `Q_loss = min(Q_d, E_ch w L)`, channel evaporation over its width; this is what keeps
a large river alive across an arid plateau, and it is the first requirement for Grand Canyon
(section 2.4). V1's cell-local Budyko runoff alone cannot make an exotic river.

**Water-balance lakes** (Langbein 1961, `from-v1-bib`; Garcia-Castellanos 2006 for opening of closed
basins). For a depression with hypsometry `A_L(z)` (area under level `z`; summed by height, no
iteration over the grid, as V1's `Budget`):

- Inflow `I = sum Q_in + P_L A_L(z)`, evaporation loss `Ev(z) = E_L A_L(z)`.
- **Open overflowing lake:** `I(z_spill) >= Ev(z_spill)`. Level `z_L = z_spill`, outflow `Q_out = I - Ev`.
- **Closed (endorheic) lake:** `I(z_spill) < Ev(z_spill)`. Level `z_L` solves `I(z_L) = Ev(z_L)` over
  the hypsometry. `Q_out = 0`. A lake inside the basin that the terminal lake rises over merges.
- **Playa:** closed with `A_L < A_min` or depth `< d_min` (V1: `lake_min_area_km2`,
  `lake_min_depth_blocks`): water that arrives evaporates off the floor; flooded fraction
  `f_w = min(1, I / (E_L A_pan))`.
- **Dry:** no inflow.
- **Frozen lake:** mean annual `T < 0 C`: ice-covered; nothing melts below the freeze line.

Evaporation `E_L` is pan-scale: about 1.1 to 1.7 m/yr for tropical high-altitude closed lakes (V1:
Titicaca 1.10 to 1.27 m/yr; Tibet 0.65 to 1.3 m/yr; V1 used `200 + 60 T+` mm/yr, about half of
Tibet, a known low bias). Sub-grid pans: macro cells of 5,200 to 20,800 km^2 cannot hold every
basin (Salar de Uyuni is 1.7 cells at N = 128). Each macro cell therefore stores
`closed_fraction phi_cb` (area share that drains internally, from tectonic basin-and-range spacing
and aridity). Its inflow share `phi_cb Q` is removed from routing and ends in a sub-grid pan of area
`A_pan = phi_cb Q_in / E_L` bounded by `phi_cb a_i`. V1 internal closure reached only 0.13 of land
against Earth's about 0.20 (Garcia-Castellanos et al. 2003 as quoted by V1); sub-grid closure is how
V2 fixes that without finer cells.

**Evaporite pan (Salar de Uyuni).** A closed pan receives solute load `J_s = sum c_k Q_in,k` (kg/s,
from the V1 chemical-denudation lane: weathering flux times basin area). Mass balance for the
evaporite layer `H_e`: `dH_e/dt = J_s / (rho_e (1 - phi_e) A_pan)`, `rho_e` about 2,160 kg/m^3 for
halite, porosity `phi_e` about 0.4 to 0.5 for the upper crust. Mineral sequence by brine evolution
follows the closed-basin pathway (Hardie and Eugster 1970, `needs-doi-check`; Lowenstein and Hardie
1985): carbonate, then sulphate (gypsum), then chloride (halite), then bittern salts; tag the pan
with the facies reached by `J_s / (E_L A_pan)` ratio relative to saturation. Check: Uyuni holds about
63e9 t of halite (web, one source), about 2.9 m of pure halite over 10,000 km^2 (derived), against a
crust up to about 11 m thick when porosity is counted (web). Flatness: a perennially wetted pan has
the water table as a level surface; synth relief on a pan is forced to zero amplitude (section 5).

### 2.2 FastScape implicit stream power with sediment, and hillslopes

**Stream power with deposition** (Whipple and Tucker 1999; Braun and Willett 2013; Yuan et al. 2019):

```
dh/dt = U - K_f A^m S^n + (G / A) Q_s,        S = (h_i - h_r(i)) / L_i  (steepest receiver)
Q_s,i = a_i (U_i - dh_i/dt) + sum_(donors d) Q_s,d          [m^3/yr]
```

`G = 0` recovers the detachment-limited Braun and Willett form; `G ~ 1` transport-limited. Marine
extension (Yuan et al. 2019 ESPL/EPSL) handles deposition below sea level. Contrast: ARCHITECTURE
section 3.3 writes `(G/Q) Q_s`; use drainage area `A` in the denominator as in Yuan et al.

**Implicit solve, n = 1 (Braun and Willett 2013).** Process nodes receiver-first (stack order) and set

```
F_i = dt K_f A_i^m / L_i
h_i(t+dt) = [ h_i(t) + dt U_i + F_i h_r(i)(t+dt) ] / (1 + F_i)
```

Unconditionally stable, `O(N)`. For `n != 1` use one Newton iteration per node. Yuan et al. 2019
give the per-node closed form including `G Q_s` (their appendix; not reproduced here). In V1 the
`n = 2`, `m = 1` ratio `m/n = 0.5` was used; see the trap in section 5.1 (Kwang and Parker 2017).

**Thresholds and variable discharge.** A bedrock channel erodes only when forcing exceeds a
threshold and discharge varies (Lague, Hovius and Davy 2005; Lague 2014; DiBiase and Whipple 2011,
`needs-doi-check`). Replace `K_f A^m S^n` by

```
E_f = K_f [ (Q*)^m S^n - psi_c ]+ ,      or the stochastic form  E_f = K_f A^m S^n  integrated over p(Q)
                                                                       with threshold  tau_c
```

with Q* the effective (not mean) discharge. This is what holds a tepui top, a Monument Valley mesa or
an Altiplano surface at under 10 m/Myr while a trunk river still incises: small `A` times small `S`
falls below `psi_c`. It resolves V1's lesson 1(a) at no cost in `O(N)` (the scheme remains explicit in
the threshold, implicit in the slope). Braun 2023 (ESSOAr preprint) proposes an implicit threshold
solver (`needs-doi-check` for the published version).

**Hillslopes (Roering, Kirchner and Dietrich 1999; Roering 2001).**

```
q_h = - kappa grad(h) / [ 1 - (|grad(h)| / S_c)^2 ] ,       dh/dt|_hill = - div(q_h) (rho_s/rho_r factor omitted)
```

`kappa = 0.0036 m^2/yr` (0.0031 to 0.0045), measured on Oregon Coast Range hillslopes tens of metres
long (V1 ERO-177). At 78 to 156 km cells diffusion is numerically negligible (relaxation time
`L^2 / kappa` is of order 10^12 yr), so macro hillslope relief is a **closure**, not a PDE:

```
R_sub = S_c,eff * ell_h ,       ell_h = 1 / (2 D_d)      (D_d = drainage density, from climate and lithology)
```

Montgomery and Brandon 2002: `E = 0.01 + 2.5e-4 Rz / (1 - (Rz/1500)^2)` mm/yr with `Rz` in m, limiting
relief `Rc = 1,500 m` over a 10 km circle (`S_c = 0.15`), and `E = 1.4e-6 Rz^1.8` over all regions
(V1 read). Schmidt and Montgomery 1995 supports strength-limited relief. `S_c` is scale dependent
(DiBiase et al. 2010; V1 interpolation `0.15 (L/10 km)^-0.5`, "this project's interpolation, not a
value the sources state"). At macro scale `R_sub` is computed against the 10 km window
(`S_c = 0.15` with `ell = 10 km`) and then applied to the macro rate fit, not to link slopes.

**Two-state macro column (design).** FastScape's nodal height is a **channel** height. Store both
`b_i` (thalweg) and `s_i` (rim or interfluve surface), `D_i = s_i - b_i >= 0`. Then:

- `b` evolves by 2.2 stream power with `K(z)` from 2.3 (and uplift `U`).
- `s` evolves by `ds/dt = U - E_top`, where `E_top` is the threshold law on the interfluve
  (cap or plateau top: `E_top` is `E_f` evaluated at interfluve `A` and slope, plus chemical
  denudation, plus mass movement `E_mw` when `D` exceeds `R_sub`).
- Canyon dissection fraction `phi_c = min(1, w_rim L_ch / a_i)` with `w_rim` from 2.4 and `L_ch` the
  channel length in the cell.
- **Mass closure (an invariant, to be a unit test):** the cell-mean height equals
  `<h>_i = s_i - D_i phi_c / 2` (V-shaped canyons; for a stepped wall use the exact integral
  `<h>_i = s_i - (1/a_i) integral over canyon of (s - z) dA`). The rock volume removed from the cell is
  `dV = a_i (d<h>/dt)` and enters `Q_s` through 2.2. No synth feature may add or remove mass beyond
  this closure. This is how a canyon 15 km wide and 1.8 km deep sits inside a 78 km cell and still
  changes `<h>` by only `D phi_c / 2` (about 100 to 200 m at `phi_c` 0.2).

### 2.3 Vertical stratified erodibility `K(z)`: cliff-and-bench canyon walls

Per macro cell keep the compact stratigraphic column (ARCHITECTURE section 3.3: unit id, thickness,
depth). Each unit `u` carries `t_u`, dip, `sigma_t,u` (or a class), joint spacing `j_u`, and hence

```
K_u = K_ref (sigma_ref / sigma_t,u)^2        (Sklar and Dietrich 2001: incision ~ sigma_t^-2)
Lambda_u = K_u / K_ref                       (erodibility contrast; Stock and Montgomery 1999: orders of magnitude)
```

**Series incision (exact at fixed A, S).** A bed lowering through units in series has the
thickness-weighted harmonic mean:

```
E_eff = (sum t_u) / sum(t_u / E_u) ,  E_u = K_u A^m S^n   =>   K_eff = (sum t_u) / sum(t_u / K_u)
```

so a thin hard cap over thick shale incises at the shale's rate once it is breached, and at the cap's
rate while it is the bed. At each macro step the bed lowering `Delta b` is distributed through
the units it passes (units ordered by `z_top,u(x) = z_u0 + g . (x - x_0)`, with dip `g` from
`deeptime-noddy`), and for each unit first crossed record `t_exp[u]` (first time a unit's top is below
the thalweg and its outcrop faces the canyon wall). That is 4 bytes per unit per cell.

**Cliff-former vs slope-former.** `Lambda_u < Lambda_c` (resistant, about 0.2 to 0.3 of the column's
median) means cliff-former, else slope-former. Wall slope: cliff `S_u >= 2` (63 degrees and up,
typically near vertical, bounded below by `L_c` in 2.5), slope-former `S_u = S_c,u` (talus repose,
about 0.6 to 0.7; Roering `S_c` about 1.0 to 1.2 for soil-mantled units). Perne et al. 2017 and Forte
et al. 2016 supply the key qualitative result: layered rocks do not have a time-invariant steady
state in the classic sense; with horizontal contacts the outcrop line moves horizontally, and
weak units over hard units develop benches. The kinematic relation used here is exact:

> A horizontal contact at elevation `z_c` outcrops where the surface crosses `z_c`. If the surface at
> that point lowers at `E_w` and has slope `S_w`, the outcrop line moves horizontally at `v = E_w / S_w`.

This is the same relation as Haviv et al. 2010's `V_i_ds = incision rate / gradient` (`verified-web`).
It unifies waterfalls (2.5), canyon walls and escarpments (2.6).

**Wall profile and bench width.** Cliff unit `u` retreats at `v_u = eps_u E_w,u / S_w,u` where
`E_w,u` and `S_w,u` are the lowering rate and slope of the weak unit immediately beneath it, and
`eps_u <= 1` accounts for finite undercut-failure intervals (2.5). With first-exposure times,

```
R_u = v_u (t - t_exp[u])                                    (retreat since exposure, m)
x_u(z) = R_u + (z - z_base,u) / tan(theta_u)                (horizontal wall position at height z in unit u)
w_rim = w_floor + 2 sum_u [ R_u + t_u / tan(theta_u) ]      (rim-to-rim width)
bench width between cliffs u and u+1:   W_b,u = R_u - R_(u+1) + t_(slope unit) / tan(theta_slope)
```

`R_u` increases upward because upper units were exposed earlier, so benches widen upward, as in Grand
Canyon (Tonto Platform on the Bright Angel Shale over the Tapeats cliff, Esplanade on the Supai Group,
cliffs in Tapeats, Redwall, Coconino, Kaibab). Arid climate keeps `theta_u` steep: talus-limited wall
removal lets cliff retreat rather than slope lowering dominate.

### 2.4 Antecedent canyons (Grand Canyon; Yarlung Tsangpo)

A river is antecedent when it keeps its course across a rising or sinking block because it can
incise as fast as the block rises. In stream-power terms the equilibrium slope across a uplift block
is `S_eq = [U / (K_eff A^m)]^(1/n)`. The river holds its course iff

```
Psi = K_eff Q*^m S_max^n / U  >= 1 ,         S_max = rock-strength-limited slope (knickpoint face), about 0.3 to 1
```

otherwise ponding raises a lake behind the block until the lowest divide spills (Fill-Spill-Merge)
and the river is diverted (this is why V1-style Priority-Flood alone converts every antecedent
river into a lake or a diversion). Implementation: when `Psi >= 1` the cell pair is routed *through*
the block (the block's `F_i` is not raised to the spill level); incision proceeds against the block's
`U`.

Depth: `D(t) = integral (E_b(t) - E_s(t)) dt` with `E_b` the incision rate (Karlstrom et al. 2014:
semi-steady 100 to 200 m/Myr over the past 4 Myr, 100 to 200 mm per 1,000 yr in other units, `verified-web`;
Crow et al. 2014 about 160 m/Myr eastern Grand Canyon, 138 m/Myr from landslide data, `verified-web`).
Grand Canyon is emergent iff all of the following hold in the macro model (this list is the emergence
recipe and the acceptance test of section 4):

1. A high-`Q` river whose headwaters are wet and whose crossing is arid (`T_d = 1`, 2.1).
2. A plateau surface with `E_top` below 10 m/Myr (threshold law, 2.2; arid, low hillslope transport).
3. A base-level fall or differential uplift `E_b - E_s` of 100 to 200 m/Myr for several Myr, either
   from the macro lithosphere's dynamic topography `h_dyn` or from an upstream-integration event
   (Karlstrom et al. 2012: mantle-driven differential uplift; Karlstrom et al. 2014: integration of
   palaeocanyons 5 to 6 Ma; Flowers and Farley 2012 argue an older western canyon, so the model must
   not hard-code an age).
4. Layered strata with `Lambda` contrasts of 10 to 100 (limestone, sandstone over shale).
5. `Psi >= 1` at the block crossing.

The same recipe with wet climate (`E_top` large, `D_d` high, hillslope relief `R_sub` small, steep
V-shaped walls) yields a Yarlung Tsangpo-style gorge: Finnegan et al. 2008 (coupling of uplift and
incision at Namche Barwa, `verified-web`) is the sink for such a case, with the narrow-gorge branch
selected when `w_floor` is set by `Q` and `phi_c` is small.

### 2.5 One-dimensional knickpoint and waterfall migration, plunge pools, caprock undercutting

**Why a Lagrangian object is required (derived; modified-equation analysis of first-order upwind).**
A knickpoint of celerity `C` on a grid of spacing `dx` gains numerical diffusion `D_num = C dx / 2`.
For `C = 1 m/yr` (Niagara-like): `D_num = 39,000 m^2/yr` at `dx = 78 km` and 77,500 m^2/yr at 155 km.
After 1 Myr the smearing length `sqrt(2 D_num T)` is 280 km and 390 km: **more than three cell widths**. A
1 m/yr knickpoint moves 2 km per 2 Myr step, 3 to 6 percent of a cell, so a nodal-height scheme can neither
move nor keep it sharp (V1: the escarpment knickpoint crossed the plateau within one step, the
opposite error caused by large `A` rather than numerical diffusion). Higher-order TVD schemes such as
Campforts and Govers 2015 fix smearing but not the sub-cell geometry. Therefore knickpoints are tracked as
**particles on the river network**.

**Knickpoint record (per particle).** `{link, s (distance from the link's downstream node, m),
s_birth, H (face height, m), t_cap (cap thickness), unit_above, unit_below, class, w_crest}`.
Created by (a) a stratigraphic contrast `Lambda_below / Lambda_above >= R_min` crossed by the bed
(`R_min` about 5; Haviv et al. 2010), (b) a base-level pulse (sea-level fall, coastal cliff retreat, Mackey et al.
2014 for Kaua'i; lake drainage), (c) river capture or divide breach (Willett et al. 2014; Forte and
Whipple 2018), (d) a megaflood cataract (2.8), (e) a fault scarp. Propagation:
`ds/dt = + v_k` upstream; at a confluence a **stratigraphic** knickpoint (bound to a contact) continues
up every tributary whose bed lies on that contact, a **base-level** knickpoint continues only up the
trunk and spawns on tributaries as the node's elevation permits. Two knickpoints on the same link
merge when the faster overtakes the slower (heights add). A knickpoint reaching a lake outlet lowers
the spill by `H` and re-enters Fill-Spill-Merge; reaching a divide ends it. Per link `Q(s)` is
interpolated from the link's two end discharges by area (V1 `Q`; error is small compared with the 10
percent uncertainty of `v_k`).

**Retreat velocity laws (three classes).**

**(A) Slope-patch knickpoint** (transient wave in homogeneous bedrock; Whipple and Tucker 1999;
Rosenbloom and Anderson 1994; Whittaker and Boulton 2012: `v ~ A^m` with scatter and discharge
dependence; Crosby and Whipple 2006: 236 waterfalls in the Waipaoa, `verified-web`):

```
v_k = n K_eff A^m S^(n-1)            (celerity; reduces to K_eff A^m for n = 1)
```

**(B) Caprock waterfall, weak sub-caprock rock** (Haviv et al. 2010; Gilbert 1907 and Tinkler et
al. 1994 for Niagara; Lamb and Dietrich 2009 for jointed rock; Berlin and Anderson 2007 for
caprock-dominated retreat on the Roan Plateau). For steady downstream base-level fall,

```
v_k = V_i_ds = E_ds / S_ds           (downstream incision rate over downstream gradient; Haviv et al. 2010 abstract)
```

When there is no downstream fall (Niagara: base level is Lake Ontario, fixed), `E_ds` is replaced by
the **lateral recession rate `r_s` of the weak sub-caprock face**, set by the plunge pool, spray
weathering and slaking: `v_k = r_s`. The cap does not erode by the river, it fails once undercut
beyond the critical overhang. Cantilever beam under self-weight (derived, textbook; used as a
verticality and overhang bound, not a retreat law): max tensile stress `3 rho g L^2 / H`, so

```
L_c = sqrt( sigma_t H / (3 rho g) )       e.g. H = 25 m cap: sigma_t = 8 MPa -> 50 m; 1 MPa -> 18 m; 0.5 MPa -> 13 m (jointed)
```

The face stays within `L_c` of vertical and overhangs by at most `L_c` while the base is undercut,
which is how Niagara's gorge walls and falls stay vertical and why synth must emit a 3D overhang
(section 3). Heights above `H_g = H + incision since birth` fix the gorge depth.

**(C) Jointed/homogeneous rock waterfall** (Lamb and Dietrich 2009; Scheingross and Lamb 2017):
Victoria Falls type. Retreat is plucking of joint blocks, controlled by joint spacing `j` relative to
flow competence. Plunge-pool vertical erosion exceeds lateral by about 10 times in homogeneous
rock with sediment-free lip, so a waterfall in massive homogeneous rock tends to **degrade to a steep
cascade rather than retreat as a vertical wall**; for short, low-gradient escarpments the model predicts zero
retreat because pool radius makes supplied sediment exceed transport capacity. Spawn class (C) knickpoints
only where `j_u` and a strength contrast are present (Lambda contrast across a fracture-dominated unit), and set
the gorge heading by the joint azimuths (Victoria Falls zigzag by up to 150 degrees between joint sets,
web summary of Derricourt 1976 and later work).

**Dimensional force/resistance form for `r_s` and `v_k` (derived; constants fitted, not cited).**
Jet power per unit crest width `P_J = rho_w g q H`, `q = Q / w_crest` (W/m). Hayakawa and Matsukura
2003 found recession rates that scale with a force term built from drainage area, precipitation,
fall width and height divided by unconfined compressive strength `S_c,uc` (variables `verified-web`,
coefficients `needs-doi-check`). The implementation form is

```
v_k = V_0 (P_J / P_0)^beta (sigma_0 / sigma_w)^gamma ,      beta near 1 (energy), gamma near 1 to 2, V_0 fitted
```

Plausibility (derived from benchmark inputs): Niagara `q = 0.9 x 5,700 / 670 = 7.7 m^2/s`, `H = 51 m`,
`P_J = 3.8 MW/m`; Victoria `q = 1,088 / 1,700 = 0.64 m^2/s`, `H = 108 m`, `P_J = 0.68 MW/m`. Power
ratio 5.6, rate ratio about 1 m/yr over 0.042 to 0.08 m/yr = 12 to 24; the remaining 2 to 4 times
is the strength contrast (undercut shale vs jointed basalt), consistent with `beta` near 1 and
`gamma` near 1 to 2. Recession-rate data to fit: Boso mudstone falls 13 to 270 mm/yr (1.8 to 32 m
high), Poudre Falls 0.087 m/yr predicted, Kegon Falls 0.009 to 0.019 m/yr predicted (web summaries of
the Hayakawa papers; `verified-web`, secondary). Niagara's rate also depends on discharge history: Tinkler
et al. 1994 find the falls moved very slowly around Niagara Glen when Lake Erie received less water
(10,500 to 5,500 yr BP), then resumed; Hayakawa and Matsukura 2009 discuss recent decline to about
0.1 m/yr (diversions, shape).

**Plunge pool geometry (game and physical).** Pool depth is set by the sediment-transport capacity
of the pool, not by free scour (Scheingross and Lamb 2016, 2017; Bollaert and Schleiss 2003 for
rock-jet scour; Whipple et al. 2000 for plucking/abrasion/cavitation efficacy). Use `d_p = min(0.3 H, d_cap)`
and radius `r_p = 0.5 to 1.5` crest-to-face distance, `d_cap` the depth at which supplied sediment
equals pool capacity (set by `Q_s`); all three are marked **game choices** where unconstrained.

### 2.6 Parallel caprock escarpment retreat (tepuis, Drakensberg, Monument Valley)

**Law.** A resistant cap of thickness `t_c` over weak rock retreats parallel to itself at (kinematics of 2.3)

```
v_e = eps_e E_w / S_w
```

with `E_w` the macro erosion rate (hillslope plus fluvial, from 2.2) on the *weak* outcrop, `S_w` the
slope of the weak slope below the cap (talus-controlled, 0.2 to 0.5), `eps_e <= 1` the fraction
of undercutting that causes cap failure (1 when the overhang is held to `L_c`). The retreat of
Drakensberg basalt over Clarens sandstone is 50 to 95 m/Myr with summit denudation 6 m/Myr
(Fleming et al. 1999; Brown et al. 2002 AFT: under 100 to 200 m/Myr after the 90 to 70 Ma pulse; van
der Beek et al. 2002 modelling needs about 100 m/Myr rather than 1,000 m/Myr; `verified-web`); plugging
`E_w` of 15 to 30 m/Myr and `S_w` 0.3 gives `v_e` of 50 to 100 m/Myr (derived). Cosmogenic and AFT data
therefore favour **slow retreat**, and the escarpment is held back by the pinned-divide condition
(Moore and Blenkinsop 2006: scarp retreat versus pinned drainage divide, `verified-web`; Tucker and
Slingerland 1994 long-lived escarpments with flexural isostasy; Kooi and Beaumont 1994; Weissel and Seidl
1997, 1998 on inland propagation controlled by rock strength). The classical "more than 1 km/Myr" cycle model is
rejected by the cosmogenic data (Fleming et al. 1999).

**Macro representation: sub-cell cap-coverage fraction.** Store `c_i in [0,1]`, the area fraction of
cell `i` still capped. `h` is two-valued inside the cell: `s_cap` on the capped fraction and `s_low`
elsewhere, scarp height `H_s = s_cap - s_low`, with `<h> = c s_cap + (1 - c) s_low` (mass closure, as 2.2).
Advance as a volume-of-fluid interface (Hirt and Nichols 1981) with upwind geometric flux:

```
dc/dt = - v_e |grad c|          (level-set form; discretised conservatively as VOF to avoid smearing)
n = grad c / |grad c|,           v_e from 2.6 using E_w of the cell's weak outcrop
```

Cell widths of 78 to 156 km mean the whole 500 Myr run at 50 to 100 m/Myr is 25 to 50 km, about
one half to one cell, so a VOF fraction is accurate and cheap; even the classical 1 km/Myr
over 500 Myr crosses about 3 to 6 cells. This is the **decoupling V1 lacked**: the cap's top
erodes at `E_top` (threshold, tiny); the scarp moves at `v_e`. The plateau interior never "wears
down" by the escarpment's rivers because the knickpoint-class of retreat is not a nodal-height wave.

**Flat tops and buttes.** The cap surface keeps height `s_cap` until the cap is consumed. When
`c a_i < A_iso = (2 R_cap)^2` the capped fraction fragments; remnants (mesas, buttes) have width
`W_b(t) = W_0 - 2 v_e (t - t_iso)` and lifetime `T_b = W_0 / (2 v_e)`; they vanish when `W_b < 2 L_c`
or when the cap thickness `t_c` is consumed by mass wasting. The remnant count follows a Poisson
point process of intensity `n_b = (1 - c) a_i / A_b` (seeded by `hash(cell, c-level)`), with `A_b`
from the dissecting-drainage spacing `1/(2 D_d)` squared. Monument Valley: sandstone caps (De Chelly)
over weak Organ Rock Shale; assuming `W_0` 0.5 to 1 km and `v_e` 30 to 60 m/Myr gives `T_b` 8 to 17
Myr (derived; the cap thickness and lithology are memory, `needs-doi-check`).

**Angel Falls and tepuis.** The Gran Sabana tepuis are quartz-arenite blocks (Roraima Group,
Precambrian) with 400 to 1,000 m cliffs and summit planation surfaces (Briceno and Schubert 1990;
Aubrecht et al. 2011 on karst/pseudokarst caves, `verified-web`). Their persistence follows from
three physical conditions that the model carries: (a) `K_cap` extremely low and `psi_c` high (threshold,
2.2), so top erosion is under a few m/Myr; (b) a plateau drainage `A_top` of order 10 to 100 km^2
so that `Q` at the lip is small and the stream is a *hanging* feeder (no knickpoint can propagate up a
catchment this small; the lip stays); (c) cap thickness `t_c` hundreds of metres with weak
substrate below it, so `v_e` is set by sapping and talus removal. The uninterrupted fall height is
`H_f = H_s - H_talus` with `H_talus = S_talus x R_talus` (talus skirt width `R_talus = v_e T`); Angel Falls
is 979 m total with an uninterrupted drop of 807 m (web, many pages; not itself peer reviewed) which fits
`H_s` about 900 to 1,000 m, `H_talus` about 170 to 400 m.

**Great escarpments.** Passive-margin escarpments follow from coastal base-level contrast. Divide
velocity `v_d = (E_coast - E_inland) / S_d`; stability is read in chi coordinates (Willett et al.
2014; Perron and Royden 2013; Forte and Whipple 2018). The macro FastScape moves the divide when
resolved; where the scarp is sub-cell it is handled by `c` and `n` of this section. Ollier 1985 and Ollier
and Marker 1985 provide the morphotectonic descriptions of great escarpments (`needs-doi-check`).

### 2.7 Branching fluvial landforms: hydraulic geometry, meanders, braids, deltas, fans

**Hydraulic geometry** (Leopold and Maddock 1953, `from-v1-bib`; downstream exponents): `w = a Q^b`,
`d = c Q^f`, `v = k Q^m`, `b + f + m = 1`; downstream `b = 0.5`, `f = 0.4`, `m = 0.1` (V1 used the
first two). Wilkerson and Parker 2011 (sand-bed) and Parker et al. 2007 (gravel-bed) give physically
based dimensionless relations (`verified-web`); Dunne and Jerolmack 2020 argue river width is set by
a threshold-channel balance (`verified-web`). Bankfull `Q_bf` is the 1.5 to 2 yr flood, not the mean `Q`.
Cap `w` by the valley width on confined reaches.

**Meanders.** Pattern: single-thread meandering when valley slope is below the Leopold-Wolman line
(V1: `s = 0.0125 Q^-0.44`, `Q` in m^3/s, `from-v1-bib`; reaches steeper than this braid) and the
sinuosity `P = S_v / S_ch` exceeds 1.3 (van den Berg 1995 criterion: potential specific stream
power from valley slope, mean annual flood and a predicted width; sinuosity 1.3 as the divide; the simplified
`S_v Q^0.5` form is reported in a later comment; threshold constants `needs-doi-check`). Geometry:
Langbein and Leopold 1966 sine-generated curve: direction `phi = omega sin(2 pi s / M)`, sinuosity
`k = 1 / J_0(omega)`, wavelength `lambda = 10.9 w^1.01` (Leopold and Wolman 1960 Table 1, `from-v1-bib`),
`M = k lambda`; migration by Howard and Knutson 1984 / Ikeda, Parker and Sawai 1981 (`dn/dt = E_0 u_b`,
`u_b` the excess near-bank velocity set by curvature `w / R_c`; migration rate peaks at `R_c / w` of
2 to 3, Hickin and Nanson 1975); neck cutoff when two bends come within about one width, producing an
oxbow. Seminara 2006, Camporeale et al. 2005 and Stolum 1996 (self-organised meander dynamics) are
reviews of the theory. A 2.4 km block cannot evolve meanders in time, so meander belts are
**hash-deterministic static realisations** (section 3.4) with the statistics above.

**Braided rivers.** Leopold and Wolman 1957 (V1, `from-v1-bib`): divided channels' widths sum to 1.6
to 2.0 of the undivided width, depth 0.6 to 0.9; islands about 5 widths long and one width wide
(V1 used thread width 0.9, depth 0.75). Parker 1976 gives the instability origin (width/depth and slope
thresholds); Murray and Paola 1994 a cellular model for the braid network; van den Berg 1995 above for
prediction. Braid belt width is `W_belt = N_b w_thread` with `N_b` from `omega_v / omega_crit`.

**Deltas and avulsion.** Syvitski and Saito 2007 morphodynamics (`verified-web`); load by BQART (Syvitski
and Milliman 2007, `from-v1-bib`): `Q_s = omega B Q^0.31 A^0.5 R T` (T at least 2 C) with
`omega = 0.02`, `Q` in km^3/yr, `A` in km^2, `R` in km. Delta plain area (V1, Nienhuis et al., coefficient
read by V1): `log10 A* = 5.463 + 0.932 log10 Q_s` (m^2 from kg/s), scatter 1.09 dex, `from-v1-bib`
with a caveat that I could not verify this publication date. Avulsion node at the backwater
length `L_b = h / S` above the shoreline (Jerolmack and Swenson 2007; Jerolmack and Mohrig 2007 for
branching conditions; Slingerland and Smith 2004 for avulsion). Mouth-bar bifurcation: number of
mouths is the largest `N <= 8` whose channels, each carrying `Q / N`, fit the delta front two widths
apart (V1 HYD-138).

**Alluvial fans.** Bull 1964 (`from-v1-bib`): `A_F = 1.3 A_D^0.88` (mi^2; 2.4 `A_D^0.88` for mudstone
and shale basins), `S_F = 0.022 A_D^-0.32`; apex where bed slope falls abruptly
(canyon mouth); sector about 1.63 rad for free fans (V1, Stock et al. 2008). Whipple and Trayler 1996
(fan size set by spatially variable subsidence; `verified-web`), Weissmann et al. 2010 (distributive
fluvial systems; `verified-web`).

### 2.8 Glacial-lake outburst megafloods (Channeled Scablands)

**Event trigger and volume.** The climate stage's ice-sheet geometry defines a proglacial basin behind
an ice dam. `V = integral_(z_basin)^(z_dam) A_L(z) dz` from the same hypsometry as 2.1 (Missoula: 2,184
km^3, O'Connor and Baker 1992). The dam fails when ice thickness no longer exceeds the flotation
condition `rho_i H_i < rho_w H_w` (physical, the Nye/Clarke jokulhlaup mechanism for fast cases; Walder
and Costa 1996 on mode of drainage; Clague and Mathews 1973 give the `Q_p ~ V^0.67` tunnel-drainage
power law, `needs-doi-check`, a lower bound here).

**Peak discharge (upper bound by instantaneous breach, Ritter 1892, `needs-doi-check`; classical).**

```
Q_p = eta (8/27) sqrt(g) H_d^(3/2) W_b ,      eta <= 1 is the breach efficiency
```

Check (derived): Missoula `H_d = 600 m`, `W_b = 1.2 km`, `eta = 1` gives 16.4 Mm^3/s; measured
O'Connor and Baker (1992) peak "probably more than 17 +/- 3 Mm^3/s" near the dam and 10 +/- 2.5
at Wallula Gap (`verified-web`). With a triangular hydrograph `T = 2 V / Q_p`, `T = 71 h` (derived), against
O'Connor and Baker's implied about 70 h (`verified-web`). Attenuation downstream: peak at a distance
from storage and valley; route as a kinematic wave on the macro link chain with
volume conservation (exact) and storage in lakes (Fill-Spill-Merge).

**Erosion potential.** Unit stream power `omega = rho_w g Q S / w` (Bagnold 1966, `verified-web`) and
shear stress `tau_b = rho_w g d S` against thresholds: boulder transport and plucking require
`omega` above a threshold of order 100 W/m^2 (Baker and Costa 1987, `needs-doi-check`, coefficient from
memory) and `tau_b >= tau_c,p` for plucking of joint blocks of size `j`. Excess-shear law
`E_flood = k_p (tau_b - tau_c,p)+^a` with `a` near 1.5 (generic; fit). Because erosion has a threshold,
the *effective* peak discharge inferred from canyon geometry is smaller than bank-full (Larsen and Lamb
2016: five- to ten-fold for Moses Coulee; Lehnigk et al. 2022 for Grand Coulee, `verified-web`). Use
this rule **in the inverse direction too**: given `V` and `H_d`, the macro event stores the per-link
`omega_max`, and canyon incision is `E_flood` integrated, never `Q_p` filled to the rim.

**Rapid canyon formation evidence.** Lamb and Fonstad 2010: Canyon Lake Gorge (Texas) excavated about 7
m of limestone in about 3 days at about 1,400 to 1,500 m^3/s (`verified-web`; the discharge number is from a
secondary summary), with plucking producing waterfalls, inner channels and strath terraces. The canyon lengths
of the Scablands need cataract retreat of order 10 km per flood (Moses Coulee 70 km long and at least four
floods, derived), far more than the Niagara-type power law in 2.5 (`beta = 1`) predicts
(derived: the megaflood `P_J / P_0` ratio is about 500, which would give only metres of retreat per
70 h flood), so megaflood retreat is **threshold plucking with `beta` of order 2, parameters fitted to
canyon length and flood count, not extrapolated from Niagara**.

**Macro outputs.** `scabland_intensity` (0 to 1: fraction of cell inside coulee-forming `omega_max`
above threshold), coulee width from the flooded width at `tau_c`, cataract (dry-fall) positions as
class-(C) knickpoints (2.5) with `H` the basalt flow thickness stack (V1: Columbia River basalt flows
30 to 40 m each, Swanson and Wright 1981 as quoted in V1), and giant-bar fields from the depositional
side of the flood (deposition where `omega` falls below threshold).

## 3. Scale bridge: macro cells carry exact descriptors without an L3 raster bake

### 3.1 Principle (the closure law)

The macro mesh stores the **integral** of every sub-grid feature (mean height, mass, water volume,
area fraction) and a **small parametric descriptor** that regenerates the feature deterministically.
A query is a pure function of `(unit position, macro cell neighbourhood, hash seeds)`, so patches are
seamless and parallel without storing a raster (the same stateless rule as the existing
`PlanetSynthesizer::sample_column`). Invariants (each is a unit test, section 4.4):

1. Mean-preservation: the area-average of synth height over a macro cell equals `<h>_i` (2.2, 2.6).
2. Volume closure: canyon, delta and fan volumes equal the mass moved in `Q_s`.
3. Water closure: every water cell (channel, lake, pan) belongs to a macro lake or link whose `Q` and
   level are consistent; no river runs uphill and no lake is below its sill by more than the pool depth.
4. Watertightness: adjacent patches agree on river positions, gorge and escarpment lines.

### 3.2 Data model (design proposal; byte counts at `N = 128`, 98,304 cells)

Per cell (about 140 to 200 bytes): `b`, `s` (f32 x 2); `D` implied; `t_exp[u]` for up to 12 column
units (f32, 48 B); `c` (u8, quantised 1/255), `n_x, n_y` (i8 x 2), `H_s` (f32), `v_e` (f32); `closed_fraction`
(u8), basin id (u32); `H_evap` (f32) and brine class (u8); `Q`, `Q_s`, `T` already exist; lake id (u32). Total
12 to 20 MB. Per link: up to 4 knickpoint records of 40 B (average under 1 per link), about 10 MB.
For comparison, one f32 layer of an 86 M-cell L3 raster is 344 MB and V1 peaked at 2.87 GB. The
macro fields are small enough to ship in the `.dtplanet` layers with LZ4 (ARCHITECTURE section 5).

### 3.3 Visibility at game scale (611 m per block horizontal, 10.5 m per block vertical)

| Feature (true size) | Blocks | Treatment |
|---|---|---|
| Grand Canyon depth 1.8 km | about 171 vertical | true vertical; unit cliffs `t_u / 10.5` blocks tall (100 m = 9.5 blocks) |
| Grand Canyon rim-to-rim about 16 km | about 26 across | resolvable; benches of 1 to 5 km are 2 to 8 blocks wide |
| Angel Falls 807 m free fall | about 77 vertical | true |
| Victoria Falls 108 m by 1.7 km | 10 vertical by 2.8 across | true |
| Niagara 51 m by 0.67 km | 4.9 vertical by 1.1 across | resolvable crest, but gorge (300 m) is 0.5 block |
| River bankfull width 50 to 200 m | 0.1 to 0.3 across | **widen across the channel only** to `w_g = max(w, w_min)`; record `w` |
| Overhang `L_c` 13 to 50 m | 0.02 to 0.08 | sub-block at 611 m per block |
| Plunge pool 20 to 40 m deep, 100 m radius | 2 to 4 deep, 0.2 across | game-scale |

Recommendation (a game choice): at `W_blocks = 65,536` use `w_min` of 3 blocks for the trunk channel,
and an *inflation factor* `f_x >= 1` on **cross-channel** dimensions of waterfalls and gorges (so
that a 0.5-block Niagara gorge becomes 3 to 6 blocks). Along-channel distance, vertical height, `Q`, `v_k` and
`R_u` stay physical. A 3D overhang then spans about one block at `f_x` of about 15. Physical-scale overhangs are sub-block; this
is a stylisation and is marked as such in the manifest. At `W_blocks = 16,384` (2.44 km per block) Grand
Canyon is 6.7 blocks wide, benches vanish and the canyon is one or two steps: use *vertical*
exaggeration of the cliff-bench staircase only if requested.

### 3.4 Synth recipes (stateless queries)

**River centreline.** Each macro link has two **edge-crossing nodes** at positions fixed by
`hash(edge_id)` within +/- 25 percent of the shared edge, and a cubic Hermite spline whose end
tangents are the average of the adjacent link directions (C1 across links). Junctions are on the
trunk at `s_j` fixed by the same hash. Both patches of an edge read the same hash, so the river is
watertight without neighbour state. Meander displacement is the sine-generated curve of 2.7 with
phase `hash(link, s_0)`, amplitude from `P` and the belt width, and oxbow centres from a Poisson process
of intensity proportional to migration rate. Per-column distance to centreline: loop over the (at most
about 12) segments of the 3 x 3 macro neighbourhood; a patch of 512 x 512 columns costs
about 3 million segment evaluations, a few ms (no raster).

**Canyon.** For a column at distance `x` from the centreline and height `z`: `D = s - b` interpolated
from neighbours, `phi_c`-consistent width from 2.3 using the cell's `t_exp[u]`, wall profile
`x_u(z)` as above; the surface is the lower envelope of the wall profile and the plateau `s`.
Sub-block noise is **multiplied** by `exp(-|x - x_wall| / w_n)` so cliff faces stay near-vertical (a
fractal offset of the cliff line, not of the height).

**Waterfall and gorge.** For a knickpoint record: face line at `s`, gorge along the centreline from `s`
to `s_birth`, depth `H_g`, a crest width `f_x w_crest` with joint-heading zigzag for class (C). Plunge
pool and spray mist at the base.

**Escarpment.** PLIC-style reconstruction: from `c` and its neighbours' `c`, normal `n` by Youngs
gradient; the interface line is the plane with area fraction `c` in the cell, then warped by domain-warped
noise whose wavelength is the drainage spacing `1/(2 D_d)` and amplitude proportional to the retreat
variance (amphitheatre heads at river crossings, Howard 1995 planform statistics). Height is `s_cap` on
the capped side, `s_low` on the other, joined by the wall of 2.3 (cliff, talus, repeat).

**Deltas, fans, pans, floodplains.** Lobe, cone and pan geometry from 2.7 and 2.1 in the local frame,
amplitude set to zero (dead flat or the cone slope) so rivers do not get noise-driven hollows; shorelines
by thresholding the lobe height against sea level.

**Cost estimate (derived, single core).** Stateless per-column evaluation of the above is a few
hundred floating-point operations plus the segment loop: of order 1 to 3 microseconds per column, so a
16 x 16 chunk column set is under 1 ms and a 512 x 512 local geomorphology patch is under 0.5 s on one
core, compatible with ARCHITECTURE section 6 targets (1.5 ms per tall chunk per worker core) once
the macro neighbourhood is cached.

## 4. Quantitative calibration table and Earth benchmarks

### 4.1 Earth benchmarks (model target = benchmark, tolerance = factor)

| Wonder / process | Quantity | Earth value | Tag | Tolerance |
|---|---|---|---|---|
| Grand Canyon | Incision rate, last 4 Myr | 100 to 200 m/Myr (Karlstrom et al. 2014); 138 m/Myr landslide-based; about 160 m/Myr (Crow et al. 2014) | `verified-web` | x1.5 |
| Grand Canyon | Depth, rim to river | about 1.6 to 1.8 km (memory) | `needs-doi-check` | x1.3 |
| Grand Canyon | Length; rim-to-rim width | about 446 km; 0.2 to 29 km, mean about 15 km (memory) | `needs-doi-check` | x1.5 |
| Grand Canyon | Integrated canyon age | 5 to 6 Ma (Karlstrom 2014); older western canyon argued (Flowers and Farley 2012) | `verified-web` | do not hard-code |
| Niagara Falls | Retreat, Holocene mean; now | 11 km in about 12,500 yr, 0.5 to 1.3 m/yr; about 0.1 m/yr recent | `verified-web` | x2 |
| Niagara Falls | Height; geology | 51 m (memory); Lockport dolostone over Rochester shale | `verified-web` (geology) | x1.2 |
| Victoria Falls | Retreat | 42 to 80 mm/yr (Moore and Cotterill 2010, web summary); Derricourt 1976: 0.15 or 0.29 m/yr | `needs-doi-check` | x2 |
| Victoria Falls | Height; width | 108 m; 1.7 km (memory/web) | `needs-doi-check` | x1.2 |
| Angel Falls | Height | 979 m total; 807 m free | `verified-web` (non-peer-reviewed) | +/- 5 % |
| Tepuis | Relief above surroundings | 900 to 1,600 m; Roraima summit near 2,800 m | `verified-web` | x1.3 |
| Drakensberg | Scarp retreat; summit denudation | 50 to 95 m/Myr; 6 m/Myr | `verified-web` | x2 |
| Plateau interiors | Wear rate | Tibet 6 to 16 m/Myr; Altiplano 0.02 mm/yr (20 m/Myr) | `from-v1-bib` | x2 |
| Montgomery and Brandon | Rate vs relief | E = 0.01 + 2.5e-4 Rz / (1 - (Rz/1500)^2) mm/yr; Rc = 1,500 m | `from-v1-bib` | RMS log 0.25 |
| Quiet land | Rate per km relief | 0.2 mm/yr per km | `from-v1-bib` | x2 |
| Hillslope diffusivity | `kappa` | 0.0036 m^2/yr (hillslopes tens of m) | `from-v1-bib` | scale dependent |
| Meander | Wavelength | `lambda = 10.9 w^1.01` | `from-v1-bib` | x1.5 |
| Meander | Sinuosity | dominantly 1.1 to 2.0; reach at least 1.5 is a meander | `from-v1-bib` | x1.2 |
| Braided threshold | `s = 0.0125 Q^-0.44` (m^3/s) | | `from-v1-bib` | x2 |
| Alluvial fan | `A_F`, `S_F` | `1.3 A_D^0.88` mi^2; `0.022 A_D^-0.32` | `from-v1-bib` | x2 |
| Rivers | Area share of nonglaciated land | 0.58 % | `from-v1-bib` | x1.2 |
| Delta | Land area share | about 0.57 % (Edmonds et al. 2020 via V1) | `from-v1-bib` | x2 |
| Uyuni | Area; closed; halite | about 10,000 (10,582) km^2; closed; 63e9 t (one source) | `verified-web` | x1.3 |
| Missoula | Volume; peak discharge; duration | 2,184 km^3; 17 +/- 3 Mm^3/s near dam, 10 +/- 2.5 at Wallula; about 70 h | `verified-web` | x1.5 |
| Moses Coulee | Threshold-corrected discharge | 5 to 10 times smaller than bank-full; later 0.2 to 0.6 Mm^3/s | `verified-web` (abstract-level) | x2 |
| Canyon Lake Gorge | Single flood | about 7 m of limestone in about 3 days | `verified-web` | x2 |
| Internal drainage | Share of land | about 20 % (Garcia-Castellanos et al. 2003 via V1); V1 model 13 % | `from-v1-bib` | x1.3 |

### 4.2 V1-derived model parameters (starting values to re-fit at macro scale)

| Parameter | V1 value | Basis | V2 note |
|---|---|---|---|
| `K_f` | 1.5e-9 m^-1 yr^-1 (`m = 1`, `n = 2`) | RMS log 0.25 vs Montgomery and Brandon, 4.8 km cells | re-fit with sub-grid `R_sub` closure; do not tune to hypsometry (V1 decision) |
| `S_c` | 0.15 | Rc / 10 km | scale dependent; apply only inside the closure `R_sub` |
| `kappa` | 2 m^2/yr (V1 map scale) vs 0.0036 measured | ERO audit | at macro scale irrelevant (closure) |
| Lake thresholds | `lake_min_area_km2`, `lake_min_depth_blocks` | V1 `HydroParams` | keep structure; set by `A_min` physical for pans |
| Evaporation | `200 + 60 T+` mm/yr | V1 | too low by about 2 for tropical closed lakes (V1 note); use 1.1 to 1.7 m/yr |
| River width | `w = a Q^0.5`, `d = c Q^0.4` | V1 | keep exponents; coefficients per planet |
| Meander | `lambda = 10.9 w`, `omega_max` 1.52 rad (`k = 2`) | V1 | same |
| Braids | thread `0.9 w`, `0.75 d`, island 5 w long, 1 w wide | V1 | same |
| Delta supply | BQART `omega = 0.02`, `m = 32` visual inflation | V1 | inflation is a game choice; record physical |

### 4.3 New V2 parameters and starting ranges

| Parameter | Start | Range | Source |
|---|---|---|---|
| `Lambda_c` (cliff/slope divide) | 0.3 | 0.1 to 0.5 | Stock and Montgomery 1999 qualitative, game |
| `S_cliff` | 3 (71.6 deg) | 2 to inf | derived; capped by `L_c` |
| `S_slope` | 0.65 | 0.4 to 0.8 | talus repose |
| `sigma_t` shale / sandstone / limestone / basalt | 2 / 8 / 8 / 15 MPa | 1 to 25 | memory; `needs-doi-check` |
| `eps_e` | 1 | 0.3 to 1 | derived |
| `V_0, P_0, beta, gamma` (2.5) | fit to Niagara, Victoria, Boso | `beta` 0.8 to 1.2 | derived |
| `psi_c` (2.2 threshold) | set so `E_top` below 10 m/Myr on plateaus | | V1 lesson 1 |
| `T_d` (transmission) | 1 for `Q` above 100 m^3/s on arid crossings | | derived |
| `R_min` (knickpoint nucleation contrast) | 5 | 3 to 10 | Haviv et al. 2010 qualitative |
| Megaflood `eta` | 0.6 to 1 | | Ritter upper bound |
| `beta_flood` | about 2 | 1.5 to 3 | derived from canyon length / flood count |

### 4.4 Acceptance tests (what "emerged from physics" means; each is falsifiable)

1. **Cap over shale (Niagara test).** 1D: dolostone cap 25 m, `sigma_t = 8 MPa`, over shale, `Q = 5,000 m^3/s`,
   `w_crest = 670 m`, `H = 51 m`. Expect `v_k` within 0.3 to 2 m/yr, face within `L_c` of vertical, and a gorge of
   length `v_k T` with constant depth `H_g`.
2. **Jointed basalt (Victoria test).** `Q = 1,100 m^3/s`, `w_crest = 1.7 km`, `H = 108 m`. Expect `v_k` of 40 to 200 mm/yr, zigzag
   gorge with heading flips between joint azimuths.
3. **Layered plateau (Grand Canyon test).** Four cliff units 100 to 250 m separated by slope units,
   exotic river `Q = 480 m^3/s` crossing arid plateau (`T_d = 1`, `E_top` below 10 m/Myr), `E_b - E_s`
   of 100 to 200 m/Myr for 5 Myr. Expect `D` of 0.5 to 0.9 km after 5 Myr, benches widening upward,
   `phi_c` of 0.1 to 0.3, `<h>` change of order `D phi_c / 2`. Run the **same column** with
   `E_top` of 100 m/Myr and wet climate and expect no canyon (V-shaped valley), proving the arid threshold matters.
4. **Closed basin (Uyuni test).** `Q_in` less than `E_L A_pan`, expect `A_pan = Q_in / E_L`, evaporite thickness
   equal to `integral J_s dt / (rho_e (1 - phi_e) A_pan)`, synth relief on the pan equal to zero within 0.1 block.
5. **Scarp survival.** Cap `c = 1` over a half-plane, `v_e` of 80 m/Myr, 500 Myr: expect scarp displacement 40 km
   (+/- one VOF cell of smoothing), plateau top height unchanged within `E_top T`, and no knickpoint wave across the top.
6. **Mass closure.** For every cell, `|<synth> - <h>_i| <` 0.5 m and the global volume balance equals
   `sum dV - sum Q_s dt` within 1 percent.
7. **Megaflood.** Missoula-like `V = 2,184 km^3`, `H_d = 600 m`: expect `Q_p` of 10 to 17 Mm^3/s, hydrograph
   base about 70 h, canyon length consistent with a few to ten floods at `beta_flood`.
8. **Hydraulic geometry.** Rivers of `Q` = 10, 100, 1,000, 10,000 m^3/s give `w` within a factor of 1.5 of the
   Leopold-Maddock relation at the planet's coefficients and meander wavelength `10.9 w^1.01`.

## 5. Failure modes and traps

### 5.1 Numerical

1. **`m/n = 0.5` degeneracy.** Kwang and Parker 2017 (`verified-web`, title and venue; read the abstract before
   enforcing) report unrealistic behaviour in stream-power models when `m/n = 0.5` exactly, and V1 ran `m = 1`, `n = 2`.
   Choose `m/n` near 0.35 to 0.45 (V1 ERO-006 cited `m/n = 0.45` fits; Ruetenik et al. 2023 `n` about 2.3) and re-fit `K_f`.
2. **Knickpoint smearing.** First-order upwind gives `D_num = C dx / 2` (280 to 390 km after 1 Myr at 1 m/yr).
   Nodal tracking is not an option; use the Lagrangian particles of 2.5 or a TVD scheme (Campforts and Govers 2015)
   only for sub-links.
3. **`K` is resolution dependent.** (i) Jensen: `E[S^n] != E[S]^n`, so `K_coarse = K_fine (1 + CV_S^2)` for `n = 2`
   (`CV = 0.5, 1, 2` gives 1.25, 2, 5): coarse links hide knickpoints and canyon walls, so
   reach-averaged slopes underpredict erosion. (ii) Channel-head threshold: at 78 km every cell is a
   channel; hillslope contribution must be the closure `R_sub`. (iii) `A^m S^n` with `m = 1`, `n = 2` is scale invariant only
   for self-similar landforms (V1). Re-fit `K` against Montgomery and Brandon with the sub-grid relief closure, never against
   hypsometry (V1 decision).
4. **Step length.** Keep one fixed step in calibration; knickpoint particles substep as `dt_k = min(dt, 0.25 L / v_k)`.
5. **Priority-Flood artefacts.** Epsilon-gradients on flats imprint routing; use Barnes flat resolution. Sub-cell
   depressions (Uyuni) are invisible to the cell-mean `F`; use `closed_fraction` (2.1).
6. **Antecedence misread as ponding.** Without `Psi`, a rising block creates a lake or diversion; the Colorado
   River would not cross the Kaibab uplift. Use `Psi` (2.4) before Fill-Spill-Merge.
7. **Face seams.** Cubed-sphere 8-neighbour routing across face edges; knickpoint particles cross links, not faces.

### 5.2 Physical

8. **Plateau wear.** V1's 63 to 141 m/Myr is a symptom of missing thresholds and of nodal knickpoint
   waves. Required: threshold law, closed-basin transmission, frozen ground without liquid runoff (V1 ERO-010), and
   `c`-based scarp retreat (all four; none alone fixes it).
9. **Diffusion rounds lips.** V1: with `kappa` large the escarpment lip is rounded and the knickpoint slows;
   with `kappa` tiny stream power takes over. Macro `kappa` should be negligible and the closure `R_sub`
   used; do not use diffusion to flatten plateaus.
10. **Relief contrast so plains stay flat.** Synth detail amplitude must be
    `A_d = A_0 min(1, R_sub / R_ref)^p` with `A_d = 0` on playa, pan, delta plain, floodplain, lake margin, and a
    flat cap top (fractal height noise everywhere puts hills on plains). Cliff faces get *horizontal* warp, not
    vertical noise (3.4).
11. **Waterfalls in homogeneous rock.** Scheingross and Lamb 2017: vertical drilling dominates; a
    knickpoint class (B) must not be created without a strength contrast or fracture control, else rivers
    sprout vertical waterfalls everywhere.
12. **Transmission loss.** A cell-local Budyko runoff drops a river to zero over a desert, killing exotic rivers; use
    `T_d` and `Q_loss`.
13. **Closed-basin inflation.** V1 reached only 0.13 internally drained land vs 0.20; do not rely on resolved
    depressions alone.
14. **Megaflood over-estimate.** Using `Q_p` at bank-full over-erodes by 5 to 10 times (Larsen and Lamb 2016);
    use threshold `omega` and per-link `omega_max`.
15. **Hydraulic geometry extrapolation.** `w ~ Q^0.5` for very large `Q` exceeds valley width; cap by valley width
    and Wilkerson-Parker for sand beds.

### 5.3 Game-scale

16. **58 : 1 anisotropy.** True slope 0.0172 is 1 block per block; cliffs are steps, benches need width in blocks
    (`W_b / 611 m`). At 2.44 km per block benches vanish.
17. **Overhangs are sub-block** at true cross-channel scale (`L_c` 13 to 50 m = 0.02 to 0.08 block); they appear only under
    the `f_x` inflation of 3.3 and must be flagged as stylisation. A heightfield cannot draw them (V1);
    `sample_point_3d` can.
18. **River width inflation** hides the 0.58 % true river share; record physical `w` and report both.
19. **Hash determinism.** Static meanders and oxbows from `hash(link, s)` cannot show history; do not time-evolve in
    the query path; evolve macro only.
20. **Double counting mass.** Canyon volume, fan volume and delta volume must close against `Q_s` (invariant 2) or
    sediment appears from nowhere.
21. **Plunge pool depth** `d_p` is unconstrained at game scale; it is marked a game choice, not physics.

## 6. References

All `verified-web` entries below were matched in Crossref on 2026-11-29 unless noted. DOIs are as returned.

### 6.1 Drainage, lakes, evaporites

- Barnes, R., Lehman, C. and Mulla, D. (2014). Priority-flood: An optimal depression-filling and watershed-labeling algorithm for digital elevation models. Computers and Geosciences 62:117-127. doi:10.1016/j.cageo.2013.04.024. `verified-web`, `from-v1-bib`.
- Barnes, R., Lehman, C. and Mulla, D. (2014). An efficient assignment of drainage direction over flat surfaces in raster digital elevation models. Computers and Geosciences 62:128-135. `from-v1-bib` (DOI not re-queried).
- Barnes, R., Callaghan, K. L. and Wickert, A. D. (2021). Computing water flow through complex landscapes, Part 3: Fill-Spill-Merge. Earth Surface Dynamics 9:105-121. doi:10.5194/esurf-9-105-2021. `verified-web`, `from-v1-bib`.
- Cordonnier, G., Bovy, B. and Braun, J. (2019). A versatile, linear complexity algorithm for flow routing in topographies with depressions. Earth Surface Dynamics 7:549-562. doi:10.5194/esurf-7-549-2019. `verified-web`.
- Garcia-Castellanos, D. (2006). Long-term evolution of tectonic lakes: Climatic controls on the development of internally drained basins. In Tectonics, Climate, and Landscape Evolution, GSA Special Paper 398. doi:10.1130/2006.2398(17). `verified-web`.
- Langbein, W. B. (1961). Salinity and hydrology of closed lakes. USGS Professional Paper 412. `from-v1-bib`.
- Risacher, F. and Fritz, B. (1991). Quaternary geochemical evolution of the salars of Uyuni and Coipasa, Central Altiplano, Bolivia. Chemical Geology 90:211-231. doi:10.1016/0009-2541(91)90101-V. `verified-web`.
- Fritz, S. C., Baker, P. A., Lowenstein, T. K., Seltzer, G. O., Rigsby, C. A., Dwyer, G. S., Tapia, P. M., Arnold, K. K., Ku, T.-L. and Luo, S. (2004). Hydrologic variation during the last 170,000 years in the southern hemisphere tropics of South America. Quaternary Research 61:95-104. doi:10.1016/j.yqres.2003.08.007. `verified-web` (author list beyond Fritz et al. not re-checked).
- Lowenstein, T. K. and Hardie, L. A. (1985). Criteria for the recognition of salt-pan evaporites. Sedimentology 32:627-644. doi:10.1111/j.1365-3091.1985.tb00478.x. `verified-web`.
- Hardie, L. A. and Eugster, H. P. (1970). The evolution of closed-basin brines. Mineralogical Society of America Special Paper 3:273-290. `needs-doi-check`.
- Fornari, M., Risacher, F. and Feraud, G. (2001). Dating of paleolakes in the central Altiplano of Bolivia. Palaeogeography, Palaeoclimatology, Palaeoecology 172:269-282. `needs-doi-check`.
- Fu, B. P. (1981) / Budyko-type runoff curve (as used by V1 hydro stage). `from-v1-bib`.

### 6.2 Stream power, sediment, hillslopes, thresholds

- Braun, J. and Willett, S. D. (2013). A very efficient O(n), implicit and parallel method to solve the stream power equation governing fluvial incision and landscape evolution. Geomorphology 180-181:170-179. doi:10.1016/j.geomorph.2012.10.008. `verified-web`, `from-v1-bib`.
- Yuan, X. P., Braun, J., Guerit, L., Rouby, D. and Cordonnier, G. (2019). A new efficient method to solve the stream power law model taking into account sediment deposition. JGR Earth Surface 124:1346-1365. doi:10.1029/2018JF004867. `verified-web`, `from-v1-bib`.
- Yuan, X. P., Braun, J., Guerit, L., Simon, B., Bovy, B., Rouby, D., Robin, C. and Jiao, R. (2019). Linking continental erosion to marine sediment transport and deposition: A new implicit and O(N) method for inverse analysis. Earth and Planetary Science Letters 524:115728. doi:10.1016/j.epsl.2019.115728. `verified-web`.
- Whipple, K. X. and Tucker, G. E. (1999). Dynamics of the stream-power river incision model. JGR 104:17661-17674. doi:10.1029/1999JB900120. `verified-web`, `from-v1-bib`.
- Howard, A. D. (1994). A detachment-limited model of drainage basin evolution. Water Resources Research 30:2261-2285. doi:10.1029/94WR00757. `verified-web`.
- Howard, A. D., Dietrich, W. E. and Seidl, M. A. (1994). Modeling fluvial erosion on regional to continental scales. JGR 99:13971-13986. doi:10.1029/94JB00744. `verified-web`.
- Roering, J. J., Kirchner, J. W. and Dietrich, W. E. (1999). Evidence for nonlinear, diffusive sediment transport on hillslopes and implications for landscape morphology. WRR 35:853-870. doi:10.1029/1998WR900090. `verified-web`, `from-v1-bib`.
- Roering, J. J., Kirchner, J. W. and Dietrich, W. E. (2001). Hillslope evolution by nonlinear, slope-dependent transport: Steady state morphology and equilibrium adjustment timescales. JGR 106:16499-16513. doi:10.1029/2001JB000323. `verified-web`.
- Sklar, L. S. and Dietrich, W. E. (2001). Sediment and rock strength controls on river incision into bedrock. Geology 29:1087-1090. doi:10.1130/0091-7613(2001)029<1087:SARSCO>2.0.CO;2. `verified-web`, `from-v1-bib`.
- Stock, J. D. and Montgomery, D. R. (1999). Geologic constraints on bedrock river incision using the stream power law. JGR 104:4983-4993. doi:10.1029/98JB02139. `verified-web`, `from-v1-bib`.
- Lague, D., Hovius, N. and Davy, P. (2005). Discharge, discharge variability, and the bedrock channel profile. JGR Earth Surface 110. doi:10.1029/2004JF000259. `verified-web`.
- Lague, D. (2014). The stream power river incision model: evidence, theory and beyond. ESPL 39:38-61. doi:10.1002/esp.3462. `verified-web`.
- DiBiase, R. A. and Whipple, K. X. (2011). The influence of erosion thresholds and runoff variability on the relationships among topography, climate, and erosion rate. JGR Earth Surface 116:F04036. `needs-doi-check`.
- Davy, P. and Lague, D. (2009). Fluvial erosion/transport equation of landscape evolution models revisited. JGR Earth Surface 114. doi:10.1029/2008JF001146. `verified-web`.
- Shobe, C. M., Tucker, G. E. and Barnhart, K. R. (2017). The SPACE 1.0 model: a Landlab component for 2-D calculation of sediment transport, bedrock erosion, and landscape evolution. GMD 10:4577-4604. doi:10.5194/gmd-10-4577-2017. `verified-web`.
- Kwang, J. S. and Parker, G. (2017). Landscape evolution models using the stream power incision model show unrealistic behavior when m/n equals 0.5. Earth Surface Dynamics 5:807-820. doi:10.5194/esurf-5-807-2017. `verified-web`.
- Campforts, B. and Govers, G. (2015). Keeping the edge: A numerical method that avoids knickpoint smearing when solving the stream power law. JGR Earth Surface 120:1189-1205. doi:10.1002/2014JF003376. `verified-web`.
- Montgomery, D. R. and Brandon, M. T. (2002). Topographic controls on erosion rates in tectonically active mountain ranges. EPSL 201:481-489. doi:10.1016/S0012-821X(02)00725-2. `verified-web`, `from-v1-bib`.
- DiBiase, R. A., Whipple, K. X., Heimsath, A. M. and Ouimet, W. B. (2010). Landscape form and millennial erosion rates in the San Gabriel Mountains, CA. EPSL 289:134-144. doi:10.1016/j.epsl.2009.10.036. `verified-web`, `from-v1-bib`.
- Schmidt, K. M. and Montgomery, D. R. (1995). Limits to relief. Science 270:617-620. doi:10.1126/science.270.5236.617. `verified-web`, `from-v1-bib`.
- Ruetenik, G. A. et al. (2023) (n about 2.3 fit); Portenga, E. W. and Bierman, P. R. (2011) (cosmogenic rates). `from-v1-bib` (V1 ERO-171, ERO-182; not re-queried).

### 6.3 Stratified incision, antecedent canyons, Grand Canyon

- Forte, A. M., Yanites, B. J. and Whipple, K. X. (2016). Complexities of landscape evolution during incision through layered stratigraphy with contrasts in rock strength. ESPL 41:1736-1757. doi:10.1002/esp.3947. `verified-web`.
- Perne, M., Covington, M. D., Thaler, E. A. and Myre, J. M. (2017). Steady state, erosional continuity, and the topography of landscapes developed in layered rocks. Earth Surface Dynamics 5:85-100. doi:10.5194/esurf-5-85-2017. `verified-web`.
- Karlstrom, K. E. et al. (2014). Formation of the Grand Canyon 5 to 6 million years ago through integration of older palaeocanyons. Nature Geoscience 7:239-244. doi:10.1038/ngeo2065. `verified-web`.
- Karlstrom, K. E. et al. (2012). Mantle-driven dynamic uplift of the Rocky Mountains and Colorado Plateau and its surface response: Toward a unified hypothesis. Lithosphere 4:3-22. doi:10.1130/L150.1. `verified-web`.
- Crow, R. et al. (2014). Steady incision of Grand Canyon at the million year timeframe: A case for mantle-driven differential uplift. EPSL 397:159-173. doi:10.1016/j.epsl.2014.04.020. `verified-web`.
- Pederson, J. L. et al. (2002). Differential incision of the Grand Canyon related to Quaternary faulting. Geology 30:739. doi:10.1130/0091-7613(2002)030<0739:DIOTGC>2.0.CO;2. `verified-web`.
- Flowers, R. M. and Farley, K. A. (2012). Apatite 4He/3He and (U-Th)/He evidence for an ancient Grand Canyon. Science 338:1616-1619. doi:10.1126/science.1229390. `verified-web`.
- Finnegan, N. J., Hallet, B., Montgomery, D. R., Zeitler, P. K., Stone, J. O., Anders, A. M. and Liu, Y. (2008). Coupling of rock uplift and river incision in the Namche Barwa-Gyala Peri massif, Tibet. GSA Bulletin 120:142-155. doi:10.1130/B26224.1. `verified-web` (author list beyond Finnegan and Hallet as queried).
- Schumm, S. A. and Chorley, R. J. (1966). Talus weathering and scarp recession in the Colorado Plateaus. Zeitschrift fur Geomorphologie 10:11-36. doi:10.1127/zfg/10/1966/11. `verified-web`.

### 6.4 Knickpoints, waterfalls, plunge pools

- Haviv, I., Enzel, Y., Whipple, K. X., Zilberman, E., Stone, J., Matmon, A. and Fifield, L. K. (2010). Evolution of vertical knickpoints (waterfalls) with resistant caprock: Insights from numerical modeling. JGR Earth Surface 115. doi:10.1029/2008JF001187. `verified-web`.
- Haviv, I. et al. (2006). Amplified erosion above waterfalls and oversteepened bedrock reaches. JGR Earth Surface 111. doi:10.1029/2006JF000461. `verified-web`.
- Scheingross, J. S. and Lamb, M. P. (2017). A mechanistic model of waterfall plunge pool erosion into bedrock. JGR Earth Surface 122:2079-2104. doi:10.1002/2017JF004195. `verified-web`.
- Scheingross, J. S. and Lamb, M. P. (2016). Sediment transport through self-adjusting, bedrock-walled waterfall plunge pools. JGR Earth Surface 121:939-963. doi:10.1002/2015JF003620. `verified-web`.
- Berlin, M. M. and Anderson, R. S. (2007). Modeling of knickpoint retreat on the Roan Plateau, western Colorado. JGR Earth Surface 112. doi:10.1029/2006JF000553. `verified-web`.
- Hayakawa, Y. and Matsukura, Y. (2003). Recession rates of waterfalls in Boso Peninsula, Japan, and a predictive equation. ESPL 28:675-684. doi:10.1002/esp.519. `verified-web` (coefficients not read).
- Hayakawa, Y. S. and Matsukura, Y. (2009). Factors influencing the recession rate of Niagara Falls since the 19th century. Geomorphology 110:212-216. doi:10.1016/j.geomorph.2009.04.011. `verified-web`.
- Tinkler, K. J., Pengelly, J. W., Parish, W. F. and Cowan, W. R. (1994). Postglacial recession of Niagara Falls in relation to the Great Lakes. Quaternary Research 42:20-29. doi:10.1006/qres.1994.1050. `verified-web`.
- Gilbert, G. K. (1907). The rate of recession of Niagara Falls. USGS Bulletin 306. doi:10.3133/b306. `verified-web`.
- Derricourt, R. M. (1976). Retrogression rate of the Victoria Falls and the Batoka Gorge. Nature 264:23-25. doi:10.1038/264023a0. `verified-web` (title as returned by Crossref; the brief's title differs).
- Moore, A. E. and Cotterill, F. P. D. (2010). A re-interpretation of the history of the Upper Zambezi (retreat of Victoria Falls 42 to 80 mm/yr), as quoted in a web summary; DOI not located. `needs-doi-check`.
- Lamb, M. P. and Dietrich, W. E. (2009). The persistence of waterfalls in fractured rock. GSA Bulletin 121:1123-1134. doi:10.1130/B26482.1. `verified-web`.
- Lamb, M. P., Howard, A. D., Dietrich, W. E. and Perron, J. T. (2007). Formation of amphitheater-headed valleys by waterfall erosion after large-scale slumping on Hawai'i. GSA Bulletin 119:805-822. doi:10.1130/B25986.1. `verified-web`.
- Mackey, B. H., Scheingross, J. S., Roering, J. J. and Lamb, M. P. (2014). Knickpoint formation, rapid propagation, and landscape response following coastal cliff retreat at the last interglacial sea-level highstand: Kaua'i, Hawai'i. GSA Bulletin 126:925-942. doi:10.1130/B30930.1. `verified-web`.
- Crosby, B. T. and Whipple, K. X. (2006). Knickpoint initiation and distribution within fluvial networks: 236 waterfalls in the Waipaoa River, North Island, New Zealand. Geomorphology 82:16-38. doi:10.1016/j.geomorph.2005.08.023. `verified-web`.
- Whittaker, A. C. and Boulton, S. J. (2012). Tectonic and climatic controls on knickpoint retreat rates and landscape response times. JGR Earth Surface 117. doi:10.1029/2011JF002157. `verified-web`.
- Rosenbloom, N. A. and Anderson, R. S. (1994). Hillslope and channel evolution in a marine terraced landscape, Santa Cruz, California. JGR 99:14013-14029. doi:10.1029/94JB00048. `verified-web`.
- Seidl, M. A., Dietrich, W. E. and Kirchner, J. W. (1994). Longitudinal profile development into bedrock: an analysis of Hawaiian channels. Journal of Geology 102:457-474. doi:10.1086/629686. `verified-web`.
- Whipple, K. X., Hancock, G. S. and Anderson, R. S. (2000). River incision into bedrock: Mechanics and relative efficacy of plucking, abrasion, and cavitation. GSA Bulletin 112:490-503. doi:10.1130/0016-7606(2000)112<490:RIIBMA>2.0.CO;2. `verified-web`.
- Bollaert, E. and Schleiss, A. (2003). Scour of rock due to the impact of plunging high velocity jets, Part I: A state-of-the-art review. Journal of Hydraulic Research 41:451-464. doi:10.1080/00221680309499991. `verified-web`.
- Philbrick, S. S. (1970, 1974) on Niagara recession (cited in Goudie 2020's reference list). `needs-doi-check`.
- Goudie, A. S. (2020). Waterfalls: Forms, distribution, processes and rates of recession. Quaestiones Geographicae 39(1):59-77 (publisher page read). `needs-doi-check` for DOI.
- Briceno, H. O. and Schubert, C. (1990). Geomorphology of the Gran Sabana, Guayana Shield, southeastern Venezuela. Geomorphology 3:125-141. doi:10.1016/0169-555X(90)90041-N. `verified-web`.
- Aubrecht, R. et al. (2011). Sandstone caves on Venezuelan tepuis: Return to pseudokarst? Geomorphology 132:351-365. doi:10.1016/j.geomorph.2011.05.023. `verified-web`.

### 6.5 Escarpments

- Tucker, G. E. and Slingerland, R. L. (1994). Erosional dynamics, flexural isostasy, and long-lived escarpments: A numerical modeling study. JGR 99:12229-12243. doi:10.1029/94JB00320. `verified-web`.
- Kooi, H. and Beaumont, C. (1994). Escarpment evolution on high-elevation rifted margins. JGR 99:12191-12209. doi:10.1029/94JB00047. `verified-web`.
- Weissel, J. K. and Seidl, M. A. (1997). Influence of rock strength properties on escarpment retreat across passive continental margins. Geology 25:631. doi:10.1130/0091-7613(1997)025<0631:IORSPO>2.3.CO;2. `verified-web`.
- Weissel, J. K. and Seidl, M. A. (1998). Inland propagation of erosional escarpments and river profile evolution across the southeast Australian passive continental margin. In Rivers over Rock, AGU Geophysical Monograph 107:189-206. doi:10.1029/GM107p0189. `verified-web`.
- Howard, A. D. (1995). Simulation modeling and statistical classification of escarpment planforms. Geomorphology 12:187-214. doi:10.1016/0169-555X(95)00004-O. `verified-web`.
- Fleming, A., Summerfield, M. A., Stone, J. O., Fifield, L. K. and Cresswell, R. G. (1999). Denudation rates for the southern Drakensberg escarpment, SE Africa, derived from in-situ-produced cosmogenic 36Cl: initial results. Journal of the Geological Society 156:209-212. doi:10.1144/gsjgs.156.2.0209. `verified-web` (co-authors from memory).
- Brown, R. W. et al. (2002). Denudational history along a transect across the Drakensberg Escarpment of southern Africa derived from apatite fission track thermochronology. JGR 107. doi:10.1029/2001JB000745. `verified-web`.
- van der Beek, P. et al. (2002). Modeling postbreakup landscape development and denudational history across the southeast African (Drakensberg Escarpment) margin. JGR 107. doi:10.1029/2001JB000744. `verified-web`.
- Moore, A. and Blenkinsop, T. (2006). Scarp retreat versus pinned drainage divide in the formation of the Drakensberg escarpment, southern Africa. South African Journal of Geology 109:599-610. doi:10.2113/gssajg.109.4.599. `verified-web` (second author from memory).
- Willett, S. D., McCoy, S. W., Perron, J. T., Goren, L. and Chen, C.-Y. (2014). Dynamic reorganization of river basins. Science 343:1248765. doi:10.1126/science.1248765. `verified-web` (co-authors from memory).
- Forte, A. M. and Whipple, K. X. (2018). Criteria and tools for determining drainage divide stability. EPSL 493:102-117. doi:10.1016/j.epsl.2018.04.026. `verified-web`.
- Perron, J. T. and Royden, L. (2013). An integral approach to bedrock river profile analysis. ESPL 38:570-576. doi:10.1002/esp.3302. `verified-web`.
- Ollier, C. D. (1985); Ollier, C. D. and Marker, M. E. (1985). The Great Escarpment of Southern Africa. Zeitschrift fur Geomorphologie Suppl. 54:37-56. `needs-doi-check`.
- Hirt, C. W. and Nichols, B. D. (1981). Volume of fluid (VOF) method for the dynamics of free boundaries. Journal of Computational Physics 39:201-225. doi:10.1016/0021-9991(81)90145-5. `verified-web`.

### 6.6 Branching fluvial landforms

- Leopold, L. B. and Maddock, T. (1953). The hydraulic geometry of stream channels and some physiographic implications. USGS Professional Paper 252. doi:10.3133/pp252. `verified-web`, `from-v1-bib`.
- Leopold, L. B. and Wolman, M. G. (1957). River channel patterns: braided, meandering, and straight. USGS Professional Paper 282-B:39-85. `from-v1-bib`.
- Leopold, L. B. and Wolman, M. G. (1960). River meanders. GSA Bulletin 71:769-794. `from-v1-bib` (V1 noted its DOI was from memory: `needs-doi-check`).
- Langbein, W. B. and Leopold, L. B. (1966). River meanders: theory of minimum variance. USGS Professional Paper 422-H. `from-v1-bib`.
- Wilkerson, G. V. and Parker, G. (2011). Physical basis for quasi-universal relationships describing bankfull hydraulic geometry of sand-bed rivers. Journal of Hydraulic Engineering 137:739-753. doi:10.1061/(ASCE)HY.1943-7900.0000352. `verified-web`.
- Parker, G., Wilcock, P. R., Paola, C., Dietrich, W. E. and Pitlick, J. (2007). Physical basis for quasi-universal relations describing bankfull hydraulic geometry of single-thread gravel-bed rivers. JGR Earth Surface 112. doi:10.1029/2006JF000549. `verified-web`.
- Dunne, K. B. J. and Jerolmack, D. J. (2020). What sets river width? Science Advances 6. doi:10.1126/sciadv.abc1505. `verified-web`.
- Howard, A. D. and Knutson, T. R. (1984). Sufficient conditions for river meandering: A simulation approach. WRR 20:1659-1667. doi:10.1029/WR020i011p01659. `verified-web`.
- Ikeda, S., Parker, G. and Sawai, K. (1981). Bend theory of river meanders. Part 1. Linear development. Journal of Fluid Mechanics 112:363-377. doi:10.1017/S0022112081000451. `verified-web`.
- Seminara, G. (2006). Meanders. Journal of Fluid Mechanics 554:271-297. doi:10.1017/S0022112006008925. `verified-web`.
- Camporeale, C., Perona, P., Porporato, A. and Ridolfi, L. (2005). On the long-term behavior of meandering rivers. WRR 41. doi:10.1029/2005WR004109. `verified-web`.
- Stolum, H.-H. (1996). River meandering as a self-organization process. Science 271:1710-1713. doi:10.1126/science.271.5256.1710. `verified-web`.
- Hickin, E. J. and Nanson, G. C. (1975). The character of channel migration on the Beatton River, northeast British Columbia, Canada. GSA Bulletin 86:487. doi:10.1130/0016-7606(1975)86<487:TCOCMO>2.0.CO;2. `verified-web`.
- van den Berg, J. H. (1995). Prediction of alluvial channel pattern of perennial rivers. Geomorphology 12:259-279. doi:10.1016/0169-555X(95)00014-V. `verified-web` (criterion constants not read).
- Parker, G. (1976). On the cause and characteristic scales of meandering and braiding in rivers. Journal of Fluid Mechanics 76:457-480. doi:10.1017/S0022112076000748. `verified-web`.
- Murray, A. B. and Paola, C. (1994). A cellular model of braided rivers. Nature 371:54-57. doi:10.1038/371054a0. `verified-web`.
- Syvitski, J. P. M. and Saito, Y. (2007). Morphodynamics of deltas under the influence of humans. Global and Planetary Change 57:261-282. doi:10.1016/j.gloplacha.2006.12.001. `verified-web`.
- Syvitski, J. P. M. and Milliman, J. D. (2007). Geology, geography, and humans battle for dominance over the delivery of fluvial sediment to the coastal ocean. Journal of Geology 115:1-19. doi:10.1086/509246. `verified-web`, `from-v1-bib`.
- Jerolmack, D. J. and Swenson, J. B. (2007). Scaling relationships and evolution of distributary networks on wave-influenced deltas. GRL 34. doi:10.1029/2007GL031823. `verified-web`.
- Jerolmack, D. J. and Mohrig, D. (2007). Conditions for branching in depositional rivers. Geology 35:463. doi:10.1130/G23308A.1. `verified-web`.
- Slingerland, R. and Smith, N. D. (2004). River avulsions and their deposits. Annual Review of Earth and Planetary Sciences 32:257-285. doi:10.1146/annurev.earth.32.101802.120201. `verified-web`.
- Nienhuis et al. delta-area regression (log10 A* = 5.463 + 0.932 log10 Q_s) and Edmonds et al. 2020 delta land share, as carried in V1. `from-v1-bib`; publication metadata not re-verified here.
- Bull, W. B. (1964). Geomorphology of segmented alluvial fans in western Fresno County, California. USGS Professional Paper 352-E. doi:10.3133/pp352e. `verified-web`, `from-v1-bib`.
- Whipple, K. X. and Trayler, C. R. (1996). Tectonic control of fan size: the importance of spatially variable subsidence rates. Basin Research 8:351-366. doi:10.1046/j.1365-2117.1996.00129.x. `verified-web`.
- Weissmann, G. S., Hartley, A. J., Nichols, G. J., Scuderi, L. A., Olson, M., Buehler, H. and Banteah, R. (2010). Fluvial form in modern continental sedimentary basins: Distributive fluvial systems. Geology 38:39-42. doi:10.1130/G30242.1. `verified-web` (co-authors from memory).
- Allen, G. H. and Pavelsky, T. M. (2018). Global extent of rivers and streams. Science 361:585-588. doi:10.1126/science.aat0636. `verified-web`, `from-v1-bib`.
- Bagnold, R. A. (1966). An approach to the sediment transport problem from general physics. USGS Professional Paper 422-I. doi:10.3133/pp422i. `verified-web`.

### 6.7 Megafloods

- Baker, V. R. (1973). Paleohydrology and sedimentology of Lake Missoula flooding in eastern Washington. GSA Special Paper 144. doi:10.1130/SPE144-p1. `verified-web`.
- Baker, V. R. (2009). The Channeled Scabland: A retrospective. Annual Review of Earth and Planetary Sciences 37:393-411. doi:10.1146/annurev.earth.061008.134726. `verified-web`.
- O'Connor, J. E. and Baker, V. R. (1992). Magnitudes and implications of peak discharges from glacial Lake Missoula. GSA Bulletin 104:267-279. doi:10.1130/0016-7606(1992)104<0267:MAIOPD>2.3.CO;2. `verified-web`.
- Larsen, I. J. and Lamb, M. P. (2016). Progressive incision of the Channeled Scablands by outburst floods. Nature 538:229-232. doi:10.1038/nature19817. `verified-web`.
- Lehnigk, K. E., Larsen, I. J. and Lamb, M. P. (2022). Pleistocene megaflood discharge in Grand Coulee, Channeled Scabland, USA. JGR Earth Surface 127. doi:10.1029/2021JF006135. `verified-web` (author order from memory).
- Lamb, M. P. and Fonstad, M. A. (2010). Rapid formation of a modern bedrock canyon by a single flood event. Nature Geoscience 3:477-481. doi:10.1038/ngeo894. `verified-web`.
- Walder, J. S. and Costa, J. E. (1996). Outburst floods from glacier-dammed lakes: the effect of mode of lake drainage on flood magnitude. ESPL 21:701-723. doi:10.1002/(SICI)1096-9837(199608)21:8<701::AID-ESP615>3.0.CO;2-2. `verified-web`.
- Benito, G. and O'Connor, J. E. (2003). Number and size of last-glacial Missoula floods in the Columbia River valley between the Pasco Basin, Washington, and Portland, Oregon. GSA Bulletin 115:624-638. `needs-doi-check`.
- Clague, J. J. and Mathews, W. H. (1973). The magnitude of jokulhlaups. Journal of Glaciology 12:501-504. `needs-doi-check`.
- Baker, V. R. and Costa, J. E. (1987). Flood power. In Catastrophic Flooding, Allen and Unwin. `needs-doi-check`.
- Ritter, A. (1892). Die Fortpflanzung der Wasserwellen. Zeitschrift des Vereines Deutscher Ingenieure 36:947-954 (dam-break solution). `needs-doi-check`.

## 7. Decisions for the founders (architecture and interface; recommended option first)

1. **Two-state macro column (thalweg `b` and rim `s`) plus `c` cap-coverage fraction and per-unit exposure times**
   (section 2.2, 2.3, 2.6). Recommended. Alternative: nodal `h` only plus procedural canyons (rejected:
   cannot satisfy mass closure or the plateau lesson of V1). Adds about 12 to 20 MB at `N = 128` and a format layer
   bump to `.dtplanet` (public data format).
2. **Lagrangian knickpoint records on river links** instead of nodal-height knickpoints (section 2.5). Recommended;
   the smearing arithmetic (280 to 390 km after 1 Myr) is decisive. It is a new public layer (`knickpoints.dtl`).
3. **Static, hash-deterministic meander and oxbow realisation** in synth (section 2.7, 3.4), not a time-evolving
   migration solver. Recommended for statelessness; the cost is no meander history.
4. **Game-scale widening policy** (section 3.3): `w_min` and `f_x` for channels, gorges and overhangs. These are
   outward-facing (what players see) and should be set by Ben, with physical widths recorded alongside.
5. **Megaflood as a macro event** keyed on the climate stage's ice-dam geometry (section 2.8), fitted threshold
   parameters (`beta_flood`) instead of an extrapolated Niagara law. Recommended.
6. Exponent ratio `m/n`: use 0.35 to 0.45 and re-fit `K_f` (section 5.1), rather than V1's 0.5. Recommended; a
   calibration change, reversible.

## 8. Open items before implementation

- Read the PDFs for the coefficients not obtained: Hayakawa and Matsukura 2003 (equation), van den Berg 1995
  (threshold constants), Yuan et al. 2019 (per-node closed form), Kwang and Parker 2017 (exact statement of the
  `m/n = 0.5` pathology), Moore and Cotterill 2010 (Victoria rate and DOI).
- Re-check every `memory` Earth number (Grand Canyon depth, length and width; Niagara height; Victoria width;
  rock `sigma_t`) before it becomes a test threshold.
- Confirm Scablands retreat per flood and the value of `beta_flood` against Moses Coulee and Grand Coulee length data
  (Larsen and Lamb 2016; Lehnigk et al. 2022).
- Decide the rock-strength catalogue source for `sigma_t` and joint spacing per rock class in
  `data/earthlike/rock_classes` (an existing data file is the intended home; none was edited here).
