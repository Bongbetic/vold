#!/usr/bin/env python3
"""Fail closed until complete, independently observed reference data is supported."""
import json
import pathlib
import sys
import harness

if len(sys.argv) != 2:
    sys.exit(2)
try:
    path = pathlib.Path(sys.argv[1])
    if not path.is_file():
        print(json.dumps({'reference_pass': False, 'status': 'missing reference evidence'}, sort_keys=True))
        sys.exit(1)
    if path.stat().st_size > 50_000_000:
        raise ValueError('oversized evidence')
    evidence = json.loads(path.read_text())
    result = harness.verify_evidence(evidence)
except (OSError, ValueError, TypeError):
    result = {'reference_pass': False, 'status': 'invalid evidence'}
print(json.dumps(result, sort_keys=True))
sys.exit(0 if result['reference_pass'] else 1)
