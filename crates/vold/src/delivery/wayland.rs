//! Wayland data-control clipboard adapter (`ext-data-control-v1` > `zwlr_data_control_v1`)
//! and deterministic `MockClipboardAdapter` for race/ownership testing.
use super::classify::{SECRET_CLIPBOARD_MIME, SECRET_CLIPBOARD_VALUE};
use super::typing::{
    display_is_available, find_in_path, use_xdotool, verify_x11_window_class, xdotool_paste_args,
};
use super::{
    ClipboardAdapter, ClipboardOffer, ClipboardPayload, ClipboardSnapshot, DeliveryError,
    DirectTyper, PasteShortcut, PasteTarget, SourceOwnership, SystemDirectTyper,
};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
#[cfg(test)]
use std::os::fd::IntoRawFd;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::process::Command;
use vold_contract::DataControlProtocol;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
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
    sync_queue(
        &conn,
        &mut queue,
        &mut state,
        std::time::Instant::now() + std::time::Duration::from_millis(350),
    )?;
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

fn validate_primary_identity(
    state: &WaylandState,
    connection_id: u64,
    generation: u64,
) -> Result<(), DeliveryError> {
    if state.device_finished
        || state.primary_overflow
        || state.connection_id != connection_id
        || state.primary_generation != generation
    {
        return Err(DeliveryError::OwnershipLost);
    }
    Ok(())
}

fn read_primary_pipe<F: FnMut() -> Result<(), DeliveryError>>(
    read_file: &mut File,
    max_bytes: usize,
    deadline: std::time::Instant,
    mut validate: F,
) -> Result<Vec<u8>, DeliveryError> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(DeliveryError::Io("primary read timed out".into()));
        }
        validate()?;
        match read_file.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(n) => {
                if bytes.len().saturating_add(n) > max_bytes {
                    return Err(DeliveryError::OfferTooLarge);
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let millis = remaining.as_millis().min(10).max(1) as i32;
                let mut pfd = libc::pollfd {
                    fd: read_file.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let result = unsafe { libc::poll(&mut pfd, 1, millis) };
                if result < 0
                    && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    return Err(DeliveryError::Io("primary poll failed".into()));
                }
            }
            Err(e) => return Err(DeliveryError::Io(e.kind().to_string())),
        }
    }
}

#[cfg(test)]
fn write_all_and_close(fd: OwnedFd, bytes: &[u8]) {
    // SAFETY: `fd` is uniquely owned and converted directly into `File`.
    let mut file = unsafe { File::from_raw_fd(fd.into_raw_fd()) };
    let _ = file.write_all(bytes);
}

fn spawn_paste_command(shortcut: PasteShortcut) -> Result<std::process::Child, DeliveryError> {
    let backend = SystemDirectTyper::detect_from_path().backend();
    // wtype builds its virtual keymap from named keys. GTK can ignore a
    // v-only map. Explicitly release Control_L as well as the modifier mask
    // so the map includes Control without sending a second key press.
    let child = match (backend, shortcut) {
        (Some(super::DirectTypeBackend::Wtype), PasteShortcut::CtrlV) => Command::new("wtype")
            .args([
                "-M",
                "ctrl",
                "-k",
                "v",
                "-m",
                "ctrl",
                "-p",
                "Control_L",
                "-s",
                "50",
            ])
            .spawn()
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
        (Some(super::DirectTypeBackend::Wtype), PasteShortcut::CtrlShiftV) => Command::new("wtype")
            .args([
                "-M",
                "ctrl",
                "-M",
                "shift",
                "-k",
                "v",
                "-m",
                "shift",
                "-m",
                "ctrl",
                "-p",
                "Control_L",
                "-s",
                "50",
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
    if use_xdotool(target, find_in_path("xdotool"), display_is_available())? {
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

static NEXT_CONNECTION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct WaylandState {
    connection_id: u64,
    primary_generation: u64,
    primary_overflow: bool,
    device_finished: bool,
    primary_offer: Option<ActiveOffer>,
    seat: Option<wl_seat::WlSeat>,
    ext_manager: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
    wlr_manager: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    offer_mimes: HashMap<ObjectId, Vec<String>>,
    current_offer: Option<ActiveOffer>,
    source_payloads: HashMap<u64, HashMap<String, Vec<u8>>>,
    cancelled_sources: HashSet<u64>,
    transfers: std::sync::Mutex<HashMap<u64, std::sync::Weak<std::sync::atomic::AtomicBool>>>,
    transfer_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    active_source_id: Option<u64>,
    active_source: Option<OwnedSource>,
}

impl WaylandState {
    fn new() -> Self {
        Self {
            connection_id: NEXT_CONNECTION_ID
                .try_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |n| n.checked_add(1),
                )
                .expect("Wayland connection identities exhausted"),
            primary_generation: 0,
            primary_overflow: false,
            device_finished: false,
            primary_offer: None,
            seat: None,
            ext_manager: None,
            wlr_manager: None,
            offer_mimes: HashMap::new(),
            current_offer: None,
            source_payloads: HashMap::new(),
            cancelled_sources: HashSet::new(),
            transfers: std::sync::Mutex::new(HashMap::new()),
            transfer_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            active_source_id: None,
            active_source: None,
        }
    }

    fn finish_device(&mut self) {
        self.cancel_all_transfers();
        self.device_finished = true;
        self.primary_offer = None;
    }

    fn primary_metadata(&self) -> Result<super::PrimaryOffer, DeliveryError> {
        if self.device_finished || self.primary_overflow {
            return Err(DeliveryError::ProtocolUnavailable);
        }
        let mimes = self
            .primary_offer
            .as_ref()
            .map(|offer| {
                let id = match offer {
                    ActiveOffer::Ext(o) => o.id(),
                    ActiveOffer::Wlr(o) => o.id(),
                };
                self.offer_mimes.get(&id).cloned().unwrap_or_default()
            })
            .unwrap_or_default();
        Ok(super::PrimaryOffer {
            connection_id: self.connection_id,
            generation: self.primary_generation,
            mimes,
        })
    }

    fn set_primary_offer(&mut self, offer: Option<ActiveOffer>) {
        match self.primary_generation.checked_add(1) {
            Some(next) => self.primary_generation = next,
            None => self.primary_overflow = true,
        }
        self.primary_offer = offer;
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

    fn cancel_all_transfers(&self) {
        for token in self
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, token)| token)
        {
            if let Some(token) = token.upgrade() {
                token.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }

    fn cancel_transfers(&self, source_id: u64) {
        if let Some(token) = self
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&source_id)
        {
            if let Some(token) = token.upgrade() {
                token.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }

    fn handle_send(&self, source_id: u64, mime_type: &str, fd: OwnedFd) {
        use std::sync::atomic::Ordering;
        if self.device_finished {
            return;
        }
        let Some(bytes) = self
            .source_payloads
            .get(&source_id)
            .and_then(|p| p.get(mime_type))
        else {
            return;
        };
        if self
            .transfer_count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 8).then_some(n + 1)
            })
            .is_err()
        {
            return;
        }
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            self.transfer_count.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let token = {
            let mut transfers = self.transfers.lock().unwrap_or_else(|e| e.into_inner());
            transfers.retain(|_, token| token.strong_count() > 0);
            if let Some(token) = transfers.get(&source_id).and_then(|token| token.upgrade()) {
                token
            } else {
                let token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                transfers.insert(source_id, std::sync::Arc::downgrade(&token));
                token
            }
        };
        let count = self.transfer_count.clone();
        let bytes = bytes.clone();
        let spawn_count = self.transfer_count.clone();
        if std::thread::Builder::new()
            .name("vold-clipboard-send".into())
            .spawn(move || {
                struct CountGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                impl Drop for CountGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _guard = CountGuard(count);
                let mut file = File::from(fd);
                let mut offset = 0;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while offset < bytes.len()
                    && !token.load(Ordering::Acquire)
                    && std::time::Instant::now() < deadline
                {
                    match file.write(&bytes[offset..]) {
                        Ok(0) => break,
                        Ok(n) => offset += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            let mut pollfd = libc::pollfd {
                                fd: file.as_raw_fd(),
                                events: libc::POLLOUT,
                                revents: 0,
                            };
                            unsafe {
                                libc::poll(&mut pollfd, 1, 10);
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .is_err()
        {
            spawn_count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn handle_cancelled(&mut self, source_id: u64) {
        self.cancel_transfers(source_id);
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

impl Drop for WaylandState {
    fn drop(&mut self) {
        self.cancel_all_transfers();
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

impl Dispatch<wl_callback::WlCallback, std::sync::Arc<std::sync::atomic::AtomicBool>>
    for ProbeState
{
    fn event(
        _state: &mut Self,
        _proxy: &wl_callback::WlCallback,
        _event: wl_callback::Event,
        done: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        done.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn sync_queue<S>(
    conn: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    deadline: std::time::Instant,
) -> Result<(), DeliveryError>
where
    S: Dispatch<wl_callback::WlCallback, std::sync::Arc<std::sync::atomic::AtomicBool>> + 'static,
{
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    conn.display().sync(&queue.handle(), done.clone());
    loop {
        queue
            .dispatch_pending(state)
            .map_err(|_| DeliveryError::ProtocolUnavailable)?;
        if let Err(error) = queue.flush() {
            if !matches!(error,wayland_client::backend::WaylandError::Io(ref err) if err.kind()==std::io::ErrorKind::WouldBlock)
            {
                return Err(DeliveryError::ProtocolUnavailable);
            }
        }
        if done.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(DeliveryError::Io("Wayland sync timed out".into()));
        }
        if let Some(guard) = queue.prepare_read() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let millis = remaining.as_millis().clamp(1, 10) as i32;
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let result = unsafe { libc::poll(&mut pfd, 1, millis) };
            if result < 0
                && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
            {
                return Err(DeliveryError::Io("Wayland sync poll failed".into()));
            }
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(DeliveryError::ProtocolUnavailable);
            }
            if result > 0 && pfd.revents & libc::POLLIN != 0 {
                guard.read().map_err(|e| DeliveryError::Io(e.to_string()))?;
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, std::sync::Arc<std::sync::atomic::AtomicBool>>
    for WaylandState
{
    fn event(
        _state: &mut Self,
        _proxy: &wl_callback::WlCallback,
        _event: wl_callback::Event,
        done: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        done.store(true, std::sync::atomic::Ordering::Release);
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
            ext_data_control_device_v1::Event::Finished => state.finish_device(),
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.offer_mimes.entry(id.id()).or_default();
            }
            ext_data_control_device_v1::Event::PrimarySelection { id } => {
                state.set_primary_offer(id.map(ActiveOffer::Ext));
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
            zwlr_data_control_device_v1::Event::Finished => state.finish_device(),
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.offer_mimes.entry(id.id()).or_default();
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id } => {
                state.set_primary_offer(id.map(ActiveOffer::Wlr));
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
    connection: Connection,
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
        sync_queue(
            &conn,
            &mut queue,
            &mut state,
            std::time::Instant::now() + std::time::Duration::from_millis(350),
        )?;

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

        sync_queue(
            &conn,
            &mut queue,
            &mut state,
            std::time::Instant::now() + std::time::Duration::from_millis(350),
        )?;

        Ok(Self {
            protocol,
            connection: conn,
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
            if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err(DeliveryError::OwnershipLost);
            }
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
        if self.state.device_finished {
            return Err(DeliveryError::OwnershipLost);
        }
        Ok(())
    }

    fn sync_until(&mut self, deadline: std::time::Instant) -> Result<(), DeliveryError> {
        sync_queue(&self.connection, &mut self.queue, &mut self.state, deadline)?;
        if self.state.device_finished {
            return Err(DeliveryError::OwnershipLost);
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

        if let Some(previous) = self.state.active_source_id {
            self.state.cancel_transfers(previous);
        }
        self.state.source_payloads.insert(source_id, payloads);
        self.state.active_source_id = Some(source_id);
        self.state.active_source = Some(owned);
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
        Ok(source_id)
    }
}

impl ClipboardAdapter for WaylandClipboardAdapter {
    fn primary_offer(&mut self) -> Result<super::PrimaryOffer, DeliveryError> {
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(30))?;
        self.state.primary_metadata()
    }

    fn read_primary(
        &mut self,
        connection_id: u64,
        generation: u64,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<Vec<u8>, DeliveryError> {
        let deadline = std::time::Instant::now()
            .checked_add(timeout)
            .ok_or(DeliveryError::ProtocolUnavailable)?;
        self.sync_until(deadline)?;
        let metadata = self.state.primary_metadata()?;
        if metadata.connection_id != connection_id || metadata.generation != generation {
            return Err(DeliveryError::OwnershipLost);
        }
        let mime = TEXT_MIMES
            .iter()
            .find(|mime| metadata.mimes.iter().any(|m| m == **mime))
            .ok_or(DeliveryError::ProtocolUnavailable)?
            .to_string();
        let (mut read_file, write_fd) = create_pipe()?;
        let raw_fd = read_file.as_raw_fd();
        let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(DeliveryError::Io("pipe configuration failed".into()));
        }
        match self.state.primary_offer.as_ref() {
            Some(ActiveOffer::Ext(o)) => o.receive(mime, write_fd.as_fd()),
            Some(ActiveOffer::Wlr(o)) => o.receive(mime, write_fd.as_fd()),
            None => return Err(DeliveryError::ProtocolUnavailable),
        }
        drop(write_fd);
        let bytes = read_primary_pipe(&mut read_file, max_bytes, deadline, || {
            self.pump_nonblocking()?;
            validate_primary_identity(&self.state, connection_id, generation)
        })?;
        self.sync_until(deadline)?;
        let after = self.state.primary_metadata()?;
        if after.connection_id != connection_id || after.generation != generation {
            return Err(DeliveryError::OwnershipLost);
        }
        Ok(bytes)
    }

    fn protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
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
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;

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
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
        Ok(())
    }

    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &ClipboardSnapshot,
    ) -> Result<(), DeliveryError> {
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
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
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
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
        self.state.cancel_transfers(source_id);
        self.state.source_payloads.remove(&source_id);
        self.sync_until(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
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

#[cfg(test)]
mod primary_metadata_tests {
    use super::*;

    #[test]
    fn stalled_clipboard_send_does_not_block_primary_processing() {
        let (reader, writer) = create_pipe().unwrap();
        let capacity = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETPIPE_SZ) };
        assert!(capacity > 0 && capacity < 65_537);
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut state = WaylandState::new();
            state.source_payloads.insert(
                1,
                [("text/plain".to_string(), vec![b'x'; 65_537])]
                    .into_iter()
                    .collect(),
            );
            state.handle_send(1, "text/plain", writer);
            let _ = tx.send(());
        });
        let result = rx.recv_timeout(std::time::Duration::from_millis(150));
        drop(reader);
        worker.join().unwrap();
        assert!(result.is_ok(), "clipboard Send blocked primary processing");
    }

    #[test]
    fn stalled_send_during_primary_read_and_transfer_lifecycle() {
        let (stalled_reader, stalled_writer) = create_pipe().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (cancel_tx, cancel_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            use std::sync::atomic::Ordering;
            let mut state = WaylandState::new();
            state.source_payloads.insert(
                1,
                [("text/plain".to_string(), vec![b'x'; 65_537])]
                    .into_iter()
                    .collect(),
            );
            let (mut primary_reader, _primary_writer) = nonblocking_pipe();
            let mut writer = Some(stalled_writer);
            let start = std::time::Instant::now();
            let result = read_primary_pipe(
                &mut primary_reader,
                1024,
                start + std::time::Duration::from_millis(150),
                || {
                    if let Some(fd) = writer.take() {
                        state.handle_send(1, "text/plain", fd);
                    }
                    Ok(())
                },
            );
            let called = writer.is_none();
            let elapsed = start.elapsed();
            let _ = tx.send((result.is_err(), called, elapsed));
            if elapsed >= std::time::Duration::from_millis(200) {
                return;
            }
            state.handle_cancelled(1);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            while state.transfer_count.load(Ordering::Acquire) != 0
                && std::time::Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            let _ = cancel_tx.send(state.transfer_count.load(Ordering::Acquire) == 0);
            state.source_payloads.insert(
                2,
                [("text/plain".to_string(), vec![b'y'; 65_537])]
                    .into_iter()
                    .collect(),
            );
            let (mut reader, writer) = nonblocking_pipe();
            state.handle_send(2, "text/plain", writer);
            let bytes = read_primary_pipe(
                &mut reader,
                65_537,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
                || Ok(()),
            )
            .unwrap();
            assert_eq!(bytes, vec![b'y'; 65_537]);
        });
        let result = rx.recv_timeout(std::time::Duration::from_millis(200));
        let cancelled = if result.is_ok() {
            cancel_rx
                .recv_timeout(std::time::Duration::from_millis(1100))
                .ok()
        } else {
            None
        };
        drop(stalled_reader);
        worker.join().unwrap();
        assert_eq!(cancelled, Some(true));
        let (timed_out, called, elapsed) = result.expect("primary processing blocked");
        assert!(timed_out && called);
        assert!(elapsed < std::time::Duration::from_millis(200));
    }

    #[test]
    fn clipboard_transfers_are_capped_and_release_on_disconnect() {
        use std::sync::atomic::Ordering;
        let pipes: Vec<_> = (0..12).map(|_| create_pipe().unwrap()).collect();
        let (readers, writers): (Vec<_>, Vec<_>) = pipes.into_iter().unzip();
        let (tx, rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut state = WaylandState::new();
            state.source_payloads.insert(
                1,
                [("text/plain".to_string(), vec![b'x'; 65_537])]
                    .into_iter()
                    .collect(),
            );
            for writer in writers {
                state.handle_send(1, "text/plain", writer);
            }
            let count = state.transfer_count.load(Ordering::Acquire);
            let _ = tx.send((count, state.transfer_count.clone()));
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(2));
        });
        let count = rx.recv_timeout(std::time::Duration::from_millis(200));
        drop(readers);
        let (count, remaining) = count.unwrap();
        assert_eq!(count, 8);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while remaining.load(Ordering::Acquire) != 0 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        let done = remaining.load(Ordering::Acquire) == 0;
        let _ = release_tx.send(());
        worker.join().unwrap();
        assert!(done);
    }

    #[test]
    fn stalled_transfer_expires_and_finished_device_rejects_send() {
        use std::sync::atomic::Ordering;
        let (reader, writer) = create_pipe().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut state = WaylandState::new();
            state.source_payloads.insert(
                1,
                [("text/plain".to_string(), vec![b'x'; 65_537])]
                    .into_iter()
                    .collect(),
            );
            state.handle_send(1, "text/plain", writer);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while state.transfer_count.load(Ordering::Acquire) != 0
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let expired = state.transfer_count.load(Ordering::Acquire) == 0;
            state.finish_device();
            state.source_payloads.insert(
                1,
                [("text/plain".to_string(), b"ok".to_vec())]
                    .into_iter()
                    .collect(),
            );
            let (mut reader, writer) = create_pipe().unwrap();
            state.handle_send(1, "text/plain", writer);
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            let _ = tx.send(expired && bytes.is_empty());
        });
        let result = rx.recv_timeout(std::time::Duration::from_millis(3200));
        drop(reader);
        worker.join().unwrap();
        assert_eq!(result.unwrap(), true);
    }

    #[test]
    fn learning_example_is_opt_in_with_correct_binding() {
        let config = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config/reference.toml"
        ));
        let niri = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/void/niri/vold.kdl"
        ));
        assert!(config.contains("[learning]\nenabled = false"));
        assert!(niri.contains("// Super+Alt+T { spawn \"voldctl\" \"learn\"; }"));
    }

    #[test]
    fn primary_generation_is_independent_and_connection_ids_are_unique() {
        let mut first = WaylandState::new();
        let second = WaylandState::new();
        assert_ne!(first.connection_id, second.connection_id);
        assert_eq!(first.primary_generation, 0);
        first.set_primary_offer(None);
        assert_eq!(first.primary_generation, 1);
        assert!(first.current_offer.is_none());
        first.set_primary_offer(None);
        assert_eq!(first.primary_generation, 2);
    }

    #[test]
    fn default_adapter_primary_access_is_closed() {
        let mut mock = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
        assert!(mock.primary_offer().is_err());
        assert!(mock
            .read_primary(0, 0, 100, std::time::Duration::from_millis(1))
            .is_err());
    }
    fn nonblocking_pipe() -> (File, OwnedFd) {
        let (read, write) = create_pipe().unwrap();
        let fd = read.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        (read, write)
    }

    #[test]
    fn primary_pipe_enforces_byte_limit_and_deadline() {
        let (mut read, write) = nonblocking_pipe();
        write_all_and_close(write, b"1234");
        assert_eq!(
            read_primary_pipe(
                &mut read,
                4,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
                || Ok(())
            )
            .unwrap(),
            b"1234"
        );
        let (mut read, write) = nonblocking_pipe();
        write_all_and_close(write, b"12345");
        assert_eq!(
            read_primary_pipe(
                &mut read,
                4,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
                || Ok(())
            )
            .unwrap_err(),
            DeliveryError::OfferTooLarge
        );
        let (mut read, _write) = nonblocking_pipe();
        assert!(matches!(
            read_primary_pipe(
                &mut read,
                4,
                std::time::Instant::now() + std::time::Duration::from_millis(10),
                || Ok(())
            ),
            Err(DeliveryError::Io(_))
        ));
    }

    #[test]
    fn primary_pipe_rejects_changed_identity_or_generation() {
        let mut state = WaylandState::new();
        let id = state.connection_id;
        let generation = state.primary_generation;
        let (mut read, _write) = nonblocking_pipe();
        state.set_primary_offer(None);
        assert_eq!(
            read_primary_pipe(
                &mut read,
                4,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
                || validate_primary_identity(&state, id, generation)
            )
            .unwrap_err(),
            DeliveryError::OwnershipLost
        );
        assert_eq!(
            validate_primary_identity(&state, id + 1, state.primary_generation),
            Err(DeliveryError::OwnershipLost)
        );
    }

    #[test]
    fn primary_default_does_not_fall_back_to_clipboard() {
        let mut mock = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
        mock.simulate_external_copy(vec![ClipboardPayload {
            mime: "text/plain".into(),
            bytes: b"private".to_vec(),
        }]);
        assert!(mock.primary_offer().is_err());
        assert!(mock
            .read_primary(1, 1, 1024, std::time::Duration::from_millis(10))
            .is_err());
        assert_eq!(mock.inspect_count, 0);
    }

    #[test]
    fn absent_primary_has_baseline_and_finished_invalidates_it() {
        let mut state = WaylandState::new();
        let baseline = state.primary_metadata().unwrap();
        assert!(baseline.mimes.is_empty());
        assert_eq!(baseline.generation, 0);
        state.finish_device();
        assert!(state.primary_metadata().is_err());
        assert!(
            validate_primary_identity(&state, baseline.connection_id, baseline.generation).is_err()
        );
        let reconnected = WaylandState::new();
        assert!(validate_primary_identity(
            &reconnected,
            baseline.connection_id,
            baseline.generation
        )
        .is_err());
    }
}
