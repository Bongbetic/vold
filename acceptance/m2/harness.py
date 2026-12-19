#!/usr/bin/env python3
"""Fail-closed M2 acceptance-evidence verifier matching SRS v3.6 §9 and §10.

Never records raw transcripts, clipboard contents, or keystrokes (R4).
"""
import argparse
import hashlib
import importlib.util
import json
import os
import pathlib
import shutil
import stat
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DATA_CONTROL_PROTOCOLS = frozenset({'ext_data_control_v1', 'zwlr_data_control_v1'})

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


def evaluate_preflight_summary(oq05_pass, doctor_exit_code, data_control, daemon_online, perms_ok, failing_checks):
    preflight_pass = (
        oq05_pass is True
        and doctor_exit_code == 0
        and data_control in DATA_CONTROL_PROTOCOLS
        and perms_ok is True
        and not failing_checks
    )
    return {
        'preflight_pass': preflight_pass,
        'oq05_pass': oq05_pass is True,
        'doctor_exit_code': doctor_exit_code,
        'data_control': data_control,
        'daemon_online': daemon_online is True,
        'runtime_perms_ok': perms_ok is True,
        'failing_checks': list(failing_checks),
    }


def _check_runtime_perms():
    xdg_runtime = os.environ.get('XDG_RUNTIME_DIR', '')
    if not xdg_runtime:
        return True
    runtime_dir = pathlib.Path(xdg_runtime) / 'vold'
    if not runtime_dir.exists():
        return True
    if runtime_dir.is_symlink() or stat.S_IMODE(runtime_dir.lstat().st_mode) != 0o700:
        return False
    for name in ('ctl.sock', 'events.sock'):
        sock = runtime_dir / name
        if sock.exists():
            if sock.is_symlink() or stat.S_IMODE(sock.lstat().st_mode) != 0o600:
                return False
    return True


def run_preflight():
    oq05_path = ROOT / 'acceptance' / 'evidence' / 'desktop-probe' / 'evidence.json'
    oq05_pass = False
    if oq05_path.is_file():
        spec = importlib.util.spec_from_file_location(
            'desktop_probe', str(ROOT / 'acceptance' / 'desktop-probe' / 'probe.py')
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        try:
            res = mod.verify_evidence(json.loads(oq05_path.read_text()))
            oq05_pass = bool(res.get('oq05_pass'))
        except (OSError, ValueError, TypeError, json.JSONDecodeError):
            oq05_pass = False

    if shutil.which('voldctl'):
        cmd = ['voldctl', 'doctor']
    else:
        cmd = ['cargo', 'run', '--quiet', '--locked', '--bin', 'voldctl', '--', 'doctor']
    try:
        proc = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, timeout=60)
        rc = proc.returncode
        stdout = proc.stdout
    except (OSError, subprocess.SubprocessError):
        rc = 1
        stdout = ''

    data_control = None
    daemon_online = False
    failing_checks = []
    for line in stdout.splitlines():
        if line.startswith('data_control='):
            data_control = line.split('=', 1)[1].strip()
        elif line.startswith('daemon_online='):
            daemon_online = line.split('=', 1)[1].strip().lower() == 'true'
        elif ': fail' in line:
            failing_checks.append(line.split(':', 1)[0].strip())

    config_ok = (ROOT / 'config' / 'reference.toml').is_file()
    if not config_ok:
        failing_checks.append('config/reference.toml')
    perms_ok = _check_runtime_perms()
    return evaluate_preflight_summary(
        oq05_pass=oq05_pass,
        doctor_exit_code=rc,
        data_control=data_control,
        daemon_online=daemon_online,
        perms_ok=perms_ok,
        failing_checks=failing_checks,
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D M2 acceptance evidence verifier')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    group.add_argument('--self-test', action='store_true')
    group.add_argument('--list-ids', action='store_true')
    group.add_argument('--preflight', action='store_true')
    args = parser.parse_args(argv)

    if args.preflight:
        summary = run_preflight()
        print(json.dumps(summary, sort_keys=True))
        return 0 if summary['preflight_pass'] else 1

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
