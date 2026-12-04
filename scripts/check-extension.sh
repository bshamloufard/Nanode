#!/usr/bin/env bash
# Type-check Nanode's Pi extension (extensions/nanode) against the pinned
# Pi's types. Pi loads the TypeScript itself, so nothing is built; this only
# runs `tsc --noEmit`. Installs the pinned Pi in harness/ first if needed.
# Usage: scripts/check-extension.sh
set -euo pipefail

# The TypeScript compiler used for the check, pinned.
TYPESCRIPT_VERSION="7.0.2"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ ! -d "$ROOT/harness/node_modules/@earendil-works/pi-coding-agent" ]; then
  (cd "$ROOT/harness" && npm ci --ignore-scripts --no-audit --no-fund)
fi

cd "$ROOT/extensions/nanode"
npx --yes --package "typescript@${TYPESCRIPT_VERSION}" -- tsc --noEmit -p tsconfig.json
echo "extensions/nanode type-checks"
