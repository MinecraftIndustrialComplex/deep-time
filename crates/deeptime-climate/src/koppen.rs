// SPDX-License-Identifier: MPL-2.0
//! Koppen-Geiger classification from twelve monthly surface temperatures and precipitation
//! totals, transcribing Peel, Finlayson and McMahon (2007), Table 1.
//!
//! Note: spec 05 2.7.1 prints the arid threshold with the summer/winter offsets swapped and in
//! mixed units. Peel et al. define `P_th = 2 MAT` when >= 70 % of precipitation falls in winter,
//! `2 MAT + 28` when >= 70 % falls in summer, else `2 MAT + 14`, with `B` when
//! `MAP < 10 P_th` (MAT in C, MAP in mm); that published form is implemented here.

/// Koppen-Geiger class (30 land classes plus open water).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum KoppenClass {
    Af,
    Am,
    Aw,
    BWh,
    BWk,
    BSh,
    BSk,
    Csa,
    Csb,
    Csc,
    Cwa,
    Cwb,
    Cwc,
    Cfa,
    Cfb,
    Cfc,
    Dsa,
    Dsb,
    Dsc,
    Dsd,
    Dwa,
    Dwb,
    Dwc,
    Dwd,
    Dfa,
    Dfb,
    Dfc,
    Dfd,
    ET,
    EF,
    Ocean,
}

impl KoppenClass {
    /// Main group letter.
    pub fn group(self) -> char {
        use KoppenClass::*;
        match self {
            Af | Am | Aw => 'A',
            BWh | BWk | BSh | BSk => 'B',
            Csa | Csb | Csc | Cwa | Cwb | Cwc | Cfa | Cfb | Cfc => 'C',
            Dsa | Dsb | Dsc | Dsd | Dwa | Dwb | Dwc | Dwd | Dfa | Dfb | Dfc | Dfd => 'D',
            ET | EF => 'E',
            Ocean => 'O',
        }
    }
}

/// Classifies a land column. `t_c`: monthly mean surface temperature (C); `p_mm`: monthly
/// precipitation (mm); `summer[m]`: month `m` belongs to the local summer half-year.
pub fn classify(t_c: &[f64; 12], p_mm: &[f64; 12], summer: &[bool; 12]) -> KoppenClass {
    use KoppenClass::*;
    let t_ann = t_c.iter().sum::<f64>() / 12.0;
    let t_hot = t_c.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let t_cold = t_c.iter().cloned().fold(f64::INFINITY, f64::min);
    let p_ann: f64 = p_mm.iter().sum();
    let p_dry = p_mm.iter().cloned().fold(f64::INFINITY, f64::min);
    let (mut p_sum, mut p_sdry, mut p_swet) = (0.0, f64::INFINITY, f64::NEG_INFINITY);
    let (mut p_wdry, mut p_wwet) = (f64::INFINITY, f64::NEG_INFINITY);
    for m in 0..12 {
        if summer[m] {
            p_sum += p_mm[m];
            p_sdry = p_sdry.min(p_mm[m]);
            p_swet = p_swet.max(p_mm[m]);
        } else {
            p_wdry = p_wdry.min(p_mm[m]);
            p_wwet = p_wwet.max(p_mm[m]);
        }
    }
    let p_win = p_ann - p_sum;
    let p_th = if p_win >= 0.7 * p_ann {
        2.0 * t_ann
    } else if p_sum >= 0.7 * p_ann {
        2.0 * t_ann + 28.0
    } else {
        2.0 * t_ann + 14.0
    };
    // E first (polar climates are not arid by convention when T_hot < 10).
    if t_hot < 10.0 {
        return if t_hot > 0.0 { ET } else { EF };
    }
    if p_ann < 10.0 * p_th {
        let hot = t_ann >= 18.0;
        return match (p_ann < 5.0 * p_th, hot) {
            (true, true) => BWh,
            (true, false) => BWk,
            (false, true) => BSh,
            (false, false) => BSk,
        };
    }
    if t_cold >= 18.0 {
        return if p_dry >= 60.0 {
            Af
        } else if p_dry >= 100.0 - p_ann / 25.0 {
            Am
        } else {
            Aw
        };
    }
    let months_10 = t_c.iter().filter(|&&t| t >= 10.0).count();
    let second = if p_sdry < 40.0 && p_sdry < p_wwet / 3.0 {
        's'
    } else if p_wdry < p_swet / 10.0 {
        'w'
    } else {
        'f'
    };
    let third = if t_hot >= 22.0 {
        'a'
    } else if months_10 >= 4 {
        'b'
    } else if t_cold < -38.0 {
        'd'
    } else {
        'c'
    };
    if t_cold > 0.0 {
        // C group never takes 'd'.
        let third = if third == 'd' { 'c' } else { third };
        match (second, third) {
            ('s', 'a') => Csa,
            ('s', 'b') => Csb,
            ('s', _) => Csc,
            ('w', 'a') => Cwa,
            ('w', 'b') => Cwb,
            ('w', _) => Cwc,
            (_, 'a') => Cfa,
            (_, 'b') => Cfb,
            _ => Cfc,
        }
    } else {
        match (second, third) {
            ('s', 'a') => Dsa,
            ('s', 'b') => Dsb,
            ('s', 'c') => Dsc,
            ('s', _) => Dsd,
            ('w', 'a') => Dwa,
            ('w', 'b') => Dwb,
            ('w', 'c') => Dwc,
            ('w', _) => Dwd,
            (_, 'a') => Dfa,
            (_, 'b') => Dfb,
            (_, 'c') => Dfc,
            _ => Dfd,
        }
    }
}

/// Summer half-year mask for a column at `lat` when month 0 starts at the northern vernal
/// equinox (months 0..6 are the northern summer half).
pub fn summer_months(lat: f64) -> [bool; 12] {
    std::array::from_fn(|m| (m < 6) == (lat >= 0.0))
}
