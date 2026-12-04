#!/usr/bin/env bash
# The entrypoint of images/dev (scripts/mac-dev-up.sh runs it): the fake
# stack, scripts/dev-up.sh, with every port it listens on reachable from the
# host at the same number.
#
# Usage: nanode-dev-entrypoint [port]
# Environment: NANODE_DEV_PORT_RANGE "lo hi", the ports published from the
# host, which must also be the container's ephemeral range
# (net.ipv4.ip_local_port_range): the fakes, the sandboxes' proxies and the
# live views listen on 127.0.0.1 at ports the kernel picks from it.
#
# As root it adds the redirect and gives the volumes to the user `dev`, then
# runs the rest as `dev`. The stack listens on 127.0.0.1 only; a connection
# that Docker forwards arrives on eth0 at the container's address, so it is
# rewritten to 127.0.0.1 at the same port (route_localnet allows that).
# Only the published ports are rewritten.
set -euo pipefail

PORT="${1:-8080}"
read -r LO HI <<<"${NANODE_DEV_PORT_RANGE:-42000 42499}"
STATE=/work/.nanode-dev
RUN=/tmp/nanode-dev

if [ "$(id -u)" = 0 ]; then
  [ "$(cat /proc/sys/net/ipv4/conf/all/route_localnet)" = 1 ] ||
    { echo "start the container with --sysctl net.ipv4.conf.all.route_localnet=1" >&2; exit 1; }
  for p in "$PORT" "$LO:$HI"; do
    iptables -t nat -A PREROUTING -i eth0 -p tcp --dport "$p" -j DNAT --to-destination 127.0.0.1 ||
      { echo "could not add the port redirect (start the container with --cap-add NET_ADMIN)" >&2; exit 1; }
  done
  install -d -o dev -g dev /work/target /work/harness/node_modules /home/dev/.cargo
  chown dev:dev /work/target /work/harness/node_modules /home/dev/.cargo
  # setpriv replaces this process (runuser would stay in between and kill
  # the stack 2 seconds after a SIGTERM, before dev-up.sh has cleaned up).
  exec setpriv --reuid dev --regid dev --init-groups -- \
    env HOME=/home/dev USER=dev LOGNAME=dev CARGO_HOME=/home/dev/.cargo "$0" "$@"
fi

cd /work

# The harness's Linux packages, in their own volume; installed again when
# the lockfile changes.
lock_hash="$(sha256sum harness/package-lock.json | cut -d' ' -f1)"
if [ ! -x harness/node_modules/.bin/pi ] || [ "$(cat harness/node_modules/.nanode-lock 2>/dev/null)" != "$lock_hash" ]; then
  echo "installing the harness's packages (npm ci --ignore-scripts)" >&2
  find harness/node_modules -mindepth 1 -delete
  (cd harness && npm ci --ignore-scripts --no-audit --no-fund)
  printf '%s\n' "$lock_hash" >harness/node_modules/.nanode-lock
fi

# dev-up.sh builds quietly; build here first so a long first build shows
# its progress. The Linux build is in its own volume at /work/target.
echo "building (the first time takes a while; CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS)" >&2
cargo build -p nanode-fakes --bin nanode-fakes -p nanode-control --bin nanode-control \
  -p nanode-daemon --bin nanoded -p nanode-cli --bin nanode

mkdir -p "$STATE"
rm -f "$STATE/app.env" "$STATE/stack.env"
cleanup() { rm -f "$STATE/app.env" "$STATE/stack.env"; }
trap cleanup EXIT

scripts/dev-up.sh "$PORT" &
devup=$!
trap 'kill -INT "$devup" 2>/dev/null' INT
trap 'kill -TERM "$devup" 2>/dev/null' TERM

until [ -s "$RUN/env" ] && grep -q '^export SUPABASE_PUBLISHABLE_KEY=' "$RUN/env"; do
  if ! kill -0 "$devup" 2>/dev/null; then
    wait "$devup" || exit $?
    exit 1
  fi
  sleep 0.5
done

value() { sed -n "s/^export $1=//p" "$RUN/env"; }
fake() { sed -n "s/^$1=//p" "$RUN/fakes.env"; }
NANODE_URL="$(value NANODE_URL)"
SUPABASE_URL="$(value SUPABASE_URL)"
SUPABASE_PUBLISHABLE_KEY="$(value SUPABASE_PUBLISHABLE_KEY)"
github_users="$(fake NANODE_FAKES_GITHUB_USERS)"
# Throwaway local values, readable by this user only; the host's
# scripts/mac-dev-env.sh prints them, and debug builds of the app read
# app.env.
(
  umask 077
  cat >"$STATE/app.env.tmp" <<EOF
NANODE_URL=$NANODE_URL
SUPABASE_URL=$SUPABASE_URL
SUPABASE_PUBLISHABLE_KEY=$SUPABASE_PUBLISHABLE_KEY
DEV_EMAIL=dev@example.test
DEV_PASSWORD=pw-dev
EOF
  cat >"$STATE/stack.env.tmp" <<EOF
NANODE_URL=$NANODE_URL
SUPABASE_URL=$SUPABASE_URL
SUPABASE_PUBLISHABLE_KEY=$SUPABASE_PUBLISHABLE_KEY
DEV_EMAIL=dev@example.test
DEV_PASSWORD=pw-dev
GITHUB_USER_SESSION=${github_users##*:}
CRON_SHARED_SECRET=$(cat "$RUN/cron-secret")
S3_ENDPOINT=$(fake S3_ENDPOINT)
APNS_BASE_URL=$(fake APNS_BASE_URL)
APNS_TOPIC=$(fake NANODE_FAKES_APNS_TOPIC)
EOF
  mv "$STATE/app.env.tmp" "$STATE/app.env"
  mv "$STATE/stack.env.tmp" "$STATE/stack.env"
)
echo "nanode-dev: the stack is up; its settings are in .nanode-dev/app.env and .nanode-dev/stack.env" >&2

# A trapped signal ends `wait` early: wait again until dev-up.sh has
# stopped everything.
status=0
while kill -0 "$devup" 2>/dev/null; do
  wait "$devup" || status=$?
done
exit "$status"
