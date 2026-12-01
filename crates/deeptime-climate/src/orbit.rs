// SPDX-License-Identifier: MPL-2.0
//! Orbit, insolation, stellar luminosity and Milankovitch elements (spec 05 2.1).
//!
//! - Kepler position with equal-*time* months starting at the northern vernal equinox, so
//!   Kepler's second law gives unequal seasons for `e > 0`.
//! - Daily-mean top-of-atmosphere insolation of Berger (1978) at geocentric latitude
//!   `asin(y)` (the kernel's `+Y` north pole), with exact polar day and polar night branches.
//! - Milankovitch elements as a La2004-style quasi-periodic series: the eccentricity vector is
//!   a sum of secular modes `g_k` (so `e >= 0` by construction and the 405, 124, 95 and 99 kyr
//!   lines appear as mode beats), obliquity a sum of the 41.0, 39.7, 53.6 and 40.4 kyr lines,
//!   and climatic precession follows the fixed-frame perihelion plus general precession. The
//!   phases reproduce the present elements (`e = 0.0167`, `epsilon = 23.44 deg`,
//!   `varpi = 283 deg`). Beyond the ~50 Myr phase horizon callers supply their own phases from a
//!   keyed RNG stream ([`MilankovitchSeries::with_phases`]) and a precession frequency scale for
//!   lunar recession; the amplitudes are approximate dominant lines (`needs-doi-check`).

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

impl MilankovitchSeries {
    /// Dominant La2004 / Berger (1978) lines, phased to the present elements at `t = 0`.
    pub fn la2004_dominant_lines() -> Self {
        let g = |arcsec_yr: f64| arcsec_yr * ARCSEC;
        // Secular modes g5, g2, g4, g3, g1 (arcsec/yr) and approximate amplitudes.
        let eccentricity_modes = vec![
            (0.0189, g(4.257_452), 0.0),
            (0.0163, g(7.452_000), 3.282_938_881_096_922_7),
            (0.0145, g(17.916_000), 1.0),
            (0.0110, g(17.368_000), 2.0),
            (0.0046, g(5.590_000), 4.0),
        ];
        // Obliquity lines: amplitude (deg) and period (kyr).
        let line = |amp_deg: f64, period_kyr: f64, phase: f64| {
            (amp_deg.to_radians(), TAU / (period_kyr * 1e3), phase)
        };
        let obliquity_lines = vec![
            line(0.684, 41.0, 1.394_445_070_175_412_3),
            line(0.238, 39.7, 0.5 * PI),
            line(0.175, 53.6, 0.5 * PI),
            line(0.115, 40.4, 0.5 * PI),
        ];
        let mut s = Self {
            eccentricity_modes,
            obliquity_mean_rad: 23.32_f64.to_radians(),
            obliquity_lines,
            general_precession_rad_yr: g(50.475_838),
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
