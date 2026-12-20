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
        self.assertEqual(out['outcomes'], 30)
        self.assertEqual(out['transients'], 3)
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


if __name__ == '__main__':
    unittest.main()
