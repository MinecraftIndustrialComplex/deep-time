// SPDX-License-Identifier: MPL-2.0
//! Sub-stepped implicit FastScape stream power with Yuan et al. (2019) deposition, nonlinear
//! hillslope creep (Roering, Kirchner and Dietrich 1999) and branching fluvial descriptors.
//!
//! ```text
//! dh/dt = U - K_f A^m S^n + (G / A) Q_s ,   Q_s,i = sum_upstream a (U - dh/dt)
//! ```
//!
//! Each implicit backward-Euler substep is `O(N)` over the receiver stack (Braun and Willett
//! 2013; Newton per node for `n != 1`), with the deposition term iterated Gauss-Seidel style
//! (Yuan et al. 2019). `FluvialSolver::advance` doubles the substep count until two successive
//! substep counts agree within `convergence_tol_m`, so the result converges to the ODE solution
//! and the same `K_f` gives the same landscape for any outer `dt` (the `dt`-halving invariance
//! gate). Exceeding `max_substeps` is an explicit error, never a silent acceptance.

use crate::grid::{HydroGrid, NO_CELL, kahan_sum};
use crate::routing::Drainage;
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode};
use serde::{Deserialize, Serialize};

/// Stream-power, deposition and hillslope parameters (physical constants plus the numerical
/// convergence tolerance and substep stability bound).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamPowerParams {
    /// Fluvial erodibility `K_f` (units `m^(1-2m) yr^-1` for `n = 1`, `A` in m^2).
    pub erodibility: f64,
    /// Drainage-area exponent `m`.
    pub area_exponent_m: f64,
    /// Slope exponent `n`.
    pub slope_exponent_n: f64,
    /// Yuan et al. deposition coefficient `G` (0 = detachment-limited).
    pub deposition_g: f64,
    /// Hillslope diffusivity `kappa` (m^2/yr).
    pub hillslope_kappa_m2_yr: f64,
    /// Critical hillslope gradient `S_c` of the nonlinear creep law.
    pub critical_slope: f64,
    /// Substep convergence tolerance on elevation (m).
    pub convergence_tol_m: f64,
    /// Numerical substep bound; non-convergence below it is an explicit error.
    pub max_substeps: u32,
}

impl StreamPowerParams {
    pub fn validate(&self) -> DeepTimeResult<()> {
        let mn = self.area_exponent_m / self.slope_exponent_n;
        if !(self.erodibility >= 0.0
            && self.slope_exponent_n > 0.0
            && self.area_exponent_m > 0.0
            && (0.35..=0.45).contains(&mn)
            && self.deposition_g >= 0.0
            && self.hillslope_kappa_m2_yr >= 0.0
            && self.critical_slope > 0.0
            && self.convergence_tol_m > 0.0
            && self.max_substeps >= 2)
        {
            return Err(DeepTimeError::invalid_config(format!(
                "invalid stream-power params (m/n must lie in [0.35, 0.45]): {self:?}"
            )));
        }
        Ok(())
    }
}

/// Per-cell fluvial setup for one accepted step.
#[derive(Clone, Copy, Debug)]
pub struct FluvialInputs<'a> {
    pub drainage: &'a Drainage,
    /// Base-level cells (ocean, lakes): heights held at `base_level_m`, sediment sinks.
    pub base: &'a [bool],
    /// Water surface of base-level cells (m).
    pub base_level_m: &'a [f64],
    /// Rock uplift rate (m/yr).
    pub uplift_m_yr: &'a [f64],
}

/// What one `advance` did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FluvialReport {
    pub substeps: u32,
    /// Final substep-doubling difference (m).
    pub convergence_error_m: f64,
    /// Sediment volume delivered to each base-level cell (m^3 of rock).
    pub sediment_to_sink_m3: Vec<f64>,
    /// Net eroded rock volume over land (m^3, uplift excluded).
    pub eroded_volume_m3: f64,
    /// Sediment flux leaving each cell to its receiver at the end (m^3/yr).
    pub sediment_flux_m3_yr: Vec<f64>,
}

/// Implicit FastScape + Yuan solver.
#[derive(Clone, Copy, Debug)]
pub struct FluvialSolver {
    pub params: StreamPowerParams,
}

impl FluvialSolver {
    pub fn new(params: StreamPowerParams) -> DeepTimeResult<Self> {
        params.validate()?;
        Ok(Self { params })
    }

    /// One backward-Euler substep of stream power with deposition (no hillslope).
    fn implicit_substep(
        &self,
        inputs: &FluvialInputs<'_>,
        h: &mut [f64],
        dt: f64,
        sink: &mut [f64],
        grid: &HydroGrid,
    ) -> DeepTimeResult<Vec<f64>> {
        let p = &self.params;
        let d = inputs.drainage;
        let n_cells = h.len();
        let h0 = h.to_vec();
        let mut qs = vec![0.0; n_cells];
        let mut next = h0.clone();
        let iterations = if p.deposition_g > 0.0 { 50 } else { 1 };
        let mut last_change = f64::INFINITY;
        for _ in 0..iterations {
            // Downstream sweep (receivers first).
            let mut prev = next.clone();
            for &c in &d.stack {
                let ci = c as usize;
                if inputs.base[ci] {
                    prev[ci] = inputs.base_level_m[ci];
                    continue;
                }
                let r = d.receiver[ci];
                let source = h0[ci]
                    + dt * inputs.uplift_m_yr[ci]
                    + if p.deposition_g > 0.0 {
                        dt * p.deposition_g * qs[ci] / d.drainage_area_m2[ci]
                    } else {
                        0.0
                    };
                if r == NO_CELL {
                    prev[ci] = source;
                    continue;
                }
                let hr = prev[r as usize];
                if source <= hr {
                    // Adverse or flat slope: no detachment.
                    prev[ci] = source;
                    continue;
                }
                let l = d.link_length_m[ci];
                let f = dt * p.erodibility * d.drainage_area_m2[ci].powf(p.area_exponent_m)
                    / l.powf(p.slope_exponent_n);
                prev[ci] = if p.slope_exponent_n == 1.0 {
                    (source + f * hr) / (1.0 + f)
                } else {
                    newton_node(source, hr, f, p.slope_exponent_n)?
                };
            }
            // Upstream accumulation of sediment flux (donors before receivers).
            let mut flux = vec![0.0; n_cells];
            for &c in d.stack.iter().rev() {
                let ci = c as usize;
                if inputs.base[ci] {
                    continue;
                }
                let erosion_rate = (h0[ci] + dt * inputs.uplift_m_yr[ci] - prev[ci]) / dt;
                flux[ci] += erosion_rate * grid.area_m2[ci];
                let r = d.receiver[ci];
                if r != NO_CELL {
                    flux[r as usize] += flux[ci];
                }
            }
            // Yuan: Q_s entering node i is the flux of its donors.
            let mut incoming = vec![0.0; n_cells];
            for (c, &fc) in flux.iter().enumerate() {
                let r = d.receiver[c];
                if r != NO_CELL && !inputs.base[c] {
                    incoming[r as usize] += fc.max(0.0);
                }
            }
            let change = prev
                .iter()
                .zip(&next)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            next = prev;
            qs = incoming;
            if p.deposition_g == 0.0 || change < p.convergence_tol_m * 1e-3 {
                last_change = change;
                break;
            }
            last_change = change;
        }
        if p.deposition_g > 0.0 && last_change >= p.convergence_tol_m * 1e-3 {
            return Err(DeepTimeError::new(
                ErrorCode::NumericalDivergence,
                format!("Yuan deposition iteration did not converge (change {last_change} m)"),
            ));
        }
        // Sediment into sinks and the outgoing flux.
        let mut out_flux = vec![0.0; n_cells];
        for &c in d.stack.iter().rev() {
            let ci = c as usize;
            if inputs.base[ci] {
                continue;
            }
            let erosion_rate = (h0[ci] + dt * inputs.uplift_m_yr[ci] - next[ci]) / dt;
            out_flux[ci] += erosion_rate * grid.area_m2[ci];
            let r = d.receiver[ci];
            if r != NO_CELL {
                if inputs.base[r as usize] {
                    sink[r as usize] += out_flux[ci] * dt;
                } else {
                    out_flux[r as usize] += out_flux[ci];
                }
            } else {
                sink[ci] += out_flux[ci] * dt;
            }
        }
        h.copy_from_slice(&next);
        Ok(out_flux)
    }

    /// Explicit conservative nonlinear creep over primal edges between non-base cells,
    /// sub-cycled at the explicit stability bound.
    fn hillslope(
        &self,
        grid: &HydroGrid,
        base: &[bool],
        h: &mut [f64],
        dt: f64,
    ) -> DeepTimeResult<()> {
        let p = &self.params;
        if p.hillslope_kappa_m2_yr == 0.0 {
            return Ok(());
        }
        let mut t = 0.0;
        while t < dt {
            let mut rate = vec![0.0; h.len()];
            let mut coef = vec![0.0; h.len()];
            for &(a, b, len, dist) in &grid.edges {
                let (ai, bi) = (a as usize, b as usize);
                if base[ai] || base[bi] {
                    continue;
                }
                let s = (h[bi] - h[ai]) / dist;
                let r = s / p.critical_slope;
                if r.abs() >= 1.0 {
                    return Err(DeepTimeError::new(
                        ErrorCode::NumericalDivergence,
                        format!(
                            "hillslope gradient {s} between cells {a} and {b} reached the \
                             critical slope {}",
                            p.critical_slope
                        ),
                    ));
                }
                let k_eff = p.hillslope_kappa_m2_yr / (1.0 - r * r);
                // Volume flux from b to a (m^3/yr).
                let q = k_eff * s * len;
                rate[ai] += q;
                rate[bi] -= q;
                let c = k_eff * len / dist;
                coef[ai] += c / grid.area_m2[ai];
                coef[bi] += c / grid.area_m2[bi];
            }
            let max_coef = coef.iter().copied().fold(0.0, f64::max);
            let stable = if max_coef > 0.0 {
                0.45 / max_coef
            } else {
                f64::INFINITY
            };
            let step = stable.min(dt - t);
            for (i, hi) in h.iter_mut().enumerate() {
                *hi += step * rate[i] / grid.area_m2[i];
            }
            t += step;
        }
        Ok(())
    }

    fn run(
        &self,
        grid: &HydroGrid,
        inputs: &FluvialInputs<'_>,
        h: &[f64],
        dt: f64,
        substeps: u32,
    ) -> DeepTimeResult<(Vec<f64>, Vec<f64>, Vec<f64>)> {
        let mut cur = h.to_vec();
        let mut sink = vec![0.0; h.len()];
        let sub = dt / substeps as f64;
        let mut flux = vec![0.0; h.len()];
        for _ in 0..substeps {
            flux = self.implicit_substep(inputs, &mut cur, sub, &mut sink, grid)?;
            self.hillslope(grid, inputs.base, &mut cur, sub)?;
        }
        Ok((cur, sink, flux))
    }

    /// Advances `h` by `dt_yr`, doubling substeps until converged.
    pub fn advance(
        &self,
        grid: &HydroGrid,
        inputs: &FluvialInputs<'_>,
        h: &mut [f64],
        dt_yr: f64,
    ) -> DeepTimeResult<FluvialReport> {
        grid.check_field("fluvial.h", h)?;
        grid.check_field("uplift_m_yr", inputs.uplift_m_yr)?;
        grid.check_field("base_level_m", inputs.base_level_m)?;
        if !(dt_yr.is_finite() && dt_yr > 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "fluvial dt must be > 0, got {dt_yr}"
            )));
        }
        // Backward Euler is first order, so `2 h_2k - h_k` (Richardson) is second order; accept
        // when two successive extrapolations agree within the tolerance.
        let mut k = 1u32;
        let (mut coarse, _, _) = self.run(grid, inputs, h, dt_yr, k)?;
        let mut prev_extrap: Option<Vec<f64>> = None;
        loop {
            let k2 = k * 2;
            if k2 > self.params.max_substeps {
                return Err(DeepTimeError::new(
                    ErrorCode::NumericalDivergence,
                    format!(
                        "fluvial substeps did not converge to {} m within {} substeps",
                        self.params.convergence_tol_m, self.params.max_substeps
                    ),
                ));
            }
            let (fine, sink, flux) = self.run(grid, inputs, h, dt_yr, k2)?;
            let extrap: Vec<f64> = fine
                .iter()
                .zip(&coarse)
                .enumerate()
                .map(|(i, (f, c))| if inputs.base[i] { *f } else { 2.0 * f - c })
                .collect();
            if let Some(pe) = &prev_extrap {
                let err = extrap
                    .iter()
                    .zip(pe)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f64::max);
                if err < self.params.convergence_tol_m {
                    let eroded = kahan_sum((0..h.len()).filter(|&i| !inputs.base[i]).map(|i| {
                        (h[i] + dt_yr * inputs.uplift_m_yr[i] - extrap[i]) * grid.area_m2[i]
                    }));
                    h.copy_from_slice(&extrap);
                    return Ok(FluvialReport {
                        substeps: k2,
                        convergence_error_m: err,
                        sediment_to_sink_m3: sink,
                        eroded_volume_m3: eroded,
                        sediment_flux_m3_yr: flux,
                    });
                }
            }
            prev_extrap = Some(extrap);
            coarse = fine;
            k = k2;
        }
    }

    /// A single uncorrected backward-Euler step (diagnostic; shows why sub-stepping matters).
    pub fn single_implicit_step(
        &self,
        grid: &HydroGrid,
        inputs: &FluvialInputs<'_>,
        h: &mut [f64],
        dt_yr: f64,
    ) -> DeepTimeResult<()> {
        let (next, _, _) = self.run(grid, inputs, h, dt_yr, 1)?;
        h.copy_from_slice(&next);
        Ok(())
    }
}

fn newton_node(source: f64, hr: f64, f: f64, n: f64) -> DeepTimeResult<f64> {
    // Solve x + f (x - hr)^n = source for x in (hr, source].
    let mut x = source;
    for _ in 0..60 {
        let d = (x - hr).max(0.0);
        let g = x + f * d.powf(n) - source;
        let dg = 1.0 + f * n * d.powf(n - 1.0);
        let nx = (x - g / dg).max(hr);
        if (nx - x).abs() <= 1e-12 * (1.0 + x.abs()) {
            return Ok(nx);
        }
        x = nx;
    }
    Err(DeepTimeError::new(
        ErrorCode::NumericalDivergence,
        "stream-power Newton iteration did not converge",
    ))
}

/// Downstream hydraulic geometry `w = a Q^b`, `d = c Q^f` (Leopold and Maddock 1953), `Q` in
/// m^3/s.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HydraulicGeometry {
    pub width_coeff: f64,
    pub width_exp: f64,
    pub depth_coeff: f64,
    pub depth_exp: f64,
}

impl HydraulicGeometry {
    pub fn width_m(&self, q_m3_s: f64) -> f64 {
        self.width_coeff * q_m3_s.max(0.0).powf(self.width_exp)
    }
    pub fn depth_m(&self, q_m3_s: f64) -> f64 {
        self.depth_coeff * q_m3_s.max(0.0).powf(self.depth_exp)
    }
}

/// Planform pattern of a reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelPattern {
    Straight,
    Meandering,
    Braided,
}

/// Delta at a river mouth.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeltaDescriptor {
    pub sediment_load_kg_s: f64,
    pub plain_area_m2: f64,
    pub mouths: u8,
    /// Avulsion node distance above the shoreline (backwater length `d / S`, m).
    #[serde(with = "crate::serde_nonfinite_f64")]
    pub avulsion_length_m: f64,
}

/// Alluvial fan at a canyon mouth (Bull 1964).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FanDescriptor {
    pub apex_cell: u32,
    pub area_m2: f64,
    pub slope: f64,
}

/// Branching fluvial landform descriptor of one channel cell.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FluvialDescriptor {
    pub cell: u32,
    pub discharge_m3_s: f64,
    pub width_m: f64,
    pub depth_m: f64,
    pub valley_slope: f64,
    pub pattern: ChannelPattern,
    pub sinuosity: f64,
    pub meander_wavelength_m: f64,
    pub braid_threads: u8,
    pub delta: Option<DeltaDescriptor>,
    pub fan: Option<FanDescriptor>,
}

/// Descriptor-derivation parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DescriptorParams {
    pub geometry: HydraulicGeometry,
    /// Smallest discharge that carries a channel descriptor (m^3/s).
    pub channel_min_discharge_m3_s: f64,
    /// Smallest discharge that develops free meanders (m^3/s).
    pub meander_min_discharge_m3_s: f64,
    /// Langbein-Leopold maximum meander angle `omega` (rad); sinuosity `1 / J0(omega)`.
    pub meander_max_angle_rad: f64,
    /// Upstream/downstream slope ratio marking a canyon mouth (fan apex).
    pub fan_slope_break: f64,
    /// Bulk density of delivered sediment (kg/m^3).
    pub sediment_density_kg_m3: f64,
}

const SECONDS_PER_YEAR: f64 = 365.25 * 86_400.0;
const SQ_MILE_M2: f64 = 2_589_988.110_336;

/// Bessel `J0` by its power series (|x| <= 2.4 in practice).
fn bessel_j0(x: f64) -> f64 {
    let q = -0.25 * x * x;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..40 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term.abs() < 1e-17 {
            break;
        }
    }
    sum
}

/// Derives branching river / delta / meander / braid / fan descriptors from routed discharge,
/// the surface and the sediment flux delivered to the sea.
pub fn fluvial_descriptors(
    grid: &HydroGrid,
    drainage: &Drainage,
    surface_m: &[f64],
    ocean: &[bool],
    sediment_flux_m3_yr: &[f64],
    params: &DescriptorParams,
) -> DeepTimeResult<Vec<FluvialDescriptor>> {
    grid.check_field("surface_m", surface_m)?;
    let j0 = bessel_j0(params.meander_max_angle_rad);
    if !(j0 > 0.0 && j0 <= 1.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "meander angle {} gives J0 = {j0}; sinuosity undefined",
            params.meander_max_angle_rad
        )));
    }
    let g = params.geometry;
    let slope_of = |c: usize| -> f64 {
        let r = drainage.receiver[c];
        if r == NO_CELL {
            return 0.0;
        }
        (surface_m[c] - drainage.water_surface_m[r as usize]).max(0.0) / drainage.link_length_m[c]
    };
    let mut out = Vec::new();
    for c in 0..grid.cell_count() {
        if ocean[c] || drainage.lake_of_cell[c] != NO_CELL {
            continue;
        }
        let q = drainage.discharge_m3_yr[c] / SECONDS_PER_YEAR;
        if q < params.channel_min_discharge_m3_s {
            continue;
        }
        let s = slope_of(c);
        let width = g.width_m(q);
        let depth = g.depth_m(q);
        let lw = 0.0125 * q.powf(-0.44);
        let pattern = if s > lw {
            ChannelPattern::Braided
        } else if q >= params.meander_min_discharge_m3_s {
            ChannelPattern::Meandering
        } else {
            ChannelPattern::Straight
        };
        let (sinuosity, wavelength, threads) = match pattern {
            ChannelPattern::Meandering => (1.0 / j0, 10.9 * width.powf(1.01), 1u8),
            ChannelPattern::Braided => {
                let t = (s / lw).sqrt().ceil().min(8.0) as u8;
                (1.0, 0.0, t.max(2))
            }
            ChannelPattern::Straight => (1.0, 0.0, 1u8),
        };
        let r = drainage.receiver[c];
        let delta = if r != NO_CELL && ocean[r as usize] {
            let qs =
                sediment_flux_m3_yr[c].max(0.0) * params.sediment_density_kg_m3 / SECONDS_PER_YEAR;
            if qs > 0.0 {
                let area = 10f64.powf(5.463 + 0.932 * qs.log10());
                let front = std::f64::consts::PI * (2.0 * area / std::f64::consts::PI).sqrt();
                let mouths = (1..=8u8)
                    .rev()
                    .find(|&m| 2.0 * m as f64 * g.width_m(q / m as f64) <= front)
                    .unwrap_or(1);
                Some(DeltaDescriptor {
                    sediment_load_kg_s: qs,
                    plain_area_m2: area,
                    mouths,
                    avulsion_length_m: if s > 0.0 { depth / s } else { f64::INFINITY },
                })
            } else {
                None
            }
        } else {
            None
        };
        let fan = if r != NO_CELL && !ocean[r as usize] {
            let sr = slope_of(r as usize);
            if s > 0.0 && sr > 0.0 && s / sr >= params.fan_slope_break {
                let ad_mi2 = drainage.drainage_area_m2[c] / SQ_MILE_M2;
                Some(FanDescriptor {
                    apex_cell: r,
                    area_m2: 1.3 * ad_mi2.powf(0.88) * SQ_MILE_M2,
                    slope: 0.022 * ad_mi2.powf(-0.32),
                })
            } else {
                None
            }
        } else {
            None
        };
        out.push(FluvialDescriptor {
            cell: c as u32,
            discharge_m3_s: q,
            width_m: width,
            depth_m: depth,
            valley_slope: s,
            pattern,
            sinuosity,
            meander_wavelength_m: wavelength,
            braid_threads: threads,
            delta,
            fan,
        });
    }
    Ok(out)
}
