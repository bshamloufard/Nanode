# Client protocol

How a client (the iOS app, or the `nanode` command-line client that stands in
for it) talks to the control plane. The client talks to nothing else: never
to a sandbox, never to a model provider.

There are two surfaces: a small JSON API over HTTPS for things that are asked
once, and one WebSocket for everything live.

## Authentication

The client signs in with Supabase Auth and holds a Supabase session (an access
token that is a JWT, and a refresh token). Every request carries
`Authorization: Bearer <access token>`.

The control plane verifies the JWT signature against the project's JWKS (or
the legacy shared secret when one is configured), checks `exp`, `iss` and
`aud = authenticated`, and takes the user from `sub`. It never sees the
refresh token.

Errors use one shape everywhere:

```json
{ "error": { "code": "thread_not_found", "message": "No such thread." } }
```

`code` is stable and machine-readable; `message` is for people. HTTP statuses
are the usual ones: 400 invalid request, 401 missing or bad token, 403 not
yours, 404 not found, 409 conflict, 429 over a limit, 5xx server fault.

## HTTP API

All paths are under `/v1`. Bodies are JSON.

### Threads

| Method and path | Body | Returns |
|---|---|---|
| `POST /v1/threads` | `title?`, `repo?` (`{provider: "github", owner, name, base_branch?}`), `model?`, `message?` (`{client_msg_id, text}`) | `Thread` (201) |
| `GET /v1/threads` | query `include_archived?` | `{threads: [Thread]}`, newest activity first |
| `GET /v1/threads/{id}` | | `Thread` |
| `PATCH /v1/threads/{id}` | `title?`, `archived?` | `Thread` |
| `DELETE /v1/threads/{id}` | | 204. Destroys the sandbox and the capsule. |
| `GET /v1/threads/{id}/events` | query `after_seq` (default 0), `limit` (default 500, max 2000) | `{events: [Event], last_seq}` |
| `POST /v1/threads/{id}/messages` | `client_msg_id`, `text`, `mode?` (default `prompt`) | `{seq}` (202) |
| `POST /v1/threads/{id}/abort` | | 202 |
| `POST /v1/threads/{id}/approvals/{approval_id}` | `decision` (`approved`, `denied`) | 204 |
| `GET /v1/threads/{id}/artifacts/{artifact_id}/url` | | `{url, expires_at}`; the URL is signed and short-lived |
| `GET /v1/threads/{id}/usage` | | `Usage` |
| `GET /v1/threads/{id}/files` | query `path` | `{entries: [{name, kind, bytes}]}` or `{path, bytes, text?, truncated}`; needs an active thread |
| `GET /v1/threads/{id}/diff` | | `{repos: [{path, base, diff, truncated}]}`; needs an active thread |
| `POST /v1/threads/{id}/desktop/live-view` | | `{url, kind, expires_at}` |
| `POST /v1/threads/{id}/desktop/control` | `holder` (`user`, `agent`) | 204 |

`Thread`:

```json
{
  "id": "…", "title": "Fix flaky login test",
  "repo": { "provider": "github", "owner": "acme", "name": "web", "base_branch": "main" },
  "model": "claude-opus-5-5",
  "state": "active",
  "last_seq": 118,
  "last_activity_at": "2026-12-03T01:02:03.123Z",
  "created_at": "2026-12-02T22:00:00.000Z",
  "archived": false,
  "queued": false,
  "usage": { "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0,
             "model_cost_usd_micros": 0, "sandbox_seconds": 0, "sandbox_cost_usd_micros": 0,
             "stored_bytes": 0 }
}
```

`state` is one of the lifecycle states in [data-model.md](data-model.md). A
client that wants only the plan's three states maps `waking`, `pausing` and
`active` to active, `warm` and `archiving` to warm, and `cold` to cold.

### Account

| Method and path | Body | Returns |
|---|---|---|
| `GET /v1/me` | | `{user_id, settings, limits}` |
| `PATCH /v1/me/settings` | any of `idle_to_warm_secs`, `warm_to_cold_secs`, `max_active_threads`, `thread_budget_usd_micros`, `monthly_budget_usd_micros`, `default_model`, `notify` (`{turn_done, needs_input, artifact}`) | `settings` |
| `GET /v1/usage` | query `from?`, `to?` | `{total: Usage, threads: [{thread_id, title, usage}]}` |
| `PUT /v1/devices/{apns_token}` | `environment` (`sandbox`, `production`), `bundle_id` | 204. Registers the device for push. |
| `DELETE /v1/devices/{apns_token}` | | 204 |
| `GET /v1/secrets` | | `{secrets: [{name, updated_at}]}`; values are never returned |
| `PUT /v1/secrets/{name}` | `value` | 204 |
| `DELETE /v1/secrets/{name}` | | 204 |
| `GET /v1/github/repos` | | `{installations: [{installation_id, account, repos: [{owner, name, default_branch}]}]}` |

### Other

`GET /healthz` returns 200 with `{ok: true, version}` and needs no token.

## WebSocket

`GET /v1/ws`, upgraded to a WebSocket, with the same `Authorization` header.
Text frames are JSON objects with an `op` field. Binary frames carry terminal
bytes.

One socket carries every thread the client has open, the thread list, and any
attached terminals.

### Opening

1. The server sends `ready`.
2. The client sends one `subscribe` per open thread, stating the last `seq`
   it applied.
3. For each, the server sends a `baseline`, then the missed events, then
   `caught_up`. From then on events arrive live.

```json
→ { "op": "subscribe", "thread_id": "…", "after_seq": 96 }
← { "op": "baseline", "thread_id": "…", "thread": { }, "last_seq": 118,
    "open_turn": { "turn_id": "…", "items": [ { "id": "it_17", "kind": "agent_message", "text": "So far I have" } ] },
    "terminals": [ { "terminal_id": "agent", "title": "agent", "owner": "agent", "cols": 120, "rows": 32 } ],
    "desktop": { "running": false, "control": "agent" } }
← { "op": "event", "event": { "thread_id": "…", "seq": 97, "…": "…" } }
← …
← { "op": "caught_up", "thread_id": "…", "seq": 118 }
```

`open_turn.items` holds every item that has started and not completed, with
the text accumulated so far, so a client that joins mid-stream can keep
appending deltas at the right offset.

If more than 2000 events are missing the server does not replay them. It
sends `{ "op": "resync", "thread_id": "…", "last_seq": 118 }` instead; the
client pages through `GET /v1/threads/{id}/events` and subscribes again.

### Client to server

| `op` | Fields | Reply |
|---|---|---|
| `subscribe` | `thread_id`, `after_seq` | `baseline`, events, `caught_up` (or `resync`) |
| `unsubscribe` | `thread_id` | none |
| `send` | `thread_id`, `client_msg_id`, `text`, `mode?` | `ack` with the message's `seq`, or `error` |
| `abort` | `thread_id` | none; the turn ends with `status: aborted` |
| `approve` | `thread_id`, `approval_id`, `decision` | none; `approval.resolved` follows |
| `term.open` | `thread_id`, `terminal_id?`, `cols`, `rows`, `req_id` | `term.attached` |
| `term.resize` | `channel`, `cols`, `rows` | none |
| `term.detach` | `channel` | none |
| `auth` | `token` | none. Sent when the client refreshes its session. |
| `ping` | `t?` | `pong` with the same `t` |

`mode` on `send`:

- `prompt` (default): starts a turn, or queues behind the running one.
- `steer`: delivered into the running turn as soon as the harness can take
  it. If no turn is running it behaves as `prompt`.
- `follow_up`: waits until the running turn ends, then starts a new one.

Sending to a thread that is asleep wakes it. The message is stored and
acknowledged at once; it is delivered when the thread is active. Messages
sent while a thread wakes are delivered in the order they were accepted.

`term.open` without `terminal_id` creates a new user terminal. With one, it
attaches to that terminal; `agent` is the terminal the agent's shell commands
run in. Opening a terminal wakes the thread like a message does.

### Server to client

| `op` | Fields |
|---|---|
| `ready` | `protocol` (1), `user_id`, `server_time` |
| `baseline` | as above |
| `event` | `event` (an envelope from [events.md](events.md)) |
| `caught_up` | `thread_id`, `seq` |
| `resync` | `thread_id`, `last_seq` |
| `delta` | `thread_id`, `item_id`, `kind`, `offset`, `text` |
| `thread.patch` | `thread_id`, and any changed `Thread` fields (`state`, `title`, `last_seq`, `last_activity_at`, `usage`, `queued`, `archived`), or `deleted: true` |
| `ack` | `client_msg_id`, `thread_id`, `seq` |
| `term.attached` | `req_id`, `thread_id`, `terminal_id`, `channel`, `cols`, `rows` |
| `term.closed` | `channel`, `exit_code?` |
| `error` | `code`, `message`, `ref?` (the `client_msg_id` or `req_id` it answers) |
| `pong` | `t?` |

`thread.patch` is sent for every thread the user owns, subscribed or not, so
the thread list stays current over the same socket. It is not numbered; a
client that reconnects re-reads `GET /v1/threads`.

### Binary frames

```
byte 0      kind: 1 = terminal input (client to server), 2 = terminal output (server to client)
bytes 1-2   channel, unsigned 16-bit big-endian, from term.attached
bytes 3-    raw terminal bytes
```

Terminal bytes are forwarded as they arrive and are never batched with
events. On attach the server first sends the terminal's recent scrollback
(at most 256 KiB) as ordinary output frames.

### Closing

| Code | Meaning | What the client does |
|---|---|---|
| 1000, 1001 | Normal | Reconnect when it next needs the socket |
| 1012 | Server restarting | Reconnect with backoff |
| 4401 | Token missing, invalid or expired | Refresh the session, then reconnect |
| 4408 | Client too slow to keep up | Reconnect and resubscribe |
| 4429 | Too many connections for this user | Back off |

The server sends a WebSocket ping every 20 seconds and closes a connection
that misses two. A client reconnects with exponential backoff starting at
0.5 seconds, capped at 15 seconds, with jitter.

## Push notifications

The control plane sends an APNs push to the user's registered devices when a
turn ends, when an approval is requested, and when a video or pull-request
artifact is created, according to the user's `notify` settings. A push is
skipped for a device whose user has a socket subscribed to that thread at
that moment. The payload carries `thread_id`, `seq` and a `kind`
(`turn_done`, `needs_input`, `artifact`) so the app can open the thread and
resume from its own last `seq`.
