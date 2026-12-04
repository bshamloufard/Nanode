#!/usr/bin/env bash
# The settings of the stack scripts/mac-dev-up.sh started, for a Mac shell:
#
#   eval "$(scripts/mac-dev-env.sh)"
#
# sets NANODE_URL, SUPABASE_URL, SUPABASE_PUBLISHABLE_KEY, NANODE_CONFIG_DIR
# (the Mac client's own state, .nanode-dev/client, signed in as the dev user
# by mac-dev-up.sh) and puts the Mac's target/debug on PATH. The comments it
# prints carry the rest: the dev user's email and password, the fake
# GitHub's user_session cookie, how to run the reaper by hand. They are
# throwaway local values. `--app` prints the path of the file debug builds
# of the app read instead (.nanode-dev/app.env).
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="$PWD"
NAME="${NANODE_DEV_CONTAINER:-nanode-dev}"
STATE="$REPO/.nanode-dev"

if [ "$(docker inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null)" != true ]; then
  echo "the stack is not running (start it with scripts/mac-dev-up.sh)" >&2
  exit 1
fi
[ -s "$STATE/stack.env" ] || { echo "the stack is still starting (see scripts/mac-dev-up.sh's output)" >&2; exit 1; }
if [ "${1:-}" = --app ]; then echo "$STATE/app.env"; exit 0; fi

# Read as data, never run.
get() { sed -n "s/^$1=//p" "$STATE/stack.env"; }
q() { printf '%q' "$1"; }
cat <<EOF
export NANODE_URL=$(q "$(get NANODE_URL)")
export SUPABASE_URL=$(q "$(get SUPABASE_URL)")
export SUPABASE_PUBLISHABLE_KEY=$(q "$(get SUPABASE_PUBLISHABLE_KEY)")
export NANODE_CONFIG_DIR=$(q "$STATE/client")
export PATH=$(q "$REPO/target/debug"):"\$PATH"
# dev user: $(get DEV_EMAIL) / $(get DEV_PASSWORD)  (the Mac client is already signed in)
# app settings file: $STATE/app.env
# fake GitHub (signed in as acme): the cookie user_session=$(get GITHUB_USER_SESSION)
# fake S3: $(get S3_ENDPOINT)   fake APNs: $(get APNS_BASE_URL) (bundle id $(get APNS_TOPIC))
# reaper by hand (it also runs every 10 s by itself):
#   curl -X POST -H "Authorization: Bearer $(get CRON_SHARED_SECRET)" $(get NANODE_URL)/internal/cron/tick
# a failed CI run on a branch a thread pushed:
#   docker exec -u dev $NAME /tmp/nanode-dev/bin/nanode-dev-ci-fail <branch>
EOF
