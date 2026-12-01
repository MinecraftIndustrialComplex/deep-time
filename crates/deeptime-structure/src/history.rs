// SPDX-License-Identifier: MPL-2.0
//! Ordered structural event list and its point evaluator.
//!
//! A query walks the history from youngest to oldest. Kinematic events undo
//! their displacement, so every older event sees the point in the frame of its
//! own time. Erosional surfaces are therefore tested after all younger folds and
//! faults are undone, and the first event that claims the point names its rock.

use crate::{
    BodyFrame, BurialHistory, BurialStep, ContactPulse, FaultEvent, FaultGeometry, FoldEvent,
    FoldGeometry, IntrusionShape, ProtolithTable, Surface, ThermalSheet, all_finite, burial_path,
    finite, nonnegative, point, positive, require,
};
use deeptime_kernel::mesh::sub3;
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
    /// Removes everything at or above the surface, in the frame of its own time.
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
    /// Rigid rotation about a horizontal strike axis through the pivot. Strike is
    /// clockwise from north. A positive angle raises the side to the right of
    /// strike, so initially horizontal beds then dip toward the left of strike.
    Tilt {
        pivot_m: [f64; 3],
        strike_rad: f64,
        angle_rad: f64,
    },
    /// Uniform vertical translation of everything older.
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

/// Rigid rotation about a horizontal axis, prepared once per tilt event.
#[derive(Clone, Copy, Debug)]
struct TiltRotation {
    pivot: [f64; 3],
    sin_strike: f64,
    cos_strike: f64,
    sin_angle: f64,
    cos_angle: f64,
}

impl TiltRotation {
    fn new(pivot_m: [f64; 3], strike_rad: f64, angle_rad: f64) -> Self {
        let (sin_strike, cos_strike) = strike_rad.sin_cos();
        let (sin_angle, cos_angle) = angle_rad.sin_cos();
        Self {
            pivot: pivot_m,
            sin_strike,
            cos_strike,
            sin_angle,
            cos_angle,
        }
    }

    /// Rotate a tilted point back by `-angle` in the (right of strike, up) plane.
    fn undo(&self, q: [f64; 3]) -> [f64; 3] {
        let (s, c) = (self.sin_strike, self.cos_strike);
        let [x, y, z] = sub3(q, self.pivot);
        let along = x * s + y * c;
        let right = x * c - y * s;
        let restored_right = right * self.cos_angle + z * self.sin_angle;
        let restored_up = -right * self.sin_angle + z * self.cos_angle;
        [
            self.pivot[0] + along * s + restored_right * c,
            self.pivot[1] + along * c - restored_right * s,
            self.pivot[2] + restored_up,
        ]
    }
}

/// One validated, precompiled event step.
#[derive(Clone, Debug)]
enum Operation {
    Deposition {
        base: Surface,
        thickness_m: f64,
        material: MaterialId,
    },
    Unconformity(Surface),
    Fold(FoldGeometry),
    Fault(FaultGeometry),
    Intrusion(IntrusionEvent),
    Lens {
        frame: BodyFrame,
        half_extents_m: [f64; 3],
        material: MaterialId,
    },
    Tilt(TiltRotation),
    Uplift(f64),
    Diapir {
        centre_m: [f64; 2],
        radius_m: f64,
        rise_m: f64,
    },
}

impl Operation {
    /// Validate one event against the catalog and compile its geometry.
    fn compile(event: StructuralEvent, catalog: &MaterialCatalog) -> DeepTimeResult<Self> {
        Ok(match event {
            StructuralEvent::Deposition {
                base,
                thickness_m,
                material,
            } => {
                base.validate()?;
                positive(thickness_m, "invalid deposited thickness")?;
                catalog.get(material)?;
                Self::Deposition {
                    base,
                    thickness_m,
                    material,
                }
            }
            StructuralEvent::Unconformity { surface } => {
                surface.validate()?;
                Self::Unconformity(surface)
            }
            StructuralEvent::Fold(fold) => Self::Fold(fold.compile(catalog)?),
            StructuralEvent::Fault(fault) => Self::Fault(fault.compile()?),
            StructuralEvent::Intrusion(intrusion) => {
                catalog.get(intrusion.material)?;
                intrusion.frame.validate()?;
                intrusion.shape.validate()?;
                intrusion.thermal.validate()?;
                Self::Intrusion(intrusion)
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
                Self::Lens {
                    frame,
                    half_extents_m,
                    material,
                }
            }
            StructuralEvent::Tilt {
                pivot_m,
                strike_rad,
                angle_rad,
            } => {
                point(pivot_m)?;
                finite(strike_rad, "invalid tilt strike")?;
                finite(angle_rad, "invalid tilt angle")?;
                Self::Tilt(TiltRotation::new(pivot_m, strike_rad, angle_rad))
            }
            StructuralEvent::Uplift { rise_m } => Self::Uplift(finite(rise_m, "invalid uplift")?),
            StructuralEvent::Diapir {
                centre_m,
                radius_m,
                rise_m,
            } => {
                all_finite(
                    &[centre_m[0], centre_m[1], rise_m],
                    "nonfinite diapir centre or rise",
                )?;
                positive(radius_m, "invalid diapir radius")?;
                nonnegative(rise_m, "negative diapir rise")?;
                Self::Diapir {
                    centre_m,
                    radius_m,
                    rise_m,
                }
            }
        })
    }
}

/// What one event step did to a query point.
enum Step {
    /// The point lies in rock this event formed.
    Claimed(MaterialId),
    /// The point was removed by erosion: physical empty space.
    Removed,
    /// Keep walking toward older events.
    Continue,
}

#[derive(Clone, Debug)]
struct Entry {
    record: DatedEvent,
    operation: Operation,
}

impl Entry {
    /// Apply this event's inverse to `q` and report whether it claims the point.
    fn restore(&self, q: &mut [f64; 3], contacts: &mut Vec<ContactPulse>) -> DeepTimeResult<Step> {
        Ok(match &self.operation {
            Operation::Fold(fold) => {
                *q = fold.undo(*q)?;
                Step::Continue
            }
            Operation::Fault(fault) => {
                *q = fault.undo(*q)?;
                Step::Continue
            }
            Operation::Deposition {
                base,
                thickness_m,
                material,
            } => {
                let height = finite(q[2] - base.height(*q)?, "nonfinite stratigraphic height")?;
                if (0.0..*thickness_m).contains(&height) {
                    Step::Claimed(*material)
                } else {
                    Step::Continue
                }
            }
            Operation::Unconformity(surface) => {
                // Points exactly on an erosional surface belong to the younger side.
                if q[2] >= surface.height(*q)? {
                    Step::Removed
                } else {
                    Step::Continue
                }
            }
            Operation::Lens {
                frame,
                half_extents_m,
                material,
            } => {
                let local = frame.local(*q)?;
                if (0..3).all(|i| local[i].abs() <= half_extents_m[i]) {
                    Step::Claimed(*material)
                } else {
                    Step::Continue
                }
            }
            Operation::Intrusion(intrusion) => {
                match intrusion.shape.host_distance(intrusion.frame.local(*q)?)? {
                    None => Step::Claimed(intrusion.material),
                    Some(distance) => {
                        contacts.push(ContactPulse {
                            emplacement_s: self.record.time_s,
                            margin_distance_m: distance,
                            sheet: intrusion.thermal,
                        });
                        Step::Continue
                    }
                }
            }
            Operation::Uplift(rise_m) => {
                q[2] -= rise_m;
                Step::Continue
            }
            Operation::Diapir {
                centre_m,
                radius_m,
                rise_m,
            } => {
                // Vertical-only, so the bump at the unchanged (x, y) inverts exactly.
                let radial = (q[0] - centre_m[0]).hypot(q[1] - centre_m[1]);
                q[2] -= rise_m * bump(radial / radius_m);
                Step::Continue
            }
            Operation::Tilt(rotation) => {
                *q = rotation.undo(*q);
                Step::Continue
            }
        })
    }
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
    /// Metamorphic path of this rock through the given burial steps, with every
    /// younger contact aureole superposed at the time it was active.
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
    /// Validate and compile records supplied oldest first.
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
            let operation = Operation::compile(record.event, catalog)?;
            entries.push(Entry { record, operation });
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
        let active = self.entries.partition_point(|e| e.record.time_s <= time_s);
        for entry in self.entries[..active].iter().rev() {
            let step = entry.restore(&mut q, &mut contacts)?;
            point(q)?;
            match step {
                Step::Continue => {}
                Step::Removed => return Ok(None),
                Step::Claimed(material) => {
                    // Contacts were collected youngest first.
                    contacts.reverse();
                    return Ok(Some(StructuralSample {
                        formation: entry.record.id,
                        formation_time_s: entry.record.time_s,
                        material,
                        formation_point_m: q,
                        contacts,
                    }));
                }
            }
        }
        Ok(None)
    }

    /// Evaluate many points. Results are in input order and bit-identical for
    /// any executor thread count, since every point is evaluated independently.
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
