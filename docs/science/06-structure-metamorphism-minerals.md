# 06. 3D Structure, Metamorphism, Temporal Mineral Systems and Geothermal Provinces

Deep Time V2 science specification, Deep Physics Research Agent #6.
Written 2026-11-29. Status: research specification, not code. No Rust file was edited.

## 0. How to read this document

**Citation tags.** Every reference in section 8 carries one tag.

| Tag | Meaning |
|---|---|
| `verified-web` | The DOI or URL was resolved against Crossref or a publisher/agency page in this session, and title, year, journal and pages match. Where a number in the paper was also read in full text, the text says so. |
| `from-v1-bib` | Taken from the V1 archive (`v1.0-archive:docs/science/*.md`, `docs/research/notes/ore_genesis_modeling.md`, `data/earthlike/usgs/*.json`). V1 read or verified it; I did not re-open it. |
| `needs-doi-check` | A book, report or paper with no DOI that I could resolve. The existence of the work is not in doubt for the well known ones, but nobody should paste a DOI for it until it is checked. |

**Confidence marks on numbers inside the text.** `(V)` read in a source this session or by V1 in full text. `(R)` recalled from the literature and not re-checked: confirm before it is coded. `(D)` a design choice of this specification, with the reason given. A number with no mark is arithmetic from numbers that are marked.

**Standing constraints I respected.** SI units throughout (metres, seconds, pascals, kelvin; Myr and degrees Celsius are used only where a source quotes them, and each is converted where it enters an equation). No rule that refuses, caps retries, auto-removes, quarantines or auto-disables anything is proposed. Where V1 had such a rule (section 5) I recommend dropping it, not porting it. Where this document proposes a clamp on a physical quantity it is marked `(D)` and is a modelling bound for the founders to accept or reject, not an agent rule.

---

## 1. Scope and unified 3D subsurface architecture

### 1.1 What this subsystem must answer

For any 3D query `(n, r)` (unit vector `n` on the planet, radius `r` in metres) at any saved time, the engine must return: the rock class, its bedding attitude, its metamorphic facies and peak P-T, whether the point is inside a pluton, aureole, dyke, neck or ore body, and, on request, the causal chain "why is this here". It must do so with no table lookups keyed on cubed-sphere `(face, i, j)` that can disagree across a face edge, and without a per-voxel bake.

V1 answered this by baking a 134 M-cell raster, running the deposit stage once after the whole history, and giving structures a rectangular window on a Lambert map (see section 5). V2 replaces all three.

### 1.2 The four registries and one column store

```
                       EventLog (append-only, exists in deeptime-format)
                       orogeny | rift | LIP | impact | glaciation | mineralization | ...
                               ^ cause ids (u32)
   +-----------------------------+------------------------------+----------------------------+
   | StrataColumn (per cell)     | StructureRegistry            | PlutonRegistry             |
   | Eulerian FV, <=32 units     | Lagrangian markers           | Lagrangian markers         |
   | UNDEFORMED ("restored")     | windowed Noddy events        | ellipsoids + aureoles      |
   | stratigraphy + peak P-T     | fold/fault/dyke/neck/tilt    | + dyke swarms (procedural) |
   +-----------------------------+------------------------------+----------------------------+
                      \                     |                              /
                       \                    |                             /
                        +-------- deeptime-noddy inverse kinematics -----+
                                           |
                                    DepositRegistry (Lagrangian markers + burial ledger
                                    + causal slots), geothermal sites, province map
```

| Store | Frame | What it holds | Why this frame |
|---|---|---|---|
| `StrataColumn` | Eulerian, one per cubed-sphere cell (`deeptime-core::surface`) | The **undeformed** stack: unit id, rock class, thickness, deposition age (top and base), peak temperature and pressure, facies code | Conservative finite-volume advection and surface processes already live here. Folds do not: a kinematic fold is a query-time displacement, so a stack never needs "un-folding". |
| `StructureRegistry` | Lagrangian markers advected with the lithosphere | One record per fold train, fault segment, dyke swarm, neck or tilt: a `deeptime-noddy` `Windowed` event plus its age | Structures must stay attached to the rock that carries them (V1 did this per plate; V2's lithosphere is a continuum, section 1.4). |
| `PlutonRegistry` | Lagrangian markers | Ellipsoid bodies with emplacement age; aureole is derived, not stored | Same. A pluton is an intrusion event in Noddy's sense, so younger faults and folds must displace it (V1 did not do this). |
| `DepositRegistry` | Lagrangian markers | Formation-time record, burial and exhumation ledger, causal slots | Recorded **during** the run (section 3.4), so survival and provenance are known, not reconstructed. |
| Province and geothermal layers | Eulerian per cell, plus site list | Classification, heat flow, hydrothermal sites | Sections 2.11 and 2.12. |

### 1.3 One ordered event list per point: the composition rule

Noddy (Jessell 1981; Jessell and Valenta 1996; Jessell et al. 2022) finds the rock at a point by undoing the history youngest first. V2 uses exactly that, but with **every** age-bearing object in one list, not only folds and faults:

```
candidates(p) = StructureRegistry ∪ PlutonRegistry ∪ DepositRegistry   (those whose reach cap contains p)
sort candidates by age descending-in-time, i.e. youngest first
q = p
for e in candidates:                         # youngest to oldest
    q' = e.undo(q)                           # Noddy undo; Moved(q') or Inside(e)
    if e is a displacement event:
        if age_of_rock(column, q') < e.age:  # the rock at the restored point formed after e
            continue                         # e never moved it: keep q, skip e   (angular unconformity)
        q = q'
    else:                                    # intrusion-like: pluton, dyke, neck, deposit
        if q inside e.shape(q):              # tested in the restored frame
            return e.rock_or_ore(q)
return column.rock_at(q)                     # undeformed stratigraphy, with its stored facies
```

Three properties follow, and each fixes a V1 defect:

1. **Younger structures displace older bodies.** An ore body or pluton is tested *after* the events younger than itself have been undone, so a later thrust carries it. V1 stored plutons, stocks and ore bodies as fixed bodies that "are not offset by younger faults".
2. **Unconformities are not special.** An event only moves rock older than itself. `age_of_rock` is a binary search over at most 32 units of the restored column (unit top age `>=` event age means the unit existed before the event; V1 used the same "youngest part is older" test for aureoles). A post-fold cover is flat across the fold for free.
3. **Precedence is by age, not by id.** V1: "where bodies overlap the first by id keeps the block". V2: where bodies overlap, the younger intrusion wins inside its own shape, because it is met first when undoing youngest first. No id order, no `role` flag.

Cost: a point is touched by at most a handful of events. Measured V1 coverage was structures over 48 % of columns, mostly one or two deep. The candidate list is gathered once per cell, sorted once per checkpoint, and the per-query loop is a few dozen flops per event.

### 1.4 Plate riding without plates: Lagrangian markers in a continuum lithosphere

`ARCHITECTURE.md` section 3.2 replaced V1's rigid plate polygons with a continuum thin-shell viscoplastic solver and a velocity field `v_i` on the cubed sphere. "Rides its plate" therefore becomes "rides the flow". Each marker (structure, pluton, deposit) carries `(c, azimuth)`:

```
c_{n+1}   = Exp_c( v(c) * dt )                 # exponential map on the unit sphere; v interpolated by geodesic kernel (rule S4, 1.5)
azim_{n+1} = azim_n + 0.5 * (curl v . c) * dt   # local solid-body rotation from vertical vorticity
strain_acc += eps_dot_II(c) * dt                # accumulated finite strain at the marker
```

The thin-shell rheology localises deformation at boundaries and keeps interiors nearly rigid, so rigid advection is accurate outside boundary zones. `strain_acc` is stored so the Workbench can show "this fold train has been reworked by strain X" and so a young deformation event overprints it. A marker is **not** deleted when its strain is large (V1's "no crust for ten steps then drop" is a rule I recommend not carrying). It is consumed only by the mass balance:

- At each step, for the cell holding the marker, the continental/crustal column loses a mass fraction `f = (crust mass leaving through subduction faces + converted to melt) / (crust mass in cell)`. Each marker in that cell is tombstoned with probability `f` (unbiased conservation sampling; a marker on a column that is entirely subducted has `f = 1`).
- A tombstoned marker is **kept** as a 16-byte tombstone `{id, kind, t_end, cause}` in the provenance log. "This ore body existed and was subducted at 210 Ma" is science output, not garbage.

Accretion and obduction (VMS blocks scraped into a wedge, ophiolite flakes) are the survivors of the same sampling: a marker whose crust is conserved into the overriding wedge (felsic thickness gain in the neighbouring cell) is moved there instead of tombstoned.

### 1.5 Zero cell-edge seams: the four rules

A seam appears when two cells disagree about the same physical point. The engine avoids every source of disagreement by construction:

**Rule S1. Structures are not owned by cells.** A record has a centre `c` (a 3-vector in `f32`, 0.4 m resolution) and a **reach cap**: angular radius `r_s = hypot(half_along, half_across) / R_planet`. The cell index is a *superset lookup table*, not an owner (S2).

**Rule S2. Closed-cell multi-insert.** Each cubed-sphere cell stores, in a CSR array, the id of every record whose reach cap intersects the cell's *closed* bounding cap (centre `c_i`, radius `rho_i` = max angle to its four corners, computed once). Test in 3D, never in face coordinates:

```
insert id in cell i   iff   angle(c_s, c_i) <= r_s + rho_i
```

A query point lies in some cell; because lists include the boundary and are supersets of the true set, a point exactly on an edge gets an identical candidate set from either neighbour (the exact weights are evaluated in 3D, rule S4, so identical candidates give identical output). Cell lookup of a query uses the cubed-sphere inverse map with a deterministic tie-break on face order (`+X, -X, +Y, -Y, +Z, -Z`).

**Rule S3. Event geometry is defined in a local azimuthal-equidistant chart about the record's own centre, never in any cell or face chart.** Horizontal position: `(x, y) = R * theta * (cos a, sin a)` with `theta` the angle from `c` and `a` the bearing in a tangent basis derived from `c` by a deterministic rule (cross with the world axis least aligned with `c`). Vertical coordinate: **`z = r - R_planet` radial at the query point, not a tangent-plane height.** At a 200 km reach the tangent plane departs from the sphere by `R(1 - cos 0.031) = 3.1 km`, which is larger than a fold's amplitude. The Noddy displacement `(dx, dy, dz)` is applied as a horizontal vector in the chart and a radial shift at `p`. Chart distortion of azimuthal-equidistant at `theta = 0.15 rad` is below 0.4 % in the transverse direction `(D)`. Reach is therefore capped at 0.15 rad (about 950 km) `(D)`; longer features are generated as several records (below).

**Rule S4. Smooth interpolation uses geodesic kernels over graph neighbours, not face-index stencils.** V1's "4x4 cubic B-spline over cells" is a tensor in `(i, j)` and has no meaning across an edge or at the eight cube corners where three faces meet. V2 reads the `StrataColumn` (and any Eulerian field) as

```
w_k(p) = psi( |p - c_k| / h ),    psi(s) = (1 - s)^4 (4 s + 1)  for s < 1, else 0      # Wendland C2
value(p) = sum_k w_k(p) * value_k / sum_k w_k(p)
```

where `|.|` is chord distance, `h = 1.6 * local spacing`, and the cell set is the 2-ring of the query's cell taken from the adjacency table that already exists (4-neighbour and 8-neighbour across face edges; corner cells have 7 neighbours). Because weights depend only on 3D position and the kernel support is inside the 2-ring, the result is continuous across face edges and corners and is invariant to the face the cell lives on. Wendland functions are positive definite and `C2` (Wendland 1995, `needs-doi-check`). Units are matched across the stencil **by stratigraphic key** (age band), as V1 did, so a bed present in some cells pinches out smoothly instead of blending unlike rocks.

**Long features are several records, not one big window.** A dyke swarm of 2,000 km (Mackenzie) is a `SwarmRecord` (one parent: pole, fan angle, spacing, mean thickness, length distribution parameters, seed, age). Individual dykes are generated on demand from `(swarm_id, i)` with a counter-based PRNG, so each is again a short record with its own small cap; memory is O(1) per swarm. A 1,000 km thrust belt is a chain of fault segments (Noddy's `Window.half_along`), each with its own bell-shaped slip, whose tips overlap, which is also what natural segmented faults do (Cowie and Scholz 1992, `verified-web`).

### 1.6 Where each piece runs in the step loop

```
per step (1-2 Myr)                                         cost class
 1 lithosphere/surface stages (existing)                   existing
 2 STRAIN SAMPLE   : strain, extension, shear fields -> Poisson draws of new structures      O(cells)
 3 MAGMA SAMPLE    : arc/collision melt windows -> new plutons, dyke swarms, necks            O(cells)
 4 THERMAL STEP    : implicit 1D column per orogenic cell (2.4) -> update peak P-T per unit    O(cells_orogen * 64)
 5 MINERAL SYSTEMS : 4-factor prospectivity per type per cell -> Poisson -> DepositRecord     O(cells * types)
 6 MARKER STEP     : advect markers; update burial ledgers; tombstone by mass balance          O(markers)
 7 EVENTLOG        : append causes for steps 2,3,5 with parent links                          O(new)
at checkpoint/final: rebuild CSR cell lists, sort per-cell candidate lists by age.            O(markers * cells_hit)
```

Mineral systems are evaluated **inside** step 5 from the live fields, not from stored frames. V1 stored about 30 fields per cell per frame, one frame every few Myr, then ran the deposit stage once at the end; V2 stores none of them (section 3.5).

---

## 2. Governing equations and facies / mineral-system rules (SI)

### 2.1 Kinematic folding: Biot dominant wavelength (resolves V1 open question 3)

**The problem V1 recorded.** Every fold train was drawn with a wavelength about 16 km "whatever lies under it". At true height that pulled granite basement up through thin cover in keels. V1's `folds-faults-intrusions.md` open question 3 asked for wavelength from layer thickness and shows DEF-002 "stated, not used".

**The theory.** For a single competent layer of thickness `H` and viscosity `eta_L` embedded in an incompressible viscous matrix of viscosity `eta_M`, shortening parallel to the layer, the linear instability amplifies all wavelengths but one grows fastest. With `R = eta_L / eta_M` (Biot 1961; the form below is Schmalholz and Mancktelow 2016 eq. 13, text extracted and read this session `(V)`):

```
L_d = 2 * pi * H * (R / 6)^(1/3)                     (embedded layer, Newtonian)             [Biot 1961; SM2016 eq. 13]
alpha_d  proportional to R^(2/3)  (SM2016 eq. 14; prefactor not transcribed)   (maximum dimensionless amplification)
```

The layer dominates wavelength selection only if `alpha_d` is large enough to grow before the shortening finishes: SM2016 give `R > about 25` for `alpha_d > 10` in the linear case, and an effective `R >= about 8` suffices when both layer and matrix are power-law with `n = 3` `(V)`. Eq. 20 `(V)`: `alpha_d ~ 1.21 (n n_M)^(1/3) R^(2/3)`. Natural single-layer folds have **`L/H` between 2 and 16 with mean about 6.5** (Hudleston and Treagus 2010, as quoted in SM2016 `(V)`); `R_eff = 6 (6.5/2pi)^3 = 6.6` reproduces the mean. This is what "effective R" means for a power-law layer.

**Variants the engine needs** (Schmalholz and Mancktelow 2016, Table 2, read from PDF text `(V)` for structure and `(R)` for exact exponents, which must be re-read against the PDF before coding):

| Regime | `L_d / H` | Use in V2 |
|---|---|---|
| Few embedded layers, `m` equal layers | `2 pi (m R / 6)^(1/3)` | Multilayer cover with `m <= 2 pi (R/6)^(1/3)` |
| Confined multilayer (competent + weak layers of equal thickness, `R > 50`) | `L_d = 1.9 * sqrt(H * H_tot)` (SM2016 eq. 32, Biot 1964) | Thick stratified cover (platform carbonates and shales): wavelength set by individual bed thickness and total thickness, almost independent of `R` |
| Detachment folding (competent layer on a weak layer of finite thickness `H_M`) | `1.2 pi (R/(3n))^(1/6) (H_M/H)^(1/2)` (exponents `(R)`) | Zagros-type cover on Hormuz salt; Appalachian Valley and Ridge on shale |
| Large-scale folding (competent layer over an inviscid-like weak medium, gravity restoring) | `2 pi (2 eta D_xx / (Delta_rho g H))^(1/2)` `(R)` | Crust and lithosphere scale folding (Central Asia, Indian Ocean) where `L >= 50 km` |
| Free upper surface on a viscous half-space | cube-root factor changes (Biot 1961 gives a different constant than 6) | **`needs-doi-check`**; V2 uses the embedded form unless Biot 1961 is read and the constant confirmed |

**How V2 chooses `H` and `R` from the data it already has.** The mechanical stratigraphy is read from the restored `StrataColumn` at the structure's centre at the structure's age:

1. Classify each unit by a competence class from `rocks.json` (`family`, `groups`, `tags`; recommended new field `rheology.competence in {strong, intermediate, weak}`, data addition outside this task): *strong* = limestone, dolostone, sandstone, quartzite, conglomerate, BIF, basalt, gabbro, granite, gneiss; *weak* = shale, mudstone, marl, evaporite (halite, gypsum, anhydrite), coal, black shale; *intermediate* = chalk, siltstone, tuff.
2. `H` = thickness of the **top strong unit run** (contiguous strong units, skipping beds under 5 % of the run) in the folded interval; `H_tot` = thickness of the whole stack above the detachment.
3. Detachment: the shallowest weak unit with thickness `T_w >= 100 m` `(D)` below the strong run, if any. If found use detachment folding with `H_M = T_w`; else use the embedded form with the strong run in a weak or crystalline matrix; if the stack is crystalline basement to the surface use large-scale folding (crustal `H`).
4. `R` from a viscosity-contrast table by pair (strong, weak): strong over weak shale/evaporite `R_eff in [10, 100]`, crystalline over crystalline `R_eff in [2, 10]`, evaporite detachment `R_eff in [100, 1000]` `(D, bracketed by SM2016 ranges and the Zagros calibration below)`. A seeded draw inside the bracket gives scatter.
5. `L = 2 pi H (R_eff/6)^(1/3)`, then multiplied by a lognormal scatter `sigma = 0.25` `(D)` (observed `L/H` spans a factor 8).

**Zagros check (calibration).** Mouthereau et al. 2007 measured `15.8 +/- 5.3 km` over 149 anticlines `(V1, full text)`. `L/H = 6.5` implies `H_eff = 2.4 km`; the range `L/H = 2 to 16` implies `H = 7.9 km to 1.0 km`. A competent group of 1 to 2.4 km under Zagros anticlines is consistent with the carbonate-dominated middle cover, so the single fixed 16 km value of V1 was the right answer for exactly one place and wrong for thin cover (a 300 m cover with `R_eff = 25` gives `L = 3 km`, not 16 km).

**Fold geometry.**

```
e        shortening fraction of the layer (pure shear of cover)     0.08 to 0.30 in Zagros (Alavi 2007; Mouthereau et al. 2007)   (V1, full text)
A_arc    = L * sqrt(e) / pi              first-order sine arc-length-conserving half-amplitude          (V1 DEF-007)
         exact arc length of y = A sin(2 pi x / L) via elliptic integral; first-order overstates e at 0.30
d_det    depth to detachment (m)
A_area   = pi * d_det * e                 detachment fold area balance, Epard and Groshong 1993; Jamison 1987   (verified-web)
A        = min(A_arc, A_area, T_w)        (D)  T_w = thickness of the weak detachment unit: the anticline needs T_w >= A of material, the syncline gives it up
axis length = (5 to 12) * L ; Zagros anticlines up to 150-200 km, i.e. 9 to 12 L   (Alavi 2007)   (V1, full text)
train width = 3 to 6 L
```

**The vertical envelope that prevents the V1 keel.** Noddy's fold shifts every point of a column by the same vertical amount, and V1's `windowed.rs` documents this ("both displace every point of a vertical column by the same vector"). A uniform vertical shift pulls basement up under a thin cover. Physically a buckle fold of wavelength `L` decays with depth below the folded layer over about `L` (contact strain is negligible outside a zone about one initial wavelength, SM2016 on Ramberg 1962 `(V)`) and **detaches** at the weak layer. The recommendation, in the form that keeps the "column is a few shifted intervals" property that V1's column rule relies on:

```
fold displacement  dz(x, y, z_restored) =  w(x, y) * A * profile(2 pi (b - offset) / L)   for z_restored above the detachment horizon
                                          0                                                for z_restored below it
detachment unit thickness change:           +dz in the anticline, -dz in the syncline (clipped at 0)
```

That is a piecewise (not smooth) vertical envelope: one cut at a *stratigraphic horizon*, not at an arbitrary depth. The column is still a stack of intervals that are shifted copies; the detachment unit simply thickens under anticlines and thins under synclines, conserving area. The constraint `A <= T_w` makes "granite pulled through thin cover" impossible: if no weak unit thick enough exists the fold is **thick-skinned** and uses the crustal (large-scale) wavelength, so basement-cored uplifts have `L >= 50 km` and amplitude set by crustal shortening, not 16 km folds with kilometre amplitudes. `true_height_share` can then default to 1 (true metres), which is what the founder asked for on 2026-10-02 once wavelength follows thickness.

Fold shape beyond sine (chevron, box, overturned, fault-propagation and fault-bend folds; V1 limitation) is out of scope for this specification but the literature to implement it is cited: Suppe 1983 (fault-bend), Mitra 1990 (fault-propagation) (both `verified-web`).

### 2.2 Faults: geometry, slip, scaling

**Anderson regimes.** Coulomb failure with internal friction `mu = tan(phi)`:

```
normal (sigma_1 vertical):          dip = 45 deg + phi/2
thrust (sigma_3 vertical):          dip = 45 deg - phi/2
strike-slip (sigma_2 vertical):     dip = 90 deg, rake 0 deg or 180 deg
```

Byerlee 1978 friction `mu = 0.6 to 0.85` `(verified-web, from the paper)` gives `phi = 31 to 40 deg`, so normal dips 60.5 to 65 deg, thrust dips 29.5 to 25 deg. V1's ranges (normal 55 to 70, thrust 20 to 40, `(V1)`: Anderson 1905; Collettini and Sibson 2001) bracket these. Active normal ruptures span 30 to 65 deg (Collettini and Sibson 2001 `verified-web`; low dips need weak fault rock). **At true metres no dip distortion is applied** (V1 DEF-011 distorted dips to 80-85 deg and 5-13 deg in order to draw 4/15 height; with true height shares of 1 that distortion is zero).

**Regime from the stress field**: choose regime from the lithosphere solver's principal strain-rate tensor at the marker: `eps_dot_vertical` sign relative to the horizontal principal axes (extension: normal; shortening: thrust; if the intermediate axis is vertical: strike-slip). The V1 strain proxies (shortening, extension, shear) map directly.

**Displacement-length scaling** (maximum displacement `D` and trace length `L`):

```
D = gamma * L^c,    c ~ 1 ... 1.06 (Cowie and Scholz 1992; Schlische et al. 1996)     verified-web
normal faults:   D ~ 0.03 L^1.06        (Schlische 1996 via Lathrop 2022, V1)         gamma ~ 1e-3 .. 1e-1
thrusts:         D / L ~ 0.07           (Elliott 1976)                                  verified-web
```

(Kim and Sanderson 2005 review the spread and the 'lateral propagation' bias `verified-web`.) Slip is distributed as a bell, which is Noddy's `Window.half_along` weight `bump(t) = (1 - t^2)^2`; the maximum slip sits at the middle of the trace, tips have zero slip. Fault length lognormal, median 40 km, `sigma = 0.5` (V1 DEF-013 `(D)`), generated as segments (section 1.5).

**Thrust belts as critical wedges.** Davis, Suppe and Dahlen 1983 `verified-web`: a fold-thrust wedge has a critical taper `alpha + beta` (surface slope plus detachment dip) set by wedge and fault-zone friction and pore pressure. The V2 lithosphere solver already carries the topography and detachment (sediment base) of a foreland; the **belt width** can be taken as `W = h_front / tan(taper)` from the solver's wedge thickness, replacing V1's fixed 140 km / 300 km belts.

### 2.3 Plutons, batholiths, dykes, necks

**Pluton size.** Tabular granite plutons are scale-invariant in the sense `T = c L^a` with `a = 0.6` and `c = 0.6` for `T, L` in km (McCaffrey and Petford 1997; Cruden 1998; Cruden and McCaffrey 2001; all `verified-web`; V1 verified the law against Cruden 2008 as `(V1)`). With `L` the circle-equivalent diameter `D = sqrt(L_pl * W_pl)`:

```
T = 0.6 * D^0.6   (km)       D = 4 km: T = 1.4 km;  20 km: 3.6 km;  50 km: 6.3 km;  100 km: 9.5 km     arithmetic
V proportional to D^2.6      (Cruden 2008, V1)
```

Checks from V1: a 56 km round pluton predicts 6.7 km, observed Lucerne 4.5 km; a 4.5 km pluton 1.5 km, observed 1.6 km (Gasborn). The law fits to a factor of about 1.5.

**Stocks, cupolas, necks.** A stock is a pluton with `D < about 10 km`; it is a cupola when it roots on a younger-or-equal batholith (age within 10 Myr, base 25 % below the batholith roof: V1 DEF-078 `(D)`). Volcanic necks: Ship Rock about 500 m across with dyke thickness 2.3 m average (Delaney and Pollard 1981, `(V1)`), small plugs under 30 m, Round Butte diatreme 170 to 190 m `(V1)`. Dyke thickness 1 to 150 m, mean 30 m for the Mackenzie swarm, spacing 6.7 to 25 km mean `(V1, Bunger et al. 2013)`. At **true scale** these are below the cell and block size: V2 stores swarms and necks as procedural records and lets the synthesis layer decide how wide to draw them (the "visibility enlargement" belongs in `deeptime-synth`, not in the physics).

**Emplacement time scale.** Plutons grow by incremental sheet emplacement over `10^3 to 10^5` years and `10^5` to `10^6` years for batholiths (Petford et al. 2000, Nature 408 `verified-web`); each pluton record carries `t_emplace` (centre of the window), and the aureole is computed from it.

**Contact aureole** (Jaeger 1957, `verified-web`; Annen 2017 `verified-web`). For a sheet of half-thickness `a = T/2` intruded instantaneously at excess temperature `theta_0` (magma minus host), equal diffusivity `kappa = 1e-6 m^2/s`, the temperature rise at distance `x` from the centre is

```
theta(x, t) / theta_0 = 0.5 * [ erf((a - x) / (2 sqrt(kappa t))) + erf((a + x) / (2 sqrt(kappa t))) ]
```

The **maximum** rise at distance `x >= 1.25 a` occurs at `t_max = x^2 / (2 kappa)` and is, to better than 1 %,

```
theta_max(x) = 0.484 * theta_0 * a / x          (checked numerically against the exact erf form this session: x/a = 1.25, 2, 3, 5, 8 give 0.39, 0.242, 0.161, 0.097, 0.060 against 0.387, 0.242, 0.161, 0.097, 0.060)
contact (x = a) :  theta = theta_0 / 2           (no latent heat; equal diffusivity)
```

Width of the zone that exceeded a threshold rise `theta_c`: `w = x_c - a`, `x_c = 0.484 * a * theta_0_eff / theta_c`, valid for `theta_c / theta_0_eff <= 0.39`, with latent heat folded in as `theta_0_eff = theta_0 + L_f / c_p` (about +280 K for granite with `L_f = 335 kJ/kg`, `c_p = 1.2 kJ/kg/K`, `(D)`):

```
w / T = 0.5 * (0.484 * theta_0_eff / theta_c - 1)
granite (theta_0_eff = 1000 K), hornfels onset theta_c = 300 K:   w / T = 0.31      (V1's coded 0.3 T is this)
same, theta_c = 200 K:                                              w / T = 0.71
```

Annen 2017 finds aureole thickness linear in intrusion thickness, 0.02 to 0.5 of it in the cases modelled, wider around hot, wet, carbonate-hosted or long-lived intrusions `(V1, full text)`. V2 therefore stores nothing for the aureole: given a pluton or stock of thickness `T`, host class, and emplacement age, compute `w` on demand and pick the facies from the temperature the host reached, with a carbonate multiplier 1.5 `(D, V1 RCK-091)`. Cooling time scale `a^2 / kappa = 0.29 Myr` for `a = 1.5 km`: a **young** aureole (emplaced after the last peak-metamorphic step) is baked in one step.

**Ophiolite / oceanic crust column** (Penrose conference 1972, `needs-doi-check`; Dilek and Furnes 2011 `verified-web`; Christeson et al. 2019 `verified-web`). Oceanic column from the top: pelagic sediment (thin near ridges, thicker on old crust; carbonate above the CCD about 4.5 km `(V1)`), pillow lavas and flows (layer 2A/2B), sheeted dykes, gabbro (layer 3, isotropic over layered), then mantle tectonite (harzburgite, dunite). Totals: igneous crust `7.1 +/- 0.8 km` (White et al. 1992 `verified-web` abstract `(V1)`); layers 2 and 3 `1.84 km` and `4.31 km` (Christeson 2019 `(V1)`). Thickness falls below about 4 to 6 km at spreading rate below about 20 mm/yr (Bown and White 1994 `verified-web`, title and abstract only: rule shape `(R)`). V1's 9.8 km (age under 20 Myr) vs Earth's 7.5 km was a bug of the template (V1 strata.md); V2 takes layer thicknesses from the spreading-rate rule.

### 2.4 Burial, thermal history and the geotherm

**Lithostatic pressure** `P = integral(rho g dz)`; for `rho = 2800 kg/m^3`, `g = 9.81`: `P = 27.5 MPa/km`. Use the stored unit densities; do not reuse a constant.

**Steady continental geotherm** with exponentially decaying heat production `A(z) = A_0 exp(-z/h_r)` (Chapman 1986, `verified-web`; Turcotte and Schubert textbook form `needs-doi-check`):

```
T(z) = T_s + (q_0 - A_0 h_r) z / k + (A_0 h_r^2 / k) (1 - exp(-z / h_r))
example: q_0 = 65 mW/m^2, A_0 = 2.5 uW/m^3, h_r = 10 km, k = 2.5 W/m/K, T_s = 10 C
         T(10 km) = 233 C,  T(20 km) = 417 C,  T(35 km) = 667 C        (arithmetic)
V1 used T = T_s + (q/k) z beta with a 120 mW/m^2 clamp (48 K/km): fine for a cold 10 km, wrong below it, and it cannot reproduce a Moho at 35 km.
```

**Transient orogenic metamorphism.** England and Thompson 1984 and Thompson and England 1984 `verified-web` show that after crustal thickening the radiogenic and mantle heat flow makes the thickened column **heat up for tens of Myr**; thermal time constant of the lithosphere `tau = a^2 / (pi^2 kappa)`: crust `35 km` gives 3.9 Myr, `70 km` 15.7 Myr, lithosphere `120 km` 46 Myr (arithmetic). Peak temperature occurs `10 to 50 Myr` after thickening, during exhumation. V1's "melt window from 20 Myr after the collision began to 80 Myr after its last stamp" `(V1 PLT-735/736)` is a consistent coarse parametrisation of this; V2 replaces it with the physics:

```
dT/dt = kappa * d2T/dz2 + A(z, t) / (rho c_p) - w(t) * dT/dz         implicit (Thomas tridiagonal), 64 nodes, dz = 1 km (D), unconditionally stable
```

where `w(t)` is the vertical advection velocity from the surface stage (`+` exhumation, `-` burial/thickening via the column's thickening factor `beta(t) = h_c(t) / h_c(0)`). Boundary conditions: `T = T_s(t)` at the surface (from the climate stage) and `q_m(t)` at the base from the mantle thermal stage. The solver runs **only in cells flagged orogenic** (crustal thickening factor `beta > 1.2` or `q` above a threshold, `(D)`), typically 15 to 25 % of cells. Cost `cells_orogen * 64 * steps = 2.8e3 * 64 * 500 = 9e7` operations, well under a second.

**Peak P-T of a stratigraphic unit.** Each unit stores `T_peak` (`u16`, 0.1 K steps over 0 to 1,300 C) and `P_peak` (`u16`, 1 MPa steps over 0 to 4 GPa), updated each step at the unit's current depth: `T_peak = max(T_peak, T(z_unit))`, `P_peak = max(P_peak, P(z_unit))`. The pair (not temperature alone) is the minimum needed for facies (2.5). Exhumation does not reduce it: grade is monotone as the unit is exhumed; this is exactly what the geologic record shows (England and Richardson 1977 `verified-web`: erosion strongly affects the observable facies).

**Tectonic burial and exhumation by faults.** A fault event moves a unit across the geotherm: vertical displacement component at the unit adds `dz = D_slip sin(dip)` to its depth (a thrust sheet carries hot rock up over cold: inverted gradients, which V1 measured at 0.04 to 0.18 % of land columns and called a thrust effect, correctly; Mottram et al. 2014 `(V1)`). Normal-fault unroofing (metamorphic core complexes, Lister and Davis 1989 `verified-web`) exhumes without erosion: record it in the ledger as `delta_tect`.

### 2.5 Metamorphic facies grid and rock-class transitions

P-T domains (pressure `P` in GPa, temperature `T` in C). Boundaries are the standard textbook grid (Spear 1993, `needs-doi-check`; Bucher and Grapes 2011 `verified-web` DOI, book); numbers are approximate to the line widths of those diagrams, `+/- 50 C` and `+/- 0.15 GPa`, bulk-composition dependent (basalt vs pelite), **all `(R)` unless marked**. They are meant as a classifier on a grid of integer cells, not an equilibrium calculation.

| Facies | Domain (`T`, `P`) | Typical gradient | Notes |
|---|---|---|---|
| Diagenesis / zeolite | `T < 230`, `P < 0.4` | <= 30 K/km | Up to 200 C: diagenesis (V1 RCK-049 `(V)`) |
| Prehnite-pumpellyite | `230 <= T < 330`, `P < 0.7` | 25 K/km | |
| Greenschist | `330 <= T < 530`, `P < P_bs(T)` | 25 K/km | Chlorite, biotite, garnet isograds toward 500 C |
| Epidote-amphibolite | `450 <= T < 560` | | Transitional; merge into greenschist/amphibolite for rock-class purposes |
| Amphibolite | `530 <= T < 780`, `P < 1.2` | 25-35 K/km | Staurolite, kyanite, sillimanite zones; garnet zone `500-550 C`, sillimanite `650-700 C at ~6 kbar` (Baxter et al. 2002, V1 `(V)`) |
| Granulite | `T >= 780`, `P < P_ec(T)`; HP granulite up to 1.5 | >= 40 K/km | Orthopyroxene-in; ultra-high-T (> 900 C) at low P |
| Blueschist | `150 <= T < 500`, `P >= P_bs(T)` | 5-10 K/km | `P_bs(T) = 0.35 + 0.0020 (T - 150)` GPa `(D approx)` |
| Eclogite | `T >= 400`, `P >= P_ec(T)` | <= 10-15 K/km | `P_ec(T) = 0.80 + 0.0009 T` GPa `(D approx)`: 1.16 GPa at 400, 1.52 at 800 |
| Ultra-high-pressure | `P >= 2.0 + 0.0013 T` GPa (coesite) | cold | about 2.9 GPa at 700 C; quartz-coesite line from Bohlen and Boettcher 1982 `needs-doi-check` |
| Hornfels | `P < 0.3`, `T 250-900`, contact setting only | local | Albite-epidote (250-500), hornblende (500-650), pyroxene (650-900) |
| Al2SiO5 triple point | 0.38 to 0.4 GPa, 500 to 550 C | | Holdaway 1971 `verified-web` (value `(R)` beyond that) |

**Thermal gradient regimes** (Brown 2007; Brown and Johnson 2018, `verified-web`; numerical cutoffs confirmed by a web summary of Brown and Johnson 2018, not read in full): low `T/P` `< 375 C/GPa` (blueschist, low-T eclogite, UHP; mean about 255 C/GPa); intermediate `375 to 775 C/GPa` (high-P granulite, medium-T eclogite; mean about 575); high `T/P > 775 C/GPa` (granulite, UHT; mean about 1105). Brown 2007 notes that **high-pressure belts are restricted to rocks younger than about 0.6 Ga**, taken as evidence for cold subduction and modern plate tectonics. This gives V2 a defensible **secular switch** the V1 model lacked: blueschist and eclogite are produced only after a planet-specific `t_cold_subduction` (Earth about 0.8 to 0.6 Ga; Brown and Johnson 2018 discuss the onset). Planets whose mantle potential temperature is above a threshold produce only intermediate and high `T/P` metamorphism, and V1's `cold subduction (blueschist, eclogite) is not made` becomes a rule driven by the slab thermal model: slab surface `T` at 50 to 100 km depth from Syracuse et al. 2010 and Penniston-Dorland et al. 2015 (both `verified-web`; the global range of subduction-zone thermal structures from numerical models and exhumed rocks), with `P-T` of the slab top calculated from the subduction velocity, dip, slab age: `T_slab ~ T_s + (q_s) / k * z * f(Pe)` with the **thermal parameter** `phi = v_s * age * sin(dip)` as the control (`phi` large: cold; Syracuse 2010 `(R)`).

**Rock-class transitions** use `rocks.json`'s `metamorphic_path` (e.g. shale `->` slate `->` phyllite `->` schist `->` gneiss; basalt `->` greenstone `->` amphibolite; limestone `->` marble; sandstone `->` quartzite; blueschist `->` eclogite). Replace V1's temperature-only thresholds (slate 250, phyllite 350, schist 525, gneiss 650, greenstone 300, amphibolite 500; `(V1)`) by **facies membership of `(T_peak, P_peak)`**:

```
pelite/shale  : slate (PrPm..low GS) -> phyllite (GS) -> schist (upper GS..lower Amph) -> gneiss (upper Amph, Gran)
basalt        : greenstone (GS) -> amphibolite (Amph) -> granulite; or blueschist -> eclogite (low T/P)
carbonate     : marble ; skarn only at contacts with a silicate magma
quartz sand   : quartzite from about 300 C (V1 RCK-040 cited-unverified)
```

The V1 grade order is retained (slate 250, phyllite 350, schist 525, gneiss 650 C) as the **moderate-pressure** value along the Barrovian path; the facies grid supplies pressure dependence, which V1 had no way to express.

### 2.6 Mineral systems: the four-factor engine (shared core)

McCuaig, Beresford and Hronsky 2010; Hagemann et al. 2016; Hronsky and Groves 2008; Skirrow et al. 2019 (all `verified-web`) organise exploration targeting around **source, driver (energy), pathway, trap, preservation**, scored on mappable proxies. V1's engine multiplied piecewise-linear curves of named fields per component and then a host score and clocks. V2 keeps that functional form (it is sound and already implemented in `data/earthlike/deposits.json`) with two changes: it is evaluated in-step, and every factor's value is **captured** for provenance.

```
S, E, P, T in [0, 1]       source, energy/driver, pathway, trap   (each a product or any_of of piecewise-linear curves over named fields; schema as in deposits.json "components")
F = S * E * P * T * H * C          H = host-rock score, C = secular clock product (2.7)
lambda_cell = rho_type * A_cell / (10^5 km^2) * F / tau_type            (events per second)    rho: USGS deposit density per 10^5 km^2; tau: integration time (Myr in deposits.json)
N_step ~ Poisson(lambda_cell * dt);  each new deposit draws tonnage from the USGS lognormal and the placement jitter inside the cell by area-weighted draw
```

The density-times-area-over-integration-time form is the hazard V1 used (a cell favourable for 100 Myr forms deposits throughout), now with Poisson draws at every step. **Preservation** (the fifth component) is *not* a factor in formation: it is outcome of the ledger (2.9).

Tonnage and grade: USGS grade-tonnage models (Singer 2008; Cox and Singer 1986; Singer and Menzie 2010) are lognormal. From the `p90, p50, p10` triplet (`p90` = value equalled or exceeded by 90 % of deposits): `mu = ln p50`, `sigma = (ln p10 - ln p90) / (2 * 1.2816)`. Porphyry Cu: `33, 240, 1500 Mt` gives `sigma = 1.50` (arithmetic). Grade correlations (e.g. porphyry tonnage-Au `r = -0.28`, Au-Ag `+0.26` on log values, V1 from OFR 2008-1155) via a Gaussian copula.

### 2.7 Secular clocks (why Earth dates are only a default)

V1 tied clocks to Earth's calendar by planet age (ORE-259), which breaks for a younger or older planet or for a planet whose atmosphere oxidised at another time. V2 replaces calendar gates with **state gates**, with the Earth dates as the calibration values of the state:

| Clock | Earth gate (Ga) | V2 state variable | Source |
|---|---|---|---|
| Sediment-hosted Pb-Zn (SEDEX, MVT) | none before 2.02, major pulse 1.85 to 1.58, then 0.53 to 0.30 | atmospheric `pO2` above a threshold and sulphate in the ocean; supercontinent breakup (rifting) and Pangea assembly (MVT) | Leach et al. 2010 `verified-web` |
| BIF (Superior type) | acme 2.65 to 1.85; Algoma mostly Archean | anoxic-ferruginous deep ocean with a large hydrothermal Fe source, passive-margin shelves, **and** the loss of the ferruginous ocean (the end of the clock is oxygenation) | Bekker et al. 2010 `verified-web`; Klein 2005 `verified-web` |
| Paleoplacer U, Au-U (Witwatersrand) | 3.1 to 2.2 | `pO2` below the pyrite and uraninite oxidation threshold | Groves et al. 2005 (`from-v1-bib`), Cuney 2010 `from-v1-bib` |
| Sandstone U roll-front, coal | after about 0.45 to 0.42 (land plants) | land-plant biomass (a planet flag, set by the climate/biosphere stage) | Cuney 2010; Nelsen et al. 2016 `from-v1-bib` |
| Komatiite Ni-Cu | 2.7 to 1.9 | mantle potential temperature above komatiite threshold | Naldrett 2010 `verified-web` |
| Cold subduction (blueschist/eclogite/HP) | after about 0.6 to 0.8 | slab thermal parameter, mantle `T_p` | Brown 2007 `verified-web` |
| VMS, pegmatites, orogenic Au peaks | 2.74 to 2.69, 1.91 to 1.84, 0.51 to 0.46, 0.39 to 0.355 (VMS); supercontinent assembly | supercontinent cycle state from the lithosphere solver (continental aggregation index) | Huston et al. 2010 `verified-web`; Goldfarb et al. 2010 `verified-web` |
| IOCG giants | 100 to 200 Myr after assembly | time since aggregation peak | Groves et al. 2010 `verified-web` |

A fantasy world with no oxygen model simply sets the flags in its `PlanetSpec` (`oxidised_ocean_from`, `land_plants_from`, `cold_subduction_from`); an Earth-like world uses the Earth defaults. Goldfarb, Bradley and Leach 2010 `verified-web` caution that the recorded age distribution reflects preservation, data gaps and plate-motion contingency as well as Earth change: **do not use the observed Earth age histogram as the formation rate.** Use it as the check on `formation + survival`.

### 2.8 Deposit classes: formation rules and geometric footprints

Each class below lists: the four-factor field recipe (what V2 reads), the host, depth and temperature window, geometry (so the 3D body can be defined), and what the structure and pluton registries contribute. Sizes, densities and sigma come from section 4.

**A. Porphyry Cu-Mo-Au (+ epithermal lithocap, supergene, gossan).** Sillitoe 2010 `verified-web`; Richards 2003 `verified-web`; John et al. 2010 `verified-web`.
- *Source and driver*: calc-alkaline arc magmatism with thick crust (`h_c > 45 km`), water-rich oxidised magma, a **magmatic flare-up** at the end of contraction when stress relaxes, and rapid uplift/erosion following (Richards 2003: tectono-magmatic precursors). Fields: arc magma flux, `h_c`, strain-rate change `d(eps_dot)/dt` sign (contraction to relaxation).
- *Host and depth*: stocks and cupolas from `PlutonRegistry` with `D < 10 km`; emplacement `1.2 km` (Cu-Au), `1.5 km` (Cu), `2.3 km` (Cu-Mo) below the paleosurface (OFR 2008-1155 Fig. 24, V1 `(V1)`), hypogene ore vertical extent `1 to 1.5 km` (SIR 2010-5070-B p. 25 `(V1)`), the root pluton at 5 to 15 km, lithocap above.
- *Geometry*: stockwork shell around the stock, aspect ratio `[1, 1.43, 1]` (V1 `deposits.json` `(V1)`); ore area `0.6 km^2` median, sulphide `3.7 km^2`, alteration `5.1 km^2` (V1 `(V1)`); `log Cu(t) = 5.67 + 0.796 log A_sulfide(km^2)`.
- *Weathering overprint (computed from the ledger, not stored as a record)*: the **leached cap (gossan)** thickness equals the **water table depth** (Cook and Porter 2005 and SIR 2010-5070-B: 0 to several hundred m, up to 300 m `(V1)`); the **supergene blanket** forms at the **top of the water table**, needs `>= 0.5 Myr` and typically `3 to 9 Myr` of uninterrupted uplift-driven water-table drawdown in a semi-arid to pluvial climate, blanket few m to `> 200 m`, grade `2 to 3x` hypogene (Sillitoe 2005, `verified-web`; V1 notes `(V1)`). The water table from the surface stage: `d_wt = 5 m + 150 m * (1 - min(1, P/PET)) + 0.05 * relief` `(V1 DEP-209)`; keep, but add the **race** V1 could not model: supergene survives only if `d(d_wt)/dt > E_rate` (drawdown outruns erosion, SIR 2010-5070-B pp. 120 to 121 `(V1)`).
- *Preservation*: see 2.9. Exhumation rates 158 m/Myr (porphyry Cu), 167 (epithermal), 63 (orogenic Au) (Kesler and Wilkinson 2006 `verified-web`).

**B. Orogenic gold.** Groves et al. 1998 `verified-web`; Goldfarb and Groves 2015 `verified-web`; Phillips and Powell 2010 `verified-web`.
- *Source and driver*: metamorphic devolatilisation along the greenschist to amphibolite transition (about 350 to 500 C) releases an aqueous-carbonic fluid; late orogenic exhumation/transpression is the driver. Fields: `T_peak` crossing the `GS-Amph` boundary during decompression, `strain_acc` high, time `t - t_collision` in the 10 to 60 Myr window.
- *Depth classes (crustal continuum, Groves et al. 1998)*: epizonal `< 6 km`, `150 to 300 C`; mesozonal `6 to 12 km`, `300 to 475 C`; hypozonal `> 12 km`, `> 475 C` (web summary of the original, the hypozonal upper bound about 700 C not stated outright). Gold is deposited over `15 to 20 km` of crust: store `z_form` and `T_form` and let the class follow.
- *Pathway and trap*: **crustal-scale structures from `StructureRegistry`**: thrusts and strike-slip faults longer than `~100 km` are the pathway; fold hinges, rheological contrasts (greenstone/BIF/granite contacts) and jogs are traps. This is the clearest place where the structure registry *drives* a deposit: the deposit record's `Pathway` slot stores the structure id.
- *Time*: pulses 2.8 to 2.55, 2.1 to 1.8, 0.6 to 0.05 Ga (V1 notes); Precambrian examples more abundant than exhumation alone predicts (Kesler and Wilkinson 2006).

**C. VMS (volcanogenic massive sulphide).** Franklin et al. 2005 `verified-web`; Huston et al. 2010 `verified-web`.
- *Setting*: extensional phases in convergent systems: back-arc, intra-arc rift, oceanic ridge. Modern high-T vent sites: 65 % ridges, 22 % back-arcs, 12 % arcs (V1 notes). Fields: `eps_dot_extension` in the arc or back-arc, felsic or mafic volcanic pool, seawater column present.
- *Geometry*: lenses 10^5 to 10^7 t, thin in the vertical, stratabound; footwall stockwork pipe.
- *Preservation*: the dominant loss is **subduction**: VMS forms on oceanic crust, so survival requires accretion/obduction (1.4) or a continental back-arc. Use the marker tombstone and accretion rules from section 1.4.

**D. Sediment-hosted Pb-Zn: SEDEX and MVT, gravity-driven brines.** Garven and Freeze 1984 (parts 1 and 2), Garven 1985 (Pine Point), Tóth 1963, Leach et al. 2005 and 2010 (all `verified-web`).
- *Mechanism*: topography-driven regional groundwater flow from an uplifted foreland orogen toward the craton carries warm saline brines through an aquifer; Darcy flux `q = K * (delta_h / L)`, `K = k rho g / mu`.
  - Example: `k = 1e-12 m^2`, `mu = 1e-3 Pa s`, `rho g = 1e4 Pa/m` gives `K = 1e-5 m/s`; `delta_h = 2000 m` over `L = 500 km` gives `i = 4e-3` and `q = 4e-8 m/s = 1.3 m/yr`. Garven's Pine Point models: `60 to 100 C` brines at `1 to 5 m/yr` for `0.5 to 5 Myr` (V1 notes on Garven 1985 `(V1)`), same order (arithmetic).
  - Residence time `t_r = phi * L / q = 0.15 * 500e3 / 4e-8 = 1.9e12 s = 0.06 Myr` for `phi = 0.15` (arithmetic): the system is a **regional flush**, which is why ore events last `1e5` years to a few Myr (V1 notes: Southeast Missouri ore window 100s of kyr).
- *V2 rule for MVT*: carbonate platform host exists in the restored column (`H` from `StrataColumn`); an adjacent foreland orogen is **actively uplifted** (head `delta_h >= 1 km` over `L <= 1000 km`, from the surface stage's topography); an aquifer with `k >= 1e-13 m^2` runs from the recharge to the host (facies from the column); a trap (reef, facies change, structure from the registry); evaporite and oxidised brine and an organic or sulphide reductant (clocks 2.7). Rate: `F` multiplied by `min(1, delta_h / 2000 m)`.
- *SEDEX rule*: rifted or sag basin on thinned crust within 200 km of the thick-to-thin lithosphere transition (85 % of sediment-hosted base-metal deposits, all giants, V1 notes `(V1)`), euxinic basin (anoxic bottom-water facies in the column, e.g. black shale), growth faults from the structure registry (normal faults of the rift event) as the feeder. Gate: oxidised hydrosphere (2.02 Ga on Earth).
- *Geometry*: MVT lens aspect `[1, 0.1, 1]`, depth `~1 km`, extent 100 m (V1 data `(V1)`); SEDEX sheet `[1, 0.03, 1]`, extent 20 m.
- *Structure interplay*: both types **use folds, thrusts and normal faults as traps and conduits** (`Pathway` and `Trap` slots hold a structure id).

**E. Banded iron formation.** Bekker et al. 2010 `verified-web`; Klein 2005 `verified-web`.
- Superior type: passive-margin shelves and intracratonic basins, anoxic ferruginous deep ocean upwelling onto the shelf, large Fe hydrothermal flux; Algoma: submarine volcanic greenstone belts. Fields: `shelf` flag (passive margin, shallow marine, `marine_transgression` event), ocean redox state, hydrothermal Fe flux. Geometry: sheet aspect `[1, 0.05, 2.5]`, dip `5 to 40 deg` (V1 data), basin area about 100,000 km^2 (Hamersley, V1 ORE-263 `(D)`); USGS tonnage `11 / 170 / 2,400 Mt`, `Fe 30 / 53 / 66 %` (`(V1)`).
- **V1 gap closed**: V1 could not *form* BIF during the acme ("no process lays down iron-formation rock on the shelves") and had to deal inherited basins at the first step. V2 deposits BIF as **a stratigraphic unit** (`rock = banded_iron_formation`, thickness from the ferruginous-ocean flux) into the shelf column during the clock window. Then `DepositRegistry` records the economic body as the thickest, highest-grade part (supergene Fe enrichment later modifies grade). Basins are therefore the shelves, not dealt ellipses.

**F. Petroleum (Tissot and Welte 1984 `verified-web`; Magoon and Dow 1994 `verified-web`).** See 2.10.

**G. Alluvial and beach placers.** Garnett and Bassett 2005 `verified-web`; Lehmann 2020 and Bulletin 1693 models 39a/b/d/e `(V1)`.
- *Source term*: erosion of a Au- (or Sn-, PGE-, diamond-, zircon-) bearing lode or its weathered cap. `Q_Au(t) = integral_source(E * rho_rock * g_Au) dA` where `E` is the erosion rate of the source cells (m/s), from the exhumation ledger. When a lode is **fully eroded** the ledger emits a placer child; when partly eroded the child is scaled by the eroded fraction (V1 DEP-207 `(D)`).
- *Concentration*: where **stream power per unit width** `omega = rho_w g Q_w S / W` drops downstream (gradient break, confluence, meander inside bend, channel widening) heavy mineral settles. The V2 surface stage already has `Q` and `S`; use `d omega / d s < 0` below a threshold as the trap factor. For cassiterite the gradient window is critical: fast enough to sort, slow enough not to flush (Lehmann 2020 `(V1)`).
- *Transport distance*: cassiterite a few km, gold `10 to 100 km` (V1 used 5 km `(D)`, no source), diamond up to `1,000 km` (B1693 m39d `(V1)`); channel placers are 1D along the drainage network, shoestring `[8, 0.02, 1]` aspect (V1 data).
- *Preservation*: older Au placers rarely preserved (B1693 m39a); paleoplacer survival requires **burial under younger cover then late moderate exhumation** (Witwatersrand: "later moderate uplift and erosion to remove Phanerozoic strata", B1693 m29a). The ledger test is the same as for any deposit; placer thickness is `~5 m`, so its depth state is *surface or buried*, not partly eroded.

**H. Impact-related Ni-Cu-PGE (Sudbury class), basin-fill U, diamond, hydrothermal Cu.** Grieve et al. 1991 `verified-web`; Collins et al. 2005 `verified-web`; Naldrett 2010.
- Sudbury: impact at `1.85 Ga`, original crater `200 to 250 km` (OGS, web), Ni-Cu-PGE sulphide at the base of the differentiated melt sheet (Sudbury Igneous Complex) with a country-rock S source; endowment `~1.65 Gt at 1.2 % Ni, 1.03 % Cu` (Porter GeoConsulting database, a secondary source; web search this session). `needs-doi-check` for Lightfoot 2016 (book).
- *V2 rule `(D)`*: an impact with final crater diameter `D_f >= 100 km` and a target with a sulphur-bearing sedimentary or volcanic cover (shale, evaporite, sulphidic BIF) within the transient cavity forms an impact melt sheet. I could not verify melt-volume scaling constants in this session, so **take melt volume and thickness from the existing Collins et al. 2005 module** (`verified-web`) and let `F = clamp((V_melt - V_0) / V_0, 0, 1)` with `V_0` calibrated so that Sudbury-size events (about `D_f = 200 km`) are 1 in 3 to 1 in 10 (`(D)`: placeholders, V1's `deposits.json` `impact_ni_cu_pge` has design counts `1.5 / 4 / 10` per `10^5 km^2` `(V1)`).

**I. Others in `deposits.json`** (coal seam, evaporites, bauxite, laterite Ni, IOCG, pegmatite, kimberlite) follow the same engine; their schema entries exist; the new content from this research is the `State gate` column in 2.7 and the ledger, not new equations.

### 2.9 Exhumation survival ledger (the causal core)

Every `DepositRecord` (and `PlutonRecord` with a registered `z_top`) carries a **burial and exhumation ledger** updated at every step from the surface stage at the marker's current cell:

```
d_top(t_{i+1}) = d_top(t_i) + B_i - E_i + dz_tect,i        # depth of the top of the body below the local surface (m)
d_bot = d_top + extent                                      # extent: vertical extent in metres (deposits.json preservation.vertical_extent_m)
B_i, E_i: sediment/volcanic thickness added to / eroded from the cell at the marker in step i (m, in rock thickness)
dz_tect: vertical fault throw or fold displacement crossing the marker this step (zero outside event windows)
```

**Why depth changes by exactly the eroded thickness, regardless of isostasy.** Removing `E` of rock above a body reduces its depth by `E`. The isostatic uplift of the whole column `(rho_c / rho_m) E` moves the body *and* the surface together, so it cancels in the depth (compaction aside; V1 STR-049 kept none; a decompaction term `phi(z) = phi_0 exp(-z/c)` (Sclater and Christie 1980, `needs-doi-check`) is optional).

**State machine** (a field, not a rule): `Buried` (`d_top > d_assess`, e.g. 3 km V1 STR-009; deposit exists but is not minable) `->` `Exposed` (`d_top <= 0 < d_bot`) `->` `PartlyEroded(f = (-d_top)/extent)` `->` `Eroded` (`d_bot <= 0`), with `Subducted` and `Accreted` from 1.4. Transitions are computed from the ledger on demand, so no event is lost and the same ledger replays for a different survival question later. When `d_bot <= 0` for the first time:

- emit a **placer child** when `resistates` is non-empty in `deposits.json` (Au, PGE, Sn, diamond, chromite, corundum, zircon), scaled by `E_resist / extent`, positioned downstream by following `drainage` from the marker (V1 did the same with "spawn_placer");
- write a tombstone `{id, t_eroded, cause_event, volume_eroded}`.

**Reality check on survival rates.** Kesler and Wilkinson 2008 `verified-web`: of about 125,895 Phanerozoic porphyry Cu deposits formed, about 47,789 remain at some crustal depth (38 %); about two thirds of deposited Cu was recycled by uplift and erosion; deposits above 3.3 km are within reach of mining. Exhumation rates from modal ages and emplacement depths: 158 m/Myr (porphyry Cu), 167 (epithermal), 63 (orogenic Au) (Kesler and Wilkinson 2006). At 158 m/Myr, a porphyry whose top is at 1.5 km is exposed in `1500 / 158 = 9.5 Myr` and fully eroded (extent 1.25 km) in `2750 / 158 = 17.4 Myr` (arithmetic): that is why porphyries cluster in young active arcs and the survival fraction of Phanerozoic porphyries is a third. The model must reproduce this **pair** (formation count, surviving count) from its own exhumation field, not be fed the survivors (section 4).

### 2.10 Petroleum systems

Elements: source rock, maturation, expulsion and migration, reservoir, seal, trap, with correct **timing** (Magoon and Dow 1994 `verified-web`): the trap must exist before or during generation (the critical moment). V1 had oil only, one TTI window with a hard 80 C floor, one province's field sizes, no gas window, no carrier beds and no fill-and-spill (`(V1)`).

**Source rock.** Marine shale or lacustrine shale with TOC `>= 1 %`; the source-rock-forming intervals are not uniform in time: six intervals covering about one third of Phanerozoic time supplied `> 90 %` of discovered reserves (Silurian 9 %, Upper Devonian-Tournaisian 8 %, Pennsylvanian-Lower Permian 8 %, Upper Jurassic 25 %, mid-Cretaceous ~29 %; Klemme and Ulmishek 1991 `verified-web`, numbers from V1 notes). V2: source quality from anoxic-basin facies in the column (black shale class, `euxinic_basin`), with **ocean anoxic events** from the climate stage as the multiplier.

**Maturation.** Preferred: **Easy%Ro** kinetics (Sweeney and Burnham 1990 `verified-web`): vitrinite reflectance from the time-temperature history through 20 parallel first-order reactions with `A = 1e13 s^-1` and a Gaussian-spaced activation-energy set tabulated in the paper (copy from the paper, not from memory; `(R)` that it is 34 to 72 kcal/mol in 2 kcal steps), `Ro = exp(-1.6 + 3.7 F)` with `F` the fraction reacted `(R)`. Fallback and cross-check: Lopatin time-temperature index:

```
TTI = sum_n  dt_n * 2^n          n is the integer index of the 10-C temperature interval, n = 0 for 100-110 C
oil: onset TTI 15, peak 75, end 160 (Waples 1980)         from-v1-bib (V1 used these; USGS reports in V1's library use 10 and 160-180, an open V1 question)
Ro windows (Tissot and Welte 1984): immature < 0.55 %, oil 0.55 to 1.3 %, wet gas and condensate 1.3 to 2.0 %, dry gas > 2.0 %     (R)
```

`T(t)` is the **actual burial-thermal history of the source unit** from the implicit column solver (2.4) at the cells where it was buried, not a straight-line geotherm.

**Migration and traps: fill and spill on the cubed sphere.** Buoyant hydrocarbons move **up-dip** along the base of the seal (England-type carrier-bed migration; Hantschel and Kauerauf 2009 `verified-web`). This is a drainage problem on the *inverted* carrier surface, and V2 already has an `O(N log N)` Priority-Flood (Barnes et al. 2014, `verified-web`) for rivers:

```
1. carrier surface z_c(cell) = elevation of the top of the reservoir/base of the seal (restored column + structure events + current deformation)
2. run Priority-Flood on  -z_c : depressions of -z_c are closures (anticline crests, fault blocks, domes); the fill level is the spill point
3. trap capacity  V = sum_cells A * (z_spill - z_c) * NTG * phi * (1 - S_w)       (m^3 reservoir; divide by formation volume factor B for surface volumes)
4. charge: each kitchen (mature source cell) delivers  Q_exp(t) (m^3)  along the drainage of -z_c to the first closure; the trap fills to spill, then oil spills to the next up-dip closure (a chain)
5. differential entrapment (Gussow 1954, verified-web): gas, lightest, is held in the trap nearest the kitchen; oil spills to the next trap; the farthest up-dip trap gets the lightest... oil, and then heavy oil/bitumen
```

**Seal capacity limit** (Berg 1975, Schowalter 1979 `verified-web`): column height limited by capillary entry pressure `P_c = 2 gamma cos(theta) / r_t`; `h_max = P_c / (Delta_rho * g)`, typical `10^1 to 10^3 m`; a trap overfilled beyond `h_max` leaks (it does not spill at the structural spill point). Implement as `min(z_spill, z_crest - h_max)` for the leak level.

**Timing**: `trap_formed_time (structure age t_s, or the age of the youngest closure-forming event) <= t_expulsion` else the oil bypasses and the trap only receives later remigrated hydrocarbons. This is a one-line test using the structure registry's age and the provenance slot `Trap = structure id`. It is the cause of many real dry holes and was impossible in V1 because structures and the oil engine ran in separate stages.

### 2.11 Geothermal systems and travertine terraces

V1 placed geothermal features at game scale: 267 sites on a 16k planet around active volcanoes and "hot ground", every figure a `game-choice` or `uncited` (`geothermal-features.md`). Physics to give them: 

**Heat source and flux.** Surface heat flow `q`: continents 70.9 mW/m^2 mean; Cenozoic extensional geology 102.4; empirical `q = 102 - 2.25 sqrt(t_Myr)` (Davies and Davies 2010, V1 read in full `(V1)`). A high-temperature hydrothermal system needs a shallow heat source (cooling pluton or rhyolitic magma) *and* permeability. Calibrations: Taupo Volcanic Zone natural heat output `4,200 +/- 500 MW` through about 23 high-temperature (> 250 C) fields, largest system `~600 MW` (Waiotapu, `17 km^2`), central TVZ average `~700 mW/m^2` over 6,000 km^2 (Bibby et al. 1995 `verified-web`, from a search summary of the abstract); crustal heat transfer `2,600 MW per 100 km of arc`, `~2,000 MW` of it anomalous rhyolitic (Hochstein 1995 `verified-web`, same). Yellowstone: more than 10,000 thermal features and more than 500 geysers (NPS `(V1)`; Hurwitz and Lowenstern 2014 `verified-web`).

**Rule.** The pluton registry supplies the heat source directly: a pluton emplaced within the last `~1 Myr` (about `a^2 / (pi^2 kappa)`-scale cooling plus convective cooling; the shallow roof depth 2 to 6 km) beneath a permeable cover generates a system with heat output `Q_sys = rho c_p V_magma theta_0 / tau_cool` (watts); `tau_cool` of the convective phase is `10^4 to 10^5` years for stocks `(R)`. Instead of a per-volcano site list, **derive systems from `PlutonRegistry` (young plutons) and `StructureRegistry` (permeable fault zones)**, plus mantle plumes (hotspots) from the lithosphere stage. Each system is a record `GeothermalSystem { c, t_start, Q_MW, T_reservoir, chloride_class, host_rock, cause }` with `Q` calibrated to the TVZ per-field range 20 to 600 MW.

**Surface expressions** (Giggenbach 1988, Hedenquist and Henley 1985, `verified-web`): neutral-chloride hot springs and silica sinter where the reservoir is liquid-dominated and `T_res > 180 C` (geysers where a constriction exists); **acid-sulphate** pools and fumaroles above the boiling zone where H2S is oxidised: steam-heated, pH 1 to 3; hydrothermal-eruption craters (Waiotapu, `verified-web` title). Zoning from vent: chloride spring `T 70 to 95 C`, sinter apron `100 m`, steam-heated pools `T 40 to 90 C`, mud pots.

**Acid crater lakes** (Pasternack and Varekamp 1997 `verified-web`; Christenson and Tassi 2015 `verified-web`): a crater lake over an active magmatic gas vent becomes hyperacid (`pH < 1`, SO4-Cl brines, e.g. Kawah Ijen `pH ~ 0.2`, Poas, Ruapehu `(R, not re-checked)`) when the SO2 flux dominates. Rule: crater lake + volcano age `< 1 Myr` + magmatic gas flux flag from the volcano state; `pH` reported as a class (hyperacid `< 1`, acid `1 to 3`, neutral).

**Travertine terraces** (Pentecost 2005 `needs-doi-check` for the book; Fouke et al. 2000 and 2011 `verified-web`; Plummer et al. 1978 `verified-web`; Goldenfeld et al. 2006 `verified-web`):
- Mechanism: CO2-charged thermal water rises through **carbonate** (limestone, dolostone, marble) and degasses at the surface (`pCO2` drops from `~0.1 atm` to `~10^-3.4 atm`), raising saturation `Omega = IAP / K_sp` and precipitating calcite or aragonite (**travertine** if `T > about 20 C`, thermogene, versus tufa if cold; Pentecost and Viles 1994 `needs-doi-check`). Where the hot water rises through **silicate rock** (rhyolite, granite) silica sinter forms instead: V1's GEO-022 rule (`travertine over carbonate, else sinter`) is right.
- Rates: Mammoth Hot Springs about `3 mm/day`, up to `5 mm/day` at the margin of Angel Terrace (Fouke et al. 2000), long-term accumulation `2 to 20 mm/yr` from U-Th ages of the Y-10 core (De Boever et al. 2022, via a web summary); cold tufa `~0.2 mm/day`. A first-order rate law consistent with Plummer-Wigley-Parkhurst kinetics near equilibrium: `R = k_p * (Omega - 1)^n` with `k_p`, `n` calibrated to the 0.2 to 5 mm/day range `(D)`; saturation along the flow path `Omega(s) = 1 + (Omega_0 - 1) exp(-s / L_d)` with `L_d ~ 10 to 100 m`.
- Facies by distance from the vent along the flow path (Fouke et al. 2000, Angel Terrace): vent, apron and channel, pond, proximal slope, distal slope, outer margin; water temperature falls from `~70 C` at the vent to `~30 C` at the outer margin over `10^2 m`.
- Geometry of **rimstone dams**: pools form where dam growth rate `R` increases with flow velocity; the self-organised terrace spacing scales with slope (Goldenfeld et al. 2006). Pool width `~ m to 10 m`, dam height `cm to 1 m`; steeper slopes make smaller pools.
- V2 placement: `carbonate in the column within 2 km` **and** a `GeothermalSystem` with `Q >= 10 MW` and `T_res > 50 C` at a slope break; terrace accumulation `mm/yr` per step feeds a surface layer (`travertine_thickness_m`) that `deeptime-synth` may render.

### 2.12 Provinces (USGS Geologic Provinces classification)

V1's nine classes were read from a secondary description of the USGS map: shield, platform, orogen, basin, LIP, extended crust, and three oceanic age bands `(< 20, 20 to 65, > 65 Myr)` with a 150 km resolution (`provinces.md` PRV-001 to PRV-003, `abstract-only`). I verified the **LIP definition**: magmatic provinces with areal extent `> 0.1 Mkm^2`, igneous volume `> 0.1 Mkm^3`, maximum lifespan about `50 Myr`, intraplate setting or affinities, and igneous pulse(s) of `1 to 5 Myr` emplacing `> 75 %` of the volume (Bryan and Ernst 2008, `verified-web`, abstract confirmed by a web search). USGS world petroleum province usage is Klett et al. 1997 (`verified-web`); modern global province maps keyed on crustal age and tectonic setting are Hasterok et al. 2022 (`verified-web`). I did not find an "Exon" reference for the USGS provinces: `needs-doi-check`, so no claim is built on it.

**V2 rule (replacing V1's thresholds):** classify each cell from **state variables with a time stamp**, not from the current regime only:

```
oceanic:           age bands 0-20, 20-65, > 65 Myr                       (same)
LIP:               cumulative flood-basalt thickness t_LIP >= 300 m over >= 1e5 km^2 within a 5 Myr pulse
orogen:            h_c(t) > 45 km any time in the last 250 Myr (tunable), OR last collision/arc stamp within 250 Myr
                   (V1 used 500 Myr so the Appalachians and Urals count; with Biot-limited folds and age-keyed facies that is a statistic to calibrate, not a threshold)
extended crust:    last 100 Myr extension beta > 1.3 or h_c < 25 km
shield/platform/basin: by cover thickness (200 m / 3 km) and crystalline-at-surface fraction (V1 PRV-009..)
craton:            continental crust whose last tectonothermal event is older than 1.0 Ga (needs an age field, below)
```

The **crust-age field** that V1 lacked (V1: "continental crust has no formation age in the plate model, so whatever no orogen rule caught is taken to be old") is new state in the lithosphere stage: `t_stab(x)`, the age since the last major tectonothermal event, advected conservatively like felsic mass. With it, Archean cratons, Proterozoic belts and Phanerozoic orogens differ and the preservation argument of 2.9 (old buoyant keels preserve old deposits; Groves et al. 2005 and Groves et al. 2010 `from-v1-bib`/`verified-web`) is computable.

**Earth shares to reproduce** (V1, derived from CRUST 2.0 by an earlier sub-agent, method not recorded, so `from-v1-bib` and soft): cratons about 0.71 of land, orogens + arcs about 0.17, extended about 0.07; LIPs `0.067` of land (Johansson et al. 2018 polygons, `from-v1-bib`).

---

## 3. Compact data model and causal provenance schema

### 3.1 Records (the spec of what is stored; `f32` unless stated)

```rust
// 64 B, 8-byte aligned (illustrative field widths; not a source edit)
struct StructureRecord {
    id: u32, kind: u8, flags: u8, rock_class_hint: u16,
    t_ma: f32,                   // emplacement/deformation age
    c: [f32; 3],                 // unit vector, centre
    azim: u16,                   // 360/65536 deg
    half_along: f32, half_across: f32,        // metres
    amp_or_slip: f32, wavelength_or_dip: f32,   // kind-specific
    z_detach: f32,               // fold: restored depth of detachment horizon; else 0
    cause: u32,                  // EventLog id (orogeny, rift, ...)
    strain_acc: f16, reserved: [u8; 6],
}
struct PlutonRecord {            // 64 B
    id: u32, rock: u16, flags: u8, _pad: u8,
    t_emplace: f32, t_cryst: f32,
    c: [f32; 3], azim: u16, tilt: u16,
    a: f32, b: f32, T: f32,      // semi-axes; T = thickness via 0.6 D^0.6
    roof_depth: f32, parent_batholith: u32, host_unit: u32, cause: u32,
}
struct SwarmRecord {             // 56 B; dykes/necks generated by counter-based PRNG from (id, i)
    id: u32, kind: u8, n: u16, t_ma: f32, c: [f32; 3], axis: u16, fan: u16,
    spacing_m: f32, thick_median_m: f32, len_median_m: f32, seed: u64, cause: u32,
}
struct DepositRecord {           // 128 B core + ledger 16 B
    id: u32, type_id: u16, flags: u16,
    t_form: f32, c: [f32; 3], azim: u16, _pad: u16,
    d_top0: f32, extent: f32,                 // at formation
    tonnage_mt: f32, grade: [f16; 4],         // primary + 3 co-products (order per type)
    host_unit: u32,                            // StrataColumn unit id at formation
    slots: [CauseSlot; 5],                     // 5 * 8 = 40 B : S, E(driver), P, T, host/preservation
    scores: [u8; 6],                           // S,E,P,T,H,C quantised /255 at formation
    ledger: Ledger,                            // 16 B
}
struct CauseSlot { kind: u8, strength_u8: u8, _pad: u16, id: u32 }   // id -> EventLog or Structure/Pluton id
struct Ledger { d_top: f32, eroded_m: f32, burial_max_m: f32, t_last_exposed: f32 }  // state computed from these; no enum stored
struct Tombstone { id: u32, kind: u8, reason: u8, t_end: f32, cause: u32 }          // 16 B
```

All ids are dense `u32`. Positions are 3-vectors, not `(face, i, j)`, so a record means the same thing on any grid resolution and across restarts. Quantised score bytes cost 6 B and let the Workbench display "limiting factor: Trap (0.12)" without re-running the engine.

### 3.2 `EventLog` as the causal graph

`EventLog` entries (existing) are extended by **parent links** only:

```
EventLogEntry { id: u32, kind: u8, t0: f32, t1: f32, c: [f32;3], radius_m: f32, parent: u32, params: [f32; 4] }
```

"Why is this deposit here?" is a walk of at most eight hops: `deposit -> slot.kind/id -> EventLog entry -> parent -> ...`. Example chain for a porphyry, all of it data already written during the run:

```
Deposit porphyry#9141 (t = 31.2 Ma, 0.44 % Cu, 410 Mt)
 Source   : arc magmatic flux 4.1e-3 m^3/s/km  <- EventLog orogeny#37 (Andean arc, 62 to 18 Ma) <- parent: collision#12 / subduction polarity record
 Driver   : stress relaxation after contraction at t = 33 Ma, uplift 0.6 mm/yr          <- EventLog orogeny#37
 Pathway  : stock#2210 (pluton, D = 5 km, cupola of batholith#88)                        <- PlutonRegistry id
 Trap     : fold train#7403 (L = 6.1 km, H = 0.9 km, detachment on evaporite)           <- StructureRegistry id
 Preserv. : burial max 0 km, eroded 1.9 km, exposed since 12 Ma, supergene 6.2 Myr, gossan 140 m
 Fate     : PartlyEroded(0.18); placer child#9702 downstream 14 km
```

The strings are **templates filled at read time** from `kind`, `id` and the ledger. No text is stored in the record.

### 3.3 Cell lists and indexes

| Table | Layout | Size at `N = 48` (13,824 cells) |
|---|---|---|
| `cell_offsets` | `u32[cells+1]` | 55 KB |
| `cell_ids` (structures + plutons + swarms, multi-insert, about 5 cells per record) | `u32[]` | `~30k * 5 * 4 = 0.6 MB` |
| `cell_sorted_by_age` | built at checkpoint, same ids sorted within each cell | 0 extra |
| Deposits | cell lists as above, 3 km-assessment-depth-and-shallower only for game queries | `~20k * 3 * 4 = 0.24 MB` |

A swarm is one record, so a 2,000 km swarm of 500 dykes costs 56 B, not 500 records.

### 3.4 Recording deposits during the run

Step 5 of 1.6 creates a `DepositRecord` at formation, capturing the live `EventLog` ids in the cell: the active orogeny, rift or LIP whose `radius_m` contains `c`; the nearest pluton or structure (from the registries) as the `Pathway` and `Trap` slots; the host unit id from the restored column at depth `d_top0`; the four factor values and the clock bits. There is no post-hoc reconstruction, and there are no stored frames. The ledger then updates each step (2.9).

Contrast with V1: the deposit stage "runs once, after the whole history has been simulated" from stored frames, "formation and preservation" is "replayed through the history of its column", and the engine "forms more deposits than survive" with the formation rate chosen "so that the expected counted survivors equal N*". That structure builds survival into the sampler (a calibrated knob) instead of testing it. V2 forms deposits from the hazard, ages them, and **reports** the survival fraction, so the survival rates of section 4 become an independent validation.

### 3.5 Memory budget for a 500 Myr run (`N = 48`, 500 steps of 1 Myr)

| Item | Count (peak) | Bytes each | Total |
|---|---|---|---|
| `StructureRecord` (V1 measured 6,108 folds + faults kept in 500 Myr on a 16k map; 3x headroom) | 20,000 | 64 | 1.3 MB |
| `PlutonRecord` (V1: 1,034 plutons + 8,233 to 9,122 stocks; 3x headroom) | 30,000 | 64 | 1.9 MB |
| `SwarmRecord` (V1: 2,633 dykes; swarms collapse them) | 1,000 | 56 | 56 KB |
| `DepositRecord` + ledger (formed, thresholded at USGS `p90` tonnage; section 4 survival ratios give about 2.5x formed per survivor) | 20,000 | 144 | 2.9 MB |
| `Tombstone` (subducted, eroded) | 200,000 | 16 | 3.2 MB |
| Cell index (above) | n/a | | 0.9 MB |
| `StrataColumn` extra per-unit `T_peak, P_peak, facies` (32 units x 13,824 cells) | 442k | 5 | 2.2 MB |
| `EventLog` entries (orogeny, rift, LIP, impact, mineralization; thousands) | 50,000 | 36 | 1.8 MB |
| Per-cell transient fields for the mineral engine (30 fields) | 13,824 cells | 120 | 1.7 MB (not stored across steps) |
| **Total** | | | **about 16 MB** (all well within the `< 256 MB` / `< 1 GB` budgets of ARCHITECTURE section 6) |

A statistical safety valve for porphyry-like systems whose real formed count is huge (Kesler and Wilkinson: about 126,000 porphyries per Phanerozoic Earth): materialise only deposits at or above the `p90` tonnage; the sub-economic majority is kept as a per-`(type, 5-degree cell, 10 Myr)` Poisson count histogram so the formed-vs-survived accounting stays exact without records (`(D)`: 500 Myr / 10 Myr * ~1,500 five-degree cells * 12 types * 4 B = 3.6 MB).

Time: per-step hazard evaluation `13,824 cells * 12 types * 500 steps = 8.3e7` cell-type evaluations, each a product of a few piecewise-linear lookups, which is below a second on one core.

---

## 4. Quantitative calibration table

Columns: quantity, Earth value, source and tag, V2 target and tolerance, test. `(V)`, `(R)`, `(D)` as defined in section 0.

### 4.1 Structure

| Quantity | Earth | Source | V2 target and test |
|---|---|---|---|
| Fold wavelength, Zagros | 15.8 +/- 5.3 km (11 to 30), 149 anticlines | Mouthereau 2007 `verified-web`, read by V1 `(V)` | With the Zagros stratigraphy (competent group 1 to 2.4 km), median 12 to 20 km. Unit test: `L = 2 pi H (R/6)^(1/3)` within 1e-9. |
| `L/H` natural | 2 to 16, mean about 6.5 | Hudleston and Treagus 2010 via SM2016 `(V)` | 90 % of folds in `[2, 16]`, mean `6.5 +/- 1` over the planet |
| Viscosity ratio for growth | `R > 25` linear; `R_eff >= 8` power-law `n = 3`; `alpha_d ~ 1.21 (n n_M)^(1/3) R^(2/3)` | SM2016 eq. 20 `(V)` | Folds with `alpha_d < 10` not nucleated |
| Fold axis length | 150 to 200 km, `> 100 km` common; 5 to 12 `L` | Alavi 2007; Mouthereau 2007 `(V1)` | Median 8 `L` |
| Fold shortening | 16 to 30 % in the Zagros | Alavi 2007 `(V1)` | `e in [0.08, 0.30]` `(D, V1)` |
| Fold amplitude vs cover | `A <= T_w` and `A <= pi d_det e` | Epard and Groshong 1993; Jamison 1987 `verified-web` | **Zero** columns where basement is raised through cover thinner than `T_w` (replaces V1 `strata-check` basement-keel failures at true metres) |
| Fault `D/L` normal | 0.03 `L^1.06`; 1e-3 to 1e-1 | Schlische 1996 via Lathrop 2022 `(V1)`; Cowie and Scholz 1992 `verified-web` | Median `0.03 L`; log-sd 0.5 |
| Fault `D/L` thrust | about 0.07 | Elliott 1976 `verified-web` | median 0.07 |
| Fault dips | normal 60.5 to 65 deg, thrust 29.5 to 25 deg (`mu` 0.6 to 0.85) | Byerlee 1978; Anderson 1951 `needs-doi-check` | Dips in these ranges at true height |
| Thrust-belt width | Zagros 200 to 300 km; Subandean 60 to 140 km | Alavi 2007; Herail et al. (poor scan) `(V1)` | From critical taper (2.2): within a factor 2 of both |
| Pluton thickness | `T = 0.6 D^0.6` km, factor about 1.5 scatter | Cruden 1998; McCaffrey and Petford 1997 `verified-web`; Cruden 2008 `(V1)` | Median 3.6 km for `D = 20 km` |
| Aureole width / thickness | 0.02 to 0.5; Jaeger sheet `w/T = 0.31` at `theta_c = 300 K`, `theta_0,eff = 1000 K` | Annen 2017 `verified-web`; Jaeger 1957 | Computed on demand, within 0.02 to 0.5 for all hosts |
| Oceanic crust thickness | 7.1 +/- 0.8 km; layers 2 and 3: 1.84 and 4.31 km | White 1992 `verified-web`; Christeson 2019 `verified-web` `(V1)` | 7 +/- 1 km at fast spreading; thinner at < 20 mm/yr `(R)` |
| Dyke thickness | 1 to 150 m, mean 30 m (Mackenzie); mean 2.3 m (Ship Rock) | Delaney and Pollard 1981; Bunger 2013 `(V1)` | Procedural, true metres |
| Cover mechanical thickness check: columns with basement under cover thinner than the fold wavelength / 2 pi | none | derived | 0 |

### 4.2 Metamorphism and thermal state

| Quantity | Earth | Source | V2 target and test |
|---|---|---|---|
| Continental mean heat flow | 65 to 70.9 mW/m^2; Cenozoic extension 102.4 | Davies and Davies 2010 `(V1, full text)` | Mean over land within 10 % |
| Moho temperature, 35 km crust | about 500 to 800 C | Chapman 1986 form; arithmetic example 667 C | Model within +/- 100 C |
| Lithosphere thermal time constant | `a^2/(pi^2 kappa)`: 3.9 Myr (35 km), 15.7 (70 km), 46 (120 km) | arithmetic, England and Thompson 1984 | Peak T 10 to 50 Myr after thickening |
| Thermal gradient classes | low `< 375`, intermediate 375 to 775, high `> 775 C/GPa` | Brown and Johnson 2018 `(V web)` | Fraction of belts by class ordered low `<` int `<` high after 0.8 Ga |
| Onset of cold subduction | high-P belts `< 0.6 Ga` | Brown 2007 `(V web)` | Blueschist/eclogite absent before `t_cold_subduction` |
| Garnet and sillimanite zone temperatures | 500 to 550 C; 650 to 700 C at about 0.6 GPa | Baxter 2002 `(V1)` | Schist `525 C`, gneiss `650 C` retained on the Barrovian path |
| Subduction zone thermal structure | 5 to 10 K/km cold slab surface | Syracuse 2010; Penniston-Dorland 2015 `verified-web` | Blueschist/eclogite on `phi` above threshold |
| Columns with grade inversion | zero in stored stacks; thrusts 0.04 to 0.18 % of land columns (V1) | V1 `strata-check` | 0 in stored stacks; `<= 0.5 %` land columns, all attributable to a thrust |

### 4.3 Mineral systems (USGS)

`p90` is the value equalled or exceeded by 90 % of deposits (the small end); `p10` the large end. Numbers copied from `data/earthlike/usgs/*.json` (`(V1)`, USGS public domain). `n` is the deposit count behind the model.

| Type | Tonnage Mt `p90 / p50 / p10` | Main grade `p90 / p50 / p10` | Density per 10^5 km^2 | `n`, source |
|---|---|---|---|---|
| Porphyry Cu (all) | 33 / 240 / 1,500 | Cu 0.24 / 0.44 / 0.75 % (Mo 0 / 0.002 / 0.03 %, Au 0 / 0.05 / 0.5 g/t) | 4 / 15 / 35 (exposed permissive rock, 19 control areas) | 422; OFR 2008-1155; Singer 2005 |
| Porphyry Cu-Au (20c) | 34 / 200 / 1,200 | Cu 0.23 / 0.44 / 0.79 %, Au 0.21 / 0.38 / 0.76 g/t | | 115 |
| Porphyry Cu (17) | 30 / 250 / 1,400 | | | 256 |
| Porphyry Cu-Mo (21a) | 48 / 280 / 4,800 (p10 possibly 3,800) | Cu 0.19 / 0.48 / 0.83 % | | 51 |
| MVT Zn-Pb | 0.93 / 10 / 86 | Zn 1.7 / 5.1 / 12 %; Pb 0.19 / 1.5 / 5.0 % | placeholder 5 | 132; OFR 2009-1252 carbonate-hosted amagmatic proxy |
| SEDEX Zn-Pb | 5 / 25 / 300 | Zn 2.3 / 8 / 14 %; Pb 0.88 / 2.1 / 5.3 % | project sum | 25 |
| BIF Fe | 11 / 170 / 2,400 | Fe 30 / 53 / 66 % | placeholder 4 (1 / 4 / 12) | 66 |
| Placer Au | 0.022 / 1.1 / 50 | Au 0.084 / 0.2 / 0.48 g/t | | 65; SIR 2007-5039 |
| Impact deposits | 1 / 10 / 100 (design) | | 1.5 / 4 / 10 (design) | no USGS model |
| Sudbury (single deposit) | about 1,650 | Ni 1.2 %, Cu 1.03 % | | secondary (Porter GeoConsulting database, web) |
| Lognormal sigma from `p90/p10` | `sigma = (ln p10 - ln p90)/2.563`; porphyry Cu tonnage 1.50 | | | arithmetic |

Vertical placement (V1 `deposits.json` `preservation.formation_depth_m / vertical_extent_m`, `(V1)`): porphyry 1,500 / 1,250 m, MVT 1,000 / 100 m, SEDEX 100 / 20 m, BIF 1,200 / 50 m, supergene blanket 150 / 100 m, placer 0 / 5 m, impact Ni-Cu-PGE 800 / 200 m, petroleum 2,000 / 50 m, coal 800 / 2 m. Porphyry emplacement depths by subtype, 1.2 / 1.5 / 2.3 km (V1, OFR 2008-1155 Fig. 24).

### 4.4 Exhumation and survival

| Quantity | Earth | Source | V2 target |
|---|---|---|---|
| Exhumation rates from modal age and depth | 158 (porphyry Cu), 167 (epithermal), 63 (orogenic Au) m/Myr | Kesler and Wilkinson 2006 `verified-web` | Emergent from the surface stage; median within a factor 2 |
| Phanerozoic porphyry Cu formed vs remaining | 125,895 formed, 47,789 remain (38 %); two thirds of Cu recycled | Kesler and Wilkinson 2008 `verified-web` | Survival fraction of Phanerozoic-age porphyries at present 25 to 50 %, **not tuned** |
| Time to expose / erode a porphyry | `1.5 km / 158 m/Myr = 9.5 Myr` exposed; 17 Myr fully eroded | arithmetic | Ledger reproduces within 30 % at the same rate |
| Mineable depth horizon | `> 3.3 km` out of reach | Kesler and Wilkinson 2008 | `d_assess = 3.3 km` (V1 used USGS 1 km and 1.8 km for coal) `(D)` |
| Supergene window | `>= 0.5 Myr`, typically 3 to 9 Myr; cap 0 to several hundred m; blanket few m to `> 200 m`, `2 to 3x` grade; `> 50 %` of mined Cu from supergene-rich provinces | Sillitoe 2005 `verified-web`; John 2010; Cook and Porter 2005 `(V1)` | Supergene requires drawdown outrunning erosion; 20 to 60 % of Cu from supergene provinces for an Earth-like arc setting |
| Paleoplacer preservation | Witwatersrand holds about 40 % of all gold ever produced, needs later moderate uplift | B1693 m29a (V1) | Archean paleoplacers only on cratons that have the `t_stab > 2 Ga` flag |
| Cratons as preservers | buoyant Archean lithospheric mantle decouples formation and preservation | Groves et al. 2005, 2010 | Old deposit age distribution skews to cratons |

### 4.5 Petroleum

| Quantity | Earth | Source | V2 target |
|---|---|---|---|
| Lopatin TTI | oil onset 15, peak 75, end 160 | Waples 1980 `(V1)` | Cross-check vs EASY%Ro: onset `Ro` 0.55 to 0.6, end about 1.3 |
| `Ro` windows | oil 0.55 to 1.3 %, wet gas 1.3 to 2.0 %, dry gas `> 2.0 %` | Tissot and Welte 1984 `(R)` | Gas window nonempty at deep burial |
| Source-rock time distribution | six intervals supplied `> 90 %` of reserves | Klemme and Ulmishek 1991 `(V1)` | Peaks follow anoxic-event flags |
| Field size (Niger Delta example) | median 12 MMboe, 2.4 to 89 | USGS DDS-60 (V1 `petroleum.json`) | Lognormal per province; no single-province field size for all worlds |
| Trap timing | trap before expulsion | Magoon and Dow 1994 | Charge only if `t_trap <= t_exp` |

### 4.6 Geothermal and provinces

| Quantity | Earth | Source | V2 target |
|---|---|---|---|
| TVZ heat output; fields | 4,200 +/- 500 MW; about 23 high-T systems; largest 600 MW | Bibby 1995 `verified-web` (summary) | Arc segments of 100 km carry `2.6 GW`, 2 GW of it rhyolitic anomalous (Hochstein 1995) |
| Central TVZ heat flux | `~700 mW/m^2` over 6,000 km^2 | Bibby 1995 | Upper-end local flux |
| Yellowstone | `> 10,000` features, `> 500` geysers | NPS `(V1)`; Hurwitz and Lowenstern 2014 | Orders of magnitude check |
| Travertine growth | 3 mm/day mean, 5 mm/day at margins (Mammoth); 2 to 20 mm/yr long term; tufa 0.2 mm/day | Fouke 2000 `verified-web`; USGS YVO; De Boever 2022 (web) | Within 0.2 to 5 mm/day short-term; 2 to 20 mm/yr long-term |
| LIP definition | `> 0.1 Mkm^2`, `> 0.1 Mkm^3`, pulse 1 to 5 Myr, `> 75 %` in pulse | Bryan and Ernst 2008 `verified-web` | Used as the province rule |
| LIP share of land | 0.067 (Johansson 2018 via V1) | `from-v1-bib` | within a factor 2 (V1's REV-2 gave 0.0005 to 0.016 of the planet, a hundredth to an eighth of Earth's; the pulse and decay of LIP preservation, not the threshold, was the cause) |
| Orogens + arcs; cratons; extended | 0.17, 0.71, 0.07 of land | V1 (CRUST 2.0 by sub-agent) | within 0.05, 0.1, 0.05 |
| Seam check | no cell-edge discontinuity | | `|f(p) - f(p')| <= L * |p - p'|` across 1e6 random point pairs straddling face edges and the eight cube corners |

---

## 5. Lessons from V1 (what to keep, what to fix, what to drop)

### 5.1 Fixing the Biot fold wavelength failure (open question 3)

V1 problem, stated in V1's own page: "with every fold drawn about 16 km long whatever lies under it, true heights pull the granite basement up through thin cover in keels". The cause was threefold:

1. wavelength independent of the folded layer (DEF-001: lognormal median 16 km, clamped 8 to 32 km);
2. amplitude `A = X * strength * L * sqrt(e) / pi` independent of any detachment or cover thickness (DEF-007);
3. a vertically uniform column shift (Noddy's design) so everything under the fold moved with the cover.

The V2 specification (2.1): wavelength from `H` and `R` (Biot 1961; SM2016 eq. 13, Table 2), amplitude bounded by the area balance and the detachment thickness, and a **vertical envelope cut at a stratigraphic detachment horizon**. This lets `true_height_share = 1` (the founder's condition on 2026-10-02) and deletes the stretch factor `X` and the distorted dips (DEF-011, DEF-054). V1's `strata-check` already has the audit the fix must pass: zero grade inversions not attributable to thrusts and zero "plutonic sheets", plus a new one: zero columns where crystalline basement is displaced through cover thinner than the local fold amplitude.

### 5.2 Eliminating cell-boundary and window seams

| V1 seam source | Evidence in V1 text | V2 fix |
|---|---|---|
| Windows laid on a **Lambert map**, round on the planet but "linear in Lambert blocks" (dykes, folds, faults keep Lambert trend and length; stretched north-south by `1/cos^2 lat`, factor 3.0 at 55 deg latitude) | `folds-faults-intrusions.md`, "Round on the planet, linear in Lambert blocks" | Local azimuthal-equidistant chart about each record's centre with radial `z` (1.5, S3) |
| **Polar singularity**: a structure placed beyond the poles was baked "into a window billions of blocks long whose slip moved half the planet's strata off the map" (DEF-081, RCK-097, ORE-283/284) | same page; deposits page ORE-283 | Cubed sphere has no pole singularity; centres are unit vectors; no "past the pole" case exists |
| **Cell-based "stack" with a 4x4 B-spline column rule** and "matched by key", and "only among cells of the same crust kind" so basements do not smear (STR-015, STR-054) | `strata.md` | Geodesic Wendland kernel over graph neighbours (S4), key-matched, crust-kind weights as an extra factor in `w_k` |
| **Per-cell trap and host scores** and deposits "placed in a cell with probability in proportion to strain times area" then "random point of its cell" | folds page, deposits page | Candidates by cap overlap (S2); deposit position jittered inside its cell but evaluated by 3D shape, not cell membership |
| **Structure rooms**: "at most three structures of a kind overlap at a place; a new one replaces the oldest only if that is at least 30 Myr older" (DEF-032, DEF-033) | folds page | Dropped: a removal rule. Structures superpose physically; if candidate-list length ever dominates cost, thin by a cost bound approved by a founder, not by default |
| **Bodies not offset** by younger faults | folds page ("the large batholiths, the aureoles and the stocks' roots are bodies and are not offset by younger faults") | Plutons are intrusion-type events in the one ordered list (1.3) |
| **Precedence by id**: "where bodies overlap the first by id keeps the block" | rock-and-metamorphism.md | Precedence by age (youngest met first); no `role`, no id order |

### 5.3 Missing pluton ages and age-less bodies

V1's world data wrote bodies with roles (`pluton`, `aureole`, stock roots) and resolved overlaps by id; the doc says aureoles were written "after the plutons and stock roots" so that "the intrusion keeps its own rock inside" and, until 2026-10-24, "the aureoles came first and every pluton was its aureole's hornfels or skarn inside" (RCK-053). The V1 pages do not describe an emplacement age as part of the stored world data (I could not check the V1 code, only its documents), and an aureole used an ad hoc "a unit whose youngest part is older" test applied to a re-derived column of horizons ("the column as the strata pass paints it"). V2 stores `t_emplace` and `t_cryst` on every record, uses them for (a) ordering, (b) the aureole's cooling time and extent (2.3), (c) the stock-as-cupola test (parent within 10 Myr, V1 DEF-078), (d) geothermal system lifetime (2.11), and (e) the `Pathway` provenance slot.

### 5.4 Post-run deposit stage with calibrated survivors

V1: frames every few Myr, about 30 fields per cell, deposit stage once at the end; "the formation rate is chosen so that the expected counted survivors equal N*" (USGS density times permissive area). Consequences V1 documented: densities that are placeholders (MVT 5, BIF 4, petroleum 20); a flat density over all tract sizes against Singer 2005's finding that density falls with tract area; clocks tied to calendar not state (ORE-259); **no BIF formed during the acme** (BIF could only be inherited: "no process lays down iron-formation rock"); porphyry supergene profile placed against the deposit-stage ground and moved at bake time ("the model has no clock for that race at the amplifier's scale", ORE-285); petroleum without gas, carriers or fill-and-spill. V2 forms deposits in-step with a hazard, keeps the ledger, **measures** survival, and reads supergene and gossan from the ledger and the water-table race (2.8 A).

### 5.5 What V1 got right and V2 keeps

- The four-factor multiplicative favourability (missing process gives zero), the host score and the clock product; `data/earthlike/deposits.json` schema (`components`, `clock_gates`, `integration_myr`, `sizing`, `preservation`, `balance`).
- USGS lognormal grade-tonnage with Gaussian-copula grade correlations; Thomas-process clustering with the USGS minimum separation (2 km porphyry).
- Cruden-McCaffrey pluton thickness; Jaeger-type aureole extents as a fraction of thickness (0.3), carbonate multiplier 1.5.
- Noddy inverse kinematics, the bump window (`(1 - t^2)^2`), the "rock younger than an event is not moved" semantics, and `deeptime-noddy`'s determinism ("plain `f64` arithmetic and `libm` functions, no randomness, no global state").
- The gossan thickness equals the water-table depth, never under 2 blocks of game rendering (a rendering rule, not physics, so it moves to `deeptime-synth`).
- The grade-order monotone rule and the "strata-check" audits as acceptance tests.

### 5.6 Things V2 should not copy

- Any rule that deletes, replaces or caps (`ten steps without crust, drop`, `replace the oldest`, `at most three`): section 1.4 and 5.2 give the physical replacement or leave it to founder approval.
- The size multipliers of deposits (6 to 17.5 times horizontally) and V1's 4/15 height share: they belong in the render layer.
- Single-province petroleum field sizes and hard 80 C floors.

---

## 6. Validation plan

Acceptance tests that fall out of the above and need no new infrastructure beyond a test harness (run on a remote worker per the heavy-build rule, never on the laptop):

1. **Biot unit test**: `L(H, R)` against eq. 13 for `H in {0.2, 0.5, 1, 2, 4, 8} km`, `R in {8, 25, 100, 400, 1000}`; for reference `L = [1.4, 2.0, 3.2, 5.1, 6.9] km` at `H = 0.2 km` and `[55.3, 80.9, 128.4, 203.8, 276.6] km` at `H = 8 km` (arithmetic from this session). Zagros: `H = 1.0 km, R_eff = 100` gives 16.0 km.
2. **Seam invariance**: sample 1e6 point pairs `(p, p')` with `|p - p'| < 1 m` straddling every face edge and the eight corners, for each of rock class, bedding dip, facies, pluton membership and ore grade. Rock class may differ only when both points straddle a true geological boundary; **scalar** outputs (grade, dip, `T_peak`) must be Lipschitz.
3. **Unconformity test**: a cover unit with `age < t_fold` must be flat across a fold train; a unit with `age > t_fold` must be folded.
4. **Pluton ordering**: a thrust younger than a pluton displaces it; a pluton younger than a thrust cuts it undisturbed.
5. **Aureole check**: numerically integrate the 1D erf solution for a 3 km sheet and compare `w/T` for `theta_c = 300 K` with `0.31`.
6. **Facies path test**: a column buried to 35 km with `beta = 2` at `t_0` follows England-Thompson heating; peak `T` occurs 10 to 50 Myr later; the unit's stored `(T_peak, P_peak)` is on the correct side of the greenschist/amphibolite boundary.
7. **Ledger conservation**: sum over markers of `E_i` along their paths equals the integral of the surface stage erosion over the same cells in the same steps (to the markers' sampling error).
8. **Survival replay**: Earth-like 500 Myr run reproduces porphyry survival of `0.25 to 0.5` of formed for Phanerozoic ages, not input.
9. **Gossan-supergene race**: no supergene blanket where `E_rate > d(d_wt)/dt`.
10. **Fill-and-spill**: a synthetic carrier surface with two closures; the first fills and spills into the second; with a gas-prone source the near trap holds gas and the far trap oil (Gussow 1954).

## 7. Decisions flagged for the founders (nothing here was applied)

1. **Vertical envelope on folds** (cut at a stratigraphic detachment horizon) changes the `deeptime-noddy::windowed` contract that today "displaces every point of a vertical column by the same vector". It keeps the column-of-shifted-intervals property but is a public-interface change. Recommended: yes.
2. **`rocks.json` additions**: a `rheology.competence` class (and optional `log10_viscosity_ref`) per rock for Biot. Recommended: yes; data-format decision.
3. **Dropping V1's removal rules** (room rule, ten-step subduction drop) in favour of mass-balance sampling and tombstones. Recommended: yes; it removes rules rather than adding them. Any cap on candidate-list length for performance would be a new automatic rule and needs founder approval.
4. **Clamps marked `(D)`**: natural `L/H` range `[2, 16]`, `A <= T_w`, reach cap 0.15 rad, `d_assess = 3.3 km`. They are modelling bounds; decide whether to enforce or only report.
5. **Crust-age field `t_stab`** in the lithosphere stage (needed for craton provinces and preservation): format and solver change.
6. **State-gated clocks** (`oxidised_ocean_from` etc. in `PlanetSpec`) instead of calendar dates: public interface.
7. **Items I could not verify and that must be read before coding**: Biot 1961 for the free-surface constant; the exact exponents in SM2016 Table 2 for detachment and large-scale folding; the Easy%Ro activation-energy table of Sweeney and Burnham 1990; the numeric boundaries of the facies grid against Spear 1993 / Bucher and Grapes 2011; Brown 2007 first-hand for the 0.6 Ga statement.

---

## 8. References (with verification tags)

Tag key: **VW** `verified-web`, **V1** `from-v1-bib`, **ND** `needs-doi-check`. A DOI listed under VW was resolved against Crossref on 2026-11-29 and the metadata matched; the matching author and year differ in casing only where Crossref's own record does (for example Cruden 1998's Crossref author field is garbled; the title, journal, volume and pages match).

### 8.1 Structural geology, kinematics, folding and faulting

| Ref | Citation | Tag |
|---|---|---|
| Biot1961 | Biot, M.A., 1961. Theory of folding of stratified viscoelastic media and its implications in tectonics and orogenesis. GSA Bulletin 72(11):1595-1620. doi:10.1130/0016-7606(1961)72[1595:TOFOSV]2.0.CO;2 (Crossref lowercase form `...[1595:tofosv]2.0.co;2`) | VW |
| Fletcher1974 | Fletcher, R.C., 1974. Wavelength selection in the folding of a single layer with power-law rheology. American Journal of Science 274:1029-1043. doi:10.2475/ajs.274.9.1029 | VW |
| Smith1977 | Smith, R.B., 1977. Formation of folds, boudinage, and mullions in non-Newtonian materials. GSA Bulletin 88:312-320. doi:10.1130/0016-7606(1977)88<312:FOFBAM>2.0.CO;2 | VW |
| SM2016 | Schmalholz, S.M. and Mancktelow, N.S., 2016. Folding and necking across the scales: a review of theoretical and experimental results and their applications. Solid Earth 7:1417-1465. doi:10.5194/se-7-1417-2016 (equations 13, 14, 19, 20, 24, 32 and Table 2 read from the open-access PDF text) | VW |
| HT2010 | Hudleston, P.J. and Treagus, S.H., 2010. Information from folds: a review. J. Struct. Geol. 32:2042-2071. doi:10.1016/j.jsg.2010.08.011 | VW |
| Mancktelow1999 | Mancktelow, N.S., 1999. Finite-element modelling of single-layer folding in elasto-viscous materials: the effect of initial perturbation geometry. J. Struct. Geol. 21:161-177. doi:10.1016/S0191-8141(98)00102-3 | VW |
| Mouthereau2007 | Mouthereau, F., Tensi, J., Bellahsen, N., Lacombe, O., De Boisgrollier, T., Kargar, S., 2007. Tertiary sequence of deformation in a thin-skinned/thick-skinned collision belt: the Zagros Folded Belt (Fars, Iran). Tectonics 26, TC5006. doi:10.1029/2007TC002098 | VW |
| Alavi2007 | Alavi, M., 2007. Structures of the Zagros fold-thrust belt in Iran. Am. J. Sci. 307:1064-1095. doi:10.2475/09.2007.02 | VW |
| Anderson1905 | Anderson, E.M., 1905. The dynamics of faulting. Trans. Edinburgh Geol. Soc. 8:387-402. | ND |
| Anderson1951 | Anderson, E.M., 1951. The Dynamics of Faulting and Dyke Formation with Applications to Britain, 2nd ed. Oliver and Boyd, Edinburgh (book, no DOI). | ND |
| Byerlee1978 | Byerlee, J., 1978. Friction of rocks. Pure Appl. Geophys. 116:615-626. doi:10.1007/BF00876528 | VW |
| CollettiniSibson2001 | Collettini, C. and Sibson, R.H., 2001. Normal faults, normal friction? Geology 29:927. doi:10.1130/0091-7613(2001)029<0927:NFNF>2.0.CO;2 | VW |
| CowieScholz1992 | Cowie, P.A. and Scholz, C.H., 1992. Displacement-length scaling relationship for faults: data synthesis and discussion. J. Struct. Geol. 14:1149-1156. doi:10.1016/0191-8141(92)90066-6 | VW |
| Schlische1996 | Schlische, R.W., Young, S.S., Ackermann, R.V., Gupta, A., 1996. Geometry and scaling relations of a population of very small rift-related normal faults. Geology 24:683. doi:10.1130/0091-7613(1996)024<0683:GASROA>2.3.CO;2 | VW |
| KimSanderson2005 | Kim, Y.-S. and Sanderson, D.J., 2005. The relationship between displacement and length of faults: a review. Earth-Sci. Rev. 68:317-334. doi:10.1016/j.earscirev.2004.06.003 | VW |
| Elliott1976 | Elliott, D., 1976. The energy balance and deformation mechanisms of thrust sheets. Phil. Trans. R. Soc. A 283:289-312. doi:10.1098/rsta.1976.0086 | VW |
| DavisSuppeDahlen1983 | Davis, D., Suppe, J., Dahlen, F.A., 1983. Mechanics of fold-and-thrust belts and accretionary wedges. J. Geophys. Res. 88:1153-1172. doi:10.1029/JB088iB02p01153 | VW |
| Suppe1983 | Suppe, J., 1983. Geometry and kinematics of fault-bend folding. Am. J. Sci. 283:684-721. doi:10.2475/ajs.283.7.684 | VW |
| Mitra1990 | Mitra, S., 1990. Fault-propagation folds: geometry, kinematic evolution, and hydrocarbon traps. AAPG Bull. 74:921-945. doi:10.1306/0C9B23CB-1710-11D7-8645000102C1865D | VW |
| EpardGroshong1993 | Epard, J.-L. and Groshong, R.H., 1993. Excess area and depth to detachment. AAPG Bull. 77. doi:10.1306/bdff8e66-1718-11d7-8645000102c1865d | VW |
| Jamison1987 | Jamison, W.R., 1987. Geometric analysis of fold development in overthrust terranes. J. Struct. Geol. 9:207-219. doi:10.1016/0191-8141(87)90026-5 | VW |
| ListerDavis1989 | Lister, G.S. and Davis, G.A., 1989. The origin of metamorphic core complexes and detachment faults formed during Tertiary continental extension in the northern Colorado River region, U.S.A. J. Struct. Geol. 11:65-94. doi:10.1016/0191-8141(89)90036-9 | VW |
| Jessell1981 | Jessell, M.W., 1981. Noddy: an interactive map creation package. MSc thesis, Imperial College London. | V1 |
| JessellValenta1996 | Jessell, M.W. and Valenta, R.K., 1996. Structural geophysics: integrated structural and geophysical modelling. In De Paor, D.G. (ed.), Structural Geology and Personal Computers, Pergamon, 303-324. | V1 |
| Jessell2022 | Jessell, M., Guo, J., Li, Y., Lindsay, M., Scalzo, R., Giraud, J., Pirot, G., Cripps, E., Ogarko, V., 2022. Into the Noddyverse: a massive data store of 3D geological models for machine learning and inversion applications. Earth Syst. Sci. Data 14:381-392. doi:10.5194/essd-14-381-2022 | VW |
| Wellmann2016 | Wellmann, J.F., Thiele, S.T., Lindsay, M.D., Jessell, M.W., 2016. pynoddy 1.0: an experimental platform for automated 3-D kinematic and potential field modelling. Geosci. Model Dev. 9:1019-1035. doi:10.5194/gmd-9-1019-2016 | VW |
| Calcagno2008 | Calcagno, P., Chiles, J.P., Courrioux, G., Guillen, A., 2008. Geological modelling from field data and geological knowledge. Part I. Phys. Earth Planet. Inter. 171:147-157. doi:10.1016/j.pepi.2008.06.013 | VW |

### 8.2 Spatial discretisation and numerics

| Ref | Citation | Tag |
|---|---|---|
| Ronchi1996 | Ronchi, C., Iacono, R., Paolucci, P.S., 1996. The "Cubed Sphere": a new method for the solution of partial differential equations in spherical geometry. J. Comput. Phys. 124:93-114. doi:10.1006/jcph.1996.0047 | VW |
| Gorski2005 | Gorski, K.M. et al., 2005. HEALPix: a framework for high-resolution discretization and fast analysis of data distributed on the sphere. Astrophys. J. 622:759-771. doi:10.1086/427976 (cited as the equal-area alternative index; not required) | VW |
| Barnes2014 | Barnes, R., Lehman, C., Mulla, D., 2014. Priority-flood: an optimal depression-filling and watershed-labeling algorithm for digital elevation models. Comput. Geosci. 62:117-127. doi:10.1016/j.cageo.2013.04.024 | VW |
| Wendland1995 | Wendland, H., 1995. Piecewise polynomial, positive definite and compactly supported radial functions of minimal degree. Adv. Comput. Math. 4:389-396. | ND |

### 8.3 Plutons, contact metamorphism, oceanic crust

| Ref | Citation | Tag |
|---|---|---|
| Cruden1998 | Cruden, A.R., 1998. On the emplacement of tabular granites. J. Geol. Soc. London 155:853-862. doi:10.1144/gsjgs.155.5.0853 | VW |
| McCaffreyPetford1997 | McCaffrey, K.J.W. and Petford, N., 1997. Are granitic intrusions scale invariant? J. Geol. Soc. London 154:1-4. doi:10.1144/gsjgs.154.1.0001 | VW |
| CruddenMcCaffrey2001 | Cruden, A.R. and McCaffrey, K.J.W., 2001. Growth of plutons by floor subsidence: implications for rates of emplacement, intrusion spacing and melt-extraction mechanisms. Phys. Chem. Earth A 26:303-315. doi:10.1016/S1464-1895(01)00060-6 | VW |
| Cruden2008 | Cruden, A.R., 2008 (as used in V1, RCK-057/061; full bibliographic record not re-checked here). | V1 |
| Petford2000 | Petford, N., Cruden, A.R., McCaffrey, K.J.W., Vigneresse, J.-L., 2000. Granite magma formation, transport and emplacement in the Earth's crust. Nature 408:669-673. doi:10.1038/35047000 | VW |
| Jaeger1957 | Jaeger, J.C., 1957. The temperature in the neighborhood of a cooling intrusive sheet. Am. J. Sci. 255:306-318. doi:10.2475/ajs.255.4.306 | VW |
| Annen2017 | Annen, C., 2017. Factors affecting the thickness of thermal aureoles. Front. Earth Sci. 5:82. doi:10.3389/feart.2017.00082 | VW |
| CarslawJaeger1959 | Carslaw, H.S. and Jaeger, J.C., 1959. Conduction of Heat in Solids, 2nd ed. Oxford University Press (book). | ND |
| DelaneyPollard1981 | Delaney, P.T. and Pollard, D.D., 1981. Deformation of host rocks and flow of magma during growth of minette dikes and breccia-bearing intrusions near Ship Rock, New Mexico. USGS Professional Paper 1202. | V1 |
| Bunger2013 | Bunger, A.P. et al., 2013 (Mackenzie giant swarm dyke thickness, length, spacing; as used in V1). | V1 |
| Penrose1972 | Penrose Field Conference, 1972. Ophiolite. Geotimes 17(12):24-25. | ND |
| DilekFurnes2011 | Dilek, Y. and Furnes, H., 2011. Ophiolite genesis and global tectonics: geochemical and tectonic fingerprinting of ancient oceanic lithosphere. GSA Bull. 123:387-411. doi:10.1130/B30446.1 | VW |
| White1992 | White, R.S., McKenzie, D., O'Nions, R.K., 1992. Oceanic crustal thickness from seismic measurements and rare earth element inversions. J. Geophys. Res. 97:19683-19715. doi:10.1029/92jb01749 | VW |
| Christeson2019 | Christeson, G.L., Goff, J.A., Reece, R.S., 2019. Synthesis of oceanic crustal structure from two-dimensional seismic profiles. Rev. Geophys. doi:10.1029/2019rg000641 | VW |
| BownWhite1994 | Bown, J.W. and White, R.S., 1994. Variation with spreading rate of oceanic crustal thickness and geochemistry. Earth Planet. Sci. Lett. 121:435-449. doi:10.1016/0012-821x(94)90082-5 | VW |

### 8.4 Metamorphism and thermal structure

| Ref | Citation | Tag |
|---|---|---|
| Spear1993 | Spear, F.S., 1993. Metamorphic Phase Equilibria and Pressure-Temperature-Time Paths. Mineralogical Society of America Monograph (book). | ND |
| BucherGrapes2011 | Bucher, K. and Grapes, R., 2011. Petrogenesis of Metamorphic Rocks, 8th ed. Springer. doi:10.1007/978-3-540-74169-5 | VW |
| EnglandThompson1984 | England, P.C. and Thompson, A.B., 1984. Pressure-temperature-time paths of regional metamorphism I. Heat transfer during the evolution of regions of thickened continental crust. J. Petrol. 25:894-928. doi:10.1093/petrology/25.4.894 | VW |
| ThompsonEngland1984 | Thompson, A.B. and England, P.C., 1984. Pressure-temperature-time paths of regional metamorphism II. Their inference and interpretation using mineral assemblages in metamorphic rocks. J. Petrol. 25:929-955. doi:10.1093/petrology/25.4.929 | VW |
| EnglandRichardson1977 | England, P.C. and Richardson, S.W., 1977. The influence of erosion upon the mineral facies of rocks from different metamorphic environments. J. Geol. Soc. London 134:201-213. doi:10.1144/gsjgs.134.2.0201 | VW |
| Chapman1986 | Chapman, D.S., 1986. Thermal gradients in the continental crust. Geol. Soc. London Spec. Publ. 24:63-70. doi:10.1144/GSL.SP.1986.024.01.07 | VW |
| Brown2007 | Brown, M., 2007. Metamorphic conditions in orogenic belts: a record of secular change. Int. Geol. Rev. 49:193-234. doi:10.2747/0020-6814.49.3.193 | VW |
| BrownJohnson2018 | Brown, M. and Johnson, T., 2018. Secular change in metamorphism and the onset of global plate tectonics. Am. Mineral. 103:181-196. doi:10.2138/am-2018-6166 | VW |
| Hacker2003a | Hacker, B.R., Abers, G.A., Peacock, S.M., 2003. Subduction factory 1. Theoretical mineralogy, densities, seismic wave speeds, and H2O contents. J. Geophys. Res. 108:2029. doi:10.1029/2001JB001127 | VW |
| Hacker2003b | Hacker, B.R., Peacock, S.M., Abers, G.A., Holloway, S.D., 2003. Subduction factory 2. Are intermediate-depth earthquakes in subducting slabs linked to metamorphic dehydration reactions? J. Geophys. Res. 108:2030. doi:10.1029/2001jb001129 | VW |
| Syracuse2010 | Syracuse, E.M., van Keken, P.E., Abers, G.A., 2010. The global range of subduction zone thermal models. Phys. Earth Planet. Inter. 183:73-90. doi:10.1016/j.pepi.2010.02.004 | VW |
| PennistonDorland2015 | Penniston-Dorland, S.C., Kohn, M.J., Manning, C.E., 2015. The global range of subduction zone thermal structures from exhumed blueschists and eclogites: rocks are hotter than models. Earth Planet. Sci. Lett. doi:10.1016/j.epsl.2015.07.031 | VW |
| Peacock1990 | Peacock, S.M., 1990. Fluid processes in subduction zones. Science 248:329-337. doi:10.1126/science.248.4953.329 | VW |
| Holdaway1971 | Holdaway, M.J., 1971. Stability of andalusite and the aluminum silicate phase diagram. Am. J. Sci. 271:97-131. doi:10.2475/ajs.271.2.97 | VW |
| BohlenBoettcher1982 | Bohlen, S.R. and Boettcher, A.L., 1982. The quartz-coesite transformation: a precise determination and the effects of other components. J. Geophys. Res. 87:7073-7078. | ND |
| Baxter2002 | Baxter, E.F. et al., 2002 (garnet zone and sillimanite zone temperatures, Glen Clova; as used in V1 RCK-042/044). | V1 |
| DaviesDavies2010 | Davies, J.H. and Davies, D.R., 2010. Earth's surface heat flux. Solid Earth 1:5-24. | V1 |
| TurcotteSchubert | Turcotte, D.L. and Schubert, G., Geodynamics (textbook; edition not pinned). | ND |

### 8.5 Mineral systems, ore deposits, exhumation

| Ref | Citation | Tag |
|---|---|---|
| McCuaig2010 | McCuaig, T.C., Beresford, S., Hronsky, J., 2010. Translating the mineral systems approach into an effective exploration targeting system. Ore Geol. Rev. 38:128-138. doi:10.1016/j.oregeorev.2010.05.008 | VW |
| Hagemann2016 | Hagemann, S.G., Lisitsin, V.A., Huston, D.L., 2016. Mineral system analysis: quo vadis. Ore Geol. Rev. 76:504-522. doi:10.1016/j.oregeorev.2015.12.012 | VW |
| HronskyGroves2008 | Hronsky, J.M.A. and Groves, D.I., 2008. Science of targeting: definition, strategies, targeting and performance measurement. Aust. J. Earth Sci. 55:3-12. doi:10.1080/08120090701581356 | VW |
| Skirrow2019 | Skirrow, R.G. et al., 2019. Mapping iron oxide Cu-Au (IOCG) mineral potential in Australia using a knowledge-driven mineral systems-based approach. Ore Geol. Rev. 113:103011. doi:10.1016/j.oregeorev.2019.103011 | VW |
| Singer2008 | Singer, D.A., Berger, V.I., Moring, B.C., 2008. Porphyry copper deposits of the world: database and grade and tonnage models, 2008. USGS Open-File Report 2008-1155. doi:10.3133/ofr20081155 | VW |
| Singer2005 | Singer, D.A., Berger, V.I., Menzie, W.D., Berger, B.R., 2005. Porphyry copper deposit density. Econ. Geol. 100:491-514. doi:10.2113/gsecongeo.100.3.491 | VW |
| SingerMenzie2010 | Singer, D.A. and Menzie, W.D., 2010. Quantitative Mineral Resource Assessments: An Integrated Approach. Oxford University Press (book). | ND |
| CoxSinger1986 | Cox, D.P. and Singer, D.A. (eds.), 1986. Mineral deposit models. USGS Bulletin 1693. doi:10.3133/b1693 | VW |
| John2010 | John, D.A. et al., 2010. Porphyry copper deposit model. USGS Scientific Investigations Report 2010-5070-B. doi:10.3133/sir20105070B | VW |
| Sillitoe2010 | Sillitoe, R.H., 2010. Porphyry copper systems. Econ. Geol. 105:3-41. doi:10.2113/gsecongeo.105.1.3 | VW |
| Sillitoe2005 | Sillitoe, R.H., 2005. Supergene oxidized and enriched porphyry copper and related deposits. Econ. Geol. 100th Anniv. Vol., 723-768. doi:10.5382/AV100.22 | VW |
| Richards2003 | Richards, J.P., 2003. Tectono-magmatic precursors for porphyry Cu-(Mo-Au) deposit formation. Econ. Geol. 98:1515-1533. doi:10.2113/gsecongeo.98.8.1515 | VW |
| Seedorff2005 | Seedorff, E. et al., 2005. Porphyry deposits: characteristics and origin of hypogene features. Econ. Geol. 100th Anniv. Vol. doi:10.5382/av100.10 | V1 |
| CookPorter2005 | Cook and Porter 2005 (supergene Cu leached capping measurements, Inspiration, Tyrone, Silver Bell; V1 gossan section; full record not recovered). | V1 |
| KeslerWilkinson2006 | Kesler, S.E. and Wilkinson, B.H., 2006. The role of exhumation in the temporal distribution of ore deposits. Econ. Geol. 101:919-922. doi:10.2113/gsecongeo.101.5.919 | VW |
| KeslerWilkinson2008 | Kesler, S.E. and Wilkinson, B.H., 2008. Earth's copper resources estimated from tectonic diffusion of porphyry copper deposits. Geology 36:255-258. doi:10.1130/G24317A.1 | VW |
| Groves1998 | Groves, D.I., Goldfarb, R.J., Gebre-Mariam, M., Hagemann, S.G., Robert, F., 1998. Orogenic gold deposits: a proposed classification in the context of their crustal distribution and relationship to other gold deposit types. Ore Geol. Rev. 13:7-27. doi:10.1016/S0169-1368(97)00012-7 | VW |
| GoldfarbGroves2015 | Goldfarb, R.J. and Groves, D.I., 2015. Orogenic gold: common or evolving fluid and metal sources through time. Lithos 233:2-26. doi:10.1016/j.lithos.2015.07.011 | VW |
| PhillipsPowell2010 | Phillips, G.N. and Powell, R., 2010. Formation of gold deposits: a metamorphic devolatilization model. J. Metamorph. Geol. 28:689-718. doi:10.1111/j.1525-1314.2010.00887.x | VW |
| Franklin2005 | Franklin, J.M., Gibson, H.L., Jonasson, I.R., Galley, A.G., 2005. Volcanogenic massive sulfide deposits. Econ. Geol. 100th Anniv. Vol., 523-560. doi:10.5382/AV100.17 | VW |
| Huston2010 | Huston, D.L., Pehrsson, S., Eglington, B.M., Zaw, K., 2010. The geology and metallogeny of volcanic-hosted massive sulfide deposits: variations through geologic time and with tectonic setting. Econ. Geol. 105:571-591. doi:10.2113/gsecongeo.105.3.571 | VW |
| GarvenFreeze1984a | Garven, G. and Freeze, R.A., 1984. Theoretical analysis of the role of groundwater flow in the genesis of stratabound ore deposits: 1. Mathematical and numerical model. Am. J. Sci. 284:1085-1124. doi:10.2475/ajs.284.10.1085 | VW |
| GarvenFreeze1984b | Garven, G. and Freeze, R.A., 1984. Same title, 2. Quantitative results. Am. J. Sci. 284:1125-1174. doi:10.2475/ajs.284.10.1125 | VW |
| Garven1985 | Garven, G., 1985. The role of regional fluid flow in the genesis of the Pine Point deposit, Western Canada sedimentary basin. Econ. Geol. 80:307-324. doi:10.2113/gsecongeo.80.2.307 | VW |
| Toth1963 | Toth, J., 1963. A theoretical analysis of groundwater flow in small drainage basins. J. Geophys. Res. 68:4795-4812. doi:10.1029/JZ068i016p04795 | VW |
| Leach2005 | Leach, D.L., Sangster, D.F., Kelley, K.D., Large, R.R., Garven, G., Allen, C.R., Gutzmer, J., Walters, S., 2005. Sediment-hosted lead-zinc deposits: a global perspective. Econ. Geol. 100th Anniv. Vol., 561-607. doi:10.5382/AV100.18 | VW |
| Leach2010 | Leach, D.L., Bradley, D.C., Huston, D., Pisarevsky, S.A., Taylor, R.D., Gardoll, S.J., 2010. Sediment-hosted lead-zinc deposits in Earth history. Econ. Geol. 105:593-625. doi:10.2113/gsecongeo.105.3.593 | VW |
| Bekker2010 | Bekker, A. et al., 2010. Iron formation: the sedimentary product of a complex interplay among mantle, tectonic, oceanic, and biospheric processes. Econ. Geol. 105:467-508. doi:10.2113/gsecongeo.105.3.467 | VW |
| Klein2005 | Klein, C., 2005. Some Precambrian banded iron-formations (BIFs) from around the world: their age, geologic setting, mineralogy, metamorphism, geochemistry, and origins. Am. Mineral. 90:1473-1499. doi:10.2138/am.2005.1871 | VW |
| Goldfarb2010 | Goldfarb, R.J., Bradley, D., Leach, D.L., 2010. Secular variation in economic geology. Econ. Geol. 105:459-465. doi:10.2113/gsecongeo.105.3.459 | VW |
| Groves2010 | Groves, D.I., Bierlein, F.P., Meinert, L.D., Hitzman, M.W., 2010. Iron oxide copper-gold (IOCG) deposits through Earth history. Econ. Geol. 105:641-654. doi:10.2113/gsecongeo.105.3.641 | VW |
| Groves2005 | Groves, D.I., Vielreicher, R.M., Goldfarb, R.J., Condie, K.C., 2005. Controls on the heterogeneous distribution of mineral deposits through time. Geol. Soc. London Spec. Publ. 248:71-101. doi:10.1144/gsl.sp.2005.248.01.04 | V1 |
| Naldrett2010 | Naldrett, A.J., 2010. Secular variation of magmatic sulfide deposits and their source magmas. Econ. Geol. 105:669-688. doi:10.2113/gsecongeo.105.3.669 | VW |
| Cuney2010 | Cuney, M., 2010. Evolution of uranium fractionation processes through time. Econ. Geol. 105:553-569. doi:10.2113/gsecongeo.105.3.553 | V1 |
| Nelsen2016 | Nelsen, M.P. et al., 2016. Delayed fungal evolution did not cause the Paleozoic peak in coal production. PNAS 113:2442-2447. doi:10.1073/pnas.1517943113 | V1 |
| GarnettBassett2005 | Garnett, R.H.T. and Bassett, N.C., 2005. Placer deposits. Econ. Geol. 100th Anniv. Vol., 813-843. doi:10.5382/AV100.25 | VW |
| Lehmann2020 | Lehmann, B., 2020. Formation of tin ore deposits: a reassessment. Lithos 402-403:105756. doi:10.1016/j.lithos.2020.105756 | V1 |
| Grieve1991 | Grieve, R.A.F., Stoffler, D., Deutsch, A., 1991. The Sudbury structure: controversial or misunderstood? J. Geophys. Res. 96(E5):22753-22764. doi:10.1029/91JE02513 | VW |
| Lightfoot2016 | Lightfoot, P.C., 2016. Nickel Sulfide Ores and Impact Melts: Origin of the Sudbury Igneous Complex. Elsevier (book; endowment figures here come from a web search summary of the Porter GeoConsulting database, a secondary source). | ND |
| GrieveMasaitis1994 | Grieve, R.A.F. and Masaitis, V.L., 1994. The economic potential of terrestrial impact craters. Int. Geol. Rev. 36:105-151 (DOI not resolved: the one I tried belongs to another paper). | ND |
| Collins2005 | Collins, G.S., Melosh, H.J., Marcus, R.A., 2005. Earth Impact Effects Program. Meteorit. Planet. Sci. 40:817-840. doi:10.1111/j.1945-5100.2005.tb00157.x | VW |
| Sclater1980 | Sclater, J.G. and Christie, P.A.F., 1980. Continental stretching: an explanation of the post-mid-Cretaceous subsidence of the central North Sea basin. J. Geophys. Res. 85:3711-3739. | ND |

### 8.6 Petroleum

| Ref | Citation | Tag |
|---|---|---|
| Waples1980 | Waples, D.W., 1980. Time and temperature in petroleum formation: application of Lopatin's method to petroleum exploration. AAPG Bull. 64:916-926. doi:10.1306/2f9193d2-16ce-11d7-8645000102c1865d | VW |
| SweeneyBurnham1990 | Sweeney, J.J. and Burnham, A.K., 1990. Evaluation of a simple model of vitrinite reflectance based on chemical kinetics. AAPG Bull. 74:1559-1570. doi:10.1306/0C9B251F-1710-11D7-8645000102C1865D | VW |
| TissotWelte1984 | Tissot, B.P. and Welte, D.H., 1984. Petroleum Formation and Occurrence, 2nd ed. Springer. doi:10.1007/978-3-642-87813-8 | VW |
| Tissot1987 | Tissot, B.P., Pelet, R., Ungerer, P., 1987. Thermal history of sedimentary basins, maturation indices, and kinetics of oil and gas generation. AAPG Bull. 71:1445-1466. doi:10.1306/703c80e7-1707-11d7-8645000102c1865d | VW |
| MagoonDow1994 | Magoon, L.B. and Dow, W.G. (eds.), 1994. The Petroleum System: From Source to Trap. AAPG Memoir 60. doi:10.1306/M60585 | VW |
| Gussow1954 | Gussow, W.C., 1954. Differential entrapment of oil and gas: a fundamental principle. AAPG Bull. 38:816-853. doi:10.1306/5ceadf11-16bb-11d7-8645000102c1865d | VW |
| Schowalter1979 | Schowalter, T.T., 1979. Mechanics of secondary hydrocarbon migration and entrapment. AAPG Bull. 63:723-760. doi:10.1306/2f9182ca-16ce-11d7-8645000102c1865d | VW |
| Berg1975 | Berg, R.R., 1975. Capillary pressures in stratigraphic traps. AAPG Bull. 59:939-956. | ND |
| HantschelKauerauf2009 | Hantschel, T. and Kauerauf, A.I., 2009. Fundamentals of Basin and Petroleum Systems Modeling. Springer. doi:10.1007/978-3-540-72318-9 | VW |
| KlemmeUlmishek1991 | Klemme, H.D. and Ulmishek, G.F., 1991. Effective petroleum source rocks of the world: stratigraphic distribution and controlling depositional factors. AAPG Bull. 75:1809-1851. doi:10.1306/0c9b2a47-1710-11d7-8645000102c1865d | VW |

### 8.7 Geothermal systems, travertine, provinces

| Ref | Citation | Tag |
|---|---|---|
| Pentecost2005 | Pentecost, A., 2005. Travertine. Springer, Berlin (book; DOI not resolved). | ND |
| PentecostViles1994 | Pentecost, A. and Viles, H., 1994. A review and reassessment of travertine classification. Geogr. Phys. Quat. 48:305-314 (the Crossref hit I found is a 2007 digital reissue, so the 1994 record is not resolved). | ND |
| Fouke2000 | Fouke, B.W., Farmer, J.D., Des Marais, D.J., Pratt, L., Sturchio, N.C., Burns, P.C., Discipulo, M.K., 2000. Depositional facies and aqueous-solid geochemistry of travertine-depositing hot springs (Angel Terrace, Mammoth Hot Springs, Yellowstone National Park, U.S.A.). J. Sediment. Res. 70:565-585. doi:10.1306/2DC40929-0E47-11D7-8643000102C1865D | VW |
| Fouke2011 | Fouke, B.W., 2011. Hot-spring systems geobiology: abiotic and biotic influences on travertine formation at Mammoth Hot Springs, Yellowstone National Park, USA. Sedimentology 58:170-219. doi:10.1111/j.1365-3091.2010.01209.x | VW |
| Plummer1978 | Plummer, L.N., Wigley, T.M.L., Parkhurst, D.L., 1978. The kinetics of calcite dissolution in CO2-water systems at 5 to 60 C and 0.0 to 1.0 atm CO2. Am. J. Sci. 278:179-216. doi:10.2475/ajs.278.2.179 | VW |
| Goldenfeld2006 | Goldenfeld, N., Chan, P.Y., Veysey, J., 2006. Dynamics of precipitation pattern formation at geothermal hot springs. Phys. Rev. Lett. 96:254501. doi:10.1103/physrevlett.96.254501 | VW |
| DeBoever2022 | De Boever, E. et al., 2022. The fate of a travertine record: impact of early diagenesis on the Y-10 core (Mammoth Hot Springs, Yellowstone National Park, USA). The Depositional Record. doi:10.1002/dep2.143 (rate figures read from a web search summary, not the paper) | VW |
| HurwitzLowenstern2014 | Hurwitz, S. and Lowenstern, J.B., 2014. Dynamics of the Yellowstone hydrothermal system. Rev. Geophys. 52:375-411. doi:10.1002/2014RG000452 | VW |
| RowlandSimmons2012 | Rowland, J.V. and Simmons, S.F., 2012. Hydrologic, magmatic, and tectonic controls on hydrothermal flow, Taupo Volcanic Zone, New Zealand: implications for the formation of epithermal vein deposits. Econ. Geol. 107:427-457. doi:10.2113/econgeo.107.3.427 | VW |
| Bibby1995 | Bibby, H.M., Caldwell, T.G., Davey, F.J., Webb, T.H., 1995. Geophysical evidence on the structure of the Taupo Volcanic Zone and its hydrothermal circulation. J. Volcanol. Geotherm. Res. 68:29-58. doi:10.1016/0377-0273(95)00007-H (numbers from the abstract as summarised by a web search, not read in full) | VW |
| Hochstein1995 | Hochstein, M.P., 1995. Crustal heat transfer in the Taupo Volcanic Zone (New Zealand): comparison with other volcanic arcs and explanatory heat source models. J. Volcanol. Geotherm. Res. 68:117-151. doi:10.1016/0377-0273(95)00010-R (same caveat) | VW |
| HedenquistHenley1985 | Hedenquist, J.W. and Henley, R.W., 1985. Hydrothermal eruptions in the Waiotapu geothermal system, New Zealand: their origin, associated breccias, and relation to precious metal mineralization. Econ. Geol. 80:1640-1668. doi:10.2113/gsecongeo.80.6.1640 | VW |
| Giggenbach1988 | Giggenbach, W.F., 1988. Geothermal solute equilibria. Derivation of Na-K-Mg-Ca geoindicators. Geochim. Cosmochim. Acta 52:2749-2765. doi:10.1016/0016-7037(88)90143-3 | VW |
| PasternackVarekamp1997 | Pasternack, G.B. and Varekamp, J.C., 1997. Volcanic lake systematics I. Physical constraints. Bull. Volcanol. 58:528-538. doi:10.1007/s004450050160 | VW |
| ChristensonTassi2015 | Christenson, B., Nemeth, K., Rouwet, D., Tassi, F., Vandemeulebrouck, J., Varekamp, J. (eds.), 2015. Volcanic Lakes. Springer (Advances in Volcanology). doi:10.1007/978-3-642-36833-2 | VW |
| BryanErnst2008 | Bryan, S.E. and Ernst, R.E., 2008. Revised definition of Large Igneous Provinces (LIPs). Earth-Sci. Rev. 86:175-202. doi:10.1016/j.earscirev.2007.08.008 | VW |
| Hasterok2022 | Hasterok, D. et al., 2022. New maps of global geological provinces and tectonic plates. Earth-Sci. Rev. 231:104069. doi:10.1016/j.earscirev.2022.104069 | VW |
| Klett1997 | Klett, T.R., Ahlbrandt, T.S., Schmoker, J.W., Dolton, G.L., 1997. Ranking of the world's oil and gas provinces by known petroleum volumes. USGS Open-File Report 97-463. doi:10.3133/ofr97463 | VW |
| Johansson2018 | Johansson, L. et al., 2018 (LIP polygons; V1 PRV table). | V1 |
| Exon | "Exon" as named in the research brief for the USGS provinces: no matching work could be identified in this session. Not cited for any claim. | ND |
| NPS | National Park Service, Yellowstone "Hydrothermal Features" page, as read by V1 (more than 10,000 features, more than 500 geysers). | V1 |

### 8.8 V1 archive documents consulted (not literature)

`v1.0-archive:docs/science/folds-faults-intrusions.md`, `rock-and-metamorphism.md`, `strata.md`, `deposits.md`, `provinces.md`, `geothermal-features.md`, `docs/research/notes/ore_genesis_modeling.md`; `data/earthlike/deposits.json`, `rocks.json`, `usgs/*.json`; `crates/deeptime-noddy/src/lib.rs`, `windowed.rs`; `docs/ARCHITECTURE.md`.
