#!/usr/bin/env bash
# Gives the disk back.
#
#   backend/scripts/clean.sh         # backend/target, the test database container and its network
#   backend/scripts/clean.sh --all   # the same, plus the janus-cargo-registry volume
set -euo pipefail

BACKEND="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
"$BACKEND/scripts/test-db.sh" stop
# target/ is written by the container's user, which is the caller's, so no root is needed.
rm -rf "$BACKEND/target"
if [ "${1:-}" = "--all" ]; then
  docker volume rm janus-cargo-registry >/dev/null 2>&1 || true
fi
