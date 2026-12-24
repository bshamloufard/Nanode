# Spec: lifecycle, restore driving and the reaper

Phase 3. One implementer. In `crates/nanode-control`: `lifecycle`, the
`store` modules it needs, `daemon_ws`, `api`, `app`, and new migrations in
`supabase/migrations/`. Read `p3-overview.md` first, then
`docs/contracts/data-model.md` in full ("Thread lifecycle", "Rules",
"Deleting", "The reaper" are the design), `daemon-protocol.md` (Handshake,
Tokens, Turn limits, the two request tables), `capsule.md` (Restoring,
Verify before destroy), `events.md` for the events you append, and
`docs/reports/phase-1/` for what the phase 1 reviews said about the code
you are extending.

Phase 1 left the wake path (`cold → waking → active`), an in-process tick,
and named seats for the rest. Another implementer is writing `objects` and
the real capsule service now; call it only through `core.capsules` (the
`Capsules` trait in `capsule.rs`) and `capsule::commit_and_publish`. Until
the join the built service answers every capsule call with an error, so
your tests supply their own scripted `Capsules` through `Deps::capsules`.

## What

1. **Pausing.** `active → pausing` when the thread has been idle for the
   user's `idle_to_warm_secs` with no open turn (and at once for a thread
   woken for `capsule_stale`): send `capsule.write` (reason `pause`), wait
   up to 300 seconds, then `provider.pause`, close the daemon's socket
   (1001), and move to `warm`. A failed or timed-out capsule sets
   `capsule_stale` and pauses anyway. A provider that cannot pause
   (`Unsupported`, or a `PauseKind` of none) goes straight on to archiving.
2. **Archiving.** `warm → archiving` after `warm_to_cold_secs`:
   `capsule::verify_latest`; on success destroy the sandbox and move to
   `cold`; on a mismatch set `capsule_stale` and go back to `warm`. A
   `capsule_stale` thread is not archived but woken (reason
   `capsule_stale`), pauses again at once, and returns to `warm`.
3. **Waking, completed.** From `warm`: `provider.resume` (which writes a
   fresh boot file), and the same daemon reconnects (`start: resumed`); on
   `NotFound`, `ResumeOutcome` saying the machine is gone, or no daemon in
   time, destroy and restore as if cold. From `cold` with a capsule:
   create, `start_daemon`, and put `restore` in `welcome`
   (`capsule::restore_plan`); the thread becomes `active` on
   `restore.done` with `ok: true` and a running harness. `ok: false`:
   destroy that machine and restore `n − 1` into a new one with a
   `restored_older_capsule` notice; no `n − 1`, or that failing too:
   `failed`. A restored `capsule_stale` thread gets the same notice.
   Inputs above the restored mark are delivered after `restore.done`.
4. **Re-drive, replacing phase 1's `failed`.** A lost daemon, a revoked
   session token presented again, and a turn still open after the abort
   grace: close the open turn as the contract says, bump the generation,
   destroy the old sandbox, and restore from the capsule into a new one
   (with no capsule: a fresh machine). `failed` is entered only after the
   allowed number of attempts.
5. **A message while pausing or archiving wins**, and **no stranded
   messages**: exactly as the rules say.
6. **Deleting.** `DELETE /v1/threads/{id}`: the four steps of "Deleting",
   each idempotent, driven by the reaper, with `capsule::delete_all`.
7. **The reaper.** `POST /internal/cron/tick` and
   `POST /internal/cron/sweep`, authenticated by the shared secret in
   constant time, doing the listed steps in order; the in-process timer
   calls the same code. Safe to run concurrently with itself. When there
   is nothing to do a tick is one cheap query, and the in-process timer
   stops while no thread is `waking`, `active`, `pausing` or `archiving`
   and no client is connected, starting again on the next request, so an
   idle service can be put to sleep by its host.
8. **Daemon gateway additions:** dispatch `capsule.begin` and
   `capsule.commit` to the capsule service through the idempotent `key`
   store; `welcome.restore`; `restore.done`; the control plane's own
   requests to a daemon (`capsule.write`, `shutdown`) with their timeouts;
   accept a daemon's tokens in `pausing` as well.
9. **Schema.** Whatever tables and columns of data-model.md are not there
   yet, in new migration files (never edit one that has been applied).
11. **Carried from phase 1** (`docs/reports/phase-1.md`, Known gaps 4 and
    7): `build` refuses to start when the provider does not know
    `NANODE_SANDBOX_SIZE`, saying which sizes it has; the reaper clears a
    `sandboxes` row whose creation never reached the provider. Timings the
    tests need to shorten, the lower bounds of the two intervals among
    them, go in `Tunables`.
10. **Client-visible state.** Every move appends `thread.state` with its
    reason and reaches clients as `thread.patch`, as events.md and
    client-protocol.md say; `PATCH /v1/me/settings` accepts the two
    intervals within the contract's bounds.

## How we will know it works

Tests against real Postgres with the stub provider, an in-test daemon and
a scripted `Capsules`, time moved by short tunables:

- the happy round: `active → pausing → warm → archiving → cold`, with a
  capsule written, the provider paused then destroyed, each `thread.state`
  event in order, and nothing destroyed before verification;
- capsule write fails or times out on pause: paused anyway, `capsule_stale`
  set; such a thread is woken instead of archived, and archived once a
  capsule succeeds;
- verification finds a corrupt blob: nothing destroyed;
- wake from `warm` resumes and reuses the machine; resume `NotFound` falls
  back to a restore; wake from `cold` restores; `restore.done ok: false`
  falls back to `n − 1` with the notice, and to `failed` when there is
  none;
- a message during `pausing`, and one during `archiving`, each end with the
  thread `active` and the message delivered once;
- a daemon lost mid-turn: the turn closed with `daemon_lost`, the thread
  restored into a new generation, the old generation's late connection
  refused with 4410;
- the control plane "dying" after each step of pause, archive, restore and
  delete (drop the task, run the tick): the thread ends where it should
  and no step's second run does harm; two ticks at once make one of each
  provider call;
- delete from each state: sandboxes destroyed, objects gone, rows gone,
  usage rows kept with a null thread, `thread.patch` `deleted`;
- the sweep destroys a machine Postgres does not know and leaves a young
  one alone;
- the cron endpoints refuse a missing or wrong secret;
- the idle timer: with every thread cold and no client, no query is made
  for a stretch several ticks long (count queries or pool acquisitions).

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-control` pass.

## Must not

- Touch `objects.rs`, `capsule.rs` (beyond calling them), the proxies,
  `crates/nanode-daemon`, `crates/nanode-fakes`.
- Destroy a sandbox on the way to `cold` without `verify_latest` having
  succeeded for the thread's current capsule.
- Hold a thread's state in memory across an `await` and act on it: every
  move is a compare-and-swap, and a lost race is re-read.
