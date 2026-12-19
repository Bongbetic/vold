#!/usr/bin/env python3
"""Fail-closed M2 acceptance-evidence verifier matching SRS v3.6 §9 and §10.

Never records raw transcripts, clipboard contents, or keystrokes (R4).
"""
import argparse
import hashlib
import json
import pathlib
import sys

WITHDRAWN_IDS = frozenset({'AT-06e', 'AT-06j', 'AT-37', 'AT-45a', 'AT-51'})
CONDITIONAL_AT52_IDS = frozenset({'AT-52b', 'AT-52c', 'AT-52d', 'AT-52g'})

REQUIRED_M2_IDS = frozenset({
    'AT-01', 'AT-02', 'AT-03', 'AT-04',
    'AT-05a', 'AT-05b', 'AT-05c',
    'AT-06a', 'AT-06b', 'AT-06c', 'AT-06d', 'AT-06f', 'AT-06g', 'AT-06h', 'AT-06i', 'AT-06k',
    'AT-07b', 'AT-08', 'AT-09', 'AT-10',
    'AT-11a', 'AT-11b', 'AT-13', 'AT-14', 'AT-15',
    'AT-16a', 'AT-16b', 'AT-17',
    'AT-18a', 'AT-18b', 'AT-18c',
    'AT-19a', 'AT-19b', 'AT-19c',
    'AT-20a', 'AT-20b', 'AT-20c',
    'AT-21a', 'AT-21b', 'AT-21c',
    'AT-22b', 'AT-23', 'AT-24', 'AT-25',
    'AT-26a', 'AT-26b', 'AT-27a', 'AT-27b', 'AT-27c', 'AT-28',
    'AT-31', 'AT-32', 'AT-34a', 'AT-34b', 'AT-35',
    'AT-36a', 'AT-36b',
    'AT-38a', 'AT-38b', 'AT-38c', 'AT-39', 'AT-40', 'AT-41', 'AT-42',
    'AT-43b', 'AT-44', 'AT-45b', 'AT-45c', 'AT-45d', 'AT-46',
    'AT-48a', 'AT-48b', 'AT-49', 'AT-50',
    'AT-52a', 'AT-52e', 'AT-52f', 'AT-52h', 'AT-52i',
    'AT-54', 'AT-55', 'AT-56', 'AT-57',
})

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


def expected_ids(allowlisted_popup_enabled):
    if type(allowlisted_popup_enabled) is not bool:
        raise ValueError('allowlisted_popup_enabled must be bool')
    ids = set(REQUIRED_M2_IDS)
    if allowlisted_popup_enabled:
        ids.update(CONDITIONAL_AT52_IDS)
    return ids


def verify_evidence(evidence):
    if not isinstance(evidence, dict):
        raise ValueError('evidence must be an object')
    _check_no_forbidden_keys(evidence)
    if evidence.get('schema') != 1:
        raise ValueError('unsupported evidence schema')
    if evidence.get('digest') != record_digest(evidence):
        raise ValueError('evidence digest mismatch')

    host = evidence.get('host')
    if not isinstance(host, dict) or not all(
        isinstance(host.get(k), str) and host[k].strip()
        for k in ('os', 'niri', 'data_control_protocol')
    ):
        raise ValueError('missing host metadata')

    allowlisted_enabled = evidence.get('allowlisted_popup_enabled')
    if type(allowlisted_enabled) is not bool:
        raise ValueError('missing allowlisted_popup_enabled')

    results = evidence.get('results')
    if not isinstance(results, dict):
        raise ValueError('missing results map')

    for test_id in results:
        if test_id in WITHDRAWN_IDS:
            raise ValueError(f'withdrawn test ID present in results: {test_id}')

    required = expected_ids(allowlisted_enabled)
    missing = sorted(required - set(results.keys()))
    if missing:
        raise ValueError(f'missing required M2 test results: {", ".join(missing)}')

    if not allowlisted_enabled:
        unexpected_cond = sorted(CONDITIONAL_AT52_IDS & set(results.keys()))
        for cid in unexpected_cond:
            if results[cid] != 'not_applicable':
                raise ValueError(f'conditional {cid} must be omitted or not_applicable when allowlist disabled')

    failed = sorted(tid for tid in required if results.get(tid) != 'pass')
    if failed:
        raise ValueError(f'failing or incomplete M2 tests: {", ".join(failed)}')

    return {
        'm2_pass': True,
        'allowlisted_popup_enabled': allowlisted_enabled,
        'passed_count': len(required),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D M2 acceptance evidence verifier')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    group.add_argument('--self-test', action='store_true')
    group.add_argument('--list-ids', action='store_true')
    args = parser.parse_args(argv)

    if args.list_ids:
        print(json.dumps({
            'required': sorted(REQUIRED_M2_IDS),
            'conditional_at52': sorted(CONDITIONAL_AT52_IDS),
            'withdrawn_excluded': sorted(WITHDRAWN_IDS),
        }, indent=2, sort_keys=True))
        return 0

    if args.self_test:
        import unittest
        here = pathlib.Path(__file__).resolve().parent
        suite = unittest.defaultTestLoader.discover(str(here), pattern='test_*.py')
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    path = pathlib.Path(args.verify)
    if not path.is_file():
        print(json.dumps({'m2_pass': False, 'status': 'missing m2 acceptance evidence'}, sort_keys=True))
        return 1
    try:
        evidence = json.loads(path.read_text())
        out = verify_evidence(evidence)
        print(json.dumps(out, sort_keys=True))
        return 0
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({'m2_pass': False, 'status': str(exc)}, sort_keys=True))
        return 1


if __name__ == '__main__':
    sys.exit(main())
