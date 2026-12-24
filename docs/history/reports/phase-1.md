# Phase 1 report: walking skeleton

## Result

**The exit test passes against fakes only.** Every vendor in it is a fake:
the model API, sign-in, GitHub and the sandbox host. Postgres, the control
plane, the daemon, the Pi harness (1.7.0) and git are the real programs.
Nothing here has run against a real Daytona sandbox, the real model API or
real GitHub.

The plan's exit test: from the client, start a thread on a repository, the
agent edits a file on a branch of its own and opens a pull request, and a
push to the default branch is refused until approved. The command-line
client stands in for the phone.

| Exit check | Result | Evidence |
|---|---|---|
| `walking_skeleton`: sign in, start a thread on a repository, the agent commits on its own branch, pushes it, opens a pull request; a push to `main` is refused with `approval_required` | Pass, fakes only | `crates/nanode-e2e/tests/phase1.rs`; by hand: [transcript](phase-1/walking-skeleton-demo.txt) |
| `steer_and_queue`: a message sent mid-turn steers it; a queued one starts the next turn | Pass, fakes only | same file |
| `abort_stops_turn`: abort ends the turn and kills the running command | Pass, fakes only | same file |
| `reconnect_misses_nothing`: a client that drops and reconnects with its last sequence number gets every event once, in order | Pass, fakes only | same file |
| `two_clients_see_the_same`: two clients on one thread see identical events | Pass, fakes only | same file |
| `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` | Pass: 415 tests, 0 failed | CI |
| The five end-to-end tests, repeated | 5 of 5, six runs (three one at a time, three in parallel); no process left behind | run by the orchestrator on the joined branch |
| Sandbox image builds and has the expected layout | Pass: 14 of 14 checks, 1.41 GB | `scripts/build-sandbox-image.sh` |
| The image on a real provider | **Not run.** No account. | |
| Pi's requests against the real model API | **Not run.** No key. | |

## What exists now

- **Control plane** (`nanode-control`, one binary): the REST API, the client
  WebSocket, the daemon WebSocket, the lifecycle engine, the model proxy and
  the git proxy. Sixteen tables with row-level security
  (`supabase/migrations/`).
- **Model proxy**: the only place the model key exists. The sandbox holds a
  per-sandbox session token; the proxy checks it, swaps in the real key,
  streams the answer back and meters every call into the usage ledger.
- **Git proxy**: git smart-HTTP to GitHub through the control plane. No
  GitHub token enters the sandbox. It reads the push itself, so "pushing to
  the default branch needs approval" is enforced outside the sandbox and
  cannot be skipped with `--no-verify`.
- **Daemon** (`nanoded`): runs as root in the sandbox, drives Pi over its
  RPC as an unprivileged user, turns Pi's output into Nanode events, keeps
  an outbox on disk so nothing is lost while the connection is down, and
  forwards model calls from a local port to the proxy.
- **Pi extension** (`extensions/nanode`): the tools `open_pull_request` and
  `request_approval`, and a check on every shell command.
- **Fakes** (`nanode-fakes`): a model API that follows a script in the
  prompt, a sign-in service with real signed tokens, and a GitHub that
  stores real git repositories.
- **Command-line client** (`nanode`): sign in, list, start, send, watch,
  abort, approve, read events. `scripts/dev-up.sh` starts the whole stack
  on one machine.
- **Sandbox image** (`images/sandbox/Dockerfile`).

## Reviews

Two agents that wrote none of the code reviewed it; other agents fixed what
they found. Reports: [security](phase-1/review-security.md),
[correctness](phase-1/review-correctness.md).

| Review | Found | Outcome |
|---|---|---|
| Security boundary | 1 critical, 1 high, 3 medium, 5 low | All fixed |
| Correctness | 2 high, 7 medium, 14 low | 21 fixed; 2 (numbers 9 and 19) shown not to be real |

The ones worth knowing about:

- **Critical: any user could attach any repository the GitHub App could
  reach.** Access now requires a record linking the App installation to the
  thread's user. The linking flow itself is phase 6; until then tests seed
  the record.
- **High: the root daemon wrote into directories the agent owns**, so a
  planted symlink could redirect a root write. Those writes now happen as
  the agent user.
- **High: a late abort could kill the next turn; a control-plane restart
  failed every active thread.** Both fixed, with tests.
- **Medium: a push approval could be reused, and was not tied to the commit
  it replaced.** An approval now names repository, ref, old and new commit,
  and is used up by the one push it allows.
- **Medium: one sandbox could exhaust the control plane's memory** with
  streaming output. Per-thread byte quotas added.

Joining the pieces found two more bugs no component test could: the control
plane sent GitHub no `User-Agent` (GitHub refuses such requests), and the
end-to-end harness did not create the user row the new foreign keys need.

## Decisions made in this phase

- [0015](../../decisions/0015-two-users-in-the-sandbox.md): two users in the
  sandbox. The provider's own user may use sudo; the agent's user may not.
  Whether the agent should be root in its own VM is item 6 of
  [NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md).
- Only branches (`refs/heads/*`) can be pushed through the git proxy.
- The token the proxy uses for GitHub never asks for the `workflows`
  permission, so the agent cannot change CI to get around the
  default-branch rule.

## Known gaps

Carried into later phases; none hides a failing test.

1. The end-to-end tests run Pi as root, because the local provider has no
   second user. The privilege drop is covered by daemon tests (as user
   `nobody`) but not end to end. Phase 3 adds an end-to-end run with a real
   agent user.
2. No end-to-end test approves a default-branch push and watches it go
   through exactly once. The proxy tests cover it. Phase 3 adds it.
3. `GET /v1/usage` answers 404. The ledger is written; the endpoint is
   phase 4.
4. `NANODE_SANDBOX_SIZE` defaults to `medium`, which the local provider does
   not know; `dev-up.sh` sets `local`. The control plane should refuse to
   start on a size its provider does not have.
5. The local provider's socket path must stay under 107 bytes, so its root
   directory must be short.
6. When the agent runs as root (local provider only) the thread shows a
   warning under the code `setup_step_failed`. It should have a code of its
   own.
7. A sandbox record whose creation failed before the provider answered is
   left marked live. The phase 3 reaper clears such records.

## What a real account must confirm

In addition to the Daytona list in the [phase 0 report](phase-0.md):

1. Pi's requests are accepted by the real model API, with the
   compatibility settings of decision 0010.
2. A process inside a Daytona VM cannot reach Daytona's toolbox without
   credentials (if it can, the agent can become root).
3. The sandbox image starts as a Daytona VM snapshot and the daemon reaches
   the control plane from it.
4. Real GitHub accepts the git proxy's pushes and the pull-request call
   with an installation token.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| Control core | 97,405 |
| Proxies | 213,696 |
| Daemon and extension | 314,903 |
| Fakes | 334,339 |
| Command-line client and end-to-end tests | 197,788 |
| Security review | 348,653 |
| Correctness review | 114,645 |
| Daemon fixes | 113,439 |
| Control-plane fixes | 254,675 |
| **Total** | **1,989,543** |

Phase 0 used 2,899,600. The orchestrator's own tokens are not counted in
either figure.
