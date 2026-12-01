// SPDX-License-Identifier: MPL-2.0
//! Physical spec and body overrides of a run (`RunRecipe::spec_overrides`).
//!
//! A preset builds its `PlanetSpec`, its `PlanetBodyParams` schedule and several derived
//! parameter structs from one table of planetary values: the column model, the buoyancy shell,
//! the sheet yield stress, the hydrology water budget, the glacier gravity, the oxygen pressure
//! and the climate CO2 mixing ratio copy (or derive by a documented formula) spec values. An
//! override replaces the spec or body value and follows into a derived slot exactly when the
//! preset set that slot equal to the overridden value (or its formula), so a derived value the
//! preset set by hand (the Europa ice column, its dry shell) keeps its preset value. The shell is
//! rebuilt from the new spec when the preset built it with `ShellParams::from_spec`.
//!
//! `RunRecipe::build` applies the recipe's overrides on every build, so a fresh run, a resume
//! (`CoupledEngine::resume`, whose run-identity check then proves the rebuilt planet is the
//! checkpointed one) and a fork (`CoupledEngine::fork`, whose recipe keeps the overrides) all
//! rebuild the identical planet. Application does not depend on key order: every key writes its
//! own slots and compares them with the spec as the preset built it.

use super::presets::PresetTuple;
use deeptime_model::{DeepTimeError, DeepTimeResult, PlanetBodyParams};
use deeptime_physics::mantle::ShellParams;

/// Every overridable `PlanetSpec` value and `PlanetBodyParams` value, in SI units.
pub const SPEC_OVERRIDE_KEYS: [&str; 19] = [
    "rotation_period_s",
    "orbital_period_s",
    "obliquity_rad",
    "eccentricity",
    "lunar_tidal_heat_w",
    "radius_m",
    "gravity_m_s2",
    "core_radius_frac",
    "inner_core_radius_frac",
    "initial_mantle_temp_k",
    "radiogenic_heat_scale",
    "yield_stress_pa",
    "initial_felsic_fraction",
    "mantle_density_kg_m3",
    "felsic_density_kg_m3",
    "mafic_density_kg_m3",
    "ocean_water_mass_kg",
    "initial_co2_pa",
    "initial_o2_pa",
];

/// One applied override and every slot it reached (`spec.radius_m`, `bodies[*].radius_m`,
/// `column.planet_radius_m`, ...).
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedSpecOverride {
    pub key: String,
    pub value: f64,
    pub targets: Vec<String>,
}

fn follow(slot: &mut f64, old: f64, new: f64, target: &str, out: &mut Vec<String>) {
    // Exact equality: the preset copied this slot from the spec value.
    if *slot == old {
        *slot = new;
        out.push(target.to_string());
    }
}

/// [`follow`] over every entry of the body schedule, noted once.
fn follow_bodies(
    bodies: &mut [PlanetBodyParams],
    slot: impl Fn(&mut PlanetBodyParams) -> &mut f64,
    old: f64,
    new: f64,
    target: &str,
    out: &mut Vec<String>,
) {
    let mut hits = Vec::new();
    for b in bodies.iter_mut() {
        follow(slot(b), old, new, target, &mut hits);
    }
    if !hits.is_empty() {
        out.push(target.to_string());
    }
}

fn follow_formula(
    slot: &mut f64,
    old_derived: f64,
    new_derived: f64,
    target: &str,
    out: &mut Vec<String>,
) {
    // Formula links tolerate the rounding of a hand-folded constant (Venus writes 0.965e6 for
    // 0.965 * 9.2e6 / 9.2e6 * 1e6).
    let tol = 1.0e-9 * old_derived.abs().max(f64::MIN_POSITIVE);
    if (*slot - old_derived).abs() <= tol {
        *slot = new_derived;
        out.push(target.to_string());
    }
}

/// Applies spec and body overrides `(key, SI value)` to a preset tuple built from the plain
/// recipe, following each into the derived slots the preset tied to it (see the module docs),
/// then validates the spec and the parameters. An unknown key or a non-finite value is an
/// explicit error. Returns one record per key, in input order.
pub fn apply_spec_overrides<'a>(
    tuple: &mut PresetTuple,
    overrides: impl IntoIterator<Item = (&'a str, f64)>,
) -> DeepTimeResult<Vec<AppliedSpecOverride>> {
    let (spec, bodies, _materials, _fields, params) = tuple;
    let old = spec.clone();
    let shell_derived = ShellParams::from_spec(&old).is_ok_and(|s| s == params.shell);
    let mut applied = Vec::new();
    for (key, new) in overrides {
        if !new.is_finite() {
            return Err(DeepTimeError::invalid_config(format!(
                "spec override {key} = {new} must be finite"
            )));
        }
        let mut t = Vec::new();
        match key {
            "radius_m" => {
                spec.radius_m = new;
                t.push("spec.radius_m".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.radius_m,
                    old.radius_m,
                    new,
                    "bodies[*].radius_m",
                    &mut t,
                );
                follow(
                    &mut params.column.planet_radius_m,
                    old.radius_m,
                    new,
                    "column.planet_radius_m",
                    &mut t,
                );
            }
            "gravity_m_s2" => {
                spec.gravity_m_s2 = new;
                t.push("spec.gravity_m_s2".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "bodies[*].gravity_m_s2",
                    &mut t,
                );
                if !shell_derived {
                    follow(
                        &mut params.shell.gravity_m_s2,
                        old.gravity_m_s2,
                        new,
                        "shell.gravity_m_s2",
                        &mut t,
                    );
                }
                follow(
                    &mut params.column.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "column.gravity_m_s2",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.knickpoint_env.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "hydrology.knickpoint_env.gravity_m_s2",
                    &mut t,
                );
                follow(
                    &mut params.finisher.glacier.gravity_m_s2,
                    old.gravity_m_s2,
                    new,
                    "finisher.glacier.gravity_m_s2",
                    &mut t,
                );
            }
            "core_radius_frac" => {
                spec.core_radius_frac = new;
                t.push("spec.core_radius_frac".into());
                follow(
                    &mut params.column.core_radius_frac,
                    old.core_radius_frac,
                    new,
                    "column.core_radius_frac",
                    &mut t,
                );
            }
            "inner_core_radius_frac" => {
                spec.inner_core_radius_frac = new;
                t.push("spec.inner_core_radius_frac".into());
                follow(
                    &mut params.column.inner_core_radius_frac,
                    old.inner_core_radius_frac,
                    new,
                    "column.inner_core_radius_frac",
                    &mut t,
                );
            }
            "initial_mantle_temp_k" => {
                spec.initial_mantle_temp_k = new;
                t.push("spec.initial_mantle_temp_k".into());
                follow(
                    &mut params.column.mantle_potential_temp_k,
                    old.initial_mantle_temp_k,
                    new,
                    "column.mantle_potential_temp_k",
                    &mut t,
                );
            }
            "radiogenic_heat_scale" => {
                spec.radiogenic_heat_scale = new;
                t.push("spec.radiogenic_heat_scale".into());
                // `ColumnParams::silicate_from_spec`: 0.8e-6 W/m^3 per unit scale.
                follow_formula(
                    &mut params.column.felsic_heat_production_w_m3,
                    0.8e-6 * old.radiogenic_heat_scale,
                    0.8e-6 * new,
                    "column.felsic_heat_production_w_m3",
                    &mut t,
                );
            }
            "yield_stress_pa" => {
                spec.yield_stress_pa = new;
                t.push("spec.yield_stress_pa".into());
                follow(
                    &mut params.sheet.yield_stress_pa,
                    old.yield_stress_pa,
                    new,
                    "sheet.yield_stress_pa",
                    &mut t,
                );
            }
            "initial_felsic_fraction" => {
                spec.initial_felsic_fraction = new;
                t.push("spec.initial_felsic_fraction".into());
            }
            "mantle_density_kg_m3" => {
                spec.mantle_density_kg_m3 = new;
                t.push("spec.mantle_density_kg_m3".into());
                if !shell_derived {
                    follow(
                        &mut params.shell.mantle_density_kg_m3,
                        old.mantle_density_kg_m3,
                        new,
                        "shell.mantle_density_kg_m3",
                        &mut t,
                    );
                }
                follow(
                    &mut params.column.mantle_density_kg_m3,
                    old.mantle_density_kg_m3,
                    new,
                    "column.mantle_density_kg_m3",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.densities.mantle_kg_m3,
                    old.mantle_density_kg_m3,
                    new,
                    "hydrology.densities.mantle_kg_m3",
                    &mut t,
                );
            }
            "felsic_density_kg_m3" => {
                spec.felsic_density_kg_m3 = new;
                t.push("spec.felsic_density_kg_m3".into());
                follow(
                    &mut params.column.felsic_density_kg_m3,
                    old.felsic_density_kg_m3,
                    new,
                    "column.felsic_density_kg_m3",
                    &mut t,
                );
            }
            "mafic_density_kg_m3" => {
                spec.mafic_density_kg_m3 = new;
                t.push("spec.mafic_density_kg_m3".into());
                follow(
                    &mut params.column.mafic_density_kg_m3,
                    old.mafic_density_kg_m3,
                    new,
                    "column.mafic_density_kg_m3",
                    &mut t,
                );
            }
            "ocean_water_mass_kg" => {
                spec.ocean_water_mass_kg = new;
                t.push("spec.ocean_water_mass_kg".into());
                follow_bodies(
                    bodies,
                    |b| &mut b.volatile_water_mass_kg,
                    old.ocean_water_mass_kg,
                    new,
                    "bodies[*].volatile_water_mass_kg",
                    &mut t,
                );
                follow(
                    &mut params.hydrology.surface_water_kg,
                    old.ocean_water_mass_kg,
                    new,
                    "hydrology.surface_water_kg",
                    &mut t,
                );
            }
            "initial_co2_pa" => {
                spec.initial_co2_pa = new;
                t.push("spec.initial_co2_pa".into());
                let sp = params.climate.surface_pressure_pa;
                if sp > 0.0 {
                    follow_formula(
                        &mut params.climate.co2_ppm,
                        old.initial_co2_pa / sp * 1.0e6,
                        new / sp * 1.0e6,
                        "climate.co2_ppm",
                        &mut t,
                    );
                }
            }
            "initial_o2_pa" => {
                spec.initial_o2_pa = new;
                t.push("spec.initial_o2_pa".into());
                follow(
                    &mut params.minerals.oxygen_pa,
                    old.initial_o2_pa,
                    new,
                    "minerals.oxygen_pa",
                    &mut t,
                );
            }
            "rotation_period_s" => {
                bodies.iter_mut().for_each(|b| b.rotation_period_s = new);
                t.push("bodies[*].rotation_period_s".into());
            }
            "orbital_period_s" => {
                bodies.iter_mut().for_each(|b| b.orbital_period_s = new);
                t.push("bodies[*].orbital_period_s".into());
            }
            "obliquity_rad" => {
                bodies.iter_mut().for_each(|b| b.obliquity_rad = new);
                t.push("bodies[*].obliquity_rad".into());
            }
            "eccentricity" => {
                bodies.iter_mut().for_each(|b| b.eccentricity = new);
                t.push("bodies[*].eccentricity".into());
            }
            "lunar_tidal_heat_w" => {
                bodies.iter_mut().for_each(|b| b.lunar_tidal_heat_w = new);
                t.push("bodies[*].lunar_tidal_heat_w".into());
            }
            other => {
                return Err(DeepTimeError::invalid_config(format!(
                    "spec override '{other}' is not a spec or body value (expected one of {})",
                    SPEC_OVERRIDE_KEYS.join(", ")
                )));
            }
        }
        applied.push(AppliedSpecOverride {
            key: key.to_string(),
            value: new,
            targets: t,
        });
    }
    if shell_derived {
        let rebuilt = ShellParams::from_spec(spec)?;
        if rebuilt != params.shell {
            params.shell = rebuilt;
            for a in applied.iter_mut().filter(|a| {
                matches!(
                    a.key.as_str(),
                    "gravity_m_s2" | "mantle_density_kg_m3" | "ocean_water_mass_kg"
                )
            }) {
                a.targets.push("shell (ShellParams::from_spec)".into());
            }
        }
    }
    spec.validate()?;
    params.validate()?;
    Ok(applied)
}
