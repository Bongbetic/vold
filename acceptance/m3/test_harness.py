import unittest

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


if __name__ == '__main__':
    unittest.main()
