#!/usr/bin/env bash
# Make a Daytona snapshot (class linux-vm, or container) from Nanode's sandbox
# image, wait until it is active, and print the DAYTONA_SNAPSHOTS value.
#
# Usage: [DAYTONA_SANDBOX_CLASS=container] scripts/daytona-snapshot.sh <image-ref> [name]
#   image-ref  the pushed image, with a tag or a digest, for example
#              ghcr.io/<owner>/nanode-sandbox:<git sha> (what
#              .github/workflows/sandbox-image.yml pushes)
#   name       the snapshot's name; default nanode-vm-<tag> (nanode-ctr-<tag>
#              for a container), a 40-character git sha cut to its first 12
# Environment:
#   DAYTONA_SANDBOX_CLASS          linux-vm (the default) or container: the
#                                  snapshot's class, which must be the one the
#                                  control plane's setting of the same name
#                                  asks for (decision 0021)
#   DAYTONA_API_KEY                the key (required; never printed)
#   DAYTONA_API_URL                default https://app.daytona.io/api
#   DAYTONA_TARGET                 the region the snapshot is made in (us or
#                                  eu); sandboxes must be made in the same
#                                  one. Unset: the organisation's default.
#   DAYTONA_SNAPSHOT_POLL_SECS     seconds between state checks (default 10)
#   DAYTONA_SNAPSHOT_TIMEOUT_SECS  how long to wait for it (default 3600)
# Needs curl and jq.
#
# What it sends follows Daytona's documentation (snapshots page, "VM
# snapshots"): a linux-vm snapshot is made only from an image reference in
# a registry, with a tag or a digest; Daytona refuses the tags latest, lts
# and stable, and so does this script, before any request, for either
# class (a container snapshot is made from the same reference). The size is
# Nanode's `medium` machine (crates/nanode-sandbox/src/daytona/config.rs,
# default_sizes): 2 vCPU, 4 GB memory, 8 GB disk. Daytona sizes a sandbox
# from its snapshot, and the CLI's defaults (1/1/3) are smaller, so the size
# is always sent. A private image needs its registry added to Daytona first
# (dashboard, Registries).
set -euo pipefail

usage() { sed -n '4,10p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
die() { echo "daytona-snapshot: $*" >&2; exit 1; }

[ $# -ge 1 ] && [ $# -le 2 ] || usage
case "$1" in -h|--help) usage ;; esac
ref="$1"
class="${DAYTONA_SANDBOX_CLASS:-linux-vm}"
case "$class" in
  linux-vm) prefix=nanode-vm ;;
  container) prefix=nanode-ctr ;;
  *) die "DAYTONA_SANDBOX_CLASS must be linux-vm or container" ;;
esac
command -v curl >/dev/null || die "curl is needed"
command -v jq >/dev/null || die "jq is needed"
[ -n "${DAYTONA_API_KEY:-}" ] || die "DAYTONA_API_KEY is not set"
case "$DAYTONA_API_KEY" in *[[:space:]\"\\]*) die "DAYTONA_API_KEY holds a space, a quote or a backslash" ;; esac

# --- The image reference: a tag Daytona accepts, or a digest.
case "$ref" in *[[:space:]]*|"") die "the image reference is empty or holds a space" ;; esac
digest="" tag=""
if [ "${ref#*@}" != "$ref" ]; then digest="${ref#*@}"; fi
path="${ref%%@*}"
last="${path##*/}"
if [ "${last#*:}" != "$last" ]; then tag="${last##*:}"; fi
if [ -n "$digest" ]; then
  printf '%s' "$digest" | grep -Eq '^sha256:[0-9a-f]{64}$' || die "the digest in $ref is not sha256:<64 hex digits>"
fi
case "$tag" in
  latest|lts|stable)
    die "Daytona does not accept the tag \"$tag\" for a snapshot (its snapshots page: latest, lts and stable are not supported); push the image with another tag, such as the git sha" ;;
esac
if [ -z "$tag" ] && [ -z "$digest" ]; then
  die "$ref has no tag and no digest; Daytona needs one (for example :<git sha>)"
fi

# --- The snapshot's name.
if [ $# -ge 2 ]; then
  name="$2"
else
  short="${tag:-${digest#sha256:}}"
  if printf '%s' "$short" | grep -Eq '^[0-9a-f]{40,64}$'; then short="${short:0:12}"; fi
  name="$prefix-$short"
fi
printf '%s' "$name" | grep -Eq '^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$' \
  || die "the snapshot name \"$name\" may hold only letters, digits, '.', '_' and '-' (at most 63)"

API="${DAYTONA_API_URL:-https://app.daytona.io/api}"
API="${API%/}"
TARGET="${DAYTONA_TARGET:-}"
POLL="${DAYTONA_SNAPSHOT_POLL_SECS:-10}"
TIMEOUT="${DAYTONA_SNAPSHOT_TIMEOUT_SECS:-3600}"

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
# The key goes to curl in a config file only this user can read, so it is
# on no command line.
( umask 077; printf 'header = "Authorization: Bearer %s"\n' "$DAYTONA_API_KEY" >"$scratch/auth" )

# api <method> <path> [body file]: the response body in $scratch/body, the
# HTTP status in $code (000 when no answer came).
api() {
  local args=(-sS -K "$scratch/auth" -X "$1" -o "$scratch/body" -w '%{http_code}' --max-time 60
    -H 'Accept: application/json')
  if [ $# -ge 3 ]; then args+=(-H 'Content-Type: application/json' --data-binary "@$3"); fi
  code="$(curl "${args[@]}" "$API$2" 2>"$scratch/curl.err")" || code="${code:-000}"
  [ -n "$code" ] || code=000
}
# The response body, cut to 2000 bytes, for a message.
body() { head -c 2000 "$scratch/body" 2>/dev/null; echo; }
field() { jq -r --arg f "$1" '.[$f] // empty | tostring' "$scratch/body" 2>/dev/null || true; }

build_logs() {
  local id="$1"
  echo "build logs (GET /snapshots/$id/build-logs):" >&2
  api GET "/snapshots/$id/build-logs"
  if [ "$code" = 200 ]; then
    tail -n 200 "$scratch/body" | sed 's/^/  /' >&2
  else
    echo "  none: HTTP $code $(body | tr '\n' ' ')" >&2
  fi
}

# --- A snapshot of that name already?
api GET "/snapshots/$name"
case "$code" in
  200)
    have="$(field imageName)"
    if [ "$have" != "$ref" ]; then
      die "a snapshot named $name already exists, made from ${have:-an unknown image}; give another name"
    fi
    echo "snapshot $name already exists for $ref; waiting for it"
    ;;
  404)
    jq -cn --arg name "$name" --arg image "$ref" --arg class "$class" --arg region "$TARGET" \
      '{name: $name, imageName: $image, sandboxClass: $class, cpu: 2, memory: 4, disk: 8}
       + (if $region == "" then {} else {regionId: $region} end)' >"$scratch/create.json"
    echo "creating snapshot $name from $ref ($class, 2 vCPU, 4 GB, 8 GB disk${TARGET:+, region $TARGET})"
    api POST /snapshots "$scratch/create.json"
    case "$code" in
      200|201) ;;
      000) die "no answer from $API: $(cat "$scratch/curl.err")" ;;
      *) die "Daytona refused the snapshot: HTTP $code $(body)" ;;
    esac
    ;;
  000) die "no answer from $API: $(cat "$scratch/curl.err")" ;;
  401|403) die "Daytona refused the key: HTTP $code (it needs write:snapshots)" ;;
  *) die "could not look up snapshot $name: HTTP $code $(body)" ;;
esac

# --- Wait for it.
start="$(date +%s)"
state="" last_state=""
while :; do
  api GET "/snapshots/$name"
  if [ "$code" = 200 ]; then
    state="$(field state)"
    [ "$state" != "$last_state" ] && echo "state: ${state:-unknown}"
    last_state="$state"
    case "$state" in
      active) break ;;
      error|build_failed)
        id="$(field id)"
        echo "snapshot $name ended in state $state" >&2
        echo "reason: $(field errorReason)" >&2
        build_logs "${id:-$name}"
        exit 1 ;;
    esac
  elif [ "$code" != 000 ] && [ "$code" -lt 500 ]; then
    die "could not read snapshot $name: HTTP $code $(body)"
  fi
  if [ $(( $(date +%s) - start )) -ge "$TIMEOUT" ]; then
    echo "snapshot $name is still ${state:-unknown} after ${TIMEOUT}s" >&2
    id="$(field id)"
    build_logs "${id:-$name}"
    exit 1
  fi
  sleep "$POLL"
done

have="$(field sandboxClass)"
[ "$have" = "$class" ] || die "snapshot $name is active but of class ${have:-unknown}, not $class; Nanode refuses it with DAYTONA_SANDBOX_CLASS=$class"
echo "snapshot $name is active: $(jq -c '{sandboxClass, cpu, mem, disk, size, regionIds}' "$scratch/body" 2>/dev/null)"
echo
echo "Set on the control plane:"
echo "DAYTONA_SNAPSHOTS=$(jq -cn --arg n "$name" '{default: {medium: $n}}')"
if [ "$class" != linux-vm ]; then
  echo "DAYTONA_SANDBOX_CLASS=$class"
fi
if [ -n "$TARGET" ]; then
  echo "DAYTONA_TARGET=$TARGET"
else
  echo "(DAYTONA_TARGET unset: the snapshot is in the organisation's default region; set DAYTONA_TARGET only to that region)"
fi
