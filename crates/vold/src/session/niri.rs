//! Direct JSON-over-UDS client for Niri (`$NIRI_SOCKET`) with event-driven session cache.
use super::{
    LayerSurfaceInfo, SessionCache, SessionSnapshot, SessionSource, SessionUpdate, WindowInfo,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vold_contract::LayerInteractivity;

#[derive(Clone, PartialEq, Eq)]
pub enum SessionError {
    Io(String),
    Protocol(String),
    Disconnected,
    MissingSocket,
}

impl fmt::Debug for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => f.debug_tuple("Io").field(msg).finish(),
            Self::Protocol(msg) => f.debug_tuple("Protocol").field(msg).finish(),
            Self::Disconnected => f.write_str("Disconnected"),
            Self::MissingSocket => f.write_str("MissingSocket"),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "session I/O error: {msg}"),
            Self::Protocol(msg) => write!(f, "session protocol error: {msg}"),
            Self::Disconnected => f.write_str("session disconnected"),
            Self::MissingSocket => f.write_str("niri socket path missing"),
        }
    }
}

impl std::error::Error for SessionError {}

#[derive(Clone, Debug)]
pub struct NiriClientConfig {
    pub socket_path: PathBuf,
    pub layer_poll_interval: Option<Duration>,
    pub popup_focus_identifiable: bool,
    pub read_timeout: Duration,
}

impl NiriClientConfig {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            layer_poll_interval: Some(Duration::from_millis(50)),
            popup_focus_identifiable: false,
            read_timeout: Duration::from_millis(250),
        }
    }
}

#[derive(Deserialize)]
struct NiriWorkspace {
    id: u64,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    is_focused: bool,
}

#[derive(Deserialize)]
struct NiriWindow {
    id: u64,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    workspace_id: Option<u64>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    is_focused: Option<bool>,
    #[serde(default)]
    pid: Option<i32>,
    #[serde(default)]
    is_xwayland: Option<bool>,
}

#[derive(Deserialize)]
struct NiriOutput {
    name: String,
}

#[derive(Deserialize)]
struct NiriLayer {
    namespace: String,
    output: String,
    #[serde(default)]
    keyboard_interactivity: Option<String>,
}

fn parse_interactivity(raw: Option<&str>) -> LayerInteractivity {
    match raw.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("exclusive") => LayerInteractivity::Exclusive,
        Some("ondemand") | Some("on_demand") => LayerInteractivity::OnDemand,
        _ => LayerInteractivity::None,
    }
}

fn to_layer_surface(layer: NiriLayer) -> LayerSurfaceInfo {
    LayerSurfaceInfo {
        namespace: layer.namespace,
        output: layer.output,
        interactivity: parse_interactivity(layer.keyboard_interactivity.as_deref()),
    }
}

/// Pure check for whether a process exe/argv0 basename identifies XWayland.
pub fn is_xwayland_basename(name: &str) -> bool {
    matches!(name, "xwayland-satellite" | "Xwayland")
}

fn proc_is_xwayland(pid: u32) -> bool {
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(name) = exe.file_name().and_then(|s| s.to_str()) {
            if is_xwayland_basename(name) {
                return true;
            }
        }
    }
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let arg0 = cmdline.split(|&b| b == 0).next().unwrap_or_default();
        if let Ok(arg0_str) = std::str::from_utf8(arg0) {
            if let Some(name) = Path::new(arg0_str).file_name().and_then(|s| s.to_str()) {
                if is_xwayland_basename(name) {
                    return true;
                }
            }
        }
    }
    false
}

fn to_window_info(win: NiriWindow, workspace_outputs: &HashMap<u64, String>) -> WindowInfo {
    let output = win.output.filter(|s| !s.is_empty()).or_else(|| {
        win.workspace_id
            .and_then(|ws| workspace_outputs.get(&ws).cloned())
    });
    let pid = win.pid.and_then(|p| u32::try_from(p).ok().filter(|&v| v > 0));
    let is_xwayland = win.is_xwayland == Some(true) || pid.is_some_and(proc_is_xwayland);
    WindowInfo {
        id: win.id,
        app_id: win.app_id,
        title: win.title,
        output,
        pid,
        is_xwayland,
    }
}

fn parse_ok_field(line: &str, key: &str) -> Result<Value, SessionError> {
    let parsed: Value = serde_json::from_str(line)
        .map_err(|_| SessionError::Protocol("invalid JSON reply".into()))?;
    if parsed.get("Err").is_some() {
        return Err(SessionError::Protocol(format!("niri rejected {key} query")));
    }
    let ok = parsed
        .get("Ok")
        .ok_or_else(|| SessionError::Protocol(format!("missing Ok envelope for {key}")))?;
    if ok.as_str() == Some("Handled") {
        return Ok(Value::String("Handled".into()));
    }
    ok.get(key)
        .cloned()
        .ok_or_else(|| SessionError::Protocol(format!("missing {key} payload in reply")))
}

pub struct NiriSessionClient {
    config: NiriClientConfig,
    cache: SessionCache,
    event_reader: Option<BufReader<UnixStream>>,
    event_line_buf: String,
    ipc_query_count: Arc<AtomicU64>,
    layer_events_seen: bool,
    last_layer_poll: Option<Instant>,
    pending_updates: Vec<SessionUpdate>,
}

impl NiriSessionClient {
    pub fn connect(config: NiriClientConfig) -> Result<Self, SessionError> {
        if config.socket_path.as_os_str().is_empty() {
            return Err(SessionError::MissingSocket);
        }
        let ipc_query_count = Arc::new(AtomicU64::new(0));
        let mut client = Self {
            cache: SessionCache::new(config.popup_focus_identifiable),
            config,
            event_reader: None,
            event_line_buf: String::new(),
            ipc_query_count,
            layer_events_seen: false,
            last_layer_poll: None,
            pending_updates: Vec::new(),
        };
        let socket_path = client.config.socket_path.clone();
        client.connect_and_hydrate(&socket_path)?;
        Ok(client)
    }

    pub fn ipc_query_count(&self) -> u64 {
        self.ipc_query_count.load(Ordering::Relaxed)
    }

    pub fn cache(&self) -> &SessionCache {
        &self.cache
    }

    pub fn layer_events_seen(&self) -> bool {
        self.layer_events_seen
    }

    pub fn active_output(&self) -> String {
        self.cache.active_output()
    }

    pub fn reattach(&mut self, new_socket: PathBuf) -> Result<SessionSnapshot, SessionError> {
        if new_socket.as_os_str().is_empty() {
            return Err(SessionError::MissingSocket);
        }
        self.config.socket_path = new_socket.clone();
        self.event_reader = None;
        self.event_line_buf.clear();
        self.pending_updates.clear();
        self.layer_events_seen = false;
        self.last_layer_poll = None;
        let snapshot = self.connect_and_hydrate(&new_socket)?;
        Ok(snapshot)
    }

    pub fn poll_layers_if_due(
        &mut self,
        now: Instant,
    ) -> Result<Option<SessionUpdate>, SessionError> {
        if !self.cache.is_connected() || self.layer_events_seen {
            return Ok(None);
        }
        let Some(interval) = self.config.layer_poll_interval else {
            return Ok(None);
        };
        if self
            .last_layer_poll
            .is_some_and(|last| now.duration_since(last) < interval)
        {
            return Ok(None);
        }
        self.last_layer_poll = Some(now);
        let socket = self.config.socket_path.clone();
        let layers = self.query_layers(&socket)?;
        if layers != self.cache.mapped_layers {
            let update = SessionUpdate::LayersChanged(layers);
            self.cache.apply_update(update.clone());
            Ok(Some(update))
        } else {
            Ok(None)
        }
    }

    fn connect_and_hydrate(&mut self, socket_path: &Path) -> Result<SessionSnapshot, SessionError> {
        let workspaces_val = self.send_query(socket_path, "Workspaces")?;
        let workspaces: Vec<NiriWorkspace> = serde_json::from_value(workspaces_val)
            .map_err(|_| SessionError::Protocol("invalid Workspaces payload".into()))?;
        let mut ws_outputs = HashMap::new();
        let mut ws_focused_output = String::new();
        for ws in workspaces {
            if let Some(out) = ws.output {
                if ws.is_focused && ws_focused_output.is_empty() {
                    ws_focused_output = out.clone();
                }
                ws_outputs.insert(ws.id, out);
            }
        }

        let windows_val = self.send_query(socket_path, "Windows")?;
        let raw_windows: Vec<NiriWindow> = serde_json::from_value(windows_val)
            .map_err(|_| SessionError::Protocol("invalid Windows payload".into()))?;
        let mut windows = Vec::with_capacity(raw_windows.len());
        let mut focused_from_list = None;
        for w in raw_windows {
            let is_focused = w.is_focused.unwrap_or(false);
            let info = to_window_info(w, &ws_outputs);
            if is_focused {
                focused_from_list = Some(info.clone());
            }
            windows.push(info);
        }

        let fw_val = self.send_query(socket_path, "FocusedWindow")?;
        let focused_window = if fw_val.is_null() {
            focused_from_list
        } else {
            let fw: NiriWindow = serde_json::from_value(fw_val)
                .map_err(|_| SessionError::Protocol("invalid FocusedWindow payload".into()))?;
            Some(to_window_info(fw, &ws_outputs))
        };

        let fo_val = self.send_query(socket_path, "FocusedOutput")?;
        let focused_output = if fo_val.is_null() {
            ws_focused_output
        } else {
            let fo: NiriOutput = serde_json::from_value(fo_val)
                .map_err(|_| SessionError::Protocol("invalid FocusedOutput payload".into()))?;
            fo.name
        };

        let mapped_layers = self.query_layers(socket_path)?;

        let snapshot = SessionSnapshot {
            focused_window,
            focused_output,
            mapped_layers,
            focused_layer: None,
            popup_focus_identifiable: self.config.popup_focus_identifiable,
        };

        self.cache.set_workspace_outputs(ws_outputs);
        self.cache
            .apply_update(SessionUpdate::Snapshot(snapshot.clone()));
        self.cache.set_windows(windows);
        self.last_layer_poll = Some(Instant::now());

        // Subscribe to EventStream on a dedicated socket.
        let mut stream =
            UnixStream::connect(socket_path).map_err(|e| SessionError::Io(e.kind().to_string()))?;
        stream
            .set_read_timeout(Some(self.config.read_timeout))
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        stream
            .set_write_timeout(Some(self.config.read_timeout))
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        writeln!(stream, "\"EventStream\"")
            .and_then(|_| stream.flush())
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;

        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        let n = reader
            .read_line(&mut ack)
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        if n == 0 {
            return Err(SessionError::Disconnected);
        }
        let _ = parse_ok_field(&ack, "EventStream")?;
        let _ = reader.get_ref().set_nonblocking(true);
        self.event_line_buf.clear();
        self.event_reader = Some(reader);

        Ok(snapshot)
    }

    fn query_windows(&self, socket_path: &Path) -> Result<Vec<WindowInfo>, SessionError> {
        let windows_val = self.send_query(socket_path, "Windows")?;
        let raw_windows: Vec<NiriWindow> = serde_json::from_value(windows_val)
            .map_err(|_| SessionError::Protocol("invalid Windows payload".into()))?;
        Ok(raw_windows
            .into_iter()
            .map(|w| to_window_info(w, &self.cache.workspace_outputs))
            .collect())
    }

    fn query_layers(&self, socket_path: &Path) -> Result<Vec<LayerSurfaceInfo>, SessionError> {
        let layers_val = self.send_query(socket_path, "Layers")?;
        let raw_layers: Vec<NiriLayer> = serde_json::from_value(layers_val)
            .map_err(|_| SessionError::Protocol("invalid Layers payload".into()))?;
        Ok(raw_layers.into_iter().map(to_layer_surface).collect())
    }

    fn send_query(&self, socket_path: &Path, request: &str) -> Result<Value, SessionError> {
        self.ipc_query_count.fetch_add(1, Ordering::Relaxed);
        let mut stream =
            UnixStream::connect(socket_path).map_err(|e| SessionError::Io(e.kind().to_string()))?;
        stream
            .set_read_timeout(Some(self.config.read_timeout))
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        stream
            .set_write_timeout(Some(self.config.read_timeout))
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        writeln!(stream, "\"{request}\"")
            .and_then(|_| stream.flush())
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|e| SessionError::Io(e.kind().to_string()))?;
        if bytes == 0 {
            return Err(SessionError::Disconnected);
        }
        parse_ok_field(&line, request)
    }

    fn parse_event_line(&mut self, line: &str) -> Result<Vec<SessionUpdate>, SessionError> {
        let event: Value = serde_json::from_str(line)
            .map_err(|_| SessionError::Protocol("invalid event JSON".into()))?;
        let Some(obj) = event.as_object() else {
            return Ok(Vec::new());
        };
        let mut updates = Vec::new();
        if let Some(ws_ev) = obj.get("WorkspacesChanged") {
            if let Some(arr) = ws_ev.get("workspaces") {
                if let Ok(workspaces) = serde_json::from_value::<Vec<NiriWorkspace>>(arr.clone()) {
                    let mut map = HashMap::new();
                    let mut focused_out = None;
                    for ws in workspaces {
                        if let Some(out) = ws.output {
                            if ws.is_focused {
                                focused_out = Some(out.clone());
                            }
                            map.insert(ws.id, out);
                        }
                    }
                    self.cache.set_workspace_outputs(map);
                    if let Some(out) = focused_out {
                        updates.push(SessionUpdate::OutputFocusChanged(out));
                    }
                }
            }
        }
        if let Some(act_ev) = obj.get("WorkspaceActivated") {
            if let Some(id) = act_ev.get("id").and_then(Value::as_u64) {
                let focused = act_ev
                    .get("focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if focused {
                    if let Some(out) = self.cache.workspace_output(id) {
                        updates.push(SessionUpdate::OutputFocusChanged(out.to_string()));
                    }
                }
            }
        }
        if let Some(wins_ev) = obj.get("WindowsChanged") {
            if let Some(arr) = wins_ev.get("windows") {
                if let Ok(raw_wins) = serde_json::from_value::<Vec<NiriWindow>>(arr.clone()) {
                    let ws_map = self.cache.workspace_outputs.clone();
                    let mut focused_id = None;
                    let windows: Vec<WindowInfo> = raw_wins
                        .into_iter()
                        .map(|w| {
                            if w.is_focused.unwrap_or(false) {
                                focused_id = Some(w.id);
                            }
                            to_window_info(w, &ws_map)
                        })
                        .collect();
                    updates.push(SessionUpdate::WindowsChanged(windows));
                    if focused_id.is_some() {
                        updates.push(SessionUpdate::WindowFocusChanged(focused_id));
                    }
                }
            }
        }
        if let Some(open_ev) = obj.get("WindowOpenedOrChanged") {
            if let Some(win_val) = open_ev.get("window") {
                let win: NiriWindow = serde_json::from_value(win_val.clone())
                    .map_err(|_| SessionError::Protocol("invalid WindowOpenedOrChanged".into()))?;
                let is_focused = win.is_focused;
                let info = to_window_info(win, &self.cache.workspace_outputs);
                let id = info.id;
                updates.push(SessionUpdate::WindowOpenedOrChanged(info));
                if is_focused == Some(true) {
                    updates.push(SessionUpdate::WindowFocusChanged(Some(id)));
                }
            }
        }
        if let Some(closed_ev) = obj.get("WindowClosed") {
            if let Some(id) = closed_ev.get("id").and_then(Value::as_u64) {
                updates.push(SessionUpdate::WindowClosed(id));
            }
        }
        if let Some(focus_ev) = obj.get("WindowFocusChanged") {
            let id = focus_ev.get("id").and_then(Value::as_u64);
            if let Some(win_id) = id {
                if !self.cache.has_window(win_id) {
                    let socket = self.config.socket_path.clone();
                    if let Ok(windows) = self.query_windows(&socket) {
                        updates.push(SessionUpdate::WindowsChanged(windows));
                    }
                }
            }
            updates.push(SessionUpdate::WindowFocusChanged(id));
        }
        if let Some(layers_ev) = obj.get("LayersChanged") {
            if let Some(arr) = layers_ev.get("layers") {
                let raw_layers: Vec<NiriLayer> = serde_json::from_value(arr.clone())
                    .map_err(|_| SessionError::Protocol("invalid LayersChanged".into()))?;
                self.layer_events_seen = true;
                updates.push(SessionUpdate::LayersChanged(
                    raw_layers.into_iter().map(to_layer_surface).collect(),
                ));
            }
        }
        if let Some(fl_ev) = obj.get("FocusedLayerChanged") {
            self.layer_events_seen = true;
            let layer = fl_ev
                .get("layer")
                .filter(|v| !v.is_null())
                .map(|v| {
                    serde_json::from_value::<NiriLayer>(v.clone())
                        .map(to_layer_surface)
                        .map_err(|_| SessionError::Protocol("invalid FocusedLayerChanged".into()))
                })
                .transpose()?;
            updates.push(SessionUpdate::FocusedLayerChanged(layer));
        }
        Ok(updates)
    }
}

impl SessionSource for NiriSessionClient {
    type Error = SessionError;

    fn snapshot(&self) -> Result<SessionSnapshot, Self::Error> {
        Ok(self.cache.snapshot())
    }

    fn next_update(&mut self) -> Result<Option<SessionUpdate>, Self::Error> {
        if !self.pending_updates.is_empty() {
            let update = self.pending_updates.remove(0);
            self.cache.apply_update(update.clone());
            return Ok(Some(update));
        }
        let Some(reader) = self.event_reader.as_mut() else {
            return Ok(None);
        };
        match reader.read_line(&mut self.event_line_buf) {
            Ok(0) => {
                self.event_reader = None;
                self.event_line_buf.clear();
                self.cache.apply_update(SessionUpdate::SessionDisconnected);
                Ok(Some(SessionUpdate::SessionDisconnected))
            }
            Ok(_) => {
                if !self.event_line_buf.ends_with('\n') {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.event_line_buf);
                let mut updates = self.parse_event_line(&line)?;
                if updates.is_empty() {
                    Ok(None)
                } else {
                    let first = updates.remove(0);
                    self.pending_updates = updates;
                    self.cache.apply_update(first.clone());
                    Ok(Some(first))
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(None),
            Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => {
                self.event_reader = None;
                self.event_line_buf.clear();
                self.cache.apply_update(SessionUpdate::SessionDisconnected);
                Ok(Some(SessionUpdate::SessionDisconnected))
            }
            Err(e) => Err(SessionError::Io(e.kind().to_string())),
        }
    }
}
