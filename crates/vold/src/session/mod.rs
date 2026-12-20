//! Niri session-cache and PTT input contracts (`REQ-CTX-01/02`, `REQ-PRV-04`, `REQ-OPS-02/05`).
pub mod niri;
pub mod ptt;

use std::collections::HashMap;
use vold_contract::LayerInteractivity;

pub use niri::{NiriClientConfig, NiriSessionClient, SessionError};
pub use ptt::{
    matches_ptt_device, EvdevPttSource, PttConfig, PttDeviceDescriptor, PttError, PttFilter,
    ReplayPttSource,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub output: Option<String>,
    pub pid: Option<u32>,
    pub is_xwayland: bool,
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
    WindowsChanged(Vec<WindowInfo>),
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

/// In-memory session cache maintained from Niri events with zero per-chunk IPC.
#[derive(Clone, Debug)]
pub struct SessionCache {
    windows: HashMap<u64, WindowInfo>,
    workspace_outputs: HashMap<u64, String>,
    focused_window_id: Option<u64>,
    focused_output: String,
    mapped_layers: Vec<LayerSurfaceInfo>,
    focused_layer: Option<LayerSurfaceInfo>,
    popup_focus_identifiable: bool,
    connected: bool,
}

impl SessionCache {
    pub fn new(popup_focus_identifiable: bool) -> Self {
        Self {
            windows: HashMap::new(),
            workspace_outputs: HashMap::new(),
            focused_window_id: None,
            focused_output: String::new(),
            mapped_layers: Vec::new(),
            focused_layer: None,
            popup_focus_identifiable,
            connected: false,
        }
    }

    pub fn from_snapshot(snapshot: SessionSnapshot) -> Self {
        let mut cache = Self::new(snapshot.popup_focus_identifiable);
        cache.apply_update(SessionUpdate::Snapshot(snapshot));
        cache
    }

    pub fn set_workspace_outputs(&mut self, map: HashMap<u64, String>) {
        self.workspace_outputs = map;
    }

    pub fn workspace_output(&self, workspace_id: u64) -> Option<&str> {
        self.workspace_outputs
            .get(&workspace_id)
            .map(String::as_str)
    }

    pub fn has_window(&self, id: u64) -> bool {
        self.windows.contains_key(&id)
    }

    pub fn set_windows(&mut self, windows: Vec<WindowInfo>) {
        self.windows.clear();
        for window in windows {
            self.windows.insert(window.id, window);
        }
    }

    pub fn apply_update(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::Snapshot(snapshot) => {
                self.windows.clear();
                self.focused_window_id = snapshot.focused_window.as_ref().map(|w| w.id);
                if let Some(window) = snapshot.focused_window {
                    self.windows.insert(window.id, window);
                }
                self.focused_output = snapshot.focused_output;
                self.mapped_layers = snapshot.mapped_layers;
                self.focused_layer = snapshot.focused_layer;
                self.popup_focus_identifiable = snapshot.popup_focus_identifiable;
                self.connected = true;
            }
            SessionUpdate::WindowsChanged(windows) => {
                self.set_windows(windows);
            }
            SessionUpdate::WindowFocusChanged(id) => {
                self.focused_window_id = id;
            }
            SessionUpdate::WindowOpenedOrChanged(window) => {
                self.windows.insert(window.id, window);
            }
            SessionUpdate::WindowClosed(id) => {
                self.windows.remove(&id);
                if self.focused_window_id == Some(id) {
                    self.focused_window_id = None;
                }
            }
            SessionUpdate::LayersChanged(layers) => {
                self.mapped_layers = layers;
            }
            SessionUpdate::FocusedLayerChanged(layer) => {
                self.focused_layer = layer;
            }
            SessionUpdate::OutputFocusChanged(output) => {
                self.focused_output = output;
            }
            SessionUpdate::SessionDisconnected => {
                self.connected = false;
            }
            SessionUpdate::SessionReattached => {
                self.connected = true;
            }
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let focused_window = self
            .focused_window_id
            .and_then(|id| self.windows.get(&id).cloned());
        SessionSnapshot {
            focused_window,
            focused_output: self.focused_output.clone(),
            mapped_layers: self.mapped_layers.clone(),
            focused_layer: self.focused_layer.clone(),
            popup_focus_identifiable: self.popup_focus_identifiable,
        }
    }

    /// SRS §6 output selection rule: focused window's output, else focused output.
    pub fn active_output(&self) -> String {
        if let Some(output) = self
            .focused_window_id
            .and_then(|id| self.windows.get(&id))
            .and_then(|w| w.output.as_deref())
            .filter(|out| !out.is_empty())
        {
            return output.to_string();
        }
        self.focused_output.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }
}
