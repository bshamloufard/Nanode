# Spec: the concurrency cap and the queue

Phase 4. One implementer. In `crates/nanode-control`: `lifecycle.rs`,
`store/lifecycle.rs`, new migrations (`20261205200000_…` to
`20261205290000_…`), and `tests/queue.rs`. Read `p4-overview.md` first,
then `data-model.md` ("Thread lifecycle": `waiting_for_slot_at`, Rules,
"The reaper") and `sandbox-provider.md` (errors: `Transient` with
`retry_after`, `Capacity`).

## Seams already written

- `Config::max_sandboxes` (`NANODE_MAX_SANDBOXES`, 0 is none).
- The notice code `provider_busy` in `nanode-proto` (with its fixture) and
  in `client-protocol.md` (Codes).
- `Core::tick` calls `metering::tick` after its first query. Leave that
  call where it is.

Phase 1 set `waiting_for_slot_at` when a user is at the cap and phase 3
added pausing, restore and re-drive. This spec makes the cap hold under
every path and the queue drain by itself.

## What

1. **One gate.** Every way a thread starts using a sandbox (first wake,
   wake from warm, restore from cold, re-drive after a loss, a
   `capsule_stale` wake) passes one function that takes the user's
   advisory lock, counts `waking`, `active` and `pausing`, and either
   takes the slot or sets `waiting_for_slot_at`. Find and remove any path
   that reaches the provider without it.
2. **The queue drains.** When a slot frees (a thread leaves `waking`,
   `active` or `pausing` for any reason, a thread is deleted, the user
   raises `max_active_threads`), the oldest waiting thread of that user
   starts at once, and the tick does the same for any that were missed.
   Lowering the cap stops new starts; it never interrupts a running
   thread.
3. **Order and fairness.** Waiting threads start oldest
   `waiting_for_slot_at` first. A thread woken for a user's message is
   never starved by reaper-initiated `capsule_stale` wakes: those take a
   slot only when no user-initiated thread waits.
4. **Provider limits.** `Capacity` from the provider does not fail the
   thread: it returns to waiting with a `notice` (`provider_busy`, once
   per wait), and is retried with backoff, bounded by the allowed wake
   attempts. `Transient` keeps its phase 1 retries and honours
   `retry_after`. A global setting
   `NANODE_MAX_SANDBOXES` (0 is none) caps running sandboxes across all
   users, for accounts whose provider pool is small (Daytona tier 1 holds
   five 2-vCPU sandboxes): over it, threads wait the same way.
5. **What the client sees.** `waiting_for_slot` on the thread and its
   place is not promised; `thread.patch` on entering and leaving the
   queue; aborting or deleting a waiting thread works and frees nothing.
## How we will know it works

Against real Postgres with the stub provider:

- twenty simultaneous wakes for one user with a cap of 3: never more than
  3 provider creates outstanding or sandboxes alive (assert on the stub's
  high-water mark), all twenty run, in `waiting_for_slot_at` order;
- the same through each path of item 1, mixed;
- a slot freed by pause, by failure, by delete and by a raised cap each
  starts the next waiter with no client request and no tick;
- a missed promotion (drop the task that would have promoted) is picked up
  by the next tick;
- two users at their caps do not delay each other; the global cap delays
  both fairly (oldest first across users);
- `Capacity` then success: the thread ends `active`, one notice; `Transient`
  with `retry_after` waits at least that long;
  `Capacity` forever: the thread ends `failed` after the allowed attempts
  with the others unaffected;
- a `capsule_stale` wake never takes the last slot from a waiting user
  message;
- property test: for random interleavings of wake, pause, fail, delete and
  cap changes, the count of slot-holding threads never exceeds the cap and
  no thread waits while a slot is free once the system is quiet.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control` pass.

## Must not

- Touch `metering.rs`, `store/usage.rs`, `store/sandboxes.rs`, `push.rs`,
  `hub.rs`, `client_ws.rs`, `core.rs`, `config.rs`, `app.rs`, `api.rs`,
  the proxies, `crates/nanode-daemon`, `crates/nanode-fakes`,
  `crates/nanode-proto`. If you need a change in one of them, make the
  smallest one and say so in your report.
- Count slots anywhere but in the gate.
- Weaken a phase 3 rule (decision 0016): a machine holding the only copy
  of work is never destroyed, whatever the queue wants.
