//! Pending restore scheduling and `REQ-INJ-05` pre-paste action execution.
use super::{
    ClipboardAdapter, ClipboardSnapshot, DeliveryError, PasteShortcut, PasteTarget, SourceOwnership,
};
use std::time::{Duration, Instant};
use vold_contract::{ClipboardAction, PrePasteDecision};

pub const DEFAULT_RESTORE_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Debug)]
struct PendingRestore {
    source_id: u64,
    snapshot: ClipboardSnapshot,
    deadline: Instant,
}

/// Manages asynchronous non-blocking clipboard restoration after paste dispatch (`REQ-INJ-02/04`).
#[derive(Default)]
pub struct PendingRestoreManager {
    pending: Option<PendingRestore>,
}

impl PendingRestoreManager {
    pub fn new() -> Self {
        Self { pending: None }
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn schedule(
        &mut self,
        source_id: u64,
        snapshot: ClipboardSnapshot,
        now: Instant,
        delay: Duration,
    ) {
        self.pending = Some(PendingRestore {
            source_id,
            snapshot,
            deadline: now + delay,
        });
    }

    /// Non-blocking cancel when a new PTT, toggle, or `command --draft` starts inside the restore window.
    pub fn cancel_nonblocking(&mut self) -> bool {
        self.pending.take().is_some()
    }

    /// Restore once `now >= deadline`. Ownership loss is treated as a clean no-op preserving user copy.
    pub fn poll_due<A: ClipboardAdapter>(
        &mut self,
        now: Instant,
        adapter: &mut A,
    ) -> Result<bool, DeliveryError> {
        let is_due = self.pending.as_ref().is_some_and(|p| now >= p.deadline);
        if !is_due {
            return Ok(false);
        }
        self.flush_now(adapter)
    }

    /// Synchronously flush pending restore (used by `command --from-clipboard` before reading clipboard).
    pub fn flush_now<A: ClipboardAdapter>(
        &mut self,
        adapter: &mut A,
    ) -> Result<bool, DeliveryError> {
        let Some(pending) = self.pending.take() else {
            return Ok(false);
        };
        match adapter.restore(pending.source_id, &pending.snapshot) {
            Ok(()) => Ok(true),
            Err(DeliveryError::OwnershipLost) => Ok(false),
            Err(err) => Err(err),
        }
    }
}

/// Execute a validated Pre-Paste Gate decision (`REQ-INJ-05`) with strict ownership checks.
#[allow(clippy::too_many_arguments)]
pub fn execute_pre_paste_action<A: ClipboardAdapter>(
    adapter: &mut A,
    decision: PrePasteDecision,
    source_id: u64,
    snapshot: &ClipboardSnapshot,
    recovery_text: &str,
    shortcut: PasteShortcut,
    pending_restore: &mut PendingRestoreManager,
    now: Instant,
    restore_delay: Duration,
) -> Result<(), DeliveryError> {
    execute_pre_paste_action_for_target(
        adapter,
        decision,
        source_id,
        snapshot,
        recovery_text,
        shortcut,
        &PasteTarget::default(),
        pending_restore,
        now,
        restore_delay,
    )
}

/// Target-aware Pre-Paste Gate action execution (`REQ-INJ-04/05`).
/// If emitting the paste keystroke fails, the owned clipboard source is immediately restored/cleared.
#[allow(clippy::too_many_arguments)]
pub fn execute_pre_paste_action_for_target<A: ClipboardAdapter>(
    adapter: &mut A,
    decision: PrePasteDecision,
    source_id: u64,
    snapshot: &ClipboardSnapshot,
    recovery_text: &str,
    shortcut: PasteShortcut,
    target: &PasteTarget,
    pending_restore: &mut PendingRestoreManager,
    now: Instant,
    restore_delay: Duration,
) -> Result<(), DeliveryError> {
    match decision.action {
        ClipboardAction::None => Ok(()),
        ClipboardAction::RestorePrevious => match adapter.restore(source_id, snapshot) {
            Ok(()) | Err(DeliveryError::OwnershipLost) => Ok(()),
            Err(err) => Err(err),
        },
        ClipboardAction::ClearOrRestorePrevious => {
            let res = if snapshot.payloads.is_empty() {
                adapter.clear_if_owned(source_id)
            } else {
                adapter.restore(source_id, snapshot)
            };
            match res {
                Ok(()) | Err(DeliveryError::OwnershipLost) => Ok(()),
                Err(err) => Err(err),
            }
        }
        ClipboardAction::RepublishRecovery => {
            if adapter.ownership(source_id) != SourceOwnership::Owned {
                return Ok(());
            }
            adapter.publish_recovery(recovery_text)
        }
        ClipboardAction::EmitPasteAndPendingRestore => {
            if decision.emit_paste_keystroke {
                if let Err(err) = adapter.emit_paste_for_target(shortcut, target) {
                    let _ = if snapshot.payloads.is_empty() {
                        adapter.clear_if_owned(source_id)
                    } else {
                        adapter.restore(source_id, snapshot)
                    };
                    return Err(err);
                }
            }
            pending_restore.schedule(source_id, snapshot.clone(), now, restore_delay);
            Ok(())
        }
    }
}
