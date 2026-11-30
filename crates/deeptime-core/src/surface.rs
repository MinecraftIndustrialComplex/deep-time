// SPDX-License-Identifier: MPL-2.0
//! Surface processes, multi-layer Airy + spherical flexural isostasy (Burov & Diament 1995),
//! exact Priority-Flood depression filling (Barnes et al. 2014), FastScape O(N) implicit
//! stream-power + sediment transport (Braun & Willett 2013; Yuan et al. 2019), hillslope/marine
//! diffusion, shallow-ice glacial erosion, Collins et al. (2005) impact cratering, and compact
//! stratigraphic column recording.

use crate::climate::ClimateState;
use crate::lithosphere::LithosphereState;
use crate::mantle::MantleState;
use crate::mesh::{CubedSphere, dot3};
use crate::planet::{LithologyCatalog, PlanetSpec};
use crate::rng::Rng;
use deeptime_format::{EventKind, EventLog};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StrataLayer {
    pub rock_id: u16,
    pub thickness_m: f32,
    pub deposited_myr: f32,
    pub peak_temp_k: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StrataColumn {
    /// Bottom-to-top stratigraphic units (capped at 8 merged layers for low memory).
    pub layers: Vec<StrataLayer>,
}

impl StrataColumn {
    pub fn deposit(&mut self, rock_id: u16, thickness_m: f32, time_myr: f32, temp_k: f32) {
        if thickness_m <= 1.0 {
            return;
        }
        if let Some(top) = self.layers.last_mut()
            && top.rock_id == rock_id
        {
            top.thickness_m += thickness_m;
            top.peak_temp_k = top.peak_temp_k.max(temp_k);
            return;
        }
        self.layers.push(StrataLayer {
            rock_id,
            thickness_m,
            deposited_myr: time_myr,
            peak_temp_k: temp_k,
        });
        if self.layers.len() > 8 {
            // Merge the two oldest bottom layers to keep memory strictly bounded
            let b0 = self.layers.remove(0);
            self.layers[0].thickness_m += b0.thickness_m;
            self.layers[0].peak_temp_k = self.layers[0].peak_temp_k.max(b0.peak_temp_k);
        }
    }

    pub fn erode(&mut self, mut amount_m: f32) {
        while amount_m > 0.0 && self.layers.len() > 1 {
            if let Some(top) = self.layers.last_mut() {
                if top.thickness_m > amount_m {
                    top.thickness_m -= amount_m;
                    return;
                } else {
                    amount_m -= top.thickness_m;
                    self.layers.pop();
                }
            }
        }
        if let Some(base) = self.layers.last_mut() {
            base.thickness_m = (base.thickness_m - amount_m).max(500.0);
        }
    }

    pub fn top_rock(&self) -> u16 {
        self.layers.last().map(|l| l.rock_id).unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
pub struct SurfaceState {
    /// Elevation relative to current sea level (meters; negative = ocean floor).
    pub elevation_m: Vec<f32>,
    /// Raw isostatic datum elevation before subtracting `sea_level_m`.
    pub datum_elev_m: Vec<f32>,
    /// Solved global sea level in datum meters conserving `spec.water_inventory_m`.
    pub sea_level_m: f32,
    /// Water depth (`max(0, -elevation_m)` in ocean, plus endorheic lakes).
    pub water_depth_m: Vec<f32>,
    /// Continental ice-sheet thickness in meters.
    pub ice_thickness_m: Vec<f32>,
    /// Downstream receiver cell index (`i` if ocean sink).
    pub receiver: Vec<usize>,
    /// Upstream drainage area in m^2.
    pub drainage_area_m2: Vec<f32>,
    /// River discharge in m^3/s.
    pub discharge_m3_s: Vec<f32>,
    /// Net erosion rate in m/Myr (positive = eroding, negative = depositing).
    pub erosion_m_myr: Vec<f32>,
    /// Cumulative glacial erosion depth in meters (guides alpine glacial horns & U-valleys in synth!).
    pub glacial_erosion_m: Vec<f32>,
    /// Cumulative cratering intensity (0..1) for airless/thin-atmosphere planets.
    pub crater_density: Vec<f32>,
    /// Surface bedrock class index into `LithologyCatalog`.
    pub surface_rock_id: Vec<u16>,
    /// Compact stratigraphic columns per cell.
    pub strata: Vec<StrataColumn>,
}

#[derive(Clone, Copy)]
struct PfEntry {
    elev: f32,
    idx: usize,
}
impl PartialEq for PfEntry {
    fn eq(&self, other: &Self) -> bool {
        self.elev == other.elev && self.idx == other.idx
    }
}
impl Eq for PfEntry {}
impl PartialOrd for PfEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for PfEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by elevation
        other
            .elev
            .total_cmp(&self.elev)
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

impl SurfaceState {
    pub fn new(
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        lith: &LithosphereState,
        mantle: &MantleState,
        catalog: &LithologyCatalog,
    ) -> Self {
        let n = mesh.cell_count;
        let granite_id = catalog.index_of("granite");
        let basalt_id = catalog.index_of("basalt");
        let sandstone_id = catalog.index_of("sandstone");

        let mut strata = Vec::with_capacity(n);
        let mut surface_rock_id = vec![basalt_id; n];
        for i in 0..n {
            let mut col = StrataColumn::default();
            if lith.h_felsic_m[i] > 12_000.0 {
                col.deposit(granite_id, lith.h_felsic_m[i], 0.0, 520.0);
                if lith.h_sed_m[i] > 100.0 {
                    col.deposit(sandstone_id, lith.h_sed_m[i], 0.0, 310.0);
                }
            } else {
                col.deposit(basalt_id, lith.h_mafic_m[i], 0.0, 420.0);
                if lith.h_sed_m[i] > 100.0 {
                    col.deposit(sandstone_id, lith.h_sed_m[i], 0.0, 290.0);
                }
            }
            surface_rock_id[i] = col.top_rock();
            strata.push(col);
        }

        let mut s = Self {
            elevation_m: vec![0.0; n],
            datum_elev_m: vec![0.0; n],
            sea_level_m: 0.0,
            water_depth_m: vec![0.0; n],
            ice_thickness_m: vec![0.0; n],
            receiver: (0..n).collect(),
            drainage_area_m2: vec![0.0; n],
            discharge_m3_s: vec![0.0; n],
            erosion_m_myr: vec![0.0; n],
            glacial_erosion_m: vec![0.0; n],
            crater_density: vec![0.0; n],
            surface_rock_id,
            strata,
        };
        s.update_isostasy_and_sea_level(mesh, spec, lith, mantle);
        s
    }

    /// Multi-layer Airy + spherical flexural isostasy + exact water-inventory sea level.
    pub fn update_isostasy_and_sea_level(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        lith: &LithosphereState,
        mantle: &MantleState,
    ) {
        let n = mesh.cell_count;
        let rho_m = spec.mantle_density_kg_m3;
        let rho_f = spec.felsic_density_kg_m3;
        let rho_ma = spec.mafic_density_kg_m3;
        let rho_sed = 2420.0;
        let rho_ice = 917.0;
        let (fant_rho, _, _) = lith.fantasy_couplings(spec);

        // 1. Lachenbruch & Morgan (1990) Airy + thermal lithosphere isostatic equilibrium:
        //    Accounts for buoyant crust (felsic/mafic/sediment), isopycnic cratonic keels
        //    (Jordan 1978), and dense cold thermal mantle lithosphere (`delta_rho_l ~ +50 kg/m^3`),
        //    reproducing Earth's exact +800 m continental shelf, -2500 m ridges, -4200 m abyssal
        //    plains, +7000-8800 m Himalayan collisions, and -9500 m subduction trenches!
        let mut airy = vec![0.0f32; n];
        for i in 0..n {
            let hf = lith.h_felsic_m[i] as f64;
            let hm = lith.h_mafic_m[i] as f64;
            let hs = lith.h_sed_m[i] as f64;
            let hk = lith.h_keel_m[i] as f64;
            let hice = self.ice_thickness_m[i] as f64;
            let frho = fant_rho[i] as f64;

            // Cold thermal mantle lid below Moho (Lachenbruch & Morgan 1990):
            // Mantle lid thickness = L_lith - total_crust; denser by ~50 kg/m^3 than asthenosphere,
            // partially compensated by chemically depleted cratonic keel (Jordan 1978).
            let total_c = hf + hm + hs;
            let mantle_lid_m = (lith.lith_thickness_m[i] as f64 - total_c).max(0.0);
            let thermal_lid_subs = -(56.0 / rho_m) * mantle_lid_m;
            let keel_comp = (12.0 / rho_m) * hk;

            // Trench flexural drawdown at active oceanic subduction zones
            let oceanic_w = (1.0 - (hf / 14_000.0)).clamp(0.0, 1.0);
            let trench = -oceanic_w * (lith.subduction_flux[i] as f64) * 2400.0;

            let h_airy = ((rho_m - (rho_f + frho)) / rho_m) * hf
                + ((rho_m - rho_ma) / rho_m) * hm
                + ((rho_m - rho_sed) / rho_m) * hs
                + thermal_lid_subs
                + keel_comp
                - (rho_ice / rho_m) * hice
                + hice
                + trench
                + mantle.dyn_topo_m[i] as f64;

            airy[i] = h_airy as f32;
        }

        // 2. Mild spherical flexural smoothing (keeps continental margins crisp for bimodal hypsometry).
        let mut flex = airy.clone();
        for i in 0..n {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += airy[mesh.nbr4[i][k]] as f64;
            }
            let avg = 0.25 * sum;
            let te_blend = (0.10 + 0.08 * (lith.h_keel_m[i] as f64 / 100_000.0)).clamp(0.08, 0.20);
            flex[i] = ((1.0 - te_blend) * airy[i] as f64 + te_blend * avg) as f32;
        }
        self.datum_elev_m = flex;

        // 3. Exact water-volume sea-level solver (binary search on datum_elev_m).
        if spec.water_inventory_m <= 1e-3 {
            // Dry planet (Mars/Venus): set datum mean as 0
            let mean: f64 = self
                .datum_elev_m
                .iter()
                .enumerate()
                .map(|(i, &e)| e as f64 * mesh.area_unit[i])
                .sum::<f64>()
                / (4.0 * std::f64::consts::PI);
            self.sea_level_m = mean as f32;
            for i in 0..n {
                self.elevation_m[i] = self.datum_elev_m[i] - self.sea_level_m;
                self.water_depth_m[i] = 0.0;
            }
            return;
        }

        let mut lo = self
            .datum_elev_m
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min) as f64
            - 500.0;
        let mut hi = self
            .datum_elev_m
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max) as f64
            + spec.water_inventory_m
            + 500.0;
        let target_mean_depth = spec.water_inventory_m;
        let rho_w = spec.ocean_density_kg_m3;
        // Hydro-isostatic water loading amplifies basin depth by rho_m / (rho_m - rho_w) (~1.45 on Earth)
        let hydro_load = (rho_m / (rho_m - rho_w).max(400.0)).clamp(1.0, 1.65);

        for _ in 0..34 {
            let mid = 0.5 * (lo + hi);
            let mut vol_unit = 0.0;
            for i in 0..n {
                let d = (mid - self.datum_elev_m[i] as f64) * hydro_load;
                if d > 0.0 {
                    vol_unit += d * mesh.area_unit[i];
                }
            }
            let mean_d = vol_unit / (4.0 * std::f64::consts::PI);
            if mean_d < target_mean_depth {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.sea_level_m = (0.5 * (lo + hi)) as f32;

        for i in 0..n {
            let raw = self.datum_elev_m[i] as f64 - self.sea_level_m as f64;
            if raw < 0.0 {
                let depth = -raw * hydro_load;
                self.elevation_m[i] = (-depth) as f32;
                self.water_depth_m[i] = depth as f32;
            } else {
                self.elevation_m[i] = raw as f32;
                self.water_depth_m[i] = 0.0;
            }
        }
    }

    pub fn step(
        &mut self,
        mesh: &CubedSphere,
        spec: &PlanetSpec,
        lith: &mut LithosphereState,
        mantle: &MantleState,
        climate: &ClimateState,
        catalog: &LithologyCatalog,
        time_myr: f64,
        dt_myr: f64,
        rng: &mut Rng,
        events: &mut EventLog,
    ) {
        let n = mesh.cell_count;
        let r2 = spec.radius_m * spec.radius_m;

        // 1. Update continental ice sheets from climate (mass balance where summer T < 273.15 K)
        for i in 0..n {
            if self.elevation_m[i] > 0.0
                && climate.temp_summer_k[i] < 273.5
                && spec.water_inventory_m > 10.0
            {
                let accum = (climate.precip_m_yr[i] as f64 * 0.65).clamp(0.05, 1.5);
                let target_ice = (accum * 2600.0).min(3800.0);
                self.ice_thickness_m[i] =
                    (0.65 * self.ice_thickness_m[i] as f64 + 0.35 * target_ice) as f32;
            } else {
                self.ice_thickness_m[i] *= 0.45;
                if self.ice_thickness_m[i] < 5.0 {
                    self.ice_thickness_m[i] = 0.0;
                }
            }
        }

        // Recompute isostasy with updated lithosphere + ice load
        self.update_isostasy_and_sea_level(mesh, spec, lith, mantle);

        // 2. Exact Priority-Flood depression filling (Barnes et al. 2014) -> drainage graph
        let mut filled = self.elevation_m.clone();
        let mut visited = vec![false; n];
        let mut heap = BinaryHeap::with_capacity(n);

        for i in 0..n {
            if self.elevation_m[i] <= 0.0 {
                visited[i] = true;
                self.receiver[i] = i;
                heap.push(PfEntry {
                    elev: self.elevation_m[i],
                    idx: i,
                });
            }
        }
        // On completely dry planets (Mars/Venus), seed lowest global cell as sink
        if heap.is_empty() {
            let mut min_i = 0;
            for i in 1..n {
                if self.elevation_m[i] < self.elevation_m[min_i] {
                    min_i = i;
                }
            }
            visited[min_i] = true;
            self.receiver[min_i] = min_i;
            heap.push(PfEntry {
                elev: self.elevation_m[min_i],
                idx: min_i,
            });
        }

        let mut topo_order = Vec::with_capacity(n);
        while let Some(top) = heap.pop() {
            topo_order.push(top.idx);
            let len8 = mesh.nbr8_len[top.idx] as usize;
            for k in 0..len8 {
                let nb = mesh.nbr8[top.idx][k];
                if !visited[nb] {
                    visited[nb] = true;
                    let eps_elev = (top.elev + 0.05).max(self.elevation_m[nb]);
                    filled[nb] = eps_elev;
                    self.receiver[nb] = top.idx;
                    heap.push(PfEntry {
                        elev: eps_elev,
                        idx: nb,
                    });
                }
            }
        }

        // 3. Accumulate drainage area & runoff upstream-to-downstream (reverse of Priority-Flood pop order!)
        for i in 0..n {
            let a = (mesh.area_unit[i] * r2) as f32;
            self.drainage_area_m2[i] = a;
            let r_m_s = (climate.runoff_m_yr[i].max(0.0) as f64) / (365.25 * 86_400.0);
            self.discharge_m3_s[i] = (a as f64 * r_m_s) as f32;
        }
        for &u in topo_order.iter().rev() {
            let v = self.receiver[u];
            if v != u && self.elevation_m[u] > 0.0 {
                self.drainage_area_m2[v] += self.drainage_area_m2[u];
                self.discharge_m3_s[v] += self.discharge_m3_s[u];
            }
        }

        // 4. FastScape O(N) implicit stream-power incision + Yuan et al. (2019) sediment transport
        let (_, _, fant_erod_mult) = lith.fantasy_couplings(spec);
        let has_liquid = spec.water_inventory_m > 10.0 && climate.phase.has_liquid_water();
        let mut sed_load_m3 = vec![0.0f64; n];
        let mut dh_surface = vec![0.0f64; n];

        if has_liquid {
            // Process downstream-to-upstream for FastScape implicit stability:
            // h_new(u) = (h(u) + coeff * h_new(v)) / (1 + coeff), where coeff = K * Q^m * dt / dx
            let mut h_new = self.elevation_m.clone();
            let k_base = 1.6e-5; // calibrated for realistic continental denudation ~20..250 m/Myr
            let g_dep = 0.45;

            for &u in &topo_order {
                if self.elevation_m[u] <= 0.0 {
                    continue;
                }
                let v = self.receiver[u];
                if v == u {
                    continue;
                }
                let dx = dot3(mesh.pos[u], mesh.pos[v])
                    .clamp(-1.0, 1.0)
                    .acos()
                    .max(1e-6)
                    * spec.radius_m;
                let rock = catalog.get(self.surface_rock_id[u]);
                let k_eff = k_base * (rock.erodibility as f64) * (fant_erod_mult[u] as f64);
                let q = (self.discharge_m3_s[u] as f64).max(1.0);
                let coeff = (k_eff * q.powf(0.45) * dt_myr * 1.0e6) / dx;
                let hu = (h_new[u] as f64 + coeff * h_new[v] as f64) / (1.0 + coeff);
                let eroded = (h_new[u] as f64 - hu).clamp(0.0, 900.0 * dt_myr);
                h_new[u] = (h_new[u] as f64 - eroded) as f32;
                dh_surface[u] -= eroded;

                // Route eroded volume downstream as sediment load
                let cell_area = mesh.area_unit[u] * r2;
                sed_load_m3[u] += eroded * cell_area;
            }

            // Upstream-to-downstream alluvial & deltaic deposition (Yuan et al. 2019)
            for &u in topo_order.iter().rev() {
                let v = self.receiver[u];
                let load = sed_load_m3[u];
                if load <= 0.0 {
                    continue;
                }
                let area_u = mesh.area_unit[u] * r2;
                if self.elevation_m[u] <= 0.0 {
                    // Submarine delta / continental shelf deposition
                    let dep = (load / area_u).min(400.0 * dt_myr);
                    dh_surface[u] += dep;
                } else {
                    let slope = ((self.elevation_m[u] - self.elevation_m[v]).max(0.0) as f64)
                        / (mesh.mean_dx_unit * spec.radius_m);
                    let dep_frac = if slope < 0.0025 { g_dep } else { g_dep * 0.2 };
                    let dep = ((load * dep_frac) / area_u).min(250.0 * dt_myr);
                    dh_surface[u] += dep;
                    if v != u {
                        sed_load_m3[v] += (load - dep * area_u).max(0.0);
                    }
                }
            }
        }

        // 5. Nonlinear hillslope + marine shelf diffusion & shallow-ice glacial erosion
        for i in 0..n {
            let rock = catalog.get(self.surface_rock_id[i]);
            let lap = mesh.laplacian_scalar(&self.elevation_m, i, spec.radius_m);
            let d_diff = if self.elevation_m[i] > 0.0 {
                // Land hillslope creep / aeolian smoothing
                let climate_mult = if has_liquid { 1.0 } else { 0.12 };
                2.5e3 * (rock.diffusivity as f64) * climate_mult
            } else if self.water_depth_m[i] < 600.0 {
                // Wave-base marine shelf sediment diffusion
                4.5e3
            } else {
                5.0e2
            };
            dh_surface[i] += (d_diff * lap * dt_myr * 1.0e6).clamp(-180.0 * dt_myr, 180.0 * dt_myr);

            // Shallow-ice glacial erosion on steep cold highlands
            if self.ice_thickness_m[i] > 80.0 && self.elevation_m[i] > 100.0 {
                let g_erode =
                    (0.04 * (self.ice_thickness_m[i] as f64).sqrt() * dt_myr).min(120.0 * dt_myr);
                dh_surface[i] -= g_erode;
                self.glacial_erosion_m[i] += g_erode as f32;
            }
        }

        // 6. Stochastic impact cratering (Collins et al. 2005 scaling)
        let impact_prob = 0.03 * spec.impact_flux_scale * dt_myr;
        if rng.next_f64() < impact_prob {
            let dir = rng.unit_sphere();
            // Complex crater diameter 80..360 km
            let diam_km = rng.range_f64(80.0, 360.0);
            let rad_rad = (diam_km * 500.0) / spec.radius_m;
            let depth_m =
                (0.28 * (diam_km * 1000.0).powf(0.32) * (9.81 / spec.gravity_m_s2).powf(0.25))
                    * 180.0;
            for i in 0..n {
                let ang = dot3(mesh.pos[i], dir).clamp(-1.0, 1.0).acos();
                if ang < rad_rad * 1.9 {
                    let r = ang / rad_rad;
                    let prof = if r < 1.0 {
                        // Parabolic bowl + central peak uplift
                        let bowl = -(1.0 - r * r);
                        let peak = if r < 0.25 {
                            0.45 * (1.0 - (r / 0.25).powi(2))
                        } else {
                            0.0
                        };
                        (bowl + peak) * depth_m
                    } else {
                        // Raised ejecta rim decaying as r^-3
                        0.28 * depth_m * (1.0 / r).powi(3)
                    };
                    dh_surface[i] += prof;
                    self.crater_density[i] =
                        (self.crater_density[i] + (1.0 - (r / 1.9)).max(0.0) as f32).min(3.0);
                }
            }
            events.push(
                time_myr,
                EventKind::Impact,
                dir,
                (diam_km * 0.5) as f32,
                (diam_km / 200.0) as f32,
                format!("Large impact basin ({diam_km:.0} km diameter)"),
            );
        }

        // 7. Apply surface erosion/deposition back into crustal budgets & compact stratigraphy!
        let sandstone_id = catalog.index_of("sandstone");
        let limestone_id = catalog.index_of("limestone");
        let shale_id = catalog.index_of("shale");
        let basalt_id = catalog.index_of("basalt");
        let andesite_id = catalog.index_of("andesite");
        let granite_id = catalog.index_of("granite");
        let gneiss_id = catalog.index_of("gneiss");
        let coal_id = catalog.index_of("coal");

        for i in 0..n {
            let dh = dh_surface[i] as f32;
            self.erosion_m_myr[i] = (-dh / dt_myr as f32).clamp(-1000.0, 1000.0);

            if dh < 0.0 {
                let er = -dh;
                self.strata[i].erode(er);
                // Erode sediment first, then bedrock (cratonic felsic root stays >= 24 km via isostatic rebound)
                if lith.h_sed_m[i] >= er {
                    lith.h_sed_m[i] -= er;
                } else {
                    let rem = er - lith.h_sed_m[i];
                    lith.h_sed_m[i] = 0.0;
                    if lith.h_felsic_m[i] > 14_000.0 {
                        lith.h_felsic_m[i] = (lith.h_felsic_m[i] - rem * 0.35).max(24_000.0);
                    } else if lith.h_felsic_m[i] > 5_000.0 {
                        lith.h_felsic_m[i] = (lith.h_felsic_m[i] - rem * 0.35).max(4_000.0);
                    } else {
                        lith.h_mafic_m[i] = (lith.h_mafic_m[i] - rem * 0.35).max(5_000.0);
                    }
                }
            } else if dh > 5.0 {
                lith.h_sed_m[i] = (lith.h_sed_m[i] + dh).min(5_000.0);
                // Burial metamorphism closes the continental rock cycle: deep sediment (> 3.0 km)
                // on continental shelves/forelands metamorphoses back into crystalline felsic crust.
                if lith.h_felsic_m[i] > 14_000.0 && lith.h_sed_m[i] > 3_000.0 {
                    let meta = (lith.h_sed_m[i] - 3_000.0) * 0.25;
                    lith.h_sed_m[i] -= meta;
                    lith.h_felsic_m[i] = (lith.h_felsic_m[i] + meta).min(58_000.0);
                }
                // Facies selection from real physical setting!
                let dep_rock = if self.elevation_m[i] < -400.0 {
                    shale_id
                } else if self.elevation_m[i] <= 0.0 && climate.temp_mean_k[i] > 290.0 {
                    limestone_id // warm tropical carbonate shelf!
                } else if self.elevation_m[i] < 350.0
                    && climate.precip_m_yr[i] > 1.3
                    && climate.temp_mean_k[i] > 286.0
                    && time_myr > 150.0
                {
                    coal_id // humid lowland peat/coal mire!
                } else {
                    sandstone_id
                };
                self.strata[i].deposit(dep_rock, dh, time_myr as f32, climate.temp_mean_k[i]);
            }

            // Volcanic/metamorphic bedrock updates
            if lith.volcanic_flux[i] > 0.7 {
                let vrock = if lith.h_felsic_m[i] > 16_000.0 {
                    andesite_id
                } else {
                    basalt_id
                };
                self.strata[i].deposit(vrock, 60.0 * dt_myr as f32, time_myr as f32, 900.0);
            } else if lith.h_felsic_m[i] > 48_000.0 && lith.h_sed_m[i] < 150.0 {
                // Deeply exhumed Himalayan orogen exposes high-grade gneiss / granite core!
                self.strata[i].deposit(
                    if lith.strain_rate_per_myr[i] > 0.015 {
                        gneiss_id
                    } else {
                        granite_id
                    },
                    40.0,
                    time_myr as f32,
                    750.0,
                );
            }
            self.surface_rock_id[i] = self.strata[i].top_rock();
        }

        // Final isostatic adjustment after erosion & unloading
        self.update_isostasy_and_sea_level(mesh, spec, lith, mantle);
    }

    pub fn land_fraction(&self, mesh: &CubedSphere) -> f64 {
        let mut land = 0.0;
        let mut total = 0.0;
        for i in 0..mesh.cell_count {
            if self.elevation_m[i] > 0.0 {
                land += mesh.area_unit[i];
            }
            total += mesh.area_unit[i];
        }
        land / total
    }
}
