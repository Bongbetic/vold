#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
case "${1-}" in
  --self-test)
    [ "$#" -eq 1 ] || exit 2
    PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s "$here" -p 'test_*.py'
    ;;
  --verify-evidence)
    [ "$#" -eq 1 ] || exit 2
    PYTHONDONTWRITEBYTECODE=1 python3 "$here/verify_evidence.py" "$here/../evidence/m1/evidence.json"
    ;;
  --verify)
    [ "$#" -eq 2 ] || exit 2
    PYTHONDONTWRITEBYTECODE=1 python3 "$here/verify_evidence.py" "$2"
    ;;
  *)
    printf '%s\n' 'usage: verify.sh --self-test | --verify-evidence | --verify EVIDENCE.json' >&2
    exit 2
    ;;
esac
