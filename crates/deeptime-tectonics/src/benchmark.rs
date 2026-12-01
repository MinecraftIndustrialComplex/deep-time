// SPDX-License-Identifier: MPL-2.0
//! Day-1 real-Earth NNR-MORVEL56 kinematic/dynamic benchmark (Decision D-01).
//!
//! Constructs a simplified present-day 8-plate Earth (Pacific, Nazca, Indo-Australian, North
//! America, South America, Eurasia, Africa, Antarctica) with continental cratons, age-graded
//! oceanic basins from spreading ridges to trenches, damaged plate boundaries, and real
//! circum-Pacific and Sunda subduction slabs. Runs the continuum viscoplastic thin-sheet solver
//! ([`TectonicModel`]) and compares the emergent velocity field against the Argus, Gordon & DeMets
//! (2011, G3 12, Q11001) NNR-MORVEL56 reference Euler poles.
#![allow(clippy::needless_range_loop)] // Index loops mirror per-cell field notation.

use crate::model::TectonicModel;
use crate::provider::{BoundaryParams, EulerPlate};
use crate::slab::{SECONDS_PER_MYR, SlabState, half_space_mass_deficit};
use crate::solver::{SheetColumns, SheetParams, net_rotation};
use deeptime_kernel::column::{ColumnInput, ColumnModel, ColumnParams};
use deeptime_kernel::mesh::{
    CubedSphere, add3, cross3, dir_from_lat_lon, dot3, lat_lon, norm3, scale3, sub3,
};
use deeptime_model::{DeepTimeResult, PlanetSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Earth mean radius (m).
pub const EARTH_RADIUS_M: f64 = 6.371e6;
/// Conversion factor from cm/yr to m/s.
pub const CM_PER_YR_TO_M_S: f64 = 0.01 / (SECONDS_PER_MYR * 1e-6);

/// The 8 major tectonic plates of the present-day Earth benchmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EarthPlate {
    Pacific,
    Nazca,
    IndoAustralian,
    NorthAmerica,
    SouthAmerica,
    Eurasia,
    Africa,
    Antarctica,
}

impl EarthPlate {
    pub const ALL: [Self; 8] = [
        Self::Pacific,
        Self::Nazca,
        Self::IndoAustralian,
        Self::NorthAmerica,
        Self::SouthAmerica,
        Self::Eurasia,
        Self::Africa,
        Self::Antarctica,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Pacific => "pacific",
            Self::Nazca => "nazca",
            Self::IndoAustralian => "indo_australian",
            Self::NorthAmerica => "north_america",
            Self::SouthAmerica => "south_america",
            Self::Eurasia => "eurasia",
            Self::Africa => "africa",
            Self::Antarctica => "antarctica",
        }
    }

    /// True for plates carrying major attached oceanic subduction slabs (Pacific, Nazca,
    /// Indo-Australian).
    pub fn has_major_slab_pull(self) -> bool {
        matches!(self, Self::Pacific | Self::Nazca | Self::IndoAustralian)
    }

    /// Published Argus, Gordon & DeMets (2011, G3 12, Q11001, Table 2) NNR-MORVEL56 Euler pole
    /// `(pole_lat_deg, pole_lon_deg, omega_deg_per_myr)` converted into the kernel `+Y`-north
    /// right-handed Cartesian frame.
    pub fn nnr_morvel56_pole(self) -> EulerPlate {
        let (lat_deg, lon_deg, omega_deg_myr): (f64, f64, f64) = match self {
            Self::Pacific => (-63.58, 114.70, 0.6509),
            Self::Nazca => (46.23, -101.06, 0.6960),
            Self::IndoAustralian => (33.86, 37.94, 0.6316),
            Self::NorthAmerica => (-4.85, -80.64, 0.2090),
            Self::SouthAmerica => (-22.62, -112.83, 0.1091),
            Self::Eurasia => (48.85, -106.50, 0.2226),
            Self::Africa => (47.62, -68.84, 0.2923),
            Self::Antarctica => (65.42, -118.11, 0.2499),
        };
        let axis = dir_from_lat_lon(lat_deg.to_radians(), lon_deg.to_radians());
        let omega_rad_s = omega_deg_myr.to_radians() / SECONDS_PER_MYR;
        EulerPlate {
            name: self.name().into(),
            omega_rad_s: scale3(axis, omega_rad_s),
        }
    }
}

/// Deterministic spherical partition of present-day Earth into the 8 major plates.
pub fn classify_earth_plate(lat_deg: f64, lon_deg: f64) -> EarthPlate {
    // Antarctica south of the circum-Antarctic ridge system.
    let ant_lat = if (62.0..=175.0).contains(&lon_deg) || (-16.0..62.0).contains(&lon_deg) {
        -48.0
    } else {
        -56.0
    };
    if lat_deg < ant_lat {
        return EarthPlate::Antarctica;
    }
    // Nazca between East Pacific Rise (-112 deg) and Peru-Chile trench (-74 deg).
    if (-48.0..=6.0).contains(&lat_deg) && (-112.0..-74.0).contains(&lon_deg) {
        return EarthPlate::Nazca;
    }
    // Pacific: east of Western Pacific / Tonga-Kermadec trenches, west of EPR / NA margin, south
    // of Aleutian trench (54 deg).
    let pac_east_na = -112.0 - 0.8 * (lat_deg - 25.0).max(0.0);
    let in_pac_west_hemi = lat_deg <= 54.0 && lon_deg < pac_east_na;
    let in_pac_east_hemi = if lat_deg < -10.0 {
        lon_deg >= 175.0
    } else if lat_deg <= 54.0 {
        lon_deg >= 145.0
    } else {
        false
    };
    if in_pac_west_hemi || in_pac_east_hemi {
        return EarthPlate::Pacific;
    }
    // Indo-Australian: east of Central Indian Ridge (62 deg), north of SE Indian Ridge (-48 deg),
    // south of Himalaya (26 deg) / Sunda-Java trench (-5 deg) / Coral Sea (-10 deg).
    if lon_deg >= 62.0 {
        let au_north = if lon_deg < 95.0 {
            26.0
        } else if lon_deg < 145.0 {
            -5.0
        } else {
            -10.0
        };
        if lat_deg < au_north {
            return EarthPlate::IndoAustralian;
        }
    }
    // South America: between Peru-Chile trench (-74 deg) and South Mid-Atlantic Ridge (-16 deg).
    if lat_deg < 12.0 && (-74.0..-16.0).contains(&lon_deg) {
        return EarthPlate::SouthAmerica;
    }
    // Africa: between Mid-Atlantic Ridge (-16 deg) and Central Indian Ridge (62 deg), south of
    // Alpine/Mediterranean margin (34 deg).
    if lat_deg < 34.0 && (-16.0..62.0).contains(&lon_deg) {
        return EarthPlate::Africa;
    }
    // North America: west of North Mid-Atlantic Ridge (-28 deg) and north of South America.
    if lon_deg < -28.0 {
        return EarthPlate::NorthAmerica;
    }
    EarthPlate::Eurasia
}

/// True when `(lat_deg, lon_deg)` lies inside one of the simplified present-day continental cratons.
fn is_present_continent(plate: EarthPlate, lat_deg: f64, lon_deg: f64) -> bool {
    match plate {
        EarthPlate::NorthAmerica => {
            ((18.0..=70.0).contains(&lat_deg) && (-126.0..=-58.0).contains(&lon_deg))
                || ((60.0..=80.0).contains(&lat_deg) && (-52.0..=-28.0).contains(&lon_deg))
        }
        EarthPlate::SouthAmerica => {
            (-50.0..=10.0).contains(&lat_deg) && (-74.0..=-36.0).contains(&lon_deg)
        }
        EarthPlate::Africa => {
            (-34.0..=34.0).contains(&lat_deg) && (-16.0..=50.0).contains(&lon_deg)
        }
        EarthPlate::Eurasia => {
            ((35.0..=72.0).contains(&lat_deg) && (-8.0..=142.0).contains(&lon_deg))
                || ((5.0..=35.0).contains(&lat_deg) && (95.0..=122.0).contains(&lon_deg))
                || ((14.0..=34.0).contains(&lat_deg) && (36.0..=58.0).contains(&lon_deg))
        }
        EarthPlate::IndoAustralian => {
            ((-38.0..=-12.0).contains(&lat_deg) && (114.0..=152.0).contains(&lon_deg))
                || ((8.0..=26.0).contains(&lat_deg) && (70.0..=88.0).contains(&lon_deg))
        }
        EarthPlate::Antarctica => lat_deg < -68.0,
        EarthPlate::Pacific | EarthPlate::Nazca => false,
    }
}

/// Seafloor thermal age (Myr, binned to 5 Myr) increasing away from spreading ridges.
fn oceanic_age_myr(plate: EarthPlate, lat_deg: f64, lon_deg: f64) -> f64 {
    let bin = |age: f64| ((age / 5.0).round() * 5.0).clamp(5.0, 145.0);
    match plate {
        EarthPlate::Pacific => {
            // Distance west of East Pacific Rise (~lon -112 deg), wrapping past the dateline.
            let west_deg = (-112.0 - lon_deg).rem_euclid(360.0).min(120.0);
            bin(5.0 + 1.15 * west_deg)
        }
        EarthPlate::Nazca => {
            let east_deg = (lon_deg - (-112.0)).clamp(0.0, 40.0);
            bin(5.0 + 1.3 * east_deg)
        }
        EarthPlate::IndoAustralian => {
            let north_deg = (lat_deg - (-48.0)).clamp(0.0, 50.0);
            bin(5.0 + 1.9 * north_deg)
        }
        EarthPlate::NorthAmerica | EarthPlate::SouthAmerica => {
            let ridge_lon = if lat_deg >= 12.0 { -28.0 } else { -16.0 };
            let dist = (ridge_lon - lon_deg).abs().min(50.0);
            bin(5.0 + 2.0 * dist)
        }
        EarthPlate::Africa | EarthPlate::Eurasia => {
            let d_mar = (lon_deg - (-20.0)).abs();
            let d_ir = (lon_deg - 62.0).abs();
            let dist = d_mar.min(d_ir).min(50.0);
            bin(5.0 + 2.0 * dist)
        }
        EarthPlate::Antarctica => {
            let south_deg = (-52.0 - lat_deg).clamp(0.0, 30.0);
            bin(5.0 + 2.5 * south_deg)
        }
    }
}

/// Returns `(slab_age_myr, slab_length_m)` if a boundary between `subducting` and `overriding`
/// corresponds to a real present-day subduction arc, or `None` for ridges/transforms/collisions.
fn real_subduction_arc(
    subducting: EarthPlate,
    overriding: EarthPlate,
    lat_deg: f64,
    lon_deg: f64,
) -> Option<(f64, f64)> {
    match (subducting, overriding) {
        // Western Pacific (Kurile, Japan, Izu-Bonin, Mariana, Philippine arcs).
        (EarthPlate::Pacific, EarthPlate::Eurasia) if (-5.0..=55.0).contains(&lat_deg) => {
            Some((130.0, 660_000.0))
        }
        // Aleutian trench along the northern Pacific margin.
        (EarthPlate::Pacific, EarthPlate::NorthAmerica)
            if lat_deg >= 46.0 && (lon_deg >= 150.0 || lon_deg <= -132.0) =>
        {
            Some((85.0, 520_000.0))
        }
        // Tonga-Kermadec / SW Pacific trench.
        (EarthPlate::Pacific, EarthPlate::IndoAustralian) if (-48.0..=-6.0).contains(&lat_deg) => {
            Some((110.0, 620_000.0))
        }
        // Peru-Chile Andean subduction zone.
        (EarthPlate::Nazca, EarthPlate::SouthAmerica) if (-48.0..=8.0).contains(&lat_deg) => {
            Some((55.0, 580_000.0))
        }
        // Sumatra-Java-Sunda-Banda trench (excludes India-Eurasia continental collision west of 92E).
        (EarthPlate::IndoAustralian, EarthPlate::Eurasia)
            if (92.0..=148.0).contains(&lon_deg) && (-15.0..=10.0).contains(&lat_deg) =>
        {
            Some((95.0, 620_000.0))
        }
        _ => None,
    }
}

/// Sea level placing a zero-age 7 km oceanic ridge column at 2.6 km water depth.
fn ridge_sea_level(model: &ColumnModel) -> DeepTimeResult<f64> {
    let p = model.params();
    let dry = model.evaluate(&ColumnInput {
        sediment_thickness_m: 0.0,
        felsic_thickness_m: 0.0,
        mafic_thickness_m: 7_000.0,
        thermal_age_myr: 0.0,
        mantle_delta_t_k: 0.0,
        ice_thickness_m: 0.0,
        water_depth_m: 0.0,
        extension_channels: BTreeMap::new(),
    })?;
    Ok(dry.airy_elev_m + 2_600.0 * (1.0 - p.water_density_kg_m3 / p.mantle_density_kg_m3))
}

/// Removes global rigid-body net rotation from a local-dof velocity vector `(east, north)` so the
/// field sits in the exact no-net-rotation (NNR) frame matching NNR-MORVEL56.
pub fn project_no_net_rotation(mesh: &CubedSphere, v: &[f64]) -> Vec<f64> {
    let omega = net_rotation(mesh, v);
    let r = mesh.radius_m();
    let n = mesh.cell_count();
    let mut out = Vec::with_capacity(2 * n);
    for c in 0..n {
        let v_rot = cross3(omega, scale3(mesh.pos[c], r));
        let t_rot = mesh.tangent_from_3d(c, v_rot);
        out.push(v[2 * c] - t_rot[0]);
        out.push(v[2 * c + 1] - t_rot[1]);
    }
    out
}

/// Per-plate comparison between `TectonicModel` predicted NNR velocities and NNR-MORVEL56.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlateComparison {
    pub plate: EarthPlate,
    pub cell_count: usize,
    pub predicted_mean_speed_cm_yr: f64,
    pub reference_mean_speed_cm_yr: f64,
    pub predicted_rms_cm_yr: f64,
    pub reference_rms_cm_yr: f64,
    /// Area-weighted cosine similarity `<v_pred . v_ref> / (||v_pred|| ||v_ref||)` over the plate.
    pub vector_alignment: f64,
}

/// Summary report of the Day-1 NNR-MORVEL56 real-Earth tectonic benchmark.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NnrMorvel56Report {
    pub face_res: u32,
    pub plates: Vec<PlateComparison>,
    pub global_rms_predicted_cm_yr: f64,
    pub global_rms_reference_cm_yr: f64,
    /// Global area-weighted 3D tangent vector cosine similarity with NNR-MORVEL56.
    pub global_vector_correlation: f64,
    /// Pearson correlation across the 8 plates' mean speeds vs NNR-MORVEL56 reference speeds.
    pub plate_speed_pearson_r: f64,
    /// Ratio of mean oceanic slab-pulled plate speed (`PA, NZ, AU`) to slow continental/ridge
    /// plates (`AF, AN, EU, NA, SA`).
    pub oceanic_to_continental_speed_ratio: f64,
    pub picard_iters: usize,
    pub linear_iters: usize,
    pub slab_pull_power_w: f64,
    pub gpe_power_w: f64,
    pub basal_drag_dissipation_w: f64,
}

impl NnrMorvel56Report {
    pub fn plate(&self, plate: EarthPlate) -> Option<&PlateComparison> {
        self.plates.iter().find(|p| p.plate == plate)
    }
}

/// Evaluates the NNR-MORVEL56 reference velocity field (m/s, interleaved `(east, north)` dofs) for
/// a mesh given each cell's [`EarthPlate`].
pub fn nnr_morvel56_reference_dofs(mesh: &CubedSphere, plate_of_cell: &[EarthPlate]) -> Vec<f64> {
    let r = mesh.radius_m();
    let poles: BTreeMap<EarthPlate, [f64; 3]> = EarthPlate::ALL
        .iter()
        .map(|&p| (p, p.nnr_morvel56_pole().omega_rad_s))
        .collect();
    let mut v = Vec::with_capacity(2 * mesh.cell_count());
    for (c, &pl) in plate_of_cell.iter().enumerate() {
        let v3 = cross3(poles[&pl], scale3(mesh.pos[c], r));
        let t = mesh.tangent_from_3d(c, v3);
        v.extend_from_slice(&t);
    }
    v
}

/// Builds and runs the simplified present-day 8-plate Earth benchmark on `CubedSphere::new(face_res,
/// EARTH_RADIUS_M)` and compares the resulting `TectonicModel` velocities against NNR-MORVEL56.
pub fn run_nnr_morvel56_benchmark(
    face_res: u32,
) -> DeepTimeResult<(TectonicModel, NnrMorvel56Report)> {
    let mesh = CubedSphere::new(face_res, EARTH_RADIUS_M)?;
    let n = mesh.cell_count();
    let col_model = ColumnModel::new(
        ColumnParams::silicate_from_spec(&PlanetSpec::earthlike(), 288.0)?,
        vec![],
    )?;
    let sea_level = ridge_sea_level(&col_model)?;

    let mut plate_of_cell = Vec::with_capacity(n);
    let mut lat_deg = Vec::with_capacity(n);
    let mut lon_deg = Vec::with_capacity(n);
    for c in 0..n {
        let (la, lo) = lat_lon(mesh.pos[c]);
        let (la_d, lo_d) = (la.to_degrees(), lo.to_degrees());
        lat_deg.push(la_d);
        lon_deg.push(lo_d);
        plate_of_cell.push(classify_earth_plate(la_d, lo_d));
    }

    let mut cols = SheetColumns {
        sediment_thickness_m: vec![0.0; n],
        felsic_thickness_m: vec![0.0; n],
        mafic_thickness_m: vec![7_000.0; n],
        thermal_age_myr: vec![60.0; n],
        mantle_delta_t_k: vec![0.0; n],
    };
    for c in 0..n {
        let pl = plate_of_cell[c];
        if is_present_continent(pl, lat_deg[c], lon_deg[c]) {
            cols.felsic_thickness_m[c] = 35_000.0;
            cols.mafic_thickness_m[c] = 0.0;
            cols.thermal_age_myr[c] = 300.0;
        } else {
            cols.thermal_age_myr[c] = oceanic_age_myr(pl, lat_deg[c], lon_deg[c]);
        }
    }

    // Weakened plate boundaries and real subduction slabs along active trenches.
    let mut damage = vec![0.0; n];
    let mut slab = SlabState::new(n);
    let rho_alpha_dt = 3_300.0 * 3.0e-5 * 1_362.0;
    for c in 0..n {
        let pl = plate_of_cell[c];
        let mut is_boundary = false;
        let mut slab_spec: Option<(f64, f64)> = None;
        let mut over_dir = [0.0; 3];
        for &nbr_u32 in &mesh.stencil_of(c)[1..] {
            let nbr = nbr_u32 as usize;
            let npl = plate_of_cell[nbr];
            if npl != pl {
                is_boundary = true;
                if let Some((age_myr, len_m)) = real_subduction_arc(pl, npl, lat_deg[c], lon_deg[c])
                {
                    slab_spec = Some(match slab_spec {
                        Some((a0, l0)) => (a0.max(age_myr), l0.max(len_m)),
                        None => (age_myr, len_m),
                    });
                    let d = sub3(mesh.pos[nbr], mesh.pos[c]);
                    over_dir = add3(over_dir, d);
                }
            }
        }
        if is_boundary {
            damage[c] = 1.0;
        }
        if let Some((age_myr, len_m)) = slab_spec {
            let p = mesh.pos[c];
            let tang = sub3(over_dir, scale3(p, dot3(over_dir, p)));
            let tn = norm3(tang);
            if tn > 0.0 {
                let dm = half_space_mass_deficit(rho_alpha_dt, 1.0e-6, age_myr * SECONDS_PER_MYR);
                let line_mass = dm * len_m;
                // Subducting-side trench cells form a single-cell band of width dx, so surface
                // slab density S = (dm' * l_s) / dx reproduces the exact slab line mass per meter.
                slab.s_kg_m2[c] = line_mass / mesh.cell_spacing_m(c);
                slab.polarity_dir[c] = scale3(tang, 1.0 / tn);
            }
        }
    }

    let params = SheetParams::earth_like(PlanetSpec::earthlike().yield_stress_pa);
    let model = TectonicModel::new(
        mesh.clone(),
        col_model,
        sea_level,
        params,
        BoundaryParams::default(),
        cols,
        damage,
        slab,
        2011,
    )?;

    let v_pred = project_no_net_rotation(&mesh, &model.solution().v);
    let v_ref = project_no_net_rotation(&mesh, &nnr_morvel56_reference_dofs(&mesh, &plate_of_cell));

    let mut plates_out = Vec::with_capacity(EarthPlate::ALL.len());
    let (mut g_dot, mut g_p2, mut g_r2, mut g_area) = (0.0, 0.0, 0.0, 0.0);
    for &pl in &EarthPlate::ALL {
        let (mut a_sum, mut sp_p, mut sp_r, mut p2, mut r2, mut dot_pr) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let mut count = 0usize;
        for c in 0..n {
            if plate_of_cell[c] != pl {
                continue;
            }
            count += 1;
            let a = mesh.area_m2[c];
            let (pe, pn) = (v_pred[2 * c], v_pred[2 * c + 1]);
            let (re, rn) = (v_ref[2 * c], v_ref[2 * c + 1]);
            let pm = pe.hypot(pn);
            let rm = re.hypot(rn);
            a_sum += a;
            sp_p += a * pm;
            sp_r += a * rm;
            p2 += a * (pe * pe + pn * pn);
            r2 += a * (re * re + rn * rn);
            dot_pr += a * (pe * re + pn * rn);
        }
        g_dot += dot_pr;
        g_p2 += p2;
        g_r2 += r2;
        g_area += a_sum;
        let alignment = if p2 > 0.0 && r2 > 0.0 {
            dot_pr / (p2 * r2).sqrt()
        } else {
            0.0
        };
        plates_out.push(PlateComparison {
            plate: pl,
            cell_count: count,
            predicted_mean_speed_cm_yr: (sp_p / a_sum.max(1.0)) / CM_PER_YR_TO_M_S,
            reference_mean_speed_cm_yr: (sp_r / a_sum.max(1.0)) / CM_PER_YR_TO_M_S,
            predicted_rms_cm_yr: (p2 / a_sum.max(1.0)).sqrt() / CM_PER_YR_TO_M_S,
            reference_rms_cm_yr: (r2 / a_sum.max(1.0)).sqrt() / CM_PER_YR_TO_M_S,
            vector_alignment: alignment,
        });
    }

    let global_vector_correlation = if g_p2 > 0.0 && g_r2 > 0.0 {
        g_dot / (g_p2 * g_r2).sqrt()
    } else {
        0.0
    };
    let xs: Vec<f64> = plates_out
        .iter()
        .map(|p| p.predicted_mean_speed_cm_yr)
        .collect();
    let ys: Vec<f64> = plates_out
        .iter()
        .map(|p| p.reference_mean_speed_cm_yr)
        .collect();
    let plate_speed_pearson_r = pearson_correlation(&xs, &ys);

    let mean_of = |pred: fn(&PlateComparison) -> bool| -> f64 {
        let mut s = 0.0;
        let mut k = 0;
        for p in &plates_out {
            if pred(p) {
                s += p.predicted_mean_speed_cm_yr;
                k += 1;
            }
        }
        s / k.max(1) as f64
    };
    let fast_mean = mean_of(|p| p.plate.has_major_slab_pull());
    let slow_mean = mean_of(|p| !p.plate.has_major_slab_pull());

    let sol = model.solution();
    let report = NnrMorvel56Report {
        face_res,
        plates: plates_out,
        global_rms_predicted_cm_yr: (g_p2 / g_area).sqrt() / CM_PER_YR_TO_M_S,
        global_rms_reference_cm_yr: (g_r2 / g_area).sqrt() / CM_PER_YR_TO_M_S,
        global_vector_correlation,
        plate_speed_pearson_r,
        oceanic_to_continental_speed_ratio: fast_mean / slow_mean.max(1e-12),
        picard_iters: sol.picard_iters,
        linear_iters: sol.linear_iters,
        slab_pull_power_w: sol.forces.slab_pull_power_w,
        gpe_power_w: sol.forces.gpe_power_w,
        basal_drag_dissipation_w: sol.forces.basal_drag_dissipation_w,
    };
    Ok((model, report))
}

fn pearson_correlation(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    if n < 2.0 {
        return 0.0;
    }
    let mx = x.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let (mut num, mut vx, mut vy) = (0.0, 0.0, 0.0);
    for (&a, &b) in x.iter().zip(y) {
        let dx = a - mx;
        let dy = b - my;
        num += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    if vx > 0.0 && vy > 0.0 {
        num / (vx * vy).sqrt()
    } else {
        0.0
    }
}
