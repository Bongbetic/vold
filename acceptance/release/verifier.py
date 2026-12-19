#!/usr/bin/env python3
"""Fail-closed v1 release-gate evidence verifier combining OQ-05, M1, M2, M3, and design lock."""
import argparse
import hashlib
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'acceptance' / 'desktop-probe'))
sys.path.insert(0, str(ROOT / 'acceptance' / 'm2'))
sys.path.insert(0, str(ROOT / 'acceptance' / 'm3'))

import importlib.util
import probe as desktop_probe

def _load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

m2_mod = _load_module('m2_harness', ROOT / 'acceptance' / 'm2' / 'harness.py')
m3_mod = _load_module('m3_harness', ROOT / 'acceptance' / 'm3' / 'harness.py')

REQUIRED_M1_IDS = frozenset({'AT-07a', 'AT-22a', 'AT-33', 'AT-34c', 'AT-43a', 'AT-49'})
WITHDRAWN_IDS = frozenset({'AT-06e', 'AT-06j', 'AT-37', 'AT-45a', 'AT-51'})
FORBIDDEN_KEYS = frozenset({
    'text', 'transcript', 'raw_asr', 'final_text', 'clipboard_text',
    'clipboard_content', 'payload_bytes', 'raw_keys', 'keystrokes',
})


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


def _check_revision_current(gate_name, gate_rev, release_rev, carried):
    if gate_rev == release_rev:
        return
    reason = carried.get(gate_rev) if isinstance(carried, dict) else None
    if not isinstance(reason, str) or not reason.strip():
        raise ValueError(f'{gate_name} revision {gate_rev!r} is stale for release {release_rev!r}')


def verify_release(bundle):
    if not isinstance(bundle, dict):
        raise ValueError('release bundle must be an object')
    _check_no_forbidden_keys(bundle)
    if bundle.get('schema') != 1:
        raise ValueError('unsupported release bundle schema')
    if bundle.get('digest') != record_digest(bundle):
        raise ValueError('release bundle digest mismatch')

    release_rev = bundle.get('release_revision')
    if not isinstance(release_rev, str) or not release_rev.strip():
        raise ValueError('missing release_revision')
    if bundle.get('owner_release_approved') is not True:
        raise ValueError('owner_release_approved must be true')

    carried = bundle.get('approved_carried_revisions', {})
    if not isinstance(carried, dict):
        raise ValueError('approved_carried_revisions must be an object')

    # Check withdrawn IDs rationale.
    withdrawn_rationale = bundle.get('withdrawn_ids_rationale')
    if not isinstance(withdrawn_rationale, dict):
        raise ValueError('missing withdrawn_ids_rationale')
    for wid in sorted(WITHDRAWN_IDS):
        note = withdrawn_rationale.get(wid)
        if not isinstance(note, str) or not note.strip():
            raise ValueError(f'missing rationale for withdrawn ID {wid}')

    # Verify design contract lock.
    proto_sha = m3_mod.approved_prototype_sha256()

    # Gate 1: OQ-05 / OQ-04 desktop probe.
    oq05_res = desktop_probe.verify_evidence(bundle.get('oq05'))

    # Gate 2: M1 core CUDA pipeline & benchmark targets.
    m1 = bundle.get('m1')
    if not isinstance(m1, dict):
        raise ValueError('missing m1 section')
    m1_rev = m1.get('git_revision')
    if not isinstance(m1_rev, str) or not m1_rev.strip():
        raise ValueError('missing m1.git_revision')
    _check_revision_current('m1', m1_rev, release_rev, carried)
    m1_results = m1.get('results')
    if not isinstance(m1_results, dict):
        raise ValueError('missing m1.results')
    missing_m1 = sorted(REQUIRED_M1_IDS - set(m1_results.keys()))
    if missing_m1:
        raise ValueError(f'missing M1 results: {", ".join(missing_m1)}')
    failing_m1 = sorted(tid for tid in REQUIRED_M1_IDS if m1_results.get(tid) != 'pass')
    if failing_m1:
        raise ValueError(f'failing M1 results: {", ".join(failing_m1)}')
    for flag in ('oq01_resolved', 'oq03_targets_approved', 'zero_prohibited_corruption', 'rule_cleaner_safe'):
        if m1.get(flag) is not True:
            raise ValueError(f'm1.{flag} must be true')
    rate = m1.get('cleanup_completed_rate')
    if not isinstance(rate, (int, float)) or isinstance(rate, bool) or rate < 0.90:
        raise ValueError('m1.cleanup_completed_rate must be >= 0.90')
    if m1.get('at22a_outbound_packets') != 0:
        raise ValueError('m1.at22a_outbound_packets must be 0')

    # Gate 3: M2 desktop delivery & privacy gates + cross-gate OQ-05 consistency.
    m2_bundle = bundle.get('m2')
    m2_res = m2_mod.verify_evidence(m2_bundle)
    if m2_res['allowlisted_popup_enabled'] != oq05_res['allowlisted_popup_enabled']:
        raise ValueError('m2.allowlisted_popup_enabled disagrees with oq05 decision')
    m2_rev = m2_bundle.get('git_revision', release_rev)
    _check_revision_current('m2', m2_rev, release_rev, carried)

    # Gate 4: M3 Carbon VoldStatusBar overlay (must match release_revision!).
    m3_bundle = bundle.get('m3')
    m3_res = m3_mod.verify_evidence(m3_bundle, expected_proto_sha=proto_sha)
    if m3_res['git_revision'] != release_rev:
        raise ValueError('m3.git_revision must match release_revision')

    return {
        'release_pass': True,
        'release_revision': release_rev,
        'oq05_protocol': oq05_res['selected_protocol'],
        'm1_passed': len(REQUIRED_M1_IDS),
        'm2_passed': m2_res['passed_count'],
        'm3_passed': m3_res['passed_count'],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D v1 release-gate evidence verifier')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--self-test', action='store_true')
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    args = parser.parse_args(argv)

    if args.self_test:
        import unittest
        here = pathlib.Path(__file__).resolve().parent
        suite = unittest.defaultTestLoader.discover(str(here), pattern='test_*.py')
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    path = pathlib.Path(args.verify)
    if not path.is_file():
        print(json.dumps({'release_pass': False, 'status': 'missing release acceptance evidence'}, sort_keys=True))
        return 1
    try:
        bundle = json.loads(path.read_text())
        print(json.dumps(verify_release(bundle), sort_keys=True))
        return 0
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({'release_pass': False, 'status': str(exc)}, sort_keys=True))
        return 1


if __name__ == '__main__':
    sys.exit(main())
