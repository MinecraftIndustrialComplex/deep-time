# 02. Elastic flexure, isostasy, sea level and hypsometry (Deep Time V2 science specification)

Status: research specification, written 2026-11-29 (PT), Deep Physics Research Agent #2.
Scope: `deeptime-core` surface/lithosphere coupling on the unified gnomonic cubed-sphere mesh
(`docs/ARCHITECTURE.md` section 2: `N = 24..128` per face, 6 faces, quasi-uniform cell areas).
No Rust source was edited. Everything labelled "measured here" was computed in a throw-away NumPy
proxy (flat periodic plate, see section 2.7) and must be re-proven in Rust before it is relied on.

Citation tags (every reference in section 6 carries one):

- `verified-web`: the DOI or URL was resolved through Crossref or a web search in this session and
  the title, first author and year matched. A number quoted from such a paper was read in the
  abstract or a web snippet unless the text says otherwise.
- `from-v1-bib`: cited by the V1 documents (`v1.0-archive:docs/science/*.md`), which marked its own
  verification level in its ledger; not re-checked here. Treat the numbers as V1's.
- `needs-doi-check`: believed to exist but no DOI or page was confirmed. No DOI is given for these,
  on purpose. Do not hard-code a constant that rests only on such a reference.

Where this document's own derivation or measurement is the source, the text says "derived here" or
"measured here".

---

## Reading guide: the ten decisions this page makes

1. **Elevation is never an independent state.** `h = h_A(ledger) + F`, where `h_A` is the local
   (Airy) isostatic elevation of the column computed from the single mass ledger and `F` is the
   plate's held offset, owned only by the flexure module (section 3.1). This removes the whole
   class of V1 double-loading faults (ISO-088, ISO-091, ISO-096, ISO-125).
2. **The flexure is a screened-biharmonic filter of the Airy change of one step**, solved
   incrementally: `A dh = K dh_A`, `A = D_op + K`, `K = (rho_m - rho_infill) g` (section 2.3).
   Equivalent to V1's incremental load solve, but with no separate load bookkeeping to get wrong.
3. **Use the tensor (energy) form of the plate operator, not `div(div(D grad^2 w))` written as a
   scalar.** Measured here: at a 9:1 Te step the scalar form gives 2.1 times the peak deflection of
   the tensor form and does not converge with resolution (section 2.2, 2.7).
4. **Discretise the plate energy, not the PDE.** `A = H^T diag(a_i D_i) H + diag(a_i K_i)` with a
   least-squares Hessian `H` on the 8-neighbour stencil is symmetric positive definite on any mesh,
   treats cube seams and the eight 3-fold corners with no special cases, and satisfies the discrete
   force balance `sum a_i K_i dh_i = sum a_i K_i dh_A,i` exactly (section 2.4). To be validated.
5. **Solver: CG preconditioned by one geometric multigrid V-cycle** (Galerkin coarse operators, cubic
   tensor-product prolongation, Chebyshev smoother). Measured here on a flat proxy: 4 to 21
   iterations from `N = 64` to `256` at Te contrasts up to 40:1, where plain CG needs 52 to 898
   (section 2.7). Nothing cubed-sphere-specific has been measured yet.
6. **Resolution honesty.** At `N = 64` (cell about 144 km) every plate younger than about 100 Myr
   (Te below 30 km, alpha below 70 km, alpha/h below 0.5) is Airy-dominated: a single-cell load is
   reduced by the plate only to about 0.6 of its Airy response or less (`1/(1+16(alpha/h)^4)`, derived
   here). Flexural moats around volcanic islands are unresolved and need a sub-grid Green's-function
   correction (section 2.6).
7. **Sea level is the root of the global-volume equation**, solved on the post-flexure surface with a
   3 to 5 step fixed-point for hydro-isostasy; water that fills deflection space is infill (it is in
   `K`), never an external load (section 2.8, 3.3).
8. **Ice counts above flotation only**; V1's 66 m of grounded Antarctic ice-equivalent was about 7 m
   too high (section 2.9).
9. **Hypsometry is an output, not a tuned input.** Targets M1 to M6 in section 4 are validation
   gates; the Airy freeboard check in section 4.3 shows how little crustal density slack there is
   (30 kg/m^3 of crust density is 320 m of continental height).
10. **Plate stiffness has memory.** Cooling plates keep the shape they were loaded in; weakening
    plates release only the load share they held (V1 ISO-056). A total-state re-solve with the
    current Te is wrong in both directions (section 2.5, 5).

---

## 1. Scope and physical role

### 1.1 What the flexure module has to deliver to the rest of Deep Time

| Consumer | Needs from this module | Why it matters physically |
|---|---|---|
| Foreland basins (MVT, petroleum) | Subsidence field and rate (m/Myr), depocentre width 100 to 300 km, fill 2 to 8 km, forebulge position, peripheral unconformity | Burial and maturation of source rock; topography-driven basinal brine flow that moves metals and hydrocarbons toward the forebulge and craton margin |
| Volcanic island and seamount loads | Moat and arch around an edifice, edifice sinking history | Flexural moats trap sediment and carbonate; edifice subsidence drives atoll and guyot formation |
| Orogen-craton boundary | Te field with a composite stiff plate under a belt | Without it the load floats where it stands and no foredeep forms (V1 failure, section 5) |
| Surface processes (`surface.rs`) | Elevation `h = h_A + F`, `dh` per step | Erosion rebound, drainage, lake and marine accommodation |
| Climate and ice | Bed elevation under ice, ice load response | Glacial isostatic adjustment: bed depression of about one third of the ice thickness at equilibrium |
| Sea level | Ocean basin shape after hydro- and sediment-isostasy | Ocean volume capacity; the open-sea mask |
| Hypsometry gate | Bimodal land/sea distribution | Continents sit at about +0.25 km, ocean floor at about -4 to -5 km because crust is about 0.86 of mantle density (section 4.3) |

### 1.2 Foreland basins and the MVT / petroleum link

A thrust belt is a surface load on the end of the plate that is under-thrust beneath it. The plate
bends down into a foredeep in front of the load and up into a forebulge beyond. DeCelles and Giles
(1996) summarise Earth's forelands as foredeeps 100 to 300 km wide holding 2 to 8 km of fill,
forebulges 60 to 470 km wide, for flexural parameters of 26 to 150 km (rigidity 10^21 to
10^24 N m); these numbers are V1's reading of the full text (`from-v1-bib`, page numbers 110, 111).
Beaumont (1981) and Flemings and Jordan (1989, 1990) model the same basins on a plate continuous
under the orogen, with the basin fill itself a load that deepens the basin; Lyon-Caen and Molnar
(1983) fit the Ganges foreland with the Indian plate bent under the Himalaya (rigidity about
0.7e25 N m per V1, `from-v1-bib`).

The mineral and energy link (why this belongs in the physics, not just the picture):

- Topography-driven regional flow expelled from foreland basins and orogens is the leading
  explanation for Mississippi Valley-type (MVT) lead-zinc districts on platform carbonates at
  craton margins: Garven (1985) for Pine Point, Bethke and Marshak (1990) for brine migration
  across North America, Leach et al. (2001) for the age-dating and geological-time distribution.
  Deep Time's deposit module therefore needs, per basin: the time the foredeep was active, the
  forebulge position through time, the sediment thickness and the maximum burial depth and
  temperature (the last two are `deposits` outputs, but they need the correct subsidence).
- Hydrocarbon source-rock maturity scales with burial depth and time; a basin that bends 4 km
  instead of 40 m (V1 base runs: foredeep 17 to 134 m deep, 0 to 36 km wide) has no maturation.

### 1.3 Volcanic island moats

A volcanic edifice on old oceanic plate loads it, producing a moat of depth tens to a few hundred
metres, a flexural arch beyond, and long-term sinking of the edifice (Watts 1978; Watts and ten
Brink 1989 for Hawaii; V1 quotes about 5 km of sinking under Oahu via Bianco et al. 2005,
`from-v1-bib`, secondary). The Hawaiian Te is of order tens of km (Watts and ten Brink 1989); the
exact value must be read from the paper before use (`needs-doi-check` for the number, the paper
itself is `verified-web`). For a point load, the response is the Kelvin-function solution of
section 2.6, which is the sub-grid correction recommended for `N <= 128`.

### 1.4 True bimodal hypsometry

Earth's land and sea-floor elevation distribution has two modes because continental crust (about
36 km thick, mean density about 2.8 Mg/m^3) floats at about +0.25 km while old ocean floor (7 km of
2.9 Mg/m^3 crust under about 5.6 km of water) sits at about -5 km. Cogley (1984) reports a modal
height near 250 m for most large continents (abstract, `verified-web`); ETOPO1 gives mean land
elevation about 797 m and mean ocean depth 3,682 m (section 4). The bimodality is the isostatic
density contrast plus erosion and sedimentation near sea level; it is not something to "paint".
Section 4.3 reproduces it from first principles (derived here).

---

## 2. Exact governing equations (SI) and the factorised, multigrid-friendly solve

### 2.1 Notation and units

| Symbol | Meaning | Unit |
|---|---|---|
| `w` | plate deflection, positive down | m |
| `h` | surface elevation relative to the geoid datum, positive up | m |
| `h_A` | local (Airy) isostatic elevation of the column | m |
| `F` | plate-held offset `h - h_A` (positive: plate holds the ground above Airy) | m |
| `q` | external load per area, positive down | Pa |
| `D` | flexural rigidity `E Te^3 / (12 (1 - nu^2))` | N m |
| `Te` | effective elastic thickness | m |
| `E, nu` | Young's modulus, Poisson's ratio | Pa, 1 |
| `K` | restoring pressure per metre `(rho_m - rho_infill) g` | Pa/m |
| `rho_infill` | density of the fluid that fills the deflection: air 0, sea or lake water `rho_w`, ice `rho_i` (not used for grounded ice, see 3.3) | kg/m^3 |
| `alpha` | line-load flexural parameter `(4 D / K)^(1/4)` | m |
| `l` | axisymmetric flexural length `(D / K)^(1/4) = alpha / sqrt 2` | m |
| `a_i` | cell area (exact Girard excess, per `docs/ARCHITECTURE.md`) | m^2 |
| `S` | global sea level (geoid-referenced, step output) | m |

Two flexural-length conventions are in use in the literature and in V1: `alpha = (4D/K)^(1/4)` for
line loads (Turcotte and Schubert 2014; Watts 2001) and `l = (D/K)^(1/4)` for point loads (Wickert
2016, Brotchie and Silvester 1969). They differ by `sqrt 2`. Always name which one is meant.

### 2.2 Thin-plate equation, with the terms V1 dropped

Kirchhoff-Love bending of a thin elastic plate on a fluid foundation, with moment tensor
`M_ij = -D [ (1 - nu) d_i d_j w + nu delta_ij lap w ]`, is

    d_i d_j M_ij ... written for the load:   d_i d_j { D [ (1 - nu) d_i d_j w + nu delta_ij lap w ] } + K w = q        (E1)

which expands for spatially varying `D` (derived here; identical to Wickert 2016 and Garcia et al.
2015) to

    lap(D lap w) - (1 - nu) [ D_xx w_yy + D_yy w_xx - 2 D_xy w_xy ] + K w = q                                          (E2)

For constant `D`, (E2) is `D lap^2 w + K w = q`. The bracket is the Gaussian-curvature coupling; it
integrates to a boundary term only when `D` is constant, so it **cannot be dropped where Te varies**.
The task shorthand `div(div(D grad^2 w))` is the first term of (E2) only. V1 left the bracket out
(V1 flexure.md "Simplifications and limits": "the plate equation's extra terms for varying
rigidity are left out", ISO-040). The scalar-only form is the Euler-Lagrange equation of
`1/2 int D (lap w)^2`, i.e. of the Poisson-ratio-one plate; across a Te step it enforces continuity
of `D lap w` instead of continuity of the normal moment `D (w_nn + nu w_tt)`.

Measured here (section 2.7): a 100 km-radius, 3 km-of-rock disk load 120 km from a Te step.

| Te inside / outside (km) | D ratio | peak `w`, tensor form | peak `w`, scalar form | scalar / tensor |
|---|---|---|---|---|
| 90 / 10 | 729 | 1,033 m (20 km cells), 1,037 m (10 km cells): converges | 1,436 m (40 km), 2,138 m (20 km): grows with resolution | 2.07 |
| 90 / 40 | 11 | 896 m | 887 m | 0.99 |
| 50 / 25 | 8 | 1,723 m | 1,687 m | 0.98 |

Interpretation: for smooth or moderate (2:1 in Te) transitions the scalar form is within a few per
cent; at sharp craton/ocean, belt/craton and plate-break contrasts (all present in V2) it is wrong by
a factor of two and mesh-dependent. V1's Te field is exactly that sharp (5 km floor beside 80 km
craton, ISO-052, ISO-055), so V1's foreland and boundary behaviour was partly an operator artefact.

Axial (in-plane) force `N` adds `- d_i (N d_i w)`; it is omitted here as in V1 (second-order for
foreland loading; revisit for lithospheric folding, Cloetingh et al. 1999 `verified-web` in
section 6).

### 2.3 The recommended form: an incremental screened-biharmonic filter of the Airy change

Local isostasy is the `D = 0` limit: `K w_A = q`, so `h_A` is the elevation that a floating column
would take (Airy; Pratt and Airy 1855). For any `D` the plate satisfies (E1) with `q = K w_A`
(`w_A` the Airy sinking; this is the definition of the load, so every mass in the column enters
once, through the Airy function). Writing everything as elevation (`h = h_ref - w`, `h_A = h_ref -
w_A`; constants drop out because `D_op` annihilates constants):

    ( D_op + K ) h = K h_A                         total form          (E3)
    ( D_op + K ) dh = K dh_A                        incremental form    (E4)
    dF = dh - dh_A = - ( D_op + K )^-1 D_op dh_A                         (E5)

`D_op` is the (self-adjoint, positive semi-definite) bending operator of (E1) without `K`. (E3) says
**the elevation is a low-pass filter of the Airy elevation**, with cut-off set by `alpha` field by
field. Properties (all follow from the algebra; the tests in section 5.3 make them executable):

- `D_op = 0` gives `dh = dh_A` exactly, bit for bit (V1 requirement "Te set to nothing gives
  exactly the local floating").
- `A = D_op + K` is SPD for any `K > 0`. `K` is bounded below by `rho_m - max(rho_infill)`; with
  sediment infill 2,500 kg/m^3 and `rho_m = 3,300` that is 800 kg/m^3, so no near-singular
  fantasy-planet case unless the user sets `rho_infill` close to `rho_m`.
- Force balance on a closed surface: the sum over all cells of `a_i (D_op dh)_i` is zero (divergence
  theorem; discretely, see 2.4), so `sum a_i K_i dh_i = sum a_i K_i dh_A,i`. The filter neither
  creates nor destroys net isostatic load.
- Solve `A dh = K dh_A`, not (E5): the right side of (E3/E4) is smooth, whereas (E5) differentiates
  the cell-scale noise of `dh_A` four times.
- The plate "remembers" its stiffness (section 2.5) because (E4) is applied to the **increment**
  `dh_A` with the Te of the step, not to the total elevation.

Relation to V1: V1's "load" `Q` and its sinking `w` are `K w_A` and `w`; the "ground moves by the
difference between that sinking and the sinking already built into it" is (E5). The incremental
filter is the same algorithm with the Airy function as the only place where masses are summed.

Computing `h_A` (the Archimedes bookkeeping lives here and only here). With `z` up, compensation
depth `-z_c`, a reference column of mass `M_0` per area (set once so that the present-day ocean
floor reproduces the target ridge-to-abyss depths), solid column mass `M_s = sum rho_i t_i`
(crust, sediment at compacted bulk density, lithospheric thermal anomaly as an equivalent mass
`M_th(age)`) with thickness `T_s`, grounded ice mass `M_ice`, sea level `S`:

    dry (h_A >= S):    h_A = ( M_0' - M_s - M_ice + rho_m T_s ) / rho_m
    wet (h_A <  S):    h_A = ( M_0' - M_s + rho_m T_s - rho_w S ) / ( rho_m - rho_w )         (E6)
    M_0' = M_0 - rho_m z_c ;  pick the branch consistent with its own `h_A` vs `S` (monotone, the two
    branches coincide at h_A = S).

(E6) is derived here; it reproduces V1's `k_a`, `k_w` forms. The thermal density anomaly of oceanic
lithosphere enters `M_th`; with `M_th(age)` chosen so that `h_A` under water equals the Stein and
Stein (1992) age-depth curve, **that depth is already a depth under water** (section 3.2, rule R4).

### 2.4 Discretisation on the cubed sphere

Geometry (ARCHITECTURE section 2): equiangular gnomonic, `X = tan(xi)`, `Y = tan(eta)`,
`delta^2 = 1 + X^2 + Y^2`. Metric (Ronchi et al. 1996; Rancic et al. 1996; Putman and Lin 2007):

    g_ij = R^2 / ( delta^4 cos^2 xi cos^2 eta ) [[ 1 + X^2, -X Y ], [ -X Y, 1 + Y^2 ]]
    sqrt(g) = R^2 (1 + X^2)(1 + Y^2) / delta^3

Face centre `sqrt(g) = R^2`; face corner (`xi = eta = pi/4`) `sqrt(g) = 4 R^2 / 3^1.5 = 0.770 R^2`:
cell area varies by a factor 1.299 (derived here), linear size by 1.14. Coordinate lines meet at
60/120 degrees in the corners, so the metric is non-orthogonal there and plain 5-point
differencing of the Laplacian is inconsistent at O(1) near cube corners. Each of the eight cube
vertices has three faces meeting (3-fold point, 7 neighbours instead of 8 in 8-neighbour adjacency).

Curvature correction to the plate operator on a sphere of radius `R` (Gaussian curvature `1/R^2`):
for constant `D`, `nabla_i nabla_j nabla^i nabla^j w = lap^2 w + R^-2 lap w` (Ricci identity,
derived here), so the correction is relative order `(alpha/R)^2`: with `alpha <= 170 km` that is
7e-4, negligible. The larger spherical effect is the membrane (stretching) stiffness of the shell:
for long wavelengths it adds `k_mem = 2 E Te / ((1 - nu) R^2)` to `K` (derived here from uniform
radial strain of a thin spherical shell; compare Turcotte et al. 1981 and Beuthe 2008 for the full
shell theory). Numbers (derived here, E = 70 GPa, nu = 0.25):

| Te | `k_mem` | `k_mem / (2270 g)` for sea-floor infill |
|---|---|---|
| 10 km | 46 Pa/m | 0.2 % |
| 50 km | 230 Pa/m | 1.0 % |
| 90 km | 414 Pa/m | 1.9 % |

So a flat-plate-with-exact-metric solve is accurate to a few per cent for features smaller than
about 1,000 km, as the local-flat approximation suggests (`alpha/R <= 0.027`). Ice-sheet-scale
(multi-thousand-km) loads on thick cratons start to feel membrane support; Beuthe (2008) gives the
variable-thickness spherical-shell equations if that regime is ever needed.

**Recommended discretisation: minimise the discrete plate energy.**

    E[w] = 1/2 sum_i a_i D_i [ (1 - nu) |H_i w|^2_F + nu ( tr H_i w )^2 ] + 1/2 sum_i a_i K_i w_i^2
    A    = H^T diag( a_i D_i ) C H + diag( a_i K_i )                   (C encodes the (1 - nu), nu weights)

where `H_i` maps the cell and its 8 neighbours to the 2x2 Hessian of `w` in the cell's tangent
plane. Take `H_i` from a distance-weighted least-squares quadratic fit (6 coefficients from 9
points, 8 at a 3-fold vertex): it reproduces all quadratics exactly, so it is consistent; it treats
cube seams and the eight vertices with the same code as the face interior (no halo exchange
special cases, no corner ghost values). Consequences (design claims, to be validated, section 5.3):

- `A` is SPD by construction on any mesh and any `D >= 0`, for any metric and any rate of Te change.
  There is no analogue of the V1 sphere-metric solve that diverged at the poles (V1 ISO-127).
- `H` annihilates constants, so `1^T H^T W H w = 0`: the exact discrete force balance (I2 in
  section 3.4) holds to solver tolerance.
- Te jumps are handled with `D` at cell centres and no flux averaging; the tensor energy converges
  across a 729:1 `D` jump (measured here with the 5-point periodic equivalent, section 2.2 table).
- Resolution limit: a load narrower than one cell is carried by the Airy term only. The discrete
  single-cell response factor is `1 / (1 + 16 (alpha/h)^4)` (5-point stencil symbol at Nyquist
  `8/h^2`, derived here), so for `alpha/h < 0.25` the cell is Airy to better than 10 per cent.

An alternative that also gives exact symmetric operators is a finite-volume, panel-local `(xi, eta)`
stencil with a halo of width 2 (13-point biharmonic) and the covariant tensor terms from the exact
metric (Putman and Lin 2007 style). It needs special handling of the vertex and halo ordering; the
energy-form stencil does not. Either way the cell areas must be the exact `a_i`, never `h^2`.

### 2.5 Memory of stiffness: stiffening, weakening, yield, plate boundaries

The plate carries `F` (and its log-Te) with its crust; each step solves (E4) with this step's `D`.
Rules (all but the last two are V1 lessons, section 5):

- **Stiffening is stress-free.** Cooling (oceanic age, thermal recovery of orogens) raises `D` for the
  next increment only. A 2 Myr step must not re-flex old topography (Watts 1978 principle: a load
  records the strength at loading time; `from-v1-bib` for V1's wording, ISO-056).
- **Weakening releases a share of the held load, not the bending moment.** Where `D` falls to `r D`,
  the plate lets go of `(1 - r)` of the load it held away from local isostasy, never beyond local
  isostasy; V1 released moments and produced 17 km spikes along polar plate boundaries before this
  was fixed (V1 "The polar holes", ISO-056, ISO-075). In the filter formulation: after the step's
  increment, `F <- F (r)` (to the limit `F -> 0` as `r -> 0`), applied cell-wise to the held offset
  and then smoothed once by (E4) with the new `D`. Carry `ln D`, interpolate `ln D`.
- **Thermal pace.** Real plates warm with time constant `tau = a^2 / (pi^2 kappa)`, 62.8 Myr for a
  125 km plate (McKenzie 1978, via V1 ISO-099, `from-v1-bib`); backarc lithosphere re-equilibrates
  in 10 to 15 Myr (Currie and Hyndman 2006; Currie et al. 2008). V1 built an `e^(-dt/tau)` pace but
  left it off by default because the pool measure gave larger one-step falls and more closed basins
  (not traced). Treat as unresolved (section 5, T15).
- **Yield.** An elastic plate carries unbounded stress; real plates yield (Watts and Burov 2003;
  Hunter and Watts 2016, up to 900 MPa elastic versus real strength). V1 bounded the held load by the
  largest free-air anomaly: `sigma_max = Delta g_max / (2 pi G)` with `Delta g_max = 380 mGal`
  (Puerto Rico Trench, ten Brink et al. 2004, `from-v1-bib`) giving `9.06e6 kg/m^2`, i.e. 2.75 km
  of mantle held from local isostasy on land and 3.99 km under water (V1 ISO-120, "the form is the
  agent's"). Keep as a numerical safety bound with a counter, not as a clamp, and still prefer a
  proper yield-envelope Te (Burov and Diament 1995; Watts and Burov 2003) when thermal structure
  exists. 300 mGal (Hawaii) is the better-sourced strength-only figure (V1 open question).
- **Plate boundaries.** V1 set every boundary cell to the lowest Te (5 km), blurred, with kept share
  `1 - 2.5 blur`; the polar rows then released tens of km. For V2 distinguish boundary kinds:
  divergent and transform edges are free edges (reduced Te over one cell, no blur); a convergent
  margin has a continuous subducting plate and a free overriding-plate edge; a collision belt stands
  on the end of the incoming plate (section 2.10).

### 2.6 Analytic solutions for acceptance tests and sub-grid loads

Infinite plate on fluid, line load `V` (force per length) at `x = 0` (Turcotte and Schubert 2014;
Hetenyi 1946 is `needs-doi-check`):

    w(x) = ( V alpha^3 / (8 D) ) exp(-x/alpha) [ cos(x/alpha) + sin(x/alpha) ],  alpha = (4D/K)^(1/4)
    first zero at x = 3 pi alpha / 4;  forebulge crest at x = pi alpha, height exp(-pi) = 4.32 % of w(0)

so the forebulge crest sits at 4/3 of the distance to the first zero crossing (derived here).

Point load `P` on an infinite plate (Brotchie and Silvester 1969; Wickert 2016):

    w(r) = ( P l^2 / (2 pi D) ) kei(r / l),   l = (D/K)^(1/4),   w(0) = P l^2 / (8 D)

Use these three ways: (a) unit tests on the sphere at small `alpha/R`, (b) sub-grid correction for a
volcanic edifice smaller than one cell: add `w_kei(r) - w_Airy_cell` at neighbouring cells,
conserving total force (the Kelvin response integrates to `P / K`), (c) validation of the
foreland geometry (foredeep width `3 pi alpha / 4`, bulge at `pi alpha`). The V1 unit tests used
these formulas and reached 1 %, 2 % and 0.3 % on width, depth and bulge (V1 flexure.md "Earth
against the mod").

Flexural wavelength table (derived here, `E = 70 GPa`, `nu = 0.25`, `g = 9.81`; `alpha` in km for
three infills):

| Te (km) | D (N m) | alpha, air (3300) | alpha, water (2270) | alpha, sediment (1000) |
|---|---|---|---|---|
| 5 | 7.8e20 | 18 | 19 | 24 |
| 10 | 6.2e21 | 30 | 33 | 40 |
| 15 | 2.1e22 | 40 | 44 | 54 |
| 25 | 9.7e22 | 59 | 65 | 79 |
| 40 | 4.0e23 | 84 | 92 | 113 |
| 50 | 7.8e23 | 99 | 109 | 133 |
| 70 | 2.1e24 | 127 | 140 | 172 |
| 90 | 4.5e24 | 154 | 169 | 207 |

Rigidity and Te are linked through `E` and `nu`. Watts (2001) and most of the Te literature use
`E = 1e11 Pa`, `nu = 0.25` (from memory of the convention; `needs-doi-check` for the table), while
V1 used `E = 70 GPa` (Turcotte and Schubert). For a fixed fitted `D` this changes `Te` by 12 %,
and for a fixed Te it changes `alpha` by 8.5 % (derived here). Choose one convention, quote it in
the Te table, and never mix fitted-D and fitted-Te values.

### 2.7 Factorising the biharmonic for multigrid: what to use, and measured iteration counts

Three formulations:

1. **Direct, energy form (recommended)**: `A = D_op + K` as in 2.4. SPD. Solve by CG with a
   multigrid preconditioner.
2. **Coupled second-order system** (Smith 1968; Ehrlich 1971; Ciarlet and Raviart 1974). With
   `M = -D lap w`:

       M + D lap w = 0                    -lap M + K w = q

   Each equation is second order and amenable to standard multigrid, but the pair is indefinite
   (saddle-like) and the scalar split inherits the problem of 2.2: **it is exact for constant `D`
   (or `nu = 1`) only**. Across a Te step `M` is not the right continuous variable; the correct
   mixed form carries the whole moment tensor (the Hellan-Herrmann-Johnson method, `needs-doi-check`).
   Use it for (a) uniform-Te subproblems, (b) the preconditioner, (c) the Airy limit.
3. **Dual (Schur) form for `D -> 0`**: eliminate `w = (q + lap M) / K` to get
   `(1/D + lap K^-1 lap) M = -lap(q/K)`, SPD for `D > 0`, and tends to `M = 0, w = q/K` (Airy) as
   `D -> 0` without any division by zero in `D`. Valid only for the scalar split (constant `D`).

Measured here (the proxy, not the cubed sphere): 2-D periodic plate, side 10,008 km, tensor-energy
5-point-Hessian operator, `E = 70 GPa`, `nu = 0.25`, `K = 2270 g`, relative residual 1e-8, random
right side. The face is a flat periodic patch of side one face edge (10,008 km) with `n x n` cells,
which models a cube face without seams. "mg-bilin" and "mg-cubic" are one V(3,3)-Chebyshev cycle
(degree 3, range [0.25, 1] of the Jacobi-scaled `lambda_max`) as CG preconditioner, Galerkin
coarse operators, coarsest grid 16 x 16 solved directly; "fft(Te_gm)" is V1's strategy (exact
uniform-rigidity FFT inverse at the geometric-mean Te).

Mixed Te field (blocks of 8 to 90 km, `alpha` 28 to 169 km):

| N per face | h (km) | alpha_max / h | plain CG | Jacobi-CG | FFT(Te_gm)-CG | MG-bilinear | MG-cubic |
|---|---|---|---|---|---|---|---|
| 32 | 313 | 0.54 | 9 | 9 | 9 | 3 | 3 |
| 64 | 156 | 1.08 | 30 | 29 | 30 | 5 | 4 |
| 128 | 78 | 2.16 | 141 | 133 | 148 | 10 | 9 |
| 256 | 39 | 4.32 | 586 | 517 | 380 | 14 | 12 |

Harder contrast (blocks 3 to 120 km, `alpha` 13 to 210 km, D ratio 64,000):

| N per face | plain CG | Jacobi-CG | FFT(Te_gm)-CG | MG-bilinear | MG-cubic |
|---|---|---|---|---|---|
| 64 | 52 | 50 | 52 | 6 | 6 |
| 128 | 221 | 208 | 245 | 12 | 11 |
| 256 | 898 | 813 | 959 | 21 | 18 |

Uniform Te = 90 km (the FFT preconditioner is the exact inverse here, 9 iterations at any `N`):
plain CG 35 / 139 / 549 at `N = 64 / 128 / 256`, MG-cubic 5 / 8 / 8. Uniform Te = 10 km: plain CG
4 / 7 / 22.

Reading the numbers:

- Plain CG iterations grow as `about 30 (alpha_max/h)^2` (35, 139, 549 for `alpha/h` 1.08, 2.16,
  4.32): `kappa(A) ~ 1 + 16 (alpha/h)^4`. At `N = 64` and `128` this is merely 30 to 220 iterations;
  the Airy-dominated regime makes unpreconditioned CG tolerable at the shipped resolutions. Do not
  over-engineer the solver for `N <= 64`; do it for headroom (`N = 256`) and for variable `D`.
- The V1-style single uniform-rigidity FFT preconditioner is **not robust to variable Te**: it is
  the exact inverse for uniform Te (9 iterations) and does nothing useful at mixed Te (30 to 959
  iterations, same as no preconditioner). V1 measured the consequence on the sphere (ISO-127: 60
  iterations unconverged, residual 1.5 to 8 km of mantle at the poles).
- MG with Galerkin coarse operators converges in 3 to 21 iterations, growing slowly with contrast
  and resolution. Cubic prolongation is slightly better than bilinear (bilinear satisfies
  `m_P + m_R = 4`, not above `2m = 4`; the order condition for a fourth-order operator is marginal)
  but both work in this proxy. The slow growth (3 to 21) is not yet understood; candidates are the
  fixed coarsest grid (16 x 16) and the Chebyshev bounds. Re-measure with the real stencil.
- A cheap robust fallback for the tensor operator is **scalar-form LU as a preconditioner**: CG on
  the tensor operator with the (direct-solved) scalar `lap(D lap)` operator as preconditioner took 76,
  18, 15 iterations for Te steps 90:10, 90:40, 50:25 at 20 km cells (plain: 2240, 2147, 886).
  The scalar operator is spectrally close to the tensor one (the tensor form adds the bracket of
  E2), so it is a good preconditioner even where it is a bad solver. Useful if a mixed-form solver
  already exists.
- Relative residual 1e-8 is a CG stopping criterion on the proxy; the real solve should stop on the
  physical quantity (`max |dh_residual| < 1 cm`) because a small relative residual on a 4th-order
  operator can still leave metres of mantle-equivalent load (V1 ISO-127 trace: a centimetre error in
  deflection at the polar rows was kilometres of load).

Cost estimate (estimate, not measured in Rust): `N = 128` is 98,304 unknowns, 13-point stencil,
`about 10` PCG iterations, each one V-cycle of `about 3` fine-grid smoother sweeps plus the
matrix-vector products: low tens of milliseconds on one core. Compare V1's ISO-058 "solves on L1
coarsened by a power of two" to keep the solve at about 45 km.

Scripts: the proxy lived in `/tmp` (scratch, not committed). The design to reproduce it is
exactly the sentence above plus `A = (1 - nu)(Gxx^T D Gxx + Gyy^T D Gyy + 2 Gxy^T D Gxy) +
nu (G^T D G) + K`, with `G` the periodic 3-point second-difference and central mixed difference
operators.

### 2.8 Sea level: exact global water conservation and the hydro-isostatic loop

Let the planet hold a fixed water inventory `W_tot` (volume of liquid water equivalent).

    V_ocean = W_tot - V_ice,w - V_lakes - V_ground  (- V_atm, V_mantle exchange)                 (E7)
    V_ice,w = (rho_i / rho_w) V_af                  (above-flotation ice, section 2.9)
    V_ocean(S) = sum_{c in open sea at S} (S - h_c(S))_+ a_c                                    (E8)

(E7) is closed only if mantle-water exchange (regassing at subduction, outgassing) is set to zero
or tracked explicitly; on Gyr timescales Earth's ocean mass is not strictly constant (the exchange
literature is large, `needs-doi-check`), so keep a parameter `dW/dt` defaulting to 0 and **report**
the closure error each step.

(E8) is monotone and piecewise linear in `S` when `h` is held fixed; V1 solved it exactly
(`fill_level`: sort cells by spill height, `V(S) = S A - B` per segment, one priority flood, two
sorts per step) with the surface's open-sea rule (connected body of at least `n/500` cells; closed
hollows below `S` stay dry until the sea tops their rim, ISO-086). Keep that, it is a good design.
V1's check: "the after runs hold Earth's water within one ramp step" and the census agrees with the
run's sea within -35 to +25 m.

**Hydro-isostasy** (Walcott 1972; Clark and Lingle 1979; Farrell and Clark 1976 for the full sea-level
equation): the water added over a floor loads it. For local isostasy (derived here): if the sea
surface rises by `s`, the floor sinks `w = rho_w s / (rho_m - rho_w) = 0.454 s` and the water column
thickens by `delta = s + w = s rho_m / (rho_m - rho_w) = 1.454 s`. Equivalently, a given added
water thickness `delta` raises the sea surface by only `(1 - rho_w/rho_m) delta = 0.688 delta` and
sinks the floor `0.312 delta`. This is the `rho_m / (rho_m - rho_w) = 1.454` factor of the backstripping
literature (Steckler and Watts 1978; Kominz et al. 1998: tectonic subsidence includes
`-Delta SL * rho_m / (rho_m - rho_w)`). With a stiff plate `w` is spread over `alpha`, so the net
sea-level effect is a bit weaker; the continents bend too (continental levering, Walcott 1972;
Mitrovica and Milne 2002 for syphoning).

Algorithm per step (the loop converges geometrically with ratio about `rho_w / rho_m * f_ocean = 0.22`):

    S_0 = S_prev
    repeat k = 1..5:
        h^(k) = h_A(S_k) + F_prev + filter( dh_A(S_k) )          # flexure with water at S_k
        S_{k+1} = solve (E8) for V_ocean on h^(k)                # exact fill-level
    until |S_{k+1} - S_k| < 1 cm

The water enters `h_A` only through the `rho_w S` term and the wet/dry branch of (E6); the floor
subsidence from added water is therefore generated by the filter with `K` using `rho_w` as infill.
It is not added as an external load; that would count it twice (section 3.3, R3).

What V1 learned from its own sea-level census (V1 sea-level.md, six-run ensemble): the sea at the end
of 1,000 Myr spanned -1,378 to +734 m, far beyond Earth's Phanerozoic range (about -100 to +250 m;
Muller et al. 2008, Miller et al. 2005; V1 ISO-087 `abstract-only`); the sea started 280 to 375 m
below the datum because GDH1 ocean floor over a steady-state age spread (mean 60 Myr, mean depth
4,844 m, confirmed here) makes basins that hold Earth's water about 230 m low, while Earth's real
basins are partly filled with sediment, plateaus and arcs; it rose with continental drowning and
sediment. Land share 0.29, continental crust under the sea 0.20 to 0.58 (Earth 0.19 to 0.25). The
volume law is right; the basins were wrong. Do not tune `W_tot` (V1 rightly kept 2,664 m, a layer
over the whole planet; coordinator decision 2026-10-21).

### 2.9 Land ice: conservation and glacial isostatic adjustment

Ice contributes to the water budget only through the ice **above flotation**:

    V_af = int [ H_i + (rho_w / rho_i) b ]_+  dA        for grounded ice (b < 0 below sea level)
    SLE  = (rho_i / rho_w) V_af / A_ocean               (rho_i = 917, rho_w = 1028, IPCC AR5 note)

Fretwell et al. (2013, Bedmap2): about 27e6 km^3 of Antarctic ice, 58 m sea-level potential (the
figure counts only above-flotation ice; abstract-level numbers confirmed by web search);
Morlighem et al. (2019) put Antarctica at 57.9 m; Greenland about 2.99e6 km^3, 7.4 m (Morlighem et
al. 2017, via V1 ISO-085; the 7.4 m is also reproduced here: `917/1028 * 2.99e6 / 361.84e6 =
7.37 m`); glaciers and ice caps about 0.3 m (Farinotti et al. 2019, value from memory, the paper
itself `verified-web`). A naive `(rho_i/rho_w) V / A_ocean` gives 65.4 m for 26.54e6 km^3 (derived
here), 7.4 m higher than the flotation-corrected 58 m: V1's ISO-085 layer of 2,664 m used the naive
form (V1's own reference includes "Antarctica 26.54e6 km^3 grounded", Fretwell 2013 numbers), so
V1's ice-water budget was biased by up to about 7 m of sea level, small against Phanerozoic
variability but a systematic error to remove in V2. Last Glacial Maximum: -134 m of eustatic sea
level at 29 to 21 ka with about 52e6 km^3 more grounded ice than today (Lambeck et al. 2014,
abstract, `verified-web`).

Ice load: grounded ice presses with `rho_i g H_i` on land and, under water, with
`rho_i g H_i - rho_w g (-b)` (the displaced water). Floating ice shelves are in hydrostatic balance
and do not load the plate. Using the Airy function, ice enters `M_ice` of (E6) (dry branch) and, when
the bed is below sea level, the wet branch with an effective infill; the practical rule is: **one
ice mass, entered once in `M_s` of (E6), with a wet-bed correction computed from the same `S`**.

Glacial isostatic adjustment (GIA) timescales and what the model must do:

- Mantle relaxation under Fennoscandia and Laurentide is of order 10^3 to 10^4 yr (Peltier 2004;
  Peltier et al. 2015; Whitehouse 2018 for the review). For `dt >= 1 Myr` use the **equilibrium**
  response: the filter (E4) with the elastic `Te` of the plate. There is nothing to simulate.
- For a sub-orbital "live dynamics" mode (V2 `PlanetDynamics`, ARCHITECTURE section 3.4), use ELRA:
  `d(w)/dt = (w_eq - w) / tau_a` with `tau_a` of order 3 kyr (Le Meur and Huybrechts 1996; the
  specific value must be read from the paper, `needs-doi-check`), where `w_eq` is the flexure
  solution of (E3). ELRA is a single-line extension of the same solve.
- Equilibrium depression under an ice sheet of thickness `H` with `rho_i = 917`: `rho_i H / rho_m
  = 0.28 H` for a wide sheet (derived here; V1 solves the finite-width case via the same plate).
- The self-gravitating sea-level equation (Farrell and Clark 1976; Mitrovica and Milne 2003; Kendall
  et al. 2005) makes sea level spatially non-uniform (near-field fall, far-field amplification of the
  order of tens of per cent, ice-sheet fingerprints `needs-doi-check` for the exact factor). Out of
  scope for V2; keep eustatic `S` global and document it as a limitation.

### 2.10 Foreland basins: boundary condition and stiffness

A belt loads the end of the incoming plate. Observations that fix the formulation (V1 flexure.md
"Foreland basins", `from-v1-bib`; Beaumont 1981; Flemings and Jordan 1989, 1990; Watts and Burov
2003; Hunter and Watts 2016):

- The incoming plate is continuous under the belt; the overriding plate behind the suture is a
  separate plate (a break lies behind the belt, not at the suture).
- The belt's local roots are young and weak (Te at the floor, so the load floats where it stands);
  the plate that carries it is old and strong. Use the composite
  `Te = ( Te_own^3 + Te_carrier^3 )^(1/3)` for decoupled layers (Burov and Diament 1995, p. 3915;
  welded layers add, their Eq. 15), `Te_carrier` from the carrying lithosphere's age, not floored as
  orogenic crust (V1 ISO-131).
- The foreland deflection is set by the load and the plate, not the plate's past. If the foreland's
  crust slides under a stationary belt while `F` is carried with the crust, the deflection goes into
  the front. Keep the belt's part of `F` in the belt's frame (V1 ISO-136: solve the belt's own
  increments apart, keep that deflection with the belt, move the rest with the crust, over
  `2 pi alpha_max` of the belt).
- Te values are broadly consistent: Himalayan foreland 80 to 90 km, Appalachians 50 to 60 km (Watts
  and Burov 2003 via V1), young Apennine and Taiwan forelands narrow (Watts and Burov 2003).
- Continental Te ranges and the open dispute (Section 4): thermally-controlled craton Te 70 to
  90 km (Burov and Diament 1995) versus spectral estimates of 20 to 30 km (McKenzie and Fairhead
  1997; McKenzie 2003; Kirby 2014 for a method review). The choice biases the foreland width by a
  factor of about 2 (`alpha ~ Te^(3/4)`). Pick a Te field and **document the method** (rheological
  or spectral) in the table; do not mix.

---

## 3. Load accounting and conservation invariants (the zero double-loading contract)

### 3.1 One ledger, one owner per channel; elevation is derived

State owned per cell (only the owner writes it):

| State | Owner | Notes |
|---|---|---|
| crust thickness by layer `t_c`, density `rho_c`, thermal age `age` | tectonics | the only source of crustal mass change |
| sediment thickness by lithology and porosity profile `t_sed, phi(z)` | surface | compaction changes `rho_b`, not mass of grains |
| volcanic edifice mass `M_volc` | volcanics | mass comes from below the plate (melt) so it is a new load |
| grounded ice mass `M_ice`, floating ice | climate | above-flotation accounting (2.9) |
| sea level `S`, lake levels `S_lake` | sea-level solver | one global `S`; lakes per basin (V1 ISO-126) |
| held offset `F` (and `ln Te`) | **flexure only** | advected with the plate; the only elevation-like state |

Derived, never stored as truth: `h = h_A(ledger, S) + F`. Tectonic "height rules" (clamps,
rate-limit holds, collapse, sheet spreading) must act on the ledger (thin the crust, move mass) and
not write `h`. Everything V1 ended up fixing in ISO-088, ISO-091, ISO-096 and ISO-125 was a path by
which the model wrote an elevation (or an offset) and the flexure then counted it again.

### 3.2 Rules (each is a bug V1 shipped and later fixed)

- **R1. Heights moved alone are not loads.** The relaxation of `h` toward `h_A + F`, rate-limit holds
  and clamps change no mass. They must not enter `dh_A`. (V1 ISO-091: "only crust is load"; the
  settling's feedback loop had gain above 1 on the stiffest plates and ended only at the 30 km
  ceiling; one run in 12 stopped by the guard.)
- **R2. A prescribed depth under water already has the water in it.** Ocean age-depth curves
  (Stein and Stein 1992), trench depth targets, and any plate model depth were fitted to soundings
  of floor under water. Entering them as `h_A` (through `M_th(age)`, 2.3) and then adding the water
  change as a load counts the water twice. V1: GDH1 sank 1.45 times (`rho_m/(rho_m-rho_w)`) too far
  until ISO-088 (2026-10-21); the trench rows still carried 2.6 km of the 2.8 km offset as water
  load until ISO-096 (2026-10-23). In the filter formulation this is automatic: `dh_A` is whatever
  the Airy function says, and the water term `rho_w S` is already in (E6).
- **R3. Water that fills deflection space is infill, not load.** A sea-level change `ds` loads the
  plate by `rho_w g ds` (the weight added to the sea surface), with restoring `(rho_m - rho_w) g`.
  The extra water that fills the sinking floor is `w` itself. Cells that newly flood (dry to wet)
  take the full water column `(S - h)_+` in the Airy branch change; cells that drain lose it.
- **R4. Sediments: net buoyant mass over the infill they displace.** Marine sediment adds
  `(1 - phi_bar)(rho_g - rho_w) t` per area (pore water is the sea's), land sediment adds
  `(1 - phi_bar) rho_g t` (pores are air, or water if below the water table). Compaction expels
  pore water and changes `phi_bar` but not the grain mass. With Athy's law `phi(z) = phi_0 exp(-c z)`
  (Sclater and Christie 1980; V1 used `phi_0 = 0.56`, `c = 0.39 / km`, grains 2,680 kg/m^3 from a
  pyBacktrack table at second hand) a saturated shale column has `rho_b = 2,300` to `2,500`. V1 used
  2,640 (land) and 2,301 (water) with `uncited` status (ISO-047).
- **R5. Erosion and deposition move mass between cells, not into the plate from nowhere.** Erosion
  of `dm` on land and deposition of `dm` at sea changes the ledger by `-dm` and `+dm` (grains); the
  net buoyant load differs because of the water displaced; the Airy function handles it. Net
  grain mass is exactly conserved (`sum a_i dM_grain,i = 0`), checked each step (I1).
- **R6. A crust thickened by tectonic shortening redistributes mass; the new root is part of the Airy
  state, not an extra root.** Count the added crust thickness `u/(1-k)` where `u` is the rise and
  `k = rho_c/rho_m` once, in the ledger; not once as "uplift" and again as "crust added" (V1 ISO-061,
  ISO-091, ISO-092).
- **R7. Offsets handed back to another module are state differences, never repeated increments.**
  V1 ISO-125 "held offsets": the surface held an offset over the plate model's height at gap and
  trench cells while the plate model read it back every step as an integrator; ridge samples rose
  10 to 16 km and trench floors went 11 to 15 km down. Single owner for `F`; the tectonic module
  only reads it, as a diagnostic, never adds it to its own `h`.
- **R8. No load for the isostatic root itself.** The root is `h_A`; a separate mass for it is double
  counting. This is the same as R1/R6 stated geometrically.
- **R9. Water by basin.** Water stands at the level of its own body: the open sea at `S`, a lake at
  its water-balance level, everything else dry (V1 ISO-126). A closed depression below `S` carries
  no water; the old rule `h <= S` loaded the Dead Sea, the Caspian and Qattara as if flooded.
- **R10. Mass in the crust is never created by a resampling.** Accretion at remesh or marker
  reseeding that changes crustal thickness is counted in the ledger as tectonics mass; resampling
  that only interpolates must conserve the mass integral (use conservative remap, not nearest).

### 3.3 Moving plates and the drift artefact

The V1 first build re-solved the whole load each step on a plate and a load that had both moved. The
interpolation error of the carried state acted as a force: kilometres per step along margins and the
polar rows ("the cell-scale zigzag and the polar stripes", V1 flexure.rs header). The fix (V1 ISO-068
"increments, not the whole load") is part of (E4): carry `F`, solve only `dh_A`.

Contract for the advection of `F` and `ln D` with the plates (design claims, tests in 5.3):

- Advect with a conservative semi-Lagrangian remap on the cubed sphere (flux form) or carry `F` on
  the Lagrangian markers of the plate model and project to cells by area-weighted average. Either is
  fine; the requirement is `sum a_i K_i F_i` conserved by the remap to rounding.
- New crust (ridges, gap floor, markers entering a cell) enters with `F = 0` and its own `Te` from
  age; it never inherits the nearest plate's `F` (V1 PLT-354: the gap floor carried the offset of the
  edge it was pulled from and sat 200 to 450 m too high until subduction).
- `ln D` is interpolated, not `D` (V1 ISO-075: linear `D` beside a stiff cell let a weak cell seem
  to weaken when it moved, and "released load that nothing had changed").
- A step with zero motion and zero `dh_A` must change nothing (test T7).

### 3.4 Conservation invariants (executable; section 5.3 has the tests)

| ID | Statement | Tolerance |
|---|---|---|
| I1 | Ledger closure: `sum a_i dM_c,i` over cells equals the sum of the owning module's declared mass change, per channel; erosion and deposition net to zero in grains | relative 1e-12 |
| I2 | Force balance: `sum a_i K_i dh_i = sum a_i K_i dh_A,i` (the filter conserves net isostatic load) | solver tolerance, `<= 1e-6` of `sum a_i K_i |dh_A,i|` |
| I3 | Water closure: `V_ocean + V_ice,w + V_lakes + V_ground = W_tot` after the sea-level solve and the hydro-isostasy loop | relative 1e-9 (report, do not hide) |
| I4 | `D_op = 0` returns `dh = dh_A` exactly | bit for bit |
| I5 | Ocean prescribed subsidence with no other change: `dh_floor` equals the age-depth increment (R2) | 1e-3 m |
| I6 | Equivariance: rotate the whole planet state by a cube symmetry (24 rotations) and solve; the result is the rotated result | `<= 1e-9` relative |
| I7 | Zero drift: advect with zero velocity N times; state unchanged | bit for bit |
| I8 | Offset bound: the count of cells with `|rho_m F|` above the yield bound is reported; never silently clamped | count in the step record |
| I9 | Guard: stop with an explicit error if any cell stands farther than 12 Earth reliefs (237 km) from sea level or is not finite (V1 ISO-072); never clamp | run stop |

---

## 4. Quantitative calibration table

### 4.1 Constants and where they come from

| Quantity | Value | Units | Source | Tag |
|---|---|---|---|---|
| `E` | 70e9 (V1) or 100e9 (Watts convention); choose and document | Pa | Turcotte and Schubert 2014; Watts 2001 | `verified-web` / `needs-doi-check` for the Watts table |
| `nu` | 0.25 | 1 | same | `verified-web` |
| `rho_m` (flexural mantle) | 3,300 | kg/m^3 | V1 ISO-043 `uncited`; V2 `planet.rs` default | `from-v1-bib` |
| `rho_w` | 1,025 (seawater, V2 `planet.rs`), 1,028 for ice-water conversion (IPCC AR5 note b), 1,030 (V1) | kg/m^3 | choose one for flexure; 1,028 for SLE | `from-v1-bib` |
| `rho_i` | 917 | kg/m^3 | IPCC AR5 Table 4.1 note b | `from-v1-bib` |
| crust densities | felsic 2,830, mafic 2,950 (V2 `planet.rs`); V1 used 2,650, 2,700, 2,800, 2,830 inconsistently | kg/m^3 | no citation | `needs-doi-check` |
| oceanic Te law | `Te = 2.7 sqrt(age Myr)` km (V1); isotherm form `Te = z_T(age)`, `z_T = 2 erfinv(T/Tm) sqrt(kappa t)` | km | Calmant et al. 1990 (V1); Watts and Zhong 2000; Watts 2001 | `verified-web` paper, coefficient `from-v1-bib` |
| oceanic Te, isotherm check | 300 C: 2.24, 450 C: 3.42, 600 C: 4.68 km/sqrt(Myr) (`kappa = 1e-6 m^2/s`, `Tm = 1350 C`); Calmant 2.7 corresponds to about 360 C | km/sqrt(Myr) | derived here (half-space) | derived |
| oceanic Te cap | 40 km | km | Watts and ten Brink 1989 (abstract-level, V1 ISO-049) | `from-v1-bib` |
| craton Te | 70 to 90 (thermal), 20 to 30 (spectral dispute) | km | Burov and Diament 1995; Audet and Burgmann 2011 (map, high Te in old provinces); Tesauro et al. 2012; McKenzie 2003 | `verified-web` |
| hot orogen, rift, arc Te | 10 to 25 (V1 floor 5) | km | Burov and Diament 1995; Watts and Burov 2003; Lu et al. 2024 (V1) | `verified-web` for the first two |
| continental Te from geotherm | `(h1^3 + (h2 - h_c)^3)^(1/3)` | km | Burov and Diament 1995 eq. 14; Watts and Burov 2003 eq. 3 (V1 ISO-137) | `from-v1-bib` |
| held-load bound | `Delta g_max = 380 mGal` gives `9.06e6 kg/m^2` | | ten Brink et al. 2004 (Puerto Rico Trench); Hawaii +300 mGal Watts et al. 2025 | `from-v1-bib` |
| thermal weakening time | `tau = 62.8` Myr (125 km plate) | Myr | McKenzie 1978 (V1 ISO-099) | `from-v1-bib` |
| GDH1 age-depth | `d = 2600 + 365 sqrt t` (t < 20 Myr); `d = 5651 - 2473 exp(-0.0278 t)` | m | Stein and Stein 1992 | `verified-web` paper; coefficients `from-v1-bib` (V1 marked cited-unverified) |
| steady-state age spread | `F(t) = 1 - (1 - t/t_m)^2`, `t_m = 180 Myr`, mean 60 Myr; Earth mean 64.2 Myr | Myr | Parsons 1982; Seton et al. 2020 | `verified-web` |
| mean GDH1 depth for that spread | 4,844 (`t_m = 180`), 4,728 (150), 4,908 (200), 4,576 (120) | m | derived here (integrated) | derived |
| forelands (Earth) | foredeep 100 to 300 km wide, 2 to 8 km fill; forebulge 60 to 470 km wide; `alpha` 26 to 150 km | | DeCelles and Giles 1996 (V1 read p. 110, 111) | `from-v1-bib` |
| Hawaii moat | moat up to a few hundred m (V1 test: 600 m held up, 480 m ring); sinking about 5 km under Oahu | | Watts and ten Brink 1989; Bianco et al. 2005 (V1, secondary) | `from-v1-bib` |
| Antarctic sea-level potential | 58 m, ice 27e6 km^3 | m | Fretwell et al. 2013 | `verified-web` |
| Antarctica (BedMachine) | 57.9 m | m | Morlighem et al. 2020 | `verified-web` (value via web snippet) |
| Greenland | 2.99e6 km^3, 7.4 m | | Morlighem et al. 2017 | `verified-web` paper, numbers via V1 |
| LGM | -134 m at 29 to 21 ka, +52e6 km^3 grounded ice | | Lambeck et al. 2014 | `verified-web` |
| Phanerozoic sea level | about -100 to +250 m against today | m | Muller et al. 2008 (Late Cretaceous about 170 m, 85 to 270), Miller et al. 2005 (about 100 +- 50 m) | `verified-web` papers; numbers abstract-level |
| ocean volume, area, mean depth | 1.3324e9 km^3, 361.84e6 km^2, 3,682.2 m | | Charette and Smith 2010 | `verified-web` |
| ETOPO1 ocean volume | 1.335e9 km^3 | km^3 | Eakins and Sharman 2010 | `verified-web` (secondary reproduction) |
| mean land elevation | 797 m (ETOPO1-era), 840 m and 871 m (older compilations) | m | Eakins and Sharman 2012 per a hypsometry paper; Harrison et al. 1983; web search | `verified-web` for existence; 797 m via secondary |
| flexural reduction factors | `rho_w/rho_m = 0.312`, `rho_m/(rho_m - rho_w) = 1.454`, `rho_w/(rho_m - rho_w) = 0.454` | | derived here | derived |

### 4.2 Hypsometry and calibration gates (M1 to M6; defined here, see note)

The task text names "M1 to M6 targets" but no M-table exists in the V2 docs (`docs/ARCHITECTURE.md`,
`docs/HANDOFF.md`) or in the V1 documents read. They are defined here from the literature; if an M-list
exists elsewhere, map it onto these.

| ID | Measure | Earth target | Gate | Source | Tag |
|---|---|---|---|---|---|
| M1 | Land fraction of the sphere | 0.29 (ETOPO1 land about 29 %; ocean 361.84e6 of 510.07e6 km^2) | 0.27 to 0.31 | Charette and Smith 2010; V1 HYP-001 | `verified-web` |
| M2 | Mean land elevation | 797 m (ETOPO1-era); 840 m older | 700 to 900 m | Eakins and Sharman; Cogley 1984 context | `verified-web` (secondary) |
| M3 | Mean ocean depth and volume | 3,682 m; 1.332e9 km^3 | 3.5 to 3.9 km | Charette and Smith 2010 | `verified-web` |
| M4 | Bimodality | continental mode about +0 to +0.3 km (Cogley 1984: about 250 m), abyssal mode -4 to -5 km; median sea depth 4,062 m (V1, GMT earth_relief SRTM15+) | two histogram peaks (500 m bins), saddle at most 0.5 of the lower peak | Cogley 1984; Tozer et al. 2019; V1 HYP | `verified-web`, `from-v1-bib` |
| M5 | Continental crust under the sea; shelf share | CRUST1.0 crust at least 20 km: 0.237 to 0.248 of continental crust; 25 km: 0.195; Cogley contact: 0.306 | 0.19 to 0.31 | V1 HYP-042 to HYP-046; Cogley 1984 | `from-v1-bib` |
| M6 | Land above 2 km, extreme relief | 10.2 % of land above 2 km (V1 HYP-004); relief 19.8 km (8,848.86 m to 10,925 m) | 7 to 14 %; relief at most 237 km guard, ideally under 25 km | V1 HYP-004, ISO-071 | `from-v1-bib` |

V1's measured miss on these gates (the failure list, V1 hypsometry-and-calibration.md and
sea-level.md): continental crust under the sea 0.41 (before the W-on-model-sphere change) or 0.278
(after) against 0.24; land above 2 km 0.21 to 0.30 against 0.10; land's mean height 1,284 / 1,374 m
against 797 m; the sea ends 538 to 820 m above the datum; the Phanerozoic range check failed.

### 4.3 Airy freeboard check (derived here)

Equate the columns' pressure at a common compensation depth (all references to sea level):

    rho_m h = ( rho_m - rho_c ) t_c - ( rho_m - rho_w ) d - ( rho_m - rho_oc ) t_oc

| `t_c` (km) | `rho_c` | old floor `d = 5.651` km, `t_oc = 7`, `rho_oc = 2900` | ridge `d = 2.6` km |
|---|---|---|---|
| 30 | 2830 | -0.46 km | +1.64 km |
| 35 | 2830 | **+0.25 km** | +2.35 km |
| 36 | 2830 | +0.39 km | +2.49 km |
| 40 | 2830 | +0.96 km | +3.06 km |
| 35 | 2800 | +0.57 km | |

Sensitivities: 0.1424 km of elevation per km of crust; 0.32 km per 30 kg/m^3 of crustal density;
0.70 km per 5 km of crust. A mean crust of 35 to 36 km at 2,830 kg/m^3 standing +0.25 to +0.4 km over
old floor reproduces Cogley's 250 m mode and the 36 km mean thickness (abstract-level, `verified-web`).
This is a sanity bound, not a model: it ignores the thermal density of the lithospheric mantle (so
the ridge column, with its hot mantle, is not directly comparable; Lachenbruch and Morgan 1990 treat
the continental case, `verified-web`). It also explains the V1 "land stands too high" problem:
continental crust 3 km too thick or 30 kg/m^3 too light puts the continents 0.3 to 0.4 km too high
before any flexure or erosion.

### 4.4 Solver acceptance

| Quantity | Value | Source |
|---|---|---|
| Stopping criterion | max one-step residual below 1 cm of mantle-equivalent load or 10 iterations | derived (ISO-127 lesson) |
| Expected PCG iterations, MG-cubic | 3 to 21 on the proxy at `N` 32 to 256, Te contrast up to 64,000 in D | measured here |
| Plain CG iterations | `about 30 (alpha_max/h)^2` | measured here |
| Resolved flexure | `alpha / h >= 1.5` for the plate to be resolved (3 cells across a half-wavelength) | derived |
| Resolution check on a Te step | tensor peak `w`: 804 m at `h = 40` km, 1,033 at 20 km, 1,037 at 10 km (`alpha_min = 30` km): cells of `alpha_min` or finer needed near a sharp weak edge | measured here |

---

## 5. Numerical traps, V1 lessons and the V2 tests that prevent them

### 5.1 What V1 got right (keep)

1. **Incremental load solve** (ISO-068): solve for the step's change only; the carried plate is in balance;
   moving and re-interpolating moves nothing. Fixed the cell-scale zigzag and the polar stripes of the
   first build (V1 flexure.rs header, build log 2026-10-02). V2 form: (E4) with `F` carried.
2. **Only crust is load, a height moved alone is not** (ISO-091): the settling's feedback loop (gain
   above 1 on stiff plates) removed; guard's worst 25.3 km to 16.1 km median (p 0.004) on the sheet
   arm, no plate column over 8.6 km high over Airy in 24 runs.
3. **The sea over the plate model's own moves is no load** (ISO-088/ISO-096): GDH1's floor stopped
   sinking 1.45 times too far; trench floors within 0.1 to 0.5 km of the plate model instead of 2.3,
   1.8, 1.4 km under it; deepest floor median 12.9 km to 10.2 km (p < 0.001).
4. **Held offsets are not read back** (ISO-125): removes an integrator; guard's worst 13.8 km to 10.2 km
   (p < 0.001, every run 9.7 to 10.5 km), largest one-step fall 9.4 to 7.1 km.
5. **A weakening plate releases a share of the held load, not the moment** (ISO-056) and `ln D` is
   carried (ISO-075): guard's worst 30.8 km to 15.5 km, polar rises 16.1 km to 5.0 km per step.
6. **The spreading's change bypasses the plate** (ISO-070): without it a split coupling had gain 1 - F
   lambda/(1+lambda) with `F` up to 7 and grew 3.3e29 m in 500 Myr; the guard (ISO-072) stops the run
   instead of letting garbage propagate. Keep the guard, never clamp.
7. **Water by basin** (ISO-126), **yield as a counted bound** (ISO-120, V1 "the form is the agent's"),
   **exact fill-level sea level** and the **steady-state first ocean** (PLT-356).

### 5.2 What V1 got wrong or left unresolved

- **Foreland basins failed to form** (default off): the belt stood on the overriding plate across a break
  from the stiff incoming plate, and belt and wedge were young (Te floor 5 km), so loads floated where
  they stood. Result: foredeep 0 to 36 km wide and 17 to 134 m deep against Earth's 100 to 300 km and 2
  to 8 km. The gap-6 and gap-6b attempts (ISO-131, ISO-133, ISO-136) got a basin only with twice the
  step noise; not adopted by default. V2 must treat it as an open design problem (2.10) and measure it
  against the M-targets of section 4.
- **Solve on the sphere's metric diverged** (ISO-127, equal-area cylindrical raster): the preconditioner
  was the exact inverse for uniform rigidity and blended exact solves cell by cell; at the poles the
  east-west coupling `1/cos^2 phi` (up to 326) made the flexural length 27 to 65 cells, the blend did not
  see it, the solve stopped unconverged at 60 iterations, and the carried residual of 1.5 to 8 km of
  mantle grew 1.8 to 1.9 times a step. Six of eight runs stopped by the guard. The cubed sphere has no
  poles but has the same disease in a mild form at seams if the preconditioner is a uniform-rigidity
  inverse; use multigrid (2.7) and measure `max |residual|` per step.
- **Operator**: scalar `lap(D lap)` on sharp Te (2.2). The V1 boundary cells at 5 km Te beside 80 km
  craton were the worst case for this.
- **Thermal pace** (ISO-099) left off: results mixed (closed basins up, largest one-step falls up 2.6
  to 3.7 km), the hypothesis (a weak boundary letting go of more in one step) was not traced.
- **The loads of 2 Myr steps**: ground answers in thousands of years; the solve gives equilibrium; ice-age
  cycles inside a step are not followed (V1 limit; keep, document).
- **Calibration by tuning**: V1 hypsometry and erosion were co-tuned until the erosion recalibration of
  2026-10-18; the HYP gates were realism checks. The sea level failed the Phanerozoic range check
  (-1,378 to +734 m).
- **Ice budget** used the naive `rho_i/rho_w V/A`, about 7 m of sea-level bias for Antarctica (2.9).
- **Crust density inconsistent** (2,650, 2,700, 2,800, 2,830 kg/m^3, `uncited`): the freeboard is
  `0.14 km per km` and `0.32 km per 30 kg/m^3` (4.3), so this alone moves continental height by a
  quarter of Earth's mean land elevation.

### 5.3 Traps and the test that catches each (V2 test suite specification)

| ID | Trap | Symptom | Rule / mitigation | Test |
|---|---|---|---|---|
| T1 | Scalar `lap(D lap)` at Te steps | peak deflection 2x too large, mesh-dependent | tensor energy form, 2.2, 2.4 | Disk load at a 729:1 D step; convergence under refinement to 1 %; compare with `A_tensor` |
| T2 | Uniform-rigidity preconditioner | 30 to 959 iterations, unconverged solves | multigrid with Galerkin coarse operators, 2.7 | Iterations at `N = 64, 128, 256` Te contrast 64,000:1 must stay below 25 |
| T3 | Unconverged solve left as residual load | kilometres of mantle at the weakest cells, growing 1.8x per step | stop on physical residual, never carry silently, report | Residual after solve at the strongest anisotropy cell, record in the step |
| T4 | Interpolating the carried plate as a force | polar stripes, zigzag at margins | carry `F`, add only `dh_A` (E4) | Zero-velocity N-step run is bit-identical; rigid rotation of the plate by 1 cell leaves `F` shape unchanged |
| T5 | Re-solving total state with current Te | spurious rebound when a plate cools; spurious release when it warms | stiffening stress-free, weakening shares (2.5) | A belt loaded on weak plate, plate stiffens by 5x, `dh = 0` for zero new load |
| T6 | Moment release instead of load release | 17 km spikes along boundaries | release share `(1 - r)` of held load, `ln D` interpolation | Boundary stepping across a bent plate for 10 steps: no step moves the ground more than 1.05 x the held load (V1 test) |
| T7 | Water counted twice | GDH1 sinks 1.45x; trench rows 2.6 km extra | R2, R3, R4; Airy function sole accountant | I5: age-depth only, no other change, `dh_floor` = curve increment |
| T8 | Heights moved alone as load | feedback gain above 1, 30 km ceiling | R1; heights never an independent state | `dh_A` unchanged by a clamp or rate hold |
| T9 | Offset integrator | ridges 10 to 16 km high, trenches 15 km deep | R7 single owner | Gap and trench cells: `F` read back changes nothing after the first step |
| T10 | New crust inheriting nearest plate's offset | 200 to 450 m high young floor | `F = 0` on new crust (3.3) | Gap between diverging plates: new cells at `F = 0` |
| T11 | Cube corners and seams | O(1) error in the corner Laplacian, kinks across seams | energy-form Hessian from the 8-neighbour fit (7 at the vertex), no special halo | Equivariance I6 across all 24 cube rotations; line-load profile across a seam and across a vertex within 3 % of the analytic one |
| T12 | `h^2` instead of true areas | sum of `a_i` off, force balance off | exact Girard areas | I2 and `sum a_i = 4 pi R^2` |
| T13 | Unresolved flexure at `N <= 64` | volcanic moats absent, forelands one cell wide | `alpha/h` table (2.6); sub-grid Kelvin correction (2.6) | A point load below a cell: total force conserved, moat depth within 15 % of analytic for `alpha/h >= 0.5` |
| T14 | Membrane stiffness ignored at ice-sheet scale | deflection 2 to 5 % too large for 3,000 km loads on thick cratons | document; optional `k_mem` | Compare disk load 3,000 km wide on Te 90 km with and without `k_mem` |
| T15 | Thermal weakening pace unsettled | more closed basins, larger one-step falls | keep instant weakening (V1 default) until traced | Optional |
| T16 | Hydro-isostasy fixed-point diverging | sea level oscillating | contraction ratio about 0.22; secant after 3 iterations; cap 5, report non-convergence | Closed system: add `1 m` of water, `S` rises by `0.688 * 1 m` times ocean-area correction, 3 to 5 iterations |
| T17 | Lake and sea confusion (Dead Sea) | flexure loads a dry pit as sea | R9, water by basin | Closed pit 400 m below `S`, dry: no water load |
| T18 | Ice below flotation counted as sea-level loss | Antarctica 65 m rather than 58 m | above-flotation `V_af` (2.9) | Grounded ice on a bed 2 km below sea level: SLE equals `(rho_i/rho_w) (H + (rho_w/rho_i) b)_+` |
| T19 | Mixed `E` conventions | 12 % error in `Te`, 8.5 % in `alpha` | one convention (2.6) | Table row consistency |
| T20 | Crust density slack | 0.32 km height per 30 kg/m^3 | one density set; calibrate on M2 and M4, not by tuning constants | Airy freeboard check (4.3) reproduces +0.25 km at 35 km |

Further tests that must exist before the module is called done: line load and point load against
the analytic solutions of 2.6 (1 % on width, 2 % on depth); the force-balance invariant I2 at solver
tolerance on a random `D` and random `dh_A`; a mass-conservation test of the erosion to deposition to
sea-level chain (I1, I3); the Earth-suite hypsometry M1 to M6 with documented tolerances, never
tuned to pass.

### 5.4 Reproducing the measurements of this page

The numbers marked "measured here" come from a NumPy proxy: flat periodic 2-D plate (side 10,008 km,
`n` cells), the tensor energy operator of 2.7 (second differences `Gxx`, `Gyy`, mixed `Gxy`), sparse
Galerkin multigrid with a 4-point cubic or bilinear tensor-product prolongation and a degree-3
Chebyshev smoother on the Jacobi-scaled operator, CG with the V-cycle as preconditioner, coarsest grid
16 x 16 solved by sparse LU. The proxy was written outside this repository for this research and
discarded. Turn it into a Rust test or bench (`crates/deeptime-core`, flexure unit tests) before any
quantitative claim in this document is used for a design decision. In particular nothing here has been
measured on the cubed-sphere connectivity: the seam, vertex and energy-form Hessian claims (2.4, T11)
are design claims.

---

## 6. References (verification-tagged)

Format: author, year, title, venue, DOI. Tags: `verified-web` (resolved in this session),
`from-v1-bib` (carried from V1, unchecked here), `needs-doi-check` (no DOI given, do not hard-code
constants from it).

### 6.1 Flexure theory, Te, foreland basins

1. Burov, E. B., and Diament, M. (1995). The effective elastic thickness (Te) of continental lithosphere: What does it really mean? *J. Geophys. Res.* 100(B3), 3905-3927. doi:10.1029/94jb02770. `verified-web`.
2. Watts, A. B., and Burov, E. B. (2003). Lithospheric strength and its relationship to the elastic and seismogenic layer thickness. *Earth Planet. Sci. Lett.* 213, 113-131. doi:10.1016/s0012-821x(03)00289-9. `verified-web`.
3. DeCelles, P. G., and Giles, K. A. (1996). Foreland basin systems. *Basin Res.* 8, 105-123. doi:10.1046/j.1365-2117.1996.01491.x. `verified-web` (numbers via V1, `from-v1-bib`).
4. Beaumont, C. (1981). Foreland basins. *Geophys. J. R. Astron. Soc.* 65, 291-329. doi:10.1111/j.1365-246x.1981.tb02715.x. `verified-web`.
5. Flemings, P. B., and Jordan, T. E. (1989). A synthetic stratigraphic model of foreland basin development. *J. Geophys. Res.* 94(B4), 3851-3866. doi:10.1029/jb094ib04p03851. `verified-web`.
6. Flemings, P. B., and Jordan, T. E. (1990). Stratigraphic modeling of foreland basins: Interpreting thrust deformation and lithosphere rheology. *Geology* 18, 430-434. doi:10.1130/0091-7613(1990)018<0430:smofbi>2.3.co;2. `verified-web`.
7. Jordan, T. E. (1981). Thrust loads and foreland basin evolution, Cretaceous, western United States. *AAPG Bull.* 65, 2506-2520. doi:10.1306/03b599f4-16d1-11d7-8645000102c1865d. `verified-web`.
8. Lyon-Caen, H., and Molnar, P. (1983). Constraints on the structure of the Himalaya from an analysis of gravity anomalies and a flexural model of the lithosphere. *J. Geophys. Res.* 88(B10), 8171-8191. doi:10.1029/jb088ib10p08171. `verified-web`.
9. Karner, G. D., and Watts, A. B. (1983). Gravity anomalies and flexure of the lithosphere at mountain ranges. *J. Geophys. Res.* 88(B12), 10449-10477. doi:10.1029/jb088ib12p10449. `verified-web`.
10. Watts, A. B. (2001). *Isostasy and Flexure of the Lithosphere*. Cambridge University Press (2001 print; digital reissue doi:10.1017/9781139027748). `verified-web` (DOI resolves to the Cambridge digital edition).
11. Turcotte, D. L., and Schubert, G. (2014). *Geodynamics*, 3rd ed. Cambridge University Press. doi:10.1017/cbo9780511843877. `verified-web`.
12. Watts, A. B. (1978). An analysis of isostasy in the world's oceans 1. Hawaiian-Emperor Seamount Chain. *J. Geophys. Res.* 83(B12), 5989-6004. doi:10.1029/jb083ib12p05989. `verified-web`.
13. Watts, A. B., and ten Brink, U. S. (1989). Crustal structure, flexure, and subsidence history of the Hawaiian Islands. *J. Geophys. Res.* 94(B8), 10473-10500. doi:10.1029/jb094ib08p10473. `verified-web`.
14. Calmant, S., Francheteau, J., and Cazenave, A. (1990). Elastic layer thickening with age of the oceanic lithosphere: a tool for prediction of the age of volcanoes or oceanic crust. *Geophys. J. Int.* 100, 59-67. doi:10.1111/j.1365-246x.1990.tb04567.x. `verified-web` (the 2.7 sqrt(age) coefficient: `from-v1-bib`).
15. Watts, A. B., and Zhong, S. (2000). Observations of flexure and the rheology of oceanic lithosphere. *Geophys. J. Int.* 142, 855-875. doi:10.1046/j.1365-246x.2000.00189.x. `verified-web`.
16. Hunter, J., and Watts, A. B. (2016). Gravity anomalies, flexure and mantle rheology seaward of circum-Pacific trenches. *Geophys. J. Int.* 207. doi:10.1093/gji/ggw275. `verified-web`.
17. Audet, P., and Burgmann, R. (2011). Dominant role of tectonic inheritance in supercontinent cycles. *Nat. Geosci.* 4, 184-187. doi:10.1038/ngeo1080. `verified-web`.
18. Tesauro, M., Kaban, M. K., and Cloetingh, S. A. P. L. (2012). Global strength and elastic thickness of the lithosphere. *Global Planet. Change* 90-91. doi:10.1016/j.gloplacha.2011.12.003. `verified-web`.
19. Perez-Gussinye, M., and Watts, A. B. (2005). The long-term strength of Europe and its implications for plate-forming processes. *Nature* 436, 381-384. doi:10.1038/nature03854. `verified-web`.
20. Lowry, A. R., and Perez-Gussinye, M. (2011). The role of crustal quartz in controlling Cordilleran deformation. *Nature* 471, 353-357. doi:10.1038/nature09912. `verified-web`.
21. McKenzie, D., and Fairhead, D. (1997). Estimates of the effective elastic thickness of the continental lithosphere from Bouguer and free air gravity anomalies. *J. Geophys. Res.* 102(B12), 27523-27552. doi:10.1029/97jb02481. `verified-web`.
22. McKenzie, D. (2003). Estimating Te in the presence of internal loads. *J. Geophys. Res.* 108(B9), 2438. doi:10.1029/2002jb001766. `verified-web`.
23. Kirby, J. F. (2014). Estimation of the effective elastic thickness of the lithosphere using inverse spectral methods. *Tectonophysics* 631, 87-116. doi:10.1016/j.tecto.2014.04.021. `verified-web`.
24. Burov, E. B., and Watts, A. B. (2006). The long-term strength of continental lithosphere: "jelly sandwich" or "crème brûlée"? *GSA Today* 16(1), 4-10. `needs-doi-check`.
25. Cloetingh, S., Burov, E., and Poliakov, A. (1999). Lithosphere folding: Primary response to compression? (from central Asia to Paris basin). *Tectonics* 18, 1064-1083. doi:10.1029/1999tc900040. `verified-web`.
26. Brotchie, J. F., and Silvester, R. (1969). On crustal flexure. *J. Geophys. Res.* 74(22), 5240-5252. doi:10.1029/jb074i022p05240. `verified-web`.
27. Turcotte, D. L., Willemann, R. J., Haxby, W. F., and Norberry, J. (1981). Role of membrane stresses in the support of planetary topography. *J. Geophys. Res.* 86(B5), 3951-3959. doi:10.1029/jb086ib05p03951. `verified-web`.
28. Beuthe, M. (2008). Thin elastic shells with variable thickness for lithospheric flexure of one-plate planets. *Geophys. J. Int.* 172(2), 817-841. doi:10.1111/j.1365-246x.2007.03671.x. `verified-web`.
29. Garcia, E. S., Sandwell, D. T., and Luttrell, K. M. (2015). An iterative spectral solution method for thin elastic plate flexure with variable rigidity. *Geophys. J. Int.* 200, 1012-1028. doi:10.1093/gji/ggu449. `verified-web`.
30. Wickert, A. D. (2016). Open-source modular solutions for flexural isostasy: gFlex v1.0. *Geosci. Model Dev.* 9, 997-1017. doi:10.5194/gmd-9-997-2016. `verified-web`.
31. Hetenyi, M. (1946). *Beams on Elastic Foundation*. Univ. Michigan Press. `needs-doi-check`.
32. Hellan, K. (1967), Herrmann, L. R. (1967), Johnson, C. (1973): the Hellan-Herrmann-Johnson mixed method for Kirchhoff plates. `needs-doi-check`.
33. Zhang, F. et al. (2014, 2018): trench outer-wall fits; Levitt, D. A., and Sandwell, D. T. (1995): lithospheric bending at subduction zones; ten Brink, U. S. et al. (2004): Puerto Rico Trench gravity; Watts, A. B. et al. (2025): Hawaii flexure gravity; Beaumont, C. (1978): viscoelastic relaxation; Eshagh, M., and Tenzer, R. (2021); Cattin, R. et al. (2001); Goetze, C., and Evans, B. (1979); Bianco, T. A. et al. (2005); McKenzie, D. (1978): V1 citations, details as in the V1 ledgers ISO-056, ISO-093, ISO-096, ISO-120, ISO-099. `from-v1-bib`.
34. Lu et al. (2024): lowest Te 5 km, continental Te recovery form (V1 ISO-050 to ISO-052). `from-v1-bib`.
35. Pratt, J. H. (1855). On the attraction of the Himalaya Mountains, and of the elevated regions beyond them, upon the plumb-line in India. *Phil. Trans. R. Soc.* 145, 53-100. doi:10.1098/rstl.1855.0002. `verified-web`.
36. Airy, G. B. (1855/1856). On the computation of the effect of the attraction of mountain-masses, as disturbing the apparent astronomical latitude of stations in geodetic surveys. doi:10.1098/rspl.1854.0060 (Proc. R. Soc. abstract). `verified-web`.

### 6.2 Backstripping, subsidence, thermal and sedimentation

37. Stein, C. A., and Stein, S. (1992). A model for the global variation in oceanic depth and heat flow with lithospheric age. *Nature* 359, 123-129. doi:10.1038/359123a0. `verified-web`.
38. Parsons, B., and Sclater, J. G. (1977). An analysis of the variation of ocean floor bathymetry and heat flow with age. *J. Geophys. Res.* 82(5), 803-827. doi:10.1029/jb082i005p00803. `verified-web`.
39. Parsons, B. (1982). Causes and consequences of the relation between area and age of the ocean floor. *J. Geophys. Res.* 87(B1), 289-302. doi:10.1029/jb087ib01p00289. `verified-web`.
40. Seton, M. et al. (2020). A global data set of present-day oceanic crustal age and seafloor spreading parameters. *Geochem. Geophys. Geosyst.* 21. doi:10.1029/2020gc009214. `verified-web`.
41. Steckler, M. S., and Watts, A. B. (1978). Subsidence of the Atlantic-type continental margin off New York. *Earth Planet. Sci. Lett.* 41, 1-13. doi:10.1016/0012-821x(78)90036-5. `verified-web`.
42. Sclater, J. G., and Christie, P. A. F. (1980). Continental stretching: An explanation of the post-mid-Cretaceous subsidence of the central North Sea basin. *J. Geophys. Res.* 85(B7), 3711-3739. doi:10.1029/jb085ib07p03711. `verified-web`.
43. Kominz, M. A., Miller, K. G., and Browning, J. V. (1998). Long-term and short-term global Cenozoic sea-level estimates. *Geology* 26, 311-314. doi:10.1130/0091-7613(1998)026<0311:ltastg>2.3.co;2. `verified-web`.
44. Currie, C. A., and Hyndman, R. D. (2006). The thermal structure of subduction zone back arcs. *J. Geophys. Res.* 111, B08404. doi:10.1029/2005jb004024. `verified-web`.
45. Hyndman, R. D., Currie, C. A., and Mazzotti, S. P. (2005). Subduction zone backarcs, mobile belts, and orogenic heat. *GSA Today* 15(2), 4-10. doi:10.1130/1052-5173(2005)015<4:szbmba>2.0.co;2. `verified-web`.
46. Lachenbruch, A. H., and Morgan, P. (1990). Continental extension, magmatism and elevation; formal relations and rules of thumb. *Tectonophysics* 174, 39-62. doi:10.1016/0040-1951(90)90383-j. `verified-web`.
47. Garven, G. (1985). The role of regional fluid flow in the genesis of the Pine Point deposit, Western Canada Sedimentary Basin. *Econ. Geol.* 80, 307-324. doi:10.2113/gsecongeo.80.2.307. `verified-web`.
48. Bethke, C. M., and Marshak, S. (1990). Brine migrations across North America: the plate tectonics of groundwater. *Annu. Rev. Earth Planet. Sci.* 18, 287-315. doi:10.1146/annurev.ea.18.050190.001443. `verified-web`.
49. Leach, D. L., Bradley, D., Lewchuk, M. T., Symons, D. T. A., de Marsily, G., and Brannon, J. (2001). Mississippi Valley-type lead-zinc deposits through geological time: implications from recent age-dating research. *Mineralium Deposita* 36, 711-740. doi:10.1007/s001260100208. `verified-web`.

### 6.3 Sea level, ice, GIA

50. Farrell, W. E., and Clark, J. A. (1976). On postglacial sea level. *Geophys. J. R. Astron. Soc.* 46, 647-667. doi:10.1111/j.1365-246x.1976.tb01252.x. `verified-web`.
51. Walcott, R. I. (1972). Past sea levels, eustasy and deformation of the Earth. *Quat. Res.* 2, 1-14. doi:10.1016/0033-5894(72)90001-4. `verified-web`.
52. Clark, J. A., and Lingle, C. S. (1979). Predicted relative sea-level changes (18,000 years B.P. to present) caused by late-glacial retreat of the Antarctic ice sheet. *Quat. Res.* 11, 279-298. doi:10.1016/0033-5894(79)90076-0. `verified-web`.
53. Mitrovica, J. X., and Milne, G. A. (2003). On post-glacial sea level: I. General theory. *Geophys. J. Int.* 154, 253-267. doi:10.1046/j.1365-246x.2003.01942.x. `verified-web`.
54. Kendall, R. A., Mitrovica, J. X., and Milne, G. A. (2005). On post-glacial sea level II. Numerical formulation and comparative results on spherically symmetric models. *Geophys. J. Int.* 161, 679-706. doi:10.1111/j.1365-246x.2005.02553.x. `verified-web`.
55. Peltier, W. R. (2004). Global glacial isostasy and the surface of the ice-age Earth: the ICE-5G (VM2) model and GRACE. *Annu. Rev. Earth Planet. Sci.* 32, 111-149. doi:10.1146/annurev.earth.32.082503.144359. `verified-web`.
56. Peltier, W. R., Argus, D. F., and Drummond, R. (2015). Space geodesy constrains ice age terminal deglaciation: The global ICE-6G_C (VM5a) model. *J. Geophys. Res. Solid Earth* 120, 450-487. doi:10.1002/2014jb011176. `verified-web`.
57. Whitehouse, P. L. (2018). Glacial isostatic adjustment modelling: historical perspectives, recent advances, and future directions. *Earth Surf. Dynam.* 6, 401-429. doi:10.5194/esurf-6-401-2018. `verified-web`.
58. Le Meur, E., and Huybrechts, P. (1996). A comparison of different ways of dealing with isostasy: examples from modelling the Antarctic ice sheet during the last glacial cycle. *Ann. Glaciol.* 23, 309-317. doi:10.3189/s0260305500013586. `verified-web`.
59. Lambeck, K., Rouby, H., Purcell, A., Sun, Y., and Sambridge, M. (2014). Sea level and global ice volumes from the Last Glacial Maximum to the Holocene. *Proc. Natl. Acad. Sci. USA* 111, 15296-15303. doi:10.1073/pnas.1411762111. `verified-web`.
60. Fretwell, P. et al. (2013). Bedmap2: improved ice bed, surface and thickness datasets for Antarctica. *The Cryosphere* 7, 375-393. doi:10.5194/tc-7-375-2013. `verified-web`.
61. Morlighem, M. et al. (2017). BedMachine v3: Complete bed topography and ocean bathymetry mapping of Greenland. *Geophys. Res. Lett.* 44, 11051-11061. doi:10.1002/2017gl074954. `verified-web`.
62. Morlighem, M. et al. (2020). Deep glacial troughs and stabilizing ridges unveiled beneath the margins of the Antarctic ice sheet. *Nat. Geosci.* 13, 132-137. doi:10.1038/s41561-019-0510-8. `verified-web`.
63. Farinotti, D. et al. (2019). A consensus estimate for the ice thickness distribution of all glaciers on Earth. *Nat. Geosci.* 12, 168-173. doi:10.1038/s41561-019-0300-3. `verified-web`.
64. Muller, R. D., Sdrolias, M., Gaina, C., Steinberger, B., and Heine, C. (2008). Long-term sea-level fluctuations driven by ocean basin dynamics. *Science* 319, 1357-1362. doi:10.1126/science.1151540. `verified-web`.
65. Miller, K. G. et al. (2005). The Phanerozoic record of global sea-level change. *Science* 310, 1293-1298. doi:10.1126/science.1116412. `verified-web`.
66. Conrad, C. P., and Husson, L. (2009). Influence of dynamic topography on sea level and its rate of change. *Lithosphere* 1, 110-120. doi:10.1130/l32.1. `verified-web`.
67. Rowley, D. B. (2013). Sea level: Earth's dominant elevation, implications for duration and magnitudes of sea level variations. *J. Geol.* 121, 445-454. doi:10.1086/671392. `verified-web`.
68. Mitrovica, J. X. et al. (2001). Recent mass balance of polar ice sheets inferred from patterns of global sea-level change. *Nature* 409. `needs-doi-check`.
69. Korenaga, J., Planavsky, N. J., and Evans, D. A. D. (2017). Global water cycle and the coevolution of the Earth's interior and surface environment. *Phil. Trans. R. Soc. A* 375. `needs-doi-check`.
70. Mitrovica, J. X., and Milne, G. A. (2002). On the origin of late Holocene sea-level highstands within equatorial ocean basins (ocean syphoning). *Quat. Sci. Rev.* 21. `needs-doi-check`.

### 6.4 Hypsometry and relief data

71. Amante, C., and Eakins, B. W. (2009). ETOPO1 1 arc-minute global relief model: procedures, data sources and analysis. NOAA Tech. Memo. NESDIS NGDC-24. doi:10.7289/v5c8276m. `verified-web`.
72. Eakins, B. W., and Sharman, G. F. (2010). Volumes of the World's Oceans from ETOPO1. NOAA National Geophysical Data Center report (no DOI; `http://www.ngdc.noaa.gov/mgg/global/etopo1_ocean_volumes.html`). `verified-web` (secondary).
73. Charette, M. A., and Smith, W. H. F. (2010). The volume of Earth's ocean. *Oceanography* 23(2), 112-114. doi:10.5670/oceanog.2010.51. `verified-web`.
74. Cogley, J. G. (1984). Continental margins and the extent and number of the continents. *Rev. Geophys.* 22(2), 101-122. doi:10.1029/rg022i002p00101. `verified-web`.
75. Cogley, J. G. (2012). Area of the ocean. *Mar. Geod.* 35. doi:10.1080/01490419.2012.709476. `verified-web` (existence; numbers not extracted here).
76. Harrison, C. G. A. et al. (1983). Continental hypsography. *Tectonics* 2(4), 357-377. doi:10.1029/tc002i004p00357. `verified-web`.
77. Menard, H. W., and Smith, S. M. (1966). Hypsometry of ocean basin provinces. *J. Geophys. Res.* 71(18), 4305-4325. doi:10.1029/jz071i018p04305. `verified-web`.
78. Tozer, B., Sandwell, D. T., Smith, W. H. F., Olson, C., Beale, J. R., and Wessel, P. (2019). Global bathymetry and topography at 15 arc sec: SRTM15+. *Earth Space Sci.* 6, 1847-1864. doi:10.1029/2019ea000658. `verified-web`.
79. Dangol (2020), Stewart and Jamieson (2019): Everest 8,848.86 m and Challenger Deep 10,925 m in V1 ISO-071. `from-v1-bib`.

### 6.5 Numerics

80. Sadourny, R. (1972). Conservative finite-difference approximations of the primitive equations on quasi-uniform spherical grids. *Mon. Weather Rev.* 100, 136-144. doi:10.1175/1520-0493(1972)100<0136:cfaotp>2.3.co;2. `verified-web`.
81. Ronchi, C., Iacono, R., and Paolucci, P. S. (1996). The "cubed sphere": a new method for the solution of partial differential equations in spherical geometry. *J. Comput. Phys.* 124, 93-114. doi:10.1006/jcph.1996.0047. `verified-web`.
82. Rancic, M., Purser, R. J., and Mesinger, F. (1996). A global shallow-water model using an expanded spherical cube: gnomonic versus conformal coordinates. *Q. J. R. Meteorol. Soc.* 122, 959-982. doi:10.1002/qj.49712253209. `verified-web`.
83. Putman, W. M., and Lin, S.-J. (2007). Finite-volume transport on various cubed-sphere grids. *J. Comput. Phys.* 227, 55-78. doi:10.1016/j.jcp.2007.07.022. `verified-web`.
84. Zhong, S., Zuber, M. T., Moresi, L., and Gurnis, M. (2000). Role of temperature-dependent viscosity and surface plates in spherical shell models of mantle convection. *J. Geophys. Res.* 105, 11063-11082. doi:10.1029/2000jb900003. `verified-web`.
85. Smith, J. (1968). The coupled equation approach to the numerical solution of the biharmonic equation by finite differences. I. *SIAM J. Numer. Anal.* 5, 323-339. doi:10.1137/0705028. `verified-web`.
86. Ehrlich, L. W. (1971). Solving the biharmonic equation as coupled finite difference equations. *SIAM J. Numer. Anal.* 8, 278-287. doi:10.1137/0708029. `verified-web`.
87. Ciarlet, P. G., and Raviart, P.-A. (1974). A mixed finite element method for the biharmonic equation. In *Mathematical Aspects of Finite Elements in Partial Differential Equations*. doi:10.1016/b978-0-12-208350-1.50009-1. `verified-web`.
88. Braess, D., and Peisker, P. (1986). On the numerical solution of the biharmonic equation and the role of squaring matrices for preconditioning. *IMA J. Numer. Anal.* 6, 393-404. doi:10.1093/imanum/6.4.393. `verified-web`.
89. Peisker, P., and Braess, D. (1987). A conjugate gradient method and a multigrid algorithm for Morley's finite element approximation of the biharmonic equation. *Numer. Math.* 50. doi:10.1007/bf01408577. `verified-web`.
90. Brenner, S. C., and Sung, L.-Y. (2006). Multigrid algorithms for C0 interior penalty methods. *SIAM J. Numer. Anal.* 44, 199-223. doi:10.1137/040611835. `verified-web`.
91. Vanka, S. P. (1986). Block-implicit multigrid solution of Navier-Stokes equations in primitive variables. *J. Comput. Phys.* 65, 138-158. doi:10.1016/0021-9991(86)90008-2. `verified-web`.
92. Brandt, A. (1977). Multi-level adaptive solutions to boundary-value problems. *Math. Comput.* 31, 333-390. doi:10.1090/s0025-5718-1977-0431719-x. `verified-web`.
93. Adams, M., Brezina, M., Hu, J., and Tuminaro, R. (2003). Parallel multigrid smoothing: polynomial versus Gauss-Seidel. *J. Comput. Phys.* 188, 593-610. doi:10.1016/s0021-9991(03)00194-3. `verified-web`.

---

## Appendix A. Mapping V1 ledger rows to V2 rules (for the implementer)

| V1 row | What it did | V2 treatment |
|---|---|---|
| ISO-040 | `L(D' L w) + C w = q`, constant-D scalar form | (E2)/(E3), tensor energy form |
| ISO-041, 042 | `E = 70e9`, `nu = 0.25` (verified) | Keep, but fix one `E` convention (2.6) |
| ISO-044, 045 | `rho_w`, `rho_i` uncited | 1,025 / 1,028 / 917, documented (4.1) |
| ISO-046, 047 | `u/(1-k)` thickening, rock densities uncited | Airy function (E6), R4, R6 |
| ISO-048 to 053 | Te law, caps, floors | 4.1 rows; keep law, document `E` |
| ISO-055 | boundary break at lowest Te, blurred | one-cell free edge by boundary kind (2.5) |
| ISO-056, 075 | release share of held load; `ln D` | keep (2.5) |
| ISO-068 | increments | (E4) |
| ISO-070 | spreading change bypasses plate | keep; in V2 the equivalent is "never feed a filtered result back into its own source" |
| ISO-072 | guard | keep (I9) |
| ISO-088, 096, 097 | sea over plate-model moves is no load; trench carry | R2, R7; automatic in (E6) |
| ISO-091, 092 | only crust is load | R1, R6 |
| ISO-120 | yield bound | counted bound, section 2.5 |
| ISO-125 | held offsets | R7 |
| ISO-126 | water by basin | R9 |
| ISO-127 | sphere-metric solve | energy-form Hessian on cubed sphere (2.4), MG (2.7) |
| ISO-131, 133, 136 | foreland on incoming plate, belt frame | 2.10; open problem |
| ISO-085 | 2,664 m of water, naive ice | keep amount, above-flotation ice (2.9) |
| ISO-086 | open-sea rule `n/500` | keep (2.8) |
| PLT-352, 355, 356 | GDH1 coefficients, stretch, steady-state ages | keep; mean 4,844 m (4.1) |
| HYP-001 to 004, 042 to 046 | Earth targets | M1 to M6 (4.2) |
