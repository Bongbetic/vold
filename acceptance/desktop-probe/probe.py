#!/usr/bin/env python3
"""Redacted desktop feasibility probe and OQ-05 / OQ-04 evidence verifier.

Never records clipboard contents, raw keystrokes, or personal transcripts.
"""
import argparse
import hashlib
import json
import os
import pathlib
import re
import socket
import subprocess
import sys

FORBIDDEN_KEYS = frozenset({
    'text', 'transcript', 'raw_asr', 'final_text', 'clipboard_text',
    'clipboard_content', 'payload_bytes', 'raw_keys', 'keystrokes',
})
PASSWORD_NAMESPACE_RE = re.compile(r'(polkit|pinentry|askpass|password|keyring|ssh-askpass|sudo|auth-agent)', re.I)
DATA_CONTROL_PROTOCOLS = frozenset({'ext_data_control_v1', 'zwlr_data_control_v1'})


def record_digest(record):
    body = {k: v for k, v in record.items() if k != 'digest'}
    encoded = json.dumps(body, sort_keys=True, separators=(',', ':'), ensure_ascii=False, allow_nan=False).encode()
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


def verify_evidence(evidence):
    """Fail-closed validation of redacted OQ-05 (a-d) and OQ-04 probe evidence."""
    if not isinstance(evidence, dict):
        raise ValueError('evidence must be an object')
    _check_no_forbidden_keys(evidence)
    if evidence.get('schema') != 1:
        raise ValueError('unsupported evidence schema')
    if evidence.get('digest') != record_digest(evidence):
        raise ValueError('evidence digest mismatch')

    versions = evidence.get('versions')
    if not isinstance(versions, dict) or not all(
        isinstance(versions.get(k), str) and versions[k].strip()
        for k in ('niri', 'dms', 'wayland_data_control_backend')
    ):
        raise ValueError('missing installed desktop versions')

    protocols = evidence.get('data_control_protocols')
    if not isinstance(protocols, list) or not protocols or any(p not in DATA_CONTROL_PROTOCOLS for p in protocols):
        raise ValueError('missing or invalid advertised data-control protocols')
    selected = evidence.get('selected_data_control_protocol')
    if selected not in protocols:
        raise ValueError('selected data-control protocol not advertised')

    oq05 = evidence.get('oq05')
    if not isinstance(oq05, dict):
        raise ValueError('missing oq05 section')
    required_bools = (
        'a_no_focused_window_on_popup',
        'b_identifies_focused_popup_namespace',
        'b_mapped_popup_switch_observed',
        'd_layer_events_supported',
        'ondemand_proves_focus_claimed',
    )
    for key in required_bools:
        if type(oq05.get(key)) is not bool:
            raise ValueError(f'missing or non-bool oq05.{key}')
    if oq05['ondemand_proves_focus_claimed']:
        raise ValueError('OnDemand keyboard interactivity alone cannot prove focus')

    persistent = oq05.get('c_persistent_layers')
    if not isinstance(persistent, list):
        raise ValueError('missing oq05.c_persistent_layers')
    for layer in persistent:
        if not isinstance(layer, dict) or not isinstance(layer.get('namespace'), str) or not layer['namespace'].strip():
            raise ValueError('invalid persistent layer record')
        if layer.get('interactivity') not in ('none', 'on_demand', 'exclusive'):
            raise ValueError('invalid persistent layer interactivity')
        if not isinstance(layer.get('output'), str) or not layer['output'].strip():
            raise ValueError('invalid persistent layer output')

    # AS-11 safety: never ignore password prompts
    ignore_ns = evidence.get('layer_ignore_namespaces')
    allow_ns = evidence.get('layer_allow_namespaces')
    if not isinstance(ignore_ns, list) or not all(isinstance(x, str) and x.strip() for x in ignore_ns):
        raise ValueError('invalid layer_ignore_namespaces')
    if not isinstance(allow_ns, list) or not all(isinstance(x, str) and x.strip() for x in allow_ns):
        raise ValueError('invalid layer_allow_namespaces')
    for ns in ignore_ns:
        if PASSWORD_NAMESPACE_RE.search(ns):
            raise ValueError(f'refusing to ignore password-prompt namespace: {ns}')

    # Q-004b consistency
    allowlisted_enabled = evidence.get('allowlisted_popup_enabled')
    if type(allowlisted_enabled) is not bool:
        raise ValueError('missing allowlisted_popup_enabled')
    popup_capable = (
        oq05['a_no_focused_window_on_popup']
        and oq05['b_identifies_focused_popup_namespace']
        and oq05['b_mapped_popup_switch_observed']
    )
    if not popup_capable and (allowlisted_enabled or allow_ns):
        raise ValueError('Q-004b requires allowlisted popup dictation disabled when OQ-05 (a/b) fail')
    if allowlisted_enabled and not allow_ns:
        raise ValueError('allowlisted popup dictation enabled without namespaces')
    if not allowlisted_enabled and allow_ns:
        raise ValueError('layer_allow_namespaces must be empty when popup dictation is disabled')

    # OQ-05 (d) polling decision
    poll_ms = evidence.get('layer_poll_interval_ms')
    if oq05['d_layer_events_supported']:
        if poll_ms is not None:
            raise ValueError('layer_poll_interval_ms must be null when layer events are supported')
    else:
        if type(poll_ms) is not int or poll_ms <= 0:
            raise ValueError('layer_poll_interval_ms must be positive int when layer events are absent')

    # OQ-04 browser MIME inventory (allow explicit owner waiver for at most one uninstalled browser)
    browser_mimes = evidence.get('oq04_browser_mimes')
    if not isinstance(browser_mimes, dict):
        raise ValueError('missing oq04_browser_mimes')
    measured_browsers = 0
    for browser in ('firefox', 'chromium'):
        entry = browser_mimes.get(browser)
        if isinstance(entry, dict):
            if entry.get('waived') is not True:
                raise ValueError(f'invalid waiver flag for {browser}')
            reason = entry.get('reason')
            if not isinstance(reason, str) or not reason.strip():
                raise ValueError(f'missing waiver reason for {browser}')
        elif isinstance(entry, list) and entry and all(isinstance(m, str) and m.strip() for m in entry):
            measured_browsers += 1
        else:
            raise ValueError(f'missing MIME inventory for {browser}')
    if measured_browsers == 0:
        raise ValueError('at least one browser MIME inventory must be measured')

    # Conditional AT-52 applicability
    conditional = evidence.get('conditional_at52_applicable')
    if not isinstance(conditional, dict):
        raise ValueError('missing conditional_at52_applicable')
    for test_id in ('AT-52b', 'AT-52c', 'AT-52d', 'AT-52g'):
        if conditional.get(test_id) is not allowlisted_enabled:
            raise ValueError(f'{test_id} applicability disagrees with allowlisted_popup_enabled')

    return {
        'oq05_pass': True,
        'selected_protocol': selected,
        'allowlisted_popup_enabled': allowlisted_enabled,
        'polling_required': not oq05['d_layer_events_supported'],
    }


def _niri_query(socket_path, request_obj):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(2.0)
        conn.connect(socket_path)
        conn.sendall((json.dumps(request_obj) + '\n').encode())
        chunks = []
        while True:
            data = conn.recv(65536)
            if not data:
                break
            chunks.append(data)
            if b'\n' in data:
                break
    line = b''.join(chunks).split(b'\n', 1)[0]
    return json.loads(line)


def collect_probe():
    """Best-effort live read-only probe emitting redacted metadata only."""
    niri_version = 'unavailable'
    try:
        niri_version = subprocess.check_output(['niri', '--version'], text=True, timeout=3).strip()
    except (OSError, subprocess.SubprocessError):
        pass
    niri_socket = os.environ.get('NIRI_SOCKET', '')
    focused_window_present = None
    layers_snapshot = []
    if niri_socket and pathlib.Path(niri_socket).exists():
        try:
            fw = _niri_query(niri_socket, {'FocusedWindow': None})
            focused_window_present = fw.get('Ok', {}).get('FocusedWindow') is not None
        except (OSError, ValueError, json.JSONDecodeError):
            pass
        try:
            lr = _niri_query(niri_socket, {'Layers': None})
            for layer in lr.get('Ok', {}).get('Layers', []) or []:
                layers_snapshot.append({
                    'namespace': str(layer.get('namespace', '')),
                    'output': str(layer.get('output', '')),
                    'interactivity': str(layer.get('keyboard_interactivity', 'none')).lower(),
                })
        except (OSError, ValueError, json.JSONDecodeError):
            pass
    report = {
        'schema': 1,
        'mode': 'live_snapshot_incomplete',
        'niri_version': niri_version,
        'niri_socket_present': bool(niri_socket and pathlib.Path(niri_socket).exists()),
        'focused_window_present': focused_window_present,
        'observed_layers': layers_snapshot,
    }
    report['digest'] = record_digest(report)
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D OQ-05 / OQ-04 redacted desktop probe')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--probe', action='store_true')
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    group.add_argument('--self-test', action='store_true')
    parser.add_argument('--output', metavar='OUT_JSON')
    args = parser.parse_args(argv)

    if args.self_test:
        import unittest
        here = pathlib.Path(__file__).resolve().parent
        suite = unittest.defaultTestLoader.discover(str(here), pattern='test_*.py')
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    if args.probe:
        report = collect_probe()
        text = json.dumps(report, indent=2, sort_keys=True) + '\n'
        if args.output:
            path = pathlib.Path(args.output)
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
            with os.fdopen(fd, 'w') as stream:
                stream.write(text)
        else:
            sys.stdout.write(text)
        return 0

    path = pathlib.Path(args.verify)
    if not path.is_file():
        print(json.dumps({'oq05_pass': False, 'status': 'missing desktop-probe evidence'}, sort_keys=True))
        return 1
    try:
        evidence = json.loads(path.read_text())
        result = verify_evidence(evidence)
        print(json.dumps(result, sort_keys=True))
        return 0
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({'oq05_pass': False, 'status': str(exc)}, sort_keys=True))
        return 1


if __name__ == '__main__':
    sys.exit(main())
