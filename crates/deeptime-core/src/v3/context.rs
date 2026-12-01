// SPDX-License-Identifier: MPL-2.0
//! Immutable run context rebuilt deterministically from a `RunRecipe` (never checkpointed).

use super::presets::{CoupledParams, PresetTuple, RunRecipe};
use deeptime_kernel::column::ColumnModel;
use deeptime_kernel::mesh::CubedSphere;
use deeptime_model::{
    ConservationRecord, ContentHash, DeepTimeError, DeepTimeResult, FieldCatalog, MaterialCatalog,
    MaterialId, MetricSample, PlanetBodyParams, PlanetSpec, RunId, Sha256, SimEra, StageDigest,
};
use deeptime_physics::climate::satellite::ReflectanceTable;
use deeptime_physics::hydrology::HydroGrid;
use deeptime_physics::mantle::{PlumeEngine, ThermalModel};
use deeptime_physics::minerals::catalog::DepositCatalog;
use deeptime_physics::structure::Protolith;
use deeptime_physics::tectonics::GradientOperator;
use serde::Serialize;
use std::collections::BTreeMap;

/// Resolved material ids for every role the engine deposits or samples.
#[derive(Clone, Debug)]
pub struct Mats {
    pub pelagic_sediment: MaterialId,
    pub pillow_basalt: MaterialId,
    pub sheeted_dikes: MaterialId,
    pub gabbro: MaterialId,
    pub mantle_peridotite: MaterialId,
    pub supracrustal_cover: MaterialId,
    pub upper_basement: MaterialId,
    pub middle_crust: MaterialId,
    pub lower_crust: MaterialId,
    pub marine_carbonate: MaterialId,
    pub marine_mud: MaterialId,
    pub terrestrial_clastic: MaterialId,
    pub quartz_sandstone: MaterialId,
    pub organic_shale: MaterialId,
    pub evaporite: MaterialId,
    pub coal: MaterialId,
    pub glacial: MaterialId,
    pub arc_volcanic: MaterialId,
    pub arc_pluton: MaterialId,
    pub flood_basalt: MaterialId,
    pub impact_breccia: MaterialId,
}

impl Mats {
    fn resolve(cat: &MaterialCatalog, p: &CoupledParams) -> DeepTimeResult<Self> {
        let m = &p.materials;
        let r = |k: &str| cat.resolve(k);
        Ok(Self {
            pelagic_sediment: r(&m.pelagic_sediment)?,
            pillow_basalt: r(&m.pillow_basalt)?,
            sheeted_dikes: r(&m.sheeted_dikes)?,
            gabbro: r(&m.gabbro)?,
            mantle_peridotite: r(&m.mantle_peridotite)?,
            supracrustal_cover: r(&m.supracrustal_cover)?,
            upper_basement: r(&m.upper_basement)?,
            middle_crust: r(&m.middle_crust)?,
            lower_crust: r(&m.lower_crust)?,
            marine_carbonate: r(&m.marine_carbonate)?,
            marine_mud: r(&m.marine_mud)?,
            terrestrial_clastic: r(&m.terrestrial_clastic)?,
            quartz_sandstone: r(&m.quartz_sandstone)?,
            organic_shale: r(&m.organic_shale)?,
            evaporite: r(&m.evaporite)?,
            coal: r(&m.coal)?,
            glacial: r(&m.glacial)?,
            arc_volcanic: r(&m.arc_volcanic)?,
            arc_pluton: r(&m.arc_pluton)?,
            flood_basalt: r(&m.flood_basalt)?,
            impact_breccia: r(&m.impact_breccia)?,
        })
    }
}

/// Protolith classes keyed by catalog family. Materials of other families (ice, brine) have no
/// silicate metamorphic facies and are simply not registered (their units keep
/// `attained_pt = None`).
fn protoliths(cat: &MaterialCatalog) -> BTreeMap<MaterialId, Protolith> {
    let mut out = BTreeMap::new();
    for (i, m) in cat.materials.iter().enumerate() {
        let id = MaterialId(i as u16);
        let carbonate = ["limestone", "dolostone", "chalk", "marble", "travertine"]
            .iter()
            .any(|k| m.key.ends_with(k));
        let ultramafic = ["peridotite", "serpentinite", "kimberlite"]
            .iter()
            .any(|k| m.key.ends_with(k));
        let mafic = [
            "basalt",
            "gabbro",
            "amphibolite",
            "greenstone",
            "diorite",
            "andesite",
        ]
        .iter()
        .any(|k| m.key.ends_with(k));
        let p = match m.family.as_str() {
            _ if carbonate => Some(Protolith::Carbonate),
            _ if ultramafic => Some(Protolith::Ultramafic),
            _ if mafic => Some(Protolith::Mafic),
            "clastic_sedimentary" | "unconsolidated" => Some(Protolith::Pelitic),
            "intrusive_igneous" | "volcanic" | "metamorphic" | "special_host" => {
                Some(Protolith::QuartzoFeldspathic)
            }
            "chemical_sedimentary" => Some(Protolith::Pelitic),
            _ => None,
        };
        if let Some(p) = p {
            out.insert(id, p);
        }
    }
    out
}

/// Immutable models and geometry for one run.
pub struct EngineContext {
    pub recipe: RunRecipe,
    pub spec: PlanetSpec,
    pub bodies: Vec<PlanetBodyParams>,
    pub materials: MaterialCatalog,
    pub fields: FieldCatalog,
    pub params: CoupledParams,
    pub mesh: CubedSphere,
    pub grid: HydroGrid,
    pub grad: GradientOperator,
    pub thermal: ThermalModel,
    pub plume_engine: PlumeEngine,
    /// Column model of the thin sheet (no extension couplings, D-11 sheet contract).
    pub sheet_column: ColumnModel,
    /// Column model of surface isostasy (with the catalog's extension couplings).
    pub surface_column: ColumnModel,
    pub mats: Mats,
    pub protoliths: BTreeMap<MaterialId, Protolith>,
    pub reflectance: ReflectanceTable,
    /// Deposit types (products, USGS grades, bodies) of the mineral systems.
    pub deposits: DepositCatalog,
    pub run_id: RunId,
}

impl EngineContext {
    pub fn from_recipe(recipe: &RunRecipe) -> DeepTimeResult<Self> {
        Self::from_tuple(recipe.build()?)
    }

    pub fn from_tuple(tuple: PresetTuple) -> DeepTimeResult<Self> {
        let (spec, bodies, materials, fields, params) = tuple;
        params.validate()?;
        let n_bodies = params.deep_time_epochs() as usize + 1;
        if bodies.len() != n_bodies {
            return Err(DeepTimeError::invalid_config(format!(
                "body schedule has {} entries, expected {n_bodies}",
                bodies.len()
            )));
        }
        for b in &bodies {
            let ok = [
                b.radius_m,
                b.gravity_m_s2,
                b.rotation_period_s,
                b.orbital_period_s,
                b.solar_constant_w_m2,
            ]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
                && b.lunar_tidal_heat_w.is_finite()
                && b.lunar_tidal_heat_w >= 0.0
                && (0.0..0.95).contains(&b.eccentricity)
                && (0.0..=std::f64::consts::PI).contains(&b.obliquity_rad);
            if !ok {
                return Err(DeepTimeError::invalid_config(format!(
                    "invalid PlanetBodyParams at t = {} s",
                    b.sim_time_s
                )));
            }
        }
        if let Some(ext) = &params.extension {
            fields.get_by_id(ext.field_id)?;
            if !materials
                .couplings
                .iter()
                .any(|c| c.channel_field == ext.channel.field_name)
            {
                return Err(DeepTimeError::invalid_config(format!(
                    "extension channel '{}' has no MaterialLawCoupling",
                    ext.channel.field_name
                )));
            }
        }
        let mesh = CubedSphere::new(params.face_res(), spec.radius_m)?;
        let grid = HydroGrid::from_mesh(&mesh)?;
        let grad = GradientOperator::new(&mesh)?;
        let thermal = ThermalModel::new(&spec, params.thermal.clone())?;
        let plume_engine = PlumeEngine::new(&mesh, params.seed(), params.plumes.clone())?;
        let sheet_column = ColumnModel::new(params.column.clone(), Vec::new())?;
        let surface_column = ColumnModel::new(params.column.clone(), materials.couplings.clone())?;
        let mats = Mats::resolve(&materials, &params)?;
        let protoliths = protoliths(&materials);
        let reflectance = ReflectanceTable::earthlike()?;
        let deposits = DepositCatalog::earthlike()?;
        // Mineral systems run on silicate crust only; their bodies name catalog rocks there.
        if params.crust.scheme == super::presets::CrustScheme::SilicatePenrose {
            for key in deposits.rock_keys() {
                materials.resolve(&key)?;
            }
        }
        let run_id = run_id(&params.recipe, &spec, &bodies, &materials, &fields)?;
        Ok(Self {
            recipe: params.recipe.clone(),
            spec,
            bodies,
            materials,
            fields,
            params,
            mesh,
            grid,
            grad,
            thermal,
            plume_engine,
            sheet_column,
            surface_column,
            mats,
            protoliths,
            reflectance,
            deposits,
            run_id,
        })
    }

    pub fn n(&self) -> usize {
        self.mesh.cell_count()
    }

    pub fn dt_s(&self) -> f64 {
        self.params.dt_s()
    }
}

/// Run identity: recipe (incl. fork lineage), spec, body schedule and catalog digests, and the engine version.
/// Thread count is deliberately excluded so identity is thread-count invariant (D-07).
pub fn run_id(
    recipe: &RunRecipe,
    spec: &PlanetSpec,
    bodies: &[PlanetBodyParams],
    materials: &MaterialCatalog,
    fields: &FieldCatalog,
) -> DeepTimeResult<RunId> {
    let mut h = Sha256::new();
    h.update_str("deeptime:core-v3:run:v1");
    h.update_str(env!("CARGO_PKG_VERSION"));
    let r = serde_json::to_vec(recipe)?;
    h.update_u64(r.len() as u64);
    h.update(&r);
    let s = serde_json::to_vec(spec)?;
    h.update_u64(s.len() as u64);
    h.update(&s);
    let b = serde_json::to_vec(bodies)?;
    h.update_u64(b.len() as u64);
    h.update(&b);
    h.update_hash(materials.digest(fields).0);
    Ok(RunId(h.finalize()))
}

/// Per-epoch observability buffer: stage digests, conservation records, metrics, and events.
pub struct EpochLog {
    pub digests: Vec<StageDigest>,
    pub conservation: Vec<ConservationRecord>,
    pub metrics: Vec<MetricSample>,
    pub epoch: u64,
    pub era: SimEra,
}

impl EpochLog {
    pub fn new(epoch: u64, era: SimEra) -> Self {
        Self {
            digests: Vec::new(),
            conservation: Vec::new(),
            metrics: Vec::new(),
            epoch,
            era,
        }
    }

    pub fn digest<T: Serialize>(
        &mut self,
        stage: &str,
        field: &str,
        value: &T,
    ) -> DeepTimeResult<()> {
        self.digests.push(StageDigest {
            epoch: self.epoch,
            era: self.era.clone(),
            stage: stage.to_string(),
            field_name: field.to_string(),
            output_hash: ContentHash::of_bytes(&serde_json::to_vec(value)?),
        });
        Ok(())
    }

    /// Records one closed budget. Non-finite inputs are explicit divergence errors; a residual
    /// above tolerance is recorded as failed and rejected at commit (D-04).
    pub fn budget(
        &mut self,
        stage: &str,
        budget: &str,
        before: f64,
        after: f64,
        expected_delta: f64,
        tolerance_rel: f64,
    ) -> DeepTimeResult<()> {
        if ![before, after, expected_delta]
            .iter()
            .all(|x| x.is_finite())
        {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                self.epoch,
                format!("non-finite {budget} budget"),
            ));
        }
        let residual_abs = ((after - before) - expected_delta).abs();
        let scale = before.abs().max(after.abs()).max(expected_delta.abs());
        let residual_rel = if scale == 0.0 {
            0.0
        } else {
            residual_abs / scale
        };
        self.conservation.push(ConservationRecord {
            epoch: self.epoch,
            stage: stage.to_string(),
            budget_name: budget.to_string(),
            before_si: before,
            after_si: after,
            expected_delta_si: expected_delta,
            residual_abs,
            residual_rel,
            tolerance_rel,
            passed: residual_rel <= tolerance_rel,
        });
        Ok(())
    }

    /// Records a flux ledger `after = before + sum(fluxes)` (signed fluxes integrated over the
    /// step) with the residual relative to the largest of the inventories and the gross
    /// throughput `sum |flux|`, as the slab and trench ledgers do. A net-flux scale would
    /// measure the error of a large two-way exchange against its small difference.
    pub fn flux_budget(
        &mut self,
        stage: &str,
        budget: &str,
        before: f64,
        after: f64,
        fluxes: &[f64],
        tolerance_rel: f64,
    ) -> DeepTimeResult<()> {
        if !(before.is_finite() && after.is_finite() && fluxes.iter().all(|x| x.is_finite())) {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                self.epoch,
                format!("non-finite {budget} budget"),
            ));
        }
        let expected_delta: f64 = fluxes.iter().sum();
        let gross: f64 = fluxes.iter().map(|f| f.abs()).sum();
        let residual_abs = ((after - before) - expected_delta).abs();
        let scale = before.abs().max(after.abs()).max(gross);
        let residual_rel = if scale == 0.0 {
            0.0
        } else {
            residual_abs / scale
        };
        self.conservation.push(ConservationRecord {
            epoch: self.epoch,
            stage: stage.to_string(),
            budget_name: budget.to_string(),
            before_si: before,
            after_si: after,
            expected_delta_si: expected_delta,
            residual_abs,
            residual_rel,
            tolerance_rel,
            passed: residual_rel <= tolerance_rel,
        });
        Ok(())
    }

    /// Records a closure measured by a stage crate (already relative).
    pub fn closure(
        &mut self,
        stage: &str,
        budget: &str,
        residual_rel: f64,
        tolerance_rel: f64,
    ) -> DeepTimeResult<()> {
        if !residual_rel.is_finite() {
            return Err(DeepTimeError::numerical_divergence(
                stage,
                self.epoch,
                format!("non-finite {budget} closure"),
            ));
        }
        self.conservation.push(ConservationRecord {
            epoch: self.epoch,
            stage: stage.to_string(),
            budget_name: budget.to_string(),
            before_si: 0.0,
            after_si: 0.0,
            expected_delta_si: 0.0,
            residual_abs: 0.0,
            residual_rel,
            tolerance_rel,
            passed: residual_rel <= tolerance_rel,
        });
        Ok(())
    }

    pub fn metric(&mut self, stage: &str, metric: &str, value: f64, unit: &str) {
        self.metrics.push(MetricSample {
            epoch: self.epoch,
            stage: stage.to_string(),
            metric: metric.to_string(),
            value,
            unit: unit.to_string(),
        });
    }

    /// First failed conservation record as an explicit error.
    pub fn check(&self) -> DeepTimeResult<()> {
        if let Some(r) = self.conservation.iter().find(|r| !r.passed) {
            return Err(DeepTimeError::conservation_violation(
                &r.stage,
                r.epoch,
                format!(
                    "{} residual {:e} exceeds tolerance {:e}",
                    r.budget_name, r.residual_rel, r.tolerance_rel
                ),
            ));
        }
        Ok(())
    }
}
