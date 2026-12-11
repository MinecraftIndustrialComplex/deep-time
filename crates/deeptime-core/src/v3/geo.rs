// SPDX-License-Identifier: MPL-2.0
//! Solid-planet stages: initial crust, mantle (thermal 1D + buoyancy shell + plumes), the
//! continuum thin-sheet tectonics, the single carrier motion kernel with subduction / collision
//! / ridge-accretion reconciliation, and flexural column isostasy.

use super::context::{EngineContext, EpochLog};
use super::presets::{CrustScheme, YEAR_S};
use super::state::{CarrierStructure, MantleCarried, RockBudget, SegmentTracker, TectonicCarried};
use deeptime_kernel::column::{ColumnInput, ColumnOutput, FlexureSolver};
use deeptime_kernel::mesh::{cross3, dot3};
use deeptime_model::{
    CausalEvent, DeepTimeError, DeepTimeResult, FieldId, InteriorProfile, MaterialId,
    PlanetBodyParams, SimEra, StableId, StrataStack, StrataUnit,
};
use deeptime_physics::mantle::ThermalForcing;
use deeptime_physics::mantle::{MYR_S, MantleShell, PlumeStep, ShellForcing};
use deeptime_physics::structure::Detachment;
use deeptime_physics::structure::{
    CrustColumn, CrustLayer, DatedEvent, FaultEvent, FaultKind, FoldEvent, MantleTectonite,
    Penrose, StructuralEvent, Surface,
};
use deeptime_physics::tectonics::{
    BoundaryClass, ColumnFields, PlateTracker, SheetColumns, SlabState, TrenchLedger,
    classify_boundaries, damage_step, partition_plates, slab_forcing_with_divergence,
    solve_sheet_with_executor, trench_inputs_from_boundaries,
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
/// RMS lateral temperature anomaly of the convective planform as a fraction of the
/// mantle-to-surface temperature contrast (about 95 K for an Earth-like 1,640 K contrast).
pub const CONVECTIVE_SEED_CONTRAST_FRACTION: f64 = 0.07;
/// Time over which the large-scale convective planform reorganizes (s): the up- and
/// downwellings of a vigorously convecting mantle migrate on a few overturn times
/// (`MantleShell::convective_planform`).
pub const CONVECTIVE_REORGANIZATION_TIME_S: f64 = 300.0 * MYR_S;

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

/// Initial crust and the inherited lithospheric weakness of a new planet.
pub struct InitialCrust {
    /// Per-cell crust (cell order).
    pub columns: Vec<InitialColumn>,
    /// Inherited slip damage in `[0, 1]`: the boundaries of the initial plate network on a
    /// planet whose lid starts mobile; hot young lithosphere along the ridges and the rifted
    /// passive margins of the continents otherwise (zero on one-plate worlds).
    pub inherited_damage: Vec<f64>,
    /// Slabs hanging from the trenches of the initial plate network (zero `S` without one).
    pub slab: SlabState,
    /// Plate of every cell in the initial plate network, [`NO_PLATE`] without one.
    pub plate_of_cell: Vec<u32>,
}

/// Plate id of a cell outside any initial plate network.
pub const NO_PLATE: u32 = u32::MAX;

/// Keyed unit vector `k` of `stream`.
fn keyed_unit(seed: u64, stream: &str, k: u64) -> DeepTimeResult<[f64; 3]> {
    let rng = Philox4x64::new(seed, stream, k, 0);
    unit([
        rng.standard_normal(0),
        rng.standard_normal(1),
        rng.standard_normal(2),
    ])
}

/// Legendre polynomial `P_l(x)` by the Bonnet recurrence.
fn legendre(l: u32, x: f64) -> f64 {
    let (mut p0, mut p1) = (1.0, x);
    if l == 0 {
        return p0;
    }
    for k in 1..l {
        let kf = f64::from(k);
        let p2 = ((2.0 * kf + 1.0) * x * p1 - kf * p0) / (kf + 1.0);
        p0 = p1;
        p1 = p2;
    }
    p1
}

/// A keyed sum of zonal spherical harmonics `a P_l(u . x)` (each an exact degree-`l` harmonic
/// about a keyed axis `u`) with a red `l^-slope` amplitude spectrum, normalized to unit expected
/// variance over the sphere (`<P_l^2> = 1 / (2 l + 1)`). It is a function of the unit position
/// only, so every resolution samples the same field.
struct HarmonicField {
    modes: Vec<(u32, [f64; 3], f64)>,
}

impl HarmonicField {
    fn new(
        seed: u64,
        stream: &str,
        degrees: std::ops::RangeInclusive<u32>,
        axes_per_degree: u64,
        slope: f64,
    ) -> DeepTimeResult<Self> {
        let mut modes = Vec::new();
        let mut var = 0.0;
        for l in degrees {
            for k in 0..axes_per_degree {
                let key = u64::from(l) * 64 + k;
                let axis = keyed_unit(seed, stream, key)?;
                let rng = Philox4x64::new(seed, stream, key, 1);
                let a = rng.standard_normal(0) / f64::from(l).powf(slope);
                var += a * a / (2.0 * f64::from(l) + 1.0);
                modes.push((l, axis, a));
            }
        }
        if !(var.is_finite() && var > 0.0) {
            return Err(DeepTimeError::numerical_divergence(
                "core.v3.crust",
                0,
                format!("degenerate harmonic field {stream}"),
            ));
        }
        let s = var.sqrt().recip();
        for m in &mut modes {
            m.2 *= s;
        }
        Ok(Self { modes })
    }

    fn eval(&self, p: [f64; 3]) -> f64 {
        self.modes
            .iter()
            .map(|&(l, u, a)| a * legendre(l, dot3(u, p)))
            .sum()
    }
}

fn area_mean_of(ctx: &EngineContext, cells: &[usize], v: impl Fn(usize) -> f64) -> f64 {
    let (mut s, mut a) = (0.0, 0.0);
    for &c in cells {
        s += v(c) * ctx.mesh.area_m2[c];
        a += ctx.mesh.area_m2[c];
    }
    if a > 0.0 { s / a } else { 0.0 }
}

/// Angular radius of a spherical cap covering `fraction` of the sphere.
fn cap_angle(fraction: f64) -> f64 {
    (1.0 - 2.0 * fraction).clamp(-1.0, 1.0).acos()
}

/// Felsic thickness of the initial continental shelves at the coast as a fraction of the mean.
pub const SHELF_FELSIC_FRACTION: f64 = 0.4;
/// Interior-depth scale (in continent-score standard deviations) over which the felsic crust
/// thickens from shelf to craton.
const SHELF_WIDTH_SIGMA: f64 = 0.15;
/// Age-fraction scale of the inherited weakness of young ridge lithosphere.
const RIDGE_WEAKNESS_AGE_FRACTION: f64 = 0.1;
/// Continent-score scale (standard deviations) of the inherited weakness of rifted margins.
const MARGIN_WEAKNESS_SIGMA: f64 = 0.2;
/// Amplitude of the multi-scale noise added to the cratonic lobes of the continent score.
const CONTINENT_NOISE: f64 = 0.52;
/// Domain-warp amplitude of the continent score (unit-sphere displacement, about 15 degrees).
const CONTINENT_WARP: f64 = 0.25;
/// Relative relief of crustal thickness on a one-plate (stagnant or ice) world.
const ONE_PLATE_RELIEF: f64 = 0.2;

/// Initial crust of every cell (cell order), with the keyed convective mantle anomaly
/// `mantle_dt_k` (K) setting where the young ridge crust sits.
///
/// Planets with continents (`continent_caps > 0` and a positive felsic fraction): a continent
/// score of `caps` domain-warped, elongated cratonic lobes plus red-spectrum zonal harmonics
/// (`l = 2..=12`) is thresholded by bisection so the continental area fraction equals
/// `initial_felsic_fraction`. Continental felsic crust thickens smoothly from submerged shelves
/// at the coast to cratonic interiors, with keyed basin and shield blocks, normalized to the
/// preset mean; sediment is thicker on shelves and basins. Oceanic crust ages from `a0` along
/// the ridge network over the upwellings of the convective planform to `a1` over the
/// downwellings, so ridge push, slab pull and basal traction start out aligned (an age field
/// independent of the mantle flow leaves the lid stalled for tens of Myr). The ridge network and
/// the rifted continental margins inherit slip damage. One-plate planets: crustal thickness
/// relief of keyed `l = 1..=6` harmonics (hemispheric dichotomy, basins, rises) around the
/// preset mean.
///
/// Every field is a function of the unit position and the seed only, so all resolutions share
/// one macro-geography.
///
/// A planet whose lid starts mobile (`lid_mobile`, the 1D thermal model's diagnosis of the
/// planet's yield stress against its convective stress) starts from a mature plate network
/// instead ([`initial_plate_network`]): its ocean floor ages away from the network's ridges
/// and its trenches carry fully grown slabs, so plates move from epoch 1.
pub fn initial_crust(
    ctx: &EngineContext,
    mantle_dt_k: &[f64],
    lid_mobile: bool,
) -> DeepTimeResult<InitialCrust> {
    let p = &ctx.params.crust;
    let n = ctx.n();
    let seed = ctx.params.seed();
    let caps = u64::from(p.continent_caps);
    let f = ctx.spec.initial_felsic_fraction;
    let [a0, a1] = p.oceanic_age_myr;
    let all: Vec<usize> = (0..n).collect();
    if mantle_dt_k.len() != n {
        return Err(DeepTimeError::invalid_config(
            "initial crust needs one mantle anomaly per cell",
        ));
    }
    // Mantle coldness in (0, 1): ridges over upwellings, old floor over downwellings.
    let dt_rms = area_mean_of(ctx, &all, |c| mantle_dt_k[c] * mantle_dt_k[c]).sqrt();
    let coldness = |c: usize| {
        if dt_rms > 0.0 {
            0.5 * (1.0 - (mantle_dt_k[c] / dt_rms).tanh())
        } else {
            0.5
        }
    };

    if caps == 0 || f <= 0.0 {
        // One-plate world: thickness relief and smoothly varying age.
        let relief = HarmonicField::new(seed, "core.v3.crust.relief", 1..=6, 2, 1.0)?;
        let age_field = HarmonicField::new(seed, "core.v3.crust.age", 1..=4, 2, 1.0)?;
        let y: Vec<f64> = ctx
            .mesh
            .pos
            .iter()
            .map(|&q| relief.eval(q).tanh())
            .collect();
        let y_mean = area_mean_of(ctx, &all, |c| y[c]);
        // `y - y_mean` lies in `(-1 - |y_mean|, 1 + |y_mean|)`: the scale keeps every column
        // within `ONE_PLATE_RELIEF` of the mean and preserves the area mean exactly.
        let scale = ONE_PLATE_RELIEF / (1.0 + y_mean.abs());
        let columns = (0..n)
            .map(|c| {
                let maf = p.oceanic_mafic_m * (1.0 + scale * (y[c] - y_mean));
                let frac = 0.5 * (1.0 + age_field.eval(ctx.mesh.pos[c]).tanh());
                (
                    false,
                    p.oceanic_sediment_m,
                    0.0,
                    maf,
                    (a0 + (a1 - a0) * frac) * MYR_S,
                )
            })
            .collect();
        return Ok(InitialCrust {
            columns,
            inherited_damage: vec![0.0; n],
            slab: SlabState::new(n),
            plate_of_cell: vec![NO_PLATE; n],
        });
    }

    // Continent score: domain-warped elongated cratonic lobes plus multi-scale noise.
    let warp = [
        HarmonicField::new(seed, "core.v3.crust.warp_x", 2..=6, 1, 1.0)?,
        HarmonicField::new(seed, "core.v3.crust.warp_y", 2..=6, 1, 1.0)?,
        HarmonicField::new(seed, "core.v3.crust.warp_z", 2..=6, 1, 1.0)?,
    ];
    let noise = HarmonicField::new(seed, "core.v3.crust.coast", 2..=14, 3, 1.0)?;
    let blocks = HarmonicField::new(seed, "core.v3.crust.blocks", 4..=12, 2, 0.5)?;
    let lobe_angle = cap_angle(f / caps as f64);
    let mut lobes: Vec<([f64; 3], [f64; 3], f64, f64)> = Vec::new();
    for k in 0..caps {
        // Pick each craton centre by best-of-24 farthest-point sampling on the sphere so
        // continents distribute across both hemispheres instead of clumping into 1-2 blobs.
        let mut centre = keyed_unit(seed, "core.v3.continents", k * 32)?;
        if !lobes.is_empty() {
            let mut best_min_ang = -1.0_f64;
            for cand_idx in 0..24u64 {
                let cand = keyed_unit(seed, "core.v3.continents", k * 32 + cand_idx)?;
                let min_ang = lobes
                    .iter()
                    .map(|(c, ..)| dot3(cand, *c).clamp(-1.0, 1.0).acos())
                    .fold(f64::INFINITY, f64::min);
                if min_ang > best_min_ang {
                    best_min_ang = min_ang;
                    centre = cand;
                }
            }
        }
        let along = keyed_unit(seed, "core.v3.continents.axis", k)?;
        let t = unit(cross3(centre, along))?;
        let rng = Philox4x64::new(seed, "core.v3.continents.shape", k, 0);
        // Varied craton hierarchy (large continents, medium continents, and smaller microcontinents)
        // normalized around the cap radius.
        let hierarchy = if caps >= 5 {
            match k % 5 {
                0 => 1.25,
                1 => 1.12,
                2 => 0.96,
                3 => 0.85,
                _ => 0.68,
            }
        } else {
            1.0
        };
        let size = hierarchy * (1.0 + 0.18 * rng.standard_normal(0).tanh());
        let aspect = 1.0 + 0.65 * rng.f64(1);
        lobes.push((centre, t, lobe_angle * size * aspect.sqrt(), aspect));
    }
    let warped = |q: [f64; 3]| -> DeepTimeResult<[f64; 3]> {
        unit([
            q[0] + CONTINENT_WARP * warp[0].eval(q),
            q[1] + CONTINENT_WARP * warp[1].eval(q),
            q[2] + CONTINENT_WARP * warp[2].eval(q),
        ])
    };
    let mut pw = Vec::with_capacity(n);
    let mut score = Vec::with_capacity(n);
    // Dominant cratonic lobe of every cell.
    let mut craton = Vec::with_capacity(n);
    for c in 0..n {
        let q = warped(ctx.mesh.pos[c])?;
        let mut s = 0.0;
        let mut best = (f64::NEG_INFINITY, 0u32);
        for (k, &(centre, t, rad, aspect)) in lobes.iter().enumerate() {
            let ang = dot3(q, centre).clamp(-1.0, 1.0).acos();
            // Elongation along `t`: the across-axis component is stretched by `aspect`.
            let across = dot3(q, t).clamp(-1.0, 1.0).asin();
            let along = (ang * ang - across * across).max(0.0).sqrt();
            let d2 = (along / rad).powi(2) + (across * aspect / rad).powi(2);
            let lobe = (-d2).exp();
            s += lobe;
            if lobe > best.0 {
                best = (lobe, k as u32);
            }
        }
        score.push(s + CONTINENT_NOISE * noise.eval(q));
        pw.push(q);
        craton.push(best.1);
    }
    // Bisect the threshold so the continental area fraction equals `f`.
    let total: f64 = ctx.mesh.area_m2.iter().sum();
    let above = |tau: f64| -> f64 {
        score
            .iter()
            .zip(&ctx.mesh.area_m2)
            .filter(|(s, _)| **s > tau)
            .map(|(_, a)| a)
            .sum::<f64>()
            / total
    };
    let (mut lo, mut hi) = score
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &s| {
            (l.min(s), h.max(s))
        });
    lo -= 1.0;
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if above(mid) > f {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let tau = hi;
    let cont: Vec<bool> = score.iter().map(|&s| s > tau).collect();
    let sigma = area_mean_of(ctx, &all, |c| (score[c] - tau).powi(2)).sqrt();
    if !(sigma.is_finite() && sigma > 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "core.v3.crust",
            0,
            "degenerate continent score",
        ));
    }
    let cont_cells: Vec<usize> = (0..n).filter(|&c| cont[c]).collect();
    let ocean_cells: Vec<usize> = (0..n).filter(|&c| !cont[c]).collect();

    // Continental interior depth in [0, 1.3): shelves at the coast, cratons inland, with keyed
    // shield (thick) and basin (thin) blocks inland.
    let interior = |c: usize| {
        let xi = (score[c] - tau) / sigma;
        let s = 1.0 - (-xi / SHELF_WIDTH_SIGMA).exp();
        s * (1.0 + 0.3 * blocks.eval(pw[c]).tanh())
    };
    let mean_interior = area_mean_of(ctx, &cont_cells, interior);
    let floor = SHELF_FELSIC_FRACTION * p.continental_felsic_m;
    if !(mean_interior > 0.0 && p.continental_felsic_m > floor) && !cont_cells.is_empty() {
        return Err(DeepTimeError::invalid_config(
            "initial continents need positive felsic thickness and interior relief",
        ));
    }
    let felsic_gain = (p.continental_felsic_m - floor) / mean_interior;
    let sed_raw = |c: usize| 1.5 - interior(c) / 1.3;
    let mean_sed = area_mean_of(ctx, &cont_cells, sed_raw);

    let continental_column = |c: usize| -> InitialColumn {
        let sed = if mean_sed > 0.0 {
            p.continental_sediment_m * sed_raw(c) / mean_sed
        } else {
            0.0
        };
        (
            true,
            sed,
            floor + felsic_gain * interior(c),
            p.continental_mafic_m,
            p.continental_age_myr * MYR_S,
        )
    };
    let oceanic_column = |frac: f64, mean_ocean_sed: f64| -> InitialColumn {
        let sed = if mean_ocean_sed > 0.0 {
            p.oceanic_sediment_m * (0.5 + frac) / mean_ocean_sed
        } else {
            0.0
        };
        (
            false,
            sed,
            0.0,
            p.oceanic_mafic_m,
            (a0 + (a1 - a0) * frac) * MYR_S,
        )
    };

    if lid_mobile {
        let cores: Vec<Option<u32>> = (0..n)
            .map(|c| if cont[c] { Some(craton[c]) } else { None })
            .collect();
        let net = initial_plate_network(ctx, &cont, &cores, mantle_dt_k)?;
        let frac = |c: usize| ((net.age_myr[c] - a0) / (a1 - a0)).clamp(0.0, 1.0);
        let mean_ocean_sed = area_mean_of(ctx, &ocean_cells, |c| 0.5 + frac(c));
        let columns = (0..n)
            .map(|c| {
                if cont[c] {
                    continental_column(c)
                } else {
                    oceanic_column(frac(c), mean_ocean_sed)
                }
            })
            .collect();
        return Ok(InitialCrust {
            columns,
            inherited_damage: net.damage,
            slab: net.slab,
            plate_of_cell: net.plate_of_cell,
        });
    }

    // Seafloor age fraction: normalize mantle temperature anomaly across the oceanic cells
    // themselves with a z-score tanh mapping so every seed forms both a young (a0) ridge belt
    // over oceanic upwellings and old (a1) seafloor over oceanic downwellings, even if the
    // hottest global plume happens to sit beneath a continent.
    let ocean_dt_mean = area_mean_of(ctx, &ocean_cells, |c| mantle_dt_k[c]);
    let ocean_dt_std = area_mean_of(ctx, &ocean_cells, |c| {
        (mantle_dt_k[c] - ocean_dt_mean).powi(2)
    })
    .sqrt();
    let age_frac = |c: usize| -> f64 {
        if ocean_dt_std > 0.0 {
            0.5 * (1.0 - ((mantle_dt_k[c] - ocean_dt_mean) / ocean_dt_std).tanh())
        } else {
            coldness(c)
        }
    };
    let mean_ocean_sed = area_mean_of(ctx, &ocean_cells, |c| 0.5 + age_frac(c));
    let inherited_damage = (0..n)
        .map(|c| {
            let margin = (-(score[c] - tau).abs() / (MARGIN_WEAKNESS_SIGMA * sigma)).exp();
            let ridge = if cont[c] {
                0.0
            } else {
                (-age_frac(c) / RIDGE_WEAKNESS_AGE_FRACTION).exp()
            };
            margin.max(ridge)
        })
        .collect();
    let columns = (0..n)
        .map(|c| {
            if cont[c] {
                continental_column(c)
            } else {
                oceanic_column(age_frac(c), mean_ocean_sed)
            }
        })
        .collect();
    Ok(InitialCrust {
        columns,
        inherited_damage,
        slab: SlabState::new(n),
        plate_of_cell: vec![NO_PLATE; n],
    })
}

// ---------------------------------------------------------------------------------------------
// Initial plate network.
// ---------------------------------------------------------------------------------------------

/// Fewest cells of a continent that core a plate of their own.
const PLATE_CORE_MIN_CELLS: usize = 2;
/// Relative amplitude of the keyed warp of the geodesic distances that partition the ocean
/// between plates (organic, non-polygonal plate boundaries).
const PLATE_BOUNDARY_WARP: f64 = 0.5;
/// Slowest half spreading rate that ages the floor of an initial ridge (m/s, 4 cm/yr). The
/// mantle-flow fit gives the direction and pattern of the initial motions but plates driven by
/// mature slabs move faster than the flow beneath them, so the initial ocean floor is aged at
/// a mobile lid's spreading rate: it starts as young as the plate system keeps it (mean
/// seafloor ages of 60 to 70 Myr), and sea level does not drift as the lid settles.
fn min_half_spreading_m_s() -> f64 {
    4.0 * 0.01 / YEAR_S
}

/// The mature plate network an initially mobile lid starts from.
pub struct InitialPlateNetwork {
    /// Plate of every cell.
    pub plate_of_cell: Vec<u32>,
    /// Angular velocity of every plate (rad/s, 3D).
    pub omega_rad_s: Vec<[f64; 3]>,
    /// Boundary class of every cell (`Interior` away from the network).
    pub class: Vec<BoundaryClass>,
    /// Seafloor age (Myr; the continental age on continents).
    pub age_myr: Vec<f64>,
    /// Slip damage: 1 on the network's boundary cells, 0 inside the plates.
    pub damage: Vec<f64>,
    /// Fully grown slabs below the subducting side of every trench.
    pub slab: SlabState,
}

/// Dijkstra key: distance, then cell index (deterministic ties).
#[derive(Clone, Copy, PartialEq)]
struct HeapKey(f64, usize);

impl Eq for HeapKey {}

impl PartialOrd for HeapKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reversed: `BinaryHeap` pops the smallest distance (and the smallest cell on ties).
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

/// Multi-source Dijkstra over the cell stencil graph: `(distance, label)` of the nearest source
/// for every reachable cell (`f64::INFINITY` and `u32::MAX` elsewhere). `cost(a, b)` is the
/// length of the edge between stencil neighbours `a` and `b`; only `allowed` cells are entered.
fn stencil_dijkstra(
    mesh: &deeptime_kernel::mesh::CubedSphere,
    sources: &[(usize, u32)],
    cost: &dyn Fn(usize, usize) -> f64,
    allowed: &dyn Fn(usize) -> bool,
) -> (Vec<f64>, Vec<u32>) {
    let n = mesh.cell_count();
    let mut dist = vec![f64::INFINITY; n];
    let mut label = vec![u32::MAX; n];
    let mut heap = std::collections::BinaryHeap::new();
    for &(c, l) in sources {
        if dist[c] > 0.0 || l < label[c] {
            dist[c] = 0.0;
            label[c] = l;
            heap.push(HeapKey(0.0, c));
        }
    }
    while let Some(HeapKey(d, c)) = heap.pop() {
        if d > dist[c] {
            continue;
        }
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            if !allowed(j) {
                continue;
            }
            let nd = d + cost(c, j);
            if nd < dist[j] || (nd == dist[j] && label[c] < label[j]) {
                dist[j] = nd;
                label[j] = label[c];
                heap.push(HeapKey(nd, j));
            }
        }
    }
    (dist, label)
}

/// Builds the mature plate network of a planet whose lid starts mobile.
///
/// - **Plates.** Every craton (the continental cells of one cratonic lobe, `core_of_cell`)
///   cores one plate, so continents start inside plates with welded passive margins, and two
///   cratons that grew together meet along a suture. Oceanic plates are seeded by
///   farthest-point sampling of the ocean until every ocean cell lies within
///   `plate_spacing_rad` of a seed, and every cell joins the plate whose core or seed is nearest
///   in a geodesic distance warped by a keyed harmonic field (organic boundaries).
/// - **Motions.** Each plate rotates with the rigid rotation that best fits (area-weighted least
///   squares) the mantle basal flow `v_b = -beta grad(delta_T_m)` beneath it, the flow that
///   drags the lithosphere in the sheet solve: plates diverge over upwellings and converge
///   over downwellings.
/// - **Boundaries.** A cell with a stencil neighbour on another plate is a boundary cell; the
///   mean relative motion across its foreign neighbours makes it a ridge (opening), a trench
///   (closing) or a transform (slip exceeding the normal rate). Every boundary is one fault
///   one cell wide: of each pair of facing boundary cells the subducting side of a trench and
///   otherwise the side of the lower plate id carries full slip damage; plate interiors none.
/// - **Ocean floor.** Every oceanic cell is `a0 + d / u` old (clamped to `[a0, a1]`), with `d`
///   its in-plate geodesic distance to the nearest ridge cell of its own plate and `u` that
///   ridge's half spreading rate (at least 1 cm/yr); plates without a ridge are `a1` old.
/// - **Slabs.** At a trench the oceanic side subducts under a continent, and between two oceanic
///   plates the plate that advances into the trench in the mantle frame sinks (each plate's
///   slabs hang from its leading edge and pull it the way it already moves); the subducting
///   boundary cell carries the fully grown slab `dm'(age) l_um / h` (the upper-mantle slab of a
///   mature trench) with its polarity toward the overriding plate. Continent-continent
///   convergence carries no slab.
///
/// Every input is a function of the seed, the continents and the mantle planform, so the
/// network is organic and data-driven.
pub fn initial_plate_network(
    ctx: &EngineContext,
    continental: &[bool],
    core_of_cell: &[Option<u32>],
    mantle_dt_k: &[f64],
) -> DeepTimeResult<InitialPlateNetwork> {
    let mesh = &ctx.mesh;
    let n = ctx.n();
    let p = &ctx.params.crust;
    let [a0, a1] = p.oceanic_age_myr;
    let r = mesh.radius_m();
    if continental.len() != n || core_of_cell.len() != n || mantle_dt_k.len() != n {
        return Err(DeepTimeError::invalid_config(
            "initial plate network needs one value per cell",
        ));
    }
    if !(p.plate_spacing_rad.is_finite() && p.plate_spacing_rad > 0.0) {
        return Err(DeepTimeError::invalid_config(format!(
            "crust.plate_spacing_rad must be finite > 0, got {}",
            p.plate_spacing_rad
        )));
    }
    let angle = |a: usize, b: usize| dot3(mesh.pos[a], mesh.pos[b]).clamp(-1.0, 1.0).acos();

    // Cratonic cores.
    let mut sources: Vec<(usize, u32)> = Vec::new();
    let mut by_core: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for c in 0..n {
        if let Some(k) = core_of_cell[c] {
            by_core.entry(k).or_default().push(c);
        }
    }
    let mut plates = 0u32;
    for cells in by_core.values() {
        if cells.len() >= PLATE_CORE_MIN_CELLS {
            sources.extend(cells.iter().map(|&c| (c, plates)));
            plates += 1;
        }
    }
    // Oceanic seeds by farthest-point sampling.
    let all = |_: usize| true;
    loop {
        let far = if sources.is_empty() {
            Some((f64::INFINITY, 0))
        } else {
            let (dist, _) = stencil_dijkstra(mesh, &sources, &angle, &all);
            (0..n)
                .filter(|&c| !continental[c])
                .map(|c| (dist[c], c))
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
        };
        match far {
            Some((d, c)) if d > p.plate_spacing_rad => {
                sources.push((c, plates));
                plates += 1;
            }
            _ => break,
        }
    }
    if plates < 2 {
        return Err(DeepTimeError::invalid_config(
            "initial plate network needs at least two plates",
        ));
    }
    // Warped partition.
    let warp = HarmonicField::new(ctx.params.seed(), "core.v3.plates.warp", 3..=10, 2, 0.7)?;
    let warp_at: Vec<f64> = mesh.pos.iter().map(|&q| warp.eval(q).tanh()).collect();
    let warped = |a: usize, b: usize| {
        angle(a, b) * (1.0 + PLATE_BOUNDARY_WARP * 0.5 * (warp_at[a] + warp_at[b]))
    };
    let (_, plate_of_cell) = stencil_dijkstra(mesh, &sources, &warped, &all);
    if plate_of_cell.contains(&u32::MAX) {
        return Err(DeepTimeError::invalid_config(
            "initial plate network left a cell without a plate",
        ));
    }

    // Plate motions from the mantle basal flow.
    let beta = ctx.params.sheet.mantle_flow_m2_s_k;
    let filtered = deeptime_physics::tectonics::mantle_flow_filter(
        mesh,
        mantle_dt_k,
        ctx.params.sheet.mantle_flow_filter_length_m,
    )?;
    let gt = ctx.grad.scalar_gradient(&filtered)?;
    let mut m = vec![[0.0f64; 9]; plates as usize];
    let mut b = vec![[0.0f64; 3]; plates as usize];
    for c in 0..n {
        let k = plate_of_cell[c] as usize;
        let a = mesh.area_m2[c];
        let q = mesh.pos[c];
        let vb = mesh.tangent_to_3d(c, [-beta * gt[c][0], -beta * gt[c][1]]);
        for i in 0..3 {
            for j in 0..3 {
                let delta = if i == j { 1.0 } else { 0.0 };
                m[k][3 * i + j] += a * r * r * (delta - q[i] * q[j]);
            }
        }
        let rv = cross3([q[0] * r, q[1] * r, q[2] * r], vb);
        for i in 0..3 {
            b[k][i] += a * rv[i];
        }
    }
    let mut omega = Vec::with_capacity(plates as usize);
    for k in 0..plates as usize {
        let mut mk = m[k];
        // A small plate leaves the spin about its own centre poorly constrained.
        let ridge = 1e-6 * (mk[0] + mk[4] + mk[8]) / 3.0;
        for i in 0..3 {
            mk[4 * i] += ridge;
        }
        omega.push(solve3(mk, b[k])?);
    }

    // Boundary classification.
    let mut class = vec![BoundaryClass::Interior; n];
    let mut half_rate = vec![0.0; n];
    let mut toward = vec![Vec::<(usize, [f64; 3], f64)>::new(); n];
    for c in 0..n {
        let pc = plate_of_cell[c] as usize;
        let q = mesh.pos[c];
        let (mut sep, mut slip, mut k) = (0.0, 0.0, 0.0);
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            let pj = plate_of_cell[j] as usize;
            if pj == pc {
                continue;
            }
            let d = [
                mesh.pos[j][0] - q[0],
                mesh.pos[j][1] - q[1],
                mesh.pos[j][2] - q[2],
            ];
            let t = [
                d[0] - q[0] * dot3(d, q),
                d[1] - q[1] * dot3(d, q),
                d[2] - q[2] * dot3(d, q),
            ];
            let nt = unit(t)?;
            let w = [
                omega[pj][0] - omega[pc][0],
                omega[pj][1] - omega[pc][1],
                omega[pj][2] - omega[pc][2],
            ];
            let dv = cross3(w, [q[0] * r, q[1] * r, q[2] * r]);
            let s = dot3(dv, nt);
            let tang = [dv[0] - s * nt[0], dv[1] - s * nt[1], dv[2] - s * nt[2]];
            sep += s;
            slip += dot3(tang, tang).sqrt();
            k += 1.0;
            toward[c].push((j, nt, s));
        }
        if k == 0.0 {
            continue;
        }
        let (sep, slip) = (sep / k, slip / k);
        class[c] = if slip > sep.abs() {
            BoundaryClass::Transform
        } else if sep > 0.0 {
            half_rate[c] = 0.5 * sep;
            BoundaryClass::Ridge
        } else {
            BoundaryClass::Trench
        };
    }

    // Ocean floor ages from the ridges of each plate.
    let ridge_sources: Vec<(usize, u32)> = (0..n)
        .filter(|&c| class[c] == BoundaryClass::Ridge && !continental[c])
        .map(|c| (c, c as u32))
        .collect();
    let same_plate = |a: usize, b: usize| {
        if plate_of_cell[a] == plate_of_cell[b] {
            angle(a, b) * r
        } else {
            f64::INFINITY
        }
    };
    let (ridge_dist, ridge_of) = stencil_dijkstra(mesh, &ridge_sources, &same_plate, &all);
    let age_myr: Vec<f64> = (0..n)
        .map(|c| {
            if continental[c] {
                p.continental_age_myr
            } else if ridge_of[c] == u32::MAX || !ridge_dist[c].is_finite() {
                a1
            } else {
                let u = half_rate[ridge_of[c] as usize].max(min_half_spreading_m_s());
                (a0 + ridge_dist[c] / u / MYR_S).clamp(a0, a1)
            }
        })
        .collect();

    // Slabs of the trenches and boundary damage.
    let col = &ctx.params.column;
    let rho_alpha_dt = col.mantle_density_kg_m3
        * col.thermal_expansion_per_k
        * (col.mantle_potential_temp_k - col.surface_temp_k);
    let l_um = ctx.params.sheet.slab.upper_mantle_slab_length_m;
    let mut slab = SlabState::new(n);
    let mut damage = vec![0.0; n];
    // Mantle-frame speed at which the plate of `c` advances toward its neighbour `j`.
    let advance = |c: usize, j: usize| {
        let q = mesh.pos[c];
        let w = omega[plate_of_cell[c] as usize];
        let v = cross3(w, [q[0] * r, q[1] * r, q[2] * r]);
        let d = [
            mesh.pos[j][0] - q[0],
            mesh.pos[j][1] - q[1],
            mesh.pos[j][2] - q[2],
        ];
        dot3(v, d)
    };
    // Whether `c` is the subducting side facing the converging foreign neighbour `j`: never a
    // continent; under a continent always; between two oceanic plates the plate that advances
    // into the trench in the mantle frame sinks (the overriding plate hardly moves, so the
    // closing is the subducting plate running into its trench), the older one on a tie.
    let subducts = |c: usize, j: usize| {
        if continental[c] {
            return false;
        }
        if continental[j] {
            return true;
        }
        let (ac, aj) = (advance(c, j), advance(j, c));
        ac > aj || (ac == aj && (age_myr[c] > age_myr[j] || (age_myr[c] == age_myr[j] && c < j)))
    };
    for c in 0..n {
        if class[c] == BoundaryClass::Interior {
            continue;
        }
        let pc = plate_of_cell[c];
        let faulted = toward[c].iter().any(|&(j, _, s)| {
            if class[c] == BoundaryClass::Trench && s < 0.0 {
                subducts(c, j)
            } else {
                pc < plate_of_cell[j]
            }
        });
        if faulted {
            damage[c] = 1.0;
        }
        if class[c] != BoundaryClass::Trench {
            continue;
        }
        let mut pol = [0.0; 3];
        for &(j, nt, s) in &toward[c] {
            if s < 0.0 && subducts(c, j) {
                pol = [pol[0] + nt[0], pol[1] + nt[1], pol[2] + nt[2]];
            }
        }
        if dot3(pol, pol) == 0.0 {
            continue;
        }
        let dm = deeptime_physics::tectonics::half_space_mass_deficit(
            rho_alpha_dt,
            col.thermal_diffusivity_m2_s,
            age_myr[c] * MYR_S,
        );
        slab.s_kg_m2[c] = dm * l_um / mesh.cell_spacing_m(c);
        slab.polarity_dir[c] = unit(pol)?;
    }
    Ok(InitialPlateNetwork {
        plate_of_cell,
        omega_rad_s: omega,
        class,
        age_myr,
        damage,
        slab,
    })
}

/// Solves the 3x3 system `m x = b` (row-major) by Cramer's rule.
fn solve3(m: [f64; 9], b: [f64; 3]) -> DeepTimeResult<[f64; 3]> {
    let det3 = |a: [f64; 9]| {
        a[0] * (a[4] * a[8] - a[5] * a[7]) - a[1] * (a[3] * a[8] - a[5] * a[6])
            + a[2] * (a[3] * a[7] - a[4] * a[6])
    };
    let d = det3(m);
    if !(d.is_finite() && d != 0.0) {
        return Err(DeepTimeError::numerical_divergence(
            "core.v3.plates",
            0,
            "singular plate rotation fit",
        ));
    }
    let mut x = [0.0; 3];
    for (k, xk) in x.iter_mut().enumerate() {
        let mut mk = m;
        for i in 0..3 {
            mk[3 * i + k] = b[i];
        }
        *xk = det3(mk) / d;
    }
    Ok(x)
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
    crust: &[InitialColumn],
) -> DeepTimeResult<(CarrierStore, BTreeMap<StableId, CarrierStructure>)> {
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
    // Convective planform seed scaled to the mantle-to-surface temperature contrast, so
    // dynamic topography and basal traction are live from the first epoch.
    let rms_anomaly_k =
        CONVECTIVE_SEED_CONTRAST_FRACTION * (ctx.spec.initial_mantle_temp_k - t_surface_k).max(0.0);
    let shell = MantleShell::with_convective_seed(
        &ctx.mesh,
        ctx.params.shell.clone(),
        ctx.params.seed(),
        rms_anomaly_k,
    )?;
    let plumes = ctx.plume_engine.initial_population(
        &ctx.mesh,
        diag.q_cmb_w.max(0.0),
        &shell.delta_t_k,
    )?;
    Ok(MantleCarried {
        thermal,
        diag,
        shell,
        plumes,
    })
}

/// Mantle stage: 1D thermal history (energy ledger), 2D buoyancy shell, and keyed CMB plumes.
#[allow(clippy::too_many_arguments)]
pub fn mantle_stage<E: Executor>(
    ctx: &EngineContext,
    mantle: &mut MantleCarried,
    carriers: &CarrierStore,
    slab: &SlabState,
    plate_speed_m_s: f64,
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
    // The convective planform of the whole mantle: the shell relaxes toward it, so the
    // large-scale up- and downwellings persist and reorganize instead of decaying away.
    let planform = MantleShell::convective_planform(
        &ctx.mesh,
        ctx.params.seed(),
        CONVECTIVE_SEED_CONTRAST_FRACTION * (ctx.spec.initial_mantle_temp_k - t_surface_k).max(0.0),
        t0 + dt,
        CONVECTIVE_REORGANIZATION_TIME_S,
    )?;
    for (s, p) in swell.iter_mut().zip(&planform) {
        *s += p;
    }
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
                convective_overturn_time_s: diag.overturn_time_with_plates_s(plate_speed_m_s),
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

/// Fewest continental stencil neighbours (of 8) at which an empty cell is a stretched part of
/// the continent rather than a new ridge segment.
pub const CONTINENTAL_STRETCH_MIN_NEIGHBOURS: usize = 5;
/// Share of the rock stacked at a shortening convergent cell that stays in the cell (the
/// rest thickens its same-type stencil neighbours).
pub const COLLISION_CORE_FRACTION: f64 = 0.5;

/// Sub-steps of the pre-epoch-0 tectonic spin-up.
pub const TECTONIC_SPINUP_STEPS: usize = 4;
/// Length of one spin-up sub-step (s).
pub const TECTONIC_SPINUP_STEP_S: f64 = 5.0 * MYR_S;

/// Epoch-0 sheet solve, classification and segment identities.
///
/// The epoch-0 crust is the product of a long tectonic history, so its lid carries the slabs
/// and weak zones that history built. A fixed-geometry spin-up of [`TECTONIC_SPINUP_STEPS`]
/// sub-steps evolves slab forcing, crack-band damage, the slab state `S(x)`, the warm-started
/// sheet solve and the boundary classification on the epoch-0 crust and mantle (carriers do
/// not move), so a lid whose stresses exceed its yield starts at its mature plate speed while a
/// stagnant or episodic lid stays slow. Segment identities and the trench ledger start fresh at
/// epoch 0.
#[allow(clippy::too_many_arguments)]
pub fn init_tectonics<E: Executor>(
    ctx: &EngineContext,
    carriers: &CarrierStore,
    shell: &MantleShell,
    sea_level_m: f64,
    airy: &[f64],
    inherited_damage: Vec<f64>,
    initial_slab: SlabState,
    exec: &E,
    cancel: &CancelToken,
) -> DeepTimeResult<(TectonicCarried, Vec<CausalEvent>)> {
    let n = ctx.n();
    if inherited_damage.len() != n || initial_slab.s_kg_m2.len() != n {
        return Err(DeepTimeError::invalid_config(
            "inherited damage and initial slab need one value per cell",
        ));
    }
    let cols = sheet_columns(carriers, shell)?;
    let sea = sheet_sea_level(ctx, sea_level_m, airy);
    let fields = ColumnFields::evaluate(&ctx.sheet_column, &cols, sea)?;
    let mut slab = initial_slab;
    let mut damage = inherited_damage;
    let p = &ctx.params;
    let mut sol = solve_sheet_with_executor(
        &ctx.mesh,
        &ctx.grad,
        &ctx.params.sheet,
        &fields,
        &damage,
        &slab,
        None,
        exec,
        cancel,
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
    for _ in 0..TECTONIC_SPINUP_STEPS {
        cancel.check()?;
        let forcing = slab_forcing_with_divergence(
            &ctx.mesh,
            &ctx.grad,
            &boundaries,
            &fields,
            &sol.compressive_stress_n_m,
            &sol.intact_yield_n_m,
            &slab,
            Some(&sol.strain.div_v_s),
            p.sheet.slab.nucleation_contrast_scale_kg_m2,
        )?;
        damage_step(
            &ctx.mesh,
            &mut damage,
            &sol.plastic_strain_rate_s,
            &p.sheet.damage,
            TECTONIC_SPINUP_STEP_S,
        )?;
        slab.step(&ctx.mesh, &p.sheet.slab, &forcing, TECTONIC_SPINUP_STEP_S)?;
        sol = solve_sheet_with_executor(
            &ctx.mesh,
            &ctx.grad,
            &p.sheet,
            &fields,
            &damage,
            &slab,
            Some(&sol.v),
            exec,
            cancel,
        )?;
        boundaries = classify_boundaries(
            &ctx.mesh,
            &ctx.grad,
            &sol.v,
            &sol.strain,
            &fields.felsic_thickness_m,
            &slab,
            &p.boundary,
        )?;
    }
    let mut tracker = SegmentTracker::new(ctx.params.seed());
    let events = tracker.assign(&mut boundaries, &ctx.mesh.pos, &SimEra::DeepTime, 0, 0.0);
    let mut plate_tracker = PlateTracker::default();
    let mut plates = partition_plates(&ctx.mesh, &sol.v, &sol.strain.eps_ii_s, &boundaries.class)?;
    plate_tracker.assign(&ctx.mesh, &mut plates)?;
    let outputs = slab.outputs(&ctx.mesh, &ctx.params.sheet.slab)?;
    Ok((
        TectonicCarried {
            damage,
            v: sol.v.clone(),
            eps_ii_s: sol.strain.eps_ii_s.clone(),
            plastic_strain_rate_s: sol.plastic_strain_rate_s.clone(),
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
            plates,
            plate_tracker,
        },
        events,
    ))
}

/// Tectonic stage (D-01 continuum sheet): slab forcing from the previous boundaries, crack-band
/// damage, slab state `S(x)`, warm-started Picard sheet solve, classification, persistent
/// segment identities, and the Stern-Scholl trench ledger.
#[allow(clippy::too_many_arguments)]
pub fn tectonics_stage<E: Executor>(
    ctx: &EngineContext,
    tect: &mut TectonicCarried,
    carriers: &CarrierStore,
    shell: &MantleShell,
    sea_level_m: f64,
    airy: &[f64],
    sediment_delivery_m3_s: &[f64],
    epoch: u64,
    t1: f64,
    exec: &E,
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
    let forcing = slab_forcing_with_divergence(
        &ctx.mesh,
        &ctx.grad,
        &tect.boundaries,
        &fields,
        &tect.compressive_stress_n_m,
        &tect.intact_yield_n_m,
        &tect.slab,
        Some(&tect.div_v_s),
        p.sheet.slab.nucleation_contrast_scale_kg_m2,
    )
    .map_err(|e| e.with_context("tectonics.slab_forcing", epoch))?;
    damage_step(
        &ctx.mesh,
        &mut tect.damage,
        &tect.plastic_strain_rate_s,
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
    let sol = solve_sheet_with_executor(
        &ctx.mesh,
        &ctx.grad,
        &p.sheet,
        &fields,
        &tect.damage,
        &tect.slab,
        Some(&tect.v),
        exec,
        cancel,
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
        .assign(&mut boundaries, &ctx.mesh.pos, &SimEra::DeepTime, epoch, t1);
    let mut plates = partition_plates(&ctx.mesh, &sol.v, &sol.strain.eps_ii_s, &boundaries.class)
        .map_err(|e| e.with_context("tectonics.plates", epoch))?;
    tect.plate_tracker.assign(&ctx.mesh, &mut plates)?;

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
    tect.plastic_strain_rate_s = sol.plastic_strain_rate_s.clone();
    tect.div_v_s = sol.strain.div_v_s.clone();
    tect.compressive_stress_n_m = sol.compressive_stress_n_m.clone();
    tect.intact_yield_n_m = sol.intact_yield_n_m.clone();
    tect.rms_speed_m_s = sol.rms_speed_m_s(&ctx.mesh);
    tect.boundaries = boundaries;
    tect.arc_volcanic_line = outputs.arc_volcanic_line;
    tect.last_arc_m3_s = trench_rep.arc_m3_s;
    tect.lithosphere_thickness_m = fields.lithosphere_thickness_m.clone();
    log.metric("tectonics", "plates", plates.count() as f64, "1");
    tect.plates = plates;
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
    /// Empty cells filled by stretching the surrounding continent.
    pub stretched_cells: Vec<u32>,
    /// Enclosed one-cell oceanic remnants overridden by the surrounding continent.
    pub closed_basin_cells: Vec<u32>,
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
    let max_speed = (0..n)
        .map(|c| tect.v[2 * c].hypot(tect.v[2 * c + 1]))
        .fold(0.0, f64::max);
    let min_h = (0..n)
        .map(|c| mesh.cell_spacing_m(c))
        .fold(f64::INFINITY, f64::min)
        .max(1.0);
    // Sub-step carrier advection to CFL <= 0.45 so moving plates track curved trajectories cleanly
    // instead of leaping multiple cells diagonally across margins in a single step.
    let advect_steps = ((max_speed * dt / (0.45 * min_h)).ceil() as usize).clamp(1, 6);
    let sub_dt = dt / advect_steps as f64;
    let t0 = t1 - dt;
    for step_idx in 1..=advect_steps {
        let t_sub = if step_idx == advect_steps {
            t1
        } else {
            t0 + sub_dt * step_idx as f64
        };
        advect_carriers_and_anchored(
            carriers,
            anchored,
            mesh.radius_m(),
            sub_dt,
            t_sub,
            &BTreeSet::new(),
            |p| {
                let c = mesh.locate(p)? as usize;
                Ok(cross3(p, v3[c]))
            },
        )
        .map_err(|e| e.with_context("carriers.advect", epoch))?;
    }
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
    let felsic_of = |i: usize| carriers.vol_felsic_m3[i] / carriers.area_m2[i];
    let mafic_of = |i: usize| carriers.vol_mafic_m3[i] / carriers.area_m2[i];
    // Survivor: most felsic, then thickest mafic edifice (preserving oceanic volcanic islands and
    // island arcs over normal 7 km seafloor), then youngest, then smallest id.
    let survivor_of = |members: &[usize]| -> Option<usize> {
        members.iter().copied().max_by(|&a, &b| {
            felsic_of(a)
                .total_cmp(&felsic_of(b))
                .then(mafic_of(a).total_cmp(&mafic_of(b)))
                .then(ages[b].total_cmp(&ages[a]))
                .then(carriers.stable_id[b].cmp(&carriers.stable_id[a]))
        })
    };

    // Sampling gaps. Point carriers moving a sizeable fraction of a cell (or more) per epoch
    // leave some cells empty while nearby cells hold two carriers of the same plate. Only a
    // divergent boundary (ridge or rift opening) creates new surface; any other empty cell is
    // filled by the nearest spare carrier of an overloaded cell within this epoch's carrier
    // displacement (plus one cell), which moves with its whole rock volume, strata and anchored
    // records (snapped to the cell centre so the store stays cell-ordered). A divergent gap
    // takes only a spare continental carrier (a continent that slid across the cell edge);
    // otherwise it accretes new ridge crust.
    let cont_neighbours = |in_cell: &[Vec<usize>], c: usize| -> (usize, usize) {
        let (mut cont, mut ocean) = (0, 0);
        for &j in &mesh.stencil_of(c)[1..] {
            if let Some(sv) = survivor_of(&in_cell[j as usize]) {
                if felsic_of(sv) >= thr {
                    cont += 1;
                } else {
                    ocean += 1;
                }
            }
        }
        (cont, ocean)
    };
    let inside_continent = |in_cell: &[Vec<usize>], c: usize| {
        let (cont, ocean) = cont_neighbours(in_cell, c);
        cont >= CONTINENTAL_STRETCH_MIN_NEIGHBOURS && cont > ocean
    };
    let reach = max_speed * dt / mesh.radius_m();
    let mut snapped = vec![false; n];
    for c in 0..n {
        if !in_cell[c].is_empty() {
            continue;
        }
        // A divergent gap, or a gap inside a continent, takes only a spare continental carrier
        // (a continent that slid across the cell edge): an oceanic spare would leave an oceanic
        // pinhole inside the continent.
        let divergent = (tect.div_v_s[c] > 0.0
            && matches!(
                tect.boundaries.class[c],
                BoundaryClass::Ridge | BoundaryClass::Rift
            ))
            || inside_continent(&in_cell, c);
        let radius = reach + mesh.cell_spacing_m(c) / mesh.radius_m();
        let mut best: Option<(f64, StableId, usize, usize)> = None;
        for s in cells_within(mesh, c, radius) {
            if in_cell[s].len() < 2 {
                continue;
            }
            let sv = survivor_of(&in_cell[s]);
            for &i in &in_cell[s] {
                if Some(i) == sv || (divergent && felsic_of(i) < thr) {
                    continue;
                }
                let d = 1.0 - dot3(carriers.pos_unit[i], mesh.pos[c]);
                let id = carriers.stable_id[i];
                if best.is_none_or(|(bd, bid, ..)| d < bd || (d == bd && id < bid)) {
                    best = Some((d, id, s, i));
                }
            }
        }
        if let Some((_, _, s, i)) = best {
            in_cell[s].retain(|&j| j != i);
            in_cell[c].push(i);
            snapped[c] = true;
        }
    }

    // Continental overflow. Two continental carriers in one cell away from a convergent
    // boundary are one plate sampled twice: shift the spare carrier along the shortest stencil
    // path (up to 6 rings) to an empty cell or a non-continental margin cell instead of stacking,
    // so translating continents preserve their area and thickness. At a shortening convergent
    // boundary (collision orogen or trench) the continents stack and thicken into mountain belts.
    let shortening_boundary = |c: usize| {
        tect.div_v_s[c] < 0.0
            && matches!(
                tect.boundaries.class[c],
                BoundaryClass::Trench | BoundaryClass::CollisionOrogen
            )
    };
    for c in 0..n {
        if in_cell[c].len() < 2 || shortening_boundary(c) {
            continue;
        }
        let Some(sv) = survivor_of(&in_cell[c]) else {
            continue;
        };
        let mut spares: Vec<usize> = in_cell[c]
            .iter()
            .copied()
            .filter(|&i| i != sv && felsic_of(i) >= thr)
            .collect();
        spares.sort_by_key(|&i| carriers.stable_id[i]);
        for i in spares {
            // Bounded BFS for nearest cell without a continental carrier (preferring empty gaps
            // at the same ring depth so interior gaps fill before pushing out margins).
            let mut parent = BTreeMap::from([(c, c)]);
            let mut level = vec![c];
            let mut target: Option<usize> = None;
            for _depth in 0..6 {
                let mut next = BTreeSet::new();
                let mut best_empty: Option<(f64, usize)> = None;
                let mut best_ocean: Option<(f64, usize)> = None;
                for &k in &level {
                    for &s in &mesh.stencil_of(k)[1..] {
                        let s = s as usize;
                        if parent.contains_key(&s) {
                            continue;
                        }
                        let has_cont = in_cell[s].iter().any(|&j| felsic_of(j) >= thr);
                        if !has_cont {
                            parent.insert(s, k);
                            let d = 1.0 - dot3(carriers.pos_unit[i], mesh.pos[s]);
                            if in_cell[s].is_empty() {
                                if best_empty.is_none_or(|(bd, bs)| d < bd || (d == bd && s < bs)) {
                                    best_empty = Some((d, s));
                                }
                            } else if best_ocean.is_none_or(|(bd, bs)| d < bd || (d == bd && s < bs)) {
                                best_ocean = Some((d, s));
                            }
                        } else if !shortening_boundary(s) {
                            parent.insert(s, k);
                            next.insert(s);
                        }
                    }
                }
                if let Some((_, t)) = best_empty.or(best_ocean) {
                    target = Some(t);
                    break;
                }
                if next.is_empty() {
                    break;
                }
                level = next.into_iter().collect();
            }
            if let Some(mut dst) = target {
                // Reconstruct path c = p[0] -> p[1] -> ... -> p[L] = dst and shift outward.
                let mut path = vec![dst];
                while dst != c {
                    dst = parent[&dst];
                    path.push(dst);
                }
                path.reverse();
                for w in path.windows(2).rev() {
                    let (from, to) = (w[0], w[1]);
                    let moved = if from == c {
                        i
                    } else {
                        match survivor_of(&in_cell[from]) {
                            Some(m) if felsic_of(m) >= thr => m,
                            _ => break,
                        }
                    };
                    in_cell[from].retain(|&j| j != moved);
                    in_cell[to].push(moved);
                    snapped[to] = true;
                }
            }
        }
    }

    // Continental sampling gaps. New surface is `dt * integral(max(div v, 0)) dA`: a gap inside
    // a continent where the continuum opened less than one cell of new area over the epoch
    // (summed over the cell's stencil) is a sampling artifact: the continent's carriers spread
    // unevenly, so one continental carrier now sits beyond the continent's former edge. The gap
    // moves to the nearest continental margin: the continental carriers on the shortest stencil
    // path from that margin cell to the gap shift one cell along it (snapped to the cell
    // centres), so the margin retreats by one cell while the continent keeps its area and
    // thickness. A gap where the continent opened a cell or more of new area is real
    // continental stretching (filled below).
    let opened_area = |c: usize| {
        dt * mesh
            .stencil_of(c)
            .iter()
            .map(|&j| mesh.area_m2[j as usize] * tect.div_v_s[j as usize].max(0.0))
            .sum::<f64>()
    };
    let is_cont_cell = |in_cell: &[Vec<usize>], j: usize| {
        survivor_of(&in_cell[j]).is_some_and(|sv| felsic_of(sv) >= thr)
    };
    let mut vacated = vec![false; n];
    for c in 0..n {
        if !in_cell[c].is_empty()
            || opened_area(c) >= mesh.area_m2[c]
            || !inside_continent(&in_cell, c)
        {
            continue;
        }
        // Breadth-first search through continental cells (ascending ids per level) for the
        // nearest one that borders oceanic crust.
        let mut parent = BTreeMap::from([(c, c)]);
        let mut level = vec![c];
        let mut margin: Option<usize> = None;
        while margin.is_none() && !level.is_empty() {
            let mut next = BTreeSet::new();
            for &k in &level {
                for &j in &mesh.stencil_of(k)[1..] {
                    let j = j as usize;
                    if parent.contains_key(&j) || !is_cont_cell(&in_cell, j) {
                        continue;
                    }
                    parent.insert(j, k);
                    next.insert(j);
                }
            }
            margin = next.iter().copied().find(|&j| {
                mesh.stencil_of(j)[1..].iter().any(|&q| {
                    let q = q as usize;
                    !in_cell[q].is_empty() && !is_cont_cell(&in_cell, q)
                })
            });
            level = next.into_iter().collect();
        }
        let Some(mut k) = margin else {
            continue;
        };
        while k != c {
            let to = parent[&k];
            let i = survivor_of(&in_cell[k]).expect("continental cell");
            in_cell[k].retain(|&j| j != i);
            in_cell[to].push(i);
            snapped[to] = true;
            k = to;
        }
        vacated[margin.expect("margin")] = true;
    }

    let mut rec = Reconciliation::default();
    let mut out = CarrierStore::default();
    let mut out_age = Vec::with_capacity(n);
    let mut accreted = 0.0;
    let mut subducted = 0.0;
    // Merged (absorbed) rock volume `[sed, felsic, mafic]` per cell, spread regionally below.
    let mut absorbed: Vec<(usize, [f64; 3], bool)> = Vec::new();
    let mut filled_gaps = 0usize;
    // Empty cells inside a continent: continental stretching (filled below from the neighbours).
    let mut stretched: Vec<(usize, Vec<usize>)> = Vec::new();
    // Accretionary wedges: offscraped trench sediment per overriding continental cell.
    let mut scraped_m3 = 0.0;
    for (c, members) in in_cell.iter().enumerate() {
        if members.is_empty() {
            let id = StableId::derive_u64("core.v3.carrier", ctx.params.seed(), epoch, c as u64);
            if !vacated[c] && inside_continent(&in_cell, c) {
                // A continent that extends without a spare carrier in reach stretches and thins
                // over the gap: the cell takes a share of its continental neighbours' crust
                // (below), so no oceanic pinhole opens inside the continent.
                out.stable_id.push(id);
                out.pos_unit.push(mesh.pos[c]);
                out.tangent_east.push(mesh.east[c]);
                out.area_m2.push(mesh.area_m2[c]);
                out.vol_sed_m3.push(0.0);
                out.vol_felsic_m3.push(0.0);
                out.vol_mafic_m3.push(0.0);
                out.strata.push(StrataStack::default());
                out_age.push(0.0);
                let donors = mesh.stencil_of(c)[1..]
                    .iter()
                    .map(|&j| j as usize)
                    .filter(|&j| is_cont_cell(&in_cell, j))
                    .collect();
                stretched.push((c, donors));
                continue;
            }
            let a = mesh.area_m2[c];
            let maf = ctx.params.crust.oceanic_mafic_m;
            // Ridge crust accretes continuously through the epoch: its mean age at `t1` is
            // `dt / 2` (an age of zero would give the cell the singular heat flow of a ridge axis).
            let new_age = 0.5 * dt;
            let (stack, srec) = initial_column_record(ctx, id, false, 0.0, 0.0, maf, new_age, t1)?;
            out.stable_id.push(id);
            out.pos_unit.push(mesh.pos[c]);
            out.tangent_east.push(mesh.east[c]);
            out.area_m2.push(a);
            out.vol_sed_m3.push(0.0);
            out.vol_felsic_m3.push(0.0);
            out.vol_mafic_m3.push(maf * a);
            out.strata.push(stack);
            out_age.push(new_age);
            structure.insert(id, srec);
            accreted += maf * a;
            rec.accreted_cells.push(c as u32);
            continue;
        }
        let survivor = survivor_of(members).expect("non-empty");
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
        let mut merged_vol = [0.0; 3];
        for &o in members.iter().filter(|&&o| o != survivor) {
            let oid = carriers.stable_id[o];
            let o_felsic = carriers.vol_felsic_m3[o] / carriers.area_m2[o];
            let o_vol =
                carriers.vol_sed_m3[o] + carriers.vol_felsic_m3[o] + carriers.vol_mafic_m3[o];
            if o_felsic < thr {
                // Dense oceanic lithosphere overridden by a continent (or a duplicate oceanic
                // carrier coinciding in the same cell) returns to the mantle budget rather than
                // stacking 7 km basalt slabs onto continental crust. At convergent continental
                // margins, offscrape the accretionary sediment wedge onto the overriding plate.
                let wedge = if convergent && felsic_of(survivor) >= thr {
                    (1.0 - ctx.params.trench.accretionary_subduction_fraction)
                        * carriers.vol_sed_m3[o]
                } else {
                    0.0
                };
                vol[0] += wedge;
                scraped_m3 += wedge;
                subducted += o_vol - wedge;
                rec.subducted.insert(oid);
                structure.remove(&oid);
            } else {
                vol[0] += carriers.vol_sed_m3[o];
                vol[1] += carriers.vol_felsic_m3[o];
                vol[2] += carriers.vol_mafic_m3[o];
                merged_vol[0] += carriers.vol_sed_m3[o];
                merged_vol[1] += carriers.vol_felsic_m3[o];
                merged_vol[2] += carriers.vol_mafic_m3[o];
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
            absorbed.push((c, merged_vol, convergent));
        }
        out.stable_id.push(sid);
        if snapped[c] {
            filled_gaps += 1;
            out.pos_unit.push(mesh.pos[c]);
            out.tangent_east.push(mesh.east[c]);
        } else {
            out.pos_unit.push(carriers.pos_unit[survivor]);
            out.tangent_east.push(carriers.tangent_east[survivor]);
        }
        out.area_m2.push(area);
        out.vol_sed_m3.push(vol[0]);
        out.vol_felsic_m3.push(vol[1]);
        out.vol_mafic_m3.push(vol[2]);
        out.strata.push(stack);
        out_age.push(age_area / area);
    }

    let is_cont = |out: &CarrierStore, j: usize| out.vol_felsic_m3[j] / out.area_m2[j] >= thr;
    // Regional thickening: the rock a cell absorbed is shared with its stencil neighbours of
    // the same crust type (continental or oceanic), or with all of them when none is of its
    // type (a continental fragment stacked at sea accretes onto the ocean floor around it).
    // Two carriers of one plate in a cell (a sampling duplicate) are spread area-weighted over
    // the cell and its neighbours; at a shortening convergent cell the core keeps
    // `COLLISION_CORE_FRACTION` of the stacked rock and the rest thickens the neighbours, so a
    // collision builds a mountain belt whose crest follows the suture, not a single-cell spike.
    // Pure transfer between carriers: the rock volume is unchanged.
    for &(c, vol, convergent) in &absorbed {
        let cont_c = is_cont(&out, c);
        let stencil = &mesh.stencil_of(c)[1..];
        let same: Vec<usize> = stencil
            .iter()
            .map(|&j| j as usize)
            .filter(|&j| is_cont(&out, j) == cont_c)
            .collect();
        let nbrs: Vec<usize> = if same.is_empty() {
            stencil.iter().map(|&j| j as usize).collect()
        } else {
            same
        };
        let nbr_a: f64 = nbrs.iter().map(|&j| out.area_m2[j]).sum();
        if nbr_a <= 0.0 {
            continue;
        }
        let spread = if convergent {
            1.0 - COLLISION_CORE_FRACTION
        } else {
            nbr_a / (nbr_a + out.area_m2[c])
        };
        for &j in &nbrs {
            let w = spread * out.area_m2[j] / nbr_a;
            for (field, v) in [
                &mut out.vol_sed_m3,
                &mut out.vol_felsic_m3,
                &mut out.vol_mafic_m3,
            ]
            .into_iter()
            .zip(vol)
            {
                field[j] += v * w;
                field[c] -= v * w;
            }
        }
    }

    // Continental stretching: each stretched cell takes the area-weighted share
    // `A_c / (A_c + sum A_j)` of the crust of its continental stencil neighbours, so the
    // continent thins uniformly over the widened area. Pure transfer between carriers.
    for (c, donors) in &stretched {
        let c = *c;
        let a_c = out.area_m2[c];
        let total_a = a_c + donors.iter().map(|&j| out.area_m2[j]).sum::<f64>();
        let share = a_c / total_a;
        let (mut take, mut age_vol, mut vol_sum) = ([0.0; 3], 0.0, 0.0);
        for &j in donors {
            let dv = [
                out.vol_sed_m3[j] * share,
                out.vol_felsic_m3[j] * share,
                out.vol_mafic_m3[j] * share,
            ];
            out.vol_sed_m3[j] -= dv[0];
            out.vol_felsic_m3[j] -= dv[1];
            out.vol_mafic_m3[j] -= dv[2];
            let v = dv[0] + dv[1] + dv[2];
            for k in 0..3 {
                take[k] += dv[k];
            }
            age_vol += out_age[j] * v;
            vol_sum += v;
        }
        // Stretched cells hold no rock of their own; the regional thickening above may already
        // have shared oceanic rock into one, which stays.
        let own = out.vol_sed_m3[c] + out.vol_felsic_m3[c] + out.vol_mafic_m3[c];
        out.vol_sed_m3[c] += take[0];
        out.vol_felsic_m3[c] += take[1];
        out.vol_mafic_m3[c] += take[2];
        let age = (age_vol + 0.5 * dt * own) / (vol_sum + own);
        out_age[c] = age;
        let (stack, srec) = initial_column_record(
            ctx,
            out.stable_id[c],
            true,
            take[0] / a_c,
            take[1] / a_c,
            take[2] / a_c,
            age,
            t1,
        )?;
        out.strata[c] = stack;
        structure.insert(out.stable_id[c], srec);
        rec.stretched_cells.push(c as u32);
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

    // Arc magmatism from the trench ledger: concentrated quadratically along the volcanic arc
    // front so oceanic trenches build emergent volcanic island arcs (55% differentiated felsic
    // arc crust + 45% mafic root) and continental margins grow focused Andean cordilleras.
    let arc_m3 = tect.last_arc_m3_s * dt;
    let line_sum: f64 = tect.arc_volcanic_line.iter().map(|&v| v * v).sum();
    let mut arc_added = 0.0;
    if arc_m3 > 0.0 && line_sum > 0.0 {
        for c in 0..n {
            let v = tect.arc_volcanic_line[c];
            let w = (v * v) / line_sum;
            if w > 0.0 {
                let add = arc_m3 * w;
                if is_cont(&out, c) {
                    out.vol_felsic_m3[c] += add;
                } else {
                    out.vol_felsic_m3[c] += 0.55 * add;
                    out.vol_mafic_m3[c] += 0.45 * add;
                }
                arc_added += add;
            }
        }
    }

    // Remnant basins. A non-continental column whose whole stencil is continental is an
    // ocean narrower than one cell on every side, which the grid cannot carry as an ocean
    // basin: the enclosing continental margins override it, each sharing the area-weighted
    // fraction `A_c / (A_c + sum A_j)` of its crust with the cell (as in continental
    // stretching), while the trapped column keeps its own rock beneath. Pure transfer between
    // carriers: the rock volume is unchanged.
    let mut out_age = match out
        .columns
        .get_mut(&FIELD_CARRIER_AGE)
        .map(|c| &mut c.values)
    {
        Some(ColumnValues::F64(v)) => std::mem::take(v),
        _ => {
            return Err(DeepTimeError::invalid_config(
                "carrier.age_s column missing",
            ));
        }
    };
    for c in 0..n {
        let nbrs: Vec<usize> = mesh.stencil_of(c)[1..]
            .iter()
            .map(|&j| j as usize)
            .collect();
        if is_cont(&out, c) || !nbrs.iter().all(|&j| is_cont(&out, j)) {
            continue;
        }
        let a_c = out.area_m2[c];
        let share = a_c / (a_c + nbrs.iter().map(|&j| out.area_m2[j]).sum::<f64>());
        let own = out.vol_sed_m3[c] + out.vol_felsic_m3[c] + out.vol_mafic_m3[c];
        let mut age_vol = out_age[c] * own;
        let mut vol_sum = own;
        for &j in &nbrs {
            let dv = [
                out.vol_sed_m3[j] * share,
                out.vol_felsic_m3[j] * share,
                out.vol_mafic_m3[j] * share,
            ];
            out.vol_sed_m3[j] -= dv[0];
            out.vol_felsic_m3[j] -= dv[1];
            out.vol_mafic_m3[j] -= dv[2];
            out.vol_sed_m3[c] += dv[0];
            out.vol_felsic_m3[c] += dv[1];
            out.vol_mafic_m3[c] += dv[2];
            let v = dv[0] + dv[1] + dv[2];
            age_vol += out_age[j] * v;
            vol_sum += v;
        }
        out_age[c] = age_vol / vol_sum;
        rec.closed_basin_cells.push(c as u32);
    }
    if let Some(col) = out.columns.get_mut(&FIELD_CARRIER_AGE) {
        col.values = ColumnValues::F64(out_age);
    }

    // Orogenic collapse: thickened continental crust spreads by lower-crustal channel flow.
    let collapsed_m3 = lower_crustal_flow(ctx, &mut out, dt)?;
    // Rock moved between carriers (regional thickening, stretching, remnant basins, arcs,
    // collapse) enters or leaves each column's record at the base of its crust.
    reconcile_strata(ctx, &mut out, structure, epoch, t1);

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
    rock.accretionary_wedge_m3 += scraped_m3;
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
    log.metric("carriers", "orogenic_collapse_m3", collapsed_m3, "m^3");
    log.metric("carriers", "filled_gaps", filled_gaps as f64, "1");
    log.metric(
        "carriers",
        "stretched_cells",
        rec.stretched_cells.len() as f64,
        "1",
    );
    log.metric(
        "carriers",
        "closed_basin_cells",
        rec.closed_basin_cells.len() as f64,
        "1",
    );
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

/// Keeps every carrier's strata record and structural record exactly as thick as its rock
/// column. Rock moved between carriers by lateral transfer (regional thickening, continental
/// stretching, remnant basins, arc magmatism, orogenic collapse) enters or leaves a column at
/// the base of its crust, where the transferred lower crust flows: rock that arrived is added to
/// the deepest crustal unit of the record (or as a new basal unit when the record holds none),
/// rock that left is taken from the bottom of the record upward, and the base of the structural
/// record moves with it. Erosion, which strips the record from the top as it strips the column,
/// then never runs out of record before rock, and no unit is buried below the column it belongs
/// to.
fn reconcile_strata(
    ctx: &EngineContext,
    out: &mut CarrierStore,
    structure: &mut BTreeMap<StableId, CarrierStructure>,
    epoch: u64,
    t1: f64,
) {
    let m = &ctx.mats;
    let thr = ctx.params.crust.continental_threshold_m;
    for c in 0..out.stable_id.len() {
        let a = out.area_m2[c];
        let column = (out.vol_sed_m3[c] + out.vol_felsic_m3[c] + out.vol_mafic_m3[c]) / a;
        if let Some(rec) = structure.get_mut(&out.stable_id[c]) {
            rec.base_z_m = rec.top_z_m - column;
        }
        let record = out.strata[c].total_remaining_thickness_m();
        let missing = column - record;
        let stack = &mut out.strata[c];
        let limit = stack.truncation_index.min(stack.units.len());
        if missing < 0.0 {
            let mut excess = -missing;
            for u in &mut stack.units[..limit] {
                let take = excess.min(f64::from(u.remaining_thickness_m));
                u.remaining_thickness_m -= take as f32;
                excess -= take;
                if excess <= 0.0 {
                    break;
                }
            }
            continue;
        }
        if missing == 0.0 {
            continue;
        }
        let crustal = stack.units[..limit].iter().position(|u| {
            u.material_id == m.lower_crust
                || u.material_id == m.middle_crust
                || u.material_id == m.upper_basement
                || u.material_id == m.gabbro
        });
        match crustal {
            Some(k) => {
                let u = &mut stack.units[k];
                u.remaining_thickness_m += missing as f32;
                u.deposited_thickness_m = u.deposited_thickness_m.max(u.remaining_thickness_m);
            }
            None => {
                let continental = out.vol_felsic_m3[c] / a >= thr;
                let material = if continental { m.lower_crust } else { m.gabbro };
                let mut key = out.stable_id[c].0.to_le_bytes().to_vec();
                key.push(0xB0);
                stack.units.insert(
                    0,
                    StrataUnit {
                        formation_id: StableId::derive(
                            "core.v3.basal_crust",
                            ctx.params.seed(),
                            epoch,
                            &key,
                        ),
                        material_id: material,
                        deposited_thickness_m: missing as f32,
                        remaining_thickness_m: missing as f32,
                        birth_time_s: t1,
                        attained_pt: None,
                        thermal_maturity: 0.0,
                    },
                );
                stack.truncation_index = limit + 1;
            }
        }
    }
}

/// Viscosity of the hot lower crust of a thickened orogen (Pa s).
pub const LOWER_CRUST_VISCOSITY_PA_S: f64 = 1.0e19;

/// Lower-crustal channel flow of thickened continental crust (orogenic collapse) over `dt_s`,
/// a volume-conserving transfer of felsic crust between stencil-neighbouring continental
/// carriers. Returns the felsic volume moved (m^3).
///
/// Crust thickened beyond the normal continental column `H_0` (sediment, felsic and mafic of the
/// preset's continents) carries a hot, weak lower-crustal channel of thickness `H - H_0`, which
/// flows down the gradient of its own isostatic elevation (Bird 1991; Clark & Royden 2000):
/// `q = -kappa grad H` with the channel diffusivity
/// `kappa = rho_c g (1 - rho_c / rho_m) h_ch^3 / (3 eta_lc)`, evaluated on each edge from the
/// mean channel thickness of its two cells. Crust of normal thickness has no channel and does
/// not flow, while a doubled crust spreads over about 1,000 km in 5 Myr, so collisional
/// orogens grow into plateaus of a few km instead of single-cell towers. Integrated with
/// explicit sub-steps that keep `kappa dt / h^2 <= 1/8` on every edge at the start of the
/// step, with a positivity limiter (no carrier hands on more than half of its felsic crust in
/// one sub-step); exactly conservative, every transfer leaves one carrier and enters another.
fn lower_crustal_flow(
    ctx: &EngineContext,
    out: &mut CarrierStore,
    dt_s: f64,
) -> DeepTimeResult<f64> {
    let mesh = &ctx.mesh;
    let n = ctx.n();
    let cp = ctx.surface_column.params();
    let crust = &ctx.params.crust;
    let h0 = crust.continental_sediment_m + crust.continental_felsic_m + crust.continental_mafic_m;
    let thr = crust.continental_threshold_m;
    if h0 <= 0.0 || crust.continent_caps == 0 {
        return Ok(0.0);
    }
    let rho_c = cp.felsic_density_kg_m3;
    let k0 = rho_c * cp.gravity_m_s2 * (1.0 - rho_c / cp.mantle_density_kg_m3)
        / (3.0 * LOWER_CRUST_VISCOSITY_PA_S);
    let thickness = |out: &CarrierStore, c: usize| {
        (out.vol_sed_m3[c] + out.vol_felsic_m3[c] + out.vol_mafic_m3[c]) / out.area_m2[c]
    };
    let continental = |out: &CarrierStore, c: usize| out.vol_felsic_m3[c] / out.area_m2[c] >= thr;
    // Edge diffusivities (one per ordered pair c < j) at the start of the step.
    // Thickened continental crust spreads within the continent and, when over-thickened along
    // a margin (`H > 1.35 * H_0`), relaxes laterally onto adjacent shallow shelf cells so
    // collisional orogens relax into realistic plateaus + coastal plains instead of trapping
    // entire continents at 45 km thickness.
    let edge_kappa = |out: &CarrierStore, c: usize, j: usize| -> f64 {
        let cc = continental(out, c);
        let cj = continental(out, j);
        if !cc && !cj {
            return 0.0;
        }
        let tc = thickness(out, c);
        let tj = thickness(out, j);
        if cc && cj {
            let ch = 0.5 * ((tc - h0).max(0.0) + (tj - h0).max(0.0));
            k0 * ch * ch * ch
        } else {
            let thick = if cc { tc } else { tj };
            let excess = (thick - 1.35 * h0).max(0.0);
            if excess <= 0.0 {
                0.0
            } else {
                0.25 * k0 * excess * excess * excess
            }
        }
    };
    let mut k_max: f64 = 0.0;
    for c in 0..n {
        for &j in &mesh.stencil_of(c)[1..] {
            let j = j as usize;
            if j > c {
                let h = 0.5 * (mesh.cell_spacing_m(c) + mesh.cell_spacing_m(j));
                k_max = k_max.max(edge_kappa(out, c, j) * dt_s / (h * h));
            }
        }
    }
    if k_max == 0.0 {
        return Ok(0.0);
    }
    let substeps = (8.0 * k_max).ceil().max(1.0) as usize;
    let sub_dt = dt_s / substeps as f64;
    let mut moved = 0.0;
    let mut delta = vec![0.0; n];
    let mut fluxes: Vec<(usize, usize, f64)> = Vec::new();
    let mut outflow = vec![0.0; n];
    for _ in 0..substeps {
        delta.iter_mut().for_each(|d| *d = 0.0);
        outflow.iter_mut().for_each(|o| *o = 0.0);
        fluxes.clear();
        for c in 0..n {
            for &j in &mesh.stencil_of(c)[1..] {
                let j = j as usize;
                if j <= c {
                    continue;
                }
                let kappa = edge_kappa(out, c, j);
                if kappa == 0.0 {
                    continue;
                }
                let d = (mesh.pos[c][0] - mesh.pos[j][0]).hypot(mesh.pos[c][1] - mesh.pos[j][1]);
                let d = d.hypot(mesh.pos[c][2] - mesh.pos[j][2]) * mesh.radius_m();
                // Flux across the shared edge: kappa (H_c - H_j) / d times an edge length of
                // about the mean cell spacing (diagonal neighbours share only a corner and carry
                // half the weight).
                let h = 0.5 * (mesh.cell_spacing_m(c) + mesh.cell_spacing_m(j));
                let w = if d > 1.2 * h { 0.5 } else { 1.0 };
                let flux = kappa * (thickness(out, c) - thickness(out, j)) / d * h * w * sub_dt;
                if flux > 0.0 {
                    outflow[c] += flux;
                } else {
                    outflow[j] -= flux;
                }
                fluxes.push((c, j, flux));
            }
        }
        // Positivity: no carrier hands on more than half of its felsic crust in one sub-step.
        let limit = |k: usize, total: f64| {
            if total > 0.5 * out.vol_felsic_m3[k] {
                0.5 * out.vol_felsic_m3[k] / total
            } else {
                1.0
            }
        };
        for &(c, j, flux) in &fluxes {
            let give = if flux > 0.0 {
                flux * limit(c, outflow[c])
            } else {
                flux * limit(j, outflow[j])
            };
            delta[c] -= give;
            delta[j] += give;
        }
        for c in 0..n {
            if delta[c] != 0.0 {
                out.vol_felsic_m3[c] += delta[c];
                moved += delta[c].max(0.0);
            }
        }
    }
    if let Some(c) =
        (0..n).find(|&c| !(out.vol_felsic_m3[c].is_finite() && out.vol_felsic_m3[c] >= 0.0))
    {
        return Err(DeepTimeError::numerical_divergence(
            "carriers.collapse",
            0,
            format!(
                "felsic volume of carrier {c} became {}",
                out.vol_felsic_m3[c]
            ),
        ));
    }
    Ok(moved)
}

/// Cells (other than `c`) whose centres lie within `max_angle` radians of the centre of `c`,
/// found by a breadth-first walk over the stencil, in ascending cell order.
fn cells_within(mesh: &deeptime_kernel::mesh::CubedSphere, c: usize, max_angle: f64) -> Vec<usize> {
    let cos_max = max_angle.min(std::f64::consts::PI).cos();
    let mut seen = BTreeSet::from([c]);
    let mut frontier = vec![c];
    let mut out = Vec::new();
    while let Some(k) = frontier.pop() {
        for &s in &mesh.stencil_of(k)[1..] {
            let s = s as usize;
            if dot3(mesh.pos[s], mesh.pos[c]) >= cos_max && seen.insert(s) {
                out.push(s);
                frontier.push(s);
            }
        }
    }
    out.sort_unstable();
    out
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
/// `(D_op + K) h = K h_airy`, `bed = h + h_dyn` with `K = rho_m g` and `h_airy` the local Airy
/// elevation (dry columns; the ocean and ice loads are applied by the sea-level solve).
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
    let airy: Vec<f64> = outs.iter().map(|o| o.airy_elev_m).collect();
    let bed = flexural_bed(&ctx.mesh, &d, &k, &airy, &shell.h_dyn_m)
        .map_err(|e| e.with_context("column.flexure", epoch))?;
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

/// Flexural isostasy of dry columns: the unloaded bed `h + h_dyn` where
/// `(D_op + K) h = K h_airy`.
///
/// Flexure carries the buoyancy relief of each column relative to the free-mantle datum, its
/// local Airy elevation `h_airy = T_s - q / K`. The Airy limit is exact for `D = 0`, a uniform
/// `h_airy` stays flat (the bending operator annihilates constants), and the area-weighted
/// buoyancy `sum A K h` equals `sum A K h_airy`. Flexing the total column weight `q` and
/// subtracting the deflection from the solid thickness `T_s` instead smooths `q` but not `T_s`,
/// so every lithosphere-asthenosphere step rings by kilometres along the coast.
pub fn flexural_bed(
    mesh: &deeptime_kernel::mesh::CubedSphere,
    rigidity_n_m: &[f64],
    k_pa_m: &[f64],
    airy_m: &[f64],
    h_dyn_m: &[f64],
) -> DeepTimeResult<Vec<f64>> {
    let n = mesh.cell_count();
    if airy_m.len() != n || h_dyn_m.len() != n || k_pa_m.len() != n {
        return Err(DeepTimeError::invalid_config(
            "flexural_bed: field lengths do not match the mesh",
        ));
    }
    let kh: Vec<f64> = k_pa_m.iter().zip(airy_m).map(|(k, h)| k * h).collect();
    let h = FlexureSolver::new().solve_deflection_increment(mesh, rigidity_n_m, k_pa_m, &kh)?;
    Ok(h.iter().zip(h_dyn_m).map(|(h, d)| h + d).collect())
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
