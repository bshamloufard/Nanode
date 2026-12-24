# What the two image scripts share (build-control-image.sh and
# build-sandbox-image.sh). Read with `.` from the repository's root.

# build_args <Dockerfile> <tag>: sets the array `args` to what every
# `docker build` of ours is given: the file, the tag, and this shell's
# network, proxy and job settings.
build_args() {
  args=(-f "$1" -t "$2")
  [ -n "${NANODE_BUILD_NETWORK:-}" ] && args+=(--network "$NANODE_BUILD_NETWORK")
  local v
  for v in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy CARGO_BUILD_JOBS; do
    [ -n "${!v:-}" ] && args+=(--build-arg "$v=${!v}")
  done
  return 0
}

# result <description> <status>: prints one check's outcome; a status other
# than 0 makes `fail` 1.
fail=0
result() {
  if [ "$2" = 0 ]; then echo "ok    $1"; else echo "FAIL  $1"; fail=1; fi
}

# verify <description> <command...>: one check, passed when the command
# succeeds. Under `set -e` a bare `[ ... ]` that fails would end the script
# before its result is printed.
verify() {
  local what="$1" status=0
  shift
  "$@" || status=$?
  result "$what" "$status"
}

# finish_checks <tag>: says whether every check passed, and exits 1 if not.
finish_checks() {
  if [ "$fail" = 0 ]; then
    echo "image $1 is laid out as expected"
  else
    echo "image $1 failed its checks" >&2
    exit 1
  fi
}
