//! Direct JSON-over-UDS client for Niri (`$NIRI_SOCKET`) with event-driven session cache.
use super::{
    LayerSurfaceInfo, SessionCache, SessionSnapshot, SessionSource, SessionUpdate, WindowInfo,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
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

fn learning_layer_interactivity_known(layer: &NiriLayer) -> bool {
    matches!(
        layer.keyboard_interactivity.as_deref(),
        Some("None" | "Exclusive" | "OnDemand")
    )
}

fn reject_unknown_layers(layers: &[NiriLayer]) -> Result<(), SessionError> {
    if layers
        .iter()
        .any(|layer| !learning_layer_interactivity_known(layer))
    {
        return Err(SessionError::Protocol("unknown layer interactivity".into()));
    }
    Ok(())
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
    let pid = win
        .pid
        .and_then(|p| u32::try_from(p).ok().filter(|&v| v > 0));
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

fn quiet(stream: &UnixStream) -> bool {
    let mut p = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut p, 1, 0) == 0 }
}

fn peer(stream: &UnixStream) -> Option<(libc::pid_t, libc::uid_t, libc::gid_t)> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (rc == 0 && len as usize == std::mem::size_of::<libc::ucred>())
        .then_some((cred.pid, cred.uid, cred.gid))
}

fn ready(stream: &UnixStream, events: i16, deadline: Instant) -> bool {
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if left.is_zero() {
            return false;
        }
        let ms = left.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
        let mut p = libc::pollfd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut p, 1, ms) };
        if rc < 0 && std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
            continue;
        }
        return rc > 0
            && p.revents & events != 0
            && p.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) == 0
            && Instant::now() < deadline;
    }
}

fn connect_until(path: &Path, deadline: Instant) -> Option<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.is_empty() || bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
        return None;
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return None;
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    let len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;
    let rc = unsafe { libc::connect(fd, (&addr as *const libc::sockaddr_un).cast(), len) };
    if rc != 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINPROGRESS)
            || !ready(&stream, libc::POLLOUT, deadline)
        {
            return None;
        }
        if stream.take_error().ok().flatten().is_some() {
            return None;
        }
    }
    (Instant::now() < deadline).then_some(stream)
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

    /// Fail closed unless the event stream is quiet and a fresh query confirms the target.
    pub fn learning_focus_current(&self, expected: &WindowInfo, deadline: Instant) -> bool {
        let Some(events) = self.event_reader.as_ref() else {
            return false;
        };
        let snapshot = self.cache.snapshot();
        if !self.cache.is_connected()
            || snapshot.focused_window.as_ref() != Some(expected)
            || snapshot.focused_layer.is_some()
            || !self.pending_updates.is_empty()
            || !self.event_line_buf.is_empty()
            || !events.buffer().is_empty()
            || !quiet(events.get_ref())
        {
            return false;
        }
        let Some(value) = self.learning_query(events.get_ref(), "FocusedWindow", deadline) else {
            return false;
        };
        let Ok(window) = serde_json::from_value::<NiriWindow>(value) else {
            return false;
        };
        if window.is_focused != Some(true)
            || to_window_info(window, &self.cache.workspace_outputs) != *expected
        {
            return false;
        }
        let Some(value) = self.learning_query(events.get_ref(), "Layers", deadline) else {
            return false;
        };
        let Ok(layers) = serde_json::from_value::<Vec<NiriLayer>>(value) else {
            return false;
        };
        if layers
            .iter()
            .any(|layer| !learning_layer_interactivity_known(layer))
        {
            return false;
        }
        let layers: Vec<_> = layers.into_iter().map(to_layer_surface).collect();
        layers == snapshot.mapped_layers && quiet(events.get_ref()) && Instant::now() < deadline
    }

    fn learning_query(
        &self,
        events: &UnixStream,
        request: &str,
        deadline: Instant,
    ) -> Option<Value> {
        let Some(mut query) = connect_until(&self.config.socket_path, deadline) else {
            return None;
        };
        if peer(events) != peer(&query) || peer(&query).is_none() {
            return None;
        }
        let wire = format!("\"{request}\"\n");
        let wire = wire.as_bytes();
        let mut sent = 0;
        while sent < wire.len() {
            if !ready(&query, libc::POLLOUT, deadline) {
                return None;
            }
            match query.write(&wire[sent..]) {
                Ok(0) => return None,
                Ok(n) => sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
                Err(_) => return None,
            }
        }
        let mut bytes = Vec::new();
        loop {
            if !ready(&query, libc::POLLIN, deadline) {
                return None;
            }
            let mut buf = [0; 1024];
            match query.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
                Err(_) => return None,
            }
            if bytes.len() > 65536 {
                return None;
            }
            if bytes.contains(&b'\n') {
                break;
            }
        }
        if Instant::now() >= deadline || !quiet(events) {
            return None;
        }
        let line = std::str::from_utf8(&bytes).ok()?;
        parse_ok_field(line, request).ok()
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
        reject_unknown_layers(&raw_layers)?;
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
            {
                let arr = wins_ev.get("windows").ok_or_else(|| {
                    SessionError::Protocol("missing WindowsChanged windows".into())
                })?;
                {
                    let raw_wins = serde_json::from_value::<Vec<NiriWindow>>(arr.clone())
                        .map_err(|_| SessionError::Protocol("invalid WindowsChanged".into()))?;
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
                    updates.push(SessionUpdate::WindowFocusChanged(focused_id));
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
                if is_focused == Some(false)
                    && self.cache.snapshot().focused_window.as_ref().map(|w| w.id) == Some(id)
                {
                    updates.push(SessionUpdate::WindowFocusChanged(None));
                }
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
            let raw_id = focus_ev
                .get("id")
                .ok_or_else(|| SessionError::Protocol("missing focus id".into()))?;
            let id = if raw_id.is_null() {
                None
            } else {
                Some(
                    raw_id
                        .as_u64()
                        .ok_or_else(|| SessionError::Protocol("invalid focus id".into()))?,
                )
            };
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
            {
                let arr = layers_ev
                    .get("layers")
                    .ok_or_else(|| SessionError::Protocol("missing LayersChanged layers".into()))?;
                let raw_layers: Vec<NiriLayer> = serde_json::from_value(arr.clone())
                    .map_err(|_| SessionError::Protocol("invalid LayersChanged".into()))?;
                reject_unknown_layers(&raw_layers)?;
                self.layer_events_seen = true;
                updates.push(SessionUpdate::LayersChanged(
                    raw_layers.into_iter().map(to_layer_surface).collect(),
                ));
            }
        }
        if let Some(fl_ev) = obj.get("FocusedLayerChanged") {
            self.layer_events_seen = true;
            let layer = Some(fl_ev.get("layer").ok_or_else(|| {
                SessionError::Protocol("missing FocusedLayerChanged layer".into())
            })?)
            .filter(|v| !v.is_null())
            .map(|v| {
                let layer = serde_json::from_value::<NiriLayer>(v.clone())
                    .map_err(|_| SessionError::Protocol("invalid FocusedLayerChanged".into()))?;
                reject_unknown_layers(std::slice::from_ref(&layer))?;
                Ok::<_, SessionError>(to_layer_surface(layer))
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
        // Ignored events can precede queued focus loss. Bound the drain and
        // invalidate the session on overload instead of trusting stale focus.
        for _ in 0..256 {
            let Some(reader) = self.event_reader.as_mut() else {
                return Ok(None);
            };
            return match reader.read_line(&mut self.event_line_buf) {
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
                    let mut updates = match self.parse_event_line(&line) {
                        Ok(updates) => updates,
                        Err(error) => {
                            self.event_reader = None;
                            self.cache.apply_update(SessionUpdate::SessionDisconnected);
                            return Err(error);
                        }
                    };
                    if updates.is_empty() {
                        continue;
                    } else {
                        let first = updates.remove(0);
                        self.pending_updates = updates;
                        self.cache.apply_update(first.clone());
                        Ok(Some(first))
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    Ok(None)
                }
                Err(e)
                    if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) =>
                {
                    self.event_reader = None;
                    self.event_line_buf.clear();
                    self.cache.apply_update(SessionUpdate::SessionDisconnected);
                    Ok(Some(SessionUpdate::SessionDisconnected))
                }
                Err(e) => Err(SessionError::Io(e.kind().to_string())),
            };
        }
        Err(SessionError::Io("event queue overloaded".into()))
    }
}

#[cfg(test)]
mod learning_focus_tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn bounded_accept(listener: &UnixListener) -> UnixStream {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    return stream;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::yield_now()
                }
                Err(e) => panic!("fixture accept failed: {e}"),
            }
        }
    }

    #[test]
    fn learning_requires_known_layer_interactivity() {
        for (raw, expected) in [
            (None, false),
            (Some("None"), true),
            (Some("Exclusive"), true),
            (Some("OnDemand"), true),
            (Some("unknown"), false),
            (Some("none"), false),
        ] {
            let layer = NiriLayer {
                namespace: "test".into(),
                output: "test".into(),
                keyboard_interactivity: raw.map(str::to_string),
            };
            assert_eq!(learning_layer_interactivity_known(&layer), expected);
            assert_eq!(
                reject_unknown_layers(std::slice::from_ref(&layer)).is_ok(),
                expected
            );
        }
    }

    #[test]
    fn unknown_layers_fail_hydration_and_polling() {
        let path =
            std::env::temp_dir().join(format!("vold-layer-unknown-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            for reply in [
                r#"{"Ok":{"Workspaces":[]}}"#,
                r#"{"Ok":{"Windows":[]}}"#,
                r#"{"Ok":{"FocusedWindow":null}}"#,
                r#"{"Ok":{"FocusedOutput":null}}"#,
                r#"{"Ok":{"Layers":[{"namespace":"vold-overlay","output":"test"}]}}"#,
                r#"{"Ok":{"Layers":[{"namespace":"vold-overlay","output":"test","keyboard_interactivity":"unexpected"}]}}"#,
            ] {
                let mut stream = bounded_accept(&listener);
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                writeln!(stream, "{reply}").unwrap();
            }
        });
        assert!(NiriSessionClient::connect(NiriClientConfig::new(path.clone())).is_err());
        let mut cache = SessionCache::new(false);
        cache.apply_update(SessionUpdate::Snapshot(SessionSnapshot {
            focused_window: None,
            focused_output: "test".into(),
            mapped_layers: vec![],
            focused_layer: None,
            popup_focus_identifiable: false,
        }));
        let mut config = NiriClientConfig::new(path.clone());
        config.layer_poll_interval = Some(Duration::ZERO);
        let mut client = NiriSessionClient {
            config,
            cache,
            event_reader: None,
            event_line_buf: String::new(),
            ipc_query_count: Arc::new(AtomicU64::new(0)),
            layer_events_seen: false,
            last_layer_poll: None,
            pending_updates: vec![],
        };
        assert!(client.poll_layers_if_due(Instant::now()).is_err());
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_queued_focus_lock_disconnect_and_stalled_query() {
        let path = std::env::temp_dir().join(format!("vold-focus-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let (event, mut sender) = UnixStream::pair().unwrap();
        let expected = WindowInfo {
            id: 7,
            app_id: Some("editor".into()),
            title: Some("document".into()),
            output: None,
            pid: None,
            is_xwayland: false,
        };
        let mut cache = SessionCache::new(false);
        cache.apply_update(SessionUpdate::Snapshot(SessionSnapshot {
            focused_window: Some(expected.clone()),
            focused_output: String::new(),
            mapped_layers: vec![],
            focused_layer: None,
            popup_focus_identifiable: false,
        }));
        let mut client = NiriSessionClient {
            config: NiriClientConfig::new(path.clone()),
            cache,
            event_reader: Some(BufReader::new(event)),
            event_line_buf: String::new(),
            ipc_query_count: Arc::new(AtomicU64::new(0)),
            layer_events_seen: false,
            last_layer_poll: None,
            pending_updates: vec![],
        };
        for malformed in [
            r#"{"WindowsChanged":{}}"#,
            r#"{"WindowsChanged":{"windows":"bad"}}"#,
            r#"{"WindowFocusChanged":{}}"#,
            r#"{"WindowFocusChanged":{"id":"bad"}}"#,
            r#"{"LayersChanged":{}}"#,
            r#"{"LayersChanged":{"layers":[{}]}}"#,
            r#"{"LayersChanged":{"layers":[{"namespace":"vold-overlay","output":"test"}]}}"#,
            r#"{"LayersChanged":{"layers":[{"namespace":"other","output":"test","keyboard_interactivity":"unknown"}]}}"#,
            r#"{"FocusedLayerChanged":{"layer":{"namespace":"vold-overlay","output":"test"}}}"#,
            r#"{"FocusedLayerChanged":{}}"#,
            r#"{"FocusedLayerChanged":{"layer":{}}}"#,
        ] {
            assert!(client.parse_event_line(malformed).is_err(), "{malformed}");
        }
        for focused in [r#", "is_focused":false"#, ""] {
            let server = listener.try_clone().unwrap();
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                writeln!(stream, r#"{{"Ok":{{"FocusedWindow":{{"id":7,"app_id":"editor","title":"document"{focused}}}}}}}"#).unwrap();
                let mut byte = [0; 1];
                let _ = stream.read(&mut byte);
                server.set_nonblocking(true).unwrap();
                let deadline = Instant::now() + Duration::from_millis(150);
                while Instant::now() < deadline {
                    if let Ok((mut stream, _)) = server.accept() {
                        let mut request = String::new();
                        BufReader::new(stream.try_clone().unwrap())
                            .read_line(&mut request)
                            .unwrap();
                        writeln!(stream, r#"{{"Ok":{{"Layers":[]}}}}"#).unwrap();
                        let mut byte = [0; 1];
                        let _ = stream.read(&mut byte);
                        break;
                    }
                    std::thread::yield_now();
                }
            });
            assert!(!client
                .learning_focus_current(&expected, Instant::now() + Duration::from_millis(100)));
            worker.join().unwrap();
            listener.set_nonblocking(false).unwrap();
        }
        let success_listener = listener.try_clone().unwrap();
        let success = std::thread::spawn(move || {
            for reply in [
                r#"{"Ok":{"FocusedWindow":{"id":7,"app_id":"editor","title":"document","is_focused":true}}}"#,
                r#"{"Ok":{"Layers":[]}}"#,
            ] {
                let (mut stream, _) = success_listener.accept().unwrap();
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                writeln!(stream, "{reply}").unwrap();
                let mut byte = [0; 1];
                let _ = stream.read(&mut byte);
            }
        });
        assert!(client.learning_focus_current(&expected, Instant::now() + Duration::from_secs(1)));
        success.join().unwrap();
        let unknown_listener = listener.try_clone().unwrap();
        let unknown = std::thread::spawn(move || {
            for (query, reply) in [
                (
                    "FocusedWindow",
                    r#"{"Ok":{"FocusedWindow":{"id":7,"app_id":"editor","title":"document","is_focused":true}}}"#,
                ),
                (
                    "Layers",
                    r#"{"Ok":{"Layers":[{"namespace":"vold-overlay","output":"test"}]}}"#,
                ),
            ] {
                let mut stream = bounded_accept(&unknown_listener);
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                assert!(request.contains(query), "unexpected query: {request}");
                writeln!(stream, "{reply}").unwrap();
                let mut byte = [0; 1];
                assert_eq!(stream.read(&mut byte).unwrap(), 0);
            }
        });
        assert!(!client.learning_focus_current(&expected, Instant::now() + Duration::from_secs(1)));
        unknown.join().unwrap();
        listener.set_nonblocking(false).unwrap();
        for size in [65536usize, 65537] {
            let server = listener.try_clone().unwrap();
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                let base = r#"{"Ok":{"Layers":[]}}"#;
                let reply = format!("{}{}\n", base, " ".repeat(size - base.len() - 1));
                let _ = stream.write_all(reply.as_bytes());
                let mut byte = [0; 1];
                let _ = stream.read(&mut byte);
            });
            let result = client.learning_query(
                client.event_reader.as_ref().unwrap().get_ref(),
                "Layers",
                Instant::now() + Duration::from_secs(2),
            );
            worker.join().unwrap();
            assert_eq!(result.is_some(), size == 65536, "reply size {size}");
        }
        // Niri v26.04 switches keyboard focus to LockScreen on lock (src/niri.rs
        // lines 1139, 1262); IPC emits WindowFocusChanged with id None
        // (src/ipc/server.rs lines 709, 782). Unlock can restore the same ID.
        // https://github.com/YaLTeR/niri/blob/v26.04/src/niri.rs
        // https://github.com/YaLTeR/niri/blob/v26.04/src/ipc/server.rs
        sender
            .write_all(
                b"{\"WindowFocusChanged\":{\"id\":null}}\n{\"WindowFocusChanged\":{\"id\":7}}\n",
            )
            .unwrap();
        assert!(
            !client.learning_focus_current(&expected, Instant::now() + Duration::from_millis(50))
        );
        let update = client.next_update().unwrap().unwrap();
        assert_eq!(update, SessionUpdate::WindowFocusChanged(None));
        let update = client.next_update().unwrap().unwrap();
        assert_eq!(update, SessionUpdate::WindowFocusChanged(Some(7)));
        assert!(
            !client.learning_focus_current(&expected, Instant::now() + Duration::from_millis(50))
        );
        client
            .cache
            .apply_update(SessionUpdate::Snapshot(SessionSnapshot {
                focused_window: Some(expected.clone()),
                focused_output: String::new(),
                mapped_layers: vec![],
                focused_layer: None,
                popup_focus_identifiable: false,
            }));
        let worker = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        assert!(
            !client.learning_focus_current(&expected, Instant::now() + Duration::from_millis(20))
        );
        worker.join().unwrap();
        drop(sender);
        assert!(
            !client.learning_focus_current(&expected, Instant::now() + Duration::from_millis(20))
        );
        std::fs::remove_file(path).unwrap();
    }
}
