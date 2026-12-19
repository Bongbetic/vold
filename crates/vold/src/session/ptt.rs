//! Push-to-talk `evdev` input filtering and lifecycle (`REQ-OPS-02/05`, `R4`).
use super::{PttEvent, PttInputSource};
use evdev::{Device, EventSummary, KeyCode};
use glob::{MatchOptions, Pattern};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

const DEFAULT_EXCLUDED_NAMES: &[&str] = &[
    "ydotoold",
    "ydotool",
    "vold-virtual-keyboard",
    "wtype",
    "virtual keyboard",
];

#[derive(Clone, PartialEq, Eq)]
pub enum PttError {
    Io(String),
    InvalidPattern(String),
}

impl fmt::Debug for PttError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => f.debug_tuple("Io").field(msg).finish(),
            Self::InvalidPattern(msg) => f.debug_tuple("InvalidPattern").field(msg).finish(),
        }
    }
}

impl fmt::Display for PttError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "PTT input I/O error: {msg}"),
            Self::InvalidPattern(msg) => write!(f, "invalid PTT device pattern: {msg}"),
        }
    }
}

impl std::error::Error for PttError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PttConfig {
    pub key_code: u16,
    pub device_match: String,
    pub exclude_device_names: Vec<String>,
    pub exclude_vid_pid: Vec<(u16, u16)>,
}

impl Default for PttConfig {
    fn default() -> Self {
        Self {
            key_code: KeyCode::KEY_F13.code(),
            device_match: "*".to_string(),
            exclude_device_names: DEFAULT_EXCLUDED_NAMES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            exclude_vid_pid: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PttDeviceDescriptor {
    pub id: String,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub supports_key: bool,
}

pub fn matches_ptt_device(desc: &PttDeviceDescriptor, cfg: &PttConfig) -> Result<bool, PttError> {
    if !desc.supports_key {
        return Ok(false);
    }
    if cfg
        .exclude_vid_pid
        .contains(&(desc.vendor_id, desc.product_id))
    {
        return Ok(false);
    }
    let name_lower = desc.name.to_ascii_lowercase();
    if cfg
        .exclude_device_names
        .iter()
        .any(|excluded| !excluded.is_empty() && name_lower.contains(&excluded.to_ascii_lowercase()))
    {
        return Ok(false);
    }
    let pattern =
        Pattern::new(&cfg.device_match).map_err(|e| PttError::InvalidPattern(e.msg.to_string()))?;
    let opts = MatchOptions {
        case_sensitive: false,
        require_literal_separator: false,
        require_literal_leading_dot: false,
    };
    Ok(pattern.matches_with(&desc.name, opts) || pattern.matches_with(&desc.id, opts))
}

/// Pure, redacted PTT state machine; never stores or logs unrelated key codes (`R4`).
#[derive(Clone, Debug)]
pub struct PttFilter {
    config: PttConfig,
    attached_devices: BTreeSet<String>,
    active_press_device: Option<String>,
    missing_reported: bool,
}

impl PttFilter {
    pub fn new(config: PttConfig) -> Self {
        Self {
            config,
            attached_devices: BTreeSet::new(),
            active_press_device: None,
            missing_reported: false,
        }
    }

    pub fn attached_count(&self) -> usize {
        self.attached_devices.len()
    }

    pub fn is_pressed(&self) -> bool {
        self.active_press_device.is_some()
    }

    pub fn config(&self) -> &PttConfig {
        &self.config
    }

    pub fn reconcile_devices(&mut self, matching_ids: &[String]) -> Vec<PttEvent> {
        let new_set: BTreeSet<String> = matching_ids.iter().cloned().collect();
        let mut events = Vec::new();

        if let Some(active) = &self.active_press_device {
            if !new_set.contains(active) {
                self.active_press_device = None;
                events.push(PttEvent::DeviceDisconnected);
            }
        }

        if new_set.is_empty() {
            if !self.missing_reported {
                self.missing_reported = true;
                events.push(PttEvent::DeviceMissing);
            }
        } else if self.missing_reported {
            self.missing_reported = false;
            events.push(PttEvent::DeviceRecovered);
        }

        self.attached_devices = new_set;
        events
    }

    /// Process a single raw key event. Unrelated keys and key repeats (`value == 2`) are dropped silently.
    pub fn handle_key_event(
        &mut self,
        device_id: &str,
        key_code: u16,
        value: i32,
    ) -> Option<PttEvent> {
        if !self.attached_devices.contains(device_id) || key_code != self.config.key_code {
            return None;
        }
        match value {
            1 => {
                if self.active_press_device.is_none() {
                    self.active_press_device = Some(device_id.to_string());
                    Some(PttEvent::Pressed)
                } else {
                    None
                }
            }
            0 => {
                if self.active_press_device.as_deref() == Some(device_id) {
                    self.active_press_device = None;
                    Some(PttEvent::Released)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn handle_wake_from_suspend(&mut self) -> Vec<PttEvent> {
        self.active_press_device = None;
        vec![PttEvent::WakeFromSuspend]
    }
}

pub struct EvdevPttSource {
    filter: PttFilter,
    devices: BTreeMap<String, Device>,
    queue: VecDeque<PttEvent>,
    input_dir: PathBuf,
}

impl EvdevPttSource {
    pub fn new(config: PttConfig) -> Result<Self, PttError> {
        let mut source = Self {
            filter: PttFilter::new(config),
            devices: BTreeMap::new(),
            queue: VecDeque::new(),
            input_dir: PathBuf::from("/dev/input"),
        };
        source.rescan()?;
        Ok(source)
    }

    pub fn rescan(&mut self) -> Result<(), PttError> {
        let target_key = KeyCode::new(self.filter.config().key_code);
        let mut discovered: BTreeMap<String, Device> = BTreeMap::new();

        let entries = match fs::read_dir(&self.input_dir) {
            Ok(entries) => entries,
            Err(e) => {
                let ids: Vec<String> = Vec::new();
                self.devices.clear();
                self.queue.extend(self.filter.reconcile_devices(&ids));
                if e.kind() == ErrorKind::NotFound {
                    return Ok(());
                }
                return Err(PttError::Io(e.kind().to_string()));
            }
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !name.starts_with("event") {
                continue;
            }
            let id = path.to_string_lossy().into_owned();
            if let Some(existing) = self.devices.remove(&id) {
                discovered.insert(id, existing);
                continue;
            }
            let Ok(device) = Device::open(&path) else {
                continue;
            };
            let input_id = device.input_id();
            let desc = PttDeviceDescriptor {
                id: id.clone(),
                name: device.name().unwrap_or_default().to_string(),
                vendor_id: input_id.vendor(),
                product_id: input_id.product(),
                supports_key: device
                    .supported_keys()
                    .is_some_and(|keys| keys.contains(target_key)),
            };
            if !matches_ptt_device(&desc, self.filter.config())? {
                continue;
            }
            if device.set_nonblocking(true).is_err() {
                continue;
            }
            discovered.insert(id, device);
        }

        let ids: Vec<String> = discovered.keys().cloned().collect();
        self.devices = discovered;
        self.queue.extend(self.filter.reconcile_devices(&ids));
        Ok(())
    }

    pub fn inject_wake_from_suspend(&mut self) {
        self.queue.extend(self.filter.handle_wake_from_suspend());
    }

    pub fn filter(&self) -> &PttFilter {
        &self.filter
    }
}

impl PttInputSource for EvdevPttSource {
    type Error = PttError;

    fn next_event(&mut self) -> Result<Option<PttEvent>, Self::Error> {
        if let Some(event) = self.queue.pop_front() {
            return Ok(Some(event));
        }
        let mut disconnected = Vec::new();
        for (id, device) in &mut self.devices {
            match device.fetch_events() {
                Ok(iter) => {
                    for ev in iter {
                        if let EventSummary::Key(_, code, value) = ev.destructure() {
                            if let Some(ptt_ev) =
                                self.filter.handle_key_event(id, code.code(), value)
                            {
                                self.queue.push_back(ptt_ev);
                            }
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) if e.raw_os_error() == Some(libc::ENODEV) => {
                    disconnected.push(id.clone());
                }
                Err(e) => {
                    return Err(PttError::Io(e.kind().to_string()));
                }
            }
        }
        if !disconnected.is_empty() {
            for id in &disconnected {
                self.devices.remove(id);
            }
            let remaining: Vec<String> = self.devices.keys().cloned().collect();
            self.queue.extend(self.filter.reconcile_devices(&remaining));
        }
        Ok(self.queue.pop_front())
    }
}

/// Queue-backed deterministic PTT source for unit and integration tests.
#[derive(Default)]
pub struct ReplayPttSource {
    events: VecDeque<PttEvent>,
}

impl ReplayPttSource {
    pub fn with_events(events: impl IntoIterator<Item = PttEvent>) -> Self {
        Self {
            events: events.into_iter().collect(),
        }
    }

    pub fn push(&mut self, event: PttEvent) {
        self.events.push_back(event);
    }
}

impl PttInputSource for ReplayPttSource {
    type Error = PttError;

    fn next_event(&mut self) -> Result<Option<PttEvent>, Self::Error> {
        Ok(self.events.pop_front())
    }
}
