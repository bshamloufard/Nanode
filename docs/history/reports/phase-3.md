# Phase 3 report: sleep and capsule

## Result

**The exit tests pass against fakes only.** Object storage, the model API,
sign-in, GitHub and the sandbox host are fakes. Postgres, the control plane,
the daemon, the Pi harness (1.7.0) and git are the real programs. Nothing
here has run against a real Daytona sandbox or a real storage bucket.

The plan's exit test: a thread's machine is deleted and the thread is
restored on a new machine with its files, git state, conversation and setup
intact; and an account with nothing happening runs no compute at all. The
command-line client stands in for the phone.

| Exit check | Result | Evidence |
|---|---|---|
| `restore_into_a_fresh_machine`: a thread with a commit, staged, unstaged and untracked work and a recorded setup step goes cold; its machine is destroyed; the next message restores all of it on a new machine and the agent carries on from its earlier conversation | Pass, fakes only | `crates/nanode-e2e/tests/phase3.rs` |
| `an_idle_account_runs_nothing`: three threads go cold; no machine is left for the account, a reaper tick finds nothing due, and while five ticks pass nothing touches storage, the provider or an event log; a message to one thread wakes only that one | Pass, fakes only | same file |
| `a_lost_machine_is_restored`: a machine killed mid-thread is replaced and restored from the last capsule | Pass, fakes only | same file |
| `wake_from_warm_resumes_the_same_machine` | Pass, fakes only | same file |
| `delete_removes_everything`: deleting a thread removes its machine, its stored objects and its rows | Pass, fakes only | same file |
| `an_approved_push_goes_through_once` (gap 2 of phase 1) | Pass, fakes only | same file |
| `walking_skeleton_with_an_agent_user` (gap 1 of phase 1): the daemon as root, the agent as another user, end to end | Pass, fakes only | `crates/nanode-e2e/tests/phase1.rs` |
| `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` | Pass: 546 tests, 0 failed | the orchestrator's run. **Corrected in phase 7:** this cell first named CI as the evidence. GitHub's check had in fact failed on this branch: one capsule test fails with the runner's newer git (2.56; 2.43 here), and the run stopped at it. The fault was real and is fixed on this branch (cd40cd7); GitHub's check now passes here with 546 tests. On this branch GitHub's runner still skips the tests that need root or the screen's programs; they ran in the orchestrator's container. See the [phase 7 report](phase-7.md), "What GitHub's CI really said" |
| The twelve end-to-end tests, repeated | 12 of 12 in six runs (three one at a time, three in parallel), and in 14 more runs, 7 of them with the processors kept busy. **One earlier run failed once** in `walking_skeleton_with_an_agent_user`; see Known gaps, 1 | run by the orchestrator on the joined branch |
| Sandbox image builds with the capsule's base lists | Pass: 16 of 16 checks, 1.41 GB | `scripts/build-sandbox-image.sh` |
| Capsules in a real bucket; pause and archive on a real provider | **Not run.** No account. | |

By hand: [transcript](phase-3/sleep-and-restore-demo.txt).

## What exists now

- **Thread lifecycle.** `cold → waking → active → pausing → warm →
  archiving → cold`. A thread with no open turn pauses its machine after
  the user's idle time, and after a longer time the machine is destroyed.
  A message wakes it either way. Each step is a compare-and-swap on the
  thread's row, so two control-plane processes cannot both act.
- **Capsule.** Everything needed to rebuild a thread on a fresh machine:
  the git state of every repository in the workspace (a bundle, plus the
  index and the working tree as they were), untracked files, the agent's
  conversation, and the recorded setup steps. Parts are stored under their
  SHA-256, so an unchanged part is never uploaded twice. The daemon writes
  a capsule after each turn and before each pause.
- **Verify before destroy.** A machine is destroyed only after the control
  plane has read back every part of the thread's latest capsule and checked
  it against its name.
- **Object storage client** for any S3-compatible bucket, with request
  signing written here (no vendor SDK). The storage keys stay in the
  control plane; the sandbox gets one signed URL per part, good for one
  size and a few minutes.
- **Reaper.** `POST /internal/cron/tick` and `/sweep` (shared secret) do
  the periodic work: pause idle threads, archive warm ones, replace lost
  machines, delete unreferenced parts. An in-process timer does the same
  and stops when nothing is running.
- **Thread deletion** removes the machine, the stored objects and the rows,
  in that order, and can be repeated safely.
- **Fake S3** (`nanode-fakes`) that checks signatures, sizes and expiry.
- **Client**: `nanode delete`; `nanode watch` shows state changes.

## Reviews

Two agents that wrote none of the code reviewed it; two others fixed what
they found. Reports: [security](phase-3/review-security.md),
[correctness](phase-3/review-correctness.md).

| Review | Found | Outcome |
|---|---|---|
| Security | 1 high, 1 medium, 4 low | All fixed |
| Correctness | 7 medium, 8 low | 14 fixed; number 12 (git corner cases) fixed in part, the rest listed in capsule.md under "Known limits" |

The ones worth knowing about:

- **High: one sandbox could stop the control plane for everyone.** Capsule
  requests made storage calls while holding a database connection, with no
  limit on their size, so one daemon could hold all ten connections. Storage
  calls now happen outside transactions, a request names at most 2,048
  parts, and a connection runs one capsule request at a time.
- **Medium: a failed resume destroyed the only copy of unsaved work.** A
  paused machine whose capsule was out of date was destroyed on any resume
  error. It is now kept and retried.
- **Medium: a damaged capsule was never repaired**, and the thread woke its
  machine every idle interval for ever. The control plane now asks for a
  repair, and backs off.
- **Medium: a nested git repository was dropped from the capsule without a
  trace**, and a repository whose remote the next machine could not reach
  made its capsule impossible to restore. Both are captured in full now.
- **Medium: the size limits did not limit uploads.** An upload URL is now
  good for exactly the size claimed.

Joining the pieces found three more:

- **A deadlock in Postgres** between deleting a user and updating one of
  their threads, about once in thirty runs. A foreign key from threads to
  users made Postgres lock the user row on some updates. Two triggers now
  keep the same guarantee without the lock (decision 0016, rule 11).
- **A client could be sent a thread update before `ready`**, which the
  protocol forbids. Fixed, with a test.
- **A capsule that could not carry everything still let the machine be
  destroyed.** Such a capsule now keeps the thread warm, with a notice.

## Decisions made in this phase

- [0016](../../decisions/0016-sleep-and-capsule-rules.md): eleven rules for
  sleep and the capsule. The principle: a machine that holds the only copy
  of a user's work is never destroyed. The cost: such a thread can keep a
  paused machine, which is billed for its disk, until someone looks.
- Contract changes: `capsule.write` has a new reason `repair`; two new
  notice codes, `capsule_failing` and `capsule_incomplete`;
  `welcome.config.limits` carries the capsule's size limits; capsule.md has
  a "Known limits" section.

## Known gaps

None hides a test that fails today.

1. **One unexplained failure.** During the last check of the joined branch,
   `walking_skeleton_with_an_agent_user` failed once. I had not kept that
   run's output, so I do not know why. The same test then passed 41 times
   in a row, 7 of them under load, with no change to the code. It may be
   the `ready` race above (it showed in this same test before its fix), a
   leftover from the build that ran just before, or something not yet
   found. Every later run keeps its output.
   **Explained in phase 4:** it failed once more with its output kept. The
   test walked a running machine's files while the daemon wrote a capsule,
   and a temporary file vanished under it. The test was at fault and is
   fixed ([phase 4 report](phase-4.md)).
2. The local provider pauses a sandbox by stopping its process group. Pi
   starts its own group, so Pi itself is not stopped. A real provider
   pauses the whole VM.
3. The capsule's setup recipe replays `apt-get` and `npm -g` steps, which
   need root. With the agent not root (decision 0015) those steps fail on
   restore and the thread says so. This is item 6 of
   [NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md).
4. The daemon's uploads and downloads ignore HTTP proxy settings.
5. A message that arrives while a resume is being retried waits for the
   retry.
6. A message whose turn was lost with its machine is sent again after the
   restore, so its turn can run twice. The contract says so (capsule.md,
   guarantee 12).
7. A crash between two storage calls can leave one unreferenced object
   behind. The sweep removes it later.
8. Of the phase 1 report's gaps, 1, 2, 4, 6 and 7 are closed. Still open:
   3 (the account usage endpoint, phase 4) and 5 (the local provider's
   path length).

## What a real account must confirm

In addition to the earlier lists:

1. The storage service refuses an upload whose size differs from the signed
   `content-length`, and refuses unsigned `x-amz-*` headers. The fake does
   both; the size limits depend on it.
2. The bucket is private: an unsigned request is refused.
3. The migrations apply on Supabase. Two of them create triggers on
   `auth.users`, which a hosted project may not allow from a migration.
   Supabase runs Postgres 17; development here used 16.
4. Pause, resume, archive and destroy on Daytona behave as the fake does,
   and a paused VM is billed only for disk.
5. A restore on a real VM, with the image's own base package lists.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| Storage and capsule service | 167,207 |
| Daemon capsule | 221,668 |
| Lifecycle | 244,433 |
| End-to-end tests | 272,608 |
| Security review | 354,412 |
| Correctness review | 128,621 |
| Daemon fixes | 227,385 |
| Control-plane fixes | 359,024 |
| **Total** | **1,975,358** |

Phase 0 used 2,899,600 and phase 1 used 1,989,543. The orchestrator's own
tokens are not counted in any of these figures.
