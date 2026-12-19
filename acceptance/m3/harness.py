#!/usr/bin/env python3
"""M3 VoldStatusBar replay verifier and fail-closed live evidence validator (SRS §§5, 6, 9)."""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys

REQUIRED_M3_IDS = frozenset({'AT-12', 'AT-29', 'AT-30', 'AT-47', 'AT-53'})
FORBIDDEN_KEYS = frozenset({
    'text', 'transcript', 'raw_asr', 'final_text', 'clipboard_text',
    'clipboard_content', 'payload_bytes', 'raw_keys', 'keystrokes',
})

ROOT = pathlib.Path(__file__).resolve().parents[2]
UI_DIR = ROOT / 'ui' / 'VoldStatusBar'
DESIGN_MD = ROOT / 'docs' / 'design.md'
FIXTURES = pathlib.Path(__file__).resolve().parent / 'replay_fixtures.jsonl'

EXPECTED_QML_MARKERS = (
    'WlrLayershell.namespace: "vold-overlay"',
    'WlrLayershell.keyboardFocus: WlrKeyboardFocus.None',
    'mask: Region {}',
    'focusable: false',
    'reducedMotion',
)

EXPECTED_HEX_TOKENS = (
    '#262626', '#393939', '#f4f4f4', '#c6c6c6',
    '#4589ff', '#a56eff', '#33b1ff',
    '#42be65', '#f1c21b', '#fa4d56',
)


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


def approved_prototype_sha256(design_path=DESIGN_MD):
    text = design_path.read_text()
    if not re.search(r'^Status:\s*active$', text, re.M):
        raise ValueError('docs/design.md is not Status: active')
    match = re.search(r'^SHA-256:\s*`?([0-9a-f]{64})`?$', text, re.M)
    if not match:
        raise ValueError('missing approved prototype SHA-256 in docs/design.md')
    return match.group(1)


def verify_replay():
    """Run deterministic replay of all SRS §5 fixtures through the real JS spec/reducer."""
    qml_text = (UI_DIR / 'VoldStatusBar.qml').read_text()
    for marker in EXPECTED_QML_MARKERS:
        if marker not in qml_text:
            raise ValueError(f'missing QML contract marker: {marker}')

    spec_src = (UI_DIR / 'StatusSpec.js').read_text()
    for hex_tok in EXPECTED_HEX_TOKENS:
        if hex_tok not in spec_src:
            raise ValueError(f'missing Carbon token {hex_tok} in StatusSpec.js')

    # Verify zero external URLs across UI files (R2).
    for ui_file in UI_DIR.iterdir():
        if ui_file.is_file() and ui_file.suffix in ('.qml', '.js', '.json'):
            if re.search(r'https?://', ui_file.read_text()):
                raise ValueError(f'external URL forbidden in {ui_file.name}')

    script = r"""
const fs = require('fs');
const vm = require('vm');
const specPath = process.argv[1];
const reducerPath = process.argv[2];
const fixturesPath = process.argv[3];

function loadPragmaLib(filePath, extra) {
  const raw = fs.readFileSync(filePath, 'utf8').replace(/^\s*\.pragma library\s*\n/, '');
  const sandbox = Object.assign({ module: { exports: {} }, exports: {}, console }, extra || {});
  vm.runInNewContext(raw, sandbox, { filename: filePath });
  return sandbox.module.exports;
}

const Spec = loadPragmaLib(specPath);
const Reducer = loadPragmaLib(reducerPath, { require: () => Spec });

const lines = fs.readFileSync(fixturesPath, 'utf8').trim().split('\n').map(l => JSON.parse(l));
let model = Reducer.createInitialState();
const outcomesSeen = new Set();
const chunkCopies = [];
let warmupClearedByComplete = false;

for (const ev of lines) {
  const res = Reducer.applyEvent(model, ev, ['eDP-1', 'DP-1'], Spec);
  model = res.model;
  if (ev.event === 'state_snapshot' && ev.state === 'LISTENING_PTT') {
    if (model.copy !== 'Listening' || model.profile !== 'code' || model.output !== 'eDP-1') {
      throw new Error('AT-12 snapshot reconnect failed');
    }
  }
  if (ev.event === 'chunk_progress') {
    chunkCopies.push(model.copy);
  }
  if (ev.event === 'utterance_completed') {
    outcomesSeen.add(ev.outcome);
    const expected = Spec.OUTCOMES[ev.outcome];
    if (!expected) throw new Error('unknown outcome: ' + ev.outcome);
    if (model.copy !== expected.copy || model.accent !== expected.accent || res.outcome_duration_ms !== expected.duration_ms) {
      throw new Error('AT-30 mismatch for ' + ev.outcome);
    }
    if (model.fallback_badge !== Boolean(ev.fallback_used)) {
      throw new Error('AT-30 fallback badge mismatch for ' + ev.outcome);
    }
    if (ev.outcome === 'NO_TARGET_WINDOW' && model.output !== 'DP-1') {
      throw new Error('AT-53 cross-monitor routing failed');
    }
  }
}

// AT-29: ordered chunk progress copies
const expectedChunks = ['Formatting 1/3...', 'Formatting 2/3...', 'Formatting 3/3...'];
if (JSON.stringify(chunkCopies) !== JSON.stringify(expectedChunks)) {
  throw new Error('AT-29 chunk copies mismatch: ' + JSON.stringify(chunkCopies));
}

// AT-47: independent notice clearing on utterance_completed even without transient_cleared
let m47 = Reducer.createInitialState();
m47 = Reducer.applyEvent(m47, { event: 'transient_notice', code: 'COLD_WARMUP', utterance_id: 99, duration_ms: null, output: 'eDP-1' }, ['eDP-1'], Spec).model;
if (m47.active_notices.length !== 1) throw new Error('AT-47 notice did not open');
m47 = Reducer.applyEvent(m47, { event: 'utterance_completed', utterance_id: 99, outcome: 'PASTE_DISPATCHED', destination: 'window_paste', fallback_used: true, fallback_reason: 'llm_unavailable', fallback_chunks: 1, total_chunks: 1, output: 'eDP-1', duration_ms: 1200 }, ['eDP-1'], Spec).model;
if (m47.active_notices.length !== 0 || !m47.fallback_badge || m47.copy !== 'Text sent.') {
  throw new Error('AT-47 independent notice clear failed');
}
warmupClearedByComplete = true;

// Sensitive app_id masking defense-in-depth
let ms = Reducer.createInitialState();
ms = Reducer.applyEvent(ms, { event: 'state_snapshot', state: 'LISTENING_PTT', mode: 'ptt', utterance_id: 1, profile: 'default', app_id: 'secret-app', sensitive: true, output: 'eDP-1' }, ['eDP-1'], Spec).model;
if (ms.app_id !== null) throw new Error('sensitive app_id leak');

// Ensure all 30 outcomes were exercised.
const allOutcomes = Object.keys(Spec.OUTCOMES);
const missing = allOutcomes.filter(o => !outcomesSeen.has(o));
if (missing.length > 0) throw new Error('missing outcomes in replay fixtures: ' + missing.join(','));

console.log(JSON.stringify({ ok: true, outcomes: allOutcomes.length, transients: Object.keys(Spec.TRANSIENTS).length, warmupClearedByComplete }));
"""
    proc = subprocess.run(
        ['node', '-e', script, str(UI_DIR / 'StatusSpec.js'), str(UI_DIR / 'EventReducer.js'), str(FIXTURES)],
        capture_output=True,
        text=True,
        timeout=10,
    )
    if proc.returncode != 0:
        raise ValueError(f'replay failed: {proc.stderr.strip() or proc.stdout.strip()}')
    return json.loads(proc.stdout.strip())


def verify_evidence(evidence, expected_proto_sha=None):
    if not isinstance(evidence, dict):
        raise ValueError('evidence must be an object')
    _check_no_forbidden_keys(evidence)
    if evidence.get('schema') != 1:
        raise ValueError('unsupported evidence schema')
    if evidence.get('digest') != record_digest(evidence):
        raise ValueError('evidence digest mismatch')

    rev = evidence.get('git_revision')
    if not isinstance(rev, str) or not rev.strip():
        raise ValueError('missing git_revision')

    expected_sha = expected_proto_sha or approved_prototype_sha256()
    if evidence.get('prototype_sha256') != expected_sha:
        raise ValueError('prototype_sha256 does not match docs/design.md')

    results = evidence.get('results')
    if not isinstance(results, dict):
        raise ValueError('missing results map')

    missing = sorted(REQUIRED_M3_IDS - set(results.keys()))
    if missing:
        raise ValueError(f'missing required M3 test results: {", ".join(missing)}')

    failed = sorted(tid for tid in REQUIRED_M3_IDS if results.get(tid) != 'pass')
    if failed:
        raise ValueError(f'failing M3 tests: {", ".join(failed)}')

    return {
        'm3_pass': True,
        'git_revision': rev,
        'passed_count': len(REQUIRED_M3_IDS),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description='V.O.L.D M3 overlay replay & evidence verifier')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--self-test', action='store_true')
    group.add_argument('--replay', action='store_true')
    group.add_argument('--verify', metavar='EVIDENCE_JSON')
    args = parser.parse_args(argv)

    if args.replay:
        print(json.dumps(verify_replay(), sort_keys=True))
        return 0

    if args.self_test:
        verify_replay()
        import unittest
        here = pathlib.Path(__file__).resolve().parent
        suite = unittest.defaultTestLoader.discover(str(here), pattern='test_*.py')
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    path = pathlib.Path(args.verify)
    if not path.is_file():
        print(json.dumps({'m3_pass': False, 'status': 'missing m3 acceptance evidence'}, sort_keys=True))
        return 1
    try:
        evidence = json.loads(path.read_text())
        print(json.dumps(verify_evidence(evidence), sort_keys=True))
        return 0
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({'m3_pass': False, 'status': str(exc)}, sort_keys=True))
        return 1


if __name__ == '__main__':
    sys.exit(main())
