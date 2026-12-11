// SPDX-License-Identifier: MPL-2.0
//! Surface stages: flotation-corrected sea level and the freshwater inventory, the two-tier
//! climate (EBM backbone + topography sweep + Koppen + satellite) or the gray radiative scheme,
//! the implicit carbon-silicate ledger, and the hydrology (Priority-Flood lakes, evaporites,
//! FastScape/Yuan fluvial, knickpoints, escarpments) including the material-frame bookkeeping
//! of erosion and deposition on carriers.

use super::context::{EngineContext, EpochLog};
use super::geo::{thicknesses, yr};
use super::presets::{ClimateScheme, ElevationDatum, YEAR_S};
use super::state::{
    CarbonCarried, CarrierStructure, ClimateCarried, CoupledState, HydroCarried, SurfaceCarried,
};
use deeptime_kernel::mesh::lat_lon;
use deeptime_kernel::solver::connected_wet_basins;
use deeptime_model::{
    DeepTimeError, DeepTimeResult, MaterialId, PlanetBodyParams, StableId, StrataUnit,
};
use deeptime_physics::climate::PlanetClimate;
use deeptime_physics::climate::carbon::{CarbonFluxes, ZonalEbm, ZonalState, implicit_carbon_step};
use deeptime_physics::climate::circulation::{
    ZonalWindProfile, hadley_extent, itcz_latitude, moisture_winds,
};
use deeptime_physics::climate::ebm::{EbmForcing, EbmOperators, EbmState, EbmSurface, run_year};
use deeptime_physics::climate::koppen::{KoppenClass, classify, summer_months};
use deeptime_physics::climate::ocean::DeepOcean;
use deeptime_physics::climate::orbit::{InsolationCalendar, OrbitalElements, StellarOrbit};
use deeptime_physics::climate::satellite::{SatelliteInputs, render_composite};
use deeptime_physics::climate::topography_sweep::{SweepInputs, run_topography_sweep};
use deeptime_physics::climate::{KELVIN, STEFAN_BOLTZMANN};
use deeptime_physics::hydrology::{
    EscarpmentFront, EscarpmentLaw, FluvialInputs, FluvialSolver, FreshwaterInventory,
    KnickpointCause, KnickpointStore, NO_CELL, ReachNetwork, RoutingInputs, SeaLevelBaseline,
    route, solve_and_book,
};
use deeptime_physics::mantle::MYR_S;
use deeptime_physics::structure::{DatedEvent, StructuralEvent, Surface};
use deeptime_physics::tectonics::BoundaryClass;
use deeptime_runtime::CarrierStore;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------------
// Material-frame bookkeeping.
// ---------------------------------------------------------------------------------------------

/// Adds a deposited sedimentary unit to carrier `i`: volume, strata unit, and a structural
/// deposition record.
#[allow(clippy::too_many_arguments)]
pub fn deposit_unit(
    ctx: &EngineContext,
    carriers: &mut CarrierStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    i: usize,
    material: MaterialId,
    thickness_m: f64,
    t_s: f64,
    epoch: u64,
    tag: u8,
) -> DeepTimeResult<StableId> {
    deposit_typed_unit(ctx, carriers, structure, i, material, thickness_m, t_s, epoch, tag, false)
}

/// Adds an emplaced mafic volcanic/intrusive unit (flood basalt, hotspot shield, seamount) to
/// carrier `i`: books volume into `vol_mafic_m3` rather than `vol_sed_m3`, plus strata and
/// structural deposition records.
#[allow(clippy::too_many_arguments)]
pub fn deposit_mafic_unit(
    ctx: &EngineContext,
    carriers: &mut CarrierStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    i: usize,
    material: MaterialId,
    thickness_m: f64,
    t_s: f64,
    epoch: u64,
    tag: u8,
) -> DeepTimeResult<StableId> {
    deposit_typed_unit(ctx, carriers, structure, i, material, thickness_m, t_s, epoch, tag, true)
}

#[allow(clippy::too_many_arguments)]
fn deposit_typed_unit(
    ctx: &EngineContext,
    carriers: &mut CarrierStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    i: usize,
    material: MaterialId,
    thickness_m: f64,
    t_s: f64,
    epoch: u64,
    tag: u8,
    mafic: bool,
) -> DeepTimeResult<StableId> {
    if !(thickness_m.is_finite() && thickness_m > 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "carriers.deposit",
            epoch,
            format!("invalid deposit thickness {thickness_m}"),
        ));
    }
    let a = carriers.area_m2[i];
    if mafic {
        carriers.vol_mafic_m3[i] += thickness_m * a;
    } else {
        carriers.vol_sed_m3[i] += thickness_m * a;
    }
    let cid = carriers.stable_id[i];
    let mut key = cid.0.to_le_bytes().to_vec();
    key.push(tag);
    key.extend_from_slice(&material.0.to_le_bytes());
    let id = StableId::derive("core.v3.formation", ctx.params.seed(), epoch, &key);
    let stack = &mut carriers.strata[i];
    stack.units.push(StrataUnit {
        formation_id: id,
        material_id: material,
        deposited_thickness_m: thickness_m as f32,
        remaining_thickness_m: thickness_m as f32,
        birth_time_s: t_s,
        attained_pt: None,
        thermal_maturity: 0.0,
    });
    stack.truncation_index = stack.units.len();
    let rec = structure.get_mut(&cid).ok_or_else(|| {
        DeepTimeError::invalid_config(format!("carrier {cid} has no structural record"))
    })?;
    rec.records.push(DatedEvent {
        id,
        time_s: t_s,
        event: StructuralEvent::Deposition {
            base: Surface {
                elevation_m: rec.top_z_m,
                gradient: [0.0; 2],
            },
            thickness_m,
            material,
        },
    });
    rec.top_z_m += thickness_m;
    Ok(id)
}

/// Removes `thickness_m` of rock from the top of carrier `i` (sediment, then felsic, then
/// mafic volume; strata truncated from the top; an unconformity recorded). Removing more rock
/// than the column holds is an explicit conservation error.
pub fn erode_column(
    ctx: &EngineContext,
    carriers: &mut CarrierStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    i: usize,
    thickness_m: f64,
    t_s: f64,
    epoch: u64,
) -> DeepTimeResult<()> {
    if !(thickness_m.is_finite() && thickness_m >= 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "carriers.erode",
            epoch,
            format!("invalid erosion thickness {thickness_m}"),
        ));
    }
    if thickness_m == 0.0 {
        return Ok(());
    }
    let a = carriers.area_m2[i];
    let mut need = thickness_m * a;
    for v in [
        &mut carriers.vol_sed_m3[i],
        &mut carriers.vol_felsic_m3[i],
        &mut carriers.vol_mafic_m3[i],
    ] {
        let take = need.min(*v);
        *v -= take;
        need -= take;
    }
    if need > 1e-9 * thickness_m * a {
        return Err(DeepTimeError::conservation_violation(
            "carriers.erode",
            epoch,
            format!(
                "erosion of {thickness_m} m exceeds the column of carrier {}",
                carriers.stable_id[i]
            ),
        ));
    }
    let mut left = thickness_m as f32;
    for u in carriers.strata[i].units.iter_mut().rev() {
        if left <= 0.0 {
            break;
        }
        let take = left.min(u.remaining_thickness_m);
        u.remaining_thickness_m -= take;
        left -= take;
    }
    let cid = carriers.stable_id[i];
    if let Some(rec) = structure.get_mut(&cid) {
        rec.top_z_m -= thickness_m;
        rec.eroded_m += thickness_m;
        let mut key = cid.0.to_le_bytes().to_vec();
        key.push(0xE0);
        rec.records.push(DatedEvent {
            id: StableId::derive("core.v3.unconformity", ctx.params.seed(), epoch, &key),
            time_s: t_s,
            event: StructuralEvent::Unconformity {
                surface: Surface {
                    elevation_m: rec.top_z_m,
                    gradient: [0.0; 2],
                },
            },
        });
    }
    let _ = ctx;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Sea level and the freshwater inventory.
// ---------------------------------------------------------------------------------------------

/// Flotation-corrected, zero-double-loading sea-level solve on the current unloaded bed.
pub fn sea_level_stage(
    ctx: &EngineContext,
    s: &mut SurfaceCarried,
    hydro: &mut HydroCarried,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let seed_cell = (0..n)
        .min_by(|&a, &b| s.bed_m[a].total_cmp(&s.bed_m[b]).then(a.cmp(&b)))
        .ok_or_else(|| DeepTimeError::invalid_config("empty mesh"))? as u32;
    let zeros = vec![0.0; n];
    let baseline = SeaLevelBaseline::from_loaded(
        &ctx.grid,
        &s.bed_m,
        &zeros,
        &zeros,
        vec![seed_cell],
        ctx.params.hydrology.densities,
    )?;
    let before = hydro.inventory.total_mass_kg();
    let sea = solve_and_book(&ctx.grid, &baseline, &s.ice_m, &mut hydro.inventory)
        .map_err(|e| e.with_context("hydrology.sea_level", log.epoch))?;
    log.budget(
        "hydrology.sea_level",
        "freshwater_kg",
        before,
        hydro.inventory.total_mass_kg(),
        0.0,
        1e-12,
    )?;
    log.closure(
        "hydrology.sea_level",
        "freshwater_inventory_closure",
        hydro.inventory.closure_error_rel(),
        1e-12,
    )?;
    s.ocean = sea.ocean.clone();
    s.water_depth_m = sea.water_depth_m.clone();
    s.sea_level_m = sea.sea_level_m;
    s.previous_elevation_m = std::mem::take(&mut s.elevation_m);
    s.elevation_m = published_elevation(ctx, &sea.bed_m, sea.sea_level_m);
    log.metric("hydrology", "sea_level_m", sea.sea_level_m, "m");
    log.digest("hydrology.sea_level", "elevation_m", &s.elevation_m)?;
    Ok(())
}

/// Elevation above the preset datum from a loaded bed.
pub fn published_elevation(ctx: &EngineContext, bed: &[f64], sea_level_m: f64) -> Vec<f64> {
    let datum = match ctx.params.hydrology.datum {
        ElevationDatum::SeaLevel => sea_level_m,
        ElevationDatum::MeanSurface => {
            let area: f64 = ctx.mesh.area_m2.iter().sum();
            bed.iter()
                .zip(&ctx.mesh.area_m2)
                .map(|(z, a)| z * a)
                .sum::<f64>()
                / area
        }
    };
    bed.iter().map(|z| z - datum).collect()
}

/// Initial empty freshwater inventory holding the preset's surface water in the ocean.
pub fn init_inventory(ctx: &EngineContext) -> DeepTimeResult<FreshwaterInventory> {
    FreshwaterInventory::new(ctx.params.hydrology.surface_water_kg)
}

// ---------------------------------------------------------------------------------------------
// Climate.
// ---------------------------------------------------------------------------------------------

fn planet_climate(ctx: &EngineContext, body: &PlanetBodyParams) -> PlanetClimate {
    PlanetClimate {
        gravity_m_s2: body.gravity_m_s2,
        omega_rad_s: std::f64::consts::TAU / body.rotation_period_s,
        surface_pressure_pa: ctx.params.climate.surface_pressure_pa,
    }
}

/// Insolation calendar of the epoch from the body parameters.
pub fn calendar(
    ctx: &EngineContext,
    body: &PlanetBodyParams,
) -> DeepTimeResult<InsolationCalendar> {
    let a = ctx.params.climate.semi_major_axis_m;
    let orbit = StellarOrbit {
        luminosity_w: body.solar_constant_w_m2 * 4.0 * std::f64::consts::PI * a * a,
        semi_major_axis_m: a,
    };
    let el = OrbitalElements {
        eccentricity: body.eccentricity,
        obliquity_rad: body.obliquity_rad,
        perihelion_longitude_rad: OrbitalElements::earth_present().perihelion_longitude_rad,
    };
    InsolationCalendar::new(&orbit, &el, 12 * ctx.params.climate.ebm.steps_per_month)
}

pub fn init_climate(ctx: &EngineContext) -> DeepTimeResult<ClimateCarried> {
    let n = ctx.n();
    let c = &ctx.params.climate;
    let t0 = c.initial_surface_temp_k;
    let t_slab = t0.max(c.ebm.freezing_k);
    Ok(ClimateCarried {
        t_land_k: vec![t0; n],
        t_ocean_air_k: vec![t0; n],
        t_slab_k: vec![t_slab; n],
        sea_ice_m: vec![0.0; n],
        deep: DeepOcean::new(t_slab.min(300.0), c.deep_ocean_heat_capacity_j_k)?,
        land_frac: vec![1.0; n],
        land_albedo: vec![c.initial_land_albedo; n],
        surface_albedo: vec![c.initial_land_albedo; n],
        mean_temp_k: vec![t0; n],
        seasonal_amplitude_k: vec![0.0; n],
        precip_m_s: vec![0.0; n],
        runoff_m_s: vec![0.0; n],
        pet_m_yr: vec![0.0; n],
        aridity: vec![0.0; n],
        koppen: vec![KoppenClass::Ocean as u16; n],
        glaciated: vec![false; n],
        wind_east_m_s: vec![0.0; n],
        wind_north_m_s: vec![0.0; n],
        rgb: vec![0; n],
        land_cover_class: vec![0; n],
        global_mean_t_k: t0,
        hadley_extent_rad: 0.0,
        ebm_rel_error: 0.0,
    })
}

fn pack_rgb(c: [u8; 3]) -> u32 {
    (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2])
}

fn area_mean(ctx: &EngineContext, v: &[f64]) -> f64 {
    let area: f64 = ctx.mesh.area_m2.iter().sum();
    v.iter()
        .zip(&ctx.mesh.area_m2)
        .map(|(x, a)| x * a)
        .sum::<f64>()
        / area
}

/// Climate stage. Returns the epoch insolation calendar (used by the carbon ledger).
pub fn climate_stage(
    ctx: &EngineContext,
    st: &mut CoupledState,
    body: &PlanetBodyParams,
    log: &mut EpochLog,
) -> DeepTimeResult<InsolationCalendar> {
    let cal = calendar(ctx, body)?;
    let n = ctx.n();
    let planet = planet_climate(ctx, body);
    let new_land: Vec<f64> = st
        .surface
        .ocean
        .iter()
        .map(|&o| if o { 0.0 } else { 1.0 })
        .collect();
    match ctx.params.climate.scheme {
        ClimateScheme::TwoTierEbm => {
            // The EBM ocean is the set of connected seas with at least two cells: a one-cell
            // sea has no internal gyre or overturning flux and enters the energy balance as a
            // lake on the land tile (it remains ocean for hydrology and sea level).
            let wet: Vec<bool> = new_land.iter().map(|&l| l < 0.5).collect();
            let basins = connected_wet_basins(&ctx.mesh, &wet)?;
            let mut ebm_land = new_land;
            let mut lakes = 0usize;
            for members in &basins.cells {
                if members.len() < 2 {
                    for &c in members {
                        ebm_land[c as usize] = 1.0;
                        lakes += 1;
                    }
                }
            }
            log.metric(
                "climate",
                "ebm_single_cell_seas_as_lakes",
                lakes as f64,
                "1",
            );
            two_tier(ctx, st, &planet, &cal, ebm_land, log)?
        }
        ClimateScheme::GrayRadiative {
            bond_albedo,
            optical_depth,
        } => gray(ctx, st, &planet, &cal, new_land, bond_albedo, optical_depth)?,
    }
    // Macro-era ice sheets: the perfectly plastic Nye (1952) profile of every contiguous ice
    // sheet, only where surface water exists to build ice.
    let hyd = &ctx.params.hydrology;
    let g = body.gravity_m_s2;
    let iced: Vec<bool> = (0..n)
        .map(|c| hyd.surface_water_kg > 0.0 && st.climate.glaciated[c] && !st.surface.ocean[c])
        .collect();
    st.surface.ice_m = nye_ice_sheets(
        &ctx.mesh,
        &iced,
        hyd.ice_yield_stress_pa,
        hyd.densities.ice_kg_m3,
        g,
    );
    log.metric(
        "climate",
        "global_mean_t_k",
        st.climate.global_mean_t_k,
        "K",
    );
    log.digest("climate", "mean_temp_k", &st.climate.mean_temp_k)?;
    log.digest("climate", "precip_m_s", &st.climate.precip_m_s)?;
    Ok(cal)
}

/// Ice thickness (m) of the contiguous ice sheets covering the `iced` cells.
///
/// A perfectly plastic ice sheet of basal yield stress `tau` stands at
/// `H(x) = sqrt(2 tau x / (rho_i g))` a distance `x` inside its margin (Nye 1952). The margin of
/// every sheet lies half way between an iced cell and its nearest ice-free neighbour; each
/// iced cell carries the mean of the profile over its own width `h` at its centre's distance
/// `d` from the margin, `sqrt(2 tau / (rho_i g)) * (2/3) ((d + h/2)^1.5 - (d - h/2)^1.5) / h`
/// (with `d - h/2` floored at zero). The volume of a sheet therefore converges with
/// resolution: a sheet is thin at its edges and thick only in its interior, instead of every
/// glaciated cell carrying the centre thickness of a cap one cell wide.
fn nye_ice_sheets(
    mesh: &deeptime_kernel::mesh::CubedSphere,
    iced: &[bool],
    tau_pa: f64,
    rho_ice: f64,
    g: f64,
) -> Vec<f64> {
    let n = mesh.cell_count();
    if !iced.iter().any(|&b| b) {
        return vec![0.0; n];
    }
    // Multi-source Dijkstra from the ice-free cells over the stencil graph (deterministic: the
    // heap orders by distance, then cell index).
    let mut dist = vec![f64::INFINITY; n];
    let mut heap = std::collections::BinaryHeap::new();
    for c in 0..n {
        if !iced[c] {
            dist[c] = 0.0;
            heap.push(std::cmp::Reverse((0u64, c)));
        }
    }
    let key = |d: f64| d.to_bits();
    while let Some(std::cmp::Reverse((dk, c))) = heap.pop() {
        let d = f64::from_bits(dk);
        if d > dist[c] {
            continue;
        }
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            let step = deeptime_kernel::mesh::dot3(mesh.pos[c], mesh.pos[j])
                .clamp(-1.0, 1.0)
                .acos()
                * mesh.radius_m();
            let nd = d + step;
            if nd < dist[j] {
                dist[j] = nd;
                heap.push(std::cmp::Reverse((key(nd), j)));
            }
        }
    }
    let scale = (2.0 * tau_pa / (rho_ice * g)).sqrt();
    (0..n)
        .map(|c| {
            if !iced[c] || !dist[c].is_finite() {
                return 0.0;
            }
            let h = mesh.cell_spacing_m(c);
            // Distance of the cell centre from the margin, half way to the ice-free centre.
            let d = (dist[c] - 0.5 * h).max(0.5 * h);
            let hi = d + 0.5 * h;
            let lo = (d - 0.5 * h).max(0.0);
            scale * (2.0 / 3.0) * (hi.powf(1.5) - lo.powf(1.5)) / h
        })
        .collect()
}

fn two_tier(
    ctx: &EngineContext,
    st: &mut CoupledState,
    planet: &PlanetClimate,
    cal: &InsolationCalendar,
    new_land: Vec<f64>,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let p = &ctx.params.climate;
    let mesh = &ctx.mesh;
    let c = &mut st.climate;
    let mut state = EbmState {
        land_frac: c.land_frac.clone(),
        t_land_k: c.t_land_k.clone(),
        t_ocean_air_k: c.t_ocean_air_k.clone(),
        t_slab_k: c.t_slab_k.clone(),
        sea_ice_m: c.sea_ice_m.clone(),
        deep: c.deep,
    };
    if state.land_frac != new_land {
        let rep = state.shift_shoreline(mesh, &p.ebm, &new_land)?;
        log.budget(
            "climate.shoreline",
            "enthalpy_j",
            rep.enthalpy_before_j,
            rep.enthalpy_after_j,
            0.0,
            1e-10,
        )?;
    }
    let ops = EbmOperators::build(mesh, planet, &p.ebm, &state)?;
    let elev = &st.surface.elevation_m;
    let land_albedo: Vec<f64> = (0..n)
        .map(|i| c.land_albedo[i] + st.surface.albedo_offset[i])
        .collect();
    let surface = EbmSurface {
        land_elevation_m: elev.iter().map(|z| z.max(0.0)).collect(),
        glacier_frac: st
            .surface
            .ice_m
            .iter()
            .map(|&h| if h > 0.0 { 1.0 } else { 0.0 })
            .collect(),
        land_albedo,
    };
    let pco2 = st.carbon.as_ref().map(|k| k.pco2_ppm).unwrap_or(p.co2_ppm);
    let forcing = EbmForcing {
        calendar: cal,
        pco2_ppm: pco2,
        year_s: YEAR_S,
    };
    let mut clim = None;
    for _ in 0..p.ebm_years_per_epoch {
        let year = run_year(mesh, planet, &p.ebm, &surface, &ops, &mut state, &forcing)
            .map_err(|e| e.with_context("climate.ebm", log.epoch))?;
        log.budget(
            "climate.ebm",
            "ebm_enthalpy_j",
            year.ledger.enthalpy_start_j,
            year.ledger.enthalpy_end_j,
            year.ledger.forcing_j,
            1e-9,
        )?;
        c.ebm_rel_error = year.ledger.rel_error;
        clim = Some(year);
    }
    let clim = clim.ok_or_else(|| DeepTimeError::invalid_config("no EBM year was run"))?;
    let mut winds = Vec::with_capacity(12);
    for m in 0..12 {
        let itcz = itcz_latitude(mesh, planet, &clim.monthly_t_air_k[m], &p.circulation)?;
        winds.push(moisture_winds(
            mesh,
            planet,
            &ops.profile,
            itcz,
            &clim.monthly_t_air_k[m],
            &p.circulation,
        ));
    }
    let elev_ice: Vec<f64> = (0..n).map(|i| elev[i] + st.surface.ice_m[i]).collect();
    let relief: Vec<f64> = (0..n)
        .map(|i| {
            let s = mesh.stencil_of(i);
            let mean = s.iter().map(|&j| elev[j as usize]).sum::<f64>() / s.len() as f64;
            (elev[i] - mean).abs()
        })
        .collect();
    let sweep = run_topography_sweep(
        mesh,
        planet,
        &SweepInputs {
            elevation_m: &elev_ice,
            land_frac: &new_land,
            subgrid_relief_m: &relief,
            monthly_t_air_k: &clim.monthly_t_air_k,
            monthly_sst_k: &clim.monthly_sst_k,
            monthly_insolation_w_m2: &clim.monthly_insolation_w_m2,
            monthly_wind_m_s: &winds,
            surface_albedo: &c.surface_albedo,
        },
        &p.sweep,
    )
    .map_err(|e| e.with_context("climate.sweep", log.epoch))?;
    log.closure(
        "climate.sweep",
        "sweep_water_budget",
        sweep.water_budget_rel_residual,
        1e-6,
    )?;
    let sea_ice: Vec<f64> = (0..n)
        .map(|i| (0..12).map(|m| clim.monthly_ice_cover[m][i]).sum::<f64>() / 12.0)
        .collect();
    let glacier: Vec<f64> = sweep
        .glaciated
        .iter()
        .map(|&g| if g { 1.0 } else { 0.0 })
        .collect();
    let comp = render_composite(
        mesh,
        &ctx.reflectance,
        &sweep,
        &SatelliteInputs {
            elevation_m: &elev_ice,
            land_frac: &new_land,
            sea_ice_cover: &sea_ice,
            glacier_frac: &glacier,
            bio_cover: p.bio_cover,
        },
    )?;
    c.t_land_k = state.t_land_k;
    c.t_ocean_air_k = state.t_ocean_air_k;
    c.t_slab_k = state.t_slab_k;
    c.sea_ice_m = state.sea_ice_m;
    c.deep = state.deep;
    c.land_frac = new_land;
    c.land_albedo = comp.land_albedo.clone();
    c.surface_albedo = comp.surface_albedo.clone();
    c.rgb = comp.rgb.iter().map(|&px| pack_rgb(px)).collect();
    c.land_cover_class = comp
        .land_cover_class
        .iter()
        .map(|&v| u16::from(v))
        .collect();
    c.mean_temp_k = (0..n)
        .map(|i| (0..12).map(|m| sweep.monthly_t_surf_k[m][i]).sum::<f64>() / 12.0)
        .collect();
    c.seasonal_amplitude_k = (0..n)
        .map(|i| {
            let (lo, hi) = (0..12).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), m| {
                let t = sweep.monthly_t_surf_k[m][i];
                (l.min(t), h.max(t))
            });
            0.5 * (hi - lo)
        })
        .collect();
    c.precip_m_s = sweep
        .annual_precip_mm
        .iter()
        .map(|mm| mm * 1e-3 / YEAR_S)
        .collect();
    c.runoff_m_s = sweep
        .annual_runoff_mm
        .iter()
        .map(|mm| mm * 1e-3 / YEAR_S)
        .collect();
    c.pet_m_yr = sweep.annual_pet_mm.iter().map(|mm| mm * 1e-3).collect();
    c.aridity = sweep.aridity.clone();
    c.koppen = sweep.koppen.iter().map(|&k| k as u16).collect();
    // Glaciation is an inception criterion on the ice-free bed: land whose bed rises above
    // the equilibrium-line altitude accumulates ice. Testing the ice surface instead made every
    // cell that was ever glaciated stand on its own cap, high enough to keep itself above the
    // ELA whatever the climate did (a one-way ratchet whose height, and so whose sea-level
    // drawdown, grew with the cell size).
    c.glaciated = (0..n)
        .map(|i| c.land_frac[i] >= 0.5 && elev[i] > sweep.ela_m[i])
        .collect();
    c.wind_east_m_s = (0..n)
        .map(|i| winds.iter().map(|w| w[i][0]).sum::<f64>() / 12.0)
        .collect();
    c.wind_north_m_s = (0..n)
        .map(|i| winds.iter().map(|w| w[i][1]).sum::<f64>() / 12.0)
        .collect();
    c.global_mean_t_k = area_mean(ctx, &c.mean_temp_k);
    c.hadley_extent_rad = ops.profile.hadley_lat_rad;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn gray(
    ctx: &EngineContext,
    st: &mut CoupledState,
    planet: &PlanetClimate,
    cal: &InsolationCalendar,
    new_land: Vec<f64>,
    bond_albedo: f64,
    optical_depth: f64,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let p = &ctx.params.climate;
    let mesh = &ctx.mesh;
    let c = &mut st.climate;
    let hadley = if p.surface_pressure_pa > 0.0 {
        hadley_extent(
            planet,
            mesh.radius_m(),
            c.global_mean_t_k,
            p.circulation.delta_h,
        )
    } else {
        0.0
    };
    // Fraction of the meridional and seasonal contrast erased by the overturning circulation.
    let redistribution = (hadley / std::f64::consts::FRAC_PI_2).clamp(0.0, 1.0);
    let lats: Vec<f64> = mesh.pos.iter().map(|&q| lat_lon(q).0).collect();
    let s_bar = area_mean(
        ctx,
        &lats.iter().map(|&l| cal.annual_mean(l)).collect::<Vec<_>>(),
    );
    let greenhouse = 1.0 + 0.75 * optical_depth;
    let mut monthly = vec![[0.0f64; 12]; n];
    for i in 0..n {
        let albedo = bond_albedo + st.surface.albedo_offset[i];
        if !(0.0..=1.0).contains(&albedo) {
            return Err(DeepTimeError::invalid_config(format!(
                "surface albedo {albedo} outside [0, 1] at cell {i}"
            )));
        }
        let q_int = st.surface.heat_flow_w_m2[i].max(0.0);
        for (m, slot) in monthly[i].iter_mut().enumerate() {
            let s = (1.0 - redistribution) * cal.monthly_mean(m, lats[i]) + redistribution * s_bar;
            let absorbed = (1.0 - albedo) * s + q_int;
            let t = (absorbed * greenhouse / STEFAN_BOLTZMANN).powf(0.25);
            if !(t.is_finite() && t > 0.0) {
                return Err(DeepTimeError::numerical_divergence(
                    "climate.gray",
                    0,
                    format!("non-physical gray surface temperature {t}"),
                ));
            }
            *slot = t;
        }
    }
    c.land_frac = new_land;
    c.mean_temp_k = monthly
        .iter()
        .map(|t| t.iter().sum::<f64>() / 12.0)
        .collect();
    c.seasonal_amplitude_k = monthly
        .iter()
        .map(|t| {
            let hi = t.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let lo = t.iter().copied().fold(f64::INFINITY, f64::min);
            0.5 * (hi - lo)
        })
        .collect();
    c.t_land_k = c.mean_temp_k.clone();
    c.t_ocean_air_k = c.mean_temp_k.clone();
    c.koppen = (0..n)
        .map(|i| {
            if st.surface.ocean[i] {
                KoppenClass::Ocean as u16
            } else {
                let t_c: [f64; 12] = std::array::from_fn(|m| monthly[i][m] - KELVIN);
                classify(&t_c, &[0.0; 12], &summer_months(lats[i])) as u16
            }
        })
        .collect();
    c.precip_m_s = vec![0.0; n];
    c.runoff_m_s = vec![0.0; n];
    c.pet_m_yr = vec![0.0; n];
    c.aridity = vec![0.0; n];
    c.glaciated = vec![false; n];
    let winds = if hadley > 0.0 {
        ZonalWindProfile::new(hadley, &p.circulation)?.cell_winds(mesh)
    } else {
        vec![[0.0, 0.0]; n]
    };
    c.wind_east_m_s = winds.iter().map(|w| w[0]).collect();
    c.wind_north_m_s = winds.iter().map(|w| w[1]).collect();
    c.global_mean_t_k = area_mean(ctx, &c.mean_temp_k);
    c.hadley_extent_rad = hadley;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Carbon-silicate cycle.
// ---------------------------------------------------------------------------------------------

fn band_land(ctx: &EngineContext, land_frac: &[f64], bands: usize) -> Vec<f64> {
    let mut land = vec![0.0; bands];
    let mut area = vec![0.0; bands];
    let dx = 2.0 / bands as f64;
    for (c, p) in ctx.mesh.pos.iter().enumerate() {
        let k = (((p[1] + 1.0) / dx) as usize).min(bands - 1);
        land[k] += land_frac[c] * ctx.mesh.area_m2[c];
        area[k] += ctx.mesh.area_m2[c];
    }
    land.iter()
        .zip(&area)
        .map(|(l, a)| if *a > 0.0 { l / a } else { 0.0 })
        .collect()
}

/// Global kinematic spreading rate `sum_c A_c max(div v, 0)` (m^2/s): the area of new ridge
/// and rift lithosphere produced per second. Unlike a sum over classified boundary cells it is
/// smooth in time and resolution, so tectonic degassing does not jump when a cell crosses the
/// boundary classifier threshold.
fn spreading_rate_m2_s(ctx: &EngineContext, st: &CoupledState) -> f64 {
    st.tectonics
        .div_v_s
        .iter()
        .zip(&ctx.mesh.area_m2)
        .map(|(d, a)| a * d.max(0.0))
        .sum()
}

/// Background denudation rate of low-relief cratons (m/yr).
pub const CRATON_EROSION_M_YR: f64 = 1.0e-4;
/// Elevation scale of relief-driven erosion (m): denudation grows as
/// `E0 (1 + (h / h_e)^2)` with land elevation `h` above sea level, so a 3 km range erodes about
/// 5x and a 5 km range about 12x faster than a craton (Montgomery and Brandon 2002: denudation
/// rises steeply with mean relief).
pub const EROSION_RELIEF_SCALE_M: f64 = 1_500.0;

/// Land-area-weighted denudation rate of each equal-area zonal band (m/yr), from local
/// topographic relief and supply-limited elevation (West et al. 2005; Montgomery & Brandon 2002).
/// Ice-covered land (`ice_m > 10 m`) is shielded from open-air silicate weathering, providing the
/// physical Walker-Kasting-Hays negative feedback that prevents runaway snowball collapse.
fn band_erosion(ctx: &EngineContext, st: &CoupledState, bands: usize) -> Vec<f64> {
    let mut num = vec![0.0; bands];
    let mut den = vec![0.0; bands];
    let dx = 2.0 / bands as f64;
    for (c, p) in ctx.mesh.pos.iter().enumerate() {
        let k = (((p[1] + 1.0) / dx) as usize).min(bands - 1);
        let w = st.climate.land_frac[c] * ctx.mesh.area_m2[c];
        if w <= 0.0 {
            continue;
        }
        // Ice sheets shield bedrock from chemical weathering.
        let ice_shield = 1.0 - (st.surface.ice_m[c] / 100.0).clamp(0.0, 0.95);
        let z = st.surface.elevation_m[c].max(0.0);
        let relief = ctx
            .mesh
            .stencil_of(c)[1..]
            .iter()
            .map(|&j| (st.surface.elevation_m[j as usize] - z).abs())
            .fold(0.0_f64, f64::max);
        let r_norm = relief / EROSION_RELIEF_SCALE_M;
        let h_norm = z / EROSION_RELIEF_SCALE_M;
        // Supply-limited kinetic + relief boost: steep active mountain belts boost weathering
        // ~4-6x while elevated flat cratons saturate cleanly instead of diverging quadratically.
        let boost = 1.0 + 3.0 * (r_norm / (1.0 + 0.5 * r_norm)) + 1.2 * (h_norm / (1.0 + 0.5 * h_norm));
        num[k] += w * CRATON_EROSION_M_YR * boost * ice_shield;
        den[k] += w;
    }
    num.iter()
        .zip(&den)
        .map(|(n, d)| if *d > 0.0 { n / d } else { CRATON_EROSION_M_YR })
        .collect()
}

fn zonal(
    ctx: &EngineContext,
    st: &CoupledState,
    cal: &InsolationCalendar,
    law: deeptime_physics::climate::carbon::WeatheringLaw,
) -> DeepTimeResult<ZonalEbm> {
    let cfg = ctx.params.carbon.as_ref().ok_or_else(|| {
        DeepTimeError::invalid_config("carbon stage requested without a carbon config")
    })?;
    let bands = cfg.zonal_bands;
    ZonalEbm::new(
        cfg.zonal.clone(),
        law,
        cal,
        ctx.spec.radius_m,
        band_land(ctx, &st.climate.land_frac, bands),
        vec![1.0; bands],
        band_erosion(ctx, st, bands),
        cfg.cation_mol_m3,
    )
}

/// Calibrates the weathering kinetics so silicate weathering balances the reference degassing
/// at the initial CO2 and the current land relief. Ridge degassing scales with the kinetic
/// spreading rate relative to the preset reference rate, so a planet whose lid has not yet
/// organized degasses less than the reference until its plates speed up.
pub fn init_carbon(
    ctx: &EngineContext,
    st: &CoupledState,
    cal: &InsolationCalendar,
) -> DeepTimeResult<Option<CarbonCarried>> {
    let Some(cfg) = &ctx.params.carbon else {
        return Ok(None);
    };
    let pco2 = ctx.params.climate.co2_ppm;
    let mut z = zonal(ctx, st, cal, cfg.law)?;
    let warm = z.uniform_state(ctx.params.climate.initial_surface_temp_k);
    let eq = z.calibrate_kinetics(pco2, &warm, cfg.reference_degassing_mol_yr)?;
    let area: f64 = ctx.mesh.area_m2.iter().sum();
    let ridge = cfg.reference_spreading_per_myr * area / MYR_S;
    let arc = st.tectonics.last_arc_m3_s;
    let ridge_share = if arc > 0.0 { cfg.ridge_fraction } else { 1.0 };
    let spreading = spreading_rate_m2_s(ctx, st);
    if !(spreading.is_finite() && spreading >= 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "climate.carbon",
            0,
            format!("non-physical epoch-0 spreading rate {spreading} m^2/s"),
        ));
    }
    let degassing =
        cfg.reference_degassing_mol_yr * (ridge_share * spreading / ridge + (1.0 - ridge_share));
    Ok(Some(CarbonCarried {
        inventory_mol: cfg.reservoir.inventory_mol(pco2),
        pco2_ppm: pco2,
        zonal_t_k: eq.t_k,
        zonal_equilibrated: eq.equilibrated,
        law: z.law,
        reference_ridge_m2_s: ridge,
        reference_arc_m3_s: arc,
        ridge_share,
        last_degassing_mol_yr: degassing,
        last_silicate_mol_yr: cfg.reference_degassing_mol_yr,
    }))
}

/// Implicit (backward-Euler) carbon-silicate step with degassing scaled by tectonic activity.
pub fn carbon_stage(
    ctx: &EngineContext,
    st: &mut CoupledState,
    cal: &InsolationCalendar,
    lip_volume_m3: f64,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let Some(cfg) = &ctx.params.carbon else {
        return Ok(());
    };
    let Some(carbon) = st.carbon.clone() else {
        return Err(DeepTimeError::invalid_config(
            "carbon config present but carbon state missing",
        ));
    };
    let dt_yr = yr(ctx.dt_s());
    let f0 = cfg.reference_degassing_mol_yr;
    let ridge = spreading_rate_m2_s(ctx, st) / carbon.reference_ridge_m2_s;
    let arc = if carbon.ridge_share < 1.0 {
        st.tectonics.last_arc_m3_s / carbon.reference_arc_m3_s
    } else {
        0.0
    };
    let fluxes = CarbonFluxes {
        ridge_mol_yr: f0 * carbon.ridge_share * ridge,
        arc_mol_yr: f0 * (1.0 - carbon.ridge_share) * arc,
        lip_mol_yr: lip_volume_m3 * cfg.lip_co2_mol_m3 / dt_yr,
        ..CarbonFluxes::default()
    };
    let z = zonal(ctx, st, cal, carbon.law)?;
    let prior = ZonalState {
        t_k: carbon.zonal_t_k.clone(),
        equilibrated: carbon.zonal_equilibrated,
    };
    let r = implicit_carbon_step(
        &cfg.reservoir,
        &z,
        &prior,
        carbon.inventory_mol,
        &fluxes,
        dt_yr,
        &cfg.step,
    )
    .map_err(|e| e.with_context("climate.carbon", log.epoch))?;
    let mut silicate = 0.0;
    for e in &r.ledger {
        log.flux_budget(
            "climate.carbon",
            "carbon_mol",
            e.inventory_before_mol,
            e.inventory_after_mol,
            &[
                e.dt_yr * e.degassing_mol_yr,
                -e.dt_yr * e.organic_net_mol_yr,
                -e.dt_yr * e.silicate_mol_yr,
            ],
            cfg.step.closure_tol,
        )?;
        silicate = e.silicate_mol_yr;
    }
    st.carbon = Some(CarbonCarried {
        inventory_mol: r.inventory_mol,
        pco2_ppm: r.pco2_ppm,
        zonal_t_k: r.state.t_k,
        zonal_equilibrated: r.state.equilibrated,
        last_degassing_mol_yr: fluxes.degassing(),
        last_silicate_mol_yr: silicate,
        ..carbon
    });
    log.metric("climate.carbon", "pco2_ppm", r.pco2_ppm, "ppm");
    log.digest("climate.carbon", "carbon", &st.carbon)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Hydrology: routing, lakes, evaporites, fluvial, knickpoints, escarpments.
// ---------------------------------------------------------------------------------------------

pub fn init_hydro(ctx: &EngineContext) -> DeepTimeResult<HydroCarried> {
    let n = ctx.n();
    Ok(HydroCarried {
        inventory: init_inventory(ctx)?,
        previous_receiver: None,
        network: None,
        knickpoints: KnickpointStore::default(),
        escarpments: Vec::new(),
        discharge_m3_s: vec![0.0; n],
        lake_depth_m: vec![0.0; n],
        evaporite_m: vec![0.0; n],
        incision_m: vec![0.0; n],
        playa_cells: Vec::new(),
        previous_sea_level_m: None,
        fluvial_eroded_m3: 0.0,
        fluvial_closure_rel: 0.0,
        sink_m3: vec![0.0; n],
    })
}

/// Deposited material of a marine or terrestrial cell from its climate.
fn deposit_material(ctx: &EngineContext, st: &CoupledState, c: usize) -> MaterialId {
    let m = &ctx.mats;
    let t = st.climate.mean_temp_k[c];
    if st.surface.ocean[c] {
        let depth = st.surface.water_depth_m[c];
        if t > 293.0 && depth < 200.0 {
            m.marine_carbonate
        } else if depth < 3_000.0 {
            m.marine_mud
        } else {
            // Deep, poorly ventilated basins preserve organic matter.
            m.organic_shale
        }
    } else if st.surface.ice_m[c] > 0.0 {
        m.glacial
    } else if st.climate.precip_m_s[c] * YEAR_S > 1.5 && t > 285.0 {
        m.coal
    } else {
        m.terrestrial_clastic
    }
}

/// Hydrology stage on the macro clock.
pub fn hydrology_stage(
    ctx: &EngineContext,
    st: &mut CoupledState,
    t0: f64,
    t1: f64,
    epoch: u64,
    log: &mut EpochLog,
) -> DeepTimeResult<()> {
    let n = ctx.n();
    let hp = &ctx.params.hydrology;
    let dt_yr = yr(t1 - t0);
    let loaded_bed: Vec<f64> = (0..n)
        .map(|c| st.surface.elevation_m[c] + st.surface.ice_m[c])
        .collect();
    let runoff: Vec<f64> = st.climate.runoff_m_s.iter().map(|r| r * YEAR_S).collect();
    let solute = vec![hp.solute_kg_m3; n];
    // Routing sea level in the published datum (dry worlds: below every cell, no ocean).
    let sea_rel = match hp.datum {
        ElevationDatum::SeaLevel => 0.0,
        ElevationDatum::MeanSurface => {
            loaded_bed.iter().copied().fold(f64::INFINITY, f64::min) - 1.0
        }
    };
    let drainage = route(
        &ctx.grid,
        &RoutingInputs {
            surface_m: &loaded_bed,
            ocean: &st.surface.ocean,
            sea_level_m: sea_rel,
            runoff_m_yr: &runoff,
            lake_evaporation_m_yr: &st.climate.pet_m_yr,
            solute_kg_m3: &solute,
            previous_receiver: st.hydro.previous_receiver.as_deref(),
        },
        &hp.routing,
    )
    .map_err(|e| e.with_context("hydrology.route", epoch))?;

    // Evaporites in closed lakes and playas.
    let mut evap = vec![0.0; n];
    let evap_kg = drainage
        .deposit_evaporites(&ctx.grid, &hp.routing, dt_yr, &mut evap)
        .map_err(|e| e.with_context("hydrology.evaporites", epoch))?;
    log.metric("hydrology", "evaporite_kg", evap_kg, "kg");

    // Fluvial incision / deposition with base cells held fixed.
    let mut h = loaded_bed.clone();
    let base: Vec<bool> = (0..n)
        .map(|c| {
            st.surface.ocean[c]
                || drainage.lake_of_cell[c] != NO_CELL
                || drainage.receiver[c] == NO_CELL
                || st.surface.ice_m[c] > 0.0
        })
        .collect();
    let uplift = vec![0.0; n];
    let rep = FluvialSolver::new(hp.stream_power)?
        .advance(
            &ctx.grid,
            &FluvialInputs {
                drainage: &drainage,
                base: &base,
                base_level_m: &loaded_bed,
                uplift_m_yr: &uplift,
            },
            &mut h,
            dt_yr,
        )
        .map_err(|e| e.with_context("hydrology.fluvial", epoch))?;

    // Material-frame bookkeeping (cell c is carrier c after reconciliation).
    let rock_before = st.carriers.rock_volume();
    let mut eroded = 0.0;
    let mut deposited = 0.0;
    let mut evaporite_m3 = 0.0;
    for c in 0..n {
        let dz = h[c] - loaded_bed[c];
        let a = st.carriers.area_m2[c];
        if dz < 0.0 {
            let (s, f, m) = thicknesses(&st.carriers, c);
            let available = s + f + m;
            let cut = -dz;
            if cut > available {
                return Err(DeepTimeError::conservation_violation(
                    "hydrology.fluvial",
                    epoch,
                    format!("fluvial cut {cut} m exceeds column {available} m at cell {c}"),
                ));
            }
            erode_column(ctx, &mut st.carriers, &mut st.structure, c, cut, t1, epoch)?;
            st.hydro.incision_m[c] += cut;
            eroded += cut * a;
        }
        let sink = rep.sediment_to_sink_m3[c].max(0.0);
        let add = dz.max(0.0) + sink / a;
        st.surface.elevation_m[c] = h[c] - st.surface.ice_m[c] + sink / a;
        if add > 0.0 {
            let mat = deposit_material(ctx, st, c);
            deposit_unit(
                ctx,
                &mut st.carriers,
                &mut st.structure,
                c,
                mat,
                add,
                t1,
                epoch,
                1,
            )?;
            deposited += add * a;
        }
        if evap[c] > 0.0 {
            deposit_unit(
                ctx,
                &mut st.carriers,
                &mut st.structure,
                c,
                ctx.mats.evaporite,
                evap[c],
                t1,
                epoch,
                2,
            )?;
            evaporite_m3 += evap[c] * a;
            st.hydro.evaporite_m[c] += evap[c];
        }
    }
    let fluvial_net = deposited - eroded;
    st.rock.fluvial_net_m3 += fluvial_net;
    st.rock.evaporite_m3 += evaporite_m3;
    log.budget(
        "hydrology.fluvial",
        "rock_volume_m3",
        rock_before,
        st.carriers.rock_volume(),
        fluvial_net + evaporite_m3,
        1e-9,
    )?;
    st.hydro.fluvial_eroded_m3 = eroded;
    st.hydro.fluvial_closure_rel = if eroded > 0.0 {
        (deposited - eroded).abs() / eroded
    } else {
        0.0
    };
    log.metric(
        "hydrology.fluvial",
        "fluvial_transport_closure_rel",
        st.hydro.fluvial_closure_rel,
        "1",
    );
    st.hydro.sink_m3 = rep.sediment_to_sink_m3.clone();
    st.hydro.discharge_m3_s = outflow_m3_s(&drainage.discharge_m3_yr);
    let mut lake_depth = vec![0.0; n];
    let mut playas = Vec::new();
    for lake in &drainage.lakes {
        for &(cell, _) in &lake.cells {
            lake_depth[cell as usize] = (lake.level_m - loaded_bed[cell as usize]).max(0.0);
        }
        if lake.is_endorheic() {
            playas.push(lake.pit_cell);
        }
    }
    st.hydro.lake_depth_m = lake_depth;
    st.hydro.playa_cells = playas;

    // Knickpoints: re-bind to the new network, spawn at base-level falls, advance.
    let net = ReachNetwork::from_drainage(&ctx.grid, &drainage)?;
    if let Some(old) = &st.hydro.network {
        st.hydro.knickpoints.rebind(old, &net)?;
    }
    let drop = st
        .hydro
        .previous_sea_level_m
        .map_or(0.0, |prev| prev - st.surface.sea_level_m);
    if drop > hp.knickpoint_spawn_drop_m {
        let mut mouths: Vec<usize> = (0..n)
            .filter(|&c| {
                let r = net.receiver[c];
                !st.surface.ocean[c] && r != NO_CELL && st.surface.ocean[r as usize]
            })
            .collect();
        mouths.sort_by(|&a, &b| {
            net.discharge_m3_s[b]
                .total_cmp(&net.discharge_m3_s[a])
                .then(a.cmp(&b))
        });
        for &c in mouths.iter().take(3) {
            let width = 4.0 * net.discharge_m3_s[c].max(1.0).sqrt();
            st.hydro.knickpoints.spawn(
                &net,
                ctx.params.seed() ^ epoch,
                KnickpointCause::BaseLevelFall,
                hp.knickpoint_law,
                c as u32,
                0.5 * net.link_length_m[c],
                drop,
                width,
                yr(t1),
            )?;
        }
    }
    let kp = st
        .hydro
        .knickpoints
        .advance(&net, &hp.knickpoint_env, ctx.params.seed(), yr(t0), dt_yr)
        .map_err(|e| e.with_context("hydrology.knickpoints", epoch))?;
    log.metric(
        "hydrology.knickpoints",
        "excavated_m3",
        kp.sediment_source_m3.iter().sum(),
        "m^3",
    );
    st.hydro.network = Some(net);
    st.hydro.previous_receiver = Some(drainage.receiver.clone());
    st.hydro.previous_sea_level_m = Some(st.surface.sea_level_m);

    // Great escarpments on rifted continental margins.
    let b = &st.tectonics.boundaries;
    for seg in &b.segments {
        if seg.class != BoundaryClass::Rift || st.hydro.escarpments.iter().any(|e| e.id == seg.id) {
            continue;
        }
        let cont: Vec<u32> = seg
            .cells
            .iter()
            .copied()
            .filter(|&c| {
                thicknesses(&st.carriers, c as usize).1 > ctx.params.crust.continental_threshold_m
            })
            .collect();
        let Some(&c0) = cont.first() else {
            continue;
        };
        let c1 = cont
            .get(1)
            .copied()
            .unwrap_or_else(|| ctx.mesh.stencil_of(c0 as usize)[1]);
        let law = EscarpmentLaw {
            undercut_efficiency: 1.0,
            weak_erosion_m_yr: 15.0e-6,
            weak_slope: 0.3,
        };
        let mut front = EscarpmentFront::new(
            seg.id.0,
            vec![ctx.mesh.pos[c0 as usize], ctx.mesh.pos[c1 as usize]],
            true,
            300.0,
            300.0
                + (st.surface.elevation_m[c0 as usize] - st.surface.elevation_m[c1 as usize]).abs(),
            law,
            yr(t1),
        )?;
        front.id = seg.id;
        st.hydro.escarpments.push(front);
    }
    for e in st.hydro.escarpments.iter_mut() {
        if e.death_time_yr.is_none() {
            e.advance(ctx.spec.radius_m, dt_yr)?;
        }
    }
    log.digest("hydrology", "discharge_m3_s", &st.hydro.discharge_m3_s)?;
    log.digest("hydrology", "knickpoints", &st.hydro.knickpoints)?;
    Ok(())
}

/// Outflow discharge (m^3/s) from the routed net water balance (m^3/yr). A lake cell whose
/// evaporation exceeds its inflow has no outflow, so its outflow is zero, never negative.
pub fn outflow_m3_s(net_m3_yr: &[f64]) -> Vec<f64> {
    net_m3_yr.iter().map(|q| q.max(0.0) / YEAR_S).collect()
}
