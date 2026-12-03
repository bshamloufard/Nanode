# 0006 Fakes and the local provider

Date: 2026-12-03. Status: provisional.

Until the owner supplies keys, each external service has a fake in
`crates/nanode-fakes` that speaks the real service's wire protocol on a
local port, so the production code path is the one under test:

| Service | Fake |
|---|---|
| Model provider | Anthropic Messages API with scripted, streamed answers |
| Supabase Auth | Token endpoint and JWKS |
| Object storage | Local directory behind signed URLs served by the control plane |
| Sandbox vendor | Daytona's REST surface, backed by local processes |
| GitHub | REST API, git over HTTP, signed webhooks |
| APNs | HTTP/2 push endpoint that records what it was sent |

The `local` sandbox provider runs the real daemon and the real harness as a
child process in a temporary directory. Pause is `SIGSTOP`. It has no
isolation and the control plane refuses to use it unless told it is a
development run.

A phase report says, for each exit test, whether it passed against fakes or
against the real service. A pass against fakes proves Nanode's own logic and
its reading of the vendor's documentation. It does not prove the vendor
behaves as documented.

Postgres is real in every test: a local server, one database per test.
