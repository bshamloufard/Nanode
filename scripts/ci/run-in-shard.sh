#!/usr/bin/env bash
# Lets several CI jobs share one `cargo test --workspace`. Each job gives
# cargo this script as its runner and names its shard; cargo then hands it
# every test program it built, and it runs only those of that shard. Every
# job so builds the same programs with the same features, and a new test
# lands in a shard without anyone listing it. Documentation tests know no
# runner, so every shard runs them; they take a second or two.
#
# Usage (cargo calls it):
#   NANODE_TEST_SHARD=daemon \
#   CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$PWD/scripts/ci/run-in-shard.sh" \
#   cargo test --workspace
#
# For each program it prints one line that scripts/ci/check-shards.py reads:
#   shard <name>: runs|leaves <package>/<program>
set -euo pipefail

shard="${NANODE_TEST_SHARD:?name the shard: control, daemon or rest}"

# The two packages whose tests take longest have a shard each.
case "$CARGO_PKG_NAME" in
  nanode-control) owner=control ;;
  nanode-daemon) owner=daemon ;;
  *) owner=rest ;;
esac

# target/debug/deps/<program>-<hash>
program="$(basename "$1" | sed -E 's/-[0-9a-f]{16}$//')"
if [ "$owner" != "$shard" ]; then
  echo "shard $shard: leaves $CARGO_PKG_NAME/$program"
  exit 0
fi
echo "shard $shard: runs $CARGO_PKG_NAME/$program"
exec "$@"
