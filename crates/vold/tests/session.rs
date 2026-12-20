use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vold::session::{
    matches_ptt_device, LayerSurfaceInfo, NiriClientConfig, NiriSessionClient, PttConfig,
    PttDeviceDescriptor, PttEvent, PttFilter, SessionCache, SessionSource, SessionUpdate,
};
use vold_contract::LayerInteractivity;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_socket_path(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("vold-niri-{label}-{pid}-{id}.sock"))
}

struct MockNiriServer {
    path: PathBuf,
    event_tx: mpsc::Sender<Value>,
    windows: Arc<Mutex<Value>>,
    layers: Arc<Mutex<Value>>,
    handle: Option<thread::JoinHandle<()>>,
    stop: Arc<Mutex<bool>>,
}

impl MockNiriServer {
    fn start(
        label: &str,
        workspaces: Value,
        windows: Value,
        focused_window: Value,
        focused_output: Value,
        initial_layers: Value,
    ) -> Self {
        let path = temp_socket_path(label);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).expect("bind mock niri socket");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");

        let (event_tx, event_rx) = mpsc::channel::<Value>();
        let event_rx = Arc::new(Mutex::new(event_rx));
        let windows = Arc::new(Mutex::new(windows));
        let windows_ref = Arc::clone(&windows);
        let layers = Arc::new(Mutex::new(initial_layers));
        let layers_ref = Arc::clone(&layers);
        let stop = Arc::new(Mutex::new(false));
        let stop_ref = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let mut stream_client: Option<UnixStream> = None;
            loop {
                if *stop_ref.lock().unwrap() {
                    break;
                }
                if let Ok((mut stream, _)) = listener.accept() {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(50)))
                        .ok();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req = line.trim();
                        let reply = match req {
                            "\"Workspaces\"" => json!({ "Ok": { "Workspaces": workspaces } }),
                            "\"Windows\"" => {
                                json!({ "Ok": { "Windows": *windows_ref.lock().unwrap() } })
                            }
                            "\"FocusedWindow\"" => {
                                json!({ "Ok": { "FocusedWindow": focused_window } })
                            }
                            "\"FocusedOutput\"" => {
                                json!({ "Ok": { "FocusedOutput": focused_output } })
                            }
                            "\"Layers\"" => {
                                json!({ "Ok": { "Layers": *layers_ref.lock().unwrap() } })
                            }
                            "\"EventStream\"" => {
                                let _ = writeln!(stream, "{}", json!({ "Ok": "Handled" }));
                                let _ = stream.flush();
                                stream_client = Some(stream);
                                continue;
                            }
                            _ => json!({ "Err": "unknown" }),
                        };
                        let _ = writeln!(stream, "{reply}");
                        let _ = stream.flush();
                    }
                }
                if let Some(client) = stream_client.as_mut() {
                    while let Ok(ev) = event_rx.lock().unwrap().try_recv() {
                        if ev == json!("__CLOSE__") {
                            stream_client = None;
                            break;
                        }
                        if writeln!(client, "{ev}").is_err() || client.flush().is_err() {
                            stream_client = None;
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
        });

        Self {
            path,
            event_tx,
            windows,
            layers,
            handle: Some(handle),
            stop,
        }
    }

    fn set_windows(&self, windows: Value) {
        *self.windows.lock().unwrap() = windows;
    }

    fn push_event(&self, event: Value) {
        let _ = self.event_tx.send(event);
    }

    fn close_event_stream(&self) {
        let _ = self.event_tx.send(json!("__CLOSE__"));
    }

    fn set_layers(&self, layers: Value) {
        *self.layers.lock().unwrap() = layers;
    }
}

impl Drop for MockNiriServer {
    fn drop(&mut self) {
        *self.stop.lock().unwrap() = true;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn niri_client_hydrates_snapshot_and_uses_focused_window_output() {
    let server = MockNiriServer::start(
        "hydrate",
        json!([
            { "id": 1, "output": "eDP-1", "is_focused": true },
            { "id": 2, "output": "DP-1", "is_focused": false }
        ]),
        json!([
            { "id": 10, "app_id": "foot", "title": "shell", "workspace_id": 2, "is_focused": true }
        ]),
        json!({ "id": 10, "app_id": "foot", "title": "shell", "workspace_id": 2, "is_focused": true }),
        json!({ "name": "eDP-1" }),
        json!([
            { "namespace": "dms-bar", "output": "eDP-1", "keyboard_interactivity": "None" }
        ]),
    );

    let mut cfg = NiriClientConfig::new(server.path.clone());
    cfg.layer_poll_interval = Some(Duration::from_millis(40));
    let mut client = NiriSessionClient::connect(cfg).expect("connect mock niri");

    let snap = client.snapshot().expect("cached snapshot");
    assert_eq!(snap.focused_output, "eDP-1");
    assert_eq!(snap.focused_window.as_ref().unwrap().id, 10);
    assert_eq!(
        snap.focused_window.as_ref().unwrap().output.as_deref(),
        Some("DP-1")
    );
    // SRS §6: focused window's output wins over focused_output.
    assert_eq!(client.active_output(), "DP-1");
    assert_eq!(snap.mapped_layers.len(), 1);
    assert_eq!(
        snap.mapped_layers[0].interactivity,
        LayerInteractivity::None
    );

    // AT-57: 20 consecutive snapshot reads during typing emit zero IPC queries.
    let before_queries = client.ipc_query_count();
    for _ in 0..20 {
        let _ = client.snapshot().unwrap();
    }
    assert_eq!(client.ipc_query_count(), before_queries);

    // Stream window events and verify cache updates without extra queries.
    server.push_event(json!({
        "WindowOpenedOrChanged": {
            "window": { "id": 20, "app_id": "firefox", "title": "Docs", "workspace_id": 1, "is_focused": true }
        }
    }));
    server.push_event(json!({ "WindowClosed": { "id": 10 } }));

    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if client.next_update().unwrap().is_some()
            && client
                .snapshot()
                .unwrap()
                .focused_window
                .as_ref()
                .map(|w| w.id)
                == Some(20)
        {
            break;
        }
    }
    let updated = client.snapshot().unwrap();
    assert_eq!(updated.focused_window.as_ref().unwrap().id, 20);
    assert_eq!(client.active_output(), "eDP-1");
    assert_eq!(client.ipc_query_count(), before_queries);

    // Layer polling respects interval and detects changes.
    let t0 = Instant::now();
    assert!(client.poll_layers_if_due(t0).unwrap().is_none());
    server.set_layers(json!([
        { "namespace": "polkit", "output": "eDP-1", "keyboard_interactivity": "Exclusive" }
    ]));
    let polled = client
        .poll_layers_if_due(t0 + Duration::from_millis(50))
        .unwrap();
    assert_eq!(
        polled,
        Some(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
            namespace: "polkit".into(),
            output: "eDP-1".into(),
            interactivity: LayerInteractivity::Exclusive,
        }]))
    );
}

#[test]
fn niri_client_disconnect_and_reattach_restores_session() {
    let server1 = MockNiriServer::start(
        "reattach1",
        json!([{ "id": 1, "output": "eDP-1", "is_focused": true }]),
        json!([]),
        Value::Null,
        json!({ "name": "eDP-1" }),
        json!([]),
    );
    let server2 = MockNiriServer::start(
        "reattach2",
        json!([{ "id": 1, "output": "HDMI-A-1", "is_focused": true }]),
        json!([{ "id": 99, "app_id": "kitty", "title": "term", "workspace_id": 1, "is_focused": true }]),
        json!({ "id": 99, "app_id": "kitty", "title": "term", "workspace_id": 1, "is_focused": true }),
        json!({ "name": "HDMI-A-1" }),
        json!([]),
    );

    let mut cfg = NiriClientConfig::new(server1.path.clone());
    cfg.layer_poll_interval = None;
    let mut client = NiriSessionClient::connect(cfg).expect("connect server1");
    assert_eq!(client.active_output(), "eDP-1");

    server1.close_event_stream();
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut saw_disconnect = false;
    while Instant::now() < deadline {
        if client.next_update().unwrap() == Some(SessionUpdate::SessionDisconnected) {
            saw_disconnect = true;
            break;
        }
    }
    assert!(saw_disconnect);
    assert!(!client.cache().is_connected());

    let reattached = client.reattach(server2.path.clone()).expect("reattach");
    assert!(client.cache().is_connected());
    assert_eq!(reattached.focused_output, "HDMI-A-1");
    assert_eq!(reattached.focused_window.as_ref().unwrap().id, 99);
    assert_eq!(client.active_output(), "HDMI-A-1");
}

#[test]
fn niri_client_layer_events_disable_polling() {
    let server = MockNiriServer::start(
        "layerevents",
        json!([{ "id": 1, "output": "eDP-1", "is_focused": true }]),
        json!([]),
        Value::Null,
        json!({ "name": "eDP-1" }),
        json!([]),
    );
    let mut cfg = NiriClientConfig::new(server.path.clone());
    cfg.layer_poll_interval = Some(Duration::from_millis(1));
    let mut client = NiriSessionClient::connect(cfg).expect("connect");

    server.push_event(json!({
        "LayersChanged": {
            "layers": [{ "namespace": "launcher", "output": "eDP-1", "keyboard_interactivity": "OnDemand" }]
        }
    }));

    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if let Some(SessionUpdate::LayersChanged(layers)) = client.next_update().unwrap() {
            assert_eq!(layers.len(), 1);
            assert_eq!(layers[0].interactivity, LayerInteractivity::OnDemand);
            break;
        }
    }
    assert!(client.layer_events_seen());
    let before = client.ipc_query_count();
    assert!(client
        .poll_layers_if_due(Instant::now() + Duration::from_secs(1))
        .unwrap()
        .is_none());
    assert_eq!(client.ipc_query_count(), before);
}

#[test]
fn session_cache_fallback_output_when_no_window_focused() {
    let mut cache = SessionCache::new(false);
    cache.apply_update(SessionUpdate::OutputFocusChanged("DP-2".into()));
    assert_eq!(cache.active_output(), "DP-2");
    cache.apply_update(SessionUpdate::WindowClosed(42));
    assert_eq!(cache.active_output(), "DP-2");
}

#[test]
fn ptt_device_matching_filters_globs_and_excludes_virtual_devices() {
    let cfg = PttConfig {
        device_match: "*keyboard*".into(),
        exclude_vid_pid: vec![(0xdead, 0xbeef)],
        ..PttConfig::default()
    };
    let real_kb = PttDeviceDescriptor {
        id: "/dev/input/event3".into(),
        name: "Keychron K6 Keyboard".into(),
        vendor_id: 0x05ac,
        product_id: 0x024f,
        supports_key: true,
    };
    let ydotool_kb = PttDeviceDescriptor {
        id: "/dev/input/event9".into(),
        name: "ydotoold virtual keyboard".into(),
        vendor_id: 0x0001,
        product_id: 0x0001,
        supports_key: true,
    };
    let vold_virtual = PttDeviceDescriptor {
        id: "/dev/input/event10".into(),
        name: "vold-virtual-keyboard".into(),
        vendor_id: 0x0002,
        product_id: 0x0002,
        supports_key: true,
    };
    let vid_excluded = PttDeviceDescriptor {
        id: "/dev/input/event11".into(),
        name: "Custom Keyboard".into(),
        vendor_id: 0xdead,
        product_id: 0xbeef,
        supports_key: true,
    };
    let mouse = PttDeviceDescriptor {
        id: "/dev/input/event4".into(),
        name: "Gaming Keyboard Mouse".into(),
        vendor_id: 0x1234,
        product_id: 0x5678,
        supports_key: false,
    };
    let keyd_kb = PttDeviceDescriptor {
        id: "/dev/input/event24".into(),
        name: "keyd virtual keyboard".into(),
        vendor_id: 0x0fac,
        product_id: 0x0ade,
        supports_key: true,
    };
    let keyd_cfg = PttConfig {
        device_match: "keyd virtual keyboard".into(),
        ..Default::default()
    };
    assert!(matches_ptt_device(&keyd_kb, &keyd_cfg).unwrap());
    assert!(matches_ptt_device(&real_kb, &cfg).unwrap());
    assert!(!matches_ptt_device(&ydotool_kb, &cfg).unwrap());
    assert!(!matches_ptt_device(&vold_virtual, &cfg).unwrap());
    assert!(!matches_ptt_device(&vid_excluded, &cfg).unwrap());
    assert!(!matches_ptt_device(&mouse, &cfg).unwrap());
}

#[test]
fn ptt_filter_handles_missing_hotplug_disconnect_repeats_and_wake() {
    let cfg = PttConfig::default();
    let f13 = cfg.key_code;
    let mut filter = PttFilter::new(cfg);

    // No devices at startup: emit DeviceMissing exactly once.
    assert_eq!(filter.reconcile_devices(&[]), vec![PttEvent::DeviceMissing]);
    assert!(filter.reconcile_devices(&[]).is_empty());

    // Hotplug recovery.
    assert_eq!(
        filter.reconcile_devices(&["/dev/input/event3".into()]),
        vec![PttEvent::DeviceRecovered]
    );

    // Unrelated key ignored; press emits Pressed; repeat (2) ignored; release emits Released.
    assert_eq!(filter.handle_key_event("/dev/input/event3", 30, 1), None);
    assert_eq!(
        filter.handle_key_event("/dev/input/event3", f13, 1),
        Some(PttEvent::Pressed)
    );
    assert_eq!(filter.handle_key_event("/dev/input/event3", f13, 2), None);
    assert_eq!(
        filter.handle_key_event("/dev/input/event3", f13, 0),
        Some(PttEvent::Released)
    );

    // Active disconnect mid-hold emits DeviceDisconnected + DeviceMissing.
    assert_eq!(
        filter.handle_key_event("/dev/input/event3", f13, 1),
        Some(PttEvent::Pressed)
    );
    assert_eq!(
        filter.reconcile_devices(&[]),
        vec![PttEvent::DeviceDisconnected, PttEvent::DeviceMissing]
    );
    assert!(!filter.is_pressed());

    // Recover and test wake-from-suspend clearing held press state.
    assert_eq!(
        filter.reconcile_devices(&["/dev/input/event5".into()]),
        vec![PttEvent::DeviceRecovered]
    );
    assert_eq!(
        filter.handle_key_event("/dev/input/event5", f13, 1),
        Some(PttEvent::Pressed)
    );
    assert_eq!(
        filter.handle_wake_from_suspend(),
        vec![PttEvent::WakeFromSuspend]
    );
    assert!(!filter.is_pressed());
    assert_eq!(
        filter.handle_key_event("/dev/input/event5", f13, 1),
        Some(PttEvent::Pressed)
    );
}

#[test]
fn niri_client_emits_windows_changed_and_self_heals_unknown_focus_id() {
    let server = MockNiriServer::start(
        "win-sync",
        json!([{ "id": 1, "output": "eDP-1", "is_focused": true }]),
        json!([
            { "id": 10, "app_id": "foot", "title": "term", "workspace_id": 1, "is_focused": true },
            { "id": 47, "app_id": "antigravity-app", "title": "Antigravity", "workspace_id": 1, "is_focused": false }
        ]),
        json!({ "id": 10, "app_id": "foot", "title": "term", "workspace_id": 1, "is_focused": true }),
        json!({ "name": "eDP-1" }),
        json!([]),
    );
    let mut cfg = NiriClientConfig::new(server.path.clone());
    cfg.layer_poll_interval = None;
    let mut client = NiriSessionClient::connect(cfg).expect("connect mock niri");
    let mut daemon_cache = client.cache().clone();

    // Switching to pre-existing unfocused window resolves immediately from cloned cache.
    server.push_event(json!({ "WindowFocusChanged": { "id": 47 } }));
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if let Some(upd) = client.next_update().unwrap() {
            daemon_cache.apply_update(upd);
            if daemon_cache
                .snapshot()
                .focused_window
                .as_ref()
                .is_some_and(|w| w.id == 47)
            {
                break;
            }
        }
    }
    assert_eq!(
        daemon_cache
            .snapshot()
            .focused_window
            .as_ref()
            .and_then(|w| w.app_id.as_deref()),
        Some("antigravity-app")
    );

    // WindowsChanged replaces the window list on daemon_cache too.
    server.push_event(json!({
        "WindowsChanged": {
            "windows": [
                { "id": 47, "app_id": "antigravity-app", "title": "Antigravity", "workspace_id": 1, "is_focused": false },
                { "id": 55, "app_id": "com.mitchellh.ghostty", "title": "ghostty", "workspace_id": 1, "is_focused": true }
            ]
        }
    }));
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if let Some(upd) = client.next_update().unwrap() {
            daemon_cache.apply_update(upd);
            if daemon_cache
                .snapshot()
                .focused_window
                .as_ref()
                .is_some_and(|w| w.id == 55)
            {
                break;
            }
        }
    }
    assert_eq!(
        daemon_cache
            .snapshot()
            .focused_window
            .as_ref()
            .and_then(|w| w.app_id.as_deref()),
        Some("com.mitchellh.ghostty")
    );

    // WindowFocusChanged for an unseen id triggers a self-healing Windows query.
    server.set_windows(json!([
        { "id": 47, "app_id": "antigravity-app", "title": "Antigravity", "workspace_id": 1, "is_focused": false },
        { "id": 99, "app_id": "code", "title": "Editor", "workspace_id": 1, "is_focused": true }
    ]));
    server.push_event(json!({ "WindowFocusChanged": { "id": 99 } }));
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut saw_windows_changed = false;
    while Instant::now() < deadline {
        if let Some(upd) = client.next_update().unwrap() {
            if matches!(upd, SessionUpdate::WindowsChanged(_)) {
                saw_windows_changed = true;
            }
            daemon_cache.apply_update(upd);
            if daemon_cache
                .snapshot()
                .focused_window
                .as_ref()
                .is_some_and(|w| w.id == 99)
            {
                break;
            }
        }
    }
    assert!(saw_windows_changed);
    assert_eq!(
        daemon_cache
            .snapshot()
            .focused_window
            .as_ref()
            .and_then(|w| w.app_id.as_deref()),
        Some("code")
    );
}

#[test]
fn niri_client_preserves_positive_pid_and_classifies_xwayland_purely() {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let _display_guard = EnvGuard {
        key: "DISPLAY",
        prev: std::env::var_os("DISPLAY"),
    };
    std::env::set_var("DISPLAY", ":0");

    let xw_sat = ChildGuard(
        Command::new("sleep")
            .arg("10")
            .arg0("xwayland-satellite")
            .spawn()
            .expect("spawn sleep with xwayland-satellite argv0"),
    );
    let xwayland_bin = ChildGuard(
        Command::new("sleep")
            .arg("10")
            .arg0("/usr/bin/Xwayland")
            .spawn()
            .expect("spawn sleep with Xwayland argv0"),
    );
    let xw_sat_pid = xw_sat.0.id() as i32;
    let xwayland_pid = xwayland_bin.0.id() as i32;

    let my_pid = std::process::id() as i32;
    let server = MockNiriServer::start(
        "xwayland-detect",
        json!([{ "id": 1, "output": "eDP-1", "is_focused": true }]),
        json!([
            {
                "id": 1,
                "app_id": "foot",
                "title": "native",
                "workspace_id": 1,
                "pid": my_pid,
                "is_focused": false
            },
            {
                "id": 2,
                "app_id": "steam_app_123",
                "title": "Game",
                "workspace_id": 1,
                "pid": my_pid,
                "is_xwayland": true,
                "is_focused": true
            },
            {
                "id": 3,
                "app_id": "neg-pid",
                "title": "Negative",
                "workspace_id": 1,
                "pid": -42,
                "is_focused": false
            },
            {
                "id": 4,
                "app_id": "zero-pid",
                "title": "Zero",
                "workspace_id": 1,
                "pid": 0,
                "is_focused": false
            },
            {
                "id": 5,
                "app_id": "sat-app",
                "title": "Satellite",
                "workspace_id": 1,
                "pid": xw_sat_pid,
                "is_focused": false
            },
            {
                "id": 6,
                "app_id": "x11-app",
                "title": "Xwayland",
                "workspace_id": 1,
                "pid": xwayland_pid,
                "is_focused": false
            }
        ]),
        json!({
            "id": 2,
            "app_id": "steam_app_123",
            "title": "Game",
            "workspace_id": 1,
            "pid": my_pid,
            "is_xwayland": true,
            "is_focused": true
        }),
        json!({ "name": "eDP-1" }),
        json!([]),
    );

    let mut cfg = NiriClientConfig::new(server.path.clone());
    cfg.layer_poll_interval = None;
    let mut client = NiriSessionClient::connect(cfg).expect("connect mock niri");
    let snap = client.snapshot().unwrap();
    let focused = snap.focused_window.unwrap();
    assert_eq!(focused.pid, Some(my_pid as u32));
    assert!(focused.is_xwayland);

    let focus_and_wait = |client: &mut NiriSessionClient, id: u64| {
        server.push_event(json!({ "WindowFocusChanged": { "id": id } }));
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if client.next_update().unwrap().is_some()
                && client
                    .snapshot()
                    .unwrap()
                    .focused_window
                    .as_ref()
                    .is_some_and(|w| w.id == id)
            {
                return client.snapshot().unwrap().focused_window.unwrap();
            }
        }
        panic!("timed out waiting for focus on window {id}");
    };

    // Native Wayland window has is_xwayland == false even with DISPLAY=":0" set.
    let native = focus_and_wait(&mut client, 1);
    assert_eq!(native.pid, Some(my_pid as u32));
    assert!(!native.is_xwayland);

    // Negative PID is converted to None.
    let neg = focus_and_wait(&mut client, 3);
    assert_eq!(neg.pid, None);
    assert!(!neg.is_xwayland);

    // Zero PID is converted to None.
    let zero = focus_and_wait(&mut client, 4);
    assert_eq!(zero.pid, None);
    assert!(!zero.is_xwayland);

    // Real /proc/<pid> argv0 matching xwayland-satellite and Xwayland sets is_xwayland == true.
    let sat = focus_and_wait(&mut client, 5);
    assert_eq!(sat.pid, Some(xw_sat_pid as u32));
    assert!(sat.is_xwayland);

    let xw = focus_and_wait(&mut client, 6);
    assert_eq!(xw.pid, Some(xwayland_pid as u32));
    assert!(xw.is_xwayland);

    // Pure classification helper recognizes xwayland-satellite and Xwayland basenames.
    assert!(vold::session::niri::is_xwayland_basename(
        "xwayland-satellite"
    ));
    assert!(vold::session::niri::is_xwayland_basename("Xwayland"));
    assert!(!vold::session::niri::is_xwayland_basename("foot"));
    assert!(!vold::session::niri::is_xwayland_basename("code"));
}
