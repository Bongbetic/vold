#!/bin/sh
set -eu

HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$HERE/../.." && pwd)

case "${1:-}" in
  --self-test)
    exec python3 "$HERE/harness.py" --self-test
    ;;
  --verify-evidence)
    EVIDENCE="${2:-$ROOT/acceptance/evidence/m2/evidence.json}"
    exec python3 "$HERE/harness.py" --verify "$EVIDENCE"
    ;;
  --preflight)
    exec python3 "$HERE/harness.py" --preflight
    ;;
  --list-ids)
    exec python3 "$HERE/harness.py" --list-ids
    ;;
  *)
    echo "usage: $0 --self-test | --preflight | --verify-evidence [PATH] | --list-ids" >&2
    exit 2
    ;;
esac
