# The Nanode control plane: the release binary of nanode-control on a small
# runtime base that has CA certificates and the C runtime, and nothing else
# (no shell, no package manager), run as a user that is not root.
#
# Build from the repository root (the context must hold the workspace):
#   docker build -f images/control/Dockerfile -t nanode-control:dev .
# or run scripts/build-control-image.sh, which also checks the result.
#
# On Railway (decision 0012): deploy from the repository, set the service
# variable RAILWAY_DOCKERFILE_PATH=images/control/Dockerfile, and set the
# Healthcheck Path to /healthz in the service's settings. Railway sets
# PORT; the service listens on it on every IPv4 address (NANODE_BIND_ADDR,
# default 0.0.0.0, which Railway's documentation asks for; :: also takes
# IPv6, which Railway's private network needs in environments made before
# October 2025). Give every setting of
# .env.example as a service variable; nanode-control --check-config says
# what is missing. Railway's config-as-code file (railway.json or
# railway.toml) is deprecated and cannot be turned on for a new service,
# so there is none.
#
# The image runs nothing but the binary. At start the binary applies the
# migrations compiled into it (supabase/migrations; data-model.md), and
# stops with the --check-config lines if the settings would not start it.
# No setting or secret is in any layer: they come from the environment at
# run time. Behind a proxy that re-signs TLS, pass its CA bundle as a build
# secret (--secret id=extra_ca,src=/path/to/bundle.crt); it is used by the
# build stage only.
#
# Both bases are pinned by tag and by the digest of the tag's multi-platform
# index, read from the registry on 2026-12-03.

# ---- the binary -------------------------------------------------------
FROM rust:1.97-slim-bookworm@sha256:2775a09d208ff0d7c1f50490c45b62db929e87ba1dcbc3f2132ac71a704bcdd3 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
# The migrations and the local auth schema are compiled into the binary.
COPY supabase ./supabase
# Empty means cargo's default (one job per CPU).
ARG CARGO_BUILD_JOBS=
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    --mount=type=secret,id=extra_ca,required=false \
    if [ -z "$CARGO_BUILD_JOBS" ]; then unset CARGO_BUILD_JOBS; fi; \
    if [ -s /run/secrets/extra_ca ]; then export SSL_CERT_FILE=/run/secrets/extra_ca CARGO_HTTP_CAINFO=/run/secrets/extra_ca; fi; \
    cargo build --release --locked -p nanode-control --bin nanode-control \
 && cp target/release/nanode-control /nanode-control

# ---- the service ------------------------------------------------------
# Debian 12's glibc, as the build stage's; the `nonroot` user is 65532.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build --chown=0:0 --chmod=0755 /nanode-control /usr/local/bin/nanode-control
USER 65532:65532
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/nanode-control"]
