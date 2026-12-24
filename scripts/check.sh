#!/usr/bin/env bash
# Everything CI checks before it runs the tests, in one command, side by
# side. Run it before you commit.
#
# Usage: scripts/check.sh             every part
#        scripts/check.sh <part>...   only these
# Parts:
#   format      cargo fmt changes nothing
#   clippy      no warning in any crate, tests and benchmarks included
#   extension   the Pi extension type-checks (scripts/check-extension.sh)
#   links       links and paths lead somewhere (scripts/check-links.py)
#   scripts     the scripts keep their promises (scripts/test-scripts.sh)
# Needs cargo, npm, git and python3. The daemon and the scripts' tests need
# Linux: on a Mac clippy leaves nanode-daemon out and `scripts` is not run,
# and both say so.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib/common.sh

ALL_PARTS=(format clippy extension links scripts)

on_linux() { [ "$(uname -s)" = Linux ]; }

check_format() { cargo fmt --all -- --check; }
check_clippy() {
  local packages=(--workspace)
  on_linux || packages+=(--exclude nanode-daemon)
  cargo clippy "${packages[@]}" --all-targets -- -D warnings
}
check_extension() { scripts/check-extension.sh; }
check_links() { scripts/check-links.py; }
check_scripts() { scripts/test-scripts.sh; }

case "${1:-}" in -h | --help) print_help; exit 0 ;; esac
parts=("$@")
if [ ${#parts[@]} = 0 ]; then
  parts=("${ALL_PARTS[@]}")
  if ! on_linux; then
    parts=(format clippy extension links)
    echo "note: this is not Linux, so nanode-daemon is not checked by clippy and the scripts' tests do not run"
  fi
fi
for part in "${parts[@]}"; do
  case " ${ALL_PARTS[*]} " in
    *" $part "*) ;;
    *) echo "unknown part: $part (one of: ${ALL_PARTS[*]})" >&2; exit 2 ;;
  esac
done

logs="$(mktemp -d "${TMPDIR:-/tmp}/nanode-check.XXXXXX")"
trap 'rm -rf "$logs"' EXIT

# run_part <part>: runs it with its output kept, and says how it went. A
# part that fails leaves <part>.failed beside its log.
run_part() {
  local start=$SECONDS
  if "check_$1" >"$logs/$1" 2>&1; then
    echo "ok    $1 ($((SECONDS - start)) s)"
  else
    : >"$logs/$1.failed"
    echo "FAIL  $1 ($((SECONDS - start)) s)"
  fi
}
for part in "${parts[@]}"; do run_part "$part" & done
wait

failed=0
for part in "${parts[@]}"; do
  [ -e "$logs/$part.failed" ] || continue
  failed=1
  printf '\n== %s\n' "$part"
  cat "$logs/$part"
done
exit "$failed"
