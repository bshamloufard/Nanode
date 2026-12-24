# Phase 4 report: many threads

## Result

**The exit tests pass against fakes only.** Apple's push service, object
storage, the model API, sign-in, GitHub and the sandbox host are fakes.
Postgres, the control plane, the daemon, the Pi harness (1.7.0) and git are
the real programs. Nothing here has run against a real Daytona account, a
real Apple key or a real model bill.

The plan's exit test: ten threads of one account work in parallel with no
cross-talk, a push arrives for each reason one is sent, and the usage view
shows what each thread cost. The command-line client stands in for the
phone.

| Exit check | Result | Evidence |
|---|---|---|
| `ten_threads_in_parallel`: ten threads of one user with a cap of four each get a message; at most four machines ever run at once and four do; the rest wait and start in order as slots free; each thread commits only its own marker to its own branch and its capsule holds only its own files; all ten end asleep | Pass, fakes only | `crates/nanode-e2e/tests/phase4.rs` |
| `a_push_for_each_reason`: a finished turn, a request for approval and a pull request each send one push with the right kind to a registered device; a device with the thread on screen gets none; an aborted turn sends none | Pass, fakes only | same file |
| `usage_shows_per_thread`: `nanode usage` lists each thread's model, machine and storage cost, the parts add up to the total, each turn reports its own model calls, and a thread over its budget is refused its next call with one notice | Pass, fakes only | same file |
| `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` | Pass: 669 tests, 0 failed | the orchestrator's run. **Corrected in phase 7:** this cell first named CI as the evidence. GitHub's check had in fact failed on this branch: one capsule test fails with the runner's newer git (2.56; 2.43 here), and the run stopped at it. The fault was real and is fixed on this branch (9bc16da); GitHub's check now passes here with 669 tests. On this branch GitHub's runner still skips the tests that need root or the screen's programs; they ran in the orchestrator's container. See the [phase 7 report](phase-7.md), "What GitHub's CI really said" |
| The fifteen end-to-end tests, repeated | 15 of 15 in eight runs of nine: three one at a time and six in parallel. **One parallel run failed**, in a phase 1 test, because of a fault in that test; see Reviews. After the test was fixed it passed 15 times in a row | run by the orchestrator on the joined branch; every run's output kept |
| Pushes through Apple; machines on a real provider under a real quota; a real model bill | **Not run.** No accounts. | |

By hand: [transcript](phase-4/many-threads-demo.txt).

## What exists now

- **A limit on machines at once.** Each user has `max_active_threads`
  (default 5); the operator can set one number for the whole service
  (`NANODE_MAX_SANDBOXES`). A thread that cannot start waits in a queue and
  shows as `waiting`; it starts when a slot frees, oldest first, and under
  the service-wide limit the user holding the fewest slots goes first.
- **A full provider is waited for.** When the sandbox host has no room the
  thread waits and retries for up to an hour before it fails, and nothing
  is destroyed meanwhile.
- **Meters.** Every model call, every second a machine runs or stays
  paused, and every stored byte is written to a ledger with its cost.
  Prices are a table the operator can replace (`NANODE_RATES_FILE`).
- **Budgets.** A thread budget and a monthly budget per user. A model call
  that would start past one is refused, the turn fails with
  `budget_exceeded`, and the thread gets one notice.
- **Usage view.** `GET /v1/usage` (per thread, with a total, between two
  dates) and `GET /v1/threads/{id}/usage`; `nanode usage` shows both.
- **Push.** The control plane sends an Apple push when a turn ends, when
  the agent asks for approval, and when it produces a pull request or a
  video, unless the user aborted or has the thread on screen on that
  device. Devices register with `PUT /v1/devices/{id}`.
- **A fake of Apple's push service** that checks the provider token, the
  topic and the payload as Apple documents them.
- **Client**: `nanode usage`; waiting threads in `nanode threads`.
- **Local provider**: a log of every machine start and stop, which is how
  the ten-thread test proves the limit held.

## Reviews

Two agents that wrote none of the code reviewed it; four others fixed what
they found. Reports: [security](phase-4/review-security.md),
[correctness](phase-4/review-correctness.md). What was decided for each
finding: [fix decisions](phase-4/fix-decisions.md).

| Review | Found | Outcome |
|---|---|---|
| Security | 1 high, 4 medium, 2 low | All fixed |
| Correctness | 3 medium, 5 low | All fixed |

The security review also checked the promise this phase makes: every
database function and every path added since phase 1 is tied to one thread
and its owner, so threads cannot see each other's data. It found no way
across.

The ones worth knowing about:

- **High: a model call cut short was charged almost nothing.** The real
  output count arrives at the end of an answer. An agent could read nearly
  all of an answer, close the connection, and never be charged for it, so
  no budget would ever trip. A cut-short call is now charged an estimate
  from what was sent, and marked. See Known gaps, 1.
- **Medium: a slot was given back before its machine was gone**, so a user,
  or the whole service, could run more machines than its limit. A slot is
  now a running machine.
- **Medium: a briefly full provider failed threads after about 70
  seconds**, and one path then destroyed a paused machine holding work no
  capsule had. Threads now wait up to an hour and keep the machine.
- **Medium: a sandbox could keep its machine, and its slot, for ever** by
  opening turns of its own or never taking an input. Only the user's
  inputs keep a machine running now.
- **Medium: one user could hold every service-wide slot.** Slots are now
  shared between the users who want them.
- **Medium: a thread could start any number of model calls at once**, all
  of which passed the budget check before the first was counted. A thread
  now has four at a time.
- **Medium: one sandbox or user could stop pushes for everyone**, and make
  the service send Apple thousands of requests under the operator's key.
  Each user now has their own small queue, at most ten devices, and a rate.

Building the end-to-end tests found one more, in the daemon:

- **A turn's first model call could be recorded against no turn**, about
  one run in six, so the turn reported no model calls. The daemon's
  forwarder could see the call before the daemon had seen the turn open.
  It now waits for a turn it knows is coming. The per-thread usage test
  passed ten of ten after the fix, and a new test forces the race.

And the last check of the joined branch explained a failure phase 3 could
not:

- **`walking_skeleton_with_an_agent_user` failed once in the final runs,
  as it had once in phase 3.** This time the output was kept. The test
  lists a running machine's files to check who owns them, while the daemon
  is writing a capsule; git's temporary files come and go under it, and a
  file removed between being listed and being read failed the test. The
  fault was in the test, not in the product. The walk now skips a path
  that has gone. It then passed 15 times in a row, and the
  whole end-to-end suite three more times.

## Decisions made in this phase

- [0017](../../decisions/0017-many-threads-rules.md): eleven rules for many
  threads. The principle: nothing a sandbox does can cost its user, another
  user or the operator more than the limits say.
- Contract changes: `provider_busy` notice; `waiting_for_slot` on a thread;
  the two usage endpoints; devices and push; `turn.started` must name an
  input that is owed a turn; the control plane may cancel an input a daemon
  never takes; `usage_ledger.estimated`.
- New settings: `NANODE_MAX_SANDBOXES`, `NANODE_RATES_FILE`, `APNS_TEAM_ID`,
  `APNS_KEY_ID`, `APNS_PRIVATE_KEY`, `APNS_TOPICS` (required with the other
  three), `APNS_BASE_URL`, `APNS_SANDBOX_BASE_URL`.

## Known gaps

None hides a test that fails today.

1. **The charge for a cut-short model call is an estimate built on a
   guess.** Anthropic's documentation says a request the client leaves "is
   still charged" but not how much, nor whether generation stops. Nanode
   closes the connection and charges one token per three bytes received.
   The rows are marked so they can be compared with a real bill; until
   then, budgets are exact only for calls that finish.
2. The fixes were not reviewed a second time. Each has a test that fails
   without it, and the whole suite was rerun, but the lifecycle fixes in
   particular are large.
3. A budget can be passed by up to four model calls in flight. There is no
   reservation of a call's worst case.
4. A thread over its budget is not paused early; it goes idle like any
   other.
5. A machine whose daemon is lost is replaced and restored from its last
   capsule, as in phase 3, so work since that capsule is lost. The daemon
   writes a capsule after every turn, so that is at most one turn's work.
6. A re-drive after a lost daemon can run two machines under one slot
   until the old one is destroyed.
7. Pushes are sent at most once, from a queue in memory, and are lost on a
   restart. Server errors from Apple are retried after 1, 2 and 4 seconds;
   Apple suggests waiting longer.
8. Which device has a thread on screen is known to one control-plane
   process only. With two processes, a device watching through the other
   one is still pushed. The control plane is a single process today.
9. `GET /v1/usage` lists every thread of the user with no paging, and the
   monthly budget check sums the month on every model call. Both slow down
   as a user's threads grow.
10. The daemon's wait for a coming turn is two seconds. If the daemon is
    not reading the harness for longer than that, the call goes out
    untagged as before.
11. One control-plane test (`subscribing_during_appends_misses_nothing`)
    failed once for a fixer under load and then passed eleven times.
    The fixer did not keep the output. I then ran it 40 times with the
    processors kept busy and it passed every time. Not explained.
12. Open from earlier phases: the agent cannot install system packages
    (item 6 of [NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md)); the local
    provider's path length; the daemon ignores HTTP proxy settings.

## What a real account must confirm

In addition to the earlier lists:

1. **Anthropic**: what is billed for an answer the client stops reading
   (gap 1), by comparing rows marked `estimated` with the usage report.
2. **Supabase**: the control plane's database role may lock a row of
   `auth.users` (`FOR KEY SHARE` for the meters, `FOR NO KEY UPDATE` for
   device registration). If not, that locking has to change.
3. **Apple**: the key signs a token Apple accepts for the app's bundle id;
   a real device receives each kind of push; how Apple answers a burst to
   one device; the 410 timestamp's meaning. The rate (one a second after
   five) and the retry times are guesses.
4. **Daytona**: the `Capacity` answer is recognised as such (the fake's is
   written from the documentation), whether paused machines count against
   the quota, and the prices in the built-in rate table.
5. `NANODE_MAX_SANDBOXES` should be set to the account's real quota.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| Push | 303,825 |
| Meters and budgets | 107,750 |
| Queue | 129,610 |
| End-to-end tests | 194,356 |
| Security review | 327,648 |
| Correctness review | 123,407 |
| Lifecycle fixes | 340,729 |
| Money fixes | 191,752 |
| Push fixes | 292,333 |
| Daemon fix | 196,890 |
| **Total** | **2,208,300** |

Phase 0 used 2,899,600, phase 1 used 1,989,543 and phase 3 used 1,975,358.
The orchestrator's own tokens are not counted in any of these figures.
