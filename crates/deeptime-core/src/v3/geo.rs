// SPDX-License-Identifier: MPL-2.0
//! Solid-planet stages: initial crust, mantle (thermal 1D + buoyancy shell + plumes), the
//! continuum thin-sheet tectonics, the single carrier motion kernel with subduction / collision
//! / ridge-accretion reconciliation, and flexural column isostasy.

use super::context::{EngineContext, EpochLog};
use super::presets::{CrustScheme, YEAR_S};
use super::state::{CarrierStructure, MantleCarried, RockBudget, SegmentTracker, TectonicCarried};
use deeptime_kernel::column::{ColumnInput, ColumnOutput, FlexureSolver, mean_elevation};
use deeptime_kernel::mesh::{cross3, dot3};
use deeptime_model::{
    CausalEvent, DeepTimeError, DeepTimeResult, FieldId, InteriorProfile, MaterialId,
    PlanetBodyParams, SimEra, StableId, StrataStack, StrataUnit,
};
use deeptime_physics::mantle::ThermalForcing;
use deeptime_physics::mantle::{MYR_S, MantleShell, PlumePopulation, PlumeStep, ShellForcing};
use deeptime_physics::structure::Detachment;
use deeptime_physics::structure::{
    CrustColumn, CrustLayer, DatedEvent, FaultEvent, FaultKind, FoldEvent, MantleTectonite,
    Penrose, StructuralEvent, Surface,
};
use deeptime_physics::tectonics::{
    BoundaryClass, ColumnFields, SheetColumns, SlabState, TrenchLedger, classify_boundaries,
    damage_step, slab_forcing, solve_sheet, trench_inputs_from_boundaries,
};
use deeptime_runtime::{
    AnchoredStore, CancelToken, CarrierStore, ColumnValues, Executor, Philox4x64, RegisteredColumn,
    advect_carriers_and_anchored,
};
use std::collections::{BTreeMap, BTreeSet};

/// Catalog id of the advected `carrier.age_s` column.
pub const FIELD_CARRIER_AGE: FieldId = FieldId(5);
/// Convective temperature scale converting extension-channel basal heat flux into a buoyancy
/// swell anomaly relative to the mean convective flux (K).
pub const EXTENSION_SWELL_SCALE_K: f64 = 100.0;

fn unit(v: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    let n = dot3(v, v).sqrt();
    if !(n.is_finite() && n > 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "core.v3.geo",
            0,
            "degenerate direction",
        ));
    }
    Ok([v[0] / n, v[1] / n, v[2] / n])
}

/// Thickness of carrier `i` volumes (sediment, felsic, mafic) in metres.
pub fn thicknesses(c: &CarrierStore, i: usize) -> (f64, f64, f64) {
    let a = c.area_m2[i];
    (
        c.vol_sed_m3[i] / a,
        c.vol_felsic_m3[i] / a,
        c.vol_mafic_m3[i] / a,
    )
}

pub fn carrier_age_s(c: &CarrierStore, i: usize) -> DeepTimeResult<f64> {
    match c.columns.get(&FIELD_CARRIER_AGE).map(|col| &col.values) {
        Some(ColumnValues::F64(v)) => Ok(v[i]),
        _ => Err(DeepTimeError::invalid_config(
            "carrier.age_s column missing or mistyped",
        )),
    }
}

fn age_column_mut(c: &mut CarrierStore) -> DeepTimeResult<&mut Vec<f64>> {
    match c
        .columns
        .get_mut(&FIELD_CARRIER_AGE)
        .map(|col| &mut col.values)
    {
        Some(ColumnValues::F64(v)) => Ok(v),
        _ => Err(DeepTimeError::invalid_config(
            "carrier.age_s column missing or mistyped",
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Initial crust.
// ---------------------------------------------------------------------------------------------

/// Initial per-cell crust: `(continental, sed_m, felsic_m, mafic_m, age_s)`.
pub type InitialColumn = (bool, f64, f64, f64, f64);

/// Initial crust of every cell.
pub fn initial_crust(ctx: &EngineContext) -> DeepTimeResult<Vec<InitialColumn>> {
    let p = &ctx.params.crust;
    let n = ctx.n();
    let caps = p.continent_caps as u64;
    let f = ctx.spec.initial_felsic_fraction;
    let mut centers = Vec::new();
    if caps > 0 && f > 0.0 {
        for k in 0..caps {
            let rng = Philox4x64::new(ctx.params.seed(), "core.v3.continents", k, 0);
            centers.push(unit([
                rng.standard_normal(0),
                rng.standard_normal(1),
                rng.standard_normal(2),
            ])?);
        }
    }
    let cos_cap = (1.0 - 2.0 * f / caps.max(1) as f64).clamp(-1.0, 1.0);
    let cap_angle = cos_cap.acos();
    let ocean_dir = {
        let rng = Philox4x64::new(ctx.params.seed(), "core.v3.ocean_age", 0, 0);
        unit([
            rng.standard_normal(0),
            rng.standard_normal(1),
            rng.standard_normal(2),
        ])?
    };
    let mut dist = vec![0.0; n];
    let mut cont = vec![false; n];
    for c in 0..n {
        let pos = ctx.mesh.pos[c];
        let mut best = f64::INFINITY;
        for ctr in &centers {
            let ang = dot3(pos, *ctr).clamp(-1.0, 1.0).acos();
            best = best.min(ang - cap_angle);
        }
        cont[c] = best <= 0.0;
        dist[c] = best;
    }
    let max_d = dist
        .iter()
        .zip(&cont)
        .filter(|(_, c)| !**c)
        .map(|(d, _)| *d)
        .fold(0.0, f64::max);
    let [a0, a1] = p.oceanic_age_myr;
    let mut out = Vec::with_capacity(n);
    for c in 0..n {
        if cont[c] {
            out.push((
                true,
                p.continental_sediment_m,
                p.continental_felsic_m,
                p.continental_mafic_m,
                p.continental_age_myr * MYR_S,
            ));
        } else {
            let frac = if centers.is_empty() {
                0.5 * (1.0 + dot3(ctx.mesh.pos[c], ocean_dir))
            } else if max_d > 0.0 {
                1.0 - dist[c] / max_d
            } else {
                0.0
            };
            let age_myr = a0 + (a1 - a0) * frac;
            out.push((
                false,
                p.oceanic_sediment_m,
                0.0,
                p.oceanic_mafic_m,
                age_myr * MYR_S,
            ));
        }
    }
    Ok(out)
}

/// Builds the material-frame strata (bottom to top) and the matching chronological structural
/// record of one new column. Formation ids equal the deposition `DatedEvent` ids.
pub fn initial_column_record(
    ctx: &EngineContext,
    carrier: StableId,
    continental: bool,
    sed_m: f64,
    felsic_m: f64,
    mafic_m: f64,
    age_s: f64,
    birth_time_s: f64,
) -> DeepTimeResult<(StrataStack, CarrierStructure)> {
    let m = &ctx.mats;
    let mut layers: Vec<(MaterialId, f64)> = Vec::new();
    match ctx.params.crust.scheme {
        CrustScheme::IceShell => {
            layers.push((m.gabbro, felsic_m + mafic_m));
            layers.push((m.pelagic_sediment, sed_m));
        }
        CrustScheme::SilicatePenrose => {
            let crust = felsic_m + mafic_m;
            let interior = InteriorProfile {
                moho_depth_m: (sed_m + crust) as f32,
                lab_depth_m: (sed_m + crust + 80_000.0) as f32,
                ..InteriorProfile::earth_oceanic_default()
            };
            let column = if continental {
                CrustColumn::continental(interior, 0.0, [1.0, 1.0, 1.0])?
            } else {
                let age = age_s.max(1.0);
                CrustColumn::oceanic(
                    interior,
                    Penrose {
                        seafloor_age_s: age,
                        sedimentation_m_s: sed_m / age,
                        igneous_weights: [0.5, 1.5, 2.0, 2.5, 0.5],
                        mantle: MantleTectonite::DepletedHarzburgite,
                        hydrothermal_timescale_s: 10.0 * MYR_S,
                        water_penetration_m: 2_000.0,
                        connected_porosity_fraction: 0.1,
                    },
                )?
            };
            // Group the Penrose / continental architecture into units by 100 m sampling.
            let total = (sed_m + crust).max(0.0);
            let step = 100.0;
            let mut runs: Vec<(CrustLayer, f64)> = Vec::new();
            let mut z = 0.5 * step;
            while z < total {
                let layer = column.sample(z)?.layer;
                match runs.last_mut() {
                    Some((l, t)) if *l == layer => *t += step,
                    _ => runs.push((layer, step)),
                }
                z += step;
            }
            for (layer, t) in runs.into_iter().rev() {
                let mat = match layer {
                    CrustLayer::PelagicSediment => m.pelagic_sediment,
                    CrustLayer::PillowBasalt => m.pillow_basalt,
                    CrustLayer::SheetedDikes => m.sheeted_dikes,
                    CrustLayer::IsotropicGabbro | CrustLayer::LayeredGabbro => m.gabbro,
                    CrustLayer::MohoTransition
                    | CrustLayer::Harzburgite
                    | CrustLayer::Lherzolite
                    | CrustLayer::ContinentalMantle => m.mantle_peridotite,
                    CrustLayer::SupracrustalCover => m.supracrustal_cover,
                    CrustLayer::UpperBasement => m.upper_basement,
                    CrustLayer::MiddleAmphibolite => m.middle_crust,
                    CrustLayer::LowerMaficGranulite => m.lower_crust,
                };
                layers.push((mat, t));
            }
            if continental && sed_m > 0.0 {
                // Platform cover: organic shale, shale, carbonate, quartz sandstone (competence contrast for
                // buckle folds, carbonate for karst, sandstone for tepuis and pillars).
                layers.push((m.organic_shale, 0.1 * sed_m));
                layers.push((m.marine_mud, 0.3 * sed_m));
                layers.push((m.marine_carbonate, 0.3 * sed_m));
                layers.push((m.quartz_sandstone, 0.3 * sed_m));
            }
        }
    }
    let base = -layers.iter().map(|(_, t)| *t).sum::<f64>();
    let mut z = base;
    let mut stack = StrataStack::default();
    let mut records = Vec::new();
    for (k, (mat, t)) in layers.into_iter().enumerate() {
        if t <= 0.0 {
            continue;
        }
        let id = StableId::derive(
            "core.v3.formation",
            ctx.params.seed(),
            k as u64,
            &carrier.0.to_le_bytes(),
        );
        records.push(DatedEvent {
            id,
            time_s: birth_time_s,
            event: StructuralEvent::Deposition {
                base: Surface {
                    elevation_m: z,
                    gradient: [0.0; 2],
                },
                thickness_m: t,
                material: mat,
            },
        });
        stack.units.push(StrataUnit {
            formation_id: id,
            material_id: mat,
            deposited_thickness_m: t as f32,
            remaining_thickness_m: t as f32,
            birth_time_s: birth_time_s - age_s,
            attained_pt: None,
            thermal_maturity: 0.0,
        });
        z += t;
    }
    stack.truncation_index = stack.units.len();
    Ok((
        stack,
        CarrierStructure {
            records,
            top_z_m: z,
            base_z_m: base,
            eroded_m: 0.0,
        },
    ))
}

/// One carrier per cell at cell centres with the initial crust.
pub fn init_carriers(
    ctx: &EngineContext,
) -> DeepTimeResult<(CarrierStore, BTreeMap<StableId, CarrierStructure>)> {
    let crust = initial_crust(ctx)?;
    let mut store = CarrierStore::default();
    let mut structure = BTreeMap::new();
    let mut ages = Vec::with_capacity(ctx.n());
    for (c, &(cont, sed, fel, maf, age)) in crust.iter().enumerate() {
        let id = StableId::derive_u64("core.v3.carrier", ctx.params.seed(), 0, c as u64);
        let a = ctx.mesh.area_m2[c];
        store.stable_id.push(id);
        store.pos_unit.push(ctx.mesh.pos[c]);
        store.tangent_east.push(ctx.mesh.east[c]);
        store.area_m2.push(a);
        store.vol_sed_m3.push(sed * a);
        store.vol_felsic_m3.push(fel * a);
        store.vol_mafic_m3.push(maf * a);
        let (stack, rec) = initial_column_record(ctx, id, cont, sed, fel, maf, age, 0.0)?;
        store.strata.push(stack);
        structure.insert(id, rec);
        ages.push(age);
    }
    store.register(&ctx.fields, FIELD_CARRIER_AGE, ColumnValues::F64(ages))?;
    store.validate()?;
    Ok((store, structure))
}

/// Per-cell sheet columns from the cell-ordered carriers and the mantle anomaly.
pub fn sheet_columns(carriers: &CarrierStore, shell: &MantleShell) -> DeepTimeResult<SheetColumns> {
    let n = carriers.stable_id.len();
    let mut cols = SheetColumns {
        sediment_thickness_m: Vec::with_capacity(n),
        felsic_thickness_m: Vec::with_capacity(n),
        mafic_thickness_m: Vec::with_capacity(n),
        thermal_age_myr: Vec::with_capacity(n),
        mantle_delta_t_k: shell.delta_t_k.clone(),
    };
    for i in 0..n {
        let (s, f, m) = thicknesses(carriers, i);
        cols.sediment_thickness_m.push(s);
        cols.felsic_thickness_m.push(f);
        cols.mafic_thickness_m.push(m);
        cols.thermal_age_myr
            .push(carrier_age_s(carriers, i)? / MYR_S);
    }
    Ok(cols)
}

/// Sheet sea level in the free-mantle datum: the solved sea level for water worlds; below every
/// column for dry worlds (no water loading).
fn sheet_sea_level(ctx: &EngineContext, sea_level_m: f64, airy: &[f64]) -> f64 {
    if ctx.params.hydrology.surface_water_kg > 0.0 {
        sea_level_m
    } else {
        airy.iter().copied().fold(f64::INFINITY, f64::min) - 10_000.0
    }
}

// ---------------------------------------------------------------------------------------------
// Mantle.
// ---------------------------------------------------------------------------------------------

/// Extension-channel basal heat (W) integrated over the surface.
pub fn extension_heat_w(ctx: &EngineContext, values: &[f64]) -> f64 {
    let Some(ext) = &ctx.params.extension else {
        return 0.0;
    };
    values
        .iter()
        .zip(&ctx.mesh.area_m2)
        .map(|(v, a)| ext.channel.heat_flux_w_m2 * v * a)
        .sum()
}

pub fn init_mantle(
    ctx: &EngineContext,
    t_surface_k: f64,
    body: &PlanetBodyParams,
    ext_values: &[f64],
) -> DeepTimeResult<MantleCarried> {
    let thermal = ctx.thermal.initial_state()?;
    let forcing = ThermalForcing {
        t_surface_k,
        lunar_tidal_heat_w: body.lunar_tidal_heat_w + extension_heat_w(ctx, ext_values),
    };
    let diag = ctx.thermal.diagnose(&thermal, &forcing)?;
    let shell = MantleShell::new(&ctx.mesh, ctx.params.shell.clone())?;
    Ok(MantleCarried {
        thermal,
        diag,
        shell,
        plumes: PlumePopulation::default(),
    })
}

/// Mantle stage: 1D thermal history (energy ledger), 2D buoyancy shell, and keyed CMB plumes.
#[allow(clippy::too_many_arguments)]
pub fn mantle_stage<E: Executor>(
    ctx: &EngineContext,
    mantle: &mut MantleCarried,
    carriers: &CarrierStore,
    slab: &SlabState,
    ext_values: &[f64],
    t_surface_k: f64,
    body: &PlanetBodyParams,
    deep_epoch: u64,
    t0: f64,
    exec: &E,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<Vec<CausalEvent>> {
    cancel.check()?;
    let dt = ctx.dt_s();
    let ext_heat = extension_heat_w(ctx, ext_values);
    let forcing = ThermalForcing {
        t_surface_k,
        lunar_tidal_heat_w: body.lunar_tidal_heat_w + ext_heat,
    };
    let l0 = mantle.thermal.ledger;
    let e0 = ctx.thermal.total_energy_j(&mantle.thermal);
    let diag = ctx
        .thermal
        .advance(&mut mantle.thermal, dt, &forcing)
        .map_err(|e| e.with_context("mantle.thermal", log.epoch))?;
    let l1 = mantle.thermal.ledger;
    let e1 = ctx.thermal.total_energy_j(&mantle.thermal);
    let flux = |l: &deeptime_physics::mantle::EnergyLedger| {
        l.radiogenic_j + l.tidal_j + l.core_radiogenic_j - l.surface_loss_j
    };
    log.budget(
        "mantle.thermal",
        "energy",
        e0,
        e1,
        flux(&l1) - flux(&l0),
        1e-9,
    )?;
    log.closure(
        "mantle.thermal",
        "energy_closure",
        ctx.thermal.energy_closure(&mantle.thermal).relative,
        1e-9,
    )?;
    mantle.diag = diag;
    log.digest("mantle.thermal", "thermal_state", &mantle.thermal)?;

    let n = ctx.n();
    let h_felsic: Vec<f64> = (0..n).map(|i| thicknesses(carriers, i).1).collect();
    let presence: Vec<f64> = (0..n)
        .map(|c| slab.presence(&ctx.mesh, &ctx.params.sheet.slab, c))
        .collect();
    let mut swell =
        mantle
            .plumes
            .swell_anomaly_k(&ctx.mesh, &ctx.params.plumes, mantle.thermal.time_s);
    if let Some(ext) = &ctx.params.extension {
        let q_ref = diag.surface_heat_flow_w_m2;
        if !(q_ref.is_finite() && q_ref > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                "mantle.shell",
                log.epoch,
                "non-positive reference heat flow for extension swell",
            ));
        }
        for (s, v) in swell.iter_mut().zip(ext_values) {
            *s += ext.channel.heat_flux_w_m2 * v / q_ref * EXTENSION_SWELL_SCALE_K;
        }
    }
    let report = mantle
        .shell
        .step(
            &ctx.mesh,
            dt,
            &ShellForcing {
                q_reference_w_m2: diag.surface_heat_flow_w_m2.max(0.0),
                h_felsic_m: &h_felsic,
                slab_state: &presence,
                plume_swell_k: Some(&swell),
            },
        )
        .map_err(|e| e.with_context("mantle.shell", log.epoch))?;
    log.metric(
        "mantle.shell",
        "shell_solve_iters",
        report.solve.iters as f64,
        "1",
    );
    log.digest("mantle.shell", "delta_t_k", &mantle.shell.delta_t_k)?;

    let q_cmb = diag.q_cmb_w.max(0.0);
    let events = ctx
        .plume_engine
        .step(
            &mut mantle.plumes,
            &ctx.mesh,
            exec,
            cancel,
            &PlumeStep {
                epoch: deep_epoch,
                t_start_s: t0,
                dt_s: dt,
                q_cmb_w: q_cmb,
                cmb_anomaly_k: &mantle.shell.delta_t_k,
            },
        )
        .map_err(|e| e.with_context("mantle.plumes", log.epoch))?;
    log.digest("mantle.plumes", "population", &mantle.plumes)?;
    log.metric("mantle", "lid_mobile_fraction", diag.mobile_fraction, "1");
    log.metric(
        "mantle",
        "surface_heat_flow_w_m2",
        diag.surface_heat_flow_w_m2,
        "W/m^2",
    );
    Ok(events)
}

// ---------------------------------------------------------------------------------------------
// Tectonics.
// ---------------------------------------------------------------------------------------------

/// Epoch-0 sheet solve, classification and segment identities.
pub fn init_tectonics(
    ctx: &EngineContext,
    carriers: &CarrierStore,
    shell: &MantleShell,
    sea_level_m: f64,
    airy: &[f64],
) -> DeepTimeResult<(TectonicCarried, Vec<CausalEvent>)> {
    let n = ctx.n();
    let cols = sheet_columns(carriers, shell)?;
    let sea = sheet_sea_level(ctx, sea_level_m, airy);
    let fields = ColumnFields::evaluate(&ctx.sheet_column, &cols, sea)?;
    let slab = SlabState::new(n);
    let damage = vec![0.0; n];
    let sol = solve_sheet(
        &ctx.mesh,
        &ctx.grad,
        &ctx.params.sheet,
        &fields,
        &damage,
        &slab,
        None,
    )?;
    let mut boundaries = classify_boundaries(
        &ctx.mesh,
        &ctx.grad,
        &sol.v,
        &sol.strain,
        &fields.felsic_thickness_m,
        &slab,
        &ctx.params.boundary,
    )?;
    let mut tracker = SegmentTracker::new(ctx.params.seed());
    let events = tracker.assign(&mut boundaries, &SimEra::DeepTime, 0, 0.0);
    let outputs = slab.outputs(&ctx.mesh, &ctx.params.sheet.slab)?;
    Ok((
        TectonicCarried {
            damage,
            v: sol.v.clone(),
            eps_ii_s: sol.strain.eps_ii_s.clone(),
            div_v_s: sol.strain.div_v_s.clone(),
            compressive_stress_n_m: sol.compressive_stress_n_m.clone(),
            intact_yield_n_m: sol.intact_yield_n_m.clone(),
            rms_speed_m_s: sol.rms_speed_m_s(&ctx.mesh),
            boundaries,
            tracker,
            trench: TrenchLedger::new(),
            arc_volcanic_line: outputs.arc_volcanic_line,
            last_arc_m3_s: 0.0,
            lithosphere_thickness_m: fields.lithosphere_thickness_m.clone(),
            slab,
        },
        events,
    ))
}

/// Tectonic stage (D-01 continuum sheet): slab forcing from the previous boundaries, crack-band
/// damage, slab state `S(x)`, warm-started Picard sheet solve, classification, persistent
/// segment identities, and the Stern-Scholl trench ledger.
#[allow(clippy::too_many_arguments)]
pub fn tectonics_stage(
    ctx: &EngineContext,
    tect: &mut TectonicCarried,
    carriers: &CarrierStore,
    shell: &MantleShell,
    sea_level_m: f64,
    airy: &[f64],
    sediment_delivery_m3_s: &[f64],
    epoch: u64,
    t1: f64,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<Vec<CausalEvent>> {
    cancel.check()?;
    let dt = ctx.dt_s();
    let p = &ctx.params;
    let cols = sheet_columns(carriers, shell)?;
    let sea = sheet_sea_level(ctx, sea_level_m, airy);
    let fields = ColumnFields::evaluate(&ctx.sheet_column, &cols, sea)
        .map_err(|e| e.with_context("tectonics.columns", epoch))?;
    let forcing = slab_forcing(
        &ctx.mesh,
        &ctx.grad,
        &tect.boundaries,
        &fields,
        &tect.compressive_stress_n_m,
        &tect.intact_yield_n_m,
        &tect.slab,
        p.sheet.slab.nucleation_contrast_scale_kg_m2,
    )
    .map_err(|e| e.with_context("tectonics.slab_forcing", epoch))?;
    damage_step(
        &ctx.mesh,
        &mut tect.damage,
        &tect.eps_ii_s,
        &p.sheet.damage,
        dt,
    )
    .map_err(|e| e.with_context("tectonics.damage", epoch))?;
    let slab_rep = tect
        .slab
        .step(&ctx.mesh, &p.sheet.slab, &forcing, dt)
        .map_err(|e| e.with_context("tectonics.slab", epoch))?;
    log.budget(
        "tectonics.slab",
        "slab_mass_kg",
        slab_rep.mass_before_kg,
        slab_rep.mass_after_kg,
        slab_rep.fed_kg + slab_rep.nucleated_kg - slab_rep.sunk_kg,
        1e-12,
    )?;
    let sol = solve_sheet(
        &ctx.mesh,
        &ctx.grad,
        &p.sheet,
        &fields,
        &tect.damage,
        &tect.slab,
        Some(&tect.v),
    )
    .map_err(|e| e.with_context("tectonics.sheet", epoch))?;
    let mut boundaries = classify_boundaries(
        &ctx.mesh,
        &ctx.grad,
        &sol.v,
        &sol.strain,
        &fields.felsic_thickness_m,
        &tect.slab,
        &p.boundary,
    )
    .map_err(|e| e.with_context("tectonics.boundaries", epoch))?;
    let events = tect
        .tracker
        .assign(&mut boundaries, &SimEra::DeepTime, epoch, t1);

    let n = ctx.n();
    let weights: Vec<f64> = (0..n)
        .map(|c| tect.slab.presence(&ctx.mesh, &p.sheet.slab, c))
        .collect();
    let inputs = trench_inputs_from_boundaries(&boundaries, &weights, sediment_delivery_m3_s)?;
    let before = tect.trench.total_solid_m3();
    let expected_before = tect.trench.expected_total_m3();
    let trench_rep = tect
        .trench
        .step(&p.trench, &inputs, dt)
        .map_err(|e| e.with_context("tectonics.trench", epoch))?;
    log.budget(
        "tectonics.trench",
        "trench_solid_m3",
        before,
        tect.trench.total_solid_m3(),
        tect.trench.expected_total_m3() - expected_before,
        1e-12,
    )?;
    log.closure(
        "tectonics.trench",
        "trench_ledger_closure",
        tect.trench.relative_residual(),
        1e-12,
    )?;

    let outputs = tect.slab.outputs(&ctx.mesh, &p.sheet.slab)?;
    tect.v = sol.v.clone();
    tect.eps_ii_s = sol.strain.eps_ii_s.clone();
    tect.div_v_s = sol.strain.div_v_s.clone();
    tect.compressive_stress_n_m = sol.compressive_stress_n_m.clone();
    tect.intact_yield_n_m = sol.intact_yield_n_m.clone();
    tect.rms_speed_m_s = sol.rms_speed_m_s(&ctx.mesh);
    tect.boundaries = boundaries;
    tect.arc_volcanic_line = outputs.arc_volcanic_line;
    tect.last_arc_m3_s = trench_rep.arc_m3_s;
    tect.lithosphere_thickness_m = fields.lithosphere_thickness_m.clone();
    log.metric(
        "tectonics",
        "rms_speed_cm_yr",
        tect.rms_speed_m_s * YEAR_S * 100.0,
        "cm/yr",
    );
    log.metric("tectonics", "picard_iters", sol.picard_iters as f64, "1");
    log.digest("tectonics.sheet", "velocity", &tect.v)?;
    log.digest("tectonics.boundaries", "boundaries", &tect.boundaries)?;
    Ok(events)
}

// ---------------------------------------------------------------------------------------------
// Carrier motion + reconciliation.
// ---------------------------------------------------------------------------------------------

/// Outcome of the carrier reconciliation used by later stages.
#[derive(Default)]
pub struct Reconciliation {
    pub subducted: BTreeSet<StableId>,
    /// `absorbed -> survivor`.
    pub merged: BTreeMap<StableId, StableId>,
    pub accreted_cells: Vec<u32>,
    pub collision_cells: Vec<u32>,
}

/// Advects carriers and anchored records through the single motion kernel, then reconciles the
/// material frame back to exactly one carrier per cell (cell-ordered):
/// - convergent cells subduct non-continental carriers under the most buoyant one,
/// - other co-located carriers merge (volume conserving, collisional stacking),
/// - empty cells receive new ridge crust (accretion booked into the rock budget).
#[allow(clippy::too_many_arguments)]
pub fn carrier_stage(
    ctx: &EngineContext,
    carriers: &mut CarrierStore,
    anchored: &mut AnchoredStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    tect: &TectonicCarried,
    rock: &mut RockBudget,
    epoch: u64,
    t1: f64,
    cancel: &CancelToken,
    log: &mut EpochLog,
) -> DeepTimeResult<Reconciliation> {
    cancel.check()?;
    let dt = ctx.dt_s();
    let n = ctx.n();
    let mesh = &ctx.mesh;
    let v3: Vec<[f64; 3]> = (0..n)
        .map(|c| mesh.tangent_to_3d(c, [tect.v[2 * c], tect.v[2 * c + 1]]))
        .collect();
    let rock_before = carriers.rock_volume();
    advect_carriers_and_anchored(
        carriers,
        anchored,
        mesh.radius_m(),
        dt,
        t1,
        &BTreeSet::new(),
        |p| {
            let c = mesh.locate(p)? as usize;
            Ok(cross3(p, v3[c]))
        },
    )
    .map_err(|e| e.with_context("carriers.advect", epoch))?;
    for a in age_column_mut(carriers)?.iter_mut() {
        *a += dt;
    }

    let m = carriers.stable_id.len();
    let mut in_cell: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..m {
        in_cell[mesh.locate(carriers.pos_unit[i])? as usize].push(i);
    }
    let thr = ctx.params.crust.continental_threshold_m;
    let ages = match carriers.columns.get(&FIELD_CARRIER_AGE).map(|c| &c.values) {
        Some(ColumnValues::F64(v)) => v.clone(),
        _ => {
            return Err(DeepTimeError::invalid_config(
                "carrier.age_s column missing",
            ));
        }
    };
    let mut rec = Reconciliation::default();
    let mut out = CarrierStore::default();
    let mut out_age = Vec::with_capacity(n);
    let mut accreted = 0.0;
    let mut subducted = 0.0;
    for (c, members) in in_cell.iter().enumerate() {
        if members.is_empty() {
            let id = StableId::derive_u64("core.v3.carrier", ctx.params.seed(), epoch, c as u64);
            let a = mesh.area_m2[c];
            let maf = ctx.params.crust.oceanic_mafic_m;
            let (stack, srec) = initial_column_record(ctx, id, false, 0.0, 0.0, maf, 0.0, t1)?;
            out.stable_id.push(id);
            out.pos_unit.push(mesh.pos[c]);
            out.tangent_east.push(mesh.east[c]);
            out.area_m2.push(a);
            out.vol_sed_m3.push(0.0);
            out.vol_felsic_m3.push(0.0);
            out.vol_mafic_m3.push(maf * a);
            out.strata.push(stack);
            out_age.push(0.0);
            structure.insert(id, srec);
            accreted += maf * a;
            rec.accreted_cells.push(c as u32);
            continue;
        }
        // Survivor: most felsic, then youngest, then smallest id.
        let survivor = *members
            .iter()
            .max_by(|&&a, &&b| {
                let fa = carriers.vol_felsic_m3[a] / carriers.area_m2[a];
                let fb = carriers.vol_felsic_m3[b] / carriers.area_m2[b];
                fa.total_cmp(&fb)
                    .then(ages[b].total_cmp(&ages[a]))
                    .then(carriers.stable_id[b].cmp(&carriers.stable_id[a]))
            })
            .expect("non-empty");
        let convergent = tect.div_v_s[c] < 0.0
            || matches!(
                tect.boundaries.class[c],
                BoundaryClass::Trench | BoundaryClass::CollisionOrogen
            );
        let sid = carriers.stable_id[survivor];
        let mut vol = [
            carriers.vol_sed_m3[survivor],
            carriers.vol_felsic_m3[survivor],
            carriers.vol_mafic_m3[survivor],
        ];
        let mut area = carriers.area_m2[survivor];
        let mut age_area = ages[survivor] * area;
        let mut stack = carriers.strata[survivor].clone();
        let mut merged_any = false;
        for &o in members.iter().filter(|&&o| o != survivor) {
            let oid = carriers.stable_id[o];
            let o_felsic = carriers.vol_felsic_m3[o] / carriers.area_m2[o];
            let o_vol =
                carriers.vol_sed_m3[o] + carriers.vol_felsic_m3[o] + carriers.vol_mafic_m3[o];
            if convergent && o_felsic < thr {
                subducted += o_vol;
                rec.subducted.insert(oid);
                structure.remove(&oid);
            } else {
                vol[0] += carriers.vol_sed_m3[o];
                vol[1] += carriers.vol_felsic_m3[o];
                vol[2] += carriers.vol_mafic_m3[o];
                area += carriers.area_m2[o];
                age_area += ages[o] * carriers.area_m2[o];
                // Collisional stacking: the absorbed column is emplaced over the survivor.
                stack.units.extend(carriers.strata[o].units.iter().cloned());
                stack.truncation_index = stack.units.len();
                if let Some(abs) = structure.remove(&oid)
                    && let Some(sv) = structure.get_mut(&sid)
                {
                    let shift = sv.top_z_m - abs.base_z_m;
                    for r in abs.records {
                        if let StructuralEvent::Deposition {
                            base,
                            thickness_m,
                            material,
                        } = r.event
                        {
                            sv.records.push(DatedEvent {
                                id: r.id,
                                time_s: t1,
                                event: StructuralEvent::Deposition {
                                    base: Surface {
                                        elevation_m: base.elevation_m + shift,
                                        gradient: [0.0; 2],
                                    },
                                    thickness_m,
                                    material,
                                },
                            });
                        }
                    }
                    sv.top_z_m += abs.top_z_m - abs.base_z_m;
                }
                rec.merged.insert(oid, sid);
                merged_any = true;
            }
        }
        if merged_any {
            // Horizontal shortening: the merged column occupies the cell.
            let cell_a = mesh.area_m2[c];
            age_area *= cell_a / area;
            area = cell_a;
            if convergent {
                rec.collision_cells.push(c as u32);
                add_collision_structure(ctx, structure, sid, &stack, epoch, t1)?;
            }
        }
        out.stable_id.push(sid);
        out.pos_unit.push(carriers.pos_unit[survivor]);
        out.tangent_east.push(carriers.tangent_east[survivor]);
        out.area_m2.push(area);
        out.vol_sed_m3.push(vol[0]);
        out.vol_felsic_m3.push(vol[1]);
        out.vol_mafic_m3.push(vol[2]);
        out.strata.push(stack);
        out_age.push(age_area / area);
    }
    let mut cols = carriers.columns.clone();
    let desc = cols
        .get(&FIELD_CARRIER_AGE)
        .map(|c| c.descriptor.clone())
        .ok_or_else(|| DeepTimeError::invalid_config("carrier.age_s column missing"))?;
    cols.insert(
        FIELD_CARRIER_AGE,
        RegisteredColumn {
            descriptor: desc,
            values: ColumnValues::F64(out_age),
        },
    );
    out.columns = cols;

    // Arc magmatism from the trench ledger: added as felsic crust along the arc line.
    let arc_m3 = tect.last_arc_m3_s * dt;
    let line_sum: f64 = tect.arc_volcanic_line.iter().sum();
    let mut arc_added = 0.0;
    if arc_m3 > 0.0 && line_sum > 0.0 {
        for c in 0..n {
            let w = tect.arc_volcanic_line[c] / line_sum;
            if w > 0.0 {
                out.vol_felsic_m3[c] += arc_m3 * w;
                arc_added += arc_m3 * w;
            }
        }
    }

    // Anchored records: subducted hosts die, absorbed hosts are re-hosted.
    for rows in anchored.tables.values_mut() {
        for r in rows.iter_mut() {
            let h = &mut r.header;
            if h.death_time_s.is_some() {
                continue;
            }
            if rec.subducted.contains(&h.host_carrier_id) {
                h.death_time_s = Some(t1);
            } else if let Some(&s) = rec.merged.get(&h.host_carrier_id) {
                h.host_carrier_id = s;
            }
        }
    }
    *carriers = out;
    carriers.validate()?;
    anchored.validate(carriers)?;

    rock.accreted_m3 += accreted;
    rock.subducted_m3 += subducted;
    rock.arc_m3 += arc_added;
    log.budget(
        "carriers.reconcile",
        "rock_volume_m3",
        rock_before,
        carriers.rock_volume(),
        accreted + arc_added - subducted,
        1e-9,
    )?;
    log.metric(
        "carriers",
        "subducted_carriers",
        rec.subducted.len() as f64,
        "1",
    );
    log.metric("carriers", "merged_carriers", rec.merged.len() as f64, "1");
    log.metric(
        "carriers",
        "accreted_cells",
        rec.accreted_cells.len() as f64,
        "1",
    );
    log.digest("carriers", "pos_unit", &carriers.pos_unit)?;
    log.digest(
        "carriers",
        "volumes",
        &(
            &carriers.vol_sed_m3,
            &carriers.vol_felsic_m3,
            &carriers.vol_mafic_m3,
        ),
    )?;
    Ok(rec)
}

/// Collision structures: a buckle fold of the most competent cover layer when the stack holds a
/// competence contrast (buckling instability needs one), and a reverse fault.
fn add_collision_structure(
    ctx: &EngineContext,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    sid: StableId,
    stack: &StrataStack,
    epoch: u64,
    t1: f64,
) -> DeepTimeResult<()> {
    let Some(sv) = structure.get_mut(&sid) else {
        return Ok(());
    };
    let mut top: Vec<(f32, &StrataUnit)> = Vec::new();
    for u in stack
        .units
        .iter()
        .rev()
        .filter(|u| u.remaining_thickness_m > 0.0)
        .take(4)
    {
        top.push((ctx.materials.get(u.material_id)?.competence, u));
    }
    let mut best: Option<(f32, &StrataUnit, &StrataUnit)> = None;
    for &(ca, a) in &top {
        for &(cb, b) in &top {
            let ratio = ca / cb;
            if ratio > 1.0 && best.is_none_or(|(r, _, _)| ratio > r) {
                best = Some((ratio, a, b));
            }
        }
    }
    let spacing = ctx.mesh.cell_spacing_m(0);
    let mut key = sid.0.to_le_bytes().to_vec();
    if let Some((_, layer, matrix)) = best {
        let thickness = f64::from(layer.remaining_thickness_m).clamp(10.0, 500.0);
        key.push(1);
        sv.records.push(DatedEvent {
            id: StableId::derive("core.v3.fold", ctx.params.seed(), epoch, &key),
            time_s: t1,
            event: StructuralEvent::Fold(FoldEvent {
                layer: layer.material_id,
                matrix: matrix.material_id,
                thickness_m: thickness,
                initial_amplitude_m: 0.05 * thickness,
                shortening_fraction: 0.3,
                centre_m: [0.0, 0.0],
                axis_azimuth_deg: 0.0,
                half_length_m: 0.5 * spacing,
                half_width_m: 0.5 * spacing,
                detachment: Detachment {
                    base_m: sv.base_z_m,
                    thickness_m: (sv.top_z_m - sv.base_z_m).max(1.0),
                },
            }),
        });
    }
    key.push(2);
    sv.records.push(DatedEvent {
        id: StableId::derive("core.v3.thrust", ctx.params.seed(), epoch, &key),
        time_s: t1,
        event: StructuralEvent::Fault(FaultEvent {
            kind: FaultKind::Reverse,
            origin_m: [0.0, 0.0, sv.base_z_m],
            strike_rad: 0.0,
            dip_rad: 30.0_f64.to_radians(),
            slip_m: 50.0,
            detachment: Detachment {
                base_m: sv.base_z_m - 2_000.0,
                thickness_m: 1_000.0,
            },
        }),
    });
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Column isostasy.
// ---------------------------------------------------------------------------------------------

/// Per-cell surface column evaluation (with extension couplings) and flexural isostasy:
/// `(D_op + K) w = q`, `bed = T_s - w + h_dyn` with `K = rho_m g` (dry columns; the ocean and
/// ice loads are applied by the sea-level solve).
#[allow(clippy::too_many_arguments)]
pub fn column_stage<E: Executor>(
    ctx: &EngineContext,
    carriers: &CarrierStore,
    shell: &MantleShell,
    ext_values: &[f64],
    surface_temp_k: &[f64],
    mantle_temp_k: f64,
    inner_core_radius_m: f64,
    exec: &E,
    cancel: &CancelToken,
    epoch: u64,
) -> DeepTimeResult<(Vec<ColumnOutput>, Vec<f64>, Vec<InteriorProfile>)> {
    let n = ctx.n();
    let channel = ctx
        .params
        .extension
        .as_ref()
        .map(|e| e.channel.field_name.clone());
    let outs = exec
        .par_map(n, 16, cancel, &|c| {
            let (s, f, m) = thicknesses(carriers, c);
            let mut ext = BTreeMap::new();
            if let Some(name) = &channel {
                ext.insert(name.clone(), ext_values[c]);
            }
            ctx.surface_column.evaluate(&ColumnInput {
                sediment_thickness_m: s,
                felsic_thickness_m: f,
                mafic_thickness_m: m,
                thermal_age_myr: carrier_age_s(carriers, c)? / MYR_S,
                mantle_delta_t_k: shell.delta_t_k[c],
                ice_thickness_m: 0.0,
                water_depth_m: 0.0,
                extension_channels: ext,
            })
        })
        .map_err(|e| e.with_context("column.evaluate", epoch))?;
    let p = ctx.surface_column.params();
    let k = vec![p.mantle_density_kg_m3 * p.gravity_m_s2; n];
    let d: Vec<f64> = outs.iter().map(|o| o.flexural_rigidity_n_m).collect();
    let q: Vec<f64> = outs.iter().map(|o| o.load_q_pa).collect();
    let ts: Vec<f64> = outs.iter().map(|o| o.solid_thickness_m).collect();
    let w = FlexureSolver::new()
        .solve_deflection_increment(&ctx.mesh, &d, &k, &q)
        .map_err(|e| e.with_context("column.flexure", epoch))?;
    let bed = mean_elevation(&ts, &w, &shell.h_dyn_m)?;
    let r = ctx.spec.radius_m;
    let cmb = r - ctx.thermal.core_radius_m();
    let icb = if inner_core_radius_m > 0.0 {
        r - inner_core_radius_m
    } else {
        r
    };
    let interior = outs
        .iter()
        .enumerate()
        .map(|(c, o)| InteriorProfile {
            cmb_depth_m: cmb as f32,
            icb_depth_m: icb as f32,
            surface_temp_k: surface_temp_k[c] as f32,
            mantle_temp_k: (mantle_temp_k + shell.delta_t_k[c]) as f32,
            ..o.interior_profile
        })
        .collect();
    Ok((outs, bed, interior))
}

/// Keyed extension-channel pattern (non-negative, wavelength from the channel spec).
pub fn extension_values(ctx: &EngineContext) -> DeepTimeResult<Vec<f64>> {
    let n = ctx.n();
    let Some(ext) = &ctx.params.extension else {
        return Ok(vec![0.0; n]);
    };
    let k = ctx.spec.radius_m / ext.channel.wavelength_m.max(1.0);
    let mut dirs = Vec::new();
    for j in 0..4u64 {
        let rng = Philox4x64::new(ctx.params.seed(), "core.v3.extension", j, 0);
        dirs.push(unit([
            rng.standard_normal(0),
            rng.standard_normal(1),
            rng.standard_normal(2),
        ])?);
    }
    Ok((0..n)
        .map(|c| {
            let p = ctx.mesh.pos[c];
            let s: f64 = dirs.iter().map(|d| (k * dot3(p, *d)).sin()).sum::<f64>() / 4.0;
            ext.channel.amplitude * (0.5 + 0.5 * s).clamp(0.0, 1.0)
        })
        .collect())
}

/// Seconds-to-years helper.
pub fn yr(s: f64) -> f64 {
    s / YEAR_S
}
