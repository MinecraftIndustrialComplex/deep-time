// SPDX-License-Identifier: MPL-2.0
use crate::{
    BodyFrame, BurialHistory, BurialStep, ContactPulse, FaultEvent, FaultGeometry, FoldEvent,
    FoldGeometry, IntrusionShape, ProtolithTable, Surface, ThermalSheet, burial_path, finite,
    nonnegative, point, positive, require,
};
use deeptime_model::{DeepTimeResult, MaterialCatalog, MaterialId, StableId};
use deeptime_noddy::windowed::bump;
use deeptime_runtime::{CancelToken, Executor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntrusionEvent {
    pub material: MaterialId,
    pub frame: BodyFrame,
    pub shape: IntrusionShape,
    /// Local planar approximation to the cooling margin. The effective
    /// thermal half width can differ from the shortest geometric half axis.
    pub thermal: ThermalSheet,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum StructuralEvent {
    /// Half-open bed from base through base + thickness, in the deposition frame.
    Deposition {
        base: Surface,
        thickness_m: f64,
        material: MaterialId,
    },
    Unconformity {
        surface: Surface,
    },
    Fold(FoldEvent),
    Fault(FaultEvent),
    Intrusion(IntrusionEvent),
    /// Tabular older ore or other finite-volume stratigraphic marker.
    Lens {
        frame: BodyFrame,
        half_extents_m: [f64; 3],
        material: MaterialId,
    },
    /// Rigid rotation about a horizontal strike axis through the pivot.
    Tilt {
        pivot_m: [f64; 3],
        strike_rad: f64,
        angle_rad: f64,
    },
    Uplift {
        rise_m: f64,
    },
    /// Smooth, compact, axisymmetric uplift over a rising diapir or salt dome.
    Diapir {
        centre_m: [f64; 2],
        radius_m: f64,
        rise_m: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DatedEvent {
    pub id: StableId,
    pub time_s: f64,
    pub event: StructuralEvent,
}

#[derive(Clone, Debug)]
enum Prepared {
    Fold(FoldGeometry),
    Fault(FaultGeometry),
    Other,
}

#[derive(Clone, Debug)]
struct Entry {
    record: DatedEvent,
    operation: Prepared,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StructuralSample {
    pub material: MaterialId,
    pub formation: StableId,
    pub formation_time_s: f64,
    pub formation_point_m: [f64; 3],
    /// Oldest to youngest. Only bodies emplaced after this rock formed.
    pub contacts: Vec<ContactPulse>,
}
impl StructuralSample {
    pub fn metamorphism(
        &self,
        steps: &[BurialStep<'_>],
        table: &ProtolithTable,
    ) -> DeepTimeResult<BurialHistory> {
        require(
            steps.iter().all(|s| s.time_s >= self.formation_time_s),
            "burial sample predates rock formation",
        )?;
        burial_path(steps, &self.contacts, table.get(self.material)?)
    }
}

/// Immutable reference program. Rebuild from the original catalog and dated
/// records for historical keyframes. Equal timestamps use supplied sequence
/// order, which preserves the writer's ordering of erosion and deposition.
#[derive(Clone, Debug)]
pub struct StructuralHistory {
    entries: Vec<Entry>,
}

impl StructuralHistory {
    pub fn new(
        catalog: &MaterialCatalog,
        records: impl IntoIterator<Item = DatedEvent>,
    ) -> DeepTimeResult<Self> {
        let mut entries = Vec::new();
        let mut ids = BTreeSet::new();
        let mut previous = None;
        for record in records {
            nonnegative(record.time_s, "invalid structural event time")?;
            require(
                previous.is_none_or(|t| t <= record.time_s),
                "out-of-order structural event",
            )?;
            require(ids.insert(record.id), "duplicate structural event id")?;
            previous = Some(record.time_s);
            let op = match record.event {
                StructuralEvent::Fold(f) => Prepared::Fold(f.compile(catalog)?),
                StructuralEvent::Fault(f) => Prepared::Fault(f.compile()?),
                event => {
                    match event {
                        StructuralEvent::Deposition {
                            base,
                            thickness_m,
                            material,
                        } => {
                            base.validate()?;
                            positive(thickness_m, "invalid deposited thickness")?;
                            catalog.get(material)?;
                        }
                        StructuralEvent::Unconformity { surface } => surface.validate()?,
                        StructuralEvent::Intrusion(i) => {
                            catalog.get(i.material)?;
                            i.frame.validate()?;
                            i.shape.validate()?;
                            i.thermal.validate()?;
                        }
                        StructuralEvent::Lens {
                            frame,
                            half_extents_m,
                            material,
                        } => {
                            frame.validate()?;
                            for size in half_extents_m {
                                positive(size, "invalid marker half extent")?;
                            }
                            catalog.get(material)?;
                        }
                        StructuralEvent::Tilt {
                            pivot_m,
                            strike_rad,
                            angle_rad,
                        } => {
                            point(pivot_m)?;
                            finite(strike_rad, "invalid tilt strike")?;
                            finite(angle_rad, "invalid tilt angle")?;
                        }
                        StructuralEvent::Uplift { rise_m } => {
                            finite(rise_m, "invalid uplift")?;
                        }
                        StructuralEvent::Diapir {
                            centre_m,
                            radius_m,
                            rise_m,
                        } => {
                            point([centre_m[0], centre_m[1], rise_m])?;
                            positive(radius_m, "invalid diapir radius")?;
                            nonnegative(rise_m, "negative diapir rise")?;
                        }
                        StructuralEvent::Fold(_) | StructuralEvent::Fault(_) => unreachable!(),
                    }
                    Prepared::Other
                }
            };
            entries.push(Entry {
                record,
                operation: op,
            });
        }
        Ok(Self { entries })
    }

    pub fn records(&self) -> impl ExactSizeIterator<Item = &DatedEvent> {
        self.entries.iter().map(|e| &e.record)
    }

    /// None is physical empty space, including material explicitly removed
    /// by an unconformity. Every solid result came from a catalog-checked event.
    pub fn evaluate(&self, p: [f64; 3], time_s: f64) -> DeepTimeResult<Option<StructuralSample>> {
        nonnegative(time_s, "invalid structural query time")?;
        let mut q = point(p)?;
        let mut contacts = Vec::new();
        let stop = self.entries.partition_point(|e| e.record.time_s <= time_s);
        for e in self.entries[..stop].iter().rev() {
            let material = match &e.operation {
                Prepared::Fold(f) => {
                    q = f.undo(q)?;
                    None
                }
                Prepared::Fault(f) => {
                    q = f.undo(q)?;
                    None
                }
                Prepared::Other => match e.record.event {
                    StructuralEvent::Deposition {
                        base,
                        thickness_m,
                        material,
                    } => {
                        let h = finite(q[2] - base.height(q)?, "nonfinite stratigraphic height")?;
                        (h >= 0. && h < thickness_m).then_some(material)
                    }
                    StructuralEvent::Unconformity { surface } => {
                        if q[2] >= surface.height(q)? {
                            return Ok(None);
                        }
                        None
                    }
                    StructuralEvent::Lens {
                        frame,
                        half_extents_m,
                        material,
                    } => {
                        let local = frame.local(q)?;
                        (0..3)
                            .all(|i| local[i].abs() <= half_extents_m[i])
                            .then_some(material)
                    }
                    StructuralEvent::Intrusion(i) => {
                        match i.shape.host_distance(i.frame.local(q)?)? {
                            None => Some(i.material),
                            Some(distance) => {
                                contacts.push(ContactPulse {
                                    emplacement_s: e.record.time_s,
                                    margin_distance_m: distance,
                                    sheet: i.thermal,
                                });
                                None
                            }
                        }
                    }
                    StructuralEvent::Uplift { rise_m } => {
                        q[2] -= rise_m;
                        None
                    }
                    StructuralEvent::Diapir {
                        centre_m,
                        radius_m,
                        rise_m,
                    } => {
                        q[2] -= rise_m
                            * bump((q[0] - centre_m[0]).hypot(q[1] - centre_m[1]) / radius_m);
                        None
                    }
                    StructuralEvent::Tilt {
                        pivot_m,
                        strike_rad,
                        angle_rad,
                    } => {
                        let (s, c) = strike_rad.sin_cos();
                        let (sa, ca) = (-angle_rad).sin_cos();
                        let [x, y, z] = deeptime_kernel::mesh::sub3(q, pivot_m);
                        let along = x * s + y * c;
                        let cross = x * c - y * s;
                        let rotated = cross * ca - z * sa;
                        q = [
                            pivot_m[0] + along * s + rotated * c,
                            pivot_m[1] + along * c - rotated * s,
                            pivot_m[2] + cross * sa + z * ca,
                        ];
                        None
                    }
                    StructuralEvent::Fold(_) | StructuralEvent::Fault(_) => unreachable!(),
                },
            };
            point(q)?;
            if let Some(material) = material {
                contacts.reverse();
                return Ok(Some(StructuralSample {
                    formation: e.record.id,
                    formation_time_s: e.record.time_s,
                    material,
                    formation_point_m: q,
                    contacts,
                }));
            }
        }
        Ok(None)
    }

    pub fn evaluate_many(
        &self,
        points: &[[f64; 3]],
        time_s: f64,
        executor: &impl Executor,
        cancel: &CancelToken,
    ) -> DeepTimeResult<Vec<Option<StructuralSample>>> {
        nonnegative(time_s, "invalid structural query time")?;
        executor.par_map(points.len(), 1, cancel, &|i| {
            self.evaluate(points[i], time_s)
        })
    }
}
