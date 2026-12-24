#!/bin/sh
# Builds nanode-control inside images/control/Dockerfile, which runs it
# twice: for the dependencies alone, then with Nanode's code. Both must run
# the same command, or the second would find nothing of the first to use.
set -eu
if [ -z "${CARGO_BUILD_JOBS:-}" ]; then unset CARGO_BUILD_JOBS; fi
# The CA bundle of a proxy that re-signs TLS, if there is one.
ca=/build-extra/extra-ca.crt
if [ -s "$ca" ]; then export SSL_CERT_FILE="$ca" CARGO_HTTP_CAINFO="$ca"; fi
exec cargo build --release --locked -p nanode-control --bin nanode-control
