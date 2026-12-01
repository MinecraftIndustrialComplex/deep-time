// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_model::{
    CausalEvent, ContentHash, ErrorCode, FieldTimeRef, RecordingObserver, RunId, SimEra, StableId,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Bit,
    Nan,
    Leak,
}
struct Fixture {
    spec: StageSpec,
    phase: u8,
    fault: Fault,
    yield_at: Option<u64>,
}
impl<E: Executor> Stage<E> for Fixture {
    fn spec(&self) -> &StageSpec {
        &self.spec
    }
    fn advance(
        &self,
        ctx: &StageContext<'_, E>,
        input: &SimState,
        t: &mut StageTrial,
    ) -> DeepTimeResult<StageStatus> {
        match self.phase {
            1 => {
                // A substep boundary demonstrates resumable stage-local scratch.
                if t.cursor == 0 && self.yield_at == Some(ctx.epoch) {
                    t.cursor = 1;
                    return Ok(StageStatus::Yield);
                }
                let ColumnValues::F64(previous) =
                    ctx.read_field("thermal.signal", FieldTimeRef::PrevAccepted)?
                else {
                    return Err(DeepTimeError::invalid_config("previous signal dtype"));
                };
                let data = ctx.executor.par_map(previous.len(), 3, ctx.cancel, &|i| {
                    let rng = Philox4x64::new(input.seed, "test.heating", i as u64, ctx.epoch);
                    Ok(previous[i] + rng.f64(1))
                })?;
                t.track_allocation(data.capacity() * size_of::<f64>())?;
                t.fields
                    .insert("thermal.signal".into(), ColumnValues::F64(data));
            }
            2 => {
                let ColumnValues::F64(v) =
                    ctx.read_field("thermal.signal", FieldTimeRef::CurrentTrial)?
                else {
                    return Err(DeepTimeError::invalid_config("signal dtype"));
                };
                let sum = ctx.executor.par_reduce_ordered(
                    v.len(),
                    7,
                    ctx.cancel,
                    &|i| Ok(v[i]),
                    &|a, b| Ok(a + b),
                )?;
                let signal = match (self.fault, ctx.epoch) {
                    (Fault::Bit, 3) => f64::from_bits(sum.to_bits() ^ 1),
                    (Fault::Nan, 3) => {
                        t.residuals.push(0.125);
                        f64::NAN
                    }
                    _ => sum,
                };
                t.fields
                    .insert("climate.response".into(), ColumnValues::F64(vec![signal]));
                t.water_kg = Some(if self.fault == Fault::Leak && ctx.epoch == 3 {
                    input.water_kg - 2.
                } else {
                    input.water_kg
                });
                t.events.push(CausalEvent {
                    stable_id: StableId::derive_u64("fixture.event", input.seed, ctx.epoch, 4),
                    kind: "climate.heating".into(),
                    era: ctx.era.clone(),
                    epoch: ctx.epoch,
                    sim_time_s: ctx.end_time_s,
                    pos_unit: None,
                    causes: Vec::new(),
                    payload: serde_json::json!({"sum":sum}),
                });
            }
            _ => unreachable!(),
        }
        Ok(StageStatus::Complete)
    }
}
fn stages<E: Executor + 'static>(fault: Fault, yield_at: Option<u64>) -> Vec<Box<dyn Stage<E>>> {
    let mut result: Vec<Box<dyn Stage<E>>> = Vec::new();
    for era in [SimEra::DeepTime, SimEra::RecentFinisher] {
        for phase in [1, 2] {
            let writes = if phase == 1 {
                vec!["thermal.signal".into()]
            } else {
                vec![
                    "climate.response".into(),
                    "water_kg".into(),
                    "events".into(),
                ]
            };
            let budgets = if phase == 2 {
                [
                    Budget::RockVolume,
                    Budget::Water,
                    Budget::Carbon,
                    Budget::Energy,
                    Budget::Area,
                ]
                .map(|budget| BudgetRule {
                    budget,
                    tolerance_rel: 1e-12,
                })
                .to_vec()
            } else {
                Vec::new()
            };
            let time = if phase == 1 {
                FieldTimeRef::PrevAccepted
            } else {
                FieldTimeRef::CurrentTrial
            };
            result.push(Box::new(Fixture {
                spec: StageSpec {
                    name: format!("stage{phase}"),
                    era: era.clone(),
                    writes,
                    budgets,
                    reads: vec![("thermal.signal".into(), time)],
                },
                phase,
                fault,
                yield_at,
            }));
        }
    }
    result
}
fn driver<E: Executor + 'static>(
    exec: E,
    fault: Fault,
    yield_at: Option<u64>,
    obs: Arc<RecordingObserver>,
) -> RunDriver<E> {
    let mut s = SimState::new(
        RunId(ContentHash::of_bytes(b"fixture")),
        493,
        SimEra::DeepTime,
    );
    s.water_kg = 400.;
    s.fields.insert(
        "thermal.signal".into(),
        ColumnValues::F64(vec![f64::from_bits(0x402e_3333_3333_3334); 100]),
    );
    RunDriver::new(
        s,
        vec![
            EraPhase {
                era: SimEra::DeepTime,
                epochs: 3,
                dt_s: 10.,
            },
            EraPhase {
                era: SimEra::RecentFinisher,
                epochs: 3,
                dt_s: 0.0125,
            },
        ],
        stages(fault, yield_at),
        exec,
        obs,
        match fault {
            Fault::Leak=>"cargo test -p deeptime-runtime --lib driver_tests::conservation_violation_aborts_and_preserves_residual -- --exact",
            _=>"cargo test -p deeptime-runtime --lib driver_tests::nan_emits_replay_bundle_without_publishing_partial_epoch -- --exact",
        }.into(),
    )
    .unwrap()
}
fn advance<E: Executor>(d: &mut RunDriver<E>, n: usize) {
    for _ in 0..n {
        assert_eq!(d.step_one().unwrap(), StepResult::Accepted);
    }
}
#[test]
fn serial_rayon_match_every_epoch_field_and_final_state() {
    let mut serial = driver(SerialExecutor, Fault::None, None, Arc::default());
    let mut parallel = driver(
        RayonExecutor::new(8).unwrap(),
        Fault::None,
        None,
        Arc::default(),
    );
    advance(&mut serial, 6);
    advance(&mut parallel, 6);
    assert_eq!(serial.hashes(), parallel.hashes());
    assert_eq!(
        serial.state().state_hash().unwrap(),
        parallel.state().state_hash().unwrap()
    );
    let mut other_run = parallel.state().clone();
    other_run.run_id = RunId(ContentHash::of_bytes(
        b"same planet with different worker count",
    ));
    assert_eq!(
        other_run.state_hash().unwrap(),
        serial.state().state_hash().unwrap()
    );
    assert_eq!(parallel.state().events.len(), 6);
    assert_eq!(parallel.step_one().unwrap(), StepResult::Finished);
    assert_eq!(parallel.benchmarks().records.len(), 12);
    assert_eq!(
        parallel.benchmarks().records[0].tracked_allocated_bytes,
        800
    );
    assert_eq!(serial.conservation(), parallel.conservation());
    assert_eq!(parallel.conservation().records.len(), 30);
}
#[test]
fn bisect_one_bit_at_epoch_three_stage_two_after_reconvergence() {
    let mut base = driver(SerialExecutor, Fault::None, None, Arc::default());
    let mut changed = driver(SerialExecutor, Fault::Bit, None, Arc::default());
    advance(&mut base, 6);
    advance(&mut changed, 6);
    assert_eq!(base.state(), changed.state());
    assert_eq!(bisect_first_divergence(base.hashes(), base.hashes()), None);
    assert_eq!(
        bisect_first_divergence(base.hashes(), changed.hashes()),
        Some(DivergencePoint {
            epoch: 3,
            stage: "stage2".into(),
            field: "climate.response".into()
        })
    );
}
#[test]
fn accepted_checkpoint_resumes_across_finisher_with_exact_fields_and_events() {
    let mut reference = driver(SerialExecutor, Fault::None, None, Arc::default());
    advance(&mut reference, 6);
    let mut first = driver(SerialExecutor, Fault::None, None, Arc::default());
    advance(&mut first, 3);
    first.cancel();
    assert_eq!(first.step_one().unwrap_err().code, ErrorCode::Cancelled);
    let bytes = first.checkpoint_bytes().unwrap();
    let mut restored = RunDriver::restore_from_checkpoint(
        &bytes,
        stages(Fault::None, None),
        RayonExecutor::new(4).unwrap(),
        Arc::new(RecordingObserver::default()),
    )
    .unwrap();
    assert_eq!(restored.state(), first.state());
    advance(&mut restored, 3);
    assert_eq!(restored.state().era, SimEra::RecentFinisher);
    assert_eq!(reference.hashes(), restored.hashes());
    assert_eq!(reference.conservation(), restored.conservation());
    assert_eq!(reference.state().events, restored.state().events);
    assert_eq!(
        reference.state().state_hash().unwrap(),
        restored.state().state_hash().unwrap()
    );
    let mut corrupt = bytes;
    corrupt[32] ^= 1;
    assert!(
        RunDriver::restore_from_checkpoint(
            &corrupt,
            stages(Fault::None, None),
            SerialExecutor,
            Arc::new(RecordingObserver::default())
        )
        .is_err()
    );
}
#[test]
fn nan_emits_replay_bundle_without_publishing_partial_epoch() {
    let observer = Arc::new(RecordingObserver::default());
    let mut d = driver(SerialExecutor, Fault::Nan, None, observer.clone());
    advance(&mut d, 2);
    let before = d.checkpoint_bytes().unwrap();
    let err = d.step_one().unwrap_err();
    assert_eq!(err.code, ErrorCode::NumericalDivergence);
    assert_eq!(d.checkpoint_bytes().unwrap(), before);
    let bundle = d.failure_bundle().unwrap();
    assert_eq!(bundle.header.last_accepted_epoch, 2);
    assert_eq!(bundle.header.failing_epoch, 3);
    assert_eq!(bundle.header.failing_stage, "stage2");
    assert_eq!(bundle.header.offending_cells, [0]);
    assert_eq!(bundle.residuals, [0.125]);
    assert_eq!(bundle.header.baseline_hash, d.state().state_hash().unwrap());
    assert_ne!(
        bundle.stage_inputs.fields["thermal.signal"],
        d.state().fields["thermal.signal"]
    );
    assert_eq!(bundle.stage_inputs.events.len(), 2);
    assert_eq!(
        observer.failures.lock().unwrap().as_slice(),
        std::slice::from_ref(&bundle.header)
    );
    assert!(observer.digests.lock().unwrap().iter().all(|x| x.epoch < 3));
    assert!(!bundle.header.replay_command.is_empty());
    let decoded: FailureBundle =
        serde_json::from_slice(&serde_json::to_vec(bundle).unwrap()).unwrap();
    assert_eq!(decoded.stage_inputs, bundle.stage_inputs);
    d.replay_failure(&decoded).unwrap();
}
#[test]
fn conservation_violation_aborts_and_preserves_residual() {
    let mut d = driver(SerialExecutor, Fault::Leak, None, Arc::default());
    advance(&mut d, 2);
    let before = d.checkpoint_bytes().unwrap();
    let e = d.step_one().unwrap_err();
    assert_eq!(e.code, ErrorCode::ConservationViolation);
    assert_eq!(d.checkpoint_bytes().unwrap(), before);
    let water = d
        .failure_bundle()
        .unwrap()
        .conservation
        .iter()
        .find(|r| r.budget_name == "water")
        .unwrap();
    assert!(!water.passed);
    assert_eq!(water.residual_abs, 2.);
}
#[test]
fn external_budget_and_substep_yield_publish_only_at_commit() {
    let mut d = driver(SerialExecutor, Fault::None, Some(1), Arc::default());
    let base = d.checkpoint_bytes().unwrap();
    let flag = Arc::new(AtomicBool::new(true));
    let budget = YieldBudget::new(
        60000,
        Some({
            let flag = flag.clone();
            Arc::new(move || flag.load(Ordering::Acquire))
        }),
    );
    assert_eq!(d.step_budget(&budget).unwrap(), StepResult::Yielded);
    flag.store(false, Ordering::Release);
    assert_eq!(d.step_budget(&budget).unwrap(), StepResult::Yielded);
    assert_eq!(d.checkpoint_bytes().unwrap(), base);
    advance(&mut d, 1);
    let mut reference = driver(SerialExecutor, Fault::None, None, Arc::default());
    advance(&mut reference, 1);
    assert_eq!(d.hashes(), reference.hashes());
    assert_eq!(d.state(), reference.state());
}

#[test]
fn mid_map_governor_yield_keeps_baseline_and_restarts_at_same_rng_addresses() {
    use std::sync::atomic::AtomicUsize;
    let mut d = driver(SerialExecutor, Fault::None, None, Arc::default());
    let before = d.checkpoint_bytes().unwrap();
    let polls = Arc::new(AtomicUsize::new(0));
    let callbacks = polls.clone();
    let budget = YieldBudget::new(
        60000,
        Some(Arc::new(move || {
            callbacks.fetch_add(1, Ordering::Relaxed) >= 12
        })),
    );
    assert_eq!(d.step_budget(&budget).unwrap(), StepResult::Yielded);
    assert!(polls.load(Ordering::Relaxed) > 12);
    assert_eq!(d.checkpoint_bytes().unwrap(), before);
    advance(&mut d, 1);
    let mut reference = driver(SerialExecutor, Fault::None, None, Arc::default());
    advance(&mut reference, 1);
    assert_eq!(reference.state(), d.state());
    assert_eq!(reference.hashes(), d.hashes());
}
