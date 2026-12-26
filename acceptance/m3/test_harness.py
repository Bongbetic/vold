import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import harness


def make_m3_evidence(overrides=None):
    proto_sha = harness.approved_prototype_sha256()
    ev = {
        'schema': 1,
        'git_revision': 'deadbeef',
        'prototype_sha256': proto_sha,
        'results': {tid: 'pass' for tid in sorted(harness.REQUIRED_M3_IDS)},
    }
    if overrides:
        ev.update(overrides)
    ev['digest'] = harness.record_digest(ev)
    return ev


class M3HarnessTests(unittest.TestCase):
    def test_replay_passes_all_36_srs_rows(self):
        out = harness.verify_replay()
        self.assertTrue(out['ok'])
        self.assertEqual(out['outcomes'], 33)
        self.assertEqual(out['transients'], 5)
        self.assertTrue(out['warmupClearedByComplete'])

    def test_valid_m3_evidence(self):
        res = harness.verify_evidence(make_m3_evidence())
        self.assertTrue(res['m3_pass'])
        self.assertEqual(res['passed_count'], 5)

    def test_rejects_missing_id(self):
        ev = make_m3_evidence()
        del ev['results']['AT-47']
        ev['digest'] = harness.record_digest(ev)
        with self.assertRaisesRegex(ValueError, 'AT-47'):
            harness.verify_evidence(ev)

    def test_rejects_wrong_prototype_sha(self):
        ev = make_m3_evidence({'prototype_sha256': '0' * 64})
        with self.assertRaisesRegex(ValueError, 'prototype_sha256'):
            harness.verify_evidence(ev)

    def test_rejects_forbidden_field(self):
        ev = make_m3_evidence({'transcript': 'secret'})
        with self.assertRaisesRegex(ValueError, 'forbidden'):
            harness.verify_evidence(ev)

    def test_v11_reducer_resets_rms_and_bar_badge(self):
        import json, pathlib, subprocess
        spec_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/StatusSpec.js').read_text().replace('.pragma library', '')
        red_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/EventReducer.js').read_text().replace('.pragma library', '').replace('require("./StatusSpec.js")', 'Spec')
        script = f"""
        const Spec = (function() {{ const module = {{ exports: {{}} }}; {spec_src}; return module.exports; }})();
        const Reducer = (function() {{ const module = {{ exports: {{}} }}; {red_src}; return module.exports; }})();
        let m = Reducer.createInitialState();
        if (Reducer.barBadge(m).chip !== "UNKNOWN") throw new Error("expected unknown until snapshot");
        m = Reducer.applyEvent(m, {{event: "state_snapshot", state: "IDLE"}}, [], Spec).model;
        m = Reducer.applyEvent(m, {{ event: 'state_changed', state: 'LISTENING_TOGGLE', mode: 'toggle', utterance_id: 7, profile: 'default', app_id: 'code', sensitive: false, output: 'eDP-1' }}, ['eDP-1'], Spec).model;
        if (Reducer.barBadge(m).label !== 'V.O.L.D. · REC') throw new Error('expected REC badge');
        m = Reducer.applyEvent(m, {{ event: 'audio_level', utterance_id: 7, rms: 0.72 }}, ['eDP-1'], Spec).model;
        if (Math.abs(m.rms - 0.72) > 1e-6) throw new Error('rms did not update');
        m = Reducer.applyEvent(m, {{ event: 'state_changed', state: 'TRANSCRIBING', mode: 'toggle', utterance_id: 7, profile: 'default', app_id: 'code', sensitive: false, output: 'eDP-1' }}, ['eDP-1'], Spec).model;
        if (m.rms !== 0.0) throw new Error('rms did not reset on TRANSCRIBING');
        if (Reducer.barBadge(m).label !== 'V.O.L.D. · RUN') throw new Error('expected RUN badge');
        m = Reducer.applyEvent(m, {{ event: 'utterance_completed', utterance_id: 7, outcome: 'CANCELLED', destination: 'discarded', fallback_used: false, fallback_reason: null, fallback_chunks: 0, total_chunks: 1, output: 'eDP-1', duration_ms: 1500 }}, ['eDP-1'], Spec).model;
        if (m.rms !== 0.0 || Reducer.barBadge(m).label !== 'V.O.L.D. · IDLE') throw new Error('expected IDLE reset');
        console.log(JSON.stringify({{ ok: true }}));
        """
        out = subprocess.check_output(['node', '-e', script], text=True)
        self.assertTrue(json.loads(out)['ok'])


QML_SOCKET_CLIENTS = (
    'ui/VoldStatusBar/VoldStatusBar.qml',
    'ui/VoldStatusBar/VoldBarWidget.qml',
    'ui/VoldStatusBar/VoldDashboardContent.qml',
    'ui/VoldStatusBar/tray-shell.qml',
)


def _qml_blocks(src, header_regex):
    """Return the brace-balanced bodies of every block whose header matches."""
    import re
    bodies = []
    for m in re.finditer(header_regex + r'\s*\{', src):
        start = m.end()
        depth = 1
        i = start
        while i < len(src) and depth:
            if src[i] == '{':
                depth += 1
            elif src[i] == '}':
                depth -= 1
            i += 1
        bodies.append(src[start:i - 1])
    return bodies


def _events_socket_block(test, src, rel):
    socks = [b for b in _qml_blocks(src, r'\bSocket') if 'id: eventsSocket' in b]
    test.assertEqual(len(socks), 1, f'{rel}: expected one eventsSocket Socket block')
    return socks[0]


class T3ReconnectTests(unittest.TestCase):
    def _src(self, rel):
        return (harness.ROOT / rel).read_text()

    def test_ac9_reconnect_timer_repeats_while_disconnected(self):
        import re
        for rel in QML_SOCKET_CLIENTS:
            with self.subTest(file=rel):
                src = self._src(rel)
                timers = [b for b in _qml_blocks(src, r'\bTimer')
                          if re.search(r'eventsSocket\.connected\s*=\s*true', b)]
                self.assertEqual(len(timers), 1, f'{rel}: expected one reconnect Timer')
                body = timers[0]
                self.assertRegex(body, r'\brepeat\s*:\s*true\b', f'{rel}: reconnect Timer must repeat')
                self.assertNotRegex(body, r'\brepeat\s*:\s*false\b')
                self.assertRegex(body, r'\brunning\s*:\s*!\s*eventsSocket\.connected\b',
                                 f'{rel}: reconnect Timer must run while socket is disconnected')

    def test_ac9_socket_has_no_on_error_handler_writing_connected(self):
        # Quickshell 0.3.2 segfaults when onError sets connected = false after
        # PeerClosedError, and connected = true in onError is a spin loop. The
        # repeating reconnect Timer alone provides continuous retry.
        import re
        for rel in QML_SOCKET_CLIENTS:
            with self.subTest(file=rel):
                sock = _events_socket_block(self, self._src(rel), rel)
                bodies = _qml_blocks(sock, r'\bonError\s*:')
                bodies += re.findall(r'\bonError\s*:\s*([^{\n][^\n]*)', sock)
                for body in bodies:
                    self.assertNotRegex(body, r'\bconnected\s*=(?!=)',
                                        f'{rel}: onError must not write connected')

    def test_ac10_widget_and_dashboard_refresh_on_reconnect(self):
        import re
        for rel, call in (('ui/VoldStatusBar/VoldBarWidget.qml', 'refreshTelemetry'),
                          ('ui/VoldStatusBar/VoldDashboardContent.qml', 'refreshAll')):
            with self.subTest(file=rel):
                sock = _events_socket_block(self, self._src(rel), rel)
                handlers = _qml_blocks(sock, r'\bonConnectedChanged\s*:')
                self.assertEqual(len(handlers), 1, f'{rel}: eventsSocket needs onConnectedChanged')
                self.assertRegex(handlers[0], r'\b(?:root\.)?' + call + r'\s*\(\s*\)',
                                 f'{rel}: must call {call}() when the socket reconnects')
                self.assertRegex(handlers[0], r'if\s*\(\s*connected\s*\)|connected\s*===?\s*true',
                                 f'{rel}: {call}() must be guarded by connected === true')

    def test_ac10_status_bar_restores_active_state_from_snapshot(self):
        import json, pathlib, re, subprocess
        rel = 'ui/VoldStatusBar/VoldStatusBar.qml'
        src = self._src(rel)
        sock = _events_socket_block(self, src, rel)
        self.assertIn('root.handleLine(line)', sock)
        self.assertRegex(src, r'Reducer\.applyEvent\(\s*root\.model\s*,\s*parsed')
        # The bar must not wipe the model on reconnect: the snapshot is the source of truth.
        for h in _qml_blocks(sock, r'\bonConnectedChanged\s*:'):
            self.assertNotRegex(h, r'createInitialState', f'{rel}: reconnect must not reset model')
        spec_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/StatusSpec.js').read_text().replace('.pragma library', '')
        red_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/EventReducer.js').read_text().replace('.pragma library', '').replace('require("./StatusSpec.js")', 'Spec')
        script = f"""
        const Spec = (function() {{ const module = {{ exports: {{}} }}; {spec_src}; return module.exports; }})();
        const Reducer = (function() {{ const module = {{ exports: {{}} }}; {red_src}; return module.exports; }})();
        let m = Reducer.createInitialState();
        m = Reducer.applyEvent(m, {{ event: 'state_snapshot', state: 'LISTENING_TOGGLE', mode: 'toggle', utterance_id: 9, profile: 'default', app_id: 'code', sensitive: false, output: 'eDP-1' }}, ['eDP-1'], Spec).model;
        console.log(JSON.stringify({{ state: m.state, visible: m.visible, badge: Reducer.barBadge(m).label }}));
        """
        out = json.loads(subprocess.check_output(['node', '-e', script], text=True))
        self.assertEqual(out['state'], 'LISTENING_TOGGLE')
        self.assertTrue(out['visible'])
        self.assertEqual(out['badge'], 'V.O.L.D. · REC')

    def test_ac16_badge_waits_for_snapshot_after_start_and_disconnect(self):
        import json, pathlib, subprocess
        spec_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/StatusSpec.js').read_text().replace('.pragma library', '')
        red_src = pathlib.Path(harness.ROOT / 'ui/VoldStatusBar/EventReducer.js').read_text().replace('.pragma library', '').replace('require("./StatusSpec.js")', 'Spec')
        script = f"""
        const Spec = (function() {{ const module = {{ exports: {{}} }}; {spec_src}; return module.exports; }})();
        const Reducer = (function() {{ const module = {{ exports: {{}} }}; {red_src}; return module.exports; }})();
        let m = Reducer.createInitialState();
        const before = Reducer.barBadge(m).label;
        m = Reducer.applyEvent(m, {{ event: 'state_snapshot', state: 'IDLE', mode: null, utterance_id: null, profile: null, app_id: null, sensitive: false, output: '' }}, [], Spec).model;
        const after = Reducer.barBadge(m).label;
        m = Reducer.createInitialState();
        const disconnected = Reducer.barBadge(m).label;
        console.log(JSON.stringify({{ before, after, disconnected }}));
        """
        out = json.loads(subprocess.check_output(['node', '-e', script], text=True))
        self.assertEqual(out, {'before': 'V.O.L.D. · UNKNOWN', 'after': 'V.O.L.D. · IDLE', 'disconnected': 'V.O.L.D. · UNKNOWN'})


QML_UI_FILES = QML_SOCKET_CLIENTS + ('ui/VoldStatusBar/VoldDashCard.qml',)


class T5LayoutTests(unittest.TestCase):
    def _src(self, rel):
        return (harness.ROOT / rel).read_text()

    def test_ac14_no_vertical_center_inside_row(self):
        import re
        for rel in QML_UI_FILES:
            with self.subTest(file=rel):
                src = self._src(rel)
                for row_body in _qml_blocks(src, r'\bRow'):
                    self.assertNotRegex(
                        row_body,
                        r'\banchors\.verticalCenter\b',
                        f'{rel}: Row must not contain anchors.verticalCenter (use RowLayout + Layout.alignment)',
                    )

    def test_ac14_reduced_motion_bar_uses_layout_sizing(self):
        import re
        rel = 'ui/VoldStatusBar/VoldStatusBar.qml'
        src = self._src(rel)
        matches = [
            b for b in _qml_blocks(src, r'\bRectangle')
            if re.search(r'visible\s*:\s*root\.model\.show_waveform\s*&&\s*root\.reducedMotion', b)
        ]
        self.assertTrue(matches, f'{rel}: missing reducedMotion level bar Rectangle')
        bar = min(matches, key=len)
        self.assertRegex(bar, r'\bLayout\.preferredWidth\s*:\s*32\b',
                         f'{rel}: reducedMotion bar must set Layout.preferredWidth: 32')
        self.assertRegex(bar, r'\bLayout\.preferredHeight\s*:\s*4\b',
                         f'{rel}: reducedMotion bar must set Layout.preferredHeight: 4')

    def test_ac14_scrollview_has_no_y_offset_clipping(self):
        import re
        rel = 'ui/VoldStatusBar/VoldDashboardContent.qml'
        src = self._src(rel)
        scrolls = _qml_blocks(src, r'\bScrollView')
        self.assertEqual(len(scrolls), 1, f'{rel}: expected one ScrollView')
        sv = scrolls[0]
        self.assertRegex(sv, r'\bcontentWidth\s*:\s*availableWidth\b')
        self.assertNotRegex(
            sv,
            re.compile(r'^\s*y\s*:\s*16\s*$', re.M),
            f'{rel}: ScrollView content must use wrapper padding instead of y: 16 offset',
        )

    def test_ac14_container_elision_and_header_constraints(self):
        import re
        dash_rel = 'ui/VoldStatusBar/VoldDashboardContent.qml'
        dash = self._src(dash_rel)
        sub_texts = [b for b in _qml_blocks(dash, r'\bText') if 'Void Oriented Linux Dictation' in b]
        self.assertEqual(len(sub_texts), 1)
        self.assertRegex(sub_texts[0], r'\b(?:elide|wrapMode)\s*:',
                         f'{dash_rel}: left rail subtitle must elide or wrap')
        hdr_texts = [b for b in _qml_blocks(dash, r'\bText') if 'Recording, daemon status' in b]
        self.assertEqual(len(hdr_texts), 1)
        self.assertRegex(hdr_texts[0], r'\bLayout\.fillWidth\s*:\s*true\b',
                         f'{dash_rel}: header subtitle must set Layout.fillWidth: true')

        card_rel = 'ui/VoldStatusBar/VoldDashCard.qml'
        card = self._src(card_rel)
        grids = [b for b in _qml_blocks(card, r'\bGridLayout') if '"VRAM"' in b]
        self.assertEqual(len(grids), 1)
        self.assertRegex(grids[0], r'\bLayout\.fillWidth\s*:\s*true\b',
                         f'{card_rel}: GridLayout children must set Layout.fillWidth: true')
        self.assertRegex(grids[0], r'root\.vramText[^}]*\belide\s*:\s*Text\.ElideRight\b',
                         f'{card_rel}: VRAM text must elide')

        widget_rel = 'ui/VoldStatusBar/VoldBarWidget.qml'
        widget = self._src(widget_rel)
        vram_texts = [b for b in _qml_blocks(widget, r'\bText') if 'root.vramText' in b]
        self.assertEqual(len(vram_texts), 1)
        self.assertRegex(vram_texts[0], r'\belide\s*:\s*Text\.ElideRight\b',
                         f'{widget_rel}: VRAM label must elide inside 292px popout')

    def test_ac16_dashboard_health_is_passive_and_validated(self):
        rel = 'ui/VoldStatusBar/VoldDashboardContent.qml'
        src = self._src(rel)
        self.assertIn('command: ["voldctl", "status"]', src,
                      'dashboard health must use passive status')
        self.assertNotIn('command: ["voldctl", "doctor", "--json"]', src,
                         'opening or polling the dashboard must not reset the breaker')
        self.assertRegex(src, r'function\s+validHealth\s*\(')
        for key in ('instance_id', 'session', 'capture', 'asr', 'cleanup', 'phase',
                    'elapsed_ms', 'retry_ms', 'last_failure', 'learning_enabled',
                    'last_teach', 'can_undo', 'reset_pending', 'reset_count', 'model_profile'):
            self.assertRegex(src, r'\b' + key + r'\b', f'missing health field {key}')
        self.assertRegex(src, r'healthData\.instance_id')

    def test_ac16_dashboard_actions_require_explicit_confirmation(self):
        src = self._src('ui/VoldStatusBar/VoldDashboardContent.qml')
        for label in ('Confirm restart', 'Confirm reset', 'Confirm undo'):
            self.assertIn(label, src)
        self.assertRegex(src, r'function\s+requestAction\s*\(')
        self.assertRegex(src, r'root\.isDisruptiveActionAllowed\s*\(')

    def test_ac16_dashboard_has_overview_diagnostics_and_privacy_safe_teach(self):
        src = self._src('ui/VoldStatusBar/VoldDashboardContent.qml')
        for label in ('Diagnostics', 'Teach', 'Full corrected passage', 'Selection is never shown',
                      'Retry in', 'Reset failed', 'Discarded audio'):
            self.assertIn(label, src)
        self.assertNotIn('39/39', src)
        self.assertNotIn('Parakeet + Qwen 1.5B', src)
        self.assertIn('voldctl", "learn", "--undo', src)

    def test_ac15_dashboard_cards_avoid_fixed_260_overflow_and_r8_present(self):
        import re
        rel = 'ui/VoldStatusBar/VoldDashboardContent.qml'
        src = self._src(rel)
        self.assertNotRegex(
            src,
            r'\bLayout\.preferredHeight\s*:\s*260\b',
            f'{rel}: Doctor/Outcomes cards must not use fixed Layout.preferredHeight: 260',
        )
        for marker in ('root.keydTrigger', 'root.selectedProfile', 'c.injection.strategy'):
            bad_rows = [b for b in _qml_blocks(src, r'\bRow') if marker in b]
            self.assertEqual(
                bad_rows, [],
                f'{rel}: button strip for {marker} must use Flow instead of Row',
            )
        for txt_id in ('kdTxt', 'nrTxt'):
            matches = [b for b in _qml_blocks(src, r'\bRectangle') if f'id: {txt_id}' in b]
            self.assertTrue(matches, f'{rel}: missing Rectangle enclosing {txt_id}')
            box = min(matches, key=len)
            self.assertRegex(box, r'\bclip\s*:\s*true\b',
                             f'{rel}: {txt_id} snippet box must set clip: true')
        rules = (harness.ROOT / 'docs/rules.md').read_text()
        self.assertRegex(rules, re.compile(r'^- R8 \[must\]', re.M), 'docs/rules.md must define rule R8')



class T4LiveReconnectTests(unittest.TestCase):
    def test_overlay_clears_activity_on_socket_eof(self):
        import json
        import os
        import socket
        import subprocess
        import tempfile
        import threading

        with tempfile.TemporaryDirectory() as tmp:
            runtime = pathlib.Path(tmp) / "runtime"
            runtime.mkdir(mode=0o700)
            (runtime / "vold").mkdir(mode=0o700)
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(runtime / "vold/events.sock"))
            (runtime / "vold/events.sock").chmod(0o600)
            server.listen(1)
            server.settimeout(8)
            errors = []

            def daemon():
                try:
                    peer, _ = server.accept()
                    with peer:
                        peer.sendall((json.dumps({"event": "state_snapshot", "state": "LISTENING_TOGGLE", "mode": "toggle", "utterance_id": 9, "profile": "default", "app_id": "code", "sensitive": False, "output": ""}) + "\n").encode())
                        import time
                        time.sleep(1)
                except Exception as exc:
                    errors.append(str(exc))

            worker = threading.Thread(target=daemon, daemon=True)
            worker.start()
            import shutil
            ui = pathlib.Path(tmp) / "ui"
            ui.mkdir()
            for name in ("StatusSpec.js", "EventReducer.js"):
                shutil.copyfile(harness.ROOT / "ui/VoldStatusBar" / name, ui / name)
            source = (harness.ROOT / "ui/VoldStatusBar/VoldStatusBar.qml").read_text()
            start = source.index("    PanelWindow {")
            depth = 0
            for end in range(source.index("{", start), len(source)):
                depth += (source[end] == "{") - (source[end] == "}")
                if depth == 0:
                    break
            (ui / "VoldStatusBar.qml").write_text(source[:start] + source[end + 1:])
            shell = pathlib.Path(tmp) / "shell.qml"
            shell.write_text("""import QtQuick
import Quickshell
import """ + json.dumps("./ui") + """ as Vold
ShellRoot {
    Vold.VoldStatusBar { id: overlay }
    Timer { interval: 700; running: true; onTriggered: console.log("T4_ACTIVE " + overlay.model.visible) }
    Timer { interval: 1800; running: true; onTriggered: { console.log("T4_EOF " + overlay.model.visible); Qt.quit() } }
}
""")
            env = {"PATH": "/usr/bin:/bin", "HOME": tmp, "XDG_RUNTIME_DIR": str(runtime),
                   "XDG_CONFIG_HOME": tmp, "XDG_CACHE_HOME": tmp, "QT_QPA_PLATFORM": "offscreen",
                   "VOLD_REDUCED_MOTION": "1"}
            proc = subprocess.run(["/usr/sbin/qs", "-p", str(shell), "--no-color"], env=env,
                                  capture_output=True, text=True, timeout=10)
            worker.join(timeout=9)
            server.close()
            output = proc.stdout + proc.stderr
            self.assertEqual(errors, [], output)
            self.assertEqual(proc.returncode, 0, output)
            self.assertIn("T4_ACTIVE true", output)
            self.assertIn("T4_EOF false", output)

    def test_ac8_overlay_clears_activity_on_malformed_data(self):
        import json
        import os
        import socket
        import subprocess
        import tempfile
        import threading

        with tempfile.TemporaryDirectory() as tmp:
            runtime = pathlib.Path(tmp) / "runtime"
            runtime.mkdir(mode=0o700)
            (runtime / "vold").mkdir(mode=0o700)
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(runtime / "vold/events.sock"))
            (runtime / "vold/events.sock").chmod(0o600)
            server.listen(1)
            server.settimeout(8)
            errors = []

            def daemon():
                try:
                    peer, _ = server.accept()
                    with peer:
                        peer.sendall((json.dumps({"event": "state_snapshot", "state": "LISTENING_TOGGLE", "mode": "toggle", "utterance_id": 9, "profile": "default", "app_id": "code", "sensitive": False, "output": ""}) + "\n").encode())
                        import time
                        time.sleep(1)
                        peer.sendall(b"{invalid json}\n")
                        time.sleep(2)
                except Exception as exc:
                    errors.append(str(exc))

            worker = threading.Thread(target=daemon, daemon=True)
            worker.start()
            import shutil
            ui = pathlib.Path(tmp) / "ui"
            ui.mkdir()
            for name in ("StatusSpec.js", "EventReducer.js"):
                shutil.copyfile(harness.ROOT / "ui/VoldStatusBar" / name, ui / name)
            source = (harness.ROOT / "ui/VoldStatusBar/VoldStatusBar.qml").read_text()
            start = source.index("    PanelWindow {")
            depth = 0
            for end in range(source.index("{", start), len(source)):
                depth += (source[end] == "{") - (source[end] == "}")
                if depth == 0:
                    break
            (ui / "VoldStatusBar.qml").write_text(source[:start] + source[end + 1:])
            shell = pathlib.Path(tmp) / "shell.qml"
            shell.write_text("""import QtQuick
import Quickshell
import """ + json.dumps("./ui") + """ as Vold
ShellRoot {
    Vold.VoldStatusBar { id: overlay }
    Timer { interval: 700; running: true; onTriggered: console.log("T4_ACTIVE " + overlay.model.visible) }
    Timer { interval: 1800; running: true; onTriggered: { console.log("T4_EOF " + overlay.model.visible); Qt.quit() } }
}
""")
            env = {"PATH": "/usr/bin:/bin", "HOME": tmp, "XDG_RUNTIME_DIR": str(runtime),
                   "XDG_CONFIG_HOME": tmp, "XDG_CACHE_HOME": tmp, "QT_QPA_PLATFORM": "offscreen",
                   "VOLD_REDUCED_MOTION": "1"}
            proc = subprocess.run(["/usr/sbin/qs", "-p", str(shell), "--no-color"], env=env,
                                  capture_output=True, text=True, timeout=10)
            worker.join(timeout=9)
            server.close()
            output = proc.stdout + proc.stderr
            self.assertEqual(errors, [], output)
            self.assertEqual(proc.returncode, 0, output)
            self.assertIn("T4_ACTIVE true", output)
            self.assertIn("T4_EOF false", output)

if __name__ == '__main__':
    unittest.main()
