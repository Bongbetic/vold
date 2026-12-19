#!/bin/sh
set -eu

HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$HERE/../.." && pwd)

case "${1:-}" in
  --self-test)
    exec python3 "$HERE/verifier.py" --self-test
    ;;
  --verify-evidence)
    EVIDENCE="${2:-$ROOT/acceptance/evidence/release/evidence.json}"
    exec python3 "$HERE/verifier.py" --verify "$EVIDENCE"
    ;;
  *)
    echo "usage: $0 --self-test | --verify-evidence [PATH]" >&2
    exit 2
    ;;
esac
