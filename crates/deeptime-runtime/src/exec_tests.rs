// SPDX-License-Identifier: MPL-2.0
use super::*;
use deeptime_model::ErrorCode;
use std::sync::atomic::{AtomicBool, Ordering};

fn patterns(e: &impl Executor) -> (Vec<usize>, u64, Vec<Vec<usize>>) {
    let cancel = CancelToken::default();
    let ordered = e.par_map(61, 4, &cancel, &Ok).unwrap();
    let folded = e
        .par_reduce_ordered(
            61,
            4,
            &cancel,
            &|i| Ok([1e16, -1e16, 1.][i % 3]),
            &|a, b| Ok(a + b),
        )
        .unwrap();
    let levels = [(0..8).collect(), (8..16).collect(), (16..24).collect()];
    let seen = std::array::from_fn::<_, 24, _>(|_| AtomicBool::new(false));
    e.par_level_sweep(&levels, &cancel, &|i| {
        if i >= 8 {
            assert!(
                seen[..(i / 8) * 8]
                    .iter()
                    .all(|v| v.load(Ordering::Acquire))
            );
        }
        seen[i].store(true, Ordering::Release);
        Ok(())
    })
    .unwrap();
    assert!(seen.iter().all(|v| v.load(Ordering::Acquire)));
    let groups = e
        .par_scatter_merge(
            61,
            4,
            &cancel,
            &|| Ok(Vec::<Vec<usize>>::new()),
            &|acc, i| {
                if acc.is_empty() {
                    acc.push(Vec::new());
                }
                acc[0].push(i);
                Ok(())
            },
            &|total, acc| {
                total.extend(acc);
                Ok(())
            },
        )
        .unwrap();
    (ordered, f64::to_bits(folded), groups)
}
#[test]
fn ordered_map_fold_level_barriers_and_scatter_partition_order() {
    let serial = patterns(&SerialExecutor);
    let pool = RayonExecutor::new(8).unwrap();
    assert_eq!(patterns(&pool), serial);
    assert_eq!(serial.0, (0..61).collect::<Vec<_>>());
    assert_eq!(
        serial.1,
        (0..61)
            .fold(0f64, |a, i| a + [1e16, -1e16, 1.][i % 3])
            .to_bits()
    );
    assert_eq!(
        serial.2,
        serial.0.chunks(4).map(|s| s.to_vec()).collect::<Vec<_>>()
    );
}

fn failures(e: &impl Executor) {
    let c = CancelToken::default();
    let err = e
        .par_map(71, 3, &c, &|i| {
            if [3, 50].contains(&i) {
                Err(DeepTimeError::executor_failure(i.to_string()))
            } else {
                Ok(i)
            }
        })
        .unwrap_err();
    assert_eq!(err.message, "3");
    assert!(e.par_map::<()>(0, 0, &c, &|_| Ok(())).is_err());
    assert!(
        e.par_reduce_ordered::<u64>(0, 2, &c, &|_| Ok(1), &|a, b| Ok(a + b))
            .is_err()
    );
    assert_eq!(
        e.par_scatter_merge(10, 2, &c, &|| Ok(0), &|_, _| Ok(()), &|_, _| Err(
            DeepTimeError::executor_failure("merge")
        ))
        .unwrap_err()
        .message,
        "merge"
    );
    assert_eq!(
        e.par_level_sweep(&[vec![1], vec![2]], &c, &|i| {
            assert_eq!(i, 1);
            Err(DeepTimeError::executor_failure("level"))
        })
        .unwrap_err()
        .message,
        "level"
    );
    assert_eq!(
        e.par_map(32, 1, &c.with_budget(YieldBudget::new(0, None)), &Ok)
            .unwrap_err()
            .code,
        ErrorCode::ResourceBudgetExceeded
    );
    let cancelled = e
        .par_map(32, 1, &c, &|i| {
            if i == 1 {
                c.cancel();
            }
            Ok(i)
        })
        .unwrap_err();
    assert_eq!(cancelled.code, ErrorCode::Cancelled);
    assert_eq!(
        e.par_level_sweep(&[], &c, &|_| Ok(())).unwrap_err().code,
        ErrorCode::Cancelled
    );
}
#[test]
fn explicit_errors_budget_and_cancellation_on_both_backends() {
    failures(&SerialExecutor);
    failures(&RayonExecutor::new(4).unwrap());
}

#[test]
fn rayon_stops_ranges_above_a_failure_and_reports_the_lowest_error() {
    use std::sync::atomic::AtomicUsize;
    let pool = RayonExecutor::new(8).unwrap();
    let executed = AtomicUsize::new(0);
    let len = 4000;
    let err = pool
        .par_map(len, 1, &CancelToken::default(), &|i| {
            executed.fetch_add(1, Ordering::Relaxed);
            if i == 0 || i == len - 1 {
                return Err(DeepTimeError::executor_failure(i.to_string()));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            Ok(i)
        })
        .unwrap_err();
    // Same error a serial run reports, never the internal "superseded" one.
    assert_eq!(err.message, "0");
    // Without early exit every one of the 4000 one-millisecond items runs.
    let ran = executed.load(Ordering::Relaxed);
    assert!(
        ran < len / 2,
        "{ran} items ran after the first range failed"
    );
}
