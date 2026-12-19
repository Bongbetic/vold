//! Ownership-safe Wayland clipboard and direct-typing adapter contracts (`REQ-INJ-01–05`).
pub mod classify;
pub mod controller;
pub mod typing;
pub mod wayland;

pub use classify::{
    classify_offer, has_text_mime, is_secret_offer, select_data_control_protocol,
    SECRET_CLIPBOARD_MIME, SECRET_CLIPBOARD_VALUE,
};
pub use controller::{execute_pre_paste_action, PendingRestoreManager, DEFAULT_RESTORE_DELAY};
pub use typing::{
    chunk_text, DirectTypeAbort, DirectTypeController, DirectTypeReport, SystemDirectTyper,
    DEFAULT_TYPE_CHUNK_DELAY, MAX_DIRECT_TYPE_CHUNK_CHARS,
};
use vold_contract::DataControlProtocol;
pub use wayland::{probe_data_control_protocols, MockClipboardAdapter, WaylandClipboardAdapter};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardOffer {
    pub mimes: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardPayload {
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for ClipboardPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Redact raw clipboard bytes (`R4`).
        f.debug_struct("ClipboardPayload")
            .field("mime", &self.mime)
            .field("len", &self.bytes.len())
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub payloads: Vec<ClipboardPayload>,
    pub total_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardClass {
    Restorable,
    Protected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOwnership {
    Owned,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteShortcut {
    CtrlV,
    CtrlShiftV,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectTypeBackend {
    Wtype,
    Ydotool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryError {
    ProtocolUnavailable,
    OfferTooLarge,
    OwnershipLost,
    BackendUnavailable,
    Cancelled,
    Io(String),
}

impl std::fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProtocolUnavailable => f.write_str("wayland data-control protocol unavailable"),
            Self::OfferTooLarge => f.write_str("clipboard offer exceeds snapshot byte limit"),
            Self::OwnershipLost => f.write_str("clipboard source ownership lost"),
            Self::BackendUnavailable => f.write_str("direct-typing backend unavailable"),
            Self::Cancelled => f.write_str("delivery cancelled"),
            Self::Io(msg) => write!(f, "delivery I/O error: {msg}"),
        }
    }
}

impl std::error::Error for DeliveryError {}

pub trait ClipboardAdapter {
    fn protocol(&self) -> DataControlProtocol;
    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError>;
    fn snapshot_restorable(
        &mut self,
        restorable_mimes: &[String],
        max_bytes: usize,
    ) -> Result<ClipboardSnapshot, DeliveryError>;
    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError>;
    fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError>;
    fn ownership(&self, source_id: u64) -> SourceOwnership;
    fn sync(&mut self) -> Result<(), DeliveryError> {
        Ok(())
    }
    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &ClipboardSnapshot,
    ) -> Result<(), DeliveryError>;
    fn clear_if_owned(&mut self, source_id: u64) -> Result<(), DeliveryError>;
    fn emit_paste(&mut self, shortcut: PasteShortcut) -> Result<(), DeliveryError>;
}

pub trait DirectTyper {
    fn backend(&self) -> Option<DirectTypeBackend>;
    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError>;
}
