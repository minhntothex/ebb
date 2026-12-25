use super::{AppState, RefreshEvent, RefreshReason, WorkerState, unix_now_secs};
use crate::error::{AppError, Result};
use crate::model::QuotaSnapshot;
use crate::providers::agy_usage::AgySource;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

const PERIOD: u64 = 15 * 60;
#[cfg(test)]
mod tests;
pub(super) type UsageFetch = Box<dyn Fn(&dyn Fn() -> bool) -> Result<QuotaSnapshot> + Send>;

#[cfg(target_os = "macos")]
pub(super) fn source_fetcher(source: AgySource) -> Option<UsageFetch> {
    match source {
        AgySource::Statusline => None,
        AgySource::Usage => Some(Box::new(|cancel| {
            use crate::providers::agy_usage::cli;
            cli::fetch(&cli::resolve_binary(), cancel)
        })),
    }
}

#[derive(Debug)]
pub struct UsageResult {
    valid: Arc<AtomicBool>,
    result: Result<QuotaSnapshot>,
    completed_at: u64,
}

impl AppState {
    /// Check again after main queue dispatch. Only accepted successes can persist or alert.
    pub fn apply_usage(&mut self, event: UsageResult) -> Option<QuotaSnapshot> {
        if self.agy_source != AgySource::Usage
            || !self.config.show_agy
            || !event.valid.load(Ordering::Acquire)
        {
            return None;
        }
        match event.result {
            Ok(snapshot) => {
                if self
                    .agy
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.fetched_at > snapshot.fetched_at)
                {
                    return None;
                }
                self.agy.apply_success(snapshot.clone(), event.completed_at);
                Some(snapshot)
            }
            Err(err) => {
                self.agy.apply_failure(&err, event.completed_at);
                None
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Poll {
    // Wall time includes sleep. Wake notifies the condvar to recheck the deadline.
    next: u64,
    last_success: Option<u64>,
    failures: u32,
    blocked: bool,
    running: bool,
    valid: Arc<AtomicBool>,
}

impl Poll {
    pub(super) fn new() -> Self {
        Self {
            next: unix_now_secs() + PERIOD,
            ..Self::default()
        }
    }

    pub(super) fn request(&mut self, reason: RefreshReason) {
        if matches!(reason, RefreshReason::Manual | RefreshReason::Startup)
            && !self.running
            && self.failures == 0
        {
            self.next = 0;
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.valid.store(false, Ordering::Release);
        // A cancelled manual refresh must not force another call on a fresh wake.
        if self.next == 0
            && let Some(at) = self.last_success
        {
            self.next = at + PERIOD;
        }
    }

    fn begin(&mut self) -> Arc<AtomicBool> {
        self.invalidate();
        self.running = true;
        self.valid = Arc::new(AtomicBool::new(true));
        self.valid.clone()
    }

    fn finish(&mut self, result: &Result<QuotaSnapshot>, now: u64) {
        self.running = false;
        if !self.valid.load(Ordering::Acquire) {
            return;
        }
        match result {
            Ok(_) => {
                self.last_success = Some(now);
                self.failures = 0;
            }
            Err(AppError::Unauthenticated { .. } | AppError::AgyModelActivity) => {
                self.blocked = true
            }
            Err(_) => self.failures = (self.failures + 1).min(2),
        }
        self.next = now + (PERIOD << self.failures);
    }
}

pub(super) fn worker(
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    fetch: UsageFetch,
    notify: impl Fn(RefreshEvent),
) {
    let (lock, cv) = &*shared;
    loop {
        let valid = {
            let mut state = lock.lock().unwrap();
            loop {
                if state.shutdown {
                    return;
                }
                if state.sleeping || !state.config.show_agy || state.usage.as_ref().unwrap().blocked
                {
                    state = cv.wait(state).unwrap();
                    continue;
                }
                let poll = state.usage.as_mut().unwrap();
                let wait = poll.next.saturating_sub(unix_now_secs());
                if wait == 0 {
                    break poll.begin();
                }
                state = cv.wait_timeout(state, Duration::from_secs(wait)).unwrap().0;
            }
        };
        let result = fetch(&|| !valid.load(Ordering::Acquire));
        let completed_at = unix_now_secs();
        lock.lock()
            .unwrap()
            .usage
            .as_mut()
            .unwrap()
            .finish(&result, completed_at);
        if valid.load(Ordering::Acquire) {
            notify(RefreshEvent::AgyUsage(UsageResult {
                valid,
                result,
                completed_at,
            }));
        }
    }
}
