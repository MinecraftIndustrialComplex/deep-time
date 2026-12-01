// SPDX-License-Identifier: MPL-2.0
//! Single freshwater owner and flotation-corrected glacio-eustatic sea level.
//!
//! `FreshwaterInventory` is the ONLY writer of the planet's freshwater reservoirs (ocean liquid,
//! grounded ice, floating ice, snow, lakes, soil water). Every exchange is an explicit
//! `transfer`, so the total is conserved to rounding and `closure_error_rel` reports it.
//!
//! `solve_sea_level` is a pure function of a frozen `SeaLevelBaseline`: the baseline stores the
//! bed elevation with its ocean-water and ice loads removed (`unloaded_bed_m`, local Airy with
//! the mantle density), so every trial sea level re-applies the full trial load to the same
//! frozen bed and nothing is ever loaded twice. Per cell, the column load at trial level `S` is
//!
//! ```text
//! L_i(S) = max( rho_i H_i , k (S - bu_i) )   for ocean-connected cells, k = rho_w / (1 - rho_w / rho_m)
//! L_i    = rho_i H_i                          otherwise
//! ```
//!
//! and the liquid ocean water held by the cell is `L_i - rho_i H_i = k [S - z*_i]_+` with the
//! flotation threshold `z*_i = bu_i + (1 - rho_w / rho_m) rho_i H_i / rho_w`. Grounded marine ice
//! therefore holds exactly zero ocean water and contributes to sea level only through its mass
//! above flotation; the grounded-to-floating transition is continuous. A cell joins the ocean
//! when the minimax spill path from the ocean seeds over `z*` lies below `S`, so grounded ice
//! dams and sills isolate basins until the sea tops them. The liquid ocean mass is then a
//! monotone piecewise-linear function of `S` whose root is found exactly by bracketing the
//! sorted spill levels.

use crate::grid::{HydroGrid, kahan_sum};
use crate::routing::priority_flood_from_seeds;
use deeptime_model::{DeepTimeError, DeepTimeResult, ErrorCode};
use serde::{Deserialize, Serialize};

/// Densities of the water/ice/mantle system (kg/m^3), supplied by the planet preset.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaterDensities {
    pub water_kg_m3: f64,
    pub ice_kg_m3: f64,
    pub mantle_kg_m3: f64,
}

impl WaterDensities {
    pub fn new(water_kg_m3: f64, ice_kg_m3: f64, mantle_kg_m3: f64) -> DeepTimeResult<Self> {
        let d = Self {
            water_kg_m3,
            ice_kg_m3,
            mantle_kg_m3,
        };
        d.validate()?;
        Ok(d)
    }

    pub fn validate(&self) -> DeepTimeResult<()> {
        let ok = [self.water_kg_m3, self.ice_kg_m3, self.mantle_kg_m3]
            .iter()
            .all(|x| x.is_finite() && *x > 0.0);
        if !ok || self.ice_kg_m3 >= self.water_kg_m3 || self.water_kg_m3 >= self.mantle_kg_m3 {
            return Err(DeepTimeError::invalid_config(format!(
                "water densities must satisfy 0 < rho_ice < rho_water < rho_mantle, got {self:?}"
            )));
        }
        Ok(())
    }

    /// `rho_w / rho_m`.
    #[inline]
    pub fn water_mantle_ratio(&self) -> f64 {
        self.water_kg_m3 / self.mantle_kg_m3
    }

    /// Column-load slope of a floating/ocean cell: `rho_w / (1 - rho_w / rho_m)` (kg/m^3).
    #[inline]
    pub fn ocean_load_slope(&self) -> f64 {
        self.water_kg_m3 / (1.0 - self.water_mantle_ratio())
    }
}

/// One freshwater reservoir.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reservoir {
    Ocean,
    GroundedIce,
    FloatingIce,
    Snow,
    Lake,
    Soil,
}

/// The planet's single freshwater inventory (kg), plus the mass-free steric ocean volume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FreshwaterInventory {
    pub ocean_mass_kg: f64,
    pub grounded_ice_mass_kg: f64,
    pub floating_ice_mass_kg: f64,
    pub snow_mass_kg: f64,
    pub lake_mass_kg: f64,
    pub soil_mass_kg: f64,
    /// Thermal-expansion volume of the ocean (m^3); carries no mass and no load.
    pub steric_volume_m3: f64,
    /// Declared total `W_tot` (kg) at creation; the closure reference.
    pub declared_total_kg: f64,
}

impl FreshwaterInventory {
    /// Creates an inventory with all water in the ocean.
    pub fn new(ocean_mass_kg: f64) -> DeepTimeResult<Self> {
        if !ocean_mass_kg.is_finite() || ocean_mass_kg < 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "ocean mass must be finite and >= 0, got {ocean_mass_kg}"
            )));
        }
        Ok(Self {
            ocean_mass_kg,
            grounded_ice_mass_kg: 0.0,
            floating_ice_mass_kg: 0.0,
            snow_mass_kg: 0.0,
            lake_mass_kg: 0.0,
            soil_mass_kg: 0.0,
            steric_volume_m3: 0.0,
            declared_total_kg: ocean_mass_kg,
        })
    }

    pub fn get(&self, r: Reservoir) -> f64 {
        match r {
            Reservoir::Ocean => self.ocean_mass_kg,
            Reservoir::GroundedIce => self.grounded_ice_mass_kg,
            Reservoir::FloatingIce => self.floating_ice_mass_kg,
            Reservoir::Snow => self.snow_mass_kg,
            Reservoir::Lake => self.lake_mass_kg,
            Reservoir::Soil => self.soil_mass_kg,
        }
    }

    fn slot(&mut self, r: Reservoir) -> &mut f64 {
        match r {
            Reservoir::Ocean => &mut self.ocean_mass_kg,
            Reservoir::GroundedIce => &mut self.grounded_ice_mass_kg,
            Reservoir::FloatingIce => &mut self.floating_ice_mass_kg,
            Reservoir::Snow => &mut self.snow_mass_kg,
            Reservoir::Lake => &mut self.lake_mass_kg,
            Reservoir::Soil => &mut self.soil_mass_kg,
        }
    }

    /// Sum of all reservoirs (kg).
    pub fn total_mass_kg(&self) -> f64 {
        kahan_sum([
            self.ocean_mass_kg,
            self.grounded_ice_mass_kg,
            self.floating_ice_mass_kg,
            self.snow_mass_kg,
            self.lake_mass_kg,
            self.soil_mass_kg,
        ])
    }

    /// Total ice (grounded plus floating), kg.
    pub fn ice_mass_kg(&self) -> f64 {
        self.grounded_ice_mass_kg + self.floating_ice_mass_kg
    }

    /// `|total - declared| / declared` (0 for an empty planet).
    pub fn closure_error_rel(&self) -> f64 {
        if self.declared_total_kg == 0.0 {
            return self.total_mass_kg().abs();
        }
        ((self.total_mass_kg() - self.declared_total_kg) / self.declared_total_kg).abs()
    }

    /// Moves `kg >= 0` from one reservoir to another. A source that would go negative beyond
    /// rounding is an explicit conservation error, never a clamp.
    pub fn transfer(&mut self, from: Reservoir, to: Reservoir, kg: f64) -> DeepTimeResult<()> {
        if !kg.is_finite() || kg < 0.0 {
            return Err(DeepTimeError::invalid_config(format!(
                "transfer {from:?}->{to:?}: amount must be finite and >= 0, got {kg}"
            )));
        }
        if from == to || kg == 0.0 {
            return Ok(());
        }
        let have = self.get(from);
        let tol = 1e-12 * self.declared_total_kg.max(1.0);
        if kg > have + tol {
            return Err(DeepTimeError::new(
                ErrorCode::ConservationViolation,
                format!("transfer {from:?}->{to:?} of {kg} kg exceeds the {have} kg held"),
            ));
        }
        let moved = kg.min(have);
        *self.slot(from) = have - moved;
        *self.slot(to) += moved;
        Ok(())
    }

    /// Sets a reservoir to `target_kg` by an explicit transfer with the ocean.
    pub fn exchange_with_ocean(&mut self, r: Reservoir, target_kg: f64) -> DeepTimeResult<()> {
        if r == Reservoir::Ocean {
            return Err(DeepTimeError::invalid_config(
                "exchange_with_ocean: reservoir must not be the ocean",
            ));
        }
        let have = self.get(r);
        if target_kg >= have {
            self.transfer(Reservoir::Ocean, r, target_kg - have)
        } else {
            self.transfer(r, Reservoir::Ocean, have - target_kg)
        }
    }

    /// Books an ice field: the net change of total ice is exchanged with the ocean, then the
    /// grounded/floating split is set from the sea-level solution (a pure relabelling).
    pub fn apply_ice_split(&mut self, grounded_kg: f64, floating_kg: f64) -> DeepTimeResult<()> {
        if !(grounded_kg >= 0.0 && floating_kg >= 0.0) {
            return Err(DeepTimeError::invalid_config(format!(
                "ice masses must be >= 0, got grounded {grounded_kg} floating {floating_kg}"
            )));
        }
        // Relabel within the ice store first (exact: the sum is preserved by construction).
        let ice = self.ice_mass_kg();
        let new_total = grounded_kg + floating_kg;
        if new_total >= ice {
            self.transfer(Reservoir::Ocean, Reservoir::GroundedIce, new_total - ice)?;
        } else {
            let excess = ice - new_total;
            let from_g = excess.min(self.grounded_ice_mass_kg);
            self.transfer(Reservoir::GroundedIce, Reservoir::Ocean, from_g)?;
            self.transfer(Reservoir::FloatingIce, Reservoir::Ocean, excess - from_g)?;
        }
        let total = self.ice_mass_kg();
        self.grounded_ice_mass_kg = grounded_kg.min(total);
        self.floating_ice_mass_kg = total - self.grounded_ice_mass_kg;
        Ok(())
    }
}

/// Frozen start-of-step bed with ocean-water and ice loads removed (local Airy).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeaLevelBaseline {
    /// Bed elevation with no ocean water and no ice on it (m above datum).
    pub unloaded_bed_m: Vec<f64>,
    /// Deep-ocean reference cells that seed ocean connectivity.
    pub ocean_seeds: Vec<u32>,
    pub densities: WaterDensities,
}

impl SeaLevelBaseline {
    /// Freezes a loaded state: `bed_m` carries `ocean_water_m` of sea water and `ice_m` of ice.
    pub fn from_loaded(
        grid: &HydroGrid,
        bed_m: &[f64],
        ocean_water_m: &[f64],
        ice_m: &[f64],
        ocean_seeds: Vec<u32>,
        densities: WaterDensities,
    ) -> DeepTimeResult<Self> {
        densities.validate()?;
        grid.check_field("bed_m", bed_m)?;
        grid.check_field("ocean_water_m", ocean_water_m)?;
        grid.check_field("ice_m", ice_m)?;
        if let Some(&s) = ocean_seeds
            .iter()
            .find(|&&s| s as usize >= grid.cell_count())
        {
            return Err(DeepTimeError::invalid_config(format!(
                "ocean seed {s} out of range"
            )));
        }
        let rm = densities.mantle_kg_m3;
        let unloaded_bed_m = (0..grid.cell_count())
            .map(|i| {
                bed_m[i]
                    + (densities.water_kg_m3 * ocean_water_m[i] + densities.ice_kg_m3 * ice_m[i])
                        / rm
            })
            .collect();
        Ok(Self {
            unloaded_bed_m,
            ocean_seeds,
            densities,
        })
    }

    /// Flotation threshold `z*` of every cell for an ice field.
    fn flotation_threshold(&self, ice_m: &[f64]) -> Vec<f64> {
        let d = &self.densities;
        let f = (1.0 - d.water_mantle_ratio()) * d.ice_kg_m3 / d.water_kg_m3;
        self.unloaded_bed_m
            .iter()
            .zip(ice_m)
            .map(|(b, h)| b + f * h)
            .collect()
    }

    /// Pure trial evaluation at mass sea level `s_m`: liquid ocean mass (kg) held by the frozen
    /// baseline under ice field `ice_m`. Never mutates anything.
    pub fn trial_ocean_mass_kg(
        &self,
        grid: &HydroGrid,
        ice_m: &[f64],
        s_m: f64,
    ) -> DeepTimeResult<f64> {
        grid.check_field("ice_m", ice_m)?;
        let zs = self.flotation_threshold(ice_m);
        let (spill, _) = priority_flood_from_seeds(grid, &zs, &self.ocean_seeds)?;
        let k = self.densities.ocean_load_slope();
        Ok(kahan_sum((0..grid.cell_count()).map(|i| {
            if spill[i] < s_m {
                grid.area_m2[i] * k * (s_m - zs[i])
            } else {
                0.0
            }
        })))
    }
}

/// Sea-level solution and the trial-loaded state it implies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeaLevelState {
    /// Sea surface including the steric layer (m).
    pub sea_level_m: f64,
    /// Mass-equivalent sea level that closes the liquid ocean mass (m).
    pub mass_level_m: f64,
    /// Ocean-connected wet cells.
    pub ocean: Vec<bool>,
    /// Cells holding grounded ice.
    pub grounded: Vec<bool>,
    /// Sea-water column thickness on ocean cells, including the steric layer (m).
    pub water_depth_m: Vec<f64>,
    /// Loaded bed elevation implied by the solution (m).
    pub bed_m: Vec<f64>,
    pub ocean_area_m2: f64,
    /// Liquid ocean mass re-evaluated from the solution (kg).
    pub ocean_mass_kg: f64,
    pub grounded_ice_mass_kg: f64,
    pub floating_ice_mass_kg: f64,
    /// Grounded ice volume above flotation (m^3 of ice).
    pub above_flotation_volume_m3: f64,
    /// Sea-level equivalent of the above-flotation ice (m).
    pub above_flotation_sle_m: f64,
}

/// Solves the sea level that holds the inventory's liquid ocean mass on the frozen baseline.
pub fn solve_sea_level(
    grid: &HydroGrid,
    baseline: &SeaLevelBaseline,
    ice_m: &[f64],
    inventory: &FreshwaterInventory,
) -> DeepTimeResult<SeaLevelState> {
    grid.check_field("ice_m", ice_m)?;
    if baseline.unloaded_bed_m.len() != grid.cell_count() {
        return Err(DeepTimeError::invalid_config(
            "sea-level baseline does not match the grid",
        ));
    }
    if ice_m.iter().any(|&h| h < 0.0) {
        return Err(DeepTimeError::invalid_config("ice thickness must be >= 0"));
    }
    let target = inventory.ocean_mass_kg;
    if !target.is_finite() || target < 0.0 {
        return Err(DeepTimeError::invalid_config(format!(
            "ocean mass must be finite and >= 0, got {target}"
        )));
    }
    if baseline.ocean_seeds.is_empty() && target > 0.0 {
        return Err(DeepTimeError::invalid_config(
            "ocean mass > 0 but the baseline has no ocean seed cells",
        ));
    }
    let d = baseline.densities;
    let k = d.ocean_load_slope();
    let zs = baseline.flotation_threshold(ice_m);
    let (spill, _) = priority_flood_from_seeds(grid, &zs, &baseline.ocean_seeds)?;

    // Exact root of the monotone piecewise-linear ocean-mass function over sorted spill levels.
    let mut order: Vec<u32> = (0..grid.cell_count() as u32)
        .filter(|&i| spill[i as usize].is_finite())
        .collect();
    order.sort_by(|&a, &b| {
        spill[a as usize]
            .total_cmp(&spill[b as usize])
            .then(a.cmp(&b))
    });
    let target_vol = target / k;
    let mut sum_a = 0.0f64;
    let mut sum_az = 0.0f64;
    let mut mass_level = order
        .first()
        .map(|&c| spill[c as usize])
        .unwrap_or(f64::NEG_INFINITY);
    if target > 0.0 {
        let mut solved = false;
        let mut j = 0usize;
        while j < order.len() {
            // Admit every cell sharing this spill level.
            let level = spill[order[j] as usize];
            if sum_a > 0.0 && level * sum_a - sum_az >= target_vol {
                mass_level = (target_vol + sum_az) / sum_a;
                solved = true;
                break;
            }
            while j < order.len() && spill[order[j] as usize] == level {
                let c = order[j] as usize;
                sum_a += grid.area_m2[c];
                sum_az += grid.area_m2[c] * zs[c];
                j += 1;
            }
        }
        if !solved {
            mass_level = (target_vol + sum_az) / sum_a;
        }
    }
    if !mass_level.is_finite() {
        return Err(DeepTimeError::new(
            ErrorCode::NumericalDivergence,
            format!("sea-level root is not finite ({mass_level})"),
        ));
    }

    let n = grid.cell_count();
    let mut ocean = vec![false; n];
    let mut grounded = vec![false; n];
    let mut bed_m = vec![0.0; n];
    let mut water = vec![0.0; n];
    let mut ocean_area = 0.0;
    for i in 0..n {
        let wet = spill[i] < mass_level && mass_level > zs[i];
        let ice_load = d.ice_kg_m3 * ice_m[i];
        let load = if wet {
            ocean[i] = true;
            ocean_area += grid.area_m2[i];
            let l = k * (mass_level - baseline.unloaded_bed_m[i]);
            water[i] = (l - ice_load) / d.water_kg_m3;
            l
        } else {
            grounded[i] = ice_m[i] > 0.0;
            ice_load
        };
        bed_m[i] = baseline.unloaded_bed_m[i] - load / d.mantle_kg_m3;
    }
    let steric = inventory.steric_volume_m3;
    let sea_level_m = if steric == 0.0 {
        mass_level
    } else if ocean_area > 0.0 {
        mass_level + steric / ocean_area
    } else {
        return Err(DeepTimeError::invalid_config(
            "steric ocean volume present but the ocean has zero area",
        ));
    };
    let steric_thickness = sea_level_m - mass_level;
    let ocean_mass_kg = kahan_sum(
        (0..n)
            .filter(|&i| ocean[i])
            .map(|i| grid.area_m2[i] * (k * (mass_level - zs[i]))),
    );
    for i in 0..n {
        if ocean[i] {
            water[i] += steric_thickness;
        }
    }
    let ice_mass = |sel: &dyn Fn(usize) -> bool| {
        kahan_sum(
            (0..n)
                .filter(|&i| sel(i))
                .map(|i| d.ice_kg_m3 * ice_m[i] * grid.area_m2[i]),
        )
    };
    let grounded_ice_mass_kg = ice_mass(&|i| grounded[i]);
    let floating_ice_mass_kg = ice_mass(&|i| ocean[i] && ice_m[i] > 0.0);
    let ratio = d.water_kg_m3 / d.ice_kg_m3;
    let above_flotation_volume_m3 = kahan_sum((0..n).filter(|&i| grounded[i]).map(|i| {
        let submerged = (mass_level - bed_m[i]).max(0.0);
        (ice_m[i] - ratio * submerged).max(0.0) * grid.area_m2[i]
    }));
    let above_flotation_sle_m = if ocean_area > 0.0 {
        d.ice_kg_m3 / d.water_kg_m3 * above_flotation_volume_m3 / ocean_area
    } else {
        0.0
    };
    Ok(SeaLevelState {
        sea_level_m,
        mass_level_m: mass_level,
        ocean,
        grounded,
        water_depth_m: water,
        bed_m,
        ocean_area_m2: ocean_area,
        ocean_mass_kg,
        grounded_ice_mass_kg,
        floating_ice_mass_kg,
        above_flotation_volume_m3,
        above_flotation_sle_m,
    })
}

/// Solves sea level and books the grounded/floating ice split into the inventory (the ice field
/// total must already match the inventory; any net change is exchanged with the ocean first).
pub fn solve_and_book(
    grid: &HydroGrid,
    baseline: &SeaLevelBaseline,
    ice_m: &[f64],
    inventory: &mut FreshwaterInventory,
) -> DeepTimeResult<SeaLevelState> {
    let d = baseline.densities;
    let ice_total =
        kahan_sum((0..grid.cell_count()).map(|i| d.ice_kg_m3 * ice_m[i] * grid.area_m2[i]));
    // Net ice change against the ocean, booked before the solve (split relabelled after).
    let have = inventory.ice_mass_kg();
    let g_share = if have > 0.0 {
        inventory.grounded_ice_mass_kg / have
    } else {
        1.0
    };
    inventory.apply_ice_split(ice_total * g_share, ice_total - ice_total * g_share)?;
    let state = solve_sea_level(grid, baseline, ice_m, inventory)?;
    inventory.apply_ice_split(
        state.grounded_ice_mass_kg,
        ice_total - state.grounded_ice_mass_kg,
    )?;
    Ok(state)
}
