# 01 Tectonics, Lithosphere and Mantle: Scientific Specification (Deep Time V2)

Status: research specification, written 2026-11-29 by Deep Physics Research Agent #1 (geodynamics).
No Rust source was read or changed for this page except `docs/ARCHITECTURE.md`, which it
cross-checks. Companion pages: `07-numerics-cubedsphere-sdf-gpu.md` (grid and solver numerics).

How to read the evidence tags. Every citation carries one tag:

| Tag | Meaning |
|---|---|
| `verified-web` | The DOI (or publisher URL) resolved in this session and the Crossref/publisher record matched authors, year, title, journal. Numbers quoted from it were read from the full text or abstract when the page says so; otherwise only the record was checked. |
| `from-v1-bib` | Taken from the V1 bibliography (`git show v1.0-archive:docs/science/bibliography.md`) with V1's own read-status. V1 admits many were cited from memory; a bare `from-v1-bib` is NOT a verification of the number. |
| `needs-doi-check` | No DOI resolved here, or the attributed number could not be confirmed. Use as a lead, not as a calibration source. |
| `design-inference` | Not a citation. A modelling choice made on this page that has no direct source; it needs a benchmark, not a reference. |

Numbers marked "read" were extracted from the paper text in this session (Stern & Scholl 2010
Table 1, Foley & Driscoll 2016 Eqs. 3 to 6, Zahirovic et al. 2015, V1's own pages). Numbers marked
"web" come from a search summary of a paper and were not read in the paper itself.

---

## 1. Scope and physical goals

### 1.1 What this layer must do

The tectonics-and-mantle layer owns the planet's large-scale vertical and horizontal motion of
lithosphere. Everything the surface, climate, hydrology and deposit layers do rests on its outputs:
crust and lithosphere thickness, rock age, sediment budget, uplift/subsidence history, volcanic
provinces, and the boundaries where strain concentrates.

Goals, in priority order:

1. **Earth-like Earth.** A 500 Myr Earth-like run whose plate boundaries, hypsometry inputs
   (crust thickness, lithosphere thickness, dynamic topography), ocean-floor age distribution,
   plate speeds, collision frequency and crustal budget land inside the calibration bands of
   section 4, with no per-planet special cases.
2. **Other terrestrial planets from the same equations.** Mars-like (stagnant lid, plume volcanism),
   Venus-like (stagnant or episodic lid), Europa-like (ice-shell, small subduction-like
   convergence), super-Earths and fantasy planets selected by the lid-regime criterion of 2.3, not
   by a flag. Honest limit: the lid-regime boundary is an open research question (2.3), so the regime
   is a calibrated classification, and the acceptance test is "Earth mobile, Venus episodic or
   stagnant, Mars stagnant".
3. **Epeirogeny for Natural Wonders.** Broad, slow, plume- and slab-driven uplift of unfolded
   plateaus (Colorado Plateau, southern Africa) so the Minecraft world can show a high flat plateau
   with no orogeny under it. This is the dynamic-topography field of 2.12.
4. **Provide the budget ledger** every other layer reconciles against (section 3.4).

### 1.2 What V1 taught us (the failures this page is designed against)

V1 (tag `v1.0-archive`) built a rigid-plate model on a Fibonacci lattice with a long list of
rules. Its own post-mortem (`physics-gap-audit.md`) ranks the gaps; the measures M1 to M7 are
V1's item-1 realism checks (D6 median in brackets):

| M | Measure | Earth target | V1 D6 median |
|---|---|---|---|
| M1 | Land, share of planet | 0.26 to 0.32 | 0.300 |
| M2 | Largest landmass, share of planet | at least 0.12 | 0.124 |
| M3 | Continental crust under the sea, share of it | at most 0.25 | 0.278 |
| M4 | Land above 2 km, share of land | at most 0.12 | **0.271** |
| M5 | Coast with high ground | at most 0.15 | **0.411** |
| M6 | Land under ice | at most 0.15 | 0.170 |
| M7 | Collisions per 100 Myr | 2 to 6 | 1.80 |

(`from-v1-bib`; V1's `physics-gap-audit.md` header table.) Land above 2 km grew over a run from 0
to 0.20 to 0.41 of the land; Earth holds near 0.05 by rock, 0.10 with ice. The four killers, each
with the V1 evidence:

| # | V1 gap | V1 evidence (v1.0-archive) | V2 answer (where) |
|---|---|---|---|
| G1 | No continent-scale spreading of lithosphere under its own weight. V1 had a 200 km same-plate collapse stopping at 50 km crust, a channel flow its own build log measured as negligible, and a 70 km cap. Tibet-size plateaus stood on 60 to 70 km crust and never collapsed (nearest room 400 to 440 km away). | `physics-gap-audit.md` Gap 1; England & McKenzie 1982 had been cited only as a surface-height rule above 5.1 km, "cited-unverified, from memory". | Thin viscous sheet with vertically integrated rheology and GPE gradient body force (2.5, 2.6). No reach, room or crust cap. |
| G2 | Rigid lattice plates do not split their boundary into ridges and transforms; trenches do not face their convergence. Subducting share of boundary 31 to 36.6 % vs Bird's 19.7 % (a 2026-10-02 baseline was 56 % subducting and 1.3 % transform vs 28.4 %). Active front about 45,900 km vs Earth's about 14,500 km (about 3 times); collision fronts 28,800 km vs 6,000 to 12,000 km. | Gap 2 and `plates.md` "Plate-check: boundary mix"; V1 repaired it with geometric rules (ridge segments normal to motion, PLT-502), which are exactly the kind of rule V2 must not need. | Boundaries are emergent strain-localisation of a damaged viscoplastic sheet, not polygons (2.6, 5.1 T1). Boundary-class fractions are measured outputs. |
| G3 | No trench budget: no sediment subduction, no subduction erosion. Ocean held 1.6 to 2.1 x 10^9 km3 of sediment (5 to 6 times Earth's GlobSed 3.37 x 10^8 km3); sea ended 540 m over datum; oceanic-labelled crust at least 10 km thick covered 0.325 of the planet (Earth's 0.074). | Gap 3. V1's later fixes (PLT-440 s = 0.12, PLT-441/442) came after the fact. | Trench ledger with Earth's budget (2.11) built into the first design. |
| G4 | No thermal isostasy, no thermally set strength, no root removal, no cratonic keels. Hot back-arcs vs cold cratons differ by about 1.6 km at equal crust; V1 used one crust density and an instant Airy line. | Gap 4; `lithosphere-thermal-state.md`, `continental-buoyancy.md` (built late, on by default 2026-11-01). | Thermal state L and keel K carried by markers; whole-column buoyancy law reused verbatim (2.4). |

Note on the brief's "63 %" figure: no "63 % mixed ridge/trench boundary" number appears in the
V1 pages I read (gap audit, plates.md, thermal state, buoyancy). The nearest recorded numbers are
the ones in the G2 row above. Treat 63 % as unsourced until the coordinator gives its origin.

Other V1 lessons worth keeping:

- V1's physics, once real, was good: whole-column Airy isostasy, GDH1 ocean floor, elastic flexure,
  stream-power erosion. V2 keeps these and fixes the missing sinks.
- The long collisions held the high coast up and were also V1's only sink of continental area
  (dock-T arm): remove them and the crust grew from 0.42 to 0.57 of the planet (Cogley 1984: 0.41).
  Lesson: V2 needs an explicit continental-area sink (subduction erosion, collision loss) as
  physics, not as a by-product of rule artefacts.
- Verified V1 constants that V2 reuses are listed in the calibration table with `from-v1-bib` tags
  (they carry V1's `verified` ledger status where V1 read the source).

---

## 2. Governing equations (strict SI) and discretisation notes

### 2.0 Notation and constants

| Symbol | Meaning | Unit | Earth value (source) |
|---|---|---|---|
| R | planet radius | m | 6.371e6 |
| g | surface gravity | m s^-2 | 9.81 |
| n | outward unit normal; P = I - n n^T the tangent projector | | |
| nabla_s | surface gradient on the sphere of radius R | m^-1 | |
| v | tangential lithosphere velocity (v . n = 0) | m s^-1 | |
| eps_dot | surface strain-rate tensor, sym(P grad v P); tr = div_s v | s^-1 | |
| eps_II | second invariant sqrt(0.5 eps_dot : eps_dot) with the out-of-plane component included, see 2.6 | s^-1 | |
| rho_m0, alpha | mantle density at 0 C, thermal expansion | kg m^-3, K^-1 | 3330, 3.28e-5 (`from-v1-bib`: V1 PLT-830, Stein & Stein 1992 / Parsons & Sclater 1977; S&S themselves favour 3.1e-5, `verified-web`) |
| kappa | thermal diffusivity | m^2 s^-1 | 8.0e-7 (implied by PSM's 62.8 Myr time constant with a = 125 km; `from-v1-bib`) |
| T_m | asthenosphere basal temperature of the lithosphere | K | 1623 (1350 C; `from-v1-bib`) |
| H_f, H_m, H_s | felsic, mafic, sediment (solid) thickness in a column | m | |
| L, K | thermal lithosphere thickness, buoyant keel thickness | m | |
| Gamma | vertically integrated lithostatic pressure (GPE), 2.5 | N m^-1 | |
| eta_bar | vertically integrated effective viscosity (strength / (2 eps_II)) | Pa s m | |

Time in Myr only at the interface; internal SI seconds. 1 Myr = 3.15576e13 s.

### 2.1 Layers and what each one is allowed to do

```
mantle shell (global, 1D + 2D anomaly)   ->  T_m(t), T_cmb(t), lid regime, delta_T_m(x,t), plumes
lithosphere sheet (2D membrane on S^2)   ->  v(x,t), eta_bar, damage gamma, boundaries
column state (per marker, deposited)     ->  H_f, H_m, H_s, L, K, age, gamma, T_peak
ledger (global)                          ->  every creation/destruction of crust, in km3/yr
```

The sheet does not solve for the 3D mantle. The mantle shell supplies (a) basal temperature and
heat flux boundary conditions, (b) a regime flag and (c) a buoyancy anomaly field that produces
dynamic topography and weak basal traction. That is the cost bound: 1 to 5 minutes per 500 Myr.

### 2.2 Mantle thermal evolution (1D parameterised) `design-inference` assembled from cited forms

Energy balance of the convecting mantle (Stevenson, Spohn & Schubert 1983; Korenaga 2006, 2008;
Nimmo 2015 for the core side):

```
M_m c_m dT_m/dt  =  H_rad(t) - Q_surf(t) + Q_cmb(t)                     [W]
M_c c_c dT_cmb/dt = -Q_cmb(t) + H_core(t) + L_ic dM_ic/dt (optional)    [W]
H_rad(t) = M_m sum_i h_i c_i exp(-lambda_i t),  i in {U238, U235, Th232, K40}
```

Decay constants lambda_i = ln 2 / t_half with t_half = 4.468, 0.704, 14.05, 1.248 Gyr
(standard values, `needs-doi-check`, not looked up on this pass). Heat production is calibrated so
the present convective Urey ratio is 0.2 to 0.3 (Korenaga 2008: convective Urey ratio about 0.2,
detailed estimate 0.23 +/- 0.15; mantle heat production about 12 +/- 3 TW in the same author's later
work; both web, `verified-web` record) and the present surface heat flux is 47 +/- 2 TW (Davies &
Davies 2010, web).

**Q_surf from the markers, not from a scaling.** For a mobile lid the surface heat loss is the sum
over columns, so the thermal history is consistent with the plate kinematics the markers carry
(this is the point of Labrosse & Jaupart 2007 and Coltice et al. 2012: plate area-age
distribution controls heat loss):

```
Q_surf = sum_c A_c q_c ,   q_ocean(t) = GDH1 / half-space law, q_cont = q_crust + B/L
```

with continental q = q_c + B/L as in V1's thermal-state page (`from-v1-bib`, about 41 mW m^-2 over
a craton, about 53 over a cooled continent, about 82 behind an arc). For a stagnant lid Q_surf uses
a boundary-layer scaling Nu ~ Ra^beta with beta about 1/3 corrected for the stagnant lid (Solomatov &
Moresi 1997; O'Rourke & Korenaga 2012), because there are no spreading markers to integrate.

Viscosity: eta(T) = eta_0 exp[(E_a/R_g)(1/T_m - 1/T_ref)] (Arrhenius, as in ARCHITECTURE.md);
Rayleigh number Ra = rho g alpha DeltaT D^3 / (kappa eta). Parameter ranges for the Earth run:
present T_p about 1350 C, Archean maximum about 1500 to 1600 C (Herzberg, Condie & Korenaga 2010,
record verified, number from memory, `needs-doi-check`). Never let the core boundary condition
drive anything below the thermal state of the 1D mantle: Q_cmb is positive only if T_cmb > T_m +
adiabat jump.

### 2.3 Lid regime: mobile, episodic, stagnant

Mechanism (read, Foley & Driscoll 2016, section 2.1.1, Eqs. 3 to 6): a viscoplastic lid behaves
Newtonian until the stress reaches the yield stress sigma_y, after which eta_eff = sigma_y /
eps_dot (their Eq. 3). Plate-like behaviour needs convective stress to reach sigma_y;
"convective stresses lower than the yield stress do not form weak plate boundaries, and thus result
in stagnant lid convection". Their scaling: sigma_m ~ eta_m eps_dot_m, eps_dot_m ~ v_m/d,
v_m ~ Ra^(2/3). Eliminating Ra:

```
sigma_conv  ~  (eta kappa)^(1/3) (rho g alpha DeltaT)^(2/3)    (independent of mantle depth d)
tau_yield   =  tau_0 + mu_eff rho_c g z_lith                    (Byerlee/Drucker-Prager, 2.6)
```

(the elimination is `design-inference`, algebra on the read equations). Typical convective stresses are
1 to 100 MPa while lab lithosphere strength is about an order of magnitude higher, which is why
weakening (water, damage, grain-size, strain-softening) is the hard part (Foley & Driscoll 2016;
Bercovici & Ricard 2014 for the damage and inheritance version).

Three regimes (Moresi & Solomatov 1998; Solomatov & Moresi 1997; O'Neill et al. 2007 for episodic):

| Regime | Criterion (ratio r = sigma_conv / tau_yield) | Planet |
|---|---|---|
| Mobile lid | r above the upper critical value | Earth |
| Episodic lid | intermediate, lid stagnates, then overturns (Turcotte 1993; O'Neill et al. 2007; Armann & Tackley 2012 for Venus) | Venus candidate |
| Stagnant lid | r below the lower critical value | Mars, Mercury, Moon |

**Trap flag.** `docs/ARCHITECTURE.md` section 3.1 uses cutoffs 1.0 and 0.45. I found no source
for those two numbers in the papers above (searches returned the regime concept but not the
numeric thresholds; `needs-doi-check`). They must be treated as calibration constants of the
V2 scaling, tuned by the acceptance test "Earth mobile, Venus episodic or stagnant, Mars stagnant",
and documented as such, not cited to Moresi & Solomatov.

**Literature disagreement that V2 inherits.** Valencia et al. (2007) argued plate tectonics is
inevitable on super-Earths; O'Neill & Lenardic (2007) argued the opposite (stagnant lid more
likely) for the same masses; Foley, Bercovici & Landuyt (2012) found the answer depends on damage
physics. The g^(2/3) dependence above shows why: convective stress grows slower with g than
lithostatic yield stress. V2 must expose the regime as an output with a documented uncertainty band
for super-Earths, not a claim.

Climate-tectonic coupling (hot surface stiffens the lid; water weakens it) enters only through
`tau_yield(water, T_surf)` (Foley & Driscoll 2016; Lenardic et al. 2008, cited there, not checked).
Hysteresis means the starting regime matters: Earth must start mobile.

### 2.4 Thermal and compositional lithosphere column

**Ocean floor.** GDH1 (Stein & Stein 1992) is the V2 default; Parsons & Sclater (1977) is the
alternate. V1 read pp. 123 to 126 of Stein & Stein and verified the 365 sqrt(t) m coefficient
(`from-v1-bib`); the rest of the GDH1 coefficients below are as they are widely printed and I could
not re-read them (web confirmed ridge depth 2600 m, asymptote about 5651 m, plate thickness 95 +/-
15 km, basal T 1450 C, alpha 3.1e-5; the explicit formula is `needs-doi-check` against the paper):

```
d(t) = 2600 + 365 sqrt(t)          m, t < 20 Myr
d(t) = 5651 - 2473 exp(-0.0278 t)  m, t >= 20 Myr
q(t) = 510 / sqrt(t)               mW m^-2, young;  q = 48 + 96 exp(-0.0278 t) old
L_th(t) = 2.32 sqrt(kappa t) capped at a (95 km GDH1, 125 km PSM)
```

Half-space thermal contrast integral, used for slab pull and ridge push (derived from erf profile):

```
integral (T_m - T) dz = 2 (T_m - T_0) sqrt(kappa t / pi)
```

V1 noted that its ocean L grew to 125 km where GDH1's plate is 95 km, so the buoyancy law matches
GDH1 only to about 30 Myr (`from-v1-bib`). V2 should pick one plate thickness for both depth and L.

**Continental column buoyancy.** Reuse V1's `continental-buoyancy.md` law verbatim; it was
checked against sources and against Earth columns (`from-v1-bib`, V1 ledger PLT-830 to 836):

```
z = H_f + (1/rho_a) [ sum_pools integral (rho_a - rho_p(z)(1 - alpha T(z))) dz
                      - rho_m0 alpha integral_Moho^L (T_m - T) dz
                      + 0.4 rho_m0 alpha integral_Moho^(Moho+K) (T_m - T) dz ]
rho_a = rho_m0 (1 - alpha T_m),  H_f = -2600 m (rho_a - rho_w)/rho_a - ...
```

(Lachenbruch & Morgan 1990 as printed in Zoback & Mooney 2003; the 0.4 keel compensation is Kaban et
al. 2003; pool densities at 5 km depth 2746, 2662, 2654, 2878, 2966 kg m^-3 for metamorphic, felsic
plutonic, felsic volcanic, mafic volcanic, mafic plutonic with the depth gradients in Christensen &
Mooney 1995 Table 4.) V1's unit tests, which V2 should re-run: free asthenosphere height H_0 2.58 km
vs Zoback & Mooney 2.78 +/- 0.35 km; cratons with 40 to 45 km crust stand 150 to 360 m; hot back-arc
and Cordillera columns 1.4 to 1.6 km; hot-vs-cold elevation at equal crust about 1.6 km (Hyndman &
Currie 2011; V1's law gives 1.85 km, inside tolerance); 126 to 141 m of elevation per km of crust
(Hyndman & Currie 2011).

**Thermal state of a continental column (marker attribute).** V1's model, `from-v1-bib`
(`lithosphere-thermal-state.md`):

```
dL/dt = (L* - L)/tau_h,  tau_h = 10 Myr   (heated: back-arc, plume, rift; L* = max(L_hot, K) or L_hot for rifts)
dL/dt = (L_cold - L)/tau_c, tau_c = a^2/(pi^2 kappa) = 62.8 Myr (a/125 km)^2  (otherwise; 203 Myr for L_cold = 225 km)
```

Heating times of about 10 Myr and cooling over hundreds of Myr match V1's source reading
(McKenzie 1978 thermal time; Hyndman, Currie & Mazzotti 2005 for back-arc weakness by a factor of
more than 10, both `from-v1-bib`). Keels: Jordan (1978) isopycnic tectosphere, depleted and
buoyant, stabilised against convective disruption; V1 started continents with K about 200 km and
L about 225 km. Rifting stretches L and K together: L, K -> L/beta.

**Steady geotherm** (needed for strength integrals): T(z) from the conductive solution with
internal heating, 1350 C at L (V1 ISO-138, `from-v1-bib`). Continental heat-flow floor 41 mW m^-2.

**Continental crust density and thickness.** Christensen & Mooney (1995): average density 2830
kg m^-3, average SiO2 61.8 %, simple-mean thickness 39.2 +/- 8.5 km, area-weighted 41.1 km; shields
and platforms 41.5 km, extended crust 30.5 km, orogens 46.3 km (web, from the paper's summary; the
document and V1's Table 4 are the source for pool densities). A cross-check V2 must hold: total
continental crust volume 7.2 x 10^9 km3 (Stern & Scholl 2010, read, Figure 4 text) over a continental
area fraction of 0.41 (Cogley 1984, `from-v1-bib`) implies a volume-mean thickness near 34 km, so
the 39 to 41 km figures include shield/platform weighting; keep both numbers in the calibration table
and do not tune one to the other.

**Eclogite root and delamination (replaces V1's 70 km cap).** Mafic lower crust past the
garnet-granulite/eclogite pressure becomes denser than mantle (about 3.33 g cm^-3 is the foundering
density, web) and founders (Kay & Kay 1993; Bird 1979 "Continental delamination and the Colorado
Plateau"; Houseman, McKenzie & Molnar 1981; Lee, Luffi & Chin 2011; Lee & Anderson 2015, who put the
arclogite delamination cycle at 10 to 30 Myr, web). V2 rule, physical not a cap:

```
if H_total(crust) > H_ecl (about 50 km, Moho pressure above about 1.4 GPa; V1 PLT-277..280 `from-v1-bib`):
    mantle-lithosphere root + eclogitic lower crust drop with Rayleigh-Taylor time tau_RT = 10 to 30 Myr
    (V1 used 10 Myr, Houseman & Molnar 1997 `needs-doi-check`)
    effect: L -> Moho depth (heating), isostatic rise (Bird 1979), later extension and magmatism
```

The eclogite fraction must be a state variable of the lower-crust marker (mass fraction f_ecl), so
foundering removes mafic volume from the ledger (a mafic sink, not felsic). This prevents V1's
failure where a hard cap sent excess crust to the mantle without a budget.

### 2.5 Gravitational potential energy and the momentum balance (thin viscous sheet)

Derivation (England & McKenzie 1982; Houseman & England 1986; Molnar & Lyon-Caen 1988; Flesch et
al. 2001): treat the lithosphere as a thin sheet over an inviscid asthenosphere, assume vertical
stress is lithostatic, integrate the horizontal force balance over depth. For in-plane axes (x, y)
and top elevation h:

```
sigma_zz(z)  = - integral_z^h rho(z') g dz'                      (lithostatic, "thin-sheet" assumption)
p            = -sigma_zz + tau_zz = lithostatic - (tau_xx + tau_yy)        (incompressible, tau_zz = -(tau_xx + tau_yy))
sigma_xx     = 2 tau_xx + tau_yy - lithostatic ,  sigma_xy = tau_xy
d_j sigma_ij = 0  integrated over z in [-z_c, h]:
d_j( 2 eta_bar (eps_ij + delta_ij eps_kk) )  =  d_i Gamma   (+ basal traction)
Gamma(x) = integral_{-z_c}^{h} integral_z^{h} rho(z') g dz' dz  =  g integral_{-z_c}^{h} rho(z) (z + z_c) dz
```

Gamma (units N m^-1) is the vertically integrated lithostatic pressure, a.k.a. the GPE per unit
area up to a constant. Its gradient is the **gravitational-spreading body force**: a thick column
has larger Gamma and its edge is in deviatoric tension. z_c is a fixed compensation depth below
the deepest lithosphere base (V2: 300 km below the sea-level datum, so that all columns reach the
same asthenospheric pressure). Sign check (1D uniaxial): d(sigma_xx)/dx = dGamma/dx gives
deviatoric tension where Gamma is high, matching Molnar & Lyon-Caen's statement that ranges extend
at their crest while their flanks still shorten. This last sign check and the derivation are
`design-inference`: I did not have the exact printed equation (England & McKenzie's paywalled text),
so the implementing agent must reproduce the Houseman & England (1986) Argand-number benchmark
before trusting signs (section 5, test B2).

On a sphere (radius R, tangential velocity v, Cartesian components with v . n = 0):

```
div_s( 2 eta_bar ( eps_dot + lambda_r (div_s v) P ) )  =  grad_s Gamma  +  f_slab  -  c_b (v - v_b)
eps_dot = sym( P (grad v) P ),   div_s v = tr eps_dot,   div_s u = nabla . u - (n . nabla u . n)
```

Terms:

- **lambda_r (isotropic-part weight).** lambda_r = 1 for any column made of continental material
  (3D incompressibility of a thin sheet, exact plane-stress relation, 2 eta_bar (eps + eps_kk I)).
  For oceanic columns see 2.7: this is where V1's plate sheet and the real Earth differ.
- **Ridge push is already in grad Gamma.** Because Gamma of an oceanic column depends on age
  (thermal density deficit), the integral of grad Gamma from the ridge to a plate at age t equals the
  textbook ridge-push force per unit width (Parsons & Richter 1980, `needs-doi-check`): with the
  Turcotte & Schubert expression F_R = g rho_m alpha (T_m - T_0)(1 + 2 rho_m alpha (T_m - T_0) /
  (pi (rho_m - rho_w))) kappa t, my evaluation at t = 100 Myr gives 4.5 x 10^12 N m^-1, within the
  usual 2 to 4 x 10^12 N m^-1 order. Do not add a separate ridge-push term (double counting).
- **Slab pull f_slab** (2.7).
- **Basal traction -c_b (v - v_b)** with v_b the mantle flow velocity at the base from the
  convection shell; c_b = eta_a / h_a (asthenosphere viscosity over channel thickness). Forsyth &
  Uyeda (1975) found slab pull strongest and ridge push 5 to 10 % of it (web); Conrad &
  Lithgow-Bertelloni (2002) put net upper-mantle slab pull at 70 to 100 % of slab weight with deeper
  slabs acting by suction (web, per Schellart 2004). Keep c_b tunable and check the force fractions as
  an output.
- Total area conserved: integral of div_s v over S^2 is zero only if sources and sinks balance
  (2.7). Net rotation is a null space: impose no-net-rotation (NNR) by projection (5.1 T4).

**Continuity (crustal thickness).** Per material, with explicit sources S_k (m s^-1), the thickness
obeys

```
D H_k / Dt = - H_k div_s v + S_k       i.e.   d(H_k)/dt + div_s(H_k v) = S_k
```

so that with Lagrangian volume markers the felsic volume is conserved between events (2.8). The
Argand number controls plateau growth: for the power-law n > 3 and Ar between 1 and 10 a plateau
forms and then spreads sideways, with Ar about 1 (n = 3) to 3 (n = 10) best matching India-Asia
(Houseman & England 1986; England & Houseman 1986; web summary). The exact prefactor of Ar is
convention-dependent (appendix of Houseman & England 1986, `needs-doi-check`); the benchmark in
section 5 uses the printed convention.

### 2.6 Rheology: Byerlee/Drucker-Prager brittle with strain weakening, ductile creep

**Brittle (Byerlee friction / Drucker-Prager).** Following Byerlee (1978), Brace & Kohlstedt (1980)
for depth-dependent strength and Drucker & Prager (1952) for the multi-axial yield form:

```
tau_y(z, gamma) = C(gamma) cos phi(gamma) + mu(gamma) (1 - lambda_p) rho_c g z      (compression, Pa)
```

Byerlee's two-branch law: tau about 0.85 sigma_n below 200 MPa normal stress; 50 MPa + 0.6 sigma_n
above (as commonly quoted from Byerlee 1978; the numbers themselves are `needs-doi-check` against
the paper). Pore-fluid ratio lambda_p about 0.3 for hydrostatic (design default, `design-inference`).

**Strain weakening (damage).** Accumulated plastic strain gamma, per marker, advected with the
marker (no diffusion):

```
phi(gamma)  = phi_0 - (phi_0 - phi_inf) min(gamma/gamma_c, 1),   C likewise
d gamma/dt  = eps_II_plastic   (while on the yield surface)
healing (optional): d gamma/dt = - gamma/tau_heal   (Bercovici & Ricard 2014: damage memory,
                    dormant weak zones persist; Foley & Driscoll 2016 noting viscoplasticity alone
                    heals instantly)
```

Foley & Driscoll (2016) state the exact reasons: a pure viscoplastic rheology forms plate-like
convection but "fails to form localized strike-slip faults" and "is an instantaneous rheology:
when stresses fall below the yield stress weakened lithosphere instantly regains its strength",
while real dormant weak zones nucleate new subduction (Toth & Gurnis 1998 and Gurnis et al. 2000 as
cited there). V2 therefore includes the damage memory term; the healing time tau_heal is a free
parameter of order 10 to 100 Myr (`design-inference`, to be calibrated against reactivation of old
sutures, e.g. the number of rifts that follow old orogens).

**Ductile (dislocation creep, n = 3 to 3.5).**

```
tau_d(z, eps_II, T) = ( eps_II / A )^(1/n) exp( Q / (n R_g T(z)) )          (Kohlstedt et al. 1995; Hirth & Kohlstedt 2003; Karato & Wu 1993)
```

with olivine, quartzite and diabase flow-law constants taken from Kohlstedt et al. (1995)
(`needs-doi-check` for individual A, Q values; none were read on this pass).

**Vertically integrated viscosity (what the sheet solver sees).**

```
S(x)       = integral_{z_top}^{z_base} min( tau_y(z, gamma), tau_d(z, eps_II, T(z)) ) dz          [N m^-1]
eta_bar    = S / (2 eps_II)            with eps_II floored at eps_0 and eta_bar clamped to
                                        [eta_bar_min, eta_bar_max]
```

where T(z) is the geotherm of the column's (L, K, crust) state. Typical sheet strength S about 10^12
to 10^13 N m^-1 for continental lithosphere (Kohlstedt et al. 1995 and Brace & Kohlstedt 1980, order
of magnitude, `needs-doi-check`). Typical deformation strain rates: about 10^-17 s^-1 in plate
interiors, 10^-14 to 10^-15 s^-1 in boundary zones (order of magnitude, `needs-doi-check`; Gordon
1998 states that about 15 % of Earth's surface lies in diffuse deforming zones, which V1's audit
quotes and V2 must reproduce as an output).

Clamps (eta_bar_min, eta_bar_max, eps_0) are numerical regularisation; they are not auto-reject
rules. The design range is eta_bar_max / eta_bar_min up to 10^4 to 10^6 within one solve; beyond
that a Picard iteration will not converge (5.1 T5).

Spatial weakness: water (hydrated lithosphere, trench outer rise), sediment thickness and low-L
columns reduce S through T(z) and mu; continental interiors with a keel (K > 0 at L about 225 km)
are stiff because the geotherm is cold, which stops the sheet from spreading cratons as readily as
hot orogens. V1 documented that this contrast is required (gap 4), and Hyndman et al. (2005) back-arc
weakness by a factor of more than 10 (`from-v1-bib`).

### 2.7 Oceanic columns, subduction and ridge creation inside a plane-stress sheet `design-inference`

This is the one place a thin viscous sheet cannot do the physics by itself, and it is the root of
V1's "rigid plates, 3 times too much active front" failure being repaired in the wrong way.

**Problem.** The plane-stress sheet conserves 3D volume, so convergence thickens the column.
Oceanic lithosphere does not thicken; it subducts, and a ridge creates new area. On the sphere the
area is fixed, so oceanic area must be created at ridges and destroyed at trenches.

**Closure.** Give each column an area source/sink term s_a (s^-1) and use the Lame-like constitutive
form

```
sigma_bar = 2 eta_bar eps_dot + lambda_bar (div_s v) P ,       lambda_bar = lambda_r * 2 eta_bar
lambda_r = 1               for columns with H_f > H_f,min (continental: thin-sheet incompressible)
lambda_r = r_ocean << 1    for oceanic columns (area created or destroyed in mantle at low cost)
continuity: oceanic mafic thickness H_m = H_oc(t) fixed by age; area change is not thickening:
    div_s v  =  s_ridge - s_sub        in oceanic columns
```

Positive definiteness of the weak form needs 2 eta_bar + 2 lambda_bar > 0 (lambda_r >= 0 is safe).
r_ocean is a calibrated parameter (the viscous cost of area change per unit eta_bar, small because
the sink is the slab sinking into the mantle). Closest precedents: Bird 1999 (faults carry
convergence/subduction), Tackley 2000 and Coltice et al. 2017 (the real 3D mechanism); none do
this closure. It is a design inference: its acceptance test is that (a) global ridge-creation
area equals subduction area, (b) the subduction rate matches Bird's 0.0865 m^2 s^-1 to within the
calibration band, (c) thin-sheet tests for continent-only domains are unchanged (lambda_r = 1).

**Where sinks and sources are located.**

- *Subduction sink* s_sub > 0 where (a) oceanic lithosphere is negatively buoyant (age above roughly
  10 to 20 Myr; Cloos 1993; a crossover for a 7 km crust is about 11 Myr by my half-space
  estimate with 2900 kg m^-3 crust, `design-inference`), and (b) converging: div_s v < 0 with
  strongly convergent normal component. Polarity: the denser column subducts, continental
  columns never subduct (they stack, 2.8, with the collision sink below). Equal-density
  conflicts are resolved by the older plate.
- *Ridge source* s_ridge > 0 where oceanic columns are in extension; new markers are created with age
  0, H_f = 0, H_m = 7 km, H_s = 0 (V1 PLT-104 `from-v1-bib`).
- *Continental break-up* when H_f falls below H_f,min (about 5 km; `design-inference`, to calibrate
  against the width of rifted margins: V1's stretched margin has crust T_n/beta, L/beta and
  proximal/necking/hyperextended domains, `from-v1-bib`). After that the column turns into new
  oceanic structure with an age-zero ridge.

**Slab pull f_slab.** A body force (N m^-2) located at the trench cell, per unit trench length
F_sp(t) and spread over the cell width delta_x:

```
F_sp(t) = eff * g * Delta_m'(t) * l_s * sin(theta)        [N m^-1]
Delta_m'(t) = rho_m alpha (T_m - T_0) * 2 sqrt(kappa t / pi)    [kg m^-2]   (half-space thermal mass deficit)
f_slab  = F_sp(t) n_trench / delta_x,   n_trench = - grad(psi) / |grad(psi)|   (pointing toward the trench; psi is the smoothed subducting-plate indicator)
```

With t = 100 Myr, l_s = 660 km, theta = 90 degrees, eff = 1 this evaluates to 5.7 x 10^13 N m^-1
(my derived calculation, 8.9 x 10^6 kg m^-2 times g times 6.6 x 10^5 m). The net force is a fraction
`eff` after the slab heats, bends, and meets viscous resistance (Conrad & Hager 1999; Conrad &
Lithgow-Bertelloni 2002; Schellart 2004; the effective fraction is a calibrated parameter in the
10 to 100 % window, calibrated so the Pacific plate speed and the subduction-zone mean convergence
62.3 mm yr^-1 emerge). V1 reused 3 x 10^12 N m^-1 as the force to *initiate* subduction (Gurnis,
Hall & Lavier 2004, `from-v1-bib`).

**Subduction initiation** is emergent when F_sp exceeds the local sheet strength at a weak, old,
dense margin (Stern 2004 spontaneous vs induced; V1 `from-v1-bib`; Gurnis et al. 2004). V2 must not
reintroduce V1's Poisson hazards; initiation follows stress and weakness because the sheet already
has both.

**Collision and continental loss.** When two continental columns converge, `s_sub = 0`, the sheet
thickens, and a small area sink removes continental crust at the Earth rate: crust-suturing zones
lose sediment 0.1, subduction erosion 0.3 and deep continental crust 0.3 km3 yr^-1 at about
6,000 to 12,000 km of suture (Stern & Scholl 2010 Table 1, read).

### 2.8 Lagrangian marker-in-cell on S^2 (material points)

Markers are Lagrangian material points (Moresi, Dufour & Muhlhaus 2003; Moresi et al. 2007; Gerya
& Yuen 2003; Gerya 2010). Here they carry **volume**, not mass or area.

Per marker k (see section 3 for units):

```
x_k       : unit vector on S^2 (3 doubles), face index cached
V_f,k, V_m,k, V_s,k : felsic, mafic, sediment-solid volume [m^3]
age_k, gamma_k, L_k, K_k, T_peak_k, f_ecl_k, mat_id_k
```

Advection with a Runge-Kutta scheme on the sphere:

```
x* = normalize( x + 0.5 dt v(x) )   ;   x_new = normalize( x + dt v(x*) )          (RK2; RK4 optional)
v(x) = sum_j N_j(xi, eta) v_j   (the same Q1 shape functions as the solver, tangent-projected: v <- P v)
```

Velocity interpolation matters: Pusok, Kaus & Popov (2017) show some interpolation schemes violate
the divergence constraint and cause marker clumping in incompressible flow. V2's flow is
legitimately compressible in 2D (div_s v != 0 is thickening), so clumping in convergent zones is
physical and is controlled by marker merge/split, not by interpolation tricks.

**Deposit to the grid by Cloud-in-Cell** (partition of unity, exact conservation):

```
V_c = sum_k w_kc V_k  with  sum_c w_kc = 1 for every marker,   H_c = V_c / A_c
```

Using the exact spherical cell area A_c (Girard's theorem, ARCHITECTURE.md) so sum_c A_c = 4 pi R^2.

**Marker population control (conservative).**

| Operation | Rule | Conserves |
|---|---|---|
| Split | if a cell has fewer than n_min markers: split the marker of largest volume into two, each with half of every V and identical attributes, jittered within the cell | exactly (V sums, age, gamma attached) |
| Merge | if more than n_max: merge the two closest markers; V adds; intensive attributes are volume-weighted | exactly (V sums); age/gamma averages are volume-weighted |
| Empty cell | borrow by splitting the nearest neighbour's marker and placing half at the empty cell's centre | exactly in total; sub-cell distribution error is local |
| Ridge/ocean creation | create markers at age 0 only in oceanic columns where s_ridge > 0; volume = H_m,new * A_marker | ledger source (2.11) |
| Trench sink | delete oceanic mafic and sediment volume at rate s_sub; felsic volume deleted only via the ledgered subduction-erosion and collision sinks | ledger sink |

Recommended population (design): n_target 16, n_min 6, n_max 40 per cell. At N = 64 that is about
3.9 x 10^5 markers, at N = 128 about 1.6 x 10^6; at 64 bytes a marker that is 25 MB and 100 MB.
Because the sheet is compressible and markers hold volume, marker density tracks crustal thickness:
7 to 35 to 75 km columns are densities in the ratio about 1 : 5 : 11 for a constant marker volume
unless markers are merged, so merge/split also keeps the thickness field smooth. Do not use a
uniform fixed volume per marker.

**Alternative.** A Finite-Volume upwind flux-form advection of H_f on the cubed sphere also
conserves volume exactly, and the architecture file describes it. It diffuses sharp craton edges
and hotspot tracks, and it carries no history (gamma, age, T_peak) without extra fields. The markers
are the primary store; a FV H field is only a diagnostic (deposit). Choose one as the truth, never
both.

### 2.9 Plate boundary diagnostics (outputs, not inputs)

Bird (2003) PB2002 measures plate-boundary classes (km and share; see the calibration table). V2
measures the same classes from the sheet on its own cells, only as diagnostics:

```
boundary cell:   eps_II > 3 * eps_median   (or gamma > gamma_threshold)
class:  ocean ridge / transform / subduction / continental rift / continental transform / collision / oceanic convergent
        decided from (crust type on each side, sign of normal strain, obliquity of relative velocity)
```

Mean boundary obliquity: ridges are 5 degrees at the length-weighted median and 11.5 on average
(82 % within 20 degrees of orthogonal); subduction zones 21 degrees at median with 49 % within 20
degrees; transform length is 0.71 of ridge length; ridge segments are 75 km median (165 km
length-weighted), transforms 36 km median (V1 measurement of Bird's `PB2002_steps.dat`, 5,819
steps; `from-v1-bib`, V1's own computation). The model's cell spacing (144 km mean, 72 km at
N = 128, see 2.13) is therefore at or above the median ridge segment and cannot resolve a
ridge-transform staircase. A realistic target is class *fractions* within bands (section 4), with
transforms emerging as oblique shear zones, not as hand-built segments.

### 2.10 Thermal evolution of lithosphere per marker

Per marker: age increments; oceanic L_th(t) from 2.4; continental (L, K) by the relaxation of 2.4;
peak temperature recorded for the strata layer. Heating triggers are arcs, back-arcs (overriding
plate within the arc reach of a trench), hotspots and rifts. The marker state is the single source
of heat flow, Airy height and rheology so the three never disagree (V1's separate flow proxy
produced a bake fault at 33.7 mW m^-2, `from-v1-bib`).

### 2.11 Trench crust and sediment budget (ledger)

Reference budget (Stern & Scholl 2010, Table 1, **read**; the AU unit is km3 yr^-1):

| Additions | AU | Losses | AU |
|---|---|---|---|
| Intra-oceanic arcs | 1.5 | Ocean-margin sediment subduction | -1.1 |
| Continental arcs | 1.0 | Ocean-margin subduction erosion | -1.4 |
| Total at ocean-margin subduction | 2.5 | Total at ocean-margin subduction | -2.5 |
| Crust-suturing zones | 0.2 | Suture: sediment -0.1, erosion -0.3, continental crust -0.3 | -0.7 |
| Rifts, hot spots, volcanic rifted margins | 0.5 | Foundering | unknown |
| **Total additions** | **3.2** | **Total losses** | **>3.2** |

Clift, Vannucchi & Phipps Morgan (2009) comparison column: additions 2.98, sediment subduction
1.65, subduction erosion 1.33, total 2.98, continental crust (passive margin subduction) 0.4, total
losses 3.38 (read, same table). Per-length rates (Scholl & von Huene 2009 as quoted by Stern &
Scholl, read): about 60 km3 per km per Myr of crust recycled, split about 25 sediment and about 35
tectonically eroded forearc; over the present about 43,000 km of convergent margins that is about
2.5 AU; sediment subduction averages 15 km3/km/Myr at sediment-accreting margins and about twice
that globally; crustal recycling at suture zones about 115 km3/km/Myr (15 sediment, 50 eroded upper
plate, 50 lower plate loss) over a long-term average suture length of 6,000 km, giving about 0.7 AU.
Arc growth rates: Stern & Scholl quote Reymer & Schubert (1984) at about 30 km3/km/Myr globally,
many arcs 90 to 180 km3/km/Myr at the extreme (read). Table 1's 2.5 AU on 43,000 km implies
about 58 km3/km/Myr, so the long-term average is a mix; keep the arc production as a calibrated
rate with its spread, not one constant.

**Erosion vs accretion gate** (Clift & Vannucchi 2004; web search summary of the paper's text): margins
erode when convergence exceeds 6 +/- 1 cm yr^-1 and the trench sediment cover is under 1 km;
accretion is favoured when convergence is slow (below about 6 to 7.6 cm yr^-1) or trench sediment is
above 1 km. They classified global subduction zones over the last 10 Myr as 43 % accretionary and
57 % erosive. Both cut-offs (6 and 7.6 cm yr^-1) appear in the literature; V2 uses 60 mm yr^-1 and 1 km
as a physically motivated switch, logged in the calibration table as a *transition* with a
smoothed (logistic) form so the budget does not jump (`design-inference`).

Per trench segment i of length l_i, convergence rate v_i, trench sediment thickness h_t,i:

```
Q_ss,i  = l_i v_i h_t,i f_sub,i              sediment subduction (solid volume, m^3 s^-1)
Q_se,i  = l_i e_i * G(v_i, h_t,i)            forearc erosion; e about 35 km3/km/Myr, G in [0,1] the erosive gate
Q_arc,i = l_i m_arc * [slab depth window]    juvenile felsic added; m_arc calibrated; arc forms about 100 to 120 km slab depth
sum_i Q_ss,i  = 1.1 AU (+0.1 at sutures);  sum_i Q_se,i = 1.4 AU (+0.3 at sutures);  sum_i Q_arc,i = 2.5 AU
```

Sediment is not felsic crust; it comes from erosion of felsic crust by the surface layer and so the
felsic ledger balances only through the surface-process source term (3.4). The ocean sediment volume
Earth target is GlobSed 3.37 x 10^8 km3 (`from-v1-bib`), which V1 exceeded by 5 to 6 times with no
subduction.

**Bird (2003) cross-check on trench length.** PB2002 gives 51,310 km of subduction zone; Scholl & von
Huene use about 43,000 km of convergent margin. Use per-km rates, never total km, when comparing.

### 2.12 Dynamic topography, epeirogeny, plumes and LIPs

**Mantle buoyancy shell.** A 2D scalar field delta_T_m(x, t) on the same cubed sphere (a depth-
integrated anomaly) driven by

- cold slab input along subducting trenches: a source proportional to the volume of cold lithosphere
  entering the mantle (Delta_m' of 2.7 times the sinking rate),
- thermal blanketing beneath thick continental lithosphere (Gurnis 1988; Coltice et al. 2007; Zhong et
  al. 2007; Lenardic et al. 2005): heat flux through continental columns is reduced, warming the
  sub-continental mantle over about 50 to 150 Myr (the ARCHITECTURE figure; the magnitude from
  Coltice 2007 and Zhong 2007 is `needs-doi-check`),
- diffusion/advection by a smoothed global flow (Bercovici & Long 2014: slab rollback instability for
  supercontinent dispersal; Rolf, Coltice & Tackley 2012 for continental drift and mantle thermal
  state).

**Dynamic topography** (only the *dynamic* part of surface height, on top of Airy isostasy):

```
h_dyn(x) = C_dyn(lambda) * ( alpha rho_m / (rho_m - rho_w) ) * integral delta_T_m(x, z) dz
```

where C_dyn is the viscous-flow compensation factor. ARCHITECTURE.md uses h_dyn = alpha rho_m D_eff
delta_T_m / (rho_m - rho_w) with no compensation; for delta_T = 100 K, alpha = 3e-5 and D_eff = 300 km
that gives about 1.3 km, i.e. an isostatic-style estimate that is too large by a factor of a few
(a derived check). Kernels from Richards & Hager (1984) and Hager et al. (1985) give the
proper spherical-harmonic response; the cheap V2 approach is a precomputed response with C_dyn about
0.1 to 0.3 for wavelengths 1,000 to 3,000 km (`design-inference`; the amplitude target below is the
check). Slab-driven subsidence of continental interiors (Mitrovica, Beaumont & Jarvis 1989; Gurnis
1993) must be part of the field.

**Observation targets (web, abstracts):**

- Predictive models give about +/- 2 km dominated by 10^4 km wavelengths; observations of oceanic
  residual depth give about +/- 1 km with about 10^3 km wavelengths and only about +/- 500 m at 10^4 km
  (Hoggard, White & Al-Attar 2016; a later paper disputes the long-wavelength amplitude and argues
  about 1000 m, so treat 0.5 to 1 km as the band).
- Colorado Plateau: about 1 km of dynamic uplift in the last 20 Myr over a total of about 2.4 km, the
  rest tectonic (Moucha et al. 2009, web).
- Southern Africa: plateau average elevation about 1000 m, about 500 m above typical cratons (400 to 500
  m); uplift rates about 5 to 30 m/Myr and under 10 m/Myr for plume-driven topography change
  (Lithgow-Bertelloni & Silver 1998; Gurnis et al. 2000; Conrad & Gurnis 2003, Braun 2014; web,
  secondary).
- Dynamic topography changes sea level and continental flooding at order tens of metres to a
  hundred metres (Conrad & Husson 2009; Moucha et al. 2008; Flament et al. 2013; Braun 2010 for the
  review of surface expressions): V2 must apply `h_dyn` to the sea-level reconciliation instead of
  adjusting the sea volume (V1's sea ended 540 to 840 m over datum, `from-v1-bib`).

**Plumes and LIPs.** Discrete objects, not a field:

- Source: CMB margins of the large low-shear-velocity provinces (Burke & Torsvik 2004; Torsvik et al.
  2006: reconstructed LIP eruption sites project to LLSVP margins; web record, the 1 % contour claim
  is `needs-doi-check`). Primary versus secondary hotspots (Courtillot et al. 2003: about 7 of about 49
  qualify as primary, `needs-doi-check`).
- Plume head arrival raises a swell of about 1,000 to 2,000 km diameter (Richards, Duncan &
  Courtillot 1989; Campbell & Griffiths 1990) and then leaves a track on the moving lithosphere (Morgan
  1971; Sleep 1990, 2006). V2 parameters: head radius 500 to 1,000 km (design range), buoyancy flux
  per plume from Sleep (1990) (`needs-doi-check` for the numbers).
- LIP definition (Bryan & Ernst 2008, web abstract): area above 0.1 Mkm2, igneous volume above 0.1
  Mkm3, maximum lifespan about 50 Myr, intraplate setting, pulses of 1 to 5 Myr during which more than
  75 % of the volume is emplaced. Dyke swarms, sill provinces, silicic LIPs, tholeiite-komatiite
  associations are included in the definition.
- Rate: about one LIP every 20 Myr over the Proterozoic-Phanerozoic continental record, about one every
  10 Myr over the last 150 Myr (Coffin & Eldholm; Ernst & Buchan 2001; as summarised in Bryan & Ernst
  2008 review text, web secondary), with strong clustering in the last 300 Myr and links to
  supercontinent breakup (Ernst 2014 book `verified-web` via publisher page).
- Emplacement is a **mafic volume source** in the ledger (flood basalt as H_m on the surface plus a
  keel-erosion term on L): it is not a felsic addition.

**Why plumes are discrete.** They are 100 to 2,000 km features that cannot be resolved by a 144 km
mean-spacing field; they are advected relative to the lithosphere and need exact position
bookkeeping.

### 2.13 Discretisation notes for the equal-angle cubed sphere, N = 64 to 128

Numerical facts computed for this page (exact spherical-excess areas, radius 6371 km):

| N | cells | sum of A_c / 4 pi (check) | mean spacing sqrt(4 pi R^2 / n) | face-centre spacing R pi/(2N) | corner spacing | max/min cell area |
|---|---|---|---|---|---|---|
| 24 | 3,456 | 1 +/- 2e-16 | 384 km | 417 km | 356 km | 1.368 |
| 48 | 13,824 | 1 +/- 3e-16 | 192 km | 208 km | 177 km | 1.391 |
| 64 | 24,576 | 1 +/- 2e-16 | **144 km** | **156 km** | 132 km | 1.397 |
| 128 | 98,304 | 1 +/- 6e-16 | **72 km** | **78 km** | 66 km | 1.406 |

So the brief's "about 155 km" for N = 64 is the face-centre spacing; the area-mean is 144 km (the
architecture file's figure). Quote both in logs. Cell area varies by a factor 1.4 across a face: a
good thing (very close to equal area, no polar singularity) but the CFL step must use the smallest
cell.

Recommended discretisation (design, to confirm against `07-numerics-cubedsphere-sdf-gpu.md`):

- **Solver unknowns on mesh nodes, markers in cells (element = cell).** Q1 bilinear finite elements
  on the six faces, conforming across seams, 6 N^2 + 2 nodes (24,578 at N = 64; 98,306 at N = 128),
  3 Cartesian velocity components per node with tangency enforced by projection P v. Exact
  isoparametric geometry (nodes on the sphere); 2 x 2 Gauss points per element read their material
  from markers (the Moresi et al. 2003 integration-point idea). Cell-centred FV is a valid
  alternative if the team already has it (Ronchi et al. 1996; Rancic, Purser & Mesinger 1996 for
  gnomonic vs conformal cubed sphere). The seam handling of non-orthogonal axes and valence-3 cube
  corners is explicitly avoided by working in 3D Cartesian components.
- **Linear algebra.** The operator div_s(2 eta_bar (eps + lambda_r tr eps P)) is symmetric positive
  semi-definite (no pressure unknown, thanks to the plane-stress closure), so use preconditioned CG
  with a geometric multigrid preconditioner (2 x 2 coarsening is native on the cubed sphere). The null
  space (3 Killing rotations on S^2) is removed by projection (NNR). Picard outer iteration on
  eta_bar(eps_II) with under-relaxation; Newton-Krylov for stiff cases. ARCHITECTURE.md's
  "damped Picard-Gauss-Seidel" is too slow for eta contrasts above 10^3 (5.1 T5).
- **Time step.** dt = min(CFL * dx_min / |v|_max, 0.1 * tau_Maxwell-like limits of explicit
  source terms). For v_max = 20 cm yr^-1 = 6.3 x 10^-9 m s^-1 and dx_min = 132 km (N = 64), CFL = 0.5
  gives dt about 0.33 Myr (about 1,500 steps per 500 Myr); at N = 128 about 0.16 Myr (about 3,000
  steps). A derived calculation; adaptive dt is a stability control, not an automatic rule.
- **Viscosity averaging.** Harmonic or geometric averaging of eta_bar from markers to Gauss points,
  not arithmetic, for contrasts above 10^2 (general MIC practice, Gerya 2010; `needs-doi-check` for
  the specific recommendation).
- **Mantle shell** shares the same mesh (one scalar, explicit diffusion, no solve).

---

## 3. State fields and exact conservation laws

### 3.1 Where each quantity lives

| Field | Symbol | Unit | Store | Evolves by | Conserved? |
|---|---|---|---|---|---|
| Position | x_k | unit vector | Marker | RK2/RK4 advection by v, normalise | n/a |
| Felsic volume | V_f,k | m^3 | Marker | Lagrangian; split/merge; explicit ledger fluxes only | **Yes, between ledger events** |
| Mafic volume | V_m,k | m^3 | Marker | ridge creation, trench sink, LIP source, foundering sink | Ledger |
| Sediment solid volume | V_s,k | m^3 | Marker | surface-process source, trench sink | Ledger |
| Eclogite fraction | f_ecl,k | 1 | Marker | metamorphic kinetics, foundering | intensive |
| Crust age | age_k | s | Marker | d age/dt = 1 | intensive |
| Thermal lithosphere | L_k | m | Marker | 2.4 relaxation | intensive |
| Keel thickness | K_k | m | Marker | rifting scales with L | intensive |
| Damage/plastic strain | gamma_k | 1 | Marker | integrated eps_II (plastic), optional healing | intensive |
| Peak temperature | T_peak,k | K | Marker | max | intensive |
| Thickness, density, moment | H_c, rho_c, Gamma_c | m, kg m^-3, N m^-1 | Grid (deposit) | diagnostic from markers by CIC | derived |
| Velocity | v_j | m s^-1 | Grid node | solved each step | n/a |
| Viscosity | eta_bar | Pa s m | Grid (Gauss) | from state and eps_II | n/a |
| Mantle anomaly | delta_T_m | K | Grid | 2.12 source, diffusion | heat (budget) |
| Dynamic topography | h_dyn | m | Grid | from delta_T_m | derived |
| Mantle T, CMB T, Urey | T_m(t), T_cmb(t) | K | Global scalars | 2.2 ODEs | energy |
| Plumes | (x_p, t_start, r_head, B_p, status) | various | Discrete list | advected relative to lithosphere | Ledger (volume) |
| Ledger | Q_* | m^3 s^-1 | Global | exact accumulation of every flux | audit |

### 3.2 Exact conservation laws (acceptance tests the Rust code must pass)

1. **Area:** sum_c A_c = 4 pi R^2 to machine precision (verified for the mesh above to 2e-16
   relative); surface integral of div_s v equals integral of (s_ridge - s_sub) dA (global
   consistency), and net ridge-created area equals net subduction-destroyed area over a run to the
   marker count's resolution.
2. **Felsic volume:** sum_k V_f,k(t) = V_f(0) + integral of ledger felsic fluxes, relative error below
   1e-12 per step in f64, exactly zero drift from advection, deposit, split, merge. Ledger felsic
   sources: continental and oceanic arc addition (positive), rift/hotspot juvenile addition (positive);
   sinks: subduction erosion at margins (negative), collision-zone loss (negative), delamination of the
   felsic fraction of an eclogite root if any (negative), conversion by erosion into sediment (negative
   for felsic, positive for sediment).
3. **Sediment solid volume:** conserved with surface-process source and trench sink; porosity is a
   separate diagnostic (V1 shale: phi_0 = 0.5, c = 5.0e-4 m^-1, grain density 2720 kg m^-3,
   `from-v1-bib` PLT-833).
4. **Mafic volume:** non-conserved by design; a ledger audit lists ridge creation, trench loss,
   LIP emplacement, foundering.
5. **Isostatic mass:** each column's compensated mass equals the reference column's mass to numerical
   tolerance after settling.
6. **Energy:** d/dt(M_m c_m T_m) = H_rad - Q_surf + Q_cmb with Q_surf computed from the marker
   heat flow integrated over the columns; closed to numerical tolerance.
7. **Torque:** NNR imposed; the net torque from driving forces on the lithosphere is balanced by
   basal traction to numerical tolerance and reported.

### 3.3 Fields shared with other layers

Per cell hand-off to the surface/climate layers: H_f, H_m, H_s, L, K, age, T_peak heat flow,
h_dyn, dh/dt, ledger. Never the markers themselves; the surface stage works on the deposit.

### 3.4 Ledger format

An append-only event table per step: (step, source id, material, km3 added or removed, cell ids,
cause id), sums by cause matching section 2.11. It is also the object the calibration harness
compares to Earth's budget.

---

## 4. Quantitative calibration table

Columns: Parameter | V2 value or range | Earth target | citation and tag. A value is *design*
(`design-inference`) when the Earth column is blank; calibration then needs a benchmark.

### 4.1 Plate boundaries and kinematics

| Parameter | V2 value/range | Earth target | Citation and tag |
|---|---|---|---|
| Plate count (observable) | emergent | 52 plates in PB2002 | Bird 2003, `verified-web` |
| Boundary length total | emergent | about 260,500 km (V1 recorded 260,487) | Bird 2003 Table 3, `verified-web`; V1 `from-v1-bib` |
| Subduction zone share | emergent output | 19.7 % (51,310 km), mean speed 62.3 mm/yr; accept 15 to 25 % | Bird 2003 Table 3 (web summary, `verified-web`); V1 target band 15 to 25 % `from-v1-bib` |
| Oceanic spreading ridge share | emergent | 25.8 % (67,338 km), 46.6 mm/yr | Bird 2003, `verified-web` |
| Oceanic transform share | emergent | 18.3 % (47,783 km), 40.5 mm/yr | Bird 2003, `verified-web` |
| Continental rift share | emergent | about 10.5 % (27,472 km) | Bird 2003 (secondary), `verified-web` for share, `needs-doi-check` for km |
| Continental transform share | emergent | 10.0 % (26,132 km), 24.7 mm/yr | Bird 2003, `verified-web` |
| Continental convergent (collision) share | emergent | 8.8 % (23,003 km), 26.2 mm/yr | Bird 2003, `verified-web` |
| Oceanic convergent, no Benioff zone | emergent | 6.7 % (17,449 km), 17.6 mm/yr | Bird 2003, `verified-web` |
| Total transform (ocean + continental) | emergent | 28.3 to 28.4 %; transform length 0.71 of ridge length | Bird 2003; V1 measure of `PB2002_steps.dat` `from-v1-bib` |
| Ridge-segment length | not resolved at N = 64/128 | median 75 km, length-weighted 165 km; transform median 36 km | V1 measure, `from-v1-bib` |
| Ridge obliquity | emergent | 5 deg median, 82 % within 20 deg of normal | V1 measure, `from-v1-bib` |
| Subduction obliquity | emergent | 21 deg median, 49 % within 20 deg | V1 measure, `from-v1-bib` |
| Ocean area production | emergent | 0.108 m2/s (about 3.4 km2/yr); ridges +0.0953, subduction -0.0865 m2/s | Bird 2003, `verified-web` |
| Diffuse deforming area | emergent | about 15 % of Earth's surface | Gordon 1998 as quoted by V1, `from-v1-bib` (record `verified-web`) |
| Active front length (vs V1) | emergent | island-arc front about 14,500 km; collision fronts 6,000 to 12,000 km | V1 gap audit, `from-v1-bib` |
| Subduction share within oceans | emergent | ocean-ocean share of subducting boundary 0.35 | Stern & Scholl 2010 as used in V1, `from-v1-bib` |
| RMS plate speed (area-weighted) | 4 to 8 cm/yr (design window) | global RMS fluctuated between about 5 and 10 cm/yr over 200 Myr; continental about 3 cm/yr; per-plate median about 4 cm/yr; plates with more than 25 % craton about 2.8 cm/yr; fastest plates about 8.5 cm/yr | Zahirovic et al. 2015, `verified-web` (read) |
| Present-day global RMS speed | calibrate | not a single number in the paper; take the 0 Ma value from a NNR plate model (needs a dataset pull) | Zahirovic 2015; value `needs-doi-check` |
| Convergence at subduction (mean) | emergent | 62.3 mm/yr | Bird 2003, `verified-web` |
| Collisions per 100 Myr | 2 to 6 (V1 M7) | V1 measured 1.80; arc-continent sutures 15 to 46 per 100 Myr (also quoted 19 to 39) | V1 `from-v1-bib`; Macdonald et al. 2019 `verified-web` (record), the counts are V1's reading |
| Largest landmass share | at least 0.12 | M2 | V1 `from-v1-bib` |

### 4.2 Ocean floor

| Parameter | V2 value/range | Earth target | Citation and tag |
|---|---|---|---|
| Mean seafloor age | emergent | 64.2 Myr (Seton 2020), 63.8 (Muller 2008), 61.8 (1997) | Seton et al. 2020, Muller et al. 2008, `verified-web` (web) |
| Basin means | emergent | Atlantic 69.2, Pacific 65.7 Myr | Seton et al. 2020, web |
| Age-area distribution | emergent | near-triangular (more young than old) with Earth-specific deviations | Parsons 1982; Coltice et al. 2012, `verified-web`; shape claim `needs-doi-check` |
| Oldest in-situ ocean floor | emergent | about 180 Myr | `needs-doi-check` (from memory) |
| Ridge depth / old ocean depth | 2600 m / 5651 m | GDH1 | Stein & Stein 1992, `from-v1-bib` (365 sqrt t read by V1) |
| Plate thickness | 95 km (GDH1) or 125 km (PSM) | 95 +/- 15 km | Stein & Stein 1992, web; PSM `from-v1-bib` |
| Basal temperature | 1350 C | 1450 +/- 250 C in GDH1 | Stein & Stein 1992, web |
| Ocean crust thickness | 7 km | 7 km | V1 PLT-104 `from-v1-bib` |
| Ocean crust negative buoyancy age | 10 to 20 Myr (my estimate 11) | 10 to 20 Myr | Cloos 1993, `verified-web` (record), value `design-inference` |
| Ridge push F_R at 100 Myr | derived 4.5e12 N/m | order 2 to 4e12 N/m | Parsons & Richter 1980 `needs-doi-check`; Turcotte & Schubert 2014 `verified-web` |
| Slab pull F_sp gross at 100 Myr, 660 km | derived 5.7e13 N/m x eff | net much lower | Forsyth & Uyeda 1975; Conrad & Hager 1999 `verified-web` (record) |
| Ocean heat flow | GDH1 | young 510/sqrt(t) mW/m2 | Stein & Stein 1992, `needs-doi-check` for coefficient |
| Total surface heat flow | emergent | 47 +/- 2 TW | Davies & Davies 2010, `verified-web` (web) |

### 4.3 Continental crust and lithosphere

| Parameter | V2 value/range | Earth target | Citation and tag |
|---|---|---|---|
| Mean continental crust density | 2830 kg/m3 | 2830 kg/m3 | Christensen & Mooney 1995, `verified-web` (web) |
| Mean thickness (unweighted / weighted) | emergent | 39.2 +/- 8.5 km / 41.1 km | Christensen & Mooney 1995, web |
| Thickness by province | emergent | shield/platform 41.5, extended 30.5, orogen 46.3 km | Christensen & Mooney 1995, web |
| Continental area share | emergent | 0.41 | Cogley 1984, `from-v1-bib` |
| Continental crust volume | emergent | 7.2e9 km3 | Stern & Scholl 2010, read |
| Elevation per km of crust | emergent | 141 +/- 27 (stable, 40 km) and 131 +/- 12 (Cordillera, 33 km) m/km | Hyndman & Currie 2011, `from-v1-bib` |
| Hot vs cold lithosphere at equal crust | emergent | about 1.6 km (law gives 1.85 km) | Hyndman & Currie 2011, `verified-web` |
| Free asthenosphere height H_0 | 2.58 km | 2.78 +/- 0.35 km | Zoback & Mooney 2003, `from-v1-bib` |
| Craton height, 40 to 45 km crust | emergent | 150 to 360 m | CRUST1.0 via V1, `from-v1-bib` |
| Keel compensation | 0.4 | 0.4 (Archean 1.5 to 2.7 %, Proterozoic 0.6 to 1.4 % density anomaly) | Kaban et al. 2003, `verified-web` |
| Craton L / K | 225 km / 200 km start | 200 to 250 km | V1 thermal state, Jordan 1978 `verified-web` |
| Hot lithosphere thickness | 50 to 60 km | 50 to 60 km | V1 thermal state, `from-v1-bib` |
| Heat flow | emergent | craton about 41, cooled continent about 53, back-arc about 82 mW/m2 | V1 thermal state, `from-v1-bib` |
| Heating / cooling relaxation | 10 Myr / 62.8 (a/125)^2 Myr | McKenzie thermal time | V1, `from-v1-bib` |
| Root removal | 10 to 30 Myr | 10 to 30 Myr arclogite cycle | Houseman & Molnar 1997 (V1), Lee & Anderson 2015, `verified-web` (web) |
| Land above 2 km | emergent | at most 0.12 of land; about 0.05 by rock (V1 M4) | V1 gap audit, `from-v1-bib` |
| Coast with high ground | emergent | at most 0.15 (V1 M5) | V1, `from-v1-bib` |
| Continental crust under sea | emergent | at most 0.25 (V1 M3) | V1, `from-v1-bib` |
| Land share | emergent | 0.26 to 0.32 (V1 M1) | V1, `from-v1-bib` |

### 4.4 Trench budget

| Parameter | V2 value/range | Earth target | Citation and tag |
|---|---|---|---|
| Arc addition, intra-oceanic / continental | calibrated | 1.5 / 1.0 km3/yr | Stern & Scholl 2010 Table 1, read, `verified-web` |
| Suture addition | calibrated | 0.2 km3/yr | same |
| Rift/hotspot/rifted-margin addition | calibrated | 0.5 km3/yr | same |
| Total additions | emergent | 3.2 km3/yr (2.98 in Clift et al. 2009) | same; Clift et al. 2009 `verified-web` (read in Stern & Scholl table) |
| Sediment subduction (ocean margins) | calibrated | 1.1 km3/yr (1.65 total, Clift 2009) | same |
| Subduction erosion (ocean margins) | calibrated | 1.4 km3/yr (1.33 total, Clift 2009) | same |
| Return flux at ocean margins | emergent | 2.5 km3/yr | same; Scholl & von Huene 2009 `verified-web` |
| Suture losses | calibrated | sediment 0.1, erosion 0.3, continental crust 0.3 | same |
| Per-length recycling | calibrated | about 60 km3/km/Myr (25 sediment + 35 eroded) | Scholl & von Huene 2009 via Stern & Scholl, read |
| Convergent margin length | PB2002 emergent | about 43,000 km (S&vH) vs 51,310 km (Bird) | Stern & Scholl; Bird 2003 |
| Erosion gate | 60 mm/yr and trench sediment under 1 km | 6 +/- 1 cm/yr and under 1 km; 57 % erosive / 43 % accretionary margins | Clift & Vannucchi 2004, `verified-web` (web, the numbers) |
| Ocean sediment inventory | emergent | 3.37e8 km3 (GlobSed) | V1 `from-v1-bib` |
| Arc production | calibrated spread | about 30 km3/km/Myr average; 90 to 180 at the high end | Reymer & Schubert 1984 via Stern & Scholl, read; the original is `needs-doi-check` |

### 4.5 Mantle, regime, dynamic topography, plumes

| Parameter | V2 value/range | Earth target | Citation and tag |
|---|---|---|---|
| Surface heat flow | emergent | 47 +/- 2 TW | Davies & Davies 2010, web |
| Convective Urey ratio | emergent | about 0.2 (0.23 +/- 0.15); bulk 0.35 | Korenaga 2008, `verified-web` (web) |
| Mantle heat production | tuned | about 12 +/- 3 TW (Korenaga's later estimate) | `verified-web` (web, secondary) |
| Mantle potential temperature | evolving | about 1350 C now, up to 1500 to 1600 C early | Herzberg et al. 2010, `needs-doi-check` for the numbers |
| Regime thresholds | calibrated | Earth mobile; Venus episodic or stagnant; Mars stagnant | Moresi & Solomatov 1998; Solomatov & Moresi 1997; O'Neill et al. 2007; Foley & Driscoll 2016 (all `verified-web`); ARCHITECTURE 0.45/1.0 `needs-doi-check` |
| Convective stress | emergent | 1 to 100 MPa | Foley & Driscoll 2016, read |
| Dynamic topography amplitude | 0.5 to 1 km (compensation C_dyn about 0.1 to 0.3) | oceanic residual depth about +/- 1 km (10^3 km wavelengths), about +/- 0.5 km (10^4 km) | Hoggard et al. 2016, `verified-web` (web) |
| Colorado Plateau epeirogeny | emergent | about 1 km dynamic uplift in last 20 Myr, total about 2.4 km | Moucha et al. 2009, `verified-web` (web) |
| Southern Africa plateau | emergent | about 1000 m elevation, about 500 m above typical craton; 5 to 30 m/Myr | Lithgow-Bertelloni & Silver 1998; Gurnis et al. 2000 (web secondary) |
| Supercontinent blanketing | emergent | warming over about 50 to 150 Myr (ARCHITECTURE figure) | Gurnis 1988; Coltice et al. 2007; Zhong et al. 2007, magnitudes `needs-doi-check` |
| LIP rate | emergent | about 1 per 20 Myr long-term; about 1 per 10 Myr last 150 Myr | Bryan & Ernst 2008 review text (web secondary); Coffin & Eldholm 1994 |
| LIP definition | thresholds | area above 0.1 Mkm2, volume above 0.1 Mkm3, pulse 1 to 5 Myr (more than 75 % of volume), lifespan about 50 Myr | Bryan & Ernst 2008, `verified-web` (web abstract) |
| Plume head radius | 500 to 1000 km | head 1000 to 2000 km diameter | Richards et al. 1989; Campbell & Griffiths 1990, number `needs-doi-check` |

---

## 5. Known numerical traps and how V2 avoids V1's failures

### 5.1 Traps (T) and their fix

**T1. Plates as polygons (V1 G2).** V1's lattice plates cannot form ridge-transform geometry, trench
faces or realistic active fronts (3 times too long; subducting 31 to 36.6 % vs 19.7 %). V2 has no
plate polygons: boundaries are cells where eps_II or damage gamma exceed a threshold. Plate boundary
class fractions are *outputs*, checked against the Bird table in 4.1. Failure mode to avoid: tuning
boundary-class fractions by adding geometry rules (V1 PLT-502 style), which hides that the
mechanics is wrong. If the classes will not come out, the lever is the rheology and slab pull, not a
rule.

**T2. Rigid-plate stress concentration.** In a continuum viscoplastic model, the plate interior has
eta_bar_max and the boundary has eta_bar_min; a clamp pair too close together gives a "plate" that
deforms (as seen in Gordon 1998's 15 % diffuse areas) and one too far apart makes the solver
ill-conditioned. Recommended starting contrast 10^4. The diffuse fraction is a check, not a
parameter.

**T3. Plane-stress sheet cannot subduct (V1 had to hard-code it).** Unless an area source/sink is
added, convergence thickens oceanic crust and the model produces ocean "mountain belts" instead of
trenches. Section 2.7's lambda_r closure plus the subduction sink fixes this; it is a design
inference and has the largest uncertainty in this page. Fallback if it fails the plate-speed and
sink-balance tests: treat oceanic columns as incompressible in 2D (div v = 0 within the interior) with
sink/source only on explicit boundary cells identified by the age/density rule (Cloos 1993), which is
closer to SHELLS (Bird 1999) than to Tackley (2000).

**T4. Null space and net rotation.** Without boundary tractions the solution is defined up to a
rigid rotation (3 DOF on S^2). Project them out (no-net-rotation) in the linear solve or CG stalls and
the drift moves all markers. Torque balance (3.2 item 7) is a diagnostic, not a constraint.

**T5. Solver choice.** Gauss-Seidel or Jacobi converges in O(N^2) iterations for an elliptic operator;
with viscosity contrasts above 10^3 it effectively stalls. ARCHITECTURE.md's "damped
Picard-Gauss-Seidel" will pass tests at N = 24 and fail at N = 64 to 128 where it matters. Use
multigrid-preconditioned CG, under-relaxed Picard (damping 0.5 to 0.7), floor eps_II.

**T6. Mesh-dependent strain localisation.** Strain-softening with a local damage variable makes the
shear-zone width mesh dependent: at 144 km (N = 64) the narrowest zone is one cell. Control by (a)
smoothing gamma over one cell radius on deposit (a non-local regularisation), (b) accepting that
boundaries are 1 to 2 cells wide, and (c) validating with a convergence test N = 48/64/96/128 on the
same case (boundary-class fractions must not drift by more than the calibration band). The
healing/memory term (2.6) is what lets old sutures reactivate.

**T7. Marker clumping and voids (Gerya & Yuen 2003; Pusok et al. 2017).** In compressible 2D flow
convergence is physical and density tracks thickness; the failure is a cell with 0 markers or 100.
The split/merge rule in 2.8 enforces [n_min, n_max] while keeping total felsic volume exactly. Test: run
a collision of two continents of 36 km crust at 5 cm/yr for 50 Myr and check zero empty cells and
max/min volume per marker within 10x; also check conservation to 1e-12.

**T8. Marker-to-grid conservation.** Use CIC (partition of unity), never nearest-neighbour with
divide-by-count. A nearest-neighbour deposit changes thickness jumps by n/(n+1) steps per marker
boundary crossing and breaks area-thickness consistency.

**T9. Cubed-sphere seams.** Seven things go wrong at edges and corners: (1) coordinate lines are
non-orthogonal (up to 120 degrees at the 8 cube corners); (2) valence-3 corner nodes; (3) metric
terms change across faces; (4) face-local (u, v) components of vectors are discontinuous across
edges; (5) marker location needs a robust "which face" step; (6) gradient stencils cross seams; (7)
CFL set by the smallest cell. Work with 3D Cartesian vectors with tangency projection, share seam nodes
(conforming mesh), and locate markers by projecting x to the cube face of the largest absolute
component. Cell area ratio is 1.40 on all N (table 2.13), so dt follows the smallest cell.

**T10. Double counting of driving forces.** Ridge push is inside grad Gamma; adding a separate ridge-push
term double counts. Slab pull acts as a trench body force; the mantle drag c_b term must not also
include slab suction unless the 2D mantle shell was told. Verify with the "forces as output" report
(Forsyth & Uyeda 1975 fractions) rather than trusting each term.

**T11. Sediment budget by omission (V1 G3).** V1 let all sediment accrete onto the overriding column
and subducted none; the ocean ended with 5 to 6 times Earth's sediment and a sea 540 m too high.
V2's trench ledger (2.11) is part of the first design and the ledger audit (3.4) compares to Table 1
of Stern & Scholl 2010 every run. Equally avoid the reverse: sub80-style subducting the sediment alone
did not hold the continents (V1) because arc crust production also has to match; the ledger must
treat additions and losses together.

**T12. Hard caps in place of physics (V1 G1).** V1's 70 km crust cap, 200 km same-plate reach and 50 km
collapse floor all hid the missing GPE-driven spreading and delamination. V2 has no crust cap: thick
columns spread (Gamma gradient), cool and strong ones resist (rheology), and an eclogite root
founders on a physical timescale. Numerical clamps (viscosity bounds, strain-rate floor) are
regularisation of the solver, not rules about outcomes.

**T13. Land above 2 km and high coasts (V1 M4/M5).** V1's land above 2 km grew to 0.27 to 0.41 of land.
The three physical removers V2 includes are GPE spreading (Argand number test), thermal isostasy and
root removal, and trench consumption of arc/forearc crust. Acceptance: M4 at most 0.12 and M5 at most
0.15 on the same 24 runs V1 used as the base; if not met, report which remover is under-acting
rather than adding a rule. Remember that V1's mid-model "hot collapse" cut the high ground from 0.29
to 0.17 but raised sea level by 200 to 280 m and drowned crust (M3 0.358 to 0.484) until the trench budget
landed: the three must land together.

**T14. Thermal isostasy without a correct sea level frame.** V1 left thermal isostasy off for months
because no frame was right while the sea stood 538 to 861 m over datum. V2 couples sea level to the
ocean volume and to h_dyn with the buoyancy law of 2.4 (H_0 = 2.58 km) from the first run.

**T15. Dynamic topography double counting.** h_dyn is added once, outside Airy isostasy and outside
flexure. If both the lithosphere thermal state and delta_T_m represent the same hot region (e.g. a
plume head also sets L to L_hot), the uplift counts twice. Rule of thumb: delta_T_m is mantle below
the lithosphere; L is the thermal lithosphere. The plume heats L only through the explicit
heating relaxation of 2.4.

**T16. Regime thresholds unsourced.** The 1.0 and 0.45 cutoffs in ARCHITECTURE.md are not in any paper I
found. Replace with calibrated constants and a documented acceptance test. Also note the g^(2/3)
sensitivity and the literature disagreement for super-Earths (2.3).

**T17. Heat budget and lid regime inconsistent.** In stagnant lid the Q_surf cannot be integrated from
spreading markers; use the boundary-layer scaling. Switching regime mid-run needs a conservative blend
of Q_surf so that T_m is continuous.

**T18. Ocean thickness mismatch.** GDH1 plate thickness is 95 km; V1's ocean L reached 125 km
(PSM). Choose one set (V2: 95 km everywhere, or PSM everywhere), and keep the depth law, heat-flow law
and L the same.

**T19. Time step vs events.** The dt above (0.16 to 0.33 Myr) is coarse for arcs and delamination
(10 Myr time scales are resolved) but too coarse for seconds-scale events; do not simulate earthquakes.
Operator splitting order per step: (1) rheology and solve v; (2) advect markers; (3) deposit; (4)
sources/sinks and ledger; (5) thermal relaxation; (6) isostasy and dynamic topography; (7) surface
processes (other layer).

**T20. Rules about the rules.** This page specifies no automatic refusal, back-off, retry cap,
auto-revert or quarantine rule. If a divergence guard that aborts or reverts a run is wanted it needs
founder approval (Graphide core rule). Adaptive dt for stability is a numerical control, not an
automatic rule.

### 5.2 Acceptance test list for the implementing agent

| # | Test | Pass criterion | Source |
|---|---|---|---|
| B1 | Mesh areas | sum A_c / 4 pi within 1e-15; max/min 1.40 | this page 2.13 |
| B2 | Thin sheet indentation, power-law n = 3, Ar = 1 to 10 | plateau forms then spreads; Ar about 1 (n = 3) best for India-Asia | Houseman & England 1986; England & Houseman 1986 |
| B3 | 1D spreading of a thickened ridge on a sheet | decay agrees with the nonlinear-diffusion analogue to 5 % | `design-inference`; no source |
| B4 | NNR | net rotation 0 to 1e-12 rad/s | this page |
| B5 | Marker conservation (advect, split, merge, deposit) | 1e-12 relative felsic volume | this page |
| B6 | Collision test (T7) | no empty cell, 10x volume range | this page |
| B7 | Buoyancy law | 6 tests of 2.4 within 350 m | V1 `from-v1-bib` |
| B8 | Subduction ledger | additions 3.2, ocean-margin losses 2.5 (+/- 30 %), sediment 1.1, erosion 1.4 | Stern & Scholl 2010 |
| B9 | Plate boundary shares | subduction 15 to 25 %, ridge 20 to 30 %, transform 25 to 30 %, collision 5 to 12 % | Bird 2003 |
| B10 | Ocean age | mean 55 to 75 Myr, near-triangular | Seton 2020 |
| B11 | Mobile/episodic/stagnant | Earth, Venus, Mars classes | O'Neill 2007; Foley & Driscoll 2016 |
| B12 | Epeirogeny | a plume-head or slab-edge setup gives 0.5 to 1 km in 10 to 30 Myr at 5 to 30 m/Myr | Moucha 2009; Gurnis 2000 |
| B13 | V1 M1 to M7 bands on 24 seeds | table 1.2 | V1 |
| B14 | Convergence test N = 48/64/96/128 | boundary-class fractions within bands, no drift | this page |

The bands for B9 are the brief's calibration spread around Bird's values (the numbers 15 to 25 % for
subduction are V1's own band), not a literature statement.

---

## 6. Peer-reviewed references

Format: authors, year, title, venue, DOI/URL, tag. Tags follow the table at the top. "(read)" means
the full text was parsed in this session; "(web)" means a search summary was used; "(record)" means
Crossref confirmed the bibliographic record only.

### 6.1 Thin-sheet lithosphere, continuum and viscoplastic plate generation

1. England, P., McKenzie, D., 1982. A thin viscous sheet model for continental deformation.
   Geophys. J. R. Astron. Soc. 70(2), 295-321. DOI 10.1111/j.1365-246X.1982.tb04969.x
   (correction 1983, 73(2), 523-532, DOI 10.1111/j.1365-246x.1983.tb03328.x `from-v1-bib`).
   `verified-web` (record), `from-v1-bib`. V1 cited it from memory; abstract only.
2. Houseman, G., England, P., 1986. Finite strain calculations of continental deformation: 1. Method
   and general results for convergent zones. J. Geophys. Res. 91(B3), 3651-3663.
   DOI 10.1029/JB091iB03p03651. `verified-web` (record, summary web), `from-v1-bib`.
3. England, P., Houseman, G., 1986. Finite strain calculations of continental deformation: 2.
   Comparison with the India-Asia collision zone. J. Geophys. Res. 91(B3), 3664-3676.
   DOI 10.1029/JB091iB03p03664. `verified-web` (record).
4. England, P., Houseman, G., 1989. Extension during continental convergence, with application to the
   Tibetan Plateau. J. Geophys. Res. 94(B12), 17561-17579. DOI 10.1029/JB094iB12p17561.
   `verified-web` (record).
5. Bird, P., Piper, K., 1980. Plane-stress finite-element models of tectonic flow in southern
   California. Phys. Earth Planet. Inter. 21(2-3), 158-175. DOI 10.1016/0031-9201(80)90067-9.
   `verified-web` (record, search; page numbers not rechecked).
6. Bird, P., 1999. Thin-plate and thin-shell finite-element programs for forward dynamic modeling of
   plate deformation and faulting. Comput. Geosci. 25(4), 383-394. DOI 10.1016/s0098-3004(98)00142-3.
   `verified-web` (record). (SHELLS.)
7. Bird, P., 2003. An updated digital model of plate boundaries. Geochem. Geophys. Geosyst. 4(3), 1027.
   DOI 10.1029/2001GC000252. `verified-web` (record, Table 3 numbers via web), `from-v1-bib` (V1 read
   `PB2002_steps.dat`).
8. Flesch, L. M., Haines, A. J., Holt, W. E., 2001. Dynamics of the India-Eurasia collision zone.
   J. Geophys. Res. 106(B8), 16435-16460. DOI 10.1029/2001jb000208. `verified-web` (record, search).
9. Molnar, P., Lyon-Caen, H., 1988. Some simple physical aspects of the support, structure, and
   evolution of mountain belts. In: Processes in Continental Lithospheric Deformation, GSA Spec. Pap.
   218, 179-208. DOI 10.1130/SPE218-p179. `verified-web` (record), `from-v1-bib`.
10. Gordon, R. G., 1998. The plate tectonic approximation: plate nonrigidity, diffuse plate
    boundaries, and global plate reconstructions. Annu. Rev. Earth Planet. Sci. 26, 615-642.
    DOI 10.1146/annurev.earth.26.1.615. `verified-web` (record), `from-v1-bib` (V1 read).
11. Tackley, P. J., 2000. Self-consistent generation of tectonic plates in time-dependent,
    three-dimensional mantle convection simulations, 1. Pseudoplastic yielding. Geochem. Geophys.
    Geosyst. 1, 2000GC000036. DOI 10.1029/2000GC000036. `verified-web` (record).
12. Tackley, P. J., 2008. Modelling compressible mantle convection with large viscosity contrasts in a
    three-dimensional spherical shell using the yin-yang grid. Phys. Earth Planet. Inter. 171, 7-18.
    DOI 10.1016/j.pepi.2008.08.005. `verified-web` (record).
13. Bercovici, D., 2003. The generation of plate tectonics from mantle convection. Earth Planet. Sci.
    Lett. 205, 107-121. DOI 10.1016/S0012-821X(02)01009-9. `verified-web` (record).
14. Bercovici, D., Ricard, Y., 2014. Plate tectonics, damage and inheritance. Nature 508, 513-516.
    DOI 10.1038/nature13072. `verified-web` (record).
15. Bercovici, D., Tackley, P. J., Ricard, Y., 2015. The generation of plate tectonics from mantle
    dynamics. Treatise on Geophysics (2nd ed.) 7, 271-318. DOI 10.1016/B978-0-444-53802-4.00135-4.
    `verified-web` (record).
16. Coltice, N., Gerault, M., Ulvrova, M., 2017. A mantle convection perspective on global tectonics.
    Earth-Sci. Rev. 165, 120-150. DOI 10.1016/j.earscirev.2016.11.006. `verified-web` (record).
    (A first DOI guess for this paper, 10.1016/j.earscirev.2016.12.002, resolved to an unrelated
    paper; the DOI above is the verified one.)
17. Coltice, N., Rolf, T., Tackley, P. J., Labrosse, S., 2012. Dynamic causes of the relation between
    area and age of the ocean floor. Science 336, 335-338. DOI 10.1126/science.1219120.
    `verified-web` (record).
18. Coltice, N., Husson, L., Faccenna, C., Arnould, M., 2019. What drives tectonic plates? Sci. Adv.
    5(10), eaax4295. DOI 10.1126/sciadv.aax4295. `verified-web` (record), `from-v1-bib`.
19. Mallard, C., Coltice, N., Seton, M., Muller, R. D., Tackley, P. J., 2016. Subduction controls the
    distribution and fragmentation of Earth's tectonic plates. Nature 535, 140-143.
    DOI 10.1038/nature17992. `verified-web` (record), `from-v1-bib` (abstract read by V1).
20. Rolf, T., Tackley, P. J., 2011. Focussing of stress by continents in 3D spherical mantle
    convection with self-consistent plate tectonics. Geophys. Res. Lett. 38, L18301.
    DOI 10.1029/2011GL048677. `verified-web` (record).
21. Rolf, T., Coltice, N., Tackley, P. J., 2012. Linking continental drift, plate tectonics and the
    thermal state of the Earth's mantle. Earth Planet. Sci. Lett. 351-352, 134-146.
    DOI 10.1016/j.epsl.2012.07.011. `verified-web` (record).
22. Lenardic, A., Moresi, L., Jellinek, A. M., Manga, M., 2005. Continental insulation, mantle cooling,
    and the surface area of oceans and continents. Earth Planet. Sci. Lett. 234, 317-333.
    DOI 10.1016/j.epsl.2005.01.038. `verified-web` (record).
23. Forsyth, D., Uyeda, S., 1975. On the relative importance of the driving forces of plate motion.
    Geophys. J. R. Astron. Soc. 43(1), 163-200. DOI 10.1111/j.1365-246X.1975.tb00631.x.
    `verified-web` (record, summary web), `from-v1-bib`.
24. Conrad, C. P., Lithgow-Bertelloni, C., 2002. How mantle slabs drive plate tectonics. Science
    298(5591), 207-209. DOI 10.1126/science.1074161. `verified-web` (record, summary web).
25. Conrad, C. P., Hager, B. H., 1999. Effects of plate bending and fault strength at subduction zones
    on plate dynamics. J. Geophys. Res. 104(B8), 17551-17571. DOI 10.1029/1999JB900149.
    `verified-web` (record), `from-v1-bib`.
26. Lithgow-Bertelloni, C., Richards, M. A., 1998. The dynamics of Cenozoic and Mesozoic plate
    motions. Rev. Geophys. 36(1), 27-78. DOI 10.1029/97RG02282. `verified-web` (record).
27. Schellart, W. P., 2004. Quantifying the net slab pull force as a driving mechanism for plate
    tectonics. Geophys. Res. Lett. 31, L07611 (DOI 10.1029/2004GL019528 from the publisher URL).
    `verified-web` (URL and summary, record not Crossref-checked).
28. Parsons, B., Richter, F. M., 1980. A relation between the driving force and geoid anomaly
    associated with mid-ocean ridges. Earth Planet. Sci. Lett. 51, 445-450. `needs-doi-check`,
    `from-v1-bib` (key ParsonsRichter1980).
29. Zahirovic, S., Muller, R. D., Seton, M., Flament, N., 2015. Tectonic speed limits from plate
    kinematic reconstructions. Earth Planet. Sci. Lett. 418, 40-52. DOI 10.1016/j.epsl.2015.02.037.
    `verified-web` (record), partial full text read (abstract, section 3.2).

### 6.2 Marker-in-cell, numerics, rheology

30. Moresi, L., Dufour, F., Muhlhaus, H.-B., 2003. A Lagrangian integration point finite element method
    for large deformation modeling of viscoelastic geomaterials. J. Comput. Phys. 184, 476-497.
    DOI 10.1016/S0021-9991(02)00031-1. `verified-web` (record).
31. Moresi, L., Quenette, S., Lemiale, V., Meriaux, C., Appelbe, B., Muhlhaus, H.-B., 2007.
    Computational approaches to studying non-linear dynamics of the crust and mantle. Phys. Earth
    Planet. Inter. 163, 69-82. DOI 10.1016/j.pepi.2007.06.009. `verified-web` (record).
32. Gerya, T. V., Yuen, D. A., 2003. Characteristics-based marker-in-cell method with conservative
    finite-differences schemes for modeling geological flows with strongly variable transport
    properties. Phys. Earth Planet. Inter. 140, 293-318. DOI 10.1016/j.pepi.2003.09.006.
    `verified-web` (record).
33. Gerya, T. V., 2010. Introduction to Numerical Geodynamic Modelling. Cambridge University Press.
    DOI 10.1017/cbo9780511809101 (Crossref issue year 2009 online). `verified-web` (record).
34. Pusok, A. E., Kaus, B. J. P., Popov, A. A., 2017. On the quality of velocity interpolation schemes
    for marker-in-cell method and staggered grids. Pure Appl. Geophys. 174, 1071-1089.
    DOI 10.1007/s00024-016-1431-8. `verified-web` (record, Crossref issue year 2016).
35. Ronchi, C., Iacono, R., Paolucci, P. S., 1996. The "cubed sphere": a new method for the solution of
    partial differential equations in spherical geometry. J. Comput. Phys. 124, 93-114.
    DOI 10.1006/jcph.1996.0047. `verified-web` (record).
36. Rancic, M., Purser, R. J., Mesinger, F., 1996. A global shallow-water model using an expanded
    spherical cube: gnomonic versus conformal coordinates. Q. J. R. Meteorol. Soc. 122, 959-982.
    DOI 10.1002/qj.49712253209. `verified-web` (record).
37. Byerlee, J., 1978. Friction of rocks. Pure Appl. Geophys. 116, 615-626. DOI 10.1007/BF00876528.
    `verified-web` (record).
38. Brace, W. F., Kohlstedt, D. L., 1980. Limits on lithospheric stress imposed by laboratory
    experiments. J. Geophys. Res. 85(B11), 6248-6252. DOI 10.1029/JB085iB11p06248. `verified-web`
    (record).
39. Kohlstedt, D. L., Evans, B., Mackwell, S. J., 1995. Strength of the lithosphere: constraints imposed
    by laboratory experiments. J. Geophys. Res. 100(B9), 17587-17602. DOI 10.1029/95JB01460.
    `verified-web` (record).
40. Hirth, G., Kohlstedt, D., 2003. Rheology of the upper mantle and the mantle wedge: a view from the
    experimentalists. In: Inside the Subduction Factory, Geophys. Monogr. 138, 83-105.
    DOI 10.1029/138GM06. `verified-web` (record).
41. Karato, S., Wu, P., 1993. Rheology of the upper mantle: a synthesis. Science 260, 771-778.
    DOI 10.1126/science.260.5109.771. `verified-web` (record).
42. Drucker, D. C., Prager, W., 1952. Soil mechanics and plastic analysis or limit design. Q. Appl.
    Math. 10, 157-165. DOI 10.1090/qam/48291. `verified-web` (record).
43. Burov, E. B., Diament, M., 1995. The effective elastic thickness (Te) of continental lithosphere:
    what does it really mean? J. Geophys. Res. 100(B3), 3905-3927. DOI 10.1029/94JB02770.
    `verified-web` (record), `from-v1-bib`.
44. Turcotte, D. L., Schubert, G., 2014. Geodynamics (3rd ed.). Cambridge University Press.
    DOI 10.1017/CBO9780511843877. `verified-web` (record). Used for the ridge-push formula (page not
    checked).
45. Schubert, G., Turcotte, D. L., Olson, P., 2001. Mantle Convection in the Earth and Planets.
    Cambridge University Press. `needs-doi-check` (DOI guess failed).

### 6.3 Ocean floor and thermal lithosphere

46. Stein, C. A., Stein, S., 1992. A model for the global variation in oceanic depth and heat flow
    with lithospheric age. Nature 359, 123-129. DOI 10.1038/359123a0. `verified-web` (record, GDH1
    constants web), `from-v1-bib` (V1 read pp. 123-126).
47. Parsons, B., Sclater, J. G., 1977. An analysis of the variation of ocean floor bathymetry and heat
    flow with age. J. Geophys. Res. 82(5), 803-827. DOI 10.1029/JB082i005p00803. `verified-web`
    (record), `from-v1-bib`.
48. Parsons, B., McKenzie, D., 1978. Mantle convection and the thermal structure of the plates.
    J. Geophys. Res. 83(B9), 4485-4496. DOI 10.1029/JB083iB09p04485. `verified-web` (record).
49. Parsons, B., 1982. Causes and consequences of the relation between area and age of the ocean
    floor. J. Geophys. Res. 87(B1), 289-302. DOI 10.1029/JB087ib01p00289. `verified-web` (record).
50. Cloos, M., 1993. Lithospheric buoyancy and collisional orogenesis: subduction of oceanic
    plateaus, continental margins, island arcs, spreading ridges, and seamounts. GSA Bull. 105,
    715-737. DOI 10.1130/0016-7606(1993)105<0715:LBACOS>2.3.CO;2. `verified-web` (record),
    `from-v1-bib` (V1: from memory).
51. Muller, R. D., Sdrolias, M., Gaina, C., Roest, W. R., 2008. Age, spreading rates, and spreading
    asymmetry of the world's ocean crust. Geochem. Geophys. Geosyst. 9, Q04006.
    DOI 10.1029/2007GC001743. `verified-web` (record).
52. Seton, M., Muller, R. D., Zahirovic, S., Williams, S., Wright, N. M., Cannon, J., Whittaker, J. M.,
    Matthews, K. J., McGirr, R., 2020. A global data set of present-day oceanic crustal age and
    seafloor spreading parameters. Geochem. Geophys. Geosyst. 21(10), e2020GC009214.
    DOI 10.1029/2020GC009214. `verified-web` (record, mean age web), `from-v1-bib`.
53. Davies, J. H., Davies, D. R., 2010. Earth's surface heat flux. Solid Earth 1, 5-24.
    DOI 10.5194/se-1-5-2010. `verified-web` (record, 47 +/- 2 TW web).

### 6.4 Continental lithosphere, buoyancy, roots

54. Lachenbruch, A. H., Morgan, P., 1990. Continental extension, magmatism and elevation; formal
    relations and rules of thumb. Tectonophysics 174(1-2), 39-62. DOI 10.1016/0040-1951(90)90383-J.
    `verified-web` (record), `from-v1-bib` (V1 abstract only; relation read in Zoback & Mooney).
55. Zoback, M. L., Mooney, W. D., 2003. Lithospheric buoyancy and continental intraplate stresses.
    Int. Geol. Rev. 45, 95-118. https://escweb.wr.usgs.gov/share/mooney/2003_IGR_LithoBuoyancy.pdf
    (DOI not printed in the copy V1 read). `from-v1-bib`, `needs-doi-check`.
56. Jordan, T. H., 1978. Composition and development of the continental tectosphere. Nature 274,
    544-548. DOI 10.1038/274544a0. `verified-web` (record), `from-v1-bib` (V1 full text).
57. Christensen, N. I., Mooney, W. D., 1995. Seismic velocity structure and composition of the
    continental crust: a global view. J. Geophys. Res. 100(B6), 9761-9788. DOI 10.1029/95JB00259.
    `verified-web` (record, thickness and density web), `from-v1-bib` (Table 4). (Beware: the DOI
    10.1029/95JB03446 is a different paper, Christensen 1996.)
58. Kaban, M. K., Schwintzer, P., Artemieva, I. M., Mooney, W. D., 2003. Density of the continental
    roots: compositional and thermal contributions. Earth Planet. Sci. Lett. 209, 53-69.
    DOI 10.1016/S0012-821X(03)00072-4. `verified-web` (record), `from-v1-bib`.
59. Hacker, B. R., Kelemen, P. B., Behn, M. D., 2015. Continental lower crust. Annu. Rev. Earth Planet.
    Sci. 43, 167-205. DOI 10.1146/annurev-earth-050212-124117. `verified-web` (record),
    `from-v1-bib` (full text).
60. Hyndman, R. D., Currie, C. A., 2011. Why is the North America Cordillera high? Hot backarcs,
    thermal isostasy, and mountain belts. Geology 39(8), 783-786. DOI 10.1130/G31998.1. `verified-web`
    (record), `from-v1-bib` (full text, appendix).
61. Hasterok, D., Chapman, D. S., 2007. Continental thermal isostasy: 1. Methods and sensitivity.
    J. Geophys. Res. 112, B06414. DOI 10.1029/2006jb004663. `verified-web` (record; V1 never read the
    full text).
62. Kay, R. W., Kay, S. M., 1993. Delamination and delamination magmatism. Tectonophysics 219, 177-189.
    DOI 10.1016/0040-1951(93)90295-U. `verified-web` (record), `from-v1-bib` (V1 read full text).
63. Lee, C.-T. A., Luffi, P., Chin, E. J., 2011. Building and destroying continental mantle. Annu. Rev.
    Earth Planet. Sci. 39, 59-90. DOI 10.1146/annurev-earth-040610-133505. `verified-web` (record).
    (A first DOI guess belonged to a different paper.)
64. Lee, C.-T. A., Anderson, D. L., 2015. Continental crust formation at arcs, the arclogite
    "delamination" cycle, and one origin for fertile melting anomalies in the mantle. Sci. Bull. 60,
    1141-1156. DOI 10.1007/s11434-015-0828-6. `verified-web` (record).
65. Houseman, G. A., McKenzie, D. P., Molnar, P., 1981. Convective instability of a thickened boundary
    layer and its relevance for the thermal evolution of continental convergent belts. J. Geophys.
    Res. 86(B7), 6115-6132. DOI 10.1029/JB086iB07p06115. `verified-web` (record).
66. Houseman, G., Molnar, P., 1997. Gravitational (Rayleigh-Taylor) instability of a layer with
    non-linear viscosity and convective thinning of continental lithosphere. Geophys. J. Int. 128,
    125-150. `needs-doi-check`, `from-v1-bib` (key HousemanMolnar1997).
67. Bird, P., 1979. Continental delamination and the Colorado Plateau. J. Geophys. Res. 84(B13),
    7561-7571. DOI 10.1029/JB084iB13p07561. `verified-web` (record).
68. Bird, P., 1991. Lateral extrusion of lower crust from under high topography in the isostatic limit.
    J. Geophys. Res. 96(B6), 10275-10286. DOI 10.1029/91JB00370. `verified-web` (record).
69. Cogley, J. G., 1984. Continental margins and the extent and number of the continents. Rev. Geophys.
    22(2), 101-122. DOI 10.1029/RG022i002p00101. `verified-web` (record), `from-v1-bib`.

### 6.5 Trench budget

70. Clift, P., Vannucchi, P., 2004. Controls on tectonic accretion versus erosion in subduction zones:
    implications for the origin and recycling of the continental crust. Rev. Geophys. 42(2), RG2001.
    DOI 10.1029/2003RG000127. `verified-web` (record, thresholds web), `from-v1-bib` (V1 read a
    repository copy).
71. Clift, P. D., Vannucchi, P., Phipps Morgan, J., 2009. Crustal redistribution, crust-mantle
    recycling and Phanerozoic evolution of the continental crust. Earth-Sci. Rev. 97, 80-104.
    DOI 10.1016/j.earscirev.2009.10.003. `verified-web` (record; budget column read in Stern & Scholl
    Table 1).
72. Scholl, D. W., von Huene, R., 2007. Crustal recycling at modern subduction zones applied to the
    past: issues of growth and preservation of continental basement crust and mantle geochemistry.
    GSA Mem. 200, 9-32. DOI 10.1130/2007.1200(02). `verified-web` (record).
73. Scholl, D. W., von Huene, R., 2009. Implications of estimated magmatic additions and recycling
    losses at the subduction zones of accretionary (non-collisional) and collisional (suturing)
    orogens. Geol. Soc. Lond. Spec. Publ. 318, 105-125. DOI 10.1144/SP318.4. `verified-web` (record;
    the per-km numbers are read as quoted in Stern & Scholl 2010).
74. von Huene, R., Scholl, D. W., 1991. Observations at convergent margins concerning sediment
    subduction, subduction erosion, and the growth of continental crust. Rev. Geophys. 29, 279-316.
    DOI 10.1029/91RG00969. `verified-web` (record).
75. Stern, R. J., Scholl, D. W., 2010. Yin and yang of continental crust creation and destruction by
    plate tectonic processes. Int. Geol. Rev. 52(1), 1-31. DOI 10.1080/00206810903332322.
    `verified-web` (record, **Table 1 and text read** from the author's PDF), `from-v1-bib`.
76. Stern, R. J., 2002. Subduction zones. Rev. Geophys. 40(4), 1012. DOI 10.1029/2001RG000108.
    `verified-web` (record).
77. Stern, R. J., 2004. Subduction initiation: spontaneous and induced. Earth Planet. Sci. Lett.
    226(3-4), 275-292. DOI 10.1016/j.epsl.2004.08.007 (V1 also lists 10.1016/S0012-821X(04)00498-4).
    `needs-doi-check`, `from-v1-bib`.
78. Gurnis, M., Hall, C., Lavier, L., 2004. Evolving force balance during incipient subduction.
    Geochem. Geophys. Geosyst. 5(7), Q07001. DOI 10.1029/2003GC000681. `verified-web` (record),
    `from-v1-bib`.
79. Macdonald, F. A., Swanson-Hysell, N. L., Park, Y., Lisiecki, L., Jagoutz, O., 2019. Arc-continent
    collisions in the tropics set Earth's climate state. Science 364, 181-184.
    DOI 10.1126/science.aav5300. `verified-web` (record), `from-v1-bib` (V1 read full text).

### 6.6 Mantle thermal evolution, regimes, other planets

80. Stevenson, D. J., Spohn, T., Schubert, G., 1983. Magnetism and thermal evolution of the terrestrial
    planets. Icarus 54, 466-489. DOI 10.1016/0019-1035(83)90241-5. `verified-web` (record).
81. Korenaga, J., 2006. Archean geodynamics and the thermal evolution of Earth. In: Archean Geodynamics
    and Environments, AGU Geophys. Monogr. 164, 7-32. DOI 10.1029/164GM03. `verified-web` (record).
82. Korenaga, J., 2008. Urey ratio and the structure and evolution of Earth's mantle. Rev. Geophys. 46,
    RG2007. DOI 10.1029/2007RG000241. `verified-web` (record, values web).
83. Nimmo, F., 2015. Energetics of the core. Treatise on Geophysics (2nd ed.) 8. DOI
    10.1016/B978-0-444-53802-4.00160-3. `verified-web` (record: the Crossref title reads "Thermal and
    compositional evolution of the core", pp. 201-219; check title/chapter before citing).
84. Herzberg, C., Condie, K., Korenaga, J., 2010. Thermal history of the Earth and its petrological
    expression. Earth Planet. Sci. Lett. 292, 79-88. DOI 10.1016/j.epsl.2010.01.022. `verified-web`
    (record; temperature numbers not read).
85. Labrosse, S., Jaupart, C., 2007. Thermal evolution of the Earth: secular changes and fluctuations
    of plate characteristics. Earth Planet. Sci. Lett. 260, 465-481. DOI 10.1016/j.epsl.2007.05.046.
    `verified-web` (record).
86. Driscoll, P., Bercovici, D., 2014. On the thermal and magnetic histories of Earth and Venus:
    influences of melting, radioactivity, and conductivity. Phys. Earth Planet. Inter. 236, 36-51.
    DOI 10.1016/j.pepi.2014.08.004. `verified-web` (record, search).
87. Moresi, L., Solomatov, V., 1998. Mantle convection with a brittle lithosphere: thoughts on the
    global tectonic styles of the Earth and Venus. Geophys. J. Int. 133(3), 669-682.
    DOI 10.1046/j.1365-246x.1998.00521.x. `verified-web` (record); abstract and full text not read.
88. Solomatov, V. S., Moresi, L.-N., 1997. Three regimes of mantle convection with non-Newtonian
    viscosity and stagnant lid convection on the terrestrial planets. Geophys. Res. Lett. 24(15),
    1907-1910. DOI 10.1029/97GL01682. `verified-web` (record).
89. O'Neill, C., Lenardic, A., Moresi, L., Torsvik, T. H., Lee, C.-T. A., 2007. Episodic Precambrian
    subduction. Earth Planet. Sci. Lett. 262(3-4), 552-562. DOI 10.1016/j.epsl.2007.04.056.
    `verified-web` (record); numeric thresholds not read.
90. Foley, B. J., Driscoll, P. E., 2016. Whole planet coupling between climate, mantle, and core:
    implications for rocky planet evolution. Geochem. Geophys. Geosyst. 17, 1885-1914.
    DOI 10.1002/2015GC006210. `verified-web` (record, **sections 2.1.1 to 2.1.2 read**).
91. Foley, B. J., Bercovici, D., Landuyt, W., 2012. The conditions for plate tectonics on super-Earths:
    inferences from convection models with damage. Earth Planet. Sci. Lett. 331-332, 281-290.
    DOI 10.1016/j.epsl.2012.03.028. `verified-web` (record).
92. Valencia, D., O'Connell, R. J., Sasselov, D., 2007. Inevitability of plate tectonics on super-Earths.
    Astrophys. J. 670, L45-L48. DOI 10.1086/524012. `verified-web` (record).
93. O'Neill, C., Lenardic, A., 2007. Geological consequences of super-sized Earths. Geophys. Res. Lett.
    34, L19204. DOI 10.1029/2007GL030598. `verified-web` (record).
94. Turcotte, D. L., 1993. An episodic hypothesis for Venusian tectonics. J. Geophys. Res. 98(E9),
    17061-17068. DOI 10.1029/93JE01775. `verified-web` (record).
95. Armann, M., Tackley, P. J., 2012. Simulating the thermochemical magmatic and tectonic evolution of
    Venus's mantle and lithosphere: two-dimensional models. J. Geophys. Res. 117, E12003.
    DOI 10.1029/2012JE004231. `verified-web` (record).
96. O'Rourke, J. G., Korenaga, J., 2012. Terrestrial planet evolution in the stagnant-lid regime: size
    effects and the formation of self-destabilizing crust. Icarus 221, 1043-1060.
    DOI 10.1016/j.icarus.2012.10.015. `verified-web` (record).
97. Breuer, D., Spohn, T., 2003. Early plate tectonics versus single-plate tectonics on Mars: evidence
    from magnetic field history and crust evolution. J. Geophys. Res. Planets 108(E7), 5072.
    DOI 10.1029/2002JE001999. `verified-web` (record).
98. Kattenhorn, S. A., Prockter, L. M., 2014. Evidence for subduction in the ice shell of Europa. Nat.
    Geosci. 7, 762-767. DOI 10.1038/ngeo2245. `verified-web` (record).
99. Gurnis, M., 1988. Large-scale mantle convection and the aggregation and dispersal of
    supercontinents. Nature 332, 695-699. DOI 10.1038/332695a0. `verified-web` (record).
100. Zhong, S., Zhang, N., Li, Z.-X., Roberts, J. H., 2007. Supercontinent cycles, true polar wander, and
     very long-wavelength mantle convection. Earth Planet. Sci. Lett. 261, 551-564.
     DOI 10.1016/j.epsl.2007.07.049. `verified-web` (record).
101. Coltice, N., Phillips, B. R., Bertrand, H., Ricard, Y., Rey, P., 2007. Global warming of the mantle
     at the origin of flood basalts over supercontinents. Geology 35(5), 391-394.
     DOI 10.1130/G23240A.1. `verified-web` (record), `from-v1-bib`.
102. Bercovici, D., Long, M. D., 2014. Slab rollback instability and supercontinent dispersal. Geophys.
     Res. Lett. 41(19), 6659-6666. DOI 10.1002/2014GL061251. `verified-web` (record), `from-v1-bib`.

### 6.7 Dynamic topography, plumes, LIPs

103. Hager, B. H., Clayton, R. W., Richards, M. A., Comer, R. P., Dziewonski, A. M., 1985. Lower mantle
     heterogeneity, dynamic topography and the geoid. Nature 313, 541-545. DOI 10.1038/313541a0.
     `verified-web` (record).
104. Richards, M. A., Hager, B. H., 1984. Geoid anomalies in a dynamic Earth. J. Geophys. Res. 89(B7),
     5987-6002. DOI 10.1029/JB089iB07p05987. `verified-web` (record).
105. Mitrovica, J. X., Beaumont, C., Jarvis, G. T., 1989. Tilting of continental interiors by the
     dynamical effects of subduction. Tectonics 8, 1079-1094. DOI 10.1029/TC008i005p01079.
     `verified-web` (record).
106. Gurnis, M., 1993. Phanerozoic marine inundation of continents driven by dynamic topography above
     subducting slabs. Nature 364, 589-593. DOI 10.1038/364589a0. `verified-web` (record).
107. Flament, N., Gurnis, M., Muller, R. D., 2013. A review of observations and models of dynamic
     topography. Lithosphere 5, 189-210. DOI 10.1130/L245.1. `verified-web` (record).
108. Braun, J., 2010. The many surface expressions of mantle dynamics. Nat. Geosci. 3, 825-833.
     DOI 10.1038/ngeo1020. `verified-web` (record).
109. Conrad, C. P., Husson, L., 2009. Influence of dynamic topography on sea level and its rate of change.
     Lithosphere 1, 110-120. DOI 10.1130/L32.1. `verified-web` (record).
110. Moucha, R., Forte, A. M., Mitrovica, J. X., Rowley, D. B., Quere, S., Simmons, N. A., Grand, S. P.,
     2008. Dynamic topography and long-term sea-level variations: there is no such thing as a stable
     continental platform. Earth Planet. Sci. Lett. 271, 101-108. DOI 10.1016/j.epsl.2008.03.056.
     `verified-web` (record).
111. Moucha, R., Forte, A. M., Rowley, D. B., Mitrovica, J. X., Simmons, N. A., Grand, S. P., 2009. Deep
     mantle forces and the uplift of the Colorado Plateau. Geophys. Res. Lett. 36, L19310.
     DOI 10.1029/2009GL039778. `verified-web` (record, results web).
112. Hoggard, M. J., White, N., Al-Attar, D., 2016. Global dynamic topography observations reveal
     limited influence of large-scale mantle flow. Nat. Geosci. 9, 456-463. DOI 10.1038/ngeo2709.
     `verified-web` (record, abstract web).
113. Lithgow-Bertelloni, C., Silver, P. G., 1998. Dynamic topography, plate driving forces and the
     African superswell. Nature 395, 269-272. DOI 10.1038/26212. `verified-web` (record).
114. Gurnis, M., Mitrovica, J. X., Ritsema, J., van Heijst, H.-J., 2000. Constraining mantle density
     structure using geological evidence of surface uplift rates: the case of the African superplume.
     Geochem. Geophys. Geosyst. 1, 1999GC000035. DOI 10.1029/1999GC000035. `verified-web` (record;
     numbers only as quoted by later papers).
115. Conrad, C. P., Gurnis, M., 2003. Seismic tomography, surface uplift, and the breakup of
     Gondwanaland: integrating mantle convection backwards in time. Geochem. Geophys. Geosyst. 4(3),
     1031. DOI 10.1029/2001GC000299 (from the publisher URL found in search). `verified-web` (URL only).
116. Morgan, W. J., 1971. Convection plumes in the lower mantle. Nature 230, 42-43.
     DOI 10.1038/230042a0. `verified-web` (record).
117. Richards, M. A., Duncan, R. A., Courtillot, V. E., 1989. Flood basalts and hot-spot tracks: plume
     heads and tails. Science 246, 103-107. DOI 10.1126/science.246.4926.103. `verified-web` (record).
118. Campbell, I. H., Griffiths, R. W., 1990. Implications of mantle plume structure for the evolution
     of flood basalts. Earth Planet. Sci. Lett. 99, 79-93. DOI 10.1016/0012-821X(90)90072-6.
     `verified-web` (record).
119. Sleep, N. H., 1990. Hotspots and mantle plumes: some phenomenology. J. Geophys. Res. 95(B5),
     6715-6736. DOI 10.1029/JB095iB05p06715. `verified-web` (record).
120. Sleep, N. H., 2006. Mantle plumes from top to bottom. Earth-Sci. Rev. 77, 231-271.
     DOI 10.1016/j.earscirev.2006.03.007. `verified-web` (record).
121. Courtillot, V., Davaille, A., Besse, J., Stock, J., 2003. Three distinct types of hotspots in the
     Earth's mantle. Earth Planet. Sci. Lett. 205, 295-308. DOI 10.1016/S0012-821X(02)01048-8.
     `verified-web` (record); the "7 of 49" count is `needs-doi-check`.
122. Burke, K., Torsvik, T. H., 2004. Derivation of large igneous provinces of the past 200 million
     years from long-term heterogeneities in the deep mantle. Earth Planet. Sci. Lett. 227, 531-538.
     DOI 10.1016/j.epsl.2004.09.015. `verified-web` (record).
123. Torsvik, T. H., Smethurst, M. A., Burke, K., Steinberger, B., 2006. Large igneous provinces
     generated from the margins of the large low-velocity provinces in the deep mantle. Geophys. J.
     Int. 167, 1447-1460. DOI 10.1111/j.1365-246X.2006.03158.x. `verified-web` (record).
124. Bryan, S. E., Ernst, R. E., 2008. Revised definition of large igneous provinces (LIPs). Earth-Sci.
     Rev. 86(1-4), 175-202. DOI 10.1016/j.earscirev.2007.08.008. `verified-web` (record, abstract
     web), `from-v1-bib`.
125. Ernst, R. E., Buchan, K. L., 2001. Large mafic magmatic events through time and links to
     mantle-plume heads. In: Mantle Plumes: Their Identification Through Time, GSA Spec. Pap. 352,
     483-575. DOI 10.1130/0-8137-2352-3.483. `verified-web` (record).
126. Coffin, M. F., Eldholm, O., 1994. Large igneous provinces: crustal structure, dimensions, and
     external consequences. Rev. Geophys. 32(1), 1-36. DOI 10.1029/93RG02508. `verified-web` (record).
127. Ernst, R. E., 2014. Large Igneous Provinces. Cambridge University Press. (publisher page only;
     the DOI 10.1017/CBO9781139025300 was not re-resolved on this pass). `needs-doi-check`.

### 6.8 Citation traps found during verification

- Wrong DOIs that I tried first and that resolve to unrelated papers (do not reuse):
  10.1029/95JB03446 (Christensen 1996, not Christensen & Mooney 1995); 10.1016/j.earscirev.2016.12.002
  (a morphodynamics paper, not Coltice et al. 2017); 10.1098/rsta.1981.0125 (a gamma-ray paper; Jordan
  1981 DOI unresolved); 10.1146/annurev-earth-040809-152438 (Fischer et al., LAB, not Lee et al.
  2011); 10.1130/G32529.1 (Winguth et al.); 10.1016/j.pepi.2014.07.001 (a PSV stack).
- The Lee, Luffi & Chin 2011 title is "Building and destroying continental mantle", not
  "Construction and destruction of continental lithosphere".
- Bird 1999 (SHELLS, Comput. Geosci.) is the right 1999 citation; "Bird 1999 Dynamic model of Cenozoic
  deformation" is not a real title I could confirm.
- V1's bibliography entries marked "from memory" (Kay & Kay title, England & McKenzie 1982 read, Stern
  2004's DOI, Scholl & von Huene 2010's volume and pages) should not be reused without re-checking.
  The V1 entry "Scholl & von Huene 2010, Can. J. Earth Sci. 47(5)" was left out of this list for that
  reason; the 2007 and 2009 papers above are verified records and carry the numbers.
