# Event schema

A thread's history is an append-only log of **durable events**, numbered per
thread. Live text is streamed alongside as **ephemeral deltas**, which are
never stored. The phone renders only these two things; it never sees the
harness's own protocol.

## Envelope

```json
{
  "thread_id": "0193a6c2-…",
  "seq": 42,
  "ts": "2026-12-03T01:02:03.123Z",
  "type": "item.completed",
  "turn_id": "0193a6c2-…",
  "data": { }
}
```

| Field | Meaning |
|---|---|
| `thread_id` | The thread the event belongs to. |
| `seq` | Position in the thread's log. Assigned by the control plane at append. |
| `ts` | When the event happened at its origin (daemon clock for daemon events). Not used for ordering. |
| `type` | Dotted name from the table below. |
| `turn_id` | The agent turn the event belongs to, or absent. |
| `data` | Type-specific object. Always present, possibly empty. |

## Durable event types

### Conversation

| Type | `data` | Written by |
|---|---|---|
| `message.user` | `message_id`, `client_msg_id`, `text`, `mode` (`prompt`, `steer`, `follow_up`) | Control plane, when it accepts a message |
| `trigger.received` | `trigger_id`, `source` (`github_ci`, `schedule`, `webhook`, `recovery`), `text` (the prompt the agent will see), `summary`, `ref` (free-form object: repository, branch, run URL) | Control plane, when a webhook or schedule wakes a thread |
| `turn.started` | `trigger` (`user`, `trigger`), `input_seqs` (the `seq` of each input this turn consumes at start) | Daemon |
| `turn.completed` | `status` (`completed`, `aborted`, `failed`), `error` (optional `{code, message}`), `usage` (see below), `duration_ms` | Daemon |
| `item.started` | `item` (see Items) | Daemon |
| `item.completed` | `item`, in its final form | Daemon |
| `context.compacted` | `tokens_before`, `tokens_after`, `summary_chars` | Daemon |

`message.user` and `trigger.received` are the two **input** types. Each is
delivered to the harness exactly once, in `seq` order (see Guarantees).

`usage` is `{input_tokens, output_tokens, cache_read_tokens,
cache_write_tokens, model_calls, cost_usd_micros}`. The daemon reports token
counts as the harness saw them; the authoritative figures for billing are the
ones the model proxy meters, and the control plane overwrites `usage` with
them before it appends `turn.completed`.

### Items

An item is one visible step of a turn. Every item has `id` and `kind`.

| `kind` | Extra fields |
|---|---|
| `agent_message` | `text` |
| `reasoning` | `text` (a summary of the model's thinking, when the model provides one) |
| `tool_call` | `tool` (name), `channel` (`shell`, `files`, `browser`, `pixels`, `accessibility`, `nanode`, `other`), `title` (one line for the UI), `input` (JSON as given to the tool), `status` (`running`, `ok`, `error`), `output` (`{text, truncated, total_bytes}`), `exit_code` (optional), `terminal_id` (optional: the terminal the command ran in), `duration_ms` (on completion) |

`item.started` carries the item as known at the start (`text` empty, `status`
`running`, no `output`). `item.completed` carries the whole item. A reader
that missed every delta can render the item from `item.completed` alone.

Tool output in an event is capped at 32 KiB: the first 8 KiB and the last
24 KiB, with `truncated: true` and the real size in `total_bytes`.

### Approvals, artifacts and notices

| Type | `data` | Written by |
|---|---|---|
| `approval.requested` | `approval_id`, `kind` (`push_default_branch`, `deploy`, `spend`, `other`), `summary`, `details` (object), `expires_at` (optional) | Control plane, on a daemon request |
| `approval.resolved` | `approval_id`, `decision` (`approved`, `denied`), `by` (`user`, `timeout`, `policy`) | Control plane |
| `artifact.created` | `artifact_id`, `kind` (`video`, `screenshot`, `file`, `diff`, `pull_request`, `preview`), `title`, `mime` (optional), `bytes` (optional), `duration_ms` (optional, video), `url` (optional, for things that live elsewhere such as a pull request), `stored` (true when the bytes are in Nanode's storage), `expires_at` (optional) | Control plane, on a daemon request |
| `notice` | `level` (`info`, `warning`, `error`), `code` (stable string), `message` | Either |

A stored artifact is fetched through the client protocol, which returns a
short-lived signed URL. The storage path is never in an event.

### Thread and machine state

| Type | `data` | Written by |
|---|---|---|
| `thread.created` | `title`, `repo` (optional `{provider, owner, name, base_branch}`), `model` | Control plane |
| `thread.state` | `state` (see data-model.md), `reason` (stable string such as `user_message`, `idle`, `aged`, `trigger`, `capacity`, `error`), `detail` (optional) | Control plane |
| `capsule.written` | `capsule_n`, `at_seq`, `bytes`, `new_bytes` (uploaded this time) | Control plane, when a capsule is committed |
| `thread.restored` | `capsule_n`, `at_seq` | Control plane, after a cold restore completes |
| `terminal.opened` | `terminal_id`, `title`, `owner` (`agent`, `user`), `cols`, `rows` | Daemon |
| `terminal.closed` | `terminal_id`, `exit_code` (optional) | Daemon |
| `desktop.state` | `running`, `control` (`agent`, `user`), `reason` | Daemon |

## Ephemeral deltas

```json
{ "thread_id": "…", "item_id": "it_17", "kind": "text", "offset": 128, "text": " and then" }
```

`kind` is `text` (for `agent_message`), `reasoning`, or `tool_output`.
`offset` is the number of characters of this item and kind that came before
this delta. Deltas have no `seq` and are not stored.

The control plane coalesces deltas for the same item and kind and forwards
them about every 50 ms.

## Guarantees

These are part of the contract. A component that cannot keep one of them must
fail loudly instead of weakening it.

**Order**

1. `seq` is assigned in one place, the control plane, inside the transaction
   that appends the event. It increases by exactly 1 per thread.
2. Events are fanned out to subscribers in `seq` order, after the append
   commits. A subscriber never sees `seq` n+1 before n.
3. Within a turn: `turn.started`, then its items, then `turn.completed`. For
   an item: `item.started`, then its deltas, then `item.completed`. Items of
   one turn may overlap each other (parallel tool calls).
4. The input that starts a turn has a lower `seq` than that turn's
   `turn.started`. A `steer` message accepted during a turn appears at the
   position where it was accepted.
5. At most one turn is open per thread. `turn.started` is never appended
   while an earlier turn has no `turn.completed`; if a daemon dies mid-turn,
   the control plane appends `turn.completed` with `status: failed` and code
   `daemon_lost` before anything else happens in the thread.

**Delivery to clients**

6. Durable events are delivered at least once. A client applies an event
   only if its `seq` is exactly one more than the last it applied, and drops
   events with a `seq` it already has. With that rule delivery is effectively
   exactly once.
7. A client that reconnects and states the last `seq` it applied receives
   every later event, in order, with no gap between the replayed events and
   live ones.
8. Deltas are best effort. They can be dropped, never reordered or
   duplicated within one connection. A client appends a delta only when
   `offset` equals the length it holds for that item and kind; a larger
   offset means a gap, and the client waits for the next baseline or for
   `item.completed`. `item.completed` always replaces whatever the client
   accumulated.

**Delivery from the daemon**

9. The daemon numbers the durable events it emits with a counter `n` that
   starts at 1 for each `boot_id`. The control plane appends an event only if
   `(thread_id, boot_id, n)` is new, and only in `n` order, so a resend after
   a reconnect neither duplicates nor reorders. The daemon keeps an event
   until the control plane acknowledges it.
10. An input is identified by the `seq` of its event. The control plane sends
    inputs in `seq` order and resends any the daemon has not acknowledged.
    The daemon ignores an input whose `seq` is not greater than the last one
    it accepted, and stores that high-water mark in the capsule, so a
    restored thread does not replay old inputs. An input is never lost. It
    reaches the harness exactly once, with one exception: if the daemon
    process dies after the harness took an input and before the daemon
    recorded it, the input is delivered a second time.

**Durability**

11. An event the control plane has acknowledged to its writer is in
    Postgres. Acknowledgement happens after commit.
12. A user message is acknowledged to the client only after its
    `message.user` event is committed. A client that got no acknowledgement
    resends with the same `client_msg_id`, and the control plane returns the
    original `seq` instead of appending again.

## What is not an event

- Terminal bytes. They travel as binary frames (see the client and daemon
  protocols) and are not stored.
- Thread-list summaries (state, last activity, cost so far). They are sent as
  `thread.patch` messages in the client protocol and can always be re-read
  from the API.
- Secrets, tokens and signed URLs.
