# Phase 3 correctness review

Branch `phase-3-sleep-and-capsule`, diff `3e55c4d..ef45bd7`. I reviewed it by reading the code. Git behaviour was checked with real git in a scratch directory. No test was built or run.
The contracts in `docs/contracts/` are the reference (data-model.md, capsule.md, daemon-protocol.md, events.md). Where the code and a contract differ, the contract wins.

- "Confirmed" means the faulty sequence was traced line by line in the code, or reproduced with real git.
- "Suspected" means it depends on timing or on outside behaviour (the provider, storage, a second control-plane instance) that I did not check.

## Findings

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| 1 | medium | `nanode-control/src/daemon_ws.rs:521-532`, `nanode-daemon/src/core.rs:639-676`, `:2248-2251`, `nanode-daemon/src/conn.rs:151-155` | `restore.done` is lost when the connection drops during a restore or the control plane restarts. The thread stays `waking` with its inputs held until the waking deadline. Then the restored machine is destroyed and the restore runs again. | confirmed |
| 2 | medium | `nanode-control/src/capsule/service.rs:244-277`, `:94-150`, `:180-200`, `nanode-control/src/lifecycle.rs:770-802` | A corrupt or missing blob is never repaired. A daemon that skips an unchanged capsule clears `capsule_stale`. The thread cycles warm → woken → paused → archiving → warm and never goes cold. | confirmed |
| 3 | medium | `nanode-control/src/lifecycle.rs:273-308`, `:151-230` | Any resume error other than `NotFound` destroys the paused machine, even when `capsule_stale` says the capsule lacks the latest work. | confirmed |
| 4 | medium | `nanode-control/src/lifecycle.rs:497-553`, `:1013-1023`, `:1054`, `daemon_ws.rs:174-186` | `daemon_lost` takes no generation. Two ticks, or a stale list row, re-drive the same thread twice. That makes two creates and burns two wake attempts. | confirmed |
| 5 | medium | `nanode-daemon/src/capsule/git.rs:455-461`, `capsule/agentop.rs:381-405` | A git repository nested inside another one (not a submodule) is dropped from the capsule without a trace. | confirmed (git) |
| 6 | medium | `nanode-daemon/src/core.rs:2195-2251`, `capsule/git.rs:592-610`, `state.rs` (`restore`), `nanode-control/src/store/lifecycle.rs:793-833` | A daemon crash in the middle of a restore makes the next restore fail ("destination path already exists"). The control plane then restores `n − 1` on a new machine (losing work) or fails the thread. | confirmed |
| 7 | medium | `nanode-daemon/src/capsule/git.rs:233-290`, `:581-610` | A repository whose `origin` a fresh machine cannot reach (a local path, another GitHub repo, a private host) makes every capsule that holds it unrestorable. Both `n` and `n − 1` fail, so the thread ends `failed`. | confirmed |
| 8 | low | `nanode-control/src/daemon_ws.rs:1037-` (`RequestCtx`), `capsule/service.rs:152-240` | `capsule.commit` checks neither the generation nor the state. A daemon being replaced can commit `n + 1` after the new generation fixed `restore_n = n`. | suspected |
| 9 | low | `nanode-control/src/lifecycle.rs:679-751`, `:835-866` | A message that arrives while a pause or archive is stuck on a provider or storage error waits until the deadline (10 or 30 min). | confirmed |
| 10 | low | `nanode-control/src/store/lifecycle.rs` (`begin_pause`, `threads_to_pause`) | `woken_for = 'capsule_stale'` survives a user message. The thread pauses right after that turn, not after the idle time. | confirmed |
| 11 | low | `nanode-control/src/daemon_ws.rs:563-` (`send_inputs`), `nanode-daemon/src/state.rs` (`restore`) | After a restore, inputs above the mark are sent again even when the log already gives them a fate. A message cancelled before the pause can run. | confirmed |
| 12 | low | `nanode-daemon/src/capsule/git.rs` (`capture`, `restore`), `capsule/archive.rs` | Git fidelity gaps: intent-to-add, CRLF under `text`, sparse checkout, assume-unchanged, non-UTF-8 names. | confirmed (git) |
| 13 | low | `nanode-control/src/daemon_ws.rs:553-557` | When a restore plan cannot be built, `welcome` closes with 1011 after the single-use boot token was spent. The machine idles until the waking deadline. | confirmed |
| 14 | low | `nanode-control/src/lifecycle.rs:721-729`, `:868-893` | On a provider without pause, a failed verification sends a running, still-connected machine back to `warm`. | suspected |
| 15 | low | `capsule/service.rs:225-240`, `:345-` (`delete_all`) | Storage objects can be orphaned: a dropped manifest whose delete fails after the commit, or a commit racing a delete. | confirmed |

Count: 0 high, 7 medium, 8 low.

None reaches "high" on its own. Finding 1 comes closest: every control-plane deploy during a restore costs each restoring thread the waking deadline and one wasted machine. Findings 3 and 6 are the two ways phase 3 can lose user work.

## Details

### 1. `restore.done` is lost across a reconnect (medium, confirmed)

The daemon sends `start: resumed` on every connection after its first welcome, so a mid-restore drop counts too (`conn.rs:151-155`). `restore_for` returns no restore for a `resumed` hello, but sets `self.restoring = true` (`daemon_ws.rs:526-532`). The daemon resends a stored `restore.done` only `if asks_restore`, which means only if this welcome carried a restore (`core.rs:639`, `:675`). If the restore finished while the link was down, `on_restored` stored the result but did not send it (`core.rs:2248-2251`).

Sequence:
1. A cold thread wakes. The daemon connects (`fresh`), gets the restore and starts cloning.
2. The control plane restarts for a deploy, or the socket drops (a long clone, a proxy timeout).
3. The restore finishes while the link is down. `restore_done` is stored, not sent.
4. The daemon reconnects with `start: resumed`. The welcome carries no `restore`, so `asks_restore` is false and nothing is resent. If the drop came before step 3, the result is sent once the restore ends, as long as the link is up then. So this case loses it only when the link is down at that moment.
5. The control plane holds inputs (`restoring = true`), and `activate` requires `restore_n IS NULL`. The thread stays `waking`.
6. At the waking deadline, `redrive` → `next_attempt` destroys the good machine and starts a new generation. After `max_wake_attempts` such rounds the thread is `failed`.

What the user sees: the message sits unanswered for the waking deadline (10 min by default) after a deploy, and is then answered by a second machine. Under repeated drops the thread fails.

Fix: the daemon resends a pending `restore_done` on every welcome, whether or not the welcome asks for a restore, and the control plane accepts it whenever `restoring` is set for that generation. Alternatively, `restore_for` sends the plan to a `resumed` daemon too, and the daemon answers from its stored result.

### 2. A corrupt blob is never repaired; the thread loops (medium, confirmed)

`verify_latest` returns `Bad` on a missing object or a digest mismatch. It does not delete the object, reset `bytes`, or `forget_blob` (`service.rs:262-275`). `drive_archive` then sets `capsule_stale` and moves the thread to `warm` (`lifecycle.rs:884-892`). That much is right: nothing is destroyed.

Repair never happens:
- `begin` treats a row with `bytes` set as held and returns no URL for it. It also returns no URL for an object that HEAD finds in storage. So the blob is never uploaded again.
- A resumed daemon still has `Last` in memory. With an unchanged workspace its fingerprint matches, so `capsule.write` answers `skipped` with the same `n`.
- `write_capsule` calls `clear_capsule_stale(thread, written.capsule_n)` on a skip as well (`lifecycle.rs:792-796`), on the theory that "one it skipped is current". That is false when the staleness came from verification.

Sequence: warm ages → `aged_warm` sees `capsule_stale` → wake (resume) → idle → pause → `skipped` → stale cleared → warm → archive → verify finds the same blob still unverified → `Bad` → warm + stale. This repeats every warm-aging period, indefinitely.

The case where the object has the wrong size (truncated) is worse. `commit` HEADs every blob and refuses a size mismatch with `ManifestInvalid`, without forgetting the row or deleting the object (`service.rs:195-200`). `note_begin` re-stamps the row's `unreferenced_since`, so the sweep never collects it. Every later capsule that holds that file fails to commit (suspected for this branch; the code path is clear, but I did not trace how often a size-mismatched object can arise).

What the user sees: the thread never goes cold. The paused machine is kept and billed, and it is woken and paused again over and over. If it is lost (provider reaped it), the next wake restores a capsule that fails `restore` and falls back to `n − 1`.

Fix: on `Bad`, delete the object and `forget_blob` (or clear `bytes`), so the next `begin` hands out a URL. On a size mismatch in `commit`, do the same. In `write_capsule`, do not clear `capsule_stale` on a skip, or ask for a write that bypasses the fingerprint when the thread was woken for `capsule_stale`.

### 3. A transient resume failure destroys a paused machine holding unsaved work (medium, confirmed)

`resume_attempt` maps every error except `NotFound`, after `with_retries`, to `Attempt::Failed` (`lifecycle.rs:306`). `next_attempt` then starts a new generation that restores the capsule, and `attempt` destroys the sandboxes of older generations. That includes the paused machine, whose row is not destroyed.

data-model.md allows destroying the paused machine only when it is gone or when its daemon does not reconnect in time. A thread in `warm` with `capsule_stale` set (the capsule write failed or timed out on pause) has work only on that machine.

Sequence: thread pauses with `capsule_stale` → user sends a message → resume returns a provider 5xx or a timeout after the retries → new generation → paused machine destroyed → restore of the older capsule, with a notice.

What the user sees: the work since the last good capsule is gone.

Fix: for a non-`NotFound` error, leave the thread `waking` on the same generation and retry the resume at the next tick. Fall back to a restore only on `NotFound`, or after the waking deadline when `capsule_stale` is false. When `capsule_stale` is true, prefer `failed` over destroying the machine.

### 4. Concurrent re-drives through `daemon_lost` (medium, confirmed)

`daemon_lost(thread_id)` reads the thread fresh and acts on whatever state it finds. For `waking` it calls `next_attempt` with the current generation, so it always succeeds (`lifecycle.rs:518-528`). Callers pass no expected generation or state:
- tick step 2, `check_turn_limits` (`:1054`);
- tick step 3, `unseen_active` (`:1022`);
- the revoked-token path in `admit`, which also bumps the generation first (`daemon_ws.rs:174-186`).

Sequence: two ticks run together. This happens with the background loop and `POST /internal/cron/tick`, or with two control-plane processes. Both list thread X as active and unseen at generation G.
1. Tick A: `redrive_lost` moves X to `waking` at G+1 and starts a create.
2. Tick B: reads X as `waking` at G+1 and calls `redrive_waking(G+1)`. The compare-and-swap matches, so it makes G+2 and starts a second create.
3. G+1's create is superseded and destroyed.

What the user sees: a slower wake, and a wasted machine. Two wake attempts are used up instead of one. This breaks the p3-lifecycle requirement that "two ticks at once make one of each provider call".

Fix: pass the generation (and state) the caller observed. In the `waking` branch, re-drive only if `thread.generation` equals it. In the other branches, compare-and-swap on it in `redrive_lost`.

### 5. A nested git repository is dropped silently (medium, confirmed with git)

`git ls-files --others --exclude-standard` lists an embedded repository (a directory with its own `.git` that is not a submodule) as `vendor/lib/`. The daemon drops every path ending in `/` (`git.rs:459`). `find_repos` stops descending at the outer repository's `.git` (`agentop.rs:391`), so the inner repository is never captured on its own. Nothing is written to `omitted`.

What the user sees: after a restore, `vendor/lib` is gone (for example a cloned dependency or a sub-project). No notice is given.

Fix: for an untracked path ending in `/` that holds `.git`, capture it as a separate repository (recurse `find_repos` into it), or at least list it in `omitted` with a reason so the restore emits a notice.

### 6. A crash in the middle of a restore makes every later restore fail (medium, confirmed)

`restored_n` is written to `state.json` only after a successful restore (`core.rs:2198-2203`). If the daemon dies part way through, the restarted daemon (`start: restarted`) gets the restore again. It runs `git clone --no-checkout -- <remote> <path>` into a directory that already holds the first clone (`git.rs:605`). Git refuses a non-empty destination. The result is `ok: false`.

The control plane then applies `restore_failed` (`store/lifecycle.rs:793-833`). That starts a new generation on a new machine, but one that restores `restore_fallback_n` (`n − 1`). When there is no older capsule, the thread goes to `failed`. Capsule `n` itself was fine: a retry of `n` on a fresh machine would have worked.

What the user sees: the thread wakes into the previous capsule with a notice, and the last session of work is gone. Or the thread ends `failed`.

Fix: restore into a staging directory and rename it into place, or clear each repository path (and the loose files) before restoring. Alternatively, when a `restarted` daemon's restore fails, retry the same `n` on a fresh machine before falling back.

### 7. An unreachable `origin` makes the capsule unrestorable (medium, confirmed)

`capture` records `remote.origin.url` verbatim, whatever it is (`git.rs:233-238`). `restore` clones from it and fails if the clone fails (`git.rs:581-610`). Examples:
- a repository cloned from a local path, such as `/workspace/upstream`;
- a GitHub repository other than the thread's own, which the git proxy refuses;
- a private non-GitHub host;
- a remote that was deleted.

capsule.md says `remote` is the canonical GitHub URL of the thread's repository. Others are not supported.

Every capsule holds the same repository, so `n − 1` fails too, and the thread ends `failed`. The bundle already carries the commits above the base, but not the base itself.

What the user sees: a thread that worked yesterday cannot be woken.

Fix: at capture, when the remote is not one the restore can reach, bundle the full history (no base) or record the repository as `omitted` with a reason. At restore, when the clone fails but the bundle is complete, `git init` and fetch from the bundle alone.

### 8. A commit from a replaced generation (low, suspected)

`RequestCtx` carries the thread and user but no generation, and `capsule.commit` checks no state (`daemon_ws.rs:1037-`, `service.rs:152-`).

Sequence: thread X's daemon at G is declared lost (tick step 3) while its write is in flight. `redrive_lost` makes G+1 with `restore_n = capsule_n = n`. The old daemon's socket is closed with 4410. Its commit was already sent, though, or was sent in the window before the close took effect, and it commits `n + 1`. The new machine restores `n`. `restore_done` posts the "older capsule" notice, because `restore_n < latest`.

Also: a commit racing `carry_delete` can PUT a manifest after `delete_all` listed the prefix. That leaves an object no row names.

Fix: put the generation in `RequestCtx`, and refuse `capsule.*` from a generation that is no longer current under the capsule lock.

### 9. Messages wait out a stuck pause or archive (low, confirmed)

`drive_pause` checks for pending inputs once, after the capsule write. A provider pause error returns and leaves the thread `pausing` until `pausing_deadline` (600 s) (`lifecycle.rs:735-739`). `drive_archive`, on a storage error, goes back to `warm` only if an input is pending at that moment (`:849-865`). Otherwise it stays `archiving` until `archiving_deadline` (1800 s). Commit b2079a3 covers the input that is already waiting. A message that arrives after the error waits for the deadline.

What the user sees: no reply for up to 10 or 30 minutes while storage or the provider has a blip.

Fix: on these errors, move the thread back (to `active` for a pause, or to `warm` for an archive) instead of parking it, or have the message path wake a thread in `pausing` or `archiving` past a short grace period.

### 10. `woken_for` outlives a user message (low, confirmed)

`woken_for = 'capsule_stale'` is cleared only in `begin_pause`. A thread woken to write a capsule that then gets a user message stays marked. After the turn, `threads_to_pause` picks it at once, not after the idle time. The user's follow-up then hits a pause and a resume.

Fix: clear `woken_for` when an input is delivered.

### 11. Inputs with a fate are sent again after a restore (low, confirmed)

`send_inputs` sends `inputs_after(last_input_sent)` with no filter on inputs the log already settled. After a restore, `mark.restore` empties `outcomes` and `open`, and the mark is the capsule's `last_input_seq`. An input that came after the capsule, and was cancelled or consumed before the machine was lost, is sent again and can run.

The window is narrow: it needs an input settled after the last capsule, then a lost machine.

Fix: filter inputs with a recorded fate when choosing what to send after a restore.

### 12. Git fidelity gaps (low, confirmed with git)

Reproduced in scratch with the same commands as `capture` and `restore`:
- An intent-to-add file (`git add -N`) comes back untracked.
- A file stored with CRLF under `text` / `eol` attributes comes back with LF bytes in the working tree.
- A sparse checkout comes back fully checked out, so files the user excluded appear.
- A change to an `--assume-unchanged` file is not captured, because `add --update` skips it. The change is lost.
- Untracked or loose files with non-UTF-8 names are dropped without an `omitted` entry (`git.rs:460`, `archive.rs` walk).

None of these is common. Only the assume-unchanged case loses edits.

Fix: list what cannot be kept in `omitted`, and set `GIT_INDEX_FILE` with `--no-assume-unchanged` handling (or `update-index --really-refresh` on the copy) before `add --update`.

### 13. A plan error spends the boot token (low, confirmed)

When `restore_plan` returns an error other than `NoCapsule` (for example, storage is down), `welcome` closes with 1011 (`daemon_ws.rs:553-557`). By then `use_boot_token` has consumed the single-use token, and no session token was issued. The daemon's next try gets 4401 and rereads the same boot file. The machine waits for the waking deadline.

Fix: build the plan before using the boot token, or issue the session token before the plan.

### 14. A pause-less provider and a failed verification (low, suspected)

With `pause` unsupported, `drive_pause` moves `pausing → archiving` without closing the daemon (`lifecycle.rs:721-729`). If verification then fails, the thread goes to `warm` with a running, connected machine. `admits_daemon` excludes `warm`, so the next reconnect gets 4403. A later wake takes the warm path, and `begin_wake` resumes a machine that is not paused.

Both providers shipped support pause, so this path is reachable only through configuration.

Fix: close the daemon and destroy nothing, or treat the warm path as "running" when `paused_at` is null.

### 15. Orphaned storage objects (low, confirmed)

`commit` deletes dropped manifests after the database commit, and a failure there is only logged. The rows are gone, so the sweep cannot find them. A commit racing a delete (finding 8) can do the same. The cost is storage only, but no sweep reclaims it.

Fix: have the sweep list manifest keys under each live thread's prefix that no row names, or delete before dropping the row.

## Part 1: lifecycle state machine

Checked and found right:
- Every move is a compare-and-swap on state, and on generation where one is given.
- `redrive_waking` and `new_generation` compare-and-swap on `state = 'waking' AND generation`.
- `claim_redrive` serialises the pause, archive and delete re-drives.
- A superseded wake destroys its machine (phase-1 finding 4 holds).
- Nothing is destroyed before `verify_latest` returns `Verified` for the current `capsule_n` with `capsule_stale` false (`lifecycle.rs:875-882`). The two exceptions are findings 3 and 6.
- The pausing re-drive is bounded by `max_wake_attempts`. The archiving and deleting re-drives are unbounded but harmless: each is idempotent.

Weak points beyond the findings:
- A crash after `provider.pause` but before `sandbox_paused` leaves `paused_at` null. The re-drive writes a capsule again, through a socket that is gone, and the write times out. The thread then goes `warm` with `capsule_stale` and is woken to write again: a wasted cycle, not a loss.
- A crash between destroying the machines and the `cold` move is handled: `finish_archive` re-runs.

## Part 2: capsule service

Checked and found right:
- `n` is taken as `capsule_n + 1` under the per-thread capsule lock, so racing commits get distinct `n`.
- Retention keeps two manifests and stamps blobs only the dropped one used.
- `begin` and the sweep are serialised on the same lock, so a blob handed out for upload is not swept.
- Verify-once works through `verified_at`.
- `restore_plan` gives `fallback_n = capsule_before`.

The gaps are findings 2, 8 and 15.

## Part 3: daemon writer and restorer

Checked with real git: these round-trip exactly.
- Staged and unstaged changes in one file
- Rename, mode change, deletion, staged deletion
- A tab in a file name
- Unborn branch, detached HEAD
- Shallow clone, linked worktree
- `text=auto` with a CRLF index

The user's index, HEAD, branches and stash are untouched, because capture uses a copied index and `commit-tree`. Coalescing makes one write at a time, and asks during a write become one more. The fingerprint excludes only `created_at` and `at_seq`.

The gaps are findings 1, 5, 6, 7, 11 and 12.

## Part 4: idle timer

`spawn_background` parks when `due == 0` and the hub is idle. It wakes on `poke`, which the HTTP middleware sends for every route, sockets included. A `Notify` permit persists, so a poke that lands before the park is not lost. It also wakes at `next_at`, the next warm thread to age.

I found no way for it to go quiet while a deadline is pending: transitional states and open turns keep `due > 0`. One caveat I did not trace to the end: a deadline set by a path that neither pokes nor is counted in `due`. All the paths I read do one or the other.

## Part 5: phase-1 findings rechecked

| Phase-1 # | Now |
|---|---|
| 2 (restart fails every active thread) | Fixed: `started_at` grace in tick step 3 and in `check_turn_limits`. |
| 4 (superseded wake leaks a sandbox) | Fixed. |
| 7 (events from a replaced generation) | Fixed: `on_event` checks the generation under the lock. |
| 8 (tick waits on each wake) | Fixed for wakes and pauses (`wake_soon`, `pause_soon`). `daemon_lost` and `check_turn_limits` are still inline, but they make no provider call. |
| 11 (abort clock while disconnected) | Fixed: the clock counts from delivery. |
| 18 (state before generation in `admit`) | Fixed. |

The other phase-1 findings touch code outside this diff and were not rechecked.

## Part 6: what the tests do not test

### p3-storage.md

The list is mostly covered by `crates/nanode-control/tests/capsules.rs`. Weak or missing:
- "verify catches a corrupted blob and a deleted blob": detection is tested, but not what happens next. No test shows that the next capsule re-uploads the blob (finding 2).
- No test covers a commit whose blob exists in storage with the wrong size, followed by another commit.
- No test covers a commit from a non-current generation (finding 8).
- The signer and fake-S3 items were not reviewed here (see the security review).

### p3-lifecycle.md

The lifecycle tests (`crates/nanode-control/tests/sleep.rs`, 25 tests) use a scripted `Capsules`, so no test joins the real capsule service with the lifecycle.

| Spec item | State |
|---|---|
| Happy round | Covered. |
| Capsule write fails → stale → woken → archived | Covered for a failed write. Not covered: a `skipped` answer while stale (finding 2). |
| Corrupt blob destroys nothing | Covers only the first step. The loop afterwards is not tested. |
| Resume / `NotFound` / restore / fallback / `failed` | Covered. Not covered: a transient resume error, with and without `capsule_stale` (finding 3). |
| Message during pausing and archiving | Covered when the message is waiting before the step. Not covered: a message after a provider or storage error (finding 9). |
| Daemon lost mid-turn, old generation 4410 | Covered. |
| Control plane dying after each step | Only the crash right after the first move of each flow is tested. Not tested: a crash after `provider.pause`, between destroy and `cold`, or in the middle of a restore. |
| Two ticks make one of each provider call | Tested for the pause and archive re-drives. Not tested for `daemon_lost` (finding 4). |
| Restore and reconnect | No test reconnects in the middle of a restore or restarts the control plane while a thread is restoring (finding 1). |
| Delete from each state | Covered. |
| Sweep | Covered. |
| Cron secret | Covered. |
| Idle timer makes no query | Covered. Not tested: the timer waking at `next_at` for a warm thread while parked. |

### p3-daemon-capsule.md

| Spec item | State |
|---|---|
| Round trip | Covered for the listed states (`a_workspace_round_trips_exactly`, `empty_repositories_conflicts_and_submodules_round_trip`). Not covered: a nested non-submodule repository (finding 5), an unreachable `origin` (finding 7), intent-to-add, CRLF, sparse checkout, assume-unchanged (finding 12). |
| Writing changes nothing in the repository | Covered (`untouched`). |
| Unchanged workspace uploads nothing | Covered. |
| Hostile archives, bad or truncated blob | Covered. |
| Pi resumes in another directory | Covered (`a_capsule_restores_at_another_path_and_pi_resumes_the_conversation`). |
| Redaction | Covered (`the_session_is_cut_to_its_last_line_and_redacted`). |
| Write during a turn, coalescing, failed upload | Covered. |
| Agent user ownership | Covered. |
| Restore into a half-restored home | Not tested (finding 6). |
| `restore.done` resent after a reconnect | Not tested (finding 1). |

### End to end

The phase 3 specs name end-to-end exits (a restore into a fresh machine, and an idle account that runs nothing). `crates/nanode-e2e` holds only `phase1.rs`.

## Not reviewed

- The S3 client, the SigV4 signer and the fake S3, for security (covered by `review-security.md`).
- The git and model proxies.
- Git internals: split index, untracked cache, `core.fsmonitor`.
- The environment recipe's internals.
- Pi's own behaviour on a resumed session.
- The migration SQL, beyond the columns the lifecycle reads.
- No test was built or run.
