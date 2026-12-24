# Phase 6 report: terminal and connectors

## Result

**The exit test passes against fakes only.** GitHub (its API, its OAuth
pages, its webhooks and its CI), the model, sign-in, object storage,
Apple's push service and the sandbox host are fakes. Postgres, the
control plane, the daemon, the Pi harness (1.7.0), bash, git and the
pseudo-terminals are the real programs. Nothing here has talked to
github.com or run in a Daytona sandbox. The app's screens for this phase
are not built (backend only): the command-line client stands in for the
phone.

The plan's exit test: a failing CI run wakes a cold thread, which pushes
a fix.

| Exit check | Result | Evidence |
|---|---|---|
| `failing_ci_wakes_a_cold_thread`: the user links GitHub through the whole linking flow; the agent pushes a branch and opens a pull request; the thread goes cold; a signed webhook for a failed CI run on that commit wakes it with the end of the job's log quoted between random marks; the agent pushes a fix; a second delivery of the same webhook, a delivery with a bad signature, a failure on a branch no thread pushed, and a fork's pull request with the same branch name and commit reach nothing | Pass, fakes only (in each of 6 runs) | `crates/nanode-e2e/tests/phase6.rs` |
| `a_terminal_is_shared`: the user attaches to the agent's terminal and sees the agent's commands as they run; what the user types runs in the same shell, and the agent's next command sees its effect; a terminal of the user's own is separate; `nanode term --exec` works on both | Pass, fakes only (in each of 6 runs) | same file |
| `a_secret_reaches_the_agent_only`: a secret the user sets reaches the agent's environment in a thread that was cold; the agent prints it, and the value is in no event, nothing the client receives, no capsule blob, no table, no log line and no file the test can read (the harness's own session log inside the running machine excepted, as the contract says) | Pass, fakes only (in each of 6 runs) | same file |
| `cargo fmt --check`, `cargo clippy -D warnings`, the extension's type check, `cargo test --workspace` | Pass: 952 tests, 0 failed, none skipped | the orchestrator's run on 85b7815. **Corrected in phase 7:** this cell first named CI as the evidence. GitHub's check had in fact failed on this branch: one capsule test fails with the runner's newer git (2.56; 2.43 here), and the run stopped at it. The fault was real and is fixed on this branch (80958e2); GitHub's check now passes here with 973 (tests were added after this report) tests. On this branch GitHub's runner still skips the tests that need root or the screen's programs; they ran in the orchestrator's container. See the [phase 7 report](phase-7.md), "What GitHub's CI really said" |
| The 21 end-to-end tests, repeated | Pass, fakes only: 21 of 21 in each of 3 runs one at a time and 3 runs in parallel | run by the orchestrator on the joined branch; every run's output kept |
| The sandbox image builds, and its checks pass | Pass: 39 checks | `scripts/build-sandbox-image.sh` |
| A real GitHub App: linking, a push with an installation token, a real `workflow_run` webhook and a real job log | **Not run.** No GitHub App (item 12 of the owner's list). | |

By hand, on the local stack: [transcript](phase-6/demo.txt). It shows the
linked repositories, a secret redacted in the thread's events and present
in the terminal, the shared terminal, files and the diff, and a failed-CI
webhook waking the thread, which pushes the fix.

## What exists now

- **GitHub linking.** `GET /v1/github/install-url` sends the user to
  GitHub; GitHub's callback page shows a link code; the signed-in client
  sends it to `POST /v1/github/link`. A link is the GitHub account that
  was proved by the code exchange and the repositories that account can
  push to through the App. `nanode github link`, `repos`, `unlink`.
- **Access checked at use.** Every clone and push asks GitHub whether the
  linked account may still push to that repository (kept for 5 minutes; a
  refusal for 30 seconds). Tokens are made per repository, last an hour
  and never enter the sandbox's files: the daemon hands them to git for
  the one command.
- **Pull requests.** The agent's `open_pull_request` tool opens one from
  the branch it pushed; the thread shows it and watches the branch.
- **CI wakes the thread.** `POST /v1/webhooks/github`, signature checked
  first. A failed `workflow_run` on a watched branch's own commit becomes
  a trigger: the thread wakes with the end of the failing job's log. At
  most three in a row without a message from the user; the fourth is one
  notice. See decision 0019 for what counts.
- **Terminals.** The agent's `bash` tool runs in one shared shell
  (`agent`) that the user can attach to and type into; the user can open
  more of their own. Bytes are relayed both ways over the thread's socket
  with scrollback on attach. `nanode term`.
- **Files and diff.** `GET …/files` lists and reads the workspace;
  `GET …/diff` is the work against the commit the thread started from.
  `nanode files`, `nanode diff`.
- **Secrets.** `PUT/GET/DELETE /v1/secrets`: stored sealed (AES-256-GCM,
  key ring from the environment), sent to a thread's machine when it
  connects and when they change, put in the agent's environment, and
  replaced by `[redacted:NAME]` in everything the daemon reports.
  `nanode secrets`.
- **`scripts/dev-up.sh`** now links the dev user's fake GitHub account at
  start and writes a `ci-fail <branch>` command that sends a signed
  failed-CI webhook.

## Reviews

Two agents that wrote none of the code reviewed it; two others fixed
what was found, each fix with a test that fails without it. The
[security review](phase-6/review-security.md) has 12 findings (4 medium,
5 low, 3 notes) and the [correctness review](phase-6/review-correctness.md)
has 19 (1 high, 3 medium, 10 low, 5 notes). What was decided for each is
in [fix-decisions.md](phase-6/fix-decisions.md).

Worth knowing:

- **The linking flow was changed after review (S3).** In the first
  design the browser page that GitHub returns to wrote the link, guarded
  by a confirmation. Someone could send a victim their own link and have
  the victim's account linked to the attacker's Nanode user. Now the page
  only shows a code, and the link is written when the signed-in client
  sends that code, and only for the user the link was started for.
- **CI runs the thread did not cause no longer wake it (S1).** A run
  counts only when it is a `push` or `pull_request` run from the
  repository itself. A fork's pull request, with a log its author
  controls, did wake the thread before the fix.
- **A passing run no longer resets the limit of three (S2).** A run that
  fails, passes and fails again could have kept a thread working without
  end.
- **The daemon stopped asking for secrets after one change arrived while
  a request was out (C1, high).** Fixed.
- **Three ways the agent's shell could hang were fixed**: an incomplete
  command (C2), a command that replaces the shell's prompt settings (C4),
  and an interrupt that missed a pipeline (C3).
- **The user's terminals are the agent's (S4).** Every terminal runs as
  the agent's user, so the agent can see what is typed there. This is
  stated in the client protocol and the iOS handoff, not fixed; running
  the user's terminals as a second user is item 15 of the owner's list.

Found while joining the parts and by the end-to-end tests, and fixed:

- A deleted secret stayed in the environment of terminals opened later,
  and a secret could replace a variable the machine sets itself.
- The control plane waited 10 seconds for a diff the daemon is allowed
  60 for.
- Bash's job notices (`[1] 4242`) appeared in the agent's command
  output.
- A secret's value split across two deltas reached clients unredacted.
  The end of a stream that could be the start of a value now waits for
  the next piece (tested in the daemon, not end to end).

## Decisions made in this phase

- [0019](../../decisions/0019-connectors-rules.md): twelve rules for
  connectors, terminals and secrets. Rules 2, 6, 7, 8, 10 and 12 were
  rewritten after the reviews.
- Contract changes: the GitHub routes and the linking steps; secrets
  (limits, reserved names, where a value can still appear); terminals
  (frames, limits, what a client's emulator must not honour, whose
  terminal it is); files and diff; `webhooks.md` (which runs count, the
  log quote, what a signature does not cover); the daemon protocol's
  terminal, secrets and git methods; the shared shell in
  `harness-pi.md`; new tables `github_links`,
  `github_installation_repos` and `github_link_attempts`, and changes to
  `user_secrets` and `thread_watches` (two migrations).
- New settings: `SECRETS_ENCRYPTION_KEY` (or `SECRETS_ENCRYPTION_KEYS`
  to rotate), `GITHUB_APP_CLIENT_SECRET`, `NANODE_APP_LINK_URL`.
- New dependencies: `aho-corasick`, `pty-process`, `command-fds`.

## Known gaps

None hides a test that fails today.

1. **The user's terminals run as the agent's user** (above; decision
   0019, rule 10; owner's list item 15).
2. **Terminal bytes are not scrubbed of secrets.** They are the user's
   own screen. A secret is also not hidden from the model when a tool
   prints it: the result goes to the model as the tool gave it.
3. **Stored secrets are not sealed again under a new key.** Dropping an
   old key from the ring hides the secrets sealed with it; the control
   plane logs how many at start.
4. **The id `agent` is used again when the agent's shell is replaced**,
   so a late `terminal.closed` for the old shell can end a client's
   attach to the new one; the client attaches again (C12).
5. A suspected stall when both directions of a thread's socket are full
   of terminal traffic was not shown and not fixed (C15). The
   connection's ping would end a stuck one.
6. Webhook delivery ids are not covered by GitHub's signature, so a
   captured delivery can be sent again under a new id; it can only repeat
   what it already did, and the limit of three still holds (S12).
7. A command that runs `exec bash` loses the shell's marks: the command
   ends at its timeout and the shell is replaced.
8. A command that replaces `PROMPT_COMMAND`, `PS0` and `PS1` together
   ends through a probe that exists only on x86-64 and aarch64; its
   status is reported as 0 with a line saying it is unknown, and the
   result includes the redrawn prompt.
9. Two behaviours of bash 5.2.21 the shared shell relies on were found
   by experiment, not read from its source.
10. A push followed at once by deleting the branch can be recorded in
    the other order (the rest of C13 is fixed).
11. **No general rate limit on the HTTP API**, and no account deletion
    (`DELETE /v1/me`). Both go to phase 7.
12. The fixes were not reviewed a second time. Each has a test that
    fails without it, and the whole suite was rerun.
13. Interactive `nanode term` (raw mode, resize) was checked in a
    pseudo-terminal by its implementer, not by an end-to-end test;
    `--exec` is tested.
14. One test, `close_4410_makes_the_daemon_exit`, failed once under load
    during the fixes and passed in every run since, the final ones
    included. It is about the connection code, which this phase did not
    change.
15. Open from earlier phases: as listed in the phase 5 report.

## What a real account must confirm

In addition to the earlier lists:

1. **GitHub App**: the callback and webhook URLs (item 12 of the owner's
   list); that the code exchange returns a user token that lists the
   installations and repositories the fake assumes; that an installation
   token limited to one repository can push and open a pull request.
2. **Webhooks**: that a real `workflow_run` carries `head_repository`
   and `event` as the fake does; the format of the time at the start of
   each line of a real job log; that the log's redirect is `https`.
3. **The sandbox**: that pseudo-terminals, `ptrace_scope` and reading
   `/proc` work in a Daytona sandbox as they do here.
4. **A phone**: a terminal attach over a mobile network, and the linking
   page opening the app through `NANODE_APP_LINK_URL`.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| Daemon secrets, files and diff | 333,897 |
| Control plane relay and secrets | 117,535 |
| GitHub | 361,516 |
| Terminals | 290,805 |
| End-to-end tests and client | 347,335 |
| Security review | 100,432 |
| Correctness review | 136,187 |
| Control plane fixes | 338,101 |
| Daemon fixes | 354,765 |
| **Total** | **2,380,573** |

Phase 0 used 2,899,600, phase 1 used 1,989,543, phase 3 used 1,975,358,
phase 4 used 2,208,300 and phase 5 used 2,662,696. The orchestrator's own
tokens are not counted in any of these figures.
