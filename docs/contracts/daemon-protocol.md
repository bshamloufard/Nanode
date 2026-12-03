# Daemon protocol

How the in-VM daemon (`nanoded`) and the control plane talk. The daemon
always dials out; the sandbox accepts no inbound connection from Nanode.

The sandbox is treated as hostile. Nothing the daemon sends is trusted beyond
"this is what the sandbox for thread T claims": the control plane fixes the
thread from the connection's token, never from a message field.

## Connections

The daemon makes three kinds of outbound HTTPS connection, all to the control
plane's public URL:

| Connection | Purpose | Credential |
|---|---|---|
| WebSocket `GET /v1/daemon/ws` | Control messages, events, terminal bytes | Boot token, then session token |
| `POST /v1/proxy/anthropic/v1/messages` (and other proxy routes) | Model calls from the harness | Proxy token |
| Signed blob URLs | Capsule and artifact uploads and downloads | The signature in the URL |

### Tokens

All three are signed by the control plane, name one thread and one sandbox
generation, and expire.

| Token | Lifetime | Use |
|---|---|---|
| Boot token | 15 minutes, **single use** | Given to a new or resumed sandbox through the provider (environment or exec). Opens the first WebSocket. |
| Session token | 24 hours, renewed on every connect | Returned in `welcome`. Reopens the WebSocket after a drop. Kept in daemon memory and in a root-only file so a restarted daemon can reconnect. |
| Proxy token | 1 hour, refreshed by the control plane over the WebSocket | Authorises model calls for this thread only. |

A token for an older generation of the thread's sandbox is refused, so a
stale or cloned VM cannot speak for the thread. When the control plane
destroys or replaces a sandbox it bumps the generation.

The harness never holds a token. It calls a forwarder the daemon serves on
`127.0.0.1`; the daemon adds the proxy token and forwards to the control
plane, which adds the real model key. The model key never enters the
sandbox.

## WebSocket framing

Text frames are JSON objects with a `t` field. Binary frames carry terminal
bytes:

```
byte 0      kind: 1 = terminal input (control plane to daemon), 2 = terminal output (daemon to control plane)
bytes 1-4   terminal number, unsigned 32-bit big-endian, from term.open's result
bytes 5-    raw bytes
```

Either side sends a WebSocket ping every 15 seconds and treats two missed
pongs as a dead connection. The daemon reconnects with backoff from 0.25
seconds to 10 seconds, with jitter, forever.

## Handshake

```json
→ { "t": "hello", "protocol": 1, "daemon_version": "0.1.0", "boot_id": "…",
    "harness": { "name": "pi", "version": "…" },
    "start": "fresh",
    "last_input_seq": 0, "next_event_n": 1,
    "busy": false,
    "capabilities": ["terminals", "desktop", "record"] }
← { "t": "welcome", "protocol": 1, "thread_id": "…", "session_token": "…",
    "proxy_token": "…", "acked_event_n": 0, "delivered_input_seq": 0,
    "config": { "model": "claude-opus-5-5", "repo": { }, "limits": { }, "git_user": { "name": "…", "email": "…" } },
    "restore": null }
```

- `boot_id` is new each time the daemon process starts. It stays the same
  across reconnects and across a VM pause and resume.
- `start` is `fresh` (new VM, nothing restored yet), `resumed` (the same
  daemon process reconnecting, for example after a pause), or `restarted`
  (a new daemon process in a VM that already holds the thread's workspace).
- `next_event_n` is the `n` of the next durable event the daemon will send;
  `acked_event_n` in `welcome` is the highest the control plane has stored
  for this `boot_id`. The daemon resends everything above it.
- `restore`, when not null, is `{ "manifest": { … }, "blobs": { "sha256:…": "<signed GET URL>" } }`:
  the daemon must restore that capsule before it accepts input, and report
  the result with `restore.done`.

The control plane closes the socket with code 4401 for a bad token, 4409
when a newer connection for the same sandbox replaces this one, and 4410
when the sandbox's generation is no longer current (the daemon must then
stop the harness and exit).

## Daemon to control plane

| `t` | Fields | Meaning |
|---|---|---|
| `hello` | above | First message on every connection |
| `event` | `n`, `ts`, `type`, `turn_id?`, `data` | A durable event. The control plane assigns `seq`. |
| `delta` | `item_id`, `kind`, `offset`, `text` | Ephemeral streamed text |
| `input.ack` | `seq`, `accepted`, `reason?` | The harness has taken (or refused) this input |
| `status` | `busy`, `turn_id?`, `last_activity_at`, `terminals`, `desktop`, `dirty` | Sent on change and at least every 30 seconds. `dirty` means the workspace changed since the last capsule. |
| `restore.done` | `ok`, `capsule_n`, `error?`, `warnings` | Result of a requested restore |
| `req` | `id`, `method`, `params` | A request to the control plane (table below) |
| `res` | `id`, `ok`, `result?`, `error?` | The answer to a control-plane request |

### Requests the daemon makes

| `method` | `params` | `result` |
|---|---|---|
| `capsule.begin` | `blobs: [{sha256, bytes}]` | `missing: [{sha256, put_url}]` |
| `capsule.commit` | `manifest` | `capsule_n` |
| `artifact.begin` | `kind`, `title`, `mime`, `bytes`, `duration_ms?` | `artifact_id`, `put_url` |
| `artifact.commit` | `artifact_id` | none. The control plane appends `artifact.created`. |
| `artifact.link` | `kind`, `title`, `url` | `artifact_id`. For things stored elsewhere. |
| `git.credential` | `remote` | `username`, `password`, `expires_at`. A repository-scoped token good for about an hour. Refused for a remote the thread is not attached to. |
| `pr.open` | `repo`, `head`, `base`, `title`, `body`, `draft?` | `url`, `number` |
| `approval.request` | `kind`, `summary`, `details` | `approval_id`. The decision arrives later as `approval.resolved`. |
| `secrets.list` | none | `secrets: [{name, value}]`: the user's secrets, for injection into the harness environment. Never logged, never in a capsule. |

`git.credential` is called by a git credential helper the daemon installs,
so git over HTTPS works without a token ever being written to disk.

`pr.open` is carried out by the control plane with its own GitHub
credentials. Opening a pull request against the default branch is allowed
without approval; pushing to the default branch is not possible with the
token `git.credential` returns unless an approval for it was granted.

## Control plane to daemon

| `t` | Fields | Meaning |
|---|---|---|
| `welcome` | above | Reply to `hello` |
| `event.ack` | `n`, `seq` | Everything up to `n` is stored; `seq` is what `n` became |
| `input` | `seq`, `kind` (`message`, `trigger`), `mode`, `text`, `source?` | Deliver to the harness |
| `abort` | none | Stop the running turn |
| `approval.resolved` | `approval_id`, `decision` | Answer to an earlier `approval.request` |
| `token` | `proxy_token` | A fresh proxy token, sent before the old one expires |
| `req` | `id`, `method`, `params` | A request to the daemon (table below) |
| `res` | `id`, `ok`, `result?`, `error?` | The answer to a daemon request |

### Requests the control plane makes

| `method` | `params` | `result` |
|---|---|---|
| `capsule.write` | `reason` (`pause`, `manual`) | `capsule_n`, `skipped` (true when nothing changed) |
| `term.open` | `terminal_id?`, `cols`, `rows` | `terminal_id`, `number`, `cols`, `rows`, `created` |
| `term.resize` | `number`, `cols`, `rows` | none |
| `term.detach` | `number` | none |
| `fs.read` | `path`, `max_bytes?` | a directory listing or file contents, as in the client protocol |
| `git.diff` | none | per-repository diffs against base |
| `desktop.start` | `width?`, `height?` | `display`, `vnc_port` |
| `desktop.stop` | none | none |
| `desktop.control` | `holder` | none |
| `shutdown` | `reason` | none. Stop the harness cleanly and exit. |

An error is `{ "code": "…", "message": "…" }`. A request that gets no answer
in 60 seconds (300 for `capsule.write`) has failed.

## Inputs and turns

- The control plane sends each pending input once per connection, in `seq`
  order, and waits for `input.ack` before it advances
  `delivered_input_seq`. After a reconnect it resends from the mark.
- The daemon accepts an input only if its `seq` is above the last it
  accepted. It acknowledges a duplicate with `accepted: true` without
  delivering it again.
- A `message` in mode `prompt` or `follow_up`, or a `trigger`, starts a turn
  when the harness is idle and otherwise queues inside the harness as a
  follow-up. A `message` in mode `steer` is handed to the running turn.
- The daemon emits `turn.started` when the harness begins work and
  `turn.completed` when it goes idle with nothing queued. Then it writes a
  capsule.
- On `abort` the daemon stops the harness's current work and emits
  `turn.completed` with `status: aborted`.
- If the harness process dies, the daemon emits `turn.completed` with
  `status: failed` and code `harness_crashed` for any open turn, restarts
  the harness resuming its session, and posts a `notice`.

## Liveness

The control plane considers a sandbox's daemon lost when its socket has been
closed for 60 seconds while the thread is `active`. It then closes any open
turn (see events.md, guarantee 5) and re-drives the thread through `waking`.

When a turn was closed this way, the control plane appends one
`trigger.received` with source `recovery` once the daemon is back, telling
the agent its last run was interrupted and to check the workspace before
continuing. It does so at most once per interrupted turn.

A daemon that cannot reach the control plane keeps the harness running and
buffers up to 10,000 durable events or 64 MiB, whichever comes first. Past
that it aborts the turn; an agent that cannot report is not allowed to keep
working unobserved.

## Harness mapping

The daemon translates the harness's own events into Nanode's. The mapping
for Pi is in [harness-pi.md](harness-pi.md). Nothing outside the daemon
depends on it.
