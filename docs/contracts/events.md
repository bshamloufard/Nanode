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
| `ts` | When the event happened at its origin (daemon clock for daemon events). Not used for ordering. A daemon `ts` later than the append's commit time is replaced by the commit time. |
| `type` | Dotted name from the tables below. |
| `turn_id` | The agent turn the event belongs to, or absent. |
| `data` | Type-specific object. Always present, possibly empty. |

## Durable event types

### Conversation

| Type | `data` | Written by |
|---|---|---|
| `message.user` | `client_msg_id`, `text`, `mode` (`queue`, `steer`; always written, and a reader takes an absent `mode` as `queue`) | Control plane, when it accepts a message |
| `trigger.received` | `trigger_id` (an opaque string), `source` (`github_ci`, `schedule`, `webhook`, `recovery`, `thread`), `text` (the prompt the agent will see), `summary`, `ref` (free-form object: repository, branch, run URL; always written, possibly `{}`; for `thread`, `{parent_thread_id}`) | Control plane, when a webhook or schedule wakes a thread, after an interrupted turn, or as the first input of a thread another thread's agent started (`thread.start`, daemon-protocol.md) |
| `turn.started` | `trigger` (`user`, `trigger`), `input_seqs` (the inputs that started the turn) | Daemon |
| `input.consumed` | `input_seq` | Daemon, when the harness takes an input into its context during a turn, or handles it without starting one |
| `input.cancelled` | `input_seqs`, `reason` (`user`, `max_turn`, `no_events`, `offline`, `turn_closed`, `refused`) | Daemon, when inputs it held are dropped without reaching the harness's context. The control plane writes it alone (reason `no_events`) when it gives up on inputs a daemon left untaken (data-model.md, The reaper, step 3b); a later one from the daemon for the same inputs is dropped. |
| `turn.completed` | `status` (`completed`, `aborted`, `failed`), `error` (optional `{code, message}`), `aborted_by` (optional, present when `status` is `aborted` and the cause is known: `user`, `max_turn`, `no_events`, `offline`), `usage` (absent in the daemon's `event`, always present in the stored event), `harness_usage` (optional: absent when the control plane closed the turn), `duration_ms` | Daemon; the control plane adds `usage` before it appends. The control plane writes it alone when it closes a turn itself (guarantee 5). |
| `item.started` | `item` (see Items) | Daemon |
| `item.completed` | `item`, in its final form | Daemon |
| `context.compacted` | `tokens_before`, `tokens_after`, `summary_chars` | Daemon |

`message.user` and `trigger.received` are the two **input** types. Every
input reaches exactly one fate, recorded by exactly one event:

| Fate | Recorded by |
|---|---|
| It started a turn | `turn.started.input_seqs` |
| The harness took it into a turn already running (`queue` or `steer`), or handled it without starting a turn | `input.consumed` (with `turn_id` in the first case, without in the second) |
| It was dropped before the harness took it | `input.cancelled` (never carries a `turn_id`) |

`input.cancelled.reason`: `user`, `max_turn`, `no_events` and `offline` are
the causes of an abort (see `aborted_by`); `turn_closed` means the control
plane had already closed the turn the inputs were queued behind (daemon
protocol, Handshake); `refused` means the harness rejected the input.

`mode` on `message.user`:

- `queue` (the default) starts a turn when the agent is idle. When a turn is
  running it waits until the agent would otherwise stop, and is then taken
  into the same turn (`input.consumed`), not into a new one.
- `steer` starts a turn when the agent is idle. When a turn is running it is
  taken into that turn at the next point the harness can accept it (after
  the running tool calls, before the next model call).

Triggers behave as `queue`.

**Usage.** `usage` and `harness_usage` share field names:

| Field | `usage` | `harness_usage` |
|---|---|---|
| `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens` | yes | yes |
| `model_calls` | yes | yes |
| `model_cost_usd_micros` | yes | no |

`usage` is authoritative. The control plane computes it from its usage
ledger: the daemon's forwarder tags every model call with the open turn, and
when `turn.completed` arrives the control plane waits up to 5 seconds for
that thread's model calls still in flight, then sums the ledger rows for the
turn. `harness_usage` is what the harness itself counted, kept as the daemon
sent it.

### Items

An item is one visible step of a turn. Every item has `id`, `kind` and
`title` (one line for the UI). A reader that does not know a `kind` renders
the item as a generic step showing `title`. An item's `id` is not used
again in the thread, in the same turn or a later one: a reader keys an
item, and the text streamed into it, by `id` alone.

| `kind` | `title` | Extra fields |
|---|---|---|
| `agent_message` | `Message` | `text` |
| `reasoning` | `Thinking` | `text` (a summary of the model's thinking, when the model provides one) |
| `tool_call` | chosen per tool (the command, the path) | `tool` (name), `channel` (`shell`, `files`, `browser`, `pixels`, `accessibility`, `nanode`, `agent`, `other`), `input` (JSON as given to the tool), `status` (`running`, `ok`, `error`), `output` (`{text, truncated, total_bytes}`), `exit_code` (optional), `terminal_id` (optional: the terminal the command ran in), `duration_ms` (on completion), `agent_id` (optional: the subagent that made the call) |

**Subagents.** A `run_subagent` call is a `tool_call` item with channel
`agent`; its `output` is the subagent's final message. Each tool call the
subagent makes is a `tool_call` item of the same turn, with `agent_id` set
to the id of the `run_subagent` item that owns it. A subagent's own text and
reasoning are not in the log. A reader that does not know `agent_id` shows
such a call as one of the agent's own.

`item.started` carries the item as known at the start (`text` empty, `status`
`running`, no `output`). `item.completed` carries the whole item. A reader
that missed every delta can render the item from `item.completed` alone.

Tool output in an event is capped at 32 KiB: the first 8 KiB joined directly
to the last 24 KiB, with no separator, `truncated: true` and the real size in
`total_bytes`.

### Approvals, artifacts and notices

| Type | `data` | Written by |
|---|---|---|
| `approval.requested` | `approval_id`, `kind` (`push_default_branch`, `deploy`, `spend`, `other`), `summary`, `details` (object), `item_id` (optional: the tool call that asked), `expires_at` (optional; set by the control plane, never in phase 1: the daemon's request has none) | Control plane, on a daemon request |
| `git.pushed` | `repo` (`owner/name`), `ref`, `old_sha`, `new_sha` (all zeros when the ref was deleted), `approval_id` (optional: the approval that let a default-branch push through) | Control plane, when the git proxy has passed a push on and GitHub accepted it. Written from what the control plane itself saw, one event per ref updated; the agent's machine can neither write it nor stop it. The control plane learns what GitHub accepted from the status report in GitHub's answer, which git always asks for; a push made without one is refused by the proxy (daemon-protocol.md, Git) |
| `approval.resolved` | `approval_id`, `decision` (`approved`, `denied`, `cancelled`), `by` (`user`, `timeout`, `policy`, `daemon`, `turn_closed`) | Control plane |
| `artifact.created` | `artifact_id`, `kind` (`video`, `screenshot`, `file`, `diff`, `pull_request`, `preview`), `title`, `mime` (optional), `bytes` (optional), `duration_ms` (optional, video), `url` (optional, for things that live elsewhere such as a pull request), `stored` (true when the bytes are in Nanode's storage), `expires_at` (optional) | Control plane, on a daemon request |
| `notice` | `level` (`info`, `warning`, `error`), `code` (stable string, listed in [client-protocol.md](client-protocol.md#codes)), `message` | Either |

Every approval gets exactly one `approval.resolved`. `by` is `user` for a
decision from a client, `timeout` when `expires_at` passed, `policy` when a
rule decided without asking, `daemon` when the daemon withdrew the request
because the run that asked ended (decision `cancelled`), and `turn_closed`
when the control plane closed the turn the approval belonged to (decision
`cancelled`).

For `kind: push_default_branch`, `details` is `{repo, ref, old_sha, new_sha}`:
`repo` as `owner/name`, `ref` as `refs/heads/<branch>`, the commit the
branch is at now (forty zeros when it does not exist) and the commit the
push will set it to. The git proxy lets a push through only against an
approved approval with the same four values, and only once
(daemon-protocol.md, Git).

That is the one approval the control plane enforces and whose details it
checks against what is then done. For every other `kind`, and for every
`summary`, the text is the agent's own: the agent asks because its
instructions tell it to, nothing stops an agent that does not ask, and
nothing verifies what it wrote. A client shows such text as what the
agent says, never as a fact Nanode has checked (decision 0020, rules 4
and 6).

A stored artifact is fetched through the client protocol, which returns a
short-lived signed URL. The storage path is never in an event.

### Thread and machine state

| Type | `data` | Written by |
|---|---|---|
| `thread.created` | `title` (always set), `repo` (optional `{provider, owner, name, base_branch}`, with `base_branch` filled in), `model`, `parent_thread_id` (optional: the thread whose agent started this one) | Control plane |
| `thread.state` | `state` (see data-model.md), `reason` (stable string such as `user_message`, `pending_input`, `idle`, `aged`, `trigger`, `capacity`, `make_room`, `capsule_stale`, `capsule_incomplete`, `user_pause`, `user_wake`, `deleted`, `error`; an open list, and a reader keeps a value it does not know), `detail` (optional string, for people) | Control plane |
| `capsule.written` | `capsule_n`, `at_seq`, `bytes`, `new_bytes` (uploaded this time) | Control plane, when a capsule is committed |
| `thread.restored` | `capsule_n`, `at_seq` | Control plane, after a cold restore completes |
| `terminal.opened` | `terminal_id`, `title`, `owner` (`agent`, `user`), `cols`, `rows` | Daemon |
| `terminal.closed` | `terminal_id`, `exit_code` (optional) | Daemon |
| `desktop.state` | `running`, `control` (`agent`, `user`), `reason` (a free string) | Daemon |
| `task.started` | `task_id` (an opaque string, unique in the thread), `title`, `command`, `notify` (whether the agent is told when it ends), `item_id` (optional: the `task_start` tool call) | Daemon |
| `task.ended` | `task_id`, `status` (`exited`, `stopped`, `timed_out`, `lost`), `exit_code` (optional), `stopped_by` (optional, with `stopped`: `agent`, `user`), `duration_ms` | Daemon |
| `thread.spawned` | `thread_id` (the new thread), `title`, `item_id` (optional: the `start_thread` tool call) | Control plane only, in the parent's log, when it starts a thread for `thread.start` |

A background task is a process the daemon runs beside the agent (a test
run, a build, a dev server). Its output goes to a log in the machine, read
through the client API, never into events. A task running when the thread
went cold is reported `lost` by the daemon on the machine that restores it
(its `task.ended` carries no turn). A `task.started` with no `task.ended`
whose id is not in the current task list (`caught_up.tasks`) is still over:
its end was not seen (the machine was lost with no capsule). A task can
have two `task.ended`: one that ended after the last capsule was written,
on a machine lost without a final capsule, is also reported `lost` by the
next one. A reader ignores a `task.ended` for a task it already saw end.

### What the daemon may write

The daemon may append only `turn.started`, `turn.completed`, `item.started`,
`item.completed`, `input.consumed`, `input.cancelled`, `context.compacted`,
`notice`, `terminal.opened`, `terminal.closed`, `desktop.state`,
`task.started` and `task.ended`. The control plane checks each against the
thread's open turn:

| Event | `turn_id` must be |
|---|---|
| `turn.started` | absent from the log so far, with no turn open |
| `turn.completed`, `item.*`, `context.compacted` | the open turn |
| `input.consumed` | the open turn, or absent (handled without a turn) |
| `input.cancelled` | absent |
| `notice`, `terminal.*`, `desktop.state`, `task.*` | absent, or the open turn |

An event whose `turn_id` names a turn the control plane has already closed is
acknowledged and dropped. Any other type or `turn_id` closes the daemon's
socket with code 4400. So a control plane must be deployed before a daemon
that writes a type new to it.

## Ephemeral deltas

```json
{ "thread_id": "…", "item_id": "it_17", "kind": "text", "offset": 128, "text": " and then" }
```

`kind` is `text` (for `agent_message`), `reasoning`, or `tool_output`.
`offset` is the number of characters of this item and kind that come before
this delta's `text`. Deltas have no `seq` and are not stored. This is the
form the control plane forwards to clients; the daemon's `delta` has no
`thread_id`, since the thread comes from its connection's token.

The control plane coalesces deltas for the same item and kind and forwards
them about every 50 ms. For each open item it holds the text streamed so far,
for the snapshot a subscriber receives in `caught_up` (client-protocol.md).
For `text` and `reasoning` it holds the last 256 KiB; for `tool_output` only
the last 32 KiB; each cut on a character boundary (daemon-protocol.md,
Quotas). `item.completed` carries the whole text. A snapshot of an open item
is `{item_id, kind, text, text_offset}`, where `kind` is the delta kind and
`text_offset` is the number of characters that came before `text` (0 unless
the window cut the start off).

After every `welcome` (daemon-protocol.md) the daemon sends, for each item
still open, one delta at offset 0 with the item's full text. For
`tool_output` longer than 32 KiB that delta instead carries the last 32 KiB
at its true offset. This rewinds and repairs every viewer that holds at least
that offset.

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
4. An input that starts a turn has a lower `seq` than that turn's
   `turn.started`. An input taken into a running turn has a lower `seq` than
   its `input.consumed`, which comes before that turn's `turn.completed`.
5. At most one turn is open per thread. `turn.started` is never appended
   while an earlier turn has no `turn.completed`. When a turn cannot be
   finished by its daemon, the control plane appends `turn.completed` with
   `status: failed` itself, before anything else happens in the thread:
   code `daemon_lost` when the daemon has been gone for 120 seconds, and
   code `daemon_restarted` when a daemon connects with a new `boot_id`. Open
   approvals of that turn are resolved `cancelled`, by `turn_closed`.
6. A turn ends within `max_turn_secs` (a user setting, default 7200) of its
   `turn.started`, or 15 minutes after the daemon last showed activity for
   it (an event, a delta, or the progress of a running tool call;
   daemon-protocol.md, Turn limits), whichever comes first: the control plane aborts it and
   it ends with `status: aborted` and `aborted_by` `max_turn` or `no_events`,
   or, if the daemon does not close it within 60 seconds of the abort, with
   `status: failed` and code `daemon_lost`.

**Delivery to clients**

7. Durable events are delivered at least once. A client applies an event
   only if its `seq` is exactly one more than the last it applied, and drops
   events with a `seq` it already has. A client that receives a `seq` more
   than one above the last it applied has seen a gap; it resubscribes from
   the last `seq` it applied. With these rules delivery is effectively
   exactly once.
8. A client that subscribes and states the last `seq` it applied receives
   every later event, in order, with no gap between the replayed events and
   live ones. The control plane registers the live listener before it reads
   the log, and skips buffered live events that the replay already sent.
9. Deltas are best effort. They can be dropped, never reordered or
   duplicated within one connection. The control plane forwards a delta for
   an item only after it has fanned out that item's `item.started`; it
   flushes pending deltas for the item before fanning out its
   `item.completed` and drops any that arrive after; and it sends a
   subscriber no delta for a thread before that thread's `caught_up`.
10. A client keeps, per open item and kind, the text it holds and its
    length (counting `text_offset` from a snapshot). A delta whose `offset`
    is at or below that length truncates the held text to `offset` and
    appends; a larger `offset` is a gap, and the client ignores the delta and
    waits for the next snapshot, repair delta or `item.completed`.
    `item.started` never clears text a client already holds.
    `item.completed` always replaces whatever the client accumulated.

**Delivery from the daemon**

11. The daemon numbers the durable events it emits with a counter `n` that
    starts at 1 for each `boot_id`. The control plane appends an event only
    if `n` is exactly one above the last it took for that `boot_id`, so a
    resend after a reconnect neither duplicates nor reorders. The daemon
    keeps an event until the control plane acknowledges it.
12. The daemon is the authority on which inputs it has taken. Its mark,
    `last_input_seq`, is the highest `seq` such that every input at or below
    it has been consumed (persisted in the harness's session) or cancelled.
    On every connection the control plane sends every input above the mark,
    in `seq` order; the daemon drops any it already holds in the harness's
    queue or has already consumed. After a restore the mark is the
    manifest's. An input is never lost and never cancelled except as
    `input.cancelled` records. The daemon saves an input's outcome with
    its mark, in one write, and keeps it until the control plane has
    acknowledged the outcome's event; a daemon process that starts and
    finds outcomes saved but not acknowledged sends them again. The control
    plane takes the first outcome for an input and drops a repeat. It reaches the harness exactly once, with one
    exception: if the daemon process dies after the harness took an input
    and before the daemon recorded it, the input is delivered a second time.

**Durability**

13. An event the control plane has acknowledged to its writer is in
    Postgres. Acknowledgement happens after commit.
14. A user message is acknowledged to the client only after its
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
