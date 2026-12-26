//! Invoked only by editor_paste.py against its private compositor and test window.
use std::env;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vold::delivery::{
    ClipboardAdapter, DeliveryError, PasteShortcut, PasteTarget, WaylandClipboardAdapter,
};
use vold::session::{NiriClientConfig, NiriSessionClient};

fn main() {
    let root = env::current_dir().unwrap();
    assert_eq!(root, PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap()));
    let socket = PathBuf::from(env::var_os("NIRI_SOCKET").unwrap());
    assert_eq!(socket.parent(), Some(root.as_path()));
    let niri = NiriSessionClient::connect(NiriClientConfig::new(socket)).unwrap();
    let win = niri.cache().snapshot().focused_window.unwrap();
    assert!(win.title.as_deref() == Some("VoldPasteFixture"));
    let x11 = env::var("GDK_BACKEND").unwrap() == "x11";
    assert_eq!(win.is_xwayland, x11);
    let target = PasteTarget {
        app_id: win.app_id,
        is_xwayland: win.is_xwayland,
    };
    let mut clip = WaylandClipboardAdapter::connect().unwrap();
    if x11 {
        let wrong = PasteTarget {
            app_id: Some("mismatch".into()),
            is_xwayland: true,
        };
        assert_eq!(
            clip.emit_paste_for_target(PasteShortcut::CtrlV, &wrong),
            Err(DeliveryError::TargetMismatch)
        );
        let display = env::var_os("DISPLAY").unwrap();
        env::remove_var("DISPLAY");
        assert_eq!(
            clip.emit_paste_for_target(PasteShortcut::CtrlV, &target),
            Err(DeliveryError::BackendUnavailable)
        );
        env::set_var("DISPLAY", display);
        let path = env::var_os("PATH").unwrap();
        env::set_var("PATH", &root);
        assert_eq!(
            clip.emit_paste_for_target(PasteShortcut::CtrlV, &target),
            Err(DeliveryError::BackendUnavailable)
        );
        env::set_var("PATH", path);
    }
    let id = clip.stage_secret("Paste check ✓").unwrap();
    clip.sync().unwrap();
    clip.emit_paste_for_target(PasteShortcut::CtrlV, &target)
        .unwrap();
    let end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < end {
        clip.pump_nonblocking().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    clip.clear_if_owned(id).unwrap();
}
