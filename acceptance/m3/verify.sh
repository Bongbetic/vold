#!/bin/sh
set -eu

HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$HERE/../.." && pwd)

case "${1:-}" in
  --self-test)
    exec python3 "$HERE/harness.py" --self-test
    ;;
  --replay)
    exec python3 "$HERE/harness.py" --replay
    ;;
  --verify-evidence)
    EVIDENCE="${2:-$ROOT/acceptance/evidence/m3/evidence.json}"
    exec python3 "$HERE/harness.py" --verify "$EVIDENCE"
    ;;
  *)
    echo "usage: $0 --self-test | --replay | --verify-evidence [PATH]" >&2
    exit 2
    ;;
esac
