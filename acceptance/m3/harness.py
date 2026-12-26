#!/usr/bin/env python3
"""M3 VoldStatusBar replay verifier and fail-closed live evidence validator (SRS §§5, 6, 9)."""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys

REQUIRED_M3_IDS = frozenset({'AT-12', 'AT-29', 'AT-30', 'AT-47', 'AT-53'})
FORBIDDEN_KEYS = frozenset({
    'text', 'transcript', 'raw_asr', 'final_text', 'clipboard_text',
    'clipboard_content', 'payload_bytes', 'raw_keys', 'keystrokes',
})

ROOT = pathlib.Path(__file__).resolve().parents[2]
UI_DIR = ROOT / 'ui' / 'VoldStatusBar'
DESIGN_MD = ROOT / 'docs' / 'design.md'
FIXTURES = pathlib.Path(__file__).resolve().parent / 'replay_fixtures.jsonl'

EXPECTED_QML_MARKERS = (
    'WlrLayershell.namespace: "vold-overlay"',
    'WlrLayershell.keyboardFocus: WlrKeyboardFocus.None',
    'mask: Region {}',
    'focusable: false',
    'reducedMotion',
)

EXPECTED_HEX_TOKENS = (
    '#262626', '#393939', '#f4f4f4', '#c6c6c6',
    '#4589ff', '#a56eff', '#33b1ff',
    '#42be65', '#f1c21b', '#fa4d56',
)


def record_digest(record):
    body = {k: v for k, v in record.items() if k != 'digest'}
    encoded = json.dumps(
        body, sort_keys=True, separators=(',', ':'), ensure_ascii=False, allow_nan=False
    ).encode()
    return hashlib.sha256(encoded).hexdigest()


def _check_no_forbidden_keys(obj, path='$'):
    if isinstance(obj, dict):
        for key, value in obj.items():
            if key in FORBIDDEN_KEYS:
                raise ValueError(f'forbidden sensitive field at {path}.{key}')
            _check_no_forbidden_keys(value, f'{path}.{key}')
    elif isinstance(obj, list):
        for idx, item in enumerate(obj):
            _check_no_forbidden_keys(item, f'{path}[{idx}]')


def approved_prototype_sha256(design_path=DESIGN_MD):
    text = design_path.read_text()
    if not re.search(r'^Status:\s*active$', text, re.M):
        raise ValueError('docs/design.md is not Status: active')
    match = re.search(r'^SHA-256:\s*`?([0-9a-f]{64})`?$', text, re.M)
    if not match:
        raise ValueError('missing approved prototype SHA-256 in docs/design.md')
    return match.group(1)


def verify_replay():
    """Run deterministic replay of all SRS §5 fixtures through the real JS spec/reducer."""
    qml_text = (UI_DIR / 'VoldStatusBar.qml').read_text()
    for marker in EXPECTED_QML_MARKERS:
        if marker not in qml_text:
            raise ValueError(f'missing QML contract marker: {marker}')

    spec_src = (UI_DIR / 'StatusSpec.js').read_text()
    for hex_tok in EXPECTED_HEX_TOKENS:
        if hex_tok not in spec_src:
            raise ValueError(f'missing Carbon token {hex_tok} in StatusSpec.js')

    # Verify zero external URLs across UI files (R2).
    for ui_file in UI_DIR.iterdir():
        if ui_file.is_file() and ui_file.suffix in ('.qml', '.js', '.json'):
            if re.search(r'https?://', ui_file.read_text()):
                raise ValueError(f'external URL forbidden in {ui_file.name}')

    script = r"""
const fs = require('fs');
const vm = require('vm');
const specPath = process.argv[1];
const reducerPath = process.argv[2];
const fixturesPath = process.argv[3];

function loadPragmaLib(filePath, extra) {
  const raw = fs.readFileSync(filePath, 'utf8').replace(/^\s*\.pragma library\s*\n/, '');
  const sandbox = Object.assign({ module: { exports: {} }, exports: {}, console }, extra || {});
  vm.runInNewContext(raw, sandbox, { filename: filePath });
  return sandbox.module.exports;
}

const Spec = loadPragmaLib(specPath);
const Reducer = loadPragmaLib(reducerPath, { require: () => Spec });

const lines = fs.readFileSync(fixturesPath, 'utf8').trim().split('\n').map(l => JSON.parse(l));
let model = Reducer.createInitialState();
const outcomesSeen = new Set();
const chunkCopies = [];
let warmupClearedByComplete = false;

for (const ev of lines) {
  const res = Reducer.applyEvent(model, ev, ['eDP-1', 'DP-1'], Spec);
  model = res.model;
  if (ev.event === 'state_snapshot' && ev.state === 'LISTENING_PTT') {
    if (model.copy !== 'Listening' || model.profile !== 'code' || model.output !== 'eDP-1') {
      throw new Error('AT-12 snapshot reconnect failed');
    }
  }
  if (ev.event === 'chunk_progress') {
    chunkCopies.push(model.copy);
  }
  if (ev.event === 'utterance_completed') {
    outcomesSeen.add(ev.outcome);
    const expected = Spec.OUTCOMES[ev.outcome];
    if (!expected) throw new Error('unknown outcome: ' + ev.outcome);
    if (model.copy !== expected.copy || model.accent !== expected.accent || res.outcome_duration_ms !== expected.duration_ms) {
      throw new Error('AT-30 mismatch for ' + ev.outcome);
    }
    if (model.fallback_badge !== Boolean(ev.fallback_used)) {
      throw new Error('AT-30 fallback badge mismatch for ' + ev.outcome);
    }
    if (ev.outcome === 'NO_TARGET_WINDOW' && model.output !== 'DP-1') {
      throw new Error('AT-53 cross-monitor routing failed');
    }
  }
}

// AT-29: ordered chunk progress copies
const expectedChunks = ['Formatting 1/3...', 'Formatting 2/3...', 'Formatting 3/3...'];
if (JSON.stringify(chunkCopies) !== JSON.stringify(expectedChunks)) {
  throw new Error('AT-29 chunk copies mismatch: ' + JSON.stringify(chunkCopies));
}

// AT-47: independent notice clearing on utterance_completed even without transient_cleared
let m47 = Reducer.createInitialState();
m47 = Reducer.applyEvent(m47, { event: 'transient_notice', code: 'COLD_WARMUP', utterance_id: 99, duration_ms: null, output: 'eDP-1' }, ['eDP-1'], Spec).model;
if (m47.active_notices.length !== 1) throw new Error('AT-47 notice did not open');
m47 = Reducer.applyEvent(m47, { event: 'utterance_completed', utterance_id: 99, outcome: 'PASTE_DISPATCHED', destination: 'window_paste', fallback_used: true, fallback_reason: 'llm_unavailable', fallback_chunks: 1, total_chunks: 1, output: 'eDP-1', duration_ms: 1200 }, ['eDP-1'], Spec).model;
if (m47.active_notices.length !== 0 || !m47.fallback_badge || m47.copy !== 'Text sent.') {
  throw new Error('AT-47 independent notice clear failed');
}
warmupClearedByComplete = true;

// Worker warm-up survives recording completion and short-lived notices.
let cold = Reducer.createInitialState();
function feed(event) {
  cold = Reducer.applyEvent(cold, event, ['eDP-1'], Spec).model;
}
feed({event:'state_snapshot', state:'IDLE'});
feed({event:'transient_notice', code:'COLD_WARMUP', utterance_id:0, duration_ms:null});
if (cold.copy !== 'Warming up...' || cold.detail || Reducer.barBadge(cold).chip !== 'WARMING') throw new Error('idle warm-up missing');
feed({event:'state_changed', state:'LISTENING_TOGGLE', utterance_id:1});
feed({event:'transient_notice', code:'COLD_WARMUP', utterance_id:1, duration_ms:null});
for (let n=1; n<=10; n++) feed({event:'transient_notice', code:'BUSY', utterance_id:n, duration_ms:1500});
if (!cold.show_waveform || cold.detail !== 'Warming up...') throw new Error('warm-up hidden while recording');
feed({event:'state_changed', state:'TRANSCRIBING', utterance_id:1});
if (!cold.show_progress || cold.detail !== 'Warming up...') throw new Error('warm-up hidden while processing');
feed({event:'utterance_completed', outcome:'NO_SPEECH', utterance_id:1});
if (!cold.outcome_view || cold.detail !== 'Warming up...') throw new Error('completion cleared worker warm-up');
cold = Reducer.dismissOutcome(cold, Spec);
cold = Reducer.expireNotices(cold, Spec, Date.now()+60000);
if (cold.copy !== 'Warming up...' || cold.detail) throw new Error('warm-up expired early');
feed({event:'transient_cleared', code:'COLD_WARMUP', utterance_id:0});
if (cold.visible || cold.detail) throw new Error('warm-up stuck on ready');
feed({event:'transient_notice', code:'SPEECH_PAUSED', utterance_id:0, duration_ms:5000});
if (!cold.visible || !cold.copy.includes('paused')) throw new Error('missing failure');
cold = Reducer.expireNotices(cold, Spec, Date.now()+6000);
if (cold.visible) throw new Error('stuck failure');

// Sensitive app_id masking defense-in-depth
let ms = Reducer.createInitialState();
ms = Reducer.applyEvent(ms, { event: 'state_snapshot', state: 'LISTENING_PTT', mode: 'ptt', utterance_id: 1, profile: 'default', app_id: 'secret-app', sensitive: true, output: 'eDP-1' }, ['eDP-1'], Spec).model;
if (ms.app_id !== null) throw new Error('sensitive app_id leak');

// Ensure all 30 outcomes were exercised.
const allOutcomes = Object.keys(Spec.OUTCOMES);
const missing = allOutcomes.filter(o => !outcomesSeen.has(o));
if (missing.length > 0) throw new Error('missing outcomes in replay fixtures: ' + missing.join(','));

console.log(JSON.stringify({ ok: true, outcomes: allOutcomes.length, transients: Object.keys(Spec.TRANSIENTS).length, warmupClearedByComplete }));
"""
    proc = subprocess.run(
        ['node', '-e', script, str(UI_DIR / 'StatusSpec.js'), str(UI_DIR / 'EventReducer.js'), str(FIXTURES)],
        capture_output=True,
        text=True,
        timeout=10,
    )
    if proc.returncode != 0:
        raise ValueError(f'replay failed: {proc.stderr.strip() or proc.stdout.strip()}')
    return json.loads(proc.stdout.strip())


def _qml_block(source, start):
    """Copy one brace-balanced QML block from the production source."""
    opening = source.index('{', start)
    depth = 0
    for pos in range(opening, len(source)):
        depth += (source[pos] == '{') - (source[pos] == '}')
        if depth == 0:
            return source[start:pos + 1]
    raise ValueError('unbalanced QML block')


def exercise_private_socket_eof():
    """Exercise production socket handlers in isolated offscreen QML wrappers."""
    import os
    import shutil
    import select
    import socket
    import tempfile
    import threading
    import time

    names = ('VoldStatusBar', 'VoldBarWidget', 'VoldDashboardContent', 'tray-shell')
    with tempfile.TemporaryDirectory() as tmp:
        base = pathlib.Path(tmp)
        runtime = base / 'runtime'
        (runtime / 'vold').mkdir(parents=True, mode=0o700)
        runtime.chmod(0o700)
        for name in ('StatusSpec.js', 'EventReducer.js'):
            shutil.copyfile(UI_DIR / name, base / name)
        fake = base / 'voldctl'
        fake.write_text('''#!/usr/bin/python3
import json
print(json.dumps({'data': {'health': {'instance_id':'test','session':True,'capture':'ready','asr':'ready','cleanup':'ready','phase':'IDLE','elapsed_ms':0,'retry_ms':0,'last_failure':None,'learning_enabled':True,'last_teach':None,'can_undo':False,'reset_pending':False,'reset_count':0,'model_profile':None},'entries': [{'name': 'ready'}], 'gpu': {'used_mib': 3072, 'total_mib': 4096}, 'config': {'ui': {}}}}))
''')
        fake.chmod(0o700)
        errors = []
        counts = []
        invalid_times = []
        socket_paths = [runtime / ('vold/events%d.sock' % i) for i in range(4)]
        timeout_evidence = {}
        ready = threading.Event()

        def serve():
            try:
                for cycle in range(10):
                    class Servers:
                        def __init__(self):
                            self.sockets = []
                            self.timeout = 8
                            for path in socket_paths:
                                if path.exists(): path.unlink()
                                listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                                listener.bind(str(path))
                                path.chmod(0o600)
                                listener.listen(8)
                                self.sockets.append(listener)
                        def settimeout(self, timeout): self.timeout = timeout
                        def accept(self):
                            ready_sockets = select.select(self.sockets, [], [], self.timeout)[0]
                            if not ready_sockets: raise socket.timeout()
                            listener = ready_sockets[0]
                            peer, _ = listener.accept()
                            return peer, self.sockets.index(listener)
                        def close(self):
                            for listener in self.sockets: listener.close()
                    server = Servers()
                    ready.set()
                    peers = []
                    try:
                        if cycle == 0:
                            # Malformed first frame and missing snapshot are independent.
                            first = [server.accept()[0] for _ in names]
                            invalid_times.append(time.time() * 1000)
                            for peer in first:
                                peer.sendall(b'{bad\n')
                            waiting = {}
                            for _ in names:
                                peer, index = server.accept()
                                waiting[peer] = (index, time.monotonic())
                            for peer in first:
                                peer.close()
                            disconnected = {}
                            replacements = {}
                            deadline = time.monotonic() + 10
                            # Observe every peer and listener together: sequential recv
                            # timeouts hide early disconnects and retries. Monotonic
                            # bounds allow 250 ms early and 2.5 s scheduling tolerance.
                            while len(replacements) < len(names):
                                remaining = deadline - time.monotonic()
                                if remaining <= 0: raise ValueError('missing snapshot timing deadline')
                                readable = select.select(list(waiting) + server.sockets, [], [], remaining)[0]
                                if not readable: raise ValueError('missing snapshot timing deadline')
                                for ready_peer in readable:
                                    now = time.monotonic()
                                    if ready_peer in waiting:
                                        index, connected_at = waiting.pop(ready_peer)
                                        if ready_peer.recv(1) != b'': raise ValueError('unexpected data')
                                        elapsed = now - connected_at
                                        if not 4.75 <= elapsed <= 7.5: raise ValueError('surface %d snapshot timeout %.3f' % (index, elapsed))
                                        disconnected[index] = (now, elapsed)
                                        ready_peer.close()
                                    else:
                                        index = server.sockets.index(ready_peer)
                                        peer, _ = ready_peer.accept()
                                        if index not in disconnected: raise ValueError('surface %d retried before disconnect' % index)
                                        retry = now - disconnected[index][0]
                                        cadence = 1 if index == 0 else 1.5
                                        if not cadence - .25 <= retry <= cadence + 2.5: raise ValueError('surface %d timeout retry %.3f' % (index, retry))
                                        timeout_evidence[names[index]] = {'deadline_seconds': disconnected[index][1], 'retry_seconds': retry}
                                        replacements[index] = peer
                            peers = list(replacements.values())
                        else:
                            for _ in names:
                                peer, _ = server.accept()
                                peers.append(peer)
                        snapshot = {'event': 'state_snapshot', 'state': 'LISTENING_TOGGLE',
                                    'mode': 'toggle', 'utterance_id': cycle + 1,
                                    'profile': 'default', 'app_id': 'code',
                                    'sensitive': False, 'output': ''}
                        for peer in peers:
                            peer.sendall((json.dumps(snapshot) + '\n').encode())
                        if cycle == 0:
                            time.sleep(6)
                            if select.select(peers, [], [], 0)[0]:
                                raise ValueError('socket disconnected during valid idle silence')
                        time.sleep(1.0)
                        invalid = (b'{"event":"transient_notice","code":["COLD_WARMUP"],"utterance_id":1,"duration_ms":null,"output":""}\n', b'   \n', b'{"event":"unknown"}\n', b'{"event":"state_snapshot","state":"UNKNOWN"}\n', b'{"event":"audio_level","utterance_id":1,"rms":"oops"}\n')[cycle % 5]
                        if cycle == 0:
                            maximum = b'{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":18446744073709551615,"duration_ms":null,"output":""}\n'
                            cleared = b'{"event":"transient_cleared","code":"COLD_WARMUP","utterance_id":18446744073709551615}\n'
                            for peer in peers: peer.sendall(maximum + cleared)
                            time.sleep(.2)
                            invalid = b'{bad\n' + (json.dumps(dict(snapshot, event='state_changed', utterance_id=222)) + '\n').encode()
                        elif cycle == 1:
                            invalid = b'{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":18446744073709551616,"duration_ms":null,"output":""}\n'
                        elif cycle == 3:
                            invalid = b'{"event":"transient_notice","code":["COLD_WARMUP"],"code":"COLD_WARMUP","utterance_id":1,"duration_ms":null,"output":""}\n'
                        elif cycle == 2:
                            invalid = b'{"event":"transient_notice","code":"BUSY","utterance_id":1,"duration_ms":1500.00000000000001,"output":""}\n'
                        invalid_times.append(time.time() * 1000)
                        for peer in peers:
                            peer.sendall(invalid)
                        # One snapshot per connection. Keep old server sockets open until
                        # each client resubscribes; 4s includes 2.5s scheduling tolerance.
                        invalid_at = time.monotonic()
                        server.settimeout(4)
                        replacements = [server.accept()[0] for _ in names]
                        if time.monotonic() - invalid_at < 0.7:
                            raise ValueError('reconnect loop too fast')
                        if cycle == 0:
                            # A second malformed first frame follows immediately on the
                            # newly established connections, with the old peers still open.
                            invalid_times.append(time.time() * 1000)
                            for peer in replacements:
                                peer.sendall(b'{bad\n')
                            next_peers = [server.accept()[0] for _ in names]
                            for peer in replacements:
                                peer.close()
                            replacements = next_peers
                        snapshot['utterance_id'] = cycle + 101
                        for peer in replacements:
                            peer.sendall((json.dumps(snapshot) + '\n').encode())
                        time.sleep(1.0)
                        for peer in peers:
                            peer.close()
                        peers = replacements
                        server.settimeout(0.4)
                        try:
                            extra, _ = server.accept()
                            extra.close()
                            raise ValueError('unexpected additional connection')
                        except socket.timeout:
                            pass
                        counts.append(len(peers))
                    finally:
                        server.close()
                        for peer in peers:
                            peer.close()
                    time.sleep(0.3)
            except Exception as exc:
                errors.append(str(exc))
                ready.set()


        for index, name in enumerate(names):
            source = (UI_DIR / (name + '.qml')).read_text()
            sock_start = source.index('    Socket {\n        id: eventsSocket')
            socket_block = _qml_block(source, sock_start)
            methods = _qml_block(source, source.index('    function clearActivity('))
            methods += '\n' + _qml_block(source, source.index('    function validEvent('))
            methods += '\n' + _qml_block(source, source.index('    function validWire('))
            if name in ('VoldStatusBar', 'VoldBarWidget'):
                methods += '\n' + _qml_block(source, source.index('    function handleLine('))
            if name in ('VoldBarWidget', 'VoldDashboardContent'):
                procs = ('telemetryProc',) if name == 'VoldBarWidget' else ('statusProc', 'telemetryProc', 'outcomesProc', 'dictListProc', 'snipListProc', 'cfgGetProc')
                for func in ('startRead', 'cancelReads', 'refreshTelemetry' if name == 'VoldBarWidget' else 'refreshAll'):
                    methods += '\n' + _qml_block(source, source.index('    function ' + func + '('))
                if name == 'VoldDashboardContent':
                    for func in ('validHealth', 'acceptStatus'):
                        methods += '\n' + _qml_block(source, source.index('    function ' + func + '('))
                for proc in procs:
                    methods += '\n' + _qml_block(source, source.index('    Timer {\n        id: ' + proc + 'Deadline'))
                    methods += '\n' + _qml_block(source, source.index('    Process {\n        id: ' + proc + '\n'))
            if name == 'VoldStatusBar':
                methods += '\n    function connectedOutputNames() { return []; }'
            snapshot_block = _qml_block(source, source.index('    Timer {\n        id: snapshotTimer'))
            reconnect_block = _qml_block(source, source.index('    Timer {\n        id: reconnectTimer'))
            wrapper = """import QtQuick
import Quickshell
import Quickshell.Io
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer
Item {
    id: root
    property string socketPath: Quickshell.env("XDG_RUNTIME_DIR") + "/vold/eventsINDEX.sock"
    property var model: Reducer.createInitialState()
    property var badge: Reducer.barBadge(model)
    property string profileText: "default"
    function refreshTelemetry() {}
    function refreshAll() {}
    function cancelReads() {}
    Timer { id: outcomeTimer }
    Connections { target: eventsSocket; function onConnectedChanged() {
        console.log("CONNECTION INDEX " + eventsSocket.connected + " " + Date.now());
    } }
    Component.onCompleted: {
        var n = {event: "transient_notice", code: "COLD_WARMUP", utterance_id: 1, duration_ms: null, output: ""};
        var o = {event: "utterance_completed", utterance_id: 1, outcome: "PASTE_DISPATCHED", destination: "window_paste", fallback_used: false, fallback_reason: null, fallback_chunks: 0, total_chunks: 1, output: "", duration_ms: 1200};
        var ok = root.validEvent(n) && root.validEvent(o);
        for (var bad of [["COLD_WARMUP"], "toString", "constructor", " COLD_WARMUP "]) { n.code = bad; ok = ok && !root.validEvent(n); }
        for (var badOutcome of [["PASTE_DISPATCHED"], "toString", "constructor", " PASTE_DISPATCHED "]) { o.outcome = badOutcome; ok = ok && !root.validEvent(o); }
        n.code = "COLD_WARMUP"; n.duration_ms = 42; ok = ok && !root.validEvent(n);
        o.outcome = "PASTE_DISPATCHED"; o.duration_ms = 42; ok = ok && !root.validEvent(o);
        ok = ok && !root.validWire('{"code":1,"c' + String.fromCharCode(92) + 'u006fde":2}');
        ok = ok && root.validWire('{"profile":"code","app_id":"code"}');
        ok = ok && !root.validWire('{"duration_ms":1500.00000000000001}');
        console.log("VALIDATION INDEX " + ok);
    }
    onModelChanged: console.log("SURFACE INDEX " + model.state + " notices=" + model.active_notices.length + " utterance=" + model.utterance_id)
""".replace('INDEX', str(index)) + methods + '\n' + socket_block + '\n' + snapshot_block + '\n' + reconnect_block + '\n}\n'
            if index in (1, 2):
                wrapper = wrapper.replace('    function refreshTelemetry() {}\n', '' if index == 1 else '    function refreshTelemetry() {}\n').replace('    function refreshAll() {}\n', '' if index == 2 else '    function refreshAll() {}\n').replace('    function cancelReads() {}\n', '')
                props = '''
    property bool recoveryRefreshPending: false
    property int refreshEpoch: 0
    property bool dirty: false
    property var cfg: null
    property string cfgPath: ""
    property bool reducedMotion: false
    property int cfgVersion: 0
    property var doctorChecks: []
    property var healthData: null
 property string healthError: ""
 property double healthReceivedAt: 0
 property bool doctorOnline: !!healthData && !!healthData.session
 property bool restartVerifying: false
 property string verification: ""
 Timer { id: healthExpiry }
    property string dataControlName: "unknown"
    property string vramText: "—"
    property string gpuName: "NVIDIA CUDA"
    property string modelProfileText: ""
    property var outcomesList: []
    property var dictEntries: []
    property var snippetEntries: []
    Timer { interval: 100; running: true; repeat: true; property string previous: ""; onTriggered: {
       var current = root.model.state + " " + root.doctorOnline + " " + root.vramText + " " + root.dictEntries.length + " " + root.snippetEntries.length + " " + root.outcomesList.length;
       if (current !== previous) { previous = current; console.log("READS INDEX " + current); }
    } }
'''.replace('INDEX', str(index))
                wrapper = wrapper.replace('    id: root\n', '    id: root\n' + props, 1)
            (base / ('Surface%d.qml' % index)).write_text(wrapper)
        shell = """import QtQuick
import Quickshell
ShellRoot {
    Surface0 { id: a }
    Surface1 { id: b }
    Surface2 { id: c }
    Surface3 { id: d }
    Timer { interval: 75000; running: true; onTriggered: Qt.quit() }
}
"""
        (base / 'shell.qml').write_text(shell)
        worker = threading.Thread(target=serve, daemon=True)
        worker.start()
        if not ready.wait(8):
            raise ValueError("private socket server did not start")
        env = {'PATH': tmp + ':/usr/bin:/bin', 'HOME': tmp, 'XDG_RUNTIME_DIR': str(runtime),
               'XDG_CONFIG_HOME': tmp, 'XDG_CACHE_HOME': tmp, 'QT_QPA_PLATFORM': 'offscreen'}
        try:
            proc = subprocess.run(['/usr/sbin/qs', '-p', str(base / 'shell.qml'), '--no-color'],
                                  env=env, capture_output=True, text=True, timeout=80)
        finally:
            worker.join(timeout=5)
        output = proc.stdout + proc.stderr
        if errors or proc.returncode or worker.is_alive() or counts != [4] * 10:
            raise ValueError('private socket exercise failed: ' + str(errors) + output)
        surface_summary = {}
        for index in range(4):
            if "VALIDATION %d true" % index not in output:
                raise ValueError("invalid code validation on surface %d" % index)
            notice_lines = re.findall(r'SURFACE ' + str(index) + r' \w+ notices=([1-9]\d*) utterance=(\d+)', output)
            if notice_lines != [('1', '1')]:
                raise ValueError('u64 boundary notice mismatch on surface %d: %s' % (index, notice_lines))
            utterances = [int(value) for value in re.findall(
                r'SURFACE ' + str(index) + r' LISTENING_TOGGLE notices=0 utterance=(\d+)', output)]
            utterances = [value for i, value in enumerate(utterances) if i == 0 or value != utterances[i - 1]]
            expected = [value for cycle in range(10) for value in (cycle + 1, cycle + 101)]
            if utterances != expected:
                raise ValueError('surface %d utterances: %s' % (index, utterances))
            events = [(state == 'true', int(stamp)) for state, stamp in
                      re.findall(r'CONNECTION ' + str(index) + r' (true|false) (\d+)', output)]
            delays = []
            # Retry timers are 1s for overlay and 1.5s for others. Allow 250ms
            # early timer jitter and 2.5s late scheduling tolerance.
            cadence = 1000 if index == 0 else 1500
            for sent in invalid_times:
                disconnects = [ts for state, ts in events if not state and sent - 50 <= ts <= sent + 2500]
                if not disconnects:
                    raise ValueError('surface %d did not disconnect after invalid frame' % index)
                disconnected = disconnects[0]
                connected = next((ts for state, ts in events if state and ts > disconnected), None)
                if connected is None or not cadence - 250 <= connected - disconnected <= cadence + 2500:
                    raise ValueError('surface %d retry outside bounds: %s' % (index, (disconnected, connected)))
                delays.append(connected - disconnected)
            surface_summary[names[index]] = {'invalid_retries_ms': delays, 'initial_ids': list(range(1, 11)), 'recovered_ids': list(range(101, 111))}
            states = re.findall(r'SURFACE ' + str(index) + r' (\w+)', output)
            states = [state for i, state in enumerate(states) if i == 0 or state != states[i - 1]]
            while states and states[0] == 'IDLE':
                states.pop(0)
            if states != ['LISTENING_TOGGLE', 'IDLE', 'LISTENING_TOGGLE', 'IDLE'] * 10:
                raise ValueError('surface %d transitions: %s' % (index, states))
        dashboard_reads = re.findall(r'READS 2 (.+)', output)
        bar_reads = re.findall(r'READS 1 (.+)', output)
        if dashboard_reads.count('IDLE false — 0 0 0') < 10 or bar_reads.count('IDLE false — 0 0 0') < 10:
            raise ValueError('readings were not cleared on invalid frames: ' + repr((dashboard_reads, bar_reads)))
        if sum('LISTENING_TOGGLE true 3.0 / 4.0 GiB 1 1 1' in line for line in dashboard_reads) < 20:
            raise ValueError('dashboard did not restore health, telemetry and lists on the same socket: ' + repr(dashboard_reads))
        if sum('LISTENING_TOGGLE false 3.0 / 4.0 GiB' in line for line in bar_reads) < 20:
            raise ValueError('bar did not restore telemetry on the same socket: ' + repr(bar_reads))
        return {'restarts': len(counts), 'connections_per_restart': counts,
                'transitions_per_surface': 40, 'surface_evidence': surface_summary, 'invalid_frames': len(invalid_times), 'snapshot_timeout': timeout_evidence, 'idle_silence': True}



def exercise_private_refreshes():
    """Run the real read-only refresh blocks with a temporary fake voldctl."""
    import os
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        base = pathlib.Path(tmp)
        fake = base / 'voldctl'
        fake.write_text("#!/usr/bin/python3\nimport os,sys,time,json\nwith open(os.environ['FAKE_LOG'],'a') as f: f.write(' '.join(sys.argv[1:])+'\\n')\ntime.sleep(0.5 if os.environ.get('FAKE_FAST') else 7)\nif os.environ.get('FAKE_MALFORMED'): print('{bad'); sys.exit(0)\nprint(json.dumps({'data': {'config': {'ui': {}}, 'entries': [], 'gpu': {'used_mib': 1, 'total_mib': 2}}}))\n")
        fake.chmod(0o700)
        names = ('statusProc', 'telemetryProc', 'outcomesProc', 'dictListProc', 'snipListProc', 'cfgGetProc')
        for kind, filename, procs in ((0, 'VoldDashboardContent.qml', names), (1, 'VoldBarWidget.qml', ('telemetryProc',))):
            source = (UI_DIR / filename).read_text()
            blocks = []
            if kind == 0:
                for func in ('validHealth', 'acceptStatus'):
                    blocks.append(_qml_block(source, source.index('    function ' + func + '(')))
            for func in ('startRead', 'cancelReads'):
                blocks.append(_qml_block(source, source.index('    function ' + func + '(')))
            for proc in procs:
                blocks.append(_qml_block(source, source.index('    Timer {\n        id: ' + proc + 'Deadline')))
                blocks.append(_qml_block(source, source.index('    Process {\n        id: ' + proc + '\n')))
            starts = ''.join('root.startRead(%s, %sDeadline); root.startRead(%s, %sDeadline);' % (p, p, p, p) for p in procs)
            states = ' && '.join('!%s.running && %s.epoch === -1' % (p, p) for p in procs)
            starts += ' root.startRead(cfgGetProc, cfgGetProcDeadline);' if kind == 0 else ''
            qml = """import QtQuick
import Quickshell
import Quickshell.Io
Item {
 id: root
 property int refreshEpoch: 0
 property bool dirty: true
 property var cfg: ({sentinel: true})
 property string cfgPath: ""
 property bool reducedMotion: false
 property int cfgVersion: 0
 property var doctorChecks: []
 property var healthData: null
 property string healthError: ""
 property double healthReceivedAt: 0
 property bool doctorOnline: !!healthData && !!healthData.session
 property bool restartVerifying: false
 property string verification: ""
 Timer { id: healthExpiry }
 property string dataControlName: "unknown"
 property string vramText: "—"
 property string gpuName: "NVIDIA CUDA"
 property string modelProfileText: ""
 property var outcomesList: []
 property var dictEntries: []
 property var snippetEntries: []
 property string profileText: "default"
 function startAll() { STARTS }
 function timedOut() { return STATES; }
 function startTelemetry() { root.startRead(telemetryProc, telemetryProcDeadline); }
 function readConfig() { root.startRead(cfgGetProc, cfgGetProcDeadline); }
 BLOCKS
}
""".replace('STARTS', starts).replace('STATES', states).replace('BLOCKS', '\n'.join(blocks))
            if kind == 1:
                qml = qml.replace('root.startRead(cfgGetProc, cfgGetProcDeadline);', '')
            (base / ('Refresh%d.qml' % kind)).write_text(qml)
        (base / 'shell.qml').write_text("""import QtQuick
import Quickshell
ShellRoot {
 Refresh0 { id: dash }
 Refresh1 { id: bar }
 Component.onCompleted: { dash.healthData = { session: true }; dash.vramText = "3.0 / 4.0 GiB"; bar.vramText = "3.0 / 4.0 GiB"; dash.startAll(); bar.startAll() }
 Timer { interval: 6000; running: true; onTriggered: { console.log("REFRESH_RESULT " + dash.timedOut() + " " + bar.timedOut() + " " + dash.cfg.sentinel + " " + dash.doctorOnline + " " + dash.vramText + " " + bar.vramText); Qt.quit() } }
}
""")
        env = {'PATH': tmp, 'HOME': tmp, 'XDG_RUNTIME_DIR': tmp, 'XDG_CONFIG_HOME': tmp,
               'XDG_CACHE_HOME': tmp, 'QT_QPA_PLATFORM': 'offscreen', 'FAKE_LOG': str(base / 'calls')}
        proc = subprocess.run(['/usr/sbin/qs', '-p', str(base / 'shell.qml'), '--no-color'],
                              env=env, capture_output=True, text=True, timeout=10)
        output = proc.stdout + proc.stderr
        calls = (base / 'calls').read_text().splitlines() if (base / 'calls').exists() else []
        if proc.returncode or 'REFRESH_RESULT true true true false — —' not in output or len(calls) != 7 or calls.count('status') != 1 or any(c.startswith('doctor') for c in calls):
            raise ValueError('private refresh exercise failed: ' + repr(calls) + output)
        env['FAKE_FAST'] = '1'
        env['FAKE_MALFORMED'] = '1'
        malformed = subprocess.run(['/usr/sbin/qs', '-p', str(base / 'shell.qml'), '--no-color'],
                                   env=env, capture_output=True, text=True, timeout=10)
        malformed_output = malformed.stdout + malformed.stderr
        if malformed.returncode or 'false — —' not in malformed_output:
            raise ValueError('private malformed refresh exercise failed: ' + malformed_output)
        del env['FAKE_MALFORMED']
        (base / 'shell.qml').write_text("""import QtQuick
import Quickshell
ShellRoot {
 Refresh0 { id: dash }
 Component.onCompleted: dash.readConfig()
 Timer { interval: 1200; running: true; onTriggered: { console.log("DIRTY " + dash.cfg.sentinel); dash.dirty = false; dash.readConfig() } }
 Timer { interval: 2400; running: true; onTriggered: { console.log("CLEAN " + (dash.cfg.sentinel === undefined) + " " + dash.cfgVersion); Qt.quit() } }
}
""")
        env['FAKE_FAST'] = '1'
        fast = subprocess.run(['/usr/sbin/qs', '-p', str(base / 'shell.qml'), '--no-color'],
                              env=env, capture_output=True, text=True, timeout=6)
        fast_output = fast.stdout + fast.stderr
        if fast.returncode or 'DIRTY true' not in fast_output or 'CLEAN true 1' not in fast_output:
            raise ValueError('private config exercise failed: ' + fast_output)
        fake.write_text("""#!/usr/bin/python3
import os, time, json
path = os.environ['FAKE_LOG']
try:
    with open(path) as f: n = len(f.readlines())
except FileNotFoundError:
    n = 0
with open(path, 'a') as f: f.write('telemetry\\n')
if n in (0, 2):
    if os.fork():
        time.sleep(7)
        raise SystemExit
    time.sleep(0.7)
else:
    time.sleep(0.3)
print(json.dumps({'data': {'gpu': {'used_mib': 1024, 'total_mib': 2048}}}), flush=True)
""")
        fake.chmod(0o700)
        (base / 'calls').unlink()
        (base / 'shell.qml').write_text("""import QtQuick
import Quickshell
ShellRoot {
 Refresh0 { id: dash }
 Refresh1 { id: bar }
 Component.onCompleted: dash.startTelemetry()
 Timer { interval: 200; running: true; onTriggered: dash.cancelReads() }
 Timer { interval: 1400; running: true; onTriggered: { console.log("DASH_STALE " + dash.vramText); dash.startTelemetry() } }
 Timer { interval: 2400; running: true; onTriggered: { console.log("DASH_CURRENT " + dash.vramText); bar.startTelemetry() } }
 Timer { interval: 2600; running: true; onTriggered: bar.cancelReads() }
 Timer { interval: 3800; running: true; onTriggered: { console.log("BAR_STALE " + bar.vramText); bar.startTelemetry() } }
 Timer { interval: 4800; running: true; onTriggered: { console.log("BAR_CURRENT " + bar.vramText); Qt.quit() } }
}
""")
        stale = subprocess.run(['/usr/sbin/qs', '-p', str(base / 'shell.qml'), '--no-color'],
                               env=env, capture_output=True, text=True, timeout=8)
        stale_output = stale.stdout + stale.stderr
        for expected in ('DASH_STALE —', 'DASH_CURRENT 1.0 / 2.0 GiB',
                         'BAR_STALE —', 'BAR_CURRENT 1.0 / 2.0 GiB'):
            if stale.returncode or expected not in stale_output:
                raise ValueError('private stale refresh exercise failed: ' + stale_output)
        return {'automatic_doctor': 0, 'requests': len(calls), 'timeout_processes': 7, 'dirty_config_guard': True,
                'clean_config_refresh': True, 'stale_telemetry_guard': True}


def verify_evidence(evidence, expected_proto_sha=None):
    if not isinstance(evidence, dict):
        raise ValueError('evidence must be an object')
    _check_no_forbidden_keys(evidence)
    if evidence.get('schema') != 1:
        raise ValueError('unsupported evidence schema')
    if evidence.get('digest') != record_digest(evidence):
        raise ValueError('evidence digest mismatch')

    rev = evidence.get('git_revision')
    if not isinstance(rev, str) or not rev.strip():
        raise ValueError('missing git_revision')

    expected_sha = expected_proto_sha or approved_prototype_sha256()
    if evidence.get('prototype_sha256') != expected_sha:
        raise ValueError('prototype_sha256 does not match docs/design.md')

    results = evidence.get('results')
    if not isinstance(results, dict):
        raise ValueError('missing results map')

    missing = sorted(REQUIRED_M3_IDS - set(results.keys()))
    if missing:
        raise ValueError(f'missing required M3 test results: {", ".join(missing)}')

    failed = sorted(tid for tid in REQUIRED_M3_IDS if results.get(tid) != 'pass')
    if failed:
        raise ValueError(f'failing M3 tests: {", ".join(failed)}')

    return {
        'm3_pass': True,
        'git_revision': rev,
        'passed_count': len(REQUIRED_M3_IDS),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D M3 overlay replay & evidence verifier')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--self-test', action='store_true')
    group.add_argument('--replay', action='store_true')
    group.add_argument('--private-reconnect', action='store_true', help='run isolated socket and refresh checks')
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    args = parser.parse_args(argv)

    if args.private_reconnect:
        print(json.dumps({'socket': exercise_private_socket_eof(), 'refresh': exercise_private_refreshes()}, sort_keys=True))
        return 0

    if args.replay:
        print(json.dumps(verify_replay(), sort_keys=True))
        return 0

    if args.self_test:
        verify_replay()
        import unittest
        here = pathlib.Path(__file__).resolve().parent
        suite = unittest.defaultTestLoader.discover(str(here), pattern='test_*.py')
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    path = pathlib.Path(args.verify)
    if not path.is_file():
        print(json.dumps({'m3_pass': False, 'status': 'missing m3 acceptance evidence'}, sort_keys=True))
        return 1
    try:
        evidence = json.loads(path.read_text())
        print(json.dumps(verify_evidence(evidence), sort_keys=True))
        return 0
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({'m3_pass': False, 'status': str(exc)}, sort_keys=True))
        return 1


if __name__ == '__main__':
    sys.exit(main())
