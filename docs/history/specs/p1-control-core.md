# Spec: control-plane core

Phase 1. One implementer. Crate `crates/nanode-control` (library plus the
binary `nanode-control`). Read `p1-overview.md` first, then the contracts:
`README.md`, `events.md`, `client-protocol.md`, `daemon-protocol.md`,
`data-model.md` in full; `sandbox-provider.md` for the trait you call.

Already in the crate, written by the orchestrator, and yours to build on:
`tokens.rs` (mint and verify the four token kinds), `seams.rs`
(`ProxyBackend` and `GitHubApi`, the traits between you and the proxies
implementer), `config.rs`. The modules `model_proxy`, `git_proxy`, `github`
and `pricing` belong to another implementer working now; call them only
through the signatures in their placeholder files and through the traits.

## What

1. **Migrations** in `supabase/migrations/` (timestamped names, plain SQL
   that both `sqlx::migrate!` and the Supabase CLI accept), for every table
   in data-model.md, including those later phases fill, so the schema is
   stable. Tables live in schema `public` with row-level security on and
   the read policies data-model.md names; `user_id` refers to
   `auth.users(id)`. A separate file under `supabase/local/` creates the
   `auth` schema, `auth.users`, `auth.uid()` and the `anon` and
   `authenticated` roles for a plain Postgres; the test helper applies it
   before the migrations, and it is never applied to Supabase. A user's
   `user_settings` row is created on first sight of the user.
2. **Store.** All SQL in one module tree, runtime-checked queries (no
   `query!` macros: builds must not need a database). The append
   transaction, the idempotent message insert, compare-and-swap state
   moves, the per-user advisory lock, exactly as data-model.md says. The
   pool honours `DATABASE_MAX_CONNECTIONS` and `DATABASE_IDLE_TIMEOUT_SECS`
   with `min_connections = 0`.
3. **Auth.** Verify Supabase JWTs against the project's JWKS (ES256 and
   RS256; HS256 when a legacy secret is configured), cached and refreshed
   on an unknown `kid` at most once a minute; check `exp`, `iss`, `aud`.
4. **API** (axum): for phase 1 `GET /healthz`, `POST /v1/threads`,
   `GET /v1/threads`, `GET /v1/threads/{id}`, `PATCH /v1/threads/{id}`,
   `PUT …/read`, `GET …/events`, `POST …/messages`, `POST …/abort`,
   `POST …/approvals/{approval_id}`, `GET …/usage`, `GET /v1/me`,
   `PATCH /v1/me/settings`, `GET /v1/models`. Exact shapes, status codes,
   repeat behaviour and error codes from client-protocol.md. Routes of
   later phases answer 404 `not_found` for now.
5. **Client socket** `/v1/ws`: everything in client-protocol.md except
   terminals (`term.*` answers `error`): `ready`, `presence`, `subscribe`
   with the gap-free opening sequence and `resync`, `unsubscribe`, `send`,
   `abort`, `approve`, `auth`, `ping`, `thread.patch` for every thread of
   the user, deltas, close codes, server pings, one socket per device, and
   a bounded per-socket queue that closes a slow client with 4408.
6. **Hub.** Per thread, in memory: fan-out of committed events in `seq`
   order; delta gating, coalescing (about every 50 ms) and the open-item
   text for `caught_up`, exactly as events.md guarantees 2 and 7 to 10 say.
7. **Daemon gateway** `/v1/daemon/ws`: token checks (kind, generation,
   thread state, single-use boot token, session rotation confirmed by the
   first `status`), `hello`/`welcome`, the new-`boot_id` rule, events with
   the `n` rule and the write allowlist and `turn_id` checks, `event.ack`,
   deltas into the hub, `status`, input delivery above the mark, `abort`
   with `through_input_seq` and `pending_abort`, token refresh before
   expiry, the event-rate quota, close codes. Daemon requests with the
   idempotent `key` store: `pr.open` (through `GitHubApi`; appends
   `artifact.created`, kind `pull_request`), `artifact.link`,
   `approval.request`, `approval.cancel`; the other methods answer
   `unknown_method` until their phase. `turn.completed` gets `usage` from
   the ledger after the wait for in-flight model calls (`ProxyBackend`
   tells you when a thread has calls in flight).
8. **Wake path** (`lifecycle`): `cold → waking → active` as the overview
   says, with the row-before-provider rule, the `waking` deadline, retries
   of `Transient` provider errors with backoff, `Capacity` leaving the
   thread waiting, and `failed` after repeated failure (destroying the
   sandbox). An in-process tick (every 10 seconds in phase 1) wakes cold
   threads with pending inputs and re-drives a `waking` thread past its
   deadline. A daemon lost for 120 seconds closes the open turn
   (`daemon_lost`) and, in phase 1, moves the thread to `failed`; phase 3
   replaces that with a re-drive. Pausing, archiving, deleting and the cron
   endpoints are phase 3: leave `todo`-free, clearly named seats.
   `DELETE /v1/threads/{id}` is phase 3 too.
9. **`ProxyBackend`** implemented over the store: authorise a proxy or git
   token against the thread's state and generation, record a model call in
   `usage_ledger` and the thread's totals in one transaction, track calls
   in flight, look up an approved `push_default_branch` approval.
10. **`build()`** assembling everything, and the binary: `Config::from_env`,
    migrate, serve on `PORT`, graceful shutdown on `SIGTERM` (close client
    sockets with 1012).

## How we will know it works

Tests against real Postgres, with a stub provider and in-test daemon and
client sockets (speak the protocols with `nanode-proto` types), for each
guarantee in events.md that the control plane owns (1, 2, 5, 7 to 11, 13,
14), and: message idempotency; another user's thread is 404; the subscribe
race (events appended while a replay is read are neither lost nor doubled);
`resync` past 2000; delta gating and the `caught_up` snapshot; the write
allowlist closing with 4400; a resent event neither duplicated nor
reordered; a new `boot_id` closing the open turn; session-token rotation
and reuse of a revoked token (4410, generation bumped); boot token single
use; tokens refused when the thread is not running; two simultaneous wakes
of one thread create one sandbox; a provider that fails transiently then
succeeds; a wake that never gets a daemon ends `failed` with the sandbox
destroyed; `pr.open` repeated with one `key` opens one pull request.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-control` pass.

## Must not

- Touch `model_proxy.rs`, `git_proxy.rs`, `github.rs`, `pricing.rs`,
  `crates/nanode-daemon`, `crates/nanode-fakes`, `extensions/`.
- Log a token, a key, a signed URL or message text.
- Trust a `thread_id` or `user_id` from a daemon message: the connection's
  token fixes both.
