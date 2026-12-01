// SPDX-License-Identifier: MPL-2.0
//! Analytic thin-plate (Winkler foundation) reference solutions for flexure tests.

use std::f64::consts::PI;

const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

/// Kelvin function `kei(x)` for `x >= 0` (Abramowitz & Stegun 9.9.10 and 9.9.12 ascending
/// series; `|kei(x)| < 1e-6` beyond `x = 20`, returned as 0 there).
pub fn kei(x: f64) -> f64 {
    if x == 0.0 {
        return -PI / 4.0;
    }
    if x > 20.0 {
        return 0.0;
    }
    let y = x * x / 4.0;
    let (mut ber, mut bei, mut tail) = (0.0, 0.0, 0.0);
    // psi(n) = -gamma + sum_{m < n} 1/m
    let mut psi = -EULER_GAMMA; // psi(1)
    let mut k = 0u32;
    let mut fact_even = 1.0f64; // (2k)!
    let mut ypow_even = 1.0f64; // y^(2k)
    loop {
        let sign = if k.is_multiple_of(2) { 1.0 } else { -1.0 };
        let n_odd = (2 * k + 1) as f64;
        let fact_odd = fact_even * n_odd; // (2k+1)!
        let ypow_odd = ypow_even * y; // y^(2k+1)
        // psi(2k+1) -> psi(2k+2)
        let psi_even_next = psi + 1.0 / n_odd;
        let t_ber = sign * ypow_even / (fact_even * fact_even);
        let t_bei = sign * ypow_odd / (fact_odd * fact_odd);
        ber += t_ber;
        bei += t_bei;
        tail += sign * psi_even_next * ypow_odd / (fact_odd * fact_odd);
        if k > 2 && t_ber.abs() < 1e-18 && t_bei.abs() < 1e-18 {
            break;
        }
        // advance to k + 1
        let n_even_next = (2 * k + 2) as f64;
        psi = psi_even_next + 1.0 / n_even_next; // psi(2k+3)
        fact_even = fact_odd * n_even_next;
        ypow_even = ypow_odd * y;
        k += 1;
        if k > 200 {
            break;
        }
    }
    -(x / 2.0).ln() * bei - PI / 4.0 * ber + tail
}

/// Deflection (m, positive down) at distance `r` of point load `p` (N) on a plate of rigidity
/// `d` over a Winkler foundation `k`: `w = -(P l^2 / (2 pi D)) kei(r / l)`, `l = (D/K)^(1/4)`.
pub fn point_load_deflection(p: f64, d: f64, k: f64, r: f64) -> f64 {
    let l = (d / k).powf(0.25);
    -(p * l * l / (2.0 * PI * d)) * kei(r / l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kei_matches_tabulated_values_and_normalization() {
        assert!((kei(0.0) + PI / 4.0).abs() < 1e-15);
        // A&S Table 9.12: kei(1) = -0.494995, kei(2) = -0.202400.
        assert!((kei(1.0) + 0.494_995).abs() < 2e-6, "kei(1) = {}", kei(1.0));
        assert!((kei(2.0) + 0.202_400).abs() < 2e-6, "kei(2) = {}", kei(2.0));
        // Integral of x kei(x) over (0, inf) is -1 (so a point load is fully compensated).
        let mut s = 0.0;
        let dx = 1e-3;
        let mut x = 0.5 * dx;
        while x < 20.0 {
            s += x * kei(x) * dx;
            x += dx;
        }
        assert!((s + 1.0).abs() < 1e-4, "integral = {s}");
    }
}
