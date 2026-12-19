import copy
import json
import pathlib
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import verifier


def make_bundle(release_rev='abc1234'):
    oq05 = json.loads((ROOT / 'acceptance' / 'evidence' / 'desktop-probe' / 'evidence.json').read_text())
    m2_ids = sorted(verifier.m2_mod.expected_ids(oq05['allowlisted_popup_enabled']))
    m2 = {
        'schema': 1,
        'git_revision': release_rev,
        'host': {
            'os': 'Void Linux x86_64',
            'niri': 'niri 26.04',
            'data_control_protocol': oq05['selected_data_control_protocol'],
        },
        'allowlisted_popup_enabled': oq05['allowlisted_popup_enabled'],
        'results': {tid: 'pass' for tid in m2_ids},
    }
    m2['digest'] = verifier.m2_mod.record_digest(m2)

    m3 = {
        'schema': 1,
        'git_revision': release_rev,
        'prototype_sha256': verifier.m3_mod.approved_prototype_sha256(),
        'results': {tid: 'pass' for tid in sorted(verifier.m3_mod.REQUIRED_M3_IDS)},
    }
    m3['digest'] = verifier.m3_mod.record_digest(m3)

    bundle = {
        'schema': 1,
        'release_revision': release_rev,
        'owner_release_approved': True,
        'approved_carried_revisions': {},
        'withdrawn_ids_rationale': {
            wid: f'Withdrawn per SRS v3.6 ({wid})'
            for wid in sorted(verifier.WITHDRAWN_IDS)
        },
        'oq05': oq05,
        'm1': {
            'git_revision': release_rev,
            'results': {tid: 'pass' for tid in sorted(verifier.REQUIRED_M1_IDS)},
            'oq01_resolved': True,
            'oq03_targets_approved': True,
            'zero_prohibited_corruption': True,
            'rule_cleaner_safe': True,
            'cleanup_completed_rate': 0.93,
            'at22a_outbound_packets': 0,
        },
        'm2': m2,
        'm3': m3,
    }
    bundle['digest'] = verifier.record_digest(bundle)
    return bundle


def reseal(bundle):
    bundle['digest'] = verifier.record_digest(bundle)
    return bundle


class ReleaseVerifierTests(unittest.TestCase):
    def test_valid_release_bundle_passes(self):
        res = verifier.verify_release(make_bundle())
        self.assertTrue(res['release_pass'])
        self.assertEqual(res['m1_passed'], 6)
        self.assertEqual(res['m3_passed'], 5)

    def test_rejects_unapproved_release(self):
        b = make_bundle()
        b['owner_release_approved'] = False
        with self.assertRaisesRegex(ValueError, 'owner_release_approved'):
            verifier.verify_release(reseal(b))

    def test_rejects_stale_m3_revision(self):
        b = make_bundle()
        b['m3']['git_revision'] = 'stale999'
        b['m3']['digest'] = verifier.m3_mod.record_digest(b['m3'])
        with self.assertRaisesRegex(ValueError, 'm3.git_revision'):
            verifier.verify_release(reseal(b))

    def test_rejects_stale_m1_without_carried_approval(self):
        b = make_bundle()
        b['m1']['git_revision'] = 'oldm1'
        with self.assertRaisesRegex(ValueError, 'stale'):
            verifier.verify_release(reseal(b))

    def test_allows_carried_m1_with_reason(self):
        b = make_bundle()
        b['m1']['git_revision'] = 'oldm1'
        b['approved_carried_revisions'] = {'oldm1': 'M1 core unchanged since oldm1'}
        self.assertTrue(verifier.verify_release(reseal(b))['release_pass'])

    def test_rejects_cleanup_rate_below_threshold(self):
        b = make_bundle()
        b['m1']['cleanup_completed_rate'] = 0.89
        with self.assertRaisesRegex(ValueError, '0.90'):
            verifier.verify_release(reseal(b))

    def test_rejects_nonzero_outbound_packets(self):
        b = make_bundle()
        b['m1']['at22a_outbound_packets'] = 1
        with self.assertRaisesRegex(ValueError, 'outbound'):
            verifier.verify_release(reseal(b))

    def test_rejects_m2_oq05_allowlist_mismatch(self):
        b = copy.deepcopy(make_bundle())
        b['m2']['allowlisted_popup_enabled'] = True
        for cid in sorted(verifier.m2_mod.CONDITIONAL_AT52_IDS):
            b['m2']['results'][cid] = 'pass'
        b['m2']['digest'] = verifier.m2_mod.record_digest(b['m2'])
        with self.assertRaisesRegex(ValueError, 'disagrees'):
            verifier.verify_release(reseal(b))

    def test_rejects_forbidden_sensitive_key(self):
        b = make_bundle()
        b['m1']['clipboard_text'] = 'secret'
        with self.assertRaisesRegex(ValueError, 'forbidden'):
            verifier.verify_release(reseal(b))


if __name__ == '__main__':
    unittest.main()
