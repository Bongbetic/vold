//! Daemon-side segment partial queue (T5, decision D5).
//!
//! Display-only: `PartialRequest` carries segment PCM for transcription
//! into live text; results live in `PartialText`, a distinct type that
//! cannot be passed to cleanup/Teach/history/delivery APIs. The queue is
//! bounded (<=2 pending, drop-oldest), single-utterance keyed, and
//! preempted by the final request via `cancel_pending`.

use std::collections::VecDeque;

pub const MAX_PENDING_PARTIALS: usize = 2;

/// Segment PCM awaiting display-only transcription. Never a `PcmLease`:
/// the final path owns its lease and is unaffected by this queue.
#[derive(Clone, Debug)]
pub struct PartialRequest {
    pub utterance_id: u64,
    pub segment_id: u32,
    pub pcm: Vec<u8>,
}

/// Display-only partial result. Deliberately not convertible into any
/// cleanup/Teach/delivery input type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialText(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    DroppedOldest,
    SkippedCold,
    Stale,
}

#[derive(Default)]
pub struct PartialQueue {
    pending: VecDeque<PartialRequest>,
    active_utterance: Option<u64>,
    worker_warm: bool,
    dropped: u64,
    skipped_cold: u64,
}

impl PartialQueue {
    pub fn new(worker_warm: bool) -> Self {
        Self {
            pending: VecDeque::new(),
            active_utterance: None,
            worker_warm,
            dropped: 0,
            skipped_cold: 0,
        }
    }

    pub fn set_worker_warm(&mut self, warm: bool) {
        self.worker_warm = warm;
    }

    pub fn begin_utterance(&mut self, utterance_id: u64) {
        self.pending.clear();
        self.active_utterance = Some(utterance_id);
    }

    /// Utterance ended / focus lost / sensitive latched / mode changed:
    /// `None` (or a different id) invalidates every pending partial.
    pub fn invalidate(&mut self, current_utterance: Option<u64>) {
        if self.active_utterance != current_utterance {
            self.pending.clear();
            self.active_utterance = current_utterance;
        }
    }

    pub fn enqueue(&mut self, request: PartialRequest) -> EnqueueOutcome {
        if !self.worker_warm {
            // Cold worker: never warm up for display alone (T5.4).
            self.skipped_cold = self.skipped_cold.saturating_add(1);
            return EnqueueOutcome::SkippedCold;
        }
        if self.active_utterance != Some(request.utterance_id) {
            return EnqueueOutcome::Stale;
        }
        if self.pending.len() >= MAX_PENDING_PARTIALS {
            self.pending.pop_front();
            self.dropped = self.dropped.saturating_add(1);
            self.pending.push_back(request);
            return EnqueueOutcome::DroppedOldest;
        }
        self.pending.push_back(request);
        EnqueueOutcome::Queued
    }

    /// Key-release: the final request preempts pending partials (D5).
    pub fn cancel_pending(&mut self, utterance_id: u64) -> usize {
        let before = self.pending.len();
        self.pending.retain(|r| r.utterance_id != utterance_id);
        before - self.pending.len()
    }

    pub fn take_next(&mut self) -> Option<PartialRequest> {
        self.pending.pop_front()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn skipped_cold(&self) -> u64 {
        self.skipped_cold
    }

    /// A result arriving after its utterance ended is stale.
    pub fn accepts(&self, utterance_id: u64) -> bool {
        self.worker_warm && self.active_utterance == Some(utterance_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(utterance_id: u64, segment_id: u32) -> PartialRequest {
        PartialRequest {
            utterance_id,
            segment_id,
            pcm: vec![0u8; 16],
        }
    }

    #[test]
    fn final_request_preempts_pending_partials() {
        let mut q = PartialQueue::new(true);
        q.begin_utterance(7);
        assert_eq!(q.enqueue(req(7, 0)), EnqueueOutcome::Queued);
        assert_eq!(q.enqueue(req(7, 1)), EnqueueOutcome::Queued);
        assert_eq!(q.cancel_pending(7), 2);
        assert!(q.is_empty());
    }

    #[test]
    fn partial_results_after_utterance_end_are_discarded() {
        let mut q = PartialQueue::new(true);
        q.begin_utterance(7);
        assert!(q.accepts(7));
        q.invalidate(None);
        assert!(!q.accepts(7));
        assert_eq!(q.enqueue(req(7, 0)), EnqueueOutcome::Stale);
    }

    #[test]
    fn partial_queue_overflow_drops_oldest_and_counts() {
        let mut q = PartialQueue::new(true);
        q.begin_utterance(7);
        assert_eq!(q.enqueue(req(7, 0)), EnqueueOutcome::Queued);
        assert_eq!(q.enqueue(req(7, 1)), EnqueueOutcome::Queued);
        assert_eq!(q.enqueue(req(7, 2)), EnqueueOutcome::DroppedOldest);
        assert_eq!(q.dropped(), 1);
        assert_eq!(q.len(), 2);
        assert_eq!(q.take_next().unwrap().segment_id, 1);
    }

    #[test]
    fn cold_worker_skips_partials_without_warmup() {
        let mut q = PartialQueue::new(false);
        q.begin_utterance(7);
        assert_eq!(q.enqueue(req(7, 0)), EnqueueOutcome::SkippedCold);
        assert!(q.is_empty());
        assert_eq!(q.skipped_cold(), 1);
    }
}
