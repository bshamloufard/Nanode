#!/usr/bin/env bash
# Records scripts/demo.sh as a video: an xterm running the demo on a virtual
# display, captured with ffmpeg at a low frame rate (text needs few frames).
# Also keeps the transcript and the video the agent made in the demo.
#
# Usage: scripts/record-demo.sh [output directory]   (default: a new one, named at the end)
# Writes demo.mp4 (the recording), demo.txt (the transcript) and
# demo.agent.mp4 (the agent's own video) there.
# Needs Xvfb, xterm and ffmpeg, and what scripts/demo.sh needs.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${1:-$(mktemp -d "${TMPDIR:-/tmp}/nanode-demo.XXXXXX")}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
for p in Xvfb xterm ffmpeg; do
  command -v "$p" >/dev/null || { echo "record-demo: needs $p" >&2; exit 1; }
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/nanode-record.XXXXXX")"
SIZE=1100x720
# A display number nobody uses.
DISPLAY_NUM=
for n in $(seq 140 199); do
  [ -e "/tmp/.X$n-lock" ] || [ -e "/tmp/.X11-unix/X$n" ] || { DISPLAY_NUM=$n; break; }
done
[ -n "$DISPLAY_NUM" ] || { echo "record-demo: no free display" >&2; exit 1; }

pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

Xvfb ":$DISPLAY_NUM" -screen 0 "${SIZE}x24" -nolisten tcp >/dev/null 2>&1 &
pids+=($!)
for _ in $(seq 1 50); do [ -e "/tmp/.X11-unix/X$DISPLAY_NUM" ] && break; sleep 0.1; done
export DISPLAY=":$DISPLAY_NUM"

# The demo prints its transcript; the terminal shows it as it comes, and
# demo.txt keeps it. The exit status goes to a file, since xterm drops it.
cat >"$WORK/run.sh" <<EOF
#!/usr/bin/env bash
cd "$PWD"
NANODE_DEMO_VIDEO_OUT="$OUT/demo.agent.mp4" scripts/demo.sh 2>&1 | tee "$OUT/demo.txt"
echo "\${PIPESTATUS[0]}" > "$WORK/status"
sleep 3
EOF
chmod +x "$WORK/run.sh"

ffmpeg -v error -y -f x11grab -framerate 4 -video_size "$SIZE" -i ":$DISPLAY_NUM" \
  -c:v libx264 -preset veryslow -crf 36 -tune stillimage -pix_fmt yuv420p -movflags +faststart \
  "$WORK/demo.mp4" </dev/null &
ffmpeg_pid=$!
pids+=("$ffmpeg_pid")

xterm -geometry 132x46+0+0 -fa Monospace -fs 9 -bg white -fg black -T "Nanode demo" -e "$WORK/run.sh"

kill -INT "$ffmpeg_pid"
wait "$ffmpeg_pid" 2>/dev/null || true
status="$(cat "$WORK/status" 2>/dev/null || echo 1)"
mv "$WORK/demo.mp4" "$OUT/demo.mp4"
echo "record-demo: $OUT/demo.mp4 ($(du -h "$OUT/demo.mp4" | cut -f1)), $OUT/demo.txt; the demo exited $status"
exit "$status"
