use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Tracks unexpected exits for one child; reported CUDA errors are not exits.
#[derive(Default)]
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
