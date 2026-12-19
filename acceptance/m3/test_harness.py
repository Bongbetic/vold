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


if __name__ == '__main__':
    unittest.main()
