//! 服务可用性熔断。一次逻辑审查共用一个许可，解析错误不代表服务不可用。
//! 冷却结束只放一个探测。取消会释放探测资格，过期请求不能影响新一轮状态。
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) const THRESHOLD: u32 = 3;
const COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    epoch: u64,
    failures: u32,
    until: Option<Instant>,
    probing: bool,
}

#[derive(Default)]
pub(super) struct Breaker(Mutex<State>);

pub(super) struct Permit<'a> {
    breaker: &'a Breaker,
    epoch: u64,
    probing: bool,
}

impl Breaker {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn reset(&self) {
        let mut state = self.state();
        *state = State {
            epoch: state.epoch.wrapping_add(1),
            ..State::default()
        };
    }

    pub(super) fn snapshot(&self) -> (u32, u64) {
        let state = self.state();
        let remaining = state
            .until
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or_default();
        (state.failures, remaining.as_millis().div_ceil(1000) as u64)
    }

    pub(super) fn is_open(&self) -> bool {
        let state = self.state();
        state.probing || state.until.is_some_and(|t| t > Instant::now())
    }

    pub(super) fn admit(&self) -> Option<Permit<'_>> {
        let mut state = self.state();
        if state.probing || state.until.is_some_and(|t| t > Instant::now()) {
            return None;
        }
        state.probing = state.until.is_some();
        Some(Permit {
            breaker: self,
            epoch: state.epoch,
            probing: state.probing,
        })
    }
}

impl Permit<'_> {
    /// 半开探测持有的许可仍允许自身重试。其他调用触发熔断时，旧许可立即失效。
    pub(super) fn is_current(&self) -> bool {
        self.breaker.state().epoch == self.epoch
    }

    /// 正常响应、字段不完整、认证拒绝等都证明服务可达。只对服务故障累加计数。
    pub(super) fn finish(self, available: bool) {
        let mut state = self.breaker.state();
        if state.epoch != self.epoch {
            return;
        }
        if available {
            state.failures = 0;
            state.until = None;
        } else {
            state.failures = (state.failures + 1).min(THRESHOLD);
            if state.failures == THRESHOLD {
                state.epoch = state.epoch.wrapping_add(1);
                state.until = Some(Instant::now() + COOLDOWN);
            }
        }
        state.probing = false;
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if self.probing {
            let mut state = self.breaker.state();
            if self.epoch == state.epoch {
                state.probing = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_has_one_cancellable_probe_and_ignores_late_completions() {
        let breaker = Breaker::default();
        let late = breaker.admit().unwrap();
        for _ in 0..THRESHOLD {
            breaker.admit().unwrap().finish(false);
        }
        assert!(!late.is_current());
        late.finish(true);
        assert!(breaker.admit().is_none());
        assert_eq!(breaker.snapshot().0, THRESHOLD);
        assert!(breaker.snapshot().1 > 0);
        breaker.state().until = Some(Instant::now());
        let probe = breaker.admit().unwrap();
        assert!(probe.is_current());
        assert!(breaker.admit().is_none());
        drop(probe);
        breaker.admit().unwrap().finish(false);
        assert!(breaker.is_open());
        breaker.state().until = Some(Instant::now());
        breaker.admit().unwrap().finish(true);
        assert_eq!(breaker.snapshot(), (0, 0));
    }

    #[test]
    fn reset_invalidates_in_flight_results() {
        let breaker = Breaker::default();
        let old = breaker.admit().unwrap();
        breaker.reset();
        old.finish(false);
        assert_eq!(breaker.snapshot(), (0, 0));
    }
}
