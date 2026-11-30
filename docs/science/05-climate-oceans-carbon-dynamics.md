# 05 - Coupled 2D Planetary Climate, Ocean Gyres, Orographic Precipitation, Deep-Time Carbon Cycle & Live Planetary Dynamics

Status: research specification for Deep Time V2 (`deeptime-core::climate`, `deeptime-core::dynamics`, the Earth-from-space composite in `deeptime-studio`/`deeptime-synth`).
Author: Deep Physics Research Agent #5. Date: 2026-11-29. No Rust code was changed; this file is the only artifact.
Companion documents: `ARCHITECTURE.md` section 3.4 and 3.5 (module outline), `HANDOFF.md` (C-ABI services), V1 lessons in git tag `v1.0-archive`.

Citation tags used throughout (and in section 6):

- `verified-web`: the DOI was resolved against Crossref (or the paper itself was read) on 2026-11-29 and the title/author/year match.
- `from-v1-bib`: cited by the V1 science pages (`v1.0-archive:docs/science/*.md`); the DOI was either re-verified today (then also `verified-web`) or not.
- `needs-doi-check`: the reference is believed real and is used for a specific number or idea, but no DOI was confirmed today; a human must resolve it before the value is treated as sourced. No DOI is invented anywhere in this file.
- Parameter status words (section 4): `sourced` (value in a verified paper), `calibrated` (tuned to an Earth/benchmark target, source of the form only), `game-choice` (numerical or design decision), `from-v1` (carried from V1's calibrated model, not independently re-derived).

Typography: SI units everywhere unless a unit is written. `T` in kelvin unless suffixed `_C`. No em dashes.

---

## 1. Scope

### 1.1 What this document specifies

Deep Time V2 simulates a planet at true physical scale on the shared gnomonic cubed-sphere finite-volume mesh (`N = 48..128` for the full history, `N_d = 16..32` for live dynamics). This document owns everything that decides **temperature, wind, ocean transport, moisture, rain, snow/ice cover, atmospheric CO2 and the satellite-visible surface**, in two regimes:

1. **Deep-time coupled climate** (`climate.rs`, run once per tectonic epoch, 1 to 10 Myr cadence, plus a fast orbital/CO2 sub-clock):
   - 2D seasonal energy balance model (EBM) with land/sea/sea-ice tiles, ice-albedo feedback, lapse rate and mass-elevation effect (section 2.2).
   - Wind-driven ocean gyres (Sverdrup-Stommel-Munk) on the dynamic continental mask, eastern-boundary upwelling, a Walin-bounded overturning (section 2.4).
   - Moisture transport, orographic precipitation, rain shadows, monsoon reversal, aridity (section 2.5).
   - Carbon-silicate thermostat, faint young Sun, runaway/snowball thresholds, Milankovitch forcing and glacial-cycle clock (section 2.6).
   - Koppen-Geiger classes, biomes, vegetation cover and the physically-grounded Earth-from-space composite (section 2.7).
2. **Live post-generation dynamics** (`dynamics.rs`, `PlanetDynamics`, sub-millisecond per daily step): seasonal snow and Semtner sea ice, stratospheric aerosol (nuclear/volcanic winter), tracer transport of fallout/ash with wet and dry deposition, and solar-flux megaprojects (section 2.8).

### 1.2 What is out of scope (owned elsewhere)

| Topic | Owner | Interface (section 3) |
|---|---|---|
| Mantle, plates, crust, degassing rate `F_v(t)` | Tectonics (`mantle.rs`, `lithosphere.rs`) | `degassing_mol_yr`, LIP pulses |
| Isostasy, eustatic sea level, bathymetry, gateways | Flexure / Sea-level (`surface.rs`) | `elevation_m`, `sea_level_m`, `gateways` |
| Ice-sheet flow, river routing, lakes, runoff routing | Hydrology / Glaciers | `ice_thickness_m`, `P_rain/P_snow/PET/T` |
| Karst dissolution, reef growth | Karst / Reefs | soil pCO2, runoff, SST extremes, aragonite saturation |
| Stellar evolution, orbit evolution (`a, e, obliquity, L_*(t)`) | Planet spec / orbital module | `OrbitState` |
| Full 3D GCM dynamics, cloud microphysics, atmospheric chemistry | not modeled | parameterised, section 2.2 and 2.5 |

### 1.3 What V1 taught (read before designing)

Sources: `v1.0-archive:docs/science/{climate,per-cell-climate,upwind-rain,mass-elevation-effect,biomes}.md`, `docs/research/notes/high-co2-forcing-and-snowball-escape.md`, `crates/deeptime-core/src/satellite.rs`.

| V1 finding | Consequence for V2 |
|---|---|
| **Latitude-banded climate explained 99.6 % of land temperature variance (Earth: 96.8 %)**; per-cell 2D EBM (P1-26) fixed continentality (Brest-Vladivostok January contrast 7 K banded vs 20 K observed; per-cell 20.5 K) | V2 is natively 2D on the sphere; there is no zonal "first state" model that the 2D model is fitted to. |
| The 2D EBM worked on a ~2.8 degree coarse grid (128 x 64) with exact spherical areas and face lengths, so diffusion conserved heat | V2 uses the same finite-volume face formulation on the cubed sphere (`A_i, l_ij, d_ij`), mesh-agnostic (no rows/columns). |
| **Present-day CO2 nudge runaway** (CLM-148 to CLM-151, CLM-206; `climate.md` "The present-day nudge on high ground" and "...cap"): a terminal controller multiplied atmospheric CO2 by up to x10^4 over the last stretch of a run to reach `land ice <= 0.15` while the carbon reservoirs were held frozen. Ended runs at 8,000 to 25,000 ppm and 22 to 28 C; band-aid was a cap of x1.75 | V2 has **no CO2 multiplier, no steering target, no frozen reservoirs**: atmospheric carbon changes only through budgeted fluxes (section 2.6, trap 5.1). |
| **Overturning sink heat blow-up** (`per-cell-climate.md` "What a sinking region can carry"): a fixed 30 Sv conveyor sank into 1 to 20 coarse cells; the heat of cooling 30 Sv (about 1 PW) landed on them, sea tiles reached 90 to 800 C, runoff reached 634 m/yr and the weathering kernel was 1.3e8 times Earth's, which crashed CO2 and triggered false snowballs | V2 bounds every transport by what the source cell can physically lose (Walin 1982), section 2.4.5 and trap 5.2. |
| Banded rain gave Mumbai 904 mm (obs 3,096), Sahara 359 mm (obs 11), Atacama 252 mm (obs 16): belt rain cannot make monsoons, rain shadows or coastal deserts | Rain comes from an advected moisture budget with orographic condensation, upwind depletion and cold-SST suppression (section 2.5). |
| V1's ocean heat transport peaked at 3.1 PW (Trenberth and Caron: ~1.5 to 2 PW), "on purpose" | V2 calibrates ocean transport to the observed ~2 PW and makes the target a test (section 4). |
| CO2 forcing from a single log law failed above ~2,000 ppm; replacing it by a radiative-convective table (HEXTOR, Kopparapu et al. 2013 model) made snowball escape physically sensible (1 to 3e5 ppm) | V2 keeps the temperature-dependent RC-table forcing (section 2.2.4). |
| Mass-elevation effect (plateaus 2 to 6 K warmer in summer than a lone peak) fixed white Tibetan ice caps; law fitted to 20-odd station records | V2 keeps a mass-elevation term, with its box-filter footprint redefined on the cubed-sphere graph (section 2.2.6). |
| The Earth-from-space layer used class rules (herb cover from P/PET 0.05 to 0.45, tree cover 0.5 to 1.0, treeline 10 C, snow where warmest month <0 C) | V2 keeps the rules as the fallback but grounds colors in band reflectances and a vegetation-cover model (section 2.7.3). |
| Calibrations were mesh-dependent (e.g. gyre friction `r = 1.5 beta dx`, wind heat-transport share, coast blend) | V2 requires every dimensional parameter to be mesh-independent or explicitly scaled, with convergence tests at `N = 48, 64, 96, 128` (section 5.6). |

### 1.4 Design principles

1. **Conservation first.** Every inter-cell exchange of heat, water, carbon and tracer mass is an antisymmetric face flux `F_ij = -F_ji`. Transport velocities are derived from a vertex streamfunction so the discrete divergence is identically zero where the physics is non-divergent (section 2.0.3). Global budgets close to machine precision and are unit tests.
2. **No hidden controllers.** The model has no mechanism that steers the planet toward a target state at the end of a run. "Earth-like present" is reached by choosing inputs (tectonics, degassing scale, start state, orbit), not by a terminal nudge. Adding any controller, refusal, retry-cap or auto-revert needs explicit founder approval (company rule); this spec adds none.
3. **Physics bounds, not clamps.** Where V1 needed caps (rain 15 m/yr, 45 C), V2 instead uses the physical bound that makes the quantity finite (energy availability, Walin bound, Budyko `P >= E`, supply-limited weathering).
4. **Mesh-agnostic and pole-safe.** No FFT, no latitude rows, no cylindrical distortion. Vectors live in 3D tangent space; latitude is `asin(n . Omega_hat)`.
5. **Fast tier vs slow tier.** The slow tier (full 2D EBM + gyres + moisture) runs per epoch. The fast tier is an *anomaly emulator* (section 2.6.7) for sub-epoch orbital/CO2 evolution, and the live `PlanetDynamics` model (section 2.8) evolves anomalies on top of the baked monthly climatology.

---

## 2. Exact Governing Equations (SI)

Notation. `R` planet radius [m]; `g` surface gravity [m s^-2]; `Omega` rotation rate [s^-1]; `f = 2 Omega sin(phi)` Coriolis [s^-1]; `beta = 2 Omega cos(phi) / R` [m^-1 s^-1]; `phi` latitude; `lambda` longitude; `sigma = 5.670374e-8` W m^-2 K^-4; `rho_w = 1025` kg m^-3 (sea water), `c_w = 3990` J kg^-1 K^-1, `rho_i = 917` kg m^-3, `L_f = 3.34e5` J kg^-1, `L_v = 2.50e6` J kg^-1, `c_p = 1005` J kg^-1 K^-1 (dry air), `R_d = 287` J kg^-1 K^-1, `R_v = 461.5` J kg^-1 K^-1. Cell `i`, neighbour `j`; `A_i` [m^2] exact spherical area; `l_ij` [m] face length; `d_ij` [m] great-circle distance between cell centres; `n_ij` unit tangent normal pointing from `i` to `j`.

### 2.0 Mesh operators (shared by every solver)

**2.0.1 Divergence and diffusion.** For any face flux `F_ij` [W, kg s^-1, mol s^-1 ...] with `F_ij = -F_ji`:

```
(Div F)_i = (1 / A_i) * sum_j F_ij          # tendency is  dX_i/dt = - (Div F)_i
Diffusion:  F_ij = K_ij * (l_ij / d_ij) * (X_i - X_j)      # K_ij: [W/K] for heat, [m^2 s^-1 * (X-capacity)] generally
```

For heat, `K_ij = kappa_ij = D_ij R^2` with `D_ij` in W m^-2 K^-1 (North and Coakley's convention; Earth `D ~ 0.55 to 0.65`, i.e. `kappa ~ 2.2e13 to 2.6e13 W K^-1`).

**2.0.2 Gradient and tangent frame.** Cell gradient by weighted least squares over all face and corner neighbours in the local tangent plane (`n_i`-orthogonal basis built from a fixed reference axis not parallel to `n_i`). Corner cells of the cube have 7 neighbours, not 8; the weights `w_ij = 1/d_ij^2` handle this. East/north are needed only for wind *profiles*: `e_hat = normalize(Omega_hat x n)`, `n_hat = n x e_hat`; where `|Omega_hat x n| < 1e-9` (a cell centred on the pole when `N` is odd) set `e_hat` to any tangent vector, the profile value there is zero by symmetry.

**2.0.3 Non-divergent transport from a vertex streamfunction.** Atmospheric heat advection and ocean gyre transport use `u = k_hat x grad(psi)` (so `U = -psi_y`, `V = psi_x`). Store `psi` at cell **vertices** `psi_v`. The volume (or area) flux across the face with end vertices `a -> b` (counter-clockwise seen from outside cell `i`) is

```
Q_ij = psi_b - psi_a            [m^2 s^-1 for 2D atmosphere layer, m^3 s^-1 for ocean transport streamfunction]
sum_j Q_ij = 0  identically (telescoping)  =>  advection of a tracer X in flux form
F_ij^adv = Q_ij * X_upwind(ij)  has no spurious source term  X * Div(u).
```

A zonal profile `u(phi)` maps to `psi(phi) = -R * Integral_{-pi/2}^{phi} u(phi') dphi'` evaluated at vertex latitudes.

Upwind value `X_upwind = X_i` if `Q_ij > 0` else `X_j`; second-order correction with a van Leer / minmod limiter applied as a deferred explicit correction to an implicit upwind operator (section 5.4).

---

### 2.1 Orbit, insolation, stellar luminosity, Milankovitch elements

**2.1.1 Orbit state** `OrbitState(t) = { a [m], e, varpi [rad], epsilon [rad], L_star [W], P_orbit [s] }`, from the planet spec or the orbital module. `varpi` is the longitude of perihelion measured from the moving vernal equinox along the orbit (Berger 1978 convention: ~283 degrees at present for Earth, perihelion in early January; the heliocentric value is 180 degrees different). Mean motion `n_m = 2 pi / P_orbit`, `P_orbit = 2 pi sqrt(a^3 / (G M_*))`.

**2.1.2 Position in orbit.** Time since perihelion `t_p`. Mean anomaly `M = n_m t_p`. Kepler `E - e sin E = M` (Newton, 6 iterations; bisection fallback for `e > 0.8`). True anomaly `nu = 2 atan2( sqrt(1+e) sin(E/2), sqrt(1-e) cos(E/2) )`; true longitude `lambda_s = nu + varpi` (`= 0` at NH vernal equinox); heliocentric distance `r = a (1 - e cos E)`; solar declination `sin(delta) = sin(epsilon) sin(lambda_s)`. **Months are equal time intervals** (`P_orbit / 12` each), not equal true-longitude intervals, so Kepler's second law is honoured (unequal seasons for `e > 0`).

**2.1.3 Daily-mean top-of-atmosphere insolation** at latitude `phi` (Berger 1978):

```
S(t) = L_star / (4 pi r^2)                                   [W m^-2]  at the planet
cos h0 = - tan(phi) tan(delta)                              h0 in [0, pi]: half-day-length angle
   if  sin(phi) sin(delta) / (cos(phi) cos(delta))  >=  1  (polar day):   h0 = pi
   if  ... <= -1 (polar night):                                            h0 = 0   (and Q = 0)
   handle cos(phi) cos(delta) < 1e-12 by the sign of sin(phi) sin(delta)
Q(phi, t) = (S / pi) * [ h0 sin(phi) sin(delta) + cos(phi) cos(delta) sin(h0) ]
```

Exact identity (unit test): the area-weighted global annual mean is `<Q> = S_a / (4 sqrt(1 - e^2))` with `S_a = L_star / (4 pi a^2)`; insolation depends on `e` only through `1/sqrt(1-e^2)` in the global mean (Berger 1978). For `epsilon > 54 deg` the polar annual-mean insolation exceeds the equatorial (Williams and Kasting 1997; Spiegel et al. 2009); no special-casing is needed because the formula is exact.

Synchronous or resonant rotators do not have a zonal-mean day: `Spin = Free | Synchronous | Resonance(p:q)`. For `Synchronous` use `Q(x) = S max(0, n . s_hat)` with `s_hat` the substellar direction (Haqq-Misra and Hayworth 2022; Leconte et al. 2013 for 3D context); no time dependence except eccentricity.

**2.1.4 Faint young Sun (Gough 1981).** For a Sun-like star of present age `t_0 = 4.57 Gyr`:

```
L(t) = L_0 / ( 1 + (2/5) (1 - t / t_0) ),     t = age of the star [yr]
```

Examples (checked by hand): `t = 4.07 Gyr (500 Ma): L/L_0 = 0.958`; `3.57 Gyr (1.0 Ga): 0.920` (8 % dimmer; V1 quoted ~8 %); `0.57 Gyr (4.0 Ga): 0.74`. For non-solar stars the stellar module supplies `L_star(t)` and `T_eff(t)`; the same interface applies.

**2.1.5 Milankovitch elements.**

- Earth within `|t| <= 50 Myr`: embed the La2004 numerical solution (Laskar et al. 2004) as time series of `e(t), epsilon(t), varpi(t)` (precomputed table, 1 kyr step, interpolated cubic). Dominant spectral lines (periods, kyr; Berger 1978, Laskar 2004, `needs-doi-check` for the exact table values): obliquity 41.0 (+39.6, 53.7); climatic precession 23.7, 22.4, 19.0; eccentricity 405 (+ 124, 99, 95). Present: `e = 0.0167`, `epsilon = 23.44 deg`.
- Earth beyond 50 Myr and all deep-time runs (to 500 Myr and beyond): the orbit is chaotic (Lyapunov time ~5 Myr, Laskar 2004), so no phase-accurate solution exists. Use a **stationary stochastic realisation**: sum of the same spectral lines with random phases and amplitudes drawn from the La2004 distribution (`e` in 0 to ~0.06, `epsilon` in ~22 to 24.5 deg), with the Earth-Moon recession shifting the precession and obliquity frequencies. First-principles scaling: precession frequency `p ~ d_moon^-3`, so if the Moon was 2 to 5 % closer at 500 Ma, precession periods were ~6 to 15 % shorter (Berger et al. 1992, `verified-web`, give a full treatment; the numbers here are order-of-magnitude, tag `needs-doi-check`).
- Other planets: `e, epsilon, varpi` fixed unless the orbit/spin module supplies a time series. Obliquity chaos for moonless planets (Laskar and co-workers, `needs-doi-check`) is an option, not a default.

---

### 2.2 Two-dimensional seasonal energy balance model (EBM)

**2.2.1 State and tiles.** Per cell `i`: land fraction `f_i` (from elevation and sub-grid relief, section 3), tile temperatures `T_l`, `T_o` (sea-level-reduced air/skin temperature, see 2.2.5), ocean slab temperature `T_m`, sea-ice thickness `h_i` [m, cell-mean over the sea tile], snow water equivalent `h_s` [m, diagnostic/lagged], land-ice thickness `H_ice` [m, from Hydrology]. The prognostic atmosphere variable is the **sea-level-equivalent temperature** `T_sl = T_surface + Gamma z_eff` so that OLR and meridional transport see the free-troposphere signal (V1 did the same); local surface temperature is recovered in 2.2.5.

**2.2.2 Tile equations** (per unit tile area, W m^-2; `Q` from 2.1.3; month-resolved time step `dt = P_orbit/48`, implicit for all linear terms):

```
C_l  dT_l/dt = (1 - alpha_l) Q  - OLR(T_l; c)  - x_ex (1 - f) (T_l - T_o)      + A(T_bar)
C_o  dT_o/dt = (1 - alpha_o) Q  - OLR(T_o; c)  - x_ex  f  (T_o - T_l)           + A(T_bar)  - g(h) (T_o - T_m)
C_m  dT_m/dt = g(h) (T_o - T_m) + O(T_m) + U_up(T_m) + Wmoc(T_m) - rho_i L_f dh/dt|_basal
rho_i L_f dh/dt = k_i (T_f - T_o)/h_eff  - [ g_w (T_m - T_f) ]_{ice present}  (Semtner zero-layer, section 2.8.2)
T_bar = f T_l + (1 - f) T_o            # cell-mean air temperature seen by transport
```

- Heat capacities: `C_l = c_p p_s / g + rho_s c_s d_s` (atmospheric column 1.0e7 J m^-2 K^-1 at Earth pressure plus a soil/skin layer `d_s ~ 0.5 m`, `rho_s c_s ~ 2e6`); `C_o = c_p p_s / g` (air column) `+ ` nothing else (ocean in the slab); `C_m = rho_w c_w H_m`, `H_m = 60 m` effective mixed-layer depth (calibrated to the Earth sea-surface annual amplitude; V1 used 50 m). Using the actual air column `p_s/g` makes thermal inertia scale correctly for dense atmospheres (Venus) and thin ones (Mars).
- Land-sea exchange `x_ex` [W m^-2 K^-1]: energy-conserving between the tiles of a cell (land loses what sea gains: `f (1-f) x_ex` either way). Physical constant, calibrated at `N = 64` to the coastal contrast (value 2 to 8; mesh-convergence tested, section 5.6).
- Ocean-air coupling `g(h) = (1 - a_i) g_w + a_i k_i / h` with `g_w ~ 30 W m^-2 K^-1` (calibrated), `a_i = tanh(h / h_0)`, `h_0 = 0.5 m`, `k_i = 2.03 W m^-1 K^-1`.
- `A(T_bar)` is atmospheric transport (2.2.3); `O, U_up, Wmoc` are ocean transport, coastal upwelling and overturning (2.4). Freezing/melting uses enthalpy: if `T_m < T_f` freeze `dh = C_m (T_f - T_m)/(rho_i L_f)` and reset `T_m = T_f`; if `h > 0` and `T_m > T_f` melt from below by the equivalent amount; `T_f = -1.8 C` (35 psu).

**2.2.3 Atmospheric transport** `A_i = -(1/A_i) sum_j (F^diff_ij + F^adv_ij)`, applied equally to both tiles (so the cell integral is conserved):

```
F^diff_ij = kappa_ij * (l_ij/d_ij) * (T_bar_i - T_bar_j)
kappa_ij  = R^2 * Dbar_ij * M(T_ij)
Dbar_ij   = (1 - f_ij) D_sea(phi_ij) + f_ij D_land(phi_ij);   D_x(phi) = D_x,pole + (D_x,eq - D_x,pole) cos^5(phi)
F^adv_ij  = beta_T * c_a * Q_ij * T_bar_upwind          c_a = c_p p_s / g,  Q_ij from the wind streamfunction (2.3.2)
```

Earth-calibrated defaults (from V1, which took them from Ziegler and Rehfeld 2021 Table 1 and tuned): `D_sea = 0.65 -> 0.40`, `D_land = 0.65 -> 0.28 (N) / 0.20 (S)`, all times a global scale 1.3, east-west faces times 0.2 (`from-v1`). `beta_T` (share of the low-level wind's heat transport not cancelled by the return flow aloft) = 0.2 (`from-v1`, calibrated). `M(T)` is the optional **moist-static-energy scaling** for non-Earth or strongly different climates (Flannery 1984, `needs-doi-check`; Frierson et al. 2007 and Hwang and Frierson 2010, `verified-web`):

```
M(T) = (1 + (L_v/c_p) RH dq*/dT |_T) / (1 + (L_v/c_p) RH dq*/dT |_{T_ref=288 K}),   RH = 0.8,  q*(T) = 0.622 e*(T)/(p_s - e*(T))
e*(T) = e_0 exp[(L_v/R_v)(1/T_0 - 1/T)],   T_0 = 273.16 K, e_0 = 611.2 Pa
```

At 288 K the bracket is about 2.4 (latent contribution `Lambda ~ 1.4`); at 270 K about 1.6. `M` is off for Earth-calibrated runs within `|T - 288| < 5 K` only if explicitly disabled; default on, tag `game-choice`.

**2.2.4 Outgoing longwave radiation and CO2 forcing.**

```
OLR(T; c) = A_0 + B T_C - F(c, T)                      Earth-calibrated closure   (North and Coakley 1979: A_0 = 203.3, B = 2.09)
F(c, T)   = m [ OLR_RC(T, c_ref) - OLR_RC(T, c) ]       m = 0.903 (scales the clear-sky table to Myhre 5.35 ln 2 = 3.71 W m^-2 for 2xCO2 at 288.15 K)
```

`OLR_RC` is the cloud-free radiative-convective table of Kopparapu et al. (2013) as shipped with HEXTOR (Haqq-Misra and Hayworth 2022; MIT licence): `T = 190..370 K` (19 levels), `pCO2 = 1e-4 .. 10 bar` (91 levels), 1 bar N2 background. Bilinear in `(T, log10 pCO2)`; both terms of `F` use the same routine so `F(c_ref, T) = 0` exactly. Below the table's lowest pCO2 (~100 ppm) use the table's 100 to 200 ppm logarithmic slope (V1 CLM-170). The model's ppm is an inventory ratio, not a mole fraction (V1 CLM-167); with pN2 = 1 bar the mapping is `C' = C 1e-6; chi = C'/(1 + C'); p_tot ~ 1 + 1.52 C' bar`. For `g != g_Earth` use the first-order column-mass scaling `pCO2_eff = pCO2 g_E/g` (`needs-calibration`).

Required property: `d OLR/dT >= B_min = 1.0 W m^-2 K^-1` for all `T` in the EBM validity range `[190, 340] K`; the table's Simpson-Nakajima plateau (OLR_max ~ 282 W m^-2, Nakajima et al. 1992; Goldblatt et al. 2013) lies at the top of the range. If `ASR > OLR_max` at any `T` the planet is a runaway-greenhouse state: the EBM is not run; classify `Phase = RunawaySteam` (2.6.5).

**2.2.5 Surface temperature, lapse rate, mass-elevation.**

```
T_surf = T_sl - Gamma z_s + k_ME (qhat - Q_0) Zhat            (land cells; z_s = surface elevation incl. land ice, m)
Gamma  = 6.5 K/km default (Earth); generic Gamma = min(Gamma_m(T, p), g/c_p)
Gamma_m = (g/c_p) [1 + L_v q*/(R_d T)] / [1 + L_v^2 q* eps_w /(c_p R_d T^2)]          eps_w = 0.622
```

`T_surf` is used for snow/ice albedo decisions, melt, Koppen classes, PET and the weathering kernel; `T_sl` for OLR and transport.

**2.2.6 Mass-elevation effect** (Barry 2008; V1 `mass-elevation-effect.md`, calibration to stations): broad high ground is warmer in summer than a lone peak of equal height. `Zhat_c = max(0, min(z_c, B[z'])_c)`, `z' = z` on bare land and 0 at sea and under `>= 1 m` of land ice; `B` is a heat-kernel smoothing on the cube graph with standard deviation 150 km (implement as `k` explicit/implicit Laplacian steps whose variance matches, replacing V1's two-pass box filter); `qhat = Q_TOA(phi, month)/(S_a/4)` clamped to `[0.60, 1.42]`; `K_ME = 2.43e-3 K m^-1`, `Q_0 = 0.792` (`from-v1`, `calibrated` against station warmth, abstract-only sources). Land ice receives no mass-elevation warming ("ice heats no air").

**2.2.7 Albedo.** TOA albedo from a single-slab atmosphere over a surface of albedo `alpha_s` (Donohoe and Battisti 2011 decomposition):

```
alpha = alpha_a + tau_a^2 alpha_s / (1 - alpha_a alpha_s)         alpha_a = 0.25 (cloud + Rayleigh reflectivity), tau_a = 0.60 (one-way transmissivity)
```

Earth-check: `alpha_s = 0.12 -> alpha = 0.294`; `alpha_s = 0.70 (snow/ice) -> 0.555`. `alpha_a` may fall linearly by up to 0.07 at `T_global < 255 K` (fewer clouds, snowball tests: Hu et al. 2011, Abbot et al. 2012, `needs-calibration`). Surface albedo by tile:

```
alpha_s,l = (1 - f_snow)[ f_veg alpha_veg + (1 - f_veg) alpha_bare ] + f_snow alpha_snow ;  land ice: alpha_s = 0.70 (bare firn 0.55 ablating)
f_snow    = (1/2)[1 - tanh((T_surf + 1 C)/2.5 K)]     for seasonally snow-covered land (lagged, mass-limited by P_snow of the previous pass)
alpha_s,o = (1 - a_i) 0.06 + a_i alpha_ice           alpha_ice = 0.65 (snow-covered 0.75, melt ponds 0.5)
```

`alpha_veg, alpha_bare` come from the land-cover classes of section 2.7 (same reflectance table, broadband), so the EBM and the satellite picture are consistent. Smooth transitions (width >= 2 K) are mandatory to keep the Jacobian continuous (section 5.4).

**2.2.8 Annual-cycle solve.** Integrate `dt = P_orbit/48` (about 7.6 days for Earth), implicit Euler for `{OLR linearisation, diffusion, upwind advection, tile exchange, ocean coupling}` as one sparse system per step (2 tiles + slab per cell; symmetric positive definite for the diffusion part, M-matrix with upwind advection); preconditioned CG/BiCGStab with 2x2 multigrid coarsening (the mesh supports it). Repeat annual cycles until the annual-mean temperature change is below 0.02 K everywhere and the global TOA imbalance `|<ASR - OLR>| < 0.1 W m^-2` (excluding intentional ocean heat uptake). Warm-start from the previous epoch's state. Energy conservation identity (unit test): `d/dt Sum_i A_i (f C_l T_l + (1-f) C_o T_o + C_m T_m - rho_i L_f h) = Sum_i A_i [ASR - OLR]` to machine precision, because all transport terms telescope.

---

### 2.3 Large-scale circulation fields (winds)

**2.3.1 Hadley extent from the thermal Rossby number** (Held and Hou 1980; Kaspi and Showman 2015). With `Delta_h` the equator-pole potential-temperature contrast scale from the EBM (`Delta_h ~ 1/3` for Earth), `H_t = R_d T_bar / g` the tropospheric scale height, `theta_0 = T_bar`:

```
Ro_T = g H_t Delta_h / (Omega^2 R^2),     phi_H = min( pi/2 , sqrt( (5/3) Ro_T ) )
```

`phi_H ~ 28 to 30 deg` for Earth; `phi_H = pi/2` for Venus-like slow rotators (pole-to-pole cell); small `phi_H` for fast rotators gives multiple jets (Rhines-scale width `pi sqrt(U/beta)` bounds the cell count).

**2.3.2 Surface wind belts.** Band edges at `k phi_H`, `k = 1, 2, ...` until `pi/2`; sign alternates starting with easterly (trades) in `[0, phi_H]`, westerly in `[phi_H, 2 phi_H]`, easterly in the polar band. Zonal wind `u_s(phi) = U_k sin( pi (|phi| - (k-1) phi_H)/phi_H )` within band `k` (`U_1 = 5.0`, `U_2 = 8.0` westerlies, `U_3 = 3.0` m s^-1 for Earth, `from-v1` calibrated against reanalysis, V1 CLM-124 used 850 hPa bumps -6, +9, -2 m/s at 12, 45, 82 deg). The **energy-advection** velocity is the non-divergent field of 2.0.3 built from this profile plus the ITCZ-shifted meridional part. The **ITCZ latitude** `phi_I(month)` is the latitude of maximum surface moist static energy `h = c_p T + L_v q` (energetic framework; Schneider, Bischoff and Haug 2014, `needs-doi-check`), which migrates seasonally and over land produces monsoon onset.

**2.3.3 Thermal-low monsoon flow** (V1 CLM-141 form, Lindzen and Nigam 1987 `needs-doi-check`). Surface-pressure anomaly from the tile air-temperature departure from its zonal mean: `p' = kappa_p (T_bar - <T_bar>_zonal)`, `kappa_p = -60 Pa K^-1` (warm land gives low pressure). Friction-geostrophic wind (`r` = Rayleigh drag, `1e-5 s^-1`):

```
u = ( r a + f b ) / ( r^2 + f^2 ),   v = ( r b - f a ) / ( r^2 + f^2 ),   (a, b) = -(1/rho_a) grad p'
```

This divergent wind carries moisture (it is real convergence, 2.5) but is excluded from the energy advection of 2.2.3 to keep heat transport non-divergent.

**2.3.4 Surface wind stress** for the ocean: `tau = rho_a C_D sqrt(|u|^2 + u_g^2) u`, gustiness `u_g = 3 m s^-1` (sea) and `2` (land), `C_D = 1.2e-3` for `|u| < 11 m s^-1`, `(0.49 + 0.065 |u|) 1e-3` for `11 to 25` (Large and Pond 1981, `verified-web`; Large and Yeager 2004 NCAR TN-460 used by V1, `needs-doi-check`). `rho_a = p_s/(R_d T)`.

---

### 2.4 Ocean: gyres, western intensification, upwelling, overturning, heat transport

**2.4.1 Depth-integrated steady vorticity balance** (Sverdrup 1947; Stommel 1948; Munk 1950). Rigid lid, constant depth, linear bottom drag `R_s` [s^-1]. With `U = k_hat x grad(psi)` [m^2 s^-1 transport per unit width, `psi` in m^3 s^-1 where 1 Sv = 1e6]:

```
J(psi, f) + R_s Laplacian(psi) = (1 / rho_0) k_hat . curl(tau)         J(psi,f) = psi_x f_y - psi_y f_x  ->  beta psi_x on a beta plane
Munk variant:  J(psi,f) = curl(tau)/rho_0 + A_H Laplacian^2(psi)                       boundary width delta_M = (A_H / beta)^(1/3)
Stommel width: delta_S = R_s / beta
```

Interior (away from coasts) reduces to **Sverdrup balance** `beta V = curl(tau)/rho_0`. Westward intensification arises because `R_s Laplacian psi` is needed to close the return flow where `beta` blocks it in the interior: a narrow warm poleward boundary current on the **western** side (Gulf Stream, Kuroshio, Brazil, East Australian, Agulhas), a broad slow equatorward interior and weak, **cold equatorward eastern-boundary** flow (California, Canary, Humboldt, Benguela). Hurdle: the physical boundary-layer width (Munk ~ 70 to 80 km for `A_H = 1e4`) is below the 72 to 144 km mesh, so the drag is set numerically:

```
R_s,i = 1.5 beta_i dx_i,     delta_S >= 1.5 dx   (mesh-resolved boundary layer; V1 value)        dx_i = sqrt(A_i)
```

The transport, hence the heat transport, is set by the Sverdrup interior and is only weakly sensitive to boundary-layer width; the width is a resolution artefact documented as such.

**Discretisation:** cell-centred `psi`; Laplacian `R_s sum_j l_ij (psi_j - psi_i)/(d_ij A_i)`; planetary-vorticity term in flux form `(1/A_i) sum_j f_ij (psi_b - psi_a)_ij` with `f_ij = 2 Omega sin(phi)` at the face midpoint (valid because the discrete transport is non-divergent). Dirichlet `psi = 0` on every land cell and on cells shallower than `h_flow = 100 m` (so shelf seas and shallow sills block barotropic flow; this uses bathymetry and the sea-level-dependent mask from Flexure). Solve with BiCGStab + AMG, 12 monthly steady solves per epoch (response time of the barotropic Rossby adjustment is weeks), annual mean also stored.

**Known limitation (documented, not hidden):** `psi = 0` on all land forbids net circulation around islands and continents: no Antarctic Circumpolar Current and no Indonesian Throughflow. The island rule of Godfrey (1989, `verified-web`) assigns each landmass its own constant `psi_k`; v2.0 ships `psi = 0` plus a parametric circumpolar transport `Psi_ACC = 100 to 150 Sv x (open-channel factor in [0,1])` when an unobstructed circumpolar latitude band exists, and v2.1 implements the island rule. Tag `game-choice`.

**2.4.2 Gyre heat transport.** Slab-temperature advection with the gyre volume flux:

```
Q_ij = psi_b - psi_a  [m^3 s^-1],      F^gyre_ij = gamma_o rho_w c_w Q_ij T_m,upwind(ij)         [W]
O(T_m)_i = -(1/A_i) sum_j F^gyre_ij  + K_o rho_w c_w H_m/A_i sum_j ... (eddy diffusion, K_o = 0.3 W m^-2 K^-1 equiv., V1 CLM-127, not across land)
```

`gamma_o <= 1` is the fraction of the barotropic transport that is thermally active (calibrated so that the **northern ocean heat transport peak is 1.5 to 2.0 PW at 15 to 25 N**, Trenberth and Caron 2001; V1's value 1.0 gave 3.1 PW, i.e. too strong). A subtropical gyre of 30 Sv with a 4 to 5 K west-east contrast carries ~0.5 to 0.6 PW, consistent with the target. `gamma_o` is expected near 0.5 to 0.7 and is calibrated, not assumed.

**2.4.3 Coastal upwelling and eastern-boundary deserts.** At a coastline segment of length `l_c` the alongshore stress component `tau_alongshore` drives offshore Ekman transport `M_E = tau_along/(rho_0 |f|)` [m^2 s^-1] (guard: `|f| >= 2 Omega sin(5 deg)` near the equator). Upwelling volume flux through the cell: `W_up = max(0, M_E) l_c` [m^3 s^-1] (zero for onshore-converging favourable-in-the-other-sense winds). Heat sink on the slab: `U_up = -rho_w c_w (W_up/A_i) (T_m - T_sub)`, with subsurface source `T_sub = T_deep + (T_m - T_deep) exp(-z_u/z_th)`, `z_u = 100 m`, `z_th = 500 m` (calibrated to 6 to 8 K SST depression off Peru and Namibia). Bakun (1990) discusses the wind-driven dependence; Ekman pumping `w_E = curl(tau/(rho_0 f))` is applied in the open ocean for the subpolar/ subtropical cells and is included implicitly by the Sverdrup interior. The cold SST feeds 2.5.5 (inversion, stratocumulus, rain suppression: Klein and Hartmann 1993; subtropical anticyclone + monsoon-desert mechanism, Rodwell and Hoskins 2001): Atacama (16 mm/yr) and Namib are the targets.

**2.4.4 Sea-surface salinity** is not prognosed in v2.0 (no brine rejection or freshwater forcing). Consequence: overturning location is imposed by 2.4.5, not predicted; freezing point is fixed at `-1.8 C`.

**2.4.5 Walin-bounded overturning (replaces V1's fixed-Sv conveyor).** Sinking is allowed only in ice-free sea cells that lose heat to the atmosphere. For cell `i` in a winter-mean heat-loss state `Q_loss,i = g(h)(T_m - T_o)` (positive when the air is colder):

```
Phi_i = eta_s * max(0, Q_loss,i) A_i / ( rho_w c_w DeltaT_i ),      DeltaT_i = max(2 K, T_m,i - T_deep)             (Walin 1982)
Phi_i <= w_max A_i,     w_max = 8e-6 m s^-1 (V1 CLM-204; Earth's North Atlantic sinks at 4.7e-6)
Psi = Sum_i Phi_i  [m^3 s^-1]    (diagnosed, not imposed;  Earth target 17 Sv: McCarthy 2015, Frajka-Williams 2019, from-v1 needs-doi-check)
```

Water conservation: the sinking `Psi` is compensated by upwelling spread over open ocean area `A_up` equatorward of `phi_up` (default 50 degrees, `game-choice`), `w_up = Psi/A_up`. The surface limb is the **potential flow** `chi` solving `Laplacian chi = s` (sources `+w_up` at upwelling cells, sinks `-Phi_i` at sinking cells, Neumann on land), `U_limb = -nu grad chi` (non-divergent by construction in the sense that all sources are accounted), heat carried upwind `F^moc_ij = rho_w c_w Q^chi_ij T_m,upwind`. Upwelling cells receive `-rho_w c_w w_up (T_m - T_deep)`; the deep reservoir temperature is the Psi-weighted mean sinking temperature of the previous annual cycle (closes the deep-ocean energy budget exactly). The heat removed from a sinking cell is bounded by the heat it loses to the air, so no cell can receive a heat sink larger than its own cooling: this is the exact V1 failure mode, made impossible by construction (trap 5.2).

**2.4.6 Global ocean heat transport diagnostic** `OHT(phi) = Sum_{ocean cells on the latitude circle} F^gyre + F^moc + F^eddy` for validation; the atmospheric transport `AHT(phi)` from 2.2.3 integrated over the circle; `OHT + AHT` must equal the integral of the TOA imbalance (Trenberth and Caron 2001: atmosphere 5.0 +/- 0.14 PW peak at 43 N, ocean ~2 PW peak).

---

### 2.5 Moisture transport, orographic precipitation, rain shadows, monsoons, aridity

**2.5.1 Choice of formulation (decision, reversible).** Smith and Barstad (2004) is a linear Fourier-space theory on a plane: it needs a regular cartesian grid and an FFT, and on a sphere it is distorted by the cylindrical (equirectangular) mapping near the poles (V1 had to resample Earth's relief onto a Lambert equal-area grid for exactly this reason). V2 therefore uses its **real-space equivalent**:

- the **forcing** of Smith and Barstad / Smith (1979): upslope-forced condensation `C_w (V . grad z_s)`, evaluated from the cell least-squares gradient (2.0.2);
- the **delay, dispersal and fallout** of Smith and Barstad's `tau_c, tau_f` expressed as length scales `L_c = |V| tau_c`, `L_f = |V| tau_f`, and carried by the **two-component upwind budget of Hergarten and Robl (2022, LFPM 1.0, `verified-web`; equations 3 to 11 read)**, which is formulated for arbitrary graphs and conserves water.

LFPM's own orographic mechanism (re-evaporation efficiency decaying with altitude, `alpha = alpha_0 exp(-z/H_0)`, `H_0 = T_0^2/(a Gamma)`) is **not** used for the orographic source, to avoid double counting with the explicit upslope term; `alpha` is kept constant (re-evaporation of cloud water into vapour in subsaturated air). Validation: a single Gaussian ridge in a plane test domain must reproduce Smith and Barstad's windward-peak position and leeward decay length `~L_f` within 20 % (section 4.4).

**2.5.2 Column budgets.** `Q_v`, `Q_c` are vapour and cloud-water column masses [kg m^-2]. Steady state per month (vapour lifetime about a week is short against the month):

```
Div(V Q_v) - Div(K_q Grad Q_v) = E - (Q_v - alpha Q_c)/tau_c - S_oro - P_conv
Div(V Q_c) - Div(K_q Grad Q_c) = (Q_v - alpha Q_c)/tau_c + S_oro - Q_c/tau_f
P_stratiform = Q_c / tau_f
P = (P_stratiform + P_conv) (1 - f_evap) * eta_sub(T_m, subsidence)         [kg m^-2 s^-1]; 1 kg m^-2 = 1 mm
```

`V` is the low-level wind of 2.3 including the divergent thermal-low and Hadley inflow (convergence is physical here: it piles up vapour and triggers rain, which is how ITCZ and monsoon rain arise). `K_q = 1.5e6 m^2 s^-1` (eddy; V1 CLM-139, uncited, `calibrated`; GREB uses 2 to 8e5, Dommenget and Floeter 2011). Discretisation: first-order upwind face fluxes, implicit, 2x2 block Gauss-Seidel per cell, sweeping in upwind-to-downwind order using strongly-connected-component grouping because closed circulations (cyclones, the Hadley loop) create cycles in the flow graph.

Parameters (LFPM section 7 and V1 calibration): `L_f = L_c = 25 km` at `|V| = 10 m s^-1` so `tau_f = tau_c = 2500 s`; re-evaporation `alpha` from `L_l = 500 km` (V1 CLM-194 `beta = 18.05`, `from-v1`). At 72 to 144 km mesh spacing `L_c, L_f < dx`: the implicit scheme then sets rain within the cell where it is generated, the correct limit.

**2.5.3 Terms.**

*Evaporation* (energy-limited, giving Held and Soden's ~2 to 3 % per K hydrological sensitivity rather than the 7 % per K of an unconstrained bulk formula):

```
E_ocean = alpha_PT * Delta/(Delta + gamma_psy) * R_n / L_v             Priestley-Taylor, alpha_PT = 1.26 (calibrate on global E ~ 1.2 m/yr)
E_land  = beta(S) * PET,     PET = alpha_PT Delta/(Delta + gamma_psy) (R_n - G)/L_v          Priestley and Taylor 1972
beta(S) = min(1, S / (0.75 S_max)),   S_max = 150 mm;  bucket dS/dt = P_rain + melt - E_land - Runoff_overflow      (Manabe 1969, verified)
Delta = d e*/dT [Pa K^-1];  gamma_psy = c_p p_s /(0.622 L_v) = 66 Pa/K at sea level
```

`R_n` is the surface net radiation `(1 - alpha_s) Q tau_a - LW_net(T)` with `LW_net = 55 W m^-2` at 288 K decreasing 1 W m^-2 K^-1 (calibrated; needs a one-pass iteration with the EBM). Ocean evaporation draws from `Q_v`; land evaporation is returned to the air in full (recycling 1, V1 CLM-195).

*Column saturation* `Q_sat(T) = (p_s/g) q*(T) x 0.7` (vertical-structure factor 0.7 for the moisture-weighted column, calibrated; V1 used `70 kg m^-2 e^(0.065 (T-27))`, consistent: Clausius-Clapeyron `7 % K^-1`).

*Convective rain* (relative-humidity law of Bretherton, Peters and Back 2004, `verified-web`): `P_conv = (Q_v/tau_P) exp( a (Q_v/Q_sat - r_ref) )`, `a = 11.4, tau_P = 6.6 days, r_ref = 0.7` (V1 CLM-145).

*Orographic condensation* (Smith 1979 / Smith and Barstad 2004): with `w = V . grad z_s` and humidity-limited coefficient

```
C_w = rho_Sref (Gamma_m / gamma_env) * min(1, Q_v / Q_sat)                  [kg m^-3]      rho_Sref = e*(T_low)/(R_v T_low)
S_oro = min( C_w max(0, V . grad z_s) , Q_v / tau_min )                     [kg m^-2 s^-1]   tau_min = 1800 s (cannot condense more than the column holds)
```

with `Gamma_m` the moist-adiabatic lapse rate (2.2.5) and `gamma_env` the environmental lapse rate (6.5 K/km). Orographic condensation uses the cell-mean slope of the resolved surface plus a **sub-grid relief term** `V . grad z_s -> V . grad z_s + c_sg sigma_z/dx |V|` (`sigma_z` the sub-grid relief standard deviation from Tectonics; `c_sg = 0.1`, `game-choice`) so unresolved ranges still rain out. Positivity is guaranteed by the `min`.

*Rain shadow* emerges: the windward cell removes `S_oro` from `Q_v`; the cloud water formed is advected one cell and rains within `L_f`; leeward cells receive vapour already depleted, and descending air (`V . grad z_s < 0`) re-evaporates cloud water (`alpha Q_c` term). V1 noted LFPM-style models do not collapse to a bone-dry lee (no truncation needed).

*Cold-SST/subsidence suppression* (coastal deserts): `eta_sub = exp(-max(0, T_zonal,sea - T_m) / 3.3 K) * (1 - 0.5 S_Hadley)` where `T_zonal,sea` is the zonal-mean SST at that latitude and `S_Hadley in [0,1]` the descending-branch weight (`1` at `phi_H`, `0` in the ITCZ); the 3.3 K scale reproduces V1's `e^(0.3 dT)` fit; physically the lower inversion (lower-tropospheric stability, Klein and Hartmann 1993) shuts off convection. Test targets: Atacama 16 mm yr^-1, Namib < 30 mm yr^-1, Sahara 11 mm yr^-1.

**2.5.4 Rain/snow partition.** `f_snow = (1/2)[1 - tanh((T_surf - 1.0 C)/1.5 K)]`; `P_snow = f_snow P`, `P_rain = (1 - f_snow) P` (monthly), passed to Hydrology; `T_surf` includes lapse rate so mountain precipitation falls as snow above the snowline.

**2.5.5 Monsoon reversal.** Not a separate module: (i) the thermal-low wind (2.3.3) reverses sign with the land-sea temperature contrast; (ii) the ITCZ follows the maximum moist static energy onto the heated continent; (iii) the moisture budget then advects ocean vapour inland and the land's low-level convergence produces `P_conv` and orographic rain. Monthly solves (12) therefore give monsoon seasons; the annual rain is the sum. Target: Mumbai 3,096 mm yr^-1 (V1 reached 904 mm with belts; goal >= 1,500 mm), Sahel/West Africa wet season 6 to 9 months of `P > 60 mm`.

**2.5.6 Held-Soden scaling as a test, not a forcing.** Global-mean precipitation must rise ~2 to 3 % per K (Held and Soden 2006) while column vapour rises ~7 % per K; mean convective mass flux falls. The energy-limited evaporation of 2.5.3 produces this; it is checked in a `+2 K` and `2xCO2` run (section 4.4).

**2.5.7 Aridity, PET and runoff** (feeding Koppen and Hydrology). `PET` from 2.5.3. Aridity index `AI = P/PET` (UNEP classes: hyper-arid < 0.05, arid 0.05 to 0.2, semi-arid 0.2 to 0.5, dry sub-humid 0.5 to 0.65). Budyko-Fu evapotranspiration with `phi_B = PET/P`:

```
E/P = 1 + phi_B - (1 + phi_B^omega)^(1/omega),     omega = 2.6   (Fu 1981 via Zhang et al. 2001, V1 HYD-034; omega is lithology/vegetation dependent, 1.5 to 4)
Runoff_annual = P - E       (so Runoff <= P exactly; no runoff blow-ups)
```

Runoff `Q_i = P_i - E_i` is the only quantity passed to weathering, erosion and rivers; because `E >= 0` and `P` is bounded by the moisture budget (`P <= E_ocean + convergence`), the V1 pathology (runoff 634 m/yr) cannot occur (trap 5.3).

---

### 2.6 Deep-time carbon-silicate thermostat, planetary thresholds, Milankovitch cycles

**2.6.1 Reservoir budget (mol of carbon in atmosphere + ocean).** Walker, Hays and Kasting (1981) negative feedback, written with the explicit buffer:

```
dM/dt = F_v(t) + F_LIP(t) + F_carbonate-metamorphic - F_sil(T, pCO2, Q, f_ice, E, ...) - F_org,burial + F_org,weathering
M = M_atm + M_ocean (DIC);   pCO2 = pCO2(M) by a Revelle-type buffer:  dM/d ln pCO2 = B_C = 4e17 mol (Earth, order-of-magnitude: ocean DIC 3.4e18 mol / Revelle factor ~10 plus atmosphere 5e16 mol)
```

Earth numbers for scale: atmospheric CO2 at 280 ppm = `1.77e20 mol_air x 280e-6 = 4.96e16 mol`; outgassing `F_v0 ~ 6.65e12 mol yr^-1` (V1 `DEGASSING_EARTH_MOL_YR`; the literature range is 6 to 10e12, `needs-doi-check`). Restoration time `tau_CO2 = B_C / (dF_sil/d ln pCO2)`; with `dF_sil/d ln pCO2 ~ 0.66 F_v0` (below) `tau_CO2 ~ 4e17/(0.66 x 6.65e12) ~ 9e4 yr`, i.e. weathering restores CO2 within ~100 kyr, the standard result (BLAG; Walker et al. 1981; Berner and Kothavala 2001).

**2.6.2 Silicate weathering law** (cell-wise, then summed; WHAK / GEOCARB form with the runoff and supply-limit refinements of Maher and Chamberlain 2014 and West et al. 2005; exponents are `calibrated`, forms are sourced):

```
w_i = A_i f_land,i (1 - f_ice,i) * lambda_lith,i * f_bio(t) * (Q_i/Q_0)^gamma_q * exp[(T_surf,i - T_0)/tau_w] * (pCO2/pCO2_0)^beta_w        kinetic limit  [mol yr^-1]
w_i^supply = A_i f_land,i * E_i * X_cation,i                                                                                      supply limit   (E = physical erosion rate m yr^-1, X = Ca+Mg mol per m of fresh rock)
W_i = w_i w_i^supply / (w_i^k + (w_i^supply)^k)^(1/k)      smooth-min, k = 4                                                       (bounded by BOTH limits)
F_sil = Sum_i W_i
```

Defaults: `tau_w = 12 K` (V1 used an e-fold of 11.1 K, `e^(0.09 (T-15))`; plausible range 8 to 15 K from activation energy and runoff; `calibrated`), `beta_w = 0.3` (range 0 to 0.5), `gamma_q = 0.65` (`calibrated`), `T_0 = 288 K`, `pCO2_0 = 280 ppm`. Normalise so that at Earth's pre-industrial state `F_sil = F_v0`: this fixes `lambda_lith` units; the planet then settles where `F_sil = F_v`. `f_bio(t)`: weathering enhancement by vascular plants, a step from 1 to ~2 to 5 between ~470 and ~350 Ma (Berner 1997; Kump et al. 2000; `needs-doi-check` for the factor) and `1` before land plants. `lambda_lith,i` increases for basalt/LIP surfaces (felsic/mafic from Tectonics; basalt weathers ~5 to 10 x faster per unit area, `needs-doi-check`). Ice-covered land weathers nothing (`f_ice`). Weathering `W_i` is **bounded above** by `w_i^supply`, so a spike in runoff or kernel (V1: x1.3e8) cannot draw down the atmosphere faster than rock is delivered.

**2.6.3 Implicit solver (the only way atmospheric carbon changes).** Over a climate epoch `Delta t` (1 to 10 Myr, much longer than `tau_CO2`):

1. **Cheap surrogate for the weathering curve.** The zonal 1D seasonal EBM (2.6.7) evaluated with the same weathering law gives `F_sil^1D(p)` for any `p` in microseconds (log-spaced anchors `p_k = 10 ... 3e5 ppm`, monotone cubic in `ln p`).
2. **2D correction.** Run the full 2D EBM annual cycle (warm-started) at the current trial `p`; compute `F_sil^2D(p)` by 2.6.2; set the multiplicative correction `c = F_sil^2D(p)/F_sil^1D(p)` (a smooth, slowly varying factor; it carries continentality, lapse and mass-elevation effects the zonal model lacks).
3. Use `F_sil(p') = c F_sil^1D(p')` for the root search in step 4; re-run the 2D model at the root and update `c`; at most three 2D solves per epoch (typically two); the final `|F_sil^2D - F_in| / F_in` is **reported** (convergence diagnostic), never silently repaired. Budget at `N = 64`: 2D solve (warm-started, 2 to 3 annual cycles) target 0.5 to 2 s, so an epoch costs 1.5 to 6 s and 100 epochs 3 to 10 minutes on one core, within the 15-minute V2 target on several cores (targets, not measurements); a first pass at `N/2` can seed the fine run.
   The weathering curve is **not** monotone in `p` near snowballs (glaciation removes weathering at low `p`: a fold), so the root of `F_sil = F_in` may be multiple. All roots are bracketed; the continuation follows the root connected to the previous epoch's state (hysteresis, as in 2.6.6) and the others are reported as `alt_equilibria`.
4. Solve backward-Euler `M^{n+1} - M^n = Delta t [F_in - F_sil(p^{n+1})]` by Brent root-finding on `ln p ∈ [ln 3, ln 1e6]` with `M(p)` from the buffer. For `Delta t >> tau_CO2` this converges to the steady state `F_sil = F_in`; for `Delta t` short it integrates the transient exactly and unconditionally stably. Large pulses (`F_LIP`) are integrated analytically over their duration inside the interval.
5. **Carbon ledger:** `M^{n+1} - M^n = Delta t (F_in - F_sil) + (organic and metamorphic fluxes)` holds to `1e-9` relative. Atmospheric pCO2 is never rescaled by a factor outside this equation (section 5.1).

**2.6.4 Degassing and organic fluxes** are *inputs* from Tectonics (section 3): `F_v = F_ridge(spreading length x rate) + F_arc + F_plume`; stagnant-lid planets have `F_ridge = 0` and plume-only degassing; LIPs inject `M_LIP` mol over `T_LIP` yr. Organic carbon burial/weathering is optional (`beta_org`), default a constant fraction of `F_v` so that the model is a pure silicate thermostat as in Walker et al. (1981); COPSE/GEOCARB-class extensions (Berner and Kothavala 2001; Lenton et al. 2018; Colbourn et al. 2013) are future work.

**2.6.5 Planetary state classification and thresholds** (state machine, report-only; no auto-revert):

```
S_eff = S_star(t, a) / S_E,   S_E = 1361 W m^-2 (the present Earth value)
S_eff,boundary(T_eff) = S_eff,sun + a T* + b T*^2 + c T*^3 + d T*^4,   T* = T_eff - 5780 K        (Kopparapu et al. 2013, Table 3, verified in the paper)
```

| Boundary | S_eff,sun | a | b | c | d |
|---|---|---|---|---|---|
| Recent Venus | 1.7753 | 1.4316e-4 | 2.9875e-9 | -7.5702e-12 | -1.1635e-15 |
| Runaway greenhouse | 1.0512 | 1.3242e-4 | 1.5418e-8 | -7.9895e-12 | -1.8328e-15 |
| Moist greenhouse | 1.0140 | 8.1774e-5 | 1.7063e-9 | -4.3241e-12 | -6.6462e-16 |
| Maximum greenhouse | 0.3438 | 5.8942e-5 | 1.6558e-9 | -3.0045e-12 | -5.2983e-16 |
| Early Mars | 0.3179 | 5.4513e-5 | 1.5313e-9 | -2.7786e-12 | -4.8997e-16 |

(1 M_Earth, cloud-free 1D; clouds and 3D effects move the edges, e.g. a ~10 % higher runaway threshold in the 3D model of Leconte et al. 2013, magnitude `needs-doi-check`.) Phases: `Frozen` (global mean < 250 K and ice fraction > 0.9), `Temperate`, `Greenhouse` (`S_eff` above moist greenhouse or `T_global > 320 K`), `RunawaySteam` (above the runaway boundary or `ASR > OLR_max`), `MagmaOcean` (> 1800 K, outside the EBM), `Airless` (`p_s < 1e-4 bar`: no EBM transport, radiative-equilibrium surface only). The EBM is only run for `Frozen`, `Temperate`, `Greenhouse` with `T <= 340 K`.

**2.6.6 Snowball initiation and high-CO2 deglaciation.** Mechanisms (Budyko 1969, Sellers 1969, Caldeira and Kasting 1992, Pierrehumbert 2005, Abbot et al. 2012, Hoffman et al. 2017): ice-albedo feedback has an unstable ice-line branch; below `S/S_0 ~ 0.94` the EBM has only the snowball solution; coupled with the thermostat the CO2 draws down only when weathering is large and falls to zero during a snowball. Required behaviours:

- **Entry:** reduction of `F_in/F_sil`-balance CO2 when solar flux, continental position (low-latitude land raises weathering, Donnadieu et al. 2004) or albedo changes place the equilibrium on the snowball branch; the EBM solution with warm and cold start flags bistability (report both, take the branch the continuation follows).
- **Exit:** during a snowball `F_sil = 0` (ice-covered land + cold) while `F_v > 0`, so `dM/dt = F_v`: CO2 rises linearly until ice-albedo warming wins. Escape CO2 from V1's research note with the RC-table law: ~1.9e5 ppm for today's Sun (1.1e5 with +10 W m^-2 snowball cloud greenhouse; 6e4 with +20); Cryogenian Sun 0.938 S_0: 1.8e5 ppm without extra cloud. Geochemical proxy range 1e4 to 1e5 ppm (Hoffman et al. 2017); physical models 0.2 to 1 bar (RC 0.21 bar, Hu et al. 2011 `verified-web`; EBMs 0.29 to 0.9 bar, Pierrehumbert et al. 2011). Time to escape `Delta M / F_v`: `0.2 bar = 2.4e19 mol / 6.65e12 mol yr^-1 = 3.6 Myr` (consistent with 4 to 30 Myr in the literature).
- **Parameters** `snowball_cloud_w_m2` (extra cloud greenhouse on frozen surfaces, 0 to 20) and `ice_albedo_snowball` (0.55 to 0.70) are inputs exposed to the planet spec, defaults 0 and 0.62.

**2.6.7 Milankovitch glacial cycles and the fast sub-clock.** Running the 2D EBM at 1 kyr resolution for 500 Myr is impossible; V1's fast 1D clock accumulated corrections and fluxes that fed the CO2 problems. V2 uses an **anomaly emulator** that cannot run away because it never carries state through a feedback loop:

```
T_fast(i, month, t) = T_2D(i, month; orbit_ref, pCO2_ref) + J_i(month) [ T_1D(phi_i, month; orbit(t), pCO2(t)) - T_1D(phi_i, month; orbit_ref, pCO2_ref) ]
```

`T_1D` is the cheap zonal seasonal EBM (North and Coakley 1979; North, Mengel and Short 1983; 90 bands, land fraction per band, microsecond solve), `J_i` a precomputed sensitivity from the zonal band to the 2D cell (the ratio of the 2D EBM's cell response to a +/-2 K and a +/-30 W m^-2 summer-insolation perturbation, evaluated at epoch time and stored, `game-choice`). Used for: (i) orbital envelope outputs per epoch (`T_summer_65N_min/max`, ice-sheet potential extent, snowline altitude range), (ii) the sea-level cycle sub-clock below, (iii) the last ~2 Myr of a run at 1 to 5 kyr steps if the user asks for Pleistocene detail.

Ice volume emulator (Imbrie and Imbrie 1980; Paillard 1998 `verified-web`): `dV/dt = (V_eq(I) - V)/tau`, `tau = tau_g` if `V_eq > V` else `tau_d`; `I = Q_65N,JJA(t) - <Q>` is the summer insolation anomaly; `V_eq = -kappa_I I / sigma_I` bounded to `[0, V_max]`; time constants of the Imbrie and Imbrie form are an order of magnitude apart (growth ~tens of kyr, decay ~10 kyr, `needs-doi-check` for the precise numbers), amplitude `V_max` from the Hydrology ice-sheet capacity of the supercontinental land at the pole. The pacing relationship (obliquity 41 kyr, eccentricity ~100 kyr as envelope, precession 19 to 23 kyr; Hays et al. 1976, Huybers and Wunsch 2005, Lisiecki and Raymo 2005) is a **validation target on Earth only**, not enforced on other worlds. Output: `delta_sea_level_m(t)` to Flexure/Sea-level, `ice_age_epochs` to the EventLog.

**2.6.8 Habitability and benchmark inputs for exoplanets.** Stellar spectrum effects on ice albedo (Shields et al. 2013, `verified-web`: cooler stars with redder light lower ice albedo) enter through `alpha_ice(T_eff)` option; tidal-locking cases use `Spin = Synchronous` (2.1.3).

---

### 2.7 Koppen-Geiger classes, biomes, vegetation, Earth-from-space composite

**2.7.1 Koppen-Geiger classification** (Peel, Finlayson and McMahon 2007, `verified-web`; Beck et al. 2018 maps for validation). From the twelve monthly `T_surf` and `P` on each cell (computed on the fine synthesis grid by lapsing each month to the local height, as V1 did):

```
T_ann, T_hot, T_cold (C);  P_ann, P_dry, P_sdry, P_wdry, P_swet, P_wwet (mm; s = summer half, w = winter half-year)
Arid (B):  P_th = 2 T_ann + 280 if >= 70 % of P_ann in winter half; 2 T_ann if >= 70 % in summer half; else 2 T_ann + 140.   B if P_ann < 10 P_th;  BW if P_ann <= 5 P_th else BS;  h if T_ann >= 18 else k
A (T_cold >= 18):  Af P_dry >= 60;  Am (not Af) P_dry >= 100 - P_ann/25;  Aw otherwise
C (T_hot > 10 and 0 < T_cold < 18),  D (T_hot > 10 and T_cold <= 0),  E (T_hot <= 10):  ET if T_hot > 0 else EF
C/D second letter: s: P_sdry < 40 and P_sdry < P_wwet/3;  w: P_wdry < P_swet/10;  f otherwise
C/D third letter: a: T_hot >= 22;  b: not a and >= 4 months >= 10 C;  c: not a,b and 1 to 3 months >= 10 C and T_cold > -38;  d: T_cold <= -38
```

The criteria are transcribed from the standard Table 1 and must be unit-tested against Peel et al.'s published class counts and Beck et al. (2018) cities (a test list is in section 4.4); `needs-doi-check` applies to my memory of individual thresholds, not to the paper.

**2.7.2 Dryness, vegetation and biomes.** Radiative dryness (Budyko 1974) `D = R_n / (L_v P)`; UNEP aridity (2.5.7). Net primary productivity from the Miami model (Lieth 1975, `verified-web`):

```
NPP_T = 3000 / (1 + exp(1.315 - 0.119 T_C))        [g dry matter m^-2 yr^-1]
NPP_P = 3000 (1 - exp(-0.000664 P_mm))
NPP   = min(NPP_T, NPP_P) * f_bio_cover(t)          (f_bio_cover = 0 before land plants, ramps over 470 to 350 Ma)
LAI   = LAI_max NPP/NPP_max   (LAI_max = 7);   f_veg = 1 - exp(-0.5 LAI)    (Beer-Lambert canopy cover)
trees: f_tree = f_veg S((AI - 0.5)/0.25) S((T_hot - 10)/3);   grass/herb: f_herb = f_veg - f_tree      (S: logistic; treeline 10 C warmest month as V1)
```

Biome labels (Whittaker/Holdridge-style 2D classes in `T_ann x P_ann`, Holdridge 1947 `verified-web`) are derived from `{Koppen class, f_tree, f_herb, f_veg, snow/ice}` and are *view/lore labels*, not inputs to the physics. Vegetation feeds back on the EBM only through `alpha_veg` and `f_bio(t)` (weathering) in 2.2.7 and 2.6.2, with the lag of one epoch.

**2.7.3 Physically grounded satellite composite** (view-only; replaces V1's 18-class color ramp rules by a reflectance mixture). Per pixel compute linear surface reflectance in the sensor bands `b in {R (630 nm), G (550 nm), B (470 nm)}`:

```
rho_b = Sum_k f_k rho_b,k   over classes:  open water, shallow bottom, forest, grass/steppe, tundra, bare soil/desert sand, basalt, evaporite, snow, glacier ice, sea ice
water depth D:  rho_b,w = rho_b,deep + (rho_b,bottom - rho_b,deep) exp(-2 K_d,b D)       K_d = (0.50, 0.07, 0.03) m^-1 (R, G, B; clear water, approximate)
land mixing:    f_snow (snow depth, T) takes precedence; f_ice from H_ice;  vegetated fraction by f_tree, f_herb;  bare part tinted by surface rock class (Karst/Surface `rock_class`)
```

Representative visible reflectances (order-of-magnitude values of satellite/lab spectra; USGS Spectral Library v7, Kokaly et al. 2017, `verified-web` for the library; the numbers themselves are `needs-doi-check` and `game-choice` and are data in `data/earthlike/reflectance.json`, not hardcoded):

| Class | R | G | B |
|---|---|---|---|
| Deep ocean | 0.005 | 0.025 | 0.060 |
| Dense forest | 0.03 | 0.06 | 0.02 |
| Grass / savanna | 0.08 | 0.12 | 0.05 |
| Dry steppe | 0.16 | 0.17 | 0.10 |
| Tundra | 0.10 | 0.11 | 0.07 |
| Sand desert | 0.40 | 0.32 | 0.22 |
| Basalt/bare dark rock | 0.06 | 0.06 | 0.06 |
| Fresh snow | 0.88 | 0.90 | 0.92 |
| Glacier ice / sea ice | 0.55 / 0.6 | 0.65 / 0.65 | 0.70 / 0.7 |

Fresh-snow spectral albedo and its grain-size and impurity dependence: Wiscombe and Warren (1980, `verified-web`). Pipeline: `rho_b` -> optional Rayleigh/aerosol haze `rho' = rho (1 - t_haze) + t_haze rho_sky` -> Lambert hill shade `max(0, n . s_hat)` with terrain exaggeration only in the synthesis tier -> exposure scaling and sRGB OETF. The broadband (visible + NIR) land albedo of 2.2.7 is computed from the *same class fractions* using class NIR reflectances (forest 0.3 to 0.4, grass 0.3, sand 0.45, snow 0.6 to 0.8), so picture and energy balance share one land-cover state and cannot disagree about where the snow is. V1's rule set (herbs from AI 0.05 to 0.45, trees 0.5 to 1.0, snow for warmest month < 0 C or above the ELA) remains as the fallback when the biosphere module is off. Clouds are an optional overlay from `Q_c`.

---

### 2.8 Live planetary dynamics (`PlanetDynamics`)

Runs on a coarse mesh `N_d` with `N/N_d` a power of two (`N = 48 -> N_d = 24`, `N = 64 -> 16 or 32`, `N = 96 -> 24`). Budget: `< 1 ms` per daily step for `N_d = 20..24` (2,400 to 3,456 cells); about 1.5 ms is acceptable at `N_d = 32`. All fields are *anomalies from the baked monthly climatology* (`T_clim, P_clim, V_clim, Q_clim` interpolated to the day), so a planet at rest reproduces the generated climate exactly and only perturbations evolve.

**2.8.1 Thermal anomaly with state-dependent snow/ice feedback.** Per cell, tile-aggregated:

```
C_eff dT'/dt = dF_i(t) - lambda_i T' + Div_coarse(kappa_c Grad T') + dF_albedo(snow, ice)
lambda_i = d OLR/dT |_i + ocean_exchange_i       (from the EBM's own derivative; >= 1.0 W m^-2 K^-1)
dF_i = dF_aerosol + dF_solar + dF_CO2 + dF_other      [W m^-2]
```

with `C_eff` per tile as in 2.2.2 (slab for ocean). The coarse diffusion `kappa_c` is the epoch EBM's `kappa` scaled to `N_d`; semi-implicit (3 Gauss-Seidel sweeps) so a 1-day step is stable at 385 km spacing (explicit limit would be ~4 h).

**2.8.2 Snowpack and Semtner (1976) zero-layer sea ice** (thermodynamic core shared with the EBM, one function `ice_thermo_step`):

```
Surface balance:  F_net(T_s) = (1 - alpha_s) Q_sfc - eps sigma T_s^4 + LW_down + H(T_s) + LE(T_s)         T_s solved by 2 Newton steps, bounded T_s <= T_melt = 273.15 K
Conduction:       F_c = k_i (T_f - T_s) / h_eff,   h_eff = h + (k_i/k_s) h_s,    k_s = 0.31 W m^-1 K^-1   (Semtner 1976, Maykut and Untersteiner 1971)
Growth/melt:      rho_i L_f dh/dt = F_c - F_w            (F_w = oceanic heat flux to the ice base, from the slab)
Surface melt:     if F_net(T_melt) > F_c:  melt of snow first (rho_s = 330 kg m^-3, then ice) at rate (F_net - F_c)/(rho L_f)
Snow:             dh_s/dt = P_snow - M_snow,   M_snow = max(0, F_net)/(rho_w L_f),  alpha_snow = 0.5 + 0.3 exp(-age/10 d)   (fresh to aged)
Open water:       if T_slab < T_f then freeze dh = C_m (T_f - T_m)/(rho_i L_f)   (new ice minimum 0.1 m)
```

`k_i = 2.03 W m^-1 K^-1`, `rho_i = 917` (typical values, `needs-doi-check` against Semtner and Maykut-Untersteiner). The zero-layer model neglects brine pockets and internal heat storage (Bitz and Lipscomb 1999; Winton 2000 for the improvements); adequate for seasonal ice caps. Land snowline `z_snow(T, P_snow)` follows from `T_surf(z) = T_sl - Gamma z` crossing 0 C at the warmest month. Energy conserved to machine precision across freeze/melt (test).

**2.8.3 Stratospheric aerosol (nuclear/volcanic winter).** Optical depth budget on a zonal-band stratosphere (`n_b = 18` bands of equal area):

```
tau_a = M_a k_ext / A_planet                                     global equivalent of an injected mass M_a [kg]  (k_ext [m^2 kg^-1]: sulfate ~5e3, soot 5.5e3 (Robock et al. 2007), per mass of aerosol, order-of-magnitude)
d tau_b/dt = -tau_b / tau_res + K_s (d^2 tau_b/(R^2 d phi^2) - tan(phi)/R^2 d tau_b/d phi) + S_b(t) ,   K_s = 1e6 m^2 s^-1 (zonal mixing, calibrated)
tau_res: sulfate 1.0 yr (Pinatubo e-fold, Robock 2000), soot 4 to 5 yr (self-lofted, Robock et al. 2007; Coupe et al. 2019), larger Toba-class injections settle faster (needs-doi-check)
Scattering (sulfate):  dF_TOA = - f_tau tau_b Q_i / (S_a/4),     f_tau = 25 W m^-2 per unit tau (Hansen et al. 1997; Pinatubo: tau = 0.15 -> -3.8 W m^-2, order of Stenchikov et al. 1998 and Robock 2000)
Absorbing (soot):      dF_sfc = - Q_i (1 - alpha_s)(1 - exp(-tau_b/mu_bar)),   mu_bar = 0.6;  TOA forcing smaller, stratosphere heated (self-lofting extends tau_res)
```

Pinatubo calibration (20 Tg SO2, ~10 to 15 Tg sulfate): `tau ~ 0.1 to 0.15` at `k_ext = 5e3 m^2 kg^-1` over `A = 5.1e14 m^2` per Tg: `1e9 kg x 5e3 / 5.1e14 = 0.0098` per Tg. Order-of-magnitude benchmarks for the climate response (tests with generous bands, section 4.4): 5 Tg soot, global mean cooling ~1 K peak (~1.25 K in Robock et al. 2007 ACP and Toon et al. 2007); 150 Tg soot, 7 to 8 K for years in Robock et al. (2007 JGR) and > 8 K in the WACCM4/ModelE runs of Coupe et al. (2019; note Robock reduced the mass extinction to 5.5 m^2 g^-1 to account for co-emitted dust). Supervolcano winter: Toba (Rampino and Self 1992).

**2.8.4 Tracer transport (fallout, ash, pollutants, fantasy tracers).** For each named tracer `c` (column burden `B` [kg m^-2 or Bq m^-2]) with two reservoirs, boundary-layer/troposphere `B_t` and stratosphere `B_s` (injection altitude chooses the split):

```
dB_t/dt = -Div(V B_t) + Div(K_t Grad B_t) - lambda_dec B_t - (v_d/H_bl) B_t - Lambda_w(P) B_t - k_ts B_t + S_t
dB_s/dt = Div_zonal(K_s Grad B_s)       - lambda_dec B_s - B_s/tau_s,strat + k_ts B_t + S_s      (zonal-band stratosphere as 2.8.3)
Lambda_w = a_w P_mm/h^b_w,  a_w = 5e-5 s^-1, b_w = 0.8   (wet scavenging; Sportisse 2007; calibrated, needs-doi-check for the constants)
v_d (dry): per-species, Stokes settling for particles v_s = (2/9)(rho_p - rho_a) g r^2/mu,  mu = 1.8e-5 Pa s;  H_bl = 1.5 km
Deposition map:  dD/dt = ((v_d/H_bl) + Lambda_w) B_t + B_s/tau_s,strat      [ground deposit, accumulates; decays with lambda_dec]
lambda_dec = ln2 / t_half  (Cs-137 ~30 yr, Sr-90 ~29 yr, I-131 ~8.0 d)
```

Advection `V` is the non-divergent wind of 2.0.3 from the monthly baked climatology plus the anomaly wind (seasonal interpolation); flux-form MUSCL (van Leer limited) upwind with sub-cycling `n_sub = ceil(max|Q_ij|/ (dx_min A))` so CFL <= 0.8 (daily step at `N_d = 24`: about 8 sub-steps for 30 m s^-1). Mass ledger (test): `Sum A (B_t + B_s + D) + decayed = injected` to 1e-12 relative. Positivity: the van Leer limiter keeps `B >= 0`; a reported clip counter (not a repair) flags violations. Ash fallout from supereruptions uses `v_s` for 10 to 100 micrometre particles (about 0.2 m/s for 50 micrometre grains, small particles linger as aerosol).

**2.8.5 Megaprojects and solar-flux impulses.** `Impulse::SolarFluxMultiplier` generalises to a space-time pattern `f(phi, lambda, t)`:

```
S_eff(x, t) = f(x, t) S(t),    energy accounting: the intercepted power P_int = Integral (1 - f) S dA_cross is reported
Uniform L1 shade (Early 1989; Angel 2006 on ~1.8 % flux reduction to offset 2xCO2, number needs-doi-check):   f = 1 - eta_shade
Dyson swarm at radius r_s < a covering solid-angle fraction eta_D:   S_eff = S [1 - eta_D + eta_D xi eps_IR]    (xi ~ 0.5 outward re-emission share, eps_IR the planet's absorptivity of the swarm's thermal-IR; the swarm's waste heat is thermal IR, not visible)    (Dyson 1960)
```

The first-order equilibrium response is `dT ~ dF/lambda` with `dF = -eta (1 - alpha) S_a/4`. Forcing is applied through `dF_solar` of 2.8.1. For a megaproject that persists longer than the live-dynamics horizon (decades) the generator hands the new constant forcing to the slow tier, which re-runs the EBM (not covered by the live tier).

**2.8.6 Lazy chunk catch-up (contract with `HANDOFF.md`):** the live state evolves on its own cadence (`dynamicsEpoch`); chunks synthesised later read the current coarse fields (snow depth, ice thickness, deposit maps) at query time; no per-chunk time integration.

---

## 3. Coupling Contract

All layers are cubed-sphere `[face][v][u]` arrays at the epoch mesh `N` unless stated (`f32` stored, `f64` internal). Monthly layers have a leading axis `[12]` with months of equal duration `P_orbit/12`. Names are the contract; the Rust types are the implementer's choice. Conservation statements are the interface tests.

### 3.1 Schedule

```
Per tectonic epoch k (t_k -> t_{k+1}, 1 to 10 Myr):
  1. Tectonics + Surface publish ClimateInputs(t_k)          (below)
  2. Orbit/stellar module publishes OrbitState(t_k)
  3. climate::step(inputs, state_prev) ->
       a. land mask, f_i, z_s;    b. winds, gyres (monthly), upwelling
       c. EBM <-> ocean <-> sea ice <-> moisture fixed-point: <= 6 outer iterations, convergence reported
       d. carbon implicit solve (2.6.3), phase classification
       e. fast sub-clock outputs (orbital envelope, sea-level cycle)
  4. Climate publishes ClimateOutputs to Surface, Hydrology, Flexure/Sea-level, Karst, Reefs and the baked layers for deeptime-synth.
  5. Climate->Tectonics feedback arrives one epoch late by design (erosion/ice load), which avoids an implicit cross-module loop.
```

A change of `sea_level_m` or a gateway opening/closing triggers an immediate re-solve of the masks and gyres in the same step (cheap), not a one-epoch lag.

### 3.2 Tectonics / Surface -> Climate

| Field | Symbol | Unit | Notes |
|---|---|---|---|
| `elevation_m` | `z_i` | m above the geoid reference | cell mean; includes dynamic topography and flexure; **without** land ice |
| `elevation_subgrid_std_m` | `sigma_z,i` | m | sub-grid relief; used for land fraction, orographic uplift, rain shadow (2.5.3) |
| `lithology_class` | | u8 | key into `data/earthlike/rocks.json`: `weatherability` (lambda_lith), `cation_mol_m3` (X_cation), `albedo_class`; basalt/LIP surfaces flagged |
| `erosion_rate_m_yr` | `E_i` | m yr^-1 | previous epoch's physical erosion (supply limit of 2.6.2) |
| `degassing_mol_yr` | `F_v` | mol yr^-1 | ridge + arc + plume, **regime-aware** (stagnant lid: plume only) |
| `lip_events[]` | | `{t0, dur, mol_CO2, mol_SO2, pos}` | outgassing pulses; SO2 also triggers `StratosphericAerosol` events in the live tier |
| `tectonic_regime` | | enum | for the F_v interpretation only |
| `planet` | | `R, g, Omega, p_s, composition, M_*, a(t), e(t), epsilon(t), varpi(t), L_star(t), T_eff(t)` | `p_s` and composition may evolve (volatile budget); climate reads, never writes them except `pCO2` |

### 3.3 Climate -> Tectonics / Surface (erosion, orography, load)

| Field | Unit | Cadence | Use |
|---|---|---|---|
| `climate/runoff_m_yr` | m yr^-1 | per epoch | stream-power discharge `Q` in `dh/dt = U - K Q^m S^n + ...` (runoff `= P - E <= P`, section 2.5.7) |
| `climate/precip_mm_month[12]` | mm | per epoch | sediment flux seasonality, orographic precipitation to erosion (Willett-type feedback closes through the next epoch) |
| `climate/t_surf_c_month[12]` | C | per epoch | freeze-thaw weathering, permafrost, hillslope diffusion |
| `climate/ice_load` | passes through Hydrology to Flexure | | not produced here |

### 3.4 Flexure / Sea-level <-> Climate

| Direction | Field | Unit | Notes |
|---|---|---|---|
| in | `sea_level_m` | m | eustatic, relative to reference; decides land/sea mask (`f_i`) |
| in | `bathymetry_m` | m (positive down) | ocean mask for gyres (`>= 100 m` to flow), shelf area, mean ocean depth `H_ocean` |
| in | `gateways[]` | `{cell set, sill_depth_m}` | narrow straits that open/close gyre and overturning connectivity (Drake, Panama, Tethys): contiguous ocean after masking `h_flow` |
| in | `ocean_basin_id` | u16 | connected-component labels used by 2.4.5 (sinking basin) |
| out | `delta_sea_level_orbital_m(t)` | m | fast sub-clock (2.6.7): ice-volume cycle, sampled at 1 to 5 kyr over the last 2 to 5 Myr and as envelope `[min,max]` per epoch |
| out | `steric_sea_level_m` | m | `Delta SL = alpha_eff H_ocean Delta T_deep`, `alpha_eff ~ 1.5e-4 K^-1` (`needs-doi-check`; ~0.5 m K^-1 for full-depth equilibration) |
| out | `T_ocean_mean_k` | K | deep-water temperature (2.4.5) |

The land-ice mass held on land is **owned by Hydrology**; Flexure sees `ice_volume_sle_m` from Hydrology so ice is counted once. Mass: `Sum rho_i V_ice + rho_w V_ocean = const` across the three modules for a closed water inventory.

### 3.5 Hydrology / Glaciers <-> Climate

| Direction | Field | Unit | Notes |
|---|---|---|---|
| in | `ice_thickness_m`, `ice_mask` | m | surface elevation `z_s = z + H_ice` (lapse, ELA), land-ice albedo, mass-elevation off over ice |
| in | `lake_fraction`, `wetland_fraction` | - | lowers `alpha_s` toward water, raises `E` (PET unlimited over water) |
| in | `soil_water_mm` (previous epoch) | mm | seeds the bucket of 2.5.3 |
| out | `climate/t_surf_c_month[12]`, `climate/t_sl_c_month[12]` | C | `t_sl` = sea-level equivalent (for fine-grid lapsing in `deeptime-synth`, V1 MOI-085) |
| out | `climate/p_rain_mm_month[12]`, `climate/p_snow_mm_month[12]` | mm | 2.5.4 |
| out | `climate/pet_mm_month[12]` | mm | Priestley-Taylor (2.5.3) |
| out | `climate/runoff_m_yr` | m yr^-1 | `P - E` |
| out | `climate/ela_m`, `climate/smb_potential_m_yr` | m, m w.e. yr^-1 | snowline from `T_surf(z) = T_sl - Gamma z` and PDD-like melt energy; Hydrology integrates the real mass balance |
| out | `climate/sw_down_wm2_month[12]`, `climate/wind_ms_month[12]` | W m^-2, m s^-1 | glacier melt energy balance, wind scour |

Water closure per cell per year: `P - E - Runoff = d(soil + snow + ice)` with the ice term supplied by Hydrology; on land the global sum of `Runoff` must equal the global sum of ocean freshwater input (checked as a unit test; the freshwater flux feeds a future salinity module, 2.4.4).

### 3.6 Karst / Reefs <- Climate

| Field | Unit | Definition |
|---|---|---|
| `climate/soil_pco2_atm` | atm | soil air CO2: regression of Brook, Box and Kosa form on actual evapotranspiration (`log10 pCO2_soil = -3.47 + 2.09 (1 - exp(-0.00172 AET))`, AET in mm yr^-1; the equation is recalled, `needs-doi-check`); atmospheric `pCO2` is the floor, `0` before land plants (no vegetation CO2 pump) |
| `climate/runoff_m_yr`, `climate/pet_mm_month[12]`, `climate/t_surf_c_month[12]` | | effective precipitation and temperature controlling dissolution rate (Ca equilibrium `~ pCO2_soil^(1/3)`) |
| `climate/sst_c_month[12]` and derived `sst_min_c`, `sst_max_c`, `sst_mean_c` | C | reef thermal window ~18 to 30 C (Kleypas et al. 1999, `verified-web`) |
| `climate/omega_aragonite` | - | `Omega_ar = [Ca2+][CO3 2-]/K_sp(T,S)` from the carbonate system closed with total alkalinity `A_T = 2300 umol kg^-1` and the atmosphere's `pCO2`; ~3.5 to 4 at 280 ppm tropics, falls with CO2 (carbonate-chemistry closure; secular seawater Mg/Ca effects, Stanley and Hardie 1998, `needs-doi-check`) |
| `climate/wave_hs_m` | m | significant wave height from `|V|` and fetch (CERC deep-water fetch-limited growth `Hs = 0.283 (U^2/g) tanh[0.0125 (g F/U^2)^0.42]`, `needs-doi-check`), 10-year return via lognormal storm factor |
| `climate/upwelling_index_m3s_m` | m^2 s^-1 | Ekman offshore transport `M_E`; nutrient and cold-water flag for reef exclusion |
| `climate/light_par_month[12]` | W m^-2 | surface shortwave `(1 - alpha_s) Q tau_a` attenuated by `K_d` |

### 3.7 Outputs for the live tier, synthesis tier and the C ABI

| Field | Consumer | Notes |
|---|---|---|
| `climate/*_month[12]` (T, P, wind u/v at 850 hPa, RH, cloud) | `PlanetDynamics` (baseline), `deeptime-synth` (lapse to fine terrain), `mic-climate` | mean annual temperature, precipitation, runoff, wind field as `HANDOFF.md` 2.1 |
| `climate/koppen_class` (u8), `climate/aridity`, `climate/f_tree`, `climate/f_herb`, `climate/snow_fraction_month[12]`, `climate/sea_ice_fraction_month[12]` | satellite composite, biomes, game | view-only fields never feed back except through 2.2.7 |
| `climate/pco2_ppm`, `climate/phase` | EventLog | state transitions (snowball onset/exit, hothouse, runaway) with timestamps |
| `dynamics.bin` | save/resume | `{T', h_snow, h_ice, T_slab', tau_a[], tracers[B_t,B_s,D], epoch}` |

### 3.8 Events written to the EventLog

`SnowballOnset`, `SnowballEscape{co2_ppm, duration_yr}`, `IceAge{t_start,t_end,sea_level_min}`, `Hothouse{t_start,t_end}`, `PhaseChange`, `GatewayEffect{Drake-like}`, `MonsoonOnset`, `DesertFormation{cell, mechanism: rain_shadow|coastal_upwelling|subsidence}`, `LiveImpulse{kind, params}`. These are append-only, deterministic (seeded) and carry `epoch` and physical time.

---

## 4. Quantitative Calibration Table & Benchmarks

### 4.1 Constants and calibrated parameters

Status words: `sourced`, `calibrated`, `game-choice`, `from-v1`. "Target" is what the calibration is tuned to; the validation suite (4.4) checks it.

| Parameter | Value | Unit | Source / target | Status |
|---|---|---|---|---|
| OLR `A_0, B` | 203.3, 2.09 | W m^-2, W m^-2 K^-1 | North and Coakley 1979 (`from-v1`); refit jointly with `alpha_a` to close Earth global mean at 14.1 C | `from-v1`, `calibrated` |
| `alpha_a, tau_a` | 0.25, 0.60 | - | Donohoe and Battisti 2011 form; Earth TOA albedo ~0.30 | `calibrated` |
| `alpha_ice, alpha_snow, alpha_bare(sand)` | 0.65, 0.5 to 0.85 (aged to fresh), 0.30 to 0.40 | - | Wiscombe and Warren 1980; V1 CLM-007 to CLM-010 | `from-v1` |
| CO2 forcing scale `m` | 0.903 | - | 5.35 ln 2 / RC-table 2xCO2 at 288.15 K (Myhre 1998) | `from-v1` |
| `D_sea`, `D_land` (eq to pole) | 0.65 to 0.40; 0.65 to 0.28 (N), 0.20 (S) | W m^-2 K^-1 | Ziegler and Rehfeld 2021 Table 1; V1 scale 1.3 | `from-v1` |
| `beta_T` (wind share) | 0.2 | - | calibration on Earth continentality | `from-v1` |
| `x_ex` land-sea exchange | 2 to 8 (fit) | W m^-2 K^-1 | coastal contrast Brest-Vladivostok Jan 20.1 K, Yakutsk Jan -39 C | `calibrated` |
| `C_l`, `C_o`, `C_m` | `c_p p_s/g + 1e6`, `c_p p_s/g`, `rho_w c_w 60 m` | J m^-2 K^-1 | sea-surface seasonal amplitude | `calibrated` |
| `H_m` | 60 | m | V1 used 50 m | `calibrated` |
| `g_w` | 30 | W m^-2 K^-1 | sea-ice season length; Arctic/Antarctic extent | `calibrated` |
| `k_i`, `rho_i`, `L_f`, `k_s` | 2.03, 917, 3.34e5, 0.31 | SI | Semtner 1976, Maykut and Untersteiner 1971 | `sourced`, `needs-doi-check` for values |
| `R_s` | `1.5 beta dx` | s^-1 | Stommel width >= 1.5 dx | `game-choice` (V1) |
| `gamma_o` | 0.5 to 0.7 (fit) | - | northern OHT 1.5 to 2.0 PW at 15 to 25 N | `calibrated` |
| `w_max` | 8e-6 | m s^-1 | V1 CLM-204; North Atlantic observed 4.7e-6 | `from-v1` |
| `eta_s` | 0.5 | - | share of winter heat loss exported by sinking; AMOC 15 to 20 Sv | `calibrated` |
| `K_q` | 1.5e6 | m^2 s^-1 | V1 CLM-139 (GREB 2 to 8e5) | `from-v1` |
| `L_f = L_c`; `tau_f = tau_c` | 25 km; 2,500 s at 10 m s^-1 | | Hergarten and Robl 2022 section 7 | `sourced` (V1 verified) |
| `alpha` (re-evaporation) | 18.05 (V1 `beta`) | - | V1 CLM-194 from `L_l = 500 km` | `from-v1` |
| `alpha_PT` | 1.26 | - | Priestley and Taylor 1972; tune ocean E to global 1.2 m yr^-1 | `sourced`, `calibrated` |
| `Q_sat` factor | 0.7 | - | column-weighted | `game-choice` |
| Bretherton `a, tau_P, r_ref` | 11.4, 6.6 d, 0.7 | | Bretherton et al. 2004 (V1 CLM-145) | `sourced` |
| Soil bucket `S_max` | 150 | mm | Manabe 1969 | `sourced` |
| Budyko-Fu `omega` | 2.6 | - | Fu 1981; Zhang et al. 2001 | `sourced` (range 1.5 to 4) |
| `eta_sub` scale | 3.3 | K | V1 `e^(0.3 dT)` fit to Atacama | `calibrated` |
| `c_sg` (sub-grid relief) | 0.1 | - | | `game-choice` |
| Mass-elevation `K_ME, Q_0, footprint` | 2.43e-3, 0.792, 150 km | K m^-1, -, km | V1 `calibrated` vs stations (Barry 2008 form) | `from-v1` |
| `Gamma` | 6.5 | K km^-1 | Standard atmosphere | `sourced` |
| Weathering `tau_w, beta_w, gamma_q` | 12 K, 0.3, 0.65 | | Walker et al. 1981; Berner and Kothavala 2001; Maher and Chamberlain 2014 | `calibrated` (ranges 8 to 15 K, 0 to 0.5) |
| `F_v0` (Earth) | 6.65e12 | mol yr^-1 | V1 constant; literature 6 to 10e12 | `from-v1`, `needs-doi-check` |
| `B_C` buffer | 4e17 | mol per e-fold | DIC 3.4e18 / Revelle ~10 + atmosphere 5e16 | `game-choice` |
| `f_bio(t)` | 1 -> 2 to 5 | - | Berner 1997; Kump et al. 2000 | `needs-doi-check` |
| Faint-Sun law | `L = L_0/(1 + 0.4(1 - t/4.57 Gyr))` | | Gough 1981 | `sourced` |
| Stratospheric `k_ext`, `f_tau` | 5e3, 25 | m^2 kg^-1, W m^-2 | Pinatubo (Robock 2000; Hansen et al. 1997); soot 5.5e3 (Robock et al. 2007) | `sourced`, calibrated to benchmark |
| Aerosol `tau_res` | sulfate 1 yr; soot 4 to 5 yr | | Robock 2000; Robock et al. 2007; Coupe et al. 2019 | `sourced` (approx.) |
| Wet scavenging `a_w, b_w` | 5e-5 s^-1, 0.8 | | Sportisse 2007 (form); constants calibrated | `calibrated` |
| Species half-lives | Cs-137 30.1 yr, Sr-90 28.8 yr, I-131 8.02 d | | standard nuclear data | `needs-doi-check` |

### 4.2 Earth benchmarks (pre-industrial relief and 280 ppm, present orbit)

| Quantity | Target | Source | Tolerance for pass |
|---|---|---|---|
| Global mean surface temperature | 14.1 C | Berkeley Earth via V1 (Rohde and Hausfather 2020, `needs-doi-check`) | +/- 0.4 K |
| Global TOA balance | 0 W m^-2 | closure | `|N| < 0.1` |
| Land with glacial ice | 0.10 (Antarctica + Greenland) | V1 `climate.md` 2026-10-18 | 0.08 to 0.12 |
| Land rain | 773 mm yr^-1 | Beck et al. 2023 (via V1; `needs-doi-check` for the DOI) | +/- 10 % |
| Brest minus Vladivostok, January | 20.1 K | V1 design 7.1 | >= 16 K (V1 achieved 20.5) |
| Yakutsk January | -39 C | V1 | <= -33 C (V1 only -28 to -29 C; V2 must do better; equal-angle cube cells avoid V1's tall high-latitude rows) |
| Along-row winter land T spread at 30 to 70 deg | 4.2 K (observed on 0.5 deg grid) | V1 `upwind-rain.md` | >= 3.5 K |
| Northern ocean heat transport peak | 1.5 to 2.0 PW at 15 to 25 N | Trenberth and Caron 2001 | 1.2 to 2.4 PW |
| Atmospheric heat transport peak | 5.0 +/- 0.14 PW at 43 N | Trenberth and Caron 2001 | 4.0 to 6.0 PW; lat 35 to 50 |
| AMOC-like overturning | 15 to 20 Sv | McCarthy 2015; Frajka-Williams 2019 (`from-v1`, `needs-doi-check`) | 10 to 25 Sv |
| Mumbai, Sahara, Atacama annual rain | 3,096, 11, 16 mm | V1 (Beck et al.) | >= 1,500; <= 80; <= 80 mm |
| Reference-city Koppen main group | 24 cities | V1 list | >= 21 correct |
| Koppen land shares A / B / C / D / E | 0.18 / 0.17 / 0.23 / 0.25 / 0.18 (V1 model) vs Earth (Peel et al. 2007 Table 3 / Beck et al. 2018 counts) | to be filled from the paper | within 0.04 each |
| Hydrological sensitivity (`2xCO2`) | 2 to 3 % K^-1 global P | Held and Soden 2006 | 1.5 to 3.5 |
| 65 N June-solstice daily insolation, present | ~478 W m^-2 (hand calc `Q = (S/pi)[...]`, aphelion factor 0.968) | Berger 1978 form | match `climlab`'s Berger-Loutre routine (Rose 2018) to 1e-3 |
| Global mean insolation | `S_a/(4 sqrt(1 - e^2))` | Berger 1978 | 1e-6 relative |

### 4.3 Other-world and deep-time benchmarks

| World / state | Inputs | Expected | Source |
|---|---|---|---|
| **Mars (present)** | `S = 586 W m^-2 (0.43 S_E)`, Bond albedo 0.25, `p_s ~ 6 mbar` CO2, `g = 3.71`, `epsilon = 25.2 deg`, `e = 0.093` (perihelion flux x1.45 aphelion) | `T_eq = (S(1-A)/4 sigma)^(1/4) = 210 K`; observed mean surface ~210 K; EBM with Mars `C` (`c_p p_s/g ~ 2.4e5 J m^-2 K^-1` is tiny, so ground heat capacity dominates) must give large diurnal/seasonal range, CO2 frost near 148 K at 6 mbar (`ln p/p_ref = (L_s/R_c)(1/T_ref - 1/T)`, `L_s = 5.9e5 J kg^-1`, `R_c = 189 J kg^-1 K^-1`, `needs-doi-check` for `L_s`); no liquid water | NASA Mars fact sheet (not re-fetched: `needs-doi-check`); Kasting 1991; Forget and Pierrehumbert 1997; Pollack et al. 1987 |
| **Venus** | `S = 2,603 W m^-2 (1.91 S_E)`, Bond albedo 0.76, `p_s = 92 bar`, `T_s = 737 K`, `epsilon ~ 177 deg`, rotation 243 d | `T_eq = 229 K`; grey closure `OLR = sigma T^4/(1 + 3 tau/4)` with `tau = 141` reproduces `T_s`; `Ro_T >> 1` so `phi_H = pi/2` (pole-to-pole Hadley); `Phase = RunawaySteam` if the water inventory is Earth's (`S_eff = 1.91` is above the runaway boundary 1.05). Note the cloudy-Venus absorbed flux (156 W m^-2) is below the Simpson-Nakajima plateau (~282 W m^-2): the classification therefore uses `S_eff` and the clear-sky Kopparapu table, not the cloud-albedo EBM, and Venus is a *classification* test plus a grey-closure `T_s` test, not an EBM-with-oceans test |  Ingersoll 1969; Kasting 1988; Nakajima et al. 1992; Goldblatt et al. 2013 |
| **Europa** | `S = 50.3 W m^-2 (5.2 AU)`, Bond albedo 0.68, no atmosphere, ice shell, tidal heat flux 20 to 50 mW m^-2 | `T_eq = 92 K`; equatorial noon ~130 K, night ~80 K, poles ~50 K (Galileo PPR); ice shell thickness by conduction `H = (567 W m^-1/F) ln(T_b/T_s)`, `T_b ~ 270 K, T_s ~ 100 K`: `F = 50 mW m^-2` gives ~11 km, `20 mW m^-2` ~28 km | Spencer et al. 1999; Ojakangas and Stevenson 1989; ocean dynamics: Ashkenazy and Tziperman 2021; the `567/T` conductivity law is `needs-doi-check` |
| **Snowball Earth** | present continents, `S = 0.938 S_0` (Cryogenian), `alpha_ice = 0.62`, `F_v = 6.65e12` | global mean < 250 K, ice to equator; `F_sil = 0`; CO2 builds `dM/dt = F_v`; **escape at 1 to 3e5 ppm** (RC-table law: 1.8e5 without extra cloud; 1.1e5 with +10 W m^-2) in 4 to 30 Myr (`0.2 bar` needs 3.6 Myr at `F_v0`); post-escape CO2 draw-down within ~1 Myr by hothouse weathering | V1 research note; Hoffman et al. 1998, 2017; Caldeira and Kasting 1992; Pierrehumbert 2005; Abbot et al. 2012 |
| **Faint young Sun (3.8 Ga)** | `L = 0.75 L_0`, 3 bar N2 + CO2 inventory | thermostat finds `pCO2` that keeps `T_global > 273 K`; monotone decrease of equilibrium pCO2 as `L` rises; **no** terminal multiplier ever applied | Gough 1981; Walker et al. 1981; Charnay et al. 2013; Goldblatt and Zahnle 2011 |
| **Phanerozoic CO2** | 500 Myr Earth with GEOCARB-like `F_v(t)`, `f_bio(t)` | `pCO2` between ~180 and ~3,000 ppm; peaks in Cambrian/Silurian, minimum in Carboniferous and Quaternary; model must stay in the GEOCARB envelope without any nudge | Berner and Kothavala 2001; Foster et al. 2017 |
| **Obliquity 90 deg** | `e = 0`, any continents | polar annual-mean insolation > equatorial; seasonal ice belts at the equator (ice belts vs caps) | Williams and Kasting 1997; Spiegel et al. 2009; Armstrong et al. 2014 |
| **Tidally locked** | `Spin = Synchronous`, `S = 0.9 S_E` | substellar ocean, night-side ice, dayside cloud; qualitative only | Leconte et al. 2013 |

### 4.4 Validation and unit-test list (CI)

1. **Insolation:** global mean identity; polar-day/night edge cases; 65 N June insolation against `climlab` (Rose 2018) for `e in {0, 0.0167, 0.05}`, `epsilon in {0, 23.44, 54, 90}`; months equal-time (Kepler) vs equal-longitude.
2. **EBM energy:** closure identity of 2.2.8 to 1e-10; spin-up reproducibility (bitwise across thread counts); symmetry test (N-S flipped planet gives mirrored output); rotated-axis test (Omega not along a cube axis gives the same global statistics).
3. **Mesh convergence:** `N = 48, 64, 96, 128` give global mean `T` within 0.5 K, OHT peak within 15 %, land rain within 10 %.
4. **Gyres:** idealised rectangular basin with constant wind curl: Sverdrup transport `psi_max = (curl tau/(rho_0 beta)) L_x` within 5 %; western boundary layer width `~ R_s/beta` and ratio of western to interior transport matches the Stommel solution; mass-flux conservation `sum psi flux = 0`.
5. **Orography:** 2D Gaussian ridge in a plane patch of the sphere (small angular size, so the sphere is nearly flat): windward peak and leeward decay length against the Smith-Barstad analytic Fourier solution (Barstad and Smith 2005 parameter set) within 20 %; mass closure `Sum E = Sum P` to 1e-12; rain-shadow ratio `P_lee/P_windward < 0.5` for a ridge higher than 2 km.
6. **Moisture:** Held-Soden scaling; global `E = P` closure; no `P > 15 m yr^-1` (diagnostic, not a clamp) in any Earth test; no negative `Q_v, Q_c`.
7. **Carbon:** closure of the carbon ledger; relaxation time `~1e5 yr` after a 2xCO2 pulse; `F_sil = F_v` at the steady state to `1e-6`; snowball entry/escape on an idealised planet; **no run with a hard-coded present-day CO2 factor** (a static check on the repo: grep for CO2 multipliers outside the budget).
8. **Koppen:** Beck et al. (2018) city list classification and Peel et al. (2007) published areal shares.
9. **Live dynamics:** tracer mass ledger to 1e-12; Pinatubo benchmark (20 Tg SO2, `tau_peak ~ 0.1 to 0.15`, peak cooling `0.3 to 0.6 K`, e-fold 1 yr); 5 Tg soot `-0.5 to -2.5 K`, 150 Tg `-5 to -12 K` (generous bands; Robock et al. 2007; Coupe et al. 2019); Semtner ice: Stefan-law growth `h^2 = (2 k_i/(rho_i L_f)) integral (T_f - T_s) dt` for constant `T_s`; energy conservation across freeze/melt to 1e-12; single-step wall time `<1 ms` at `N_d = 24`.
10. **Satellite composite:** Earth biome test (forest/steppe/desert/snow RGB centroid distances), consistency of composite class fractions with the albedo used in the EBM.

---

## 5. Numerical Traps (what broke V1, what breaks any 2D climate model, and how V2 avoids them)

### 5.1 The present-day CO2 nudge runaway (V1 `climate.md`, CLM-148 to CLM-151, CLM-206)

- **What happened.** After the 500 Myr run, a terminal "present-day" controller searched a CO2 multiplier `x in [1, 1e4]` that made `land under ice <= 0.15` while it **held the carbon reservoirs fixed** (weathering was computed and reported but did not take CO2 back). On worlds with 0.28 to 0.41 of land above 2 km and ice that forms at any CO2 (Antarctica-like), the target is nearly unreachable (x1.64 to x1.75 clears only 5 to 14 % of high ice), so the controller drove CO2 to 8,000 to 25,000 ppm and 22 to 28 C on the last stretch; `weathering = 30.9` vs `degassing = 7.7 x 10^12 mol yr^-1` at the end. The natural CO2 was 360 to 960 ppm. V1's GPU-path runs showed that one f32 ulp changed a 100 Myr end from 546 to 633 ppm and the factor from 6.9 to 9.7. The shipped band-aid was a cap at x1.75 (CLM-206) and a change of ice-share target to count ice sheets only.
- **Root cause.** A controller that violates mass conservation (CO2 created from nothing) and whose target is defined on a diagnostic (ice share) that is insensitive to the control variable on mountainous planets.
- **V2 prevention (structural, not a cap):**
  1. Atmospheric carbon changes only by the implicit budget of 2.6.3 with `F_v`, `F_sil`, optional organic terms. No multiplier. Grepping the code for any CO2 rescale outside that routine is a CI test.
  2. No "present-day" steering. A user who wants an Earth-like present picks start state, tectonic planning parameters and orbit; the generator may run an outer **offline** parameter search (e.g. degassing scale, `lambda_lith`) over *complete* simulations and select the best run. That is world selection, not an in-run controller, and any such automation is a rule that needs founder approval before it is built.
  3. Ice-share and temperature targets are **tests/diagnostics**, never feedbacks (see 4.2).
  4. Chaos is accepted and quantified: ensemble statistics (seeds 1 to 8) are reported instead of single-seed values.

### 5.2 Overturning sink concentration (V1 `per-cell-climate.md` "What a sinking region can carry")

- **Failure.** Fixed `Psi = 30 Sv` landing on 1 to 20 cells: about 1 PW into `10^11 to 10^12 m^2`, sea tiles 90 to 800 C, then land via coast blend, then `e^(0.07 dSST)` rain and `e^(0.09 (T-15))` kernels: runoff 634 m/yr, weathering 1.3e8 x Earth's, CO2 collapse, false snowballs (23 of 500 steps over limits in the 1000 Myr run).
- **V2:** 2.4.5 makes `Phi_i` proportional to the cell's own winter heat loss and bounded by `w_max A_i`; the sink heat is `<= eta_s Q_loss`, so the cell can never cool by more than its own heat loss; there is no imposed `Psi`. **Locality test:** the worst per-term tendency in any cell and any step in the whole test suite is reported (`dT/dt` per term <= a physical envelope, e.g. 300 W m^-2 over a slab); violation is a CI failure (human decision), not an in-run limiter.

### 5.3 Runoff and weathering kernel blow-up

Runoff is `P - E` (<= P) with `P` from a conserving budget; weathering is the **smooth minimum** of the kinetic and supply limits (2.6.2), and `F_sil` has a **global** physical maximum of `Sum_i A_i E_i X_cation,i`. Temperature dependence `exp((T - T_0)/tau_w)` is evaluated on `T_surf` of at most the EBM validity range 340 K (`exp(52/12) = 76` maximum). Unit tests feed adversarial inputs (T = 340 K everywhere, runoff = 10 m yr^-1) and require finite output within 100 x Earth's.

### 5.4 EBM stability and conditioning at `N = 64..128`

| Trap | Number | Remedy |
|---|---|---|
| Explicit diffusion CFL | `K = kappa/C ~ 2.6e6 m^2 s^-1`; `dx = 72 km (N = 128)`: `dt_max = dx^2/(4K) = 500 s`; the EBM step is 7.6 days | fully implicit for diffusion, OLR linearisation, advection, exchange (one sparse solve per step) |
| Advection CFL | `u dt/dx = 10 x 6.6e5/1.4e5 ~ 50` | implicit upwind plus deferred limited second-order correction; numerical diffusion `u dx/2 ~ 7e5 m^2 s^-1` is comparable to physical `K`, so `beta_T` was calibrated with the same scheme; changing the advection scheme requires recalibration (test) |
| Ice-albedo Jacobian | `d alpha/dT` discontinuous with a step | tanh with width >= 2 K; Newton/Picard with line search; continuation from previous epoch; report the number of nonlinear iterations |
| Bistability | warm and snowball solutions both exist near `S/S_0 ~ 0.94 to 1.0` | warm-start choice by continuity; optionally solve from both and report `alt_equilibria` (diagnostic) |
| Non-monotone OLR | table interpolation artefacts | enforce `dOLR/dT >= 1 W m^-2 K^-1` on `[190, 340] K` by a monotone-interpolant construction and a load-time check; outside range: no EBM (phase classification) |
| Sea-ice enthalpy | `h < 0` after melt; negative slab heat | exact enthalpy update in 2.2.2 (freeze/melt in energy units), `h` projected to 0 with the leftover returned to `T_m` |
| Spin-up | slow ocean: 50 m slab 10 yr, deep ocean unmodelled | `C_m` small enough that 2 to 3 annual cycles converge to 0.02 K; the deep reservoir is a bookkept scalar |
| Determinism | parallel reductions | fixed-order tree reductions (chunk size fixed independent of thread count), `f64` accumulators; f32 only in stored layers |

### 5.5 Cubed-sphere geometry traps

1. **Polar and seam singularities do not exist** (no latitude rows); latitude is `asin(n . Omega_hat)`, `Omega_hat` need not align with any cube axis. Test: rotate the spin axis through 7 random orientations; global metrics change `< 0.1 K`.
2. **Non-uniform cells.** Equal-angle gnomonic cells vary in area by ~30 to 40 % (the architecture's "equal-area" label refers to exact `A_i`; the grid itself is equal-angle). Use exact `A_i, l_ij, d_ij`; Stommel's `R_s = 1.5 beta dx_i` uses local `dx_i = sqrt(A_i)`.
3. **Cube-corner cells (7 neighbours)** break stencils that assume 8; least-squares gradient with `1/d^2` weights.
4. **Vector transfer across face edges:** never rotate (u, v) pairs between faces; store 3D tangent vectors (or use the streamfunction route) so no seam artefacts.
5. **FFT/cylindrical distortion** (Smith and Barstad on a lat-lon grid): avoided by the real-space form (2.5.1); the plane-patch test validates against the analytic solution.
6. **Face-flux consistency** between the EBM, moisture and tracer solvers: the same `Q_ij` from the same `psi_v` array.

### 5.6 Mesh and resolution traps

- **Calibrated constants that secretly depend on `dx`** (V1: `R_s`, coast blend, `beta_T`, `x_ex`): each must be either physical or scaled; a mesh-convergence test at `N = 48, 64, 96, 128` is part of calibration (4.4).
- **Coastal fraction.** `f_i` from sub-grid hypsometry `f = 1/2 erfc((z_sl - z)/(sqrt(2) sigma_z))` so that coastal cells are partly ocean, not a sudden switch; this also smooths the gyre mask.
- **Gyre mask vs sea level.** The `psi` Dirichlet mask changes when sea level changes (flooded shelves); re-solve in the same step.
- **Island/ACC limitation** (2.4.1) is documented; not hidden.

### 5.7 Moisture solver

Positivity and mass closure by construction: first-order upwind implicit scheme (M-matrix), orographic sink bounded by the available vapour (`min` with `Q_v/tau_min`), evaporation in the energy-limited form. SCC ordering for cyclic flow; if Gauss-Seidel does not converge in 200 sweeps the solver switches to BiCGStab on the block system and **reports** it. Stiff `tau_c = 2500 s` vs month: implicit, no sub-stepping. The surface net radiation `R_n` depends on `T` which depends on the latent budget through the next outer iteration: one outer-loop lag, documented.

### 5.8 Carbon cycle

Backward-Euler plus Brent on the `ln p` axis is unconditionally stable for the stiff `tau_CO2 ~ 1e5 yr` against the `1e6` to `1e7 yr` epochs. Traps: (i) `pCO2` must stay inside the table ranges for `F` (`10^-4` to 10 bar, 190 to 370 K) else the RC interpolation extrapolates: extrapolation is flagged and clamped to the table edge in the *forcing* (a table bound, not a state rule); (ii) lithology/ice masks change between anchors, so reuse the same masks within an epoch; (iii) LIP pulses larger than the buffer are integrated analytically, not sub-stepped; (iv) multiple roots (2.6.3) need the continuation rule; (v) long snowballs: `dM/dt = F_v` exactly, no floor at `3 ppm` that could create carbon; the Brent bracket's lower bound `3 ppm` is a numerical bracket only (reached only if the model says so, then reported).

### 5.9 Orbit and insolation

Kepler solver convergence for `e` up to 0.9; polar-day clamp in `h0`; `cos(phi) cos(delta) = 0`; month length equal in time; interpolation of La2004 series (cubic) across the 50 Myr table boundary is continuous; beyond 50 Myr the stochastic realisation must be seeded and recorded in the manifest so runs are reproducible; precession index `e sin(varpi)` and obliquity are stored with each epoch.

### 5.10 Live dynamics

Daily step with `dx_d = 385 km`: implicit diffusion (3 GS sweeps), tracer sub-cycling to CFL 0.8, van Leer limiter (positivity), no negative snow/ice; stratospheric zonal diffusion on equal-area bands (avoid the pole singularity of `tan phi` by working in `sin phi`); aerosol `tau` capped by physics only through the absorbing-aerosol Beer-Lambert form `1 - e^{-tau/mu}` (bounded by 1); lazy chunk catch-up reads the state at query time, so the integration step is independent of how many chunks exist.

### 5.11 Satellite composite

View-only. Never writes back to `WorldState`. Single source of land-cover state; composite and EBM albedo use the same class fractions. Out-of-gamut handling by tone mapping (not clipping); snow uses the same `f_snow` as the EBM.

---

## 5b. Decisions made in this spec (reversible) and items that need a founder decision

Decisions taken (list for the final message): (1) real-space upslope + LFPM moisture instead of FFT Smith-Barstad (2.5.1); (2) energy-limited Priestley-Taylor evaporation instead of V1's bulk formula (2.5.3); (3) Walin-bounded self-determined overturning instead of fixed-Sv conveyor (2.4.5); (4) island rule deferred, `psi = 0` plus parametric ACC (2.4.1); (5) 1D emulator + 2D correction for the carbon cycle and fast clock (2.6.3, 2.6.7); (6) stochastic orbital realisation beyond 50 Myr (2.1.5); (7) mass-elevation law carried from V1 (2.2.6); (8) `H_m = 60 m`, `g_w = 30` and similar knobs flagged `calibrated`.

Needs founder approval before implementation (company rule on automatic rules): any in-run steering/controller toward a present-day target; any automatic refusal, retry cap, auto-revert or quarantine that triggers on the diagnostics of 5.x (the spec only requires reporting and CI tests); the offline "world selection" outer search in 5.1.

---

## 6. Peer-Reviewed References (with verification tags)

`verified-web` = DOI resolved through the Crossref API on 2026-11-29 (title, first author, year, journal matched), or the paper was read. `from-v1-bib` = also cited in the V1 science pages. `needs-doi-check` = real reference used for a specific idea or number, DOI not confirmed; resolve before relying on the number. Only the DOI (with title, first author, year and journal) was checked; volume and page numbers were filled from memory and are not authoritative (the DOI is). First-author-plus-et-al entries give the first author's surname only where the full author list was not re-checked.

### 6.1 Energy balance models, radiation, orbits

1. North, G. R., and Coakley, J. A., 1979. Differences between seasonal and mean annual energy balance model calculations of climate and climate sensitivity. J. Atmos. Sci. 36, 1189-1204. doi:10.1175/1520-0469(1979)036<1189:DBSAMA>2.0.CO;2. `verified-web`, `from-v1-bib`.
2. North, G. R., Mengel, J. G., and Short, D. A., 1983. Simple energy balance model resolving the seasons and the continents: application to the astronomical theory of the ice ages. J. Geophys. Res. 88(C11), 6576-6586. doi:10.1029/JC088iC11p06576. `verified-web`.
3. Budyko, M. I., 1969. The effect of solar radiation variations on the climate of the Earth. Tellus 21(5), 611-619. doi:10.3402/tellusa.v21i5.10109 (also indexed as 10.1111/j.2153-3490.1969.tb00466.x). `verified-web`.
4. Sellers, W. D., 1969. A global climatic model based on the energy balance of the earth-atmosphere system. J. Appl. Meteorol. 8, 392-400. doi:10.1175/1520-0450(1969)008<0392:AGCMBO>2.0.CO;2. `verified-web`.
5. Cess, R. D., 1976. Climate change: an appraisal of atmospheric feedback mechanisms employing zonal climatology. J. Atmos. Sci. 33, 1831-1843. doi:10.1175/1520-0469(1976)033<1831:CCAAOA>2.0.CO;2. `verified-web`.
6. Rose, B. E. J., 2018. CLIMLAB: a Python toolkit for interactive, process-oriented climate modeling. J. Open Source Softw. 3(24), 659. doi:10.21105/joss.00659. `verified-web`.
7. Berger, A. L., 1978. Long-term variations of daily insolation and Quaternary climatic changes. J. Atmos. Sci. 35, 2362-2367. doi:10.1175/1520-0469(1978)035<2362:LTVODI>2.0.CO;2. `verified-web`.
8. Laskar, J., Robutel, P., Joutel, F., Gastineau, M., Correia, A. C. M., and Levrard, B., 2004. A long-term numerical solution for the insolation quantities of the Earth. Astron. Astrophys. 428, 261-285. doi:10.1051/0004-6361:20041335. `verified-web`.
9. Berger, A., Loutre, M. F., and Laskar, J., 1992. Stability of the astronomical frequencies over the Earth's history for paleoclimate studies. Science 255, 560-566. doi:10.1126/science.255.5044.560. `verified-web`.
10. Williams, D. M., and Kasting, J. F., 1997. Habitable planets with high obliquities. Icarus 129, 254-267. doi:10.1006/icar.1997.5759. `verified-web`.
11. Spiegel, D. S., Menou, K., and Scharf, C. A., 2009. Habitable climates: the influence of obliquity. Astrophys. J. 691, 596-610. doi:10.1088/0004-637X/691/1/596. `verified-web`.
12. Armstrong, J. C., Barnes, R., Domagal-Goldman, S., et al., 2014. Effects of extreme obliquity variations on the habitability of exoplanets. Astrobiology 14, 277-291. doi:10.1089/ast.2013.1129. `verified-web`.
13. Rose, B. E. J., Cronin, T. W., and Bitz, C. M., 2017. Ice caps and ice belts: the effects of obliquity on ice-albedo feedback. Astrophys. J. (ice-belt EBM). `needs-doi-check`.
14. Ziegler, E., and Rehfeld, K., 2021. TransEBM v. 1.0: description, tuning, and validation of a transient model of the Earth's energy balance in two dimensions. Geosci. Model Dev. 14, 2843-2866. doi:10.5194/gmd-14-2843-2021. `verified-web`, `from-v1-bib`.
15. Dommenget, D., and Floeter, J., 2011. Conceptual understanding of climate change with a globally resolved energy balance model. Clim. Dyn. 37, 2143-2165. doi:10.1007/s00382-011-1026-0. `verified-web`, `from-v1-bib`.
16. Donohoe, A., and Battisti, D. S., 2011. Atmospheric and surface contributions to planetary albedo. J. Clim. 24, 4402-4418. doi:10.1175/2011JCLI3946.1. `verified-web`, `from-v1-bib`.
17. Myhre, G., Highwood, E. J., Shine, K. P., and Stordal, F., 1998. New estimates of radiative forcing due to well mixed greenhouse gases. Geophys. Res. Lett. 25, 2715-2718. doi:10.1029/98GL01908. `verified-web`, `from-v1-bib`.
18. Byrne, B., and Goldblatt, C., 2014. Radiative forcing at high concentrations of well-mixed greenhouse gases. Geophys. Res. Lett. 41, 152-160. doi:10.1002/2013GL058456. `verified-web`, `from-v1-bib`.
19. Haqq-Misra, J., and Hayworth, B. P. C., 2022. An energy balance model for rapidly and synchronously rotating terrestrial planets (HEXTOR). Planet. Sci. J. 3. doi:10.3847/PSJ/ac49eb. `verified-web`, `from-v1-bib`.
20. Kopparapu, R. K., Ramirez, R., Kasting, J. F., et al., 2013. Habitable zones around main-sequence stars: new estimates. Astrophys. J. 765, 131. doi:10.1088/0004-637X/765/2/131 (erratum 10.1088/0004-637X/770/1/82). `verified-web` (Table 3 coefficients read in the arXiv PDF 1301.6674), `from-v1-bib`.
21. Kasting, J. F., Whitmire, D. P., and Reynolds, R. T., 1993. Habitable zones around main sequence stars. Icarus 101, 108-128. doi:10.1006/icar.1993.1010. `verified-web`.
22. Kadoya, S., and Tajika, E., 2019. Outer limits of the habitable zones in terms of climate mode and climate stability. Astrophys. J. 875, 7. doi:10.3847/1538-4357/ab0aef. `verified-web`, `from-v1-bib`.
23. Gough, D. O., 1981. Solar interior structure and luminosity variations. Solar Phys. 74, 21-34. doi:10.1007/BF00151270. `verified-web`.
24. Nakajima, S., Hayashi, Y.-Y., and Abe, Y., 1992. A study on the "runaway greenhouse effect" with a one-dimensional radiative-convective equilibrium model. J. Atmos. Sci. 49, 2256-2266. doi:10.1175/1520-0469(1992)049<2256:ASOTGE>2.0.CO;2. `verified-web`.
25. Ingersoll, A. P., 1969. The runaway greenhouse: a history of water on Venus. J. Atmos. Sci. 26, 1191-1198. doi:10.1175/1520-0469(1969)026<1191:TRGAHO>2.0.CO;2. `verified-web`.
26. Kasting, J. F., 1988. Runaway and moist greenhouse atmospheres and the evolution of Earth and Venus. Icarus 74, 472-494. doi:10.1016/0019-1035(88)90116-9. `verified-web`.
27. Goldblatt, C., Robinson, T. D., Zahnle, K. J., and Crisp, D., 2013. Low simulated radiation limit for runaway greenhouse climates. Nat. Geosci. 6, 661-667. doi:10.1038/ngeo1892. `verified-web`.
28. Leconte, J., Forget, F., Charnay, B., Wordsworth, R., and Pottier, A., 2013. Increased insolation threshold for runaway greenhouse processes on Earth-like planets. Nature 504, 268-271. doi:10.1038/nature12827. `verified-web`.
29. Leconte, J., Wu, H., Menou, K., and Murray, N., 2013. 3D climate modeling of close-in land planets: circulation patterns, climate moist bistability and habitability. Astron. Astrophys. doi:10.1051/0004-6361/201321042. `verified-web` (title, first author, year; volume/article number not re-checked).
30. Wolf, E. T., Shields, A. L., Kopparapu, R. K., Haqq-Misra, J., and Toon, O. B., 2017. Constraints on climate and habitability for Earth-like exoplanets determined from a general circulation model. Astrophys. J. 837, 107. doi:10.3847/1538-4357/aa5ffc. `verified-web`.
31. Shields, A. L., Meadows, V. S., Bitz, C. M., Pierrehumbert, R. T., Joshi, M. M., and Robinson, T. D., 2013. The effect of host star spectral energy distribution and ice-albedo feedback on the climate of extrasolar planets. Astrobiology 13, 715-739. doi:10.1089/ast.2012.0961. `verified-web`.
32. Pierrehumbert, R. T., 2010. Principles of Planetary Climate. Cambridge University Press. doi:10.1017/CBO9780511780783. `verified-web`.
33. Frierson, D. M. W., Held, I. M., and Zurita-Gotor, P., 2007. A gray-radiation aquaplanet moist GCM. Part II: energy transports in altered climates. J. Atmos. Sci. 64, 1680-1693. doi:10.1175/JAS3913.1. `verified-web`.
34. Hwang, Y.-T., and Frierson, D. M. W., 2010. Increasing atmospheric poleward energy transport with global warming. Geophys. Res. Lett. 37, L24807. doi:10.1029/2010GL045440. `verified-web`.
35. Flannery, B. P., 1984. Energy balance models incorporating transport of thermal and latent energy. J. Atmos. Sci. 41, 414-421. `needs-doi-check` (volume/pages recalled, not confirmed).
36. Barry, R. G., 2008. Mountain Weather and Climate, 3rd ed. Cambridge University Press. doi:10.1017/CBO9780511754753. `verified-web`.
37. Han, C., Ma, Y., et al., 2018 to 2020. Mass elevation effect and Tibetan Plateau summer warmth (papers used by V1 for the station fit). `from-v1-bib`, `needs-doi-check`.

### 6.2 Circulation, ocean, sea ice

38. Held, I. M., and Hou, A. Y., 1980. Nonlinear axially symmetric circulations in a nearly inviscid atmosphere. J. Atmos. Sci. 37, 515-533. doi:10.1175/1520-0469(1980)037<0515:NASCIA>2.0.CO;2. `verified-web`.
39. Kaspi, Y., and Showman, A. P., 2015. Atmospheric dynamics of terrestrial exoplanets over a wide range of orbital and atmospheric parameters. Astrophys. J. 804, 60. doi:10.1088/0004-637X/804/1/60. `verified-web`.
40. Schneider, T., Bischoff, T., and Haug, G. H., 2014. Migrations and dynamics of the intertropical convergence zone. Nature 513, 45-53. `needs-doi-check`.
41. Lindzen, R. S., and Nigam, S., 1987. On the role of sea surface temperature gradients in forcing low-level winds and convergence in the tropics. J. Atmos. Sci. 44, 2418-2436. `from-v1-bib`, `needs-doi-check`.
42. Sverdrup, H. U., 1947. Wind-driven currents in a baroclinic ocean; with application to the equatorial currents of the eastern Pacific. Proc. Natl. Acad. Sci. U.S.A. 33, 318-326. doi:10.1073/pnas.33.11.318. `verified-web`.
43. Stommel, H., 1948. The westward intensification of wind-driven ocean currents. Trans. Am. Geophys. Union 29, 202-206. doi:10.1029/TR029i002p00202. `verified-web`, `from-v1-bib`.
44. Munk, W. H., 1950. On the wind-driven ocean circulation. J. Meteorol. 7, 80-93. doi:10.1175/1520-0469(1950)007<0080:OTWDOC>2.0.CO;2. `verified-web`.
45. Godfrey, J. S., 1989. A Sverdrup model of the depth-integrated flow for the world ocean allowing for island circulations. Geophys. Astrophys. Fluid Dyn. 45, 89-112. doi:10.1080/03091928908208894. `verified-web`.
46. Bryan, K., 1969. A numerical method for the study of the circulation of the world ocean. J. Comput. Phys. 4, 347-376. doi:10.1016/0021-9991(69)90004-7. `verified-web`.
47. Walin, G., 1982. On the relation between sea-surface heat flow and thermal circulation in the ocean. Tellus 34, 187-195. doi:10.3402/tellusa.v34i2.10801. `verified-web`, `from-v1-bib`.
48. Trenberth, K. E., and Caron, J. M., 2001. Estimates of meridional atmosphere and ocean heat transports. J. Clim. 14, 3433-3443. doi:10.1175/1520-0442(2001)014<3433:EOMAAO>2.0.CO;2. `verified-web`, `from-v1-bib`.
49. Trenberth, K. E., Large, W. G., and Olson, J. G., 1990. The mean annual cycle in global ocean wind stress. J. Phys. Oceanogr. 20, 1742-1760. doi:10.1175/1520-0485(1990)020<1742:TMACIG>2.0.CO;2. `verified-web`.
50. Large, W. G., and Pond, S., 1981. Open ocean momentum flux measurements in moderate to strong winds. J. Phys. Oceanogr. 11, 324-336. doi:10.1175/1520-0485(1981)011<0324:OOMFMI>2.0.CO;2. `verified-web`.
51. Large, W. G., and Yeager, S. G., 2004. Diurnal to decadal global forcing for ocean and sea-ice models: the data sets and flux climatologies. NCAR Technical Note TN-460+STR. `from-v1-bib`, `needs-doi-check` (technical report, no Crossref DOI found).
52. Bakun, A., 1990. Global climate change and intensification of coastal ocean upwelling. Science 247, 198-201. doi:10.1126/science.247.4939.198. `verified-web`.
53. Rodwell, M. J., and Hoskins, B. J., 2001. Subtropical anticyclones and summer monsoons. J. Clim. 14, 3192-3211. doi:10.1175/1520-0442(2001)014<3192:SAASM>2.0.CO;2. `verified-web`.
54. Klein, S. A., and Hartmann, D. L., 1993. The seasonal cycle of low stratiform clouds. J. Clim. 6, 1587-1606. doi:10.1175/1520-0442(1993)006<1587:TSCOLS>2.0.CO;2. `verified-web`.
55. Ferreira, D., Marshall, J., and Rose, B., 2011. Climate determinism revisited: multiple equilibria in a complex climate model. J. Clim. 24, 992-1012. doi:10.1175/2010JCLI3580.1. `verified-web`.
56. Rose, B. E. J., 2015. Stable "waterbelt" climates controlled by tropical ocean heat transport: a nonlinear coupled climate mechanism of relevance to Snowball Earth. J. Geophys. Res. Atmos. 120, 1404-1423. doi:10.1002/2014JD022659. `verified-web`.
57. McCarthy, G. D., et al., 2015; Frajka-Williams, E., et al., 2019 (AMOC strength observations used by V1 as the 17 Sv reference); Ferreira, D., et al., 2018 (Atlantic-Pacific asymmetry in deep water formation, Annu. Rev. Earth Planet. Sci.). `from-v1-bib`, `needs-doi-check`.
58. Semtner, A. J., 1976. A model for the thermodynamic growth of sea ice in numerical investigations of climate. J. Phys. Oceanogr. 6, 379-389. doi:10.1175/1520-0485(1976)006<0379:AMFTTG>2.0.CO;2. `verified-web`.
59. Maykut, G. A., and Untersteiner, N., 1971. Some results from a time-dependent thermodynamic model of sea ice. J. Geophys. Res. 76, 1550-1575. doi:10.1029/JC076i006p01550. `verified-web`.
60. Bitz, C. M., and Lipscomb, W. H., 1999. An energy-conserving thermodynamic model of sea ice. J. Geophys. Res. 104(C7), 15669-15677. doi:10.1029/1999JC900100. `verified-web`.
61. Winton, M., 2000. A reformulated three-layer sea ice model. J. Atmos. Ocean. Technol. 17, 525-531. doi:10.1175/1520-0426(2000)017<0525:ARTLSI>2.0.CO;2. `verified-web`.
62. Wiscombe, W. J., and Warren, S. G., 1980. A model for the spectral albedo of snow. I: pure snow. J. Atmos. Sci. 37, 2712-2733. doi:10.1175/1520-0469(1980)037<2712:AMFTSA>2.0.CO;2. `verified-web`.

### 6.3 Moisture, orographic precipitation, hydrology, numerics

63. Smith, R. B., and Barstad, I., 2004. A linear theory of orographic precipitation. J. Atmos. Sci. 61, 1377-1391. doi:10.1175/1520-0469(2004)061<1377:ALTOOP>2.0.CO;2. `verified-web`, `from-v1-bib`.
64. Barstad, I., and Smith, R. B., 2005. Evaluation of an orographic precipitation model. J. Hydrometeorol. 6, 85-99. doi:10.1175/JHM-404.1. `verified-web`.
65. Hergarten, S., and Robl, J., 2022. The linear feedback precipitation model (LFPM 1.0): a simple and efficient model for orographic precipitation in the context of landform evolution modeling. Geosci. Model Dev. 15, 2063-2084. doi:10.5194/gmd-15-2063-2022. `verified-web` (equations read from the paper), `from-v1-bib`.
66. Held, I. M., and Soden, B. J., 2006. Robust responses of the hydrological cycle to global warming. J. Clim. 19, 5686-5699. doi:10.1175/JCLI3990.1. `verified-web`, `from-v1-bib`.
67. Bretherton, C. S., Peters, M. E., and Back, L. E., 2004. Relationships between water vapor path and precipitation over the tropical oceans. J. Clim. 17, 1517-1528. doi:10.1175/1520-0442(2004)017<1517:RBWVPA>2.0.CO;2. `verified-web`, `from-v1-bib`.
68. Manabe, S., 1969. Climate and the ocean circulation: I. The atmospheric circulation and the hydrology of the earth's surface. Mon. Weather Rev. 97, 739-774. doi:10.1175/1520-0493(1969)097<0739:CATOC>2.3.CO;2. `verified-web`, `from-v1-bib`.
69. Priestley, C. H. B., and Taylor, R. J., 1972. On the assessment of surface heat flux and evaporation using large-scale parameters. Mon. Weather Rev. 100, 81-92. doi:10.1175/1520-0493(1972)100<0081:OTAOSH>2.3.CO;2. `verified-web`.
70. Penman, H. L., 1948. Natural evaporation from open water, bare soil and grass. Proc. R. Soc. Lond. A 193, 120-145. doi:10.1098/rspa.1948.0037. `verified-web`.
71. Zhang, L., Dawes, W. R., and Walker, G. R., 2001. Response of mean annual evapotranspiration to vegetation changes at catchment scale. Water Resour. Res. 37, 701-708. doi:10.1029/2000WR900325. `verified-web`.
72. Fu, B.-P., 1981. On the calculation of the evaporation from land surface (Budyko-Fu curve). Sci. Atmos. Sin. 5, 23-31. `from-v1-bib`, `needs-doi-check`.
73. Budyko, M. I., 1974. Climate and Life. Academic Press. `needs-doi-check` (book).
74. Ronchi, C., Iacono, R., and Paolucci, P. S., 1996. The "cubed sphere": a new method for the solution of partial differential equations in spherical geometry. J. Comput. Phys. 124, 93-114. doi:10.1006/jcph.1996.0047. `verified-web`.
75. Putman, W. M., and Lin, S.-J., 2007. Finite-volume transport on various cubed-sphere grids. J. Comput. Phys. 227, 55-78. doi:10.1016/j.jcp.2007.07.022. `verified-web`.
76. Fiadeiro, M. E., and Veronis, G., 1977. On weighted-mean schemes for the finite-difference approximation to the advection-diffusion equation. Tellus 29, 512-522. doi:10.3402/tellusa.v29i6.11385. `verified-web`.
77. Vallis, G. K., 2017. Atmospheric and Oceanic Fluid Dynamics, 2nd ed. Cambridge University Press. doi:10.1017/9781107588417. `verified-web`.

### 6.4 Carbon cycle, snowball, faint Sun, glacial cycles

78. Walker, J. C. G., Hays, P. B., and Kasting, J. F., 1981. A negative feedback mechanism for the long-term stabilization of Earth's surface temperature. J. Geophys. Res. 86(C10), 9776-9782. doi:10.1029/JC086iC10p09776. `verified-web`, `from-v1-bib`.
79. Berner, R. A., Lasaga, A. C., and Garrels, R. M., 1983. The carbonate-silicate geochemical cycle and its effect on atmospheric carbon dioxide over the past 100 million years. Am. J. Sci. 283, 641-683. doi:10.2475/ajs.283.7.641. `verified-web`.
80. Berner, R. A., and Kothavala, Z., 2001. GEOCARB III: a revised model of atmospheric CO2 over Phanerozoic time. Am. J. Sci. 301, 182-204. doi:10.2475/ajs.301.2.182. `verified-web`, `from-v1-bib`.
81. Berner, R. A., 2004. The Phanerozoic Carbon Cycle: CO2 and O2. Oxford University Press. doi:10.1093/oso/9780195173338.001.0001. `verified-web`.
82. Berner, R. A., 1997. The rise of plants and their effect on weathering and atmospheric CO2. Science 276, 544-546. doi:10.1126/science.276.5312.544. `verified-web`.
83. Kump, L. R., Brantley, S. L., and Arthur, M. A., 2000. Chemical weathering, atmospheric CO2, and climate. Annu. Rev. Earth Planet. Sci. 28, 611-667. doi:10.1146/annurev.earth.28.1.611. `verified-web`.
84. West, A. J., Galy, A., and Bickle, M., 2005. Tectonic and climatic controls on silicate weathering. Earth Planet. Sci. Lett. 235, 211-228. doi:10.1016/j.epsl.2005.03.020. `verified-web`.
85. Maher, K., and Chamberlain, C. P., 2014. Hydrologic regulation of chemical weathering and the geologic carbon cycle. Science 343, 1502-1504. doi:10.1126/science.1250770. `verified-web`.
86. Foster, G. L., Royer, D. L., and Lunt, D. J., 2017. Future climate forcing potentially without precedent in the last 420 million years. Nat. Commun. 8, 14845. doi:10.1038/ncomms14845. `verified-web`.
87. Krissansen-Totton, J., and Catling, D. C., 2017. Constraining climate sensitivity and continental versus seafloor weathering using an inverse geological carbon cycle model. Nat. Commun. 8, 15423. doi:10.1038/ncomms15423. `verified-web`.
88. Lenton, T. M., Daines, S. J., and Mills, B. J. W., 2018. COPSE reloaded: an improved model of biogeochemical cycling over Phanerozoic time. Earth-Sci. Rev. 178, 1-28. doi:10.1016/j.earscirev.2017.12.004. `verified-web`.
89. Colbourn, G., Ridgwell, A., and Lenton, T. M., 2013. The Rock Geochemical Model (RokGeM) v0.9. Geosci. Model Dev. 6, 1543-1573. doi:10.5194/gmd-6-1543-2013. `verified-web`.
90. Zeebe, R. E., 2012. LOSCAR: long-term ocean-atmosphere-sediment carbon cycle reservoir model v2.0.4. Geosci. Model Dev. 5, 149-166. doi:10.5194/gmd-5-149-2012. `verified-web`.
91. Sleep, N. H., and Zahnle, K., 2001. Carbon dioxide cycling and implications for climate on ancient Earth. J. Geophys. Res. 106(E1), 1373-1399. doi:10.1029/2000JE001247. `verified-web`.
92. Tajika, E., and Matsui, T., 1992. Evolution of terrestrial proto-CO2 atmosphere coupled with thermal history of the Earth. Earth Planet. Sci. Lett. 113, 251-266. doi:10.1016/0012-821X(92)90223-I. `verified-web`.
93. Charnay, B., Forget, F., Wordsworth, R., et al., 2013. Exploring the faint young Sun problem and the possible climates of the Archean Earth with a 3-D GCM. J. Geophys. Res. Atmos. 118. doi:10.1002/jgrd.50808. `verified-web`.
94. Goldblatt, C., and Zahnle, K. J., 2011. Clouds and the faint young Sun paradox. Clim. Past 7, 203-220. doi:10.5194/cp-7-203-2011. `verified-web`.
95. Wolf, E. T., and Toon, O. B., 2013. Hospitable Archean climates simulated by a general circulation model. Astrobiology 13, 656-673. doi:10.1089/ast.2012.0936. `verified-web`.
96. Hoffman, P. F., Kaufman, A. J., Halverson, G. P., and Schrag, D. P., 1998. A Neoproterozoic Snowball Earth. Science 281, 1342-1346. doi:10.1126/science.281.5381.1342. `verified-web`.
97. Hoffman, P. F., Abbot, D. S., Ashkenazy, Y., et al., 2017. Snowball Earth climate dynamics and Cryogenian geology-geobiology. Sci. Adv. 3, e1600983. doi:10.1126/sciadv.1600983. `verified-web`, `from-v1-bib`.
98. Caldeira, K., and Kasting, J. F., 1992. Susceptibility of the early Earth to irreversible glaciation caused by carbon dioxide clouds. Nature 359, 226-228. doi:10.1038/359226a0. `verified-web`.
99. Pierrehumbert, R. T., 2004. High levels of atmospheric carbon dioxide necessary for the termination of global glaciation. Nature 429, 646-649. doi:10.1038/nature02640. `verified-web`.
100. Pierrehumbert, R. T., 2005. Climate dynamics of a hard snowball Earth. J. Geophys. Res. 110, D01111. doi:10.1029/2004JD005162. `verified-web`.
101. Pierrehumbert, R. T., Abbot, D. S., Voigt, A., and Koll, D., 2011. Climate of the Neoproterozoic. Annu. Rev. Earth Planet. Sci. 39, 417-460. doi:10.1146/annurev-earth-040809-152447. `verified-web`, `from-v1-bib`.
102. Abbot, D. S., and Pierrehumbert, R. T., 2010. Mudball Earth: surface dust and Snowball Earth deglaciation. J. Geophys. Res. 115, D03104. doi:10.1029/2009JD012007. `verified-web`.
103. Abbot, D. S., Voigt, A., and Koll, D., 2011. The Jormungand global climate state and implications for Neoproterozoic glaciations. J. Geophys. Res. 116, D18103. doi:10.1029/2011JD015927. `verified-web`.
104. Abbot, D. S., Voigt, A., Branson, M., et al., 2012. Clouds and Snowball Earth deglaciation. Geophys. Res. Lett. 39, L20711. doi:10.1029/2012GL052861. `verified-web`, `from-v1-bib`.
105. Hu, Y., Yang, J., Ding, F., and Peltier, W. R., 2011. Model-dependence of the CO2 threshold for melting the hard Snowball Earth. Clim. Past 7, 17-25. doi:10.5194/cp-7-17-2011. `verified-web`, `from-v1-bib`.
106. Yang, J., Peltier, W. R., and Hu, Y., 2012. The initiation of modern soft and hard Snowball Earth climates in CCSM4. Clim. Past 8, 907-918. doi:10.5194/cp-8-907-2012. `verified-web`.
107. Donnadieu, Y., Godderis, Y., Ramstein, G., Nedelec, A., and Meert, J., 2004. A "snowball Earth" climate triggered by continental break-up through changes in runoff. Nature 428, 303-306. doi:10.1038/nature02408. `verified-web`.
108. Pollard, D., and Kasting, J. F., 2005. Snowball Earth: a thin-ice solution with flowing sea glaciers. J. Geophys. Res. 110, C07010. doi:10.1029/2004JC002525. `verified-web`.
109. Goodman, J. C., and Pierrehumbert, R. T., 2003. Glacial flow of floating marine ice in "Snowball Earth". J. Geophys. Res. 108(C10), 3308. doi:10.1029/2002JC001471. `verified-web`.
110. Hays, J. D., Imbrie, J., and Shackleton, N. J., 1976. Variations in the Earth's orbit: pacemaker of the ice ages. Science 194, 1121-1132. doi:10.1126/science.194.4270.1121. `verified-web`.
111. Imbrie, J., and Imbrie, J. Z., 1980. Modeling the climatic response to orbital variations. Science 207, 943-953. doi:10.1126/science.207.4434.943. `verified-web`.
112. Paillard, D., 1998. The timing of Pleistocene glaciations from a simple multiple-state climate model. Nature 391, 378-381. doi:10.1038/34891. `verified-web`.
113. Huybers, P., and Wunsch, C., 2005. Obliquity pacing of the late Pleistocene glacial terminations. Nature 434, 491-494. doi:10.1038/nature03401. `verified-web`.
114. Lisiecki, L. E., and Raymo, M. E., 2005. A Pliocene-Pleistocene stack of 57 globally distributed benthic delta-18O records. Paleoceanography 20, PA1003. doi:10.1029/2004PA001071. `verified-web`.
115. Forget, F., and Pierrehumbert, R. T., 1997. Warming early Mars with carbon dioxide clouds that scatter infrared radiation. Science 278, 1273-1276. doi:10.1126/science.278.5341.1273. `verified-web`.
116. Kasting, J. F., 1991. CO2 condensation and the climate of early Mars. Icarus 94, 1-13. doi:10.1016/0019-1035(91)90137-I. `verified-web`.
117. Pollack, J. B., Kasting, J. F., Richardson, S. M., and Poliakoff, K., 1987. The case for a wet, warm climate on early Mars. Icarus 71, 203-224. doi:10.1016/0019-1035(87)90147-3. `verified-web`.
118. Ojakangas, G. W., and Stevenson, D. J., 1989. Thermal state of an ice shell on Europa. Icarus 81, 220-241. doi:10.1016/0019-1035(89)90052-3. `verified-web`.
119. Spencer, J. R., Tamppari, L. K., Martin, T. Z., and Travis, L. D., 1999. Temperatures on Europa from Galileo photopolarimeter-radiometer: nighttime thermal anomalies. Science 284, 1514-1516. doi:10.1126/science.284.5419.1514. `verified-web`.
120. Ashkenazy, Y., and Tziperman, E., 2021. Dynamic Europa ocean shows transient Taylor columns and convection driven by ice melting and salinity. Nat. Commun. 12, 6376. doi:10.1038/s41467-021-26710-0. `verified-web` (volume/article number not re-checked).

### 6.5 Koppen, biomes, vegetation, surface reflectance

121. Peel, M. C., Finlayson, B. L., and McMahon, T. A., 2007. Updated world map of the Koppen-Geiger climate classification. Hydrol. Earth Syst. Sci. 11, 1633-1644. doi:10.5194/hess-11-1633-2007. `verified-web`.
122. Beck, H. E., Zimmermann, N. E., McVicar, T. R., et al., 2018. Present and future Koppen-Geiger climate classification maps at 1-km resolution. Sci. Data 5, 180214. doi:10.1038/sdata.2018.214. `verified-web`, `from-v1-bib`.
123. Beck, H. E., et al., 2023. Monthly temperature and precipitation climatologies 1961 to 1990 at 0.5 degrees (validation data used by V1). `from-v1-bib`, `needs-doi-check`.
124. Holdridge, L. R., 1947. Determination of world plant formations from simple climatic data. Science 105, 367-368. doi:10.1126/science.105.2727.367. `verified-web`.
125. Lieth, H., 1975. Modeling the primary productivity of the world. In: Lieth, H., and Whittaker, R. H. (eds.), Primary Productivity of the Biosphere, Ecological Studies 14, Springer, 237-263. doi:10.1007/978-3-642-80913-2_12. `verified-web`.
126. Thornthwaite, C. W., 1948. An approach toward a rational classification of climate. Geogr. Rev. 38, 55-94. doi:10.2307/210739. `verified-web`.
127. Kokaly, R. F., Clark, R. N., Swayze, G. A., et al., 2017. USGS Spectral Library Version 7. U.S. Geological Survey Data Series 1035. doi:10.3133/ds1035. `verified-web`.
128. Kleypas, J. A., McManus, J. W., and Menez, L. A. B., 1999. Environmental limits to coral reef development: where do we draw the line? Am. Zool. 39, 146-159. doi:10.1093/icb/39.1.146. `verified-web`.
129. Brook, G. A., Box, M. E., and Kosa, J. C., 1983. Soil CO2 regression with actual evapotranspiration (karst). `needs-doi-check`.
130. Stanley, S. M., and Hardie, L. A., 1998. Secular oscillations in the carbonate mineralogy of reef-building and sediment-producing organisms driven by tectonically forced shifts in seawater chemistry. Palaeogeogr. Palaeoclimatol. Palaeoecol. 144, 3-19. `needs-doi-check`.

### 6.6 Live dynamics: aerosols, nuclear/volcanic winter, deposition, megaprojects

131. Toon, O. B., Turco, R. P., Robock, A., Bardeen, C., Oman, L., and Stenchikov, G. L., 2007. Atmospheric effects and societal consequences of regional scale nuclear conflicts and acts of individual nuclear terrorism. Atmos. Chem. Phys. 7, 1973-2002. doi:10.5194/acp-7-1973-2007. `verified-web`.
132. Robock, A., Oman, L., Stenchikov, G. L., Toon, O. B., Bardeen, C., and Turco, R. P., 2007. Climatic consequences of regional nuclear conflicts. Atmos. Chem. Phys. 7, 2003-2012. doi:10.5194/acp-7-2003-2007. `verified-web` (via the paper's PDF location; 5 Tg: about -1.25 K global cooling persisting for years).
133. Robock, A., Oman, L., and Stenchikov, G. L., 2007. Nuclear winter revisited with a modern climate model and current nuclear arsenals: still catastrophic consequences. J. Geophys. Res. 112, D13107. doi:10.1029/2006JD008235. `verified-web` (150 Tg: -7 to -8 K for years).
134. Coupe, J., Bardeen, C. G., Robock, A., and Toon, O. B., 2019. Nuclear winter responses to nuclear war between the United States and Russia in the Whole Atmosphere Community Climate Model Version 4 and the Goddard Institute for Space Studies ModelE. J. Geophys. Res. Atmos. 124. doi:10.1029/2019JD030509. `verified-web`.
135. Robock, A., 2000. Volcanic eruptions and climate. Rev. Geophys. 38, 191-219. doi:10.1029/1998RG000054. `verified-web`.
136. Stenchikov, G. L., Kirchner, I., Robock, A., et al., 1998. Radiative forcing from the 1991 Mount Pinatubo volcanic eruption. J. Geophys. Res. 103(D12), 13837-13857. doi:10.1029/98JD00693. `verified-web`.
137. Hansen, J., Sato, M., and Ruedy, R., 1997. Radiative forcing and climate response. J. Geophys. Res. 102(D6), 6831-6864. doi:10.1029/96JD03436. `verified-web`.
138. Rampino, M. R., and Self, S., 1992. Volcanic winter and accelerated glaciation following the Toba super-eruption. Nature 359, 50-52. doi:10.1038/359050a0. `verified-web`.
139. Timmreck, C., 2012. Modeling the climatic effects of large explosive volcanic eruptions. WIREs Clim. Change 3, 545-564. doi:10.1002/wcc.192. `verified-web` (volume/pages not re-checked).
140. Sportisse, B., 2007. A review of parameterizations for modelling dry deposition and scavenging of radionuclides. Atmos. Environ. 41, 2683-2698. doi:10.1016/j.atmosenv.2006.11.057. `verified-web`.
141. Toon, O. B., Zahnle, K., Morrison, D., Turco, R. P., and Covey, C., 1997. Environmental perturbations caused by the impacts of asteroids and comets. Rev. Geophys. 35, 41-78. `needs-doi-check`.
142. Angel, R., 2006. Feasibility of cooling the Earth with a cloud of small spacecraft near the inner Lagrange point (L1). Proc. Natl. Acad. Sci. U.S.A. 103, 17184-17189. doi:10.1073/pnas.0608163103. `verified-web`.
143. Early, J. T., 1989. Space-based solar shield to offset greenhouse effect. J. Br. Interplanet. Soc. 42, 567-569. `needs-doi-check`.
144. Dyson, F. J., 1960. Search for artificial stellar sources of infrared radiation. Science 131, 1667-1668. doi:10.1126/science.131.3414.1667. `verified-web`.

### 6.7 Data and software

- HEXTOR cloud-free OLR table (`olr_sun_1bar_N2.csv`, from `model/radiation/radiation_N2_CO2_Sun.h5`, commit f800e25f; MIT licence): credit in `NOTICE.md`. `from-v1-bib`.
- `climlab` (Rose 2018) as the reference implementation for insolation checks (item 6).
- La2004 orbital solution tables (IMCCE, Laskar et al. 2004) as embedded data (item 8); licence and redistribution terms to be checked before bundling.
- NASA planetary fact sheets for Mars, Venus and Jupiter's moons (values quoted from memory in 4.3, not re-fetched on 2026-11-29): `needs-doi-check`.

---
End of specification.
