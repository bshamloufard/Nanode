#!/usr/bin/env bash
# The fake stack (scripts/dev-up.sh) on a Mac, in a Linux container: the
# daemon and the local sandbox provider need Linux. Every port the stack
# listens on is reachable from the Mac on 127.0.0.1 at the same number, so
# the URLs it hands out (the control plane, the fake Supabase, signed S3
# URLs, live views, the fake GitHub's pages) work unchanged from the Mac and
# from the iOS Simulator.
#
#   scripts/mac-dev-up.sh [port]   build the image if needed, start the stack
#                                  in the foreground; Ctrl-C stops it and
#                                  removes the container
#   scripts/mac-dev-up.sh --stop   stop the one that is running (from
#                                  another terminal, or when it runs detached)
#   scripts/mac-dev-env.sh         print its settings again
#
# Stopping takes about a minute: the stack itself stops in a second or two,
# then Docker Desktop releases the published ports, about 0.1 s each (a
# smaller NANODE_DEV_PORTS is quicker; four threads with a screen use about
# 100 ports, the Mac client's connections included).
#
# Needs Docker Desktop running. The source is bind-mounted; the Linux build
# and the harness's Linux packages live in Docker volumes (nanode-dev-target,
# nanode-dev-node-modules, nanode-dev-cargo), so the Mac's target/ and
# harness/node_modules are not touched. The first start builds everything
# (10 to 30 minutes). Once up it writes .nanode-dev/app.env (NANODE_URL,
# SUPABASE_URL, SUPABASE_PUBLISHABLE_KEY, DEV_EMAIL, DEV_PASSWORD) for debug
# builds of the app, and signs the Mac's target/debug/nanode in with
# NANODE_CONFIG_DIR=.nanode-dev/client. Both go when it stops.
#
# Environment:
#   NANODE_DEV_PORTS      the ports the fakes and sandboxes may use, published
#                         from the Mac (default 42000-42499); also the
#                         container's ephemeral range
#   NANODE_MAX_SANDBOXES, NANODE_APP_LINK_URL
#                         passed into the stack when set
#   NANODE_DEV_CONTAINER  the container's name (default nanode-dev)
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="$PWD"
NAME="${NANODE_DEV_CONTAINER:-nanode-dev}"
IMAGE=nanode-dev:local
STATE="$REPO/.nanode-dev"

running() { [ "$(docker inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null)" = true ]; }

case "${1:-}" in
  -h | --help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
  --stop)
    running || { echo "$NAME is not running" >&2; exit 1; }
    docker stop -t 60 "$NAME" >/dev/null
    echo "stopped $NAME" >&2
    exit 0
    ;;
esac

PORT="${1:-8080}"
RANGE="${NANODE_DEV_PORTS:-42000-42499}"
[[ "$PORT" =~ ^[0-9]+$ ]] || { echo "the port must be a number" >&2; exit 2; }
[[ "$RANGE" =~ ^([0-9]+)-([0-9]+)$ ]] || { echo "NANODE_DEV_PORTS must look like 42000-42499" >&2; exit 2; }
LO="${BASH_REMATCH[1]}" HI="${BASH_REMATCH[2]}"
[ "$LO" -ge 1024 ] && [ "$HI" -le 65535 ] && [ $((HI - LO)) -ge 63 ] ||
  { echo "NANODE_DEV_PORTS must be at least 64 ports between 1024 and 65535" >&2; exit 2; }
if [ "$PORT" -ge "$LO" ] && [ "$PORT" -le "$HI" ]; then
  echo "the port $PORT is inside NANODE_DEV_PORTS ($RANGE): give another" >&2; exit 2
fi

docker info >/dev/null 2>&1 || { echo "Docker is not running: open -a Docker, and wait for it" >&2; exit 1; }
if running; then
  echo "$NAME is already running: scripts/mac-dev-env.sh prints its settings;" >&2
  echo "scripts/mac-dev-up.sh --stop stops it" >&2
  exit 1
fi
if curl -s -o /dev/null -m 2 "http://127.0.0.1:$PORT/"; then
  echo "something on this Mac already listens on port $PORT; give another port" >&2
  exit 1
fi

# Cached layers make this quick after the first time.
echo "building the image $IMAGE (images/dev)" >&2
docker build -q -t "$IMAGE" --build-context claude-code=images/sandbox/claude-code images/dev >/dev/null

# The settings of a stack that is gone are useless: a new one makes new
# users and keys.
mkdir -p "$STATE"
chmod 700 "$STATE"
rm -rf "$STATE/app.env" "$STATE/stack.env" "$STATE/client"

pass=()
for v in NANODE_MAX_SANDBOXES NANODE_APP_LINK_URL; do
  [ -n "${!v:-}" ] && pass+=(-e "$v=${!v}")
done

# Started in the background (so it ignores the terminal's Ctrl-C); the trap
# stops it with `docker stop`, which lets dev-up.sh remove what it made.
docker run --rm --init --name "$NAME" \
  --cap-add NET_ADMIN \
  --sysctl net.ipv4.conf.all.route_localnet=1 \
  --sysctl net.ipv4.ip_local_port_range="$LO $HI" \
  -p "127.0.0.1:$PORT:$PORT" -p "127.0.0.1:$LO-$HI:$LO-$HI" \
  -e NANODE_DEV_PORT_RANGE="$LO $HI" ${pass[@]+"${pass[@]}"} \
  -v "$REPO:/work" \
  -v nanode-dev-target:/work/target \
  -v nanode-dev-node-modules:/work/harness/node_modules \
  -v nanode-dev-cargo:/home/dev/.cargo \
  "$IMAGE" "$PORT" &
docker_pid=$!

stopping=0
stop() {
  [ "$stopping" = 1 ] && return
  stopping=1
  echo "stopping $NAME (Nanode removes what it made)" >&2
  docker stop -t 60 "$NAME" >/dev/null 2>&1 || true
}
trap stop INT TERM
trap 'rm -rf "$STATE/app.env" "$STATE/stack.env" "$STATE/client"' EXIT

until [ -s "$STATE/stack.env" ]; do
  kill -0 "$docker_pid" 2>/dev/null || { wait "$docker_pid" || exit $?; exit 1; }
  sleep 1
done

# The Mac's client, signed in as the dev user (if it is built).
if [ -x target/debug/nanode ]; then
  eval "$(scripts/mac-dev-env.sh)"
  email="$(sed -n 's/^DEV_EMAIL=//p' "$STATE/stack.env")"
  password="$(sed -n 's/^DEV_PASSWORD=//p' "$STATE/stack.env")"
  if ! target/debug/nanode login --email "$email" --password "$password" >/dev/null; then
    echo "warning: signing the Mac's target/debug/nanode in failed" >&2
  fi
fi

cat >&2 <<EOF

Nanode is up in the container $NAME, reachable from this Mac (and the iOS
Simulator) on 127.0.0.1. In another terminal, from $REPO:

  eval "\$(scripts/mac-dev-env.sh)"
  nanode run --repo acme/web 'Hello'

The settings (also in $STATE/app.env for the app):

EOF
scripts/mac-dev-env.sh
echo >&2
echo "Ctrl-C (or scripts/mac-dev-up.sh --stop) stops it." >&2

status=0
while kill -0 "$docker_pid" 2>/dev/null; do
  wait "$docker_pid" || status=$?
done
exit "$status"
