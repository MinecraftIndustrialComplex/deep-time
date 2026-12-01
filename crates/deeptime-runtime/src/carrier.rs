// SPDX-License-Identifier: MPL-2.0
//! Material-frame stores and the common spherical motion kernel.
use crate::{DeepTimeError, DeepTimeResult};
use deeptime_model::{
    AdvectionRule, AnchoredHeader, AnchoredKindId, FieldCatalog, FieldDType, FieldDesc, FieldId,
    FrameClass, StableId, StrataStack,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Vec3 = [f64; 3];
fn dot(a: Vec3, b: Vec3) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn cross([x, y, z]: Vec3, [a, b, c]: Vec3) -> Vec3 {
    [y * c - z * b, z * a - x * c, x * b - y * a]
}
fn norm(a: Vec3) -> f64 {
    a[0].hypot(a[1]).hypot(a[2])
}

/// Allowed drift of a unit position or tangent from unit length and orthogonality.
const FRAME_TOLERANCE: f64 = 1e-10;
/// Allowed deviation of a particle's deposition stencil weights from a unit sum.
/// This bounds the per-particle P2G volume error (Gate #5 requires < 1e-12).
const STENCIL_WEIGHT_TOLERANCE: f64 = 1e-12;

/// Whether `p` is a unit position and `east` a unit tangent orthogonal to it.
fn frame_ok(p: Vec3, east: Vec3) -> bool {
    (norm(p) - 1.).abs() < FRAME_TOLERANCE
        && (norm(east) - 1.).abs() < FRAME_TOLERANCE
        && dot(p, east).abs() < FRAME_TOLERANCE
}
fn divergent(message: impl Into<String>) -> DeepTimeError {
    DeepTimeError::new(deeptime_model::ErrorCode::NumericalDivergence, message)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ColumnValues {
    F32(Vec<f32>),
    F64(Vec<f64>),
    U16(Vec<u16>),
    U32(Vec<u32>),
    I32(Vec<i32>),
    Vec3F32(Vec<[f32; 3]>),
    Vec3F64(Vec<Vec3>),
}
impl ColumnValues {
    pub fn dtype_len(&self) -> (FieldDType, usize) {
        match self {
            Self::F32(v) => (FieldDType::F32, v.len()),
            Self::F64(v) => (FieldDType::F64, v.len()),
            Self::U16(v) => (FieldDType::U16, v.len()),
            Self::U32(v) => (FieldDType::U32, v.len()),
            Self::I32(v) => (FieldDType::I32, v.len()),
            Self::Vec3F32(v) => (FieldDType::Vec3F32, v.len()),
            Self::Vec3F64(v) => (FieldDType::Vec3F64, v.len()),
        }
    }
    pub fn nonfinite_index(&self) -> Option<usize> {
        match self {
            Self::F32(v) => v.iter().position(|x| !x.is_finite()),
            Self::F64(v) => v.iter().position(|x| !x.is_finite()),
            Self::Vec3F32(v) => v.iter().position(|x| x.iter().any(|y| !y.is_finite())),
            Self::Vec3F64(v) => v.iter().position(|x| x.iter().any(|y| !y.is_finite())),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegisteredColumn {
    pub descriptor: FieldDesc,
    pub values: ColumnValues,
}
impl RegisteredColumn {
    fn validate(&self, id: FieldId, len: usize) -> DeepTimeResult<()> {
        let d = &self.descriptor;
        if d.id != id
            || d.frame != FrameClass::Carrier
            || self.values.dtype_len() != (d.dtype, len)
            || matches!(
                d.name.as_str(),
                "carrier.area_m2"
                    | "carrier.vol_felsic_m3"
                    | "carrier.vol_mafic_m3"
                    | "carrier.vol_sed_m3"
                    | "carrier.stable_id"
                    | "carrier.pos_unit"
                    | "carrier.tangent_east"
                    | "carrier.strata"
            )
            || (d.advection == AdvectionRule::TangentVectorParallelTransport
                && !matches!(d.dtype, FieldDType::Vec3F32 | FieldDType::Vec3F64))
        {
            return Err(DeepTimeError::catalog_validation(format!(
                "invalid dynamic column {}",
                d.name
            )));
        }
        if let Some(i) = self.values.nonfinite_index() {
            return Err(divergent(format!("{}[{i}] is nonfinite", d.name)));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CarrierStore {
    pub stable_id: Vec<StableId>,
    pub pos_unit: Vec<Vec3>,
    pub tangent_east: Vec<Vec3>,
    pub area_m2: Vec<f64>,
    pub vol_felsic_m3: Vec<f64>,
    pub vol_mafic_m3: Vec<f64>,
    pub vol_sed_m3: Vec<f64>,
    pub strata: Vec<StrataStack>,
    pub columns: BTreeMap<FieldId, RegisteredColumn>,
}

impl CarrierStore {
    pub fn register(
        &mut self,
        catalog: &FieldCatalog,
        id: FieldId,
        values: ColumnValues,
    ) -> DeepTimeResult<()> {
        let column = RegisteredColumn {
            descriptor: catalog.get_by_id(id)?.clone(),
            values,
        };
        column.validate(id, self.stable_id.len())?;
        if self
            .columns
            .values()
            .any(|other| other.descriptor.name == column.descriptor.name)
            || self.columns.contains_key(&id)
        {
            return Err(DeepTimeError::catalog_validation(
                "duplicate carrier column",
            ));
        }
        self.columns.insert(id, column);
        Ok(())
    }
    pub fn validate(&self) -> DeepTimeResult<()> {
        let n = self.stable_id.len();
        if [
            self.pos_unit.len(),
            self.tangent_east.len(),
            self.area_m2.len(),
            self.vol_felsic_m3.len(),
            self.vol_mafic_m3.len(),
            self.vol_sed_m3.len(),
            self.strata.len(),
        ]
        .iter()
        .any(|&len| len != n)
        {
            return Err(DeepTimeError::invalid_config(
                "carrier column lengths differ",
            ));
        }
        let mut ids = BTreeSet::new();
        for i in 0..n {
            if self.stable_id[i] == StableId::ZERO || !ids.insert(self.stable_id[i]) {
                return Err(DeepTimeError::invalid_config(
                    "duplicate or zero carrier id",
                ));
            }
            if !frame_ok(self.pos_unit[i], self.tangent_east[i])
                || self.area_m2[i] <= 0.
                || !self.area_m2[i].is_finite()
                || [
                    self.vol_felsic_m3[i],
                    self.vol_mafic_m3[i],
                    self.vol_sed_m3[i],
                ]
                .iter()
                .any(|&x| !x.is_finite() || x < 0.)
            {
                return Err(divergent(format!(
                    "invalid carrier frame, area or volume at {i}"
                )));
            }
            let stack = &self.strata[i];
            if stack.truncation_index > stack.units.len()
                || stack.units.iter().any(|u| {
                    !u.birth_time_s.is_finite()
                        || !u.deposited_thickness_m.is_finite()
                        || !u.remaining_thickness_m.is_finite()
                        || !u.thermal_maturity.is_finite()
                        || u.attained_pt
                            .is_some_and(|(p, t)| !p.is_finite() || !t.is_finite())
                })
            {
                return Err(divergent(format!("invalid stratigraphy at {i}")));
            }
        }
        let mut names = BTreeSet::new();
        for (&id, col) in &self.columns {
            col.validate(id, n)?;
            if !names.insert(&col.descriptor.name) {
                return Err(DeepTimeError::catalog_validation(
                    "duplicate carrier column name",
                ));
            }
        }
        Ok(())
    }

    pub fn rock_volume(&self) -> f64 {
        self.vol_felsic_m3
            .iter()
            .chain(&self.vol_mafic_m3)
            .chain(&self.vol_sed_m3)
            .sum()
    }

    /// Particle-to-grid thickness: each cell receives the weighted rock volume
    /// and weighted area of the particles whose stencil covers it, and reports
    /// their ratio. Because every particle's weights sum to one, the summed
    /// deposited volume equals `rock_volume()` up to rounding.
    ///
    /// The stencil supplies (cell, weight) pairs, with unit total weight per particle.
    /// An uncovered cell is represented explicitly by None.
    pub fn deposit_thickness_ratio<I: IntoIterator<Item = (usize, f64)>>(
        &self,
        cell_of: impl Fn(Vec3) -> I,
        n_cells: usize,
    ) -> DeepTimeResult<Vec<Option<f64>>> {
        self.validate()?;
        let mut sums = vec![(0., 0.); n_cells];
        for (i, &p) in self.pos_unit.iter().enumerate() {
            let mut total = 0.;
            let volume = self.vol_felsic_m3[i] + self.vol_mafic_m3[i] + self.vol_sed_m3[i];
            for (cell, w) in cell_of(p) {
                let (v, a) = sums
                    .get_mut(cell)
                    .ok_or_else(|| DeepTimeError::invalid_config("deposition cell out of range"))?;
                if !(0.0..=1.0).contains(&w) {
                    return Err(DeepTimeError::invalid_config("invalid deposition weight"));
                }
                *v += w * volume;
                *a += w * self.area_m2[i];
                total += w;
            }
            if (total - 1.).abs() > STENCIL_WEIGHT_TOLERANCE {
                return Err(DeepTimeError::invalid_config(
                    "deposition weights must sum to one",
                ));
            }
        }
        sums.into_iter()
            .map(|(v, a)| {
                if !v.is_finite() || !a.is_finite() {
                    return Err(divergent("deposition overflow"));
                }
                if a == 0. {
                    return Ok(None);
                }
                let thickness = v / a;
                if !thickness.is_finite() {
                    return Err(divergent("nonfinite reconstructed thickness"));
                }
                Ok(Some(thickness))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AnchoredPayload {
    Json(serde_json::Value),
    Binary(Vec<u8>),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnchoredRecord {
    pub header: AnchoredHeader,
    pub payload: AnchoredPayload,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AnchoredStore {
    pub tables: BTreeMap<AnchoredKindId, Vec<AnchoredRecord>>,
}

impl AnchoredStore {
    pub fn validate(&self, carriers: &CarrierStore) -> DeepTimeResult<()> {
        let hosts: BTreeSet<_> = carriers.stable_id.iter().copied().collect();
        let mut ids = BTreeSet::new();
        for (kind, rows) in &self.tables {
            for row in rows {
                let h = &row.header;
                if !frame_ok(h.pos_unit, h.tangent_east)
                    || !h.birth_time_s.is_finite()
                    || !h.footprint_radius_m.is_finite()
                    || h.footprint_radius_m < 0.
                    || h.death_time_s
                        .is_some_and(|d| !d.is_finite() || d < h.birth_time_s)
                {
                    return Err(divergent(format!(
                        "invalid anchored record {}",
                        h.stable_id
                    )));
                }
                if h.kind_id != *kind
                    || h.stable_id == StableId::ZERO
                    || !ids.insert(h.stable_id)
                    || h.host_carrier_id == StableId::ZERO
                    || (h.death_time_s.is_none() && !hosts.contains(&h.host_carrier_id))
                {
                    return Err(DeepTimeError::invalid_config(
                        "invalid anchored identity, kind or live host",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Local Euler vector in m/s (angular velocity times radius). A tangent velocity v
/// at p can be lifted to this representation by p cross v. A constant Euler field
/// gives exact rigid rotation, including small circles away from the equator.
#[derive(Clone, Copy)]
struct Rotation {
    axis: Vec3,
    angle: f64,
}
impl Rotation {
    fn new(euler: Vec3, dt: f64, radius: f64) -> DeepTimeResult<Self> {
        let speed = norm(euler);
        let angle = speed * (dt / radius);
        if !angle.is_finite() || !speed.is_finite() {
            return Err(divergent("nonfinite Euler rotation"));
        }
        let axis = if speed == 0. {
            [0.; 3]
        } else {
            euler.map(|x| x / speed)
        };
        Ok(Self { axis, angle })
    }
    fn apply(self, v: Vec3) -> Vec3 {
        let (s, c) = self.angle.sin_cos();
        let k = cross(self.axis, v);
        let d = dot(self.axis, v) * (1. - c);
        std::array::from_fn(|i| c * v[i] + s * k[i] + d * self.axis[i])
    }
    // In the co-rotating frame the tangent basis spins at -omega dot p.
    fn transport(self, p: Vec3, v: Vec3) -> Vec3 {
        self.apply(
            Self {
                axis: p,
                angle: -self.angle * dot(self.axis, p),
            }
            .apply(v),
        )
    }
}

/// Host fates apply at the end of the interval. Tombstones retain the terminal
/// position, original host id and typed payload. Invalid motion commits no rows.
pub fn advect_carriers_and_anchored(
    carriers: &mut CarrierStore,
    anchored: &mut AnchoredStore,
    radius_m: f64,
    dt_s: f64,
    end_time_s: f64,
    consumed_hosts: &BTreeSet<StableId>,
    euler_velocity: impl Fn(Vec3) -> DeepTimeResult<Vec3>,
) -> DeepTimeResult<()> {
    carriers.validate()?;
    anchored.validate(carriers)?;
    if !radius_m.is_finite()
        || radius_m <= 0.
        || !dt_s.is_finite()
        || dt_s < 0.
        || !end_time_s.is_finite()
    {
        return Err(DeepTimeError::invalid_config(
            "invalid advection radius or clock",
        ));
    }
    let hosts: BTreeSet<_> = carriers.stable_id.iter().copied().collect();
    if !consumed_hosts.is_subset(&hosts) {
        return Err(DeepTimeError::invalid_config("unknown consumed host"));
    }
    let motion = |p, east| -> DeepTimeResult<_> {
        let half = Rotation::new(euler_velocity(p)?, dt_s * 0.5, radius_m)?;
        let r = Rotation::new(euler_velocity(half.apply(p))?, dt_s, radius_m)?;
        let next = r.apply(p);
        let basis = r.transport(p, east);
        if !frame_ok(next, basis) {
            return Err(divergent("invalid transported frame"));
        }
        Ok((next, basis, r))
    };
    let moved: Vec<_> = carriers
        .pos_unit
        .iter()
        .zip(&carriers.tangent_east)
        .map(|(&p, &e)| motion(p, e))
        .collect::<DeepTimeResult<_>>()?;
    let mut new_anchored = anchored.clone();
    for row in new_anchored.tables.values_mut().flatten() {
        let h = &mut row.header;
        if h.death_time_s.is_some() {
            continue;
        }
        (h.pos_unit, h.tangent_east, _) = motion(h.pos_unit, h.tangent_east)?;
        if consumed_hosts.contains(&h.host_carrier_id) {
            if end_time_s < h.birth_time_s {
                return Err(DeepTimeError::invalid_config("host death predates birth"));
            }
            h.death_time_s = Some(end_time_s);
        }
    }
    let mut vectors = Vec::new();
    for (&id, col) in &carriers.columns {
        if col.descriptor.advection != AdvectionRule::TangentVectorParallelTransport {
            continue;
        }
        let values = match &col.values {
            ColumnValues::Vec3F64(v) => ColumnValues::Vec3F64(
                v.iter()
                    .enumerate()
                    .map(|(i, &x)| moved[i].2.transport(carriers.pos_unit[i], x))
                    .collect(),
            ),
            ColumnValues::Vec3F32(v) => ColumnValues::Vec3F32(
                v.iter()
                    .enumerate()
                    .map(|(i, &x)| {
                        moved[i]
                            .2
                            .transport(carriers.pos_unit[i], x.map(f64::from))
                            .map(|y| y as f32)
                    })
                    .collect(),
            ),
            _ => {
                return Err(DeepTimeError::catalog_validation(
                    "tangent column needs vectors",
                ));
            }
        };
        if values.nonfinite_index().is_some() {
            return Err(divergent("transported vector overflow"));
        }
        vectors.push((id, values));
    }
    for (id, values) in vectors {
        carriers
            .columns
            .get_mut(&id)
            .expect("column selected above")
            .values = values;
    }
    for (i, (p, e, _)) in moved.into_iter().enumerate() {
        carriers.pos_unit[i] = p;
        carriers.tangent_east[i] = e;
    }
    *anchored = new_anchored;
    Ok(())
}
