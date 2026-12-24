# Phase 4: many threads

One account runs many threads at once without one touching another, work
beyond the user's cap waits its turn, every cost is metered per thread, a
budget stops spending, and the phone is told when something needs it.

Phase 2 (the iOS app) is not built here (decision 0001): the push sender is
built and tested against a fake of Apple's service, and the app's side is in
the iOS handoff. Not in this phase: desktop and artifacts with bytes (5);
terminals, webhooks, user secrets (6).

## The pieces and who builds them

| Piece | Crate or path | Spec |
|---|---|---|
| Meters (sandbox seconds, stored bytes), budgets, the two usage endpoints | `crates/nanode-control` (`metering`, `store/usage`, `store/sandboxes`, `backend`) | [p4-metering.md](p4-metering.md) |
| The concurrency cap, the queue, provider limits | `crates/nanode-control` (`lifecycle`, `store/lifecycle`) | [p4-queue.md](p4-queue.md) |
| Push: devices, presence, the sender, a fake of Apple's service | `crates/nanode-control` (`push`, `store/devices`, `hub`, `client_ws`), `crates/nanode-fakes` (`apns`) | [p4-push.md](p4-push.md) |
| The ten-thread test and the usage test | `crates/nanode-e2e`, `crates/nanode-cli` | [p4-e2e.md](p4-e2e.md) |

The first three are built at the same time in separate worktrees. Seams the
orchestrator wrote first are listed at the top of each spec.

## The contracts

`data-model.md` ("Usage", `waiting_for_slot_at` under "Thread lifecycle",
the `devices` table), `client-protocol.md` (`GET /v1/usage`,
`GET /v1/threads/{id}/usage`, the device endpoints, `presence`, "Push
notifications", Codes) and `events.md` (`turn.completed.usage`, `notice`)
are the design. Where a spec and a contract disagree the contract wins and
the disagreement is reported.

## Rules that cut across the pieces

- **No cross-talk.** Every query that reads or writes a thread's data is
  keyed by the thread and, where a user asks, by the user. A token for one
  thread is refused everywhere else. The ten-thread test looks for another
  thread's text in each thread's events, workspace, capsule and usage.
- **The cap is never exceeded**, including by simultaneous wakes, restores,
  re-drives and `capsule_stale` wakes. It is enforced in one place, under
  the user's advisory lock.
- **Nobody waits forever.** A waiting thread starts as soon as a slot is
  free, oldest first, without needing a client to ask again.
- **Meters never block work.** A failed ledger write is retried and logged;
  it never fails a turn. Money is integer micro-dollars; no floating point
  in a stored amount.
- **Idle still means idle** (phase 3): a meter that samples running
  sandboxes does nothing when none is running.

## The exit tests

All three are fake-only and say so.

`cargo test -p nanode-e2e ten_threads_in_parallel`: one user with
`max_active_threads` 4 starts ten threads at once, each scripted to write a
file holding its own marker, run a command for a few seconds, and push a
branch named after its marker. All ten finish; at no moment were more than
four sandboxes running (asserted from the provider's record); each thread's
events, workspace and branch hold its own marker and no other's; the six
that waited showed `waiting_for_slot` and started in the order they were
sent.

`cargo test -p nanode-e2e a_push_for_each_reason`: a turn ending, an
approval request and a pull request each reach a registered device once
through the fake of Apple's service, and none arrives while that device is
in the foreground on the thread.

`cargo test -p nanode-e2e usage_shows_per_thread`: after those turns,
`GET /v1/usage` lists every thread with its own model tokens and cost,
sandbox seconds and stored bytes, the total equals the sum, each thread's
`GET /v1/threads/{id}/usage` agrees with its row, and the amounts agree
with what the fake model server says it was asked for. A thread with a
budget of a few cents stops with `budget_exceeded` once it is spent while
the other threads carry on.
