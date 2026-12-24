# Phase 4 security review

Branch `phase-4-many-threads`, commit `2fbb073`, reviewing what
`git diff 0d13647..2fbb073 -- crates/ supabase/` adds: the sandbox and
storage meters, budgets and the two usage endpoints; the concurrency gate,
the queue and the service-wide cap; devices, presence, the APNs sender and
the fake of Apple's service. Read-only review. Nothing was built or run in
the checkout.

The threat model is that of phases 1 and 3: the sandbox is hostile (the
agent user and every process it runs, and a daemon whose machine has been
taken over), and so is a second user of the service. Phase 4's own promise
is that ten threads of one account run side by side with no cross-talk.

That promise holds. Every store function and API path added or changed in
phases 3 and 4 reads and writes by a thread id that comes from the daemon's
token, from a row the control plane read itself, or from the URL after the
thread was checked to belong to the caller; every per-user read is bound to
the caller's user (listed under "Keying" below). No SQL is built from
caller input. The meters' locking keeps the order decision 0016 rule 11
needs. What is weak is the money and the shared resources around it: the
model meter under-counts any call that is cut short, budgets do not bound
concurrent calls or the machine's own running time, the service-wide cap
has no per-user share, and the push sender is one small shared queue that a
single sandbox or user can fill.

## Findings

| # | Severity | Where | Finding | Status |
|---|---|---|---|---|
| 1 | high | `crates/nanode-control/src/model_proxy/meter.rs:73-140,320-360`, `model_proxy/stream.rs:93-114`, `model_proxy.rs:353` | A model call cut short is metered with the output count of `message_start` (about one token): a sandbox that closes the connection just before the end gets the output unmetered, so budgets never trip | confirmed code path |
| 2 | medium | `crates/nanode-control/src/model_proxy.rs:229-232,274-285`, `backend.rs:33-80`, `store/usage.rs:308-352` | No limit on concurrent model calls per thread: every call started before the first one is recorded passes the budget check, so the overrun is unbounded, and every call (refused ones too) costs several database queries and a write | confirmed (overrun); suspected (pool exhaustion) |
| 3 | medium | `crates/nanode-control/src/store/events.rs:89`, `nanode-proto/src/events.rs:738-741`, `store/lifecycle.rs:553-554,1338-1348`, `store/threads.rs:300-316`, `daemon_ws.rs:848` | A sandbox keeps its machine running and its slot for ever, past any budget: daemon-opened turns move the idle clock, and an input mark held below the last input blocks pausing | confirmed for a daemon taken over; suspected for the agent alone |
| 4 | medium | `crates/nanode-control/src/store/lifecycle.rs:263-325,564-670`, `lifecycle.rs:144-180` | `NANODE_MAX_SANDBOXES` has no per-user share: one user holds every service-wide slot as long as their threads stay busy, and every other user waits indefinitely | confirmed |
| 5 | medium | `crates/nanode-control/src/push/apns.rs:79-80,200-226,263-274,328-389`, `store/devices.rs:38-100`, `push.rs:179-208` | One sandbox or one user can deny pushes to every user and drive unbounded requests to Apple under the operator's key: one shared queue that drops the oldest, retries that sleep while holding one of eight send slots, no limit on devices per user, all of a job's devices sent at once | confirmed code path |
| 6 | low | `crates/nanode-control/src/push.rs:195-203`, `push/apns.rs:423,470-479` | The push's `apns-topic` is whatever `bundle_id` the client registered; a token Apple refuses for its topic is never removed and is retried on every push | confirmed |
| 7 | low | `crates/nanode-control/src/metering.rs:216-220,296-307`, `store/sandboxes.rs:373-377`, `app.rs:180-182` | A machine whose provider and size have no rate is charged nothing, with a warning only; start-up does not check that the configured provider and size are priced; sizes with mixed signs are accepted | confirmed |

Count: 0 critical, 1 high, 4 medium, 2 low.

## Details

### 1. A call cut short is metered at almost nothing (high, confirmed code path)

This is phase 1 code, but phase 4's budgets and usage view rest on it.

`UsageReader` takes usage from the SSE events as they pass
(`meter.rs:73-140`): `message_start` carries the input and cache counts and
an output count of about one token; the real output count arrives only in
the final `message_delta`. `Metered` (`stream.rs:93-114`) observes each
chunk as it is pulled from the provider; when the stream is dropped because
the client went away, `Meter::drop` (`meter.rs:356-360`) calls `finish`,
which writes a ledger row from whatever was seen (`meter.rs:320-353`). The
upstream response is dropped with it, so the provider's last events are
never read. The provider bills for every output token it generated before
the stream stopped.

The daemon's forwarder passes the proxy's body through as a stream
(`nanode-daemon/src/forwarder.rs:193-204`), so when the agent closes its
connection to `127.0.0.1:<port>`, the forwarder's request to the control
plane is dropped, and then the control plane's request to the provider.

Attack, by the unprivileged agent (or anything that holds the proxy token):

1. Send a streaming request through the forwarder asking for a long answer
   (`max_tokens` at the model's limit).
2. Read the `content_block_delta` events; close the connection once the
   text or tool input it wants is complete, before `content_block_stop`.
3. The ledger row has the input tokens and an output count of about one.
   The output, the expensive part, is free. Repeat for every call.

The thread's totals and the month's spend never grow by the output, so
neither budget trips, and `GET /v1/usage` understates what the operator
pays. Without an attacker, every user abort or steer mid-generation, every
idle-timeout cut (`IdleTimeout`) and every network drop under-meters the
same way.

Whether the attack loses a call depends only on when the agent closes:
with one event of slack before the end, nothing it wants is lost. How often
the provider's final events arrive in the same read as the last content
(which would let the meter see them before any hop notices the close) was
not measured; closing one event earlier avoids that.

Fix: when the client goes away before the answer ends, do not drop the
upstream response; hand it to a background task that reads it to its end
(bounded by the idle timeout and a byte cap) for its usage only, then
writes the row. If the stream still ends without a `message_delta`, charge
output as the request's `max_tokens`. The same applies to a non-streamed
JSON answer cut short (its `usage` is at the end).

### 2. Concurrent calls overrun any budget (medium, confirmed overrun; pool exhaustion suspected)

`handle` (`model_proxy.rs:229-232`) calls `check_budget` before each call,
and the cost is added to the thread's totals only when the call's row is
written at its end. Nothing limits how many calls a thread may have in
flight: `in_flight` (`model_proxy.rs:277`) only counts them for the
turn-usage wait. Data-model.md says two calls racing at the edge may both
go through and "spend can end a little past the budget". The overrun is in
fact the number of calls the sandbox chooses to start, each up to
`max_tokens`.

Attack: a thread with a $1 budget at $0.99 starts 200 streaming calls at
once with `max_tokens` at the model's limit. All 200 pass the check (each
reads the same totals), and the thread spends 200 times a maximal call past
its budget. The monthly budget is overrun the same way.

Each call, refused or not, also costs the database before it reaches the
provider: the user's settings, the thread row, `month_spend_at` (a sum over
the user's ledger rows for the month plus `storage_cost`, which scans the
storage rows and runs a lateral subquery per thread), and, once over
budget, a write transaction for the notice (`post_budget_notice`, which
takes the thread's row lock even when it changes nothing). The proxy has no
rate limit. With the pool at 10 connections (phase 3, finding 1), a sandbox
that sends a few hundred concurrent requests can hold every connection in
those queries and stall the database for every user. This is suspected; the
query cost at realistic ledger sizes was not measured.

Fix: a per-thread semaphore in the proxy (a handful of concurrent calls;
refuse the rest with 429 `rate_limited`), taken before the budget check;
and a reservation: count the in-flight calls' worst case (`max_tokens` at
the output price) against the budget at check time, released when the row
is written. Cache the month's spend per user for a few seconds so a burst
of refused calls costs one query.

### 3. A sandbox keeps its machine and its slot for ever (medium, confirmed for a daemon taken over)

Phase 3's finding 3 was fixed for `status` reports and deltas, which no
longer move `last_used_at`. Two ways remain, and phase 4 raises their cost:
the thread holds a slot, possibly one of the service's few (finding 4), its
sandbox cost keeps accruing past any budget, and each cycle can push.

- **Daemon-opened turns.** `check_daemon_event` appends a `turn.started`
  with any new `turn_id` when none is open (`nanode-proto/src/events.rs:738-741`);
  no input is needed. The append moves `last_used_at` on `turn.completed`
  (`store/events.rs:89`). A daemon that opens and closes an empty turn
  every few minutes keeps the thread from ever being idle; each
  `turn.completed` is also a `turn_done` push (finding 5).
- **An input never acknowledged.** `PAUSE_DUE` requires
  `last_input_seq <= delivered_input_seq` (`store/lifecycle.rs:553-554`),
  and `delivered_input_seq` is whatever the daemon's `status` says
  (`daemon_ws.rs:848`, `store/threads.rs:300-316`, which sets it, not the
  larger of the two). After any user message, a daemon that reports a mark
  below it keeps the thread `active` with no turn open, which none of the
  reaper's limits watch.

Budgets do nothing here: they are checked only before model calls, and a
thread over budget keeps its machine until it pauses.

Whether the agent user alone can do either (by driving the harness it runs
as, or by killing it until the daemon stops restarting it, so inputs stay
undelivered) was not established; a daemon taken over can do both
directly.

Fix: move `last_used_at` on `turn.completed` only for a turn whose
`turn.started` named at least one input; refuse a daemon-opened turn with
no input after the first few per hour. Treat a thread as idle when its
pending inputs have been offered to a connected daemon for longer than the
idle interval without a `turn.started` or an outcome, and pause it (the
inputs stay pending and are delivered on the next wake). When the thread's
budget is spent and no turn is open, start pausing at once.

### 4. One user can take every service-wide slot (medium, confirmed)

Under `NANODE_MAX_SANDBOXES`, the gate (`wait_reason`,
`store/lifecycle.rs:279-325`) refuses a start when all slots are held, and
the queue starts waiters oldest first across users (`promote`,
`lifecycle.rs:144-180`). Nothing limits how many of the service's slots one
user holds: a user may hold up to their own `max_active_threads` (default 5,
up to `NANODE_MAX_ACTIVE_THREADS_LIMIT`, default 20), and the setting exists
for pools as small as five machines (p4-queue.md: Daytona tier 1). Slots
are given back only when a thread pauses, fails or is deleted.

Steps: the service runs with `NANODE_MAX_SANDBOXES=5`. User A, with the
default cap of 5, sends a message to five threads; all five start. A keeps
them awake with a long-running turn (`max_turn_secs` up to 86400), a
message now and then (`idle_to_warm_secs` up to 86400), or finding 3. User
B's threads queue with `waiting_for_slot` and a `provider_busy` notice, and
wait until A stops. Ordering is fair only among waiters; it never takes a
slot back.

A second effect, suspected: every wake that queues calls `slot_freed`
(`lifecycle.rs:95-101`), and under the global cap each `promote` reads
every startable waiter of every user and runs one gate transaction per
user it meets, each under the service-wide advisory lock. There is no
limit on a user's threads or on the API's request rate, so a user with
thousands of queued threads who keeps sending to them makes every other
user's wake wait its turn behind those transactions. No single transaction
is slow; the cost is in their number.

Fix: under the global cap, let a user start a thread only while they hold
fewer than their share (the cap divided by the number of users with a
thread holding or waiting for a slot, at least one) whenever another user
waits; and, when a user waits, start pausing the longest-idle thread of a
user above their share. Coalesce `slot_freed` (one promotion pending per
user, and one for all users under the global cap) instead of spawning one
per event.

### 5. The push sender can be filled by one sandbox or one user (medium, confirmed code path)

The sender (`push/apns.rs`) has one in-memory queue for every user, 1,024
jobs, which drops the oldest when full (`apns.rs:263-274`), and sends eight
jobs at a time (`apns.rs:79-80`). Four things combine:

- **Events that push are made by the sandbox.** `turn.completed` (finding
  3: a daemon can open and close turns at its event rate),
  `approval.requested`, and `artifact.created` of kind `pull_request` (from
  `artifact.link`, phase 1 finding 6). Each event is its own job
  (`apns.rs:200-226`).
- **Retries sleep while holding a send slot.** On 429, a 5xx or a network
  failure, `send` sleeps 1, 2 and 4 seconds inside the job, which holds its
  permit (`apns.rs:384-389`). Apple answers 429 for too many pushes to one
  device token, which is exactly what a flood of pushes to one user's phone
  produces.
- **No limit on devices per user.** `PUT /v1/devices/{id}` creates a row per
  `device_id` (`store/devices.rs:38-100`); nothing caps them.
- **A job sends to all of the user's devices at once.**
  `deliver` uses `join_all` over every device (`apns.rs:347-352`) with no
  bound inside the job.

Attack by a sandbox: a daemon opens and closes empty turns as fast as its
event limit allows. Its user's phone is pushed to many times a second;
Apple answers 429; each job then holds a slot for about seven seconds, so
the sender drains about one job a second while the sandbox adds many, the
queue stays full, and every other user's pushes are dropped as the oldest.

Attack by a user: register ten thousand device rows with random hex tokens
and a `bundle_id` Apple refuses for the operator's key (finding 6 keeps
them). Every push for any of their threads then becomes ten thousand
simultaneous requests to Apple with the operator's provider token, holding
one of the eight slots for the whole batch. A few threads' worth of turns
fill the sender, and the volume of refused requests under one team key is
the kind of traffic Apple may throttle for the whole provider.

Fix: cap devices per user (10 is generous) and refuse more with 400; send a
job's devices a few at a time; keep one queue per user with a small bound
(drop that user's oldest, not anyone else's) and serve users round-robin;
put a retry back on a delay queue instead of sleeping with a permit; and
rate-limit pushes per thread and kind (the collapse id already makes a
second push within seconds worthless).

### 6. The push topic is the client's choice (low, confirmed)

`put_device` checks only that `bundle_id` looks like a bundle id
(`push.rs:195-203`); the sender uses it as `apns-topic` (`apns.rs:423`).
There is no configured topic. A provider token from `APNS_KEY_ID` is valid
for every app of the operator's team, so a user can have the control plane
send its fixed alerts to another app of that team (with a token from that
app). And Apple's answers for a topic the token does not belong to
(`400 DeviceTokenNotForTopic`, `TopicDisallowed`, `BadTopic`) fall to
`Outcome::Refused` (`apns.rs:470-479`), which logs and keeps the token, so
such a row is tried again on every push for ever (finding 5 uses this).

Fix: add `APNS_TOPIC` (one bundle id, or a short list) to `ApnsConfig`,
refuse any other `bundle_id` at `PUT` with 400 `invalid_request`, and treat
`DeviceTokenNotForTopic` and `TopicDisallowed` like `BadDeviceToken`.

### 7. An unpriced machine is free (low, confirmed)

`sandbox_change` charges a machine at `rates.sandbox(provider, size)`, and
when the table has no entry it charges 0 and logs a warning
(`store/sandboxes.rs:373-377`). The local provider is meant to be free; any
other provider or size missing from the table is free too. An override file
that names `daytona` replaces Daytona's whole entry (`metering.rs:197-211`),
so a file that lists only, say, `small` makes every `medium` machine free.
Start-up (`app.rs:180-182`) checks the file parses but not that the
configured provider and `NANODE_SANDBOX_SIZE` have a rate. Then the sandbox
meter, the thread budget's sandbox part and the monthly budget silently
count nothing for compute. Separately, `OverrideSize::per_hour`
(`metering.rs:296-307`) checks only that the total is non-negative, so a
negative `vcpus` offset by a large `memory_gib` is accepted.

Fix: at start, refuse to run when the configured provider is not `local`
and the table has no rate for it at the configured size; refuse any
negative size field.

## Tests that would pass without the defence

- **The service-wide lock.** Every global-cap test starts threads one after
  another (`queue.rs:460-531`); none starts threads of two users at the same
  moment. If `lock_all_slots` were removed from `begin_wake`, two users
  waking at once could both see a free slot and exceed the cap, and every
  test would still pass. The random-interleaving property test
  (`queue.rs:875`) runs without a global cap.
- **Locking the user's row before a ledger write.** No test deletes a user
  while a sandbox change, a storage row or a capsule commit writes to the
  ledger. The deadlock test (`client.rs`, "deleting a user between two
  updates of their thread") covers thread updates only. Removing
  `lock_owner` from `sandbox_change` or `lock_thread_owner` from
  `record_commit` would fail nothing.
- **Budgets under concurrency and cut-short calls.** The budget tests call
  `check_budget_at` directly, one call at a time (`metering.rs:823-986`).
  Nothing sends concurrent calls at the edge (finding 2) or drops a stream
  before `message_delta` and checks what was metered (finding 1).
- **Presence bound to the user.** `presence_decides_per_device`
  (`push.rs:450-508`) uses one user. If `devices_on_screen` stopped
  filtering on `*user == user_id`, nothing would fail, because device ids
  are random in the tests. (An exploit needs another user's device id,
  which nothing exposes, so this is about keeping the filter, not a
  finding.)
- **The push sender under load.** No test fills the queue, has the fake
  answer 429 for a device, or registers many devices for one user.

These would fail if their defence were removed: another user's threads in
`GET /v1/usage` and another user's spend in its total, `GET
/v1/threads/{id}/usage` for another user's thread (404), `from` and `to` at
their exact bounds and `from` after `to` (`metering.rs:654-787`); a thread
budget that stops only its own thread, one notice per period, month
rollover (`metering.rs:823-986`); a repeated sandbox span written once, and
a restart that neither loses nor repeats time (`metering.rs:209-362`);
moving a token between users, deleting another user's device (no effect)
(`push.rs:251-339`); the fake refusing a token from another key, an old
token, a missing topic and an oversized payload (`nanode-fakes/tests/apns.rs`);
the per-user cap under twenty simultaneous wakes and every path into a
machine going through the gate (`queue.rs:197-327`).

## Keying: what was checked

Each function or path below was read for where its ids come from and what
its SQL binds. All are sound unless a finding says otherwise.

Phase 4, store:

- `store/usage.rs`: `record_model_call` (thread and user from the proxy
  token's grant), `turn_usage` (thread and turn), `storage_changed`,
  `storage_cleared`, `record_storage`, `capsule_bytes`, `lock_thread_owner`
  (thread; owner read from the row), `lock_owner` (user of the grant or the
  thread row), `storage_cost` and `month_spend_at` (user, and threads of
  that user), `thread_ledger_usage` (thread, after `visible_thread` checked
  the caller owns it), `usage_report` (ledger and threads both bound to the
  caller's user), `post_budget_notice` (thread of the grant).
- `store/sandboxes.rs`: `sandbox_change` and its wrappers (sandbox row id
  from the control plane's own rows; thread and user from a join),
  `running_sandboxes` (service-wide, tick only), `sandbox_created`.
- `store/devices.rs`: `put_device` (user and device; clears the token from
  any other row by contract), `delete_device`, `push_devices`,
  `drop_device_token` (user, device and token).
- `store/lifecycle.rs`: `begin_wake` (owner read from the thread row, under
  that user's lock), `wait_reason`, `enqueue`, `busy_notice`,
  `capacity_wait` (thread and generation), `waiting_to_start` (a user, or
  all users for the tick), `due_threads`, `threads_to_wake`.

Phase 4, paths: `GET /v1/usage` and `GET /v1/threads/{id}/usage`
(`metering.rs:501-524`), `PUT` and `DELETE /v1/devices/{id}` (user from the
JWT), `PATCH /v1/me/settings` calling `slot_freed` for the caller, the
socket's `presence` (stored per socket of the authenticated user; read per
`(user, device)`), the proxy's `check_budget_at` (grant from the token),
the push sender's `deliver` (user from the committed thread row), and the
meter's tick (thread patches to the thread's own user).

Phase 3, paths and store: `DELETE /v1/threads/{id}` (`user_thread`), the
two cron endpoints (shared secret, refuse all when unset, constant-time
compare); every `CapsuleTx` method (bound to the transaction's thread, which
comes from the daemon token's row, with the owner re-checked under the
lock); `capsule_manifest`, `capsule_before`, `unverified_blobs`,
`mark_blob_verified`, `committed_blobs`, `deleting_blobs`, `note_begin`
(thread); the token functions of `store/sandboxes.rs` (thread and
generation of the token); `inputs_settled`, `inputs_with_outcome`,
`turn_in_log`, `append_daemon` (thread of the token); the lifecycle moves
(thread ids from rows the control plane read or from API paths after the
ownership check); `sandbox_by_key` (keys from the provider's labels, sweep
only). The capsule internals were reviewed in phase 3 and not again.

One hardening note, not a finding: `record_model_call` updates
`threads WHERE id = $thread` without `AND user_id = $user`. The thread id
is the token's, but a call still in flight when its thread is deleted, and
the same id then created again (ids are chosen by clients), would be
charged to the new thread. Only the deleted thread's owner knows the id, so
this does not cross users today; adding the user to the `WHERE` and to the
`thread_exists` check costs nothing.

## Checked and found sound

- **The usage endpoints.** Both are bound to the caller (above); `from` and
  `to` are parsed as RFC 3339 by the extractor and bound as parameters;
  every `format!` in the SQL inserts only constants (`SUMS`, `THREAD_COLS`,
  `STARTABLE` and the like). Titles listed are the caller's own. A deleted
  thread's rows have no thread (the foreign key sets it null) and are
  counted in the total only, as the contract says. A user cannot infer
  another's spend or threads; the one weak signal is that a
  `provider_busy` notice under the global cap says the service is full.
- **Metering cannot be moved by a sandbox or client, other than finding 1.**
  Sandbox rows are computed from the control plane's own timestamps and
  the operator's rate table; a span is unique per machine and start, so a
  repeat changes nothing; months are split exactly. Storage rows come from
  sizes storage reported at commit. The forwarder drops the agent's
  `x-nanode-turn` and sets its own; a daemon taken over can mislabel its
  own calls' turn, which changes only the per-turn `usage` of its own
  thread, never the totals the budgets read.
- **The meters' locks and decision 0016 rule 11.** Every transaction that
  writes a ledger row takes the user's row `FOR KEY SHARE` before any of
  the thread's rows: `record_model_call`, `sandbox_change` (user, then
  thread, then sandbox), `storage_changed`, and the capsule commit and sweep
  (after the capsule advisory lock, before the first thread update; the
  sweep's marking step, which updates the thread, commits separately). The
  user's deletion takes the user row first too, so there is no cycle. A key
  share on one's own user row cannot block another user.
- **Budget notices.** One per thread per period (`thread:<limit>`,
  `month:<yyyy-mm>:<limit>`), written only by the control plane; a sandbox
  cannot reset `budget_notice`, and nothing a sandbox does touches another
  thread's totals or another user's month.
- **The gate and the per-user cap.** One function counts slots, under the
  user's advisory lock (then the service-wide lock, then the thread row, an
  order nothing else inverts); every other move into `waking` starts from a
  slot-holding state; a re-drive keeps the slot. The service-wide lock key
  (0) cannot equal a user's (the first eight bytes of a version-4 id are
  never all zero); capsule locks use the two-key space. Backoff is bounded
  (doubling, capped exponent) and `Capacity` fails the thread after the
  allowed attempts. The tick does not spin: queued threads keep it due, but
  each tick runs one promotion.
- **Devices.** A token can only be read back by its own user (row-level
  security on `devices`); the API never returns one. Registering another
  user's token moves it, as the contract requires; the victim's app
  re-registers on its next launch, and the payload is fixed text plus a
  thread id and `seq`, so the leak is negligible. Tokens are hex only and
  `bundle_id` is alphanumeric, dot and dash, so neither can inject a path
  or a header.
- **The sender's secrets and hosts.** The private key is a `Secret`
  (`[redacted]` in `Debug`); the provider token and device tokens are never
  logged; transport errors are reduced to "timed out", "could not connect"
  or "request failed" because the URL holds the token; Apple's `reason` is
  logged, never the payload. Redirects are not followed (the shared builder
  sets `Policy::none()`). The two hosts come from configuration only; a user
  picks between them with `environment`, nothing more. (An `http` base URL
  is accepted without a warning; only an operator can set one.) The payload
  holds only `aps`, `thread_id`, `seq` and `kind`, with fixed alert text.
- **Presence and the commit path.** `committed` only reads the hub and
  pushes onto the bounded queue; it never waits. Presence is kept per
  socket, removed when the socket goes, and read per `(user, device)`.
- **Row-level security.** The migrations add no table. New columns on
  `usage_ledger` (`sandbox_id`, `span_from`, `span_bytes`), `threads`
  (`budget_notice`, `capacity_failures`, `capacity_retry_at`,
  `busy_noticed`) and `devices` (a check) inherit the existing "own rows"
  select policies; `sandboxes.metered_at` is on a table closed to clients.
  Nothing new is granted to `anon` or `authenticated`.
- **The rates file.** Unreadable or malformed JSON, unknown fields, and
  negative, non-finite or huge prices stop the service at start (fail
  closed), except as finding 7 says.
- **The fake of Apple's service.** It verifies ES256 against the public
  key, the token's age, topic and push type, and the payload size; it logs
  only its own address. It records every push in memory without bound,
  which is fine for a test fake and is not used in production.

## Not reviewed

- `crates/nanode-e2e` and `crates/nanode-cli` changes (the ten-thread,
  push and usage exit tests), and the iOS side.
- Apple's real behaviour: which check APNs makes first (topic or token),
  how it answers a burst to one device, and how it treats a provider with
  many refused requests (findings 5 and 6).
- Whether the hosting front end and hyper, as configured, notice a closed
  client connection before the next upstream chunk (finding 1's timing),
  and the query cost of `month_spend_at` at realistic ledger sizes
  (finding 2).
- Whether the agent user, without root, can drive the harness to open
  empty turns or leave inputs undelivered (finding 3).
- The capsule service's internals beyond their keys (phase 3's review
  covers them), and phase 3 findings' status beyond what is noted above.
- The model proxy's request handling beyond metering and the budget gate.
