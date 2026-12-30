#!/usr/bin/env python3
"""Private synthetic soak (T9.2): >=200 mixed utterances with fault injection.

Per cycle the driver runs cancel, session disconnect/reattach, teach, and a
pipeline delivery of varied length (0.15s/5s/30s of PCM). Every tenth cycle
rotates a worker fault: crash-on-warmup (7), hang-past-deadline on transcribe
(8, must be reaped with no delivery), SIGTERM-ignoring worker (9, shutdown
must escalate and leave no child). All other cycles must deliver exactly
once. No user session or real audio is accessed; the worker is a fake.
"""
import argparse
import json
import os
import pwd
import signal
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]

WORKER = r'''#!/usr/bin/env python3
import json, os, signal, socket, time
root = os.environ['XDG_RUNTIME_DIR']
try:
    mode = open(os.path.join(root, 'mode')).read().strip() or 'normal'
except OSError:
    mode = 'normal'
if mode == 'sigterm':
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
with open(os.path.join(root, 'pids'), 'a') as f:
    f.write(str(os.getpid()) + '\n')
p = root + '/vold/asr.sock'
s = socket.socket(socket.AF_UNIX)
s.bind(p)
os.chmod(p, 0o600)
s.listen(1)
c, _ = s.accept()
f = c.makefile('rwb', buffering=0)
q = json.loads(f.readline())
assert q['op'] == 'warmup'
if mode == 'crash':
    marker = os.path.join(root, 'crashed')
    if not os.path.exists(marker):
        open(marker, 'w').close()
        os._exit(1)
f.write(b'{"op":"warmup","status":"ready"}\n')
q = json.loads(f.readline())
assert q['op'] == 'transcribe'
if mode == 'hang':
    time.sleep(60)
f.write(json.dumps({'status':'ok', 'utterance_id':q['utterance_id'], 'text':'a blue berry pie', 'latency_ms':1}).encode() + b'\n')
f.readline()
'''

DRIVER = r'''
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use vold::{
    capture::{CaptureSource, SourceError, SpeechDetector},
    cleanup::Profile,
    config::VoldConfig,
    daemon::{DesktopDaemon, ProcessedUtterance},
    delivery::{
        ClipboardAdapter, ClipboardOffer, ClipboardSnapshot, DeliveryError, DirectTypeBackend,
        DirectTyper, MockClipboardAdapter, PasteShortcut, PrimaryOffer, SourceOwnership,
    },
    ipc::{ControlHandler, EventSink, IpcError},
    pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
    session::{SessionCache, SessionSnapshot, SessionUpdate, WindowInfo},
    store::SqliteStore,
    supervision::Deadline,
};
use vold_contract::{
    ControlRequest, ControlRequestWire, ControlResponseWire, DataControlProtocol, Event, EventWire,
    Outcome,
};
struct Clip {
    inner: MockClipboardAdapter,
    offer: PrimaryOffer,
    pastes: Vec<String>,
    staged: String,
}
impl ClipboardAdapter for Clip {
    fn primary_offer(&mut self) -> Result<PrimaryOffer, DeliveryError> {
        Ok(self.offer.clone())
    }
    fn read_primary(
        &mut self,
        id: u64,
        generation: u64,
        max: usize,
        _: Duration,
    ) -> Result<Vec<u8>, DeliveryError> {
        let text = b"a blueberry pie";
        if id != self.offer.connection_id || generation != self.offer.generation || max < text.len()
        {
            return Err(DeliveryError::OwnershipLost);
        }
        Ok(text.to_vec())
    }
    fn protocol(&self) -> DataControlProtocol {
        self.inner.protocol()
    }
    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
        self.inner.inspect_offer()
    }
    fn snapshot_restorable(
        &mut self,
        m: &[String],
        n: usize,
    ) -> Result<ClipboardSnapshot, DeliveryError> {
        self.inner.snapshot_restorable(m, n)
    }
    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
        self.staged = text.into();
        self.inner.stage_secret(text)
    }
    fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
        self.inner.publish_recovery(text)
    }
    fn ownership(&self, id: u64) -> SourceOwnership {
        self.inner.ownership(id)
    }
    fn restore(&mut self, id: u64, s: &ClipboardSnapshot) -> Result<(), DeliveryError> {
        self.inner.restore(id, s)
    }
    fn clear_if_owned(&mut self, id: u64) -> Result<(), DeliveryError> {
        self.inner.clear_if_owned(id)
    }
    fn emit_paste(&mut self, s: PasteShortcut) -> Result<(), DeliveryError> {
        self.pastes.push(self.staged.clone());
        self.inner.emit_paste(s)
    }
}
struct Typer;
impl DirectTyper for Typer {
    fn backend(&self) -> Option<DirectTypeBackend> {
        None
    }
    fn type_chunk(&mut self, _: &str) -> Result<(), DeliveryError> {
        Err(DeliveryError::BackendUnavailable)
    }
}
#[derive(Default)]
struct Events(Vec<Event>);
impl EventSink for Events {
    fn publish(&mut self, e: &Event) -> Result<(), IpcError> {
        self.0.push(e.clone());
        Ok(())
    }
}
type Desktop = DesktopDaemon<Clip, Typer, Events>;
fn desktop(path: &Path) -> Desktop {
    let mut config = VoldConfig::default();
    config.learning.enabled = true;
    let window = WindowInfo {
        id: 1,
        app_id: Some("obsidian".into()),
        title: Some("Notes".into()),
        output: Some("test".into()),
        pid: None,
        is_xwayland: false,
    };
    let session = SessionCache::from_snapshot(SessionSnapshot {
        focused_window: Some(window),
        focused_output: "test".into(),
        mapped_layers: vec![],
        focused_layer: None,
        popup_focus_identifiable: false,
    });
    let clip = Clip {
        inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        offer: PrimaryOffer {
            connection_id: 1,
            generation: 1,
            mimes: vec!["text/plain".into()],
        },
        pastes: vec![],
        staged: String::new(),
    };
    DesktopDaemon::new(
        config,
        session,
        clip,
        Typer,
        Events::default(),
        SqliteStore::open(path).unwrap(),
    )
    .unwrap()
}
fn request(w: ControlRequestWire) -> ControlRequest {
    ControlRequest::try_from(w).unwrap()
}
fn dispatch(d: &mut Desktop, raw: &str, text: &str) {
    d.handle_request(request(ControlRequestWire::Stop {}));
    assert!(d.stage_or_deliver(ProcessedUtterance {
        raw_asr: raw.into(),
        final_text: text.into(),
        fallback_used: false,
        fallback_reason: None,
        fallback_chunks: 0,
        total_chunks: 1
    }));
    assert_eq!(
        d.finish_pre_paste(Instant::now()),
        Some(Outcome::PasteDispatched)
    );
}
struct Source {
    samples: usize,
}
impl CaptureSource for Source {
    fn start(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
    fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
        Ok(vec![1; self.samples])
    }
    fn cancel(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
}
struct Vad;
impl SpeechDetector for Vad {
    fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
        Ok(samples.to_vec())
    }
}
fn fd_count() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}
fn main() {
    let root = env::args().nth(1).unwrap();
    let cycles: usize = env::args().nth(2).unwrap().parse().unwrap();
    let root = Path::new(&root);
    let before = fd_count();
    let started = Instant::now();
    let mut peak_fd = before;
    let mut deliveries = 0usize;
    let mut leaked = 0usize;
    let mut duplicates = 0usize;
    let mut disclosures = 0usize;
    let mut hang_recoveries = 0usize;
    for cycle in 0..cycles {
        let mode = match cycle % 10 {
            7 => "crash",
            8 => "hang",
            9 => "sigterm",
            _ => "normal",
        };
        let samples = [2400usize, 80_000, 480_000][cycle % 3];
        
        let dir = root.join(format!("cycle-{cycle}"));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = dir.join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let worker = root.join("worker");
        let db = dir.join("store.sqlite");
        {
            let mut d = desktop(&db);
            d.handle_request(request(ControlRequestWire::Toggle {}));
            d.handle_request(request(ControlRequestWire::Cancel {}));
            assert!(d.clipboard.pastes.is_empty());
            assert!(d.events.0.iter().any(|e| matches!(
                e.as_wire(),
                EventWire::UtteranceCompleted {
                    outcome: Outcome::Cancelled,
                    ..
                }
            )));
            d.on_session_update(SessionUpdate::SessionDisconnected);
            assert!(!d.session.is_connected());
            d.on_session_update(SessionUpdate::SessionReattached);
            assert!(d.session.is_connected());
            d.handle_request(request(ControlRequestWire::Toggle {}));
            dispatch(&mut d, "a blue berry pie", "a blue berry pie");
            assert_eq!(d.clipboard.pastes, vec!["a blue berry pie"]);
            d.clipboard.offer.generation += 1;
            let response = d.learn_with_focus(|_, _| true);
            assert!(matches!(
                response.as_wire(),
                ControlResponseWire::Success { .. }
            ));
            disclosures += usize::from(serde_json::to_string(&response).unwrap().contains("blue"));
            disclosures += d
                .events
                .0
                .iter()
                .filter(|e| serde_json::to_string(e).unwrap().contains("blue"))
                .count();
        }
        {
            let mut d = desktop(&db);
            d.handle_request(request(ControlRequestWire::Toggle {}));
            let entries = d.load_rule_entries();
            fs::write(runtime.join("mode"), mode).unwrap();
            let mut pipeline = DaemonPipeline::open(
                &dir,
                &runtime,
                &worker,
                Source { samples },
                Vad,
                Profile::Default,
                entries,
                Deadline(Instant::now() + Duration::from_secs(3)),
            )
            .unwrap();
            pipeline
                .prewarm(Deadline(Instant::now() + Duration::from_secs(2)), false)
                .unwrap();
            if mode == "crash" {
                let until = Instant::now() + Duration::from_secs(3);
                while !runtime.join("crashed").exists() {
                    assert!(Instant::now() < until);
                    thread::sleep(Duration::from_millis(5));
                }
            }
            thread::sleep(Duration::from_millis(100));
            pipeline.poll().unwrap();
            assert!(pipeline.take_terminal().is_none());
            assert!(matches!(
                pipeline
                    .start(1, Deadline(Instant::now() + Duration::from_secs(4)))
                    .unwrap(),
                StartOutcome::Recording
            ));
            let finished = pipeline.finish_dictation(1, &StageCancellation::default());
            let mut delivered_text: Option<String> = None;
            if mode == "hang" {
                assert!(!matches!(
                    finished,
                    Ok(StageOutcome::Delivered { .. })
                ));
                hang_recoveries += 1;
                assert!(pipeline.take_completion().is_none());
            } else {
                assert!(matches!(
                    finished,
                    Ok(StageOutcome::Delivered {
                        utterance_id: 1,
                        ..
                    })
                ));
                let (_, text) = pipeline.take_completion().unwrap();
                assert_eq!(text, "a blueberry pie ");
                if pipeline.take_completion().is_some() {
                    duplicates += 1;
                }
                delivered_text = Some(text);
            }
            pipeline.shutdown().unwrap();
            drop(pipeline);
            if let Some(text) = delivered_text {
                dispatch(&mut d, "a blue berry pie", &text);
                assert_eq!(d.clipboard.pastes, vec!["a blueberry pie "]);
                deliveries += d.clipboard.pastes.len();
            }
            disclosures += d
                .events
                .0
                .iter()
                .filter(|e| serde_json::to_string(e).unwrap().contains("blue"))
                .count();
        }
        let pids = fs::read_to_string(runtime.join("pids")).unwrap();
        let pids: Vec<u32> = pids.lines().map(|p| p.parse().unwrap()).collect();
        assert_eq!(pids.len(), if mode == "crash" { 2 } else { 1 });
        leaked += pids
            .iter()
            .filter(|p| Path::new(&format!("/proc/{p}")).exists())
            .count();
        fs::remove_dir_all(dir).unwrap();
        peak_fd = peak_fd.max(fd_count());
    }
    let after = fd_count();
    println!("{{\"complete\":true,\"cycles\":{},\"deliveries\":{},\"hang_recoveries\":{},\"leaked_children\":{},\"fd_growth\":{},\"duplicates\":{},\"disclosures\":{},\"timings\":{{\"elapsed_ms\":{}}}}}",cycles,deliveries,hang_recoveries,leaked,peak_fd.max(after).saturating_sub(before),duplicates,disclosures,started.elapsed().as_millis());
}
'''


# Keep each command in its own group for its deadline. A small supervisor
# watches a pipe owned only by this interpreter: even SIGKILL of the outer
# journey closes the pipe and causes the complete command group to be killed.
_SUPERVISOR = r"""
import ctypes, os, signal, subprocess, sys, threading
libc = ctypes.CDLL(None, use_errno=True)
if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
    error = ctypes.get_errno()
    raise OSError(error, os.strerror(error))
fd = int(sys.argv[1])
def watch_parent():
    while os.read(fd, 1):
        pass
    os.killpg(os.getpgrp(), signal.SIGKILL)
threading.Thread(target=watch_parent, daemon=True).start()
process = subprocess.Popen(sys.argv[2:])
returncode = process.wait()
while True:
    try:
        os.waitpid(-1, 0)
    except ChildProcessError:
        break
raise SystemExit(returncode)
"""


def run(command, timeout, **kwargs):
    read_fd, write_fd = os.pipe()
    try:
        process = subprocess.Popen(
            [sys.executable, '-c', _SUPERVISOR, str(read_fd), *command],
            start_new_session=True, pass_fds=(read_fd,), **kwargs,
        )
    except BaseException:
        os.close(write_fd)
        raise
    finally:
        os.close(read_fd)
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.communicate()
        raise
    finally:
        os.close(write_fd)
    if process.returncode:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        raise subprocess.CalledProcessError(process.returncode, command, stdout, stderr)
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def build_driver(directory):
    build_env = os.environ.copy()
    account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    build_env.setdefault('RUSTUP_HOME', str(account_home / '.rustup'))
    build_env.setdefault('CARGO_HOME', str(account_home / '.cargo'))
    result = run(
        ['cargo', 'build', '--offline', '--locked', '-p', 'vold', '--lib',
         '--features', 'native-capture', '--message-format=json'],
        cwd=ROOT, env=build_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        timeout=300,
    )
    libraries = []
    contract = []
    serde_json = []
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get('reason') == 'compiler-artifact' and message['target']['name'] == 'vold' and 'lib' in message['target']['kind']:
            libraries.extend(Path(p) for p in message['filenames'] if p.endswith('.rlib'))
        if message.get('reason') == 'compiler-artifact' and message['target']['name'] == 'vold_contract':
            contract.extend(Path(p) for p in message['filenames'] if p.endswith('.rlib'))
        if message.get('reason') == 'compiler-artifact' and message['target']['name'] == 'serde_json':
            serde_json.extend(Path(p) for p in message['filenames'] if p.endswith('.rlib'))
    if len(libraries) != 1 or len(contract) != 1 or len(serde_json) != 1:
        raise RuntimeError('could not identify vold library')
    source = directory / 'driver.rs'
    source.write_text(DRIVER)
    executable = directory / 'driver'
    run(['rustc', '--edition=2021', str(source), '--extern', f'vold={libraries[0]}', '--extern', f'vold_contract={contract[0]}', '--extern', f'serde_json={serde_json[0]}',
                    '-L', f"dependency={libraries[0].parent / 'deps'}", '-o', str(executable)],
                   cwd=ROOT, env=build_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    return executable


def pipeline_phase(directory, cycles):
    worker = directory / 'worker'
    worker.write_text(WORKER)
    worker.chmod(0o700)
    driver = build_driver(directory)
    result = run([str(driver), str(directory), str(cycles)], cwd=ROOT,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=1800)
    if result.stderr:
        raise RuntimeError('journey driver wrote unexpected diagnostics')
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--cycles', type=int, required=True, choices=range(1, 2001))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='vold-soak-') as name:
        result = pipeline_phase(Path(name), args.cycles)
    print(json.dumps(result))
    hangs = sum(1 for c in range(args.cycles) if c % 10 == 8)
    ok = (result["complete"] and result["cycles"] == args.cycles
          and result["deliveries"] == args.cycles - hangs
          and result["hang_recoveries"] == hangs
          and not any(result[k] for k in ("leaked_children", "fd_growth", "duplicates", "disclosures")))
    return 0 if ok else 1


if __name__ == '__main__':
    raise SystemExit(main())
