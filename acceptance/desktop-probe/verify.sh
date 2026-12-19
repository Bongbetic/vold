#!/usr/bin/env bash
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"

case "${1:-}" in
  --self-test)
    exec python3 "$HERE/probe.py" --self-test
    ;;
  --verify-evidence)
    EVIDENCE="${2:-$ROOT/acceptance/evidence/desktop-probe/evidence.json}"
    exec python3 "$HERE/probe.py" --verify "$EVIDENCE"
    ;;
  *)
    echo "Usage: $0 [--self-test | --verify-evidence [path]]" >&2
    exit 2
    ;;
esac
