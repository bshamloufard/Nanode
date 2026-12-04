# 0003 The control plane has a small API of its own

Date: 2026-12-03. Status: provisional.

The plan says Supabase replaces a hand-built product API. Nanode still uses
Supabase for sign-in, Postgres and storage, and every table has row-level
security so a client may read its own rows directly.

But creating a thread, sending a message, approving an action and fetching a
signed video link all have side effects in the control plane (wake a
sandbox, deliver an input, mint a URL). Those go through a small JSON API
and one WebSocket on the control plane, described in
`docs/contracts/client-protocol.md`.

This also keeps the system testable without Supabase and keeps the client
contract independent of it: the control plane verifies a JWT and talks to
Postgres and an S3-compatible store, nothing more specific.

The control plane is the only writer. Clients never write tables directly.
(This first said "except their own settings row". The data model settled
it the other way: settings change through `PATCH /v1/me/settings`, which
checks their ranges, and clients are granted reads only.)
