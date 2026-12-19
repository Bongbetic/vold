//! Niri session-cache and PTT input contracts (`REQ-CTX-01/02`, `REQ-PRV-04`, `REQ-OPS-02/05`).
use vold_contract::LayerInteractivity;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub output: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerSurfaceInfo {
    pub namespace: String,
    pub output: String,
    pub interactivity: LayerInteractivity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub focused_window: Option<WindowInfo>,
    pub focused_output: String,
    pub mapped_layers: Vec<LayerSurfaceInfo>,
    pub focused_layer: Option<LayerSurfaceInfo>,
    pub popup_focus_identifiable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionUpdate {
    Snapshot(SessionSnapshot),
    WindowFocusChanged(Option<u64>),
    WindowOpenedOrChanged(WindowInfo),
    WindowClosed(u64),
    LayersChanged(Vec<LayerSurfaceInfo>),
    FocusedLayerChanged(Option<LayerSurfaceInfo>),
    OutputFocusChanged(String),
    SessionDisconnected,
    SessionReattached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttEvent {
    Pressed,
    Released,
    DeviceMissing,
    DeviceRecovered,
    DeviceDisconnected,
    WakeFromSuspend,
}

pub trait SessionSource {
    type Error;
    fn snapshot(&self) -> Result<SessionSnapshot, Self::Error>;
    fn next_update(&mut self) -> Result<Option<SessionUpdate>, Self::Error>;
}

pub trait PttInputSource {
    type Error;
    fn next_event(&mut self) -> Result<Option<PttEvent>, Self::Error>;
}
