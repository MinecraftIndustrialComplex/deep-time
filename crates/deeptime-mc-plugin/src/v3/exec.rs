// SPDX-License-Identifier: MPL-2.0
use deeptime_model::{DeepTimeError, DeepTimeResult};
use deeptime_runtime::{CancelToken, Executor};
use mic_native_rt::{self as rt, Pool};

#[derive(Clone, Copy, Debug)]
pub struct MicNativeExecutor {
    pub pool: Pool,
}

fn submit_all<T>(
    jobs: impl IntoIterator<Item = T>,
    submit: impl FnMut(T) -> rt::Result<()>,
) -> rt::Result<()> {
    jobs.into_iter().try_for_each(submit)
}

fn finish_scope(result: rt::Result<rt::Result<()>>) -> DeepTimeResult<()> {
    result
        .map_err(|e| DeepTimeError::executor_failure(format!("host scope failed: {e}")))?
        .map_err(|e| DeepTimeError::executor_failure(format!("host refused scoped job: {e}")))
}

impl MicNativeExecutor {
    pub fn should_yield(&self) -> DeepTimeResult<bool> {
        rt::governor::over_budget(self.pool)
            .map(|budget| budget.any())
            .map_err(|e| DeepTimeError::executor_failure(format!("governor query failed: {e}")))
    }
}

impl Executor for MicNativeExecutor {
    fn par_map<T: Send>(
        &self,
        len: usize,
        min_chunk: usize,
        cancel: &CancelToken,
        f: &(dyn Fn(usize) -> DeepTimeResult<T> + Sync),
    ) -> DeepTimeResult<Vec<T>> {
        cancel.check()?;
        if min_chunk == 0 {
            return Err(DeepTimeError::invalid_config("min_chunk must be positive"));
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut chunks: Vec<Option<DeepTimeResult<Vec<T>>>> =
            (0..len.div_ceil(min_chunk)).map(|_| None).collect();
        finish_scope(rt::scope(self.pool, |scope| {
            submit_all(chunks.iter_mut().enumerate(), |(index, slot)| {
                scope.spawn(move || {
                    let start = index * min_chunk;
                    *slot = Some(
                        (start..start.saturating_add(min_chunk).min(len))
                            .map(|i| {
                                cancel.check()?;
                                f(i)
                            })
                            .collect(),
                    );
                })
            })
        }))?;
        let mut output = Vec::with_capacity(len);
        for chunk in chunks {
            output.extend(chunk.ok_or_else(|| {
                DeepTimeError::executor_failure("host returned before a job completed")
            })??);
        }
        cancel.check()?;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deeptime_model::ErrorCode;

    #[test]
    fn refused_spawn_after_one_submission() {
        let mut calls = Vec::new();
        let inner = submit_all(0..4, |i| {
            calls.push(i);
            if i == 1 {
                Err(rt::Error::INTERNAL)
            } else {
                Ok(())
            }
        });
        assert_eq!(
            finish_scope(Ok(inner)).unwrap_err().code,
            ErrorCode::ExecutorFailure
        );
        assert_eq!(calls, [0, 1]);
    }

    #[test]
    fn rejected_scope_never_executes_on_caller() {
        // No host is attached to this test process, so the actual scope fails to open.
        let result = MicNativeExecutor {
            pool: Pool::Foreground,
        }
        .par_map(3, 1, &CancelToken::default(), &|_| -> DeepTimeResult<()> {
            panic!("serial fallback")
        });
        assert_eq!(result.unwrap_err().code, ErrorCode::ExecutorFailure);
    }
}
