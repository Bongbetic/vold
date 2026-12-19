import unittest

import harness


def make_evidence(allowlisted_popup_enabled=False, overrides=None):
    ids = sorted(harness.expected_ids(allowlisted_popup_enabled))
    results = {tid: 'pass' for tid in ids}
    if overrides:
        results.update(overrides)
    ev = {
        'schema': 1,
        'host': {
            'os': 'Void Linux x86_64',
            'niri': 'niri 26.04',
            'data_control_protocol': 'ext_data_control_v1',
        },
        'allowlisted_popup_enabled': allowlisted_popup_enabled,
        'results': results,
    }
    ev['digest'] = harness.record_digest(ev)
    return ev


class M2HarnessTests(unittest.TestCase):
    def test_valid_q004b_fallback_evidence(self):
        res = harness.verify_evidence(make_evidence(False))
        self.assertTrue(res['m2_pass'])
        self.assertFalse(res['allowlisted_popup_enabled'])
        self.assertEqual(res['passed_count'], len(harness.REQUIRED_M2_IDS))

    def test_valid_allowlisted_popup_evidence(self):
        res = harness.verify_evidence(make_evidence(True))
        self.assertTrue(res['m2_pass'])
        self.assertTrue(res['allowlisted_popup_enabled'])
        self.assertEqual(
            res['passed_count'],
            len(harness.REQUIRED_M2_IDS) + len(harness.CONDITIONAL_AT52_IDS),
        )

    def test_rejects_missing_required_id(self):
        ev = make_evidence(False)
        del ev['results']['AT-57']
        ev['digest'] = harness.record_digest(ev)
        with self.assertRaisesRegex(ValueError, 'AT-57'):
            harness.verify_evidence(ev)

    def test_rejects_missing_conditional_when_allowlisted(self):
        ev = make_evidence(True)
        del ev['results']['AT-52g']
        ev['digest'] = harness.record_digest(ev)
        with self.assertRaisesRegex(ValueError, 'AT-52g'):
            harness.verify_evidence(ev)

    def test_rejects_withdrawn_id(self):
        for wid in sorted(harness.WITHDRAWN_IDS):
            ev = make_evidence(False, {wid: 'pass'})
            with self.assertRaisesRegex(ValueError, 'withdrawn'):
                harness.verify_evidence(ev)

    def test_rejects_forbidden_sensitive_fields(self):
        ev = make_evidence(False)
        ev['raw_asr'] = 'secret transcript'
        ev['digest'] = harness.record_digest(ev)
        with self.assertRaisesRegex(ValueError, 'forbidden'):
            harness.verify_evidence(ev)

    def test_rejects_tampered_digest(self):
        ev = make_evidence(False)
        ev['results']['AT-01'] = 'fail'
        with self.assertRaisesRegex(ValueError, 'digest'):
            harness.verify_evidence(ev)

    def test_rejects_conditional_pass_when_disabled(self):
        ev = make_evidence(False, {'AT-52b': 'pass'})
        with self.assertRaisesRegex(ValueError, 'AT-52b'):
            harness.verify_evidence(ev)

    def test_allows_conditional_not_applicable_when_disabled(self):
        ev = make_evidence(False, {'AT-52b': 'not_applicable'})
        self.assertTrue(harness.verify_evidence(ev)['m2_pass'])

    def test_evaluate_preflight_summary(self):
        ok = harness.evaluate_preflight_summary(True, 0, 'ext_data_control_v1', True, True, [])
        self.assertTrue(ok['preflight_pass'])
        bad_proto = harness.evaluate_preflight_summary(True, 0, None, True, True, [])
        self.assertFalse(bad_proto['preflight_pass'])
        bad_doctor = harness.evaluate_preflight_summary(True, 1, 'ext_data_control_v1', False, True, ['ptt_evdev'])
        self.assertFalse(bad_doctor['preflight_pass'])
        bad_perms = harness.evaluate_preflight_summary(True, 0, 'ext_data_control_v1', True, False, [])
        self.assertFalse(bad_perms['preflight_pass'])


if __name__ == '__main__':
    unittest.main()
