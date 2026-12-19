//! Ownership-safe Wayland clipboard and direct-typing adapter contracts (`REQ-INJ-01–05`).
use vold_contract::DataControlProtocol;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardOffer {
    pub mimes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardPayload {
    pub mime: String,
    pub bytes: Vec<u8>,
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
