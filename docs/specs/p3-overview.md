# Phase 3: sleep and capsule

A thread that nobody is using costs nothing. After a quiet spell it writes
its capsule and its machine is paused; after a longer one the capsule is
verified and the machine destroyed. A message to a cold thread builds a new
machine, restores the capsule into it, and the agent carries on with its
conversation, its repository exactly as it was, and its notes.

Phase 2 (the iOS app) is not built here (decision 0001). Not in this phase:
the concurrency cap beyond what phase 1 has, budgets, sandbox and storage
meters, push notifications (4); desktop and artifacts with bytes (5);
terminals, webhooks, user secrets (6).

## The pieces and who builds them

| Piece | Crate or path | Spec |
|---|---|---|
| Object storage: the seam, an S3 client with its own request signing, and a fake S3 | `crates/nanode-control` (`objects`), `crates/nanode-fakes` (`s3`) | [p3-storage.md](p3-storage.md) |
| Capsule service in the control plane: begin, commit, validate, retain, verify, restore plan | `crates/nanode-control` (`capsule`) | [p3-storage.md](p3-storage.md) |
| Lifecycle: pausing, warm, archiving, restore driving, re-drive, deleting, the reaper and the two cron endpoints | `crates/nanode-control` (`lifecycle`, `store`, `daemon_ws`, `api`) | [p3-lifecycle.md](p3-lifecycle.md) |
| Daemon: capsule writer, restorer, environment recipe, `record_setup_step`, notes | `crates/nanode-daemon`, `extensions/nanode` | [p3-daemon-capsule.md](p3-daemon-capsule.md) |
| The restore test and the idle test | `crates/nanode-e2e` | [p3-e2e.md](p3-e2e.md) |

The first four are built at the same time in separate worktrees, by three
implementers (storage and the capsule service are one). The seams between
them are fixed in code the orchestrator wrote first:

- `crates/nanode-control/src/objects.rs`: the `ObjectStore` trait, the key
  layout, and `objects::from_config`, the seat where the S3 client is built.
- `crates/nanode-control/src/capsule.rs`: the `Capsules` trait, its types
  and errors, `capsule::commit_and_publish`, and `capsule::service`, the
  seat that returns the real service.
- `Core::capsules` holds the service; `Deps::objects` and `Deps::capsules`
  let a test supply its own; `Tunables::capsule` holds the limits;
  `Config::s3` holds the bucket settings.

Build against them as written; report any change. The lifecycle
implementer calls capsules only through `core.capsules` and
`commit_and_publish`, and tests against a scripted `Capsules` of its own.
The storage implementer does not edit `app.rs` or `core.rs`: the two seats
are already called from `build`.

New migration files are named `20261204000000_…` and up by the storage
implementer and `20261204100000_…` and up by the lifecycle implementer, so
they sort without colliding.

## The contracts

Nothing here restates them. `docs/contracts/capsule.md` is the whole design
of the capsule; `data-model.md` ("Thread lifecycle", "Deleting", "The
reaper") is the whole design of the lifecycle; `daemon-protocol.md` has
`welcome.restore`, `restore.done`, `capsule.begin`, `capsule.commit`,
`capsule.write` and `shutdown`. Where a spec and a contract disagree the
contract wins and the disagreement is reported.

## Rules that cut across the pieces

- **Nothing is destroyed unverified.** A machine is destroyed on the way to
  `cold` only after every blob of the thread's latest capsule has been read
  back from storage and its SHA-256 matched.
- **Storage credentials never enter a sandbox.** The daemon gets one signed
  URL per blob, for that one key, short-lived. The sandbox cannot list,
  read another thread's objects, or delete.
- **The control plane never trusts a manifest's sizes or URLs.** Sizes come
  from storage. No URL from a manifest is ever fetched.
- **Idle means idle.** With every thread cold or warm and no client
  connected, the control plane holds no timer that touches the database or
  the network more often than the tick, and the tick does nothing when
  there is nothing to do (decision 0012: Railway sleeps the service only if
  it goes quiet).
- **Every step can be repeated.** The control plane may die between any two
  steps of pausing, archiving, restoring or deleting. The reaper finds the
  thread past its deadline and drives it again; the second run of a step
  must be harmless.

## The exit tests

Both are fake-only and say so.

`cargo test -p nanode-e2e restore_into_a_fresh_machine`: the restore test
at the end of capsule.md, steps 1 to 4, on the local provider with the real
daemon and the real Pi, the fake model scripted to make every kind of
change the test lists, the idle and warm intervals set to a second or two
through the user's settings. "The harness receives the earlier
conversation" is shown by the fake model's `recall:` directive finding text
from the first turn in the request of the turn after the restore.

`cargo test -p nanode-e2e an_idle_account_runs_nothing`: three threads of
one user each run a turn and are left alone; within the configured
intervals every one is `cold`, the provider lists no machine for the
account, each thread's latest capsule is verified, and then a message to
one of them wakes only that one.
