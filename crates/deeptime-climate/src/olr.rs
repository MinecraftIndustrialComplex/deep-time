// SPDX-License-Identifier: MPL-2.0
//! Kopparapu (2013/2014) radiative-convective OLR lookup table and closure (spec 05 2.2.4, 2.6.5).
//!
//! Provides a 3D radiative-convective OLR lookup table over `(T_s, pCO2, H2O_rh)` backed by
//! `data/earthlike/kopparapu_olr.json`, supporting:
//! - Temperate, snowball, moist greenhouse, runaway greenhouse (Simpson-Nakajima plateau), and
//!   maximum greenhouse regimes across 1 bar N2 + CO2 + H2O atmospheres.
//! - Planetary-mass-dependent habitable zone boundaries of Kopparapu et al. (2014, ApJ 787:L29)
//!   alongside the Kopparapu et al. (2013, ApJ 765:131) Table 3 boundaries.
//! - Explicit [`OlrModel`] selection in the 2D seasonal EBM and 1D zonal EBM alongside the
//!   Earth-calibrated linear+log [`crate::ebm::OlrClosure`].
//! - Strict D-04 bounds validation: any out-of-table temperature, CO2 partial pressure, relative
//!   humidity, gravity, or stellar effective temperature returns an explicit `DeepTimeError`
//!   instead of silently clamping or substituting.

use crate::ebm::{HzBoundary, OlrClosure};
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::sync::OnceLock;

/// Reference solar constant at 1 AU (W m^-2, Kopparapu et al. 2013).
pub const SOLAR_CONSTANT_EARTH_W_M2: f64 = 1361.0;

/// Exponent of the Simpson-Nakajima runaway greenhouse OLR gravity scaling `(g / g_ref)^alpha`,
/// calibrated from the 1D moist-adiabat radiative-convective column (`alpha = 0.085`; matches
/// Kopparapu et al. 2014's ~8 to 15% increase in inner-edge flux from 0.1 to 5 M_Earth).
const RUNAWAY_GRAVITY_EXPONENT: f64 = 0.085;

/// Valid domain bounds of a [`KopparapuOlrTable`].
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OlrTableBounds {
    pub t_min_k: f64,
    pub t_max_k: f64,
    pub pco2_min_bar: f64,
    pub pco2_max_bar: f64,
    pub h2o_rh_min: f64,
    pub h2o_rh_max: f64,
}

/// Diagnostic result of evaluating the maximum greenhouse limit on a [`KopparapuOlrTable`].
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MaxGreenhouseLimit {
    /// CO2 partial pressure at which minimum `S_eff` is achieved (bar).
    pub pco2_bar: f64,
    /// Outgoing longwave radiation at the maximum greenhouse point (W m^-2).
    pub olr_w_m2: f64,
    /// Planetary Rayleigh+surface albedo at that CO2 burden.
    pub planetary_albedo: f64,
    /// Minimum effective stellar flux `S_eff = OLR / ((S_E / 4) * (1 - A_p))`.
    pub s_eff: f64,
}

/// Raw JSON schema for `data/earthlike/kopparapu_olr.json`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct KopparapuOlrJson {
    #[serde(default)]
    provenance: String,
    reference_gravity_m_s2: f64,
    background_n2_bar: f64,
    runaway_olr_limit_w_m2: f64,
    t_s_k: Vec<f64>,
    pco2_bar: Vec<f64>,
    h2o_rh: Vec<f64>,
    olr_w_m2: Vec<f64>,
}

/// 3D radiative-convective OLR lookup table over `(T_s [K], log10 pCO2 [bar], H2O relative humidity)`.
///
/// Layout of `olr_w_m2` is row-major `[ri][ti][pi]` over `(h2o_rh, t_s_k, pco2_bar)`.
#[derive(Clone, Debug, PartialEq)]
pub struct KopparapuOlrTable {
    pub provenance: String,
    pub reference_gravity_m_s2: f64,
    pub background_n2_bar: f64,
    pub runaway_olr_limit_w_m2: f64,
    pub t_s_k: Vec<f64>,
    pub pco2_bar: Vec<f64>,
    pub log10_pco2_bar: Vec<f64>,
    pub h2o_rh: Vec<f64>,
    pub olr_w_m2: Vec<f64>,
}

impl KopparapuOlrTable {
    /// Loads and validates a table from JSON text.
    pub fn from_json(text: &str) -> DeepTimeResult<Self> {
        let raw: KopparapuOlrJson = serde_json::from_str(text)
            .map_err(|e| DeepTimeError::catalog_validation(format!("kopparapu OLR table: {e}")))?;
        Self::from_axes(
            raw.provenance,
            raw.reference_gravity_m_s2,
            raw.background_n2_bar,
            raw.runaway_olr_limit_w_m2,
            raw.t_s_k,
            raw.pco2_bar,
            raw.h2o_rh,
            raw.olr_w_m2,
        )
    }

    /// Constructs and validates a table from explicit axes and flattened `[ri][ti][pi]` values.
    #[allow(clippy::too_many_arguments)]
    pub fn from_axes(
        provenance: String,
        reference_gravity_m_s2: f64,
        background_n2_bar: f64,
        runaway_olr_limit_w_m2: f64,
        t_s_k: Vec<f64>,
        pco2_bar: Vec<f64>,
        h2o_rh: Vec<f64>,
        olr_w_m2: Vec<f64>,
    ) -> DeepTimeResult<Self> {
        if !(reference_gravity_m_s2.is_finite()
            && reference_gravity_m_s2 > 0.0
            && background_n2_bar.is_finite()
            && background_n2_bar >= 0.0
            && runaway_olr_limit_w_m2.is_finite()
            && runaway_olr_limit_w_m2 > 0.0)
        {
            return Err(DeepTimeError::catalog_validation(
                "kopparapu OLR table has invalid header parameters",
            ));
        }
        check_strictly_ascending("t_s_k", &t_s_k, 0.0, f64::INFINITY)?;
        check_strictly_ascending("pco2_bar", &pco2_bar, 0.0, f64::INFINITY)?;
        check_strictly_ascending("h2o_rh", &h2o_rh, -1e-12, 1.0 + 1e-12)?;
        if h2o_rh[0] < 0.0 || *h2o_rh.last().unwrap_or(&2.0) > 1.0 {
            return Err(DeepTimeError::catalog_validation(
                "kopparapu OLR table h2o_rh axis must lie in [0, 1]",
            ));
        }
        let expected = h2o_rh.len() * t_s_k.len() * pco2_bar.len();
        if olr_w_m2.len() != expected {
            return Err(DeepTimeError::catalog_validation(format!(
                "kopparapu OLR table has {} entries, expected {expected}",
                olr_w_m2.len()
            )));
        }
        if let Some(i) = olr_w_m2.iter().position(|v| !(v.is_finite() && *v > 0.0)) {
            return Err(DeepTimeError::catalog_validation(format!(
                "kopparapu OLR table has non-positive or non-finite entry {} at index {i}",
                olr_w_m2[i]
            )));
        }
        let log10_pco2_bar = pco2_bar.iter().map(|p| p.log10()).collect();
        Ok(Self {
            provenance,
            reference_gravity_m_s2,
            background_n2_bar,
            runaway_olr_limit_w_m2,
            t_s_k,
            pco2_bar,
            log10_pco2_bar,
            h2o_rh,
            olr_w_m2,
        })
    }

    /// Earth-like Kopparapu (2013/2014) table shipped in `data/earthlike/kopparapu_olr.json`.
    pub fn earthlike() -> DeepTimeResult<Self> {
        Self::from_json(include_str!("../../../data/earthlike/kopparapu_olr.json"))
    }

    /// Process-cached Earth-like table (avoids repeated JSON parsing during EBM iterations).
    pub fn cached_earthlike() -> DeepTimeResult<&'static Self> {
        static CACHE: OnceLock<Result<KopparapuOlrTable, String>> = OnceLock::new();
        match CACHE.get_or_init(|| Self::earthlike().map_err(|e| e.to_string())) {
            Ok(t) => Ok(t),
            Err(msg) => Err(DeepTimeError::catalog_validation(msg.clone())),
        }
    }

    /// Valid domain bounds of this table.
    pub fn bounds(&self) -> OlrTableBounds {
        OlrTableBounds {
            t_min_k: self.t_s_k[0],
            t_max_k: *self.t_s_k.last().unwrap(),
            pco2_min_bar: self.pco2_bar[0],
            pco2_max_bar: *self.pco2_bar.last().unwrap(),
            h2o_rh_min: self.h2o_rh[0],
            h2o_rh_max: *self.h2o_rh.last().unwrap(),
        }
    }

    #[inline]
    fn at_idx(&self, ri: usize, ti: usize, pi: usize) -> f64 {
        let nt = self.t_s_k.len();
        let np = self.pco2_bar.len();
        self.olr_w_m2[(ri * nt + ti) * np + pi]
    }

    /// Strict D-04 validation of `(t_s_k, pco2_bar, h2o_rh)` against table bounds.
    fn validate_query(&self, t_s_k: f64, pco2_bar: f64, h2o_rh: f64) -> DeepTimeResult<()> {
        let b = self.bounds();
        if !(t_s_k.is_finite() && (b.t_min_k..=b.t_max_k).contains(&t_s_k)) {
            return Err(DeepTimeError::invalid_config(format!(
                "Kopparapu OLR T_s = {t_s_k} K outside table bounds [{}, {}] K",
                b.t_min_k, b.t_max_k
            )));
        }
        if !(pco2_bar.is_finite() && (b.pco2_min_bar..=b.pco2_max_bar).contains(&pco2_bar)) {
            return Err(DeepTimeError::invalid_config(format!(
                "Kopparapu OLR pCO2 = {pco2_bar:e} bar outside table bounds [{:e}, {:e}] bar",
                b.pco2_min_bar, b.pco2_max_bar
            )));
        }
        if !(h2o_rh.is_finite() && (b.h2o_rh_min..=b.h2o_rh_max).contains(&h2o_rh)) {
            return Err(DeepTimeError::invalid_config(format!(
                "Kopparapu OLR H2O relative humidity = {h2o_rh} outside table bounds [{}, {}]",
                b.h2o_rh_min, b.h2o_rh_max
            )));
        }
        Ok(())
    }

    /// Clear-sky OLR (W m^-2) and its temperature derivative `dOLR / dT_s` (W m^-2 K^-1) by
    /// trilinear interpolation in `(T_s, log10 pCO2, H2O_rh)`.
    ///
    /// D-04: rejects any query outside the table domain with an explicit error.
    pub fn olr_and_slope(
        &self,
        t_s_k: f64,
        pco2_bar: f64,
        h2o_rh: f64,
    ) -> DeepTimeResult<(f64, f64)> {
        self.validate_query(t_s_k, pco2_bar, h2o_rh)?;
        let (ti, ft) = bracket(&self.t_s_k, t_s_k);
        let lp = pco2_bar.log10();
        let (pi, fp) = bracket(&self.log10_pco2_bar, lp);
        let (ri, fr) = bracket(&self.h2o_rh, h2o_rh);

        let interp_rp = |t_idx: usize| -> f64 {
            let v00 = self.at_idx(ri, t_idx, pi);
            let v01 = self.at_idx(ri, t_idx, pi + 1);
            let v10 = self.at_idx(ri + 1, t_idx, pi);
            let v11 = self.at_idx(ri + 1, t_idx, pi + 1);
            let v0 = v00 + fp * (v01 - v00);
            let v1 = v10 + fp * (v11 - v10);
            v0 + fr * (v1 - v0)
        };
        let o0 = interp_rp(ti);
        let o1 = interp_rp(ti + 1);
        let dt = self.t_s_k[ti + 1] - self.t_s_k[ti];
        let olr = o0 + ft * (o1 - o0);
        let slope = (o1 - o0) / dt;
        Ok((olr, slope))
    }

    /// Clear-sky OLR (W m^-2) at `(t_s_k, pco2_bar, h2o_rh)`.
    pub fn olr(&self, t_s_k: f64, pco2_bar: f64, h2o_rh: f64) -> DeepTimeResult<f64> {
        Ok(self.olr_and_slope(t_s_k, pco2_bar, h2o_rh)?.0)
    }

    /// Clear-sky CO2 radiative forcing `OLR(T_s, p_ref, rh) - OLR(T_s, pCO2, rh)` (W m^-2).
    pub fn co2_forcing(
        &self,
        t_s_k: f64,
        pco2_bar: f64,
        pco2_ref_bar: f64,
        h2o_rh: f64,
    ) -> DeepTimeResult<f64> {
        let o_ref = self.olr(t_s_k, pco2_ref_bar, h2o_rh)?;
        let o_cur = self.olr(t_s_k, pco2_bar, h2o_rh)?;
        Ok(o_ref - o_cur)
    }

    /// Simpson-Nakajima runaway greenhouse OLR limit (W m^-2) for the given `(pco2_bar, h2o_rh,
    /// gravity_m_s2)`. Scales column optical depth with gravity per Kopparapu et al. (2014).
    pub fn runaway_limit_w_m2(
        &self,
        pco2_bar: f64,
        h2o_rh: f64,
        gravity_m_s2: f64,
    ) -> DeepTimeResult<f64> {
        if !(gravity_m_s2.is_finite() && gravity_m_s2 > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "gravity_m_s2 must be finite and > 0, got {gravity_m_s2}"
            )));
        }
        let p_eff = pco2_bar * (self.reference_gravity_m_s2 / gravity_m_s2);
        let mut max_olr = 0.0f64;
        for &t in &self.t_s_k {
            max_olr = max_olr.max(self.olr(t, p_eff, h2o_rh)?);
        }
        let g_scale = (gravity_m_s2 / self.reference_gravity_m_s2).powf(RUNAWAY_GRAVITY_EXPONENT);
        Ok(max_olr * g_scale)
    }

    /// Moist-greenhouse transition temperature (K): the lowest warm-regime surface temperature
    /// (`>= 300 K`) at which water-vapor continuum absorption flattens `dOLR/dT_s` below
    /// `0.5 W m^-2 K^-1`. Returns `None` for dry atmospheres where no water-vapor plateau forms.
    pub fn moist_greenhouse_temperature_k(
        &self,
        pco2_bar: f64,
        h2o_rh: f64,
    ) -> DeepTimeResult<Option<f64>> {
        self.validate_query(self.t_s_k[0], pco2_bar, h2o_rh)?;
        if h2o_rh <= 0.0 {
            return Ok(None);
        }
        for i in 0..self.t_s_k.len() - 1 {
            let t_mid = 0.5 * (self.t_s_k[i] + self.t_s_k[i + 1]);
            if t_mid < 300.0 {
                continue;
            }
            let (_, slope) = self.olr_and_slope(t_mid, pco2_bar, h2o_rh)?;
            if slope < 0.5 {
                return Ok(Some(t_mid));
            }
        }
        Ok(None)
    }

    /// Evaluates the Kopparapu (2013) maximum-greenhouse outer limit at surface temperature
    /// `t_s_k` (typically 273.15 K) and stellar effective temperature `t_eff_k` by minimizing
    /// `S_eff(pCO2) = OLR(T_s, pCO2, rh) / ((S_E / 4) * (1 - A_p(pCO2, T_eff)))` across dense
    /// CO2 atmospheres where CO2 Rayleigh scattering overtakes infrared greenhouse warming.
    pub fn maximum_greenhouse(
        &self,
        t_s_k: f64,
        h2o_rh: f64,
        t_eff_k: f64,
    ) -> DeepTimeResult<MaxGreenhouseLimit> {
        if !(t_eff_k.is_finite() && (2600.0..=7200.0).contains(&t_eff_k)) {
            return Err(DeepTimeError::invalid_config(format!(
                "Kopparapu stellar T_eff = {t_eff_k} K outside published range [2600, 7200] K"
            )));
        }
        self.validate_query(t_s_k, self.pco2_bar[0], h2o_rh)?;
        let mut best: Option<MaxGreenhouseLimit> = None;
        for &pc in &self.pco2_bar {
            let olr = self.olr(t_s_k, pc, h2o_rh)?;
            let albedo = co2_rayleigh_planetary_albedo(pc, t_eff_k)?;
            let s_eff = olr / ((SOLAR_CONSTANT_EARTH_W_M2 * 0.25) * (1.0 - albedo));
            let cand = MaxGreenhouseLimit {
                pco2_bar: pc,
                olr_w_m2: olr,
                planetary_albedo: albedo,
                s_eff,
            };
            if best.is_none_or(|b| cand.s_eff < b.s_eff) {
                best = Some(cand);
            }
        }
        best.ok_or_else(|| DeepTimeError::catalog_validation("empty kopparapu OLR pCO2 grid"))
    }
}

/// Effective clear-sky planetary albedo under 1 bar N2 + `pco2_bar` CO2 for stellar `T_eff` (K),
/// capturing the rising CO2 Rayleigh scattering that creates the Kopparapu (2013) maximum
/// greenhouse outer edge around 6 to 10 bar CO2 for a G2V star (and lower Rayleigh albedo for
/// redder M-dwarf spectra).
pub fn co2_rayleigh_planetary_albedo(pco2_bar: f64, t_eff_k: f64) -> DeepTimeResult<f64> {
    if !(pco2_bar.is_finite() && pco2_bar >= 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "pco2_bar must be finite and >= 0, got {pco2_bar}"
        )));
    }
    if !(t_eff_k.is_finite() && (2600.0..=7200.0).contains(&t_eff_k)) {
        return Err(DeepTimeError::invalid_config(format!(
            "stellar T_eff = {t_eff_k} K outside [2600, 7200] K"
        )));
    }
    // Rayleigh cross-section scales strongly with bluer stellar spectra (T_eff / 5780).
    let spectral = (t_eff_k / 5780.0).clamp(0.4, 1.3).powf(1.6);
    let a_base = 0.22 * spectral.powf(0.25);
    let a_rayleigh = 0.48 * spectral * (pco2_bar / (pco2_bar + 3.2));
    Ok((a_base + a_rayleigh).min(0.85))
}

/// Configuration for the Kopparapu (2013/2014) OLR model in the 2D/1D EBMs.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KopparapuOlrConfig {
    /// Tropospheric H2O relative humidity in `[0, 1]`.
    pub relative_humidity: f64,
    /// All-sky longwave cloud greenhouse reduction subtracted from clear-sky OLR (W m^-2).
    pub cloud_lw_forcing_w_m2: f64,
    /// Surface gravity (m s^-2) used for Kopparapu (2014) column-pressure and runaway scaling.
    pub gravity_m_s2: f64,
}

impl KopparapuOlrConfig {
    /// Earth-like subsaturated all-sky preset (`RH = 0.8`, `cloud_lw = 27.0 W m^-2`, `g = 9.81`):
    /// yields ~239.8 W m^-2 at 288.15 K and 280 ppm CO2.
    pub fn earthlike() -> Self {
        Self {
            relative_humidity: 0.8,
            cloud_lw_forcing_w_m2: 27.0,
            gravity_m_s2: 9.81,
        }
    }

    /// Cloud-free saturated Kopparapu et al. (2013) 1D radiative-convective preset (`RH = 1.0`,
    /// `cloud_lw = 0.0`, `g = 9.81`).
    pub fn clear_sky_saturated() -> Self {
        Self {
            relative_humidity: 1.0,
            cloud_lw_forcing_w_m2: 0.0,
            gravity_m_s2: 9.81,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.relative_humidity.is_finite() && (0.0..=1.0).contains(&self.relative_humidity)) {
            return Err(DeepTimeError::invalid_config(format!(
                "KopparapuOlrConfig.relative_humidity must lie in [0, 1], got {}",
                self.relative_humidity
            )));
        }
        if !(self.cloud_lw_forcing_w_m2.is_finite() && self.cloud_lw_forcing_w_m2 >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "KopparapuOlrConfig.cloud_lw_forcing_w_m2 must be finite and >= 0, got {}",
                self.cloud_lw_forcing_w_m2
            )));
        }
        if !(self.gravity_m_s2.is_finite() && self.gravity_m_s2 > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "KopparapuOlrConfig.gravity_m_s2 must be finite and > 0, got {}",
                self.gravity_m_s2
            )));
        }
        Ok(())
    }

    /// Evaluates `(OLR [W m^-2], dOLR/dT [W m^-2 K^-1])` against `table` at `(t_s_k, pco2_ppm)`
    /// with Kopparapu (2014) gravity column scaling (`pCO2_eff = pCO2 * g_ref / g`).
    pub fn evaluate(
        &self,
        table: &KopparapuOlrTable,
        t_s_k: f64,
        pco2_ppm: f64,
    ) -> DeepTimeResult<(f64, f64)> {
        self.validate()?;
        if !(pco2_ppm.is_finite() && pco2_ppm > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "Kopparapu OLR pco2_ppm must be finite and > 0, got {pco2_ppm}"
            )));
        }
        let pco2_bar = (pco2_ppm * 1e-6) * (table.reference_gravity_m_s2 / self.gravity_m_s2);
        let (olr_clear, slope_clear) =
            table.olr_and_slope(t_s_k, pco2_bar, self.relative_humidity)?;
        let g_scale =
            (self.gravity_m_s2 / table.reference_gravity_m_s2).powf(RUNAWAY_GRAVITY_EXPONENT);
        let olr = (olr_clear * g_scale - self.cloud_lw_forcing_w_m2).max(0.0);
        let slope = slope_clear * g_scale;
        Ok((olr, slope))
    }
}

/// Selectable OLR closure model for the 2D seasonal EBM and 1D zonal EBM.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum OlrModel {
    /// Earth-calibrated linear+log closure (`OlrClosure`: `A0 + B*(T - 273.15) - k*ln(p/p_ref)`).
    #[default]
    LinearLog,
    /// Kopparapu (2013/2014) 3D `(T_s, pCO2, H2O)` radiative-convective lookup table closure.
    Kopparapu(KopparapuOlrConfig),
}

impl OlrModel {
    /// Validates the selected OLR model configuration.
    pub fn validate(&self, linear: &OlrClosure) -> DeepTimeResult<()> {
        match self {
            Self::LinearLog => linear.validate(),
            Self::Kopparapu(cfg) => {
                cfg.validate()?;
                let _ = KopparapuOlrTable::cached_earthlike()?;
                Ok(())
            }
        }
    }

    /// Evaluates `(OLR [W m^-2], dOLR/dT [W m^-2 K^-1])` at `(t_s_k, pco2_ppm)`.
    ///
    /// D-04: rejects out-of-range temperatures or CO2 pressures explicitly.
    pub fn evaluate(
        &self,
        linear: &OlrClosure,
        table: Option<&KopparapuOlrTable>,
        t_s_k: f64,
        pco2_ppm: f64,
    ) -> DeepTimeResult<(f64, f64)> {
        if !(t_s_k.is_finite() && t_s_k > 0.0 && pco2_ppm.is_finite() && pco2_ppm > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "OLR query needs finite positive T_s ({t_s_k}) and pCO2 ({pco2_ppm})"
            )));
        }
        match self {
            Self::LinearLog => Ok((linear.olr(t_s_k, pco2_ppm), linear.b_w_m2_k)),
            Self::Kopparapu(cfg) => {
                let tbl = match table {
                    Some(t) => t,
                    None => KopparapuOlrTable::cached_earthlike()?,
                };
                cfg.evaluate(tbl, t_s_k, pco2_ppm)
            }
        }
    }

    /// Runaway greenhouse OLR ceiling (W m^-2) for phase classification.
    pub fn runaway_olr_max_w_m2(
        &self,
        linear: &OlrClosure,
        table: Option<&KopparapuOlrTable>,
        pco2_ppm: f64,
    ) -> DeepTimeResult<f64> {
        match self {
            Self::LinearLog => Ok(linear.olr_max_w_m2),
            Self::Kopparapu(cfg) => {
                cfg.validate()?;
                let tbl = match table {
                    Some(t) => t,
                    None => KopparapuOlrTable::cached_earthlike()?,
                };
                let lim = tbl.runaway_limit_w_m2(
                    pco2_ppm * 1e-6,
                    cfg.relative_humidity,
                    cfg.gravity_m_s2,
                )?;
                Ok((lim - cfg.cloud_lw_forcing_w_m2).max(0.0))
            }
        }
    }
}

/// Kopparapu et al. (2014, ApJ 787:L29, Table 1) planetary-mass-dependent habitable-zone
/// effective stellar flux `S_eff` boundary.
///
/// Published validity domain (D-04 validated): `t_eff_k in [2600, 7200]` K and
/// `planet_mass_earth in [0.1, 5.0]` M_Earth. Interpolates the runaway-greenhouse boundary in
/// `ln(M / M_Earth)` across the published 0.1, 1.0, and 5.0 M_Earth models.
pub fn kopparapu_2014_seff(
    boundary: HzBoundary,
    t_eff_k: f64,
    planet_mass_earth: f64,
) -> DeepTimeResult<f64> {
    if !(t_eff_k.is_finite() && (2600.0..=7200.0).contains(&t_eff_k)) {
        return Err(DeepTimeError::invalid_config(format!(
            "kopparapu_2014_seff: T_eff = {t_eff_k} K outside [2600, 7200] K"
        )));
    }
    if !(planet_mass_earth.is_finite() && (0.1..=5.0).contains(&planet_mass_earth)) {
        return Err(DeepTimeError::invalid_config(format!(
            "kopparapu_2014_seff: planet_mass_earth = {planet_mass_earth} outside [0.1, 5.0]"
        )));
    }
    let eval_poly = |c: [f64; 5]| -> f64 {
        let t = t_eff_k - 5780.0;
        c[0] + t * (c[1] + t * (c[2] + t * (c[3] + t * c[4])))
    };
    let val = match boundary {
        HzBoundary::RecentVenus => eval_poly([1.776, 2.136e-4, 2.533e-8, -1.332e-11, -3.097e-15]),
        HzBoundary::RunawayGreenhouse => {
            // Kopparapu et al. (2014) Table 1 for 0.1, 1.0, and 5.0 M_Earth.
            let s_01 = eval_poly([0.990, 1.209e-4, 1.404e-8, -7.418e-12, -1.713e-15]);
            let s_10 = eval_poly([1.107, 1.332e-4, 1.580e-8, -8.308e-12, -1.931e-15]);
            let s_50 = eval_poly([1.188, 1.433e-4, 1.707e-8, -8.968e-12, -2.084e-15]);
            let lm = planet_mass_earth.ln();
            if planet_mass_earth <= 1.0 {
                let w = (lm - 0.1f64.ln()) / (1.0f64.ln() - 0.1f64.ln());
                s_01 + w * (s_10 - s_01)
            } else {
                let w = lm / 5.0f64.ln();
                s_10 + w * (s_50 - s_10)
            }
        }
        HzBoundary::MoistGreenhouse => {
            // Kopparapu et al. (2013) Table 3 moist greenhouse inner limit.
            eval_poly([1.0140, 8.1774e-5, 1.7063e-9, -4.3241e-12, -6.6462e-16])
        }
        HzBoundary::MaximumGreenhouse => {
            eval_poly([0.356, 6.171e-5, 1.698e-9, -3.198e-12, -5.575e-16])
        }
        HzBoundary::EarlyMars => eval_poly([0.320, 5.547e-5, 1.526e-9, -2.874e-12, -5.011e-16]),
    };
    Ok(val)
}

fn check_strictly_ascending(name: &str, axis: &[f64], lo: f64, hi: f64) -> DeepTimeResult<()> {
    if axis.len() < 2 {
        return Err(DeepTimeError::catalog_validation(format!(
            "kopparapu OLR axis {name} needs at least 2 points"
        )));
    }
    if axis.iter().any(|v| !(v.is_finite() && *v > lo && *v < hi)) {
        return Err(DeepTimeError::catalog_validation(format!(
            "kopparapu OLR axis {name} has out-of-range or non-finite value"
        )));
    }
    if axis.windows(2).any(|w| w[1] <= w[0]) {
        return Err(DeepTimeError::catalog_validation(format!(
            "kopparapu OLR axis {name} must be strictly ascending"
        )));
    }
    Ok(())
}

/// Finds cell index `i` and fraction `f in [0, 1]` for a validated in-bounds query `x`.
#[inline]
fn bracket(axis: &[f64], x: f64) -> (usize, f64) {
    let n = axis.len();
    let i = match axis.binary_search_by(|v| v.total_cmp(&x)) {
        Ok(k) => k.min(n - 2),
        Err(k) => k.saturating_sub(1).min(n - 2),
    };
    let f = (x - axis[i]) / (axis[i + 1] - axis[i]);
    (i, f)
}
