use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Tracks unexpected exits for one child; reported CUDA errors are not exits.
#[derive(Default, Clone)]
pub struct CrashWindow {
    exits: VecDeque<Instant>,
    open: bool,
}
impl CrashWindow {
    pub fn record_exit(&mut self, now: Instant) -> bool {
        if self.open {
            return true;
        }
        while self
            .exits
            .front()
            .is_some_and(|time| now.saturating_duration_since(*time) >= Duration::from_secs(60))
        {
            self.exits.pop_front();
        }
        self.exits.push_back(now);
        if self.exits.len() >= 5 {
            self.open = true;
        }
        self.open
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn reset(&mut self) {
        self.exits.clear();
        self.open = false;
    }
}

/// Backoff and circuit state belongs to a single supervised worker.
#[derive(Default, Clone)]
pub struct WorkerRecovery {
    window: CrashWindow,
    failures: u32,
    retry: Option<Instant>,
}
impl WorkerRecovery {
    pub fn into_parts(self) -> (CrashWindow, u32, Option<Instant>) {
        (self.window, self.failures, self.retry)
    }
    pub fn record_crash(&mut self, now: Instant) {
        if self.window.record_exit(now) {
            self.retry = None;
        } else {
            self.defer(now);
        }
    }
    /// Delay another attempt without treating a configuration or health failure as a crash.
    pub fn defer(&mut self, now: Instant) {
        let seconds = (1u64 << self.failures.min(5)).min(30);
        self.failures = self.failures.saturating_add(1);
        self.retry = Some(now + Duration::from_secs(seconds));
    }
    pub fn may_start(&self, now: Instant) -> bool {
        !self.window.is_open() && self.retry.is_none_or(|retry| now >= retry)
    }
    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }
    pub fn reset(&mut self) {
        self.window.reset();
        self.failures = 0;
        self.retry = None;
    }
}
