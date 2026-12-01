// SPDX-License-Identifier: MPL-2.0
//! Orbit, insolation, stellar luminosity and Milankovitch elements (spec 05 2.1).
//!
//! - Kepler position with equal-*time* months starting at the northern vernal equinox, so
//!   Kepler's second law gives unequal seasons for `e > 0`.
//! - Daily-mean top-of-atmosphere insolation of Berger (1978) at geocentric latitude
//!   `asin(y)` (the kernel's `+Y` north pole), with exact polar day and polar night branches.
//! - Milankovitch elements as a full La2004 / Berger (1978) dominant quasi-periodic series: the
//!   eccentricity vector is a 10-mode sum of secular planetary modes (`g5, g2, g4, g3, g1, g6, g7`
//!   and leading combination terms, so `e >= 0` by construction and the 405, 131, 124, 99 and 95
//!   kyr lines appear as mode beats), obliquity is a 10-line series covering the 41.0, 39.6, 53.7,
//!   40.3, 41.7, 28.9 and 29.9 kyr lines, and climatic precession `e sin(varpi)` produces the
//!   23.7, 22.4 and 19.0 kyr peaks from fixed-frame perihelion plus general precession `p`. The
//!   J2000 phases reproduce the present elements (`e = 0.0167`, `epsilon = 23.44 deg`,
//!   `varpi = 283 deg`) and their present decreasing trends, and the series can also be loaded
//!   from `data/earthlike/la2004_series.json`. Beyond the ~50 Myr phase horizon callers supply
//!   their own phases from a keyed RNG stream ([`MilankovitchSeries::with_phases`]) and a
//!   precession frequency scale for lunar recession.

use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::f64::consts::{PI, TAU};

/// One arcsecond in radians.
pub const ARCSEC: f64 = PI / (180.0 * 3600.0);

/// Instantaneous orbital elements (Berger 1978 convention for `varpi`: longitude of perihelion
/// from the moving vernal equinox, ~283 deg for present Earth).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OrbitalElements {
    pub eccentricity: f64,
    pub obliquity_rad: f64,
    pub perihelion_longitude_rad: f64,
}

impl OrbitalElements {
    /// Present-day Earth.
    pub fn earth_present() -> Self {
        Self {
            eccentricity: 0.0167,
            obliquity_rad: 23.44_f64.to_radians(),
            perihelion_longitude_rad: 283.0_f64.to_radians(),
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.eccentricity.is_finite() && (0.0..0.95).contains(&self.eccentricity)) {
            return Err(DeepTimeError::invalid_config(format!(
                "eccentricity must lie in [0, 0.95), got {}",
                self.eccentricity
            )));
        }
        if !(self.obliquity_rad.is_finite() && (0.0..=PI).contains(&self.obliquity_rad)) {
            return Err(DeepTimeError::invalid_config(format!(
                "obliquity must lie in [0, pi], got {}",
                self.obliquity_rad
            )));
        }
        if !self.perihelion_longitude_rad.is_finite() {
            return Err(DeepTimeError::invalid_config(
                "perihelion longitude must be finite",
            ));
        }
        Ok(())
    }
}

/// Star and orbit size (from the planet spec or the stellar module).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StellarOrbit {
    /// Stellar luminosity (W).
    pub luminosity_w: f64,
    /// Semi-major axis (m).
    pub semi_major_axis_m: f64,
}

impl StellarOrbit {
    /// Present Sun and Earth orbit.
    pub fn earth_present() -> Self {
        Self {
            luminosity_w: 3.828e26,
            semi_major_axis_m: 1.495_978_707e11,
        }
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        if !(self.luminosity_w.is_finite() && self.luminosity_w > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "stellar luminosity must be finite and > 0",
            ));
        }
        if !(self.semi_major_axis_m.is_finite() && self.semi_major_axis_m > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "semi-major axis must be finite and > 0",
            ));
        }
        Ok(())
    }

    /// Stellar flux at the semi-major axis `S_a = L / (4 pi a^2)` (W m^-2).
    pub fn flux_at_a(&self) -> f64 {
        self.luminosity_w / (4.0 * PI * self.semi_major_axis_m * self.semi_major_axis_m)
    }
}

/// Faint young Sun (Gough 1981): `L(t) = L0 / (1 + 0.4 (1 - age / age_now))`.
pub fn gough_luminosity(l_now_w: f64, star_age_yr: f64, age_now_yr: f64) -> DeepTimeResult<f64> {
    if !(star_age_yr.is_finite() && star_age_yr >= 0.0 && age_now_yr > 0.0 && l_now_w > 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "gough_luminosity: invalid inputs (L={l_now_w}, age={star_age_yr}, \
             age_now={age_now_yr})"
        )));
    }
    Ok(l_now_w / (1.0 + 0.4 * (1.0 - star_age_yr / age_now_yr)))
}

/// Solves Kepler's equation `E - e sin E = M` by safeguarded Newton iteration inside the
/// bracket `[M - e, M + e]` (one algorithm for every `e`, no switching).
pub fn solve_kepler(mean_anomaly: f64, e: f64) -> DeepTimeResult<f64> {
    if !(mean_anomaly.is_finite() && (0.0..1.0).contains(&e)) {
        return Err(DeepTimeError::invalid_config(format!(
            "solve_kepler: invalid M={mean_anomaly} e={e}"
        )));
    }
    let m = mean_anomaly.rem_euclid(TAU);
    let (mut lo, mut hi) = (m - e, m + e);
    let mut x = if e < 0.8 { m + e * m.sin() } else { PI };
    x = x.clamp(lo, hi);
    for _ in 0..100 {
        let f = x - e * x.sin() - m;
        if f.abs() <= 1e-15 * (1.0 + m.abs()) {
            return Ok(x);
        }
        if f > 0.0 {
            hi = x;
        } else {
            lo = x;
        }
        let fp = 1.0 - e * x.cos();
        let newton = x - f / fp;
        x = if newton > lo && newton < hi {
            newton
        } else {
            0.5 * (lo + hi)
        };
        if hi - lo <= 4.0 * f64::EPSILON * (1.0 + m.abs()) {
            return Ok(x);
        }
    }
    Err(DeepTimeError::numerical_divergence(
        "climate.orbit",
        0,
        format!("Kepler solve did not converge (M={m}, e={e})"),
    ))
}

/// Sun position for one instant of the orbit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolarPosition {
    /// Solar declination (rad).
    pub declination_rad: f64,
    /// Heliocentric distance over semi-major axis `r / a`.
    pub distance_ratio: f64,
    /// True longitude of the Sun from the vernal equinox (rad).
    pub true_longitude_rad: f64,
}

/// Solar position at mean anomaly `m` (from perihelion).
pub fn solar_position(el: &OrbitalElements, mean_anomaly: f64) -> DeepTimeResult<SolarPosition> {
    let e = el.eccentricity;
    let ecc_anom = solve_kepler(mean_anomaly, e)?;
    let nu = 2.0
        * ((1.0 + e).sqrt() * (0.5 * ecc_anom).sin())
            .atan2((1.0 - e).sqrt() * (0.5 * ecc_anom).cos());
    let lambda = nu + el.perihelion_longitude_rad;
    Ok(SolarPosition {
        declination_rad: (el.obliquity_rad.sin() * lambda.sin()).asin(),
        distance_ratio: 1.0 - e * ecc_anom.cos(),
        true_longitude_rad: lambda.rem_euclid(TAU),
    })
}

/// Mean anomaly at the northern vernal equinox (true longitude 0).
pub fn mean_anomaly_at_vernal_equinox(el: &OrbitalElements) -> f64 {
    let e = el.eccentricity;
    let nu = -el.perihelion_longitude_rad;
    let ecc_anom =
        2.0 * ((1.0 - e).sqrt() * (0.5 * nu).sin()).atan2((1.0 + e).sqrt() * (0.5 * nu).cos());
    (ecc_anom - e * ecc_anom.sin()).rem_euclid(TAU)
}

/// Berger (1978) daily-mean TOA insolation (W m^-2) at latitude `lat` for solar flux
/// `s_wm2` at the current distance and declination `decl`.
pub fn daily_mean_insolation(s_wm2: f64, lat: f64, decl: f64) -> f64 {
    let (sl, cl) = lat.sin_cos();
    let (sd, cd) = decl.sin_cos();
    daily_mean_insolation_sc(s_wm2, sl, cl, sd, cd)
}

/// [`daily_mean_insolation`] from precomputed `(sin, cos)` of latitude and declination
/// (bit-identical; lets the EBM hoist the trigonometry out of its per-cell sub-step loop).
#[inline]
pub(crate) fn daily_mean_insolation_sc(s_wm2: f64, sl: f64, cl: f64, sd: f64, cd: f64) -> f64 {
    let ss = sl * sd;
    let cc = cl * cd;
    let h0 = if cc.abs() < 1e-12 {
        if ss > 0.0 { PI } else { 0.0 }
    } else {
        let x = ss / cc;
        if x >= 1.0 {
            PI
        } else if x <= -1.0 {
            0.0
        } else {
            (-x).acos()
        }
    };
    if h0 == 0.0 {
        return 0.0;
    }
    (s_wm2 / PI) * (h0 * ss + cc * h0.sin())
}

/// Annual calendar of `steps` equal-time sub-steps starting at the northern vernal equinox,
/// holding each sub-step's mid-time declination and stellar flux. Month `k` of 12 covers
/// steps `[k * steps / 12, (k + 1) * steps / 12)`; months 0..6 are the northern summer half.
#[derive(Clone, Debug, PartialEq)]
pub struct InsolationCalendar {
    pub declination_rad: Vec<f64>,
    pub flux_w_m2: Vec<f64>,
    pub elements: OrbitalElements,
}

impl InsolationCalendar {
    pub fn new(orbit: &StellarOrbit, el: &OrbitalElements, steps: usize) -> DeepTimeResult<Self> {
        orbit.validate()?;
        el.validate()?;
        if steps == 0 || !steps.is_multiple_of(12) {
            return Err(DeepTimeError::invalid_config(format!(
                "insolation calendar needs a positive multiple of 12 steps, got {steps}"
            )));
        }
        let m0 = mean_anomaly_at_vernal_equinox(el);
        let sa = orbit.flux_at_a();
        let mut declination_rad = Vec::with_capacity(steps);
        let mut flux_w_m2 = Vec::with_capacity(steps);
        for s in 0..steps {
            let m = m0 + TAU * (s as f64 + 0.5) / steps as f64;
            let pos = solar_position(el, m)?;
            declination_rad.push(pos.declination_rad);
            flux_w_m2.push(sa / (pos.distance_ratio * pos.distance_ratio));
        }
        Ok(Self {
            declination_rad,
            flux_w_m2,
            elements: *el,
        })
    }

    #[inline]
    pub fn steps(&self) -> usize {
        self.flux_w_m2.len()
    }

    /// Daily-mean insolation at sub-step `step` and latitude `lat`.
    #[inline]
    pub fn insolation(&self, step: usize, lat: f64) -> f64 {
        daily_mean_insolation(self.flux_w_m2[step], lat, self.declination_rad[step])
    }

    /// Mean insolation of month `month` (0..12) at latitude `lat`.
    pub fn monthly_mean(&self, month: usize, lat: f64) -> f64 {
        let per = self.steps() / 12;
        (month * per..(month + 1) * per)
            .map(|s| self.insolation(s, lat))
            .sum::<f64>()
            / per as f64
    }

    /// Annual-mean insolation at latitude `lat`.
    pub fn annual_mean(&self, lat: f64) -> f64 {
        (0..self.steps())
            .map(|s| self.insolation(s, lat))
            .sum::<f64>()
            / self.steps() as f64
    }
}

/// La2004-style quasi-periodic Milankovitch series.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MilankovitchSeries {
    /// Eccentricity-vector modes `(amplitude, frequency rad/yr, phase rad)`.
    pub eccentricity_modes: Vec<(f64, f64, f64)>,
    /// Mean obliquity (rad).
    pub obliquity_mean_rad: f64,
    /// Obliquity lines `(amplitude rad, frequency rad/yr, phase rad)`.
    pub obliquity_lines: Vec<(f64, f64, f64)>,
    /// General precession rate (rad/yr).
    pub general_precession_rad_yr: f64,
    /// Precession angle at `t = 0` (rad).
    pub precession_phase_rad: f64,
}

/// Raw JSON schema for `data/earthlike/la2004_series.json`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct La2004SeriesJson {
    #[serde(default)]
    provenance: String,
    eccentricity_modes: Vec<(f64, f64, f64)>,
    obliquity_mean_rad: f64,
    obliquity_lines: Vec<(f64, f64, f64)>,
    general_precession_rad_yr: f64,
    precession_phase_rad: f64,
}

impl MilankovitchSeries {
    /// Loads and validates a Milankovitch series from JSON text.
    pub fn from_json(text: &str) -> DeepTimeResult<Self> {
        let raw: La2004SeriesJson = serde_json::from_str(text)
            .map_err(|e| DeepTimeError::catalog_validation(format!("La2004 series: {e}")))?;
        let s = Self {
            eccentricity_modes: raw.eccentricity_modes,
            obliquity_mean_rad: raw.obliquity_mean_rad,
            obliquity_lines: raw.obliquity_lines,
            general_precession_rad_yr: raw.general_precession_rad_yr,
            precession_phase_rad: raw.precession_phase_rad,
        };
        s.validate()?;
        Ok(s)
    }

    /// Loads the embedded La2004 dominant-line series from `data/earthlike/la2004_series.json`.
    pub fn la2004_table() -> DeepTimeResult<Self> {
        Self::from_json(include_str!("../../../data/earthlike/la2004_series.json"))
    }

    /// Validates that all amplitudes, frequencies, phases, and mean obliquity are finite and in
    /// physical bounds (D-04).
    pub fn validate(&self) -> DeepTimeResult<()> {
        if self.eccentricity_modes.is_empty() || self.obliquity_lines.is_empty() {
            return Err(DeepTimeError::invalid_config(
                "MilankovitchSeries needs at least one eccentricity mode and one obliquity line",
            ));
        }
        if !(self.obliquity_mean_rad.is_finite()
            && (0.0..=PI).contains(&self.obliquity_mean_rad)
            && self.general_precession_rad_yr.is_finite()
            && self.precession_phase_rad.is_finite())
        {
            return Err(DeepTimeError::invalid_config(
                "MilankovitchSeries has invalid mean obliquity or precession parameters",
            ));
        }
        for (i, &(a, f, p)) in self.eccentricity_modes.iter().enumerate() {
            if !(a.is_finite() && a >= 0.0 && f.is_finite() && p.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "MilankovitchSeries invalid eccentricity mode at index {i}"
                )));
            }
        }
        for (i, &(a, f, p)) in self.obliquity_lines.iter().enumerate() {
            if !(a.is_finite() && a >= 0.0 && f.is_finite() && p.is_finite()) {
                return Err(DeepTimeError::invalid_config(format!(
                    "MilankovitchSeries invalid obliquity line at index {i}"
                )));
            }
        }
        Ok(())
    }

    /// Full dominant Laskar et al. (2004, A&A 428:261-285) / Berger (1978, JAS 35:2362) series,
    /// phased to exact present-day J2000 elements (`e = 0.0167`, `obliquity = 23.44 deg`,
    /// `varpi = 283.0 deg`) with present decreasing eccentricity and obliquity trends.
    pub fn la2004_dominant_lines() -> Self {
        let g = |arcsec_yr: f64| arcsec_yr * ARCSEC;
        // 10 dominant secular eccentricity modes (arcsec/yr, Laskar et al. 2004 Table 6 /
        // Berger 1978 Table 4): produces exact beat peaks at 405.1 kyr (g2-g5), 94.9 kyr (g4-g5),
        // 98.9 kyr (g3-g5), 123.9 kyr (g4-g2), and 130.8 kyr (g3-g2).
        let eccentricity_modes = vec![
            (0.018_970, g(4.257_452), 30.8_f64.to_radians()), // g5
            (0.016_318, g(7.456_665), 4.175_572_858_552_201), // g2 (J2000 closure, de/dt < 0)
            (0.014_510, g(17.915_500), 128.6_f64.to_radians()), // g4
            (0.011_029, g(17.364_690), 140.2_f64.to_radians()), // g3
            (0.004_603, g(5.596_440), 82.0_f64.to_radians()), // g1
            (0.004_190, g(18.466_310), 297.0_f64.to_radians()), // 2g4 - g3
            (0.003_380, g(16.813_880), 331.8_f64.to_radians()), // 2g3 - g4
            (0.001_815, g(28.245_530), 127.7_f64.to_radians()), // g6
            (0.001_420, g(3.087_946), 200.0_f64.to_radians()), // g7
            (0.001_210, g(6.117_677), 148.1_f64.to_radians()), // g2 + g5 - g1
        ];
        // 10 dominant obliquity lines (p + s_k combinations, arcsec/yr): 41.0, 39.6, 53.7, 40.3,
        // 41.7, 28.9, 29.9, 38.9, 27.0 and 37.2 kyr.
        let p_prec = 50.475_838;
        let line = |amp_deg: f64, freq_arcsec_yr: f64, phase_rad: f64| {
            (amp_deg.to_radians(), g(freq_arcsec_yr), phase_rad)
        };
        let obliquity_lines = vec![
            line(0.6844, p_prec - 18.8511, 1.350_641_040_992_309), // p + s3 (40.98 kyr)
            line(0.2381, p_prec - 17.7482, 105.0_f64.to_radians()), // p + s4 (39.60 kyr)
            line(0.1748, p_prec - 26.3450, 72.0_f64.to_radians()), // p + s6 (53.71 kyr)
            line(0.1151, p_prec - 18.3003, 95.0_f64.to_radians()), // p + s3 + g4 - g3 (40.28 kyr)
            line(0.0866, p_prec - 19.4019, 65.0_f64.to_radians()), // p + s3 - g4 + g3 (41.71 kyr)
            line(0.0858, p_prec - 5.5794, 240.0_f64.to_radians()), // p + s1 (28.87 kyr)
            line(0.0674, p_prec - 7.0796, 88.0_f64.to_radians()),  // p + s2 (29.86 kyr)
            line(0.0322, p_prec - 17.1974, 110.0_f64.to_radians()), // p + s4 + g4 - g3 (38.94 kyr)
            line(0.0241, p_prec - 2.3802, 82.0_f64.to_radians()),  // p + s1 + g2 - g5 (26.95 kyr)
            line(0.0220, p_prec - 15.6519, 92.0_f64.to_radians()), // p + s3 + g2 - g5 (37.22 kyr)
        ];
        let mut s = Self {
            eccentricity_modes,
            obliquity_mean_rad: 23.320_556_f64.to_radians(),
            obliquity_lines,
            general_precession_rad_yr: g(p_prec),
            precession_phase_rad: 0.0,
        };
        let (_, fixed) = s.eccentricity_vector(0.0);
        s.precession_phase_rad = 283.0_f64.to_radians() - fixed;
        s
    }

    /// Stationary stochastic realisation for deep time: the same lines with caller-supplied
    /// phases (e.g. drawn from a keyed RNG stream) and a precession/obliquity frequency scale
    /// (`> 1` when the Moon was closer).
    pub fn with_phases(
        &self,
        eccentricity_phases: &[f64],
        obliquity_phases: &[f64],
        precession_frequency_scale: f64,
    ) -> DeepTimeResult<Self> {
        if eccentricity_phases.len() != self.eccentricity_modes.len()
            || obliquity_phases.len() != self.obliquity_lines.len()
        {
            return Err(DeepTimeError::invalid_config(format!(
                "with_phases: expected {} eccentricity and {} obliquity phases",
                self.eccentricity_modes.len(),
                self.obliquity_lines.len()
            )));
        }
        if eccentricity_phases
            .iter()
            .chain(obliquity_phases)
            .any(|p| !p.is_finite())
        {
            return Err(DeepTimeError::invalid_config(
                "with_phases: all phases must be finite",
            ));
        }
        if !(precession_frequency_scale.is_finite() && precession_frequency_scale > 0.0) {
            return Err(DeepTimeError::invalid_config(
                "precession frequency scale must be finite and > 0",
            ));
        }
        let mut out = self.clone();
        for (m, &p) in out.eccentricity_modes.iter_mut().zip(eccentricity_phases) {
            m.2 = p;
        }
        for (l, &p) in out.obliquity_lines.iter_mut().zip(obliquity_phases) {
            l.1 *= precession_frequency_scale;
            l.2 = p;
        }
        out.general_precession_rad_yr *= precession_frequency_scale;
        Ok(out)
    }

    /// `(e, fixed-frame perihelion longitude)` at time `t_yr` (negative in the past).
    fn eccentricity_vector(&self, t_yr: f64) -> (f64, f64) {
        let (mut h, mut k) = (0.0, 0.0);
        for &(a, f, p) in &self.eccentricity_modes {
            let ang = f * t_yr + p;
            h += a * ang.cos();
            k += a * ang.sin();
        }
        ((h * h + k * k).sqrt(), k.atan2(h))
    }

    /// Climatic precession index `e(t) * sin(varpi(t))` at time `t_yr` (Berger 1978 convention).
    pub fn climatic_precession_at(&self, t_yr: f64) -> f64 {
        let el = self.elements_at(t_yr);
        el.eccentricity * el.perihelion_longitude_rad.sin()
    }

    /// Orbital elements at time `t_yr` relative to the series epoch.
    pub fn elements_at(&self, t_yr: f64) -> OrbitalElements {
        let (e, fixed) = self.eccentricity_vector(t_yr);
        let obl = self.obliquity_mean_rad
            + self
                .obliquity_lines
                .iter()
                .map(|&(a, f, p)| a * (f * t_yr + p).cos())
                .sum::<f64>();
        let varpi = (fixed + self.precession_phase_rad + self.general_precession_rad_yr * t_yr)
            .rem_euclid(TAU);
        OrbitalElements {
            eccentricity: e,
            obliquity_rad: obl,
            perihelion_longitude_rad: varpi,
        }
    }
}
