use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureEvent {
    MicUnavailable,
    DeviceDisconnected,
    Warning,
    AutoSubmit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    Started,
    Disconnected,
}
#[derive(Clone, Copy, Debug)]
enum State {
    Idle,
    Starting(Instant),
    Recording { since: Instant, warned: bool },
}

pub struct CaptureSession {
    state: State,
    limit: Duration,
}
impl CaptureSession {
    pub fn new(limit: Duration) -> Self {
        assert!(!limit.is_zero());
        Self {
            state: State::Idle,
            limit,
        }
    }
    pub fn begin(&mut self, now: Instant, source_exists: bool) -> Result<(), CaptureEvent> {
        assert!(matches!(self.state, State::Idle));
        if !source_exists {
            return Err(CaptureEvent::MicUnavailable);
        }
        self.state = State::Starting(now);
        Ok(())
    }
    pub fn device(&mut self, event: DeviceEvent, now: Instant) -> Option<CaptureEvent> {
        if matches!(self.state, State::Starting(_)) {
            if let Some(e) = self.tick(now) {
                return Some(e);
            }
        }
        match (self.state, event) {
            (State::Starting(_), DeviceEvent::Started) => {
                self.state = State::Recording {
                    since: now,
                    warned: false,
                };
                None
            }
            (State::Starting(_), DeviceEvent::Disconnected) => {
                self.state = State::Idle;
                Some(CaptureEvent::MicUnavailable)
            }
            (State::Recording { .. }, DeviceEvent::Disconnected) => {
                self.state = State::Idle;
                Some(CaptureEvent::DeviceDisconnected)
            }
            _ => None,
        }
    }
    pub fn tick(&mut self, now: Instant) -> Option<CaptureEvent> {
        match self.state {
            State::Starting(since)
                if now.saturating_duration_since(since) >= Duration::from_millis(500) =>
            {
                self.state = State::Idle;
                Some(CaptureEvent::MicUnavailable)
            }
            State::Recording { since, warned } => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed >= self.limit {
                    self.state = State::Idle;
                    return Some(CaptureEvent::AutoSubmit);
                }
                let warning_at = self
                    .limit
                    .saturating_sub(Duration::from_secs(15))
                    .max(Duration::from_secs(1));
                if !warned && elapsed >= warning_at {
                    self.state = State::Recording {
                        since,
                        warned: true,
                    };
                    return Some(CaptureEvent::Warning);
                }
                None
            }
            _ => None,
        }
    }
    pub fn cancel(&mut self) {
        self.state = State::Idle;
    }
}
