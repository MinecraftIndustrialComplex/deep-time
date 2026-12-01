// SPDX-License-Identifier: MPL-2.0
//! Implicit carbon-silicate thermostat (spec 05 2.6 with the Astra P2 snowball fix).
//!
//! **Reservoir.** Exchangeable carbon `M(p) = n_air p + M_oc,ref + B_oc ln(p / p_ref)` (mol):
//! the atmosphere is linear in pCO2 (which sets the multi-Myr snowball escape time) and the
//! ocean DIC is a Revelle-type logarithmic buffer. `M` is strictly increasing in `p`.
//!
//! **Weathering.** Per area: kinetic `w = A f (1 - f_ice) lambda f_bio (q/q0)^gamma
//! exp((T - T0)/tau_w) (p/p0)^beta`, supply `s = A f E X`, combined by the smooth minimum
//! `W = w s / (w^k + s^k)^(1/k)`. A cell with `w = 0` or `s = 0` weathers exactly 0 (the frozen
//! branch is evaluated directly, never through a ratio, so weatherable land vanishing cannot
//! divide by zero).
//!
//! **Climate seam.** The zonal surrogate returns the climate after a fixed physical
//! relaxation horizon at the trial pCO2 (or its equilibrium if reached earlier), so the
//! weathering curve stays continuous through the snowball fold instead of stalling in the
//! saddle-node bottleneck.
//!
//! **Implicit step.** Backward Euler `M(p') - M_n = dt (F_in - F_org,net - F_sil(p'))` is solved
//! for `ln p'` by a bracketed Illinois/bisection search on `[ln 3, ln 1e6]` ppm, with the
//! climate at each trial `p` reached by continuation from the previous accepted state
//! (hysteresis). When the root sits on a branch change (snowball entry or deglaciation makes
//! `F_sil` jump), the step is split explicitly: the old branch is integrated by backward Euler
//! exactly up to the branch edge, and the remainder continues from the new branch. Every
//! sub-step's ledger `M_after - M_before - dt (F_in - F_org,net - F_sil)` closes to `1e-9`
//! relative (checked, never repaired). There is no CO2 nudge, target or steering multiplier:
//! atmospheric carbon changes only through this equation.

use crate::ebm::{
    AnnualClimate, EbmForcing, EbmOperators, EbmParams, EbmState, EbmSurface, OlrClosure,
    run_year_with_olr_table,
};
use crate::olr::{KopparapuOlrTable, OlrModel};
use crate::orbit::InsolationCalendar;
use crate::{KELVIN, PlanetClimate, check_field, smoothstep, smoothstep_slope};
use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{DeepTimeError, DeepTimeResult};

/// Exchangeable atmosphere-ocean carbon reservoir.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CarbonReservoir {
    /// Atmospheric moles of CO2 per ppm (mol/ppm).
    pub air_mol_per_ppm: f64,
    /// Ocean DIC at the reference pCO2 (mol).
    pub ocean_ref_mol: f64,
    /// Ocean buffer `dM_oc / d ln p` (mol).
    pub ocean_buffer_mol: f64,
    pub pco2_ref_ppm: f64,
}

impl CarbonReservoir {
    /// Earth: `1.77e20` mol of air, `3.4e18` mol DIC, total buffer `4e17` mol per e-fold at
    /// 280 ppm.
    pub fn earthlike() -> Self {
        let air = 1.77e20 * 1e-6;
        Self {
            air_mol_per_ppm: air,
            ocean_ref_mol: 3.4e18,
            ocean_buffer_mol: 4.0e17 - air * 280.0,
            pco2_ref_ppm: 280.0,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.air_mol_per_ppm > 0.0
            && self.ocean_buffer_mol >= 0.0
            && self.pco2_ref_ppm > 0.0
            && self.ocean_ref_mol.is_finite())
        {
            return Err(DeepTimeError::invalid_config("invalid carbon reservoir"));
        }
        Ok(())
    }

    /// Exchangeable carbon inventory at `pco2_ppm` (mol).
    pub fn inventory_mol(&self, pco2_ppm: f64) -> f64 {
        self.air_mol_per_ppm * pco2_ppm
            + self.ocean_ref_mol
            + self.ocean_buffer_mol * (pco2_ppm / self.pco2_ref_ppm).ln()
    }

    /// Inverse of [`Self::inventory_mol`] by safeguarded Newton on `ln p`.
    pub fn pco2_from_inventory(&self, m_mol: f64) -> DeepTimeResult<f64> {
        let (mut lo, mut hi) = (1e-6f64.ln(), 1e9f64.ln());
        let g = |x: f64| self.inventory_mol(x.exp()) - m_mol;
        if g(lo) > 0.0 || g(hi) < 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "carbon inventory {m_mol:e} mol outside the representable pCO2 range"
            )));
        }
        let mut x = self.pco2_ref_ppm.ln();
        for _ in 0..200 {
            let gx = g(x);
            if gx > 0.0 {
                hi = x;
            } else {
                lo = x;
            }
            let d = self.air_mol_per_ppm * x.exp() + self.ocean_buffer_mol;
            let nx = x - gx / d;
            let nx = if nx > lo && nx < hi {
                nx
            } else {
                0.5 * (lo + hi)
            };
            if (nx - x).abs() <= 4.0 * f64::EPSILON * x.abs().max(1.0)
                || hi - lo <= 4.0 * f64::EPSILON * x.abs().max(1.0)
            {
                return Ok(nx.exp());
            }
            x = nx;
        }
        Err(DeepTimeError::numerical_divergence(
            "climate.carbon",
            0,
            format!("pCO2 inversion of {m_mol:e} mol did not converge"),
        ))
    }
}

/// Silicate weathering law (WHAK/GEOCARB form with the supply limit).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WeatheringLaw {
    /// Temperature e-fold `tau_w` (K).
    pub tau_w_k: f64,
    /// CO2 exponent `beta_w`.
    pub beta_w: f64,
    /// Runoff exponent `gamma_q`.
    pub gamma_q: f64,
    pub t0_k: f64,
    /// Reference runoff `q0` (m/yr).
    pub q0_m_yr: f64,
    pub pco2_0_ppm: f64,
    /// Smooth-min sharpness `k`.
    pub smooth_k: f64,
    /// Kinetic rate constant (mol m^-2 yr^-1 at the reference state).
    pub kinetic_mol_m2_yr: f64,
    /// Vascular-plant weathering factor `f_bio(t)`.
    pub f_bio: f64,
}

impl WeatheringLaw {
    pub fn earthlike() -> Self {
        Self {
            tau_w_k: 12.0,
            beta_w: 0.3,
            gamma_q: 0.65,
            t0_k: 288.0,
            q0_m_yr: 0.3,
            pco2_0_ppm: 280.0,
            smooth_k: 4.0,
            kinetic_mol_m2_yr: 0.05,
            f_bio: 1.0,
        }
    }
}

/// Weathering inputs of one land patch (cell or zonal band).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatheringPatch {
    pub area_m2: f64,
    pub land_frac: f64,
    pub ice_frac: f64,
    /// Lithology factor `lambda` (basalt > granite).
    pub lithology: f64,
    pub runoff_m_yr: f64,
    pub t_surf_k: f64,
    /// Physical erosion rate (m/yr).
    pub erosion_m_yr: f64,
    /// Ca + Mg per volume of fresh rock (mol m^-3).
    pub cation_mol_m3: f64,
}

/// Weathering flux of a patch set (mol/yr).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct WeatheringFlux {
    pub kinetic_mol_yr: f64,
    pub supply_mol_yr: f64,
    pub total_mol_yr: f64,
}

/// Smooth minimum `w s / (w^k + s^k)^(1/k)`, exactly 0 when either limit is 0.
pub fn smooth_min(w: f64, s: f64, k: f64) -> f64 {
    if w <= 0.0 || s <= 0.0 {
        return 0.0;
    }
    let m = w.max(s);
    let (a, b) = (w / m, s / m);
    m * a * b / (a.powf(k) + b.powf(k)).powf(1.0 / k)
}

/// Silicate weathering of `patches` at `pco2_ppm` (mol/yr).
pub fn silicate_weathering(
    law: &WeatheringLaw,
    patches: &[WeatheringPatch],
    pco2_ppm: f64,
) -> WeatheringFlux {
    let mut out = WeatheringFlux::default();
    let co2 = (pco2_ppm / law.pco2_0_ppm).powf(law.beta_w);
    for p in patches {
        let open = p.area_m2 * p.land_frac * (1.0 - p.ice_frac);
        let w = if open > 0.0 && p.runoff_m_yr > 0.0 {
            open * law.kinetic_mol_m2_yr
                * p.lithology
                * law.f_bio
                * (p.runoff_m_yr / law.q0_m_yr).powf(law.gamma_q)
                * ((p.t_surf_k - law.t0_k) / law.tau_w_k).exp()
                * co2
        } else {
            0.0
        };
        let s = p.area_m2 * p.land_frac * p.erosion_m_yr * p.cation_mol_m3;
        out.kinetic_mol_yr += w;
        out.supply_mol_yr += s;
        out.total_mol_yr += smooth_min(w, s, law.smooth_k);
    }
    out
}

/// Carbon sources and sinks other than silicate weathering (mol/yr).
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct CarbonFluxes {
    pub ridge_mol_yr: f64,
    pub arc_mol_yr: f64,
    pub plume_mol_yr: f64,
    pub lip_mol_yr: f64,
    pub metamorphic_mol_yr: f64,
    pub organic_burial_mol_yr: f64,
    pub organic_weathering_mol_yr: f64,
}

impl CarbonFluxes {
    /// Total degassing input `F_in`.
    pub fn degassing(&self) -> f64 {
        self.ridge_mol_yr
            + self.arc_mol_yr
            + self.plume_mol_yr
            + self.lip_mol_yr
            + self.metamorphic_mol_yr
    }

    /// Net organic sink `burial - weathering`.
    pub fn organic_net(&self) -> f64 {
        self.organic_burial_mol_yr - self.organic_weathering_mol_yr
    }
}

/// Climate evaluated at one trial pCO2.
#[derive(Clone, Debug, PartialEq)]
pub struct ClimateEval<S> {
    pub state: S,
    pub silicate_mol_yr: f64,
    /// No weatherable land is ice free (snowball branch).
    pub frozen: bool,
    pub global_mean_t_k: f64,
}

/// Seam between the carbon ledger and a climate model.
pub trait WeatheringClimate {
    type State: Clone;
    /// Equilibrium climate at `pco2_ppm` reached by continuation from `prior`, with its
    /// silicate weathering flux.
    fn evaluate(
        &self,
        pco2_ppm: f64,
        prior: &Self::State,
    ) -> DeepTimeResult<ClimateEval<Self::State>>;
    /// Whether `state` is on the frozen branch.
    fn is_frozen(&self, state: &Self::State) -> bool;
}

/// Implicit step configuration.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CarbonStepConfig {
    pub ln_pco2_min: f64,
    pub ln_pco2_max: f64,
    /// Bracket width at which the root search stops (in `ln p`).
    pub ln_pco2_tol: f64,
    pub closure_tol: f64,
    pub max_root_iters: usize,
    /// Most branch changes resolved inside one step (exceeding it is an explicit error).
    pub max_branch_changes: usize,
}

impl Default for CarbonStepConfig {
    fn default() -> Self {
        Self {
            ln_pco2_min: 3f64.ln(),
            ln_pco2_max: 1e6f64.ln(),
            ln_pco2_tol: 1e-13,
            closure_tol: 1e-9,
            max_root_iters: 300,
            max_branch_changes: 8,
        }
    }
}

/// Ledger of one backward-Euler sub-step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarbonLedgerEntry {
    pub dt_yr: f64,
    pub inventory_before_mol: f64,
    pub inventory_after_mol: f64,
    pub degassing_mol_yr: f64,
    pub organic_net_mol_yr: f64,
    pub silicate_mol_yr: f64,
    pub pco2_after_ppm: f64,
    pub frozen: bool,
    /// `|after - before - dt (F_in - F_org - F_sil)| / scale`.
    pub rel_residual: f64,
}

/// Result of one implicit carbon step.
#[derive(Clone, Debug, PartialEq)]
pub struct CarbonStepResult<S> {
    pub inventory_mol: f64,
    pub pco2_ppm: f64,
    pub state: S,
    pub frozen: bool,
    pub global_mean_t_k: f64,
    pub ledger: Vec<CarbonLedgerEntry>,
}

#[derive(Clone)]
struct Trial<S> {
    x: f64,
    g: f64,
    eval: ClimateEval<S>,
}

/// One backward-Euler carbon step of `dt_yr` from inventory `m_n` and climate `prior`.
pub fn implicit_carbon_step<C: WeatheringClimate>(
    reservoir: &CarbonReservoir,
    climate: &C,
    prior: &C::State,
    m_n: f64,
    fluxes: &CarbonFluxes,
    dt_yr: f64,
    cfg: &CarbonStepConfig,
) -> DeepTimeResult<CarbonStepResult<C::State>> {
    reservoir.validate()?;
    if !(dt_yr.is_finite() && dt_yr > 0.0 && m_n.is_finite()) {
        return Err(DeepTimeError::invalid_config(format!(
            "carbon step needs finite dt > 0 and inventory (dt={dt_yr}, M={m_n})"
        )));
    }
    let f_in = fluxes.degassing();
    let f_org = fluxes.organic_net();
    let mut ledger = Vec::new();
    let mut m = m_n;
    let mut remaining = dt_yr;
    let mut state = prior.clone();
    for _ in 0..=cfg.max_branch_changes {
        let scale_of = |mx: f64, fs: f64| {
            m.abs()
                .max(mx.abs())
                .max(remaining * (f_in.abs() + f_org.abs() + fs.abs()))
        };
        let trial = |x: f64| -> DeepTimeResult<Trial<C::State>> {
            let p = x.exp();
            let eval = climate.evaluate(p, &state)?;
            let g =
                reservoir.inventory_mol(p) - m - remaining * (f_in - f_org - eval.silicate_mol_yr);
            Ok(Trial { x, g, eval })
        };
        let mut a = trial(cfg.ln_pco2_min)?;
        let mut b = trial(cfg.ln_pco2_max)?;
        if a.g > 0.0 || b.g < 0.0 {
            return Err(DeepTimeError::numerical_divergence(
                "climate.carbon",
                0,
                format!(
                    "no backward-Euler root in pCO2 [{:.3e}, {:.3e}] ppm (g_lo = {:e}, g_hi = \
                     {:e}); the carbon state left the physical domain",
                    cfg.ln_pco2_min.exp(),
                    cfg.ln_pco2_max.exp(),
                    a.g,
                    b.g
                ),
            ));
        }
        // Illinois false position with a bisection every third iteration.
        let (mut ga_eff, mut gb_eff) = (a.g, b.g);
        let mut side = 0i8;
        let mut it = 0usize;
        let found: Trial<C::State> = loop {
            if a.g == 0.0 {
                break a.clone();
            }
            if b.g == 0.0 {
                break b.clone();
            }
            if b.x - a.x <= cfg.ln_pco2_tol {
                break if a.g.abs() <= b.g.abs() {
                    a.clone()
                } else {
                    b.clone()
                };
            }
            it += 1;
            if it > cfg.max_root_iters {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.carbon",
                    0,
                    format!(
                        "carbon root search exceeded {} iterations",
                        cfg.max_root_iters
                    ),
                ));
            }
            let mut x = if it.is_multiple_of(3) {
                0.5 * (a.x + b.x)
            } else {
                b.x - gb_eff * (b.x - a.x) / (gb_eff - ga_eff)
            };
            if !(x > a.x && x < b.x) {
                x = 0.5 * (a.x + b.x);
            }
            let t = trial(x)?;
            let sc = scale_of(reservoir.inventory_mol(t.x.exp()), t.eval.silicate_mol_yr);
            if t.g.abs() <= 1e-3 * cfg.closure_tol * sc {
                break t;
            }
            if t.g < 0.0 {
                a = t;
                ga_eff = a.g;
                if side == -1 {
                    gb_eff *= 0.5;
                }
                side = -1;
            } else {
                b = t;
                gb_eff = b.g;
                if side == 1 {
                    ga_eff *= 0.5;
                }
                side = 1;
            }
        };
        let p = found.x.exp();
        let m_new = reservoir.inventory_mol(p);
        let f_sil = found.eval.silicate_mol_yr;
        let resid = m_new - m - remaining * (f_in - f_org - f_sil);
        let scale = scale_of(m_new, f_sil);
        if resid.abs() <= cfg.closure_tol * scale {
            ledger.push(CarbonLedgerEntry {
                dt_yr: remaining,
                inventory_before_mol: m,
                inventory_after_mol: m_new,
                degassing_mol_yr: f_in,
                organic_net_mol_yr: f_org,
                silicate_mol_yr: f_sil,
                pco2_after_ppm: p,
                frozen: found.eval.frozen,
                rel_residual: resid.abs() / scale,
            });
            return Ok(CarbonStepResult {
                inventory_mol: m_new,
                pco2_ppm: p,
                frozen: found.eval.frozen,
                global_mean_t_k: found.eval.global_mean_t_k,
                state: found.eval.state,
                ledger,
            });
        }
        // The bracket has collapsed onto a jump of F_sil that the root search cannot resolve
        // (a fold of the climate: snowball entry or deglaciation). Integrate the current
        // branch by backward Euler exactly up to the bracket endpoint that is reachable inside
        // the step, then continue from the climate state on the other side of the jump.
        let tau_of = |t: &Trial<C::State>| -> (f64, f64, f64) {
            let me = reservoir.inventory_mol(t.x.exp());
            let f_net = f_in - f_org - t.eval.silicate_mol_yr;
            let tau = if f_net != 0.0 {
                (me - m) / f_net
            } else {
                f64::NAN
            };
            (tau, me, f_net)
        };
        let (ta, tb) = (tau_of(&a), tau_of(&b));
        let ok = |t: f64| t > 0.0 && t < remaining;
        let (edge, next, (tau, me, f_net)) = if ok(ta.0) {
            (a, b, ta)
        } else if ok(tb.0) {
            (b, a, tb)
        } else {
            return Err(DeepTimeError::numerical_divergence(
                "climate.carbon",
                0,
                format!(
                    "carbon root at pCO2 {p:.4e} ppm sits on an unresolvable weathering jump \
                     (residual {resid:e} mol) that no sub-step reaches (tau = {:e} / {:e} yr, \
                     remaining {remaining:e} yr)",
                    ta.0, tb.0
                ),
            ));
        };
        let pe = edge.x.exp();
        let resid_e = me - m - tau * f_net;
        let scale_e = m.abs().max(me.abs()).max(tau * (f_in.abs() + f_org.abs()));
        if resid_e.abs() > cfg.closure_tol * scale_e {
            return Err(DeepTimeError::conservation_violation(
                "climate.carbon",
                0,
                format!("branch sub-step ledger residual {resid_e:e} mol"),
            ));
        }
        ledger.push(CarbonLedgerEntry {
            dt_yr: tau,
            inventory_before_mol: m,
            inventory_after_mol: me,
            degassing_mol_yr: f_in,
            organic_net_mol_yr: f_org,
            silicate_mol_yr: edge.eval.silicate_mol_yr,
            pco2_after_ppm: pe,
            frozen: edge.eval.frozen,
            rel_residual: resid_e.abs() / scale_e,
        });
        m = me;
        remaining -= tau;
        state = next.eval.state;
    }
    Err(DeepTimeError::numerical_divergence(
        "climate.carbon",
        0,
        format!(
            "carbon step crossed more than {} climate branch changes",
            cfg.max_branch_changes
        ),
    ))
}

/// Zonal annual-mean energy balance surrogate (Budyko-Sellers on `x = sin(lat)` bands) with
/// ice-albedo hysteresis, used as the fast climate behind the carbon ledger.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZonalEbmParams {
    pub olr: OlrClosure,
    /// Selectable OLR closure model (defaults to `OlrModel::LinearLog`).
    #[serde(default)]
    pub olr_model: OlrModel,
    /// Meridional diffusion `D` (W m^-2 K^-1, North-Coakley convention).
    pub diffusion_w_m2_k: f64,
    /// TOA albedo of ice-free and fully glaciated bands.
    pub albedo_warm: f64,
    pub albedo_ice: f64,
    /// Ice line temperature and half-width of the C1 ramp (K).
    pub t_ice_k: f64,
    pub ice_ramp_k: f64,
    /// Extra cloud greenhouse on frozen bands (W m^-2).
    pub snowball_cloud_w_m2: f64,
    /// Column heat capacity of the relaxation (J m^-2 K^-1, ~60 m mixed layer).
    pub heat_capacity_j_m2_k: f64,
    /// Implicit time step (s); `C / dt` must exceed the albedo-feedback slope for Newton.
    pub step_s: f64,
    /// Relaxation horizon (yr): the climate returned is the state after this physical time
    /// at fixed pCO2, or the equilibrium if it is reached earlier (`tol_k`). Near a fold the
    /// horizon bounds the saddle-node bottleneck, keeping `F_sil(p)` continuous.
    pub horizon_yr: f64,
    pub tol_k: f64,
    /// Runoff sensitivity of the surrogate (1/K, Held-Soden ~0.03).
    pub runoff_sensitivity_k: f64,
}

impl ZonalEbmParams {
    pub fn earthlike() -> Self {
        Self {
            olr: OlrClosure::earthlike(),
            olr_model: OlrModel::LinearLog,
            diffusion_w_m2_k: 0.55,
            albedo_warm: 0.30,
            albedo_ice: 0.62,
            t_ice_k: KELVIN - 10.0,
            ice_ramp_k: 2.0,
            snowball_cloud_w_m2: 0.0,
            heat_capacity_j_m2_k: 2.5e8,
            step_s: 3.0e6,
            horizon_yr: 2000.0,
            tol_k: 1e-10,
            runoff_sensitivity_k: 0.03,
        }
    }
}

/// Zonal surrogate climate with band land fractions and weathering inputs.
#[derive(Clone, Debug, PartialEq)]
pub struct ZonalEbm {
    pub params: ZonalEbmParams,
    pub law: WeatheringLaw,
    /// Annual-mean TOA insolation per band (W m^-2).
    pub insolation_w_m2: Vec<f64>,
    pub land_frac: Vec<f64>,
    pub band_area_m2: Vec<f64>,
    pub lithology: Vec<f64>,
    pub erosion_m_yr: Vec<f64>,
    pub cation_mol_m3: f64,
}

/// Band temperatures of the zonal surrogate.
#[derive(Clone, Debug, PartialEq)]
pub struct ZonalState {
    pub t_k: Vec<f64>,
    /// Whether the relaxation reached equilibrium before the horizon.
    pub equilibrated: bool,
}

impl ZonalEbm {
    /// Builds `bands` equal-area bands; the insolation comes from `calendar`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        params: ZonalEbmParams,
        law: WeatheringLaw,
        calendar: &InsolationCalendar,
        radius_m: f64,
        land_frac: Vec<f64>,
        lithology: Vec<f64>,
        erosion_m_yr: Vec<f64>,
        cation_mol_m3: f64,
    ) -> DeepTimeResult<Self> {
        let n = land_frac.len();
        if n < 4 || lithology.len() != n || erosion_m_yr.len() != n {
            return Err(DeepTimeError::invalid_config(
                "zonal EBM needs >= 4 bands and matching band fields",
            ));
        }
        params.olr.validate()?;
        params.olr_model.validate(&params.olr)?;
        if !(params.heat_capacity_j_m2_k > 0.0 && params.step_s > 0.0 && params.horizon_yr > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "zonal EBM needs positive heat capacity, step and horizon",
            ));
        }
        let dx = 2.0 / n as f64;
        let insolation_w_m2 = (0..n)
            .map(|k| calendar.annual_mean((-1.0 + (k as f64 + 0.5) * dx).asin()))
            .collect();
        let area = 2.0 * std::f64::consts::PI * radius_m * radius_m * dx;
        Ok(Self {
            params,
            law,
            insolation_w_m2,
            land_frac,
            band_area_m2: vec![area; n],
            lithology,
            erosion_m_yr,
            cation_mol_m3,
        })
    }

    pub fn bands(&self) -> usize {
        self.land_frac.len()
    }

    /// Ice cover of a band at `t_k` (exactly 1 below the ramp, 0 above).
    pub fn ice_cover(&self, t_k: f64) -> f64 {
        let p = &self.params;
        1.0 - smoothstep(p.t_ice_k - p.ice_ramp_k, p.t_ice_k + p.ice_ramp_k, t_k)
    }

    fn ice_slope(&self, t_k: f64) -> f64 {
        let p = &self.params;
        -smoothstep_slope(p.t_ice_k - p.ice_ramp_k, p.t_ice_k + p.ice_ramp_k, t_k)
    }

    /// Uniform start state.
    pub fn uniform_state(&self, t_k: f64) -> ZonalState {
        ZonalState {
            t_k: vec![t_k; self.bands()],
            equilibrated: false,
        }
    }

    /// Band temperatures at `pco2_ppm` after implicit time integration from `start` (Newton
    /// per step on the tridiagonal system) until equilibrium or the relaxation horizon.
    pub fn equilibrate(&self, pco2_ppm: f64, start: &ZonalState) -> DeepTimeResult<ZonalState> {
        let n = self.bands();
        let p = &self.params;
        let dx = 2.0 / n as f64;
        let face_w: Vec<f64> = (0..n - 1)
            .map(|k| {
                let xf = -1.0 + (k + 1) as f64 * dx;
                p.diffusion_w_m2_k * (1.0 - xf * xf) / (dx * dx)
            })
            .collect();
        let kopparapu_tbl = match p.olr_model {
            OlrModel::LinearLog => None,
            OlrModel::Kopparapu(_) => Some(KopparapuOlrTable::cached_earthlike()?),
        };
        let fco2 = p.olr.co2_forcing(pco2_ppm);
        let olr0 = p.olr.a0_w_m2 - p.olr.b_w_m2_k * KELVIN - fco2;
        let b_lin = p.olr.b_w_m2_k;
        let cdt = p.heat_capacity_j_m2_k / p.step_s;
        let steps = (p.horizon_yr * crate::SECONDS_PER_YEAR / p.step_s).ceil() as usize;
        let mut t = start.t_k.clone();
        if t.len() != n {
            return Err(DeepTimeError::invalid_config(
                "zonal state has the wrong band count",
            ));
        }
        let mut lower = vec![0.0; n];
        let mut diag = vec![0.0; n];
        let mut upper = vec![0.0; n];
        let mut rhs = vec![0.0; n];
        for _ in 0..steps {
            let t_old = t.clone();
            // Newton iterations on R(T) = cdt (T - T_old) - S(T) + D T.
            let mut newton_ok = false;
            for _ in 0..30 {
                let mut max_dt = 0.0f64;
                for k in 0..n {
                    let ice = self.ice_cover(t[k]);
                    let dice = self.ice_slope(t[k]);
                    let alpha = p.albedo_warm + (p.albedo_ice - p.albedo_warm) * ice;
                    let q = self.insolation_w_m2[k];
                    let (olr_val, b_loc) = match p.olr_model {
                        OlrModel::LinearLog => (olr0 + b_lin * t[k], b_lin),
                        OlrModel::Kopparapu(kcfg) => {
                            kcfg.evaluate(kopparapu_tbl.expect("validated"), t[k], pco2_ppm)?
                        }
                    };
                    let s = (1.0 - alpha) * q - (olr_val - p.snowball_cloud_w_m2 * ice);
                    let ds = -(p.albedo_ice - p.albedo_warm) * dice * q - b_loc
                        + p.snowball_cloud_w_m2 * dice;
                    let mut dflux = 0.0;
                    let mut dd = 0.0;
                    if k > 0 {
                        dflux += face_w[k - 1] * (t[k] - t[k - 1]);
                        dd += face_w[k - 1];
                        lower[k] = -face_w[k - 1];
                    } else {
                        lower[k] = 0.0;
                    }
                    if k + 1 < n {
                        dflux += face_w[k] * (t[k] - t[k + 1]);
                        dd += face_w[k];
                        upper[k] = -face_w[k];
                    } else {
                        upper[k] = 0.0;
                    }
                    rhs[k] = -(cdt * (t[k] - t_old[k]) - s + dflux);
                    diag[k] = cdt - ds + dd;
                }
                let delta = solve_tridiagonal(&lower, &diag, &upper, &rhs)?;
                for k in 0..n {
                    t[k] += delta[k];
                    max_dt = max_dt.max(delta[k].abs());
                }
                if max_dt < 1e-11 {
                    newton_ok = true;
                    break;
                }
            }
            if !newton_ok {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.carbon.zonal_ebm",
                    0,
                    format!(
                        "implicit zonal EBM step did not converge at {pco2_ppm:.4e} ppm \
                         (C/dt = {cdt:.1} W m^-2 K^-1 may be below the albedo feedback slope)"
                    ),
                ));
            }
            if let Some(k) = t.iter().position(|v| !v.is_finite()) {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.carbon.zonal_ebm",
                    0,
                    format!("non-finite band temperature at band {k}"),
                ));
            }
            let change = t
                .iter()
                .zip(&t_old)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            if change < p.tol_k {
                return Ok(ZonalState {
                    t_k: t,
                    equilibrated: true,
                });
            }
        }
        Ok(ZonalState {
            t_k: t,
            equilibrated: false,
        })
    }

    /// Weathering patches of a band state.
    pub fn patches(&self, state: &ZonalState) -> Vec<WeatheringPatch> {
        (0..self.bands())
            .map(|k| {
                let t = state.t_k[k];
                WeatheringPatch {
                    area_m2: self.band_area_m2[k],
                    land_frac: self.land_frac[k],
                    ice_frac: self.ice_cover(t),
                    lithology: self.lithology[k],
                    runoff_m_yr: self.law.q0_m_yr
                        * (self.params.runoff_sensitivity_k * (t - self.law.t0_k)).exp(),
                    t_surf_k: t,
                    erosion_m_yr: self.erosion_m_yr[k],
                    cation_mol_m3: self.cation_mol_m3,
                }
            })
            .collect()
    }

    /// Whether no land band is ice free.
    pub fn frozen(&self, state: &ZonalState) -> bool {
        (0..self.bands()).all(|k| self.land_frac[k] == 0.0 || self.ice_cover(state.t_k[k]) >= 1.0)
    }

    /// Area-mean temperature.
    pub fn global_mean(&self, state: &ZonalState) -> f64 {
        state.t_k.iter().sum::<f64>() / self.bands() as f64
    }

    /// Normalizes the kinetic constant so that the warm equilibrium at `pco2_ppm` weathers
    /// exactly `target_mol_yr` (one-time calibration of `lambda`, by bisection in log space).
    pub fn calibrate_kinetics(
        &mut self,
        pco2_ppm: f64,
        warm_start: &ZonalState,
        target_mol_yr: f64,
    ) -> DeepTimeResult<ZonalState> {
        let st = self.equilibrate(pco2_ppm, warm_start)?;
        let patches = self.patches(&st);
        let (mut lo, mut hi) = (-40.0f64, 20.0f64);
        let f = |k: f64, law: &mut WeatheringLaw| {
            law.kinetic_mol_m2_yr = k.exp();
            silicate_weathering(law, &patches, pco2_ppm).total_mol_yr - target_mol_yr
        };
        let mut law = self.law;
        if f(lo, &mut law) > 0.0 || f(hi, &mut law) < 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "weathering target {target_mol_yr:e} mol/yr unreachable (supply limited?)"
            )));
        }
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if f(mid, &mut law) > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        law.kinetic_mol_m2_yr = (0.5 * (lo + hi)).exp();
        self.law = law;
        Ok(st)
    }
}

impl WeatheringClimate for ZonalEbm {
    type State = ZonalState;

    fn evaluate(
        &self,
        pco2_ppm: f64,
        prior: &ZonalState,
    ) -> DeepTimeResult<ClimateEval<ZonalState>> {
        let state = self.equilibrate(pco2_ppm, prior)?;
        let frozen = self.frozen(&state);
        let silicate_mol_yr = if frozen {
            0.0
        } else {
            silicate_weathering(&self.law, &self.patches(&state), pco2_ppm).total_mol_yr
        };
        Ok(ClimateEval {
            global_mean_t_k: self.global_mean(&state),
            state,
            silicate_mol_yr,
            frozen,
        })
    }

    fn is_frozen(&self, state: &ZonalState) -> bool {
        self.frozen(state)
    }
}

// ---------------------------------------------------------------- 2D EBM WeatheringClimate

/// Configuration for [`Ebm2dWeatheringClimate`].
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ebm2dWeatheringConfig {
    /// Maximum seasonal annual cycles per trial pCO2 evaluation (warm-started from `prior`).
    pub max_years: usize,
    /// Annual-mean convergence tolerance across cells (K).
    pub tol_k: f64,
    /// Thermal runoff sensitivity (1/K, Held-Soden ~0.03).
    pub runoff_sensitivity_k: f64,
    /// Lower temperature of the smooth land-ice weathering cutoff (K; <= lo is fully ice-covered).
    pub ice_ramp_lo_k: f64,
    /// Upper temperature of the smooth land-ice weathering cutoff (K; >= hi is ice-free).
    pub ice_ramp_hi_k: f64,
}

impl Default for Ebm2dWeatheringConfig {
    fn default() -> Self {
        Self {
            max_years: 12,
            tol_k: 0.05,
            runoff_sensitivity_k: 0.03,
            ice_ramp_lo_k: KELVIN - 6.0,
            ice_ramp_hi_k: KELVIN + 4.0,
        }
    }
}

impl Ebm2dWeatheringConfig {
    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.max_years == 0 {
            return Err(DeepTimeError::invalid_config(
                "Ebm2dWeatheringConfig.max_years must be >= 1",
            ));
        }
        if !(self.tol_k.is_finite()
            && self.tol_k > 0.0
            && self.runoff_sensitivity_k.is_finite()
            && self.runoff_sensitivity_k >= 0.0
            && self.ice_ramp_lo_k.is_finite()
            && self.ice_ramp_hi_k.is_finite()
            && self.ice_ramp_hi_k > self.ice_ramp_lo_k)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "invalid Ebm2dWeatheringConfig {self:?}"
            )));
        }
        Ok(())
    }
}

/// Climate state carried across implicit carbon steps for [`Ebm2dWeatheringClimate`].
#[derive(Clone, Debug, PartialEq)]
pub struct Ebm2dClimateState {
    pub ebm_state: EbmState,
    /// Annual climatology of the last seasonal EBM equilibration (`None` before first solve).
    pub annual: Option<AnnualClimate>,
    pub equilibrated: bool,
    pub years_run: usize,
}

impl Ebm2dClimateState {
    pub fn from_ebm_state(ebm_state: EbmState) -> Self {
        Self {
            ebm_state,
            annual: None,
            equilibrated: false,
            years_run: 0,
        }
    }
}

/// Real 2D seasonal EBM backing the [`WeatheringClimate`] seam of the implicit carbon ledger.
///
/// Drives [`implicit_carbon_step`] directly from the 2D cubed-sphere seasonal EBM (supporting
/// both [`OlrModel::LinearLog`] and [`OlrModel::Kopparapu`]), lapsing each cell's annual-mean
/// land temperature by surface elevation, computing per-cell silicate weathering with smooth
/// kinetic/supply limitation, and preserving exact energy and carbon budgets.
#[derive(Clone, Debug)]
pub struct Ebm2dWeatheringClimate {
    pub mesh: CubedSphere,
    pub planet: PlanetClimate,
    pub ebm_params: EbmParams,
    pub surface: EbmSurface,
    pub ops: EbmOperators,
    pub calendar: InsolationCalendar,
    pub year_s: f64,
    pub law: WeatheringLaw,
    pub lithology: Vec<f64>,
    pub erosion_m_yr: Vec<f64>,
    pub base_runoff_m_yr: Vec<f64>,
    pub cation_mol_m3: f64,
    pub config: Ebm2dWeatheringConfig,
    pub olr_table: Option<KopparapuOlrTable>,
}

impl Ebm2dWeatheringClimate {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mesh: CubedSphere,
        planet: PlanetClimate,
        ebm_params: EbmParams,
        surface: EbmSurface,
        ops: EbmOperators,
        calendar: InsolationCalendar,
        year_s: f64,
        law: WeatheringLaw,
        lithology: Vec<f64>,
        erosion_m_yr: Vec<f64>,
        base_runoff_m_yr: Vec<f64>,
        cation_mol_m3: f64,
        config: Ebm2dWeatheringConfig,
    ) -> DeepTimeResult<Self> {
        planet.validate()?;
        ebm_params.validate()?;
        config.validate()?;
        let n = mesh.cell_count();
        check_field("lithology", &lithology, n)?;
        check_field("erosion_m_yr", &erosion_m_yr, n)?;
        check_field("base_runoff_m_yr", &base_runoff_m_yr, n)?;
        if !(year_s.is_finite() && year_s > 0.0 && cation_mol_m3.is_finite() && cation_mol_m3 > 0.0)
        {
            return Err(DeepTimeError::invalid_config(
                "Ebm2dWeatheringClimate needs finite positive year_s and cation_mol_m3",
            ));
        }
        let expected_steps = 12 * ebm_params.steps_per_month;
        if calendar.steps() != expected_steps {
            return Err(DeepTimeError::invalid_config(format!(
                "Ebm2dWeatheringClimate calendar has {} steps, expected {expected_steps}",
                calendar.steps()
            )));
        }
        Ok(Self {
            mesh,
            planet,
            ebm_params,
            surface,
            ops,
            calendar,
            year_s,
            law,
            lithology,
            erosion_m_yr,
            base_runoff_m_yr,
            cation_mol_m3,
            config,
            olr_table: None,
        })
    }

    /// Attaches an explicit [`KopparapuOlrTable`] instead of the process-cached Earth-like table.
    pub fn with_olr_table(mut self, table: KopparapuOlrTable) -> Self {
        self.olr_table = Some(table);
        self
    }

    /// Annual-mean lapsed land surface temperature (K) at cell `c`.
    fn lapsed_land_temp_k(&self, state: &Ebm2dClimateState, c: usize) -> f64 {
        let t_sl = match &state.annual {
            Some(ann) => ann.monthly_t_land_k.iter().map(|m| m[c]).sum::<f64>() / 12.0,
            None => state.ebm_state.t_land_k[c],
        };
        t_sl - self.ebm_params.lapse_rate_k_m * self.surface.land_elevation_m[c].max(0.0)
    }

    /// Smooth weatherable-land ice cover in `[0, 1]` (identically `1` below `ice_ramp_lo_k` or
    /// under 100% land glaciers).
    pub fn land_ice_cover(&self, cell: usize, t_surf_k: f64) -> f64 {
        let g = self.surface.glacier_frac[cell];
        let snow = 1.0
            - smoothstep(
                self.config.ice_ramp_lo_k,
                self.config.ice_ramp_hi_k,
                t_surf_k,
            );
        (g + (1.0 - g) * snow).clamp(0.0, 1.0)
    }

    /// Equilibrates the 2D seasonal EBM at `pco2_ppm` warm-started from `prior`.
    pub fn equilibrate(
        &self,
        pco2_ppm: f64,
        prior: &Ebm2dClimateState,
    ) -> DeepTimeResult<Ebm2dClimateState> {
        let mut st = prior.ebm_state.clone();
        let forcing = EbmForcing {
            calendar: &self.calendar,
            pco2_ppm,
            year_s: self.year_s,
        };
        let mut prev: Option<Vec<f64>> = None;
        let mut last = None;
        let mut converged = false;
        let mut years_run = 0;
        for y in 1..=self.config.max_years {
            let clim = run_year_with_olr_table(
                &self.mesh,
                &self.planet,
                &self.ebm_params,
                &self.surface,
                &self.ops,
                &mut st,
                &forcing,
                self.olr_table.as_ref(),
            )?;
            let change = prev.as_ref().map_or(f64::INFINITY, |pv| {
                pv.iter()
                    .zip(&clim.annual_t_air_k)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f64::max)
            });
            years_run = y;
            converged = change < self.config.tol_k;
            prev = Some(clim.annual_t_air_k.clone());
            last = Some(clim);
            if converged {
                break;
            }
        }
        Ok(Ebm2dClimateState {
            ebm_state: st,
            annual: last,
            equilibrated: converged,
            years_run,
        })
    }

    /// Builds per-cell [`WeatheringPatch`]es from a 2D EBM climate state.
    pub fn patches(&self, state: &Ebm2dClimateState) -> Vec<WeatheringPatch> {
        (0..self.mesh.cell_count())
            .map(|c| {
                let t_surf = self.lapsed_land_temp_k(state, c);
                let runoff = self.base_runoff_m_yr[c]
                    * (self.config.runoff_sensitivity_k * (t_surf - self.law.t0_k)).exp();
                WeatheringPatch {
                    area_m2: self.mesh.area_m2[c],
                    land_frac: state.ebm_state.land_frac[c],
                    ice_frac: self.land_ice_cover(c, t_surf),
                    lithology: self.lithology[c],
                    runoff_m_yr: runoff,
                    t_surf_k: t_surf,
                    erosion_m_yr: self.erosion_m_yr[c],
                    cation_mol_m3: self.cation_mol_m3,
                }
            })
            .collect()
    }

    /// True when no land cell on the 2D mesh is ice-free for silicate weathering.
    pub fn frozen(&self, state: &Ebm2dClimateState) -> bool {
        (0..self.mesh.cell_count()).all(|c| {
            state.ebm_state.land_frac[c] == 0.0
                || self.land_ice_cover(c, self.lapsed_land_temp_k(state, c)) >= 1.0
        })
    }

    /// Calibrates `law.kinetic_mol_m2_yr` so the 2D equilibrium at `pco2_ppm` weathers exactly
    /// `target_mol_yr` (one-time physical normalization of `lambda`, matching [`ZonalEbm`]).
    pub fn calibrate_kinetics(
        &mut self,
        pco2_ppm: f64,
        warm_start: &Ebm2dClimateState,
        target_mol_yr: f64,
    ) -> DeepTimeResult<Ebm2dClimateState> {
        let st = self.equilibrate(pco2_ppm, warm_start)?;
        let patches = self.patches(&st);
        let (mut lo, mut hi) = (-40.0f64, 20.0f64);
        let eval_diff = |k: f64, law: &mut WeatheringLaw| {
            law.kinetic_mol_m2_yr = k.exp();
            silicate_weathering(law, &patches, pco2_ppm).total_mol_yr - target_mol_yr
        };
        let mut law = self.law;
        if eval_diff(lo, &mut law) > 0.0 || eval_diff(hi, &mut law) < 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "2D EBM weathering target {target_mol_yr:e} mol/yr unreachable (supply limited or frozen)"
            )));
        }
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if eval_diff(mid, &mut law) > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        law.kinetic_mol_m2_yr = (0.5 * (lo + hi)).exp();
        self.law = law;
        Ok(st)
    }
}

impl WeatheringClimate for Ebm2dWeatheringClimate {
    type State = Ebm2dClimateState;

    fn evaluate(
        &self,
        pco2_ppm: f64,
        prior: &Ebm2dClimateState,
    ) -> DeepTimeResult<ClimateEval<Ebm2dClimateState>> {
        let state = self.equilibrate(pco2_ppm, prior)?;
        let frozen = self.frozen(&state);
        let silicate_mol_yr = if frozen {
            0.0
        } else {
            silicate_weathering(&self.law, &self.patches(&state), pco2_ppm).total_mol_yr
        };
        let global_mean_t_k = match &state.annual {
            Some(ann) => ann.global_mean_t_k,
            None => {
                let tb = state.ebm_state.cell_mean_air();
                let a: f64 = self.mesh.area_m2.iter().sum();
                tb.iter()
                    .zip(&self.mesh.area_m2)
                    .map(|(t, w)| t * w)
                    .sum::<f64>()
                    / a
            }
        };
        Ok(ClimateEval {
            state,
            silicate_mol_yr,
            frozen,
            global_mean_t_k,
        })
    }

    fn is_frozen(&self, state: &Ebm2dClimateState) -> bool {
        self.frozen(state)
    }
}

/// Thomas algorithm; a zero pivot is an explicit error.
pub(crate) fn solve_tridiagonal(
    lower: &[f64],
    diag: &[f64],
    upper: &[f64],
    rhs: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    let n = diag.len();
    let mut c = vec![0.0; n];
    let mut d = vec![0.0; n];
    let mut beta = diag[0];
    if beta == 0.0 {
        return Err(DeepTimeError::numerical_divergence(
            "climate.tridiagonal",
            0,
            "zero pivot",
        ));
    }
    c[0] = upper[0] / beta;
    d[0] = rhs[0] / beta;
    for k in 1..n {
        beta = diag[k] - lower[k] * c[k - 1];
        if beta == 0.0 || !beta.is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                "climate.tridiagonal",
                0,
                format!("zero or non-finite pivot at row {k}"),
            ));
        }
        c[k] = upper[k] / beta;
        d[k] = (rhs[k] - lower[k] * d[k - 1]) / beta;
    }
    let mut x = vec![0.0; n];
    x[n - 1] = d[n - 1];
    for k in (0..n - 1).rev() {
        x[k] = d[k] - c[k] * x[k + 1];
    }
    Ok(x)
}
