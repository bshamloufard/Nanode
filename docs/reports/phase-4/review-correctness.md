# Phase 4 correctness review

Branch `phase-4-many-threads`, commit `2fbb073` ("Contracts: the queue as built"), diff `0d13647..2fbb073 -- crates/ supabase/`. I reviewed it by reading the code, the migrations and the tests. Nothing was built, formatted or run. This review covers correctness under concurrency, failure and restart. Security is covered by a separate review.
The contracts in `docs/contracts/` are the reference (data-model.md, client-protocol.md). Where the code and a contract differ, the contract wins.

- "Confirmed" means I traced the faulty sequence line by line in the code.
- "Suspected" means the fault depends on timing, or on outside behaviour (the provider, APNs, a second control-plane instance), that I did not check.

## Findings

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| 1 | medium | `src/lifecycle.rs:645-680` (`fail`), `:1197-1237` (`carry_delete`), `:876-965` (`drive_pause`), `src/store/lifecycle.rs:249`, `:263-265`, `:1019` | The caps count thread states, not machines. A slot is handed back before the thread's machine is gone, so a user (or the service) can run more machines than `max_active_threads` (or `NANODE_MAX_SANDBOXES`). | confirmed |
| 2 | medium | `src/store/lifecycle.rs:807-854` (`capacity_wait`), `src/lifecycle.rs:247-287` (`no_capacity`) | A busy provider fails a thread after its third Capacity answer, about 70 s after the first. A reaper repair wake (`capsule_stale`) that ends this way stays `failed` and is never tried again. | confirmed |
| 3 | medium | `src/lifecycle.rs:270-282`, `:494-496` | When a Resume runs out of Capacity attempts, the paused machine is destroyed if the thread's latest capsule is incomplete (`capsule_incomplete_n = capsule_n`). The paths that capsule did not capture are lost. | confirmed |
| 4 | low | `src/store/sandboxes.rs:388-401`, `src/metering.rs:358-385`, `src/store/usage.rs:339-352`, `tests/metering.rs:282-319` | A sandbox row is dated at the end of its span. The span that a month's start cuts off ends exactly at that start, so the last span of each month is counted in the next month, both in `/v1/usage` and in the monthly budget. The test asserts this behaviour, while its comment says the opposite. | confirmed |
| 5 | low | `src/metering.rs:449-490` | The periodic sandbox rows end at the app server's clock (`Utc::now()`). Pause, resume and destroy end at the database's `now()`. Clock skew, or a forward step of the app clock, bills time that has not happened yet. | confirmed |
| 6 | low | `src/lifecycle.rs:241-247`, `src/app.rs:63-69`, `src/lifecycle.rs:1539-1555` | After a Capacity answer, the freed slot is not offered to the queue. If the in-process timer parked during the request that caused the wake, the retry that is meant to run "at once" waits for the next request or cron call. | suspected (timing) |
| 7 | low | `src/store/devices.rs:137-156` | A 400 (`BadDeviceToken`) or a 410 without a timestamp removes the device's token by value. A token the device registered again in the meantime, for example with a corrected environment, is removed too. | confirmed |
| 8 | low | `src/backend.rs` (`check_budget_at`), `threads.budget_notice` | `budget_notice` remembers only the last period. If a thread budget is raised and then lowered back to the same amount, a second notice is posted for it. The contract says "once per thread budget amount". | confirmed |

Count: 0 high, 3 medium, 5 low.

None reaches "high" on its own.
- Finding 1 matters most for cost and for the provider's quota. With a tight `NANODE_MAX_SANDBOXES`, the extra machines cause Capacity answers, and finding 2 turns those answers into failed threads.
- Finding 3 is the one way phase 4 can lose user work.

## Details

### 1. The caps count thread states, not machines (medium, confirmed)

Both caps count threads in `waking`, `active` or `pausing` (`SLOT_STATES`, `USER_HAS_ROOM`, and the global count in `begin_wake`). A thread leaves those states as soon as its move commits. The machine it ran on is destroyed afterwards, sometimes much later.

- **`fail` (`lifecycle.rs:666-677`).** It commits `failed`, then calls `close_daemon` and `destroy_sandboxes(None)`. `destroy_sandboxes` retries a provider error with backoff (`provider_retries` 5, starting at 1 s, so up to about 31 s), and only then calls `slot_freed`. The comment on line 676 states the intent: "Once its machines are gone, so the next one never runs beside them". That intent holds only for the promotion this call makes. The slot is free in Postgres from the moment `failed` commits. Any `begin_wake` (a message on another thread) or the tick's step 8 `promote(None)` counts that thread as gone and starts another machine.
- **Delete (`store/lifecycle.rs:1019`, `lifecycle.rs:1197-1237`).** `begin_delete` moves an active thread to `deleting`, which is not a slot state. `carry_delete` then waits up to `shutdown_wait` for the daemon, then destroys the machine. During that time the machine runs and the slot is free.
- **A provider that cannot pause (`drive_pause`, `:876-965`).** The thread goes `pausing` → `archiving` with its machine still running, and calls `slot_freed`. The machine runs until the archive verifies the capsule and destroys it.
- **A lost daemon that is re-driven.** The new generation's machine is created even when destroying the old one failed (this was already so in phase 3). Both machines run under one slot.

Sequence (user cap 1; the provider is slow to destroy):
1. Thread A is `active`. Its daemon is lost and a re-drive runs out of attempts. `fail` commits `failed`.
2. `destroy_sandboxes` gets `Transient` and starts backing off.
3. The user sends a message to thread B. `begin_wake` counts 0 threads in slot states, so B goes to `waking` and a machine is created.
4. For up to about 31 s, two machines run under a cap of 1. If A's destroy never succeeds, its machine runs until the hourly sweep (`/internal/cron/sweep`).

The same steps apply with `NANODE_MAX_SANDBOXES`. When that variable matches the provider account's real quota, which is its purpose, step 3 gets a Capacity answer, and that answer counts toward finding 2.

The stub provider in the tests destroys at once, so no test can see this window. The property test in `tests/queue.rs:875` samples thread states, never the stub's high-water mark of live machines.

Fix, smallest first:
- Count `deleting` as holding a slot.
- In the cap queries, count a thread as holding a slot while it has a sandbox row with `destroyed_at IS NULL AND paused_at IS NULL`, that is, count machines rather than states. This covers all four paths, and the sweep backstop as well.
- Add a property-test assertion on the stub's maximum number of live machines.

### 2. A busy provider fails a thread in about 70 s; repairs end `failed` (medium, confirmed)

`capacity_wait` takes `max = max_wake_attempts` (3) and `backoff = resume_retry_backoff` (60 s).

| Capacity answer | `capacity_failures` before | What happens |
|---|---|---|
| 1st | 0 | `capacity_retry_at = now()`: the thread may start at once. `no_capacity` does not promote, so in practice it starts at the next tick (about 10 s) or the next freed slot. |
| 2nd | 1 | `capacity_retry_at = now() + 60 s`. |
| 3rd | 2 | `failures + 1 >= max`, so the result is `Exhausted` and the thread fails. |

So the doubling in the statement (`$2 * power(2, …)`) is never used past its first step. A provider that is full for more than about 70–80 s fails every thread that tries to start in that time. A provider quota is typically exhausted for minutes to hours (other tenants, a quota window), not seconds.

Further consequences:
- `capacity_failures` is reset only by a move to `active`, `failed` or `deleting` (`cas_state`). If a Fresh wake gets one Capacity answer, then fails for another reason and re-drives, then gets Capacity again, the earlier answer still counts. The answers need not be "in a row".
- A reaper repair wake (`woken_for = 'capsule_stale'`, a Resume) that runs out goes to `fail_keeping_machine` and ends `failed` with the paused machine kept. Reaper step 5 wakes only `warm` threads, so nothing retries the repair. The thread waits, holding a paused machine, until the user sends a message. In phase 3, a failed repair was retried after `capsule_retry_at`; it only delayed the archive and never ended the thread. This regresses that rule.
- A user's message that started the wake is not retried when the thread fails: `FAILED_WAKES` needs an input newer than the failure. The user has to send again.

Is three the right number? A count is the wrong measure, because the time it buys depends on the tick interval and the backoff, not on how long providers stay full. I recommend:
- a time limit instead of a count, for example fail a Fresh wake after one hour in Capacity backoff, with the backoff doubling from 10 s and capped at about 5 minutes;
- never fail a Resume (the machine is kept and costs only paused time) or a `capsule_stale` repair on Capacity alone: return it to `warm` with the backoff, as `resume_failed` does.

Smallest fix within the current design: compare `now() - first_capacity_at` against a configured limit instead of `failures + 1 >= max`, and in `no_capacity` treat `way == Resume` as always `Waiting`.

### 3. Capacity exhaustion destroys a paused machine whose capsule is incomplete (medium, confirmed)

In `no_capacity` (`lifecycle.rs:270-282`), `keeps_work` is `way == Resume && capsule_stale`. A thread whose latest capsule was verified incomplete has `capsule_incomplete_n = capsule_n`, and normally `capsule_stale` is false: verification found the paths it could not capture and kept the machine (`lifecycle.rs:1121-1131`). For such a thread, `keeps_work` is false, and `fail()` destroys every sandbox, including the paused machine that holds the only copy of those paths.

Sequence:
1. Thread T pauses. Archive verification finds capsule n incomplete. T goes to `warm` with `capsule_incomplete_n = n` and its paused machine kept.
2. The user sends a message. The provider is full: three Capacity answers on the Resume (finding 2).
3. `Exhausted`, then `keeps_work = false`, then `fail()`, then `destroy_sandboxes(None)`. The uncaptured paths are gone. A later message restores capsule n without them.

The same gap exists on the phase-3 resume-error path (`:495-496`). A non-Capacity resume error with `capsule_stale` false becomes `Attempt::Failed`. That leads to `next_attempt`, a new generation, and `attempt()` destroying the older machine. That path is older than phase 4, but phase 4 adds a second way in.

Fix: define "the machine holds work no capsule has" once, as `capsule_stale OR capsule_incomplete_n = capsule_n`, and use it in both `keeps_work` and the `if thread.capsule_stale` guard in `resume_attempt`. Add a test: Capacity exhaustion on the Resume of an incomplete thread keeps the machine.

### 4. The last span of a month is counted in the next month (low, confirmed)

`sandbox_change` writes `ts = span.to()` (`sandboxes.rs:398`). `whole_seconds` splits at each month start, so the span cut off by a month's start ends at exactly that instant. `/v1/usage` and `month_spend_at` select `ts >= from AND ts < to`, so that row falls in the later month:
- For a running machine, the boundary row holds up to 5 minutes (`METER_PERIOD`) of the old month.
- For a machine paused through the whole month and resumed or destroyed in the next one, the old month's entire paused span is dated to the new month.

The module doc says the split is made "so a month's budget sees exactly its own time". `tests/metering.rs:297-318` asserts the opposite behaviour (300 s counted from April 1, including March's 120 s). Its own comment says "The first row is March's: … `ts < to` keeps out of April". The test locks the bug in.

There is a second, smaller effect: when `metered_at` has a fraction of a second, the cut-off piece is shorter than one second. It is skipped, and the next span starts up to one second before the boundary (the unit test at `metering.rs:592-614` shows 23:59:59.250).

Fix: date sandbox rows by the start of their span, either by writing `ts = span.from` or by filtering sandbox rows on `span_from` in both queries. Then correct the test's expectation (180 s from April 1).

### 5. The periodic meter bills up to the app clock (low, confirmed)

`metering::tick` passes `Utc::now()` from the app server into `sandbox_tick_at`, and that time becomes the end of the span. Pause, resume and destroy end spans at the database's `now()`.
- If the app clock is ahead of the database by d, every periodic row bills d seconds that have not happened yet. The next row starts from that future point, so nothing is counted twice. But a machine destroyed right after a tick has already been billed past its end. The destroy then writes nothing, because `now() < metered_at`.
- A large forward step of the app clock (for example a VM restored from a snapshot) writes one large span at once.

Fix: let `meter_running` pass `None` (the database's `now()`) to the write. Keep the in-memory clock only for deciding whether a query is due.

### 6. A freed slot after Capacity waits for the tick, or longer (low, suspected)

`no_capacity` deliberately does not call `slot_freed` (doc comment `:241-246`). Other queued threads, and this thread's own first retry (`capacity_retry_at = now()`), wait for the next tick (≤10 s). The client contract says a queued thread starts "as soon as a slot frees".

It can take longer when the in-process timer is parked:
1. The service is idle and the timer is parked. A REST client (no socket open) posts a message.
2. The middleware calls `core.poke()` before the handler runs (`app.rs:63-69`). The timer wakes and ticks. `due_threads` runs before the handler's commit, so `due = 0`, the hub is idle, and the timer parks again.
3. The handler commits, wakes the thread, and the background drive gets Capacity. `capacity_wait` queues the thread. Nothing pokes the timer.
4. The thread waits until the next request, or until the Supabase cron tick (≤60 s). Without cron it waits indefinitely.

Fix: `no_capacity` calls `core.poke()` (or `slot_freed` after the backoff), or `capacity_wait`'s caller always pokes after queueing. Moving the poke in the middleware to after `next.run` would also close the window for every request path.

### 7. A re-registered device token can be removed by a stale APNs answer (low, confirmed)

`drop_device_token` matches on the token value. It checks `updated_at` only when APNs gives a timestamp (410 with `timestamp`). On a 400 `BadDeviceToken`, or a 410 without a timestamp, it deletes any row with that token.

Sequence:
1. The device is registered with `environment = production`, but its build is a development build. The send gets 400 `BadDeviceToken`.
2. While that send is in flight, the app registers again with the same token and `environment = sandbox` (`put_device`).
3. The answer from step 1 arrives, and `drop_device_token` removes the corrected row.

The device then gets no pushes until it registers again.

Fix: match on `(token, environment, bundle_id)`, or on the `updated_at` the sender read with the device row.

### 8. A budget notice is posted again when a budget returns to an earlier amount (low, confirmed)

`threads.budget_notice` holds one period string, such as `thread:<amount>` or `month:<yyyy-mm>:<amount>`.

Sequence:
1. A thread is over its budget L. The notice for `thread:L` is posted.
2. The budget is raised. Later the month is over its monthly budget, and the notice for `month:…` is posted. The column now holds the month period.
3. The thread budget is lowered back to L. The next model call sees `thread:L` ≠ the stored period and posts a second notice for `thread:L`.

The contract says "once per thread budget amount". This is rare, and the only harm is a duplicate notice.

Fix: keep the thread period and the month period in separate columns.

## Capacity: answers to the specific questions

- **How long until a thread fails:** about 10 s (tick) + 60 s (backoff) after the first Capacity answer, plus the time of three provider calls (finding 2).
- **Is `capsule_stale` work safe:** the machine is kept (`fail_keeping_machine`), so the work is safe, but the thread is left `failed` and the repair is never retried. Work in an incomplete capsule is not safe (finding 3).
- **Three or a time limit:** a time limit; see finding 2.
- **Does the queue break phase-3 rules:**
  - Reaper step 5 leaves queued threads alone, which is correct.
  - The repair-retry rule is broken (finding 2).
  - The keep-the-machine rule has the incomplete-capsule hole (finding 3).
  - A `failed` thread with a kept machine stays out of the queue until a new input, which is correct.

## Checked and found sound

### Gate and queue
- **Lock order.** `begin_wake` reads `user_id` without a lock, then takes the user advisory lock, then the global lock (key 0, only when the global cap is set), then `SELECT … FOR UPDATE` on the thread. No path takes a thread row lock and then an advisory lock, so there is no deadlock cycle with `sandbox_change`, `record_commit` or `record_model_call`. Their order (user KEY SHARE, thread, sandbox) is consistent among themselves.
- **Every move into a slot state** goes through `begin_wake`, or starts from a slot state (`waking` → `active`, `active` → `pausing`, re-drive within `waking`). Under the gate, two processes cannot both see room for the same slot.
- **Lost wake-ups.**
  - `wake()` calls `slot_freed` after queueing a thread the gate refused, so a slot freed between the count and the queueing is not missed.
  - Tick step 8 promotes anything left over, after a restart as well.
  - A queued thread keeps `due > 0`, so the timer does not park while one waits (apart from the race in finding 6).
- **Order.** The Behind check (input-waiting before repairs, then oldest `waiting_for_slot_at`) is a strict order, so there are no cycles and no thread is skipped for ever. A Capacity answer sends the thread to the back. That is fair, and it cannot starve a thread: its age only grows.
- **Leaked slots.** `waking` is bounded by the deadline × `max_wake_attempts`. `cas_state` clears `waiting_for_slot_at` on every move into a slot state, `failed` or `deleting`.
- **A queued thread that is deleted** leaves the queue. Abort and archive leave it queued, which matches the contract. **Lowering the cap** interrupts no running thread, and the PATCH calls `slot_freed` so that raising the cap promotes at once.
- **`USER_HAS_ROOM` under the global cap.** It does not let one user's full cap block other users' threads behind it.

### Meters
- **Sandbox meter:**
  - No double count across two ticks, two processes, a restart, or a pause or destroy racing a tick: the sandbox row is locked `FOR UPDATE`, spans are unique on `(sandbox_id, span_from)`, and `metered_at` moves forward only with the rows written.
  - Fractions of a second are carried forward, not lost.
  - Cost arithmetic is integer (i128 micro-dollars).
  - Thread totals are bumped only for rows actually inserted, so the totals equal the ledger.
- **Storage meter.** Byte-seconds are computed in `numeric` and rounded once when read. The overlap arithmetic in `storage_cost` is correct. A deleted thread's span is closed by `storage_cleared`.
- **Usage endpoints.**
  - The bounds are half-open (`ts >= from AND ts < to`), and `from > to` gives 400.
  - Threads in `deleting` count in the total, not in the per-thread list.
  - Another user's rows never appear.

### Budgets
- Concurrent notices are serialised by the row update on `budget_notice`.
- A raised budget takes effect on the next call, 0 means no budget, and the month rolls over by calendar month in UTC, the same month as `/v1/usage`.
- The open turn fails with `budget_exceeded` through the proxy's 402.

### Push
- **Sent after the commit.** `Core::publish` calls `push.committed` after the commit (`core.rs:317-325`). `committed` computes the devices to skip and pushes onto a bounded in-memory queue, and never awaits, so the commit path is not blocked. A full queue drops the oldest job.
- **Shutdown** aborts in-flight sends (as tested by `a_fake_that_never_answers_slows_no_commit_and_no_shutdown`). The `Notify` permit is not lost between a push and the worker's wait.
- **Presence** of a replaced or closed socket is forgotten.
- **Provider token.** The ES256 token is reused for 50 minutes and renewed once on `ExpiredProviderToken`.

### Idle rule
- The meter makes no query when `busy == 0`, or before the earliest running machine is due.
- A waiting thread keeps the timer running until it starts.
- A `failed` thread with a kept paused machine is not counted as due, so it does not keep the service awake.

## Smaller notes (not counted)

- **Delivery.** Pushes are at most once: the queue is in memory and is lost on restart or shutdown. A network error after APNs accepted a push is retried, so a duplicate is possible; the collapse id limits what the user sees. Jobs for the same thread are sent concurrently, so two pushes under one collapse id can arrive in either order, and an older one can replace a newer one on the lock screen.
- **The busy notice.** `enqueue` posts `provider_busy` on `GlobalCap`, the service's own cap, though the provider said nothing. The notice's wording is then wrong.
- **`forget_blob`** does not update the storage meter. `stored_bytes` overstates until the next commit.
- **A machine whose create call never returned** keeps `metered_at` null and is never billed, even if the sweep later finds it running.
- **`/v1/usage`** lists every thread of the user with no limit. Every model call runs `month_spend_at`, whose storage part scans all of the user's threads. Both grow with the number of threads.
- **Single instance.** Presence (`hub.on_screen`) is held per process, so with two control-plane instances a device watching a thread through the other instance is still pushed. This is the existing single-instance assumption.
- **`term.open`** wakes a thread as a non-input wake. In the queue it sorts behind input-waiting threads, as a repair would.

## What the tests do not test

- **Queue (`tests/queue.rs`).**
  - The stub provider destroys at once, so no test sees a slot freed before its machine is gone (finding 1).
  - `random_interleavings_keep_the_cap_and_leave_no_slot_idle` checks only thread states at round boundaries, against a weakened bound (the larger of the count before and the recent caps). It never checks the stub's maximum number of live machines.
  - No test covers Capacity exhaustion on a Resume of an incomplete capsule (finding 3), a repair wake that runs out (finding 2), or how long a thread survives a provider that is full for minutes.
- **Meters (`tests/metering.rs`).**
  - `a_span_across_the_start_of_a_month_is_split_there` asserts the wrong month (finding 4).
  - `ledger_rows_summed_in_any_order_equal_the_totals` shuffles integer sums, which proves nothing by itself. Its real value is the check that totals equal the ledger after concurrent writes.
  - No test uses an app clock that differs from the database clock (finding 5).
- **Push (`tests/push.rs`).**
  - `a_dead_token_is_removed_and_not_tried_again` does not cover a token registered again while the failing send is in flight (finding 7).
  - No test checks the order of two pushes for the same thread.

## Not reviewed

- The internals of the APNs fake in `nanode-fakes`.
- The end-to-end tests.
- The model and git proxies' request handling, beyond the budget check.
- Security (covered by a separate review).
- The iOS app.
- Runtime behaviour: nothing was built or run, so every finding rests on reading.
- How the Daytona quota counts paused machines. If paused machines count against it, findings 2 and 3 are more likely in practice.
