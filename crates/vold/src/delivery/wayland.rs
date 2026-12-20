//! Wayland data-control clipboard adapter (`ext-data-control-v1` > `zwlr_data_control_v1`)
//! and deterministic `MockClipboardAdapter` for race/ownership testing.
use super::classify::{SECRET_CLIPBOARD_MIME, SECRET_CLIPBOARD_VALUE};
use super::typing::{
    display_is_available, find_in_path, verify_x11_window_class, xdotool_paste_args,
    xdotool_route_active,
};
use super::{
    ClipboardAdapter, ClipboardOffer, ClipboardPayload, ClipboardSnapshot, DeliveryError,
    DirectTyper, PasteShortcut, PasteTarget, SourceOwnership, SystemDirectTyper,
};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::process::Command;
use vold_contract::DataControlProtocol;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
    ext_data_control_source_v1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
    zwlr_data_control_source_v1,
};

const TEXT_MIMES: &[&str] = &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];

/// Probe advertised Wayland data-control protocols on `$WAYLAND_DISPLAY` in preference order.
pub fn probe_data_control_protocols() -> Result<Vec<DataControlProtocol>, DeliveryError> {
    let conn = Connection::connect_to_env().map_err(|_| DeliveryError::ProtocolUnavailable)?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = ProbeState::default();
    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| DeliveryError::Io(e.to_string()))?;
    let mut protocols = Vec::new();
    if state.has_ext {
        protocols.push(DataControlProtocol::ExtDataControlV1);
    }
    if state.has_wlr {
        protocols.push(DataControlProtocol::ZwlrDataControlV1);
    }
    Ok(protocols)
}

#[derive(Default)]
struct ProbeState {
    has_ext: bool,
    has_wlr: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            if interface == "ext_data_control_manager_v1" {
                state.has_ext = true;
            } else if interface == "zwlr_data_control_manager_v1" {
                state.has_wlr = true;
            }
        }
    }
}

fn create_pipe() -> Result<(File, OwnedFd), DeliveryError> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a valid 2-element output array for `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(DeliveryError::Io("pipe2 failed".into()));
    }
    // SAFETY: `pipe2` succeeded so both fds are freshly owned.
    let read_file = unsafe { File::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_file, write_fd))
}

fn write_all_and_close(fd: OwnedFd, bytes: &[u8]) {
    // SAFETY: `fd` is uniquely owned and converted directly into `File`.
    let mut file = unsafe { File::from_raw_fd(fd.into_raw_fd()) };
    let _ = file.write_all(bytes);
}

fn spawn_paste_command(shortcut: PasteShortcut) -> Result<std::process::Child, DeliveryError> {
    let backend = SystemDirectTyper::detect_from_path().backend();
    let child = match (backend, shortcut) {
        (Some(super::DirectTypeBackend::Wtype), PasteShortcut::CtrlV) => Command::new("wtype")
            .args(["-M", "ctrl", "-k", "v", "-m", "ctrl", "-s", "50"])
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
        (Some(super::DirectTypeBackend::Wtype), PasteShortcut::CtrlShiftV) => Command::new("wtype")
            .args([
                "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl", "-s", "50",
            ])
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
        (Some(super::DirectTypeBackend::Ydotool), PasteShortcut::CtrlV) => Command::new("ydotool")
            .args(["key", "29:1", "47:1", "47:0", "29:0"])
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
        (Some(super::DirectTypeBackend::Ydotool), PasteShortcut::CtrlShiftV) => {
            Command::new("ydotool")
                .args(["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"])
                .spawn()
                .map_err(|e| DeliveryError::Io(e.kind().to_string()))?
        }
        (Some(super::DirectTypeBackend::Xdotool), shortcut) => Command::new("xdotool")
            .args(xdotool_paste_args(shortcut))
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
        (None, _) => return Err(DeliveryError::BackendUnavailable),
    };
    Ok(child)
}

fn spawn_paste_command_for_target(
    shortcut: PasteShortcut,
    target: &PasteTarget,
) -> Result<std::process::Child, DeliveryError> {
    if xdotool_route_active(target, find_in_path("xdotool"), display_is_available()) {
        verify_x11_window_class(target.app_id.as_deref())?;
        return Command::new("xdotool")
            .args(xdotool_paste_args(shortcut))
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()));
    }
    spawn_paste_command(shortcut)
}

enum ProtocolDevice {
    Ext {
        manager: ext_data_control_manager_v1::ExtDataControlManagerV1,
        device: ext_data_control_device_v1::ExtDataControlDeviceV1,
    },
    Wlr {
        manager: zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        device: zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    },
}

enum ActiveOffer {
    Ext(ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}

enum OwnedSource {
    Ext(ext_data_control_source_v1::ExtDataControlSourceV1),
    Wlr(zwlr_data_control_source_v1::ZwlrDataControlSourceV1),
}

impl OwnedSource {
    fn destroy(self) {
        match self {
            Self::Ext(src) => src.destroy(),
            Self::Wlr(src) => src.destroy(),
        }
    }
}

struct WaylandState {
    seat: Option<wl_seat::WlSeat>,
    ext_manager: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
    wlr_manager: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    offer_mimes: HashMap<ObjectId, Vec<String>>,
    current_offer: Option<ActiveOffer>,
    source_payloads: HashMap<u64, HashMap<String, Vec<u8>>>,
    cancelled_sources: HashSet<u64>,
    active_source_id: Option<u64>,
    active_source: Option<OwnedSource>,
}

impl WaylandState {
    fn new() -> Self {
        Self {
            seat: None,
            ext_manager: None,
            wlr_manager: None,
            offer_mimes: HashMap::new(),
            current_offer: None,
            source_payloads: HashMap::new(),
            cancelled_sources: HashSet::new(),
            active_source_id: None,
            active_source: None,
        }
    }

    fn current_mimes(&self) -> Vec<String> {
        let Some(offer) = &self.current_offer else {
            return Vec::new();
        };
        let id = match offer {
            ActiveOffer::Ext(o) => o.id(),
            ActiveOffer::Wlr(o) => o.id(),
        };
        self.offer_mimes.get(&id).cloned().unwrap_or_default()
    }

    fn handle_send(&self, source_id: u64, mime_type: &str, fd: OwnedFd) {
        if let Some(payloads) = self.source_payloads.get(&source_id) {
            if let Some(bytes) = payloads.get(mime_type) {
                write_all_and_close(fd, bytes);
                return;
            }
        }
        drop(fd);
    }

    fn handle_cancelled(&mut self, source_id: u64) {
        self.cancelled_sources.insert(source_id);
        self.source_payloads.remove(&source_id);
        if self.active_source_id == Some(source_id) {
            self.active_source_id = None;
            if let Some(src) = self.active_source.take() {
                src.destroy();
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(1), qh, ()));
                }
                "ext_data_control_manager_v1" if state.ext_manager.is_none() => {
                    state.ext_manager = Some(
                        registry
                            .bind::<ext_data_control_manager_v1::ExtDataControlManagerV1, _, _>(
                                name,
                                version.min(1),
                                qh,
                                (),
                            ),
                    );
                }
                "zwlr_data_control_manager_v1" if state.wlr_manager.is_none() => {
                    state.wlr_manager = Some(
                        registry
                            .bind::<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, _, _>(
                                name,
                                version.min(2),
                                qh,
                                (),
                            ),
                    );
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_data_control_manager_v1::ExtDataControlManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ext_data_control_manager_v1::ExtDataControlManagerV1,
        _event: ext_data_control_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        _event: zwlr_data_control_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_data_control_device_v1::ExtDataControlDeviceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ext_data_control_device_v1::ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.offer_mimes.entry(id.id()).or_default();
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                state.current_offer = id.map(ActiveOffer::Ext);
            }
            _ => {}
        }
    }

    fn event_created_child(
        _opcode: u16,
        qhandle: &QueueHandle<Self>,
    ) -> std::sync::Arc<dyn wayland_client::backend::ObjectData> {
        qhandle.make_data::<ext_data_control_offer_v1::ExtDataControlOfferV1, _>(())
    }
}

impl Dispatch<zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.offer_mimes.entry(id.id()).or_default();
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                state.current_offer = id.map(ActiveOffer::Wlr);
            }
            _ => {}
        }
    }

    fn event_created_child(
        _opcode: u16,
        qhandle: &QueueHandle<Self>,
    ) -> std::sync::Arc<dyn wayland_client::backend::ObjectData> {
        qhandle.make_data::<zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, _>(())
    }
}

impl Dispatch<ext_data_control_offer_v1::ExtDataControlOfferV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ext_data_control_offer_v1::ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state
                .offer_mimes
                .entry(proxy.id())
                .or_default()
                .push(mime_type);
        }
    }
}

impl Dispatch<zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            state
                .offer_mimes
                .entry(proxy.id())
                .or_default()
                .push(mime_type);
        }
    }
}

impl Dispatch<ext_data_control_source_v1::ExtDataControlSourceV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ext_data_control_source_v1::ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        source_id: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.handle_send(*source_id, &mime_type, fd);
            }
            ext_data_control_source_v1::Event::Cancelled => {
                state.handle_cancelled(*source_id);
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_data_control_source_v1::ZwlrDataControlSourceV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        source_id: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.handle_send(*source_id, &mime_type, fd);
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                state.handle_cancelled(*source_id);
            }
            _ => {}
        }
    }
}

/// Real Wayland clipboard adapter preferring `ext-data-control-v1` over `zwlr_data_control_v1`.
pub struct WaylandClipboardAdapter {
    protocol: DataControlProtocol,
    device: ProtocolDevice,
    queue: EventQueue<WaylandState>,
    state: WaylandState,
    next_source_id: u64,
}

impl WaylandClipboardAdapter {
    pub fn connect() -> Result<Self, DeliveryError> {
        let conn = Connection::connect_to_env().map_err(|_| DeliveryError::ProtocolUnavailable)?;
        let display = conn.display();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = WaylandState::new();
        let _registry = display.get_registry(&qh, ());
        queue
            .roundtrip(&mut state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;

        let seat = state
            .seat
            .clone()
            .ok_or(DeliveryError::ProtocolUnavailable)?;

        let (protocol, device) = if let Some(manager) = state.ext_manager.clone() {
            let dev = manager.get_data_device(&seat, &qh, ());
            (
                DataControlProtocol::ExtDataControlV1,
                ProtocolDevice::Ext {
                    manager,
                    device: dev,
                },
            )
        } else if let Some(manager) = state.wlr_manager.clone() {
            let dev = manager.get_data_device(&seat, &qh, ());
            (
                DataControlProtocol::ZwlrDataControlV1,
                ProtocolDevice::Wlr {
                    manager,
                    device: dev,
                },
            )
        } else {
            return Err(DeliveryError::ProtocolUnavailable);
        };

        queue
            .roundtrip(&mut state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;

        Ok(Self {
            protocol,
            device,
            queue,
            state,
            next_source_id: 1,
        })
    }

    pub fn dispatch_pending(&mut self) -> Result<(), DeliveryError> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        Ok(())
    }

    /// Flush outgoing requests and dispatch any immediately readable compositor events
    /// (such as `Event::Send` or `Event::Cancelled`) without blocking the daemon loop.
    pub fn pump_nonblocking(&mut self) -> Result<(), DeliveryError> {
        if let Err(err) = self.queue.flush() {
            let is_would_block = matches!(
                err,
                wayland_client::backend::WaylandError::Io(ref io_err)
                    if io_err.kind() == std::io::ErrorKind::WouldBlock
            );
            if !is_would_block {
                return Err(DeliveryError::Io(err.to_string()));
            }
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        if let Some(guard) = self.queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid single-element `pollfd` struct.
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) };
            if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
                if let Err(err) = guard.read() {
                    let is_would_block = matches!(
                        err,
                        wayland_client::backend::WaylandError::Io(ref io_err)
                            if io_err.kind() == std::io::ErrorKind::WouldBlock
                    );
                    if !is_would_block {
                        return Err(DeliveryError::Io(err.to_string()));
                    }
                }
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|e| DeliveryError::Io(e.to_string()))?;
            } else {
                drop(guard);
            }
        }
        Ok(())
    }

    fn publish_map(&mut self, payloads: HashMap<String, Vec<u8>>) -> Result<u64, DeliveryError> {
        let source_id = self.next_source_id;
        self.next_source_id = self.next_source_id.saturating_add(1);
        let qh = self.queue.handle();

        let owned = match &self.device {
            ProtocolDevice::Ext { manager, device } => {
                let source = manager.create_data_source(&qh, source_id);
                for mime in payloads.keys() {
                    source.offer(mime.clone());
                }
                device.set_selection(Some(&source));
                OwnedSource::Ext(source)
            }
            ProtocolDevice::Wlr { manager, device } => {
                let source = manager.create_data_source(&qh, source_id);
                for mime in payloads.keys() {
                    source.offer(mime.clone());
                }
                device.set_selection(Some(&source));
                OwnedSource::Wlr(source)
            }
        };

        self.state.source_payloads.insert(source_id, payloads);
        self.state.active_source_id = Some(source_id);
        self.state.active_source = Some(owned);
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        Ok(source_id)
    }
}

impl ClipboardAdapter for WaylandClipboardAdapter {
    fn protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        let mut mimes = self.state.current_mimes();
        if mimes.is_empty() {
            if let Some(src_id) = self.state.active_source_id {
                if !self.state.cancelled_sources.contains(&src_id) {
                    if let Some(owned) = self.state.source_payloads.get(&src_id) {
                        mimes = owned.keys().cloned().collect();
                    }
                }
            }
        }
        Ok(ClipboardOffer { mimes })
    }

    fn snapshot_restorable(
        &mut self,
        restorable_mimes: &[String],
        max_bytes: usize,
    ) -> Result<ClipboardSnapshot, DeliveryError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;

        // Fast path: if we currently own the active clipboard source (e.g. right after
        // `COMMAND_COPIED` or recovery publish), read directly from memory to avoid a
        // single-threaded self-pipe deadlock in `offer.receive()`.
        if let Some(src_id) = self.state.active_source_id {
            if !self.state.cancelled_sources.contains(&src_id) {
                if let Some(owned_map) = self.state.source_payloads.get(&src_id) {
                    let mut payloads = Vec::new();
                    let mut total_bytes = 0usize;
                    for mime in restorable_mimes {
                        if let Some(bytes) = owned_map.get(mime) {
                            total_bytes = total_bytes.saturating_add(bytes.len());
                            if total_bytes > max_bytes {
                                return Err(DeliveryError::OfferTooLarge);
                            }
                            payloads.push(ClipboardPayload {
                                mime: mime.clone(),
                                bytes: bytes.clone(),
                            });
                        }
                    }
                    return Ok(ClipboardSnapshot {
                        payloads,
                        total_bytes,
                    });
                }
            }
        }

        let offered = self.state.current_mimes();
        let target_mimes: Vec<String> = offered
            .into_iter()
            .filter(|m| restorable_mimes.iter().any(|r| r == m))
            .collect();
        let mut payloads = Vec::new();
        let mut total_bytes = 0usize;

        for mime in target_mimes {
            let (mut read_file, write_fd) = create_pipe()?;
            // Set O_NONBLOCK so a slow/hung clipboard peer can never wedge `vold`.
            let raw_fd = read_file.as_raw_fd();
            // SAFETY: `raw_fd` is a valid owned pipe fd.
            let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
            if flags >= 0 {
                let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
            }
            match &self.state.current_offer {
                Some(ActiveOffer::Ext(o)) => o.receive(mime.clone(), write_fd.as_fd()),
                Some(ActiveOffer::Wlr(o)) => o.receive(mime.clone(), write_fd.as_fd()),
                None => continue,
            }
            drop(write_fd);
            let _ = self.queue.flush();
            let remaining = max_bytes.saturating_sub(total_bytes);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            loop {
                let _ = self.pump_nonblocking();
                match read_file.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if buf.len().saturating_add(n) > remaining {
                            return Err(DeliveryError::OfferTooLarge);
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return Err(DeliveryError::Io("clipboard read timed out".into()));
                        }
                        let mut pfd = libc::pollfd {
                            fd: raw_fd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        // SAFETY: `pfd` points to a valid single-element `pollfd`.
                        let _ = unsafe { libc::poll(&mut pfd, 1, 20) };
                    }
                    Err(e) => return Err(DeliveryError::Io(e.kind().to_string())),
                }
            }
            total_bytes = total_bytes.saturating_add(buf.len());
            payloads.push(ClipboardPayload { mime, bytes: buf });
        }

        Ok(ClipboardSnapshot {
            payloads,
            total_bytes,
        })
    }

    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
        let mut map = HashMap::new();
        for mime in TEXT_MIMES {
            map.insert((*mime).to_string(), text.as_bytes().to_vec());
        }
        map.insert(
            SECRET_CLIPBOARD_MIME.to_string(),
            SECRET_CLIPBOARD_VALUE.to_vec(),
        );
        self.publish_map(map)
    }

    fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
        let mut map = HashMap::new();
        for mime in TEXT_MIMES {
            map.insert((*mime).to_string(), text.as_bytes().to_vec());
        }
        let _ = self.publish_map(map)?;
        Ok(())
    }

    fn ownership(&self, source_id: u64) -> SourceOwnership {
        if self.state.active_source_id == Some(source_id)
            && !self.state.cancelled_sources.contains(&source_id)
        {
            SourceOwnership::Owned
        } else {
            SourceOwnership::Cancelled
        }
    }

    fn sync(&mut self) -> Result<(), DeliveryError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        Ok(())
    }

    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &ClipboardSnapshot,
    ) -> Result<(), DeliveryError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        if self.ownership(source_id) != SourceOwnership::Owned {
            return Err(DeliveryError::OwnershipLost);
        }
        if snapshot.payloads.is_empty() {
            return self.clear_if_owned(source_id);
        }
        let mut map = HashMap::new();
        for payload in &snapshot.payloads {
            map.insert(payload.mime.clone(), payload.bytes.clone());
        }
        let _ = self.publish_map(map)?;
        Ok(())
    }

    fn clear_if_owned(&mut self, source_id: u64) -> Result<(), DeliveryError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        if self.ownership(source_id) != SourceOwnership::Owned {
            return Err(DeliveryError::OwnershipLost);
        }
        match &self.device {
            ProtocolDevice::Ext { device, .. } => device.set_selection(None),
            ProtocolDevice::Wlr { device, .. } => device.set_selection(None),
        }
        self.state.active_source_id = None;
        if let Some(src) = self.state.active_source.take() {
            src.destroy();
        }
        self.state.source_payloads.remove(&source_id);
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| DeliveryError::Io(e.to_string()))?;
        Ok(())
    }

    fn emit_paste(&mut self, shortcut: PasteShortcut) -> Result<(), DeliveryError> {
        self.emit_paste_for_target(shortcut, &PasteTarget::default())
    }

    fn emit_paste_for_target(
        &mut self,
        shortcut: PasteShortcut,
        target: &PasteTarget,
    ) -> Result<(), DeliveryError> {
        let mut child = spawn_paste_command_for_target(shortcut, target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let status = loop {
            let _ = self.pump_nonblocking();
            if let Some(status) = child
                .try_wait()
                .map_err(|e| DeliveryError::Io(e.kind().to_string()))?
            {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(DeliveryError::Io("paste command timed out".into()));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let _ = self.pump_nonblocking();
        if !status.success() {
            return Err(DeliveryError::Io("paste command exited non-zero".into()));
        }
        Ok(())
    }
}

/// Faithful in-memory Wayland data-control compositor peer for unit & integration tests.
pub struct MockClipboardAdapter {
    protocol: DataControlProtocol,
    next_source_id: u64,
    active_source_id: Option<u64>,
    cancelled_sources: HashSet<u64>,
    current_mimes: Vec<String>,
    current_payloads: HashMap<String, Vec<u8>>,
    pub pasted: Vec<PasteShortcut>,
    pub write_count: usize,
    pub clear_count: usize,
    pub inspect_count: usize,
    pub recovery_published: Vec<Vec<String>>,
    pub last_staged_mimes: Vec<String>,
}

impl MockClipboardAdapter {
    pub fn new(protocol: DataControlProtocol) -> Self {
        Self {
            protocol,
            next_source_id: 1,
            active_source_id: None,
            cancelled_sources: HashSet::new(),
            current_mimes: Vec::new(),
            current_payloads: HashMap::new(),
            pasted: Vec::new(),
            write_count: 0,
            clear_count: 0,
            inspect_count: 0,
            recovery_published: Vec::new(),
            last_staged_mimes: Vec::new(),
        }
    }

    /// Simulate an external client copying data. ALWAYS cancels our active source even if bytes match.
    pub fn simulate_external_copy(&mut self, payloads: Vec<ClipboardPayload>) {
        if let Some(prev) = self.active_source_id.take() {
            self.cancelled_sources.insert(prev);
        }
        self.current_mimes.clear();
        self.current_payloads.clear();
        for p in payloads {
            self.current_mimes.push(p.mime.clone());
            self.current_payloads.insert(p.mime, p.bytes);
        }
    }

    pub fn current_payload(&self, mime: &str) -> Option<&[u8]> {
        self.current_payloads.get(mime).map(Vec::as_slice)
    }

    pub fn current_mimes(&self) -> &[String] {
        &self.current_mimes
    }

    pub fn active_source_id(&self) -> Option<u64> {
        self.active_source_id
    }
}

impl ClipboardAdapter for MockClipboardAdapter {
    fn protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
        self.inspect_count += 1;
        Ok(ClipboardOffer {
            mimes: self.current_mimes.clone(),
        })
    }

    fn snapshot_restorable(
        &mut self,
        restorable_mimes: &[String],
        max_bytes: usize,
    ) -> Result<ClipboardSnapshot, DeliveryError> {
        let mut payloads = Vec::new();
        let mut total_bytes = 0usize;
        for mime in &self.current_mimes {
            if !restorable_mimes.iter().any(|r| r == mime) {
                continue;
            }
            if let Some(bytes) = self.current_payloads.get(mime) {
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > max_bytes {
                    return Err(DeliveryError::OfferTooLarge);
                }
                payloads.push(ClipboardPayload {
                    mime: mime.clone(),
                    bytes: bytes.clone(),
                });
            }
        }
        Ok(ClipboardSnapshot {
            payloads,
            total_bytes,
        })
    }

    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
        let source_id = self.next_source_id;
        self.next_source_id += 1;
        let mut mimes = Vec::new();
        let mut map = HashMap::new();
        for mime in TEXT_MIMES {
            mimes.push((*mime).to_string());
            map.insert((*mime).to_string(), text.as_bytes().to_vec());
        }
        mimes.push(SECRET_CLIPBOARD_MIME.to_string());
        map.insert(
            SECRET_CLIPBOARD_MIME.to_string(),
            SECRET_CLIPBOARD_VALUE.to_vec(),
        );
        self.active_source_id = Some(source_id);
        self.last_staged_mimes = mimes.clone();
        self.current_mimes = mimes;
        self.current_payloads = map;
        self.write_count += 1;
        Ok(source_id)
    }

    fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
        let source_id = self.next_source_id;
        self.next_source_id += 1;
        let mut mimes = Vec::new();
        let mut map = HashMap::new();
        for mime in TEXT_MIMES {
            mimes.push((*mime).to_string());
            map.insert((*mime).to_string(), text.as_bytes().to_vec());
        }
        self.active_source_id = Some(source_id);
        self.recovery_published.push(mimes.clone());
        self.current_mimes = mimes;
        self.current_payloads = map;
        self.write_count += 1;
        Ok(())
    }

    fn ownership(&self, source_id: u64) -> SourceOwnership {
        if self.active_source_id == Some(source_id) && !self.cancelled_sources.contains(&source_id)
        {
            SourceOwnership::Owned
        } else {
            SourceOwnership::Cancelled
        }
    }

    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &ClipboardSnapshot,
    ) -> Result<(), DeliveryError> {
        if self.ownership(source_id) != SourceOwnership::Owned {
            return Err(DeliveryError::OwnershipLost);
        }
        if snapshot.payloads.is_empty() {
            return self.clear_if_owned(source_id);
        }
        self.current_mimes.clear();
        self.current_payloads.clear();
        for p in &snapshot.payloads {
            self.current_mimes.push(p.mime.clone());
            self.current_payloads
                .insert(p.mime.clone(), p.bytes.clone());
        }
        self.write_count += 1;
        Ok(())
    }

    fn clear_if_owned(&mut self, source_id: u64) -> Result<(), DeliveryError> {
        if self.ownership(source_id) != SourceOwnership::Owned {
            return Err(DeliveryError::OwnershipLost);
        }
        self.current_mimes.clear();
        self.current_payloads.clear();
        self.active_source_id = None;
        self.clear_count += 1;
        Ok(())
    }

    fn emit_paste(&mut self, shortcut: PasteShortcut) -> Result<(), DeliveryError> {
        self.pasted.push(shortcut);
        Ok(())
    }
}
