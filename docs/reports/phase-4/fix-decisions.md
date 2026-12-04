# Phase 4 fix decisions

Made by the orchestrator after the two reviews
(`docs/reports/phase-4/review-security.md`, `review-correctness.md`).
"S3" means security finding 3; "C2" means correctness finding 2. Read the
finding itself for the code path; this file says what to build.

The principle of decision 0016 still rules: **a machine that holds the only
copy of a user's work is never destroyed.** A second one for this phase:
**what a sandbox does must not be able to cost its user, another user or
the operator more than the limits say.**

Three fixers work at once, each in its own worktree, on separate files:

| Fixer | Findings | Owns |
|---|---|---|
| Lifecycle | C3, C2, C1, S3, S4, C6 | `src/lifecycle.rs`, `src/store/lifecycle.rs`, `src/store/events.rs`, `src/store/threads.rs`, `src/daemon_ws.rs`, the request middleware in `src/app.rs`, `nanode-proto/src/events.rs` (`check_daemon_event` only), `tests/queue.rs`, `tests/lifecycle.rs`, `tests/sleep.rs`, `tests/common/` |
| Money | S1, S2, S7, C4, C5, C8, the `record_model_call` note | `src/model_proxy.rs`, `src/model_proxy/`, `src/metering.rs`, `src/store/usage.rs`, `src/store/sandboxes.rs`, `src/backend.rs`, the start-up checks in `src/app.rs`, `tests/metering.rs`, the model proxy's tests, the fake model API in `nanode-fakes` |
| Push | S5, S6, C7 | `src/push.rs`, `src/push/`, `src/store/devices.rs`, `src/hub.rs` (presence only), `src/config.rs`, `tests/push.rs`, the fake APNs in `nanode-fakes` and the lines the `nanode-fakes` binary prints |

Paths are under `crates/nanode-control/` unless they name a crate. Nobody
touches `crates/nanode-e2e`, `crates/nanode-cli`, `crates/nanode-daemon` or
`scripts/` (another agent is working there).

Migrations, one file each, only if needed:
`supabase/migrations/20261205300000_<name>.sql` (lifecycle),
`20261205400000_<name>.sql` (money), `20261205500000_<name>.sql` (push).

New tunables are already in `Tunables` (`src/core.rs`); use them, do not
add environment variables for these: `capacity_backoff` (15 s),
`capacity_backoff_max` (5 min), `capacity_wait` (1 hour),
`fair_share_grace` (60 s), `model_calls_per_thread` (4),
`unanswered_input_limit` (10 min).

Contracts: each fixer updates the sections of `docs/contracts/` its rules
change (data-model.md, client-protocol.md, daemon-protocol.md) and lists
them in its report. Every fix comes with a test that fails without it. The
reviews' lists of "tests that would pass without the defence" belong to the
fixer who owns that code: add those tests too.

---

## Lifecycle fixer (in this order)

### C3. One definition of "the machine holds work no capsule has"

`capsule_stale OR capsule_incomplete_n = capsule_n`, as one function on the
thread row. Use it everywhere a machine might be destroyed after a failure:
`no_capacity`, `resume_attempt`, and any other place that today tests
`capsule_stale` alone to decide between keeping and destroying. Test:
Capacity exhaustion, and a plain resume error, on a thread whose latest
capsule is incomplete both keep the machine.

### C2. A full provider is waited for by time, not by count

- Backoff after a `Capacity` answer starts at `capacity_backoff`, doubles,
  and is capped at `capacity_backoff_max`. The first retry is no longer
  "at once".
- The streak is timed from its first `Capacity` answer (a new column) and
  ends when the thread becomes `active`. Other failures in between do not
  reset it and do not count toward it.
- A wake that has a user's input waiting fails after `capacity_wait` of
  Capacity answers. It fails **keeping any machine it has** (never destroy
  on Capacity: destroying frees nothing the thread needs). The failure's
  message says the provider had no room for an hour, and the user's next
  message tries again (as for any failed thread; say so in the contract).
- A wake with no input waiting (a repair for `capsule_stale`, anything the
  reaper starts) never fails on Capacity. It goes back to where it was
  (`warm`, machine kept) and is retried after the backoff, as a failed
  repair was in phase 3 (`capsule_retry_at`).
- `max_wake_attempts` no longer has anything to do with Capacity.

Tests: a provider full for ten minutes fails nothing and the thread starts
when room appears; one full for more than `capacity_wait` fails the thread
with its paused machine kept; a repair wake under a full provider ends
`warm` and is retried.

### C1. The caps count machines that run, not thread states

A thread holds a slot while it is `waking`, `active` or `pausing`, **or has
a sandbox row that is neither paused nor destroyed**. That covers `failed`
and `deleting` threads whose machine is still being destroyed, and
`archiving` on a provider that cannot pause. Both caps (per user and
service-wide) use the one definition.

- Wherever a machine is destroyed or paused and its thread is not in a slot
  state, call `slot_freed` afterwards (delete, archive, fail, the sweep).
- A destroy that never succeeds keeps the slot until the sweep reconciles
  it. That is intended: the machine really is running.
- The re-drive that creates a new machine while the old one could not be
  destroyed still counts as one slot. Leave it; say so in data-model.md.
- The stub provider gets a way to make destroy slow or failing, and
  `random_interleavings_keep_the_cap_and_leave_no_slot_idle` asserts the
  stub's high-water mark of live machines against the cap, not only thread
  states. Add a version of it with a service-wide cap and two users, and a
  test that two users waking at the same moment under the service-wide cap
  never exceed it (S: "the service-wide lock" has no test).

### S3. A sandbox cannot hold its machine (and slot) by itself

The goal: only the user's inputs (and the control plane's own triggers)
keep a machine running. Nothing a daemon says extends it beyond one turn
per input and the idle time after it.

- **Turns.** A `turn.started` from the daemon is accepted only if it names
  at least one input that is still owed a turn: pending, or redelivered
  after a loss or restore. Use the definition the control plane already
  has for which inputs are delivered again; do not invent a second one.
  Any other `turn.started` is refused the way other invalid daemon events
  are. First check what the daemon really sends (`crates/nanode-daemon`,
  read only) so an honest daemon is never refused; if an honest daemon
  does open a turn without an owed input in some case, keep that case
  working, do not let its `turn.completed` move the idle clock, and report
  it.
- **Inputs never acknowledged.** `delivered_input_seq` never moves
  backwards. A thread that is `active` with a connected daemon, no open
  turn, and an input that has been offered for `unanswered_input_limit`
  without a turn or an outcome stops holding its machine: the thread fails
  with a clear message, keeping its machine paused if the capsule is not
  current (the rule of C3), and the unanswered inputs get an outcome so
  they neither vanish silently nor wake the thread in a loop. The user's
  next message starts it again.
- Budgets are not part of this fix (a thread over budget with no open turn
  goes idle like any other once the two points above hold).

### S4. The service-wide cap is shared fairly

Only when `NANODE_MAX_SANDBOXES` is set:

- **Order.** Among threads waiting for a service-wide slot, the next one
  started belongs to the waiting user who holds the fewest slots; ties go
  to the existing order (input waiting before repairs, then oldest). A
  direct wake still cannot pass a waiter.
- **Giving back.** While another user waits for a service-wide slot, a
  thread with no open turn and no pending input, idle for at least
  `fair_share_grace`, whose user holds more than their share (the cap
  divided by the number of users holding or waiting, at least 1) is due to
  pause now instead of after `idle_to_warm_secs`. Open turns are never
  interrupted for this.
- **Promotion is coalesced**: at most one promotion pending per user and
  one for everyone, however many events ask for one.
- The notice a thread gets when the service's own cap (not the provider)
  makes it wait must not say the provider is busy. Keep the code
  `provider_busy` (a contract code, changing it is not worth it) but make
  the message true for both cases.

### C6. A queued thread is never left without a timer

`no_capacity` (and anything else that queues a thread) pokes the timer
after its commit, and the request middleware pokes after the handler has
run, not before.

---

## Money fixer

### S1. A model call that is cut short is still charged (high)

Do not keep the provider generating after the client has gone: a user who
aborts wants the spending to stop.

- **Streamed calls.** The meter counts what it forwards. When a stream
  ends without the provider's final usage (client gone, idle timeout,
  network error), the row's output tokens are the larger of the count
  seen so far and an estimate from the bytes of content the provider sent
  (text, thinking, tool input): one token per 3 bytes, rounded up, capped
  at the request's `max_tokens`. The row is marked as estimated (a new
  ledger column) so the usage view and a later reconciliation can tell.
  Input and cache counts come from `message_start` as now; if even that
  was not seen, charge the input as an estimate from the request body's
  size the same way.
- **Calls that are not streamed.** The usage arrives only with the whole
  answer, so the upstream request is finished in the background even if
  the client goes away (bounded by the proxy's existing timeouts and a
  byte cap), and metered from its real usage.
- Data-model.md, Usage: say that a cut-short call is estimated and how.
- Tests against the fake model API: a stream dropped just before its end
  is charged close to its real output (within the estimate's error, and
  never one token); a dropped stream that sent nothing is charged its
  input; a non-streamed call whose client goes away is charged in full.

### S2. A thread has few model calls at a time

- At most `model_calls_per_thread` (4) in flight per thread, counted
  before any database work. More are refused with 429 `rate_limited`.
  Check that Pi's own retry handling treats a 429 from the proxy sanely
  (it is the same status the provider uses).
- No reservation of worst-case cost. With the cap, the overrun past a
  budget is at most the calls in flight; say that number in data-model.md
  where it now says "a little past the budget".
- A refused call past the cap or past a budget must cost little: no write
  when the notice was already posted (no row lock taken just to find
  that out).
- Test: fifty calls started at once at the edge of a budget; at most four
  reach the fake provider.

### S7. A machine with no price stops the service at start

At start-up, when the sandbox provider is not `local`, the rate table must
have a rate for it at the configured size, or the service refuses to run
with a message that names the missing entry. An override file's size
entries may not have a negative field. Keep the warning for a machine
that turns up unpriced at run time (an old row).

### C4. A sandbox row belongs to the month its time was in

Rows are dated by the start of their span, and the piece cut at a month's
start belongs to the old month, in both `/v1/usage` and the monthly
budget. Fix the sub-second case the review names (no span starts before
the boundary it was cut at). Correct the test that asserts the wrong
month.

### C5. The meter uses one clock

Spans end at the database's clock everywhere. The process clock only
decides whether a meter query is due.

### C8. Budget notices: one per budget, each remembered

Separate memory for the thread budget's notice and the month's, so
returning to an earlier amount does not post twice.

### Hardening

`record_model_call` binds the user as well as the thread.

---

## Push fixer

### S5. One sandbox or user cannot stop or flood pushes

- At most 10 devices per user; an eleventh is refused with 400
  `invalid_request` (replacing an existing device id is always allowed).
- One queue per user, at most 32 jobs; a new job with the same collapse
  id as a queued one replaces it; when full, that user's oldest is
  dropped. Users are served in turn.
- One job in flight per user (this also keeps two pushes for one thread
  in order), a few devices of a job at a time.
- A retry waits on a timer without holding a send slot.
- A user's pushes are limited to a sustained rate (about one a second,
  with a small burst); beyond it the collapse rule above decides what is
  kept.
- Tests: a user who floods does not delay or drop another user's push;
  the fake answering 429 for one device does not hold up others; an
  eleventh device is refused.

### S6. The topic is the operator's, not the client's

- `APNS_TOPICS`: a comma-separated list of bundle ids, required when
  `APNS_TEAM_ID` is set (start-up fails without it). `PUT /v1/devices`
  refuses any other `bundle_id` with 400 `invalid_request`. When push is
  not configured, the route behaves as now.
- `DeviceTokenNotForTopic` for a device removes that device's token, like
  `BadDeviceToken`. (Changed at the join: `TopicDisallowed` and `BadTopic`
  are about the operator's settings and keep the token, so a mistake in
  `APNS_TOPICS` or the key does not unregister every device.)
- The `nanode-fakes` binary prints an `APNS_TOPICS` line with its topic.
- client-protocol.md, Devices: say the bundle id must be one the service
  is configured for.

### C7. A stale answer from Apple removes only the row it was about

Removal matches the token together with the environment and bundle id the
send used, and the row's `updated_at` as read for that send. A device that
registered again in between keeps its row.

### Also

A test that presence is per user: another user's socket with the same
device id on screen does not suppress the push.
