#!/usr/bin/env bash
# Fails when a test skipped itself. A test that lacks something it needs (a
# database, root, a program) says SKIPPED and passes, which is right on a
# developer's computer; in CI nothing may be lacking.
#
# Usage: scripts/ci/no-skips.sh <log>...
set -euo pipefail
[ $# -gt 0 ] || { echo "usage: scripts/ci/no-skips.sh <log>..." >&2; exit 2; }

for log in "$@"; do
  [ -s "$log" ] || { echo "::error::$log is missing or empty: nothing ran"; exit 1; }
done
skipped="$(grep -haE 'SKIPPED|^skipped: ' "$@" || true)"
if [ -n "$skipped" ]; then
  printf '%s\n' "$skipped" | sort | uniq -c
  echo "::error::Some tests skipped themselves; the lines above say why."
  exit 1
fi
echo "No test skipped itself."
