#!/usr/bin/env bash
# The app keeps its log whole, run on a Mac against the local stack
# (scripts/mac-dev-up.sh): cutting the network mid-stream leaves no gaps and
# no duplicates after reconnect.
#
#   ios/EndToEnd/reconnect.sh [cut|kill]
#
#   cut   (default) the app talks to the control plane through a TCP relay;
#         the relay is killed while text streams (no close frame), kept down
#         until the turn has ended, and started again.
#   kill  the app is killed while text streams and launched again after the
#         turn has ended: it must resume from what it stored.
#
# Then the events the app stored (its SQLite file in the simulator) are
# compared with the server's own log, read by the command-line client:
# seq 1…n once each, with the same type, turn_id and data.
#
# Needs: the stack up, the app built (xcodebuild … -derivedDataPath
# ios/.build-xcode), a booted simulator, python3, sqlite3.
# Environment: SIM (a simulator's UDID; default "booted"), RELAY_PORT (8081),
# OUT (where the recording and screenshots go).
set -euo pipefail
cd "$(dirname "$0")/../.."

MODE="${1:-cut}"
SIM="${SIM:-booted}"
RELAY_PORT="${RELAY_PORT:-8081}"
OUT="${OUT:-${TMPDIR:-/tmp}/nanode-exit-b-$MODE}"
APP=ios/.build-xcode/Build/Products/Debug-iphonesimulator/Nanode.app
BUNDLE=dev.nanode.app
[ -f .nanode-dev/app.env ] || { echo "the local stack is not up: scripts/mac-dev-up.sh" >&2; exit 1; }
[ -d "$APP" ] || { echo "build the app first (docs/getting-started.md, The iOS app)" >&2; exit 1; }
set -a; . .nanode-dev/app.env; set +a
eval "$(scripts/mac-dev-env.sh)"
CONTROL_PORT="${NANODE_URL##*:}"
mkdir -p "$OUT"

relay_pid=""
start_relay() {
  python3 - "$RELAY_PORT" "$CONTROL_PORT" <<'PY' &
import asyncio, sys
listen, target = int(sys.argv[1]), int(sys.argv[2])
async def pump(r, w):
    try:
        while data := await r.read(65536):
            w.write(data); await w.drain()
    except Exception:
        pass
    finally:
        w.close()
async def handle(r, w):
    try:
        ur, uw = await asyncio.open_connection("127.0.0.1", target)
    except Exception:
        w.close(); return
    await asyncio.gather(pump(r, uw), pump(ur, w))
async def main():
    server = await asyncio.start_server(handle, "127.0.0.1", listen)
    async with server:
        await server.serve_forever()
asyncio.run(main())
PY
  relay_pid=$!
  sleep 0.5
}
stop_relay() { [ -n "$relay_pid" ] && kill -KILL "$relay_pid" 2>/dev/null; wait "$relay_pid" 2>/dev/null || true; relay_pid=""; }
rec_pid=""
cleanup() { stop_relay; [ -n "$rec_pid" ] && kill -INT "$rec_pid" 2>/dev/null; wait 2>/dev/null || true; }
trap cleanup EXIT

SCRIPT='Count for me.

[[nanode-fake-script
1:
  slow: 150
  chunk: 3
  say: One, two, three, four, five, six, seven, eight, nine, ten, eleven, twelve, thirteen, fourteen, fifteen, sixteen, seventeen, eighteen, nineteen, twenty, twenty-one, twenty-two, twenty-three, twenty-four.
  bash: for i in $(seq 20); do echo line $i; sleep 1; done
2:
  say: Done counting.
]]'

launch() {  # launch [extra arguments…]
  xcrun simctl launch "$SIM" "$BUNDLE" -nanodeURL "http://127.0.0.1:$RELAY_PORT" \
    -supabaseURL "$SUPABASE_URL" -publishableKey "$SUPABASE_PUBLISHABLE_KEY" \
    -devEmail "$DEV_EMAIL" -devPassword "$DEV_PASSWORD" "$@" >/dev/null
}
shot() { xcrun simctl io "$SIM" screenshot "$OUT/$1.png" >/dev/null 2>&1; }
threads_before="$(nanode --json threads 2>/dev/null | grep -o '"id":"[^"]*"' | sort || true)"

echo "== a fresh install, through the relay on $RELAY_PORT"
start_relay
xcrun simctl terminate "$SIM" "$BUNDLE" 2>/dev/null || true
xcrun simctl uninstall "$SIM" "$BUNDLE" 2>/dev/null || true
xcrun simctl install "$SIM" "$APP"
xcrun simctl io "$SIM" recordVideo --codec h264 --force "$OUT/recording.mp4" >/dev/null 2>&1 &
rec_pid=$!
sleep 1
launch -devNewThread "$SCRIPT" -devRepo acme/web

echo "== waiting for the thread and its first streamed text"
THREAD=""
for _ in $(seq 300); do
  now="$(nanode --json threads 2>/dev/null | grep -o '"id":"[^"]*"' | sort || true)"
  THREAD="$(comm -13 <(echo "$threads_before") <(echo "$now") | head -1 | sed 's/.*:"\(.*\)"/\1/')"
  [ -n "$THREAD" ] && break
  sleep 0.2
done
[ -n "$THREAD" ] || { echo "the app did not create a thread" >&2; exit 1; }
echo "   thread $THREAD"
for _ in $(seq 100); do
  nanode --json events "$THREAD" 2>/dev/null | grep -q '"item.started"' && break
  sleep 0.2
done
sleep 2.5
shot 1-streaming

if [ "$MODE" = cut ]; then
  echo "== cutting the network mid-stream (the relay is killed; no close frame)"
  stop_relay
else
  echo "== killing the app mid-stream"
  xcrun simctl terminate "$SIM" "$BUNDLE"
fi
sleep 3
shot 2-cut

echo "== waiting for the turn to end on the server"
for _ in $(seq 240); do
  nanode --json events "$THREAD" 2>/dev/null | grep -q '"turn.completed"' && break
  sleep 0.5
done
nanode --json events "$THREAD" | grep -q '"turn.completed"' || { echo "the turn did not end" >&2; exit 1; }
sleep 2

if [ "$MODE" = cut ]; then
  echo "== the network is back"
  start_relay
else
  echo "== launching the app again"
  launch
fi

echo "== waiting for the app to catch up"
DATA="$(xcrun simctl get_app_container "$SIM" "$BUNDLE" data)"
server_last="$(nanode --json events "$THREAD" | grep -o '"seq":[0-9]*' | tail -1 | cut -d: -f2)"
DB=""
stored_last=0
for _ in $(seq 120); do
  DB="$(find "$DATA/Library/Application Support/Nanode" -name '*.sqlite' 2>/dev/null | head -1)"
  if [ -n "$DB" ]; then
    stored_last="$(sqlite3 "file:$DB?mode=ro" "select coalesce(max(seq),0) from events where thread_id='$THREAD'" 2>/dev/null || echo 0)"
    server_last="$(nanode --json events "$THREAD" | grep -o '"seq":[0-9]*' | tail -1 | cut -d: -f2)"
    [ "$stored_last" = "$server_last" ] && break
  fi
  sleep 0.5
done
sleep 2
shot 3-caught-up
kill -INT "$rec_pid" 2>/dev/null || true; wait "$rec_pid" 2>/dev/null || true; rec_pid=""

echo "== comparing the app's stored events with the server's log"
nanode --json events "$THREAD" > "$OUT/server-events.jsonl"
sqlite3 "file:$DB?mode=ro" "select json from events where thread_id='$THREAD' order by seq" > "$OUT/app-events.jsonl"
sqlite3 "file:$DB?mode=ro" "select 'rows', count(*), 'distinct', count(distinct seq), 'min', min(seq), 'max', max(seq) from events where thread_id='$THREAD'; select 'last_applied', last_applied, 'low_seq', low_seq from threads where id='$THREAD'"
python3 - "$OUT/server-events.jsonl" "$OUT/app-events.jsonl" <<'PY'
import json, sys
def load(path):
    out = []
    for line in open(path):
        line = line.strip()
        if not line: continue
        v = json.loads(line)
        if isinstance(v, dict) and isinstance(v.get("event"), dict): out.append(v["event"])
        elif isinstance(v, dict) and "events" in v: out.extend(v["events"])
        elif isinstance(v, dict) and "seq" in v: out.append(v)
    return out
server, app = load(sys.argv[1]), load(sys.argv[2])
key = lambda e: {k: e.get(k) for k in ("seq", "type", "turn_id", "data")}
s_seqs, a_seqs = [e["seq"] for e in server], [e["seq"] for e in app]
ok = True
if a_seqs != list(range(1, len(a_seqs) + 1)):
    ok = False; print("FAIL: the app's seqs are not 1…n once each:", a_seqs)
if s_seqs != a_seqs:
    ok = False; print(f"FAIL: server has {len(s_seqs)} events (last {s_seqs[-1] if s_seqs else None}), the app {len(a_seqs)} (last {a_seqs[-1] if a_seqs else None})")
for s, a in zip(server, app):
    if key(s) != key(a):
        ok = False; print("FAIL: seq", s["seq"], "differs:", s["type"], "vs", a["type"]); break
finals = {e["data"]["item"]["id"]: e for e in app if e["type"] == "item.completed"} if ok else {}
print(f"server {len(server)} events, app {len(app)} events, {len(finals)} completed items")
print("PASS: no gaps, no duplicates, identical type, turn_id and data" if ok else "FAILED")
sys.exit(0 if ok else 1)
PY
echo "evidence in $OUT"
